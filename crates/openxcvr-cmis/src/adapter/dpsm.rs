use std::{error::Error, fmt};

use openxcvr_core::{error::ModuleError, Rev};

use openxcvr_core::fsm::{FsmTable, FsmTransition};

use crate::generated::fsm::cmis_data_path_state_machine;
use crate::generated::CmisDataPathState;
use crate::module::CmisTransport;
use crate::operation::{drive, range, TransferResult, TransferStep, Walk};

// DPDeinit and DPState: schemas/cmis/fields/page-10h-lane-control-part-01.yaml:7
// and schemas/cmis/fields/page-11h-lane-status-part-01.yaml:8.
const DPSM_CONTROL_PAGE: u8 = 0x10;
const DPSM_STATE_PAGE: u8 = 0x11;
const DPSM_STATE_OFFSET: u8 = 128;
const DPSM_DEACTIVATE_OFFSET: u8 = 128;
const DPSM_ACTIVATE_OFFSET: u8 = 143;
const MAX_DP_ID: u8 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// One data path's state-machine state (Page 11h data path state nibble).
pub enum DpState {
    /// The data path is deactivated.
    Deactivated,
    /// The data path is initializing.
    Init,
    /// The data path is de-initializing.
    Deinit,
    /// The data path is activated.
    Activated,
    /// Transmit optics are turning on.
    TxTurnOn,
    /// Transmit optics are turning off.
    TxTurnOff,
    /// The data path is fully initialized.
    Initialized,
    /// A reserved code the revision does not name, carried raw.
    Unknown(u8),
}

impl DpState {
    /// Decode a Data Path State nibble according to CMIS 4.0+ (CMIS 4.0 Table 8-58;
    /// CMIS 5.3 Table 8-84).
    pub fn from_nibble(raw: u8) -> Self {
        match raw {
            0x1 => Self::Deactivated,
            0x2 => Self::Init,
            0x3 => Self::Deinit,
            0x4 => Self::Activated,
            0x5 => Self::TxTurnOn,
            0x6 => Self::TxTurnOff,
            0x7 => Self::Initialized,
            other => Self::Unknown(other),
        }
    }

    /// Decode a Data Path State nibble according to CMIS 3.0 (CMIS 3.0 Table 66).
    ///
    /// CMIS 3.0 defines only states 0x1 (Deactivated), 0x2 (Init), 0x3 (Deinit),
    /// and 0x4 (Activated). Encodings 0x0 and 0x5..=0xF are reserved and return
    /// [`DpState::Unknown(raw)`][DpState::Unknown]. Equivalent to
    /// [`from_nibble_for_rev`](Self::from_nibble_for_rev) at
    /// [`Rev::CMIS_3_0`].
    pub fn from_nibble_v3(raw: u8) -> Self {
        Self::from_nibble_for_rev(raw, Rev::CMIS_3_0)
    }

    /// Decode a Data Path State nibble for a specific CMIS revision context.
    ///
    /// Qualified conversion (schema-owned since the revision-window work):
    /// a raw nibble maps to a named variant only when the revision context is
    /// exactly one of the six catalog revisions AND the schema-owned generated
    /// projection names that raw there. The sequence is:
    ///
    /// 1. the context must be CMIS-family, with both version components
    ///    packable into a MajorRevision byte (`major <= 15`, `minor <= 15`);
    /// 2. the packed byte must round-trip through
    ///    `Rev::from_major_byte_cmis` back to exactly this `rev` — so
    ///    3.1/4.1/5.5 or any other non-catalog context never borrows a
    ///    catalog table;
    /// 3. the generated factory
    ///    [`CmisDataPathState::for_revision`](crate::generated::CmisDataPathState::for_revision)
    ///    must bind for that byte;
    /// 4. a *nonzero* raw named by that revision's projection selects the
    ///    unchanged typed [`from_nibble`](Self::from_nibble) conversion.
    ///
    /// Everything else — out-of-catalog contexts, raw 0 (reserved in every
    /// revision, rendered `Reserved0` only at the display layer), reserved
    /// raws 5..=7 at pre-4.0 revisions, and raws 8..=255 — returns
    /// [`DpState::Unknown(raw)`][DpState::Unknown], preserving the raw
    /// losslessly (no masking; raw 0x10 stays `Unknown(16)`). The semantic
    /// conversion is never the string authority: rendering is the generated
    /// projection's job.
    pub fn from_nibble_for_rev(raw: u8, rev: Rev) -> Self {
        if let Some(byte) = rev.to_major_byte_cmis() {
            if let Some(project) = crate::generated::CmisDataPathState::for_revision(byte) {
                if raw != 0 && project(raw).is_some() {
                    return Self::from_nibble(raw);
                }
            }
        }
        Self::Unknown(raw)
    }

