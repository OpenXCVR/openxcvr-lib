use std::{error::Error, fmt};

use openxcvr_core::field_catalog::{self, AccessKind, FieldQuery, LaneSelection};
use openxcvr_core::fsm::{
    FsmEvent, FsmScalar, FsmSideEffect, FsmStateChangeOp, FsmTable, FsmTimerDuration,
    FsmTransition, GuardContext,
};
use openxcvr_core::types::management::Range;
use openxcvr_core::{error::ModuleError, transport::I2C_ADDR_MODULE, Rev};

use crate::generated::fsm::cmis_module_state_machine::{self, CmisModuleStateSpace};
use crate::generated::CmisModuleState;
use crate::module::CmisTransport;

const LOWER_PAGE: u8 = 0x00;
const LOWER_BANK: u8 = 0;
const MODULE_STATE_OFFSET: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// The module state machine's state (lower-memory byte 3, bits 3:1).
pub enum ModuleState {
    /// The module is in low power.
    LowPwr,
    /// The module is powering up.
    PwrUp,
    /// The module is ready.
    Ready,
    /// The module is powering down.
    PwrDn,
    /// The module is in a fault state.
    Fault,
    /// A reserved code the revision does not name, carried raw.
    Unknown(u8),
}

impl ModuleState {
    /// Decodes CMIS lower-memory byte 3 as read; ModuleState is bits 3:1.
    pub fn from_register(raw: u8) -> Self {
        match (raw >> 1) & 0x07 {
            0x1 => Self::LowPwr,
            0x2 => Self::PwrUp,
            0x3 => Self::Ready,
            0x4 => Self::PwrDn,
            0x5 => Self::Fault,
            other => Self::Unknown(other),
        }
    }

    /// Decodes CMIS lower-memory byte 3 for a specific catalog revision
    /// context, through the generated `CmisModuleState` decode.
    ///
    /// Fail closed, mirroring [`DpState::from_nibble_for_rev`](super::DpState::from_nibble_for_rev):
    /// the context must be CMIS-family with both version components
    /// packable into a MajorRevision byte, and that packed byte must
    /// round-trip through `Rev::from_major_byte_cmis` back to exactly this
    /// `rev` — so 3.1/4.1/5.5 or any other non-catalog context never
    /// borrows a catalog decode and returns `Unknown(bits 3:1)`, the raw
    /// state field preserved losslessly.
    pub fn from_register_for_rev(raw: u8, rev: Rev) -> Self {
        let field = (raw >> 1) & 0x07;
        if let Some(byte) = rev.to_major_byte_cmis() {
            return CmisModuleState::from_rev(byte, field).into();
        }
        Self::Unknown(field)
    }
}

// ── Generated-enum deduplication ──────────────────────────────────────
//
// `ModuleState` keeps its long-public variant names so every existing
// consumer keeps compiling; the lossless conversions below make the
// generated `CmisModuleState` and this enum one semantic identity. Raw
// values round-trip exactly: the schema-named `Reserved0` (raw 0) maps to
// `Unknown(0)` and back — value-preserving, never a named-state
// invention.

impl From<CmisModuleState> for ModuleState {
    fn from(state: CmisModuleState) -> Self {
        match state {
            CmisModuleState::Reserved0 => Self::Unknown(0),
            CmisModuleState::ModuleLowPwr => Self::LowPwr,
            CmisModuleState::ModulePwrUp => Self::PwrUp,
            CmisModuleState::ModuleReady => Self::Ready,
            CmisModuleState::ModulePwrDn => Self::PwrDn,
            CmisModuleState::ModuleFault => Self::Fault,
            CmisModuleState::Unknown(v) => Self::Unknown(v),
        }
    }
}

impl From<ModuleState> for CmisModuleState {
    fn from(state: ModuleState) -> Self {
        match state {
            ModuleState::LowPwr => Self::ModuleLowPwr,
            ModuleState::PwrUp => Self::ModulePwrUp,
            ModuleState::Ready => Self::ModuleReady,
            ModuleState::PwrDn => Self::ModulePwrDn,
            ModuleState::Fault => Self::ModuleFault,
            ModuleState::Unknown(0) => Self::Reserved0,
            ModuleState::Unknown(v) => Self::Unknown(v),
        }
    }
}

