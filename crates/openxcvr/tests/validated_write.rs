use openxcvr::{
    core::{
        access::{delivered, AccessFactsV2, AccessPrincipal, AccessRefusal},
        selector::{selector_plan, SelectorInvalidation, SelectorState, SelectorStep},
        types::management::{
            CacheEpoch, Capabilities, Freshness, Invalidation, ModuleGeneration, MonoTime,
            ObservationSource, ObservationStamp, OperationId, Range, RangeObservation,
            RangeOutcome, ReadRequester, Snapshot,
        },
        Family, Rev,
    },
    raw::WriteBytes,
    validated_write::{
        plan_validated_write, DedicatedWrite, PasswordRequirement,
        ValidatedWriteRefusal as Refusal, ValidatedWriteStep as Step,
    },
};

fn peer() -> AccessFactsV2 {
    AccessFactsV2 {
        principal: Some(AccessPrincipal {
            user: "fixture".into(),
            group: "fixture".into(),
        }),
        read_allowed: false,
        operate_allowed: true,
        admin_allowed: false,
        write_groups: vec![delivered::VENDOR_PROGRAMMING.into()],
    }
}

fn r(addr: u8, page: u8, offset: u8, len: u16) -> Range {
    Range {
        address: addr,
        bank: 0,
        page,
        offset,
        len,
    }
}

fn snapshot(rows: &[(Range, &[u8])]) -> Snapshot {
    Snapshot {
        generation: ModuleGeneration(1),
        epoch: CacheEpoch(2),
        validity_interval: (MonoTime(0), MonoTime(0)),
        ranges: rows
            .iter()
            .map(|(range, bytes)| RangeObservation {
                range: *range,
                outcome: RangeOutcome::Bytes(bytes.to_vec()),
                stamp: ObservationStamp {
                    generation: ModuleGeneration(1),
                    epoch: CacheEpoch(2),
                    started_at: MonoTime(0),
                    completed_at: MonoTime(0),
                    source: ObservationSource::Supplied,
                    freshness: Freshness::Fresh,
                    consumed_effects: vec![],
                },
                requester: ReadRequester::ExplicitClient,
            })
            .collect(),
    }
}

fn paged() -> Capabilities {
    Capabilities {
        flat_memory: Some(false),
        ..Default::default()
    }
}

#[test]
fn ordinary_cmis_mask_writes_use_the_detected_catalog_in_every_edition() {
    // CMIS 5.3 §8.2.7 / Table 8-12, schema lower-memory-part-06: all eight
    // bits of byte 32 are host-writable mask fields. No readback is invented.
    let target = r(0x50, 0, 32, 1);
    for &rev in Rev::known_for(Family::Cmis) {
        let plan = plan_validated_write(
            rev,
            &paged(),
            &snapshot(&[]),
            &peer(),
            &[(target, WriteBytes::new(&[0xa5]))],
        )
        .unwrap();
        assert!(
            matches!(plan.steps.as_slice(), [Step::Write { range, bytes }] if *range == target && bytes.expose() == [0xa5])
        );
        assert_eq!(plan.invalidations, [Invalidation::Covered(target)]);
        assert_eq!(plan.password, PasswordRequirement::NotRequired);
        assert!(!plan.on_confirmed.advance_epoch);
        assert!(plan.on_uncertain.advance_epoch);
        assert!(plan.on_uncertain.selector.is_some());
    }
}

#[test]
fn write_v2_permissions_are_checked_without_loosening_legacy() {
    let mut facts = peer();
    facts.operate_allowed = false;
    let write = [(r(0x50, 0, 32, 1), WriteBytes::new(&[0]))];
    let attempt = |facts: &AccessFactsV2| {
        plan_validated_write(Rev::CMIS_5_3, &paged(), &snapshot(&[]), facts, &write)
    };
    assert_eq!(
        attempt(&facts).unwrap_err(),
        Refusal::Access(AccessRefusal::PrincipalNotAllowed)
    );
    facts.admin_allowed = true;
    facts.write_groups.clear();
    assert_eq!(
        attempt(&facts).unwrap_err(),
        Refusal::Access(AccessRefusal::WriteGroupNotAllowed)
    );
    facts
        .write_groups
        .push(delivered::VENDOR_PROGRAMMING.into());
    assert!(attempt(&facts).is_ok());
}

#[test]
fn ordinary_prefix_does_not_admit_protected_or_uncited_suffix() {
    let ordinary = (r(0x50, 0, 32, 1), WriteBytes::new(&[0]));
    let classify = |target| {
        plan_validated_write(
            Rev::CMIS_5_3,
            &paged(),
            &snapshot(&[]),
            &peer(),
            &[ordinary, (target, WriteBytes::new(&[0]))],
        )
        .unwrap_err()
    };
    assert!(matches!(classify(r(0x50, 0, 1, 1)), Refusal::ReadOnly(_)));
    assert!(matches!(
        classify(r(0x50, 0, 8, 1)),
        Refusal::ConsumingRead(_)
    ));
    assert!(matches!(
        classify(r(0x50, 0, 127, 1)),
        Refusal::Dedicated(DedicatedWrite::Selector)
    ));
    assert!(matches!(
        classify(r(0x50, 0, 35, 1)),
        Refusal::UnknownByte(_) | Refusal::Reserved(_)
    ));
    for (target, route, selector) in [
        (
            r(0x50, 0, 26, 1),
            DedicatedWrite::ModuleControl,
            Some(SelectorInvalidation::Control26Write),
        ),
        (r(0x50, 0, 129, 1), DedicatedWrite::VendorProgramming, None),
        (r(0x50, 0, 118, 1), DedicatedWrite::PasswordChange, None),
        (r(0x50, 0, 125, 1), DedicatedWrite::PasswordEntry, None),
        (
            r(0x50, 0x9f, 255, 1),
            DedicatedWrite::Cdb,
            Some(SelectorInvalidation::CdbCommand),
        ),
        (
            r(0x50, 0xaf, 128, 1),
            DedicatedWrite::Cdb,
            Some(SelectorInvalidation::CdbCommand),
        ),
    ] {
        assert_eq!(classify(target), Refusal::Dedicated(route));
        assert!(route.on_write().advance_epoch);
        assert_eq!(route.on_write().selector, selector);
    }
    assert_eq!(
        DedicatedWrite::VendorProgramming.password(),
        PasswordRequirement::VendorProgramming
    );
}