    /// Terminal-for-`rev` predicate for a Data Path state, Tx-off aware.
    /// Pure: no I/O, no transport — the caller supplies already-projected
    /// facts.
    ///
    /// * `tx_disabled` is the Data-Path-wide disjunction of the Tx output
    ///   controls (OutputDisableTx at Page 10h byte 130 and
    ///   OutputSquelchForceTx at byte 132 — Eq. 6-12/6-13:
    ///   `DPDeactivateS = DPReDeinitS OR DPTxDisableT OR DPTxForceSquelchT`).
    ///   A single disabled or squelched media lane parks the whole Data
    ///   Path; the caller owns the media-lane → host-lane projection. The
    ///   name is revision-neutral because byte 130 prints `TxN Disable` in
    ///   3.0/4.0 and `OutputDisableTxN` in 5.0+ — same bit, same polarity.
    /// * `dp_init_pending` is this lane's `DPInitPendingLane` bit
    ///   (Page 11h byte 235, since 5.0). Accepting `Initialized` while
    ///   that bit is set is the host/adapter deferred-provisioning
    ///   operational acceptance policy, matching the kernel module's
    ///   `plugins/cmis/cmis_dpsm.h` (a deferred-init module parks lanes
    ///   at `DPInitialized` until the apply trigger): it is an
    ///   operational stop point, not completed hardware commissioning,
    ///   and not a normative consequence of the 5.x equations — Eq. 6-10
    ///   (`DPReinitT = DPInitPendingLane`) instead drives an
    ///   intervention-free reconfiguration cycle through
    ///   DPDeinit/DPDeactivated/DPInit rather than parking
    ///   `DPInitialized`. At 4.0 the byte is reserved, so the flag
    ///   contributes nothing there (it is ignored, not an error — a 4.0
    ///   caller reading byte 235 sees reserved zeros).
    ///
    /// Per-revision terminal set:
    ///
    /// * CMIS 3.0 (Figure 9, Table 8, Table 66): `Activated` only. The 3.0
    ///   machine has four states and no Tx parking state — the Tx controls
    ///   never withhold `DataPathActivated` (Table 8 lists only host
    ///   power/low-power exits), and `dp_init_pending` does not exist.
    ///   Reserved raws 0x5..=0x7 arrive as `Unknown(_)` and are never
    ///   terminal.
    /// * CMIS 4.0 (Table 8-58, § 6.3.2.4, Table 6-17): `Activated`, plus
    ///   `Initialized` while `tx_disabled` — `DPInitialized` is a steady
    ///   state while `DPDeactivateS` stays TRUE.
    /// * CMIS 5.0-5.3 (Table 8-84, § 6.3.3.6, Table 6-18): as 4.0, plus
    ///   `Initialized` while `dp_init_pending` — the deferred-provisioning
    ///   operational acceptance policy (see above); an approved host-side
    ///   choice, not a printed state-table row and not a derived
    ///   consequence of the exit equations.
    ///
    /// Every other state — `Deactivated`, `Init`, `Deinit`, `TxTurnOn`,
    /// `TxTurnOff`, `Unknown(_)` — is transient or reserved at every
    /// revision and never terminal.
    ///
    /// Fails closed with [`DpsmError::UnsupportedRevision`] for any
    /// non-catalog revision context (3.1, 4.1, 5.5, foreign families) —
    /// decided by the same packed-byte round-trip as
    /// [`from_nibble_for_rev`](Self::from_nibble_for_rev), so the two can
    /// never disagree about which revisions are in the catalog.
    pub fn is_terminal_for_rev(
        self,
        rev: Rev,
        tx_disabled: bool,
        dp_init_pending: bool,
    ) -> Result<bool, DpsmError> {
        validate_catalog_cmis_rev(rev)?;
        Ok(match rev {
            Rev::CMIS_3_0 => matches!(self, Self::Activated),
            Rev::CMIS_4_0 => {
                matches!(self, Self::Activated)
                    || (tx_disabled && matches!(self, Self::Initialized))
            }
            // 5.0–5.3 (the only remaining catalog revisions).
            _ => {
                matches!(self, Self::Activated)
                    || ((tx_disabled || dp_init_pending) && matches!(self, Self::Initialized))
            }
        })
    }

