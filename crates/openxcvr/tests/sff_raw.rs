//! SFF cells use R1's whole-request confidentiality and readback rules.
use openxcvr::{
    core::{rev::Rev, types::management::Range},
    raw::{
        classify_target, preflight, support_cell, AddressModel, Purpose, RawRegion, RawRequest,
        RawTarget, RefusalReason, UnsupportedCell, WriteBytes,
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
fn sff_matrix_accepts_only_the_familys_models_at_bank_and_page_zero() {
    use AddressModel::*;
    for (rev, models) in [
        (Rev::SFF8636_2_11, &[Sff8636][..]),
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
                        bank == 0 && page == 0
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
