//! Externally executed CMIS 5.3 firmware download, activation and commit.

use super::{pure, ErrorKind, Standard, StepAction, StepFailure, StepOutcome, Xcvr, XcvrError};
use openxcvr_cmis::{
    adapter::cdb::{
        cdb_request_parameters, cdb_verify_reply_checksum, classify_cdb_status, is_cdb_busy,
        CdbCommand, CdbErrorCode, CdbStatusClass, CmisCdbFirmwareDownloadComplete,
        CmisCdbFirmwareDownloadCompleteRequest, CmisCdbFirmwareDownloadStart,
        CmisCdbFirmwareDownloadStartRequest, CmisCdbFirmwareManagementFeatures,
        CmisCdbFirmwareManagementFeaturesRequest, CmisCdbFirmwareWriteBlockLpl,
        CmisCdbFirmwareWriteBlockLplRequest, CmisCdbGetFirmwareInfo, CmisCdbGetFirmwareInfoRequest,
    },
    firmware_info::{AdministrativeStatus, FirmwareInfo, OperationalStatus, ValidityStatus},
    firmware_management_features::{FirmwareManagementFeatures, Mechanism},
    generated::CmisCdbStatus,
};
use openxcvr_core::{transport::I2C_ADDR_MODULE, types::management::Range, Family, Rev};
use std::time::Duration;

const RUN: u16 = 0x0109; // CMIS 5.3 Table 9-28
const COMMIT: u16 = 0x010a; // CMIS 5.3 Table 9-29
const CDB_PAGE: u8 = 0x9f;
const LOCAL_PAYLOAD: u8 = 136;
const BLOCK_SIZE: usize = 120 - 4; // Table 9-21: the block address is four bytes.
const TRANSFER: usize = 8; // Base CDB transfer size, independent of logical payload size.

// Table 8-179 permits the host to set the reply header to detect stale
// replies. 0xff is not a valid local reply length.
const REPLY_SENTINEL: [u8; 2] = [0xff; 2];
const CAPTURE: Duration = Duration::from_millis(80); // Table 10-4, tCDBC.
const GENERIC_BUDGET: Duration = Duration::from_millis(4960); // Conservative tCDBF ceiling.
const MGMT_INIT_MS: u16 = 2000; // Table 10-1, tMgmtInit after reset release.
const RUN_DELAY_MS: u16 = 2 * MGMT_INIT_MS; // Leave time to observe completion before reset.
const MIN_POLL_WAIT: Duration = Duration::from_millis(1);

const fn range(page: u8, offset: u8, len: u16) -> Range {
    Range {
        address: I2C_ADDR_MODULE,
        page,
        bank: 0,
        offset,
        len,
    }
}

const REVISION: Range = range(0, 1, 1);
const FLAT_MEMORY: Range = range(0, 2, 1);
const ADVERTISEMENT: Range = range(1, 163, 1);
const STATUS: Range = range(0, 37, 1);
const REPLY_HEADER: Range = range(CDB_PAGE, 134, 2);
const MAX_REPLY: Range = range(CDB_PAGE, LOCAL_PAYLOAD, 110);

/// Why the CMIS firmware protocol stopped. A failure does not imply that the
/// module is unchanged; the caller owns recovery and must not replay writes blindly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FirmwareFailure {
    /// The module is flat-memory or does not advertise background CDB.
    #[error("The module does not advertise paged, background CDB.")]
    UnsupportedCdb,
    /// The module did not advertise local-payload download.
    #[error("The module does not advertise LPL firmware download.")]
    UnsupportedFirmware,
    /// The module's vendor-header size is incompatible with the image or Start command.
    #[error("The required vendor header does not fit the firmware image or the Start command.")]
    InvalidImageHeader,
    /// The CDB slot was busy before a command could be started.
    #[error("CDB instance 1 is already busy.")]
    MailboxBusy,
    /// The status remained busy through its command budget.
    #[error("CDB command 0x{opcode:04x} exceeded the completion wait budget.")]
    Timeout {
        /// Command ID.
        opcode: u16,
    },
    /// The module reported an unsuccessful CDB command.
    #[error("CDB command 0x{opcode:04x} failed with status 0x{status:02x}.")]
    CommandRejected {
        /// Command ID.
        opcode: u16,
        /// Raw status byte.
        status: u8,
    },
    /// CDB status, reply framing or checksum did not prove successful completion.
    #[error("CDB command 0x{opcode:04x} returned an invalid or stale reply.")]
    InvalidReply {
        /// Command ID.
        opcode: u16,
    },
    /// The before/after evidence did not support download, activation or commit.
    #[error("Firmware state did not confirm the requirements of CDB command 0x{opcode:04x}.")]
    UnexpectedFirmwareState {
        /// Opcode of the operation being checked.
        opcode: u16,
    },
}

