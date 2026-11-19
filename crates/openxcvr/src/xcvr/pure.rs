//! Pure planning and identity decoding over caller-owned [`Snapshot`]s. A snapshot
//! carries the module generation and cache epoch used for every byte extraction;
//! no second byte store, clock, transport or cache is owned here. An observed
//! unavailable range is answered and is never scheduled again.
//!
//! `Standard` is the caller's decided revision. The shared observation planner's
//! dependency/effect engine is reused without its legacy revision gate: that gate
//! intentionally refuses assumptions (and ambiguous SFF compliance codes). Numeric
//! observation likewise receives an entry without a second CMIS revision probe.
//! Legacy observation, detection, constructors and catalogs retain their gates.
use super::{revision, ErrorKind, OpenOptions, XcvrError};
use crate::catalog::{self, FieldEntry, FieldKind, FieldQuery, LaneSelection};
use crate::generated::unified::{self as tables, *};
use crate::observation::{
    field_effect_refusal, field_read_prelude, field_read_prerequisites,
    field_read_remaining_decoded, restrictive_effect, FieldAdmissionReason, FieldPlanRefusalReason,
    PlannedRead,
};
use openxcvr_core::observation::{
    evaluate_presence, observe_field, FieldValue, ObserveOptions, PresenceOutcome,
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
fn invalid(concept: Concept, detail: impl std::fmt::Display) -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidData,
        Some(concept.name().into()),
        format!("Invalid data for {}: {detail}.", concept.name()),
    )
}
fn bytes(view: &Snapshot, range: Range) -> Result<Vec<u8>, XcvrError> {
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
fn read(range: Range, purpose: &'static str) -> PlannedRead {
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
fn discriminator_entries(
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
    read_plan_with_layout(standard, request, view, None)
}
pub(crate) fn read_plan_with_layout(
    standard: Standard,
    request: Request,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<ReadPlan, XcvrError> {
    view.validate().map_err(input)?;
    let requested = bound(standard)?
        .iter()
        .filter(|b| matches(request, b.concept))
        .collect::<Vec<_>>();
    plan_bindings_with_layout(standard, &requested, view, flat_memory)
}

/// Plan only unanswered advertisement prerequisites (and the shared family
/// gate), never discriminators or data rows. `None` requests all capabilities;
/// `Some` limits the plan to one concept or area. Unbound requests need no reads.
pub fn capability_plan(
    standard: Standard,
    request: Option<Request>,
    view: &Snapshot,
) -> Result<ReadPlan, XcvrError> {
    capability_plan_with_layout(standard, request, view, None)
}
pub(crate) fn capability_plan_with_layout(
    standard: Standard,
    request: Option<Request>,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<ReadPlan, XcvrError> {
    view.validate().map_err(input)?;
    let requested = bound(standard)?
        .iter()
        .filter(|b| request.is_none_or(|r| matches(r, b.concept)))
        .collect::<Vec<_>>();
    let resolved = resolve_bindings(standard, &requested, flat_memory)?;
    let reads = if resolved.is_empty() {
        Vec::new()
    } else {
        advertisement_reads(standard, &resolved, view)?
    };
    check_passive(standard, &reads.iter().map(|r| r.range).collect::<Vec<_>>())?;
    Ok(ReadPlan {
        standard: Some(standard),
        reads,
    })
}

fn resolve_bindings(
    standard: Standard,
    requested: &[&Binding],
    flat_memory: Option<bool>,
) -> Result<Vec<FieldEntry<'static>>, XcvrError> {
    let mut resolved = Vec::new();
    for binding in requested {
        resolved.extend(entries(standard, binding)?);
    }
    for entry in &mut resolved {
        entry.flat_memory = flat_memory;
    }
    Ok(resolved)
}

pub(super) fn advertisement_reads(
    standard: Standard,
    resolved: &[FieldEntry<'_>],
    view: &Snapshot,
) -> Result<Vec<PlannedRead>, XcvrError> {
    let mut prelude =
        field_read_prerequisites(resolved, view, view.generation, view.epoch).map_err(input)?;
    // The decided standard still needs the shared family byte, but not
    // any unproved page prerequisites from the legacy first round.
    prelude
        .reads
        .push(read(revision_range(standard.family), "revision"));
    if let Some(refusal) = prelude.refusals.into_iter().next() {
        return Err(effect_error(refusal.reason, "Use latched_flags() instead."));
    }
    Ok(unanswered(prelude.reads, view))
}

/// The staged plan for the given bindings: advertisement bytes, then the
/// discriminator of every admitted variants binding, then data.
#[cfg(test)]
fn plan_bindings(
    standard: Standard,
    requested: &[&Binding],
    view: &Snapshot,
) -> Result<ReadPlan, XcvrError> {
    plan_bindings_with_layout(standard, requested, view, None)
}
fn plan_bindings_with_layout(
    standard: Standard,
    requested: &[&Binding],
    view: &Snapshot,
    flat_memory: Option<bool>,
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
    for entry in &resolved {
        if let Some(reason) = field_effect_refusal(catalog, entry, false) {
            return Err(effect_error(
                reason,
                "Use field_clearing(name, lane) or latched_flags() for state-changing reads.",
            ));
        }
    }
    let mut reads = advertisement_reads(standard, &resolved, view)?;
    if reads.is_empty() {
        let remaining = field_read_remaining_decoded(
            standard.family,
            standard.decoded_revision,
            &resolved,
            view,
            view.generation,
            view.epoch,
        )
        .map_err(input)?;
        for refusal in remaining.refusals {
            if let FieldAdmissionReason::Effect(reason) = refusal.reason {
                return Err(effect_error(reason, "Use latched_flags() instead."));
            }
        }
        let mut discriminator_reads = Vec::new();
        for binding in requested {
            // Only an admitted concept needs its binding discriminator. The
            // planner lists every admitted entry's own range in
            // `remaining.reads` whether or not the view already holds it, so
            // supplied data still plans its discriminator. Reuse both catalog
            // planning rounds for that row too, rather than guessing its
            // offset, width, presence prerequisites or read effects.
            if !entries(standard, binding)?
                .iter()
                .any(|e| remaining.reads.iter().any(|r| r.range.contains(e.range())))
            {
                continue;
            }
            let disc = discriminator_entries(standard, binding)?;
            if disc.is_empty() {
                continue;
            }
            let prelude = field_read_prelude(standard.family, standard.decoded_revision, &disc)
                .map_err(input)?;
            if let Some(refusal) = prelude.refusals.first() {
                return Err(effect_error(refusal.reason, "Use latched_flags() instead."));
            }
            let needed = unanswered(prelude.reads, view);
            if !needed.is_empty() {
                discriminator_reads.extend(needed);
                continue;
            }
            let plan = field_read_remaining_decoded(
                standard.family,
                standard.decoded_revision,
                &disc,
                view,
                view.generation,
                view.epoch,
            )
            .map_err(input)?;
            for refusal in plan.refusals {
                if let FieldAdmissionReason::Effect(reason) = refusal.reason {
                    return Err(effect_error(reason, "Use latched_flags() instead."));
                }
            }
            discriminator_reads.extend(plan.reads);
        }
        // Calibration discriminator dependencies are also furnished by the
        // existing planner, independently of enumeration binding discriminators.
        discriminator_reads.extend(
            resolved
                .iter()
                .filter_map(|entry| {
                    entry
                        .row
                        .discriminator
                        .as_ref()
                        .map(|d| read(d.loc.range(entry.bank), d.field))
                })
                .filter(|d| remaining.reads.iter().any(|r| r.range.contains(d.range))),
        );
        reads = unanswered(discriminator_reads, view);
        if reads.is_empty() {
            reads = unanswered(remaining.reads, view);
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
    let relevant: Vec<_> = bindings
        .iter()
        .filter(|b| matches(Request::Concept(concept), b.concept))
        .collect();
    if relevant.is_empty() {
        let in_family = tables::FAMILIES
            .iter()
            .filter(|f| f.family == standard.family)
            .flat_map(|f| f.revisions)
            .flat_map(|r| r.bindings)
            .any(|b| matches(Request::Concept(concept), b.concept));
        return Ok(Support::Unsupported(if in_family {
            Reason::RevisionHasNone
        } else {
            Reason::FamilyHasNone
        }));
    }
    let mut reason = None;
    for binding in relevant {
        let discriminators = discriminator_entries(standard, binding)?;
        for mut entry in entries(standard, binding)? {
            entry.flat_memory = flat_memory;
            let support = entry_support(&entry, view, &discriminators, &known_absent)?;
            if support == Support::Supported && concept.kind() == ConceptKind::Record {
                return Ok(support);
            }
            if let Support::Unsupported(r) = support {
                reason = Some(r);
            }
        }
    }
    Ok(reason.map_or(Support::Supported, Support::Unsupported))
}
fn entry_support(
    entry: &FieldEntry<'_>,
    view: &Snapshot,
    discriminators: &[FieldEntry<'_>],
    known_absent: &impl Fn(Range) -> bool,
) -> Result<Support, XcvrError> {
    match evaluate_presence(entry, view, view.generation, view.epoch) {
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
            ))
        }
        PresenceOutcome::Effect(effect) => {
            return Err(effect_error(
                match effect {
                    openxcvr_core::types::management::ReadEffect::WriteOnly => {
                        FieldPlanRefusalReason::WriteOnly
                    }
                    openxcvr_core::types::management::ReadEffect::ClearOnRead => {
                        FieldPlanRefusalReason::ClearOnRead
                    }
                    _ => FieldPlanRefusalReason::AcknowledgeOnRead,
                },
                "Use an explicitly authorized read instead.",
            ))
        }
        PresenceOutcome::Invalid => return Err(input("invalid presence prerequisite")),
    }
    // Check payload extent only after admission, so missing data cannot
    // mask a negative or missing advertisement.
    let unavailable = |range| known_absent(range) || unavailable(view, range);
    if unavailable(entry.range())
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
    if concept.kind() == ConceptKind::Record {
        return get_record(standard, concept, view, flat_memory);
    }
    match supports_with_layout(standard, concept, view, flat_memory, |_| false)? {
        Support::Supported => get_leaf(standard, concept, view),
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
            Ok(Support::Supported) => get_leaf(standard, member, view),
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

fn get_leaf(standard: Standard, concept: Concept, view: &Snapshot) -> Result<Value, XcvrError> {
    if concept.cardinality() == Cardinality::Lane
        || concept.is_list()
        || concept.composite().is_some()
    {
        return Err(not_decoded(concept));
    }
    let binding = bound(standard)?
        .iter()
        .find(|b| b.concept == concept)
        .ok_or_else(|| not_decoded(concept))?;
    let resolved = entries(standard, binding)?;
    let entry = resolved
        .first()
        .ok_or_else(|| invalid(concept, "binding resolved no row"))?;
    check_passive(standard, &[entry.range()])?;
    decode(standard, binding, entry, view)?.ok_or_else(|| missing(concept.name()))
}
fn not_decoded(concept: Concept) -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidRequest,
        Some(concept.name().into()),
        format!("{} is not decoded yet.", concept.name()),
    )
}
fn raw(entry: &FieldEntry<'_>, view: &Snapshot, concept: Concept) -> Result<u64, XcvrError> {
    // The caller's Standard has already decided the revision, including assumptions.
    let entry = FieldEntry {
        revision_probe: None,
        ..*entry
    };
    bytes(view, entry.range())?;
    match observe_field(
        &entry,
        view,
        view.generation,
        view.epoch,
        &ObserveOptions::default(),
    )
    .value
    {
        Some(FieldValue::Raw(code)) => Ok(code),
        _ => Err(invalid(concept, "catalog row did not decode a raw code")),
    }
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
        (ConceptKind::Enumeration, _) => {
            let code = raw(entry, view, concept)?;
            let entries = if binding.variants.is_empty() {
                binding.entries
            } else {
                let discriminators = discriminator_entries(standard, binding)?;
                let discriminator = discriminators
                    .first()
                    .ok_or_else(|| invalid(concept, "variant has no discriminator"))?;
                check_passive(standard, &[discriminator.range()])?;
                let discriminator_code = raw(discriminator, view, concept)?;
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
            let found = entries
                .iter()
                .find(|entry| match entry.code {
                    EntryCode::Single(value) => code == value,
                    EntryCode::Range { start, end } => (start..=end).contains(&code),
                })
                .ok_or_else(|| invalid(concept, format!("unknown enumeration code 0x{code:X}")))?;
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
    let mut values = Vec::new();
    let mut supported = false;
    for &concept in Area::Identity
        .concepts()
        .iter()
        .filter(|c| c.kind() != ConceptKind::Record)
    {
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
            Some("identity".into()),
            "The module does not support identity.",
        ));
    }
    Identity::from_values(standard, values).map_err(|e| invalid(e.concept, e.detail))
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
        let request = Some(Request::Concept(Concept::Clei));
        let mut snapshot = view(&[(1, &[0x0a]), (195, &[0x80])]);
        let plan = capability_plan(qsfp, request, &snapshot).unwrap();
        assert_eq!(
            plan.reads.iter().map(|r| r.range).collect::<Vec<_>>(),
            [range(129, 1)]
        );
        for outcome in [
            RangeOutcome::Bytes(vec![0]),
            RangeOutcome::Bytes(vec![0x10]),
            RangeOutcome::Absent,
        ] {
            let mut ad = view(&[(129, &[0])]).ranges.remove(0);
            ad.outcome = outcome;
            snapshot.ranges.push(ad);
            assert!(capability_plan(qsfp, request, &snapshot)
                .unwrap()
                .reads
                .is_empty());
            assert!(capability_plan(qsfp, None, &snapshot)
                .unwrap()
                .reads
                .is_empty());
            snapshot.ranges.pop();
        }
    }

    #[test]
    fn capability_plan_unconditional_and_unbound_requests_never_read_data() {
        let snapshot = view(&[(1, &[0x53])]);
        for request in [
            None,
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
        let plan = capability_plan(standard(), None, &view(&[])).unwrap();
        assert_eq!(
            plan.reads.iter().map(|r| r.range).collect::<Vec<_>>(),
            [range(1, 1)]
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
            let support = entry_support(&resolved[0], &snapshot, &[], &|_| false).unwrap();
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
}
