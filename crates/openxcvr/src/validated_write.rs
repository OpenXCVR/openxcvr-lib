//! Schema admission for `write_memory`, separate from raw write parity and
//! vendor programming. No I/O, password values, selector state or cache is
//! owned here. The owner holds the plan's generation/epoch and a serialized
//! executor through all selector steps, writes and holdoffs.
use crate::{
    catalog::{self, AccessKind, CatalogRow, FamilyCatalog, FieldEntry},
    raw::{WriteBytes, MAX_RANGES},
};
use openxcvr_core::{
    access::{delivered, evaluate_access_v2, AccessDecisionV2, AccessFactsV2, AccessRefusal},
    field_catalog::row_in_window,
    observation::{evaluate_presence, PresenceOutcome},
    selector::{SelectorInvalidation, SelectorLayout},
    types::management::{
        supplied_bytes, ByteClassification, ByteView, CacheEpoch, Capabilities, ChangeSource,
        Invalidation, ModuleGeneration, Range, ReadEffect, ReadRequester, ReadStep, Selection,
        Snapshot,
    },
    Family, Rev,
};
use std::time::Duration;

/// Password condition; credentials are never included in a general write plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordRequirement {
    /// No password mechanism is part of the admitted standard register write.
    NotRequired,
    /// Use the named vendor-password identity operation, not a general write.
    VendorProgramming,
    /// This is password material, not a data write.
    PasswordOperation,
    /// Password and command policy must be decided by the dedicated planner.
    CommandSpecific,
    /// SFF-8636 v2.11 §6.2.10 allows module-specific EEPROM write protection.
    Sff8636EepromPolicy,
    /// Legacy CMIS Page 03h protection is module-specific (3.0 §1.7.2.8;
    /// CMIS 4.0 §8.2.10 and CDB command 0003h).
    LegacyCmisEepromPolicy,
}

/// End effects for the owner; nothing here changes live state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteEffects {
    /// Retire pre-write epoch evidence (including knowledge bound to it).
    pub advance_epoch: bool,
    /// Additional reason to invalidate selector knowledge, if applicable.
    pub selector: Option<SelectorInvalidation>,
}

/// A specialized operation identified by the general route, not permission to
/// execute it. Resubmit to the named operation with its own inputs and gates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DedicatedWrite {
    /// Enter an operation-scoped password; CMIS supports `plan_password_entry_for_revision`.
    PasswordEntry,
    /// Password change requires its own procedure, not password entry.
    PasswordChange,
    /// Use CMIS `plan_vendor_programming` (RO identity fields).
    VendorProgramming,
    /// Use the managed CDB planner; never dispatch mailbox/EPL bytes here.
    Cdb,
    /// Byte 26 mixes power, broadcast, a reset trigger and reserved bits.
    /// Use the named power/reset planners for their supported operations.
    ModuleControl,
    /// Selection is a prerequisite managed by the selector owner, not a data write.
    Selector,
    /// Vendor-specific locations outside the named identity operation.
    VendorSpecific,
}

impl DedicatedWrite {
    /// Why a password is required, or who must determine that requirement.
    pub fn password(self) -> PasswordRequirement {
        match self {
            Self::PasswordEntry | Self::PasswordChange => PasswordRequirement::PasswordOperation,
            Self::VendorProgramming => PasswordRequirement::VendorProgramming,
            Self::Cdb | Self::VendorSpecific => PasswordRequirement::CommandSpecific,
            Self::ModuleControl | Self::Selector => PasswordRequirement::NotRequired,
        }
    }

    /// The required boundary effect if a separately admitted write is issued.
    /// Merely receiving a routing refusal performs no invalidation.
    pub fn on_write(self) -> WriteEffects {
        WriteEffects {
            advance_epoch: matches!(
                self,
                Self::VendorProgramming
                    | Self::PasswordEntry
                    | Self::PasswordChange
                    | Self::ModuleControl
                    | Self::Cdb
            ),
            selector: match self {
                Self::Cdb => Some(SelectorInvalidation::CdbCommand),
                Self::ModuleControl => Some(SelectorInvalidation::Control26Write),
                Self::Selector => Some(SelectorInvalidation::SelectorWrite),
                _ => None,
            },
        }
    }
}

