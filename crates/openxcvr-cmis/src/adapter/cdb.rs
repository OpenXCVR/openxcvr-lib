use std::{borrow::Borrow, error::Error, fmt, marker::PhantomData};

use openxcvr_core::{error::ModuleError, Rev};

use crate::generated::cdb::{self, mailbox};
use crate::generated::CmisCdbStatus;
use crate::module::CmisTransport;
use crate::operation::{drive, range, TransferResult, TransferStep, Walk};

pub use crate::generated::cdb::{
    CdbOp, CmisCdbDataMonitoringControls, CmisCdbDataMonitoringControlsRequest,
    CmisCdbDataMonitoringControlsResponse, CmisCdbDeviceIdCertificateLpl,
    CmisCdbDeviceIdCertificateLplRequest, CmisCdbDeviceIdCertificateLplResponse,
    CmisCdbFecSymbolErrorHistogramControl, CmisCdbFecSymbolErrorHistogramControlRequest,
    CmisCdbFecSymbolErrorHistogramControlResponse, CmisCdbFirmwareDownloadComplete,
    CmisCdbFirmwareDownloadCompleteRequest, CmisCdbFirmwareDownloadCompleteResponse,
    CmisCdbFirmwareDownloadStart, CmisCdbFirmwareDownloadStartRequest,
    CmisCdbFirmwareDownloadStartResponse, CmisCdbFirmwareManagementFeatures,
    CmisCdbFirmwareManagementFeaturesRequest, CmisCdbFirmwareWriteBlockLpl,
    CmisCdbFirmwareWriteBlockLplRequest, CmisCdbFirmwareWriteBlockLplResponse,
    CmisCdbGetDigestSignatureLpl, CmisCdbGetDigestSignatureLplRequest,
    CmisCdbGetDigestSignatureLplResponse, CmisCdbGetFirmwareInfo, CmisCdbGetFirmwareInfoRequest,
    CmisCdbGetFirmwareInfoResponse, CmisCdbLoopbacks, CmisCdbLoopbacksRequest,
    CmisCdbLoopbacksResponse, CmisCdbModuleFeatures, CmisCdbModuleFeaturesRequest,
    CmisCdbModuleFeaturesResponse, CmisCdbPmModuleEpl, CmisCdbPmModuleEplRequest,
    CmisCdbPmModuleEplResponse, CmisCdbPmModuleLpl, CmisCdbPmModuleLplRequest,
    CmisCdbPmModuleLplResponse, CmisCdbRmonStatistics, CmisCdbRmonStatisticsRequest,
    CmisCdbRmonStatisticsResponse, CmisCdbRunFirmwareLoad, CmisCdbRunFirmwareLoadRequest,
    CmisCdbRunFirmwareLoadResponse, CmisCdbSetDigestToSignLpl, CmisCdbSetDigestToSignLplRequest,
    CmisCdbSetDigestToSignLplResponse, CmisCdbTemperatureHistogram,
    CmisCdbTemperatureHistogramRequest, CmisCdbTemperatureHistogramResponse,
};

// Mailbox framing derived from schemas/cmis/page-9fh-cdb-message.yaml and
// schemas/cmis/lower-memory.yaml via `generated::cdb::mailbox`.
const CDB_PAGE: u8 = mailbox::PAGE;
const CDB_BANK: u8 = mailbox::BANK;
const LOWER_PAGE: u8 = mailbox::LOWER_PAGE;
const CDB_CMD_OFFSET: u8 = mailbox::CMDID_OFFSET;
const CDB_REPLY_HEADER_OFFSET: u8 = mailbox::REPLY_HEADER_OFFSET;
const CDB_LPL_OFFSET: u8 = mailbox::LPL_OFFSET;
const CDB_STATUS_OFFSET: u8 = mailbox::CDB_STATUS_1_OFFSET;
/// Bit 7 of CdbStatus (Lower:37, Table 8-14): command still in progress / busy.
pub const CDB_STATUS_BUSY_BIT: u8 = 0x80;
/// Bit 6 of CdbStatus (Lower:37, Table 8-14): command failed after completion.
pub const CDB_STATUS_FAILED_BIT: u8 = 0x40;
/// Low 6 bits of CdbStatus (Lower:37, Table 8-14): command result code.
pub const CDB_STATUS_RESULT_MASK: u8 = 0x3F;
const MAX_PAGE_LPL_LEN: usize = mailbox::LPL_MAX_LEN;

/// Canonical classification of a CMIS CDB status byte (Lower:37, Table 8-14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CdbStatusClass {
    /// Bit 7 set (`0x80..=0xFF`): mailbox busy / command in progress.
    Busy {
        /// Raw status byte.
        raw: u8,
        /// Canonical schema status enum.
        status: CmisCdbStatus,
    },
    /// Exact `0x01` (`CmisCdbStatus::Success`): command completed successfully.
    Success,
    /// Bit 7 clear, bit 6 set (`0x40..=0x7F`): command failed after completion.
    Failed {
        /// Raw status byte.
        raw: u8,
        /// Low 6-bit CDB failure result code (`raw & 0x3F`).
        result_code: u8,
        /// Canonical schema status enum.
        status: CmisCdbStatus,
    },
    /// Bit 7 clear, bit 6 clear, not `0x01` (e.g. `0x00`, `0x02`, `0x03`, or
    /// another non-success completed status).
    OtherCompleted {
        /// Raw status byte.
        raw: u8,
        /// Canonical schema status enum.
        status: CmisCdbStatus,
    },
}

/// True when bit 7 (Busy) of a CMIS CDB status byte (Lower:37) is set.
pub const fn is_cdb_busy(raw: u8) -> bool {
    raw & CDB_STATUS_BUSY_BIT != 0
}

