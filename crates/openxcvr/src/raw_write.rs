//! Pure raw-WRITE execution plan over a validated `Purpose::Write` description.
//!
//! This module plans, never acts: it returns ordered planned effects for the
//! daemon's write owner to execute; no transport, clock, cache, selector
//! transition, retry loop, checksum or password is owned or implied here.
//! It serves the raw `--write` parity target (`xcvr-tools --write-raw`):
//! write exactly the requested bytes, read the same range back, and classify
//! the readback as STORED / MISMATCH / READFAIL — never computing a checksum,
//! entering a password, or selecting pages itself.
//!
//! The input description already guarantees byte-level confidentiality and
//! a passive same-range readback; it is not standard write permission.
//! The owner checks actual page/bank support, rules out bank broadcast for
//! banked writes, and establishes the selection named by each
//! `ConfirmSelection` before its following data transfers.
//! No selector write is part of this plan. The first prerequisite is also
//! exposed as `required_selection`. For a vector spanning selections, an
//! exact readback barrier is repeated whenever the selection changes.
//! Writes preserve request order; verification reads preserve that same order.
//! Every write has a covered-range invalidation and an unconfirmed step is
//! terminal-uncertain, not retried. Payloads stay borrowed; Debug exposes only
//! counts for the opaque bytes.
//! SFF writes and CMIS lower-memory writes (`offset < 128`) stay in unselected
//! memory and have no `ConfirmSelection` step; CMIS upper-memory writes
//! (`offset >= 128`, including Upper Page 00h) always confirm `[bank, page]`
//! via bytes 126–127.
//!
//! # Execution boundary
//!
//! A plan is not proof of safe execution. Reading 126–127 does not by itself
//! prevent a write to the wrong page: the executor must compare the result with
//! `expected` and hold exclusive, generation-fenced ownership of the module from
//! that read through the last verify read. Nothing retries or corrects the
//! selector, and an unconfirmed step follows the plan's terminal-uncertain
//! decision. Applied writes cannot be undone, so outcomes split three ways:
//!
//! - **Zero data writes, definite.** A confirmation before the first write
//!   that completes with a value
//!   other than `expected`, completes short or completes with a read failure
//!   ends the operation. So does a fence, ownership loss or cancellation seen
//!   before any step is dispatched, or after the confirmation completes and
//!   before the first data write is dispatched.
//! - **Zero data writes, uncertain.** A dispatched confirmation before the
//!   first write that is
//!   unconfirmed (timeout, unknown transport outcome, or ownership lost or the
//!   operation cancelled while it is outstanding) is uncertain; the executor
//!   states that no data write was dispatched.
//! - **Uncertain after a data write.** From the first data write dispatch on,
//!   failed selection confirmation, ownership loss, cancellation, timeout or
//!   an unknown transport outcome stops
//!   the remaining steps, keeps the known progress, reports uncertain and never
//!   replays.
//!
//! [`RawWriteVerdict::ReadFailure`] applies only when the verify read completed
//! with a definite failure ([`RawReadback::Failed`]); a verify read that timed
//! out or was lost is uncertain, not a read failure.
use crate::raw::{Purpose, RawDescription, TargetDescription, WriteBytes};
use openxcvr_cmis::generated::catalog::read_classification_table;
use openxcvr_core::{
    rev::{Family, Rev},
    types::management::{
        operations::RetryDecision, ActuationOutcome, Invalidation, Range, ReadEffect,
        ReadRequester, ReadStep, Selection,
    },
};

/// One planned effect, in execution order. No selector-transition variant
/// exists: the owner establishes the selection and the step confirms it.
#[derive(Debug, Clone)]
pub enum RawWriteStep<'a> {
    /// Before following data transfers, the serialized selector owner must
    /// establish this target and confirm the fresh read equals `expected`.
    ConfirmSelection {
        /// The selector-confirmation read to execute.
        read: ReadStep,
        /// The selector bytes the read must equal.
        expected: [u8; 2],
    },
    /// Write exactly `bytes` to `range`; no widening, no chunking.
    Write {
        /// The range to write.
        range: Range,
        /// The exact bytes to write.
        bytes: WriteBytes<'a>,
    },
    /// Read `range` back; classify with [`classify_readback`] or
    /// [`RawWritePlan::verdict`].
    VerifyRead {
        /// The readback read to execute.
        read: ReadStep,
        /// The bytes the readback must return.
        expected: WriteBytes<'a>,
    },
}

