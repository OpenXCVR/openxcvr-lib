use std::time::SystemTime;

use crate::adapter::cdb::{
    CmisCdbDeviceIdCertificateLpl, CmisCdbDeviceIdCertificateLplResponse, CmisCdbPmModuleEpl,
    CmisCdbPmModuleEplRequest, CmisCdbPmModuleLpl, CmisCdbPmModuleLplResponse,
    CmisCdbRmonStatistics, CmisCdbRmonStatisticsResponse, CmisCdbSetDigestToSignLpl,
    CmisCdbSetDigestToSignLplResponse, CmisCdbTemperatureHistogram,
    CmisCdbTemperatureHistogramResponse, MAX_REQUEST_LPL_LEN,
};

use super::*;

/// Static review evidence scoped to a stable module identity and edition. This
/// contains neither a live operation identity nor a deadline from a past boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdbReview {
    /// Stable module identity, not a display name.
    pub module: String,
    /// Edition used by the review.
    pub revision: Rev,
    /// Explicitly reviewed opcodes; a range grant alone is not opcode approval.
    pub opcodes: Vec<u16>,
    /// Provenance reference of the review.
    pub reference: String,
    /// Exclusive wall-clock expiry of the review.
    pub wall_valid_until: SystemTime,
    /// Qualified ranges with reviewed classifications of all physical bytes.
    pub reads: Vec<(Range, Vec<ByteClassification>)>,
    /// Qualified full-byte write ranges.
    pub writes: Vec<Range>,
    /// Reviewed backend per-transfer read limit.
    pub backend_read_limit: u16,
    /// Reviewed backend per-transfer write limit.
    pub backend_write_limit: u16,
    /// Writes can be STOP-terminated.
    pub stop_terminated_writes: bool,
    /// A qualified read NACK does not break custody.
    pub read_nack_preserves_custody: bool,
    /// The reviewed backend has a single selector authority.
    pub selector_authority_ready: bool,
    /// The reviewed path can record durable audit.
    pub durable_audit_ready: bool,
    /// Exclusion covers all instances, selectors, reply buffers and reads of byte 8.
    pub exclusion_enforceable: bool,
}

impl CdbReview {
    /// Convert remaining wall validity to this boot's monotonic time domain.
    /// The caller supplies a contemporaneous trusted clock pair. Never persist
    /// the resulting deadline across restarts.
    pub fn monotonic_deadline(&self, wall_now: SystemTime, now: MonoTime) -> Option<MonoTime> {
        let nanos = self
            .wall_valid_until
            .duration_since(wall_now)
            .ok()?
            .as_nanos();
        let duration = u64::try_from(nanos).ok()?;
        (duration != 0).then_some(())?;
        now.checked_add(MonoDuration::from_nanos(duration)).ok()
    }
}

/// Fresh admission facts, acquired by the caller for this command, never
/// reconstructed from a persisted review or from a prior boot's live data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdbAdmissionFacts {
    /// Operation, module identity, generation and epoch for this command.
    pub identity: CdbIdentity,
    /// Currently reported module revision byte.
    pub revision_byte: u8,
    /// Fresh live Page 01h bytes 163..166.
    pub capabilities: RangeObservation,
    /// Currently established operating state.
    pub operating_state: CdbOperatingState,
    /// Exclusive access, with no outstanding command on any CDB instance.
    pub no_outstanding_cdb: bool,
    /// Optional applicable completion bound and its validated 0040h provenance.
    pub advertised_completion: Option<(MonoDuration, String)>,
    /// Optional historical 0041h provenance, never used as live capabilities.
    pub historical_0041: Option<String>,
}

/// Inputs that must be supplied anew for every command admission.
#[derive(Debug, Clone, Copy)]
pub struct CdbAdmission<'a> {
    /// Fresh command facts.
    pub facts: &'a CdbAdmissionFacts,
    /// Static review witness.
    pub review: &'a CdbReview,
    /// Command timing policy.
    pub bounds: CdbBounds,
    /// Trusted wall clock at admission.
    pub wall_now: SystemTime,
    /// Current monotonic time at admission, in nanoseconds.
    pub now: MonoTime,
}

