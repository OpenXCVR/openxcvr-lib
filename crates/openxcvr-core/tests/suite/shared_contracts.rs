use openxcvr_core::{
    rev::{Family, Rev},
    types::management::*,
};

fn range(offset: u8, len: u16) -> Range {
    Range {
        address: 0x50,
        bank: 0,
        page: 0,
        offset,
        len,
    }
}
fn observation(range: Range, outcome: RangeOutcome) -> RangeObservation {
    RangeObservation {
        range,
        outcome,
        stamp: ObservationStamp {
            generation: ModuleGeneration(1),
            epoch: CacheEpoch(2),
            started_at: MonoTime(3),
            completed_at: MonoTime(4),
            source: ObservationSource::DaemonObserved,
            freshness: Freshness::Fresh,
            consumed_effects: vec![],
        },
        requester: ReadRequester::ExplicitClient,
    }
}
fn snapshot(ranges: Vec<RangeObservation>) -> Snapshot {
    Snapshot {
        validity_interval: (MonoTime(3), MonoTime(4)),
        generation: ModuleGeneration(1),
        epoch: CacheEpoch(2),
        ranges,
    }
}

#[test]
fn checked_ranges_and_common_origin_times() {
    assert!(range(0, 256).validate().is_ok());
    assert!(range(255, 1).validate().is_ok());
    assert!(range(255, 2).validate().is_err());
    assert!(range(0, 0).validate().is_err());
    assert!(range(0, u16::MAX).validate().is_err());
    assert!(Range {
        address: 0x80,
        ..range(0, 1)
    }
    .validate()
    .is_err());
    assert_eq!(
        MonoTime(1).checked_add(MonoDuration::from_nanos(2)),
        Ok(MonoTime(3))
    );
    assert_eq!(
        MonoTime(3).checked_duration_since(MonoTime(1)),
        Ok(MonoDuration::from_nanos(2))
    );
    assert_eq!(
        MonoTime(u64::MAX).checked_add(MonoDuration::from_nanos(1)),
        Err(InputError::TimeOverflow)
    );
    assert_eq!(
        MonoTime(1).checked_duration_since(MonoTime(2)),
        Err(InputError::ReversedTime)
    );
    assert!(MonoDuration::from_nanos(u64::MAX)
        .checked_add(MonoDuration::from_nanos(1))
        .is_err());
    assert!(MonoDuration::ZERO
        .checked_sub(MonoDuration::from_nanos(1))
        .is_err());
    assert_eq!(MonoDuration::from_millis(50).as_nanos(), 50_000_000);
    assert_eq!(
        MonoDuration::checked_from_millis(u64::MAX),
        Err(InputError::TimeOverflow)
    );
}

#[test]
fn absent_failed_and_stale_are_not_bytes() {
    for outcome in [
        RangeOutcome::Absent,
        RangeOutcome::Failed {
            reason: "failed".into(),
        },
        RangeOutcome::Uncertain {
            reason: "uncertain".into(),
        },
    ] {
        let view = snapshot(vec![observation(range(1, 1), outcome)]);
        assert!(view.get(range(1, 1)).unwrap().bytes().is_none());
        assert!(matches!(
            supplied_bytes(&view, range(1, 1), ModuleGeneration(1), CacheEpoch(2)),
            Err(InputError::InsufficientInput { .. })
        ));
    }
    let view = snapshot(vec![observation(range(1, 1), RangeOutcome::Bytes(vec![0]))]);
    assert_eq!(
        supplied_bytes(&view, range(1, 1), ModuleGeneration(1), CacheEpoch(2)).unwrap(),
        vec![0]
    );
    assert_eq!(
        supplied_bytes(&view, range(1, 1), ModuleGeneration(2), CacheEpoch(2)),
        Err(InputError::StaleObservation)
    );
    assert_eq!(
        supplied_bytes(&view, range(1, 1), ModuleGeneration(1), CacheEpoch(3)),
        Err(InputError::StaleObservation)
    );
    let mut crossed = view.clone();
    crossed.ranges[0].stamp.generation = ModuleGeneration(2);
    assert_eq!(crossed.validate(), Err(InputError::StaleObservation));
    let mut reversed = view.clone();
    reversed.ranges[0].stamp.started_at = MonoTime(5);
    assert_eq!(reversed.validate(), Err(InputError::ReversedTime));
    let overlap = snapshot(vec![view.ranges[0].clone(), view.ranges[0].clone()]);
    assert_eq!(overlap.validate(), Err(InputError::OverlappingRanges));
    let short = snapshot(vec![observation(range(1, 2), RangeOutcome::Bytes(vec![0]))]);
    assert!(matches!(
        short.validate(),
        Err(InputError::InvalidLength(_))
    ));
}