#[test]
fn cmis_page03_requires_advertisement_and_plans_selector_and_exact_chunks() {
    let target = r(0x50, 3, 130, 10);
    let writes = [(target, WriteBytes::new(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]))];
    let propose = |caps: &Capabilities, evidence: &Snapshot| {
        plan_validated_write(Rev::CMIS_5_3, caps, evidence, &peer(), &writes)
    };
    assert!(matches!(
        propose(&paged(), &snapshot(&[])),
        Err(Refusal::CapabilityNotEstablished(_))
    ));
    let supplied = snapshot(&[(r(0x50, 1, 142, 1), &[4])]);
    let plan = propose(&paged(), &supplied).unwrap();
    let [Step::Select {
        target: selection,
        layout,
    }, Step::Write {
        range: a,
        bytes: av,
    }, Step::Holdoff(wait_a), Step::Write {
        range: b,
        bytes: bv,
    }, Step::Holdoff(wait_b)] = plan.steps.as_slice()
    else {
        panic!("{:?}", plan.steps)
    };
    assert_eq!(
        (*wait_a, *wait_b),
        (
            std::time::Duration::from_millis(80),
            std::time::Duration::from_millis(80)
        )
    );
    assert_eq!(
        (*a, av.expose()),
        (r(0x50, 3, 130, 8), &[1, 2, 3, 4, 5, 6, 7, 8][..])
    );
    assert_eq!((*b, bv.expose()), (r(0x50, 3, 138, 2), &[9, 10][..]));
    let selector = selector_plan(
        &SelectorState::new(supplied.generation, supplied.epoch),
        *selection,
        layout,
        OperationId(1),
    )
    .unwrap();
    assert!(
        matches!(selector.steps(), [SelectorStep::Readback { read, .. }] if read.physical_range == r(0x50, 0, 126, 2))
    );
    assert_eq!(plan.invalidations, [Invalidation::Covered(target)]);
    assert!(matches!(
        propose(
            &Capabilities {
                flat_memory: Some(true),
                ..Default::default()
            },
            &supplied
        ),
        Err(Refusal::CapabilityNotEstablished(_))
    ));
}

#[test]
fn sff_writable_spans_stay_at_their_schema_addresses() {
    for (rev, caps, target) in [
        (Rev::SFF8636_2_11, paged(), r(0x50, 0, 100, 1)),
        (
            Rev::SFF8472_12_5,
            Capabilities {
                flat_memory: Some(true),
                ..Default::default()
            },
            r(0x51, 0, 247, 1),
        ),
    ] {
        let data = WriteBytes::new(&[0x5a]);
        let plan =
            plan_validated_write(rev, &caps, &snapshot(&[]), &peer(), &[(target, data)]).unwrap();
        assert!(
            matches!(plan.steps.as_slice(), [Step::Write { range, bytes }] if *range == target && bytes.expose() == [0x5a])
        );
        assert!(plan_validated_write(
            rev,
            &caps,
            &snapshot(&[]),
            &peer(),
            &[(
                Range {
                    address: target.address ^ 1,
                    ..target
                },
                data
            )]
        )
        .is_err());
    }
}

#[test]
fn paged_sff8472_selects_a2h_and_retires_potential_eeprom_alias() {
    // SFF-8472 12.5a §4.3, §8.3 Table 8-3 (A0h:64.4), §11.1.
    let evidence = snapshot(&[(r(0x50, 0, 64, 1), &[0x10])]);
    let target = r(0x51, 1, 128, 2);
    let plan = plan_validated_write(
        Rev::SFF8472_12_5,
        &paged(),
        &evidence,
        &peer(),
        &[(target, WriteBytes::new(&[0x55, 0x66]))],
    )
    .unwrap();
    let [Step::Select {
        target: selection,
        layout,
    }, Step::Write { range, bytes }] = plan.steps.as_slice()
    else {
        panic!("{:?}", plan.steps)
    };
    assert_eq!((*range, bytes.expose()), (target, &[0x55, 0x66][..]));
    let initial = SelectorState::new(evidence.generation, evidence.epoch);
    let selector = selector_plan(&initial, *selection, layout, OperationId(1)).unwrap();
    assert!(
        matches!(selector.steps(), [SelectorStep::Readback { read, .. }] if read.physical_range == r(0x51, 0, 127, 1))
    );
    use openxcvr::core::selector::{
        selector_begin, selector_complete, SelectorResult, SelectorSuppliedResult,
    };
    let initial = selector_begin(&initial, &selector);
    let outcome = selector_complete(
        &initial,
        &SelectorSuppliedResult {
            stamp: initial.pending().unwrap().stamp,
            result: SelectorResult::Read(RangeOutcome::Bytes(vec![0])),
        },
    );
    assert_eq!(
        outcome.state.pending().unwrap().step,
        SelectorStep::Write {
            range: r(0x51, 0, 127, 1),
            value: 1
        }
    );
    assert_eq!(
        plan.invalidations,
        [
            Invalidation::Covered(target),
            Invalidation::Covered(r(0x51, 0, 128, 2))
        ]
    );
}
