//! Chunk-fed firmware transaction layered on the singleton managed mailbox.
use openxcvr_core::types::management::{MonoTime, Range, RangeObservation};

use crate::{
    adapter::cdb::{epl_capacity, CmisCdbFirmwareManagementFeaturesResponse},
    firmware_management_features::{FirmwareManagementFeatures, Mechanism},
    generated::CmisCdbStatus,
    managed_cdb::{
        admission_capabilities, admit_firmware_command, admit_firmware_epl_write,
        fresh_passive_bytes, managed_command_at, CdbAction, CdbAdmission, CdbEvent, CdbIdentity,
        CdbInputError, CdbLiveFacts, CdbOutcome, CdbRefusal, ManagedCdbExchange, ManagedCdbReply,
    },
};

use super::*;

/// Why a managed firmware transition was refused before I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ManagedFirmwareError {
    /// No qualified, usable 0041h result for this module was supplied.
    #[error("missing or stale firmware management features")]
    Features,
    /// The module did not advertise a supported firmware write mechanism.
    #[error("module does not advertise a supported firmware write mechanism")]
    WriteMechanism,
    /// The supplied header doesn't match the module's required size or the image.
    #[error("invalid firmware header size")]
    HeaderSize,
    /// Zero image size or not enough allowed chunks to carry the image.
    #[error("image does not fit the firmware transaction bounds")]
    ImageSize,
    /// The requested chunk is empty, out of order, too large or leaves too much
    /// image for the remaining budget.
    #[error("invalid firmware chunk offset, length or remaining step budget")]
    Chunk,
    /// Complete may only be issued after confirming every image byte.
    #[error("firmware download is incomplete")]
    Incomplete,
    /// The operation ID or time did not advance correctly, or the module boundary changed.
    #[error("firmware command does not continue this transaction")]
    Identity,
    /// 0041h did not advertise 0102h.
    #[error("firmware abort is not advertised")]
    AbortUnsupported,
    /// The managed mailbox refused admission.
    #[error(transparent)]
    Cdb(#[from] CdbRefusal),
}

fn features(
    observation: &RangeObservation,
    admission: CdbAdmission<'_>,
) -> Result<FirmwareManagementFeatures, ManagedFirmwareError> {
    // CMIS 5.3 Table 9-9. Caller supplies the correlated, checksum-validated
    // 0041h body, not a mailbox read taken independently of that command.
    if !Rev::from_major_byte_cmis(admission.facts.revision_byte)
        .is_some_and(|rev| managed_command_at(rev, CdbOp::FirmwareManagementFeatures))
    {
        return Err(CdbRefusal::RequestNotAdmitted.into());
    }
    let wanted = Range {
        address: 0x50,
        bank: 0,
        page: 0x9f,
        offset: 136,
        len: 18,
    };
    let bytes = fresh_passive_bytes(
        observation,
        wanted,
        &admission.facts.identity,
        admission.now,
    )
    .ok_or(ManagedFirmwareError::Features)?;
    Ok(FirmwareManagementFeatures::from(
        &CmisCdbFirmwareManagementFeaturesResponse {
            bytes: bytes.try_into().expect("qualified 18-byte body"),
        },
    ))
}

/// Armed to accept exactly one next chunk (or Complete at end of image).
/// It contains no image bytes and cannot be cloned. The owner must keep
/// exclusive transaction custody across commands, not just during transfers.
#[derive(Debug)]
pub struct ManagedFirmwareDownload {
    last: CdbIdentity,
    last_now: MonoTime,
    body_size: u32,
    use_epl: bool,
    block_bytes: u32,
    total_size: u32,
    offset: u32,
    chunks: u32,
    max_chunks: u32,
}

#[derive(Debug)]
enum OnSuccess {
    Ready(ManagedFirmwareDownload),
    Complete(DownloadOutcome),
    Abort,
}

/// An in-flight, managed Start, Write, Complete or explicit Abort command.
#[derive(Debug)]
pub struct ManagedFirmwareCommand {
    exchange: ManagedCdbExchange,
    confirmed: u32,
    after: OnSuccess,
}