/// Classify a CMIS CDB status byte (Lower:37, Table 8-14) into its canonical
/// coarse state and schema [`CmisCdbStatus`] code.
pub fn classify_cdb_status(raw: u8) -> CdbStatusClass {
    let status = CmisCdbStatus::from(raw);
    if is_cdb_busy(raw) {
        CdbStatusClass::Busy { raw, status }
    } else if status == CmisCdbStatus::Success {
        CdbStatusClass::Success
    } else if raw & CDB_STATUS_FAILED_BIT != 0 {
        CdbStatusClass::Failed {
            raw,
            result_code: raw & CDB_STATUS_RESULT_MASK,
            status,
        }
    } else {
        CdbStatusClass::OtherCompleted { raw, status }
    }
}

/// Canonical machine-readable error code shared across raw CDB framing
/// ([`CdbError`]), managed CDB admission/outcomes
/// ([`crate::managed_cdb::CdbRefusal`], [`crate::managed_cdb::CdbInvalidReply`],
/// [`crate::managed_cdb::CdbOutcome`]), and firmware CDB steppers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CdbErrorCode {
    /// The CDB mailbox was busy before command submission.
    Busy,
    /// The module completed with a CDB failure or non-success status byte.
    CommandFailed,
    /// Command completion timed out while polling busy status.
    Timeout,
    /// Reply checksum did not match `RPLChkCode`.
    ChecksumMismatch,
    /// Reply payload was shorter than required by the command codec.
    TruncatedReply,
    /// Reply length did not match the command's framing contract.
    InvalidReplyLength,
    /// Reply header, status, or body framing violated the CDB contract.
    InvalidReply,
    /// Reply declared EPL outside the command's EPL contract.
    UnexpectedEplReply,
    /// Reply declared an EPL page count incompatible with the payload size.
    InvalidEplPageCount,
    /// Request or reply LPL payload exceeded the 120-byte window.
    LplTooLong,
    /// Underlying transport or bus failure.
    Transport,
    /// Command is not supported in the detected CMIS revision.
    UnsupportedInRevision,
    /// Revision context is outside the modeled CMIS catalog.
    UnsupportedRevision,
    /// Command was removed in or before the detected CMIS revision.
    RemovedInRevision,
    /// Command or operation was refused before I/O (admission/policy/capability).
    Refused,
    /// Operation stopped before trigger without applying to the module.
    StoppedBeforeTrigger,
    /// Operation stopped after trigger; mailbox state is unresolved.
    AmbiguousAfterTrigger,
    /// Module state did not confirm protocol requirements.
    UnexpectedState,
}

impl CdbErrorCode {
    /// Stable snake_case identifier for diagnostics and structured error reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Busy => "cdb_busy",
            Self::CommandFailed => "cdb_command_failed",
            Self::Timeout => "cdb_timeout",
            Self::ChecksumMismatch => "cdb_checksum_mismatch",
            Self::TruncatedReply => "cdb_truncated_reply",
            Self::InvalidReplyLength => "cdb_invalid_reply_length",
            Self::InvalidReply => "cdb_invalid_reply",
            Self::UnexpectedEplReply => "cdb_unexpected_epl_reply",
            Self::InvalidEplPageCount => "cdb_invalid_epl_page_count",
            Self::LplTooLong => "cdb_lpl_too_long",
            Self::Transport => "cdb_transport",
            Self::UnsupportedInRevision => "cdb_unsupported_in_revision",
            Self::UnsupportedRevision => "cdb_unsupported_revision",
            Self::RemovedInRevision => "cdb_removed_in_revision",
            Self::Refused => "cdb_refused",
            Self::StoppedBeforeTrigger => "cdb_stopped_before_trigger",
            Self::AmbiguousAfterTrigger => "cdb_ambiguous_after_trigger",
            Self::UnexpectedState => "cdb_unexpected_state",
        }
    }
}

impl fmt::Display for CdbErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
// Schema-derived request LPL and EPL framing bounds (`generated::cdb::mailbox`).
pub(crate) const MAX_REQUEST_LPL_LEN: usize = MAX_PAGE_LPL_LEN;
pub(crate) const FIRMWARE_START_FIXED_LPL_LEN: usize =
    cdb::firmware_download_start::CMD_VENDOR_DATA_OFFSET - mailbox::LPL_OFFSET as usize;
const EPL_REPLY_MIN: u8 = mailbox::EPL_REPLY_MIN;
pub(crate) const EPL_FIRST_PAGE: u8 = mailbox::EPL_FIRST_PAGE;
pub(crate) const EPL_PAGE_OFFSET: u8 = mailbox::EPL_PAGE_OFFSET;
pub(crate) const EPL_PAGE_LEN: usize = mailbox::EPL_PAGE_LEN;

pub(crate) fn epl_capacity(capability_byte: u8) -> usize {
    // schemas/cmis/fields/page-01h-advertising-part-09.yaml, CMIS 5.3
    // §8.4.11 Table 8-54 (p.178), Page 01h:163 bits 3:0. Codes 8–15
    // are unassigned; code 7 reaches the 2048-byte EPL limit.
    [0, 1, 2, 3, 4, 8, 12, 16]
        .get(usize::from(capability_byte & 0x0f))
        .copied()
        .unwrap_or(0)
        * EPL_PAGE_LEN
}

