//! Basic observations decoded from a supplied byte snapshot: module
//! temperature, supply voltage and per-lane TX bias, TX power and RX power,
//! with typed values, units and explicit validity states. No I/O.
//!
//! Family dispatch selects the generated catalog table; the five monitor
//! fields are located through the catalog (never hard-coded offsets). The
//! revision actually used is proven against the snapshot itself: CMIS
//! against the lower-memory revision byte, and SFF-8636 / SFF-8472 against
//! the revision-compliance byte the module reports (SFF-8636 page 00h
//! byte 1; SFF-8472 A0h byte 94). A decode is admitted only where the
//! reported code establishes applicability to the schema revision —
//! SFF-8636 0Ah (Rev 2.12; SFF-8636 Rev 2.12 § 6.2.2 Table 6-4, PDF p. 33)
//! and SFF-8472 0Ah (Rev 12.5, which the 12.5a schema implements; SFF-8472
//! Rev 12.5a § 8.11 Table 8-8, PDF p. 35). Every other code — including 00h
//! "unspecified", earlier revisions, and reserved codes — yields an
//! explicit unsupported/undetermined-revision outcome with no value, on
//! this surface and on the single-field [`observe_field`] path alike.
//!
//! CMIS laser bias is scaled by the page-01h TxBiasCurrentScalingFactor
//! advertisement (00b x1, 01b x2, 10b x4, 11b reserved; every schema-covered
//! CMIS revision from 3.0 to 5.3 defines the same advertisement at page 01h
//! byte 160 bits 4:3). With the advertisement absent the scale is
//! undetermined — the value can be off by up to 4x — so no scaled value is
//! produced; a reserved code is explicitly invalid.

mod basic;
mod compliance;
mod decode;
pub(crate) mod engine;
mod plan;

pub use basic::{
    basic_read_prelude, basic_read_remaining, observe_basic, BasicObservations, BasicPlanError,
    LaneObservation, ObservationError,
};
pub use compliance::ReportedCompliance;
pub(crate) use decode::observe_field_decoded;
pub use decode::{observe_field, observe_field_with, observe_fields, observe_fields_with};
pub(crate) use engine::{
    range_is_qualified_passive, restrictive_effects, underneath_effects, write_only_mask,
};
pub(crate) use plan::{
    clearing_consents, coalesce_field_reads, effect_reason, field_effect_refusal,
    field_read_prerequisites_with, field_read_remaining_clearing, field_read_remaining_decoded,
    restrictive_effect,
};
pub use plan::{
    field_read_plan, field_read_plan_with_limits, field_read_prelude, field_read_prerequisites,
    field_read_remaining, AcquisitionRequirement, FieldAdmissionReason, FieldAdmissionRefusal,
    FieldPlanError, FieldPlanLimits, FieldPlanRefusal, FieldPlanRefusalReason, FieldReadPlan,
    FieldRemainingPlan, FIELD_PLAN_DEFAULT_LIMITS,
};

pub use openxcvr_core::observation::{
    optical_power_dbm, FieldObservation, FieldValue, ObservationState, ObserveOptions, OpticalDbm,
    OpticalDbmValue,
};
pub use openxcvr_core::observation::{AcquisitionContext, SelectorAcquisition};

use openxcvr_core::types::management::Range;

/// One planned acquisition: the exact byte range, whether absence is an
/// expected decode outcome rather than an acquisition failure, and the
/// catalog field these bytes serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedRead {
    /// The exact byte range to acquire.
    pub range: Range,
    /// A missing optional range is an expected `NotSupplied` outcome in
    /// the decode, not an acquisition failure. Optional ranges are exactly
    /// the upper-page ones (page != 0): a flat-memory module implements
    /// only page 00h — CMIS `memory_model` (lower memory byte 2 bit 7,
    /// 1b = "Flat memory (Page 00h supported only)") and SFF-8636
    /// `flat_memory` (byte 2 bit 2, 1b = "Flat memory; lower memory and
    /// upper page 00h only"). The SFF families' basic-set bytes all live
    /// in always-present windows (SFF-8636 lower page; SFF-8472 A0h/A2h).
    pub optional: bool,
    /// The field these bytes serve: the catalog row's effective name for
    /// monitor, gate and constant ranges, and the discriminator's schema
    /// field path for discriminator ranges.
    pub purpose: &'static str,
}

impl PlannedRead {
    /// A range in an upper page (page != 0) is optional: flat-memory
    /// modules do not implement it (see the field documentation).
    fn new(range: Range, purpose: &'static str) -> Self {
        Self {
            range,
            optional: range.page != 0,
            purpose,
        }
    }
}