pub(crate) fn fresh_passive_bytes<'a>(
    observation: &'a RangeObservation,
    wanted: Range,
    identity: &CdbIdentity,
    now: MonoTime,
) -> Option<&'a [u8]> {
    let stamp = &observation.stamp;
    if observation.range != wanted
        || stamp.validate(identity.generation, identity.epoch).is_err()
        || stamp.completed_at > now
        || stamp.source != ObservationSource::DaemonObserved
        || stamp.freshness != Freshness::Fresh
        || !stamp.consumed_effects.is_empty()
    {
        return None;
    }
    observation.bytes()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Contract {
    pub(super) opcode: u16,
    pub(super) classification: &'static str,
    pub(super) min: u8,
    pub(super) max: u8,
    pub(super) epl: bool,
}
impl Contract {
    fn exact(opcode: u16, len: u8, classification: &'static str) -> Self {
        Self {
            opcode,
            classification,
            min: len,
            max: len,
            epl: false,
        }
    }
}

/// The closed, validated reply projection of a managed exchange. A completed
/// exchange is not proof of a security result or of firmware persistence.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ManagedCdbReply {
    /// 0040h: known fields and every checksummed byte, including any extension.
    ModuleFeatures(CmisCdbModuleFeaturesResponse, Vec<u8>),
    /// 0041h: exact firmware-management features.
    FirmwareManagementFeatures(CmisCdbFirmwareManagementFeaturesResponse),
    /// 0100h: exact firmware information.
    FirmwareInfo(CmisCdbGetFirmwareInfoResponse),
    /// A correlated command with an empty reply.
    NoPayload(u16),
    /// 0210h: PM records in selected observable order.
    PmModuleLpl(CmisCdbPmModuleLplResponse),
    /// 0211h: checksummed PM record bytes without unused page padding.
    PmModuleEpl(Vec<u8>),
    /// 0220h: raw RMON counter blocks.
    RmonStatistics(CmisCdbRmonStatisticsResponse),
    /// 0290h: histogram record and echoed subcommand.
    TemperatureHistogram(CmisCdbTemperatureHistogramResponse),
    /// 0400h: detailed status, segment index and certificate bytes.
    DeviceIdCertificate(CmisCdbDeviceIdCertificateLplResponse),
    /// 0402h: detailed acceptance status, not a signature verification.
    SetDigestToSign(CmisCdbSetDigestToSignLplResponse),
}