#[derive(Debug)]
#[non_exhaustive]
/// Why a typed CDB exchange failed.
pub enum CdbError {
    /// The mailbox was already busy before the command could be sent.
    Busy,
    /// The module completed with a status other than Success (0x01).
    Failed {
        /// The raw completion status byte.
        status: u8,
    },
    /// The poll budget expired before the command completed.
    Timeout,
    /// The reply checksum did not match the reply bytes.
    ChecksumMismatch,
    /// The reply was shorter than the command's minimum reply length.
    TruncatedReply {
        /// The command's minimum reply length.
        expected: usize,
        /// The reply length actually received.
        actual: usize,
    },
    /// A fixed-layout codec requires exactly this many reply bytes.
    InvalidReplyLength {
        /// The exact reply length the codec requires.
        expected: usize,
        /// The reply length actually received.
        actual: usize,
    },
    /// An EPL reply was received for a command that does not decode EPL.
    UnexpectedEplReply,
    /// The EPL page count does not match the size of the command's reply.
    InvalidEplPageCount {
        /// The number of pages needed for the command's reply payload.
        expected: usize,
        /// The number of pages declared by RPLLength.
        actual: usize,
    },
    /// The request's LPL payload exceeds the CDB LPL window.
    LplTooLong,
    /// The transport read or write failed; the original `ModuleError` is
    /// preserved as the error source instead of being flattened to text.
    Transport(ModuleError),
    /// The command is defined in the schema but was introduced in a CMIS
    /// revision newer than the module reports (`detected`). Raised by
    /// [`Cdb::send_checked`] / [`CdbOp::check_rev`] before any transport I/O,
    /// so no frame is written to a module that cannot service the command.
    UnsupportedInRev {
        /// The command that is not yet supported.
        op: CdbOp,
        /// The revision the command was introduced in.
        since: Rev,
        /// The revision the module reports.
        detected: Rev,
    },
    /// The supplied revision context is not one of the catalog CMIS
    /// revisions (3.0, 4.0, 5.0-5.4): a future revision the schema does not
    /// model (e.g. 5.5) or a foreign family. Every revision-qualified CDB
    /// entry point fails closed with this before any transport I/O — the
    /// per-op since/until windows only apply inside the catalog, so an
    /// open-ended "at least `since`" admission is never reachable.
    /// Sibling of `DpsmError::UnsupportedRevision` / `MsmError::UnsupportedRevision`.
    UnsupportedRevision {
        /// The revision (or family) the caller supplied.
        detected: Rev,
    },
    /// The command was removed in a CMIS revision newer than the last
    /// revision defining it (`until`); the module reports `detected` at or
    /// beyond the removal. Raised for CMD 0281h and CMD 0380h, both removed
    /// by CMIS 5.4.
    RemovedInRev {
        /// The command that was removed.
        op: CdbOp,
        /// The revision that removed it.
        until: Rev,
        /// The revision the module reports.
        detected: Rev,
    },
}

impl CdbError {
    /// Canonical machine-readable error code for this CDB error.
    pub const fn code(&self) -> CdbErrorCode {
        match self {
            Self::Busy => CdbErrorCode::Busy,
            Self::Failed { .. } => CdbErrorCode::CommandFailed,
            Self::Timeout => CdbErrorCode::Timeout,
            Self::ChecksumMismatch => CdbErrorCode::ChecksumMismatch,
            Self::TruncatedReply { .. } => CdbErrorCode::TruncatedReply,
            Self::InvalidReplyLength { .. } => CdbErrorCode::InvalidReplyLength,
            Self::UnexpectedEplReply => CdbErrorCode::UnexpectedEplReply,
            Self::InvalidEplPageCount { .. } => CdbErrorCode::InvalidEplPageCount,
            Self::LplTooLong => CdbErrorCode::LplTooLong,
            Self::Transport(_) => CdbErrorCode::Transport,
            Self::UnsupportedInRev { .. } => CdbErrorCode::UnsupportedInRevision,
            Self::UnsupportedRevision { .. } => CdbErrorCode::UnsupportedRevision,
            Self::RemovedInRev { .. } => CdbErrorCode::RemovedInRevision,
        }
    }

    /// Canonical schema [`CmisCdbStatus`] when this error carries a raw module
    /// completion status byte (`CdbError::Failed`).
    pub fn cdb_status(&self) -> Option<CmisCdbStatus> {
        match self {
            Self::Failed { status } => Some(CmisCdbStatus::from(*status)),
            _ => None,
        }
    }
}

impl fmt::Display for CdbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => write!(f, "CDB command is busy"),
            Self::Failed { status } => write!(f, "CDB command failed with status 0x{status:02x}"),
            Self::Timeout => write!(f, "CDB command timed out"),
            Self::ChecksumMismatch => write!(f, "CDB checksum mismatch"),
            Self::TruncatedReply { expected, actual } => write!(
                f,
                "CDB reply is truncated: expected at least {expected} LPL bytes, got {actual}"
            ),
            Self::InvalidReplyLength { expected, actual } => write!(
                f,
                "CDB reply length: expected exactly {expected} bytes, got {actual}"
            ),
            Self::UnexpectedEplReply => write!(f, "unexpected CDB EPL reply"),
            Self::InvalidEplPageCount { expected, actual } => write!(
                f,
                "CDB EPL reply: expected {expected} pages, got {actual}"
            ),
            Self::LplTooLong => write!(f, "CDB LPL payload is too long"),
            Self::Transport(err) => write!(f, "CDB transport error: {err}"),
            Self::UnsupportedInRev {
                op,
                since,
                detected,
            } => write!(
                f,
                "CDB command {} (0x{:04x}) requires CMIS {}.{} but module reports CMIS {}.{}",
                op.name(),
                op.opcode(),
                since.major,
                since.minor,
                detected.major,
                detected.minor
            ),
            Self::UnsupportedRevision { detected } => write!(
                f,
                "CDB revision context {detected:?} is not a catalog CMIS revision \
                 (3.0, 4.0, 5.0-5.4)"
            ),
            Self::RemovedInRev {
                op,
                until,
                detected,
            } => write!(
                f,
                "CDB command {} (0x{:04x}) was removed after CMIS {}.{} but module reports CMIS {}.{}",
                op.name(),
                op.opcode(),
                until.major,
                until.minor,
                detected.major,
                detected.minor
            ),
        }
    }
}

impl Error for CdbError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            _ => None,
        }
    }
}

