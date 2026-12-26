//! Carry out one plan on a caller's transport.
//!
//! The planners decide what to transfer; a function here transfers it when called, waits
//! as the plan asks, and reports what the module then showed. It keeps no state and never
//! retries a write. Hold the module exclusively for the whole call where the transport
//! can offer that. Where it cannot, as on a switch whose firmware manages the same
//! module, another actor can still interfere, and the outcome says what was observed.

use super::{
    ApplicationSelectStepper, ControlPlan, ErrorKind, Standard, StepAction, StepFailure,
    StepOutcome, XcvrError,
};
use openxcvr_cmis::{
    adapter::{is_cdb_busy, CdbError, CdbRawPlan},
    operation::{TransferResult, TransferStep, Walk},
};
use openxcvr_core::{
    error::ModuleError,
    transport::{Transport, I2C_ADDR_MODULE},
    types::management::Range,
    Family,
};
use openxcvr_transports::{Error as TransportError, ErrorKind as TransportErrorKind};
use std::{
    thread,
    time::{Duration, Instant},
};

/// Pause between two looks at a module that has not finished.
const POLL: Duration = Duration::from_millis(10);
/// CMIS 5.3 Table 10-4, tCDBC: a module may take this long to show a new CDB command as
/// busy. Until then its status can still be that of the previous one.
const CDB_CAPTURE: Duration = Duration::from_millis(80);

/// What a control's registers showed after its writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ControlOutcome {
    /// They changed to the requested values.
    Confirmed,
    /// They hold the requested values, and already did before the writes.
    Unchanged,
    /// They do not hold the requested values. The module, or a switch that manages it,
    /// refused or replaced the writes.
    NotHeld,
}

/// What the module answered to a CDB command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdbReply {
    /// Completion status from lower memory: 1 for success, 40h and above for a failure
    /// (see [`openxcvr_cmis::generated::CmisCdbStatus`]).
    pub status: u8,
    /// Verified reply bytes; empty after a failure. A reply in extended payload pages
    /// includes its page padding.
    pub bytes: Vec<u8>,
}

/// Write a control plan, then read its confirmations until they hold the requested values
/// or `timeout` ends. A module may not answer while it resets, so a failed confirmation
/// read is an error only when it is the last one.
pub fn apply_control(
    transport: &mut dyn Transport,
    plan: &ControlPlan,
    timeout: Duration,
) -> Result<ControlOutcome, XcvrError> {
    for (index, write) in plan.writes().iter().enumerate() {
        let r = write.range;
        transport
            .write(r.slave_addr, r.page, r.bank, r.offset, &write.bytes)
            .map_err(|e| transport_error(e, index > 0))?;
    }
    let start = Instant::now();
    loop {
        let last = start.elapsed() >= timeout;
        let readback = plan
            .confirmations()
            .iter()
            .map(|confirmation| {
                let r = confirmation.range;
                let mut bytes = vec![0; r.len];
                transport.read(r.slave_addr, r.page, r.bank, r.offset, &mut bytes)?;
                Ok(bytes)
            })
            .collect::<Result<Vec<_>, ModuleError>>();
        match readback {
            Ok(bytes) if plan.check(&bytes) => return Ok(ControlOutcome::Confirmed),
            Ok(bytes) if plan.holds(&bytes) => return Ok(ControlOutcome::Unchanged),
            Ok(_) if last => return Ok(ControlOutcome::NotHeld),
            Err(e) if last => return Err(transport_error(e, true)),
            _ => thread::sleep(POLL),
        }
    }
}

