use super::{
    compliance::{
        compliance_admits, compliance_entry, compliance_field, read_reported_compliance,
        reported_compliance_for, verify_cmis_revision,
    },
    engine::{
        admission_bytes, entry_constants, entry_discriminator, entry_prerequisite, entry_span,
        resolve_entries, scaling_needs_bias_advertisement, supports_revision,
    },
    observe_field, FieldObservation, ObserveOptions, PlannedRead, ReportedCompliance,
};
use crate::catalog::{family_catalog, FieldEntry, LaneSelection};
use openxcvr_core::{
    observation::{evaluate_presence, PresenceOutcome},
    types::management::{ByteView, CacheEpoch, InputError, ModuleGeneration, Range},
    Family, Rev,
};

pub(super) fn monitor_entry(
    revision: Rev,
    page: &'static str,
    name: &'static str,
) -> Result<FieldEntry<'static>, ObservationError> {
    match resolve_entries(revision, name, page, 0, LaneSelection::Unspecified) {
        Ok(mut entries) if entries.len() == 1 => Ok(entries.remove(0)),
        _ => Err(ObservationError::MonitorRowAbsent {
            page,
            name,
            rev: revision,
        }),
    }
}

/// One lane's monitor triple.
#[derive(Debug, Clone, PartialEq)]
pub struct LaneObservation {
    /// The lane's 1-based index.
    pub lane: u16,
    /// The lane's transmit-bias monitor.
    pub tx_bias: FieldObservation,
    /// The lane's transmit-power monitor.
    pub tx_power: FieldObservation,
    /// The lane's receive-power monitor.
    pub rx_power: FieldObservation,
}

/// The basic observation set for one snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct BasicObservations {
    /// The decoder's schema revision (byte-proven for CMIS).
    pub revision: Rev,
    /// The revision compliance the snapshot reports (SFF-8636 page 00h
    /// byte 1; SFF-8472 A0h byte 94), with the schema's meaning for the
    /// code. `None` for CMIS (whose revision byte is already proven into
    /// `revision`) and when the compliance byte is not supplied.
    pub reported_compliance: Option<ReportedCompliance>,
    /// Case temperature.
    pub temperature: FieldObservation,
    /// Supply voltage.
    pub supply_voltage: FieldObservation,
    /// Per-lane monitor triples, in lane order.
    pub lanes: Vec<LaneObservation>,
}

/// Why a basic-observation decode failed.
#[derive(Debug, thiserror::Error)]
pub enum ObservationError {
    /// The family has no basic-observation decode.
    #[error("unsupported family {0:?} for basic observations")]
    UnsupportedFamily(Family),
    /// The revision has no basic-observation decode.
    #[error("unsupported revision {rev:?} for basic observations")]
    UnsupportedRevision {
        /// The revision that was refused.
        rev: Rev,
    },
    /// The snapshot's own revision byte disagrees with the requested one.
    #[error("snapshot revision byte 0x{byte:02x} disagrees with requested {requested:?}")]
    RevisionMismatch {
        /// The revision the decode requested.
        requested: Rev,
        /// The raw revision byte the snapshot supplied.
        byte: u8,
    },
    /// The snapshot does not supply the CMIS revision byte.
    #[error("the snapshot does not supply the CMIS revision byte (lower memory byte 1)")]
    MissingRevisionByte,
    /// A monitor field's catalog row is absent at the revision.
    #[error("catalog row for {page}::{name} absent at {rev:?}")]
    MonitorRowAbsent {
        /// The row's page id.
        page: &'static str,
        /// The row's field name.
        name: &'static str,
        /// The revision the row is absent at.
        rev: Rev,
    },
    /// The supplied view failed validation.
    #[error("invalid supplied view: {0}")]
    Input(InputError),
}

/// The five basic monitor fields per family, named by their schema page and
/// field names. The catalog supplies every location, width and scaling.
struct BasicMonitors {
    temperature: (&'static str, &'static str),
    supply_voltage: (&'static str, &'static str),
    tx_bias: (&'static str, &'static str),
    tx_power: (&'static str, &'static str),
    rx_power: (&'static str, &'static str),
}

const CMIS_MONITORS: BasicMonitors = BasicMonitors {
    temperature: ("CmisLowerMemory", "temp_mon_value"),
    supply_voltage: ("CmisLowerMemory", "vcc_mon_voltage"),
    tx_bias: ("CmisPage11hLaneStatus", "laser_bias_tx"),
    tx_power: ("CmisPage11hLaneStatus", "optical_power_tx"),
    rx_power: ("CmisPage11hLaneStatus", "optical_power_rx"),
};