    /// The single state a successful data-path activation must reach for
    /// `rev`, given the same projected Tx/pending facts as
    /// [`is_terminal_for_rev`](Self::is_terminal_for_rev):
    ///
    /// * CMIS 3.0: `Activated` (regardless of `tx_disabled` — the 3.0
    ///   machine has no Tx parking state).
    /// * CMIS 4.0: `Initialized` when Tx is held off, else `Activated`.
    /// * CMIS 5.0–5.3: `Initialized` when Tx is held off or init is pending,
    ///   else `Activated`.
    ///
    /// The returned state always satisfies `is_terminal_for_rev` under the
    /// same flags. Fails closed with [`DpsmError::UnsupportedRevision`] for
    /// non-catalog revision contexts.
    pub fn expected_active_terminal_for_rev(
        rev: Rev,
        tx_disabled: bool,
        dp_init_pending: bool,
    ) -> Result<Self, DpsmError> {
        validate_catalog_cmis_rev(rev)?;
        Ok(match rev {
            Rev::CMIS_3_0 => Self::Activated,
            Rev::CMIS_4_0 => {
                if tx_disabled {
                    Self::Initialized
                } else {
                    Self::Activated
                }
            }
            // 5.0–5.3 (the only remaining catalog revisions).
            _ => {
                if tx_disabled || dp_init_pending {
                    Self::Initialized
                } else {
                    Self::Activated
                }
            }
        })
    }
}

/// Validate that `rev` is one of the six DPSM catalog revisions (3.0, 4.0,
/// 5.0, 5.1, 5.2, 5.3) and return its packed MajorRevision byte.
///
/// The check is deliberately identical to the one inside
/// [`DpState::from_nibble_for_rev`]: the context must be CMIS-family with
/// both version components packable into a MajorRevision byte
/// (`major <= 15`, `minor <= 15`), the packed byte must round-trip through
/// [`Rev::from_major_byte_cmis`] back to exactly this `rev`, and the
/// schema-owned generated projection
/// [`CmisDataPathState::for_revision`](crate::generated::CmisDataPathState::for_revision)
/// must bind for that byte. Anything else — the 3.1/4.1/5.5 neighbors,
/// foreign families, unpackable components — fails closed with
/// [`DpsmError::UnsupportedRevision`] so a revision-qualified entry point
/// never borrows a catalog state machine it was not given.
fn validate_catalog_cmis_rev(rev: Rev) -> Result<u8, DpsmError> {
    if let Some(byte) = rev.to_major_byte_cmis() {
        if crate::generated::CmisDataPathState::for_revision(byte).is_some() {
            return Ok(byte);
        }
    }
    Err(DpsmError::UnsupportedRevision(rev))
}

// ── Generated-enum deduplication ──────────────────────────────────────
//
// `DpState` keeps its long-public variant names (Deactivated, Init, ..)
// so every existing consumer keeps compiling; the lossless conversions
// below make the generated `CmisDataPathState` and this enum one semantic
// identity. Raw values round-trip exactly: `Unknown(v)` maps to the
// generated `Unknown(v)` (and the schema-named `Reserved0` raw 0 maps to
// `Unknown(0)` and back — value-preserving, never a named-state invention).

