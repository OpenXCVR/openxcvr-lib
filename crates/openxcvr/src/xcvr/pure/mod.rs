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

mod capabilities;
mod decode;
mod plan;

pub(super) use capabilities::{binding_support, presence_support, unbound_reason};
pub use capabilities::{capabilities, capability_plan, supports, Capability, Reason, Support};
pub(crate) use capabilities::{
    capabilities_with_layout, capability_plan_with_layout, supports_with_layout,
};
pub(super) use decode::{area_values, decode, get_leaf, trim, unavailable_value};
pub use decode::{
    basic_observation, firmware, firmware_from_cdb, get, health, identity, latched_flags, readings,
    standard, status, vdm,
};
pub(crate) use decode::{
    get_with_layout, health_with_layout, identity_with_layout, media_with_layout,
    readings_with_layout,
};
pub(super) use plan::{
    advertised, advertisement_reads, binding_advertisement_reads, check_area_passive,
    check_passive_with_hint, discriminator_entries, effect_error, entries,
    plan_bindings_with_layout, read, read_plan_with_layout, resolve_bindings, revision_range,
    unanswered, unavailable, ReadMode,
};
pub use plan::{
    basic_observation_plan, check_passive, latched_flags_plan, read_plan, standard_plan,
};

use super::{revision, ErrorKind, OpenOptions, XcvrError};
use crate::{
    catalog,
    generated::unified::{self as tables, Area, Binding, Concept, Standard},
    observation::{engine, PlannedRead},
};
use openxcvr_core::types::management::{supplied_bytes, InputError, Range, Snapshot};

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
    supplied_bytes(view, range, view.generation, view.epoch).map_err(|e| match e {
        InputError::InsufficientInput { .. } => missing("range"),
        _ => input(e),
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
        .is_some_and(|catalog| engine::supports_revision(catalog, standard.decoded_revision))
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
