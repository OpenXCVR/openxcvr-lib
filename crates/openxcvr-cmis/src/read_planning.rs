//! Bounded, passive CMIS 4.0 / 5.3 read planning over generated schema metadata.
//!
//! `CmisReadPlanner` preserves address 0x50 lower memory and bank-0 page 00h.
//! `CmisPage01ReadFootprint` separately qualifies CMIS 5.3 page-01h data and
//! names its prerequisite selection, without performing a selector change.
//! Observation classification also covers upper pages 01h and 11h without
//! extending prerequisite grants or authorizing a selector change.
//! Unknown/missing effects stay refused: RO alone never proves no effect.
use crate::generated::{
    catalog::CATALOG,
    union::{CmisLowerMemory, CmisPage00hAdministrative},
    v4_0, v5_3,
};
use openxcvr_core::{
    rev::Rev,
    selector::{SelectorLayout, SelectorRefusal},
    types::management::{
        assemble_snapshot, plan_observation, AssembleInput, AssembleRefusal, ByteClassification,
        ChangeSource, InputError, PlanObservationInput, PlanRefusal, Range, RangeClassified,
        ReadFootprint, ReadPlan, Snapshot,
    },
};

/// Family binding for the daemon's later ReadPlanningLibrary adapter.
/// No transport, device handle, clock, cache, or actuation is owned here.
#[derive(Debug, Clone)]
pub struct CmisReadPlanner {
    footprint: ReadFootprint,
}

impl CmisReadPlanner {
    /// Preserve the original CMIS 5.3 binding.
    pub fn cmis_5_3() -> Self {
        Self::for_revision(Rev::CMIS_5_3).expect("delivered revision")
    }

    /// Bind the delivered lower-memory + bank-0 page-00h footprint to one
    /// revision. Both tables use that revision's source-qualified metadata;
    /// no 5.3 read-effect authority is substituted for 4.0.
    pub fn for_revision(revision: Rev) -> Result<Self, InputError> {
        let (lower, upper_page00) = match revision {
            Rev::CMIS_4_0 => (
                v4_0::CmisLowerMemory::read_classifications(),
                v4_0::CmisPage00hAdministrative::read_classifications(),
            ),
            Rev::CMIS_5_3 => (
                CmisLowerMemory::read_classifications(),
                CmisPage00hAdministrative::read_classifications(),
            ),
            _ => return Err(InputError::UnsupportedRevision(revision)),
        };
        Ok(Self {
            footprint: ReadFootprint {
                revision,
                address: 0x50,
                lower,
                upper_page00,
            },
        })
    }

    /// Classify without revising the caller's advertised revision or range.
    pub fn classify_range(
        &self,
        revision: Rev,
        range: Range,
    ) -> Result<RangeClassified, InputError> {
        if revision != self.footprint.revision {
            return Err(InputError::UnsupportedRevision(revision));
        }
        self.footprint.classify_range(range)
    }

    /// Positively classify a proposed observation range against the actual
    /// revision's lower memory or upper Page 00h, 01h or 11h. No transfer may
    /// cross the lower/upper boundary. Unknown and reserved bytes in those
    /// windows return an explicit non-passive verdict unless qualified by
    /// the schema; unsupported addressing is uncovered.
    ///
    /// This is read-effect evidence only. The caller must still establish the
    /// module's page/bank support and confirm the selection before any I/O.
    pub fn classify_observation_range(
        &self,
        revision: Rev,
        range: Range,
    ) -> Result<RangeClassified, InputError> {
        if revision != self.footprint.revision {
            return Err(InputError::UnsupportedRevision(revision));
        }
        range.validate()?;
        if range.address != self.footprint.address || (range.offset < 128 && range.end() > 128) {
            return Ok(RangeClassified::Uncovered);
        }
        if range.page == 0 {
            return self.footprint.classify_range(range);
        }
        if range.offset < 128 {
            return Ok(RangeClassified::Uncovered);
        }
        let bytes = match (revision, range.page, range.bank) {
            (Rev::CMIS_4_0, 1, 0) => v4_0::CmisPage01hAdvertising::read_classifications(),
            (Rev::CMIS_5_3, 1, 0) => v5_3::CmisPage01hAdvertising::read_classifications(),
            (Rev::CMIS_4_0, 0x11, bank) if page11_bank_in_schema(revision, bank) => {
                v4_0::CmisPage11hLaneStatus::read_classifications()
            }
            (Rev::CMIS_5_3, 0x11, bank) if page11_bank_in_schema(revision, bank) => {
                v5_3::CmisPage11hLaneStatus::read_classifications()
            }
            _ => return Ok(RangeClassified::Uncovered),
        };
        Ok(classify_upper(&bytes, range))
    }

