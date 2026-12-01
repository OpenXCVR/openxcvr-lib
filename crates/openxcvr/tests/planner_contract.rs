//! Snapshots of the three planner facades' contracts, using supplied bytes only.
use openxcvr::catalog::{resolve, FieldQuery, LaneSelection};
use openxcvr::core::types::management::{
    CacheEpoch, Freshness, ModuleGeneration, MonoTime, ObservationSource, ObservationStamp, Range,
    RangeObservation, RangeOutcome, ReadEffect, ReadRequester, Snapshot,
};
use openxcvr::observation::{
    field_read_plan, field_read_prelude, field_read_remaining, FieldPlanRefusal,
    FieldPlanRefusalReason, FieldReadPlan, FieldRemainingPlan, PlannedRead,
};
use openxcvr::xcvr::{
    open_bytes, pure, underneath, Bytes, Concept, ErrorKind, OpenOptions, Page, ReadRequest, Step,
};

fn empty() -> Snapshot {
    Snapshot {
        validity_interval: (MonoTime(0), MonoTime(1)),
        generation: ModuleGeneration(1),
        epoch: CacheEpoch(1),
        ranges: Vec::new(),
    }
}

fn supply(view: &mut Snapshot, range: Range, bytes: &[u8]) {
    view.ranges.push(RangeObservation {
        range,
        outcome: RangeOutcome::Bytes(bytes.to_vec()),
        stamp: ObservationStamp {
            generation: view.generation,
            epoch: view.epoch,
            started_at: MonoTime(0),
            completed_at: MonoTime(1),
            source: ObservationSource::Supplied,
            freshness: Freshness::Fresh,
            consumed_effects: Vec::new(),
        },
        requester: ReadRequester::PassiveInspection,
    });
}

fn replay(mut step: Step, image: impl Fn(u8) -> [u8; 128]) -> Vec<ReadRequest> {
    let mut reads = Vec::new();
    while let Some(r) = step.next_read().unwrap() {
        reads.push(r);
        let start = usize::from(r.offset);
        step.supply(&image(r.slave_addr)[start..start + r.len])
            .unwrap();
    }
    step.finish_json().unwrap().unwrap();
    reads
}

fn read(address: u8, page: u8, offset: u8, len: u16, purpose: &'static str) -> PlannedRead {
    PlannedRead {
        range: Range {
            address,
            bank: 0,
            page,
            offset,
            len,
        },
        optional: page != 0,
        purpose,
    }
}

fn request(slave_addr: u8, offset: u8, len: usize) -> ReadRequest {
    ReadRequest {
        slave_addr,
        page: 0,
        bank: 0,
        offset,
        len,
    }
}

fn entries(
    rev: openxcvr::core::Rev,
    page: &'static str,
    pattern: &'static str,
) -> Vec<openxcvr::catalog::FieldEntry<'static>> {
    let entries = resolve(
        rev,
        &FieldQuery {
            pattern,
            page: Some(page),
            bank: 0,
            lane: LaneSelection::Unspecified,
        },
    )
    .unwrap();
    assert_eq!(entries.len(), 1);
    entries
}

fn passive_plan(reads: Vec<PlannedRead>) -> FieldReadPlan {
    FieldReadPlan {
        reads,
        refusals: Vec::new(),
    }
}

fn remaining(reads: Vec<PlannedRead>) -> FieldRemainingPlan {
    FieldRemainingPlan {
        reads,
        refusals: Vec::new(),
        acquisition_required: Vec::new(),
    }
}