impl From<CmisDataPathState> for DpState {
    fn from(state: CmisDataPathState) -> Self {
        match state {
            CmisDataPathState::Reserved0 => Self::Unknown(0),
            CmisDataPathState::DpDeactivated => Self::Deactivated,
            CmisDataPathState::DpInit => Self::Init,
            CmisDataPathState::DpDeinit => Self::Deinit,
            CmisDataPathState::DpActivated => Self::Activated,
            CmisDataPathState::DpTxTurnOn => Self::TxTurnOn,
            CmisDataPathState::DpTxTurnOff => Self::TxTurnOff,
            CmisDataPathState::DpInitialized => Self::Initialized,
            CmisDataPathState::Unknown(v) => Self::Unknown(v),
        }
    }
}

impl From<DpState> for CmisDataPathState {
    fn from(state: DpState) -> Self {
        match state {
            DpState::Deactivated => Self::DpDeactivated,
            DpState::Init => Self::DpInit,
            DpState::Deinit => Self::DpDeinit,
            DpState::Activated => Self::DpActivated,
            DpState::TxTurnOn => Self::DpTxTurnOn,
            DpState::TxTurnOff => Self::DpTxTurnOff,
            DpState::Initialized => Self::DpInitialized,
            DpState::Unknown(0) => Self::Reserved0,
            DpState::Unknown(v) => Self::Unknown(v),
        }
    }
}

/// Why a DPSM operation failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum DpsmError {
    /// The transport read or write failed; the original `ModuleError` is
    /// preserved as the error source instead of being flattened to text.
    Transport(ModuleError),
    /// The data path ID is outside 1..=8.
    InvalidDpId(u8),
    /// The data path is not in one of the required states.
    WrongState {
        /// The states the operation requires.
        required: Vec<DpState>,
        /// The state actually read.
        actual: DpState,
    },
    /// The poll budget expired before the target state arrived.
    Timeout,
    /// The revision context is not one of the six DPSM catalog revisions
    /// (3.0, 4.0, 5.0, 5.1, 5.2, 5.3). Every revision-qualified DPSM entry
    /// point fails closed with this before any transport I/O rather than
    /// silently borrowing a catalog state machine.
    UnsupportedRevision(Rev),
    /// The requested target state cannot be reached from the current state
    /// through the revision's generated behaviour table: no sequence of
    /// edges connects them. Never a transport outcome; pure plan refusal.
    UnreachableTransition {
        /// The state the transition would leave.
        from: DpState,
        /// The state that cannot be reached.
        to: DpState,
    },
}

impl fmt::Display for DpsmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(err) => write!(f, "DPSM transport error: {err}"),
            Self::InvalidDpId(dp_id) => write!(f, "invalid DPSM data path id {dp_id}"),
            Self::WrongState { required, actual } => {
                write!(
                    f,
                    "DPSM wrong state: required {required:?}, actual {actual:?}"
                )
            }
            Self::Timeout => write!(f, "DPSM timed out"),
            Self::UnsupportedRevision(rev) => {
                write!(f, "unsupported DPSM CMIS revision {rev:?}")
            }
            Self::UnreachableTransition { from, to } => {
                write!(f, "no DPSM transition path from {from:?} to {to:?}")
            }
        }
    }
}

impl Error for DpsmError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            _ => None,
        }
    }
}

impl From<ModuleError> for DpsmError {
    fn from(err: ModuleError) -> Self {
        Self::Transport(err)
    }
}

enum Target {
    Exact(DpState),
    Terminal {
        tx_disabled: bool,
        dp_init_pending: bool,
    },
}

enum Phase {
    DeinitRead,
    ControlWrite { offset: u8, value: u8 },
    Poll,
}

/// Caller-driven DPSM control and bounded state polling. Uses the same
/// generated state decode as [`Dpsm::state_for_rev`] on revision-qualified walks.
pub struct DpsmPlan {
    rev: Option<Rev>,
    dp_id: u8,
    remaining: u32,
    target: Target,
    phase: Phase,
}

