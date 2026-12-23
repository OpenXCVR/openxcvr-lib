//! Pure planning and decoding over caller-owned [`Snapshot`]s. A snapshot
//! carries the module generation and cache epoch used for every byte extraction;
//! no second byte store, clock, transport or cache is owned here. An observed
//! unavailable range is answered and is never scheduled again.
//!
//! `Standard` is the caller's decided revision. The shared observation planner's
//! dependency/effect engine is reused without its legacy revision gate: that gate
//! intentionally refuses assumptions (and ambiguous SFF compliance codes). Numeric
//! observation likewise receives an entry without a second CMIS revision probe.
//! Basic observation, legacy detection, constructors and catalogs retain
//! their respective revision gates.
use super::{
    compose::{combine, Declaration, Operand},
    diagnostics, firmware, health, media, monitoring, readings, revision, ErrorKind, OpenOptions,
    XcvrError,
};
use crate::catalog::{self, FieldEntry, FieldKind, FieldQuery, LaneSelection};
use crate::engine::{
    coalesce_field_reads, field_effect_refusal, field_read_prerequisites_with,
    range_is_qualified_passive, restrictive_effect, FieldPlanRefusalReason, PlannedRead,
};
use crate::generated::unified::{self as tables, *};
use crate::observation::{
    self, field_read_remaining_decoded, BasicObservations, BasicPlanError, FieldAdmissionReason,
    ObservationError,
};
use openxcvr_core::observation::{
    evaluate_presence_strict, evaluate_presence_with, field_raw_code, observe_field,
    FieldObservation, FieldValue, ObservationState, ObserveOptions, PresenceOutcome,
};
use openxcvr_core::types::management::{supplied_bytes, ByteView, InputError, Range, Snapshot};
use openxcvr_core::Family;

pub use super::controls::{
    control_plan, control_read_plan, plan_application_provision, plan_low_power, plan_reset,
    plan_tx_disable,
};

/// A request for one concept (including a record), or a complete area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// One named concept.
    Concept(Concept),
    /// Every leaf in an area.
    Area(Area),
}
/// The next acquisition round. Empty means the supplied view answers it.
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
pub(super) fn missing(subject: &str) -> XcvrError {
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
    bytes_from(view, range, view.generation, view.epoch)
}