/// Ordered planned effects for one exclusive daemon operation, plus the
/// operation-end rows its write owner already consumes for vendor programming.
#[derive(Debug, Clone)]
pub struct RawWritePlan<'a> {
    /// The revision the plan was validated for.
    pub revision: Rev,
    /// The initial selection required by the first step. Subsequent
    /// `ConfirmSelection` steps name any further prerequisites.
    /// For SFF this names unselected memory at the one admitted address.
    pub required_selection: Selection,
    /// The ordered effects to execute.
    pub steps: Vec<RawWriteStep<'a>>,
    /// Cache invalidations for the daemon to apply at operation end, even on
    /// failure or uncertainty: one `Covered` per written range. No password
    /// pin is named because no password is written.
    pub invalidations: Vec<Invalidation>,
    /// One cadence-row decision per step, in step order: every decision is
    /// terminal Uncertain, so an unconfirmed step is never retried or continued.
    pub unconfirmed_step_retries: Vec<RetryDecision>,
}

/// What the executor reports for one verify read. A failed read carries no
/// byte count: the actual count stays unknown, never guessed or padded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawReadback<'a> {
    /// Confirmed readback bytes. A length other than the written count is a
    /// short (or otherwise inexact) read.
    Bytes(&'a [u8]),
    /// The read failed.
    Failed,
}

/// Pure verdict for one verify readback, matching the raw-write parity
/// reporting: STORED, MISMATCH (with differing offsets), or READFAIL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawWriteVerdict {
    /// The exact range came back with every requested byte stored.
    Stored,
    /// The exact range came back; the listed absolute offsets differ.
    Mismatch {
        /// The absolute offsets whose bytes differ.
        differing_offsets: Vec<u8>,
    },
    /// The readback length is not the written count; `actual` is what came back.
    ShortRead {
        /// The byte count that actually came back.
        actual: usize,
    },
    /// The read failed. Whether or how many bytes returned stays unknown.
    ReadFailure,
}

/// Why no plan was returned. Refusals carry no bytes and no partial plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RawWritePlanRefusal {
    /// The description is not a write description.
    #[error("raw-write plans require a Purpose::Write description")]
    PurposeNotWrite,
    /// The payload count differs from the description's target count.
    #[error("write payload count differs from the description's target count")]
    PayloadCount,
    /// A payload's length differs from its target range.
    #[error("write payload length differs from its target range")]
    PayloadLength,
    /// Two write targets overlap.
    #[error("overlapping write targets: verification cannot demand contradictory bytes")]
    OverlappingTargets,
}

/// Read only the selector registers of the CMIS revision preflight admitted.
fn cmis_selector_read_step(revision: Rev, address: u8) -> ReadStep {
    let lower = read_classification_table(revision, "CmisLowerMemory")
        .expect("admitted CMIS revision has a lower-memory table")();
    debug_assert!(lower[126..128].iter().all(|byte| byte.is_qualified_none()));
    ReadStep {
        physical_range: Range {
            address,
            bank: 0,
            page: 0,
            offset: 126,
            len: 2,
        },
        requester: ReadRequester::ExplicitClient,
        classifications: lower[126..128].to_vec(),
        declared_effects: vec![ReadEffect::None],
    }
}

/// Same-range verify read using the metadata the preflight already admitted.
fn verify_read_step(target: &TargetDescription) -> ReadStep {
    ReadStep {
        physical_range: target.target().range,
        requester: ReadRequester::ExplicitClient,
        classifications: target
            .bytes()
            .iter()
            .map(|byte| {
                byte.read
                    .clone()
                    .expect("preflight required positive read qualification")
            })
            .collect(),
        declared_effects: vec![ReadEffect::None],
    }
}

fn cmis_require_selection<'a>(
    revision: Rev,
    range: Range,
    selection: Selection,
    previous: &mut Option<Selection>,
    steps: &mut Vec<RawWriteStep<'a>>,
) {
    // Lower memory (0..128) is always directly addressed regardless of
    // BankSelect/PageSelect, whereas any upper-memory access (offset >= 128,
    // including Upper Page 00h per dec:upper-00h-is-upper-memory) requires
    // exact [bank, page] confirmation via bytes 126–127 (dec:paired-selector).
    if revision.family == Family::Cmis && range.offset >= 128 && *previous != Some(selection) {
        steps.push(RawWriteStep::ConfirmSelection {
            read: cmis_selector_read_step(revision, selection.address),
            expected: [selection.bank, selection.page],
        });
        *previous = Some(selection);
    }
}

/// Construct the exact write effect shared by already-admitted raw and
/// schema control plans. Admission and verification are owned by the caller.
pub(crate) fn exact_write(
    range: Range,
    bytes: WriteBytes<'_>,
) -> Result<RawWriteStep<'_>, RawWritePlanRefusal> {
    if bytes.len() != usize::from(range.len) {
        return Err(RawWritePlanRefusal::PayloadLength);
    }
    Ok(RawWriteStep::Write { range, bytes })
}