/// One managed command, with its audited plan and current reducer state.
/// Persist each reduction before dispatch and honor the same dispatch latch,
/// custody and quarantine contract as [`cdb_step`].
#[derive(Debug)]
pub struct ManagedCdbExchange {
    plan: ManagedCdbPlan,
    state: ManagedCdbState,
}
impl ManagedCdbExchange {
    pub(crate) fn last_now(&self) -> MonoTime {
        self.state.last_now
    }
    /// The payload-free audit intent for this exchange.
    pub fn audit_description(&self) -> &CdbAuditDescription {
        self.plan.audit_description()
    }
    /// Current execution/settlement evidence; use its audit projection for logs.
    pub fn evidence(&self) -> &CdbEvidence {
        self.state.evidence()
    }
    /// True exactly while this step's dispatch latch is live.
    pub fn dispatch_authorized(&self, id: CdbStepId) -> bool {
        self.state.dispatch_authorized(id)
    }
    /// Reduce one event without I/O. The returned effects may include a
    /// legacy `Finish` for failures and the three information admissions.
    /// Extended commands emit no terminal action on success. Poll
    /// [`Self::reply`] after saving each reduction; do not wait for `Finish`.
    pub fn step(
        &mut self,
        event: CdbEvent,
        live: &CdbLiveFacts,
        now: MonoTime,
    ) -> Result<Vec<CdbAction>, CdbInputError> {
        let result = cdb_step(&self.plan, &self.state, event, live, now)?;
        self.state = result.state;
        Ok(result.effects)
    }
    /// The validated reply (latched; publish only once), if successful.
    /// Poll this after [`Self::step`] to observe extended success: no
    /// terminal action is emitted for it.
    pub fn reply(&self) -> Option<ManagedCdbReply> {
        if self.state.extended_success {
            let bytes = &self.state.reply;
            let reply = match self.plan.opcode() {
                0x0210 => {
                    ManagedCdbReply::PmModuleLpl(CmisCdbPmModuleLpl::decode_reply(1, bytes).ok()?)
                }
                0x0211 => ManagedCdbReply::PmModuleEpl(bytes.clone()),
                0x0220 => ManagedCdbReply::RmonStatistics(
                    CmisCdbRmonStatistics::decode_reply(1, bytes).ok()?,
                ),
                0x0290 => ManagedCdbReply::TemperatureHistogram(
                    CmisCdbTemperatureHistogram::decode_reply(1, bytes).ok()?,
                ),
                0x0400 => ManagedCdbReply::DeviceIdCertificate(
                    CmisCdbDeviceIdCertificateLpl::decode_reply(1, bytes).ok()?,
                ),
                0x0402 => ManagedCdbReply::SetDigestToSign(
                    CmisCdbSetDigestToSignLpl::decode_reply(1, bytes).ok()?,
                ),
                opcode => ManagedCdbReply::NoPayload(opcode),
            };
            return Some(reply);
        }
        match self.state.terminal()? {
            CdbOutcome::Completed { reply, .. } => {
                Some(ManagedCdbReply::FirmwareInfo(reply.clone()))
            }
            CdbOutcome::CompletedFirmwareManagementFeatures { reply, .. } => {
                Some(ManagedCdbReply::FirmwareManagementFeatures(reply.clone()))
            }
            CdbOutcome::CompletedModuleFeatures { reply, bytes, .. } => Some(
                ManagedCdbReply::ModuleFeatures(reply.clone(), bytes.clone()),
            ),
            _ => None,
        }
    }
    /// Non-success terminal outcome, if one was latched. This may precede
    /// settlement of the outstanding transfer; keep reducing late results.
    pub fn failure(&self) -> Option<&CdbOutcome> {
        self.state
            .terminal()
            .filter(|result| result.audit_reason() != CdbTerminalReason::Completed)
    }
}

/// Admit only a closed, library-planned command with its exact wire request.
/// Download commands use the typed transaction in [`crate::ops::firmware`];
/// an arbitrary `CdbCommand` implementation is not admission. The three
/// information commands retain their existing revision and wire contracts.
/// The managed 5.x mailbox and the command catalog must both admit the revision;
/// the request shapes below reference the CMIS 5.3 tables.
///
/// Deliberately outside managed admission:
///
/// - `0004h` (Abort Processing) has a legacy codec, but managed admission
///   requires an idle mailbox, so it cannot recover an outstanding command.
///   This does not exclude the separate managed Firmware Download Abort (`0102h`).
/// - `0109h` (Run Firmware Load) and `010Ah` (Commit Firmware Load) are planned
///   by the separate unified firmware updater. The managed transaction ends at
///   download completion, as does the kernel module's download path.
/// - `0404h` (Get Digest Signature in LPL) has a legacy codec but is outside
///   this managed scope; there is no corresponding kernel module operation.
/// - `011Fh` (firmware range endpoint) and `0200h` (catalogued PM control) have
///   no library command codec or planner. A schema or range entry is not admission.
pub fn admit_cdb(
    request: CdbRequest<'_>,
    admission: CdbAdmission<'_>,
) -> Result<ManagedCdbExchange, CdbRefusal> {
    let op = request.opcode;
    let lpl = request.lpl;
    let command = match (op, lpl) {
        (0x0040, []) if managed_command_at(request.revision, CdbOp::ModuleFeatures) => {
            CommandDescriptor::ModuleFeatures
        }
        (0x0041, []) if managed_command_at(request.revision, CdbOp::FirmwareManagementFeatures) => {
            CommandDescriptor::FirmwareManagementFeatures
        }
        (0x0100, []) if managed_command_at(request.revision, CdbOp::GetFirmwareInfo) => {
            CommandDescriptor::FirmwareInfo
        }
        _ if CdbOp::from_opcode(op).is_some_and(|op| managed_command_at(request.revision, op)) => {
            CommandDescriptor::Extended(contract(op, lpl)?)
        }
        _ => return Err(CdbRefusal::RequestNotAdmitted),
    };
    bind_and_admit(request, admission, command, &[])
}