impl From<ModuleError> for CdbError {
    fn from(err: ModuleError) -> Self {
        Self::Transport(err)
    }
}

impl CdbOp {
    /// Check whether this command is defined in the `detected` revision.
    /// Returns [`CdbError::UnsupportedRevision`] when `detected` is not a
    /// catalog CMIS revision (3.0, 4.0, 5.0-5.4 — `Rev::known_for`, the
    /// family's known-revision domain, which `Rev::from_major_byte_cmis`
    /// maps onto exactly), [`CdbError::UnsupportedInRev`] when the module
    /// predates the command's introduction, and
    /// [`CdbError::RemovedInRev`] when it reports a revision past the
    /// command's removal. The catalog gate is a runtime check — never a
    /// debug-only assertion — because [`Rev`] orders lexicographically by
    /// `(family, major, minor)`: a foreign-family or future revision sorts
    /// past every CMIS `available_since` and would otherwise ride the
    /// open-ended "at least `since`" admission straight to the wire.
    pub fn check_rev(self, detected: Rev) -> Result<(), CdbError> {
        validate_catalog_cmis_rev(detected)?;
        let since = self.available_since();
        if detected < since {
            Err(CdbError::UnsupportedInRev {
                op: self,
                since,
                detected,
            })
        } else if let Some(until) = self.available_until() {
            if detected > until {
                return Err(CdbError::RemovedInRev {
                    op: self,
                    until,
                    detected,
                });
            }
            Ok(())
        } else {
            Ok(())
        }
    }
}

/// The CDB gate for a revision context: CMIS-family and a member of the
/// canonical known-revision matrix (`Rev::CMIS_CAPABILITIES`), or
/// [`CdbError::UnsupportedRevision`]. Shared by [`CdbOp::check_rev`] and
/// [`Cdb::send_checked`] so a non-catalog context can never reach a frame write.
fn validate_catalog_cmis_rev(detected: Rev) -> Result<(), CdbError> {
    if detected.is_known_cmis() {
        Ok(())
    } else {
        Err(CdbError::UnsupportedRevision { detected })
    }
}

/// The typed codec of one CDB command: its request and response types,
/// opcode and reply contract.
pub trait CdbCommand {
    /// The request type the command encodes from.
    type Request;
    /// The response type the command decodes into.
    type Response;

    /// The command's CDB opcode.
    const CMD_ID: u16;

    /// Minimum REPLY payload length in bytes (counted from Page 9Fh byte 136)
    /// that a well-formed module must return for this command. A shorter reply
    /// is rejected with [`CdbError::TruncatedReply`] instead of being
    /// zero-padded into the decoded response. Commands with no fixed reply
    /// layout keep the default of 0.
    const MIN_REPLY_LPL_LEN: usize = 0;

    /// Validate the request before encoding or accessing the mailbox.
    fn validate_request(_req: &Self::Request) -> Result<(), CdbError> {
        Ok(())
    }

    /// Encode the request into its LPL payload bytes. Call
    /// [`Self::validate_request`] first when using the codec directly.
    fn encode_lpl(req: &Self::Request) -> Vec<u8>;
    /// Decode a reply from its completion status and LPL bytes.
    fn decode_reply(status: u8, lpl: &[u8]) -> Result<Self::Response, CdbError>;

    /// Number of EPL bytes used by the reply. Override when the command
    /// defines a payload shorter than the declared pages (e.g. PM records).
    fn epl_reply_payload_len(_req: &Self::Request, page_count: usize) -> usize {
        page_count * EPL_PAGE_LEN
    }

    /// Decode the verified EPL payload, without any unused page padding.
    fn decode_epl_reply(_status: u8, _epl: &[u8]) -> Result<Self::Response, CdbError> {
        Err(CdbError::UnexpectedEplReply)
    }
}

enum ReplyPayload {
    Lpl(Vec<u8>),
    Epl(Vec<u8>),
}

enum ExchangePhase {
    Idle,
    Stage,
    Trigger,
    Poll,
    Header,
    Lpl {
        len: u8,
        checksum: u8,
    },
    Epl {
        used: usize,
        checksum: u8,
        bytes: Vec<u8>,
    },
}

/// One typed CDB mailbox exchange. `R` holds the codec's request (by value
/// or by reference), including any request facts needed for EPL reply sizing.
/// This is a protocol mechanism, not the managed CDB admission/audit plan.
/// The owner must qualify the backend's framing and completion semantics,
/// enforce mailbox exclusion, schedule polls, and fence ambiguous failures.
pub struct CdbPlan<C, R> {
    request: R,
    codec: PhantomData<fn() -> C>,
    exchange: Exchange,
}

impl<C: CdbCommand, R: Borrow<C::Request>> CdbPlan<C, R> {
    pub(crate) fn prepare(request: R, max_polls: u32) -> Result<Self, CdbError> {
        C::validate_request(request.borrow())?;
        let lpl = C::encode_lpl(request.borrow());
        Ok(Self {
            exchange: Exchange::new(C::CMD_ID, &lpl, max_polls)?,
            request,
            codec: PhantomData,
        })
    }

