//! SFF cells use R1's whole-request confidentiality and readback rules.
use openxcvr::{
    core::{rev::Rev, types::management::Range},
    raw::{
        classify_target, preflight, support_cell, AddressModel, ByteClass, Purpose, RawRegion,
        RawRequest, RawTarget, RefusalReason, UnsupportedCell, WriteBytes,
    },
    raw_write::{plan_raw_write, RawWriteStep},
};

fn target(model: AddressModel, address: u8, offset: u8, len: u16) -> RawTarget {
    RawTarget {
        model,
        range: Range {
            address,
            bank: 0,
            page: 0,
            offset,
            len,
        },
    }
}

fn preflight_for(
    revision: Rev,
    purpose: Purpose,
    targets: &[RawTarget],
) -> Result<openxcvr::raw::RawDescription, openxcvr::raw::RawRefusal> {
    let bytes = [0x5a; 256];
    let regions: Vec<_> = targets
        .iter()
        .map(|&target| RawRegion {
            target,
            write_bytes: (purpose == Purpose::Write)
                .then(|| WriteBytes::new(&bytes[..usize::from(target.range.len)])),
        })
        .collect();
    preflight(&RawRequest {
        revision,
        purpose,
        regions: &regions,
    })
}

#[test]
fn sff_matrix_accepts_only_catalogued_cells_at_bank_zero() {
    use AddressModel::*;
    for (rev, models) in [
        (Rev::SFF8636_2_11, &[Sff8636][..]),
        (Rev::SFF8636_2_12, &[Sff8636][..]),
        (Rev::SFF8472_12_5, &[Sff8472A0, Sff8472A2][..]),
    ] {
        for model in [Cmis, Sff8636, Sff8472A0, Sff8472A2, Unknown(5)] {
            assert_eq!(
                support_cell(rev, model, 0, 0).is_ok(),
                models.contains(&model)
            );
        }
        for &model in models {
            for bank in 0..=255 {
                for page in 0..=255 {
                    assert_eq!(
                        support_cell(rev, model, bank, page).is_ok(),
                        bank == 0
                            && (page == 0
                                || (model == Sff8636 && matches!(page, 0x02 | 0x03 | 0x20 | 0x21))),
                        "{rev:?} {model:?} {bank}/{page:02x}h"
                    );
                }
            }
            assert_eq!(
                support_cell(Rev { minor: 255, ..rev }, model, 0, 0),
                Err(UnsupportedCell::Revision)
            );
        }
    }
}

#[test]
fn qualified_sff_ranges_get_exact_read_and_write_plans_without_cmis_selectors() {
    for (rev, t, address) in [
        (
            Rev::SFF8636_2_11,
            target(AddressModel::Sff8636, 0x50, 34, 1),
            0x50,
        ),
        (
            Rev::SFF8472_12_5,
            target(AddressModel::Sff8472A0, 0xa0, 94, 1),
            0x50,
        ),
        (
            Rev::SFF8472_12_5,
            target(AddressModel::Sff8472A2, 0xa2, 95, 1),
            0x51,
        ),
    ] {
        let canonical = t.canonical().unwrap().range;
        assert_eq!(canonical.address, address);
        let desc = preflight_for(rev, Purpose::Read, &[t]).unwrap();
        assert_eq!(desc.read_intent().unwrap().exact_ranges, [canonical]);
        let desc = preflight_for(rev, Purpose::Write, &[t]).unwrap();
        let plan = plan_raw_write(&desc, &[WriteBytes::new(&[0x5a])]).unwrap();
        assert_eq!(plan.required_selection.address, address);
        let [RawWriteStep::Write { range, .. }, RawWriteStep::VerifyRead { read, .. }] =
            &plan.steps[..]
        else {
            panic!("unexpected plan: {plan:?}");
        };
        assert_eq!(*range, canonical);
        assert_eq!(read.physical_range, canonical);
        assert_eq!(
            read.classifications[0],
            *desc.targets()[0].bytes()[0].read.as_ref().unwrap()
        );
    }
}