#[derive(Debug)]
#[non_exhaustive]
/// Why an MSM operation failed.
pub enum MsmError {
    /// The transport read or write failed; the original `ModuleError` is
    /// preserved as the error source instead of being flattened to text.
    Transport(ModuleError),
    /// The module is not in one of the required states.
    WrongState {
        /// The states the operation requires.
        required: Vec<ModuleState>,
        /// The state actually read.
        actual: ModuleState,
    },
    /// The poll budget expired before the target state arrived.
    Timeout,
    /// The revision context is not one of the CMIS catalog revisions
    /// (3.0, 4.0, 5.0, 5.1, 5.2, 5.3, 5.4). Every revision-qualified MSM
    /// entry point fails closed with this before any transport I/O rather
    /// than silently borrowing a catalog state machine.
    UnsupportedRevision(Rev),
    /// The requested target state cannot be reached from the current state
    /// through the revision's generated behaviour table. Pure plan refusal;
    /// never a transport outcome.
    UnreachableTransition {
        /// The state the transition would leave.
        from: ModuleState,
        /// The state that cannot be reached.
        to: ModuleState,
    },
    /// A matched transition's recorded side effect cannot be resolved to a
    /// planned effect at this revision: a target field the schema-derived
    /// catalog does not carry, or a symbolic value the machine's states do
    /// not name. Fail closed: nothing is executed and the whole step is
    /// refused, never partially planned.
    UnresolvedEffect {
        /// Why the side effect could not be resolved.
        detail: String,
    },
}

impl fmt::Display for MsmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(err) => write!(f, "MSM transport error: {err}"),
            Self::WrongState { required, actual } => {
                write!(
                    f,
                    "MSM wrong state: required {required:?}, actual {actual:?}"
                )
            }
            Self::Timeout => write!(f, "MSM timed out"),
            Self::UnsupportedRevision(rev) => {
                write!(f, "unsupported MSM CMIS revision {rev:?}")
            }
            Self::UnreachableTransition { from, to } => {
                write!(f, "no MSM transition path from {from:?} to {to:?}")
            }
            Self::UnresolvedEffect { detail } => {
                write!(f, "MSM side effect cannot be resolved to a plan: {detail}")
            }
        }
    }
}

impl Error for MsmError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            _ => None,
        }
    }
}

impl From<ModuleError> for MsmError {
    fn from(err: ModuleError) -> Self {
        Self::Transport(err)
    }
}

/// Module state-machine helper over any CMIS transport.
pub struct Msm;