#[test]
fn cmis_revision_and_qualification_contract() {
    // Observation and underneath accept the raw monitor. Named unified
    // readings require stronger physical-byte qualification, so the same
    // coordinates are available in 5.3 but not 4.0.
    for (revision, rev) in [
        (0x40, openxcvr::core::Rev::CMIS_4_0),
        (0x53, openxcvr::core::Rev::CMIS_5_3),
    ] {
        let field = "temp_mon_value";
        let mut lower = [0; 128];
        lower[..2].copy_from_slice(&[0x1e, revision]);
        let h = open_bytes(Bytes::Pages(&[("lower", &lower)]), OpenOptions::default()).unwrap();
        let standard = h.standard();
        assert_eq!(standard.decoded_revision, rev);
        let entries = entries(rev, "CmisLowerMemory", field);
        let gate = read(0x50, 0, 1, 1, "cmis_revision");
        let data = read(0x50, 0, 14, 2, field);
        assert_eq!(
            field_read_prelude(rev.family, rev, &entries).unwrap(),
            passive_plan(vec![gate])
        );
        assert_eq!(
            field_read_plan(rev.family, rev, &entries).unwrap(),
            passive_plan(vec![gate, data])
        );
        let mut view = empty();
        supply(&mut view, gate.range, &[revision]);
        assert_eq!(
            field_read_remaining(
                rev.family,
                rev,
                &entries,
                &view,
                view.generation,
                view.epoch
            )
            .unwrap(),
            remaining(vec![data])
        );
        assert_eq!(
            replay(h.begin_field(field, None).unwrap(), |_| lower),
            [request(0x50, 1, 1), request(0x50, 14, 2)]
        );

        let wanted = pure::Request::Concept(Concept::TemperatureC);
        let mut view = empty();
        let model = read(0x50, 0, 2, 1, field);
        let revision_read = read(0x50, 0, 1, 1, "revision");
        assert_eq!(
            pure::read_plan(standard, wanted, &view).unwrap().reads,
            [model, revision_read]
        );
        supply(&mut view, model.range, &[0]);
        supply(&mut view, revision_read.range, &[revision]);
        supply(&mut view, read(0x50, 1, 159, 1, "").range, &[1]);
        if rev == openxcvr::core::Rev::CMIS_4_0 {
            let error = pure::read_plan(standard, wanted, &view).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert_eq!(
                error.message(),
                "Passive read lacks complete read-effect qualification: page 0x00, byte 14."
            );
        } else {
            assert_eq!(
                pure::read_plan(standard, wanted, &view).unwrap().reads,
                [data]
            );
            supply(&mut view, data.range, &[0, 0]);
            assert!(pure::read_plan(standard, wanted, &view)
                .unwrap()
                .reads
                .is_empty());
        }
    }
}

#[test]
fn sfp_calibration_dependency_contract() {
    let mut a0 = [0; 128];
    a0[0] = 3;
    a0[92] = 0x50; // DDM and external calibration.
    a0[94] = 10;
    let a2 = [0; 128];
    let h = open_bytes(
        Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
        OpenOptions::default(),
    )
    .unwrap();
    let standard = h.standard();
    let rev = standard.decoded_revision;
    let field = "temperature";
    let page = "page_a2h_diagnostics_base";
    let entries = entries(rev, page, field);
    let advertisement = read(0x50, 0, 92, 1, field);
    let discriminator = read(0x50, 0, 92, 1, "page_a0h_base_memory.externally_calibrated");
    let compliance = read(0x50, 0, 94, 1, "sff8472_compliance");
    let constants = read(0x51, 0, 84, 4, field);
    let data = read(0x51, 0, 96, 2, field);
    assert_eq!(
        field_read_prelude(rev.family, rev, &entries).unwrap(),
        passive_plan(vec![advertisement, compliance])
    );
    assert_eq!(
        field_read_plan(rev.family, rev, &entries).unwrap(),
        passive_plan(vec![discriminator, compliance, constants, data])
    );
    let mut view = empty();
    let wanted = pure::Request::Concept(Concept::TemperatureC);
    assert_eq!(
        pure::read_plan(standard, wanted, &view).unwrap().reads,
        [
            advertisement,
            PlannedRead {
                purpose: "revision",
                ..compliance
            }
        ]
    );
    supply(&mut view, advertisement.range, &[a0[92]]);
    supply(&mut view, compliance.range, &[a0[94]]);
    assert_eq!(
        field_read_remaining(
            rev.family,
            rev,
            &entries,
            &view,
            view.generation,
            view.epoch
        )
        .unwrap(),
        remaining(vec![discriminator, constants, data])
    );
    assert_eq!(
        pure::read_plan(standard, wanted, &view).unwrap().reads,
        [constants, data]
    );
    supply(&mut view, constants.range, &[0; 4]);
    supply(&mut view, data.range, &[0; 2]);
    assert!(pure::read_plan(standard, wanted, &view)
        .unwrap()
        .reads
        .is_empty());
    assert_eq!(
        replay(
            h.begin_field("page_a2h_diagnostics_base.temperature", None)
                .unwrap(),
            |address| if address == 0xa0 { a0 } else { a2 }
        ),
        [
            request(0xa0, 92, 1),
            request(0xa0, 94, 1),
            request(0xa2, 84, 4),
            request(0xa2, 96, 2)
        ]
    );
}

