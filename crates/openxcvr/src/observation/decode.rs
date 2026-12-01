use super::{
    basic::monitor_entry,
    compliance::sff_compliance_refusal,
    engine::{field_has_write_only_bits, scaling_needs_bias_advertisement, state_changing_effects},
    plan::{clearing_consents, validate_field_entries, FieldPlanError, FIELD_PLAN_DEFAULT_LIMITS},
    AcquisitionContext, FieldObservation, FieldValue, ObservationState, ObserveOptions,
};
use crate::catalog::{family_catalog, FieldEntry};
use openxcvr_core::{
    observation::observe_field_with as observe_entry_with,
    types::management::{
        supplied_bytes, ByteView, CacheEpoch, InputError, ModuleGeneration, ReadEffect,
    },
    Family, Rev,
};

// ─── CMIS laser-bias scale advertisement ────────────────────────────────
//
// Every CMIS revision the schemas cover (3.0 through 5.3) defines the same
// advertisement (page 01h byte 160 bits 4:3: 00b x1, 01b x2, 10b x4, 11b
// reserved — CMIS 3.0 Table 45, CMIS 4.0 Table 8-42, CMIS 5.0/5.1
// Table 8-55, CMIS 5.2 Table 8-56, CMIS 5.3 Table 8-63) and scales the
// LaserBiasTx monitor by it ("unsigned integer in 2 uA increments, times
// the multiplier"). No covered revision defines a fixed bias scale without
// this advertisement.

const BIAS_ADVERTISEMENT_NOTE: &str =
    "TxBiasCurrentScalingFactor advertisement not supplied; laser bias scale undetermined";
const BIAS_RESERVED_NOTE: &str = "reserved TxBiasCurrentScalingFactor code";