/// Run an application selection to its end. The caller can read the outcome from
/// [`ApplicationSelectStepper::next_action`] afterwards. A failure does not undo writes.
pub fn apply_application_select(
    transport: &mut dyn Transport,
    plan: &mut ApplicationSelectStepper,
) -> Result<(), XcvrError> {
    let mut wrote = false;
    loop {
        let start = Instant::now();
        let outcome = match plan.next_action() {
            StepAction::Finished { .. } => return Ok(()),
            StepAction::Failure { reason } => {
                let message = match reason {
                    StepFailure::Procedure(reason) => reason.to_string(),
                    reason => format!("Application selection stopped: {reason:?}"),
                };
                let error = XcvrError::new(
                    ErrorKind::InvalidData,
                    Some("application_selection".into()),
                    message,
                );
                return Err(if wrote { after_write(error) } else { error });
            }
            StepAction::Wait { min, max } => {
                thread::sleep(POLL.clamp(*min, *max));
                // The plan refuses a wait past its bound; a late wakeup means only that
                // the time it allowed is used up.
                plan.advance(StepOutcome::Waited, start.elapsed().min(*max));
                continue;
            }
            StepAction::Read { range } => {
                read(transport, *range).map(|bytes| StepOutcome::Read(bytes.to_vec()))
            }
            StepAction::Write { range, bytes } => {
                write(transport, *range, bytes).map(|()| StepOutcome::Written)
            }
        };
        let writing = matches!(plan.next_action(), StepAction::Write { .. });
        if writing && outcome.is_ok() {
            // The module can refuse any access until it has finished the write.
            thread::sleep(plan.write_time());
        }
        match outcome {
            Ok(outcome) => plan.advance(outcome, start.elapsed()),
            Err(e) => {
                plan.advance(StepOutcome::Failed(e.to_string()), start.elapsed());
                return Err(transport_error(e, wrote));
            }
        }
        wrote |= writing;
    }
}

/// Send one CDB command and wait up to `timeout`, but at least 80 ms, for the module to
/// complete it.
///
/// `standard` must be the one the module was opened under; a module that now reports
/// another revision, or that advertises no CDB, is refused before anything is written. So
/// is one that starts a command only on a whole two-byte write, unless the transport
/// promises that with [`Transport::keeps_short_writes_whole`].
/// A command the module completes with a failure status is an answer, not an error. A
/// module without background support does not answer reads while it works, so a failed
/// poll counts as not finished.
pub fn run_cdb(
    transport: &mut dyn Transport,
    standard: Standard,
    opcode: u16,
    payload: &[u8],
    timeout: Duration,
) -> Result<CdbReply, XcvrError> {
    let refused = |kind, message: String| XcvrError::new(kind, Some("cdb".into()), message);
    if standard.family != Family::Cmis {
        return Err(refused(
            ErrorKind::Unsupported,
            "CDB requires a CMIS module.".into(),
        ));
    }
    let mut plan = CdbRawPlan::new(opcode, payload, standard.decoded_revision, u32::MAX)
        .map_err(|e| cdb_error(e, false))?;
    let lower = |offset, len| Range {
        address: I2C_ADDR_MODULE,
        page: 0,
        bank: 0,
        offset,
        len,
    };
    let header = read(transport, lower(0, 3)).map_err(|e| transport_error(e, false))?;
    if header[1] != standard.reported_revision {
        return Err(refused(
            ErrorKind::InvalidData,
            "The module no longer reports the revision it was opened under.".into(),
        ));
    }
    // Page 01h byte 163 bits 7-6: the number of CDB instances; 3 is reserved. Byte 165
    // bit 7: only one write of both opcode bytes starts a command. Flat memory (Lower byte 2
    // bit 7) has no Page 01h to ask.
    let advertised = Range {
        page: 1,
        ..lower(163, 3)
    };
    let advertised = match header[2] & 0x80 {
        0 => read(transport, advertised).map_err(|e| transport_error(e, false))?,
        _ => vec![0; 3],
    };
    if !matches!(advertised[0] >> 6, 1 | 2) {
        return Err(refused(
            ErrorKind::Unsupported,
            "The module advertises no CDB support.".into(),
        ));
    }
    if advertised[2] & 0x80 != 0 && !transport.keeps_short_writes_whole() {
        return Err(refused(
            ErrorKind::Unsupported,
            "The module starts a CDB command only on one two-byte write, which this transport \
             may split."
                .into(),
        ));
    }

    let mut wrote = false;
    loop {
        let result = match plan.action() {
            TransferStep::Read(range) => read(transport, range).map(Transferred::Read),
            TransferStep::Write { range, bytes } => {
                let result = write(transport, range, bytes).map(|()| Transferred::Written);
                if result.is_ok() {
                    wrote = true;
                }
                result
            }
            TransferStep::Poll { range, .. } => {
                let start = Instant::now();
                thread::sleep(CDB_CAPTURE);
                loop {
                    let last = start.elapsed() >= timeout;
                    match read(transport, range) {
                        Ok(bytes) if !is_cdb_busy(bytes[0]) => break Ok(Transferred::Read(bytes)),
                        Ok(_) if last => return Err(cdb_error(CdbError::Timeout, true)),
                        Err(e) if last => return Err(transport_error(e, true)),
                        _ => thread::sleep(POLL),
                    }
                }
            }
            _ => return Err(refused(ErrorKind::InvalidData, "Unknown CDB step.".into())),
        };
        let step = plan.step(Ok(
            match &result.map_err(|e| transport_error(e, wrote))? {
                Transferred::Read(bytes) => TransferResult::Read(bytes),
                Transferred::Written => TransferResult::Written,
            },
        ));
        match step {
            Ok(Walk::Next(next)) => plan = next,
            Ok(Walk::Complete(bytes)) => return Ok(CdbReply { status: 1, bytes }),
            Err(CdbError::Failed { status }) if wrote => {
                return Ok(CdbReply {
                    status,
                    bytes: Vec::new(),
                })
            }
            Err(e) => return Err(cdb_error(e, wrote)),
        }
    }
}

