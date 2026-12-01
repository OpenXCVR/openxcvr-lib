use super::{
    basic_error, bound, bytes,
    capabilities::{
        binding_support, presence_support, supports_with_layout, unbound_reason, Reason, Support,
    },
    check_basic_standard, input, invalid, missing,
    plan::{
        advertised, ambiguous_source, check_area_passive, check_passive, discriminator_entries,
        effect_error, entries, instanced_reading, range, refuse_plan_only, resolve_bindings,
        revision_range, unavailable, unique_source, UniqueSource,
    },
    Request,
};
use crate::{
    catalog::{self, FieldEntry, FieldKind, LaneSelection},
    generated::unified::*,
    observation::{self, engine, BasicObservations, ObservationError},
    xcvr::{
        compose::{combine, Declaration, Operand},
        diagnostics, firmware, health, media, monitoring, readings, revision, status, ErrorKind,
        OpenOptions, XcvrError,
    },
};
use openxcvr_core::{
    observation::{
        evaluate_presence_with, field_raw_code, observe_field, FieldObservation, FieldValue,
        ObservationState, ObserveOptions, PresenceOutcome,
    },
    types::management::{ByteView, Snapshot},
    Family,
};

/// Decide the family and revision from the reported bytes under explicit options.
pub fn standard(view: &Snapshot, options: OpenOptions) -> Result<Standard, XcvrError> {
    let head = bytes(view, range(0, 2))?;
    let family = revision::family(head[0], head[1])?;
    let byte = bytes(view, revision_range(family))?[0];
    revision::decide(family, byte, options)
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
    observation::observe_basic(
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
    })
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
    if status::handles(Request::Concept(concept)) {
        return status::get(standard, concept, view, flat_memory);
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

pub(in crate::xcvr) fn unavailable_value(concept: Concept, reason: Reason) -> XcvrError {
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

pub(in crate::xcvr) fn get_leaf(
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
    let mut r = resolved.first().ok_or_else(|| not_decoded(concept))?;
    if r.binding.alternative {
        r = match unique_source(&resolved, concept, view) {
            UniqueSource::Selected(r) => r,
            UniqueSource::NotAdvertised => {
                return Err(unavailable_value(concept, Reason::NotAdvertised))
            }
            UniqueSource::Unresolved(outcome) => {
                presence_support(outcome)?;
                return Err(missing(concept.name()));
            }
            UniqueSource::Ambiguous => return Err(ambiguous_source(concept)),
        };
    }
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

pub(super) fn not_decoded(concept: Concept) -> XcvrError {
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

pub(super) fn cmis_smf_primary(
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

pub(super) fn cmis_smf_extension_entry(
    standard: Standard,
    primary: &FieldEntry<'_>,
    extension: CmisSmfExtension,
) -> Result<FieldEntry<'static>, XcvrError> {
    let mut found = engine::resolve_entries(
        standard.decoded_revision,
        extension.field,
        extension.page_id,
        0,
        LaneSelection::Unspecified,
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
pub(in crate::xcvr) fn trim(bytes: &[u8]) -> &[u8] {
    let len = bytes
        .iter()
        .rposition(|&b| b != b' ' && b != 0)
        .map_or(0, |i| i + 1);
    &bytes[..len]
}
pub(in crate::xcvr) fn decode(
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

/// Decode module readings from supplied observations, without acquiring bytes.
pub fn readings(standard: Standard, view: &Snapshot) -> Result<Readings, XcvrError> {
    readings_with_layout(standard, view, None)
}
pub(crate) fn readings_with_layout(
    standard: Standard,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Readings, XcvrError> {
    readings::decode(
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
    view.validate().map_err(input)?;
    health::Query::new(standard, view, flat_memory).area()
}

/// Decode status from a supplied snapshot with the same passive admission as the handle.
pub fn status(standard: Standard, view: &Snapshot) -> Result<Status, XcvrError> {
    status::status(standard, view, None)
}

/// Decode passive VDM observables and their thresholds from supplied bytes.
pub fn vdm(standard: Standard, view: &Snapshot) -> Result<Monitoring, XcvrError> {
    bound(standard)?;
    view.validate().map_err(input)?;
    monitoring::Query::new(standard, view, None).area()
}

/// Decode passive firmware registers from supplied bytes. No CDB is issued.
pub fn firmware(standard: Standard, view: &Snapshot) -> Result<Firmware, XcvrError> {
    view.validate().map_err(input)?;
    firmware::decode(standard, view, None)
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
/// Decode latched flags from already supplied observations, without performing I/O.
pub fn latched_flags(standard: Standard, view: &Snapshot) -> Result<LatchedFlags, XcvrError> {
    status::latched_flags(standard, view, None)
}

pub(in crate::xcvr) fn area_values(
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