    /// The exact next mailbox transfer. The parameters must be staged before
    /// the CMDID trigger; the plan never offers both writes at once.
    pub fn action(&self) -> TransferStep<'_> {
        self.exchange.action()
    }

    /// Consume the result of the offered transfer. The response is decoded
    /// only after successful status and reply framing/checksum validation.
    pub fn step(
        self,
        result: Result<TransferResult<'_>, ModuleError>,
    ) -> Result<Walk<Self, C::Response>, CdbError> {
        match self.exchange_step(result)? {
            Walk::Next(plan) => Ok(Walk::Next(plan)),
            Walk::Complete(ReplyPayload::Lpl(lpl)) => {
                C::decode_reply(CmisCdbStatus::Success.repr(), &lpl).map(Walk::Complete)
            }
            Walk::Complete(ReplyPayload::Epl(epl)) => {
                C::decode_epl_reply(CmisCdbStatus::Success.repr(), &epl).map(Walk::Complete)
            }
        }
    }

    fn exchange_step(
        self,
        result: Result<TransferResult<'_>, ModuleError>,
    ) -> Result<Walk<Self, ReplyPayload>, CdbError> {
        let request = self.request;
        let walk = self.exchange.step(result, C::MIN_REPLY_LPL_LEN, |pages| {
            C::epl_reply_payload_len(request.borrow(), pages)
        })?;
        Ok(match walk {
            Walk::Next(exchange) => Walk::Next(Self {
                request,
                codec: PhantomData,
                exchange,
            }),
            Walk::Complete(reply) => Walk::Complete(reply),
        })
    }
}

/// One CDB mailbox exchange for an opcode given at run time, completing with the
/// verified reply bytes. The framing, status and checksum rules are those of
/// [`CdbPlan`], and so are the owner's duties. A reply in extended payload pages
/// is returned with its page padding.
pub struct CdbRawPlan(Exchange);

impl CdbRawPlan {
    /// Plan the exchange. An opcode the CMIS catalog knows is refused when
    /// `detected` does not define it; an opcode it does not know, such as a
    /// vendor command, is planned as given.
    pub fn new(opcode: u16, lpl: &[u8], detected: Rev, max_polls: u32) -> Result<Self, CdbError> {
        validate_catalog_cmis_rev(detected)?;
        if let Some(op) = CdbOp::from_opcode(opcode) {
            op.check_rev(detected)?;
        }
        Exchange::new(opcode, lpl, max_polls).map(Self)
    }

    /// The exact next mailbox transfer, as [`CdbPlan::action`].
    pub fn action(&self) -> TransferStep<'_> {
        self.0.action()
    }

    /// Consume the result of the offered transfer.
    pub fn step(
        self,
        result: Result<TransferResult<'_>, ModuleError>,
    ) -> Result<Walk<Self, Vec<u8>>, CdbError> {
        Ok(
            match self.0.step(result, 0, |pages| pages * EPL_PAGE_LEN)? {
                Walk::Next(exchange) => Walk::Next(Self(exchange)),
                Walk::Complete(ReplyPayload::Lpl(bytes) | ReplyPayload::Epl(bytes)) => {
                    Walk::Complete(bytes)
                }
            },
        )
    }
}

/// The framing both plans share.
struct Exchange {
    cmd: [u8; 2],
    staged: Vec<u8>,
    phase: ExchangePhase,
    remaining: u32,
}

impl Exchange {
    fn new(opcode: u16, lpl: &[u8], max_polls: u32) -> Result<Self, CdbError> {
        if lpl.len() > MAX_REQUEST_LPL_LEN {
            return Err(CdbError::LplTooLong);
        }
        let mut staged = Vec::with_capacity(6 + lpl.len());
        staged.extend_from_slice(&request_parameters(opcode, lpl, 0));
        staged.extend_from_slice(&[0, 0]);
        staged.extend_from_slice(lpl);
        Ok(Self {
            cmd: opcode.to_be_bytes(),
            staged,
            phase: ExchangePhase::Idle,
            remaining: max_polls,
        })
    }

    fn action(&self) -> TransferStep<'_> {
        let status = || range(LOWER_PAGE, 0, CDB_STATUS_OFFSET, 1);
        match &self.phase {
            ExchangePhase::Idle => TransferStep::Read(status()),
            ExchangePhase::Stage => {
                TransferStep::write(CDB_PAGE, CDB_BANK, CDB_CMD_OFFSET + 2, &self.staged)
            }
            ExchangePhase::Trigger => {
                TransferStep::write(CDB_PAGE, CDB_BANK, CDB_CMD_OFFSET, &self.cmd)
            }
            ExchangePhase::Poll => TransferStep::Poll {
                range: status(),
                remaining: self.remaining,
            },
            ExchangePhase::Header => {
                TransferStep::Read(range(CDB_PAGE, CDB_BANK, CDB_REPLY_HEADER_OFFSET, 2))
            }
            ExchangePhase::Lpl { len, .. } => {
                TransferStep::Read(range(CDB_PAGE, CDB_BANK, CDB_LPL_OFFSET, u16::from(*len)))
            }
            ExchangePhase::Epl { bytes, .. } => TransferStep::Read(range(
                EPL_FIRST_PAGE + (bytes.len() / EPL_PAGE_LEN) as u8,
                CDB_BANK,
                EPL_PAGE_OFFSET,
                EPL_PAGE_LEN as u16,
            )),
        }
    }

    fn step(
        mut self,
        result: Result<TransferResult<'_>, ModuleError>,
        min_reply: usize,
        epl_payload_len: impl Fn(usize) -> usize,
    ) -> Result<Walk<Self, ReplyPayload>, CdbError> {
        let received = self.action().accept(result)?;
        self.phase = match self.phase {
            ExchangePhase::Idle => {
                if is_cdb_busy(received[0]) {
                    return Err(CdbError::Busy);
                }
                ExchangePhase::Stage
            }
            ExchangePhase::Stage => ExchangePhase::Trigger,
            ExchangePhase::Trigger => ExchangePhase::Poll,
            ExchangePhase::Poll => match classify_cdb_status(received[0]) {
                CdbStatusClass::Busy { .. } => {
                    self.remaining = self.remaining.saturating_sub(1);
                    ExchangePhase::Poll
                }
                CdbStatusClass::Success => ExchangePhase::Header,
                CdbStatusClass::Failed { raw, .. } | CdbStatusClass::OtherCompleted { raw, .. } => {
                    return Err(CdbError::Failed { status: raw });
                }
            },
            ExchangePhase::Header => {
                let len = received[0];
                let checksum = received[1];
                if len >= EPL_REPLY_MIN {
                    let actual = usize::from(len - EPL_REPLY_MIN + 1);
                    let used = epl_payload_len(actual);
                    let expected = used.div_ceil(EPL_PAGE_LEN);
                    if expected != actual {
                        return Err(CdbError::InvalidEplPageCount { expected, actual });
                    }
                    ExchangePhase::Epl {
                        used,
                        checksum,
                        bytes: Vec::with_capacity(actual * EPL_PAGE_LEN),
                    }
                } else {
                    check_reply_length(usize::from(len), min_reply)?;
                    if len == 0 {
                        validate_reply_checksum(&[], checksum)?;
                        return Ok(Walk::Complete(ReplyPayload::Lpl(Vec::new())));
                    }
                    ExchangePhase::Lpl { len, checksum }
                }
            }
            ExchangePhase::Lpl { checksum, .. } => {
                validate_reply_checksum(received, checksum)?;
                return Ok(Walk::Complete(ReplyPayload::Lpl(received.to_vec())));
            }
            ExchangePhase::Epl {
                used,
                checksum,
                mut bytes,
            } => {
                bytes.extend_from_slice(received);
                if bytes.len() >= used {
                    // Table 8-179 covers used bytes, not padding on the last page.
                    bytes.truncate(used);
                    validate_reply_checksum(&bytes, checksum)?;
                    return Ok(Walk::Complete(ReplyPayload::Epl(bytes)));
                }
                ExchangePhase::Epl {
                    used,
                    checksum,
                    bytes,
                }
            }
        };
        if matches!(self.phase, ExchangePhase::Poll) && self.remaining == 0 {
            return Err(CdbError::Timeout);
        }
        Ok(Walk::Next(self))
    }
}

