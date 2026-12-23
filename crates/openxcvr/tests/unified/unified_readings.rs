//! Focused public contract tests for the module scalar readings.
use openxcvr::{
    core::rev::Rev,
    xcvr::{open_bytes, Area, Bytes, Concept, ErrorKind, OpenOptions, ReadRequest, Step, Value},
};
use serde_json::{json, Value as Json};

const CMIS_53_LOWER: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.lower.bin");
const CMIS_53_PAGE1: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-01h.bin");
const QSFP_212_LOWER: &[u8] =
    include_bytes!("../../../../tests/fixtures/sff-8636/synthetic-sff8636-rev2-12.lower.bin");
const QSFP_212_UPPER: &[u8] =
    include_bytes!("../../../../tests/fixtures/sff-8636/synthetic-sff8636-rev2-12.page-00h.bin");

fn concept(name: &str) -> Concept {
    Concept::from_name(name).unwrap_or_else(|| panic!("missing public concept {name}"))
}

fn drive(
    mut step: Step,
    images: &[(u8, u8, usize, &[u8])],
) -> (Vec<ReadRequest>, Result<Json, ErrorKind>) {
    let mut reads = Vec::new();
    while let Some(read) = step.next_read().unwrap() {
        reads.push(read);
        let offset = usize::from(read.offset);
        let data = images.iter().find_map(|&(addr, page, base, data)| {
            (addr == read.slave_addr && page == read.page && offset >= base)
                .then(|| data.get(offset - base..offset - base + read.len))
                .flatten()
        });
        step.supply(data.unwrap_or_else(|| panic!("unexpected read {read:?}")))
            .unwrap();
    }
    let output = step.finish_json().unwrap().map_err(|e| e.kind());
    (reads, output.map(|s| serde_json::from_str(&s).unwrap()))
}

fn read(slave_addr: u8, page: u8, offset: u8, len: usize) -> ReadRequest {
    ReadRequest {
        slave_addr,
        page,
        bank: 0,
        offset,
        len,
    }
}