    /// Plan bounded, passive read-only transfers using the supplied selector
    /// statement and generation/epoch. Nothing effectful is admitted.
    pub fn plan_observation(&self, input: &PlanObservationInput) -> Result<ReadPlan, PlanRefusal> {
        plan_observation(&self.footprint, input)
    }

    /// Assemble only the supplied results of the plan's own transfers.
    pub fn assemble_snapshot(
        &self,
        input: &AssembleInput<'_>,
    ) -> Result<Snapshot, AssembleRefusal> {
        assemble_snapshot(input)
    }
}

// These two revisions use a bank-relative layout with fixed, inclusive
// maxima. Check possible banks, not the bank count of any particular module.
fn page11_bank_in_schema(revision: Rev, bank: u8) -> bool {
    CATALOG.pages.iter().any(|page| {
        page.page == 0x11
            && page.since.is_none_or(|since| revision >= since)
            && page.until.is_none_or(|until| revision < until)
            && page.bank_limits.as_ref().is_some_and(|limits| {
                !limits.count && limits.codes.iter().any(|&(_, max)| bank <= max)
            })
    })
}

fn classify_upper(bytes: &[ByteClassification; 128], range: Range) -> RangeClassified {
    let mut change_source = ChangeSource::Static;
    for offset in u32::from(range.offset)..range.end() {
        let classification = &bytes[(offset - 128) as usize];
        if let Some(reason) = classification.passive_refusal() {
            return RangeClassified::NonPassive {
                byte: offset as u8,
                reason,
            };
        }
        if classification.change_source == ChangeSource::Dynamic {
            change_source = ChangeSource::Dynamic;
        }
    }
    RangeClassified::Passive { change_source }
}

const fn byte_window(page: u8, offset: u8, len: u16) -> Range {
    Range {
        address: 0x50,
        bank: 0,
        page,
        offset,
        len,
    }
}

/// The ordered detection reads shared by CMIS 4.0 and 5.3: identity through
/// the memory-model byte, then BankSelect/PageSelect for paged modules only.
/// These are exact windows, not permission to combine or widen them.
pub const BOOTSTRAP_READ_WINDOWS: [Range; 2] = [
    byte_window(
        0,
        0,
        (CmisLowerMemory::MEMORY_MODEL_RANGE.0 + CmisLowerMemory::MEMORY_MODEL_RANGE.1) as u16,
    ),
    byte_window(0, 126, 2),
];

/// The bounded CMIS 5.3 Page 01h qualification footprint: five exact runs
/// from the Advertising schema. Kept separate from the full per-byte table
/// so new schema qualifications cannot silently expand this footprint.
/// A caller still has to qualify the requested range and confirm selection.
pub const CMIS_5_3_PAGE_01H_QUALIFICATION: [Range; 5] = [
    byte_window(1, 128, 2),
    byte_window(1, 142, 1),
    byte_window(1, 145, 3),
    byte_window(1, 150, 2),
    byte_window(1, 153, 14),
];

/// Bind the existing CMIS bank/page selector core to the actual revision's
/// qualified lower-memory BankSelect/PageSelect registers (126–127).
/// This describes the paged layout; it does not establish that a module is
/// paged, confirm a selection or authorize a selector write.
pub fn cmis_selector_layout(revision: Rev) -> Result<SelectorLayout, SelectorRefusal> {
    let planner =
        CmisReadPlanner::for_revision(revision).map_err(|_| SelectorRefusal::UnsupportedLayout)?;
    SelectorLayout::cmis_banked(revision, &planner.footprint)
}

/// What the supplied reads established about upper Page 00h.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page00hConfirmation {
    /// Flat memory fixes the upper half to Page 00h without selectors.
    FlatMemory,
    /// A paged module's selectors read back bank 0 / page 0.
    ReadbackConfirmed,
}

impl Page00hConfirmation {
    /// Stable identifier for this confirmation.
    pub const fn id(self) -> &'static str {
        match self {
            Self::FlatMemory => "flat-memory",
            Self::ReadbackConfirmed => "readback-confirmed",
        }
    }
}

/// Why the supplied reads cannot confirm Page 00h on a paged module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page00hRefusal {
    /// No selector readback was supplied.
    PagedReadbackMissing,
    /// The supplied selectors do not name bank 0 / page 0.
    PagedReadbackNotPage00h {
        /// The raw BankSelect byte.
        bank: u8,
        /// The raw PageSelect byte.
        page: u8,
    },
}