impl Msm {
    /// The generated behaviour table for `rev`, or
    /// `None` for any non-catalog or non-CMIS revision context. Fail
    /// closed: callers must refuse to operate under an unsupported
    /// revision, never borrow the nearest table.
    ///
    /// The table runs over the generated machine-space enum
    /// [`CmisModuleStateSpace`]: the complete Module State Machine space
    /// (CMIS 5.3 § 6.3.2.5), reported states plus the unreported
    /// Resetting/Reset/MgmtInit states the state register cannot carry.
    /// [`CmisModuleStateSpace::reported`] exposes the register value of a
    /// reported state; unreported states have none.
    pub fn fsm_for_rev(rev: Rev) -> Option<&'static FsmTable<CmisModuleStateSpace>> {
        cmis_module_state_machine::for_revision(rev)
    }

    /// Pure, revision-aware plan of the intermediate transitions from
    /// `current` to `target` through the generated behaviour table — the
    /// executable per-edge steps between bulk waits, with guards and side
    /// effects still attached as data for the caller to execute through
    /// the transport it owns.
    ///
    /// Structural (BFS, shortest edge path, schema-order ties): guards are
    /// facts only the caller observes live, so each returned edge is
    /// re-validated with `FsmTable::evaluate` as the caller executes it.
    /// Fails closed: `UnsupportedRevision` for a non-catalog revision,
    /// `UnreachableTransition` when the revision's table has no connecting
    /// edge path — including a raw/reserved register state, which is not a
    /// node of the generated graph. No transport I/O happens here.
    pub fn plan_transition_for_rev(
        rev: Rev,
        current: ModuleState,
        target: ModuleState,
    ) -> Result<Vec<FsmTransition<CmisModuleStateSpace>>, MsmError> {
        let table = Self::fsm_for_rev(rev).ok_or(MsmError::UnsupportedRevision(rev))?;
        let from = CmisModuleStateSpace::from_reported(CmisModuleState::from(current)).ok_or(
            MsmError::UnreachableTransition {
                from: current,
                to: target,
            },
        )?;
        let to = CmisModuleStateSpace::from_reported(CmisModuleState::from(target)).ok_or(
            MsmError::UnreachableTransition {
                from: current,
                to: target,
            },
        )?;
        openxcvr_core::fsm::plan_path(table, from, to)
            .map(|path| path.into_iter().copied().collect())
            .map_err(|_| MsmError::UnreachableTransition {
                from: current,
                to: target,
            })
    }

    /// Pure, revision-aware step of the behaviour table over one observed
    /// trigger: the matched edge's destination plus its side effects,
    /// resolved to a [`PlannedEffect`] plan the caller may execute through
    /// the transport it owns. Nothing here reads, writes, starts or cancels
    /// anything — the plan is data. Read-only state changes are omitted; use
    /// [`Self::step_checked`] to include them as observations, not writes.
    ///
    /// The trigger and the guard facts are caller-supplied
    /// ([`FsmEvent`], [`GuardContext`]): guards depend on live module facts
    /// only the caller observes. Fail closed on every axis:
    /// [`MsmError::UnsupportedRevision`] for a non-catalog revision before
    /// any resolution; [`StepTransition::NoMatch`] when no edge matches
    /// (the machine stays put, nothing is planned);
    /// [`MsmError::UnresolvedEffect`] when a matched edge records an effect
    /// that cannot be resolved at this revision — the step is refused whole,
    /// never partially planned.
    pub fn step_transition_for_rev(
        rev: Rev,
        current: CmisModuleStateSpace,
        event: FsmEvent<'_>,
        ctx: &dyn GuardContext,
    ) -> Result<StepTransition, MsmError> {
        let table = Self::fsm_for_rev(rev).ok_or(MsmError::UnsupportedRevision(rev))?;
        match table.evaluate(current, event, ctx) {
            openxcvr_core::fsm::FsmStep::NoMatch => Ok(StepTransition::NoMatch),
            openxcvr_core::fsm::FsmStep::Advance { to, transition } => {
                let effects = transition
                    .side_effects
                    .iter()
                    .filter_map(|effect| resolve_effect(rev, effect).transpose())
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(StepTransition::Advance { to, effects })
            }
        }
    }

    /// Step the revision's behavior table and distinguish host writes from
    /// state changes the module performs itself. Like
    /// [`Self::step_transition_for_rev`], this is pure and refuses the whole
    /// plan if any effect cannot be resolved.
    pub fn step_checked(
        rev: Rev,
        current: CmisModuleStateSpace,
        event: FsmEvent<'_>,
        ctx: &dyn GuardContext,
    ) -> Result<CheckedStepTransition, MsmError> {
        let table = Self::fsm_for_rev(rev).ok_or(MsmError::UnsupportedRevision(rev))?;
        match table.evaluate(current, event, ctx) {
            openxcvr_core::fsm::FsmStep::NoMatch => Ok(CheckedStepTransition::NoMatch),
            openxcvr_core::fsm::FsmStep::Advance { to, transition } => {
                let effects = transition
                    .side_effects
                    .iter()
                    .map(|effect| resolve_effect_checked(rev, effect))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(CheckedStepTransition::Advance { to, effects })
            }
        }
    }

    /// [`current_state`](Self::current_state), gated on a catalog revision
    /// context: a non-catalog revision fails closed with
    /// [`MsmError::UnsupportedRevision`] before any transport I/O, and the
    /// decode runs through [`ModuleState::from_register_for_rev`] so a
    /// revision the schema does not name never borrows a catalog state.
    pub fn current_state_for_rev<T: CmisTransport>(
        transport: &mut T,
        rev: Rev,
    ) -> Result<ModuleState, MsmError> {
        validate_catalog_cmis_rev(rev)?;
        let mut buf = [0u8; 1];
        transport
            .read(
                I2C_ADDR_MODULE,
                LOWER_PAGE,
                LOWER_BANK,
                MODULE_STATE_OFFSET,
                &mut buf,
            )
            .map_err(MsmError::Transport)?;
        Ok(ModuleState::from_register_for_rev(buf[0], rev))
    }

    /// [`wait_for`](Self::wait_for), gated on a catalog revision context.
    /// The gate runs at entry — before the poll loop — so a non-catalog
    /// revision fails closed with [`MsmError::UnsupportedRevision`] with
    /// zero I/O even when `max_polls == 0`, never falling through to
    /// `Timeout`.
    pub fn wait_for_state_for_rev<T: CmisTransport>(
        transport: &mut T,
        rev: Rev,
        target: ModuleState,
        max_polls: u32,
    ) -> Result<(), MsmError> {
        validate_catalog_cmis_rev(rev)?;
        for _ in 0..max_polls {
            if Self::current_state_for_rev(transport, rev)? == target {
                return Ok(());
            }
        }
        Err(MsmError::Timeout)
    }

    /// Read the module's current state from lower-memory byte 3.
    pub fn current_state<T: CmisTransport>(transport: &mut T) -> Result<ModuleState, MsmError> {
        let mut buf = [0u8; 1];
        transport
            .read(
                I2C_ADDR_MODULE,
                LOWER_PAGE,
                LOWER_BANK,
                MODULE_STATE_OFFSET,
                &mut buf,
            )
            .map_err(MsmError::Transport)?;
        Ok(ModuleState::from_register(buf[0]))
    }

    /// Poll until the module reports `target`, or fail with a timeout.
    pub fn wait_for<T: CmisTransport>(
        transport: &mut T,
        target: ModuleState,
        max_polls: u32,
    ) -> Result<(), MsmError> {
        for _ in 0..max_polls {
            if Self::current_state(transport)? == target {
                return Ok(());
            }
        }
        Err(MsmError::Timeout)
    }

    /// Read the current state and require it to be one of the listed states.
    pub fn assert_in<T: CmisTransport>(
        transport: &mut T,
        required_states: &[ModuleState],
    ) -> Result<ModuleState, MsmError> {
        let state = Self::current_state(transport)?;
        if required_states.contains(&state) {
            Ok(state)
        } else {
            Err(MsmError::WrongState {
                required: required_states.to_vec(),
                actual: state,
            })
        }
    }
}