/// The CDB framing helper: send typed commands over any CMIS transport.
pub struct Cdb;

impl Cdb {
    /// Send a typed CDB command and return the decoded response.
    /// Rejects an already-busy mailbox before writing. The caller must
    /// serialize mailbox access and is responsible for timing; this helper
    /// polls up to `max_polls` times after the write, with no sleep.
    pub fn send<C, T>(
        transport: &mut T,
        request: &C::Request,
        max_polls: u32,
    ) -> Result<C::Response, CdbError>
    where
        C: CdbCommand,
        T: CmisTransport,
    {
        let plan = CdbPlan::<C, _>::prepare(request, max_polls)?;
        drive(transport, plan, CdbPlan::action, CdbPlan::step)
    }

    /// Plan a typed, bounded exchange using the revision checks of
    /// [`Self::send_checked`]. The codec does not authorize the opcode or
    /// establish backend qualification for production managed CDB.
    pub fn plan_checked<C, R>(
        request: R,
        detected: Rev,
        max_polls: u32,
    ) -> Result<CdbPlan<C, R>, CdbError>
    where
        C: CdbCommand,
        R: Borrow<C::Request>,
    {
        validate_catalog_cmis_rev(detected)?;
        if let Some(op) = CdbOp::from_opcode(C::CMD_ID) {
            op.check_rev(detected)?;
        }
        CdbPlan::prepare(request, max_polls)
    }

    /// Like [`send`](Self::send) but first verifies the command is defined in
    /// `detected` — the module's frozen [`Rev`]. `detected` must be a
    /// catalog CMIS revision: a non-catalog context (a future revision such
    /// as 5.5, an unadmitted intermediate such as 3.1/4.1, or a foreign
    /// family) is refused with [`CdbError::UnsupportedRevision`] before any
    /// transport I/O, for mapped and unmapped opcodes alike — the gate
    /// cannot place an unmapped opcode on the revision timeline, but it
    /// still refuses to write to a module whose revision it does not model.
    /// For a catalog revision, opcodes with no known [`CdbOp`] mapping are
    /// sent unchecked, and mapped opcodes return
    /// [`CdbError::UnsupportedInRev`] / [`CdbError::RemovedInRev`] without
    /// touching the transport when the module predates or postdates the
    /// command's revision window. See [`CdbOp::check_rev`] for the gate.
    pub fn send_checked<C, T>(
        transport: &mut T,
        request: &C::Request,
        detected: Rev,
        max_polls: u32,
    ) -> Result<C::Response, CdbError>
    where
        C: CdbCommand,
        T: CmisTransport,
    {
        let plan = Self::plan_checked::<C, _>(request, detected, max_polls)?;
        drive(transport, plan, CdbPlan::action, CdbPlan::step)
    }
}

/// Pure common reply framing checks; callers still own status/correlation.
pub(crate) fn validate_reply_length<C: CdbCommand>(len: usize) -> Result<(), CdbError> {
    check_reply_length(len, C::MIN_REPLY_LPL_LEN)
}
fn check_reply_length(len: usize, expected: usize) -> Result<(), CdbError> {
    if len > MAX_PAGE_LPL_LEN {
        return Err(CdbError::LplTooLong);
    }
    if len < expected {
        return Err(CdbError::TruncatedReply {
            expected,
            actual: len,
        });
    }
    Ok(())
}
pub(crate) fn validate_reply_checksum(payload: &[u8], checksum: u8) -> Result<(), CdbError> {
    if !cdb_verify_reply_checksum(payload, checksum) {
        return Err(CdbError::ChecksumMismatch);
    }
    Ok(())
}

/// Verify a CMIS CDB reply checksum per Table 8-179: `RPLChkCode` must be `0`
/// when `payload` is empty, and the one's-complement sum of `payload` bytes
/// otherwise.
pub fn cdb_verify_reply_checksum(payload: &[u8], checksum: u8) -> bool {
    if payload.is_empty() {
        checksum == 0
    } else {
        cdb_chkcode(&[], payload) == checksum
    }
}