impl Page00hRefusal {
    /// Stable identifier for this refusal.
    pub const fn id(self) -> &'static str {
        match self {
            Self::PagedReadbackMissing => "paged-readback-missing",
            Self::PagedReadbackNotPage00h { .. } => "paged-readback-not-page00h",
        }
    }
}

/// Confirm upper Page 00h from supplied reads only. CMIS 4.0 and 5.3 share
/// byte 2 bit 7 (Flat_MEM) and the ordered BankSelect/PageSelect bytes.
/// A flat module ignores selector readback; a paged module requires an
/// exact `(0, 0)`. This predicate does not plan or perform a transfer.
pub fn confirm_page00h_from_reads(
    byte2: u8,
    selector_readback: Option<(u8, u8)>,
) -> Result<Page00hConfirmation, Page00hRefusal> {
    let flat = CmisLowerMemory::decode_memory_model_supplied(
        &[byte2],
        CmisLowerMemory::MEMORY_MODEL_RANGE.0,
    )
    .expect("memory_model is one supplied byte");
    if flat {
        return Ok(Page00hConfirmation::FlatMemory);
    }
    match selector_readback {
        Some((0, 0)) => Ok(Page00hConfirmation::ReadbackConfirmed),
        Some((bank, page)) => Err(Page00hRefusal::PagedReadbackNotPage00h { bank, page }),
        None => Err(Page00hRefusal::PagedReadbackMissing),
    }
}

/// CMIS 5.3 page-01h data qualification, separate from the existing lower/page-00h
/// `ReadFootprint` contract. Only generated, positively qualified bytes pass.
/// This is not evidence that a module implements paged memory or this page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmisPage01ReadFootprint {
    bytes: [ByteClassification; 128],
}

/// An exact passive data read and its prerequisite selection, not an executable
/// selector transaction. The caller must use the selector core under continuous
/// exclusion and the current generation/epoch, and obtain data permission before
/// issuing `read`. No selector write or consumer admission is delivered here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmisPage01ReadPlan {
    /// Must be confirmed by the selector core before issuing the data read.
    pub required_selection: openxcvr_core::types::management::Selection,
    /// The exact qualified data range, never a selector operation or wider read.
    pub read: openxcvr_core::types::management::ReadStep,
}

impl CmisPage01ReadFootprint {
    /// Bind only the independently source-qualified revision, never a decoder's
    /// broad field applicability or another revision's read-effect metadata.
    pub fn for_revision(revision: Rev) -> Result<Self, InputError> {
        if revision != Rev::CMIS_5_3 {
            return Err(InputError::UnsupportedRevision(revision));
        }
        Ok(Self {
            bytes: v5_3::CmisPage01hAdvertising::read_classifications(),
        })
    }

    /// Classify exact upper-page addressing. Wrong banks/pages/addresses and
    /// ranges including lower memory are uncovered, not normalized or widened.
    pub fn classify_range(&self, range: Range) -> Result<RangeClassified, InputError> {
        range.validate()?;
        if range.address != 0x50 || range.bank != 0 || range.page != 1 || range.offset < 128 {
            return Ok(RangeClassified::Uncovered);
        }
        Ok(classify_upper(&self.bytes, range))
    }

    /// Supply one exact passive read and name the selection the caller must
    /// establish. This does not claim selection is already confirmed. Unlike
    /// `plan_observation`, it does not assemble transfers or carry a stamp;
    /// the acquisition owner must bind execution to its current boundary.
    pub fn plan_range(&self, range: Range) -> Result<CmisPage01ReadPlan, PlanRefusal> {
        use openxcvr_core::types::management::{ReadEffect, ReadRequester, ReadStep, Selection};
        match self.classify_range(range) {
            Ok(RangeClassified::Passive { .. }) => {}
            Ok(RangeClassified::NonPassive { byte, reason }) => {
                return Err(PlanRefusal::NonPassive { byte, reason })
            }
            Ok(RangeClassified::Uncovered) => return Err(PlanRefusal::Uncovered { range }),
            Err(_) => return Err(PlanRefusal::MalformedRange(range)),
        }
        Ok(CmisPage01ReadPlan {
            required_selection: Selection {
                address: range.address,
                bank: range.bank,
                page: range.page,
            },
            read: ReadStep {
                physical_range: range,
                requester: ReadRequester::PassiveInspection,
                classifications: self.bytes
                    [usize::from(range.offset - 128)..(range.end() - 128) as usize]
                    .to_vec(),
                declared_effects: vec![ReadEffect::None],
            },
        })
    }
}