#[test]
fn supplied_bytes_matches_single_byte_views_and_adjacent_observations() {
    use std::cell::Cell;

    struct CustomView {
        snapshot: Snapshot,
        only_single: bool,
        validates: Cell<usize>,
        lookups: Cell<usize>,
    }
    impl ByteView for CustomView {
        fn get(&self, requested: Range) -> Option<&RangeObservation> {
            self.lookups.set(self.lookups.get() + 1);
            if self.only_single && requested.len != 1 {
                return None;
            }
            self.snapshot
                .ranges
                .iter()
                .find(|o| o.range.contains(requested))
        }
        fn validate_view(&self) -> Result<(), InputError> {
            self.validates.set(self.validates.get() + 1);
            self.snapshot.validate()
        }
    }

    let extract =
        |view: &CustomView| supplied_bytes(view, range(5, 2), ModuleGeneration(1), CacheEpoch(2));
    let mut view = CustomView {
        snapshot: snapshot(vec![observation(
            range(4, 4),
            RangeOutcome::Bytes(vec![0, 1, 2, 3]),
        )]),
        only_single: false,
        validates: Cell::new(0),
        lookups: Cell::new(0),
    };
    assert_eq!(extract(&view), Ok(vec![1, 2]));
    assert_eq!((view.validates.replace(0), view.lookups.replace(0)), (1, 1));
    view.only_single = true;
    assert_eq!(extract(&view), Ok(vec![1, 2]));
    assert_eq!((view.validates.replace(0), view.lookups.replace(0)), (1, 3));
    view.only_single = false;
    view.snapshot.ranges[0].stamp.freshness = Freshness::Historical;
    assert_eq!(extract(&view), Err(InputError::StaleObservation));
    assert_eq!((view.validates.replace(0), view.lookups.replace(0)), (1, 0));
    view.snapshot.ranges[0].stamp.freshness = Freshness::Fresh;
    assert_eq!(
        supplied_bytes(&view, range(5, 2), ModuleGeneration(1), CacheEpoch(3)),
        Err(InputError::StaleObservation),
        "the caller's epoch must also agree with the observation"
    );

    let split = snapshot(vec![
        observation(range(4, 2), RangeOutcome::Bytes(vec![0, 1])),
        observation(range(6, 2), RangeOutcome::Bytes(vec![2, 3])),
    ]);
    assert!(split.get(range(5, 2)).is_none());
    assert_eq!(
        supplied_bytes(&split, range(5, 2), split.generation, split.epoch),
        Ok(vec![1, 2])
    );
}

#[test]
fn snapshot_overlap_checks_keep_windows_and_validation_precedence() {
    for sorted in [false, true] {
        for count in [8, 32, 64, 200] {
            // Exercise both the sorted fast path and all unsorted branches
            // (<=8 pairwise, <=64 stack sort, >64 heap sort) across windows.
            let mut ranges: Vec<_> = (0..count)
                .map(|i| {
                    observation(
                        Range {
                            address: 0x50 + (i / 80) as u8,
                            bank: ((i / 20) % 2) as u8,
                            page: ((i / 40) % 2) as u8,
                            ..range(2 * (i % 20) as u8, 2)
                        },
                        RangeOutcome::Bytes(vec![0, 0]),
                    )
                })
                .collect();
            if sorted {
                ranges.sort_by_key(|o| {
                    (
                        (o.range.address, o.range.bank, o.range.page),
                        o.range.offset,
                    )
                });
            } else {
                ranges.reverse();
            }
            let mut view = snapshot(ranges);
            assert_eq!(view.validate(), Ok(()));
            if sorted {
                // Adjacent overlap while keeping sorted order.
                let mut adj = view.clone();
                let mut overlap = adj.ranges[0].clone();
                overlap.range.offset += 1;
                adj.ranges[1] = overlap;
                assert_eq!(adj.validate(), Err(InputError::OverlappingRanges));
            }
            let mut overlap = view.ranges[0].clone();
            overlap.range.offset += 1;
            *view.ranges.last_mut().unwrap() = overlap;
            assert_eq!(view.validate(), Err(InputError::OverlappingRanges));
            let bad = view.ranges.last_mut().unwrap();
            bad.outcome = RangeOutcome::Bytes(vec![0]);
            let invalid_len = bad.range;
            assert_eq!(view.validate(), Err(InputError::InvalidLength(invalid_len)));
            view.ranges.last_mut().unwrap().stamp.freshness = Freshness::Historical;
            assert_eq!(view.validate(), Err(InputError::StaleObservation));
            view.ranges.last_mut().unwrap().range.len = 0;
            assert_eq!(
                view.validate(),
                Err(InputError::InvalidRange(view.ranges.last().unwrap().range))
            );
        }
    }
}