/// Build the 4-byte CMIS CDB request parameter header (`EPLLength`,
/// `LPLLength`, `CdbChkCode`) for Page 9Fh bytes 130..=133 (CMIS 5.3 §8.23,
/// Table 8-178). `CdbChkCode` covers `CMDID`, `EPLLength`, `LPLLength`, and
/// the request LPL, excluding bytes 9Fh:133–135.
///
/// # Panics
/// Panics if `lpl` does not fit the one-byte LPLLength wire field.
pub fn cdb_request_parameters(opcode: u16, lpl: &[u8], epl_len: u16) -> [u8; 4] {
    let [hi, lo] = opcode.to_be_bytes();
    let [epl_hi, epl_lo] = epl_len.to_be_bytes();
    let len = u8::try_from(lpl.len()).expect("LPL exceeds the one-byte request length field");
    [
        epl_hi,
        epl_lo,
        len,
        cdb_chkcode(&[hi, lo, epl_hi, epl_lo, len], lpl),
    ]
}

pub(crate) fn request_parameters(opcode: u16, lpl: &[u8], epl_len: u16) -> [u8; 4] {
    cdb_request_parameters(opcode, lpl, epl_len)
}

/// One's-complement CMIS CDB checksum (Tables 8-178 & 8-179) over `header`
/// followed by `payload`.
pub fn cdb_chkcode(header: &[u8], payload: &[u8]) -> u8 {
    !header
        .iter()
        .chain(payload)
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte))
}

macro_rules! empty_request {
    ($request:ident) => {
        /// Empty request: the command carries no LPL payload.
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
        pub struct $request;
    };
}

macro_rules! empty_response {
    ($response:ident) => {
        /// Empty response: the command returns no LPL payload.
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
        pub struct $response;
    };
}

macro_rules! impl_generated_cdb_command {
    ($cmd:ident, $req:ident, $resp:ident, $module:ident) => {
        impl CdbCommand for $cmd {
            type Request = $req;
            type Response = $resp;
            const CMD_ID: u16 = cdb::$module::CMD_ID;
            const MIN_REPLY_LPL_LEN: usize = cdb::$module::MIN_REPLY_LPL_LEN;

            fn validate_request(req: &Self::Request) -> Result<(), CdbError> {
                req.validate_lpl().map_err(|_| CdbError::LplTooLong)
            }

            fn encode_lpl(req: &Self::Request) -> Vec<u8> {
                req.encode_lpl()
            }

            fn decode_reply(_status: u8, lpl: &[u8]) -> Result<Self::Response, CdbError> {
                Ok(Self::Response::decode_lpl(lpl))
            }
        }
    };
}

/// CDB 0004h (Abort Processing) codec identity.
/// This codec does not bypass the busy preflight in [`Cdb::send`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CmisCdbAbortProcessing;
empty_request!(CmisCdbAbortProcessingRequest);
empty_response!(CmisCdbAbortProcessingResponse);

impl CdbCommand for CmisCdbAbortProcessing {
    type Request = CmisCdbAbortProcessingRequest;
    type Response = CmisCdbAbortProcessingResponse;
    const CMD_ID: u16 = 0x0004;

    fn encode_lpl(_req: &Self::Request) -> Vec<u8> {
        Vec::new()
    }

    fn decode_reply(_status: u8, _lpl: &[u8]) -> Result<Self::Response, CdbError> {
        Ok(CmisCdbAbortProcessingResponse)
    }
}

/// CDB 0102h (Abort Firmware Download) codec identity.
/// Use only when the module advertises the firmware abort capability.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CmisCdbFirmwareDownloadAbort;
empty_request!(CmisCdbFirmwareDownloadAbortRequest);
empty_response!(CmisCdbFirmwareDownloadAbortResponse);

impl CdbCommand for CmisCdbFirmwareDownloadAbort {
    type Request = CmisCdbFirmwareDownloadAbortRequest;
    type Response = CmisCdbFirmwareDownloadAbortResponse;
    const CMD_ID: u16 = 0x0102;

    fn encode_lpl(_req: &Self::Request) -> Vec<u8> {
        Vec::new()
    }

    fn decode_reply(_status: u8, _lpl: &[u8]) -> Result<Self::Response, CdbError> {
        Ok(CmisCdbFirmwareDownloadAbortResponse)
    }
}

/// Exact Page 9Fh bytes 136..=153, including reserved/unknown values.
/// Supplied bytes alone are not evidence of correlated command completion.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CmisCdbFirmwareManagementFeaturesResponse {
    /// The 18 reply bytes (Page 9Fh 136..=153), verbatim.
    pub bytes: [u8; cdb::firmware_management_features::MIN_REPLY_LPL_LEN],
}

impl CdbCommand for CmisCdbFirmwareManagementFeatures {
    type Request = CmisCdbFirmwareManagementFeaturesRequest;
    type Response = CmisCdbFirmwareManagementFeaturesResponse;
    const CMD_ID: u16 = cdb::firmware_management_features::CMD_ID;
    const MIN_REPLY_LPL_LEN: usize = cdb::firmware_management_features::MIN_REPLY_LPL_LEN;

    fn encode_lpl(req: &Self::Request) -> Vec<u8> {
        req.encode_lpl()
    }

    fn decode_reply(_status: u8, lpl: &[u8]) -> Result<Self::Response, CdbError> {
        let bytes = lpl.try_into().map_err(|_| CdbError::InvalidReplyLength {
            expected: Self::MIN_REPLY_LPL_LEN,
            actual: lpl.len(),
        })?;
        Ok(CmisCdbFirmwareManagementFeaturesResponse { bytes })
    }
}

