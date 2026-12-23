//! Qualification is from real generated metadata, not synthetic masks or fixture values.
use openxcvr_cmis::{
    generated::v5_3::CmisPage01hAdvertising,
    read_planning::{CmisPage01ReadFootprint, CmisReadPlanner},
};
use openxcvr_core::{rev::Rev, types::management::*};

fn range(offset: u8, len: u16) -> Range {
    Range {
        address: 0x50,
        bank: 0,
        page: 1,
        offset,
        len,
    }
}

#[test]
fn byte142_is_completely_qualified_without_expanding_legacy_planner_scope() {
    let metadata = CmisPage01hAdvertising::read_classifications();
    assert_eq!(
        metadata,
        openxcvr_cmis::generated::union::CmisPage01hAdvertising::read_classifications()
    );
    let v40 = openxcvr_cmis::generated::v4_0::CmisPage01hAdvertising::read_classifications();
    for (index, byte) in v40.iter().enumerate() {
        let offset = 128 + index;
        assert_eq!(
            byte.is_qualified_none(),
            // Tables 8-26/27/28/29: inactive firmware, fibre lengths,
            // banks, wavelength and (§8.4.4) its tolerance. Byte 137 is reserved; Table 8-30
            // qualifies the characteristics byte 151; Table 8-33 gives
            // the module and lane monitor advertisement bytes 159–160;
            // Table 8-38 gives the media lane assignment options 176–190;
            // Table 8-39 gives application descriptors 9 to 15.
            matches!(
                offset,
                128..=129 | 132..=136 | 138..=142 | 151 | 159..=160 | 176..=190 | 223..=250
            ),
            "4.0 byte {offset}"
        );
    }
    let byte = &metadata[142 - 128];
    assert!(byte.is_qualified_none());
    assert_eq!(byte.readable_mask, 0xff);
    assert_eq!(
        (byte.unknown_mask, byte.uncovered_mask, byte.write_only_mask),
        (0, 0, 0)
    );
    assert_eq!(byte.known_effects, vec![ReadEffect::None]);
    assert_eq!(byte.change_source, ChangeSource::Static);
    let footprint = CmisPage01ReadFootprint::for_revision(Rev::CMIS_5_3).unwrap();
    assert_eq!(
        footprint.classify_range(range(142, 1)),
        Ok(RangeClassified::Passive {
            change_source: ChangeSource::Static
        })
    );
    for revision in [
        Rev::CMIS_4_0,
        Rev::CMIS_5_0,
        Rev::CMIS_5_1,
        Rev::CMIS_5_2,
        Rev::parse_cmis("5.4").unwrap(),
    ] {
        assert_eq!(
            CmisPage01ReadFootprint::for_revision(revision),
            Err(InputError::UnsupportedRevision(revision))
        );
    }
    let legacy = CmisReadPlanner::for_revision(Rev::CMIS_4_0).unwrap();
    assert_eq!(
        legacy.classify_range(Rev::CMIS_4_0, range(142, 1)),
        Ok(RangeClassified::Uncovered)
    );
}