enum Transferred {
    Read(Vec<u8>),
    Written,
}

fn read(transport: &mut dyn Transport, r: Range) -> Result<Vec<u8>, ModuleError> {
    let mut bytes = vec![0; usize::from(r.len)];
    transport.read(r.address, r.page, r.bank, r.offset, &mut bytes)?;
    Ok(bytes)
}

fn write(transport: &mut dyn Transport, r: Range, bytes: &[u8]) -> Result<(), ModuleError> {
    transport.write(r.address, r.page, r.bank, r.offset, bytes)
}

/// `wrote` marks a failure after an earlier write of the same operation succeeded.
fn transport_error(error: ModuleError, wrote: bool) -> XcvrError {
    let unified = XcvrError::from_module_error(error);
    let (kind, uncertain) = match unified.transport_detail() {
        Some(detail) => (detail.kind, detail.write_may_have_applied),
        None => (TransportErrorKind::Io, false),
    };
    if uncertain || !wrote {
        return unified;
    }
    let source = TransportError::new(kind, unified.message()).uncertain();
    unified.with_transport_source(source)
}

/// Marks a failure that the module reported after a write of the same operation succeeded.
fn after_write(error: XcvrError) -> XcvrError {
    let source = TransportError::new(TransportErrorKind::Protocol, error.message()).uncertain();
    error.with_transport_source(source)
}

fn cdb_error(error: CdbError, wrote: bool) -> XcvrError {
    let kind = match error {
        CdbError::Transport(e) => return transport_error(e, wrote),
        CdbError::Busy | CdbError::Timeout => ErrorKind::Transport,
        CdbError::LplTooLong if !wrote => ErrorKind::InvalidRequest,
        CdbError::UnsupportedInRev { .. }
        | CdbError::UnsupportedRevision { .. }
        | CdbError::RemovedInRev { .. } => ErrorKind::Unsupported,
        _ => ErrorKind::InvalidData,
    };
    let unified = XcvrError::new(kind, Some("cdb".into()), error.to_string());
    let transport_kind = match error {
        CdbError::Busy => TransportErrorKind::Busy,
        CdbError::Timeout => TransportErrorKind::Timeout,
        // The module ran the command, but its reply cannot be used.
        _ if wrote => return after_write(unified),
        _ => return unified,
    };
    let mut source = TransportError::new(transport_kind, unified.message());
    if wrote {
        source = source.uncertain();
    }
    unified.with_transport_source(source)
}