fn contract(op: u16, lpl: &[u8]) -> Result<Contract, CdbRefusal> {
    let (len, label) = match (op, lpl) {
        // Table 9-34. Match the existing EPL planner's record-size rule for
        // both reply areas; reserved bits and unmodeled arguments stay zero.
        (0x0210 | 0x0211, [flags, observables, 0, 0, 0])
            if flags & !0x81 == 0 && observables & !0x1f == 0 =>
        {
            let len = CmisCdbPmModuleEpl::epl_reply_payload_len(
                &CmisCdbPmModuleEplRequest {
                    record_type: flags & 1 != 0,
                    observables: vec![*observables],
                    ..Default::default()
                },
                0,
            ) as u8;
            return Ok(Contract {
                epl: op == 0x0211,
                ..Contract::exact(op, len, "singleton-performance-monitoring")
            });
        }
        // Tables 9-38, 9-39 and 9-44, respectively.
        (0x0220, [flags, _]) if flags & !0x81 == 0 => (120, "singleton-rmon"),
        (0x0230, [_, control]) if *control <= 5 => (0, "singleton-fec-control"),
        (0x0280, [0, 0, 0 | 1, 0]) => (0, "singleton-data-monitoring-control"),
        // Table 9-46: only the modeled subcommand bits.
        (0x0290, [bits]) if bits & !0x86 == 0 => (52, "singleton-temperature-histogram"),
        // Table 9-49: reserved loopback command, no defined parameters.
        (0x0380, []) => (0, "singleton-loopbacks"),
        // Tables 9-52 and 9-54.
        (0x0400, [0..=3, _]) => {
            return Ok(Contract {
                max: 120,
                ..Contract::exact(op, 3, "singleton-device-certificate")
            })
        }
        (0x0402, bytes) if !bytes.is_empty() && bytes.len() <= MAX_REQUEST_LPL_LEN => {
            (2, "singleton-set-digest")
        }
        _ => return Err(CdbRefusal::RequestNotAdmitted),
    };
    Ok(Contract::exact(op, len, label))
}

// All callers are in the firmware reducer, which checks the FW protocol and
// uses the existing typed request codecs before entering the shared mailbox.
pub(crate) fn admit_firmware_command<C: CdbCommand>(
    request: &C::Request,
    admission: CdbAdmission<'_>,
) -> Result<ManagedCdbExchange, CdbRefusal> {
    // CMIS 5.3 Tables 9-20, 9-21, 9-22 and 9-26.
    if !matches!(C::CMD_ID, 0x0101 | 0x0102 | 0x0103 | 0x0107) {
        return Err(CdbRefusal::RequestNotAdmitted);
    }
    C::validate_request(request).map_err(|_| CdbRefusal::RequestNotAdmitted)?;
    admit_firmware_payload(C::CMD_ID, &C::encode_lpl(request), &[], admission)
}

const WRITE_FIRMWARE_EPL: u16 = 0x0104;

pub(crate) fn admit_firmware_epl_write(
    offset: u32,
    bytes: &[u8],
    admission: CdbAdmission<'_>,
) -> Result<ManagedCdbExchange, CdbRefusal> {
    // OIF-CMIS-05.3 §9.7.5, Table 9-23 (p.314): exactly four LPL bytes
    // (body-relative BlockAddress), the firmware block in EPL, empty reply.
    if bytes.is_empty() {
        return Err(CdbRefusal::RequestNotAdmitted);
    }
    admit_firmware_payload(WRITE_FIRMWARE_EPL, &offset.to_be_bytes(), bytes, admission)
}

