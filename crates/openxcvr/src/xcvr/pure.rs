//! Pure planning and decoding over caller-owned [`Snapshot`]s. A snapshot
//! carries the module generation and cache epoch used for every byte extraction;
//! no second byte store, clock, transport or cache is owned here. An observed
//! unavailable range is answered and is never scheduled again.
//!
//! `Standard` is the caller's decided revision. The shared observation planner's
//! dependency/effect engine is reused without its legacy revision gate: that gate
//! intentionally refuses assumptions (and ambiguous SFF compliance codes). Numeric
//! observation likewise receives an entry without a second CMIS revision probe.
//! Legacy observation, detection, constructors and catalogs retain their gates.
use super::{
    compose::{combine, Declaration, Operand},
    media, revision, ErrorKind, OpenOptions, XcvrError,
};
use crate::catalog::{self, FieldEntry, FieldKind, FieldQuery, LaneSelection};
use crate::generated::unified::{self as tables, *};
use crate::observation::{
    coalesce_field_reads, field_effect_refusal, field_read_prerequisites_with,
    field_read_remaining_decoded, range_is_qualified_passive, restrictive_effect,
    FieldAdmissionReason, FieldPlanRefusalReason, PlannedRead,
};
use openxcvr_core::observation::{
    evaluate_presence_with, field_raw_code, observe_field, FieldValue, ObserveOptions,
    PresenceOutcome,
};
use openxcvr_core::types::management::{supplied_bytes, ByteView, InputError, Range, Snapshot};
use openxcvr_core::Family;

/// A request for one concept (including a record), or a complete area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// One named concept.
    Concept(Concept),
    /// Every leaf in an area.
    Area(Area),
}
/// The next passive acquisition round. Empty means the supplied view answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadPlan {
    /// Decided standard, absent only while establishing the standard itself.
    pub standard: Option<Standard>,
    /// Exact still-unanswered ranges.
    pub reads: Vec<PlannedRead>,
}
/// Why a concept is not supported by this module/source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// No revision of the family binds this concept.
    FamilyHasNone,
    /// This revision has no binding.
    RevisionHasNone,
    /// The supplied advertisement says the concept is absent.
    NotAdvertised,
    /// Required bytes were unavailable in the observations or known capture extent.
    NotSupplied,
}
impl Reason {
    /// Stable cross-language spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FamilyHasNone => "family_has_none",
            Self::RevisionHasNone => "revision_has_none",
            Self::NotAdvertised => "not_advertised",
            Self::NotSupplied => "not_supplied",
        }
    }
}
/// Whether one concept is supported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    /// The module supports the concept.
    Supported,
    /// It does not, for this explicit reason.
    Unsupported(Reason),
}
/// One concept's capability, with the standard used to decide it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capability {
    /// Standard used for this decision.
    pub standard: Standard,
    /// The concept.
    pub concept: Concept,
    /// Support decision.
    pub support: Support,
}

pub(super) fn input(error: impl std::fmt::Display) -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidData,
        None,
        format!("Invalid supplied input: {error}."),
    )
}
fn missing(subject: &str) -> XcvrError {
    XcvrError::new(
        ErrorKind::NotSupplied,
        Some(subject.into()),
        format!("Bytes for {subject} were not supplied."),
    )
}
pub(super) fn invalid(concept: Concept, detail: impl std::fmt::Display) -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidData,
        Some(concept.name().into()),
        format!("Invalid data for {}: {detail}.", concept.name()),
    )
}
pub(super) fn bytes(view: &Snapshot, range: Range) -> Result<Vec<u8>, XcvrError> {
    supplied_bytes(view, range, view.generation, view.epoch).map_err(|e| match e {
        InputError::InsufficientInput { .. } => missing("range"),
        _ => input(e),
    })
}
fn range(offset: u8, len: u16) -> Range {
    Range {
        address: 0x50,
        bank: 0,
        page: 0,
        offset,
        len,
    }
}
pub(super) fn revision_range(family: Family) -> Range {
    range(if family == Family::Sff8472 { 94 } else { 1 }, 1)
}
pub(super) fn read(range: Range, purpose: &'static str) -> PlannedRead {
    PlannedRead {
        range,
        purpose,
        optional: range.page != 0,
    }
}
/// Split a catalog-planned range only at answered bytes, preserving its provenance.
pub(super) fn unanswered(
    reads: impl IntoIterator<Item = PlannedRead>,
    view: &Snapshot,
) -> Vec<PlannedRead> {
    let mut result = Vec::new();
    for planned in reads {
        let mut start = None;
        for offset in u32::from(planned.range.offset)..=planned.range.end() {
            let needed = offset < planned.range.end()
                && view
                    .get(Range {
                        offset: offset as u8,
                        len: 1,
                        ..planned.range
                    })
                    .is_none();
            if needed && start.is_none() {
                start = Some(offset);
            }
            if !needed {
                if let Some(first) = start.take() {
                    let next = PlannedRead {
                        range: Range {
                            offset: first as u8,
                            len: (offset - first) as u16,
                            ..planned.range
                        },
                        ..planned
                    };
                    if !result.iter().any(|p: &PlannedRead| p.range == next.range) {
                        result.push(next);
                    }
                }
            }
        }
    }
    result
}
/// Establish identifier and revision only: lower bytes 0–1, then SFP A0h byte 94.
pub fn standard_plan(view: &Snapshot) -> ReadPlan {
    let mut reads = unanswered([read(range(0, 2), "identifier and revision")], view);
    if reads.is_empty() {
        if let Ok(head) = bytes(view, range(0, 2)) {
            if revision::family(head[0], head[1]) == Ok(Family::Sff8472) {
                reads.extend(unanswered([read(range(94, 1), "revision")], view));
            }
        }
    }
    ReadPlan {
        standard: None,
        reads,
    }
}
/// Decide the family and revision from the reported bytes under explicit options.
pub fn standard(view: &Snapshot, options: OpenOptions) -> Result<Standard, XcvrError> {
    let head = bytes(view, range(0, 2))?;
    let family = revision::family(head[0], head[1])?;
    let byte = bytes(view, revision_range(family))?[0];
    revision::decide(family, byte, options)
}
fn bound(standard: Standard) -> Result<&'static [Binding], XcvrError> {
    if standard.family != standard.decoded_revision.family {
        return Err(XcvrError::new(
            ErrorKind::InvalidRequest,
            None,
            "Standard family and decoded revision disagree.",
        ));
    }
    let decided = revision::decide(
        standard.family,
        standard.reported_revision,
        OpenOptions::default().with_assume_nearest_revision(standard.assumed),
    )?;
    if standard != decided {
        return Err(XcvrError::new(
            ErrorKind::InvalidRequest,
            None,
            "Standard does not match its reported revision and assumption.",
        ));
    }
    tables::bindings(standard.family, standard.decoded_revision).ok_or_else(|| {
        XcvrError::new(
            ErrorKind::Unsupported,
            None,
            "The standard has no binding table.",
        )
    })
}
fn matches(request: Request, concept: Concept) -> bool {
    match request {
        Request::Area(area) => concept.area() == area,
        Request::Concept(wanted) => wanted == concept || concept.record() == Some(wanted),
    }
}
fn entries(standard: Standard, binding: &Binding) -> Result<Vec<FieldEntry<'static>>, XcvrError> {
    catalog::resolve(
        standard.decoded_revision,
        &FieldQuery {
            pattern: binding.field,
            lane: LaneSelection::Unspecified,
            page: Some(binding.page_id),
            bank: 0,
        },
    )
    .map_err(input)
}
// Binding discriminators may be multi-bit enumeration codes; the catalog's
// `VariantDiscriminator` is narrower (a calibration selector bit), so resolve
// the binding's own schema path and use the ordinary numeric observer.
pub(super) fn discriminator_entries(
    standard: Standard,
    binding: &Binding,
) -> Result<Vec<FieldEntry<'static>>, XcvrError> {
    let Some(path) = binding.discriminator else {
        return Ok(Vec::new());
    };
    // The schema's `discriminator: { field: <row> }` names a row of the
    // binding's own page; `<page schema id or label>.<row>` names a row of
    // another page.
    let (page, field) = path.split_once('.').unwrap_or((binding.page_id, path));
    // CMIS schemas also use the normalized source filename for Lower Memory.
    let page = if standard.family == Family::Cmis && page == "lower_memory" {
        "lower"
    } else {
        page
    };
    catalog::resolve(
        standard.decoded_revision,
        &FieldQuery {
            pattern: field,
            page: Some(page),
            lane: LaneSelection::Unspecified,
            bank: 0,
        },
    )
    .map_err(input)
}
pub(super) fn unavailable(view: &Snapshot, range: Range) -> bool {
    (u32::from(range.offset)..range.end()).any(|offset| {
        view.get(Range {
            offset: offset as u8,
            len: 1,
            ..range
        })
        .is_some_and(|observation| observation.bytes().is_none())
    })
}
/// Refuse passive raw reads that overlap a restrictive schema read effect.
pub fn check_passive(standard: Standard, ranges: &[Range]) -> Result<(), XcvrError> {
    check_passive_with_hint(
        standard,
        ranges,
        "Use raw_page_clearing(bank, page) instead; use latched_flags() for latched flags.",
    )
}