/// Why the whole request was refused; no steps or payload escape on refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ValidatedWriteRefusal {
    /// Literal `write_memory` route admission from `evaluate_access_v2`.
    #[error("write_memory access refused: {0:?}")]
    Access(AccessRefusal),
    /// No exact revision catalog.
    #[error("write catalog unavailable for {0:?}")]
    UnsupportedRevision(Rev),
    /// Bad address, shape, payload count or range count.
    #[error("invalid write request shape")]
    InvalidRequest,
    /// The request would write a byte more than once.
    #[error("overlapping write ranges")]
    Overlap,
    /// Invalid or internally inconsistent supplied observations.
    #[error("invalid capability evidence")]
    InvalidEvidence,
    /// This byte has read-only bits.
    #[error("read-only byte or bits: {0}")]
    ReadOnly(u8),
    /// This byte has reserved bits or a reserved field.
    #[error("reserved byte or bits: {0}")]
    Reserved(u8),
    /// The byte is not fully covered by supported write metadata.
    #[error("unknown write access for byte {0}")]
    UnknownByte(u8),
    /// Reading the byte can consume latched information.
    #[error("consuming read byte: {0}")]
    ConsumingRead(u8),
    /// The module did not establish the required layout/page/field support.
    #[error("capability not established for {0:?}")]
    CapabilityNotEstablished(Range),
    /// Execution would need selector qualification not held by the library.
    #[error("selector layout unavailable for the detected revision")]
    SelectorUnavailable,
    /// A protocol other than a plain register store is required.
    #[error("dedicated write procedure required: {0:?}")]
    Dedicated(DedicatedWrite),
    /// The standard permits module-specific write protection here.
    #[error("EEPROM password policy not established: {0:?}")]
    PasswordPolicyNotEstablished(PasswordRequirement),
}

/// Ordered effects. Selection expands through the existing selector state
/// machine using caller-held knowledge, not a fixed, redundant selector write.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum ValidatedWriteStep<'a> {
    /// Use `selector_plan`/`selector_begin`/`selector_complete` to establish the
    /// named target; no following data transfer until selector permission.
    Select {
        /// The required upper-memory mapping.
        target: Selection,
        /// Qualified register layout including the exact selector read footprint.
        layout: SelectorLayout,
    },
    /// Write only these exact bytes. Require a definite full transport receipt.
    /// This is not a grant to read back the payload's range.
    Write {
        /// The exact physical span.
        range: Range,
        /// Borrowed payload; Debug exposes only its length.
        bytes: WriteBytes<'a>,
    },
    /// Do not ACCESS the module until this time after confirmed write STOP.
    Holdoff(Duration),
}

/// A pure plan for one generation-fenced write operation.
#[derive(Debug, Clone)]
pub struct ValidatedWritePlan<'a> {
    /// Detected catalog revision, never a nearest-revision assumption.
    pub revision: Rev,
    /// Scope of the capability evidence, to revalidate under ownership.
    pub generation: ModuleGeneration,
    /// Scope of the capability evidence, to revalidate under ownership.
    pub epoch: CacheEpoch,
    /// Run in order; stop on loss of permission, partial or unconfirmed transfer.
    pub steps: Vec<ValidatedWriteStep<'a>>,
    /// Evict every cache line overlapping a covered range even on uncertainty.
    pub invalidations: Vec<Invalidation>,
    /// Why this plan does not include a password action.
    pub password: PasswordRequirement,
    /// Operator-independent effects on definite completion.
    pub on_confirmed: WriteEffects,
    /// Effects on partial/uncertain completion. The owner must not replay.
    pub on_uncertain: WriteEffects,
}

