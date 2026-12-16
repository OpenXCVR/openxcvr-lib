//! Pure SFF-8636 raw read planning over supplied module evidence. No I/O.
//!
//! This ports the page geometry from kmod `plugins/sff8636/probe.c`'s
//! `sff8636_module_caps` and the byte-127-only selection in `core/io.c`.
//! The plug-in's "mandatory 03h" applies only to paged modules: Rev 2.11/2.12
//! §6.1 and Table 6-3 say Flat_mem = 0 advertises 03h; it has no bit in the
//! Options byte. Table 6-22 advertises 01h, 02h and 20h/21h, but 01h is
//! reserved (§6.1) and 22h has no advertisement (Rev 2.12 §7). Unlike the
//! kernel's usual select-and-read path, this plan requires exact byte-127
//! readback every time it establishes selection. The device can revert to
//! 00h on an unsupported Page Select write (§§6.1, 6.2.11). No upper data
//! writes are added.

use crate::raw::{
    preflight_with_sff8636_evidence, raw_refusal, sff8636_is_paged, Purpose, RawRefusal, RawRegion,
    RawRequest, RawTarget, RefusalReason, UnsupportedCell, MAX_RANGES,
};
use openxcvr_core::{
    rev::{Family, Rev},
    selector::SelectorLayout,
    types::management::{ReadEffect, ReadRequester, ReadStep, Selection},
};
use openxcvr_sff8636::read_planning::sff8636_selector_layout;

/// One effect or selector prerequisite in a raw read plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawReadStep {
    /// Before reading data, use the selector core with this layout and
    /// obtain `DataPermission::Granted(expected)` under continuous exclusion
    /// at the current module generation/epoch. A write ACK is not proof.
    ConfirmSelection {
        /// The bank-zero selection whose page must read back exactly.
        expected: Selection,
        /// The page-only layout to pass to the selector core.
        layout: SelectorLayout,
    },
    /// Acquire exactly the requested data with no widening or coalescing.
    Read(ReadStep),
}

/// Preflight and plan raw reads in caller order for SFF-8636. Supply Lower:2
/// and, for optionally advertised pages, Upper Page 00h:195 from the current
/// module and generation/epoch. The caller must acquire status with its
/// startup acknowledgment effect admitted, and acquire options only after
/// establishing Page 00h. Neither prerequisite read is executed or implied
/// here. Missing options do not advertise a page; flat memory allows only
/// Lower and Upper Page 00h. Page support alone cannot qualify the data bytes.
///
/// The caller owns transfer admission, expiry, fencing and selector state.
/// Use `selector_plan`, `selector_begin` and `selector_complete` to settle
/// each `ConfirmSelection` before the following `Read` steps. If confirmation
/// fails or exclusion is lost, do not dispatch dependent reads. No partial
/// plan escapes on preflight refusal. Paged confirmation is supported for
/// Rev 2.11 and 2.12 only; an upper read (even Page 00h) on an older paged
/// revision is refused with [`UnsupportedCell::Page`]. This path does not
/// admit upper-memory writes.
pub fn plan_sff8636_raw_read(
    revision: Rev,
    targets: &[RawTarget],
    status: u8,
    page00_options: Option<u8>,
) -> Result<Vec<RawReadStep>, RawRefusal> {
    let refuse = |reason| raw_refusal(revision, Purpose::Read, targets.len(), reason);
    if targets.len() > MAX_RANGES {
        return Err(refuse(RefusalReason::TooManyRanges));
    }
    if revision.family != Family::Sff8636 {
        return Err(refuse(RefusalReason::Unsupported(UnsupportedCell::Family)));
    }
    let regions: Vec<_> = targets
        .iter()
        .map(|&target| RawRegion {
            target,
            write_bytes: None,
        })
        .collect();
    let description = preflight_with_sff8636_evidence(
        &RawRequest {
            revision,
            purpose: Purpose::Read,
            regions: &regions,
        },
        Some((status, page00_options)),
    )?;
    let mut previous = None;
    let mut steps = Vec::new();
    let paged = sff8636_is_paged(status);
    for target in description.targets() {
        let range = target.target().range;
        let expected = target.target().selection();
        if paged && range.offset >= 128 && previous != Some(expected) {
            let layout = sff8636_selector_layout(revision)
                .map_err(|_| refuse(RefusalReason::ReadEffectNotAdmitted))?;
            steps.push(RawReadStep::ConfirmSelection { expected, layout });
            previous = Some(expected);
        }
        steps.push(RawReadStep::Read(ReadStep {
            physical_range: range,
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
        }));
    }
    Ok(steps)
}