const SFF8636_MONITORS: BasicMonitors = BasicMonitors {
    temperature: ("Sff8636LowerMemory", "temperature"),
    supply_voltage: ("Sff8636LowerMemory", "supply_voltage"),
    tx_bias: ("Sff8636LowerMemory", "tx_bias_lane"),
    tx_power: ("Sff8636LowerMemory", "tx_power_lane"),
    rx_power: ("Sff8636LowerMemory", "rx_power_lane"),
};

const SFF8472_MONITORS: BasicMonitors = BasicMonitors {
    temperature: ("page_a2h_diagnostics_base", "temperature"),
    supply_voltage: ("page_a2h_diagnostics_base", "supply_voltage"),
    tx_bias: ("page_a2h_diagnostics_base", "tx_bias"),
    tx_power: ("page_a2h_diagnostics_base", "tx_power"),
    rx_power: ("page_a2h_diagnostics_base", "rx_power"),
};

fn monitors(family: Family) -> Option<&'static BasicMonitors> {
    match family {
        Family::Cmis => Some(&CMIS_MONITORS),
        Family::Sff8636 => Some(&SFF8636_MONITORS),
        Family::Sff8472 => Some(&SFF8472_MONITORS),
        Family::CCmis | Family::Elsfp => None,
    }
}
/// Decode the basic observation set from a supplied snapshot.
///
/// Per-field outcomes are explicit: an absent optional page leaves the lane
/// monitors [`ObservationState::NotSupplied`](super::ObservationState::NotSupplied); missing external-calibration
/// constants are [`ObservationState::Uncalibrated`](super::ObservationState::Uncalibrated); no decode error is
/// ever converted to zero. A snapshot whose reported compliance does not
/// establish the schema revision decodes nothing: every field observation
/// is [`ObservationState::UnsupportedRevision`](super::ObservationState::UnsupportedRevision) with no value, and the
/// result still reports what the module said (see
/// [`BasicObservations::reported_compliance`]).
pub fn observe_basic(
    family: Family,
    revision: Rev,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
    options: ObserveOptions,
) -> Result<BasicObservations, ObservationError> {
    let catalog = family_catalog(family).ok_or(ObservationError::UnsupportedFamily(family))?;
    if !supports_revision(catalog, revision) {
        return Err(ObservationError::UnsupportedRevision { rev: revision });
    }
    if family == Family::Cmis {
        verify_cmis_revision(revision, view, generation, epoch)?;
    }
    let monitors = monitors(family).ok_or(ObservationError::UnsupportedFamily(family))?;

    // What the module reports, for the result — read failures here leave
    // nothing reported; the per-field gate decides the decode outcomes.
    let reported_compliance =
        read_reported_compliance(revision, view, generation, epoch).unwrap_or_default();

    let temperature_entry =
        monitor_entry(revision, monitors.temperature.0, monitors.temperature.1)?;
    let supply_entry = monitor_entry(
        revision,
        monitors.supply_voltage.0,
        monitors.supply_voltage.1,
    )?;
    let tx_bias_entry = monitor_entry(revision, monitors.tx_bias.0, monitors.tx_bias.1)?;
    let tx_power_entry = monitor_entry(revision, monitors.tx_power.0, monitors.tx_power.1)?;
    let rx_power_entry = monitor_entry(revision, monitors.rx_power.0, monitors.rx_power.1)?;

    let temperature = observe_field(&temperature_entry, view, generation, epoch, &options);
    let supply_voltage = observe_field(&supply_entry, view, generation, epoch, &options);

    // Module-scope monitors stay module-scope; the lane triple enumerates
    // the row's own lane dimension (SFF-8472 has a single module-scope
    // monitor serving its one lane).
    let lane_numbers: Vec<Option<u16>> = match &tx_bias_entry.row.instances {
        Some(dimension) => (dimension.first..=dimension.last).map(Some).collect(),
        None => vec![None],
    };
    let mut lanes = Vec::with_capacity(lane_numbers.len());
    for lane in lane_numbers {
        let select = |entry: &FieldEntry<'static>| {
            resolve_entries(
                revision,
                entry.row.name,
                entry.row.page_id,
                0,
                lane.map_or(LaneSelection::Unspecified, LaneSelection::One),
            )
        };
        let (bias, tx, rx) = (
            select(&tx_bias_entry),
            select(&tx_power_entry),
            select(&rx_power_entry),
        );
        let (bias_entry, tx_entry, rx_entry) = match (bias, tx, rx) {
            (Ok(mut b), Ok(mut t), Ok(mut r)) if b.len() == 1 && t.len() == 1 && r.len() == 1 => {
                (b.remove(0), t.remove(0), r.remove(0))
            }
            _ => {
                return Err(ObservationError::MonitorRowAbsent {
                    page: tx_bias_entry.row.page_id,
                    name: tx_bias_entry.row.name,
                    rev: revision,
                })
            }
        };
        let bias = observe_field(&bias_entry, view, generation, epoch, &options);
        let tx = observe_field(&tx_entry, view, generation, epoch, &options);
        let rx = observe_field(&rx_entry, view, generation, epoch, &options);
        lanes.push(LaneObservation {
            lane: lane.unwrap_or(1),
            tx_bias: bias,
            tx_power: tx,
            rx_power: rx,
        });
    }
    Ok(BasicObservations {
        revision,
        reported_compliance,
        temperature,
        supply_voltage,
        lanes,
    })
}