/// Validate all requested writes against the detected revision, supplied
/// capabilities and fresh, same-boundary advertisement evidence. `peer` is
/// platform-verified, not request data. A successful plan does not bypass
/// owner exclusion, audit, timing, or transport admission (including direct
/// A2h reachability without address change). Ranges are seven-bit, exact,
/// non-overlapping and stay within one 128-byte window.
///
/// Unknown *write permission* refuses. Unknown read effects never confer
/// readback permission: an ordinary write needs a full transfer receipt, not
/// an unqualified (or potentially consuming) data read.
pub fn plan_validated_write<'a>(
    revision: Rev,
    capabilities: &Capabilities,
    evidence: &Snapshot,
    peer: &AccessFactsV2,
    requested: &[(Range, WriteBytes<'a>)],
) -> Result<ValidatedWritePlan<'a>, ValidatedWriteRefusal> {
    use ValidatedWriteRefusal as Refusal;
    match evaluate_access_v2(peer, delivered::WRITE_MEMORY, None) {
        AccessDecisionV2::Write { .. } => (),
        AccessDecisionV2::Refuse(reason) => return Err(Refusal::Access(reason)),
        _ => return Err(Refusal::Access(AccessRefusal::OperationNotDelivered)),
    }
    let catalog = catalog::family_catalog(revision.family)
        .filter(|catalog| catalog.supported_revs.contains(&revision))
        .ok_or(Refusal::UnsupportedRevision(revision))?;
    if requested.is_empty() || requested.len() > MAX_RANGES {
        return Err(Refusal::InvalidRequest);
    }
    evidence.validate().map_err(|_| Refusal::InvalidEvidence)?;
    let observed_flat = evidence.flat_memory(revision.family);
    if let (Some(observed), Some(capability)) = (observed_flat, capabilities.flat_memory) {
        if observed != capability {
            return Err(Refusal::InvalidEvidence);
        }
    }
    let flat = capabilities.flat_memory.or(observed_flat);
    let mut steps = Vec::new();
    let mut selection = None;
    let mut invalidations = Vec::new();
    for (index, &(range, bytes)) in requested.iter().enumerate() {
        let upper = range.offset >= 128;
        if range.validate().is_err()
            || bytes.len() != usize::from(range.len)
            || (!upper && (range.end() > 128 || range.bank != 0 || range.page != 0))
            || !(range.address == 0x50
                || (revision.family == Family::Sff8472 && range.address == 0x51))
        {
            return Err(Refusal::InvalidRequest);
        }
        if requested[..index].iter().any(|(prior, _)| {
            (prior.address, prior.bank, prior.page) == (range.address, range.bank, range.page)
                && u32::from(prior.offset) < range.end()
                && u32::from(range.offset) < prior.end()
        }) {
            return Err(Refusal::Overlap);
        }
        if let Some(route) = dedicated(revision, range) {
            return Err(Refusal::Dedicated(route));
        }
        if upper
            && !(revision.family == Family::Sff8472 && range.address == 0x50)
            && (flat.is_none() || (flat == Some(true) && (range.page != 0 || range.bank != 0)))
        {
            return Err(Refusal::CapabilityNotEstablished(range));
        }
        let rows: Vec<_> = catalog
            .rows
            .iter()
            .filter(|row| {
                row.address == range.address
                    && row.page == range.page
                    && row_in_window(row, revision)
                    && (row.offset >= 128) == upper
            })
            .collect();
        for offset in u32::from(range.offset)..range.end() {
            check_byte(
                catalog,
                revision,
                flat,
                evidence,
                range,
                offset as u8,
                &rows,
            )?;
        }
        if revision.family == Family::Cmis
            && !upper
            && range.offset <= 34
            && range.end() > 27
            && flat != Some(false)
        {
            // Global controls/masks are for paged modules (5.3 §8.2.6–7).
            return Err(Refusal::CapabilityNotEstablished(range));
        }
        if revision.family == Family::Sff8636 && range.page == 2 {
            return Err(Refusal::PasswordPolicyNotEstablished(
                PasswordRequirement::Sff8636EepromPolicy,
            ));
        }
        if upper
            && flat == Some(false)
            && !(revision.family == Family::Sff8472 && range.address == 0x50)
        {
            let target = Selection {
                address: range.address,
                bank: range.bank,
                page: range.page,
            };
            if Some(target) != selection {
                steps.push(ValidatedWriteStep::Select {
                    target,
                    layout: selector_layout(revision)?,
                });
                selection = Some(target);
            }
        }
        let nv_holdoff = page03_holdoff(revision, range)?;
        // CMIS base ACCESS write size, excluding the separately routed CDB
        // extension (CMIS 5.3 §5.2.2.2 and §8.6).
        let chunk_len = if revision.family == Family::Cmis {
            8
        } else {
            bytes.len()
        };
        for (chunk, data) in bytes.expose().chunks(chunk_len).enumerate() {
            let range = Range {
                offset: range.offset + (chunk * chunk_len) as u8,
                len: data.len() as u16,
                ..range
            };
            steps.push(ValidatedWriteStep::Write {
                range,
                bytes: WriteBytes::new(data),
            });
            if let Some(wait) = nv_holdoff {
                steps.push(ValidatedWriteStep::Holdoff(wait));
            }
        }
        invalidations.push(Invalidation::Covered(range));
        if revision.family == Family::Sff8472
            && flat == Some(false)
            && range.address == 0x51
            && upper
            && range.page <= 1
        {
            // SFF-8472 12.5a §11.1: Page 01h may address the same EEPROM.
            invalidations.push(Invalidation::Covered(Range {
                page: range.page ^ 1,
                ..range
            }));
        }
    }
    Ok(ValidatedWritePlan {
        revision,
        generation: evidence.generation,
        epoch: evidence.epoch,
        steps,
        invalidations,
        password: PasswordRequirement::NotRequired,
        on_confirmed: WriteEffects {
            advance_epoch: false,
            selector: None,
        },
        on_uncertain: WriteEffects {
            advance_epoch: true,
            selector: Some(SelectorInvalidation::OwnershipUncertain),
        },
    })
}