#[test]
fn sff_refusals_are_closed_whole_request_and_do_not_borrow_a0_metadata_for_a2() {
    use AddressModel::*;
    use RefusalReason::*;
    for (rev, good, bad, purpose, reason) in [
        (
            Rev::SFF8636_2_11,
            target(Sff8636, 0x50, 34, 1),
            target(Sff8636, 0x50, 118, 3),
            Purpose::Read,
            SecretOrWriteOnly,
        ),
        (
            Rev::SFF8636_2_11,
            target(Sff8636, 0x50, 34, 1),
            target(Sff8636, 0x50, 127, 2),
            Purpose::Read,
            WindowCrossing,
        ),
        (
            Rev::SFF8636_2_11,
            target(Sff8636, 0x50, 34, 1),
            target(Sff8636, 0x50, 2, 1),
            Purpose::Read,
            UnknownCoverage,
        ),
        (
            Rev::SFF8636_2_11,
            target(Sff8636, 0x50, 34, 1),
            target(Sff8636, 0x50, 127, 1),
            Purpose::Write,
            ControlOrCommand,
        ),
        (
            Rev::SFF8472_12_5,
            target(Sff8472A0, 0x50, 94, 1),
            target(Sff8472A2, 0x50, 95, 1),
            Purpose::Read,
            AddressModelMismatch,
        ),
        (
            Rev::SFF8472_12_5,
            target(Sff8472A0, 0x50, 94, 1),
            target(Sff8472A2, 0x51, 92, 1),
            Purpose::Read,
            UnknownCoverage,
        ),
        (
            Rev::SFF8472_12_5,
            target(Sff8472A0, 0x50, 94, 1),
            target(Sff8472A2, 0x51, 96, 2),
            Purpose::Read,
            UnknownCoverage,
        ),
        (
            Rev::SFF8472_12_5,
            target(Sff8472A2, 0x51, 95, 1),
            target(Sff8472A2, 0x51, 127, 1),
            Purpose::Write,
            ControlOrCommand,
        ),
    ] {
        let refused = preflight_for(rev, purpose, &[good, bad]).unwrap_err();
        assert_eq!(refused.reason(), reason, "{bad:?}");
        assert!(refused.audit().targets().is_none());
    }
}

#[test]
fn sff_upper_write_refuses_the_whole_request_and_redacts_audit() {
    let rev = Rev::SFF8636_2_11;
    let lower = target(AddressModel::Sff8636, 0x50, 34, 1);
    // Upper 00h is a supported cell and byte 220 has qualified passive
    // metadata (page-00h-upper-administrative-part-04.yaml:12–17).
    // Raw semantic coverage is partial, but the write must report the
    // upper-window guard, not fall through to the coverage refusal.
    let upper = target(AddressModel::Sff8636, 0x50, 220, 1);
    assert_eq!(support_cell(rev, upper.model, 0, 0), Ok(()));
    let desc = classify_target(rev, upper).unwrap();
    assert!(desc.bytes()[0].read.as_ref().unwrap().is_qualified_none());
    preflight_for(rev, Purpose::Write, &[lower]).unwrap();
    let refused = preflight_for(rev, Purpose::Write, &[lower, upper]).unwrap_err();
    assert_eq!(
        refused.reason(),
        RefusalReason::Unsupported(UnsupportedCell::Page)
    );
    let audit = refused.audit();
    assert_eq!(audit.revision(), rev);
    assert_eq!(audit.purpose(), Purpose::Write);
    assert_eq!(audit.range_count(), 2);
    assert!(audit.targets().is_none());
}

#[test]
fn sff8472_raw_vectors_preserve_both_addresses_but_writes_need_one_address() {
    let rev = Rev::SFF8472_12_5;
    let regions = [
        target(AddressModel::Sff8472A2, 0xa2, 95, 1),
        target(AddressModel::Sff8472A0, 0xa0, 94, 1),
    ];
    let plan = preflight_for(rev, Purpose::Read, &regions).unwrap();
    assert_eq!(
        plan.read_intent().unwrap().exact_ranges,
        regions.map(|t| t.canonical().unwrap().range)
    );
    let refused = preflight_for(rev, Purpose::Write, &regions).unwrap_err();
    assert_eq!(
        refused.reason(),
        RefusalReason::Unsupported(UnsupportedCell::AddressModel)
    );
    assert!(refused.audit().targets().is_none());
}

fn upper(page: u8, offset: u8, len: u16) -> RawTarget {
    let mut t = target(AddressModel::Sff8636, 0x50, offset, len);
    t.range.page = page;
    t
}

fn paged_read(
    revision: Rev,
    targets: &[RawTarget],
    status: u8,
    options: Option<u8>,
) -> Result<Vec<openxcvr::raw_read::RawReadStep>, openxcvr::raw::RawRefusal> {
    openxcvr::raw_read::plan_sff8636_raw_read(revision, targets, status, options)
}