// ── Pure step_transition: trigger → planned effects as data ────────────

/// One planned register write, resolved from a matched transition's recorded
/// side effect against the schema-derived field catalog. A read-modify-write
/// of the `mask` bits at `offset` inside the page window: the caller applies
/// it through the transport it owns, preserving every bit outside `mask`.
/// Never executed by the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedRegisterWrite {
    /// Seven-bit I2C address of the page window (from the field's schema
    /// location, not a hand-pasted constant).
    pub address: u8,
    /// Page selector of the window (0 for the lower bank).
    pub page: u8,
    /// Bank selector of the window (0 for unbanked pages).
    pub bank: u8,
    /// Flat byte offset within the 256-byte window.
    pub offset: u8,
    /// Bits this write owns, positioned at their register offset.
    pub mask: u8,
    /// The value to write into the masked bits, positioned the same way.
    pub value: u8,
}

/// One planned effect of a matched transition, as data. Timers, log events
/// and machine spawn/terminate ride along exactly as the schema recorded
/// them; the daemon owns every timer, log sink and machine instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedEffect {
    /// A register write the caller may apply through its transport.
    RegisterWrite(PlannedRegisterWrite),
    /// A standard timer to start, with the schema-recorded duration source.
    StartTimer {
        /// The timer's schema name.
        timer: &'static str,
        /// Where the duration comes from (fixed, or a page 01h advertised
        /// field the caller reads).
        duration: FsmTimerDuration,
    },
    /// A timer to cancel.
    CancelTimer {
        /// The timer's schema name.
        timer: &'static str,
    },
    /// An event the schema asks to log.
    LogEvent {
        /// The schema-recorded event id.
        event_id: &'static str,
    },
    /// A machine the transition spawns (e.g. the Data Path machine at
    /// ModuleReady entry).
    SpawnMachine {
        /// The spawned machine's schema id.
        machine: &'static str,
    },
    /// A machine the transition terminates.
    TerminateMachine {
        /// The terminated machine's schema id.
        machine: &'static str,
    },
}

/// What evaluating one observed trigger against the revision's behaviour
/// table produced, with the matched edge's effects resolved to a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepTransition {
    /// No edge from `current` matches the trigger under the supplied guard
    /// facts. The machine stays where it was; nothing is planned.
    NoMatch,
    /// The matched edge's destination and its resolved effect plan. The
    /// caller decides whether to execute; executing is not the library's.
    Advance {
        /// The state the machine advances to (machine space: unreported
        /// reset phases included).
        to: CmisModuleStateSpace,
        /// The edge's effects, resolved against the revision's catalog.
        effects: Vec<PlannedEffect>,
    },
}