fn dedicated(revision: Rev, range: Range) -> Option<DedicatedWrite> {
    use DedicatedWrite as Route;
    let overlaps = |first: u8, end: u8| range.offset < end && range.end() > u32::from(first);
    match revision.family {
        Family::Cmis => {
            if range.offset >= 128 && (0x9f..=0xaf).contains(&range.page) {
                // CMIS 4.0 §8.13–14 / Tables 8-106–107: deny-only CDB footprint.
                Some(Route::Cdb)
            } else if range.page == 0 && range.bank == 0 && overlaps(129, 190) {
                // Existing vendor_programming planner's exact RO identity extent.
                Some(Route::VendorProgramming)
            } else if range.page == 0 && overlaps(26, 27) {
                // CMIS 5.3 §8.2.6 / Table 8-11 and §8.1.3.1: no generic
                // write of the full register, which contains reserved bits.
                Some(Route::ModuleControl)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn check_byte(
    catalog: &FamilyCatalog,
    revision: Rev,
    flat: Option<bool>,
    evidence: &Snapshot,
    range: Range,
    offset: u8,
    rows: &[&CatalogRow],
) -> Result<(), ValidatedWriteRefusal> {
    use ValidatedWriteRefusal as Refusal;
    let mut writable = 0;
    for row in rows {
        let base = [row.offset];
        let offsets = row
            .instances
            .as_ref()
            .map_or(base.as_slice(), |dim| dim.offsets);
        for (i, &start) in offsets.iter().enumerate() {
            let bit = row
                .instances
                .as_ref()
                .map_or(row.bit_offset, |dim| dim.bit_offsets[i]);
            let mask = crate::engine::bit_mask(start, bit, row.bit_width, offset);
            if mask == 0 {
                continue;
            }
            if row.access == AccessKind::RoCor
                || row.read_effects.iter().any(|e| {
                    matches!(
                        e,
                        ReadEffect::ClearOnRead | ReadEffect::AcknowledgeStartupInterrupt
                    )
                })
            {
                return Err(Refusal::ConsumingRead(offset));
            }
            if row.tags.contains(&"BlindControl::Password") {
                let kind = if row.name.contains("change") {
                    DedicatedWrite::PasswordChange
                } else {
                    DedicatedWrite::PasswordEntry
                };
                return Err(Refusal::Dedicated(kind));
            }
            if matches!(row.name, "page_select" | "bank_select") {
                return Err(Refusal::Dedicated(DedicatedWrite::Selector));
            }
            // SFF catalogs do not retain inherited template tags/categories.
            // A `vendor_specific` template's RW is not a standard write grant
            // (SFF-8472 12.5a §§5–8 and 11.2, SFF-8636 v2.11 §6.2.10).
            if row.name.starts_with("reserved_")
                || row.tags.contains(&"Reserved")
                || row.category == Some("Reserved")
            {
                return Err(Refusal::Reserved(offset));
            }
            if row.name.contains("vendor_specific")
                || row.tags.iter().any(|tag| {
                    matches!(
                        tag.split("::").next(),
                        Some("VendorSpecific" | "CustomField")
                    )
                })
            {
                return Err(Refusal::Dedicated(DedicatedWrite::VendorSpecific));
            }
            match row.access {
                AccessKind::Rw => (),
                AccessKind::Ro => return Err(Refusal::ReadOnly(offset)),
                _ => return Err(Refusal::UnknownByte(offset)),
            }
            if !row.banked && range.bank != 0 {
                return Err(Refusal::CapabilityNotEstablished(range));
            }
            let entry = FieldEntry {
                row,
                rev: revision,
                lane: None,
                bank: range.bank,
                offset: start,
                bit_offset: bit,
                revision_probe: catalog.revision_probe.as_ref(),
                catalog: Some(catalog),
                flat_memory: flat,
            };
            if evaluate_presence(&entry, evidence, evidence.generation, evidence.epoch)
                != PresenceOutcome::Advertised
            {
                return Err(Refusal::CapabilityNotEstablished(range));
            }
            if revision.family == Family::Cmis && row.banked && revision >= Rev::CMIS_5_2 {
                // CMIS 5.2+ module global controls (5.3 Table 8-11): do not
                // treat a potentially broadcast transfer as covering one bank.
                let control = Range {
                    page: 0,
                    bank: 0,
                    offset: 26,
                    len: 1,
                    ..range
                };
                if !supplied_bytes(evidence, control, evidence.generation, evidence.epoch)
                    .is_ok_and(|value| value[0] & 0x80 == 0)
                {
                    return Err(Refusal::CapabilityNotEstablished(range));
                }
            }
            writable |= mask;
        }
    }
    if writable != u8::MAX {
        return Err(Refusal::UnknownByte(offset));
    }
    Ok(())
}

fn page03_holdoff(rev: Rev, range: Range) -> Result<Option<Duration>, ValidatedWriteRefusal> {
    if rev.family != Family::Cmis || range.page != 3 {
        return Ok(None);
    }
    // CMIS 5.0–5.4 §§8.6, 10.2.2: tWRITENV is at most 80 ms. Do not
    // borrow this bound for 3.0/4.0 (no such edition qualification here).
    if rev < Rev::CMIS_5_0 {
        return Err(ValidatedWriteRefusal::PasswordPolicyNotEstablished(
            PasswordRequirement::LegacyCmisEepromPolicy,
        ));
    }
    Ok(Some(Duration::from_millis(80)))
}

fn selector_layout(rev: Rev) -> Result<SelectorLayout, ValidatedWriteRefusal> {
    if rev.family == Family::Cmis {
        return openxcvr_cmis::read_planning::cmis_selector_layout(rev)
            .map_err(|_| ValidatedWriteRefusal::SelectorUnavailable);
    }
    // This is an edition-specific read-effect assertion for the selector
    // only. SFF-8636 v2.11 §6.2.11 / Table 6-6: byte 127 is a plain RW
    // mapping register. SFF-8472 12.5a §4.3 explicitly directs the host to
    // read back A2h:127 to verify the mapping; that read does not change it.
    let address = match rev {
        Rev::SFF8636_2_11 | Rev::SFF8636_2_12 => 0x50,
        Rev::SFF8472_12_5 => 0x51,
        _ => return Err(ValidatedWriteRefusal::SelectorUnavailable),
    };
    let read = ReadStep {
        physical_range: Range {
            address,
            page: 0,
            bank: 0,
            offset: 127,
            len: 1,
        },
        requester: ReadRequester::ExplicitClient,
        classifications: vec![ByteClassification::from_masks(
            0xff,
            0,
            0,
            0,
            &[ReadEffect::None],
            ChangeSource::Dynamic,
        )],
        declared_effects: vec![ReadEffect::None],
    };
    match rev.family {
        Family::Sff8636 => SelectorLayout::sff8636_page_only(read),
        _ => SelectorLayout::sff8472_a2h_page_only(read),
    }
    .map_err(|_| ValidatedWriteRefusal::SelectorUnavailable)
}