impl_generated_cdb_command!(
    CmisCdbModuleFeatures,
    CmisCdbModuleFeaturesRequest,
    CmisCdbModuleFeaturesResponse,
    module_features
);
impl_generated_cdb_command!(
    CmisCdbGetFirmwareInfo,
    CmisCdbGetFirmwareInfoRequest,
    CmisCdbGetFirmwareInfoResponse,
    get_firmware_info
);
impl_generated_cdb_command!(
    CmisCdbFirmwareDownloadStart,
    CmisCdbFirmwareDownloadStartRequest,
    CmisCdbFirmwareDownloadStartResponse,
    firmware_download_start
);
impl_generated_cdb_command!(
    CmisCdbFirmwareWriteBlockLpl,
    CmisCdbFirmwareWriteBlockLplRequest,
    CmisCdbFirmwareWriteBlockLplResponse,
    firmware_write_block_lpl
);
impl_generated_cdb_command!(
    CmisCdbFirmwareDownloadComplete,
    CmisCdbFirmwareDownloadCompleteRequest,
    CmisCdbFirmwareDownloadCompleteResponse,
    firmware_download_complete
);
impl_generated_cdb_command!(
    CmisCdbRunFirmwareLoad,
    CmisCdbRunFirmwareLoadRequest,
    CmisCdbRunFirmwareLoadResponse,
    run_firmware_load
);
impl_generated_cdb_command!(
    CmisCdbPmModuleLpl,
    CmisCdbPmModuleLplRequest,
    CmisCdbPmModuleLplResponse,
    pm_module_lpl
);

impl CdbCommand for CmisCdbPmModuleEpl {
    type Request = CmisCdbPmModuleEplRequest;
    type Response = CmisCdbPmModuleEplResponse;
    const CMD_ID: u16 = cdb::pm_module_epl::CMD_ID;
    const MIN_REPLY_LPL_LEN: usize = cdb::pm_module_epl::MIN_REPLY_LPL_LEN;

    fn encode_lpl(req: &Self::Request) -> Vec<u8> {
        req.encode_lpl()
    }

    fn decode_reply(_status: u8, lpl: &[u8]) -> Result<Self::Response, CdbError> {
        Ok(Self::Response::decode_lpl(lpl))
    }

    fn epl_reply_payload_len(req: &Self::Request, _page_count: usize) -> usize {
        // Table 9-34: one 6- or 8-byte record for each selected observable;
        // only bits 0 through 4 are defined.
        let observables = req.observables.first().copied().unwrap_or(0) & 0x1F;
        let record_len = usize::from(if req.record_type {
            cdb::pm_module_epl::REPLY_EPL_RECORD_LENGTHS[1]
        } else {
            cdb::pm_module_epl::REPLY_EPL_RECORD_LENGTHS[0]
        });
        observables.count_ones() as usize * record_len
    }

    fn decode_epl_reply(_status: u8, _epl: &[u8]) -> Result<Self::Response, CdbError> {
        // Preserve the existing unit response. Use read_records for the bytes.
        Ok(CmisCdbPmModuleEplResponse)
    }
}

impl CmisCdbPmModuleEpl {
    /// Read the raw PM records in observable order, excluding EPL page padding.
    /// Uses the same status and checksum checks as [`Cdb::send`].
    pub fn read_records<T: CmisTransport>(
        transport: &mut T,
        request: &CmisCdbPmModuleEplRequest,
        max_polls: u32,
    ) -> Result<Vec<u8>, CdbError> {
        let plan = CdbPlan::<Self, _>::prepare(request, max_polls)?;
        match drive(transport, plan, CdbPlan::action, CdbPlan::exchange_step)? {
            ReplyPayload::Epl(epl) => Ok(epl),
            ReplyPayload::Lpl(lpl) if !lpl.is_empty() => Err(CdbError::InvalidReplyLength {
                expected: 0,
                actual: lpl.len(),
            }),
            ReplyPayload::Lpl(lpl) => {
                let expected = Self::epl_reply_payload_len(request, 0).div_ceil(EPL_PAGE_LEN);
                if expected == 0 {
                    Ok(lpl)
                } else {
                    Err(CdbError::InvalidEplPageCount {
                        expected,
                        actual: 0,
                    })
                }
            }
        }
    }
}

impl_generated_cdb_command!(
    CmisCdbRmonStatistics,
    CmisCdbRmonStatisticsRequest,
    CmisCdbRmonStatisticsResponse,
    rmon_statistics
);
impl_generated_cdb_command!(
    CmisCdbFecSymbolErrorHistogramControl,
    CmisCdbFecSymbolErrorHistogramControlRequest,
    CmisCdbFecSymbolErrorHistogramControlResponse,
    fec_symbol_error_histogram_control
);
impl_generated_cdb_command!(
    CmisCdbDataMonitoringControls,
    CmisCdbDataMonitoringControlsRequest,
    CmisCdbDataMonitoringControlsResponse,
    data_monitoring_controls
);
impl_generated_cdb_command!(
    CmisCdbTemperatureHistogram,
    CmisCdbTemperatureHistogramRequest,
    CmisCdbTemperatureHistogramResponse,
    temperature_histogram
);
impl_generated_cdb_command!(
    CmisCdbLoopbacks,
    CmisCdbLoopbacksRequest,
    CmisCdbLoopbacksResponse,
    loopbacks
);
impl_generated_cdb_command!(
    CmisCdbDeviceIdCertificateLpl,
    CmisCdbDeviceIdCertificateLplRequest,
    CmisCdbDeviceIdCertificateLplResponse,
    device_id_certificate_lpl
);
impl_generated_cdb_command!(
    CmisCdbSetDigestToSignLpl,
    CmisCdbSetDigestToSignLplRequest,
    CmisCdbSetDigestToSignLplResponse,
    set_digest_to_sign_lpl
);
impl_generated_cdb_command!(
    CmisCdbGetDigestSignatureLpl,
    CmisCdbGetDigestSignatureLplRequest,
    CmisCdbGetDigestSignatureLplResponse,
    get_digest_signature_lpl
);

#[cfg(test)]
#[path = "cdb_tests.rs"]
mod tests;