/// One catalog-resolved module-state transition effect. An observed state
/// change describes what the module reports, not what the host may write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedMsmEffect {
    /// A host write to a read-write field.
    HostRegisterWrite(PlannedRegisterWrite),
    /// A module-owned change to a read-only field. Never write these bits.
    ObservedStateChange {
        /// The schema-qualified field name.
        target: &'static str,
        /// Seven-bit I2C address of the page window.
        address: u8,
        /// Page selector of the window.
        page: u8,
        /// Bank selector of the window.
        bank: u8,
        /// Byte offset within the window.
        offset: u8,
        /// Mask of bits that represent the field.
        mask: u8,
        /// Expected field value, positioned within the byte.
        value: u8,
    },
    /// Start the named timer with the recorded duration source.
    StartTimer {
        /// The timer's schema name.
        timer: &'static str,
        /// The schema-recorded duration source.
        duration: FsmTimerDuration,
    },
    /// Cancel the named timer.
    CancelTimer {
        /// The timer's schema name.
        timer: &'static str,
    },
    /// Log the recorded event.
    LogEvent {
        /// The schema-recorded event id.
        event_id: &'static str,
    },
    /// Spawn the named machine.
    SpawnMachine {
        /// The machine's schema id.
        machine: &'static str,
    },
    /// Terminate the named machine.
    TerminateMachine {
        /// The machine's schema id.
        machine: &'static str,
    },
}

/// A checked transition plan, including module-owned state changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckedStepTransition {
    /// No edge matches the observed trigger and guard facts.
    NoMatch,
    /// The matching edge and its catalog-resolved effects.
    Advance {
        /// The edge's destination in machine space.
        to: CmisModuleStateSpace,
        /// The effects, in schema order.
        effects: Vec<PlannedMsmEffect>,
    },
}

/// Legacy plans omit observed state changes. See [`Msm::step_checked`]
/// to obtain them separately from host writes.
fn resolve_effect(rev: Rev, effect: &FsmSideEffect) -> Result<Option<PlannedEffect>, MsmError> {
    Ok(Some(match resolve_effect_checked(rev, effect)? {
        PlannedMsmEffect::ObservedStateChange { .. } => return Ok(None),
        PlannedMsmEffect::HostRegisterWrite(write) => PlannedEffect::RegisterWrite(write),
        PlannedMsmEffect::LogEvent { event_id } => PlannedEffect::LogEvent { event_id },
        PlannedMsmEffect::StartTimer { timer, duration } => {
            PlannedEffect::StartTimer { timer, duration }
        }
        PlannedMsmEffect::CancelTimer { timer } => PlannedEffect::CancelTimer { timer },
        PlannedMsmEffect::SpawnMachine { machine } => PlannedEffect::SpawnMachine { machine },
        PlannedMsmEffect::TerminateMachine { machine } => {
            PlannedEffect::TerminateMachine { machine }
        }
    }))
}

fn resolve_effect_checked(rev: Rev, effect: &FsmSideEffect) -> Result<PlannedMsmEffect, MsmError> {
    Ok(match effect {
        FsmSideEffect::StateChange {
            target,
            operation,
            value,
        } => {
            return resolve_state_change(rev, target, *operation, value.as_ref());
        }
        FsmSideEffect::LogEvent { event_id } => PlannedMsmEffect::LogEvent { event_id },
        FsmSideEffect::StartTimer { timer, duration } => PlannedMsmEffect::StartTimer {
            timer,
            duration: *duration,
        },
        FsmSideEffect::CancelTimer { timer } => PlannedMsmEffect::CancelTimer { timer },
        FsmSideEffect::SpawnMachine { machine } => PlannedMsmEffect::SpawnMachine { machine },
        FsmSideEffect::TerminateMachine { machine } => {
            PlannedMsmEffect::TerminateMachine { machine }
        }
    })
}