#[test]
fn clearing_contract() {
    let mut lower = [0; 128];
    lower[..2].copy_from_slice(&[0x1e, 0x53]);
    let mut h = open_bytes(Bytes::Pages(&[("lower", &lower)]), OpenOptions::default()).unwrap();
    let standard = h.standard();
    let rev = standard.decoded_revision;
    let field = "temp_mon_high_alarm_flag";
    let entries = entries(rev, "CmisLowerMemory", field);
    assert_eq!(entries[0].range(), read(0x50, 0, 9, 1, field).range);
    assert_eq!(entries[0].row.read_effects, [ReadEffect::ClearOnRead]);
    assert_eq!(
        field_read_plan(rev.family, rev, &entries).unwrap(),
        FieldReadPlan {
            reads: vec![],
            refusals: vec![FieldPlanRefusal {
                field,
                lane: None,
                reason: FieldPlanRefusalReason::ClearOnRead
            }],
        }
    );
    let mut view = empty();
    let error = pure::read_plan(
        standard,
        pure::Request::Concept(Concept::TemperatureHighAlarmFlag),
        &view,
    )
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StateChangingRead);
    assert!(error.message().contains("clear_on_read"));
    assert!(error.message().contains("latched_flags()"));
    for (reads, value) in [
        (vec![read(0x50, 0, 2, 1, "status advertisement")], 0),
        (vec![read(0x50, 1, 157, 4, "status advertisement")], 0xff),
        (vec![read(0x50, 1, 142, 1, "status advertisement")], 0xff),
        (
            vec![
                read(0x50, 0, 9, 3, "supply_voltage_high_alarm_flag"),
                read(0x50, 0x11, 135, 3, "latched_tx_fault"),
                read(0x50, 0x11, 139, 14, "tx_power_high_alarm_flag"),
            ],
            0,
        ),
    ] {
        assert_eq!(
            pure::latched_flags_plan(standard, &view).unwrap().reads,
            reads
        );
        for read in reads {
            supply(
                &mut view,
                read.range,
                &vec![value; usize::from(read.range.len)],
            );
        }
    }
    assert!(pure::latched_flags_plan(standard, &view)
        .unwrap()
        .reads
        .is_empty());
    let mut passive = h.begin_field(field, None).unwrap();
    assert_eq!(passive.next_read().unwrap(), None);
    let error = passive.finish_json().unwrap().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StateChangingRead);
    assert_eq!(
        error.message(),
        "Passive read refused (ClearOnRead). Use field_clearing(name, lane) instead."
    );
    assert_eq!(
        replay(h.begin_field_clearing(field, None).unwrap(), |_| lower),
        [request(0x50, 1, 1), request(0x50, 9, 1)]
    );
    let page: underneath::RawPage = h.raw_page_clearing(0, Page::Lower).unwrap();
    assert_eq!(page.effects, [ReadEffect::ClearOnRead]);
}