fn state_range(dp_id: u8) -> openxcvr_core::types::management::Range {
    range(DPSM_STATE_PAGE, dp_id / 8, DPSM_STATE_OFFSET, 4)
}

fn raw_nibble(dp_id: u8, bytes: &[u8]) -> u8 {
    let lane = dp_id % 8;
    (bytes[usize::from(lane / 2)] >> (4 * (lane % 2))) & 0x0f
}

impl DpsmPlan {
    fn new(
        rev: Option<Rev>,
        dp_id: u8,
        remaining: u32,
        target: Target,
        phase: Phase,
    ) -> Result<Self, DpsmError> {
        if let Some(rev) = rev {
            validate_catalog_cmis_rev(rev)?;
        }
        if dp_id >= MAX_DP_ID {
            return Err(DpsmError::InvalidDpId(dp_id));
        }
        if matches!(phase, Phase::Poll) && remaining == 0 {
            return Err(DpsmError::Timeout);
        }
        Ok(Self {
            rev,
            dp_id,
            remaining,
            target,
            phase,
        })
    }

    /// The next read, write or poll; no bus or clock access.
    pub fn action(&self) -> TransferStep<'_> {
        let bank = self.dp_id / 8;
        match &self.phase {
            Phase::DeinitRead => {
                TransferStep::Read(range(DPSM_CONTROL_PAGE, bank, DPSM_DEACTIVATE_OFFSET, 1))
            }
            Phase::ControlWrite { offset, value } => TransferStep::write(
                DPSM_CONTROL_PAGE,
                bank,
                *offset,
                std::slice::from_ref(value),
            ),
            Phase::Poll => TransferStep::Poll {
                range: state_range(self.dp_id),
                remaining: self.remaining,
            },
        }
    }

    /// Consume the result of this plan's action, offering the next step or
    /// returning the reached state. Invalid or failed results end the walk.
    pub fn step(
        mut self,
        result: Result<TransferResult<'_>, ModuleError>,
    ) -> Result<Walk<Self, DpState>, DpsmError> {
        let bytes = self.action().accept(result)?;
        match self.phase {
            Phase::DeinitRead => {
                self.phase = Phase::ControlWrite {
                    offset: DPSM_DEACTIVATE_OFFSET,
                    value: bytes[0] | (1 << (self.dp_id % 8)),
                };
            }
            Phase::ControlWrite { .. } => self.phase = Phase::Poll,
            Phase::Poll => {
                let raw = raw_nibble(self.dp_id, bytes);
                let state = match self.rev {
                    Some(rev) => DpState::from_nibble_for_rev(raw, rev),
                    None => DpState::from_nibble(raw),
                };
                let reached = match self.target {
                    Target::Exact(target) => state == target,
                    Target::Terminal {
                        tx_disabled,
                        dp_init_pending,
                    } => state.is_terminal_for_rev(
                        self.rev.expect("terminal waits are revision-qualified"),
                        tx_disabled,
                        dp_init_pending,
                    )?,
                };
                if reached {
                    return Ok(Walk::Complete(state));
                }
                self.remaining -= 1;
            }
        }
        if matches!(self.phase, Phase::Poll) && self.remaining == 0 {
            return Err(DpsmError::Timeout);
        }
        Ok(Walk::Next(self))
    }
}

fn apply_init(dp_id: u8) -> Phase {
    Phase::ControlWrite {
        offset: DPSM_ACTIVATE_OFFSET,
        value: 1 << (dp_id % 8),
    }
}

/// Data-path state-machine helper over any CMIS transport.
pub struct Dpsm;