/// Terminal firmware transition. A failure or uncertainty never returns a
/// continuation token, retries a command, or schedules an abort.
#[derive(Debug)]
#[non_exhaustive]
pub enum ManagedFirmwareTransition {
    /// Start or one chunk was confirmed. The token permits the next step.
    Ready(ManagedFirmwareDownload),
    /// Complete Firmware Download was confirmed. No run or commit was issued.
    Complete(DownloadOutcome),
    /// The separate Abort command completed. This says nothing about rollback
    /// or recovery and does not resolve any earlier unconfirmed command.
    Aborted,
    /// A step was not confirmed; retain the managed terminal evidence and
    /// don't reuse the transaction. Even a definite command rejection is not
    /// proof that the overall image state is unchanged.
    Uncertain {
        /// The step's opcode.
        opcode: u16,
        /// Confirmed body bytes before this command (the header is excluded).
        confirmed_body_bytes: u32,
        /// Exact managed terminal reason and any available evidence.
        outcome: Box<CdbOutcome>,
    },
}

impl ManagedFirmwareCommand {
    /// Inspect the audit, evidence or dispatch latch of the current command.
    pub fn exchange(&self) -> &ManagedCdbExchange {
        &self.exchange
    }

    /// Drive only the current command, using the managed CDB pre-dispatch latch.
    pub fn step(
        &mut self,
        event: CdbEvent,
        live: &CdbLiveFacts,
        now: MonoTime,
    ) -> Result<Vec<CdbAction>, CdbInputError> {
        self.exchange.step(event, live, now)
    }

    /// Consume the terminal command to get its only successor. If no terminal
    /// outcome exists or there is still a result to settle, returns custody
    /// of this command instead. To stop it explicitly, reduce `CdbEvent::Cancel`
    /// and honor the resulting fencing/quarantine effects.
    pub fn finish(self) -> Result<ManagedFirmwareTransition, Box<Self>> {
        if self.exchange.evidence().outstanding.is_some() {
            return Err(Box::new(self));
        }
        if let Some(outcome) = self.exchange.failure() {
            return Ok(ManagedFirmwareTransition::Uncertain {
                opcode: self.exchange.audit_description().opcode,
                confirmed_body_bytes: self.confirmed,
                outcome: Box::new(outcome.clone()),
            });
        }
        if self.exchange.reply().is_none() {
            return Err(Box::new(self));
        }
        Ok(match self.after {
            OnSuccess::Ready(mut state) => {
                state.last_now = self.exchange.last_now();
                ManagedFirmwareTransition::Ready(state)
            }
            OnSuccess::Complete(outcome) => ManagedFirmwareTransition::Complete(outcome),
            OnSuccess::Abort => ManagedFirmwareTransition::Aborted,
        })
    }
}

/// Admit Start with the full image size (including the supplied 0041h-sized
/// header). Only the header is retained for this command. `max_chunks` is the
/// caller's budget for Write Block commands, not including Start or Complete.
/// Selects LPL (`0103h`) or EPL (`0104h`) as the kernel does for a
/// successful 0041h advertisement. When both are advertised, EPL is used
/// only if both Page 01h's EPL capacity and 0041h's length limit exceed
/// 116 bytes. An unsupported mechanism (including EPL-only with no EPL
/// pages) is refused before I/O. Admission requires a successful 0041h
/// body; a missing body is not evidence of legacy LPL support. To use a
/// correlated command rejection, use [`begin_managed_download_from_exchange`].
/// The caller establishes image and vendor compatibility, module identity,
/// and exclusive transaction custody.
pub fn begin_managed_download(
    image_size: u32,
    header: &[u8],
    max_chunks: u32,
    firmware_features: &RangeObservation,
    admission: CdbAdmission<'_>,
) -> Result<ManagedFirmwareCommand, ManagedFirmwareError> {
    let adv = features(firmware_features, admission)?;
    let caps = DownloadCaps::advertised(adv, admission)?;
    start(image_size, header, max_chunks, caps, admission)
}