#[test]
fn sff8636_advertised_page03_selects_confirms_then_reads() {
    use openxcvr::core::{
        selector::{
            selector_begin, selector_complete, selector_plan, DataPermission, ReadbackPurpose,
            SelectorResult, SelectorState, SelectorStep, SelectorSuppliedResult,
        },
        types::management::{
            ActuationOutcome, CacheEpoch, ModuleGeneration, OperationId, RangeOutcome,
        },
    };
    use openxcvr::raw_read::RawReadStep;
    let t = upper(3, 128, 2);
    for revision in [Rev::SFF8636_2_11, Rev::SFF8636_2_12] {
        let steps = paged_read(revision, &[t], 0x02, None).unwrap();
        let [RawReadStep::ConfirmSelection { expected, layout }, RawReadStep::Read(data)] =
            &steps[..]
        else {
            panic!("not a confirm-before-data plan: {steps:?}");
        };
        assert_eq!(*expected, t.selection());
        assert_eq!(
            *layout,
            openxcvr_sff8636::read_planning::sff8636_selector_layout(revision).unwrap()
        );
        let state = SelectorState::new(ModuleGeneration(1), CacheEpoch(0));
        let plan = selector_plan(&state, *expected, layout, OperationId(1)).unwrap();
        let mut state = selector_begin(&state, &plan);
        let selector = target(AddressModel::Sff8636, 0x50, 127, 1).range;
        for (purpose, result, permission) in [
            (
                Some(ReadbackPurpose::Initial),
                SelectorResult::Read(RangeOutcome::Bytes(vec![0])),
                DataPermission::Denied,
            ),
            (
                None,
                SelectorResult::Write(ActuationOutcome::Confirmed),
                DataPermission::Denied,
            ),
            (
                Some(ReadbackPurpose::Verification),
                SelectorResult::Read(RangeOutcome::Bytes(vec![3])),
                DataPermission::Granted(*expected),
            ),
        ] {
            let pending = state.pending().unwrap();
            match (purpose, pending.step) {
                (Some(expected), SelectorStep::Readback { purpose, read }) => {
                    assert_eq!(purpose, expected);
                    assert_eq!(read.physical_range, selector);
                    assert!(read.classifications[0].is_qualified_none());
                }
                (None, SelectorStep::Write { range, value: 3 }) => assert_eq!(range, selector),
                other => panic!("unexpected selector step: {other:?}"),
            }
            if purpose == Some(ReadbackPurpose::Verification) {
                // Unsupported selection falls back to Page 00h even after
                // a successful write transfer. The readback must veto data.
                let fallback = selector_complete(
                    &state,
                    &SelectorSuppliedResult {
                        stamp: pending.stamp,
                        result: SelectorResult::Read(RangeOutcome::Bytes(vec![0])),
                    },
                );
                assert_eq!(fallback.data_permission, DataPermission::Denied);
                assert!(fallback.state.pending().is_none());
            }
            let outcome = selector_complete(
                &state,
                &SelectorSuppliedResult {
                    stamp: pending.stamp,
                    result,
                },
            );
            assert_eq!(outcome.data_permission, permission);
            state = outcome.state;
        }
        assert!(state.pending().is_none());
        assert_eq!(data.physical_range, t.range);
        assert!(data
            .classifications
            .iter()
            .all(|byte| byte.is_qualified_none()));
    }
}

#[test]
fn sff8636_flat_unadvertised_and_unqualified_requests_fail_closed() {
    use RefusalReason::*;
    let rev = Rev::SFF8636_2_12;
    let page = Unsupported(UnsupportedCell::Page);
    let lower = target(AddressModel::Sff8636, 0x50, 34, 1);
    let t = upper(3, 128, 2);
    let page02 = upper(2, 128, 2);
    for (revision, target, status, options, reason) in [
        (rev, t, 0x06, Some(0xff), page), // Flat even with all options set.
        (rev, page02, 0x02, Some(0x40), page), // Bit 6 is Page 01h, not 02h.
        (rev, page02, 0x02, None, page),
        (rev, page02, 0x02, Some(0x80), ReadEffectNotAdmitted),
        (rev, upper(0x22, 128, 2), 0x02, Some(0xff), page),
        (rev, upper(3, 136, 1), 0x02, None, UnknownCoverage),
        (Rev::SFF8636_2_8, t, 0x02, None, page),
    ] {
        let refusal = paged_read(revision, &[lower, target], status, options).unwrap_err();
        assert_eq!(refusal.reason(), reason, "{target:?}");
        assert!(refusal.audit().targets().is_none());
    }
    for purpose in [Purpose::Read, Purpose::Write] {
        let refusal = preflight_for(rev, purpose, &[t]).unwrap_err();
        assert_eq!(refusal.reason(), page);
    }
}

