//! Caller-executed CMIS Page 14h diagnostics selection and acquisition.

use super::{
    pure, Concept, ErrorKind, Standard, StepAction, StepFailure, StepOutcome, Value, Xcvr,
    XcvrError,
};
use crate::catalog::{FieldEntry, Unit};
use crate::generated::unified::{self as tables, Binding, ConceptKind};
use crate::observation::{
    observe_field_with, AcquisitionContext, ObserveOptions, SelectorAcquisition,
};
use openxcvr_core::field_catalog::{FieldPresence, SettlingKind};
use openxcvr_core::observation::{
    evaluate_page_presence, evaluate_presence, FieldValue, ObservationState, PresenceOutcome,
};
use openxcvr_core::transport::I2C_ADDR_MODULE;
use openxcvr_core::types::management::{
    ByteView, CacheEpoch, Freshness, ModuleGeneration, MonoTime, ObservationSource,
    ObservationStamp, Range, RangeObservation, RangeOutcome, ReadRequester, Snapshot,
};
use openxcvr_core::{Family, Rev};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

const PAGE: &str = "CmisPage14hDiagnosticsResults";
const LANES_PER_BANK: u16 = 8;
const MAX_LANES: u16 = 32 * LANES_PER_BANK;
const HEADER: Range = Range {
    address: I2C_ADDR_MODULE,
    page: 0,
    bank: 0,
    offset: 1,
    len: 2,
};
const LAYOUT: Range = Range {
    offset: 2,
    len: 1,
    ..HEADER
};
const T_DDCS: Duration = Duration::from_millis(10); // CMIS 5.3 Table 10-5; same bound in 5.0–5.4.

/// One acquired diagnostic concept. A bit counter keeps its synchronization
/// loss flag separate; a set flag makes the corresponding error count suspect.
#[derive(Debug, Clone, PartialEq)]
pub struct DiagnosticMeasurement {
    /// One-based lane across banks, on the side named by the concept.
    pub lane: u16,
    /// Identifies the measurement, including side and real-time/gated view.
    pub concept: Concept,
    /// A quantity in the concept's unit or a `u64` integer count. The bit
    /// count's least significant bit is occupied by the flag, not a count bit.
    pub value: Value,
    /// The embedded pattern sync loss indication, present only for bit counts.
    pub pattern_sync_lost: Option<bool>,
}

/// Finished acquisition. Unadvertised members are absent. Each scalar is
/// sampled by a separate read, so even measurements in one selector view
/// are not necessarily simultaneous.
#[derive(Debug, Clone, PartialEq)]
pub struct DiagnosticsOutcome {
    /// Standard used to interpret the measurements.
    pub standard: Standard,
    /// Advertised results for the requested lanes.
    pub measurements: Vec<DiagnosticMeasurement>,
}

/// An externally driven acquisition. The caller must keep the same module and
/// exclusive custody of its diagnostics selectors throughout the procedure.
/// Run each action once; report successful writes only after WRITE STOP, and
/// do not report bytes obtained by a read begun before the indicated action.
/// The stepper neither configures pattern generation/checking nor restores the
/// original selector on success or failure. Measurements are from any existing
/// diagnostic session; the stepper does not establish that a checker is running
/// or a gating period has completed.
pub struct DiagnosticsStepper {
    standard: Standard,
    phase: Phase,
    action: StepAction<DiagnosticsOutcome, XcvrError>,
    admission: Snapshot,
    pending: VecDeque<View>,
    window_reads: Vec<(Range, Vec<u8>)>,
    measurements: Vec<DiagnosticMeasurement>,
}

#[derive(Clone, Copy)]
enum Phase {
    Admission,
    Write,
    Wait,
    Confirm,
    Window,
}

struct View {
    selector: Range,
    code: u8,
    window: Range,
    fields: Vec<(&'static Binding, FieldEntry<'static>, u16)>,
    reads: Vec<Range>,
}

fn error(kind: ErrorKind, detail: impl Into<String>) -> XcvrError {
    XcvrError::new(kind, Some("diagnostics".into()), detail)
}

