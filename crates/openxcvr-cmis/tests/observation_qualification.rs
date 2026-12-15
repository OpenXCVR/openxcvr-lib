//! Fail-closed physical read qualification, independent of selector authority.
use openxcvr_cmis::read_planning::{
    cmis_selector_layout, confirm_page00h_from_reads, CmisPage01ReadFootprint, CmisReadPlanner,
    Page00hConfirmation, Page00hRefusal, BOOTSTRAP_READ_WINDOWS, CMIS_5_3_PAGE_01H_QUALIFICATION,
};
use openxcvr_core::{
    selector::{selector_plan, SelectorRefusal, SelectorState, SelectorStep},
    types::management::{
        CacheEpoch, ChangeSource, InputError, ModuleGeneration, NonPassiveReason, OperationId,
        Range, RangeClassified, Selection,
    },
    Rev,
};

fn window(page: u8, offset: u8, len: u16) -> Range {
    Range {
        address: 0x50,
        bank: 0,
        page,
        offset,
        len,
    }
}

#[test]
fn every_byte_has_a_verdict_inside_the_four_windows() {
    for revision in [Rev::CMIS_4_0, Rev::CMIS_5_3] {
        let planner = CmisReadPlanner::for_revision(revision).unwrap();
        for (page, start, end) in [(0, 0, 127), (0, 128, 255), (1, 128, 255), (0x11, 128, 255)] {
            for offset in start..=end {
                let range = window(page, offset, 1);
                match planner.classify_observation_range(revision, range).unwrap() {
                    RangeClassified::Passive { .. } => {}
                    RangeClassified::NonPassive { byte, .. } => assert_eq!(byte, offset),
                    RangeClassified::Uncovered => panic!("{revision:?}: {range:?} not classified"),
                }
            }
        }
    }
}

#[test]
fn monitors_pass_and_effectful_or_unqualified_neighbours_do_not() {
    for revision in [Rev::CMIS_4_0, Rev::CMIS_5_3] {
        let planner = CmisReadPlanner::for_revision(revision).unwrap();
        let classify = |range| planner.classify_observation_range(revision, range);
        for range in [window(0, 14, 4), window(0x11, 154, 48)] {
            assert_eq!(
                classify(range),
                Ok(RangeClassified::Passive {
                    change_source: ChangeSource::Dynamic
                })
            );
        }
        for range in [
            window(0, 39, 2),
            window(0, 129, 61),
            window(1, 128, 2),
            window(1, 151, 1),
            window(1, 159, 2),
        ] {
            assert!(
                matches!(classify(range), Ok(RangeClassified::Passive { .. })),
                "{revision:?}: {range:?}"
            );
        }
        for (range, reason) in [
            (window(0, 9, 1), NonPassiveReason::ClearOnRead),
            (window(0, 118, 1), NonPassiveReason::WriteOnly),
            (window(0x11, 134, 2), NonPassiveReason::ClearOnRead),
            (window(1, 143, 1), NonPassiveReason::ReadEffectUnknown),
        ] {
            assert_eq!(
                classify(range),
                Ok(RangeClassified::NonPassive {
                    byte: range.offset,
                    reason
                })
            );
        }
        assert!(matches!(
            classify(window(0, 223, 1)),
            Ok(RangeClassified::NonPassive { .. })
        ));
        assert!(matches!(
            classify(window(1, 166, 2)),
            Ok(RangeClassified::NonPassive { .. })
        ));
        assert_eq!(
            classify(Range {
                bank: 3,
                ..window(0x11, 154, 2)
            }),
            classify(window(0x11, 154, 2))
        );
    }
}

#[test]
fn malformed_and_out_of_scope_addressing_are_not_passive() {
    let revision = Rev::CMIS_5_3;
    let planner = CmisReadPlanner::for_revision(revision).unwrap();
    for range in [
        Range {
            address: 0x51,
            ..window(0, 0, 1)
        },
        Range {
            bank: 1,
            ..window(0, 128, 1)
        },
        Range {
            bank: 1,
            ..window(1, 128, 1)
        },
        Range {
            bank: 4,
            ..window(0x11, 154, 2)
        },
        window(2, 128, 1),
        window(1, 126, 2),
        window(0, 127, 2),
    ] {
        assert_eq!(
            planner.classify_observation_range(revision, range),
            Ok(RangeClassified::Uncovered)
        );
    }
    for range in [window(0, 255, 2), window(0, 1, 0)] {
        assert_eq!(
            planner.classify_observation_range(revision, range),
            Err(InputError::InvalidRange(range))
        );
    }
    assert_eq!(
        planner.classify_observation_range(Rev::CMIS_4_0, window(0, 0, 1)),
        Err(InputError::UnsupportedRevision(Rev::CMIS_4_0))
    );
}

#[test]
fn bootstrap_and_page01_exports_keep_the_exact_consumer_windows() {
    assert_eq!(BOOTSTRAP_READ_WINDOWS, [window(0, 0, 3), window(0, 126, 2)]);
    assert_eq!(
        CMIS_5_3_PAGE_01H_QUALIFICATION,
        [
            window(1, 128, 2),
            window(1, 142, 1),
            window(1, 145, 3),
            window(1, 150, 2),
            window(1, 153, 14)
        ]
    );
    for revision in [Rev::CMIS_4_0, Rev::CMIS_5_3] {
        let planner = CmisReadPlanner::for_revision(revision).unwrap();
        let layout = cmis_selector_layout(revision).unwrap();
        assert_eq!(layout.revision(), Some(revision));
        let plan = selector_plan(
            &SelectorState::new(ModuleGeneration(1), CacheEpoch(1)),
            Selection {
                address: 0x50,
                bank: 0,
                page: 1,
            },
            &layout,
            OperationId(1),
        )
        .unwrap();
        assert!(matches!(plan.steps(), [SelectorStep::Readback { read, .. }]
            if read.physical_range == BOOTSTRAP_READ_WINDOWS[1]));
        for range in BOOTSTRAP_READ_WINDOWS {
            assert!(matches!(
                planner.classify_observation_range(revision, range),
                Ok(RangeClassified::Passive { .. })
            ));
        }
    }
    assert_eq!(
        cmis_selector_layout(Rev::CMIS_3_0),
        Err(SelectorRefusal::UnsupportedLayout)
    );
    let footprint = CmisPage01ReadFootprint::for_revision(Rev::CMIS_5_3).unwrap();
    for range in CMIS_5_3_PAGE_01H_QUALIFICATION {
        assert_eq!(
            footprint.plan_range(range).unwrap().read.physical_range,
            range
        );
    }
}

#[test]
fn page00_confirmation_uses_only_the_flat_bit_or_exact_paged_readback() {
    for byte2 in 0..=255 {
        let flat = byte2 & 0x80 != 0;
        assert_eq!(
            confirm_page00h_from_reads(byte2, None),
            if flat {
                Ok(Page00hConfirmation::FlatMemory)
            } else {
                Err(Page00hRefusal::PagedReadbackMissing)
            }
        );
        assert_eq!(
            confirm_page00h_from_reads(byte2, Some((0, 0))),
            Ok(if flat {
                Page00hConfirmation::FlatMemory
            } else {
                Page00hConfirmation::ReadbackConfirmed
            })
        );
        for (bank, page) in [(0, 1), (1, 0), (1, 1)] {
            assert_eq!(
                confirm_page00h_from_reads(byte2, Some((bank, page))),
                if flat {
                    Ok(Page00hConfirmation::FlatMemory)
                } else {
                    Err(Page00hRefusal::PagedReadbackNotPage00h { bank, page })
                }
            );
        }
    }
}