#[test]
fn only_source_qualified_bytes_and_addressing_become_passive() {
    let footprint = CmisPage01ReadFootprint::for_revision(Rev::CMIS_5_3).unwrap();
    for offset in 128..=255 {
        // Table 8-44: full fibre-length bytes 132–136. Byte 137's partial
        // description still does not qualify a whole-byte read.
        if matches!(offset, 132..=136) {
            assert_eq!(
                footprint.classify_range(range(offset, 1)),
                Ok(RangeClassified::Passive {
                    change_source: ChangeSource::Static
                }),
                "fibre-length byte {offset}"
            );
        } else if offset == 175 || (223..=250).contains(&offset) {
            // CMIS 5.3 Tables 8-57/59 and §8.4.15: bank count and all
            // four octets per additional descriptor, including the host lane
            // assignment used to plan classic AppSel on a complete path.
            assert_eq!(
                footprint.classify_range(range(offset, 1)),
                Ok(RangeClassified::Passive {
                    change_source: ChangeSource::Static
                }),
                "application advertisement byte {offset}"
            );
        } else if !matches!(offset, 138..=142) && !CAPABILITY_BYTES.contains(&offset) {
            assert!(
                matches!(
                    footprint.classify_range(range(offset, 1)),
                    Ok(RangeClassified::NonPassive { .. })
                ),
                "offset {offset}"
            );
            assert!(footprint.plan_range(range(offset, 1)).is_err());
        }
    }
    // Table 8-45: the wavelength alone, and with its tolerance.
    for len in [2, 4] {
        assert_eq!(
            footprint
                .plan_range(range(138, len))
                .unwrap()
                .read
                .physical_range,
            range(138, len)
        );
    }
    assert!(matches!(
        footprint.plan_range(range(137, 2)),
        Err(PlanRefusal::NonPassive { byte: 137, .. })
    ));
    assert!(matches!(
        footprint.plan_range(range(142, 2)),
        Err(PlanRefusal::NonPassive { byte: 143, .. })
    ));
    for requested in [
        Range {
            page: 0x11,
            ..range(142, 1)
        },
        Range {
            bank: 1,
            ..range(142, 1)
        },
        Range {
            page: 2,
            ..range(142, 1)
        },
        Range {
            address: 0x51,
            ..range(142, 1)
        },
        range(127, 2),
    ] {
        assert_eq!(
            footprint.classify_range(requested),
            Ok(RangeClassified::Uncovered)
        );
        assert_eq!(
            footprint.plan_range(requested),
            Err(PlanRefusal::Uncovered { range: requested })
        );
    }
    assert_eq!(
        footprint.classify_range(range(143, 1)),
        Ok(RangeClassified::NonPassive {
            byte: 143,
            reason: NonPassiveReason::ReadEffectUnknown
        })
    );
    assert!(footprint.classify_range(range(142, 0)).is_err());
    assert!(footprint.plan_range(range(255, 2)).is_err());
}

#[test]
fn plan_names_exact_selection_and_data_without_executing_selection() {
    let footprint = CmisPage01ReadFootprint::for_revision(Rev::CMIS_5_3).unwrap();
    let plan = footprint.plan_range(range(142, 1)).unwrap();
    assert_eq!(
        plan.required_selection,
        Selection {
            address: 0x50,
            bank: 0,
            page: 1
        }
    );
    assert_eq!(plan.read.physical_range, range(142, 1));
    assert_eq!(plan.read.requester, ReadRequester::PassiveInspection);
    assert_eq!(plan.read.declared_effects, vec![ReadEffect::None]);
    assert_eq!(
        plan.read.classifications,
        CmisPage01hAdvertising::read_classifications()[14..15]
    );
    // The existing observation planner cannot change selection or acquire this page.
    let input = PlanObservationInput {
        revision: Rev::CMIS_5_3,
        requester: ReadRequester::PassiveInspection,
        ranges: vec![range(142, 1)],
        limits: ReadLimits {
            max_ranges: 1,
            max_bytes: 1,
            max_transfer_len: 1,
        },
        selector: Some(Selection {
            address: 0x50,
            bank: 0,
            page: 0,
        }),
        flat_memory: Some(true),
        generation: ModuleGeneration(1),
        epoch: CacheEpoch(1),
    };
    assert_eq!(
        CmisReadPlanner::cmis_5_3().plan_observation(&input),
        Err(PlanRefusal::Uncovered {
            range: range(142, 1)
        })
    );
}

#[test]
fn legacy_planner_still_refuses_to_change_the_selector() {
    for revision in [Rev::CMIS_4_0, Rev::CMIS_5_3] {
        let planner = CmisReadPlanner::for_revision(revision).unwrap();
        let input = PlanObservationInput {
            revision,
            requester: ReadRequester::PassiveInspection,
            ranges: vec![Range {
                page: 0,
                ..range(129, 1)
            }],
            limits: ReadLimits {
                max_ranges: 1,
                max_bytes: 1,
                max_transfer_len: 1,
            },
            selector: Some(Selection {
                address: 0x50,
                bank: 0,
                page: 1,
            }),
            flat_memory: Some(false),
            generation: ModuleGeneration(1),
            epoch: CacheEpoch(1),
        };
        assert_eq!(
            planner.plan_observation(&input),
            Err(PlanRefusal::SelectorChangeRequired { bank: 0, page: 0 })
        );
    }
}