/// The advertised multiplier for a CMIS laser-bias field: `Ok(None)` when
/// the advertisement is not supplied, `Ok(Some(factor))` for x1/x2/x4, and
/// an invalid marker for the reserved code.
fn bias_advertisement(
    revision: Rev,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Result<Option<f64>, ()> {
    let entry = match monitor_entry(
        revision,
        "CmisPage01hAdvertising",
        "tx_bias_current_scaling_factor",
    ) {
        Ok(entry) => entry,
        // No advertisement row: treat like an absent advertisement —
        // the scale is undetermined, never guessed.
        Err(_) => return Ok(None),
    };
    match supplied_bytes(view, entry.range(), generation, epoch) {
        Ok(bytes) => match (bytes[0] >> 3) & 0x03 {
            0 => Ok(Some(1.0)),
            1 => Ok(Some(2.0)),
            2 => Ok(Some(4.0)),
            _ => Err(()),
        },
        Err(InputError::InsufficientInput { .. }) => Ok(None),
        Err(_) => Err(()),
    }
}

/// Apply the laser-bias scale advertisement to one observation. Only a
/// value-producing observation is adjusted: reserved → invalid with no
/// value; advertisement absent → no scaled value (the not-supplied
/// representation); x1/x2/x4 → the correctly scaled value.
fn apply_bias_advertisement(
    entry: &FieldEntry<'_>,
    observation: &mut FieldObservation,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) {
    if !scaling_needs_bias_advertisement(entry) || observation.state != ObservationState::Valid {
        return;
    }
    match bias_advertisement(entry.rev, view, generation, epoch) {
        Ok(Some(factor)) => {
            if let Some(FieldValue::Scaled { value, .. }) = observation.value.as_mut() {
                *value *= factor;
            }
            observation.note = None;
        }
        Ok(None) => {
            observation.state = ObservationState::NotSupplied;
            observation.value = None;
            observation.note = Some(BIAS_ADVERTISEMENT_NOTE);
        }
        Err(()) => {
            observation.state = ObservationState::Invalid;
            observation.value = None;
            observation.note = Some(BIAS_RESERVED_NOTE);
        }
    }
}
// ─── Public decode entry points ─────────────────────────────────────────

/// The write-only refusal for one resolved entry: the entry's bytes are
/// classified against every catalog row overlapping them at the entry's
/// revision — exactly the classification the field read plan applies —
/// and a write-only byte (the entry's own row or a byte-sharing
/// neighbour's) refuses the decode: a read of a write-only location
/// returns undefined or vendor-specific bytes, so a decoded value would
/// report a guess as a fact. `None` when no write-only bit intersects the field
/// or the family has no catalog.
fn write_only_refusal(entry: &FieldEntry<'_>) -> Option<FieldObservation> {
    let catalog = family_catalog(entry.rev.family)?;
    field_has_write_only_bits(catalog, entry).then_some(FieldObservation {
        field: entry.row.name,
        lane: entry.lane,
        state: ObservationState::WriteOnlyRefused,
        value: None,
        note: None,
        presence_reasons: Vec::new(),
    })
}

/// Decode one resolved field from the supplied view with caller-supplied
/// acquisition evidence. The same family rules as [`observe_field`] apply;
/// [`SelectorAcquisition`](super::SelectorAcquisition) documents what the caller asserts (settled,
/// selector-stable acquisition) and what the library checks (a matching
/// assertion covering the row's bytes, agreeing with the snapshot's
/// selector byte and selecting the row's view). Content-multiplexed rows
/// without matching evidence are [`ObservationState::NotSupplied`].
pub fn observe_field_with(
    entry: &FieldEntry<'_>,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
    options: &ObserveOptions,
    context: &AcquisitionContext<'_>,
) -> FieldObservation {
    if let Some(refused) = sff_compliance_refusal(entry, view, generation, epoch) {
        return refused;
    }
    observe_field_admitted(entry, view, generation, epoch, options, context, false)
}

pub(crate) fn observe_field_decoded(
    entry: &FieldEntry<'_>,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
    clearing: bool,
) -> FieldObservation {
    observe_field_admitted(
        &FieldEntry {
            revision_probe: None,
            ..*entry
        },
        view,
        generation,
        epoch,
        &ObserveOptions {
            authorize_clear_on_read: clearing,
        },
        &AcquisitionContext::empty(),
        clearing,
    )
}

fn observe_field_admitted(
    entry: &FieldEntry<'_>,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
    options: &ObserveOptions,
    context: &AcquisitionContext<'_>,
    acknowledge: bool,
) -> FieldObservation {
    if let Some(refused) = write_only_refusal(entry) {
        return refused;
    }
    if family_catalog(entry.rev.family).is_some_and(|c| {
        state_changing_effects(c, entry.rev, entry.range())
            .into_iter()
            .any(|effect| {
                !(clearing_consents(options.authorize_clear_on_read, effect)
                    && (effect != ReadEffect::AcknowledgeStartupInterrupt || acknowledge))
            })
    }) {
        return FieldObservation {
            field: entry.row.name,
            lane: entry.lane,
            state: ObservationState::ClearOnReadRefused,
            value: None,
            note: Some("byte has a state-changing read effect"),
            presence_reasons: Vec::new(),
        };
    }
    let mut observation = observe_entry_with(entry, view, generation, epoch, options, context);
    apply_bias_advertisement(entry, &mut observation, view, generation, epoch);
    observation
}

/// Decode one resolved field from the supplied view.
///
/// The same family rules as [`observe_basic`](super::observe_basic) apply, so the generic field
/// path cannot bypass them: SFF-8636 / SFF-8472 decodes are admitted only
/// where the snapshot's revision-compliance byte establishes applicability
/// to the schema revision (otherwise [`ObservationState::UnsupportedRevision`]
/// with no value), and CMIS laser-bias fields apply the
/// TxBiasCurrentScalingFactor advertisement (an absent advertisement yields
/// no scaled value; a reserved code is invalid).
///
/// Stage 1 admission applies before any value: the snapshot's reported CMIS
/// revision (lower memory byte 1), presence prerequisites, and — for
/// selector-multiplexed rows such as Page 14h diagnostics — acquisition
/// evidence. This entry point behaves exactly as
/// [`observe_field_with`] with an empty context: content-multiplexed rows
/// decode only through the context-taking variants.
///
/// Fields intersecting write-only bits are [`ObservationState::WriteOnlyRefused`]
/// with no value. Readable bits in the same byte remain decodable. State-changing
/// bytes are refused unless `options` authorizes their observation.
/// Missing bytes are [`ObservationState::NotSupplied`]; view-level problems
/// (overlapping observations, stale stamps) are
/// [`ObservationState::Invalid`]; nothing is ever zero-filled.
pub fn observe_field(
    entry: &FieldEntry<'_>,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
    options: &ObserveOptions,
) -> FieldObservation {
    observe_field_with(
        entry,
        view,
        generation,
        epoch,
        options,
        &AcquisitionContext::empty(),
    )
}
/// Decode resolved entries from a supplied view with caller-supplied
/// acquisition evidence, one [`FieldObservation`] per entry in entry order.
/// See [`observe_fields`] and [`observe_field_with`].
/// The context parameter extends the established `observe_fields` shape
/// (seven parameters) by exactly the Stage 1 evidence argument.
#[allow(clippy::too_many_arguments)]
pub fn observe_fields_with(
    family: Family,
    revision: Rev,
    entries: &[FieldEntry<'_>],
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
    options: &ObserveOptions,
    context: &AcquisitionContext<'_>,
) -> Result<Vec<FieldObservation>, FieldPlanError> {
    validate_field_entries(family, revision, entries, FIELD_PLAN_DEFAULT_LIMITS)?;
    Ok(entries
        .iter()
        .map(|entry| observe_field_with(entry, view, generation, epoch, options, context))
        .collect())
}

/// Decode resolved entries from a supplied view, one
/// [`FieldObservation`] per entry in entry order (name, lane, state,
/// value with unit, note). The same family rules as [`observe_field`]
/// apply per entry — SFF compliance admission, the write-only refusal
/// and the CMIS bias advertisement — so this bulk path cannot bypass
/// them, and an entry the field read plan refused for write-only bytes
/// surfaces here as [`ObservationState::WriteOnlyRefused`] with no
/// value. View-level problems are per-entry states, never zero-filled.
/// Stage 1 admission (reported revision, presence prerequisites,
/// selector-content evidence) applies per entry; this entry point
/// behaves exactly as with an empty acquisition context.
pub fn observe_fields(
    family: Family,
    revision: Rev,
    entries: &[FieldEntry<'_>],
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
    options: &ObserveOptions,
) -> Result<Vec<FieldObservation>, FieldPlanError> {
    observe_fields_with(
        family,
        revision,
        entries,
        view,
        generation,
        epoch,
        options,
        &AcquisitionContext::empty(),
    )
}