// ─── Basic observation read plan ──────────────────────────────────────
//
// `observe_basic` decodes from a supplied view; nothing tells a caller
// which bytes to acquire. This section is that answer, as a library-owned
// plan: the exact ranges the decode reads, derived from the same catalog
// rows and monitor entries `observe_basic` uses — never from a second
// hand-written offset table. Two stages, because what the decode reads
// depends on bytes that are only known after reading:
//
//   1. [`basic_read_prelude`]: the fixed per-family gate ranges (CMIS
//      revision byte; SFF compliance byte; the SFF-8472 external-
//      calibration discriminator byte), all from catalog rows.
//   2. [`basic_read_remaining`]: takes the prelude bytes through any
//      [`ByteView`] and returns the monitor ranges the decode would read
//      — the five monitors' instance spans, the CMIS bias advertisement,
//      and the SFF-8472 external-calibration constants only when the
//      discriminator says external. It refuses when the prelude is
//      missing, unsupported, reserved, or names a revision other than the
//      one requested, mirroring the gates `observe_basic` applies.
//
// A caller that acquires the prelude, then the returned ranges, and feeds
// everything to `observe_basic` gets exactly the result a full snapshot
// would give (the tests prove this by recording every byte the decoders
// touch). Flat-memory modules make upper pages optional, not failures: a
// module reporting flat memory implements only page 00h, so the plan marks
// every upper-page range optional — the decode yields `NotSupplied`, the
// same outcome `observe_basic` produces for an absent optional page.
//
// Clear-on-read bytes are never planned: every range comes from a monitor,
// gate or constant row (or a discriminator location), and the tests prove
// for every family and supported revision that no planned range covers a
// row carrying [`openxcvr_core::types::management::ReadEffect::ClearOnRead`]
// (the CMIS lower-page flag bytes 8..=11 among them).

/// One planned acquisition: the exact byte range, whether absence is an
/// Why a basic-observation read plan was refused.
#[derive(Debug, thiserror::Error)]
pub enum BasicPlanError {
    /// The family has no basic-observation plan.
    #[error("unsupported family {0:?} for the basic observation read plan")]
    UnsupportedFamily(Family),
    /// The revision has no basic-observation plan.
    #[error("unsupported revision {rev:?} for the basic observation read plan")]
    UnsupportedRevision {
        /// The revision that was refused.
        rev: Rev,
    },
    /// The snapshot's own revision byte disagrees with the requested one.
    #[error("snapshot revision byte 0x{byte:02x} disagrees with requested {requested:?}")]
    RevisionMismatch {
        /// The revision the plan requested.
        requested: Rev,
        /// The raw revision byte the snapshot supplied.
        byte: u8,
    },
    /// A prelude byte the plan needs is absent from the view.
    #[error("the prelude byte at {range:?} is not supplied")]
    PreludeMissing {
        /// The missing prelude range.
        range: Range,
    },
    /// The reported compliance code does not admit a decode at the schema
    /// revision.
    #[error("reported compliance code 0x{code:02x} ({meaning}) does not admit a decode at the schema revision")]
    ComplianceRefused {
        /// The family whose compliance byte refused the decode.
        family: Family,
        /// The raw compliance code.
        code: u8,
        /// The schema's meaning for the code.
        meaning: &'static str,
    },
    /// A monitor field's catalog row is absent at the revision.
    #[error("catalog row for {page}::{name} absent at {rev:?}")]
    MonitorRowAbsent {
        /// The row's page id.
        page: &'static str,
        /// The row's field name.
        name: &'static str,
        /// The revision the row is absent at.
        rev: Rev,
    },
    /// The supplied view failed validation.
    #[error("invalid supplied view: {0}")]
    Input(InputError),
}