fn admit_firmware_payload(
    opcode: u16,
    lpl: &[u8],
    epl: &[u8],
    admission: CdbAdmission<'_>,
) -> Result<ManagedCdbExchange, CdbRefusal> {
    let revision = Rev::from_major_byte_cmis(admission.facts.revision_byte)
        .filter(|rev| managed_command_at(*rev, CdbOp::FirmwareManagementFeatures))
        .ok_or(CdbRefusal::RequestNotAdmitted)?;
    // Abort and EPL Write have transaction-only codecs, not public catalog
    // opcodes. Their admission is governed by the managed FW feature gate.
    if CdbOp::from_opcode(opcode).is_some_and(|op| !managed_command_at(revision, op)) {
        return Err(CdbRefusal::RequestNotAdmitted);
    }
    let request = CdbRequest {
        revision,
        opcode,
        address: 0x50,
        instance: 1,
        bank: 0,
        lpl,
        epl_len: u16::try_from(epl.len()).map_err(|_| CdbRefusal::RequestNotAdmitted)?,
        credential_supplied: false,
    };
    bind_and_admit(
        request,
        admission,
        CommandDescriptor::Extended(Contract::exact(opcode, 0, "singleton-firmware-download")),
        epl,
    )
}

pub(crate) fn admission_capabilities(admission: CdbAdmission<'_>) -> Result<&[u8], CdbRefusal> {
    let facts = admission.facts;
    fresh_passive_bytes(
        &facts.capabilities,
        range(163, 4, 1),
        &facts.identity,
        admission.now,
    )
    .ok_or(CdbRefusal::MissingOrStaleFacts)
}

fn bind_and_admit(
    request: CdbRequest<'_>,
    admission: CdbAdmission<'_>,
    command: CommandDescriptor,
    epl: &[u8],
) -> Result<ManagedCdbExchange, CdbRefusal> {
    if request.address != 0x50
        || request.instance != 1
        || request.bank != 0
        || usize::from(request.epl_len) != epl.len()
        || request.credential_supplied
        || request.lpl.len() > MAX_REQUEST_LPL_LEN
    {
        return Err(CdbRefusal::RequestNotAdmitted);
    }
    let CdbAdmission {
        facts,
        review,
        bounds,
        wall_now,
        now,
    } = admission;
    if review.module != facts.identity.module
        || review.revision != request.revision
        || !review.opcodes.contains(&request.opcode)
    {
        return Err(CdbRefusal::Qualification);
    }
    admission_capabilities(admission)?;
    let bound = CdbFacts {
        identity: facts.identity.clone(),
        revision_byte: facts.revision_byte,
        capabilities: facts.capabilities.clone(),
        operating_state: facts.operating_state,
        no_outstanding_cdb: facts.no_outstanding_cdb,
        // CMIS 5.3 Table 9-9 gives firmware commands separate timings; don't
        // cap them with a generic historical 0040h value.
        advertised_completion: if matches!(
            request.opcode,
            0x0101 | 0x0102 | 0x0103 | WRITE_FIRMWARE_EPL | 0x0107
        ) {
            None
        } else {
            facts.advertised_completion.clone()
        },
        historical_0041: facts.historical_0041.clone(),
        qualification: CdbQualification {
            identity: facts.identity.clone(),
            reference: review.reference.clone(),
            valid_until: review
                .monotonic_deadline(wall_now, now)
                .ok_or(CdbRefusal::MissingOrStaleFacts)?,
            reads: review.reads.clone(),
            writes: review.writes.clone(),
            backend_read_limit: review.backend_read_limit,
            backend_write_limit: review.backend_write_limit,
            stop_terminated_writes: review.stop_terminated_writes,
            read_nack_preserves_custody: review.read_nack_preserves_custody,
            selector_authority_ready: review.selector_authority_ready,
            durable_audit_ready: review.durable_audit_ready,
            exclusion_enforceable: review.exclusion_enforceable,
        },
    };
    let (plan, state) = admit_command(request, &bound, bounds, now, command, epl)?;
    // A set of single-byte grants cannot authorize a longer physical write.
    // The historical entry points retain their original qualification contract.
    if !plan
        .audit_description()
        .intended_writes
        .iter()
        .all(|write| {
            review
                .writes
                .iter()
                .any(|grant| grant.validate().is_ok() && grant.contains(write.range))
        })
    {
        return Err(CdbRefusal::Qualification);
    }
    Ok(ManagedCdbExchange { plan, state })
}