pub(super) fn check_passive_with_hint(
    standard: Standard,
    ranges: &[Range],
    hint: &str,
) -> Result<(), XcvrError> {
    bound(standard)?;
    let catalog = catalog::family_catalog(standard.family).ok_or_else(|| {
        XcvrError::new(ErrorKind::Unsupported, None, "The family has no catalog.")
    })?;
    for &range in ranges {
        range.validate().map_err(input)?;
        if let Some(reason) = restrictive_effect(catalog, standard.decoded_revision, range) {
            return Err(effect_error(reason, hint));
        }
    }
    Ok(())
}
pub(super) fn effect_error(reason: FieldPlanRefusalReason, call: &str) -> XcvrError {
    let kind = if reason == FieldPlanRefusalReason::WriteOnly {
        ErrorKind::InvalidRequest
    } else {
        ErrorKind::StateChangingRead
    };
    XcvrError::new(
        kind,
        None,
        format!("Passive read refused ({reason:?}). {call}"),
    )
}
/// Plan prerequisites, then discriminators, then data using the catalog planner.
/// Answered unavailable bytes are not retried. No unrelated area is acquired.
pub fn read_plan(
    standard: Standard,
    request: Request,
    view: &Snapshot,
) -> Result<ReadPlan, XcvrError> {
    read_plan_with_layout(standard, request, view, None, false, None)
}
pub(super) fn read_plan_with_layout(
    standard: Standard,
    request: Request,
    view: &Snapshot,
    flat_memory: Option<bool>,
    capture: bool,
    mut progress: Option<&mut media::Progress>,
) -> Result<ReadPlan, XcvrError> {
    let bindings = bound(standard)?;
    // Only the internal acquisition driver has a cursor. Its snapshot is
    // append-only and every added range has already been validated there.
    if progress.as_ref().is_some_and(|p| p.started()) {
        return Ok(ReadPlan {
            standard: Some(standard),
            reads: media::plan(
                standard,
                bindings,
                view,
                flat_memory,
                capture,
                request == Request::Concept(Concept::Applications),
                progress,
            )?,
        });
    }
    view.validate().map_err(input)?;
    if let Request::Concept(concept) = request {
        if concept == Concept::Applications {
            let reads = if media::bound(standard, bindings) {
                media::plan(
                    standard,
                    bindings,
                    view,
                    flat_memory,
                    capture,
                    true,
                    progress.take(),
                )?
            } else {
                return Err(unavailable_value(
                    concept,
                    unbound_reason(standard, concept),
                ));
            };
            return Ok(ReadPlan {
                standard: Some(standard),
                reads,
            });
        }
        if media::application_member(concept) {
            return Err(not_decoded(concept));
        }
    }
    let requested = bindings
        .iter()
        .filter(|b| matches(request, b.concept) && !media::application_member(b.concept))
        .collect::<Vec<_>>();
    let read_mode = ReadMode::new(capture, matches!(request, Request::Concept(_)));
    let mut plan = plan_bindings_with_layout(standard, &requested, view, flat_memory, read_mode)?;
    if plan.reads.is_empty()
        && request == Request::Area(Area::Media)
        && media::bound(standard, bindings)
    {
        plan.reads = media::plan(
            standard,
            bindings,
            view,
            flat_memory,
            capture,
            false,
            progress,
        )?;
    }
    Ok(plan)
}

/// Plan only unanswered advertisement prerequisites (and the shared family
/// gate), never discriminators or data rows. `None` requests all capabilities;
/// `Some` limits the plan to one concept or area. Unbound requests need no reads.
pub fn capability_plan(
    standard: Standard,
    request: Option<Request>,
    view: &Snapshot,
) -> Result<ReadPlan, XcvrError> {
    capability_plan_with_layout(standard, request, view, None, false)
}
pub(crate) fn capability_plan_with_layout(
    standard: Standard,
    request: Option<Request>,
    view: &Snapshot,
    flat_memory: Option<bool>,
    capture: bool,
) -> Result<ReadPlan, XcvrError> {
    view.validate().map_err(input)?;
    let bindings = bound(standard)?;
    let requested = bindings
        .iter()
        .filter(|b| {
            request.is_none_or(|r| matches(r, b.concept)) && !media::application_member(b.concept)
        })
        .collect::<Vec<_>>();
    let resolved = resolve_bindings(standard, &requested, flat_memory)?;
    let reads = if resolved.is_empty() {
        if request.is_none_or(|r| matches(r, Concept::Applications))
            && media::bound(standard, bindings)
        {
            media::capability_reads(standard, view)
        } else {
            Vec::new()
        }
    } else {
        let read_mode = ReadMode::new(capture, matches!(request, Some(Request::Concept(_))));
        binding_advertisement_reads(standard, &resolved, view, read_mode)?
    };
    check_passive(standard, &reads.iter().map(|r| r.range).collect::<Vec<_>>())?;
    Ok(ReadPlan {
        standard: Some(standard),
        reads,
    })
}

struct Resolved<'a> {
    binding: &'a Binding,
    entries: Vec<FieldEntry<'static>>,
}

fn resolve_bindings<'a>(
    standard: Standard,
    requested: &[&'a Binding],
    flat_memory: Option<bool>,
) -> Result<Vec<Resolved<'a>>, XcvrError> {
    requested
        .iter()
        .map(|&binding| {
            let mut entries = entries(standard, binding)?;
            if entries.is_empty() {
                return Err(invalid(binding.concept, "binding resolved no row"));
            }
            for entry in &mut entries {
                entry.flat_memory = flat_memory;
            }
            Ok(Resolved { binding, entries })
        })
        .collect()
}

// Captures copy already-acquired bytes and never transfer from a module.
// Caller steps and live transports must qualify each physical transfer for
// the new flag-count operation, without tightening legacy binding policies.
#[derive(Clone, Copy)]
enum ReadMode {
    Capture,
    Named,
    Aggregate,
}

impl ReadMode {
    fn new(capture: bool, named: bool) -> Self {
        match (capture, named) {
            (true, _) => Self::Capture,
            (false, true) => Self::Named,
            (false, false) => Self::Aggregate,
        }
    }

    fn requires_qualified(self, binding: &Binding) -> bool {
        !matches!(self, Self::Capture) && binding.concept.composite() == Some(Operation::CountClear)
    }

    fn permits(
        self,
        entry: &FieldEntry<'_>,
        binding: &Binding,
        range: Range,
    ) -> Result<bool, XcvrError> {
        if entry
            .catalog
            .is_some_and(|catalog| range_is_qualified_passive(catalog, entry.rev, range))
        {
            return Ok(true);
        }
        match self {
            Self::Named => Err(XcvrError::new(
                ErrorKind::Unsupported,
                Some(binding.concept.name().into()),
                format!(
                    "Passive read lacks complete read-effect qualification: page {:#04x}, byte {}.",
                    range.page, range.offset
                ),
            )),
            Self::Aggregate => Ok(false),
            Self::Capture => unreachable!("capture does not require passive qualification"),
        }
    }
}