/// The five monitor names of one family, in decode order.
fn monitor_names(family: Family) -> Option<[(&'static str, &'static str); 5]> {
    monitors(family).map(|m| {
        [
            m.temperature,
            m.supply_voltage,
            m.tx_bias,
            m.tx_power,
            m.rx_power,
        ]
    })
}
/// monitor_entry with the plan's error type. monitor_entry only fails
/// with MonitorRowAbsent (its body collapses every resolution failure into
/// that one refusal), so no decode-state error can leak through here.
fn plan_monitor_entry(
    revision: Rev,
    page: &'static str,
    name: &'static str,
) -> Result<FieldEntry<'static>, BasicPlanError> {
    monitor_entry(revision, page, name).map_err(|_| BasicPlanError::MonitorRowAbsent {
        page,
        name,
        rev: revision,
    })
}

/// The fixed per-family prelude: the ranges whose bytes decide everything
/// the rest of the plan needs to know — whether the module's reported
/// revision/compliance admits a decode at all (CMIS lower-memory revision
/// byte; SFF-8636 lower-page and SFF-8472 A0h compliance byte), and which
/// calibration variant the SFF-8472 monitor rows decode under (the rows'
/// external-calibration discriminator location). Every location is a
/// catalog row's; nothing here is a second offset table.
///
/// The SFF-8472 discriminator byte is part of the fixed prelude (not of
/// the remaining ranges) so that one acquire-decide-acquire round serves
/// every module: the constants it gates cannot be decided before its byte
/// exists. The consequence is deliberate and documented: when the
/// compliance byte refuses the decode, the prelude has named one byte
/// (the discriminator) that the refusal path does not read — a one-byte
/// over-read on a non-conforming module, traded for a two-round shape.
pub fn basic_read_prelude(
    family: Family,
    revision: Rev,
) -> Result<Vec<PlannedRead>, BasicPlanError> {
    let catalog = family_catalog(family).ok_or(BasicPlanError::UnsupportedFamily(family))?;
    if !supports_revision(catalog, revision) {
        return Err(BasicPlanError::UnsupportedRevision { rev: revision });
    }
    let names = monitor_names(family).ok_or(BasicPlanError::UnsupportedFamily(family))?;
    let mut reads = Vec::new();
    // The revision/compliance gate row.
    match family {
        Family::Cmis => {
            let entry = plan_monitor_entry(revision, "CmisLowerMemory", "cmis_revision")?;
            reads.push(PlannedRead::new(entry.range(), entry.row.name));
        }
        Family::Sff8636 | Family::Sff8472 => {
            let (page, name) =
                compliance_field(family).expect("every SFF family has a compliance field");
            let entry = compliance_entry(revision, page, name).map_err(|_| {
                BasicPlanError::MonitorRowAbsent {
                    page,
                    name,
                    rev: revision,
                }
            })?;
            reads.push(PlannedRead::new(entry.range(), entry.row.name));
        }
        _ => return Err(BasicPlanError::UnsupportedFamily(family)),
    }
    for (page, name) in names {
        let entry = plan_monitor_entry(revision, page, name)?;
        if let Some((range, purpose)) = entry_prerequisite(&entry) {
            if !reads.iter().any(|r| r.range == range) {
                reads.push(PlannedRead::new(range, purpose));
            }
        }
    }
    // The monitor rows' external-calibration discriminators (unique, in
    // monitor order). SFF-8472's five rows share one location.
    for (page, name) in names {
        let Ok(entry) = monitor_entry(revision, page, name) else {
            continue;
        };
        if let Some((range, purpose)) = entry_discriminator(&entry) {
            if !reads.iter().any(|read| read.range == range) {
                reads.push(PlannedRead::new(range, purpose));
            }
        }
    }
    Ok(reads)
}