#[test]
fn consumed_history_preserves_old_provenance_and_mixed_effects() {
    let mut original = observation(range(8, 1), RangeOutcome::Bytes(vec![1]));
    original.stamp.consumed_effects = vec![ReadEffect::ClearOnRead];
    original.stamp.freshness = Freshness::Historical;
    let history = HistoryEntry {
        observation: original.clone(),
        sequence: EventSequence(99),
    };
    assert_eq!(history.observation.stamp, original.stamp);
    assert!(supplied_bytes(
        &snapshot(vec![original]),
        range(8, 1),
        ModuleGeneration(1),
        CacheEpoch(2)
    )
    .is_err());
    let mut class = ByteClassification {
        known_effects: vec![ReadEffect::AcknowledgeStartupInterrupt],
        readable_mask: 7,
        unknown_mask: 0xf8,
        uncovered_mask: 0,
        write_only_mask: 0,
        change_source: ChangeSource::Dynamic,
    };
    assert!(!class.is_qualified_none());
    class.known_effects = vec![ReadEffect::None];
    assert!(!class.is_qualified_none());
    class.readable_mask = 0xff;
    class.unknown_mask = 0;
    assert!(class.is_qualified_none());
    class.known_effects.clear();
    assert!(!class.is_qualified_none());
}

#[test]
fn all_portable_plan_and_facts_types_are_downstream_importable() {
    let _: Selection = Selection {
        address: 0x50,
        bank: 0,
        page: 0,
    };
    let _: OperationId = OperationId(1);
    let _: PowerGeneration = PowerGeneration(1);
    let intent = ReadIntent {
        requester: ReadRequester::Initialization,
        exact_ranges: vec![range(2, 1)],
        allowed_effects: vec![ReadEffect::AcknowledgeStartupInterrupt],
    };
    let step = ReadStep {
        physical_range: range(2, 1),
        requester: intent.requester,
        classifications: vec![],
        declared_effects: intent.allowed_effects,
    };
    let _: ReadPlan = ReadPlan {
        steps: vec![step],
        result_mapping: vec![ResultMapping {
            requested_range: range(2, 1),
            step_index: 0,
            offset_in_step: 0,
        }],
        required_generation: ModuleGeneration(1),
        required_epoch: CacheEpoch(2),
    };
    let _: AccessFacts = AccessFacts {
        generation: ModuleGeneration(1),
        epoch: CacheEpoch(2),
        revision: Some(Rev::CMIS_5_3),
        capabilities: Capabilities::default(),
        selection: None,
        mutation_excluded: false,
    };
    let _ = [
        ActuationOutcome::Confirmed,
        ActuationOutcome::Failed {
            reason: "failed".into(),
        },
        ActuationOutcome::Uncertain {
            reason: "uncertain".into(),
        },
    ];
    let _ = [ReadRequester::PassiveInspection, ReadRequester::Monitoring];
    let _ = [
        ReadEffect::Unknown,
        ReadEffect::WriteOnly,
        ReadEffect::Uncovered,
    ];
    let _ = ChangeSource::Static;
}

#[test]
fn supplied_identity_layout_decodes_without_family_dependencies() {
    // Synthetic layout exercises the portable extraction seam, not schema authority.
    let mut layout = IdentityLayout {
        revision: Rev::CMIS_5_3,
        vendor_name: range(10, 4),
        vendor_pn: range(14, 4),
        vendor_rev: range(18, 2),
        vendor_sn: range(20, 4),
        date_code: range(24, 8),
        oui: range(32, 3),
        identifier: None,
    };
    let data = b"NAMEPARTA1SN  261006  \x01\x02\x03".to_vec();
    let view = snapshot(vec![observation(range(10, 25), RangeOutcome::Bytes(data))]);
    let info = decode_identity(&layout, &view, ModuleGeneration(1), CacheEpoch(2)).unwrap();
    assert_eq!(info.name, "NAME");
    assert_eq!(info.serial_number, "SN");
    assert_eq!(info.oui, [1, 2, 3]);
    for revision in [
        Rev::CMIS_3_0,
        Rev::CMIS_4_0,
        Rev::CMIS_5_0,
        Rev::CMIS_5_1,
        Rev::CMIS_5_2,
        Rev::CMIS_5_3,
        Rev {
            family: Family::Sff8472,
            major: 12,
            minor: 5,
        },
        Rev {
            family: Family::Sff8636,
            major: 2,
            minor: 12,
        },
    ] {
        layout.revision = revision;
        assert!(decode_identity(&layout, &view, ModuleGeneration(1), CacheEpoch(2)).is_ok());
    }
    struct PanickingByteView;
    impl ByteView for PanickingByteView {
        fn get(&self, _range: Range) -> Option<&RangeObservation> {
            panic!("ByteView must not be accessed for unsupported revisions");
        }
    }
    for (major, minor) in [(0, 0), (3, 1), (4, 1), (5, 5), (5, 15), (6, 0), (21, 3)] {
        layout.revision = Rev {
            family: Family::Cmis,
            major,
            minor,
        };
        assert!(matches!(
            decode_identity(
                &layout,
                &PanickingByteView,
                ModuleGeneration(1),
                CacheEpoch(2)
            ),
            Err(InputError::UnsupportedRevision(_))
        ));
    }
    layout.revision = Rev::CMIS_5_3;
    assert!(matches!(
        decode_identity(
            &layout,
            &snapshot(vec![]),
            ModuleGeneration(1),
            CacheEpoch(2)
        ),
        Err(InputError::InsufficientInput { .. })
    ));
}