fn qualified(standard: Standard) -> bool {
    standard.family == Family::Cmis
        && !standard.assumed
        && matches!(
            standard.decoded_revision,
            Rev::CMIS_5_0 | Rev::CMIS_5_1 | Rev::CMIS_5_2 | Rev::CMIS_5_3 | Rev::CMIS_5_4
        )
        && standard.reported_revision == 0x50 + standard.decoded_revision.minor
}

/// Plan Page 14h acquisition without I/O. Only exactly reported CMIS 5.0–5.4
/// is qualified. CMIS 4.0 requires an advertised tNACK bound for this write;
/// the library does not qualify a source for that bound.
///
/// Lanes must be distinct, one-based absolute lane numbers. The caller first
/// supplies layout and advertisement reads; an unadvertised requested bank
/// or a request with no advertised result fails without a selector write.
pub fn plan_diagnostics(
    standard: Standard,
    lanes: &[u16],
) -> Result<DiagnosticsStepper, XcvrError> {
    if !qualified(standard) {
        return Err(error(ErrorKind::Unsupported, "Diagnostics acquisition requires exactly reported CMIS 5.0–5.4 with a qualified settling bound."));
    }
    let selected: BTreeSet<_> = lanes.iter().copied().collect();
    if lanes.is_empty()
        || selected.len() != lanes.len()
        || selected.contains(&0)
        || selected.last() > Some(&MAX_LANES)
    {
        return Err(error(
            ErrorKind::InvalidRequest,
            "Select distinct one-based diagnostics lanes in 1–256.",
        ));
    }
    let mut views = BTreeMap::new();
    for binding in pure::bound(standard)?.iter().filter(|b| is_binding(b)) {
        for entry in pure::entries(standard, binding)? {
            let Some(local) = entry.lane else {
                return Err(invalid_binding());
            };
            let FieldPresence::Equals(prereq) = &entry.row.presence else {
                return Err(invalid_binding());
            };
            let switch = prereq.content_switch.as_ref().ok_or_else(invalid_binding)?;
            if switch.settling_at(standard.decoded_revision) != Some(SettlingKind::Tddcs) {
                return Err(error(
                    ErrorKind::Unsupported,
                    "No qualified Page 14h settling bound for this revision.",
                ));
            }
            let code = u8::try_from(prereq.expected).map_err(|_| invalid_binding())?;
            for &lane in &selected {
                let bank = ((lane - 1) / LANES_PER_BANK) as u8;
                if (lane - 1) % LANES_PER_BANK + 1 != local {
                    continue;
                }
                let selector = prereq.loc.range(bank);
                let window = switch.data.range(bank);
                let view = views.entry((bank, code)).or_insert_with(|| View {
                    selector,
                    code,
                    window,
                    fields: Vec::new(),
                    reads: Vec::new(),
                });
                if view.selector != selector || view.window != window || selector.len != 1 {
                    return Err(invalid_binding());
                }
                view.fields
                    .push((binding, FieldEntry { bank, ..entry }, lane));
            }
        }
    }
    pure::check_passive(standard, &[HEADER])?;
    for view in views.values() {
        pure::check_passive(standard, &[view.selector])?;
    }
    if views.is_empty() {
        return Err(invalid_binding());
    }
    Ok(DiagnosticsStepper {
        standard,
        phase: Phase::Admission,
        action: StepAction::Read { range: HEADER },
        admission: Snapshot {
            validity_interval: (MonoTime(0), MonoTime(0)),
            generation: ModuleGeneration(0),
            epoch: CacheEpoch(0),
            ranges: Vec::new(),
        },
        pending: views.into_values().collect(),
        window_reads: Vec::new(),
        measurements: Vec::new(),
    })
}

impl Xcvr {
    /// Build a diagnostics stepper without reading, writing or borrowing the handle's source.
    pub fn plan_diagnostics(&self, lanes: &[u16]) -> Result<DiagnosticsStepper, XcvrError> {
        plan_diagnostics(self.standard(), lanes)
    }
}

impl DiagnosticsStepper {
    /// The standard for which this procedure was planned.
    pub fn standard(&self) -> Standard {
        self.standard
    }

    /// Inspect the outstanding action. Terminal actions remain stable.
    pub fn next_action(&self) -> &StepAction<DiagnosticsOutcome, XcvrError> {
        &self.action
    }