/// One byte at a prelude range, or the typed refusal naming the range.
fn prelude_byte(
    range: Range,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Result<u8, BasicPlanError> {
    match admission_bytes(range, view, generation, epoch) {
        Ok(Some(bytes)) => Ok(bytes[0]),
        Ok(None) => Err(BasicPlanError::PreludeMissing { range }),
        Err(other) => Err(BasicPlanError::Input(other)),
    }
}

/// The remaining ranges the decode reads, given the prelude bytes: the
/// five monitors' exact instance spans, plus the CMIS
/// TxBiasCurrentScalingFactor advertisement when a monitor's scaling is
/// qualified by it, plus the SFF-8472 external-calibration constants only
/// when the discriminator byte says external calibration. Refuses when
/// the prelude bytes are missing, when the reported revision/compliance
/// does not admit a decode at the requested revision (the same gates
/// [`observe_basic`] applies), or when the view itself is invalid — in
/// which refusal cases no monitor byte is planned at all.
pub fn basic_read_remaining(
    family: Family,
    revision: Rev,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Result<Vec<PlannedRead>, BasicPlanError> {
    let catalog = family_catalog(family).ok_or(BasicPlanError::UnsupportedFamily(family))?;
    if !supports_revision(catalog, revision) {
        return Err(BasicPlanError::UnsupportedRevision { rev: revision });
    }
    let names = monitor_names(family).ok_or(BasicPlanError::UnsupportedFamily(family))?;
    // Gate the decode on the prelude bytes, mirroring observe_basic.
    match family {
        Family::Cmis => {
            let entry = plan_monitor_entry(revision, "CmisLowerMemory", "cmis_revision")?;
            let byte = prelude_byte(entry.range(), view, generation, epoch)?;
            match Rev::from_major_byte_cmis(byte) {
                None => {
                    return Err(BasicPlanError::UnsupportedRevision {
                        rev: Rev {
                            family: Family::Cmis,
                            major: byte >> 4,
                            minor: byte & 0x0f,
                        },
                    })
                }
                Some(detected) if detected != revision => {
                    return Err(BasicPlanError::RevisionMismatch {
                        requested: revision,
                        byte,
                    })
                }
                Some(_) => {}
            }
        }
        Family::Sff8636 | Family::Sff8472 => {
            let (page, name) =
                compliance_field(family).expect("every SFF family has a compliance field");
            let entry = compliance_entry(revision, page, name).map_err(|_| {
                BasicPlanError::MonitorRowAbsent {
                    page,
                    name,
                    rev: revision,
                }
            })?;
            let code = prelude_byte(entry.range(), view, generation, epoch)?;
            if !compliance_admits(family, code, revision) {
                return Err(BasicPlanError::ComplianceRefused {
                    family,
                    code,
                    meaning: reported_compliance_for(family, code).meaning,
                });
            }
        }
        _ => return Err(BasicPlanError::UnsupportedFamily(family)),
    }
    let mut reads = Vec::new();
    for (page, name) in names {
        let entry = plan_monitor_entry(revision, page, name)?;
        match evaluate_presence(&entry, view, generation, epoch) {
            PresenceOutcome::Advertised => {}
            PresenceOutcome::Need(range)
            | PresenceOutcome::Unknown {
                missing: Some(range),
                ..
            } => {
                reads.push(PlannedRead::new(range, entry.row.name));
                continue;
            }
            _ => continue,
        }
        reads.push(PlannedRead::new(entry_span(&entry), entry.row.name));
        // External-calibration constants: planned only when the row's own
        // discriminator byte says the external variant applies.
        if let Some(discriminator) = &entry.row.discriminator {
            let byte = prelude_byte(discriminator.loc.range(0), view, generation, epoch)?;
            if byte & (1 << discriminator.bit) == 0 {
                continue;
            }
            reads.extend(
                entry_constants(&entry)
                    .into_iter()
                    .map(|(range, purpose)| PlannedRead::new(range, purpose)),
            );
        }
    }
    // CMIS: the TxBiasCurrentScalingFactor advertisement, when a planned
    // monitor's scaling is qualified by it (the same test
    // apply_bias_advertisement uses).
    if family == Family::Cmis {
        let bias = plan_monitor_entry(revision, names[2].0, names[2].1)?;
        if scaling_needs_bias_advertisement(&bias) {
            let advertisement = plan_monitor_entry(
                revision,
                "CmisPage01hAdvertising",
                "tx_bias_current_scaling_factor",
            )?;
            reads.push(PlannedRead::new(
                advertisement.range(),
                advertisement.row.name,
            ));
        }
    }
    Ok(reads)
}