#[test]
fn cmis53_area_and_named_step_are_signed_and_independently_gated() {
    assert_eq!(CMIS_53_LOWER[1], 0x53);
    let mut lower = CMIS_53_LOWER.to_vec();
    let mut page1 = CMIS_53_PAGE1.to_vec();
    lower[14..18].copy_from_slice(&[0xfe, 0x80, 0x80, 0xe8]); // −1.5 °C, 3.3 V
    page1[31] = 0x01; // only temperature supported; voltage bytes must not be read
    page1[32] &= !7; // isolate the scalar path from the lane monitor advertisements
    let mut xcvr = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-01h", &page1)]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(xcvr.standard().decoded_revision, Rev::CMIS_5_3);
    let typed = xcvr.readings().unwrap();
    assert_eq!(typed.standard, xcvr.standard());
    assert_eq!(
        (typed.temperature_c, typed.supply_voltage_v),
        (Some(-1.5), None)
    );
    assert_eq!(
        xcvr.get(concept("temperature_c")).unwrap().value,
        Value::Quantity(-1.5)
    );
    assert_eq!(
        xcvr.get(concept("supply_voltage_v")).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    let (reads, result) = drive(
        xcvr.begin_read_area(Area::Readings),
        &[(0x50, 0, 0, &lower), (0x50, 1, 128, &page1)],
    );
    assert_eq!(
        reads,
        [
            read(0x50, 0, 2, 1),
            read(0x50, 0, 1, 1),
            read(0x50, 1, 159, 1),
            read(0x50, 0, 14, 2),
            read(0x50, 1, 160, 1),
        ]
    );
    let result = result.unwrap();
    assert_eq!(result["standard"]["decoded_revision"], "5.3");
    assert_eq!(result["values"], json!({"temperature_c": -1.5}));
    let (named_reads, named) = drive(
        xcvr.begin_get(concept("temperature_c")),
        &[(0x50, 0, 0, &lower), (0x50, 1, 128, &page1)],
    );
    assert_eq!(named_reads, reads[..reads.len() - 1]);
    assert_eq!(named.unwrap()["value"], -1.5);
}

#[test]
fn cmis53_laser_temperature_selects_only_the_unique_advertised_word() {
    use openxcvr::xcvr::pure::{Reason, Support};
    let concept = Concept::LaserTemperatureC;
    let mut lower = CMIS_53_LOWER.to_vec();
    lower[22..24].copy_from_slice(&0xff80_u16.to_be_bytes());
    for (support, observable, expected) in [
        (0x08, 0, Ok(Some((20, 45.3203125)))),
        (0x10, 0, Ok(Some((22, -0.5)))),
        (0, 0, Ok(None)),
        (0x18, 0x06, Ok(None)), // Aux2 is TEC %, Aux3 is Vcc2.
        (0x18, 0, Err(ErrorKind::InvalidData)),
    ] {
        let mut page1 = CMIS_53_PAGE1.to_vec();
        page1[17] = observable;
        page1[31] = support | 1; // module temperature is independent
        page1[32] &= !7; // no lane-monitor payloads
        let mut xcvr = open_bytes(
            Bytes::Pages(&[("lower", &lower), ("page-01h", &page1)]),
            OpenOptions::default(),
        )
        .unwrap();
        let images = [
            (0x50, 0, 0, lower.as_slice()),
            (0x50, 1, 128, page1.as_slice()),
        ];
        let (ads, cap) = drive(xcvr.begin_supports(concept), &images);
        let mut expected_ads = vec![
            read(0x50, 0, 2, 1),
            read(0x50, 0, 1, 1),
            read(0x50, 1, 159, 1),
        ];
        if support != 0 {
            expected_ads.push(read(0x50, 1, 145, 1));
        }
        assert_eq!(ads, expected_ads, "capability must not fetch either word");
        let (reads, named) = drive(xcvr.begin_get(concept), &images);
        let (area_reads, area) = drive(xcvr.begin_read_area(Area::Readings), &images);
        let aux_reads: Vec<_> = area_reads
            .into_iter()
            .filter(|r| r.page == 0 && r.offset < 24 && usize::from(r.offset) + r.len > 20)
            .collect();
        match expected {
            Ok(Some((offset, value))) => {
                let word = read(0x50, 0, offset, 2);
                assert_eq!(reads, [ads, vec![word]].concat());
                assert_eq!(aux_reads, [word]);
                assert_eq!(cap.unwrap()["capabilities"][0]["supported"], true);
                assert_eq!(named.unwrap()["value"], value);
                assert_eq!(area.unwrap()["values"][concept.name()], value);
                assert_eq!(xcvr.get(concept).unwrap().value, Value::Quantity(value));
                assert_eq!(xcvr.readings().unwrap().laser_temperature_c, Some(value));
            }
            Ok(None) => {
                assert_eq!(reads, ads);
                assert!(aux_reads.is_empty());
                assert_eq!(cap.unwrap()["capabilities"][0]["reason"], "not_advertised");
                assert_eq!(
                    xcvr.supports(concept).unwrap(),
                    Support::Unsupported(Reason::NotAdvertised)
                );
                assert_eq!(named, Err(ErrorKind::Unsupported));
                assert!(area.unwrap()["values"].get(concept.name()).is_none());
            }
            Err(kind) => {
                assert_eq!(reads, ads);
                assert!(aux_reads.is_empty());
                assert_eq!((named, cap, area), (Err(kind), Err(kind), Err(kind)));
                let error = xcvr.supports(concept).unwrap_err();
                assert_eq!(error.kind(), kind);
                assert!(error
                    .message()
                    .contains("multiple alternative sources are advertised"));
                assert_eq!(xcvr.get(concept).unwrap_err().kind(), kind);
                assert_eq!(xcvr.readings().unwrap_err().kind(), kind);
                assert_eq!(xcvr.capabilities().unwrap_err().kind(), kind);
            }
        }
    }
}

#[test]
fn cmis53_laser_capabilities_respect_prerequisites_and_selected_capture_extent() {
    use openxcvr::xcvr::pure::{self, Reason, Request, Support};
    let concept = Concept::LaserTemperatureC;
    let support = |has_value| {
        if has_value {
            Support::Supported
        } else {
            Support::Unsupported(Reason::NotSupplied)
        }
    };
    let mut page1 = CMIS_53_PAGE1.to_vec();
    page1[17] &= !0x06;
    for (flags, len, has_value) in [
        (0x08, 22, true),
        (0x08, 21, false),
        (0x10, 22, false),
        (0x10, 24, true),
    ] {
        page1[31] = flags;
        let mut xcvr = open_bytes(
            Bytes::Pages(&[("lower", &CMIS_53_LOWER[..len]), ("page-01h", &page1)]),
            OpenOptions::default(),
        )
        .unwrap();
        assert_eq!(xcvr.supports(concept).unwrap(), support(has_value));
        let caps = xcvr.capabilities().unwrap();
        assert_eq!(
            caps.iter().find(|c| c.concept == concept).unwrap().support,
            support(has_value)
        );
    }

    // Exercise both missing Page 01h prerequisites in a sparse supplied view.
    // A complete word in the view does not substitute for either advertisement.
    let xcvr = open_bytes(
        Bytes::Pages(&[("lower", CMIS_53_LOWER)]),
        OpenOptions::default(),
    )
    .unwrap();
    let standard = xcvr.standard();
    for (supplied_offset, supplied_value, missing_offset) in [(145, 0, 159), (159, 0x08, 145)] {
        let mut view = supplied_snapshot(&[
            (0x50, 0, CMIS_53_LOWER),
            (0x50, supplied_offset, &[supplied_value]),
        ]);
        view.ranges[1].range.page = 1;
        assert_eq!(
            pure::supports(standard, concept, &view).unwrap(),
            support(false)
        );
        assert_eq!(
            pure::get(standard, concept, &view).unwrap_err().kind(),
            ErrorKind::NotSupplied
        );
        let request = Request::Concept(concept);
        for plan in [
            pure::read_plan(standard, request, &view),
            pure::capability_plan(standard, Some(request), &view),
        ] {
            let plan = plan.unwrap();
            assert_eq!(plan.reads.len(), 1);
            assert_eq!(
                (
                    plan.reads[0].range.page,
                    plan.reads[0].range.offset,
                    plan.reads[0].range.len
                ),
                (1, missing_offset, 1)
            );
        }
    }
    let mut flat = CMIS_53_LOWER.to_vec();
    flat[2] |= 0x80;
    let mut xcvr = open_bytes(Bytes::Pages(&[("lower", &flat)]), OpenOptions::default()).unwrap();
    let (reads, cap) = drive(xcvr.begin_supports(concept), &[(0x50, 0, 0, &flat)]);
    assert!(reads.iter().all(|r| r.page == 0 && r.offset <= 2));
    assert_eq!(cap.unwrap()["capabilities"][0]["reason"], "not_advertised");
    assert_eq!(
        xcvr.supports(concept).unwrap(),
        Support::Unsupported(Reason::NotAdvertised)
    );
}

#[test]
fn laser_and_tec_bindings_are_revision_qualified() {
    use openxcvr::generated::unified::{Unit, FAMILIES};
    let laser = Concept::LaserTemperatureC;
    let tec = Concept::TecCurrentMa;
    assert_eq!(laser.unit(), Some(Unit::C));
    assert_eq!(tec.unit(), Some(Unit::MA));
    let mut laser_sources = Vec::new();
    for rev in FAMILIES.iter().flat_map(|family| family.revisions) {
        for binding in rev.bindings {
            assert_ne!(
                binding.concept, tec,
                "unexpected TEC current binding at {:?}",
                rev.rev
            );
            if binding.concept == laser {
                assert!(binding.alternative);
                laser_sources.push((rev.rev, binding.field));
            }
        }
    }
    assert_eq!(
        laser_sources,
        [
            (Rev::CMIS_5_3, "aux2_mon_value"),
            (Rev::CMIS_5_3, "aux3_mon_value"),
            (Rev::CMIS_5_4, "aux2_mon_value"),
            (Rev::CMIS_5_4, "aux3_mon_value"),
        ]
    );
}

#[test]
fn cmis40_flat_and_missing_advertisement_are_not_measurements() {
    let flat =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-4-0-qsfpdd-flatmem.lower.bin");
    assert_eq!((flat[1], flat[2] & 0x80), (0x40, 0x80));
    let mut xcvr = open_bytes(
        Bytes::Pages(&[("lower", flat), ("page-01h", CMIS_53_PAGE1)]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(xcvr.standard().decoded_revision, Rev::CMIS_4_0);
    assert_eq!(
        xcvr.get(concept("temperature_c")).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    let (reads, result) = drive(xcvr.begin_read_area(Area::Readings), &[(0x50, 0, 0, flat)]);
    assert!(reads.iter().all(|r| r.page == 0 && r.offset <= 2));
    assert_eq!(result, Err(ErrorKind::Unsupported));

    let mut xcvr = open_bytes(
        Bytes::Pages(&[("lower", CMIS_53_LOWER)]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(
        xcvr.get(concept("temperature_c")).unwrap_err().kind(),
        ErrorKind::NotSupplied
    );
}

#[test]
fn sff8636_212_flat_has_page00_but_flags_qualify_each_reading() {
    assert_eq!(QSFP_212_LOWER[1], 0x0a);
    let mut lower = QSFP_212_LOWER.to_vec();
    let mut upper = QSFP_212_UPPER.to_vec();
    lower[2] |= 4; // flat, does not remove upper page 00h
    lower[22..24].copy_from_slice(&0xff80_u16.to_be_bytes());
    lower[26..28].copy_from_slice(&33000_u16.to_be_bytes());
    upper[92] = 0x10; // voltage only, byte 220 bit 4
    let mut xcvr = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(xcvr.standard().decoded_revision, Rev::SFF8636_2_12);
    assert_eq!(
        xcvr.get(concept("temperature_c")).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    let Value::Quantity(voltage) = xcvr.get(concept("supply_voltage_v")).unwrap().value else {
        panic!("not a quantity")
    };
    assert!((voltage - 3.3).abs() < 1e-12);
    let (reads, result) = drive(
        xcvr.begin_read_area(Area::Readings),
        &[
            (0x50, 0, 0, &lower[..2]),
            (0x50, 0, 220, &upper[92..93]),
            (0x50, 0, 26, &lower[26..28]),
        ],
    );
    // Rev 2.12 qualifies both scalar words as passive, but the advertisement
    // permits only voltage. Read it coherently without touching temperature.
    assert_eq!(
        reads,
        [
            read(0x50, 0, 1, 1),
            read(0x50, 0, 220, 1),
            read(0x50, 0, 26, 2)
        ]
    );
    let result = result.unwrap();
    assert_eq!(result["values"].as_object().unwrap().len(), 1);
    assert!((result["values"]["supply_voltage_v"].as_f64().unwrap() - 3.3).abs() < 1e-12);
}

#[test]
fn sfp_passive_without_ddm_never_requests_a2h() {
    let a0 = include_bytes!(
        "../../../../tests/fixtures/sff-8472/synthetic-dac-sfp10g-passive-cu.a0h.bin"
    );
    assert_eq!((a0[94], a0[92] & 0x40), (0, 0));
    let xcvr = open_bytes(
        Bytes::Pages(&[("a0h", a0)]),
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .unwrap();
    assert!(xcvr.standard().assumed);
    assert_eq!(xcvr.standard().decoded_revision, Rev::SFF8472_12_5);
    let (reads, result) = drive(xcvr.begin_read_area(Area::Readings), &[(0xa0, 0, 0, a0)]);
    assert!(reads.iter().all(|r| r.slave_addr == 0xa0));
    assert_eq!(result, Err(ErrorKind::Unsupported));
}

#[test]
fn cmis53_supported_member_without_bytes_stays_absent() {
    use openxcvr::xcvr::pure::{Reason, Support};
    assert_eq!(CMIS_53_LOWER[1], 0x53);
    assert_eq!(CMIS_53_PAGE1[31] & 3, 3);
    let mut xcvr = open_bytes(
        Bytes::Pages(&[("lower", &CMIS_53_LOWER[..16]), ("page-01h", CMIS_53_PAGE1)]),
        OpenOptions::default(),
    )
    .unwrap();
    let voltage = concept("supply_voltage_v");
    assert_eq!(
        xcvr.supports(voltage).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );
    assert_eq!(
        xcvr.get(voltage).unwrap_err().kind(),
        ErrorKind::NotSupplied
    );
    let typed = xcvr.readings().unwrap();
    assert_eq!(
        (typed.temperature_c, typed.supply_voltage_v),
        (Some(66.0), None)
    );
}

#[test]
fn cmis53_two_word_area_does_not_coalesce_payloads() {
    assert_eq!(CMIS_53_LOWER[1], 0x53);
    let mut page1 = CMIS_53_PAGE1.to_vec();
    page1[31] &= !0x18; // no auxiliary monitors in this two-word sample
    page1[32] &= !7; // isolate the two scalar monitors
    let xcvr = open_bytes(
        Bytes::Pages(&[("lower", CMIS_53_LOWER), ("page-01h", &page1)]),
        OpenOptions::default(),
    )
    .unwrap();
    let (reads, result) = drive(
        xcvr.begin_read_area(Area::Readings),
        &[(0x50, 0, 0, CMIS_53_LOWER), (0x50, 1, 128, &page1)],
    );
    assert_eq!(reads.last(), Some(&read(0x50, 1, 160, 1)));
    let mut payloads = reads[reads.len() - 3..reads.len() - 1].to_vec();
    payloads.sort_by_key(|r| r.offset);
    assert_eq!(payloads, [read(0x50, 0, 14, 2), read(0x50, 0, 16, 2)]);
    let result = result.unwrap();
    assert_eq!(result["values"]["temperature_c"], 66);
    assert!((result["values"]["supply_voltage_v"].as_f64().unwrap() - 3.1944).abs() < 1e-12);
}

#[test]
fn cmis40_paged_steps_read_qualified_module_monitors() {
    let lower =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-4-0-osfp-2x400g-dr4.lower.bin");
    let page1 = include_bytes!(
        "../../../../tests/fixtures/cmis/fboss-cmis-4-0-osfp-2x400g-dr4.page-01h.bin"
    );
    assert_eq!((lower[1], lower[2] & 0x80), (0x40, 0));
    assert_eq!(page1[31] & 3, 3);
    let mut xcvr = open_bytes(
        Bytes::Pages(&[("lower", lower), ("page-01h", page1)]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(xcvr.standard().decoded_revision, Rev::CMIS_4_0);
    assert!(xcvr.readings().unwrap().temperature_c.is_some());
    let (reads, result) = drive(
        xcvr.begin_read_area(Area::Readings),
        &[(0x50, 0, 0, lower), (0x50, 1, 128, page1)],
    );
    assert!(reads.contains(&read(0x50, 1, 159, 1)));
    assert!(reads.contains(&read(0x50, 0, 14, 2)));
    assert!(reads.contains(&read(0x50, 0, 16, 2)));
    assert!(result.unwrap()["values"]["temperature_c"].is_number());
}

#[test]
fn cmis54_pseudo_na_is_not_a_temperature_or_voltage() {
    let mut lower =
        include_bytes!("../../../../tests/fixtures/cmis/synthetic-cmis-5-4-qsfp-dd-vdm.lower.bin")
            .to_vec();
    let mut page1 = include_bytes!(
        "../../../../tests/fixtures/cmis/synthetic-cmis-5-4-qsfp-dd-vdm.page-01h.bin"
    )
    .to_vec();
    assert_eq!((lower[1], lower[2] & 0x80), (0x54, 0));
    page1[31] = 3;
    // CMIS 5.4 Table 7-8: the reserved extreme for each monitor is independent.
    lower[14..18].copy_from_slice(&[0x80, 0, 0x80, 0xe8]);
    let mut xcvr = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-01h", &page1)]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(xcvr.standard().decoded_revision, Rev::CMIS_5_4);
    let (reads, result) = drive(
        xcvr.begin_read_area(Area::Readings),
        &[(0x50, 0, 0, &lower), (0x50, 1, 128, &page1)],
    );
    assert!(reads.contains(&read(0x50, 1, 159, 1)));
    let values = result.unwrap();
    assert_eq!(values["values"].as_object().unwrap().len(), 1);
    assert!((values["values"]["supply_voltage_v"].as_f64().unwrap() - 3.3).abs() < 1e-12);
    assert_eq!(
        xcvr.get(concept("temperature_c")).unwrap_err().kind(),
        ErrorKind::NotSupplied
    );
    lower[16..18].fill(0);
    let mut xcvr = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-01h", &page1)]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(xcvr.readings().unwrap_err().kind(), ErrorKind::NotSupplied);
}

const SFP_11_A0: &[u8] =
    include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev11-0.a0h.bin");
const SFP_11_A2: &[u8] =
    include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev11-0.a2h.bin");

#[test]
fn sfp_qualified_editions_select_calibration_before_a2h() {
    use openxcvr::xcvr::pure::Support;
    let editions = [
        (0x05, Rev::SFF8472_11_0, SFP_11_A0, SFP_11_A2),
        (
            0x08,
            Rev::SFF8472_12_3,
            include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-3.a0h.bin")
                .as_slice(),
            include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-3.a2h.bin")
                .as_slice(),
        ),
        (
            0x09,
            Rev::SFF8472_12_4,
            include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-4.a0h.bin")
                .as_slice(),
            include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-4.a2h.bin")
                .as_slice(),
        ),
        (
            0x0a,
            Rev::SFF8472_12_5,
            include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-5.a0h.bin")
                .as_slice(),
            include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-5.a2h.bin")
                .as_slice(),
        ),
    ];
    for (code, revision, a0, a2) in editions {
        assert_eq!(a0[94], code);
        let mut a0 = a0.to_vec();
        let mut a2 = a2.to_vec();
        a2[96..100].copy_from_slice(&[0xff, 0x00, 0x7d, 0x00]); // −256, 32000
        a2[84..92].copy_from_slice(&[1, 128, 0xff, 0x80, 1, 64, 0xf8, 0x30]);
        // Same payload, different flag. External: (1.5 × −256 − 128) / 256 = −2;
        // (1.25 × 32000 − 2000) / 10000 = 3.8. Internal: −256/256 and 32000/10000.
        for (flags, temperature, voltage) in [(0x60, -1.0, 3.2), (0x50, -2.0, 3.8)] {
            a0[92] = flags;
            let external = flags == 0x50;
            let mut xcvr = open_bytes(
                Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
                OpenOptions::default(),
            )
            .unwrap();
            assert_eq!(xcvr.standard().reported_revision, code);
            assert_eq!(xcvr.standard().decoded_revision, revision);
            assert!(!xcvr.standard().assumed);
            let images = [
                (0xa0, 0, 0, a0.as_slice()),
                (0xa2, 0, 56, &a2[56..92]),
                (0xa2, 0, 96, &a2[96..106]),
            ];
            let typed = xcvr.readings().unwrap();
            assert_eq!(typed.standard, xcvr.standard());
            assert!(close(typed.temperature_c.unwrap(), temperature));
            assert!(close(typed.supply_voltage_v.unwrap(), voltage));
            let a0_reads = [read(0xa0, 0, 92, 1), read(0xa0, 0, 94, 1)];
            let mut area_reads = a0_reads.to_vec();
            for (name, constant_at, payload_at, expected) in [
                ("temperature_c", 84, 96, temperature),
                ("supply_voltage_v", 88, 98, voltage),
            ] {
                let concept = concept(name);
                assert_eq!(xcvr.supports(concept).unwrap(), Support::Supported);
                let Value::Quantity(value) = xcvr.get(concept).unwrap().value else {
                    panic!("not a quantity")
                };
                assert!(close(value, expected));
                let (reads, result) = drive(xcvr.begin_get(concept), &images);
                if code == 0x05 {
                    // The capture binding is edition-proven, but passive read
                    // metadata cannot express an isolated 11.0 qualification.
                    assert!(reads.is_empty());
                    assert_eq!(result, Err(ErrorKind::Unsupported));
                    continue;
                }
                let mut expected_reads = a0_reads.to_vec();
                if external {
                    expected_reads.push(read(0xa2, 0, constant_at, 4));
                }
                expected_reads.push(read(0xa2, 0, payload_at, 2));
                area_reads.extend_from_slice(&expected_reads[2..]);
                assert_eq!(reads, expected_reads, "{revision:?} {flags:#04x} {name}");
                assert!(close(result.unwrap()["value"].as_f64().unwrap(), expected));
            }
            let (mut reads, result) = drive(xcvr.begin_read_area(Area::Readings), &images);
            if code == 0x05 {
                assert!(reads.is_empty());
                assert_eq!(result, Err(ErrorKind::Unsupported));
                continue;
            }
            assert_eq!(reads[..2], a0_reads, "flags and revision precede A2h");
            area_reads.extend([
                read(0xa2, 0, 100, 2),
                read(0xa2, 0, 102, 2),
                read(0xa2, 0, 104, 2),
            ]);
            if external {
                area_reads.extend([
                    read(0xa2, 0, 56, 20),
                    read(0xa2, 0, 76, 4),
                    read(0xa2, 0, 80, 4),
                ]);
            }
            // Cross-field ordering is not part of the area contract.
            reads[2..].sort_by_key(|r| r.offset);
            area_reads[2..].sort_by_key(|r| r.offset);
            assert_eq!(reads, area_reads, "{revision:?} {flags:#04x}");
            let values = result.unwrap();
            assert!(close(
                values["values"]["temperature_c"].as_f64().unwrap(),
                temperature
            ));
            assert!(close(
                values["values"]["supply_voltage_v"].as_f64().unwrap(),
                voltage
            ));
        }
        // Calibration bit remains set when DDM drops. Also reject neither/both
        // calibration bits and legacy address-change requirements.
        for flags in [0x10, 0x20, 0x40, 0x70, 0x54, 0x64] {
            a0[92] = flags;
            let mut xcvr = open_bytes(
                Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
                OpenOptions::default(),
            )
            .unwrap();
            for (request, name) in [
                (xcvr.begin_read_area(Area::Readings), "area"),
                (xcvr.begin_get(concept("temperature_c")), "temperature_c"),
                (
                    xcvr.begin_get(concept("supply_voltage_v")),
                    "supply_voltage_v",
                ),
            ] {
                let (reads, result) = drive(request, &[(0xa0, 0, 0, &a0)]);
                if code == 0x05 {
                    assert!(reads.is_empty());
                } else {
                    assert_eq!(reads, [read(0xa0, 0, 92, 1), read(0xa0, 0, 94, 1)]);
                }
                assert_eq!(
                    result,
                    Err(ErrorKind::Unsupported),
                    "{revision:?} {flags:#04x} {name}"
                );
            }
            assert_eq!(xcvr.readings().unwrap_err().kind(), ErrorKind::Unsupported);
        }
    }
}

fn close(value: f64, expected: f64) -> bool {
    (value - expected).abs() < 1e-12
}

fn supplied_snapshot(parts: &[(u8, u8, &[u8])]) -> openxcvr::core::types::management::Snapshot {
    use openxcvr::core::types::management::*;
    let mut view = Snapshot {
        validity_interval: (MonoTime(0), MonoTime(1)),
        generation: ModuleGeneration(1),
        epoch: CacheEpoch(1),
        ranges: Vec::new(),
    };
    for &(address, offset, bytes) in parts {
        view.ranges.push(RangeObservation {
            range: Range {
                address,
                offset,
                bank: 0,
                page: 0,
                len: bytes.len().try_into().unwrap(),
            },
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
    view
}

#[test]
fn sfp_external_without_selected_constants_cannot_fall_back() {
    use openxcvr::{core::types::management::*, xcvr::pure};
    let mut a0 = SFP_11_A0.to_vec();
    assert_eq!(a0[94], 0x05);
    a0[92] = 0x50;
    let xcvr = open_bytes(Bytes::Pages(&[("a0h", &a0)]), OpenOptions::default()).unwrap();
    let standard = xcvr.standard();
    let mut view = supplied_snapshot(&[
        (0x50, 0, &a0),
        (0x51, 84, &[1, 128]), // real slope; its offset and both voltage constants are absent
        (0x51, 96, &[0xff, 0x00, 0x7d, 0x00]), // both measurements are supplied
    ]);
    for name in ["temperature_c", "supply_voltage_v"] {
        assert_eq!(
            pure::get(standard, concept(name), &view)
                .unwrap_err()
                .kind(),
            ErrorKind::NotSupplied
        );
    }
    assert_eq!(
        pure::readings(standard, &view).unwrap_err().kind(),
        ErrorKind::NotSupplied
    );

    // Flip only the flags, keeping the same sparse A2h observations. Internal
    // readings do not need the absent constants (or use the supplied slope).
    view.ranges[0].outcome = RangeOutcome::Bytes({
        a0[92] = 0x60;
        a0
    });
    let typed = pure::readings(standard, &view).unwrap();
    assert!(close(typed.temperature_c.unwrap(), -1.0));
    assert!(close(typed.supply_voltage_v.unwrap(), 3.2));
}

#[test]
fn sfp_unbound_editions_do_not_acquire_a2h_even_with_valid_flags() {
    let older = [
        include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-extcal-sfp10g-sr.a0h.bin")
            .as_slice(),
        include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev11-3.a0h.bin")
            .as_slice(),
        include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev11-4.a0h.bin")
            .as_slice(),
    ];
    for (code, a0) in [0x04, 0x06, 0x07].into_iter().zip(older) {
        assert_eq!(a0[94], code);
        let mut a0 = a0.to_vec();
        a0[92] = 0x50;
        let mut xcvr = open_bytes(
            Bytes::Pages(&[("a0h", &a0), ("a2h", SFP_11_A2)]),
            OpenOptions::default(),
        )
        .unwrap();
        assert_eq!(xcvr.standard().reported_revision, code);
        assert!(!xcvr.standard().assumed);
        let (reads, result) = drive(xcvr.begin_read_area(Area::Readings), &[]);
        assert!(reads.is_empty());
        assert_eq!(result, Err(ErrorKind::Unsupported));
        assert_eq!(xcvr.readings().unwrap_err().kind(), ErrorKind::Unsupported);
    }
}

#[test]
fn sfp_tx_qualified_reads_project_only_the_selected_scalar() {
    for (code, a0) in [
        (
            0x08,
            include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-3.a0h.bin")
                .as_slice(),
        ),
        (
            0x09,
            include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-4.a0h.bin")
                .as_slice(),
        ),
        (
            0x0a,
            include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-5.a0h.bin")
                .as_slice(),
        ),
    ] {
        assert_eq!(a0[94], code);
        let mut a0 = a0.to_vec();
        let mut a2 = [0; 128];
        a2[76..84].copy_from_slice(&[1, 128, 0xff, 0x06, 1, 64, 0xf6, 0x3c]);
        a2[100..104].copy_from_slice(&[0x02, 0xee, 0x07, 0xd0]); // 750 and 2000 A/D counts
        let a0_reads = [read(0xa0, 0, 92, 1), read(0xa0, 0, 94, 1)];
        for flags in [0x60, 0x50, 0x10, 0x20, 0x40, 0x70, 0x54, 0x64] {
            a0[92] = flags;
            let mut xcvr = open_bytes(
                Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
                OpenOptions::default(),
            )
            .unwrap();
            let admitted = matches!(flags, 0x50 | 0x60);
            let external = flags == 0x50;
            let mut area_reads = a0_reads.to_vec();
            let mut named_values = Vec::new();
            for (name, constant, word) in [("tx_power_dbm", 80, 102), ("tx_bias_ma", 76, 100)] {
                let mut reads = a0_reads.to_vec();
                let mut images = vec![(0xa0, 0, 0, a0.as_slice())];
                if admitted {
                    if external {
                        reads.push(read(0xa2, 0, constant, 4));
                        images.push((
                            0xa2,
                            0,
                            usize::from(constant),
                            &a2[usize::from(constant)..usize::from(constant) + 4],
                        ));
                    }
                    reads.push(read(0xa2, 0, word, 2));
                    images.push((
                        0xa2,
                        0,
                        usize::from(word),
                        &a2[usize::from(word)..usize::from(word) + 2],
                    ));
                    area_reads.extend_from_slice(&reads[2..]);
                }
                let (actual, result) = drive(xcvr.begin_get(concept(name)), &images);
                assert_eq!(actual, reads, "{code:#04x} {flags:#04x} {name}");
                if !admitted {
                    assert_eq!(result, Err(ErrorKind::Unsupported));
                    assert_eq!(
                        xcvr.get(concept(name)).unwrap_err().kind(),
                        ErrorKind::Unsupported
                    );
                    continue;
                }
                let result = result.unwrap();
                let lanes = result["value"]
                    .as_array()
                    .expect("transmit reading has lanes");
                assert_eq!(lanes.len(), 1);
                assert_eq!(lanes[0]["lane"], 1);
                if external && word == 102 {
                    assert_eq!(lanes[0]["value"], json!({"no_power": true}));
                }
                named_values.push((name, result["value"].clone()));
            }

            let mut images = vec![(0xa0, 0, 0, a0.as_slice())];
            if admitted {
                assert_eq!(
                    xcvr.field("tx_power", Some(1)).unwrap_err().kind(),
                    ErrorKind::InvalidRequest
                );
                let raw = xcvr.field("tx_power", None).unwrap();
                assert_eq!(raw.lane, None);
                assert_eq!(raw.raw, a2[102..104]);
                images.push((0xa2, 0, 96, &a2[96..106]));
                area_reads.extend([
                    read(0xa2, 0, 96, 2),
                    read(0xa2, 0, 98, 2),
                    read(0xa2, 0, 104, 2),
                ]);
                if external {
                    images.push((0xa2, 0, 56, &a2[56..92]));
                    area_reads.extend([
                        read(0xa2, 0, 56, 20),
                        read(0xa2, 0, 84, 4),
                        read(0xa2, 0, 88, 4),
                    ]);
                }
            }
            let (mut actual, result) = drive(xcvr.begin_read_area(Area::Readings), &images);
            assert_eq!(actual[..2], a0_reads);
            actual[2..].sort_by_key(|read| read.offset);
            area_reads[2..].sort_by_key(|read| read.offset);
            assert_eq!(actual, area_reads, "{code:#04x} {flags:#04x} area");
            if admitted {
                let area = result.unwrap();
                let typed = xcvr.readings().unwrap().values();
                for (name, named) in named_values {
                    assert_eq!(
                        area["values"][name], named,
                        "{code:#04x} {flags:#04x} {name}"
                    );
                    let concept = concept(name);
                    let value = xcvr.get(concept).unwrap().value;
                    assert!(
                        typed.contains(&(concept, value)),
                        "typed capture area equals get"
                    );
                }
            } else {
                assert_eq!(result, Err(ErrorKind::Unsupported));
            }
        }
    }
}

#[test]
fn sfp_tx_missing_external_constant_is_not_a_measurement() {
    let mut a0 =
        include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-5.a0h.bin")
            .to_vec();
    assert_eq!(a0[94], 0x0a);
    a0[92] = 0x50;
    let xcvr = open_bytes(Bytes::Pages(&[("a0h", &a0)]), OpenOptions::default()).unwrap();
    let standard = xcvr.standard();
    // Both measurement words are supplied. Leaving out either half of each
    // constant pair must still fail; the other half is not a default.
    for (name, constant) in [("tx_power_dbm", 80), ("tx_bias_ma", 76)] {
        for (offset, bytes) in [(constant, [1, 128]), (constant + 2, [0xff, 0x06])] {
            let view = supplied_snapshot(&[
                (0x50, 0, &a0),
                (0x51, offset, &bytes),
                (0x51, 100, &[0x02, 0xee, 0x27, 0x10]),
            ]);
            assert_eq!(
                openxcvr::xcvr::pure::get(standard, concept(name), &view)
                    .unwrap_err()
                    .kind(),
                ErrorKind::NotSupplied
            );
        }
    }
}

#[test]
fn other_lane_readings_are_not_bound_outside_the_qualified_editions() {
    for pages in [
        [("a0h", SFP_11_A0), ("a2h", SFP_11_A2)],
        [("lower", CMIS_53_LOWER), ("page-01h", CMIS_53_PAGE1)],
        [("lower", QSFP_212_LOWER), ("page-00h", QSFP_212_UPPER)],
    ] {
        let mut xcvr = open_bytes(Bytes::Pages(&pages), OpenOptions::default()).unwrap();
        for name in ["tx_power_dbm", "tx_bias_ma", "rx_power_dbm"] {
            if xcvr.standard().decoded_revision == Rev::SFF8636_2_12
                && matches!(name, "tx_power_dbm" | "rx_power_dbm")
            {
                continue; // Covered by the exact-edition QSFP tests below.
            }
            if xcvr.standard().decoded_revision == Rev::CMIS_5_3
                && matches!(name, "tx_power_dbm" | "tx_bias_ma" | "rx_power_dbm")
            {
                continue; // Covered by the CMIS lane monitor qualification tests.
            }
            let concept = concept(name);
            assert_eq!(
                xcvr.get(concept).unwrap_err().kind(),
                ErrorKind::Unsupported
            );
            let (reads, result) = drive(xcvr.begin_get(concept), &[]);
            assert!(reads.is_empty());
            assert_eq!(result, Err(ErrorKind::Unsupported));
        }
    }
}

fn put_f32(buf: &mut [u8], offset: usize, value: f32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

/// Independent of the observer: degree-0 at A2h 72 through degree-4 at A2h 56,
/// result in 0.1 µW counts, then 1/10_000_000 W per count.
fn rx_watts(raw: u16, coefficients: [f32; 5]) -> f64 {
    let r = f64::from(raw);
    let mut power = 1.0;
    let mut counts = 0.0;
    for coefficient in coefficients {
        counts += f64::from(coefficient) * power;
        power *= r;
    }
    counts / 10_000_000.0
}

fn rx_dbm(watts: f64) -> f64 {
    10.0 * (watts.log10() + 3.0)
}

#[test]
fn sfp_rx_power_follows_the_selected_calibration_and_does_not_invent_a_value() {
    use openxcvr::{
        core::transport::Transport,
        xcvr::{pure, Dbm, Value},
        ModuleError,
    };
    use std::{cell::RefCell, rc::Rc};

    let rx = concept("rx_power_dbm");
    let editions = [
        (
            0x08,
            include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-3.a0h.bin")
                .as_slice(),
        ),
        (
            0x09,
            include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-4.a0h.bin")
                .as_slice(),
        ),
        (
            0x0a,
            include_bytes!("../../../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-5.a0h.bin")
                .as_slice(),
        ),
    ];
    for (code, base) in editions {
        assert_eq!(base[94], code);
        let mut a0 = base.to_vec();
        let mut a2 = vec![0u8; 128];
        // Degree 0 = 1000, degree 1 = 100, degree 2 = 10. Raw 3 → 1390 counts.
        put_f32(&mut a2, 72, 1000.0);
        put_f32(&mut a2, 68, 100.0);
        put_f32(&mut a2, 64, 10.0);
        let raw = 3u16;
        a2[104..106].copy_from_slice(&raw.to_be_bytes());
        let watts = rx_watts(raw, [1000.0, 100.0, 10.0, 0.0, 0.0]);
        let expected = rx_dbm(watts);
        let internal_only = rx_dbm(rx_watts(raw, [0.0, 1.0, 0.0, 0.0, 0.0]));
        assert!((expected - internal_only).abs() > 1.0);
        let a0_reads = [read(0xa0, 0, 92, 1), read(0xa0, 0, 94, 1)];
        for flags in [0x60u8, 0x50, 0x10, 0x20, 0x40, 0x70, 0x54, 0x64] {
            a0[92] = flags;
            let admitted = matches!(flags, 0x50 | 0x60);
            let external = flags == 0x50;
            let mut xcvr = open_bytes(
                Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
                OpenOptions::default(),
            )
            .unwrap();
            assert_eq!(xcvr.standard().reported_revision, code);
            let (supports_reads, supports) = drive(xcvr.begin_supports(rx), &[(0xa0, 0, 0, &a0)]);
            assert!(
                supports_reads.iter().all(|r| r.slave_addr == 0xa0),
                "{code:#04x} {flags:#04x} capabilities read a sample: {supports_reads:?}"
            );
            if !admitted {
                let answer = supports.expect("support is answered without a sample");
                assert_eq!(answer["capabilities"][0]["concept"], "rx_power_dbm");
                assert_eq!(answer["capabilities"][0]["supported"], false);
                assert_eq!(xcvr.get(rx).unwrap_err().kind(), ErrorKind::Unsupported);
                let (reads, result) = drive(xcvr.begin_get(rx), &[(0xa0, 0, 0, &a0)]);
                if code == 0x08 || code == 0x09 || code == 0x0a {
                    assert_eq!(reads, a0_reads);
                }
                assert_eq!(result, Err(ErrorKind::Unsupported));
                assert!(xcvr.field("rx_power", Some(1)).is_err());
                continue;
            }
            let answer = supports.expect("admitted support");
            assert_eq!(answer["capabilities"][0]["supported"], true);
            let value = xcvr.get(rx).unwrap().value;
            let Value::Lanes(lanes) = &value else {
                panic!("{code:#04x} {flags:#04x}: not lanes");
            };
            assert_eq!(lanes.len(), 1);
            assert_eq!(lanes[0].lane, 1);
            let Value::Dbm(dbm) = &lanes[0].value else {
                panic!("lane value {value:?}");
            };
            let want = if external { expected } else { internal_only };
            match dbm {
                Dbm::Value(got) => assert!(
                    (*got - want).abs() < 1e-9,
                    "{code:#04x} {flags:#04x}: got {got}, expected {want}"
                ),
                Dbm::NoPower => panic!("{code:#04x} {flags:#04x}: invented no_power"),
            }
            let images = [
                (0xa0, 0, 0, a0.as_slice()),
                (0xa2, 0, 56, &a2[56..76]),
                (0xa2, 0, 104, &a2[104..106]),
            ];
            let (actual, result) = drive(xcvr.begin_get(rx), &images);
            assert_eq!(actual[..2], a0_reads, "{code:#04x} {flags:#04x}");
            let mut data = actual[2..].to_vec();
            data.sort_by_key(|r| (r.offset, r.len));
            let mut expected_data = vec![read(0xa2, 0, 104, 2)];
            if external {
                expected_data.insert(0, read(0xa2, 0, 56, 20));
            }
            assert_eq!(
                data, expected_data,
                "{code:#04x} {flags:#04x} ranges {actual:?}"
            );
            let result = result.unwrap();
            assert_eq!(result["value"][0]["lane"], 1);
            assert!((result["value"][0]["value"]["dbm"].as_f64().unwrap() - want).abs() < 1e-9);
            assert_eq!(
                xcvr.field("rx_power", Some(1)).unwrap_err().kind(),
                ErrorKind::InvalidRequest
            );
            let raw_field = xcvr.field("rx_power", None).unwrap();
            assert_eq!(raw_field.lane, None);
            assert_eq!(raw_field.raw, a2[104..106]);
        }

        // Internal 10000 counts is 0 dBm. Raw 0 is calibrated zero, so no_power.
        for (raw, no_power) in [(10_000u16, false), (0, true)] {
            a0[92] = 0x60;
            a2[104..106].copy_from_slice(&raw.to_be_bytes());
            let mut xcvr = open_bytes(
                Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
                OpenOptions::default(),
            )
            .unwrap();
            let Value::Lanes(lanes) = xcvr.get(rx).unwrap().value else {
                panic!("internal lanes");
            };
            let Value::Dbm(dbm) = &lanes[0].value else {
                panic!("internal dbm");
            };
            if no_power {
                assert_eq!(*dbm, Dbm::NoPower, "{code:#04x} raw 0");
            } else {
                let Dbm::Value(got) = *dbm else {
                    panic!("{code:#04x} internal 10000 was no_power");
                };
                assert!(got.abs() < 1e-9, "{code:#04x} internal 10000 → {got}");
            }
        }

        // Raw 0 with positive degree-0 is 0 dBm, not no_power. Exact polynomial
        // zero with a nonzero raw is no_power. A swapped or dropped term is not 0 dBm.
        a0[92] = 0x50;
        a2[56..76].fill(0);
        put_f32(&mut a2, 72, 10_000.0);
        a2[104..106].copy_from_slice(&0u16.to_be_bytes());
        let mut xcvr = open_bytes(
            Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
            OpenOptions::default(),
        )
        .unwrap();
        let Value::Lanes(lanes) = xcvr.get(rx).unwrap().value else {
            panic!("c0 lanes");
        };
        match &lanes[0].value {
            Value::Dbm(Dbm::Value(got)) => assert!(got.abs() < 1e-9, "{code:#04x} c0 got {got}"),
            other => panic!("{code:#04x} raw 0 with c0=10000 was {other:?}"),
        }
        a2[56..76].fill(0);
        a2[104..106].copy_from_slice(&4_000u16.to_be_bytes());
        let mut xcvr = open_bytes(
            Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
            OpenOptions::default(),
        )
        .unwrap();
        let Value::Lanes(lanes) = xcvr.get(rx).unwrap().value else {
            panic!("zero lanes");
        };
        assert_eq!(lanes[0].value, Value::Dbm(Dbm::NoPower));

        // Missing or unavailable selected coefficients do not become zero or internal.
        a0[92] = 0x50;
        a2[104..106].copy_from_slice(&10_000u16.to_be_bytes());
        put_f32(&mut a2, 72, 10_000.0);
        let opened = open_bytes(Bytes::Pages(&[("a0h", &a0)]), OpenOptions::default()).unwrap();
        let standard = opened.standard();
        for omit in [56u8, 60, 64, 68, 72] {
            let mut parts = vec![(0x50, 0, a0.as_slice()), (0x51, 104, &a2[104..106])];
            let slices = [56, 60, 64, 68, 72]
                .into_iter()
                .filter(|offset| *offset != omit)
                .map(|offset| {
                    (
                        0x51,
                        offset,
                        &a2[usize::from(offset)..usize::from(offset) + 4],
                    )
                })
                .collect::<Vec<_>>();
            parts.extend(slices);
            let view = supplied_snapshot(&parts);
            assert_eq!(
                pure::get(standard, rx, &view).unwrap_err().kind(),
                ErrorKind::NotSupplied,
                "{code:#04x} omitted {omit}"
            );
        }
        let mut view = supplied_snapshot(&[
            (0x50, 0, &a0),
            (0x51, 104, &a2[104..106]),
            (0x51, 60, &a2[60..76]),
        ]);
        view.ranges
            .push(openxcvr::core::types::management::RangeObservation {
                range: openxcvr::core::types::management::Range {
                    address: 0x51,
                    bank: 0,
                    page: 0,
                    offset: 56,
                    len: 4,
                },
                outcome: openxcvr::core::types::management::RangeOutcome::Absent,
                stamp: view.ranges[0].stamp.clone(),
                requester: openxcvr::core::types::management::ReadRequester::PassiveInspection,
            });
        assert_eq!(
            pure::get(standard, rx, &view).unwrap_err().kind(),
            ErrorKind::NotSupplied,
            "{code:#04x} unavailable degree 4"
        );

        // Recording transport issues the same selected ranges as the step.
        a0[92] = 0x50;
        put_f32(&mut a2, 68, 20.0);
        put_f32(&mut a2, 72, 8_000.0);
        a2[64..68].fill(0);
        a2[56..64].fill(0);
        a2[104..106].copy_from_slice(&100u16.to_be_bytes());
        struct Tape {
            a0: Vec<u8>,
            a2: Vec<u8>,
            calls: Rc<RefCell<Vec<ReadRequest>>>,
        }
        impl Transport for Tape {
            fn read(
                &mut self,
                slave_addr: u8,
                _page: u8,
                _bank: u8,
                offset: u8,
                buf: &mut [u8],
            ) -> Result<(), ModuleError> {
                self.calls
                    .borrow_mut()
                    .push(read(slave_addr, 0, offset, buf.len()));
                let image = match slave_addr {
                    0x50 | 0xa0 => self.a0.as_slice(),
                    0x51 | 0xa2 => self.a2.as_slice(),
                    _ => return Err(ModuleError::Io("unexpected slave".into())),
                };
                let start = usize::from(offset);
                buf.copy_from_slice(
                    image
                        .get(start..start + buf.len())
                        .ok_or_else(|| ModuleError::Io("short image".into()))?,
                );
                Ok(())
            }
            fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
                Err(ModuleError::Io("unexpected write".into()))
            }
            fn probe(&mut self) -> Result<(), ModuleError> {
                Err(ModuleError::Io("unexpected probe".into()))
            }
        }
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut xcvr = openxcvr::xcvr::open_transport(
            Tape {
                a0: a0.clone(),
                a2: a2.clone(),
                calls: Rc::clone(&calls),
            },
            OpenOptions::default(),
        )
        .unwrap();
        calls.borrow_mut().clear();
        let Value::Lanes(lanes) = xcvr.get(rx).unwrap().value else {
            panic!("recording lanes");
        };
        let recorded = calls.borrow().clone();
        assert_eq!(
            recorded[..2],
            a0_reads,
            "{code:#04x} recording {recorded:?}"
        );
        let mut data = recorded[2..].to_vec();
        data.sort_by_key(|r| (r.offset, r.len));
        assert_eq!(
            data,
            vec![read(0xa2, 0, 56, 20), read(0xa2, 0, 104, 2)],
            "{code:#04x} recording data {recorded:?}"
        );
        match &lanes[0].value {
            Value::Dbm(Dbm::Value(got)) => assert!(got.abs() < 1e-9, "{got}"),
            other => panic!("{code:#04x} recording value {other:?}"),
        }
    }
}

const QSFP_POWER_WORDS: [u8; 8] = [0x27, 0x10, 0, 0, 0x03, 0xe8, 0, 100];
const QSFP_POWER_LANES: [(u16, Option<f64>); 4] = [
    (1, Some(0.0)),
    (2, None),
    (3, Some(-10.0)),
    (4, Some(-20.0)),
];

struct QsfpMonitor {
    name: &'static str,
    /// Affirmative bit of byte 220. Clear does not admit the concept.
    bit: u8,
    words: [u8; 4],
}

const QSFP_MONITORS: [QsfpMonitor; 2] = [
    QsfpMonitor {
        name: "tx_power_dbm",
        bit: 0x04,
        words: [50, 52, 54, 56],
    },
    QsfpMonitor {
        name: "rx_power_dbm",
        bit: 0x08,
        words: [34, 36, 38, 40],
    },
];

fn check_optical_lanes(value: Value, expected: &[(u16, Option<f64>)]) {
    use openxcvr::xcvr::Dbm;
    let Value::Lanes(lanes) = value else {
        panic!("not lane data: {value:?}");
    };
    assert_eq!(lanes.len(), expected.len());
    for (reading, &(lane, dbm)) in lanes.iter().zip(expected) {
        assert_eq!(reading.lane, lane);
        match (&reading.value, dbm) {
            (Value::Dbm(Dbm::Value(got)), Some(want)) => {
                assert!(close(*got, want), "{got} vs {want}")
            }
            (Value::Dbm(Dbm::NoPower), None) => {}
            (other, want) => panic!("lane {lane}: {other:?} vs {want:?}"),
        }
    }
}

fn place_qsfp_power_words(lower: &mut [u8]) {
    lower[34..42].copy_from_slice(&QSFP_POWER_WORDS);
    lower[50..58].copy_from_slice(&QSFP_POWER_WORDS);
}

fn qsfp_power_images<'a>(lower: &'a [u8], upper: &'a [u8]) -> [(u8, u8, usize, &'a [u8]); 4] {
    [
        (0x50, 0, 0, &lower[..2]),
        (0x50, 0, 220, &upper[92..93]),
        (0x50, 0, 34, &lower[34..42]),
        (0x50, 0, 50, &lower[50..58]),
    ]
}

fn sorted_reads(reads: &[ReadRequest]) -> Vec<ReadRequest> {
    let mut reads = reads.to_vec();
    reads.sort_by_key(|read| (read.offset, read.len));
    reads
}

#[test]
fn qsfp_optical_power_advertisement_and_words_are_separate_and_edition_gated() {
    use openxcvr::xcvr::pure::{Reason, Support};
    let rev211 =
        include_bytes!("../../../../tests/fixtures/sff-8636/synthetic-sff8636-rev2-11.lower.bin");
    let rev28 =
        include_bytes!("../../../../tests/fixtures/sff-8636/synthetic-sff8636-rev2-8.lower.bin");
    for (revision, base, upper) in [
        (
            0x09,
            rev211.as_slice(),
            include_bytes!(
                "../../../../tests/fixtures/sff-8636/synthetic-sff8636-rev2-11.page-00h.bin"
            )
            .as_slice(),
        ),
        (0x0a, QSFP_212_LOWER, QSFP_212_UPPER),
        (0x08, rev28.as_slice(), QSFP_212_UPPER),
    ] {
        assert_eq!(base[1], revision);
        let mut lower = base.to_vec();
        place_qsfp_power_words(&mut lower);
        let mut upper = upper.to_vec();
        // Opposing single-bit masks. The other region's nonzero samples must
        // not be read, and a clear bit never requests its monitor words.
        for flags in [0x04u8, 0x08] {
            upper[92] = flags;
            for monitor in QSFP_MONITORS {
                let named = concept(monitor.name);
                let mut xcvr = open_bytes(
                    Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
                    OpenOptions::default(),
                )
                .unwrap();
                let (reads, response) = drive(
                    xcvr.begin_supports(named),
                    &[(0x50, 0, 0, &lower[..2]), (0x50, 0, 220, &upper[92..93])],
                );
                if revision == 0x08 {
                    assert!(reads.is_empty(), "{revision:#04x} {}", monitor.name);
                    assert_eq!(
                        xcvr.supports(named).unwrap(),
                        Support::Unsupported(Reason::RevisionHasNone)
                    );
                    assert_eq!(xcvr.get(named).unwrap_err().kind(), ErrorKind::Unsupported);
                    continue;
                }
                let prelude = [read(0x50, 0, 1, 1), read(0x50, 0, 220, 1)];
                assert_eq!(
                    reads, prelude,
                    "{revision:#04x} {} capabilities",
                    monitor.name
                );
                let admitted = flags & monitor.bit != 0;
                assert_eq!(
                    response.unwrap()["capabilities"][0]["supported"],
                    admitted,
                    "{revision:#04x} {} {flags:#04x}",
                    monitor.name
                );
                let (reads, response) =
                    drive(xcvr.begin_get(named), &qsfp_power_images(&lower, &upper));
                let mut expected_reads = prelude.to_vec();
                if admitted {
                    expected_reads.extend(monitor.words.map(|offset| read(0x50, 0, offset, 2)));
                }
                assert_eq!(
                    reads, expected_reads,
                    "{revision:#04x} {} {flags:#04x}",
                    monitor.name
                );
                assert_eq!(
                    xcvr.supports(named).unwrap(),
                    if admitted {
                        Support::Supported
                    } else {
                        Support::Unsupported(Reason::NotAdvertised)
                    }
                );
                if admitted {
                    check_optical_lanes(xcvr.get(named).unwrap().value, &QSFP_POWER_LANES);
                    let (reads, area) = drive(
                        xcvr.begin_read_area(Area::Readings),
                        &qsfp_power_images(&lower, &upper),
                    );
                    assert_eq!(reads, expected_reads);
                    let area = area.unwrap();
                    assert_eq!(area["values"].as_object().unwrap().len(), 1);
                    assert_eq!(area["values"][monitor.name], response.unwrap()["value"]);
                } else {
                    assert_eq!(response, Err(ErrorKind::Unsupported));
                    assert_eq!(xcvr.get(named).unwrap_err().kind(), ErrorKind::Unsupported);
                }
            }
        }
        if revision == 0x08 {
            continue;
        }
        // Reserved bits and the other measurement bit do not admit TX.
        // When both affirmative bits are set, named TX still ignores RX words;
        // the area reports both concepts.
        let tx = concept("tx_power_dbm");
        for flags in [0xcbu8, 0xcf] {
            upper[92] = flags;
            let mut xcvr = open_bytes(
                Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
                OpenOptions::default(),
            )
            .unwrap();
            let admitted = flags & 0x04 != 0;
            let (reads, response) = drive(xcvr.begin_get(tx), &qsfp_power_images(&lower, &upper));
            let mut expected_reads = vec![read(0x50, 0, 1, 1), read(0x50, 0, 220, 1)];
            if admitted {
                expected_reads.extend([50, 52, 54, 56].map(|offset| read(0x50, 0, offset, 2)));
            }
            assert_eq!(reads, expected_reads, "{revision:#04x} TX {flags:#04x}");
            if !admitted {
                assert_eq!(response, Err(ErrorKind::Unsupported));
                assert_eq!(
                    xcvr.supports(tx).unwrap(),
                    Support::Unsupported(Reason::NotAdvertised)
                );
                continue;
            }
            let tx_value = response.unwrap()["value"].clone();
            check_optical_lanes(xcvr.get(tx).unwrap().value, &QSFP_POWER_LANES);
            let (rx_reads, rx_response) = drive(
                xcvr.begin_get(concept("rx_power_dbm")),
                &qsfp_power_images(&lower, &upper),
            );
            assert_eq!(
                rx_reads,
                [
                    read(0x50, 0, 1, 1),
                    read(0x50, 0, 220, 1),
                    read(0x50, 0, 34, 2),
                    read(0x50, 0, 36, 2),
                    read(0x50, 0, 38, 2),
                    read(0x50, 0, 40, 2),
                ]
            );
            let (reads, area) = drive(
                xcvr.begin_read_area(Area::Readings),
                &qsfp_power_images(&lower, &upper),
            );
            assert_eq!(reads[..2], [read(0x50, 0, 1, 1), read(0x50, 0, 220, 1)]);
            assert_eq!(
                sorted_reads(&reads[2..]),
                sorted_reads(
                    &[34, 36, 38, 40, 50, 52, 54, 56].map(|offset| read(0x50, 0, offset, 2))
                )
            );
            let area = area.unwrap();
            assert_eq!(area["values"].as_object().unwrap().len(), 2);
            assert_eq!(area["values"]["tx_power_dbm"], tx_value);
            assert_eq!(
                area["values"]["rx_power_dbm"],
                rx_response.unwrap()["value"]
            );
        }
    }
}

#[test]
fn qsfp_optical_partial_inputs_preserve_lane_ids_and_never_join_two_half_words() {
    use openxcvr::{
        core::types::management::*,
        xcvr::pure::{self, Reason, Support},
    };
    for monitor in QSFP_MONITORS {
        let named = concept(monitor.name);
        let base = usize::from(monitor.words[0]);
        let mut lower = QSFP_212_LOWER.to_vec();
        place_qsfp_power_words(&mut lower);
        let mut upper = QSFP_212_UPPER.to_vec();
        upper[92] = monitor.bit;
        let mut no_advertisement = open_bytes(
            Bytes::Pages(&[("lower", &lower), ("page-00h", &upper[..92])]),
            OpenOptions::default(),
        )
        .unwrap();
        assert_eq!(
            no_advertisement.supports(named).unwrap(),
            Support::Unsupported(Reason::NotSupplied),
            "{}",
            monitor.name
        );
        assert_eq!(
            no_advertisement.get(named).unwrap_err().kind(),
            ErrorKind::NotSupplied
        );
        let mut no_sample = open_bytes(
            Bytes::Pages(&[("lower", &lower[..base]), ("page-00h", &upper)]),
            OpenOptions::default(),
        )
        .unwrap();
        assert_eq!(
            no_sample.supports(named).unwrap(),
            Support::Unsupported(Reason::NotSupplied)
        );
        assert_eq!(
            no_sample.get(named).unwrap_err().kind(),
            ErrorKind::NotSupplied
        );
        let mut prefix = open_bytes(
            Bytes::Pages(&[("lower", &lower[..base + 3]), ("page-00h", &upper)]),
            OpenOptions::default(),
        )
        .unwrap();
        assert_eq!(prefix.supports(named).unwrap(), Support::Supported);
        check_optical_lanes(prefix.get(named).unwrap().value, &[(1, Some(0.0))]);
        let typed = prefix.readings().unwrap();
        assert!(typed.tx_bias_ma.is_none());
        let lanes = if monitor.name == "tx_power_dbm" {
            assert!(typed.rx_power_dbm.is_none());
            typed.tx_power_dbm.as_ref().unwrap()
        } else {
            assert!(typed.tx_power_dbm.is_none());
            typed.rx_power_dbm.as_ref().unwrap()
        };
        assert_eq!(lanes.len(), 1);

        let standard = prefix.standard();
        let lane3 = usize::from(monitor.words[2]);
        let lane4 = usize::from(monitor.words[3]);
        let mut view = supplied_snapshot(&[
            (0x50, 1, &lower[1..2]),
            (0x50, 220, &[monitor.bit]),
            (0x50, monitor.words[0], &lower[base..base + 2]),
            (0x50, monitor.words[2], &lower[lane3..lane3 + 1]),
            (0x50, monitor.words[2] + 1, &lower[lane3 + 1..lane3 + 2]),
            (0x50, monitor.words[3], &lower[lane4..lane4 + 2]),
        ]);
        check_optical_lanes(
            pure::get(standard, named, &view).unwrap(),
            &[(1, Some(0.0)), (4, Some(-20.0))],
        );
        let typed = pure::readings(standard, &view).unwrap();
        let lanes = if monitor.name == "tx_power_dbm" {
            typed.tx_power_dbm.as_ref().unwrap()
        } else {
            typed.rx_power_dbm.as_ref().unwrap()
        };
        assert_eq!(
            lanes.iter().map(|entry| entry.lane).collect::<Vec<_>>(),
            [1, 4]
        );
        assert_eq!(
            pure::read_plan(standard, pure::Request::Concept(named), &view)
                .unwrap()
                .reads
                .iter()
                .map(|r| (r.range.offset, r.range.len))
                .collect::<Vec<_>>(),
            [(monitor.words[1], 2)]
        );
        view.ranges.remove(4); // Only the first half of lane 3 persists.
        assert_eq!(
            pure::read_plan(standard, pure::Request::Concept(named), &view)
                .unwrap()
                .reads
                .iter()
                .map(|r| (r.range.offset, r.range.len))
                .collect::<Vec<_>>(),
            [(monitor.words[1], 2)]
        );
        let mut absent = view.ranges[2].clone();
        absent.range.offset = monitor.words[1];
        absent.outcome = RangeOutcome::Absent;
        view.ranges.push(absent);
        check_optical_lanes(
            pure::get(standard, named, &view).unwrap(),
            &[(1, Some(0.0)), (4, Some(-20.0))],
        );
    }
}

#[test]
fn qsfp_optical_recording_transport_transfers_only_the_requested_word_footprints() {
    use openxcvr::{
        core::transport::Transport,
        xcvr::{open_transport, pure::Support},
        ModuleError,
    };
    use std::{cell::RefCell, rc::Rc};
    struct Tape {
        image: [u8; 256],
        calls: Rc<RefCell<Vec<ReadRequest>>>,
    }
    impl Transport for Tape {
        fn read(
            &mut self,
            addr: u8,
            page: u8,
            bank: u8,
            offset: u8,
            buf: &mut [u8],
        ) -> Result<(), ModuleError> {
            self.calls.borrow_mut().push(ReadRequest {
                bank,
                ..read(addr, page, offset, buf.len())
            });
            let start = usize::from(offset);
            buf.copy_from_slice(&self.image[start..start + buf.len()]);
            Ok(())
        }
        fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
            panic!("unexpected write")
        }
        fn probe(&mut self) -> Result<(), ModuleError> {
            panic!("unexpected probe")
        }
    }
    let mut image = [0u8; 256];
    image[..128].copy_from_slice(QSFP_212_LOWER);
    image[128..].copy_from_slice(QSFP_212_UPPER);
    image[34..42].copy_from_slice(&QSFP_POWER_WORDS);
    image[50..58].copy_from_slice(&QSFP_POWER_WORDS);
    image[220] = 0xff; // Scalars and both optical bits; a named read ignores the rest.
    let calls = Rc::new(RefCell::new(Vec::new()));
    let mut xcvr = open_transport(
        Tape {
            image,
            calls: Rc::clone(&calls),
        },
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(calls.take(), [read(0x50, 0, 0, 2)]);
    let prelude = [read(0x50, 0, 1, 1), read(0x50, 0, 220, 1)];
    for monitor in QSFP_MONITORS {
        let named = concept(monitor.name);
        assert_eq!(xcvr.supports(named).unwrap(), Support::Supported);
        assert_eq!(calls.take(), prelude, "{}", monitor.name);
        check_optical_lanes(xcvr.get(named).unwrap().value, &QSFP_POWER_LANES);
        assert_eq!(
            calls.take(),
            [
                prelude.as_slice(),
                &monitor.words.map(|offset| read(0x50, 0, offset, 2))
            ]
            .concat(),
            "{}",
            monitor.name
        );
    }
}

#[test]
fn qsfp_optical_power_requires_the_exact_reported_revision_before_advertisement() {
    use openxcvr::xcvr::pure::{Reason, Support};
    for monitor in QSFP_MONITORS {
        let named = concept(monitor.name);
        let mut lower = QSFP_212_LOWER.to_vec();
        lower[1] = 0; // Not specified. Opening assumed 2.12 does not qualify it.
        place_qsfp_power_words(&mut lower);
        let mut upper = QSFP_212_UPPER.to_vec();
        upper[92] = monitor.bit;
        let mut xcvr = open_bytes(
            Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
            OpenOptions::default().with_assume_nearest_revision(true),
        )
        .unwrap();
        assert!(xcvr.standard().assumed);
        assert_eq!(
            xcvr.supports(named).unwrap(),
            Support::Unsupported(Reason::NotAdvertised),
            "{}",
            monitor.name
        );
        let (reads, result) = drive(xcvr.begin_get(named), &[(0x50, 0, 0, &lower[..2])]);
        assert_eq!(reads, [read(0x50, 0, 1, 1)]);
        assert_eq!(result, Err(ErrorKind::Unsupported));

        lower[1] = 0x0a;
        let xcvr = open_bytes(
            Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
            OpenOptions::default(),
        )
        .unwrap();
        // A step anchored to Rev 2.12 must not acquire the advertisement from a
        // source now reporting 2.8, even if there were nonzero samples there.
        lower[1] = 0x08;
        let (reads, result) = drive(xcvr.begin_get(named), &[(0x50, 0, 0, &lower[..2])]);
        assert_eq!(reads, [read(0x50, 0, 1, 1)]);
        assert_eq!(result, Err(ErrorKind::Unsupported));
    }

    // Module temperature and supply voltage carry the same exact-edition guard:
    // an assumed SFF-8636 edition (byte 1 = 0x00 unspecified or 0x0b future)
    // must not interpret byte 220 bits 5/4 or read lower bytes 22/26.
    for (name, bit) in [("temperature_c", 0x20_u8), ("supply_voltage_v", 0x10_u8)] {
        let named = concept(name);
        for unverified_code in [0x00_u8, 0x0b_u8] {
            let mut lower = QSFP_212_LOWER.to_vec();
            lower[1] = unverified_code;
            lower[22..24].copy_from_slice(&0x1900_u16.to_be_bytes());
            lower[26..28].copy_from_slice(&33000_u16.to_be_bytes());
            let mut upper = QSFP_212_UPPER.to_vec();
            upper[92] = bit;
            let mut xcvr = open_bytes(
                Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
                OpenOptions::default().with_assume_nearest_revision(true),
            )
            .unwrap();
            assert!(xcvr.standard().assumed);
            assert_eq!(
                xcvr.supports(named).unwrap(),
                Support::Unsupported(Reason::NotAdvertised),
                "{name} with reported compliance {unverified_code:#04x}"
            );
            assert_eq!(
                xcvr.get(named).unwrap_err().kind(),
                ErrorKind::Unsupported,
                "{name} with reported compliance {unverified_code:#04x}"
            );
            let (reads, result) = drive(xcvr.begin_get(named), &[(0x50, 0, 0, &lower[..2])]);
            assert_eq!(reads, [read(0x50, 0, 1, 1)]);
            assert_eq!(result, Err(ErrorKind::Unsupported));
        }
    }
}

// Public CMIS TX acceptance: the lower-memory bytes come from edition fixtures;
// the synthetic sparse monitor images admit lanes 1 and 4, not lanes 1 and 2.
const CMIS_50_TX_LOWER: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-0-osfp-2x400g-fr4.lower.bin");
const CMIS_54_TX_LOWER: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/synthetic-cmis-5-4-qsfp-dd-vdm.lower.bin");

#[test]
fn cmis_tx_public_sparse_named_area_and_capability_trace() {
    use openxcvr::xcvr::pure::Support;
    assert_eq!(CMIS_50_TX_LOWER[1], 0x50);
    let mut page0 = [0; 128];
    let mut page1 = [0; 128];
    let mut page11 = [0; 128];
    page0[82] = 0xf6;
    page1[32] = 2;
    page11[26..34].copy_from_slice(&[0x03, 0xe8, 0x55, 0x55, 0, 0, 0x27, 0x10]);
    let mut xcvr = open_bytes(
        Bytes::Pages(&[
            ("lower", CMIS_50_TX_LOWER),
            ("page-00h", &page0),
            ("page-01h", &page1),
            ("page-11h", &page11),
        ]),
        OpenOptions::default(),
    )
    .unwrap();
    let tx = concept("tx_power_dbm");
    let want = [(1, Some(-10.0)), (4, Some(0.0))];
    check_optical_lanes(xcvr.get(tx).unwrap().value, &want);
    let area = xcvr.readings().unwrap();
    assert_eq!(
        area.tx_power_dbm
            .unwrap()
            .iter()
            .map(|l| l.lane)
            .collect::<Vec<_>>(),
        [1, 4]
    );
    assert_eq!(xcvr.supports(tx).unwrap(), Support::Supported);
    let xcvr = open_bytes(
        Bytes::Pages(&[("lower", CMIS_53_LOWER)]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(CMIS_53_LOWER[1], 0x53);
    // 5.3 qualifies acquisition of the full lower layout byte. 5.0 above
    // uses a supplied capture, with no physical read-effect assumption.
    let images = [
        (0x50, 0, 0, CMIS_53_LOWER),
        (0x50, 0, 128, &page0),
        (0x50, 1, 128, &page1),
        (0x50, 0x11, 128, &page11),
    ];
    let discovery = [
        read(0x50, 0, 1, 1),
        read(0x50, 0, 2, 1),
        read(0x50, 1, 160, 1),
        read(0x50, 1, 142, 1),
        read(0x50, 0, 0, 1),
        read(0x50, 0, 210, 1),
    ];
    let (trace, support) = drive(xcvr.begin_supports(tx), &images);
    assert_eq!(trace, discovery);
    assert!(support.is_ok());
    let (trace, named) = drive(xcvr.begin_get(tx), &images);
    eprintln!("CMIS 5.3 named: {trace:?} => {named:?}");
    assert_eq!(
        trace,
        [
            discovery.as_slice(),
            &[read(0x50, 0x11, 154, 2), read(0x50, 0x11, 160, 2)]
        ]
        .concat()
    );
    let (area_trace, area) = drive(xcvr.begin_read_area(Area::Readings), &images);
    eprintln!("CMIS 5.3 area: {area_trace:?} => {area:?}");
    assert_eq!(
        area_trace,
        [
            &[
                read(0x50, 0, 2, 1),
                read(0x50, 0, 1, 1),
                read(0x50, 1, 159, 1)
            ],
            &trace[2..],
        ]
        .concat()
    );
    assert_eq!(
        area.unwrap()["values"]["tx_power_dbm"],
        named.unwrap()["value"]
    );
}

#[test]
fn cmis_tx_qualification_refuses_incomplete_reserved_and_multibank_evidence() {
    use openxcvr::xcvr::pure::{Reason, Support};
    let tx = Concept::TxPowerDbm;
    let mut page0 = [0; 128];
    let mut page1 = [0; 128];
    let mut samples = [0x27; 128]; // enticing values, even for unimplemented lanes
    page0[82] = 0xf6;
    page1[32] = 2;
    samples[26..28].copy_from_slice(&[0x03, 0xe8]);
    let capture = |lower: &[u8], upper: &[u8], adv: &[u8], words: &[u8]| {
        open_bytes(
            Bytes::Pages(&[
                ("lower", lower),
                ("page-00h", upper),
                ("page-01h", adv),
                ("page-11h", words),
            ]),
            OpenOptions::default(),
        )
        .unwrap()
    };
    let mut incomplete = capture(CMIS_53_LOWER, &page0, &page1, &samples[..33]);
    assert_eq!(incomplete.supports(tx).unwrap(), Support::Supported);
    for error in [
        incomplete.get(tx).unwrap_err(),
        incomplete.readings().unwrap_err(),
    ] {
        assert_eq!(error.kind(), ErrorKind::NotSupplied);
        assert!(
            error.message().contains("coherent TX power word"),
            "{error:?}"
        );
    }
    let mut no_mask = capture(CMIS_53_LOWER, &page0[..82], &page1, &samples);
    let error = no_mask.get(tx).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotSupplied);
    assert!(error.message().contains("near-end media lane mask"));
    let mut no_ad = capture(CMIS_53_LOWER, &page0, &page1[..32], &samples);
    assert_eq!(
        no_ad.supports(tx).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );
    page1[32] = 0;
    let mut not_advertised = capture(CMIS_53_LOWER, &page0, &page1, &samples);
    assert_eq!(
        not_advertised.supports(tx).unwrap(),
        Support::Unsupported(Reason::NotAdvertised)
    );
    assert!(not_advertised
        .get(tx)
        .unwrap_err()
        .message()
        .contains("not_advertised"));
    page1[32] = 2;
    page1[14] = 1;
    // Sixteen lanes advertised, but the connector carries eight.
    let mut eight = capture(CMIS_53_LOWER, &page0, &page1, &samples);
    assert_eq!(eight.supports(tx).unwrap(), Support::Supported);
    let mut xd = *<&[u8; 128]>::try_from(CMIS_53_LOWER).unwrap();
    xd[0] = 0x21; // OSFP-XD carries sixteen.
    let mut multibank = capture(&xd, &page0, &page1, &samples);
    assert_eq!(
        multibank.supports(tx).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );
    for error in [
        multibank.get(tx).unwrap_err(),
        multibank.readings().unwrap_err(),
    ] {
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert!(error.message().contains("multi-bank"), "{error:?}");
    }
    let (trace, result) = drive(
        multibank.begin_get(tx),
        &[(0x50, 0, 0, &xd), (0x50, 1, 128, &page1)],
    );
    assert_eq!(
        trace[trace.len() - 2..],
        [read(0x50, 1, 142, 1), read(0x50, 0, 0, 1)]
    );
    assert_eq!(result, Err(ErrorKind::Unsupported));
    page1[14] = 3; // reserved before 5.4, not a single-bank encoding
    let error = capture(CMIS_53_LOWER, &page0, &page1, &samples)
        .get(tx)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.message().contains("reserved lane-bank code"));
    page1[14] = 0;
    let mut xd = *<&[u8; 128]>::try_from(CMIS_54_TX_LOWER).unwrap();
    xd[0] = 0x21; // OSFP-XD does not establish <=8 host lanes.
    page0[82] = 0; // the reserved-zero encoding cannot be used as eight lanes
    let mut later = capture(&xd, &page0, &page1, &samples);
    let error = later.get(tx).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotSupplied);
    assert!(
        error.message().contains("at most eight host lanes"),
        "{error:?}"
    );
    let (trace, result) = drive(
        later.begin_get(tx),
        &[(0x50, 0, 0, &xd), (0x50, 1, 128, &page1)],
    );
    assert_eq!(trace.last(), Some(&read(0x50, 0, 0, 1)));
    assert_eq!(result, Err(ErrorKind::NotSupplied));
    for (code, lower) in [
        (
            0x30,
            include_bytes!("../../../../tests/fixtures/cmis/synthetic-cmis-3-0-qsfp-dd.lower.bin")
                .as_slice(),
        ),
        (
            0x40,
            include_bytes!(
                "../../../../tests/fixtures/cmis/fboss-cmis-4-0-qsfpdd-400g-fr4-multiport.lower.bin"
            )
            .as_slice(),
        ),
    ] {
        assert_eq!(lower[1], code);
        for mask in [0, 0xf6] {
            page0[82] = mask;
            let error = capture(lower, &page0, &page1, &samples)
                .get(tx)
                .unwrap_err();
            // The mask is optional here. Without a usable application
            // advertisement it establishes no lane, whatever it holds.
            assert_eq!(error.kind(), ErrorKind::NotSupplied);
            assert!(error.message().contains("application 1 "), "{error:?}");
        }
    }
    for (code, lower) in [
        (
            0x51,
            include_bytes!(
                "../../../../tests/fixtures/cmis/fboss-cmis-5-1-osfp-2x400g-fr4-lite.lower.bin"
            )
            .as_slice(),
        ),
        (
            0x52,
            include_bytes!("../../../../tests/fixtures/cmis/synthetic-cmis-5-2-qsfp-dd.lower.bin")
                .as_slice(),
        ),
    ] {
        assert_eq!(lower[1], code);
        page0[82] = 0xfe;
        let mut xcvr = capture(lower, &page0, &page1, &samples);
        check_optical_lanes(xcvr.get(tx).unwrap().value, &[(1, Some(-10.0))]);
    }
    let anomalous = include_bytes!(
        "../../../../tests/fixtures/cmis/fboss-cmis-anomalous-qsfpdd-400g-cr8.lower.bin"
    );
    assert_eq!(anomalous[1], 0x05);
    for code in [0x05, 0x55] {
        let mut lower = *anomalous;
        lower[1] = code;
        let result = open_bytes(Bytes::Pages(&[("lower", &lower)]), OpenOptions::default());
        assert!(matches!(result, Err(e) if e.kind() == ErrorKind::UnknownRevision));
        let mut assumed = open_bytes(
            Bytes::Pages(&[("lower", &lower)]),
            OpenOptions::default().with_assume_nearest_revision(true),
        )
        .unwrap();
        let error = assumed.get(tx).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert!(error.message().contains("exact edition"));
    }
}

#[test]
fn cmis_tx_54_zero_consults_pm_only_when_necessary() {
    use openxcvr::xcvr::pure::Support;
    assert_eq!(CMIS_54_TX_LOWER[1], 0x54);
    let mut page0 = [0; 128];
    let mut page1 = [0; 128];
    let mut page11 = [0; 128];
    let mut pm = [0; 128];
    page0[82] = 0xfe;
    page1[14] = 3; // 5.4 escape, 174=0 implies exactly one managed bank.
    page1[32] = 2;
    page1[45] = 0x80;
    pm[32] = 0x54;
    let tx = Concept::TxPowerDbm;
    let capture = |adv: &[u8], words: &[u8], pm: Option<&[u8]>| {
        let mut pages = vec![
            ("lower", CMIS_54_TX_LOWER),
            ("page-00h", page0.as_slice()),
            ("page-01h", adv),
            ("page-11h", words),
        ];
        if let Some(pm) = pm {
            pages.push(("page-0ch", pm));
        }
        open_bytes(Bytes::Pages(&pages), OpenOptions::default()).unwrap()
    };
    let mut xcvr = capture(&page1, &page11, Some(&pm));
    assert_eq!(xcvr.supports(tx).unwrap(), Support::Supported);
    check_optical_lanes(xcvr.get(tx).unwrap().value, &[(1, None)]);
    let query = |step, words: &[u8], pm: &[u8]| {
        drive(
            step,
            &[
                (0x50, 0, 0, CMIS_54_TX_LOWER),
                (0x50, 0, 128, &page0),
                (0x50, 1, 128, &page1),
                (0x50, 0x11, 128, words),
                (0x50, 0x0c, 128, pm),
            ],
        )
    };
    let (trace, result) = query(xcvr.begin_get(tx), &page11, &pm);
    assert_eq!(
        &trace[trace.len() - 4..],
        &[
            read(0x50, 0x11, 154, 2),
            read(0x50, 1, 173, 1),
            read(0x50, 0x0c, 160, 1),
            read(0x50, 0x0c, 192, 1)
        ]
    );
    assert_eq!(
        result.unwrap()["value"],
        json!([{"lane": 1, "value": {"no_power": true}}])
    );
    pm[64] = 0x80;
    let error = capture(&page1, &page11, Some(&pm)).get(tx).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotSupplied);
    assert!(error.message().contains("reports pseudo-NA"));
    let (na_trace, na_result) = query(xcvr.begin_get(tx), &page11, &pm);
    assert_eq!(na_trace, trace);
    assert_eq!(na_result, Err(ErrorKind::NotSupplied));
    for (metadata, want) in [
        (None, "Consolidated PM feature support"),
        (Some(&pm[..64]), "PM NA support detail"),
    ] {
        let error = capture(&page1, &page11, metadata).readings().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotSupplied);
        assert!(error.message().contains(want), "{error:?}");
    }
    let mut no_pm = page1;
    no_pm[45] = 0;
    let error = capture(&no_pm, &page11, Some(&pm)).get(tx).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotSupplied);
    assert!(error
        .message()
        .contains("zero has no NA support qualification"));
    let mut multi = page1;
    multi[46] = 1;
    // Two banks advertised, but the connector carries eight lanes: the reading
    // gets as far as the pseudo-NA of lane 1.
    let error = capture(&multi, &page11, Some(&pm)).get(tx).unwrap_err();
    assert!(error.message().contains("reports pseudo-NA"), "{error:?}");
    let mut xd = CMIS_54_TX_LOWER.to_vec();
    xd[0] = 0x21;
    let pages = [
        ("lower", xd.as_slice()),
        ("page-00h", &page0),
        ("page-01h", &multi),
        ("page-11h", &page11),
        ("page-0ch", &pm),
    ];
    let error = open_bytes(Bytes::Pages(&pages), OpenOptions::default())
        .unwrap()
        .get(tx)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.message().contains("multi-bank"));
    pm[32] = 0; // details must not be read or given meaning without feature support
    let (no_feature, result) = query(xcvr.begin_get(tx), &page11, &pm);
    assert_eq!(no_feature, trace[..trace.len() - 1]);
    assert_eq!(result, Err(ErrorKind::NotSupplied));
    page11[26..28].copy_from_slice(&[0x03, 0xe8]);
    let (nonzero, result) = query(xcvr.begin_get(tx), &page11, &[]);
    assert_eq!(nonzero, trace[..trace.len() - 3]);
    assert_eq!(
        result.unwrap()["value"],
        json!([{"lane": 1, "value": {"dbm": -10}}])
    );
    check_optical_lanes(
        capture(&page1, &page11, None).get(tx).unwrap().value,
        &[(1, Some(-10.0))],
    );
}

#[test]
fn cmis_tx_bias_sparse_public_named_area_and_capability_trace() {
    let mut page0 = [0; 128];
    let mut page1 = [0; 128];
    let mut page11 = [0x55; 128];
    page0[82] = 0xf6; // physical lanes 1 and 4
    page1[32] = 0x09; // bias only, ×2
    page11[42..44].copy_from_slice(&1000u16.to_be_bytes());
    page11[48..50].copy_from_slice(&500u16.to_be_bytes());
    let xcvr = open_bytes(
        Bytes::Pages(&[("lower", CMIS_53_LOWER)]),
        OpenOptions::default(),
    )
    .unwrap();
    let images = [
        (0x50, 0, 0, CMIS_53_LOWER),
        (0x50, 0, 128, &page0),
        (0x50, 1, 128, &page1),
        (0x50, 0x11, 128, &page11),
    ];
    let bias = Concept::TxBiasMa;
    let discovery = [
        read(0x50, 0, 1, 1),
        read(0x50, 0, 2, 1),
        read(0x50, 1, 160, 1),
        read(0x50, 1, 142, 1),
        read(0x50, 0, 0, 1),
        read(0x50, 0, 210, 1),
    ];
    let (trace, named) = drive(xcvr.begin_get(bias), &images);
    let want = json!([{"lane": 1, "value": 4}, {"lane": 4, "value": 2}]);
    assert_eq!(named.unwrap()["value"], want);
    let words = [read(0x50, 0x11, 170, 2), read(0x50, 0x11, 176, 2)];
    assert_eq!(trace, [discovery.as_slice(), &words].concat());
    let (trace, cap) = drive(xcvr.begin_supports(bias), &images[..3]);
    assert_eq!(trace, discovery);
    assert_eq!(cap.unwrap()["capabilities"][0]["supported"], true);
    let (trace, area) = drive(xcvr.begin_read_area(Area::Readings), &images);
    assert_eq!(
        trace,
        [
            &[
                read(0x50, 0, 2, 1),
                read(0x50, 0, 1, 1),
                read(0x50, 1, 159, 1)
            ],
            &discovery[2..],
            &words,
        ]
        .concat()
    );
    assert_eq!(area.unwrap()["values"], json!({"tx_bias_ma": want}));

    // Two supplied one-byte fragments do not constitute a coherent lane word.
    let mut split = supplied_snapshot(&[
        (0x50, 0, CMIS_53_LOWER),
        (0x50, 210, &page0[82..83]),
        (0x50, 142, &page1[14..15]),
        (0x50, 160, &page1[32..33]),
        (0x50, 170, &page11[42..44]),
        (0x50, 176, &page11[48..49]),
        (0x50, 177, &page11[49..50]),
    ]);
    for (row, page) in split.ranges.iter_mut().zip([0, 0, 1, 1, 0x11, 0x11, 0x11]) {
        row.range.page = page;
    }
    let err = openxcvr::xcvr::pure::get(xcvr.standard(), bias, &split).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotSupplied);
    assert!(err.message().contains("coherent TX bias word"));
}

#[test]
fn cmis_tx_bias_scales_and_refuses_without_reading_samples_for_capability() {
    use openxcvr::xcvr::pure::{Reason, Support};
    let bias = Concept::TxBiasMa;
    for (lower, code, id) in [(CMIS_53_LOWER, 0x53, 0x19), (CMIS_54_TX_LOWER, 0x54, 0x18)] {
        assert_eq!(lower[..2], [id, code]);
        let mut page0 = [0; 128];
        let mut page1 = [0; 128];
        let mut page11 = [0x55; 128];
        page0[82] = 0xfe;
        page11[42..44].copy_from_slice(&1000u16.to_be_bytes());
        let capture = |upper: &[u8], adv: &[u8], words: &[u8]| {
            open_bytes(
                Bytes::Pages(&[
                    ("lower", lower),
                    ("page-00h", upper),
                    ("page-01h", adv),
                    ("page-11h", words),
                ]),
                OpenOptions::default(),
            )
            .unwrap()
        };
        for (ad, expected) in [(0x01, 2), (0x09, 4), (0x11, 8)] {
            page1[32] = ad;
            let mut xcvr = capture(&page0, &page1, &page11);
            let value = xcvr.get(bias).unwrap().value;
            let Value::Lanes(lanes) = value else {
                panic!("expected bias lane list");
            };
            assert_eq!(lanes.len(), 1);
            assert_eq!(
                (lanes[0].lane, &lanes[0].value),
                (1, &Value::Quantity(f64::from(expected)))
            );
            assert_eq!(
                xcvr.readings().unwrap().tx_bias_ma.unwrap()[0].value,
                f64::from(expected)
            );
            assert_eq!(xcvr.supports(bias).unwrap(), Support::Supported);
        }
        for (ad, reason) in [(0x02, Reason::NotAdvertised), (0x19, Reason::NotSupplied)] {
            page1[32] = ad;
            let mut xcvr = capture(&page0, &page1, &page11);
            assert_eq!(xcvr.supports(bias).unwrap(), Support::Unsupported(reason));
            let error = xcvr.get(bias).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert!(error.message().contains(if ad == 2 {
                "not_advertised"
            } else {
                "reserved TxBiasCurrentScalingFactor"
            }));
            let images = [(0x50, 0, 0, lower), (0x50, 1, 128, &page1[..])];
            let (trace, result) = drive(xcvr.begin_get(bias), &images);
            assert_eq!(
                trace,
                [
                    read(0x50, 0, 1, 1),
                    read(0x50, 0, 2, 1),
                    read(0x50, 1, 160, 1)
                ]
            );
            assert_eq!(result, Err(ErrorKind::Unsupported));
            let (cap_trace, cap) = drive(xcvr.begin_supports(bias), &images);
            assert_eq!(cap_trace, trace);
            assert_eq!(cap.unwrap()["capabilities"][0]["reason"], reason.as_str());
        }
        page1[32] = 1;
        page0[82] = 0xf6;
        let mut incomplete = capture(&page0, &page1, &page11[..49]);
        assert_eq!(incomplete.supports(bias).unwrap(), Support::Supported);
        for error in [
            incomplete.get(bias).unwrap_err(),
            incomplete.readings().unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::NotSupplied);
            assert!(error.message().contains("coherent TX bias word"));
        }
        // A missing bias word is not zero and does not erase another monitor.
        page1[32] = 3;
        let area = capture(&page0, &page1, &page11[..49]).readings().unwrap();
        assert!(area.tx_bias_ma.is_none());
        assert_eq!(area.tx_power_dbm.unwrap().len(), 2);
        let mut no_ad = capture(&page0, &page1[..32], &page11);
        assert_eq!(
            no_ad.supports(bias).unwrap(),
            Support::Unsupported(Reason::NotSupplied)
        );
        let mut no_mask = capture(&page0[..82], &page1, &page11);
        assert!(no_mask
            .get(bias)
            .unwrap_err()
            .message()
            .contains("near-end media lane mask"));
        page1[14] = 1;
        let mut eight = capture(&page0, &page1, &page11);
        assert_eq!(eight.supports(bias).unwrap(), Support::Supported);
        let mut xd = lower.to_vec();
        xd[0] = 0x21; // OSFP-XD carries sixteen lanes.
        let multibank = open_bytes(
            Bytes::Pages(&[("lower", &xd), ("page-01h", &page1)]),
            OpenOptions::default(),
        )
        .unwrap();
        let (trace, result) = drive(
            multibank.begin_get(bias),
            &[(0x50, 0, 0, &xd), (0x50, 1, 128, &page1)],
        );
        assert_eq!(trace.last(), Some(&read(0x50, 0, 0, 1)));
        assert_eq!(result, Err(ErrorKind::Unsupported));
    }
}

#[test]
fn cmis_tx_bias_zero_is_edition_qualified() {
    let bias = Concept::TxBiasMa;
    let mut page0 = [0; 128];
    let mut page1 = [0; 128];
    let mut page11 = [0; 128];
    let mut pm = [0; 128];
    page0[82] = 0xfe;
    page1[32] = 0x11; // bias only, ×4
    page1[45] = 0x80; // Page 0Ch advertised only under the 5.4 policy
    pm[32] = 0x54;
    let query = |lower: &[u8], adv: &[u8], words: &[u8], metadata: &[u8], capability| {
        let xcvr = open_bytes(Bytes::Pages(&[("lower", lower)]), OpenOptions::default()).unwrap();
        let step = if capability {
            xcvr.begin_supports(bias)
        } else {
            xcvr.begin_get(bias)
        };
        drive(
            step,
            &[
                (0x50, 0, 0, lower),
                (0x50, 0, 128, &page0),
                (0x50, 1, 128, adv),
                (0x50, 0x11, 128, words),
                (0x50, 0x0c, 128, metadata),
            ],
        )
    };
    let zero = json!([{"lane": 1, "value": 0}]);
    let (trace53, value) = query(CMIS_53_LOWER, &page1, &page11, &[], false);
    assert_eq!(trace53.last(), Some(&read(0x50, 0x11, 170, 2)));
    assert_eq!(value.unwrap()["value"], zero);
    // 5.4's bank-limit escape must be resolved before using the mask or words.
    page1[14] = 3;
    let (trace54, value) = query(CMIS_54_TX_LOWER, &page1, &page11, &pm, false);
    assert!(trace54.contains(&read(0x50, 1, 174, 1)));
    assert_eq!(
        &trace54[trace54.len() - 4..],
        &[
            read(0x50, 0x11, 170, 2),
            read(0x50, 1, 173, 1),
            read(0x50, 0x0c, 160, 1),
            read(0x50, 0x0c, 192, 1),
        ]
    );
    assert_eq!(value.unwrap()["value"], zero);
    let capture54 = |metadata: &[u8]| {
        open_bytes(
            Bytes::Pages(&[
                ("lower", CMIS_54_TX_LOWER),
                ("page-00h", &page0),
                ("page-01h", &page1),
                ("page-11h", &page11),
                ("page-0ch", metadata),
            ]),
            OpenOptions::default(),
        )
        .unwrap()
    };
    let typed = capture54(&pm).readings().unwrap().tx_bias_ma.unwrap();
    assert_eq!((typed[0].lane, typed[0].value), (1, 0.0));
    let err = capture54(&pm[..64]).readings().unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotSupplied);
    assert!(err.message().contains("PM NA support detail"));
    pm[64] = 0x80;
    let err = capture54(&pm).get(bias).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotSupplied);
    assert!(err.message().contains("lane 1 reports pseudo-NA"));
    let (trace, na) = query(CMIS_54_TX_LOWER, &page1, &page11, &pm, false);
    assert_eq!(trace, trace54);
    assert_eq!(na, Err(ErrorKind::NotSupplied));
    let (trace, cap) = query(CMIS_54_TX_LOWER, &page1, &[], &[], true);
    assert_eq!(trace, trace54[..trace54.len() - 4]);
    assert_eq!(cap.unwrap()["capabilities"][0]["supported"], true);
    pm[32] = 0;
    let (trace, no_feature) = query(CMIS_54_TX_LOWER, &page1, &page11, &pm[..33], false);
    assert_eq!(trace, trace54[..trace54.len() - 1]);
    assert_eq!(no_feature, Err(ErrorKind::NotSupplied));
    let mut no_pm = page1;
    no_pm[45] = 0;
    let (trace, no_pm) = query(CMIS_54_TX_LOWER, &no_pm, &page11, &[], false);
    assert_eq!(trace, trace54[..trace54.len() - 2]);
    assert_eq!(no_pm, Err(ErrorKind::NotSupplied));
    page11[42..44].copy_from_slice(&1000u16.to_be_bytes());
    let (trace, nonzero) = query(CMIS_54_TX_LOWER, &page1, &page11, &[], false);
    assert_eq!(trace, trace54[..trace54.len() - 3]);
    assert_eq!(nonzero.unwrap()["value"], json!([{"lane": 1, "value": 8}]));
}

#[test]
fn cmis_tx_bias_cannot_be_enabled_for_an_assumed_edition() {
    let bias = Concept::TxBiasMa;
    let mut page1 = [0; 128];
    page1[32] = 0x11;
    let mut assumed = CMIS_54_TX_LOWER.to_vec();
    assumed[1] = 0x55;
    let mut xcvr = open_bytes(
        Bytes::Pages(&[("lower", &assumed), ("page-01h", &page1)]),
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .unwrap();
    assert!(xcvr.standard().assumed);
    assert!(xcvr
        .get(bias)
        .unwrap_err()
        .message()
        .contains("exact edition"));
    let (trace, result) = drive(xcvr.begin_get(bias), &[]);
    assert!(trace.is_empty());
    assert_eq!(result, Err(ErrorKind::Unsupported));
}

const CMIS_RX: Concept = Concept::RxPowerDbm;

fn check_optical_json(value: &Json, expected: &[(u16, Option<f64>)]) {
    let lanes = value.as_array().unwrap();
    assert_eq!(lanes.len(), expected.len());
    for (reading, &(lane, dbm)) in lanes.iter().zip(expected) {
        assert_eq!(reading["lane"], lane);
        match dbm {
            Some(dbm) => assert!(close(reading["value"]["dbm"].as_f64().unwrap(), dbm)),
            None => assert_eq!(reading["value"], json!({"no_power": true})),
        }
    }
}

fn cmis_rx_discovery() -> [ReadRequest; 7] {
    [
        read(0x50, 0, 1, 1),
        read(0x50, 0, 2, 1),
        read(0x50, 1, 160, 1),
        read(0x50, 1, 151, 1),
        read(0x50, 1, 142, 1),
        read(0x50, 0, 0, 1),
        read(0x50, 0, 210, 1),
    ]
}

#[test]
fn cmis_rx_power_sparse_coherent_named_area_and_capability() {
    use openxcvr::xcvr::{pure, Dbm};
    let mut page0 = [0; 128];
    let mut page1 = [0; 128];
    let mut page11 = [0x55; 128];
    page0[82] = 0x7e; // physical lanes 1 and 8 only
    page1[23] = 0x10; // average (not OMA)
    page1[32] = 0x04; // RX only
    page11[58..60].copy_from_slice(&1000u16.to_be_bytes());
    page11[72..74].copy_from_slice(&100u16.to_be_bytes());
    let xcvr = open_bytes(
        Bytes::Pages(&[("lower", CMIS_53_LOWER)]),
        OpenOptions::default(),
    )
    .unwrap();
    let images = [
        (0x50, 0, 0, CMIS_53_LOWER),
        (0x50, 0, 128, &page0),
        (0x50, 1, 128, &page1),
        (0x50, 0x11, 128, &page11),
    ];
    let want = [(1, Some(-10.0)), (8, Some(-20.0))];
    let discovery = cmis_rx_discovery();
    let words = [read(0x50, 0x11, 186, 2), read(0x50, 0x11, 200, 2)];
    let (trace, named) = drive(xcvr.begin_get(CMIS_RX), &images);
    check_optical_json(&named.unwrap()["value"], &want);
    assert_eq!(trace, [discovery.as_slice(), &words].concat());
    let (trace, cap) = drive(xcvr.begin_supports(CMIS_RX), &images[..3]);
    assert_eq!(trace, discovery);
    assert_eq!(cap.unwrap()["capabilities"][0]["supported"], true);
    let (trace, area) = drive(xcvr.begin_read_area(Area::Readings), &images);
    assert_eq!(
        trace,
        [
            &[
                read(0x50, 0, 2, 1),
                read(0x50, 0, 1, 1),
                read(0x50, 1, 159, 1)
            ],
            &discovery[2..],
            &words,
        ]
        .concat()
    );
    let values = area.unwrap();
    assert_eq!(values["values"].as_object().unwrap().len(), 1);
    check_optical_json(&values["values"]["rx_power_dbm"], &want);

    // A truncated RX list does not suppress scalar, TX, or bias readings.
    page1[31] = 1;
    page1[32] = 7;
    let mut capture = open_bytes(
        Bytes::Pages(&[
            ("lower", CMIS_53_LOWER),
            ("page-00h", &page0),
            ("page-01h", &page1),
            ("page-11h", &page11[..73]),
        ]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(
        capture.get(CMIS_RX).unwrap_err().kind(),
        ErrorKind::NotSupplied
    );
    let readings = capture.readings().unwrap();
    assert!(readings.rx_power_dbm.is_none());
    assert!(readings.temperature_c.is_some());
    assert_eq!(readings.tx_power_dbm.unwrap().len(), 2);
    assert_eq!(readings.tx_bias_ma.unwrap().len(), 2);

    // Adjacent fragments from independent transfers are not one coherent word.
    let mut split = supplied_snapshot(&[
        (0x50, 0, CMIS_53_LOWER),
        (0x50, 210, &page0[82..83]),
        (0x50, 142, &page1[14..15]),
        (0x50, 151, &page1[23..24]),
        (0x50, 160, &page1[32..33]),
        (0x50, 186, &page11[58..60]),
        (0x50, 200, &page11[72..73]),
        (0x50, 201, &page11[73..74]),
    ]);
    for (part, page) in split
        .ranges
        .iter_mut()
        .zip([0, 0, 1, 1, 1, 0x11, 0x11, 0x11])
    {
        part.range.page = page;
    }
    let err = pure::get(xcvr.standard(), CMIS_RX, &split).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotSupplied);
    assert!(err.message().contains("coherent RX power word"));
    // A complete footprint with an uncertain transfer is not a sample either.
    split.ranges.pop();
    let last = split.ranges.last_mut().unwrap();
    last.range.len = 2;
    last.outcome = openxcvr::core::types::management::RangeOutcome::Uncertain {
        reason: "unstable capture".into(),
    };
    assert_eq!(
        pure::get(xcvr.standard(), CMIS_RX, &split)
            .unwrap_err()
            .kind(),
        ErrorKind::NotSupplied
    );
    let typed = open_bytes(
        Bytes::Pages(&[
            ("lower", CMIS_53_LOWER),
            ("page-00h", &page0),
            ("page-01h", &page1),
            ("page-11h", &page11),
        ]),
        OpenOptions::default(),
    )
    .unwrap()
    .readings()
    .unwrap()
    .rx_power_dbm
    .unwrap();
    assert_eq!(
        typed.iter().map(|l| (l.lane, l.value)).collect::<Vec<_>>(),
        [(1, Dbm::Value(-10.0)), (8, Dbm::Value(-20.0))]
    );
}

#[test]
fn cmis_rx_power_54_sentinels_require_affirmative_pm_evidence() {
    assert_eq!(CMIS_54_TX_LOWER[..2], [0x18, 0x54]);
    let mut page0 = [0; 128];
    let mut page1 = [0; 128];
    let mut page11 = [0; 128];
    let mut pm = [0; 128];
    page0[82] = 0xfe; // population, not activity
    page1[23] = 0x10;
    page1[31] = 1; // preserve temperature if RX is omitted
    page1[32] = 4;
    let prelude = cmis_rx_discovery();
    let pm_reads = [
        read(0x50, 1, 173, 1),
        read(0x50, 0x0c, 160, 1),
        read(0x50, 0x0c, 192, 1),
    ];
    let named_reads = [prelude.as_slice(), &[read(0x50, 0x11, 186, 2)]].concat();
    for (raw, dbm) in [
        (0u16, None),
        (1, Some(-40.0)),
        (2, Some(-36.98970004336019)),
        (10000, Some(0.0)),
    ] {
        page11[58..60].copy_from_slice(&raw.to_be_bytes());
        for (page_present, feature, na, pm_count) in [
            (false, 0x54, false, 1),
            (true, 0, false, 2),
            (true, 0x54, true, 3),
            (true, 0x54, false, 3),
        ] {
            page1[45] = if page_present { 0x80 } else { 0 };
            pm[32] = feature;
            pm[64] = if na { 0x80 } else { 0 };
            let valid = raw >= 2 || (page_present && feature != 0 && !na);
            let mut xcvr = open_bytes(
                Bytes::Pages(&[
                    ("lower", CMIS_54_TX_LOWER),
                    ("page-00h", &page0),
                    ("page-01h", &page1),
                    ("page-11h", &page11),
                    ("page-0ch", &pm),
                ]),
                OpenOptions::default(),
            )
            .unwrap();
            let images = [
                (0x50, 0, 0, CMIS_54_TX_LOWER),
                (0x50, 0, 128, &page0),
                (0x50, 1, 128, &page1),
                (0x50, 0x11, 128, &page11),
                (0x50, 0x0c, 128, &pm),
            ];
            let (trace, cap) = drive(xcvr.begin_supports(CMIS_RX), &images[..3]);
            assert_eq!(trace, prelude);
            assert_eq!(cap.unwrap()["capabilities"][0]["supported"], true);
            // Assert the public result before checking the trace so a raw-1
            // regression exposes the spurious -40 dBm in its failure output.
            let (trace, result) = drive(xcvr.begin_get(CMIS_RX), &images);
            if valid {
                check_optical_json(&result.unwrap()["value"], &[(1, dbm)]);
                check_optical_lanes(xcvr.get(CMIS_RX).unwrap().value, &[(1, dbm)]);
            } else {
                assert_eq!(
                    result,
                    Err(ErrorKind::NotSupplied),
                    "raw {raw}, page {page_present}, feature {feature}, NA {na}"
                );
                assert_eq!(
                    xcvr.get(CMIS_RX).unwrap_err().kind(),
                    ErrorKind::NotSupplied
                );
            }
            assert_eq!(
                trace,
                [
                    named_reads.as_slice(),
                    &pm_reads[..if raw < 2 { pm_count } else { 0 }]
                ]
                .concat()
            );
            let readings = xcvr.readings().unwrap();
            assert_eq!(readings.rx_power_dbm.is_some(), valid);
            assert!(readings.temperature_c.is_some());
        }
    }
    // Missing evidence is not equivalent to an explicitly clear NA bit.
    page11[58..60].copy_from_slice(&[0, 1]);
    for adv in [&page1[..45], &page1[..]] {
        for metadata in [&pm[..32], &pm[..64]] {
            let mut capture = open_bytes(
                Bytes::Pages(&[
                    ("lower", CMIS_54_TX_LOWER),
                    ("page-00h", &page0),
                    ("page-01h", adv),
                    ("page-11h", &page11),
                    ("page-0ch", metadata),
                ]),
                OpenOptions::default(),
            )
            .unwrap();
            assert_eq!(
                capture.get(CMIS_RX).unwrap_err().kind(),
                ErrorKind::NotSupplied
            );
            assert!(capture.readings().unwrap().rx_power_dbm.is_none());
        }
    }
    // The same raw codes in 5.3 are ordinary values; no Page 0Ch reads.
    for (raw, dbm) in [(0, None), (1, Some(-40.0))] {
        page11[59] = raw;
        let xcvr = open_bytes(
            Bytes::Pages(&[("lower", CMIS_53_LOWER)]),
            OpenOptions::default(),
        )
        .unwrap();
        let (trace, result) = drive(
            xcvr.begin_get(CMIS_RX),
            &[
                (0x50, 0, 0, CMIS_53_LOWER),
                (0x50, 0, 128, &page0),
                (0x50, 1, 128, &page1),
                (0x50, 0x11, 128, &page11),
            ],
        );
        assert_eq!(trace, named_reads);
        check_optical_json(&result.unwrap()["value"], &[(1, dbm)]);
    }
}

#[test]
fn cmis_rx_power_requires_both_advertisements_and_qualified_topology() {
    use openxcvr::xcvr::pure::{self, Reason, Support};
    for lower in [CMIS_53_LOWER, CMIS_54_TX_LOWER] {
        let mut page0 = [0; 128];
        let mut page1 = [0; 128];
        let page11 = [0x55; 128];
        let discovery = cmis_rx_discovery();
        page0[82] = 0xfe;
        let open = |lower: &[u8], upper: &[u8], adv: &[u8]| {
            open_bytes(
                Bytes::Pages(&[
                    ("lower", lower),
                    ("page-00h", upper),
                    ("page-01h", adv),
                    ("page-11h", &page11),
                ]),
                OpenOptions::default(),
            )
            .unwrap()
        };
        for (ad, measurement_type, count) in [(0, 0x10, 3), (4, 0x08, 4)] {
            // 151.3 is RX LOS type, not the average power selector.
            page1[32] = ad;
            page1[23] = measurement_type;
            let mut capture = open(lower, &page0, &page1);
            assert_eq!(
                capture.supports(CMIS_RX).unwrap(),
                Support::Unsupported(Reason::NotAdvertised)
            );
            let images = [(0x50, 0, 0, lower), (0x50, 1, 128, &page1[..])];
            let (trace, value) = drive(capture.begin_get(CMIS_RX), &images);
            assert_eq!(trace, discovery[..count]);
            assert_eq!(value, Err(ErrorKind::Unsupported));
        }
        page1[23] = 0x10;
        // A held monitor advertisement cannot substitute for the missing 151.4.
        let mut missing_type = supplied_snapshot(&[(0x50, 0, lower), (0x50, 160, &[4])]);
        missing_type.ranges[1].range.page = 1;
        let standard = open(lower, &page0, &page1).standard();
        assert_eq!(
            pure::get(standard, CMIS_RX, &missing_type)
                .unwrap_err()
                .kind(),
            ErrorKind::NotSupplied
        );
        assert!(open(lower, &page0[..82], &page1)
            .get(CMIS_RX)
            .unwrap_err()
            .message()
            .contains("near-end media lane mask"));
        page0[82] = 0xff; // zero populated lanes
        let mut empty = open(lower, &page0, &page1);
        assert_eq!(
            empty.supports(CMIS_RX).unwrap(),
            Support::Unsupported(Reason::NotSupplied)
        );
        let (trace, value) = drive(
            empty.begin_get(CMIS_RX),
            &[
                (0x50, 0, 0, lower),
                (0x50, 0, 128, &page0),
                (0x50, 1, 128, &page1),
            ],
        );
        assert_eq!(trace, discovery);
        assert_eq!(value, Err(ErrorKind::NotSupplied));

        let mut xd = lower.to_vec();
        xd[0] = 0x21; // OSFP-XD does not establish <=8 host lanes.
        page0[82] = 0; // reserved zero cannot be interpreted for this form factor
        let (trace, value) = drive(
            open(&xd, &page0, &page1).begin_get(CMIS_RX),
            &[(0x50, 0, 0, &xd), (0x50, 1, 128, &page1)],
        );
        assert_eq!(trace, discovery[..6]);
        assert_eq!(value, Err(ErrorKind::NotSupplied));
        page1[14] = 1;
        let (trace, value) = drive(
            open(&xd, &page0, &page1).begin_get(CMIS_RX),
            &[(0x50, 0, 0, &xd), (0x50, 1, 128, &page1)],
        );
        assert_eq!(trace, discovery[..6]);
        assert_eq!(value, Err(ErrorKind::Unsupported));
        if lower[1] == 0x54 {
            page1[14] = 3;
            page0[82] = 0xfe;
            for (module, extension) in [(lower, 0), (lower, 1), (&xd, 1)] {
                page1[46] = extension;
                let (trace, value) = drive(
                    open(module, &page0, &page1).begin_get(CMIS_RX),
                    &[
                        (0x50, 0, 0, module),
                        (0x50, 0, 128, &page0),
                        (0x50, 1, 128, &page1),
                        (0x50, 0x11, 128, &page11),
                    ],
                );
                let extended_gate = [&discovery[..5], &[read(0x50, 1, 174, 1)]].concat();
                if module[0] != 0x21 {
                    assert!(value.is_ok());
                    assert_eq!(
                        trace,
                        [
                            extended_gate.as_slice(),
                            &discovery[5..],
                            &[read(0x50, 0x11, 186, 2)]
                        ]
                        .concat()
                    );
                } else {
                    assert_eq!(trace, [&extended_gate[..], &discovery[5..6]].concat());
                    assert_eq!(value, Err(ErrorKind::Unsupported));
                }
            }
        }
    }

    let mut lower = CMIS_54_TX_LOWER.to_vec();
    lower[1] = 0x55;
    let xcvr = open_bytes(
        Bytes::Pages(&[("lower", &lower)]),
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .unwrap();
    assert!(xcvr.standard().assumed);
    let (trace, value) = drive(xcvr.begin_get(CMIS_RX), &[]);
    assert!(trace.is_empty());
    assert_eq!(value, Err(ErrorKind::Unsupported));
}