    /// Report the result and caller-measured elapsed time for the current
    /// action. Only the explicit wait report establishes the settling interval.
    pub fn advance(&mut self, outcome: StepOutcome, elapsed: Duration) {
        if self.action.is_terminal() {
            return;
        }
        let result = self
            .action
            .accept(outcome, elapsed)
            .and_then(|bytes| self.advance_phase(bytes).map_err(StepFailure::Procedure));
        if let Err(reason) = result {
            self.action = StepAction::Failure { reason };
        }
    }

    fn advance_phase(&mut self, bytes: Vec<u8>) -> Result<(), XcvrError> {
        let current = &self.pending[0];
        match self.phase {
            Phase::Admission => {
                let StepAction::Read { range } = self.action else {
                    unreachable!()
                };
                if range == HEADER && bytes[0] != self.standard.reported_revision {
                    return Err(error(
                        ErrorKind::InvalidData,
                        "The reported revision changed before diagnostics acquisition.",
                    ));
                }
                supply(&mut self.admission, range, bytes);
                self.admit()?;
            }
            Phase::Write => {
                self.phase = Phase::Wait;
                self.action = StepAction::Wait {
                    min: T_DDCS,
                    max: Duration::MAX,
                };
            }
            Phase::Wait => {
                self.phase = Phase::Confirm;
                self.action = StepAction::Read {
                    range: current.selector,
                };
            }
            Phase::Confirm => {
                // A syntactically successful write can revert to zero on an
                // unsupported selector. Do not decode such a window as zeros.
                if bytes != [current.code] {
                    return Err(error(
                        ErrorKind::InvalidData,
                        format!(
                            "Page 14h bank {} did not retain selector 0x{:02x}.",
                            current.selector.bank, current.code
                        ),
                    ));
                }
                self.phase = Phase::Window;
                self.action = StepAction::Read {
                    range: current.reads[0],
                };
            }
            Phase::Window => {
                let index = self.window_reads.len();
                self.window_reads.push((current.reads[index], bytes));
                if let Some(&range) = current.reads.get(index + 1) {
                    self.action = StepAction::Read { range };
                } else {
                    let current = self
                        .pending
                        .pop_front()
                        .expect("outstanding diagnostics view");
                    self.measurements
                        .extend(current.decode(&self.admission, self.window_reads.drain(..))?);
                    self.offer_write();
                }
            }
        }
        Ok(())
    }

    fn admit(&mut self) -> Result<(), XcvrError> {
        // Check every requested bank before issuing any selector write or
        // reading the optional Page 13h capability registers.
        for view in &self.pending {
            let entry = &view.fields[0].1;
            match evaluate_page_presence(
                entry,
                &self.admission,
                self.admission.generation,
                self.admission.epoch,
            ) {
                PresenceOutcome::Advertised => (),
                PresenceOutcome::Need(range) => return self.admission_read(range),
                outcome => {
                    pure::presence_support(outcome)?;
                    return Err(error(
                        ErrorKind::Unsupported,
                        format!("Page 14h bank {} is not advertised.", entry.bank),
                    ));
                }
            }
        }
        for (binding, entry, _) in self.pending.iter().flat_map(|view| &view.fields) {
            match advertised(entry, binding, &self.admission) {
                PresenceOutcome::Advertised | PresenceOutcome::NotAdvertised => (),
                PresenceOutcome::Need(range) => return self.admission_read(range),
                outcome => {
                    pure::presence_support(outcome)?;
                    return Err(invalid_binding());
                }
            }
        }
        self.pending.retain_mut(|view| {
            view.fields.retain(|(binding, entry, _)| {
                advertised(entry, binding, &self.admission) == PresenceOutcome::Advertised
            });
            !view.fields.is_empty()
        });
        if self.pending.is_empty() {
            return Err(error(
                ErrorKind::Unsupported,
                "No diagnostics results are advertised for the requested lanes.",
            ));
        }
        for view in &mut self.pending {
            // CMIS 5.0–5.4 §5.2.5.1 guarantees coherency only for a
            // size-matched read of one scalar register. FullPageReadSupported
            // only changes the §5.2.2.1 transfer limit, so do not read it.
            view.reads = view
                .fields
                .iter()
                .map(|(_, entry, _)| entry.range())
                .collect();
            view.reads
                .sort_unstable_by_key(|range| (range.offset, range.len));
            view.reads.dedup();
            if view
                .reads
                .iter()
                .any(|&range| !view.window.contains(range) || !matches!(range.len, 2 | 8))
                || view
                    .reads
                    .windows(2)
                    .any(|pair| pair[0].end() > u32::from(pair[1].offset))
            {
                return Err(invalid_binding());
            }
            pure::check_passive(self.standard, &view.reads)?;
        }
        self.offer_write();
        Ok(())
    }