impl FirmwareFailure {
    /// Canonical machine-readable CDB error code for this failure.
    pub const fn error_code(self) -> CdbErrorCode {
        match self {
            Self::UnsupportedCdb | Self::UnsupportedFirmware | Self::InvalidImageHeader => {
                CdbErrorCode::Refused
            }
            Self::MailboxBusy => CdbErrorCode::Busy,
            Self::Timeout { .. } => CdbErrorCode::Timeout,
            Self::CommandRejected { .. } => CdbErrorCode::CommandFailed,
            Self::InvalidReply { .. } => CdbErrorCode::InvalidReply,
            Self::UnexpectedFirmwareState { .. } => CdbErrorCode::UnexpectedState,
        }
    }

    /// Canonical schema [`CmisCdbStatus`] when this failure carries a module
    /// rejection status byte (`FirmwareFailure::CommandRejected`).
    pub fn cdb_status(self) -> Option<CmisCdbStatus> {
        match self {
            Self::CommandRejected { status, .. } => Some(CmisCdbStatus::from(status)),
            _ => None,
        }
    }
}

/// Successful download, activation and readback of the running, committed bank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirmwareUpdateOutcome {
    /// Standard used for the operation.
    pub standard: Standard,
    /// Size of the downloaded image including its vendor header.
    pub image_bytes: u32,
}

/// A single externally driven update. Holds neither transport nor clock.
///
/// The caller must keep exclusive custody of CDB instance 1 and the same
/// module across all actions, including reboot. Use only a suitable vendor
/// image. Activation can interrupt traffic. Before performing a Commit (010Ah)
/// the caller must independently accept the new firmware's operation; bank
/// readback proves neither firmware authenticity nor operational health.
pub struct FirmwareUpdateStepper {
    standard: Standard,
    image: Box<[u8]>,
    phase: Phase,
    action: StepAction<FirmwareUpdateOutcome, FirmwareFailure>,
    command: Command,
    staged: Vec<u8>,
    reply: Vec<u8>,
    reply_checksum: u8,
    elapsed: Duration,
    features: Option<FirmwareManagementFeatures>,
    image_offset: usize,
    target: Option<Bank>,
}

#[derive(Clone, Copy)]
enum Phase {
    Revision,
    Layout,
    Advertisement,
    Idle,
    Stage(usize),
    Trigger,
    PollWait { min: Duration, max: Duration },
    Status,
    Header,
    Body,
    Reboot,
}

#[derive(Clone, Copy)]
enum Command {
    Features,
    Before,
    Start,
    Block,
    Complete,
    Run,
    VerifyRun,
    Commit,
    VerifyCommit,
}

impl Command {
    fn opcode(self) -> u16 {
        match self {
            Self::Features => CmisCdbFirmwareManagementFeatures::CMD_ID,
            Self::Before | Self::VerifyRun | Self::VerifyCommit => CmisCdbGetFirmwareInfo::CMD_ID,
            Self::Start => CmisCdbFirmwareDownloadStart::CMD_ID,
            Self::Block => CmisCdbFirmwareWriteBlockLpl::CMD_ID,
            Self::Complete => CmisCdbFirmwareDownloadComplete::CMD_ID,
            Self::Run => RUN,
            Self::Commit => COMMIT,
        }
    }