/// Resolve a recorded `state_change` effect
/// through the schema-derived field catalog: the target's path
/// names a lower-memory field (the only register surface this machine's
/// effects address), and the catalog supplies the window, byte offset and
/// bit placement — nothing is hand-pasted.
fn resolve_state_change(
    rev: Rev,
    target: &'static str,
    operation: FsmStateChangeOp,
    value: Option<&FsmScalar>,
) -> Result<PlannedMsmEffect, MsmError> {
    let unresolved = |detail: String| MsmError::UnresolvedEffect { detail };
    let Some(field) = target.strip_prefix("lower_memory.") else {
        return Err(unresolved(format!(
            "state_change target {target} is not a lower_memory field"
        )));
    };
    let query = FieldQuery {
        pattern: field,
        lane: LaneSelection::Unspecified,
        page: Some("lower"),
        bank: 0,
    };
    let entry = field_catalog::resolve(&crate::generated::catalog::CATALOG, rev, &query)
        .map_err(|err| unresolved(format!("catalog resolution of {target} at {rev:?}: {err}")))?
        .pop()
        .ok_or_else(|| unresolved(format!("catalog resolution of {target} returned no entry")))?;
    let width = entry.width_bits();
    if width == 0 || width > 8 {
        return Err(unresolved(format!(
            "field {target} is {width} bits wide; a single-byte effect cannot carry it"
        )));
    }
    let bit_offset = u32::from(entry.bit_offset);
    if bit_offset + u32::from(width) > 8 {
        return Err(unresolved(format!(
            "field {target} spans bits {bit_offset}..{} of its byte; an effect cannot cross a byte boundary",
            bit_offset + u32::from(width)
        )));
    }
    let range: Range = entry.range();
    let raw_bits = match (operation, value) {
        (FsmStateChangeOp::Assign, Some(scalar)) => match *scalar {
            FsmScalar::Bool(bit) => {
                if width != 1 {
                    return Err(unresolved(format!(
                        "bool value assigned to {width}-bit field {target}"
                    )));
                }
                u8::from(bit)
            }
            FsmScalar::Int(int) => {
                if int < 0 || u64::try_from(int).unwrap_or(u64::MAX) >> u64::from(width) != 0 {
                    return Err(unresolved(format!(
                        "integer {int} does not fit the {width}-bit field {target}"
                    )));
                }
                int as u8
            }
            FsmScalar::Symbol(name) => {
                let state = CmisModuleStateSpace::from_schema_name(name).ok_or_else(|| {
                    unresolved(format!(
                        "symbolic value {name} is not a state of this machine"
                    ))
                })?;
                let reported = state.reported().ok_or_else(|| {
                    unresolved(format!(
                        "symbolic value {name} names an unreported state; the state register cannot carry it"
                    ))
                })?;
                let repr = reported.repr();
                if u64::from(repr) >> u64::from(width) != 0 {
                    return Err(unresolved(format!(
                        "state {name} encodes {repr}, which does not fit the {width}-bit field {target}"
                    )));
                }
                repr
            }
        },
        (FsmStateChangeOp::Assign, None) => {
            return Err(unresolved(format!(
                "assign to {target} without a recorded value"
            )))
        }
        (FsmStateChangeOp::Set, _) | (FsmStateChangeOp::Clear, _) => {
            if width != 1 {
                return Err(unresolved(format!(
                    "set/clear on the {width}-bit field {target}; only a 1-bit field can be set or cleared"
                )));
            }
            u8::from(operation == FsmStateChangeOp::Set)
        }
    };
    let mask = (((1u16 << width) - 1) as u8) << bit_offset;
    let Range {
        address,
        page,
        bank,
        offset,
        ..
    } = range;
    let value = raw_bits << bit_offset;
    match entry.row.access {
        AccessKind::Rw => Ok(PlannedMsmEffect::HostRegisterWrite(PlannedRegisterWrite {
            address,
            page,
            bank,
            offset,
            mask,
            value,
        })),
        AccessKind::Ro | AccessKind::RoCor => Ok(PlannedMsmEffect::ObservedStateChange {
            target,
            address,
            page,
            bank,
            offset,
            mask,
            value,
        }),
        access => Err(unresolved(format!(
            "field {target} has {access:?} access; cannot plan a masked host write"
        ))),
    }
}

/// The packed MajorRevision byte for a catalog CMIS revision, or
/// `UnsupportedRevision`. Shared gate for every revision-qualified MSM entry
/// point: the context must be CMIS-family and round-trip through
/// `Rev::from_major_byte_cmis` exactly, so a non-catalog context (3.1,
/// 5.5, a foreign family) fails closed before any I/O.
fn validate_catalog_cmis_rev(rev: Rev) -> Result<u8, MsmError> {
    rev.to_major_byte_cmis()
        .ok_or(MsmError::UnsupportedRevision(rev))
}

#[cfg(test)]
#[path = "msm_tests.rs"]
mod tests;