impl Dpsm {
    /// Read the raw 4-bit Data Path State nibble for `dp_id` from Page 11h
    /// (CMIS 5.3 § 8.6.2). This is the un-projected on-wire value; callers that
    /// need a revision-correct [`DpState`] should use
    /// [`current_state`](Self::current_state) (canonical 4.0+ encoding) or
    /// [`state_for_rev`](Self::state_for_rev) (handles pre-4.0 modules).
    pub fn read_raw_nibble<T: CmisTransport>(
        transport: &mut T,
        dp_id: u8,
    ) -> Result<u8, DpsmError> {
        if dp_id >= MAX_DP_ID {
            return Err(DpsmError::InvalidDpId(dp_id));
        }

        let r = state_range(dp_id);
        let mut buf = [0u8; 4];
        transport.read(r.address, r.page, r.bank, r.offset, &mut buf)?;
        Ok(raw_nibble(dp_id, &buf))
    }

    /// Decode the current Data Path State for `dp_id`, assuming the canonical
    /// CMIS 4.0+ 8-state encoding (CMIS 4.0 Table 8-58; CMIS 5.3 § 6.3.3). For a
    /// module that may run the pre-4.0 encoding, use
    /// [`state_for_rev`](Self::state_for_rev).
    pub fn current_state<T: CmisTransport>(
        transport: &mut T,
        dp_id: u8,
    ) -> Result<DpState, DpsmError> {
        Ok(DpState::from_nibble(Self::read_raw_nibble(
            transport, dp_id,
        )?))
    }

    /// Decode the current Data Path State for `dp_id`, applying the
    /// revision-qualified state encoding for `rev`.
    ///
    /// Fail closed like the sibling [`wait_for_terminal`](Self::wait_for_terminal):
    /// `rev` must be one of the catalog CMIS revisions, checked by the
    /// same runtime catalog gate (`validate_catalog_cmis_rev`) — a
    /// non-catalog context (3.1, 4.1, 5.5, a foreign family) is refused
    /// with [`DpsmError::UnsupportedRevision`] BEFORE any transport I/O,
    /// never a debug-only assertion and never a read that answers
    /// `Unknown(raw)` for a revision the schema does not model. On a
    /// catalog revision the read contract is unchanged: exactly one
    /// four-byte Page 11h state read (128..132, bank of `dp_id`), no
    /// writes, and the conversion is the qualified
    /// [`DpState::from_nibble_for_rev`](DpState::from_nibble_for_rev).
    pub fn state_for_rev<T: CmisTransport>(
        transport: &mut T,
        rev: Rev,
        dp_id: u8,
    ) -> Result<DpState, DpsmError> {
        validate_catalog_cmis_rev(rev)?;
        let raw = Self::read_raw_nibble(transport, dp_id)?;
        Ok(DpState::from_nibble_for_rev(raw, rev))
    }

    /// Poll `current_state` (the canonical 4.0+ decode) until it equals
    /// `target`, up to `max_polls` reads.
    ///
    /// Revision-blind and Tx-blind: it cannot express "terminal for the
    /// module's revision with Tx held off". For a revision-qualified,
    /// Tx-off-aware wait use
    /// [`wait_for_terminal`](Self::wait_for_terminal).
    pub fn wait_for<T: CmisTransport>(
        transport: &mut T,
        dp_id: u8,
        target: DpState,
        max_polls: u32,
    ) -> Result<(), DpsmError> {
        // Legacy zero-budget waits never validate the lane.
        if max_polls == 0 {
            return Err(DpsmError::Timeout);
        }
        let plan = DpsmPlan::new(None, dp_id, max_polls, Target::Exact(target), Phase::Poll)?;
        drive(transport, plan, DpsmPlan::action, DpsmPlan::step).map(|_| ())
    }