/// Plan a raw write from a validated `Purpose::Write` description plus the
/// payloads supplied again beside it (descriptions never retain payload bytes).
///
/// Refuses, before any step exists, a read description, a payload count that
/// differs from the description's target count, a payload length that differs
/// from its target range, and overlapping targets — two writes to the same
/// byte would demand contradictory verification bytes. Every refusal is
/// all-or-nothing: no partial plan or step list escapes.
pub fn plan_raw_write<'a>(
    description: &RawDescription,
    payloads: &[WriteBytes<'a>],
) -> Result<RawWritePlan<'a>, RawWritePlanRefusal> {
    use RawWritePlanRefusal as Refusal;
    if description.purpose() != Purpose::Write {
        return Err(Refusal::PurposeNotWrite);
    }
    let targets = description.targets();
    if payloads.len() != targets.len() {
        return Err(Refusal::PayloadCount);
    }
    for (target, payload) in targets.iter().zip(payloads) {
        if payload.len() != usize::from(target.target().range.len) {
            return Err(Refusal::PayloadLength);
        }
    }
    for (index, target) in targets.iter().enumerate() {
        let range = target.target().range;
        for prior in &targets[..index] {
            let prior = prior.target().range;
            if prior.address == range.address
                && prior.bank == range.bank
                && prior.page == range.page
                && u32::from(prior.offset) < range.end()
                && u32::from(range.offset) < prior.end()
            {
                return Err(Refusal::OverlappingTargets);
            }
        }
    }
    let required_selection = targets[0].target().selection();
    let mut steps = Vec::new();
    let mut previous = None;
    let revision = description.revision();
    for (target, payload) in targets.iter().zip(payloads) {
        let range = target.target().range;
        cmis_require_selection(
            revision,
            range,
            target.target().selection(),
            &mut previous,
            &mut steps,
        );
        steps.push(exact_write(range, *payload)?);
        if revision.family == Family::Cmis && range.offset < 128 {
            // Do not carry a prior upper selection confirmation across a
            // lower-memory write; subsequent upper writes/verify reads must
            // re-confirm [bank, page] via bytes 126–127 (dec:paired-selector).
            previous = None;
        }
    }
    for (target, payload) in targets.iter().zip(payloads) {
        cmis_require_selection(
            revision,
            target.target().range,
            target.target().selection(),
            &mut previous,
            &mut steps,
        );
        steps.push(RawWriteStep::VerifyRead {
            read: verify_read_step(target),
            expected: *payload,
        });
    }
    let invalidations = targets
        .iter()
        .map(|target| Invalidation::Covered(target.target().range))
        .collect();
    let unconfirmed_step_retries = steps
        .iter()
        .map(|_| {
            RetryDecision::Terminal(ActuationOutcome::Uncertain {
                reason: "step-unconfirmed".into(),
            })
        })
        .collect();
    Ok(RawWritePlan {
        revision: description.revision(),
        required_selection,
        steps,
        invalidations,
        unconfirmed_step_retries,
    })
}

/// Classify one verify readback against the bytes that were written.
///
/// `expected` is the exact written byte sequence at `range`; plan steps carry
/// both, so a verdict is always computed over a consistent pair. Bytes are
/// compared here and nowhere else: a readback that fails reports no count
/// (unknown stays unknown), an inexact length carries its actual count, and
/// an exact-length readback names every differing absolute offset.
pub fn classify_readback(
    range: Range,
    expected: &[u8],
    readback: RawReadback<'_>,
) -> RawWriteVerdict {
    if range.validate().is_err() || expected.len() != usize::from(range.len) {
        return RawWriteVerdict::ReadFailure;
    }
    let actual = match readback {
        RawReadback::Failed => return RawWriteVerdict::ReadFailure,
        RawReadback::Bytes(actual) => actual,
    };
    if actual.len() != expected.len() {
        return RawWriteVerdict::ShortRead {
            actual: actual.len(),
        };
    }
    let mut differing_offsets = Vec::new();
    for (index, (written, read)) in expected.iter().zip(actual).enumerate() {
        if written != read {
            let Some(offset) = u8::try_from(index)
                .ok()
                .and_then(|i| range.offset.checked_add(i))
            else {
                return RawWriteVerdict::ReadFailure;
            };
            differing_offsets.push(offset);
        }
    }
    if differing_offsets.is_empty() {
        RawWriteVerdict::Stored
    } else {
        RawWriteVerdict::Mismatch { differing_offsets }
    }
}

impl RawWritePlan<'_> {
    /// Classify the readback of the `target_index`-th verify read (targets in
    /// description order). A target index with no verify step answers `None`,
    /// never an inferred verdict.
    pub fn verdict(
        &self,
        target_index: usize,
        readback: RawReadback<'_>,
    ) -> Option<RawWriteVerdict> {
        self.steps
            .iter()
            .filter_map(|step| match step {
                RawWriteStep::VerifyRead { read, expected } => {
                    Some((read.physical_range, expected.expose()))
                }
                _ => None,
            })
            .nth(target_index)
            .map(|(range, expected)| classify_readback(range, expected, readback))
    }
}