/// Admit Start using a consumed, settled managed CMIS 5.x `0041h` exchange.
/// The download must follow it in the same module generation and cache epoch
/// with a newer operation ID and nondecreasing monotonic time. The caller
/// retains custody between commands and establishes image/vendor compatibility.
///
/// Successful feature replies use the same rules as [`begin_managed_download`].
/// An exact, correlated `0x41` (unknown command) or `0x42` (parameter range or
/// unsupported) result selects the kernel's legacy path: no vendor header,
/// LPL only, at most 116 bytes per block, and no Abort capability. Other
/// failures, missing or uncertain results, and admission refusals are not
/// evidence of legacy firmware support.
pub fn begin_managed_download_from_exchange(
    image_size: u32,
    header: &[u8],
    max_chunks: u32,
    exchange: ManagedCdbExchange,
    admission: CdbAdmission<'_>,
) -> Result<ManagedFirmwareCommand, ManagedFirmwareError> {
    let audit = exchange.audit_description();
    if audit.opcode != CdbOp::FirmwareManagementFeatures.opcode()
        || !managed_command_at(audit.revision, CdbOp::FirmwareManagementFeatures)
        || audit.revision.to_major_byte_cmis() != Some(admission.facts.revision_byte)
        || exchange.evidence().outstanding.is_some()
        || exchange.evidence().mailbox_unresolved
    {
        return Err(ManagedFirmwareError::Features);
    }
    if !audit.identity.precedes(&admission.facts.identity) || admission.now < exchange.last_now() {
        return Err(ManagedFirmwareError::Identity);
    }
    let caps = match (exchange.reply(), exchange.failure()) {
        (Some(ManagedCdbReply::FirmwareManagementFeatures(reply)), None) => {
            DownloadCaps::advertised(FirmwareManagementFeatures::from(&reply), admission)?
        }
        // kmod 4a68684a fw.c:78-87,393-397. cdb.c:765-777 maps these
        // correlated statuses to -EREMOTEIO. cmis_cdb_run forwards to
        // cmis_cdb_execute (cdb.c:910-922); its explicit -EOPNOTSUPP is
        // epl_len > caps.max_epl (cdb.c:600-606), impossible for 0041h's
        // empty request. Neither a local refusal nor a transport failure
        // establishes that the module rejected 0041h as unsupported.
        (None, Some(CdbOutcome::Failed { raw_status, .. }))
            if matches!(
                CmisCdbStatus::from(*raw_status),
                CmisCdbStatus::CmdidUnknown | CmisCdbStatus::ParameterRangeError
            ) =>
        {
            DownloadCaps::LEGACY
        }
        _ => return Err(ManagedFirmwareError::Features),
    };
    start(image_size, header, max_chunks, caps, admission)
}

struct DownloadCaps {
    header_bytes: usize,
    use_epl: bool,
    block_bytes: u32,
}

impl DownloadCaps {
    const LEGACY: Self = Self {
        header_bytes: 0,
        use_epl: false,
        block_bytes: MAX_LPL_BLOCK_SIZE as u32,
    };

    fn advertised(
        adv: FirmwareManagementFeatures,
        admission: CdbAdmission<'_>,
    ) -> Result<Self, ManagedFirmwareError> {
        // kmod fw.c:93-115: Table 9-9's 8*(i+1) clamps either mechanism.
        let epl_max = epl_capacity(admission_capabilities(admission)?[0]);
        let ext_bytes = usize::from(adv.max_epl_length());
        let use_epl = match adv.write_mechanism() {
            Some(Mechanism::Lpl) => false,
            Some(Mechanism::Epl) if epl_max != 0 => true,
            Some(Mechanism::LplAndEpl) => {
                epl_max > MAX_LPL_BLOCK_SIZE && ext_bytes > MAX_LPL_BLOCK_SIZE
            }
            _ => return Err(ManagedFirmwareError::WriteMechanism),
        };
        let block_bytes = ext_bytes.min(if use_epl { epl_max } else { MAX_LPL_BLOCK_SIZE }) as u32;
        Ok(Self {
            header_bytes: usize::from(adv.start_cmd_payload_size),
            use_epl,
            block_bytes,
        })
    }
}

fn start(
    image_size: u32,
    header: &[u8],
    max_chunks: u32,
    caps: DownloadCaps,
    admission: CdbAdmission<'_>,
) -> Result<ManagedFirmwareCommand, ManagedFirmwareError> {
    let DownloadCaps {
        header_bytes,
        use_epl,
        block_bytes,
    } = caps;
    if header.len() != header_bytes
        || header.len() > MAX_START_PAYLOAD_SIZE
        || header.len() as u32 > image_size
    {
        return Err(ManagedFirmwareError::HeaderSize);
    }
    let body_size = image_size - header.len() as u32;
    if image_size == 0 || body_size.div_ceil(block_bytes) > max_chunks {
        return Err(ManagedFirmwareError::ImageSize);
    }
    let exchange = admit_firmware_command::<CmisCdbFirmwareDownloadStart>(
        &start_request(image_size, header),
        admission,
    )?;
    Ok(ManagedFirmwareCommand {
        exchange,
        confirmed: 0,
        after: OnSuccess::Ready(ManagedFirmwareDownload {
            last: admission.facts.identity.clone(),
            last_now: admission.now,
            body_size,
            use_epl,
            block_bytes,
            total_size: image_size,
            offset: 0,
            chunks: 0,
            max_chunks,
        }),
    })
}