    /// Poll the revision-qualified Data Path State for `dp_id` until it is
    /// terminal for `rev` under the supplied Tx/pending facts, and return
    /// the state reached. See
    /// [`DpState::is_terminal_for_rev`](DpState::is_terminal_for_rev) for
    /// the per-revision terminal set and the meaning of `tx_disabled` and
    /// `dp_init_pending` (the caller owns projecting Page 10h bytes 130/132
    /// and the Page 11h:235 bit — snapshot coherence across those reads is
    /// likewise the caller's contract, mirroring the kernel module's
    /// `plugins/cmis/cmis_dpsm.h`).
    ///
    /// Reads through [`state_for_rev`](Self::state_for_rev) (the
    /// revision-qualified decode, so pre-4.0 modules decode correctly):
    /// exactly one four-byte Page 11h state read per poll, never a write.
    ///
    /// Validation precedes I/O: an unsupported revision or an invalid
    /// `dp_id` returns before any transport read — zero I/O even when
    /// `max_polls == 0` — so a bad context can never half-succeed on the
    /// wire.
    ///
    /// Returns `Err(DpsmError::Timeout)` when `max_polls` polls complete
    /// without a terminal state.
    pub fn wait_for_terminal<T: CmisTransport>(
        transport: &mut T,
        rev: Rev,
        dp_id: u8,
        tx_disabled: bool,
        dp_init_pending: bool,
        max_polls: u32,
    ) -> Result<DpState, DpsmError> {
        let plan =
            Self::plan_wait_for_terminal(rev, dp_id, tx_disabled, dp_init_pending, max_polls)?;
        drive(transport, plan, DpsmPlan::action, DpsmPlan::step)
    }

    /// Write the SCS0 ApplyDPInit lane mask for `dp_id` (Page 10h bank of
    /// `dp_id`, byte 143, one lane bit) and then poll
    /// [`wait_for_terminal`](Self::wait_for_terminal) until the Data Path
    /// reaches its revision-qualified, Tx-aware terminal state; returns the
    /// state reached.
    ///
    /// The write is byte-for-byte the same as [`activate`](Self::activate);
    /// only the success predicate differs — `activate` waits for
    /// `Initialized` unconditionally, which never completes for a Tx-on
    /// 4.0+ module and never matches the 3.0 encoding, while this waits for
    /// the state the module's revision and Tx configuration actually
    /// settle on.
    ///
    /// Validation precedes I/O: an unsupported revision or an invalid
    /// `dp_id` returns before any transport write.
    pub fn activate_for_rev<T: CmisTransport>(
        transport: &mut T,
        rev: Rev,
        dp_id: u8,
        tx_disabled: bool,
        dp_init_pending: bool,
        max_polls: u32,
    ) -> Result<DpState, DpsmError> {
        let plan =
            Self::plan_activate_for_rev(rev, dp_id, tx_disabled, dp_init_pending, max_polls)?;
        drive(transport, plan, DpsmPlan::action, DpsmPlan::step)
    }

    /// Write the SCS0 ApplyDPInit lane mask for `dp_id` and wait for
    /// `DpState::Initialized` (the CMIS 4.0+ Tx-off parking state).
    ///
    /// Revision-blind and Tx-blind: with Tx enabled the Data Path proceeds
    /// past `DPInitialized` to `DPActivated` (so this wait never completes),
    /// and on a CMIS 3.0 module raw 0x7 is reserved. For a revision-qualified,
    /// Tx-off-aware activation use
    /// [`activate_for_rev`](Self::activate_for_rev).
    pub fn activate<T: CmisTransport>(
        transport: &mut T,
        dp_id: u8,
        max_polls: u32,
    ) -> Result<(), DpsmError> {
        let plan = DpsmPlan::new(
            None,
            dp_id,
            max_polls,
            Target::Exact(DpState::Initialized),
            apply_init(dp_id),
        )?;
        drive(transport, plan, DpsmPlan::action, DpsmPlan::step).map(|_| ())
    }

    /// Deactivate one data path and wait for it to return to Deactivated.
    pub fn deactivate<T: CmisTransport>(
        transport: &mut T,
        dp_id: u8,
        max_polls: u32,
    ) -> Result<(), DpsmError> {
        let plan = DpsmPlan::new(
            None,
            dp_id,
            max_polls,
            Target::Exact(DpState::Deactivated),
            Phase::DeinitRead,
        )?;
        drive(transport, plan, DpsmPlan::action, DpsmPlan::step).map(|_| ())
    }
}