fn binding_advertisement_reads(
    standard: Standard,
    resolved: &[Resolved<'_>],
    view: &Snapshot,
    read_mode: ReadMode,
) -> Result<Vec<PlannedRead>, XcvrError> {
    let mut entries = Vec::new();
    for r in resolved {
        for e in &r.entries {
            if read_mode.requires_qualified(r.binding) {
                let needed = match advertised(e, r.binding, view) {
                    PresenceOutcome::Need(range)
                    | PresenceOutcome::Unknown {
                        missing: Some(range),
                        ..
                    } => Some(range),
                    _ => None,
                };
                if let Some(range) = needed {
                    if !unanswered([read(range, e.row.name)], view).is_empty()
                        && !read_mode.permits(e, r.binding, range)?
                    {
                        continue;
                    }
                }
            }
            entries.push((e, Some(r.binding.presence)));
        }
    }
    advertisement_round(standard, entries, view)
}

pub(super) fn advertisement_reads(
    standard: Standard,
    entries: &[FieldEntry<'_>],
    view: &Snapshot,
) -> Result<Vec<PlannedRead>, XcvrError> {
    advertisement_round(standard, entries.iter().map(|e| (e, None)), view)
}

fn advertisement_round<'a, 'row: 'a>(
    standard: Standard,
    entries: impl IntoIterator<
        Item = (
            &'a FieldEntry<'row>,
            Option<&'a openxcvr_core::field_catalog::FieldPresence>,
        ),
    >,
    view: &Snapshot,
) -> Result<Vec<PlannedRead>, XcvrError> {
    let mut prelude =
        field_read_prerequisites_with(entries, view, view.generation, view.epoch).map_err(input)?;
    // Keep the decision's shared family byte, but not unrelated legacy prerequisites.
    prelude
        .reads
        .push(read(revision_range(standard.family), "revision"));
    if let Some(refusal) = prelude.refusals.into_iter().next() {
        return Err(effect_error(refusal.reason, "Use latched_flags() instead."));
    }
    Ok(unanswered(prelude.reads, view))
}

fn advertised(entry: &FieldEntry<'_>, binding: &Binding, view: &Snapshot) -> PresenceOutcome {
    evaluate_presence_with(
        entry,
        Some(binding.presence),
        view,
        view.generation,
        view.epoch,
    )
}

fn remaining_reads(
    standard: Standard,
    admitted: &[FieldEntry<'_>],
    view: &Snapshot,
) -> Result<crate::observation::FieldRemainingPlan, XcvrError> {
    let plan = field_read_remaining_decoded(
        standard.family,
        standard.decoded_revision,
        admitted,
        view,
        view.generation,
        view.epoch,
    )
    .map_err(input)?;
    for refusal in &plan.refusals {
        if let FieldAdmissionReason::Effect(reason) = refusal.reason {
            return Err(effect_error(reason, "Use latched_flags() instead."));
        }
    }
    Ok(plan)
}

/// The staged plan for the given bindings: advertisement bytes, then the
/// discriminator of every admitted variants binding, then data.
#[cfg(test)]
fn plan_bindings(
    standard: Standard,
    requested: &[&Binding],
    view: &Snapshot,
) -> Result<ReadPlan, XcvrError> {
    plan_bindings_with_layout(standard, requested, view, None, ReadMode::Named)
}
fn plan_bindings_with_layout(
    standard: Standard,
    requested: &[&Binding],
    view: &Snapshot,
    flat_memory: Option<bool>,
    read_mode: ReadMode,
) -> Result<ReadPlan, XcvrError> {
    let resolved = resolve_bindings(standard, requested, flat_memory)?;
    if resolved.is_empty() {
        return Err(XcvrError::new(
            ErrorKind::Unsupported,
            None,
            "The requested concept or area has no binding at this revision.",
        ));
    }
    let catalog = catalog::family_catalog(standard.family).expect("bound standard has a catalog");
    for entry in resolved
        .iter()
        .filter(|r| !read_mode.requires_qualified(r.binding))
        .flat_map(|r| &r.entries)
    {
        if let Some(reason) = field_effect_refusal(catalog, entry, false) {
            return Err(effect_error(
                reason,
                "Use field_clearing(name, lane) or latched_flags() for state-changing reads.",
            ));
        }
    }
    let mut reads = binding_advertisement_reads(standard, &resolved, view, read_mode)?;
    if reads.is_empty() {
        let mut planned = Vec::new();
        let mut refused_composites = std::collections::HashSet::new();
        for r in &resolved {
            let mut admitted = Vec::new();
            for entry in &r.entries {
                if advertised(entry, r.binding, view) != PresenceOutcome::Advertised {
                    continue;
                }
                let range = entry.range();
                if read_mode.requires_qualified(r.binding)
                    && !unanswered([read(range, entry.row.name)], view).is_empty()
                    && !read_mode.permits(entry, r.binding, range)?
                {
                    continue;
                }
                admitted.push(*entry);
            }
            if !r.binding.evidence.is_empty() {
                // These predicates are the payload, not capability preludes.
                let plan = field_read_prerequisites_with(
                    admitted.iter().flat_map(|entry| {
                        r.binding
                            .evidence
                            .iter()
                            .map(move |claim| (entry, Some(claim.when)))
                    }),
                    view,
                    view.generation,
                    view.epoch,
                )
                .map_err(input)?;
                if let Some(refusal) = plan.refusals.first() {
                    return Err(effect_error(
                        refusal.reason,
                        "Use an explicitly authorized read instead.",
                    ));
                }
                planned.push((r.binding, Vec::new(), plan.reads));
                continue;
            }
            let mut plan = remaining_reads(standard, &admitted, view)?;
            // Admission is by binding and entry, never inferred from an
            // overlapping byte range that another interpretation needs.
            if r.binding.role.is_some()
                && (admitted.len() != r.entries.len() || !plan.refusals.is_empty())
            {
                refused_composites.insert(r.binding.concept);
            }
            if !plan.reads.is_empty() {
                // Keep calibration dependencies in their early round, selected
                // from the admitted entries of this binding only.
                let refused = |e: &FieldEntry<'_>| {
                    plan.refusals
                        .iter()
                        .any(|f| f.field == e.row.name && f.lane == e.lane)
                };
                let calibration: Vec<_> = admitted
                    .iter()
                    .filter(|e| !refused(e))
                    .filter_map(|e| {
                        e.row
                            .discriminator
                            .as_ref()
                            .map(|d| read(d.loc.range(e.bank), d.field))
                    })
                    .collect();
                let data = std::mem::take(&mut plan.reads);
                planned.push((r.binding, calibration, data));
            }
        }
        let mut decoded = Vec::new();
        for (binding, mut discriminator_reads, data) in planned {
            if refused_composites.contains(&binding.concept) {
                continue;
            }
            let mut disc = discriminator_entries(standard, binding)?;
            for entry in &mut disc {
                entry.flat_memory = flat_memory;
            }
            if !disc.is_empty() {
                let prelude = field_read_prerequisites_with(
                    disc.iter().map(|e| (e, None)),
                    view,
                    view.generation,
                    view.epoch,
                )
                .map_err(input)?;
                if let Some(refusal) = prelude.refusals.first() {
                    return Err(effect_error(refusal.reason, "Use latched_flags() instead."));
                }
                let needed = unanswered(prelude.reads, view);
                if needed.is_empty() {
                    let disc_plan = remaining_reads(standard, &disc, view)?;
                    if !disc_plan.refusals.is_empty() {
                        if binding.role.is_some() {
                            refused_composites.insert(binding.concept);
                        }
                        continue;
                    }
                    discriminator_reads.extend(disc_plan.reads);
                } else {
                    discriminator_reads.extend(needed);
                }
            }
            decoded.push((binding, discriminator_reads, data));
        }
        let mut discriminator_reads = Vec::new();
        let mut data_reads = Vec::new();
        for (binding, discriminators, data) in decoded {
            if !refused_composites.contains(&binding.concept) {
                discriminator_reads.extend(discriminators);
                data_reads.extend(data);
            }
        }
        reads = unanswered(
            coalesce_field_reads(discriminator_reads).map_err(input)?,
            view,
        );
        if reads.is_empty() {
            reads = unanswered(coalesce_field_reads(data_reads).map_err(input)?, view);
        }
        // The CMIS extension byte is a later round, never coalesced into the
        // primary or neighbouring length bytes.
        if reads.is_empty() {
            reads = unanswered(cmis_smf_extension_reads(standard, &resolved, view)?, view);
        }
    }
    check_passive(standard, &reads.iter().map(|r| r.range).collect::<Vec<_>>())?;
    Ok(ReadPlan {
        standard: Some(standard),
        reads,
    })
}
/// Decide one capability using advertisement bytes, never requiring data reads.
/// Unobserved data is not an absence claim; observed unavailable data is.
pub fn supports(
    standard: Standard,
    concept: Concept,
    view: &Snapshot,
) -> Result<Support, XcvrError> {
    supports_with_layout(standard, concept, view, None, |_| false)
}
pub(crate) fn supports_with_layout(
    standard: Standard,
    concept: Concept,
    view: &Snapshot,
    flat_memory: Option<bool>,
    known_absent: impl Fn(Range) -> bool,
) -> Result<Support, XcvrError> {
    view.validate().map_err(input)?;
    let bindings = bound(standard)?;
    if media::application_member(concept) {
        // A member is meaningful only in its containing application slot.
        return Ok(Support::Unsupported(Reason::FamilyHasNone));
    }
    if concept == Concept::Applications {
        return if media::bound(standard, bindings) {
            media::supports(standard, bindings, view, known_absent)
        } else {
            Ok(Support::Unsupported(unbound_reason(standard, concept)))
        };
    }
    let relevant: Vec<_> = bindings
        .iter()
        .filter(|b| matches(Request::Concept(concept), b.concept))
        .collect();
    if relevant.is_empty() {
        return Ok(Support::Unsupported(unbound_reason(standard, concept)));
    }
    let resolved = resolve_bindings(standard, &relevant, flat_memory)?;
    let mut leaves = Vec::new();
    for r in &resolved {
        let discriminators = discriminator_entries(standard, r.binding)?;
        for entry in &r.entries {
            let support = entry_support(entry, r.binding, view, &discriminators, &known_absent)?;
            if let Some((_, prior)) = leaves.iter_mut().find(|(c, _)| *c == r.binding.concept) {
                if matches!(support, Support::Unsupported(_))
                    && *prior != Support::Unsupported(Reason::NotAdvertised)
                {
                    *prior = support;
                }
            } else {
                leaves.push((r.binding.concept, support));
            }
        }
    }
    // Each leaf (including a composite's entire operand set) is required
    // together; a record needs any complete leaf, not a partial operand.
    if leaves
        .iter()
        .any(|(_, support)| *support == Support::Supported)
    {
        Ok(Support::Supported)
    } else {
        Ok(leaves.last().map_or(
            Support::Unsupported(Reason::NotAdvertised),
            |(_, support)| *support,
        ))
    }
}
fn unbound_reason(standard: Standard, concept: Concept) -> Reason {
    if concept == Concept::Applications && media::compliance_family(standard) {
        return Reason::RevisionHasNone;
    }
    if tables::FAMILIES
        .iter()
        .filter(|f| f.family == standard.family)
        .flat_map(|f| f.revisions)
        .flat_map(|r| r.bindings)
        .any(|b| matches(Request::Concept(concept), b.concept))
    {
        Reason::RevisionHasNone
    } else {
        Reason::FamilyHasNone
    }
}

fn entry_support(
    entry: &FieldEntry<'_>,
    binding: &Binding,
    view: &Snapshot,
    discriminators: &[FieldEntry<'_>],
    known_absent: &impl Fn(Range) -> bool,
) -> Result<Support, XcvrError> {
    match advertised(entry, binding, view) {
        PresenceOutcome::Advertised => {}
        PresenceOutcome::NotAdvertised => return Ok(Support::Unsupported(Reason::NotAdvertised)),
        PresenceOutcome::Need(_) => return Ok(Support::Unsupported(Reason::NotSupplied)),
        PresenceOutcome::Unknown { missing, reasons } => {
            return Err(XcvrError::new(
                if missing.is_some() {
                    ErrorKind::NotSupplied
                } else {
                    ErrorKind::Unsupported
                },
                None,
                format!("Presence is unknown: {}.", reasons.join("; ")),
            ));
        }
        PresenceOutcome::Unsupported(expr) => {
            return Err(XcvrError::new(
                ErrorKind::Unsupported,
                None,
                format!("Presence expression is not evaluable: {expr}."),
            ));
        }
        PresenceOutcome::Effect(effect) => {
            return Err(effect_error(
                crate::observation::effect_reason(effect),
                "Use an explicitly authorized read instead.",
            ))
        }
        PresenceOutcome::Invalid => return Err(input("invalid presence prerequisite")),
    }
    // Check payload extent only after admission, so missing data cannot
    // mask a negative or missing advertisement.
    let unavailable = |range| known_absent(range) || unavailable(view, range);
    if (binding.evidence.is_empty() && unavailable(entry.range()))
        || discriminators.iter().any(|d| unavailable(d.range()))
        || entry
            .row
            .discriminator
            .as_ref()
            .is_some_and(|d| unavailable(d.loc.range(entry.bank)))
    {
        return Ok(Support::Unsupported(Reason::NotSupplied));
    }
    Ok(Support::Supported)
}
/// List all vocabulary concepts and explicit support reasons.
pub fn capabilities(standard: Standard, view: &Snapshot) -> Result<Vec<Capability>, XcvrError> {
    capabilities_with_layout(standard, view, None, |_| false)
}
pub(crate) fn capabilities_with_layout(
    standard: Standard,
    view: &Snapshot,
    flat_memory: Option<bool>,
    known_absent: impl Fn(Range) -> bool,
) -> Result<Vec<Capability>, XcvrError> {
    Concept::ALL
        .iter()
        .map(|&concept| {
            Ok(Capability {
                standard,
                concept,
                support: supports_with_layout(standard, concept, view, flat_memory, &known_absent)?,
            })
        })
        .collect()
}
/// Decode one named concept. Records contain only members available in the view.
pub fn get(standard: Standard, concept: Concept, view: &Snapshot) -> Result<Value, XcvrError> {
    get_with_layout(standard, concept, view, None)
}
pub(crate) fn get_with_layout(
    standard: Standard,
    concept: Concept,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Value, XcvrError> {
    if concept == Concept::Applications {
        view.validate().map_err(input)?;
        let bindings = bound(standard)?;
        if !media::bound(standard, bindings) {
            return Err(unavailable_value(
                concept,
                unbound_reason(standard, concept),
            ));
        }
        return media::value(standard, bindings, view, flat_memory, true)?
            .ok_or_else(|| missing(concept.name()));
    }
    if concept.kind() == ConceptKind::Record && !concept.is_list() {
        return get_record(standard, concept, view, flat_memory);
    }
    match supports_with_layout(standard, concept, view, flat_memory, |_| false)? {
        Support::Supported => get_leaf(standard, concept, view, flat_memory),
        Support::Unsupported(reason) => Err(unavailable_value(concept, reason)),
    }
}

fn get_record(
    standard: Standard,
    concept: Concept,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Value, XcvrError> {
    let mut members = Vec::new();
    let mut absent = Reason::FamilyHasNone;
    // Use the same generated relation as the planner; do not decode the area.
    for &member in concept.members() {
        let value = match supports_with_layout(standard, member, view, flat_memory, |_| false) {
            Ok(Support::Supported) => get_leaf(standard, member, view, flat_memory),
            Ok(Support::Unsupported(reason)) => {
                if absent != Reason::NotSupplied {
                    absent = reason;
                }
                continue;
            }
            Err(error) => Err(error),
        };
        match value {
            Ok(value) => members.push((member, value)),
            Err(error) if error.kind() == ErrorKind::NotSupplied => absent = Reason::NotSupplied,
            Err(error) => return Err(error),
        }
    }
    if members.is_empty() {
        Err(unavailable_value(concept, absent))
    } else {
        Ok(Value::Record(members))
    }
}

pub(super) fn unavailable_value(concept: Concept, reason: Reason) -> XcvrError {
    if reason == Reason::NotSupplied {
        missing(concept.name())
    } else {
        XcvrError::new(
            ErrorKind::Unsupported,
            Some(concept.name().into()),
            format!("{} is unsupported: {}.", concept.name(), reason.as_str()),
        )
    }
}

fn get_leaf(
    standard: Standard,
    concept: Concept,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Value, XcvrError> {
    if concept.cardinality() == Cardinality::Lane || concept.is_list() {
        return Err(not_decoded(concept));
    }
    let bindings: Vec<_> = bound(standard)?
        .iter()
        .filter(|b| b.concept == concept)
        .collect();
    let resolved = resolve_bindings(standard, &bindings, flat_memory)?;
    // A role-less binding is the direct form and uses the single-field
    // decoder below. Operand roles take the composed path. A mixture is a
    // binding-table defect, not a reason to fall back for one module.
    let composed =
        concept.composite().is_some() && resolved.iter().any(|r| r.binding.role.is_some());
    if let Some(operation) = concept.composite().filter(|_| composed) {
        let mut operands = Vec::new();
        for r in &resolved {
            let entry = &r.entries[0];
            check_passive(standard, &[entry.range()])?;
            let (role, operand) = match r.binding.role {
                Some(Role::Value) => {
                    let value = if concept.kind() == ConceptKind::Quantity {
                        Operand::Quantity(
                            quantity(r.binding, entry, view)?
                                .ok_or_else(|| missing(concept.name()))?,
                        )
                    } else {
                        Operand::Count(raw(entry, view, concept)?)
                    };
                    (Role::Value, value)
                }
                Some(Role::Scale) => (
                    Role::Scale,
                    Operand::Entry(enum_entry(standard, r.binding, entry, view)?),
                ),
                Some(role @ (Role::Coarse | Role::Fine)) => (
                    role,
                    Operand::Declaration(distance_declaration(concept, entry, view)?),
                ),
                Some(role) if operation == Operation::CountClear => {
                    (role, Operand::Count(raw(entry, view, concept)?))
                }
                _ => return Err(not_decoded(concept)),
            };
            operands.push((role, operand));
        }
        return combine(concept, operation, &operands);
    }
    let r = resolved.first().ok_or_else(|| not_decoded(concept))?;
    let entry = &r.entries[0];
    check_passive(standard, &[entry.range()])?;
    if !r.binding.evidence.is_empty() {
        return evidence_value(r.binding, entry, view);
    }
    decode(standard, r.binding, entry, view)?.ok_or_else(|| missing(concept.name()))
}

fn evidence_value(
    binding: &Binding,
    entry: &FieldEntry<'_>,
    view: &Snapshot,
) -> Result<Value, XcvrError> {
    let mut positive = Vec::new();
    for claim in binding.evidence {
        match evaluate_presence_with(entry, Some(claim.when), view, view.generation, view.epoch) {
            PresenceOutcome::Advertised => positive.push(claim),
            PresenceOutcome::NotAdvertised => {}
            PresenceOutcome::Need(_)
            | PresenceOutcome::Unknown {
                missing: Some(_), ..
            } => {
                // Missing evidence can include a contradiction, not just another name.
                return Err(missing(binding.concept.name()));
            }
            PresenceOutcome::Effect(effect) => {
                return Err(effect_error(
                    crate::observation::effect_reason(effect),
                    "Use an explicitly authorized read instead.",
                ))
            }
            other => {
                return Err(invalid(
                    binding.concept,
                    format!("evidence {}: {other:?}", claim.name),
                ))
            }
        }
    }
    let primary = positive.iter().any(|claim| claim.primary);
    let name = positive
        .iter()
        .filter(|claim| !primary || claim.primary)
        .map(|claim| claim.name)
        .collect::<Vec<_>>()
        .join("|");
    if name.is_empty() {
        return Err(missing(binding.concept.name()));
    }

    // A shared, less-specific class corroborates (rather than erases) a
    // specific one. Different specific classes can join only in their
    // declared common group. An activity-only fallback supplies no material.
    let stronger = positive.iter().any(|claim| !claim.fallback_only);
    let classes = positive
        .iter()
        .copied()
        .filter(|claim| !stronger || !claim.fallback_only);
    let group = classes
        .clone()
        .next()
        .expect("at least one positive claim")
        .group;
    let mut specific = classes
        .clone()
        .map(|c| c.unified)
        .filter(|&name| name != group);
    let first = specific.next().unwrap_or(group);
    let mut unified = if classes.clone().any(|claim| claim.group != group) {
        None
    } else if specific.any(|name| name != first) {
        Some(group)
    } else {
        Some(first)
    };
    let active = positive
        .iter()
        .any(|claim| claim.activity == Some(CableActivity::Active));
    let passive = positive
        .iter()
        .any(|claim| claim.activity == Some(CableActivity::Passive));
    if active && passive {
        unified = None;
    }
    Ok(Value::Enumeration { name, unified })
}

fn not_decoded(concept: Concept) -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidRequest,
        Some(concept.name().into()),
        format!("{} is not decoded yet.", concept.name()),
    )
}
fn numeric(
    entry: &FieldEntry<'_>,
    view: &Snapshot,
    concept: Concept,
) -> Result<FieldValue, XcvrError> {
    // The caller's Standard has already decided the revision, including assumptions.
    let entry = FieldEntry {
        revision_probe: None,
        ..*entry
    };
    bytes(view, entry.range())?;
    let observed = observe_field(
        &entry,
        view,
        view.generation,
        view.epoch,
        &ObserveOptions::default(),
    );
    observed.value.ok_or_else(|| match observed.state {
        crate::observation::ObservationState::NotSupplied
        | crate::observation::ObservationState::Uncalibrated => missing(concept.name()),
        _ => invalid(
            concept,
            format!("catalog observation: {:?}", observed.state),
        ),
    })
}
fn raw(entry: &FieldEntry<'_>, view: &Snapshot, concept: Concept) -> Result<u64, XcvrError> {
    match numeric(entry, view, concept)? {
        FieldValue::Raw(code) => Ok(code),
        _ => Err(invalid(concept, "catalog row did not decode a raw code")),
    }
}

fn cmis_smf_extension_reads(
    standard: Standard,
    resolved: &[Resolved<'_>],
    view: &Snapshot,
) -> Result<Vec<PlannedRead>, XcvrError> {
    let mut planned = Vec::new();
    for resolved in resolved {
        let Some(spec) = resolved.binding.cmis_smf else {
            continue;
        };
        let Some(extension) = spec.extension else {
            continue;
        };
        if advertised(&resolved.entries[0], resolved.binding, view) != PresenceOutcome::Advertised {
            continue;
        }
        let primary = &resolved.entries[0];
        let Ok(stored) = bytes(view, primary.range()) else {
            continue;
        };
        if stored.len() != 1 {
            return Err(invalid(
                resolved.binding.concept,
                "CMIS SMF length occupies one octet",
            ));
        }
        let (base, selector) = cmis_smf_primary(resolved.binding.concept, primary, stored[0])?;
        if base == 0 || selector != 3 {
            continue;
        }
        let extension_entry = cmis_smf_extension_entry(standard, primary, extension)?;
        let catalog = catalog::family_catalog(standard.family)
            .ok_or_else(|| invalid(resolved.binding.concept, "CMIS has no catalog"))?;
        if let Some(reason) = field_effect_refusal(catalog, &extension_entry, false) {
            return Err(effect_error(
                reason,
                "Use an explicitly authorized read instead.",
            ));
        }
        if unavailable(view, extension_entry.range()) {
            continue;
        }
        planned.push(read(extension_entry.range(), extension_entry.row.name));
    }
    Ok(planned)
}

fn cmis_smf_metres(
    standard: Standard,
    binding: &Binding,
    entry: &FieldEntry<'_>,
    view: &Snapshot,
) -> Result<Option<f64>, XcvrError> {
    let spec = binding
        .cmis_smf
        .ok_or_else(|| invalid(binding.concept, "CMIS SMF conversion is missing"))?;
    let stored = bytes(view, entry.range())?;
    if stored.len() != 1 {
        return Err(invalid(
            binding.concept,
            "CMIS SMF length occupies one octet",
        ));
    }
    let (base, selector) = cmis_smf_primary(binding.concept, entry, stored[0])?;
    if base == 0 {
        return Ok(None);
    }
    if usize::from(selector) < spec.factors_m.len() {
        return Ok(Some(cmis_smf_scale(
            base,
            spec.factors_m[usize::from(selector)],
        )));
    }
    if selector == 3 {
        if let Some(extension) = spec.extension {
            let extension_entry = cmis_smf_extension_entry(standard, entry, extension)?;
            if unavailable(view, extension_entry.range()) {
                return Ok(None);
            }
            let stored = bytes(view, extension_entry.range())?;
            if stored.len() != 1 {
                return Err(invalid(
                    binding.concept,
                    "CMIS SMF extension occupies one octet",
                ));
            }
            let code = cmis_smf_extension_code(binding.concept, &extension_entry, stored[0])?;
            let factor = extension
                .factors_m
                .get(usize::from(code))
                .copied()
                .ok_or_else(|| invalid(binding.concept, "CMIS SMF extension code has no factor"))?;
            return Ok(Some(cmis_smf_scale(base, factor)));
        }
    }
    Ok(None)
}

fn cmis_smf_primary(
    concept: Concept,
    entry: &FieldEntry<'_>,
    byte: u8,
) -> Result<(u8, u8), XcvrError> {
    if entry.bit_offset != 0 || entry.width_bits() != 6 || entry.range().len != 1 {
        return Err(invalid(
            concept,
            "CMIS SMF length is a six-bit base at bit 0 of one octet",
        ));
    }
    Ok((byte & 0x3f, byte >> 6))
}

fn cmis_smf_extension_code(
    concept: Concept,
    entry: &FieldEntry<'_>,
    byte: u8,
) -> Result<u8, XcvrError> {
    if entry.bit_offset != 6 || entry.width_bits() != 2 || entry.range().len != 1 {
        return Err(invalid(
            concept,
            "CMIS SMF extension is the high two bits of one octet",
        ));
    }
    Ok(byte >> 6)
}

fn cmis_smf_scale(base: u8, factor: u32) -> f64 {
    (u64::from(base) * u64::from(factor)) as f64
}

fn cmis_smf_extension_entry(
    standard: Standard,
    primary: &FieldEntry<'_>,
    extension: CmisSmfExtension,
) -> Result<FieldEntry<'static>, XcvrError> {
    let mut found = catalog::resolve(
        standard.decoded_revision,
        &FieldQuery {
            pattern: extension.field,
            page: Some(extension.page_id),
            lane: LaneSelection::Unspecified,
            bank: 0,
        },
    )
    .map_err(input)?;
    if found.len() != 1 {
        return Err(invalid(
            Concept::ReachSmf,
            "CMIS SMF extension did not resolve one row",
        ));
    }
    let mut entry = found.remove(0);
    entry.flat_memory = primary.flat_memory;
    Ok(entry)
}

fn quantity(
    binding: &Binding,
    entry: &FieldEntry<'_>,
    view: &Snapshot,
) -> Result<Option<f64>, XcvrError> {
    use openxcvr_core::field_catalog::Unit as CatalogUnit;
    let concept = binding.concept;
    // The exclusion is the storage octet already acquired for this field,
    // before any subfield mask. It does not address another byte.
    let stored = bytes(view, entry.range())?;
    if let Some(excluded) = binding.omit_storage_byte {
        if stored.len() != 1 {
            return Err(invalid(
                concept,
                "storage-byte exclusion requires the field's one acquired octet",
            ));
        }
        if stored[0] == excluded {
            return Ok(None);
        }
    }
    let observed = numeric(entry, view, concept)?;
    let wire_code = || match observed {
        FieldValue::Raw(code) => Ok(code),
        FieldValue::Scaled { .. } => field_raw_code(&bytes(view, entry.range())?, entry)
            .ok_or_else(|| invalid(concept, "quantity has no scalar wire code")),
    };
    // Compare in the source domain: scaling may lose information about the wire code.
    if !binding.omit_raw.is_empty() && binding.omit_raw.contains(&wire_code()?) {
        return Ok(None);
    }
    let (value, source) = match (binding.lsb, observed) {
        (Some(lsb), _) => (wire_code()? as f64 * lsb.lsb(), lsb.unit),
        (None, FieldValue::Scaled { value, unit }) => (value, unit),
        (None, FieldValue::Raw(_)) => {
            return Err(invalid(concept, "raw quantity has no binding LSB"))
        }
    };
    let factor = match (source, concept.unit()) {
        (CatalogUnit::Meter, Some(Unit::M))
        | (CatalogUnit::Volt, Some(Unit::V))
        | (CatalogUnit::Celsius, Some(Unit::C))
        | (CatalogUnit::DecibelMilliwatt, Some(Unit::DBm))
        | (CatalogUnit::Watt, Some(Unit::W)) => 1.0,
        (CatalogUnit::Meter, Some(Unit::Nm)) => 1e9,
        (CatalogUnit::Ampere, Some(Unit::MA)) | (CatalogUnit::Watt, Some(Unit::MW)) => 1e3,
        _ => {
            return Err(invalid(
                concept,
                format!("incompatible catalogue unit {source:?}"),
            ))
        }
    };
    Ok(Some(value * factor))
}

fn distance_declaration(
    concept: Concept,
    entry: &FieldEntry<'_>,
    view: &Snapshot,
) -> Result<Declaration, XcvrError> {
    use openxcvr_core::field_catalog::{ScaledLsb, Scaling, Unit as CatalogUnit};
    // Validated at generation: unsigned octet with an integral metre LSB.
    let Scaling::Scaled(ScaledLsb {
        signed: false,
        num,
        den: 1,
        unit: CatalogUnit::Meter,
        ..
    }) = entry.row.scaling
    else {
        return Err(invalid(
            concept,
            "distance declaration has no integral metre LSB",
        ));
    };
    // An unobserved or unavailable byte is not a zero declaration. The
    // composer is called only after both operands were supplied.
    let code = field_raw_code(&bytes(view, entry.range())?, entry)
        .ok_or_else(|| invalid(concept, "distance declaration has no scalar wire code"))?;
    let metres = |code| code * u64::from(num);
    Ok(match code {
        0 => Declaration::Unspecified,
        255 => Declaration::Above(metres(254)),
        _ => Declaration::Exact(metres(code)),
    })
}

fn enum_entry(
    standard: Standard,
    binding: &Binding,
    entry: &FieldEntry<'_>,
    view: &Snapshot,
) -> Result<EnumEntry, XcvrError> {
    let concept = binding.concept;
    let code = raw(entry, view, concept)?;
    let entries = if binding.variants.is_empty() {
        binding.entries
    } else {
        let discriminators = discriminator_entries(standard, binding)?;
        let mut discriminator = *discriminators
            .first()
            .ok_or_else(|| invalid(concept, "variant has no discriminator"))?;
        discriminator.flat_memory = entry.flat_memory;
        check_passive(standard, &[discriminator.range()])?;
        let discriminator_code = raw(&discriminator, view, concept)?;
        binding
            .variants
            .iter()
            .find(|case| case.when == discriminator_code)
            .ok_or_else(|| {
                invalid(
                    concept,
                    format!("unknown discriminator code {discriminator_code}"),
                )
            })?
            .entries
    };
    entries
        .iter()
        .copied()
        .find(|entry| match entry.code {
            EntryCode::Single(value) => code == value,
            EntryCode::Range { start, end } => (start..=end).contains(&code),
        })
        .ok_or_else(|| invalid(concept, format!("unknown enumeration code 0x{code:X}")))
}
pub(super) fn trim(bytes: &[u8]) -> &[u8] {
    let len = bytes
        .iter()
        .rposition(|&b| b != b' ' && b != 0)
        .map_or(0, |i| i + 1);
    &bytes[..len]
}
fn decode(
    standard: Standard,
    binding: &Binding,
    entry: &FieldEntry<'_>,
    view: &Snapshot,
) -> Result<Option<Value>, XcvrError> {
    let concept = binding.concept;
    let value = match (concept.kind(), entry.row.kind) {
        (ConceptKind::Text, FieldKind::Ascii) => {
            let supplied = bytes(view, entry.range())?;
            let trimmed = trim(&supplied);
            if trimmed.is_empty() {
                return Ok(None);
            }
            Value::Text(String::from_utf8_lossy(trimmed).into_owned())
        }
        (ConceptKind::Text, FieldKind::Bytes) => Value::Text(
            bytes(view, entry.range())?
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(":"),
        ),
        (ConceptKind::Count, FieldKind::Ascii) => {
            let supplied = bytes(view, entry.range())?;
            let trimmed = trim(&supplied);
            if trimmed.is_empty() {
                return Ok(None);
            }
            if !trimmed.iter().all(u8::is_ascii_digit) {
                return Err(invalid(
                    concept,
                    format!("expected decimal digits in bytes {supplied:02X?}"),
                ));
            }
            let number = trimmed
                .iter()
                .try_fold(0u64, |n, &b| {
                    n.checked_mul(10)?.checked_add(u64::from(b - b'0'))
                })
                .ok_or_else(|| {
                    invalid(
                        concept,
                        format!("decimal overflow in bytes {supplied:02X?}"),
                    )
                })?;
            // The sole concept-specific wire rule: the vocabulary defines a full
            // year as 2000 plus the two-digit date_code.year.
            Value::Count(if concept == Concept::DateCodeYear {
                2000 + number
            } else {
                number
            })
        }
        (ConceptKind::Count, _) => Value::Count(raw(entry, view, concept)?),
        (ConceptKind::Quantity, _) => {
            let decoded = if binding.cmis_smf.is_some() {
                cmis_smf_metres(standard, binding, entry, view)?
            } else {
                quantity(binding, entry, view)?
            };
            return Ok(decoded.map(|value| {
                if concept.unit() == Some(Unit::DBm) {
                    Value::Dbm(Dbm::Value(value))
                } else {
                    Value::Quantity(value)
                }
            }));
        }
        (ConceptKind::Enumeration, _) => {
            let found = enum_entry(standard, binding, entry, view)?;
            let unified = match found.unified {
                Some(Counterpart::Value(name)) => Some(name),
                Some(Counterpart::None) => None,
                None => {
                    return Err(invalid(
                        concept,
                        "enumeration entry has no unified declaration",
                    ))
                }
            };
            Value::Enumeration {
                name: found.name.into(),
                unified,
            }
        }
        _ => return Err(not_decoded(concept)),
    };
    Ok(Some(value))
}
/// Decode supported identity members; missing members remain `None`.
pub fn identity(standard: Standard, view: &Snapshot) -> Result<Identity, XcvrError> {
    identity_with_layout(standard, view, None)
}
pub(crate) fn identity_with_layout(
    standard: Standard,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Identity, XcvrError> {
    let values = area_values(Area::Identity, standard, view, flat_memory)?;
    Identity::from_values(standard, values).map_err(|e| invalid(e.concept, e.detail))
}
pub(crate) fn media_with_layout(
    standard: Standard,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Media, XcvrError> {
    let values = area_values(Area::Media, standard, view, flat_memory)?;
    Media::from_values(standard, values).map_err(|e| invalid(e.concept, e.detail))
}

fn area_values(
    area: Area,
    standard: Standard,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Vec<(Concept, Value)>, XcvrError> {
    let mut values = Vec::new();
    let mut supported = false;
    for &concept in area.concepts().iter().filter(|c| {
        (c.kind() != ConceptKind::Record || c.is_list()) && !media::application_member(**c)
    }) {
        if concept == Concept::Applications {
            view.validate().map_err(input)?;
            let bindings = bound(standard)?;
            if media::bound(standard, bindings) {
                supported = true;
                if let Some(value) = media::value(standard, bindings, view, flat_memory, false)? {
                    values.push((concept, value));
                }
            }
            continue;
        }
        match supports_with_layout(standard, concept, view, flat_memory, |_| false) {
            Ok(Support::Unsupported(
                Reason::FamilyHasNone | Reason::RevisionHasNone | Reason::NotAdvertised,
            )) => continue,
            Err(e) if e.kind() == ErrorKind::NotSupplied => {
                supported = true;
                continue;
            }
            Err(e) => return Err(e),
            _ => supported = true,
        }
        match get_with_layout(standard, concept, view, flat_memory) {
            Ok(value) => values.push((concept, value)),
            Err(e) if e.kind() == ErrorKind::NotSupplied => {}
            Err(e) => return Err(e),
        }
    }
    if !supported {
        return Err(XcvrError::new(
            ErrorKind::Unsupported,
            Some(area.name().into()),
            format!("The module does not support {}.", area.name()),
        ));
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    //! No identity binding has variants today, so the variants staging is
    //! exercised through a binding built over real CMIS rows: the per-application
    //! media interface code (lower memory bytes 87, 91, ...) whose meaning depends
    //! on MediaType (byte 85), as the schema's `variants:` block states.
    use super::*;
    use openxcvr_core::rev::Rev;
    use openxcvr_core::types::management::*;

    static UNCONDITIONAL: openxcvr_core::field_catalog::FieldPresence =
        openxcvr_core::field_catalog::FieldPresence::Unconditional;

    static CASES: &[VariantCase] = &[VariantCase {
        when: 1,
        enum_ref: Some("Sff8024MmfMediaInterface"),
        entries: &[],
    }];
    static MEDIA_INTERFACE: Binding = Binding {
        concept: Concept::FormFactor,
        role: None,
        page_id: "CmisLowerMemory",
        field: "media_interface_id_app",
        presence: &UNCONDITIONAL,
        lsb: None,
        omit_raw: &[],
        omit_storage_byte: None,
        cmis_smf: None,
        evidence: &[],
        entries: &[],
        discriminator: Some("media_type"),
        variants: CASES,
    };

    fn standard() -> Standard {
        Standard {
            family: Family::Cmis,
            reported_revision: 0x53,
            decoded_revision: Rev::CMIS_5_3,
            assumed: false,
        }
    }

    fn view(parts: &[(u8, &[u8])]) -> Snapshot {
        let mut view = Snapshot {
            validity_interval: (MonoTime(0), MonoTime(1)),
            generation: ModuleGeneration(1),
            epoch: CacheEpoch(2),
            ranges: vec![],
        };
        for &(offset, bytes) in parts {
            view.ranges.push(RangeObservation {
                range: range(offset, bytes.len() as u16),
                outcome: RangeOutcome::Bytes(bytes.to_vec()),
                stamp: ObservationStamp {
                    generation: view.generation,
                    epoch: view.epoch,
                    started_at: MonoTime(0),
                    completed_at: MonoTime(1),
                    source: ObservationSource::Supplied,
                    freshness: Freshness::Fresh,
                    consumed_effects: vec![],
                },
                requester: ReadRequester::PassiveInspection,
            });
        }
        view
    }

    fn planned(parts: &[(u8, &[u8])]) -> Vec<(u8, u16)> {
        plan_bindings(standard(), &[&MEDIA_INTERFACE], &view(parts))
            .expect("plan")
            .reads
            .iter()
            .map(|r| (r.range.offset, r.range.len))
            .collect()
    }

    #[test]
    fn the_discriminator_is_planned_before_variant_data() {
        // Lower memory bytes 0..=2 hold the identifier, the CMIS revision 5.3
        // and the memory model; nothing else is supplied.
        let plan = planned(&[(0, &[0x18, 0x53, 0x00])]);
        assert_eq!(plan, vec![(85, 1)], "{plan:?}");
    }

    #[test]
    fn supplied_variant_data_still_needs_its_discriminator() {
        // The data byte (application 1, byte 87) is supplied, MediaType is not:
        // decoding cannot proceed, so the plan is not empty.
        let plan = planned(&[(0, &[0x18, 0x53, 0x00]), (87, &[0x02])]);
        assert_eq!(plan, vec![(85, 1)], "{plan:?}");
    }

    #[test]
    fn a_supplied_discriminator_leaves_only_the_data() {
        let plan = planned(&[(0, &[0x18, 0x53, 0x00]), (85, &[0x01])]);
        assert_eq!(plan, vec![(87, 1)], "{plan:?}");
        assert!(planned(&[(0, &[0x18, 0x53, 0x00]), (85, &[0x01]), (87, &[0x02])]).is_empty());
    }

    #[test]
    fn a_bare_discriminator_names_a_row_of_the_binding_page() {
        let rows = discriminator_entries(standard(), &MEDIA_INTERFACE).expect("resolves");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name(), "media_type");
        assert_eq!(rows[0].range().offset, 85);
    }

    #[test]
    fn a_qualified_discriminator_names_a_row_of_another_page() {
        // `<page schema id>.<row>`, as SFF-8472's A2h calibrated readings
        // name A0h's ExternallyCalibrated bit (A0h byte 92).
        static CALIBRATED: Binding = Binding {
            page_id: "page_a2h_diagnostics_base",
            discriminator: Some("page_a0h_base_memory.externally_calibrated"),
            ..MEDIA_INTERFACE
        };
        let sfp = Standard {
            family: Family::Sff8472,
            reported_revision: 0x08,
            decoded_revision: Rev::SFF8472_12_4,
            assumed: false,
        };
        let rows = discriminator_entries(sfp, &CALIBRATED).expect("resolves");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name(), "externally_calibrated");
        assert_eq!(rows[0].range().offset, 92);
    }

    #[test]
    fn capability_plan_stops_after_advertisements_even_when_advertised() {
        let qsfp = Standard {
            family: Family::Sff8636,
            reported_revision: 0x0a,
            decoded_revision: Rev::SFF8636_2_12,
            assumed: false,
        };
        let clei = Some(Request::Concept(Concept::Clei));
        let mut snapshot = view(&[(1, &[0x0a])]);
        let planned = |request, snapshot: &Snapshot| {
            capability_plan(qsfp, request, snapshot)
                .unwrap()
                .reads
                .into_iter()
                .map(|r| r.range)
                .collect::<Vec<_>>()
        };
        // Rev 2.12: byte 195 advertises Page 02h, then byte 129 advertises CLEI.
        // Byte 130 is the connector advertisement for OM reach; byte 147 is
        // transmitter technology for wavelength and that reach. Neither plan
        // reads an OM length or the wavelength word.
        assert_eq!(planned(clei, &snapshot), [range(195, 1)]);
        assert_eq!(
            planned(None, &snapshot),
            [range(130, 1), range(147, 1), range(195, 1)]
        );
        snapshot.ranges.extend(view(&[(195, &[0x80])]).ranges);
        assert_eq!(planned(clei, &snapshot), [range(129, 1)]);
        // Bytes 129 and 130 are adjacent advertisements, so the plan reads them together.
        assert_eq!(planned(None, &snapshot), [range(129, 2), range(147, 1)]);
        for outcome in [
            RangeOutcome::Bytes(vec![0]),
            RangeOutcome::Bytes(vec![0x10]),
            RangeOutcome::Absent,
        ] {
            let mut ad = view(&[(129, &[0])]).ranges.remove(0);
            ad.outcome = outcome;
            snapshot.ranges.push(ad);
            assert!(planned(clei, &snapshot).is_empty());
            assert_eq!(planned(None, &snapshot), [range(130, 1), range(147, 1)]);
            // LC plus 850 nm VCSEL advertises OM reach and wavelength. The
            // capability plan still stops before bytes 143–146 and 186–187.
            snapshot
                .ranges
                .extend(view(&[(130, &[0x07]), (147, &[0x00])]).ranges);
            assert!(planned(None, &snapshot).is_empty());
            snapshot.ranges.truncate(2);
        }
    }

    #[test]
    fn capability_plan_unconditional_and_unbound_requests_never_read_data() {
        let snapshot = view(&[(1, &[0x53])]);
        for request in [
            Some(Request::Area(Area::Identity)),
            Some(Request::Concept(Concept::VendorName)),
        ] {
            assert!(capability_plan(standard(), request, &snapshot)
                .unwrap()
                .reads
                .is_empty());
        }
        let sfp = Standard {
            family: Family::Sff8472,
            reported_revision: 0x09,
            decoded_revision: Rev::SFF8472_12_4,
            assumed: false,
        };
        assert!(
            capability_plan(sfp, Some(Request::Concept(Concept::Clei)), &view(&[]))
                .unwrap()
                .reads
                .is_empty()
        );
    }

    #[test]
    fn cmis_full_capabilities_need_only_applicable_advertisement_gates() {
        let planned = |parts: &[(u8, &[u8])]| {
            capability_plan(standard(), None, &view(parts))
                .unwrap()
                .reads
                .into_iter()
                .map(|r| r.range)
                .collect::<Vec<_>>()
        };
        // Revision, memory model, and media type. Cable length needs media
        // type even before the memory model is known. Connector 203 is staged
        // only after an optical media code, and never widens onto byte 202
        // or Page 01h lengths. Paged modules need the banks advertisement
        // for media_lane_count. Capability must not acquire its payload.
        let covered = |parts: &[(u8, &[u8])]| {
            planned(parts)
                .into_iter()
                .flat_map(|range| {
                    (u32::from(range.offset)..range.end())
                        .map(move |offset| (range.page, offset as u8))
                })
                .collect::<Vec<_>>()
        };
        let forbid = |parts: &[(u8, &[u8])]| {
            let bytes = covered(parts);
            assert!(
                bytes.iter().all(|&(page, offset)| {
                    !((page == 0 && matches!(offset, 202 | 210))
                        || (page == 1 && (132..=137).contains(&offset)))
                }),
                "{bytes:?}"
            );
        };
        assert_eq!(planned(&[]), [range(2, 1), range(85, 1), range(1, 1)]);
        forbid(&[]);
        assert_eq!(planned(&[(1, &[0x53])]), [range(2, 1), range(85, 1)]);
        forbid(&[(1, &[0x53])]);
        // Flat memory excludes paged optical pages. Cable qualification still
        // needs the media selector and does not read the length byte.
        assert_eq!(planned(&[(1, &[0x53, 0x80])]), [range(85, 1)]);
        forbid(&[(1, &[0x53, 0x80])]);
        let banks = Range {
            page: 1,
            ..range(142, 1)
        };
        assert_eq!(planned(&[(1, &[0x53, 0x00])]), [range(85, 1), banks]);
        forbid(&[(1, &[0x53, 0x00])]);
        let connector = Range {
            address: 0x50,
            bank: 0,
            page: 0,
            offset: 203,
            len: 1,
        };
        assert_eq!(
            planned(&[(1, &[0x53, 0x00]), (85, &[0x02])]),
            [connector, banks]
        );
        forbid(&[(1, &[0x53, 0x00]), (85, &[0x02])]);
        assert_eq!(
            planned(&[(1, &[0x53, 0x00]), (85, &[0x01])]),
            [connector, banks]
        );
    }

    #[test]
    fn synthetic_cmis_concept_binding_uses_the_shared_page_gate() {
        // No current CMIS identity concept occupies a conditional page.
        // Exercise the generic binding engine with an explicit synthetic
        // binding, without adding an invented production concept mapping.
        static BINDING: Binding = Binding {
            concept: Concept::Clei,
            role: None,
            page_id: "CmisPage2FhVdmAdvertisement",
            field: "power_saving_support",
            presence: &UNCONDITIONAL,
            lsb: None,
            omit_raw: &[],
            omit_storage_byte: None,
            cmis_smf: None,
            evidence: &[],
            entries: &[],
            discriminator: None,
            variants: &[],
        };
        let resolved = entries(standard(), &BINDING).unwrap();
        let mut snapshot = view(&[(1, &[0x53])]);
        let first = plan_bindings(standard(), &[&BINDING], &snapshot).unwrap();
        assert_eq!(first.reads.len(), 1);
        assert_eq!(first.reads[0].range.page, 1);
        let ad = first.reads[0].range;
        for advertised in [false, true] {
            let mut advertisement = view(&[(ad.offset, &[if advertised { 0xff } else { 0 }])])
                .ranges
                .remove(0);
            advertisement.range = ad;
            snapshot.ranges.push(advertisement);
            let support =
                entry_support(&resolved[0], &BINDING, &snapshot, &[], &|_| false).unwrap();
            assert_eq!(
                support,
                if advertised {
                    Support::Supported
                } else {
                    Support::Unsupported(Reason::NotAdvertised)
                }
            );
            let plan = plan_bindings(standard(), &[&BINDING], &snapshot).unwrap();
            assert_eq!(plan.reads.iter().any(|r| r.range.page == 0x2f), advertised);
            snapshot.ranges.pop();
        }
    }

    #[test]
    fn a_declined_operand_cannot_plan_through_an_overlapping_binding() {
        use openxcvr_core::field_catalog::{FieldLoc, FieldPresence, PrerequisiteEquals};
        static DISAGREES: FieldPresence = FieldPresence::Equals(PrerequisiteEquals {
            field: "revision",
            loc: FieldLoc {
                address: 0x50,
                page: 0,
                offset: 1,
                len: 1,
            },
            banked: false,
            kind: FieldKind::U8,
            bit_offset: 0,
            bit_width: 8,
            expected: 0x52,
            content_switch: None,
        });
        let value = Binding {
            concept: Concept::ReachCableAdditional,
            role: Some(Role::Value),
            ..MEDIA_INTERFACE // would stage discriminator byte 85 before byte 87
        };
        let scale = Binding {
            role: Some(Role::Scale),
            presence: &DISAGREES,
            ..value
        };
        let other = Binding {
            discriminator: None,
            variants: &[],
            ..MEDIA_INTERFACE
        };
        let snapshot = view(&[(0, &[0x18, 0x53, 0x00])]);
        assert!(plan_bindings(standard(), &[&value, &scale], &snapshot)
            .unwrap()
            .reads
            .is_empty());
        let plan = plan_bindings(standard(), &[&value, &scale, &other], &snapshot).unwrap();
        assert_eq!(
            plan.reads.iter().map(|p| p.range).collect::<Vec<_>>(),
            [range(87, 1)]
        );
    }
}