fn bytes_from(
    view: &impl ByteView,
    range: Range,
    generation: openxcvr_core::types::management::ModuleGeneration,
    epoch: openxcvr_core::types::management::CacheEpoch,
) -> Result<Vec<u8>, XcvrError> {
    supplied_bytes(view, range, generation, epoch).map_err(|e| match e {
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
fn verify_identifier(standard: Standard, identifier: u8) -> Result<(), XcvrError> {
    // Routing depends on the identifier alone, not on byte 1.
    if revision::family(identifier, 0) != Ok(standard.family) {
        return Err(input(format_args!(
            "identifier 0x{identifier:02X} does not route to {:?}",
            standard.family
        )));
    }
    Ok(())
}

fn verify_revision(standard: Standard, reported: u8) -> Result<(), XcvrError> {
    if reported != standard.reported_revision {
        return Err(input(format_args!(
            "reported revision 0x{reported:02X} differs from the opened revision 0x{:02X}",
            standard.reported_revision
        )));
    }
    Ok(())
}

pub(super) fn verify_standard(standard: Standard, view: &Snapshot) -> Result<(), XcvrError> {
    verify_identifier(standard, bytes(view, range(0, 1))?[0])?;
    verify_revision(standard, bytes(view, revision_range(standard.family))?[0])
}

pub(crate) fn verify_standard_if_present(
    standard: Standard,
    view: &Snapshot,
) -> Result<(), XcvrError> {
    verify_header_if_present(standard, |range| bytes(view, range))
}

pub(super) fn verify_indexed_header_if_present(
    standard: Standard,
    observed: &super::indexed::Observed<'_, '_>,
) -> Result<(), XcvrError> {
    verify_header_if_present(standard, |range| {
        bytes_from(
            observed,
            range,
            observed.view.generation,
            observed.view.epoch,
        )
    })
}

fn verify_header_if_present(
    standard: Standard,
    bytes: impl Fn(Range) -> Result<Vec<u8>, XcvrError>,
) -> Result<(), XcvrError> {
    match bytes(range(0, 1)) {
        Ok(identifier) => verify_identifier(standard, identifier[0])?,
        Err(e) if e.kind() == ErrorKind::NotSupplied => (),
        Err(e) => return Err(e),
    }
    match bytes(revision_range(standard.family)) {
        Ok(reported) => verify_revision(standard, reported[0]),
        Err(e) if e.kind() == ErrorKind::NotSupplied => Ok(()),
        Err(e) => Err(e),
    }
}

/// Passive identity and revision verification plan for `Xcvr::verify_standard`.
/// Verifies the SFP family byte before addressing the non-adjacent A0h
/// compliance byte.
pub(super) fn standard_verification_plan(
    standard: Standard,
    view: &Snapshot,
) -> Result<ReadPlan, XcvrError> {
    let sfp = standard.family == Family::Sff8472;
    let mut reads = unanswered(
        [read(
            range(0, if sfp { 1 } else { 2 }),
            "identifier and revision",
        )],
        view,
    );
    if reads.is_empty() && sfp {
        verify_identifier(standard, bytes(view, range(0, 1))?[0])?;
        reads = unanswered([read(revision_range(standard.family), "revision")], view);
    }
    if reads.is_empty() {
        verify_standard(standard, view)?;
    }
    Ok(ReadPlan {
        standard: Some(standard),
        reads,
    })
}

pub(super) fn bound(standard: Standard) -> Result<&'static [Binding], XcvrError> {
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
fn basic_error(standard: Standard, kind: ErrorKind, detail: impl std::fmt::Display) -> XcvrError {
    XcvrError::new(
        kind,
        None,
        format!("Basic observation for {standard:?}: {detail}."),
    )
}

fn check_basic_standard(standard: Standard) -> Result<(), XcvrError> {
    // Check the engine's revision domain before unified validation so a
    // Standard outside that domain is Unsupported, not UnknownRevision.
    if !catalog::family_catalog(standard.family)
        .is_some_and(|catalog| catalog.supported_revs.contains(&standard.decoded_revision))
    {
        return Err(basic_error(
            standard,
            ErrorKind::Unsupported,
            "no basic observation engine for this family and revision",
        ));
    }
    bound(standard)?;
    if standard.assumed {
        return Err(basic_error(
            standard,
            ErrorKind::Unsupported,
            "basic observation requires a non-assumed revision",
        ));
    }
    Ok(())
}

// These qualifiers apply at the pure management seam. The older catalog
// observer (also mirrored by the C facade) remains a low-level field decoder.
fn basic_sff_advertisement(standard: Standard, name: &'static str) -> Option<FieldEntry<'static>> {
    let page = match standard.family {
        Family::Sff8636 => "Sff8636Page00hUpperAdministrative",
        Family::Sff8472 => "page_a0h_base_memory",
        _ => return None,
    };
    let query = FieldQuery {
        pattern: name,
        lane: LaneSelection::Unspecified,
        page: Some(page),
        bank: 0,
    };
    let mut entries = catalog::resolve(standard.decoded_revision, &query).ok()?;
    (entries.len() == 1).then(|| entries.remove(0))
}

fn supplied_flag(entry: &FieldEntry<'_>, view: &Snapshot) -> Option<bool> {
    field_raw_code(&bytes(view, entry.range()).ok()?, entry).map(|code| code != 0)
}

// SFF-8636 §§6.2.5 and 6.3.27, Table 6-24. The capability row and
// its passive qualification are in page-00h-upper-administrative-part-04.yaml.
// kmod 2f24ef92 is the parity reference: unknown is not disabled, nor enabled.
fn sff8636_tx_power_advertisement(standard: Standard) -> Option<FieldEntry<'static>> {
    let entry = basic_sff_advertisement(standard, "tx_power_monitoring_implemented")?;
    let catalog = catalog::family_catalog(standard.family)?;
    range_is_qualified_passive(catalog, standard.decoded_revision, entry.range()).then_some(entry)
}

// SFF-8472 §8.8, Table 8-5 (page-a0h-base-memory-part-02.yaml):
// a module requiring the legacy address change cannot use this direct plan.
fn sff8472_direct_ddm(standard: Standard, view: &Snapshot) -> Option<bool> {
    let entry = basic_sff_advertisement(standard, "address_change_required")?;
    supplied_flag(&entry, view).map(|required| !required)
}

/// Plan the next acquisition round for the lossless per-field view returned by
/// [`basic_observation`], not the normalized view returned by [`readings`].
///
/// Request unanswered ranges from [`observation::basic_read_prelude`] first.
/// Once the prelude is answered, use [`observation::basic_read_remaining`]
/// to plan the unanswered monitor ranges. Already answered ranges (including
/// unavailable bytes) are not retried. SFF-8636 TX power requires a positive
/// advertisement; SFF-8472 DDM only plans reads for direct A2h addressing.
/// This function does not perform I/O.
///
/// As with other pure calls, the supplied standard must be a consistent
/// revision decision. Unlike [`readings`], this call preserves the observation
/// engine's revision gate and returns `Unsupported` for assumed standards.
pub fn basic_observation_plan(standard: Standard, view: &Snapshot) -> Result<ReadPlan, XcvrError> {
    check_basic_standard(standard)?;
    view.validate().map_err(input)?;
    let map_error = |error| {
        let kind = match error {
            BasicPlanError::UnsupportedFamily(_)
            | BasicPlanError::UnsupportedRevision { .. }
            | BasicPlanError::ComplianceRefused { .. } => ErrorKind::Unsupported,
            BasicPlanError::PreludeMissing { .. } => ErrorKind::NotSupplied,
            _ => ErrorKind::InvalidData,
        };
        basic_error(standard, kind, error)
    };
    let mut reads = unanswered(
        observation::basic_read_prelude(standard.family, standard.decoded_revision)
            .map_err(map_error)?,
        view,
    );
    if reads.is_empty() {
        let mut remaining = observation::basic_read_remaining(
            standard.family,
            standard.decoded_revision,
            view,
            view.generation,
            view.epoch,
        )
        .map_err(map_error)?;
        match standard.family {
            Family::Sff8636 => {
                let advertisement = sff8636_tx_power_advertisement(standard);
                if advertisement
                    .as_ref()
                    .and_then(|entry| supplied_flag(entry, view))
                    != Some(true)
                {
                    remaining.retain(|read| read.purpose != "tx_power_lane");
                    if let Some(entry) = advertisement {
                        remaining.push(PlannedRead {
                            range: entry.range(),
                            purpose: entry.row.name,
                            optional: true,
                        });
                    }
                }
            }
            Family::Sff8472 if sff8472_direct_ddm(standard, view) != Some(true) => {
                remaining.clear()
            }
            _ => {}
        }
        reads = unanswered(remaining, view);
    }
    Ok(ReadPlan {
        standard: Some(standard),
        reads,
    })
}

/// Decode supplied bytes with [`observation::observe_basic`] and passive
/// defaults. The lossless per-field view retains the engine's states, values,
/// units and reported compliance, unlike the normalized [`readings`] view.
///
/// As with other pure calls, the supplied standard must be a consistent
/// revision decision. Unlike [`readings`], this call preserves the observation
/// engine's revision gate and returns `Unsupported` for assumed standards.
pub fn basic_observation(
    standard: Standard,
    view: &Snapshot,
) -> Result<BasicObservations, XcvrError> {
    check_basic_standard(standard)?;
    // Refuse an invalid view for every family, as basic_observation_plan does;
    // the SFF decode paths would otherwise report each field Invalid instead.
    view.validate().map_err(input)?;
    let mut result = observation::observe_basic(
        standard.family,
        standard.decoded_revision,
        view,
        view.generation,
        view.epoch,
        ObserveOptions::default(),
    )
    .map_err(|error| {
        let kind = match error {
            ObservationError::UnsupportedFamily(_)
            | ObservationError::UnsupportedRevision { .. } => ErrorKind::Unsupported,
            ObservationError::MissingRevisionByte => ErrorKind::NotSupplied,
            _ => ErrorKind::InvalidData,
        };
        basic_error(standard, kind, error)
    })?;
    // SFF-8472 address-change requirements gate acquisition in the plan,
    // not decoding of A2h data already supplied by the caller.
    if standard.family == Family::Sff8636 {
        let state = match sff8636_tx_power_advertisement(standard) {
            None => Some(ObservationState::UnsupportedField),
            Some(entry) => match supplied_flag(&entry, view) {
                None => Some(ObservationState::NotSupplied),
                Some(false) => Some(ObservationState::NotAdvertised),
                Some(true) => None,
            },
        };
        if let Some(state) = state {
            for lane in &mut result.lanes {
                let field = &mut lane.tx_power;
                if !matches!(field.state, ObservationState::UnsupportedRevision(_)) {
                    field.state = state;
                    field.value = None;
                    field.note = None;
                    field.presence_reasons.clear();
                }
            }
        }
    }
    Ok(result)
}

fn refuse_plan_only(area: Area) -> Result<(), XcvrError> {
    if area.is_plan_only() {
        return Err(XcvrError::new(
            ErrorKind::InvalidRequest,
            Some(area.name().into()),
            "Controls are not a read area; use a control plan call.",
        ));
    }
    Ok(())
}
fn request_area(request: Request) -> Area {
    match request {
        Request::Area(area) => area,
        Request::Concept(concept) => concept.area(),
    }
}
fn matches(request: Request, concept: Concept) -> bool {
    match request {
        Request::Area(area) => concept.area() == area,
        Request::Concept(wanted) => wanted == concept || concept.record() == Some(wanted),
    }
}
pub(super) fn entries(
    standard: Standard,
    binding: &Binding,
) -> Result<Vec<FieldEntry<'static>>, XcvrError> {
    let lane = match (
        binding.instance,
        binding.concept.cardinality(),
        binding.project_lane,
    ) {
        (Some((index, 0)), _, _) => LaneSelection::One(index),
        (Some(_), _, _) => LaneSelection::All,
        // The output lane is not a selector on the underlying family field.
        (_, _, Some(_)) => LaneSelection::Unspecified,
        (_, Cardinality::Lane, None) => LaneSelection::All,
        _ => LaneSelection::Unspecified,
    };
    let mut entries = catalog::resolve(
        standard.decoded_revision,
        &FieldQuery {
            pattern: binding.field,
            lane,
            page: Some(binding.page_id),
            bank: 0,
        },
    )
    .map_err(input)?;
    if binding.project_lane.is_some()
        && !matches!(entries.as_slice(), [entry] if entry.row.instances.is_none())
    {
        return Err(invalid(
            binding.concept,
            "projection requires one scalar source",
        ));
    }
    if let Some((first, step @ 1..)) = binding.instance {
        entries.retain_mut(|entry| {
            let Some(delta) = entry.lane.and_then(|index| index.checked_sub(first)) else {
                return false;
            };
            if delta % step != 0 {
                return false;
            }
            entry.lane = Some(1 + delta / step);
            true
        });
    }
    Ok(entries)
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
    if range.validate().is_err() || view.validate().is_err() {
        return false;
    }
    view.ranges.iter().any(|observation| {
        observation.bytes().is_none()
            && observation.range.address == range.address
            && observation.range.bank == range.bank
            && observation.range.page == range.page
            && u32::from(observation.range.offset) < range.end()
            && u32::from(range.offset) < observation.range.end()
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
/// Reject the entire physical range on any schema-declared unknown or
/// state-changing effect, even if a neighbouring field is itself passive.
pub(super) fn check_area_passive(
    standard: Standard,
    area: Area,
    range: Range,
) -> Result<(), XcvrError> {
    let catalog = catalog::family_catalog(standard.family).expect("validated standard");
    if let Some(effect) =
        crate::engine::underneath_effects(catalog, standard.decoded_revision, range).first()
    {
        let hint = if *effect == openxcvr_core::types::management::ReadEffect::Unknown {
            "No clearing call can consent to an unknown effect."
        } else {
            "Use field_clearing(name, lane) or raw_page_clearing(bank, page) instead."
        };
        return Err(XcvrError::new(
            ErrorKind::StateChangingRead,
            Some(area.name().into()),
            format!(
                "Passive read refused at page {:#04x}, byte {} ({}). {hint}",
                range.page,
                range.offset,
                super::underneath::effect_name(*effect)
            ),
        ));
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
    refuse_plan_only(match request {
        Request::Area(area) => area,
        Request::Concept(concept) => concept.area(),
    })?;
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
        if diagnostics::is_concept(concept) {
            return Err(diagnostics::named_read_error(standard, concept));
        }
    }
    if request_area(request) == Area::Monitoring {
        if let Request::Concept(c) = request {
            if c != Concept::VdmObservables {
                return Err(not_decoded(c));
            }
        }
        return monitoring::Query::new(standard, view, flat_memory).plan(false, capture);
    }
    if super::status::handles(request) {
        return super::status::plan(standard, request, view, flat_memory, capture, false);
    }
    if matches!(request, Request::Area(Area::Health))
        || matches!(request, Request::Concept(c) if c.area() == Area::Health)
    {
        let reads =
            health::Query::new(standard, view, flat_memory).plan(Some(request), capture, false)?;
        return Ok(ReadPlan {
            standard: Some(standard),
            reads,
        });
    }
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
    let version_pair = match request {
        Request::Concept(concept) => firmware::version_pair(concept),
        _ => None,
    };
    let (monitors, requested) = split_cmis_lane_monitors(
        standard,
        bindings.iter().filter(|b| {
            !media::application_member(b.concept)
                && !diagnostics::is_binding(b)
                && (matches(request, b.concept)
                    || version_pair.is_some_and(|pair| pair.contains(&b.concept)))
        }),
    );
    let read_mode = ReadMode::new(
        capture,
        matches!(request, Request::Concept(_) | Request::Area(Area::Readings)),
    );
    let mut plan = if !monitors.is_empty() && requested.is_empty() {
        ReadPlan {
            standard: Some(standard),
            reads: Vec::new(),
        }
    } else {
        plan_bindings_with_layout(standard, &requested, view, flat_memory, read_mode)?
    };
    for binding in monitors {
        if !plan.reads.is_empty() {
            break;
        }
        match cmis_lane_monitor_reads(standard, binding, view, flat_memory, read_mode, false) {
            Ok(reads) => plan.reads = reads,
            // Preserve other available area members. The decoder reports this
            // refusal if no member can be measured.
            Err(e)
                if request == Request::Area(Area::Readings)
                    && readings::lane_monitor_unavailable(&e) => {}
            Err(e) => return Err(e),
        }
    }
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
    if request_area(request) == Area::Firmware {
        for read in &plan.reads {
            check_area_passive(standard, Area::Firmware, read.range)?;
        }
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
    let (monitors, requested) = split_cmis_lane_monitors(
        standard,
        bindings.iter().filter(|b| {
            b.concept.area() != Area::Health
                && request.is_none_or(|r| matches(r, b.concept))
                && !media::application_member(b.concept)
                && !diagnostics::is_binding(b)
        }),
    );
    let mut resolved = resolve_bindings(standard, &requested, flat_memory)?;
    // Refused firmware prerequisites are unavailable for capabilities, but
    // must not fail the rest of an all-concepts capability request.
    resolved.retain(|source| {
        source.binding.concept.area() != Area::Firmware
            || source.entries.iter().all(|entry| {
                !matches!(
                    advertised(entry, source.binding, view),
                    PresenceOutcome::Effect(_)
                )
            })
    });
    let read_mode = ReadMode::new(capture, matches!(request, Some(Request::Concept(_))));
    let mut reads = if resolved.is_empty() {
        if request.is_none_or(|r| {
            matches(r, Concept::Applications)
                || matches!(r, Request::Concept(c) if media::application_member(c)
                    && application_member_unavailable(standard, c).is_none())
        }) && media::bound(standard, bindings)
        {
            media::capability_reads(standard, view)
        } else {
            Vec::new()
        }
    } else {
        binding_advertisement_reads(standard, &resolved, view, read_mode)?
    };
    for binding in monitors {
        if !reads.is_empty() {
            break;
        }
        match cmis_lane_monitor_reads(standard, binding, view, flat_memory, read_mode, true) {
            Ok(next) => reads = next,
            // Qualification failures are described by the capability result.
            Err(e) if readings::lane_monitor_unavailable(&e) => {}
            Err(e) => return Err(e),
        }
    }
    if reads.is_empty() {
        let requested = bindings
            .iter()
            .filter(|b| request.is_none_or(|r| matches(r, b.concept)));
        reads = diagnostics::capability_reads(standard, requested, view, flat_memory)?;
    }
    check_passive(standard, &reads.iter().map(|r| r.range).collect::<Vec<_>>())?;
    if reads.is_empty()
        && request.is_none_or(|r| match r {
            Request::Area(a) => a == Area::Health,
            Request::Concept(c) => c.area() == Area::Health,
        })
    {
        reads = health::Query::new(standard, view, flat_memory).plan(request, capture, true)?;
    }
    if reads.is_empty()
        && request.is_none_or(|r| match r {
            Request::Area(a) => a == Area::Monitoring,
            Request::Concept(c) => c.area() == Area::Monitoring && !diagnostics::is_concept(c),
        })
    {
        reads = monitoring::Query::new(standard, view, flat_memory)
            .plan(true, capture)?
            .reads;
    }
    Ok(ReadPlan {
        standard: Some(standard),
        reads,
    })
}

fn split_cmis_lane_monitors<'a>(
    standard: Standard,
    requested: impl Iterator<Item = &'a Binding>,
) -> (Vec<&'a Binding>, Vec<&'a Binding>) {
    requested.partition(|b| readings::is_cmis_lane_monitor(standard, b.concept))
}

fn cmis_lane_monitor_reads(
    standard: Standard,
    binding: &Binding,
    view: &Snapshot,
    flat_memory: Option<bool>,
    mode: ReadMode,
    capability: bool,
) -> Result<Vec<PlannedRead>, XcvrError> {
    use readings::{CmisLaneMonitor, LaneMonitorIssue};
    let monitor = CmisLaneMonitor::new(standard, binding, view, flat_memory);
    let plan = || -> Result<Vec<PlannedRead>, LaneMonitorIssue> {
        monitor.exact_revision()?;
        monitor.acquire(revision_range(standard.family), "revision")?;
        let Some(lanes) = monitor.lanes()? else {
            return Ok(Vec::new());
        };
        if capability {
            return Ok(Vec::new());
        }
        let mut reads = Vec::new();
        for lane in &lanes {
            let range = lane.range();
            match monitor.sample(lane) {
                Ok(_) => {}
                Err(LaneMonitorIssue::Need(_)) => {
                    let plan = remaining_reads(standard, &[*lane], view)?;
                    // The bias scale is a shared catalog dependency, already
                    // supplied by the monitor advertisement round.
                    let pending = unanswered(plan.reads, view);
                    if !plan.refusals.is_empty()
                        || !plan.acquisition_required.is_empty()
                        || !matches!(pending.as_slice(), [r] if r.range == range)
                    {
                        return Err(invalid(
                            binding.concept,
                            "monitor word did not plan one coherent transfer",
                        )
                        .into());
                    }
                    reads.extend(pending);
                }
                Err(issue) => return Err(issue),
            }
        }
        if reads.is_empty() {
            monitor.check_samples(&lanes)?;
        }
        Ok(reads)
    };
    let reads = match plan() {
        Ok(reads) => reads,
        Err(LaneMonitorIssue::Need(read)) => vec![read],
        Err(LaneMonitorIssue::Error(e)) => return Err(e),
    };
    if !reads.is_empty() && mode.requires_qualified(binding) {
        let reference = entries(standard, binding)?;
        // Even aggregate capability probes must not turn an unqualified
        // transfer into evidence. Named policy retains its detailed refusal.
        for read in &reads {
            if !mode.permits(&reference[0], binding, read.range)? {
                return Ok(Vec::new());
            }
        }
    }
    check_passive(standard, &reads.iter().map(|r| r.range).collect::<Vec<_>>())?;
    Ok(reads)
}

pub(super) struct Resolved<'a> {
    binding: &'a Binding,
    entries: Vec<FieldEntry<'static>>,
}

pub(super) fn resolve_bindings<'a>(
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

enum UniqueSource<'r, 'b> {
    Selected(&'r Resolved<'b>),
    NotAdvertised,
    Unresolved(PresenceOutcome),
    Ambiguous,
}

/// Decide from all candidate advertisements before checking any payload extent
/// or planning a sample. A missing prerequisite can never break a tie.
fn unique_source<'r, 'b>(
    resolved: &'r [Resolved<'b>],
    concept: Concept,
    view: &Snapshot,
) -> UniqueSource<'r, 'b> {
    let mut selected = None;
    let mut unresolved = None;
    for candidate in resolved.iter().filter(|r| r.binding.concept == concept) {
        match advertised(&candidate.entries[0], candidate.binding, view) {
            PresenceOutcome::Advertised if selected.is_some() => return UniqueSource::Ambiguous,
            PresenceOutcome::Advertised => selected = Some(candidate),
            PresenceOutcome::NotAdvertised => {}
            outcome => {
                unresolved.get_or_insert(outcome);
            }
        }
    }
    match (selected, unresolved) {
        (_, Some(outcome)) => UniqueSource::Unresolved(outcome),
        (Some(candidate), None) => UniqueSource::Selected(candidate),
        (None, None) => UniqueSource::NotAdvertised,
    }
}

fn ambiguous_source(concept: Concept) -> XcvrError {
    invalid(concept, "multiple alternative sources are advertised")
}

// Captures copy already-acquired bytes and never transfer from a module.
// Caller steps and live transports must qualify each physical transfer for
// module readings and flag counts, without tightening other binding policies.
#[derive(Clone, Copy)]
pub(super) enum ReadMode {
    Capture,
    Named,
    Aggregate,
}

impl ReadMode {
    pub(super) fn new(capture: bool, named: bool) -> Self {
        match (capture, named) {
            (true, _) => Self::Capture,
            (false, true) => Self::Named,
            (false, false) => Self::Aggregate,
        }
    }

    fn requires_qualified(self, binding: &Binding) -> bool {
        !matches!(self, Self::Capture)
            && (sample_area(binding.concept.area())
                || binding.concept.composite() == Some(Operation::CountClear))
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

pub(super) fn binding_advertisement_reads(
    standard: Standard,
    resolved: &[Resolved<'_>],
    view: &Snapshot,
    read_mode: ReadMode,
) -> Result<Vec<PlannedRead>, XcvrError> {
    let mut entries = Vec::new();
    let mut firmware_reads = Vec::new();
    for r in resolved {
        if r.binding.alternative
            && matches!(
                unique_source(resolved, r.binding.concept, view),
                UniqueSource::Ambiguous
            )
        {
            continue;
        }
        for e in &r.entries {
            if r.binding.concept.area() == Area::Firmware {
                match advertised(e, r.binding, view) {
                    PresenceOutcome::Need(range)
                    | PresenceOutcome::Unknown {
                        missing: Some(range),
                        ..
                    } => {
                        firmware_reads.push(read(range, e.row.name));
                    }
                    outcome @ PresenceOutcome::Effect(_) => {
                        presence_support(outcome)?;
                    }
                    _ => {}
                }
                continue;
            }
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
    let reads = advertisement_round(standard, entries, view, firmware_reads)?;
    // The revision recheck is a physical transfer too. Report an unqualified
    // readings request before acquisition, without changing unrelated areas.
    if let (ReadMode::Named, Some(r)) = (read_mode, resolved.first()) {
        if sample_area(r.binding.concept.area()) {
            let gate = revision_range(standard.family);
            if reads.iter().any(|r| r.range == gate) {
                read_mode.permits(&r.entries[0], r.binding, gate)?;
            }
        }
    }
    Ok(reads)
}

pub(super) fn advertisement_reads(
    standard: Standard,
    entries: &[FieldEntry<'_>],
    view: &Snapshot,
) -> Result<Vec<PlannedRead>, XcvrError> {
    advertisement_round(
        standard,
        entries.iter().map(|e| (e, None)),
        view,
        Vec::new(),
    )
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
    firmware_reads: Vec<PlannedRead>,
) -> Result<Vec<PlannedRead>, XcvrError> {
    let mut prelude =
        field_read_prerequisites_with(entries, view, view.generation, view.epoch).map_err(input)?;
    if !firmware_reads.is_empty() {
        prelude.reads.extend(firmware_reads);
        prelude.reads = coalesce_field_reads(prelude.reads).map_err(input)?;
    }
    // Keep the decision's shared family byte, but not unrelated legacy prerequisites.
    prelude
        .reads
        .push(read(revision_range(standard.family), "revision"));
    if let Some(refusal) = prelude.refusals.into_iter().next() {
        return Err(effect_error(refusal.reason, "Use latched_flags() instead."));
    }
    Ok(unanswered(prelude.reads, view))
}

pub(super) fn advertised(
    entry: &FieldEntry<'_>,
    binding: &Binding,
    view: &Snapshot,
) -> PresenceOutcome {
    if binding.concept.area() == Area::Firmware {
        let layout = firmware::page_0dh_layout(entry, view);
        if layout != PresenceOutcome::Advertised {
            return layout;
        }
        evaluate_presence_strict(
            entry,
            Some(binding.presence),
            view,
            view.generation,
            view.epoch,
        )
    } else {
        evaluate_presence_with(
            entry,
            Some(binding.presence),
            view,
            view.generation,
            view.epoch,
        )
    }
}

fn sample_area(area: Area) -> bool {
    matches!(area, Area::Readings | Area::Health)
}

fn instanced_reading(binding: &Binding) -> bool {
    matches!(
        binding.concept.area(),
        Area::Readings | Area::Status | Area::LatchedFlags
    ) && binding.concept.cardinality() == Cardinality::Lane
        && binding.project_lane.is_none()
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
pub(super) fn plan_bindings_with_layout(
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
    for source in resolved
        .iter()
        .filter(|r| r.binding.concept.area() == Area::Firmware)
    {
        for entry in &source.entries {
            match advertised(entry, source.binding, view) {
                PresenceOutcome::Advertised => {
                    check_area_passive(standard, Area::Firmware, entry.range())?;
                }
                outcome @ PresenceOutcome::Effect(_) => {
                    presence_support(outcome)?;
                }
                _ => {}
            }
        }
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
            if r.binding.alternative
                && !matches!(unique_source(&resolved, r.binding.concept, view),
                    UniqueSource::Selected(selected) if std::ptr::eq(selected, r))
            {
                continue;
            }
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
            if sample_area(r.binding.concept.area()) {
                let mut data = Vec::new();
                for entry in admitted {
                    if instanced_reading(r.binding) || r.binding.alternative {
                        let range = entry.range();
                        // Never ask for the remainder of a partly answered sample:
                        // its bytes must arrive together or not yield a reading.
                        if unanswered([read(range, entry.row.name)], view)
                            .first()
                            .is_none_or(|pending| pending.range != range)
                        {
                            continue;
                        }
                    }
                    let row = readings::internal_plan_row(&entry, r.binding.concept, view)?;
                    let plan_entry = FieldEntry {
                        row: row.as_ref().unwrap_or(entry.row),
                        ..entry
                    };
                    let plan = remaining_reads(standard, &[plan_entry], view)?;
                    let pending = unanswered(plan.reads, view);
                    let mut permitted = true;
                    if read_mode.requires_qualified(r.binding) {
                        for read in &pending {
                            permitted &= read_mode.permits(&entry, r.binding, read.range)?;
                        }
                    }
                    if permitted {
                        data.extend(pending);
                    }
                }
                if !data.is_empty() {
                    planned.push((r.binding, Vec::new(), data));
                }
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
        let mut scalar_reads = Vec::new();
        for (binding, discriminators, data) in decoded {
            if !refused_composites.contains(&binding.concept) {
                discriminator_reads.extend(discriminators);
                if sample_area(binding.concept.area()) {
                    // Do not merge neighbouring 16-bit monitor values: the
                    // coherency contract is one transfer per measurement.
                    scalar_reads.extend(data);
                } else {
                    data_reads.extend(data);
                }
            }
        }
        reads = unanswered(
            coalesce_field_reads(discriminator_reads).map_err(input)?,
            view,
        );
        if reads.is_empty() {
            let mut data = coalesce_field_reads(data_reads).map_err(input)?;
            data.extend(scalar_reads);
            reads = unanswered(data, view);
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
    if diagnostics::is_concept(concept) {
        return diagnostics::support(standard, bindings, concept, view, flat_memory, known_absent);
    }
    if concept == Concept::Applications || media::application_member(concept) {
        if let Some(reason) = application_member_unavailable(standard, concept) {
            return Ok(Support::Unsupported(reason));
        }
        // Report support in the record, not the ability to address a value
        // independently of its slot. No descriptor is read for a capability.

        return if media::bound(standard, bindings) {
            media::supports(standard, bindings, view, known_absent)
        } else {
            Ok(Support::Unsupported(unbound_reason(
                standard,
                Concept::Applications,
            )))
        };
    }
    if concept.area() == Area::Monitoring {
        return monitoring::Query::new(standard, view, flat_memory).support(&known_absent);
    }
    if concept.area() == Area::Health {
        return health::Query::new(standard, view, flat_memory).support(concept, &known_absent);
    }
    let support = binding_support(
        standard,
        bindings,
        concept,
        view,
        flat_memory,
        &known_absent,
    );
    match support {
        Err(error)
            if concept.area() == Area::Firmware
                && matches!(
                    error.kind(),
                    ErrorKind::NotSupplied
                        | ErrorKind::StateChangingRead
                        | ErrorKind::Unsupported
                        | ErrorKind::InvalidRequest // a write-only prerequisite
                ) =>
        {
            Ok(Support::Unsupported(Reason::NotSupplied))
        }
        result => result,
    }
}

// Application members describe either a CMIS descriptor or an SFF compliance
// declaration. Some members can be emitted only by the later CMIS editions.
fn application_member_unavailable(standard: Standard, concept: Concept) -> Option<Reason> {
    use Concept::*;
    match concept {
        Applications | ApplicationsDeclarationKind => None,
        ApplicationsComplianceNamespace
        | ApplicationsComplianceByte
        | ApplicationsComplianceBit
        | ApplicationsComplianceCode
        | ApplicationsComplianceName => {
            (!media::compliance_family(standard)).then_some(Reason::FamilyHasNone)
        }
        _ if standard.family != Family::Cmis => Some(Reason::FamilyHasNone),
        ApplicationsHostInterfaceName | ApplicationsMediaInterfaceName => {
            (standard.decoded_revision < openxcvr_core::Rev::CMIS_4_0)
                .then_some(Reason::RevisionHasNone)
        }
        ApplicationsApplicationNumber => {
            (!media::later(standard)).then_some(Reason::RevisionHasNone)
        }
        ApplicationsHostInterfaceGroup | ApplicationsMediaInterfaceGroup => {
            (standard.decoded_revision < openxcvr_core::Rev::CMIS_5_4)
                .then_some(Reason::RevisionHasNone)
        }
        _ => None,
    }
}

pub(super) fn binding_support(
    standard: Standard,
    bindings: &[Binding],
    concept: Concept,
    view: &Snapshot,
    flat_memory: Option<bool>,
    known_absent: &dyn Fn(Range) -> bool,
) -> Result<Support, XcvrError> {
    let version_pair = firmware::version_pair(concept);
    let relevant: Vec<_> = bindings
        .iter()
        .filter(|b| {
            matches(Request::Concept(concept), b.concept)
                || version_pair.is_some_and(|pair| pair.contains(&b.concept))
        })
        .collect();
    if relevant.is_empty() {
        return Ok(Support::Unsupported(unbound_reason(standard, concept)));
    }
    if readings::is_cmis_lane_monitor(standard, concept) {
        return readings::CmisLaneMonitor::new(standard, relevant[0], view, flat_memory).support();
    }
    let resolved = resolve_bindings(standard, &relevant, flat_memory)?;
    if resolved[0].binding.alternative {
        return match unique_source(&resolved, concept, view) {
            UniqueSource::Selected(r) => {
                let discriminators = discriminator_entries(standard, r.binding)?;
                entry_support(
                    standard,
                    &r.entries[0],
                    r.binding,
                    view,
                    &discriminators,
                    known_absent,
                )
            }
            UniqueSource::NotAdvertised => Ok(Support::Unsupported(Reason::NotAdvertised)),
            UniqueSource::Unresolved(outcome) => presence_support(outcome),
            UniqueSource::Ambiguous => Err(ambiguous_source(concept)),
        };
    }
    let mut leaves = Vec::new();
    for r in &resolved {
        let discriminators = discriminator_entries(standard, r.binding)?;
        for entry in &r.entries {
            let support = entry_support(
                standard,
                entry,
                r.binding,
                view,
                &discriminators,
                known_absent,
            )?;
            if version_pair.is_some() && support != Support::Supported {
                return Ok(support);
            }
            if let Some((_, prior)) = leaves.iter_mut().find(|(c, _)| *c == r.binding.concept) {
                if instanced_reading(r.binding) {
                    // A lane list can report any available lane. It is not a
                    // composite in which every operand must be supplied.
                    if support == Support::Supported {
                        *prior = support;
                    }
                } else if matches!(support, Support::Unsupported(_))
                    && *prior != Support::Unsupported(Reason::NotAdvertised)
                {
                    *prior = support;
                }
            } else {
                leaves.push((r.binding.concept, support));
            }
        }
    }
    // A record needs any complete leaf. A composite leaf needs all its
    // operands, whereas a readings lane list needs at least one lane.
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
pub(super) fn unbound_reason(standard: Standard, concept: Concept) -> Reason {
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

pub(super) fn presence_support(outcome: PresenceOutcome) -> Result<Support, XcvrError> {
    match outcome {
        PresenceOutcome::Advertised => Ok(Support::Supported),
        PresenceOutcome::NotAdvertised => Ok(Support::Unsupported(Reason::NotAdvertised)),
        PresenceOutcome::Need(_) => Ok(Support::Unsupported(Reason::NotSupplied)),
        PresenceOutcome::Unknown { missing, reasons } => Err(XcvrError::new(
            if missing.is_some() {
                ErrorKind::NotSupplied
            } else {
                ErrorKind::Unsupported
            },
            None,
            format!("Presence is unknown: {}.", reasons.join("; ")),
        )),
        PresenceOutcome::Unsupported(expr) => Err(XcvrError::new(
            ErrorKind::Unsupported,
            None,
            format!("Presence expression is not evaluable: {expr}."),
        )),
        PresenceOutcome::Effect(openxcvr_core::types::management::ReadEffect::Unknown) => {
            Err(XcvrError::new(
                ErrorKind::StateChangingRead,
                Some(Area::Firmware.name().into()),
                "Passive prerequisite read refused (unknown effect). No clearing call can consent to an unknown effect.",
            ))
        }
        PresenceOutcome::Effect(effect) => Err(effect_error(
            crate::engine::effect_reason(effect),
            "Use an explicitly authorized read instead.",
        )),
        PresenceOutcome::Invalid => Err(input("invalid presence prerequisite")),
    }
}

fn entry_support(
    standard: Standard,
    entry: &FieldEntry<'_>,
    binding: &Binding,
    view: &Snapshot,
    discriminators: &[FieldEntry<'_>],
    known_absent: &dyn Fn(Range) -> bool,
) -> Result<Support, XcvrError> {
    let support = presence_support(advertised(entry, binding, view))?;
    if support != Support::Supported {
        return Ok(support);
    }
    if binding.concept.area() == Area::Firmware {
        check_area_passive(standard, Area::Firmware, entry.range())?;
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
    if sample_area(binding.concept.area())
        && readings::external_constants(entry, binding.concept, view)?
            .is_some_and(|ranges| ranges.into_iter().any(unavailable))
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
    refuse_plan_only(concept.area())?;
    if diagnostics::is_concept(concept) {
        return Err(diagnostics::named_read_error(standard, concept));
    }
    if concept.area() == Area::Monitoring {
        bound(standard)?;
        view.validate().map_err(input)?;
        return if concept == Concept::VdmObservables {
            monitoring::Query::new(standard, view, flat_memory).value()
        } else {
            Err(not_decoded(concept))
        };
    }
    if super::status::handles(Request::Concept(concept)) {
        return super::status::get(standard, concept, view, flat_memory);
    }
    if concept.area() == Area::Health {
        view.validate().map_err(input)?;
        return health::Query::new(standard, view, flat_memory).get(concept);
    }
    if readings::is_cmis_lane_monitor(standard, concept) {
        view.validate().map_err(input)?;
        let binding = bound(standard)?
            .iter()
            .find(|b| b.concept == concept)
            .ok_or_else(|| unavailable_value(concept, unbound_reason(standard, concept)))?;
        return get_cmis_lane_monitor(standard, binding, view, flat_memory)?
            .ok_or_else(|| unavailable_value(concept, Reason::NotAdvertised));
    }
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
    if let Some([major, minor]) = firmware::version_pair(concept) {
        let support = read_support(standard, concept, view, flat_memory)?;
        if let Support::Unsupported(reason) = support {
            return Err(unavailable_value(concept, reason));
        }
        return firmware::version_value(
            concept,
            [
                (major, get_leaf(standard, major, view, flat_memory)?),
                (minor, get_leaf(standard, minor, view, flat_memory)?),
            ],
        );
    }
    if concept.kind() == ConceptKind::Record && !concept.is_list() {
        return get_record(standard, concept, view, flat_memory);
    }
    match read_support(standard, concept, view, flat_memory)? {
        Support::Supported => get_leaf(standard, concept, view, flat_memory),
        Support::Unsupported(reason) => Err(unavailable_value(concept, reason)),
    }
}

// Reads retain the detailed admission error. Only capability queries report
// blocked firmware prerequisites and payloads as unavailable evidence.
fn read_support(
    standard: Standard,
    concept: Concept,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Support, XcvrError> {
    if concept.area() == Area::Firmware {
        view.validate().map_err(input)?;
        binding_support(
            standard,
            bound(standard)?,
            concept,
            view,
            flat_memory,
            &|_| false,
        )
    } else {
        supports_with_layout(standard, concept, view, flat_memory, |_| false)
    }
}

fn get_cmis_lane_monitor(
    standard: Standard,
    binding: &Binding,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Option<Value>, XcvrError> {
    let concept = binding.concept;
    let monitor = readings::CmisLaneMonitor::new(standard, binding, view, flat_memory);
    let Some(lanes) = monitor.lanes().map_err(|issue| issue.into_error(concept))? else {
        return Ok(None);
    };
    monitor
        .check_samples(&lanes)
        .map_err(|issue| issue.into_error(concept))?;
    lanes
        .iter()
        .map(|entry| {
            check_passive(standard, &[entry.range()])?;
            let value =
                decode(standard, binding, entry, view)?.ok_or_else(|| missing(concept.name()))?;
            Ok(Lane {
                lane: entry.lane.expect("qualified physical lane"),
                value,
            })
        })
        .collect::<Result<_, XcvrError>>()
        .map(|lanes| Some(Value::Lanes(lanes)))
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
        let value = match read_support(standard, member, view, flat_memory) {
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

fn direct_source<'r, 'b>(
    resolved: &'r [Resolved<'b>],
    concept: Concept,
    view: &Snapshot,
) -> Result<&'r Resolved<'b>, XcvrError> {
    let r = resolved.first().ok_or_else(|| not_decoded(concept))?;
    if !r.binding.alternative {
        return Ok(r);
    }
    match unique_source(resolved, concept, view) {
        UniqueSource::Selected(r) => Ok(r),
        UniqueSource::NotAdvertised => Err(unavailable_value(concept, Reason::NotAdvertised)),
        UniqueSource::Unresolved(outcome) => {
            presence_support(outcome)?;
            Err(missing(concept.name()))
        }
        UniqueSource::Ambiguous => Err(ambiguous_source(concept)),
    }
}

/// Whether the word that `get_leaf` decodes for this bound is stored as zero.
/// Calibration can turn a zero word into another quantity, so the decoded
/// value does not answer this.
pub(super) fn stored_word_is_zero(
    standard: Standard,
    bound_concept: Concept,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<bool, XcvrError> {
    let bindings: Vec<_> = bound(standard)?
        .iter()
        .filter(|b| b.concept == bound_concept)
        .collect();
    let resolved = resolve_bindings(standard, &bindings, flat_memory)?;
    let source = direct_source(&resolved, bound_concept, view)?;
    Ok(bytes(view, source.entries[0].range())?
        .iter()
        .all(|&b| b == 0))
}

pub(super) fn get_leaf(
    standard: Standard,
    concept: Concept,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Value, XcvrError> {
    if concept.is_list() {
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
    let r = direct_source(&resolved, concept, view)?;
    if instanced_reading(r.binding) {
        let mut lanes = Vec::new();
        for entry in &r.entries {
            let lane = entry
                .lane
                .ok_or_else(|| invalid(concept, "instanced reading has no catalog lane ID"))?;
            let range = entry.range();
            if advertised(entry, r.binding, view) != PresenceOutcome::Advertised
                || view.get(range).and_then(|o| o.bytes()).is_none()
            {
                continue;
            }
            check_passive(standard, &[range])?;
            if let Some(value) = decode(standard, r.binding, entry, view)? {
                lanes.push(Lane { lane, value });
            }
        }
        return if lanes.is_empty() {
            Err(missing(concept.name()))
        } else {
            Ok(Value::Lanes(lanes))
        };
    }
    if concept.cardinality() == Cardinality::Lane
        && r.binding.project_lane.is_none()
        && r.binding.instance.is_none()
    {
        return Err(not_decoded(concept));
    }
    let entry = &r.entries[0];
    check_passive(standard, &[entry.range()])?;
    if concept.area() == Area::Firmware {
        check_area_passive(standard, Area::Firmware, entry.range())?;
    }
    if !r.binding.evidence.is_empty() {
        return evidence_value(r.binding, entry, view);
    }
    let calibrated = sff8472_threshold_row(standard, concept, entry)?;
    let entry = FieldEntry {
        row: calibrated.as_ref().unwrap_or(entry.row),
        ..*entry
    };
    let value =
        decode(standard, r.binding, &entry, view)?.ok_or_else(|| missing(concept.name()))?;
    Ok(match r.binding.project_lane {
        Some(lane) => Value::Lanes(vec![Lane { lane, value }]),
        None => value,
    })
}

// SFF-8472 §9.4 applies the live calibration formula to the threshold
// word too. Keep the raw threshold fields and their internal LSB intact on
// the family APIs; reuse the live row's external coefficients and selector.
fn sff8472_threshold_row(
    standard: Standard,
    concept: Concept,
    threshold: &FieldEntry<'_>,
) -> Result<Option<catalog::CatalogRow>, XcvrError> {
    use catalog::Scaling;
    let Some(reading) = concept
        .record()
        .and_then(Concept::health_reading)
        .filter(|_| standard.family == Family::Sff8472)
    else {
        return Ok(None);
    };
    let binding = bound(standard)?
        .iter()
        .find(|b| b.concept == reading)
        .ok_or_else(|| invalid(concept, "missing live calibration binding"))?;
    let live = entries(standard, binding)?;
    let [live] = live.as_slice() else {
        return Err(invalid(
            concept,
            "expected one SFF-8472 live calibration source",
        ));
    };
    let Scaling::Scaled(internal) = threshold.row.scaling else {
        return Err(invalid(concept, "missing SFF-8472 threshold LSB"));
    };
    let mut row = threshold.row.clone();
    row.discriminator = live.row.discriminator.clone();
    row.scaling = match live.row.scaling {
        Scaling::Linear { external, .. } => Scaling::Linear { internal, external },
        Scaling::Polynomial { external, .. } => Scaling::Polynomial { internal, external },
        _ => {
            return Err(invalid(
                concept,
                "missing SFF-8472 external calibration formula",
            ))
        }
    };
    Ok(Some(row))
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
                    crate::engine::effect_reason(effect),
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
fn observe_numeric(entry: &FieldEntry<'_>, view: &Snapshot) -> Result<FieldObservation, XcvrError> {
    // The caller's Standard has already decided the revision, including assumptions.
    let entry = FieldEntry {
        revision_probe: None,
        ..*entry
    };
    bytes(view, entry.range())?;
    Ok(observe_field(
        &entry,
        view,
        view.generation,
        view.epoch,
        &ObserveOptions::default(),
    ))
}
fn numeric_value(observed: &FieldObservation, concept: Concept) -> Result<FieldValue, XcvrError> {
    observed.value.ok_or_else(|| match observed.state {
        ObservationState::NotSupplied | ObservationState::Uncalibrated => missing(concept.name()),
        _ => invalid(
            concept,
            format!("catalog observation: {:?}", observed.state),
        ),
    })
}
fn numeric(
    entry: &FieldEntry<'_>,
    view: &Snapshot,
    concept: Concept,
) -> Result<FieldValue, XcvrError> {
    numeric_value(&observe_numeric(entry, view)?, concept)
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

// Preserve the observer's state and catalog unit until presentation, applying
// only the binding's existing wire exclusions and optional scalar override.
fn quantity_source(
    binding: &Binding,
    entry: &FieldEntry<'_>,
    view: &Snapshot,
) -> Result<Option<FieldObservation>, XcvrError> {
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
    let reading = concept
        .record()
        .and_then(Concept::health_reading)
        .unwrap_or(concept);
    let mut observed = if reading == Concept::TxBiasMa && entry.rev.family == Family::Cmis {
        // The family observer applies the schema's bias-scale dependency;
        // the core numeric observer alone would return the base 2 µA LSB.
        crate::observation::observe_field_decoded(entry, view, view.generation, view.epoch, false)
    } else {
        observe_numeric(entry, view)?
    };
    let measured = numeric_value(&observed, concept)?;
    let wire_code = || match measured {
        FieldValue::Raw(code) => Ok(code),
        FieldValue::Scaled { .. } => field_raw_code(&stored, entry)
            .ok_or_else(|| invalid(concept, "quantity has no scalar wire code")),
    };
    // Compare in the source domain: scaling may lose information about the wire code.
    if !binding.omit_raw.is_empty() && binding.omit_raw.contains(&wire_code()?) {
        return Ok(None);
    }
    if let Some(lsb) = binding.lsb {
        let code = wire_code()?;
        // The observer retains the wire bits for raw rows. Interpret the sign
        // only for the binding's LSB, after any wire-code exclusions.
        let magnitude = match entry.row.kind {
            FieldKind::I8 | FieldKind::I16Be | FieldKind::I32Be => {
                let shift = 64 - entry.row.bit_width;
                (((code << shift) as i64) >> shift) as f64
            }
            _ => code as f64,
        };
        observed.value = Some(FieldValue::Scaled {
            value: magnitude * lsb.lsb(),
            unit: lsb.unit,
        });
    } else if matches!(measured, FieldValue::Raw(_)) {
        return Err(invalid(concept, "raw quantity has no binding LSB"));
    }
    Ok(Some(observed))
}

fn quantity(
    binding: &Binding,
    entry: &FieldEntry<'_>,
    view: &Snapshot,
) -> Result<Option<f64>, XcvrError> {
    use openxcvr_core::field_catalog::Unit as CatalogUnit;
    let Some(observed) = quantity_source(binding, entry, view)? else {
        return Ok(None);
    };
    let concept = binding.concept;
    let FieldValue::Scaled {
        value,
        unit: source,
    } = numeric_value(&observed, concept)?
    else {
        return Err(invalid(concept, "quantity has no scaled observation"));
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
pub(super) fn decode(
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
        (ConceptKind::Count, _) => {
            // Generation admits an offset only on a scalar code of 32 bits or less.
            Value::Count(raw(entry, view, concept)? + u64::from(binding.count_offset))
        }
        (ConceptKind::Flag, FieldKind::Bool) => Value::Flag(raw(entry, view, concept)? != 0),
        (ConceptKind::Quantity, _) if concept.unit() == Some(Unit::DBm) => {
            return quantity_source(binding, entry, view)?
                .map(|source| readings::dbm(concept, &source).map(Value::Dbm))
                .transpose();
        }
        (ConceptKind::Quantity, _) => {
            let decoded = if binding.cmis_smf.is_some() {
                cmis_smf_metres(standard, binding, entry, view)?
            } else {
                quantity(binding, entry, view)?
            };
            return Ok(decoded.map(Value::Quantity));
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
    verify_standard_if_present(standard, view)?;
    let values = area_values(Area::Identity, standard, view, flat_memory)?;
    Identity::from_values(standard, values).map_err(|e| invalid(e.concept, e.detail))
}
pub(crate) fn media_with_layout(
    standard: Standard,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Media, XcvrError> {
    verify_standard_if_present(standard, view)?;
    let values = area_values(Area::Media, standard, view, flat_memory)?;
    Media::from_values(standard, values).map_err(|e| invalid(e.concept, e.detail))
}

/// Decode module readings from supplied observations, without acquiring bytes.
pub fn readings(standard: Standard, view: &Snapshot) -> Result<Readings, XcvrError> {
    readings_with_layout(standard, view, None)
}
pub(crate) fn readings_with_layout(
    standard: Standard,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Readings, XcvrError> {
    verify_standard_if_present(standard, view)?;
    super::readings::decode(
        standard,
        area_values(Area::Readings, standard, view, flat_memory)?,
    )
}

/// Decode health from supplied observations, without acquiring bytes or flags.
pub fn health(standard: Standard, view: &Snapshot) -> Result<Health, XcvrError> {
    health_with_layout(standard, view, None)
}
pub(crate) fn health_with_layout(
    standard: Standard,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Health, XcvrError> {
    verify_standard_if_present(standard, view)?;
    health::Query::new(standard, view, flat_memory).area()
}

/// Decode status from a supplied snapshot with the same passive admission as the handle.
pub fn status(standard: Standard, view: &Snapshot) -> Result<Status, XcvrError> {
    super::status::status(standard, view, None)
}

/// Decode passive VDM observables and their thresholds from supplied bytes.
pub fn vdm(standard: Standard, view: &Snapshot) -> Result<Monitoring, XcvrError> {
    monitoring_with_layout(standard, view, None)
}
pub(super) fn monitoring_with_layout(
    standard: Standard,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Monitoring, XcvrError> {
    verify_standard_if_present(standard, view)?;
    bound(standard)?;
    monitoring::Query::new(standard, view, flat_memory).area()
}

/// Decode passive firmware registers from supplied bytes. No CDB is issued.
pub fn firmware(standard: Standard, view: &Snapshot) -> Result<Firmware, XcvrError> {
    firmware_with_layout(standard, view, None)
}
pub(super) fn firmware_with_layout(
    standard: Standard,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Firmware, XcvrError> {
    verify_standard_if_present(standard, view)?;
    firmware::decode(standard, view, flat_memory)
}

/// Decode already-completed CMIS 5.3 firmware CDB outcomes supplied by the
/// caller. The outcomes must belong to the module described by `standard`.
/// Only completed 0100h and 0041h replies contribute firmware information.
pub fn firmware_from_cdb(
    standard: Standard,
    outcomes: &[openxcvr_cmis::managed_cdb::CdbOutcome],
) -> Result<Firmware, XcvrError> {
    firmware::from_cdb(standard, outcomes)
}

/// Plan the explicitly requested latched flags. Prerequisites remain passive.
pub fn latched_flags_plan(standard: Standard, view: &Snapshot) -> Result<ReadPlan, XcvrError> {
    super::status::plan(
        standard,
        Request::Area(Area::LatchedFlags),
        view,
        None,
        false,
        true,
    )
}

/// Decode latched flags from already supplied observations, without performing I/O.
pub fn latched_flags(standard: Standard, view: &Snapshot) -> Result<LatchedFlags, XcvrError> {
    super::status::latched_flags(standard, view, None)
}

pub(super) fn area_values(
    area: Area,
    standard: Standard,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Vec<(Concept, Value)>, XcvrError> {
    let mut values = Vec::new();
    let mut supported = false;
    let mut lane_error = None;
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
        if readings::is_cmis_lane_monitor(standard, concept) {
            view.validate().map_err(input)?;
            let Some(binding) = bound(standard)?.iter().find(|b| b.concept == concept) else {
                continue;
            };
            match get_cmis_lane_monitor(standard, binding, view, flat_memory) {
                Ok(Some(value)) => values.push((concept, value)),
                Ok(None) => {}
                Err(e) if readings::lane_monitor_unavailable(&e) => {
                    lane_error.get_or_insert(e);
                }
                Err(e) => return Err(e),
            }
            continue;
        }
        match read_support(standard, concept, view, flat_memory) {
            Ok(Support::Unsupported(
                Reason::FamilyHasNone | Reason::RevisionHasNone | Reason::NotAdvertised,
            )) => continue,
            Err(e) if e.kind() == ErrorKind::NotSupplied => {
                supported = true;
                continue;
            }
            Err(e) => return Err(e),
            _ => {}
        }
        match get_with_layout(standard, concept, view, flat_memory) {
            Ok(value) => {
                supported = true;
                values.push((concept, value));
            }
            Err(e) if e.kind() == ErrorKind::NotSupplied => supported = true,
            Err(e)
                if firmware::version_pair(concept).is_some()
                    && e.kind() == ErrorKind::Unsupported => {}
            Err(e) => return Err(e),
        }
    }
    if let Some(error) = lane_error.filter(|_| values.is_empty()) {
        return Err(error);
    }
    if values.is_empty() && !supported {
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
        project_lane: None,
        instance: None,
        page_id: "CmisLowerMemory",
        field: "media_interface_id_app",
        presence: &UNCONDITIONAL,
        lsb: None,
        alternative: false,
        omit_raw: &[],
        omit_storage_byte: None,
        count_offset: 0,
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

    // Test only: bind the real TX catalog row to its advertisement without
    // making any public claim about physical lane population or sample values.
    static CMIS_TX_MONITOR: Binding = Binding {
        concept: Concept::TxPowerDbm,
        page_id: "CmisPage11hLaneStatus",
        field: "optical_power_tx",
        presence: &openxcvr_core::field_catalog::FieldPresence::Equals(
            openxcvr_core::field_catalog::PrerequisiteEquals {
                field: "tx_optical_power_mon_supported",
                loc: openxcvr_core::field_catalog::FieldLoc {
                    address: 0x50,
                    page: 1,
                    offset: 160,
                    len: 1,
                },
                banked: false,
                kind: FieldKind::Bool,
                bit_offset: 1,
                bit_width: 1,
                expected: 1,
                content_switch: None,
            },
        ),
        discriminator: None,
        variants: &[],
        ..MEDIA_INTERFACE
    };

    macro_rules! cmis_lower {
        ($name:literal) => {
            include_bytes!(concat!(
                "../../../../tests/fixtures/cmis/",
                $name,
                ".lower.bin"
            ))
        };
    }

    #[test]
    fn health_threshold_footprints_have_edition_scoped_passive_authority() {
        for (family, revision, address, page, starts, adjacent) in [
            (
                Family::Cmis,
                Rev::CMIS_5_3,
                0x50,
                2,
                &[128, 136, 152, 160, 176, 184, 192][..],
                144,
            ),
            (
                Family::Sff8636,
                Rev::SFF8636_2_11,
                0x50,
                3,
                &[128, 144, 176, 184, 192][..],
                136,
            ),
            (
                Family::Sff8636,
                Rev::SFF8636_2_12,
                0x50,
                3,
                &[128, 144, 176, 184, 192][..],
                136,
            ),
            (
                Family::Sff8472,
                Rev::SFF8472_12_3,
                0x51,
                0,
                &[0, 8, 16, 24, 32][..],
                40,
            ),
            (
                Family::Sff8472,
                Rev::SFF8472_12_4,
                0x51,
                0,
                &[0, 8, 16, 24, 32][..],
                40,
            ),
            (
                Family::Sff8472,
                Rev::SFF8472_12_5,
                0x51,
                0,
                &[0, 8, 16, 24, 32][..],
                40,
            ),
        ] {
            let catalog = catalog::family_catalog(family).unwrap();
            let word = |offset, len| Range {
                address,
                page,
                bank: 0,
                offset,
                len,
            };
            for &offset in starts {
                assert!(
                    range_is_qualified_passive(catalog, revision, word(offset, 8)),
                    "{revision:?} {page}:{offset}"
                );
            }
            assert!(!range_is_qualified_passive(
                catalog,
                revision,
                word(adjacent, 2)
            ));
        }
    }

    const CMIS_MONITOR_EDITIONS: [(u8, &[u8]); 7] = [
        (0x30, cmis_lower!("synthetic-cmis-3-0-qsfp-dd")),
        (0x40, cmis_lower!("fboss-cmis-4-0-qsfpdd-400g-dr4")),
        (0x50, cmis_lower!("fboss-cmis-5-0-osfp-2x400g-fr4")),
        (0x51, cmis_lower!("fboss-cmis-5-1-osfp-2x400g-fr4-lite")),
        (0x52, cmis_lower!("synthetic-cmis-5-2-qsfp-dd")),
        (0x53, cmis_lower!("fboss-cmis-5-3-osfp-800g-zr")),
        (0x54, cmis_lower!("synthetic-cmis-5-4-qsfp-dd-vdm")),
    ];

    const CMIS_MONITOR_AD: Range = Range {
        address: 0x50,
        page: 1,
        bank: 0,
        offset: 160,
        len: 1,
    };

    fn supply_monitor_bytes(snapshot: &mut Snapshot, range: Range, bytes: &[u8]) {
        snapshot.ranges.push(RangeObservation {
            range,
            outcome: RangeOutcome::Bytes(bytes.to_vec()),
            ..snapshot.ranges[0].clone()
        });
    }

    fn cmis_monitor_snapshot(reported: u8, lower: &[u8]) -> (Standard, Snapshot) {
        assert_eq!(lower[1], reported);
        let mut snapshot = view(&[(0, &lower[..3])]);
        let standard = super::standard(&snapshot, OpenOptions::default()).unwrap();
        assert_eq!(standard.family, Family::Cmis);
        assert!(!standard.assumed);
        // Supply only the bank evidence. This is not a request to acquire
        // 01h:142, nor is the bank advertisement evidence of populated lanes.
        supply_monitor_bytes(
            &mut snapshot,
            Range {
                offset: 142,
                ..CMIS_MONITOR_AD
            },
            &[1],
        );
        (standard, snapshot)
    }

    fn monitor_bank_one(standard: Standard) -> Vec<FieldEntry<'static>> {
        catalog::resolve(
            standard.decoded_revision,
            &FieldQuery {
                pattern: CMIS_TX_MONITOR.field,
                page: Some(CMIS_TX_MONITOR.page_id),
                lane: LaneSelection::All,
                bank: 1,
            },
        )
        .unwrap()
    }

    #[test]
    fn cmis_monitor_qualification_named_discovery_reads_only_the_advertisement() {
        let mut refusals = Vec::new();
        for (reported, lower) in CMIS_MONITOR_EDITIONS {
            let (standard, snapshot) = cmis_monitor_snapshot(reported, lower);
            let resolved = [Resolved {
                binding: &CMIS_TX_MONITOR,
                entries: monitor_bank_one(standard),
            }];
            let plan = binding_advertisement_reads(standard, &resolved, &snapshot, ReadMode::Named);
            match plan {
                Ok(reads) => assert_eq!(
                    reads.iter().map(|r| r.range).collect::<Vec<_>>(),
                    [CMIS_MONITOR_AD],
                    "reported {reported:02X}h"
                ),
                Err(error) => refusals.push(format!("{reported:02X}h: {error}")),
            }
        }
        assert!(refusals.is_empty(), "{}", refusals.join("\n"));
    }

    #[test]
    fn cmis_monitor_qualification_strict_mode_rejects_anomalous_revision() {
        let lower = cmis_lower!("fboss-cmis-anomalous-qsfpdd-400g-cr8");
        assert_eq!(lower[1], 0x05);
        let snapshot = view(&[(0, &lower[..3])]);
        let error = super::standard(&snapshot, OpenOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnknownRevision);
    }

    #[test]
    fn cmis_monitor_qualification_named_samples_are_complete_scalars() {
        let mut refusals = Vec::new();
        for (reported, lower) in CMIS_MONITOR_EDITIONS {
            let (standard, mut snapshot) = cmis_monitor_snapshot(reported, lower);
            supply_monitor_bytes(&mut snapshot, CMIS_MONITOR_AD, &[2]);
            let expected = (154..=168).step_by(2).map(|offset| Range {
                page: 0x11,
                ..range(offset, 2)
            });
            // With the advertisement already supplied this hits the sample
            // gate independently of the advertisement's own qualification.
            match plan_bindings(standard, &[&CMIS_TX_MONITOR], &snapshot) {
                Ok(plan) => assert_eq!(
                    plan.reads.iter().map(|r| r.range).collect::<Vec<_>>(),
                    expected.clone().collect::<Vec<_>>(),
                    "reported {reported:02X}h"
                ),
                Err(error) => refusals.push(format!("{reported:02X}h: {error}")),
            }
            // The binding resolver defaults to bank 0. For nonzero bank use
            // real resolved entries, the same admission and named gate, and
            // the same remaining-read planner, one scalar entry at a time.
            let entries = monitor_bank_one(standard);
            assert_eq!(entries.len(), expected.clone().count());
            for (entry, want) in entries.iter().zip(expected) {
                let want = Range { bank: 1, ..want };
                assert_eq!(
                    advertised(entry, &CMIS_TX_MONITOR, &snapshot),
                    PresenceOutcome::Advertised
                );
                assert_eq!(entry.range(), want);
                match ReadMode::Named.permits(entry, &CMIS_TX_MONITOR, want) {
                    Ok(true) => {
                        let plan = remaining_reads(standard, &[*entry], &snapshot).unwrap();
                        assert!(plan.refusals.is_empty());
                        assert_eq!(
                            plan.reads.iter().map(|r| r.range).collect::<Vec<_>>(),
                            [want]
                        );
                    }
                    Ok(false) => unreachable!("named mode returns an explicit refusal"),
                    Err(error) => {
                        refusals.push(format!("{reported:02X}h bank 1: {error}"));
                        break;
                    }
                }
            }
        }
        assert!(refusals.is_empty(), "{}", refusals.join("\n"));
    }

    // These are planner probes over real catalog rows, not public bindings.
    // PM details are explicitly requested only after the caller has a reason
    // to disambiguate and has established feature support.
    static CMIS_MEDIA_LANE_MASK: Binding = Binding {
        concept: Concept::TemperatureC,
        page_id: "CmisPage00hAdministrative",
        field: "media_lane_unsupported_lane_1",
        presence: &UNCONDITIONAL,
        ..CMIS_TX_MONITOR
    };
    static CMIS_PM_FEATURE: Binding = Binding {
        page_id: "CmisPage0ChModuleManagement",
        field: "consolidated_pm_feature_support",
        ..CMIS_MEDIA_LANE_MASK
    };
    const CMIS_PM_PAGE_AD: Range = Range {
        offset: 173,
        ..CMIS_MONITOR_AD
    };
    const CMIS_PM_SUPPORT: Range = Range {
        page: 0x0c,
        offset: 160,
        ..CMIS_MONITOR_AD
    };
    static CMIS_PM_DETAILS: Binding = Binding {
        field: "na_supported",
        presence: &openxcvr_core::field_catalog::FieldPresence::Compare {
            prerequisite: openxcvr_core::field_catalog::PrerequisiteEquals {
                field: "consolidated_pm_feature_support",
                loc: openxcvr_core::field_catalog::FieldLoc {
                    address: CMIS_PM_SUPPORT.address,
                    page: CMIS_PM_SUPPORT.page,
                    offset: CMIS_PM_SUPPORT.offset as u16,
                    len: CMIS_PM_SUPPORT.len,
                },
                banked: false,
                kind: FieldKind::U8,
                bit_offset: 0,
                bit_width: 8,
                expected: 0,
                content_switch: None,
            },
            op: openxcvr_core::field_catalog::CompareOp::Ne,
        },
        ..CMIS_PM_FEATURE
    };

    fn bank_pm_snapshot(reported: u8, flat: bool) -> (Standard, Snapshot) {
        let lower = match reported {
            0x30 => cmis_lower!("synthetic-cmis-3-0-qsfp-dd"),
            0x40 => cmis_lower!("fboss-cmis-4-0-qsfpdd-400g-fr4-multiport"),
            0x53 => cmis_lower!("fboss-cmis-5-3-osfp-800g-zr"),
            0x54 => cmis_lower!("synthetic-cmis-5-4-qsfp-dd-vdm"),
            _ => unreachable!("no fixture for {reported:02x}h"),
        };
        assert_eq!(lower[1], reported);
        assert_eq!(lower[2] & 0x80, 0);
        let mut head = [lower[0], lower[1], lower[2]];
        if flat {
            head[2] |= 0x80;
        }
        let snapshot = view(&[(0, &head)]);
        let standard = super::standard(&snapshot, OpenOptions::default()).unwrap();
        assert!(!standard.assumed);
        (standard, snapshot)
    }

    fn planned_ranges(plan: super::ReadPlan) -> Vec<Range> {
        plan.reads.into_iter().map(|r| r.range).collect()
    }

    fn assert_unqualified_neighbors(entry: &FieldEntry<'_>, byte: Range, neighbors: &[u8]) {
        for &offset in neighbors {
            let error = ReadMode::Named
                .permits(entry, &CMIS_TX_MONITOR, Range { offset, ..byte })
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert!(error.to_string().contains(&format!("byte {offset}.")));
        }
    }

    #[test]
    fn cmis_bank_pm_qualification_bank_discovery_at_30_and_40() {
        let bank_ad = Range {
            offset: 142,
            ..CMIS_MONITOR_AD
        };
        let mut refusals = Vec::new();
        for reported in [0x30, 0x40] {
            let (standard, snapshot) = bank_pm_snapshot(reported, false);
            let resolved = [Resolved {
                binding: &CMIS_TX_MONITOR,
                entries: monitor_bank_one(standard),
            }];
            let plan = |view: &Snapshot| {
                binding_advertisement_reads(standard, &resolved, view, ReadMode::Named)
                    .map(|reads| reads.into_iter().map(|r| r.range).collect::<Vec<_>>())
            };
            let (_, flat) = bank_pm_snapshot(reported, true);
            assert!(plan(&flat).unwrap().is_empty());
            assert_unqualified_neighbors(&resolved[0].entries[0], bank_ad, &[143]);
            match plan(&snapshot) {
                Ok(reads) => assert_eq!(reads, [bank_ad]),
                Err(error) => refusals.push(format!("{reported:02X}h: {error}")),
            }
            // Code 10b stays reserved at 3.0 but admits bank 1 at 4.0.
            // Reading the bank byte never proves any physical lane exists.
            for (code, admitted) in [(0, false), (1, true), (2, reported == 0x40), (3, false)] {
                let mut supplied = snapshot.clone();
                supply_monitor_bytes(&mut supplied, bank_ad, &[code]);
                let expected = if admitted {
                    &[CMIS_MONITOR_AD][..]
                } else {
                    &[]
                };
                assert_eq!(
                    plan(&supplied).unwrap(),
                    expected,
                    "{reported:02X}h / {code}"
                );
            }
        }
        assert!(refusals.is_empty(), "{}", refusals.join("\n"));
    }

    #[test]
    fn cmis_bank_pm_qualification_30_mask_is_one_module_byte() {
        let (standard, mut snapshot) = bank_pm_snapshot(0x30, false);
        supply_monitor_bytes(
            &mut snapshot,
            Range {
                offset: 142,
                ..CMIS_MONITOR_AD
            },
            &[0],
        );
        let mask = range(210, 1);
        let entry = entries(standard, &CMIS_MEDIA_LANE_MASK).unwrap()[0];
        assert_unqualified_neighbors(&entry, mask, &[209]);
        // The independently qualified far-end byte is still not requested.
        assert!(ReadMode::Named
            .permits(&entry, &CMIS_MEDIA_LANE_MASK, range(211, 1))
            .unwrap());
        assert_eq!(
            planned_ranges(plan_bindings(standard, &[&CMIS_MEDIA_LANE_MASK], &snapshot).unwrap()),
            [mask]
        );
    }

    #[test]
    fn cmis_bank_pm_qualification_54_page_advertisement() {
        let (standard, snapshot) = bank_pm_snapshot(0x54, false);
        let entry = entries(standard, &CMIS_PM_FEATURE).unwrap()[0];
        assert_unqualified_neighbors(&entry, CMIS_PM_PAGE_AD, &[172]);
        // The adjacent bank extension was independently qualified before this task.
        assert!(ReadMode::Named
            .permits(
                &entry,
                &CMIS_PM_FEATURE,
                Range {
                    offset: 174,
                    ..CMIS_PM_PAGE_AD
                }
            )
            .unwrap());
        assert_eq!(
            planned_ranges(plan_bindings(standard, &[&CMIS_PM_FEATURE], &snapshot).unwrap()),
            [CMIS_PM_PAGE_AD]
        );
    }

    #[test]
    fn cmis_bank_pm_qualification_54_feature_after_page_admission() {
        let (standard, mut snapshot) = bank_pm_snapshot(0x54, false);
        supply_monitor_bytes(&mut snapshot, CMIS_PM_PAGE_AD, &[0x80]);
        let entry = entries(standard, &CMIS_PM_FEATURE).unwrap()[0];
        assert_unqualified_neighbors(&entry, CMIS_PM_SUPPORT, &[159, 161]);
        assert_eq!(
            planned_ranges(plan_bindings(standard, &[&CMIS_PM_FEATURE], &snapshot).unwrap()),
            [CMIS_PM_SUPPORT]
        );
    }

    #[test]
    fn cmis_bank_pm_qualification_54_details_after_feature_support() {
        let (standard, mut snapshot) = bank_pm_snapshot(0x54, false);
        supply_monitor_bytes(&mut snapshot, CMIS_PM_PAGE_AD, &[0x80]);
        let unsupported = {
            let mut snapshot = snapshot.clone();
            supply_monitor_bytes(&mut snapshot, CMIS_PM_SUPPORT, &[0]);
            snapshot
        };
        assert!(plan_bindings(standard, &[&CMIS_PM_DETAILS], &unsupported)
            .unwrap()
            .reads
            .is_empty());
        supply_monitor_bytes(&mut snapshot, CMIS_PM_SUPPORT, &[0x54]);
        let details = Range {
            offset: 192,
            ..CMIS_PM_SUPPORT
        };
        let entry = entries(standard, &CMIS_PM_DETAILS).unwrap()[0];
        assert_unqualified_neighbors(&entry, details, &[191, 193]);
        assert_eq!(
            planned_ranges(plan_bindings(standard, &[&CMIS_PM_DETAILS], &snapshot).unwrap()),
            [details]
        );
        assert_eq!(
            planned_ranges(
                plan_bindings(standard, &[&CMIS_PM_DETAILS], &view_with_pm_page_ad(0x80)).unwrap()
            ),
            [CMIS_PM_SUPPORT]
        );
    }

    fn view_with_pm_page_ad(support: u8) -> Snapshot {
        let (_, mut snapshot) = bank_pm_snapshot(0x54, false);
        supply_monitor_bytes(&mut snapshot, CMIS_PM_PAGE_AD, &[support]);
        snapshot
    }

    #[test]
    fn cmis_bank_pm_qualification_does_not_grant_pm_page_presence() {
        let (old, _) = bank_pm_snapshot(0x53, false);
        let (standard, mut flat) = bank_pm_snapshot(0x54, true);
        supply_monitor_bytes(&mut flat, CMIS_PM_PAGE_AD, &[0x80]);
        let absent = view_with_pm_page_ad(0);
        for binding in [&CMIS_PM_FEATURE, &CMIS_PM_DETAILS] {
            assert!(entries(old, binding).is_err(), "5.3 has no Page 0Ch row");
            for snapshot in [&flat, &absent] {
                assert!(plan_bindings(standard, &[binding], snapshot)
                    .unwrap()
                    .reads
                    .is_empty());
            }
        }
        let entry = monitor_bank_one(old)[0];
        assert_unqualified_neighbors(&entry, CMIS_PM_PAGE_AD, &[173]);
    }

    #[test]
    fn cmis_bank_pm_qualification_54_nonzero_samples_need_no_pm_discovery() {
        let (standard, mut snapshot) = bank_pm_snapshot(0x54, false);
        supply_monitor_bytes(&mut snapshot, CMIS_MONITOR_AD, &[2]);
        let expected: Vec<_> = (154..=168)
            .step_by(2)
            .map(|offset| Range {
                page: 0x11,
                ..range(offset, 2)
            })
            .collect();
        assert_eq!(
            planned_ranges(plan_bindings(standard, &[&CMIS_TX_MONITOR], &snapshot).unwrap()),
            expected
        );
        for word in expected {
            supply_monitor_bytes(&mut snapshot, word, &[0x27, 0x10]);
        }
        assert!(plan_bindings(standard, &[&CMIS_TX_MONITOR], &snapshot)
            .unwrap()
            .reads
            .is_empty());
    }

    #[test]
    fn one_advertised_alternative_cannot_win_over_an_unresolved_candidate() {
        use openxcvr_core::field_catalog::FieldPresence;
        let standard = standard();
        let concept = Concept::LaserTemperatureC;
        let candidates: Vec<_> = bound(standard)
            .unwrap()
            .iter()
            .filter(|b| b.concept == concept)
            .collect();
        let FieldPresence::All(guard) = candidates[0].presence else {
            panic!("expected CMIS prerequisites")
        };
        // Make the first source's predicate independent of Page 01h, so
        // one source can be true while the second still needs evidence.
        let first = Binding {
            presence: &guard[0],
            ..*candidates[0]
        };
        let candidates = [&first, candidates[1]];
        let mut snapshot = view(&[(1, &[0x53, 0])]);
        let resolved = resolve_bindings(standard, &candidates, None).unwrap();
        assert_eq!(
            advertised(&resolved[0].entries[0], &first, &snapshot),
            PresenceOutcome::Advertised
        );
        assert!(matches!(
            unique_source(&resolved, concept, &snapshot),
            UniqueSource::Unresolved(PresenceOutcome::Need(_))
        ));
        let pending = plan_bindings(standard, &candidates, &snapshot).unwrap();
        assert_eq!(pending.reads.len(), 1);
        let ad = pending.reads[0].range;
        assert_eq!((ad.page, ad.offset, ad.len), (1, 159, 1));
        supply_monitor_bytes(&mut snapshot, ad, &[0]);
        assert!(
            matches!(unique_source(&resolved, concept, &snapshot), UniqueSource::Selected(r) if r.binding.field == "aux2_mon_value")
        );
        let data = planned_ranges(plan_bindings(standard, &candidates, &snapshot).unwrap());
        assert_eq!(data, [range(20, 2)]);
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
        // transmitter technology for wavelength and that reach. Byte 220
        // advertises TX power and module monitors; byte 221 advertises SW
        // Reset. Bytes 194–195 advertise status controls and flags. Byte 93's
        // Power Override qualifies the software power status. Neither startup
        // nor latched bytes are read.
        assert_eq!(planned(clei, &snapshot), [range(195, 1)]);
        assert_eq!(
            planned(None, &snapshot),
            [
                range(93, 1),
                range(130, 1),
                range(147, 1),
                range(194, 2),
                range(220, 2)
            ]
        );
        snapshot
            .ranges
            .extend(view(&[(93, &[0x01]), (194, &[0x00, 0x80]), (220, &[0x34, 0x01])]).ranges);
        assert_eq!(planned(clei, &snapshot), [range(129, 1)]);
        // Bytes 129 and 130 are adjacent advertisements, so the plan reads them together.
        assert_eq!(planned(None, &snapshot), [range(129, 2), range(147, 1)]);
        let advertisements = snapshot.ranges.len();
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
            snapshot.ranges.truncate(advertisements);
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
        // for media_lane_count, monitor advertisements for readings and
        // thresholds, the control/flag advertisements for status, and the CDR
        // advertisements (161, 162), which also gate their bypass bits.
        // Capability must not acquire any of those areas' payload.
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
                    !((page == 0 && matches!(offset, 3 | 8..=11 | 14..=17 | 26 | 202 | 210))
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
        let controls = Range {
            page: 1,
            ..range(155, 1)
        };
        let monitors_and_flags = Range {
            page: 1,
            ..range(157, 6)
        };
        assert_eq!(
            planned(&[(1, &[0x53, 0x00])]),
            [range(85, 1), banks, controls, monitors_and_flags]
        );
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
            [connector, banks, controls, monitors_and_flags]
        );
        forbid(&[(1, &[0x53, 0x00]), (85, &[0x02])]);
        assert_eq!(
            planned(&[(1, &[0x53, 0x00]), (85, &[0x01])]),
            [connector, banks, controls, monitors_and_flags]
        );
    }

    #[test]
    fn firmware_payload_with_declared_unknown_effect_is_not_supported() {
        // Bind a firmware leaf to the explicitly Unknown CMIS 5.4 Aux 2
        // monitor word without inventing production metadata.
        let binding = Binding {
            concept: Concept::RunningFirmwareMajor,
            field: "aux2_mon_value",
            discriminator: None,
            variants: &[],
            ..MEDIA_INTERFACE
        };
        let standard = Standard {
            reported_revision: 0x54,
            decoded_revision: Rev::CMIS_5_4,
            ..standard()
        };
        let snapshot = view(&[(1, &[0x54])]);
        let entry = entries(standard, &binding).unwrap().remove(0);
        let err = check_area_passive(standard, Area::Firmware, entry.range()).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::StateChangingRead);
        assert_eq!(
            entry_support(standard, &entry, &binding, &snapshot, &[], &|_| false)
                .unwrap_err()
                .kind(),
            ErrorKind::StateChangingRead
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
            project_lane: None,
            instance: None,
            page_id: "CmisPage2FhVdmAdvertisement",
            field: "power_saving_support",
            presence: &UNCONDITIONAL,
            lsb: None,
            alternative: false,
            omit_raw: &[],
            omit_storage_byte: None,
            count_offset: 0,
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
                entry_support(standard(), &resolved[0], &BINDING, &snapshot, &[], &|_| {
                    false
                })
                .unwrap();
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