impl ManagedFirmwareDownload {
    /// The next offset relative to the image body (after the Start header).
    pub fn next_offset(&self) -> u32 {
        self.offset
    }

    fn continuing(&self, admission: CdbAdmission<'_>) -> Result<(), ManagedFirmwareError> {
        if !self.last.precedes(&admission.facts.identity) || admission.now < self.last_now {
            return Err(ManagedFirmwareError::Identity);
        }
        Ok(())
    }

    /// Consume the continuation and admit one exact body-relative block up to
    /// the limit selected at Start. For EPL the mailbox stages the command
    /// parameters, then the LPL address, then the EPL pages, before arming
    /// completion and triggering with the full CMDID. The backend must permit
    /// the four-byte parameter/address writes; EPL transfers also respect its
    /// reviewed transfer limit. Offsets advance only on confirmed completion.
    /// A refused input ends this walk without I/O; any abort is separately admitted.
    pub fn write_chunk(
        mut self,
        offset: u32,
        bytes: &[u8],
        admission: CdbAdmission<'_>,
    ) -> Result<ManagedFirmwareCommand, ManagedFirmwareError> {
        self.continuing(admission)?;
        if offset != self.offset
            || bytes.is_empty()
            || bytes.len() > self.block_bytes as usize
            || self.chunks >= self.max_chunks
        {
            return Err(ManagedFirmwareError::Chunk);
        }
        let end = offset
            .checked_add(bytes.len() as u32)
            .ok_or(ManagedFirmwareError::Chunk)?;
        if end > self.body_size
            || (self.body_size - end).div_ceil(self.block_bytes) >= self.max_chunks - self.chunks
        {
            return Err(ManagedFirmwareError::Chunk);
        }
        let exchange = if self.use_epl {
            admit_firmware_epl_write(offset, bytes, admission)?
        } else {
            admit_firmware_command::<CmisCdbFirmwareWriteBlockLpl>(
                &lpl_request(offset, bytes),
                admission,
            )?
        };
        self.offset = end;
        self.chunks += 1;
        self.last = admission.facts.identity.clone();
        Ok(ManagedFirmwareCommand {
            exchange,
            confirmed: offset,
            after: OnSuccess::Ready(self),
        })
    }

    /// Consume the continuation and admit Complete after all bytes were confirmed.
    /// This is not a request to run or commit the new firmware.
    pub fn complete(
        self,
        admission: CdbAdmission<'_>,
    ) -> Result<ManagedFirmwareCommand, ManagedFirmwareError> {
        self.continuing(admission)?;
        if self.offset != self.body_size {
            return Err(ManagedFirmwareError::Incomplete);
        }
        let exchange = admit_firmware_command::<CmisCdbFirmwareDownloadComplete>(
            &CmisCdbFirmwareDownloadCompleteRequest,
            admission,
        )?;
        Ok(ManagedFirmwareCommand {
            exchange,
            confirmed: self.offset,
            after: OnSuccess::Complete(DownloadOutcome {
                chunks_written: self.chunks,
                total_bytes: self.total_size,
            }),
        })
    }
}

/// Independently admit 0102h when advertised by the module. Does not bypass
/// mailbox quarantine, imply rollback or recover an uncertain transaction.
pub fn abort_managed_download(
    firmware_features: &RangeObservation,
    admission: CdbAdmission<'_>,
) -> Result<ManagedFirmwareCommand, ManagedFirmwareError> {
    let adv = features(firmware_features, admission)?;
    let request =
        abort_request(adv.abort_cmd).map_err(|_| ManagedFirmwareError::AbortUnsupported)?;
    let exchange = admit_firmware_command::<CmisCdbFirmwareDownloadAbort>(&request, admission)?;
    Ok(ManagedFirmwareCommand {
        exchange,
        confirmed: 0,
        after: OnSuccess::Abort,
    })
}