// Exact requested physical bytes; gaps are deliberately not implied.
const CAPABILITY_BYTES: &[u8] = &[
    128, 129, 145, 146, 147, 150, 151, 153, 154, 155, 156, 157, 158, 159, 160, 161, 162, 163, 164,
    165, 166,
];

#[test]
fn scoped_capabilities_are_complete_at_53_with_revision_specific_40_coverage() {
    let metadata = CmisPage01hAdvertising::read_classifications();
    let old = openxcvr_cmis::generated::v4_0::CmisPage01hAdvertising::read_classifications();
    let footprint = CmisPage01ReadFootprint::for_revision(Rev::CMIS_5_3).unwrap();
    let unqualified: Vec<_> = CAPABILITY_BYTES
        .iter()
        .copied()
        .filter(|offset| !metadata[usize::from(*offset - 128)].is_qualified_none())
        .collect();
    assert!(unqualified.is_empty(), "unqualified bytes: {unqualified:?}");
    let v40_qualified: Vec<_> = CAPABILITY_BYTES
        .iter()
        .copied()
        .filter(|offset| old[usize::from(*offset - 128)].is_qualified_none())
        .collect();
    assert_eq!(v40_qualified, vec![128, 129, 151, 159, 160]);
    let v40_byte160 = &old[160 - 128];
    assert!(v40_byte160.is_qualified_none());
    assert_eq!(v40_byte160.readable_mask, 0xff);
    assert_eq!(
        (
            v40_byte160.unknown_mask,
            v40_byte160.uncovered_mask,
            v40_byte160.write_only_mask
        ),
        (0, 0, 0)
    );
    assert_eq!(v40_byte160.known_effects, vec![ReadEffect::None]);
    assert_eq!(v40_byte160.change_source, ChangeSource::Static);
    for &offset in CAPABILITY_BYTES {
        assert!(
            metadata[usize::from(offset - 128)].is_qualified_none(),
            "byte {offset}"
        );
        assert_eq!(
            old[usize::from(offset - 128)].is_qualified_none(),
            matches!(offset, 128 | 129 | 151 | 159 | 160),
            "4.0 byte {offset}"
        );
        assert!(matches!(
            footprint.classify_range(range(offset, 1)),
            Ok(RangeClassified::Passive { .. })
        ));
        let plan = footprint.plan_range(range(offset, 1)).unwrap();
        assert_eq!(
            plan.required_selection,
            Selection {
                address: 0x50,
                bank: 0,
                page: 1
            }
        );
        assert_eq!(plan.read.physical_range, range(offset, 1));
        assert_eq!(
            plan.read.classifications,
            metadata[usize::from(offset - 128)..usize::from(offset - 127)]
        );
        assert!(footprint
            .plan_range(Range {
                bank: 1,
                ..range(offset, 1)
            })
            .is_err());
    }
}

#[test]
fn capability_gaps_are_not_passive_and_cannot_be_bridged() {
    let footprint = CmisPage01ReadFootprint::for_revision(Rev::CMIS_5_3).unwrap();
    for offset in [143, 144, 148, 149, 152, 167] {
        assert!(matches!(
            footprint.classify_range(range(offset, 1)),
            Ok(RangeClassified::NonPassive { .. })
        ));
        assert!(footprint.plan_range(range(offset, 1)).is_err());
    }
    for (offset, len, refused) in [(142, 4, 143), (147, 4, 148), (151, 3, 152), (166, 2, 167)] {
        assert!(
            matches!(footprint.plan_range(range(offset, len)), Err(PlanRefusal::NonPassive { byte, .. }) if byte == refused)
        );
    }
}

#[test]
fn active_firmware_bytes_are_passive_at_both_delivered_revisions() {
    for revision in [Rev::CMIS_4_0, Rev::CMIS_5_3] {
        let planner = CmisReadPlanner::for_revision(revision).unwrap();
        for offset in [39, 40] {
            let requested = Range {
                page: 0,
                ..range(offset, 1)
            };
            assert!(matches!(
                planner.classify_range(revision, requested),
                Ok(RangeClassified::Passive { .. })
            ));
        }
    }
}