    fn admission_read(&mut self, range: Range) -> Result<(), XcvrError> {
        pure::check_passive(self.standard, &[range])?;
        self.action = StepAction::Read { range };
        Ok(())
    }

    fn offer_write(&mut self) {
        if let Some(view) = self.pending.front() {
            self.phase = Phase::Write;
            self.action = StepAction::Write {
                range: view.selector,
                bytes: vec![view.code],
            };
        } else {
            self.action = StepAction::Finished {
                outcome: DiagnosticsOutcome {
                    standard: self.standard,
                    measurements: std::mem::take(&mut self.measurements),
                },
            };
        }
    }
}

fn invalid_binding() -> XcvrError {
    error(
        ErrorKind::InvalidData,
        "Inconsistent Page 14h diagnostics binding.",
    )
}

fn supply(snapshot: &mut Snapshot, range: Range, bytes: Vec<u8>) {
    snapshot.ranges.push(RangeObservation {
        range,
        stamp: ObservationStamp {
            generation: snapshot.generation,
            epoch: snapshot.epoch,
            started_at: MonoTime(0),
            completed_at: MonoTime(0),
            source: ObservationSource::Supplied,
            freshness: Freshness::Fresh,
            consumed_effects: vec![],
        },
        outcome: RangeOutcome::Bytes(bytes),
        requester: ReadRequester::ExplicitClient,
    });
}

impl View {
    fn decode(
        &self,
        admission: &Snapshot,
        reads: impl Iterator<Item = (Range, Vec<u8>)>,
    ) -> Result<Vec<DiagnosticMeasurement>, XcvrError> {
        // No previous selector or data bytes are reused. Only reaching Window
        // after Written, a bounded Waited, and selector readback mints evidence.
        let mut snapshot = admission.clone();
        supply(&mut snapshot, self.selector, vec![self.code]);
        let evidence: Vec<_> = reads
            .map(|(range, bytes)| {
                supply(&mut snapshot, range, bytes);
                SelectorAcquisition {
                    generation: snapshot.generation,
                    epoch: snapshot.epoch,
                    address: self.selector.address,
                    bank: self.selector.bank,
                    page: self.selector.page,
                    selector_offset: u16::from(self.selector.offset),
                    selector_value: self.code,
                    data_range: range,
                }
            })
            .collect();
        let context = AcquisitionContext {
            acquisitions: &evidence,
        };
        self.fields
            .iter()
            .map(|(binding, entry, lane)| {
                let observation = observe_field_with(
                    entry,
                    &snapshot,
                    snapshot.generation,
                    snapshot.epoch,
                    &ObserveOptions::default(),
                    &context,
                );
                let concept = binding.concept;
                let (value, pattern_sync_lost) =
                    match (observation.state, observation.value, concept.kind()) {
                        (
                            ObservationState::Valid,
                            Some(FieldValue::Scaled {
                                value,
                                unit: Unit::Ratio | Unit::Decibel,
                            }),
                            ConceptKind::Quantity,
                        ) => (Value::Quantity(value), None),
                        (
                            ObservationState::Valid,
                            Some(FieldValue::Raw(raw)),
                            ConceptKind::Count,
                        ) => {
                            if matches!(
                                concept,
                                Concept::HostSideBitCount
                                    | Concept::MediaSideBitCount
                                    | Concept::GatedHostSideBitCount
                                    | Concept::GatedMediaSideBitCount
                            ) {
                                (Value::Count(raw & !1), Some(raw & 1 != 0))
                            } else {
                                (Value::Count(raw), None)
                            }
                        }
                        _ => {
                            return Err(pure::invalid(
                                concept,
                                format!(
                                    "diagnostics lane {lane} was not decoded: {:?}",
                                    observation.state
                                ),
                            ))
                        }
                    };
                Ok(DiagnosticMeasurement {
                    lane: *lane,
                    concept,
                    value,
                    pattern_sync_lost,
                })
            })
            .collect()
    }
}