    fn reply_len(self) -> usize {
        // Tables 9-9 and 9-19 give exact lengths: 18 and 110, respectively.
        match self {
            Self::Features => CmisCdbFirmwareManagementFeatures::MIN_REPLY_LPL_LEN,
            Self::Before | Self::VerifyRun | Self::VerifyCommit => {
                CmisCdbGetFirmwareInfo::MIN_REPLY_LPL_LEN
            }
            _ => 0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Bank {
    A,
    B,
}

/// Plan an update from a detected standard and a vendor-supplied binary image.
/// Only exactly reported CMIS 5.3 is admitted. The plan checks paged background
/// CDB, LPL and firmware bank state through caller-supplied reads before download.
/// It never accesses hardware or retries an unsuccessful exchange.
pub fn plan_firmware_update(
    standard: Standard,
    image: &[u8],
) -> Result<FirmwareUpdateStepper, XcvrError> {
    let error = |kind, message| XcvrError::new(kind, Some("firmware".into()), message);
    if standard.family != Family::Cmis
        || standard.reported_revision != 0x53
        || standard.decoded_revision != Rev::CMIS_5_3
        || standard.assumed
    {
        return Err(error(
            ErrorKind::Unsupported,
            "Firmware update requires exactly reported CMIS 5.3.",
        ));
    }
    if image.is_empty() || u32::try_from(image.len()).is_err() {
        return Err(error(
            ErrorKind::InvalidRequest,
            "Firmware image size must be nonzero and fit the CDB U32 ImageSize field.",
        ));
    }
    // Prove the entire read footprint before offering any action. In particular
    // the completion flag at lower byte 8 is clear-on-read and is never used.
    pure::check_passive_with_hint(
        standard,
        &[
            REVISION,
            FLAT_MEMORY,
            ADVERTISEMENT,
            STATUS,
            REPLY_HEADER,
            MAX_REPLY,
        ],
        "Firmware update does not consent to clearing any flags.",
    )?;
    Ok(FirmwareUpdateStepper {
        standard,
        image: image.into(),
        phase: Phase::Layout,
        action: StepAction::Read { range: FLAT_MEMORY },
        command: Command::Features,
        staged: Vec::new(),
        reply: Vec::new(),
        reply_checksum: 0,
        elapsed: Duration::ZERO,
        features: None,
        image_offset: 0,
        target: None,
    })
}

impl Xcvr {
    /// Plan the update without reading, writing, or borrowing the handle's source.
    pub fn plan_firmware_update(&self, image: &[u8]) -> Result<FirmwareUpdateStepper, XcvrError> {
        plan_firmware_update(self.standard(), image)
    }
}

impl FirmwareUpdateStepper {
    /// The standard under which the actions were planned.
    pub fn standard(&self) -> Standard {
        self.standard
    }

    /// Inspect the one outstanding action. Execute it at most once, then report
    /// its result before asking to execute another. Terminal actions are stable.
    pub fn next_action(&self) -> &StepAction<FirmwareUpdateOutcome, FirmwareFailure> {
        &self.action
    }

    /// Report the outstanding action and time elapsed since it was issued
    /// (including any caller scheduling delay). Terminal actions ignore reports.
    pub fn advance(&mut self, outcome: StepOutcome, elapsed: Duration) {
        if self.action.is_terminal() {
            return;
        }
        let bytes = match self.action.accept(outcome, elapsed) {
            Ok(bytes) => bytes,
            Err(reason) => {
                self.action = StepAction::Failure { reason };
                return;
            }
        };
        self.elapsed = self.elapsed.saturating_add(elapsed);
        if let Err(reason) = self.advance_phase(&bytes) {
            self.action = StepAction::Failure {
                reason: StepFailure::Procedure(reason),
            };
        }
    }

    fn offer(&mut self, phase: Phase) {
        self.phase = phase;
        self.action = match phase {
            Phase::Revision => StepAction::Read { range: REVISION },
            Phase::Layout => StepAction::Read { range: FLAT_MEMORY },
            Phase::Advertisement => StepAction::Read {
                range: ADVERTISEMENT,
            },
            Phase::Idle | Phase::Status => StepAction::Read { range: STATUS },
            Phase::Stage(offset) => {
                let end = (offset + TRANSFER).min(self.staged.len());
                StepAction::Write {
                    range: range(CDB_PAGE, 130 + offset as u8, (end - offset) as u16),
                    bytes: self.staged[offset..end].into(),
                }
            }
            // A STOP-terminated two-byte CMDID write triggers either method in
            // Table 8-54, without exposing any of the staging writes as triggers.
            Phase::Trigger => StepAction::Write {
                range: range(CDB_PAGE, 128, 2),
                bytes: self.command.opcode().to_be_bytes().into(),
            },
            Phase::PollWait { min, max } => StepAction::Wait { min, max },
            Phase::Header => StepAction::Read {
                range: REPLY_HEADER,
            },
            Phase::Body => StepAction::Read {
                range: range(
                    CDB_PAGE,
                    LOCAL_PAYLOAD + self.reply.len() as u8,
                    (self.command.reply_len() - self.reply.len()).min(TRANSFER) as u16,
                ),
            },
            Phase::Reboot => StepAction::Wait {
                min: Duration::from_millis(u64::from(RUN_DELAY_MS) + u64::from(MGMT_INIT_MS)),
                max: Duration::MAX,
            },
        };
    }

    fn advance_phase(&mut self, bytes: &[u8]) -> Result<(), FirmwareFailure> {
        use FirmwareFailure as Failure;
        let opcode = self.command.opcode();
        match self.phase {
            Phase::Revision => {
                if bytes != [self.standard.reported_revision] {
                    return Err(Failure::UnexpectedFirmwareState { opcode: RUN });
                }
                self.offer(Phase::Layout);
            }
            Phase::Layout => {
                if bytes[0] & 0x80 != 0 {
                    return Err(Failure::UnsupportedCdb);
                }
                self.offer(Phase::Advertisement);
            }
            Phase::Advertisement => {
                if !matches!(bytes[0] >> 5, 3 | 5) {
                    return Err(Failure::UnsupportedCdb);
                }
                self.offer(Phase::Idle);
            }
            Phase::Idle => {
                if is_cdb_busy(bytes[0]) {
                    return Err(Failure::MailboxBusy);
                }
                self.begin_command(self.command);
            }
            Phase::Stage(offset) => {
                let next = offset + TRANSFER;
                self.offer(if next >= self.staged.len() {
                    Phase::Trigger
                } else {
                    Phase::Stage(next)
                });
            }
            Phase::Trigger => {
                // The trigger's STOP, not the start of that transfer, starts the budget.
                self.elapsed = Duration::ZERO;
                self.offer(Phase::PollWait {
                    min: CAPTURE,
                    max: self.command_budget(),
                });
            }
            Phase::PollWait { .. } => self.offer(Phase::Status),
            Phase::Status => match classify_cdb_status(bytes[0]) {
                CdbStatusClass::Busy { .. } => {
                    let remaining = self.command_budget().saturating_sub(self.elapsed);
                    if remaining <= Duration::from_nanos(1) {
                        // No strictly positive wait with room between its bounds.
                        return Err(Failure::Timeout { opcode });
                    }
                    self.offer(Phase::PollWait {
                        min: MIN_POLL_WAIT.min(remaining / 2),
                        max: remaining,
                    });
                }
                CdbStatusClass::Failed { raw, .. } => {
                    return Err(Failure::CommandRejected {
                        opcode,
                        status: raw,
                    });
                }
                CdbStatusClass::Success => self.offer(Phase::Header),
                CdbStatusClass::OtherCompleted { .. } => {
                    return Err(Failure::InvalidReply { opcode });
                }
            },
            Phase::Header => {
                let len = usize::from(bytes[0]);
                // Table 8-179 gives empty replies a check code of zero, not
                // the one's-complement checksum used for a nonempty body.
                if len != self.command.reply_len()
                    || (len == 0 && !cdb_verify_reply_checksum(&[], bytes[1]))
                {
                    return Err(Failure::InvalidReply { opcode });
                }
                self.reply_checksum = bytes[1];
                if len == 0 {
                    self.completed()?;
                } else {
                    self.offer(Phase::Body);
                }
            }
            Phase::Body => {
                self.reply.extend_from_slice(bytes);
                if self.reply.len() < self.command.reply_len() {
                    self.offer(Phase::Body);
                } else if !cdb_verify_reply_checksum(&self.reply, self.reply_checksum) {
                    return Err(Failure::InvalidReply { opcode });
                } else {
                    self.completed()?;
                }
            }
            Phase::Reboot => {
                self.command = Command::VerifyRun;
                self.offer(Phase::Revision);
            }
        }
        Ok(())
    }

    fn command_budget(&self) -> Duration {
        let firmware_duration = self.features.as_ref().and_then(|features| {
            let count = match self.command {
                Command::Start => features.max_duration_start,
                Command::Block => features.max_duration_write,
                Command::Complete => features.max_duration_complete,
                _ => return None,
            };
            // Table 9-9 defines these unsigned counts in M ms, with no
            // special zero encoding. A zero execution time still needs room
            // for the caller to wait out capture and observe completion.
            let execution =
                Duration::from_millis(u64::from(count) * u64::from(features.duration_multiplier));
            Some(execution.max(MIN_POLL_WAIT))
        });
        CAPTURE
            + firmware_duration.unwrap_or(match self.command {
                Command::Run => Duration::from_millis(u64::from(MGMT_INIT_MS)),
                _ => GENERIC_BUDGET,
            })
    }

    fn block_end(&self) -> usize {
        self.image_offset + BLOCK_SIZE.min(self.image.len() - self.image_offset)
    }

    fn begin_command(&mut self, command: Command) {
        self.command = command;
        self.reply.clear();
        let payload = match command {
            Command::Features => CmisCdbFirmwareManagementFeatures::encode_lpl(
                &CmisCdbFirmwareManagementFeaturesRequest,
            ),
            Command::Before | Command::VerifyRun | Command::VerifyCommit => {
                CmisCdbGetFirmwareInfo::encode_lpl(&CmisCdbGetFirmwareInfoRequest)
            }
            Command::Start => {
                CmisCdbFirmwareDownloadStart::encode_lpl(&CmisCdbFirmwareDownloadStartRequest {
                    image_size: self.image.len() as u32,
                    vendor_data: self.image[..self.image_offset].into(),
                    ..Default::default()
                })
            }
            Command::Block => {
                let header = usize::from(self.features.as_ref().unwrap().start_cmd_payload_size);
                CmisCdbFirmwareWriteBlockLpl::encode_lpl(&CmisCdbFirmwareWriteBlockLplRequest {
                    block_address: (self.image_offset - header) as u32,
                    firmware_block: self.image[self.image_offset..self.block_end()].into(),
                })
            }
            Command::Complete => {
                CmisCdbFirmwareDownloadComplete::encode_lpl(&CmisCdbFirmwareDownloadCompleteRequest)
            }
            Command::Run => {
                let [hi, lo] = RUN_DELAY_MS.to_be_bytes();
                vec![0, 0, hi, lo] // Reserved, disruptive reset to inactive image, delay.
            }
            Command::Commit => Vec::new(),
        };
        self.staged.clear();
        self.staged
            .extend_from_slice(&cdb_request_parameters(command.opcode(), &payload, 0));
        self.staged.extend_from_slice(&REPLY_SENTINEL);
        self.staged.extend_from_slice(&payload);
        self.offer(Phase::Stage(0));
    }

    fn completed(&mut self) -> Result<(), FirmwareFailure> {
        use FirmwareFailure as Failure;
        let invalid = Failure::InvalidReply {
            opcode: self.command.opcode(),
        };
        let next = match self.command {
            Command::Features => {
                let reply = CmisCdbFirmwareManagementFeatures::decode_reply(1, &self.reply)
                    .map_err(|_| invalid)?;
                let features = FirmwareManagementFeatures::from(&reply);
                // In Table 9-18 (PDF p. 308), Run and Commit are required
                // when 0103h or 0104h is supported. Table 9-9's CopyCmd bit
                // advertises optional Copy (0108h), not Run (0109h).
                if !matches!(
                    features.write_mechanism(),
                    Some(Mechanism::Lpl | Mechanism::LplAndEpl)
                ) {
                    return Err(Failure::UnsupportedFirmware);
                }
                self.image_offset = usize::from(features.start_cmd_payload_size);
                if self.image_offset > 112 || self.image_offset > self.image.len() {
                    return Err(Failure::InvalidImageHeader);
                }
                self.features = Some(features);
                Command::Before
            }
            Command::Before => {
                let (running, committed) = self.banks()?;
                self.target = match (running, committed) {
                    (Some(Bank::A), Some(Bank::A)) => Some(Bank::B),
                    (Some(Bank::B), Some(Bank::B)) => Some(Bank::A),
                    _ => {
                        return Err(Failure::UnexpectedFirmwareState {
                            opcode: self.command.opcode(),
                        })
                    }
                };
                Command::Start
            }
            Command::Start | Command::Block => {
                if matches!(self.command, Command::Block) {
                    self.image_offset = self.block_end();
                }
                if self.image_offset < self.image.len() {
                    Command::Block
                } else {
                    Command::Complete
                }
            }
            Command::Complete => Command::Run,
            Command::Run => {
                self.offer(Phase::Reboot);
                return Ok(());
            }
            Command::VerifyRun => {
                let (running, committed) = self.banks()?;
                if running != self.target || committed.is_none() || committed == self.target {
                    return Err(Failure::UnexpectedFirmwareState { opcode: RUN });
                }
                Command::Commit
            }
            Command::Commit => Command::VerifyCommit,
            Command::VerifyCommit => {
                let (running, committed) = self.banks()?;
                if running != self.target || committed != self.target {
                    return Err(Failure::UnexpectedFirmwareState { opcode: COMMIT });
                }
                self.action = StepAction::Finished {
                    outcome: FirmwareUpdateOutcome {
                        standard: self.standard,
                        image_bytes: self.image.len() as u32,
                    },
                };
                return Ok(());
            }
        };
        self.begin_command(next);
        Ok(())
    }

    fn banks(&self) -> Result<(Option<Bank>, Option<Bank>), FirmwareFailure> {
        let invalid = FirmwareFailure::InvalidReply {
            opcode: self.command.opcode(),
        };
        let reply = CmisCdbGetFirmwareInfo::decode_reply(1, &self.reply).map_err(|_| invalid)?;
        let info = FirmwareInfo::try_from(&reply).map_err(|_| invalid)?;
        let a = info.status.image_a;
        let b = info.status.image_b;
        let running = match (a.operational, b.operational) {
            (OperationalStatus::Running, OperationalStatus::NotRunning)
                if a.validity == ValidityStatus::Valid =>
            {
                Some(Bank::A)
            }
            (OperationalStatus::NotRunning, OperationalStatus::Running)
                if b.validity == ValidityStatus::Valid =>
            {
                Some(Bank::B)
            }
            _ => None,
        };
        let committed = match (a.administrative, b.administrative) {
            (AdministrativeStatus::Committed, AdministrativeStatus::Uncommitted)
                if a.validity == ValidityStatus::Valid =>
            {
                Some(Bank::A)
            }
            (AdministrativeStatus::Uncommitted, AdministrativeStatus::Committed)
                if b.validity == ValidityStatus::Valid =>
            {
                Some(Bank::B)
            }
            _ => None,
        };
        Ok((running, committed))
    }
}