impl Dpsm {
    /// Plan revision-qualified terminal polling with up to `max_polls` reads.
    /// The supplied Tx/pending facts have the same meaning as in
    /// [`Self::wait_for_terminal`].
    pub fn plan_wait_for_terminal(
        rev: Rev,
        dp_id: u8,
        tx_disabled: bool,
        dp_init_pending: bool,
        max_polls: u32,
    ) -> Result<DpsmPlan, DpsmError> {
        DpsmPlan::new(
            Some(rev),
            dp_id,
            max_polls,
            Target::Terminal {
                tx_disabled,
                dp_init_pending,
            },
            Phase::Poll,
        )
    }

    /// Plan one ApplyDPInit lane write followed by revision-qualified polling.
    /// Like [`Self::activate_for_rev`], a zero budget still offers the write.
    pub fn plan_activate_for_rev(
        rev: Rev,
        dp_id: u8,
        tx_disabled: bool,
        dp_init_pending: bool,
        max_polls: u32,
    ) -> Result<DpsmPlan, DpsmError> {
        DpsmPlan::new(
            Some(rev),
            dp_id,
            max_polls,
            Target::Terminal {
                tx_disabled,
                dp_init_pending,
            },
            apply_init(dp_id),
        )
    }

    /// Plan a DPDeinit lane read/modify/write followed by revision-qualified
    /// polling for Deactivated. A zero budget still offers the control RMW.
    pub fn plan_deactivate_for_rev(
        rev: Rev,
        dp_id: u8,
        max_polls: u32,
    ) -> Result<DpsmPlan, DpsmError> {
        DpsmPlan::new(
            Some(rev),
            dp_id,
            max_polls,
            Target::Exact(DpState::Deactivated),
            Phase::DeinitRead,
        )
    }

    /// The generated behaviour table for `rev`, or
    /// `None` for any non-catalog or non-CMIS revision context. Fail closed:
    /// callers must refuse to plan under an unsupported revision, never
    /// borrow the nearest table.
    pub fn fsm_for_rev(rev: Rev) -> Option<&'static FsmTable<CmisDataPathState>> {
        cmis_data_path_state_machine::for_revision(rev)
    }

    /// Pure, revision-aware plan of the intermediate transitions from
    /// `current` to `target` through the generated behaviour table — the
    /// executable per-edge steps between bulk waits, with guards and side
    /// effects still attached as data for the caller to execute through the
    /// transport it owns.
    ///
    /// Structural (BFS, shortest edge path, schema-order ties): guards are
    /// facts only the caller observes live, so each returned edge is
    /// re-validated with `FsmTable::evaluate` as the caller executes it.
    /// Fails closed: `UnsupportedRevision` for a non-catalog revision,
    /// `UnreachableTransition` when the revision's table has no connecting
    /// edge path. No transport I/O happens here.
    pub fn plan_transition_for_rev(
        rev: Rev,
        current: DpState,
        target: DpState,
    ) -> Result<Vec<FsmTransition<CmisDataPathState>>, DpsmError> {
        let table = Self::fsm_for_rev(rev).ok_or(DpsmError::UnsupportedRevision(rev))?;
        let from = CmisDataPathState::from(current);
        let to = CmisDataPathState::from(target);
        openxcvr_core::fsm::plan_path(table, from, to)
            .map(|path| path.into_iter().copied().collect())
            .map_err(|_| DpsmError::UnreachableTransition {
                from: current,
                to: target,
            })
    }
}

/// In CMIS 3.0 (Table 66), state encodings 1h..=4h correspond to Deactivated, Init,
/// Deinit, and Activated — identical to CMIS 4.0+ (Table 8-58). There is no 3->4
/// remap.
///
/// Note: Reserved values in 3.0 (0h, 5h..=Fh) cannot be projected to a 4.0+ raw nibble
/// without colliding with 4.0+ valid states; callers should use
/// [`DpState::from_nibble_v3`] or [`Dpsm::state_for_rev`] for revision-correct
/// state decoding.
pub fn project_v3_to_canonical(raw: u8) -> u8 {
    raw
}

#[cfg(test)]
#[path = "dpsm_tests.rs"]
mod tests;
