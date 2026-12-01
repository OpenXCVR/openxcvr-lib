use super::{
    bound, input,
    plan::{
        advertised, ambiguous_source, binding_advertisement_reads, check_area_passive,
        check_passive, cmis_lane_monitor_reads, discriminator_entries, effect_error,
        instanced_reading, matches, resolve_bindings, sample_area, split_cmis_lane_monitors,
        unavailable, unique_source, ReadMode, UniqueSource,
    },
    ReadPlan, Request,
};
use crate::{
    catalog::FieldEntry,
    generated::unified::{self as tables, *},
    xcvr::{diagnostics, firmware, health, media, monitoring, readings, ErrorKind, XcvrError},
};
use openxcvr_core::{
    observation::PresenceOutcome,
    types::management::{Range, Snapshot},
    Family,
};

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

pub(in crate::xcvr) fn binding_support(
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
pub(in crate::xcvr) fn unbound_reason(standard: Standard, concept: Concept) -> Reason {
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

pub(in crate::xcvr) fn presence_support(outcome: PresenceOutcome) -> Result<Support, XcvrError> {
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
            crate::observation::effect_reason(effect),
            "Use an explicitly authorized read instead.",
        )),
        PresenceOutcome::Invalid => Err(input("invalid presence prerequisite")),
    }
}

pub(super) fn entry_support(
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