#[test]
fn sff8636_advertised_optional_pages_admit_no_raw_bytes() {
    use RefusalReason::*;
    // Rev 2.11/2.12 Table 6-22: bit 7 advertises 02h; bit 0 advertises 20h/21h.
    // Advertisement reaches the byte gate but supplies no byte qualification.
    for rev in [Rev::SFF8636_2_11, Rev::SFF8636_2_12] {
        for (page, offset, options, reason) in [
            (0x02, 128, 0x80, ReadEffectNotAdmitted),
            (0x20, 152, 0x01, ReadEffectNotAdmitted),
            (0x21, 128, 0x01, ReadEffectNotAdmitted),
        ] {
            let t = upper(page, offset, 2);
            assert_eq!(
                paged_read(rev, &[t], 0x02, Some(0)).unwrap_err().reason(),
                Unsupported(UnsupportedCell::Page)
            );
            let refusal = paged_read(rev, &[t], 0x02, Some(options)).unwrap_err();
            assert_eq!(refusal.reason(), reason, "{rev:?} {t:?}");
            assert!(refusal.audit().targets().is_none());
            for offset in 128..=255 {
                let t = upper(page, offset, 1);
                let reason = paged_read(rev, &[t], 0x02, Some(options))
                    .unwrap_err()
                    .reason();
                assert!(
                    matches!(reason, ReadEffectNotAdmitted | UnknownCoverage),
                    "{rev:?} {t:?}: {reason:?}"
                );
            }
        }
    }
}

#[test]
fn sff8636_paged_2_8_upper_page00_refuses_unsupported_selection() {
    let rev = Rev::SFF8636_2_8;
    let t = upper(0, 220, 1);
    assert_eq!(support_cell(rev, t.model, 0, 0), Ok(()));
    let refusal = paged_read(rev, &[t], 0x02, None).unwrap_err();
    assert_eq!(
        refusal.reason(),
        RefusalReason::Unsupported(UnsupportedCell::Page)
    );
    assert!(refusal.audit().targets().is_none());
    // Flat and evidence-free preflight still reach the ordinary byte gate.
    assert_eq!(
        paged_read(rev, &[t], 0x06, None).unwrap_err().reason(),
        RefusalReason::UnknownCoverage
    );
    assert_eq!(
        preflight_for(rev, Purpose::Read, &[t])
            .unwrap_err()
            .reason(),
        RefusalReason::UnknownCoverage
    );
}

#[test]
fn sff8636_vector_keeps_lower_reads_independent_and_does_not_widen() {
    use openxcvr::raw_read::RawReadStep::{ConfirmSelection, Read};
    let rev = Rev::SFF8636_2_12;
    let p3 = upper(3, 128, 2);
    let lower = target(AddressModel::Sff8636, 0x50, 34, 1);
    let steps = paged_read(rev, &[p3, lower, p3], 0x02, None).unwrap();
    let [ConfirmSelection { expected, .. }, Read(a), Read(b), Read(c)] = &steps[..] else {
        panic!("unexpected plan: {steps:?}");
    };
    assert_eq!(*expected, p3.selection());
    assert_eq!(
        [a, b, c].map(|r| r.physical_range),
        [p3, lower, p3].map(|t| t.range)
    );
    let flat_steps = paged_read(rev, &[lower], 0x06, None).unwrap();
    assert!(matches!(&flat_steps[..], [Read(r)] if r.physical_range == lower.range));
}

#[test]
fn sff8636_page_options_window_is_qualified_passive_read_only_at_2_11_and_2_12() {
    use openxcvr_sff8636::read_planning::UPPER_PAGE_OPTIONS_READ_WINDOW;
    let t = upper(0, 195, 1);
    assert_eq!(UPPER_PAGE_OPTIONS_READ_WINDOW, t.range);
    for rev in [Rev::SFF8636_2_11, Rev::SFF8636_2_12] {
        let classified = classify_target(rev, t).unwrap();
        assert_eq!(classified.bytes()[0].class, ByteClass::OrdinaryReadable);
        assert!(classified.bytes()[0]
            .read
            .as_ref()
            .unwrap()
            .is_qualified_none());
        let desc = preflight_for(rev, Purpose::Read, &[t]).unwrap();
        assert_eq!(desc.targets().len(), 1);
        assert_eq!(
            preflight_for(rev, Purpose::Write, &[t])
                .unwrap_err()
                .reason(),
            RefusalReason::Unsupported(UnsupportedCell::Page)
        );
    }
    // Earlier revisions without read_effect: none still fail closed.
    assert_eq!(
        preflight_for(Rev::SFF8636_2_8, Purpose::Read, &[t])
            .unwrap_err()
            .reason(),
        RefusalReason::ReadEffectNotAdmitted
    );
}