// Capability is passive: evaluate the schema binding's advertisement without
// looking at the selector-dependent payload row's active-view condition.
fn advertised(entry: &FieldEntry<'_>, binding: &Binding, view: &Snapshot) -> PresenceOutcome {
    let row = crate::catalog::CatalogRow {
        presence: binding.presence.clone(),
        ..entry.row.clone()
    };
    evaluate_presence(
        &FieldEntry {
            row: &row,
            ..*entry
        },
        view,
        view.generation,
        view.epoch,
    )
}

pub(super) fn is_concept(concept: Concept) -> bool {
    concept.area() == tables::Area::Monitoring
        && tables::FAMILIES
            .iter()
            .filter(|f| f.family == Family::Cmis)
            .flat_map(|f| f.revisions)
            .flat_map(|r| r.bindings)
            .any(|b| is_binding(b) && b.concept == concept)
}

pub(super) fn is_binding(binding: &Binding) -> bool {
    binding.page_id == PAGE
}

pub(super) fn named_read_error(standard: Standard, concept: Concept) -> XcvrError {
    if !qualified(standard) {
        return pure::unavailable_value(concept, pure::unbound_reason(standard, concept));
    }
    XcvrError::new(ErrorKind::InvalidRequest, Some(concept.name().into()), "Page 14h diagnostics require plan_diagnostics() with caller-reported selection and settling.")
}

pub(super) fn capability_reads<'a>(
    standard: Standard,
    bindings: impl Iterator<Item = &'a Binding>,
    view: &Snapshot,
    flat_memory: Option<bool>,
) -> Result<Vec<crate::observation::PlannedRead>, XcvrError> {
    let mut bindings = bindings.filter(|b| is_binding(b)).peekable();
    if !qualified(standard) || bindings.peek().is_none() {
        return Ok(Vec::new());
    }
    match flat_memory.or_else(|| view.flat_memory(standard.family)) {
        Some(false) => (),
        Some(true) => return Ok(Vec::new()),
        None => {
            return Ok(pure::unanswered(
                [pure::read(LAYOUT, "diagnostics layout")],
                view,
            ))
        }
    }
    let mut reads = Vec::new();
    for binding in bindings {
        if let Some(mut entry) = pure::entries(standard, binding)?.into_iter().next() {
            entry.flat_memory = flat_memory;
            if let PresenceOutcome::Need(range) = advertised(&entry, binding, view) {
                reads.push(pure::read(range, "diagnostics advertisement"));
            }
        }
    }
    Ok(pure::unanswered(reads, view))
}

pub(super) fn support(
    standard: Standard,
    bindings: &[Binding],
    concept: Concept,
    view: &Snapshot,
    flat_memory: Option<bool>,
    known_absent: impl Fn(Range) -> bool,
) -> Result<pure::Support, XcvrError> {
    use pure::{Reason, Support};
    if !qualified(standard) {
        return Ok(Support::Unsupported(pure::unbound_reason(
            standard, concept,
        )));
    }
    match flat_memory.or_else(|| view.flat_memory(standard.family)) {
        Some(false) => (),
        Some(true) => return Ok(Support::Unsupported(Reason::NotAdvertised)),
        None => return Ok(Support::Unsupported(Reason::NotSupplied)),
    }
    let mut reason = Reason::NotAdvertised;
    for binding in bindings
        .iter()
        .filter(|b| is_binding(b) && b.concept == concept)
    {
        for mut entry in pure::entries(standard, binding)? {
            entry.flat_memory = flat_memory;
            match pure::presence_support(advertised(&entry, binding, view))? {
                Support::Supported
                    if !known_absent(entry.range()) && !pure::unavailable(view, entry.range()) =>
                {
                    return Ok(Support::Supported)
                }
                Support::Supported | Support::Unsupported(Reason::NotSupplied) => {
                    reason = Reason::NotSupplied
                }
                Support::Unsupported(_) => (),
            }
        }
    }
    Ok(Support::Unsupported(reason))
}
