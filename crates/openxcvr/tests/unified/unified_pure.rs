//! Spec-derived expectations: constants here are witnesses, not decoder outputs.
use openxcvr::core::{
    rev::{Family, Rev},
    types::management::*,
};
use openxcvr::generated::unified::*;
use openxcvr::xcvr::{pure::*, ErrorKind, OpenOptions};
use openxcvr::{Module, UnifiedModule};
use std::path::{Path, PathBuf};

fn range(offset: u8, len: u16) -> Range {
    Range {
        address: 0x50,
        bank: 0,
        page: 0,
        offset,
        len,
    }
}
fn empty() -> Snapshot {
    Snapshot {
        validity_interval: (MonoTime(0), MonoTime(1)),
        generation: ModuleGeneration(1),
        epoch: CacheEpoch(2),
        ranges: vec![],
    }
}
fn add(view: &mut Snapshot, range: Range, outcome: RangeOutcome) {
    view.ranges.push(RangeObservation {
        range,
        outcome,
        stamp: ObservationStamp {
            generation: view.generation,
            epoch: view.epoch,
            started_at: MonoTime(0),
            completed_at: MonoTime(1),
            source: ObservationSource::Supplied,
            freshness: Freshness::Fresh,
            consumed_effects: vec![],
        },
        requester: ReadRequester::PassiveInspection,
    });
}
fn supplied(parts: &[(u8, &[u8])]) -> Snapshot {
    let mut view = empty();
    for &(offset, bytes) in parts {
        add(
            &mut view,
            range(offset, bytes.len() as u16),
            RangeOutcome::Bytes(bytes.to_vec()),
        );
    }
    view
}
fn revision_view(id: u8, byte: u8) -> Snapshot {
    if id == 3 {
        supplied(&[(0, &[id, 4]), (94, &[byte])])
    } else {
        supplied(&[(0, &[id, byte])])
    }
}
fn decided(id: u8, byte: u8) -> Standard {
    standard(&revision_view(id, byte), OpenOptions::default()).unwrap()
}

#[test]
fn revision_table_and_opt_in_are_exact() {
    let nearest = OpenOptions::default().with_assume_nearest_revision(true);
    let cases = [
        (0x1e, 0x53, Family::Cmis, Rev::CMIS_5_3, false),
        (0x1e, 0x55, Family::Cmis, Rev::CMIS_5_4, true),
        (0x1e, 0x5f, Family::Cmis, Rev::CMIS_5_4, true),
        (0x1e, 0x10, Family::Cmis, Rev::CMIS_3_0, true),
        (0x1e, 0x20, Family::Cmis, Rev::CMIS_3_0, true),
        (0x1e, 0x31, Family::Cmis, Rev::CMIS_3_0, true),
        // Known major 4 must stay at 4.0, not jump to the family's 5.4.
        (0x1e, 0x41, Family::Cmis, Rev::CMIS_4_0, true),
        (0x1e, 0x60, Family::Cmis, Rev::CMIS_5_4, true),
        (0x1e, 0x00, Family::Cmis, Rev::CMIS_5_4, true),
        (0x1e, 0x05, Family::Cmis, Rev::CMIS_5_4, true),
        (0x11, 0x00, Family::Sff8636, Rev::SFF8636_2_12, true),
        (0x11, 0xff, Family::Sff8636, Rev::SFF8636_2_12, true),
        (0x11, 0x01, Family::Sff8636, Rev::SFF8636_2_12, true),
        (0x03, 0x00, Family::Sff8472, Rev::SFF8472_12_5, true),
        (0x03, 0xff, Family::Sff8472, Rev::SFF8472_12_5, true),
    ];
    for (id, byte, family, decoded, assumed) in cases {
        let view = revision_view(id, byte);
        let got = standard(&view, nearest).unwrap();
        assert_eq!(
            (
                got.family,
                got.reported_revision,
                got.decoded_revision,
                got.assumed
            ),
            (family, byte, decoded, assumed)
        );
        if assumed {
            let error = standard(&view, OpenOptions::default()).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::UnknownRevision);
            assert!(
                error.message().contains(&format!("0x{byte:02X}")),
                "{error}"
            );
            assert!(error.message().contains("assume_nearest_revision"));
            let known = match family {
                Family::Cmis => "5.3",
                Family::Sff8636 => "2.12",
                _ => "12.5",
            };
            assert!(error.message().contains(known), "{error}");
        }
    }
}
#[test]
fn strict_detection_and_constructors_still_refuse_unknown_revision() {
    use openxcvr::core::transport::BufTransport;
    let mut bytes = [0; 256];
    bytes[0] = 0x1e;
    bytes[1] = 0x55;
    assert!(openxcvr::unified::detect(&mut BufTransport::from_slice(&bytes)).is_err());
    assert!(openxcvr::CmisModule::new(BufTransport::from_slice(&bytes)).is_err());
    let unknown = Rev {
        family: Family::Cmis,
        major: 5,
        minor: 5,
    };
    assert!(openxcvr::catalog::resolve(
        unknown,
        &openxcvr::catalog::FieldQuery {
            pattern: "vendor_name",
            page: None,
            bank: 0,
            lane: openxcvr::catalog::LaneSelection::Unspecified,
        }
    )
    .is_err());
}
#[test]
fn unknown_identifier_names_the_byte() {
    let error = standard(&revision_view(0xff, 0x53), OpenOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnknownIdentifier);
    assert!(error.message().contains("0xFF"));
}
#[test]
fn standard_stages_only_identifier_then_sfp_revision() {
    assert_eq!(
        standard_plan(&empty())
            .reads
            .iter()
            .map(|r| r.range)
            .collect::<Vec<_>>(),
        [range(0, 2)]
    );
    assert_eq!(
        standard_plan(&supplied(&[(0, &[3, 4])]))
            .reads
            .iter()
            .map(|r| r.range)
            .collect::<Vec<_>>(),
        [range(94, 1)]
    );
    assert!(standard_plan(&revision_view(0x1e, 0x53)).reads.is_empty());
    assert!(standard_plan(&revision_view(3, 10)).reads.is_empty());
}
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn fixture(path: &str) -> PathBuf {
    root().join("tests/fixtures").join(path)
}
fn load(path: &str) -> Vec<u8> {
    std::fs::read(fixture(path)).unwrap()
}
fn fill(view: &mut Snapshot, reads: &[openxcvr::observation::PlannedRead], image: &[u8]) {
    for read in reads {
        assert_eq!(read.range.address, 0x50);
        assert_eq!((read.range.bank, read.range.page), (0, 0));
        let start = usize::from(read.range.offset);
        add(
            view,
            read.range,
            RangeOutcome::Bytes(image[start..start + usize::from(read.range.len)].to_vec()),
        );
    }
}
fn assert_vendor(identity: &Identity, vendor: &openxcvr::VendorInfo, form: &str) {
    assert_eq!(identity.vendor_name.as_deref(), Some(vendor.name.as_str()));
    assert_eq!(
        identity.part_number.as_deref(),
        Some(vendor.part_number.as_str())
    );
    assert_eq!(
        identity.hardware_revision.as_deref(),
        Some(vendor.rev.as_str())
    );
    assert_eq!(
        identity.serial_number.as_deref(),
        Some(vendor.serial_number.as_str())
    );
    let oui = vendor
        .oui
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    assert_eq!(identity.vendor_oui.as_deref(), Some(oui.as_str()));
    let date = identity.date_code.as_ref().unwrap();
    assert_eq!(
        date.year,
        Some(2000 + vendor.date_code[..2].parse::<u64>().unwrap())
    );
    assert_eq!(
        date.month,
        Some(vendor.date_code[2..4].parse::<u64>().unwrap())
    );
    assert_eq!(
        date.day,
        Some(vendor.date_code[4..6].parse::<u64>().unwrap())
    );
    assert_eq!(
        date.lot.as_deref(),
        vendor.date_code.get(6..).filter(|s| !s.is_empty())
    );
    assert_eq!(
        identity.form_factor.as_ref().unwrap().value.unwrap().name(),
        form
    );
}
fn exercise_capture(image: &[u8], module: UnifiedModule, form: &str) {
    let mut view = empty();
    for _ in 0..3 {
        let plan = standard_plan(&view);
        if plan.reads.is_empty() {
            break;
        }
        fill(&mut view, &plan.reads, image);
    }
    let standard = standard(&view, OpenOptions::default()).unwrap();
    let allowed = match standard.family {
        // Independent memory-map witnesses for just the bound identity bytes.
        Family::Cmis => vec![(0, 2), (129, 71)],
        Family::Sff8636 => vec![
            (0, 2),
            (129, 1),
            (195, 1),
            (148, 16),
            (165, 3),
            (168, 18),
            (196, 24),
        ],
        Family::Sff8472 => vec![(0, 2), (20, 16), (37, 23), (68, 24), (94, 1)],
        _ => unreachable!(),
    };
    for _ in 0..5 {
        let plan = read_plan(standard, Request::Area(Area::Identity), &view).unwrap();
        assert_eq!(plan.standard, Some(standard));
        if plan.reads.is_empty() {
            break;
        }
        for read in &plan.reads {
            for byte in u32::from(read.range.offset)..read.range.end() {
                assert!(
                    allowed
                        .iter()
                        .any(|&(start, len)| (start..start + len).contains(&byte)),
                    "unrelated identity byte {byte}"
                );
            }
        }
        fill(&mut view, &plan.reads, image);
    }
    assert!(read_plan(standard, Request::Area(Area::Identity), &view)
        .unwrap()
        .reads
        .is_empty());
    let result = identity(standard, &view).unwrap();
    assert_eq!(result.standard, standard);
    assert_vendor(&result, &module.vendor_info().unwrap(), form);
}
#[test]
fn capture_cmis_identity_matches_family_adapter() {
    let stem = "cmis/fboss-cmis-5-3-osfp-800g-zr";
    let mut image = load(&format!("{stem}.lower.bin"));
    image.extend(load(&format!("{stem}.page-00h.bin")));
    let adapter =
        openxcvr::CmisModule::new(openxcvr::core::transport::BufTransport::from_slice(&image))
            .unwrap();
    let module = UnifiedModule::open_custom(adapter);
    exercise_capture(&image, module, "osfp");
}
#[test]
#[allow(deprecated)]
fn capture_qsfp_identity_matches_family_adapter() {
    let stem = "sff-8636/finisar-ftlc9551repm-100g-sr4";
    let mut image = load(&format!("{stem}.lower.bin"));
    image.extend(load(&format!("{stem}.page-00h.bin")));
    let file = |suffix| fixture(&format!("{stem}.{suffix}.bin"));
    let module = UnifiedModule::open_sff8636_mmap(
        file("lower"),
        file("page-00h"),
        file("page-01h"),
        file("page-02h"),
        file("page-03h"),
    )
    .unwrap();
    exercise_capture(&image, module, "qsfp28_sff8636");
}
#[test]
#[allow(deprecated)]
fn capture_sfp_identity_matches_family_adapter() {
    let stem = "sff-8472/finisar-ftlx8571d3bcl-mup0wb0";
    let image = load(&format!("{stem}.a0h.bin"));
    let module = UnifiedModule::open_sff8472_mmap(
        fixture(&format!("{stem}.a0h.bin")),
        fixture(&format!("{stem}.a2h.bin")),
    )
    .unwrap();
    exercise_capture(&image, module, "sfp_sff8472");
}
#[test]
fn missing_upper_page_is_answered_and_members_stay_absent() {
    let standard = decided(0x1e, 0x53);
    let mut view = revision_view(0x1e, 0x53);
    add(&mut view, range(128, 128), RangeOutcome::Absent);
    assert_eq!(
        supports(standard, Concept::VendorName, &view).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );
    assert!(read_plan(standard, Request::Area(Area::Identity), &view)
        .unwrap()
        .reads
        .is_empty());
    assert!(identity(standard, &view).unwrap().vendor_name.is_none());
    assert_eq!(
        get(standard, Concept::VendorName, &view)
            .unwrap_err()
            .kind(),
        ErrorKind::NotSupplied
    );
    let caps = capabilities(standard, &view).unwrap();
    assert!(caps.iter().all(|cap| cap.standard == standard));
}
#[test]
fn capability_reasons_include_revision_bound_reach() {
    // CLEI is absent in every SFP revision; it is not a missing capture byte.
    let sfp = decided(3, 10);
    assert_eq!(
        supports(sfp, Concept::Clei, &empty()).unwrap(),
        Support::Unsupported(Reason::FamilyHasNone)
    );
    let error = get(sfp, Concept::Clei, &empty()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(error.subject(), Some("clei"));
    assert!(error.message().contains("family_has_none"));
    // Real gated binding: SFF-8636 CLEI on page 02h is advertised by page
    // 00h byte 129 bit 4. Capabilities need only this advertisement, not page 02h.
    let qsfp = decided(0x11, 0x0a);
    let mut ad = supplied(&[(129, &[0]), (195, &[0x80])]);
    assert_eq!(
        supports(qsfp, Concept::Clei, &ad).unwrap(),
        Support::Unsupported(Reason::NotAdvertised)
    );
    assert_eq!(
        get(qsfp, Concept::Clei, &ad).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    ad.ranges.clear();
    add(&mut ad, range(195, 1), RangeOutcome::Bytes(vec![0x80]));
    add(&mut ad, range(129, 1), RangeOutcome::Bytes(vec![0x10]));
    assert_eq!(
        supports(qsfp, Concept::Clei, &ad).unwrap(),
        Support::Supported
    );
    add(
        &mut ad,
        Range {
            page: 2,
            ..range(128, 128)
        },
        RangeOutcome::Absent,
    );
    assert_eq!(
        supports(qsfp, Concept::Clei, &ad).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );
    let earlier = decided(3, 0x08);
    assert_eq!(
        supports(earlier, Concept::ReachCableAdditional, &empty()).unwrap(),
        Support::Unsupported(Reason::RevisionHasNone)
    );
    let before = decided(3, 0x07);
    assert_eq!(
        supports(before, Concept::ReachOm3, &empty()).unwrap(),
        Support::Unsupported(Reason::RevisionHasNone)
    );
    assert_eq!(
        supports(sfp, Concept::ReachOm3, &empty()).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );
    assert_eq!(Reason::RevisionHasNone.as_str(), "revision_has_none");
    assert_eq!(Reason::NotAdvertised.as_str(), "not_advertised");
}
#[test]
fn clear_on_read_is_refused_by_revision() {
    let error = check_passive(decided(0x1e, 0x53), &[range(8, 1)]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StateChangingRead);
    assert!(error.message().contains("raw_page_clearing(bank, page)"));
    assert!(check_passive(decided(0x1e, 0x53), &[range(14, 2)]).is_ok());
    let plan = read_plan(
        decided(0x1e, 0x53),
        Request::Area(Area::Identity),
        &revision_view(0x1e, 0x53),
    )
    .unwrap();
    assert!(check_passive(
        decided(0x1e, 0x53),
        &plan.reads.iter().map(|r| r.range).collect::<Vec<_>>()
    )
    .is_ok());
}
#[test]
fn trimming_decimal_year_hex_and_absence_are_not_defaults() {
    let standard = decided(0x1e, 0x53);
    let mut view = supplied(&[
        (129, b" A padded name \0"),
        (145, &[0, 0x90, 0x65]),
        (182, b"24"),
        (184, b"  "),
        (186, b"1X"),
    ]);
    assert_eq!(
        get(standard, Concept::VendorName, &view).unwrap(),
        Value::Text(" A padded name".into())
    );
    assert_eq!(
        get(standard, Concept::VendorOui, &view).unwrap(),
        Value::Text("00:90:65".into())
    );
    assert_eq!(
        get(standard, Concept::DateCodeYear, &view).unwrap(),
        Value::Count(2024)
    );
    assert_eq!(
        get(standard, Concept::DateCodeMonth, &view)
            .unwrap_err()
            .kind(),
        ErrorKind::NotSupplied
    );
    let error = get(standard, Concept::DateCodeDay, &view).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.message().contains("date_code.day") && error.message().contains("31, 58"));
    view.ranges.pop();
    assert_eq!(
        identity(standard, &view).unwrap().date_code.unwrap().month,
        None
    );
}
#[test]
fn named_record_omits_blank_or_unsupplied_members() {
    let standard = decided(0x1e, 0x53);
    let view = supplied(&[(182, b"    "), (188, b"B ")]);
    assert_eq!(
        get(standard, Concept::DateCode, &view).unwrap(),
        Value::Record(vec![(Concept::DateCodeLot, Value::Text("B".into()))])
    );
    let blanks = supplied(&[(182, b"        ")]);
    assert_eq!(
        supports(standard, Concept::DateCode, &blanks).unwrap(),
        Support::Supported
    );
    let error = get(standard, Concept::DateCode, &blanks).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotSupplied);
    assert_eq!(error.subject(), Some("date_code"));
}

#[test]
fn generated_assembly_checks_shapes_records_and_names() {
    let standard = decided(0x1e, 0x53);
    let result =
        Identity::from_values(standard, [(Concept::DateCodeYear, Value::Count(2024))]).unwrap();
    assert_eq!(result.standard, standard);
    assert_eq!(result.date_code.unwrap().year, Some(2024));
    assert!(Identity::from_values(standard, [(Concept::VendorName, Value::Count(0))]).is_err());
    assert!(Identity::from_values(
        standard,
        [(Concept::DateCode, Value::Text("record".into()))]
    )
    .is_err());
    assert!(Identity::from_values(
        standard,
        [(
            Concept::FormFactor,
            Value::Enumeration {
                name: "sfp".into(),
                unified: Some("not_declared")
            }
        )]
    )
    .is_err());
    assert!(Identity::from_values(
        standard,
        [(
            Concept::FormFactor,
            Value::Enumeration {
                name: "family_only".into(),
                unified: None
            }
        )]
    )
    .unwrap()
    .form_factor
    .unwrap()
    .value
    .is_none());
}
#[test]
fn assumed_revision_decodes_without_loosening_legacy_gates() {
    let mut view = revision_view(0x1e, 0x55);
    add(
        &mut view,
        range(129, 16),
        RangeOutcome::Bytes(b"ASSUMED         ".to_vec()),
    );
    let standard = standard(
        &view,
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .unwrap();
    assert_eq!(
        get(standard, Concept::VendorName, &view).unwrap(),
        Value::Text("ASSUMED".into())
    );
    let plan = read_plan(standard, Request::Concept(Concept::VendorName), &view).unwrap();
    assert!(plan.reads.is_empty());
    assert!(identity(standard, &view).unwrap().standard.assumed);
}

#[test]
fn sfp_power_plans_advertisements_before_a2h_and_distinguishes_absence() {
    let concept = Concept::MaxPowerW;
    let request = Request::Concept(concept);
    let payload = Range {
        address: 0x51,
        ..range(66, 1)
    };
    for compliance in [0x09, 0x0a] {
        // SFF-8472 12.4 and 12.5 (12.5a source).
        let standard = decided(3, compliance);
        let ranges = |plan: openxcvr::xcvr::pure::ReadPlan| {
            plan.reads.into_iter().map(|r| r.range).collect::<Vec<_>>()
        };
        let revision_only = revision_view(3, compliance);
        for plan in [
            capability_plan(standard, Some(request), &revision_only).unwrap(),
            read_plan(standard, request, &revision_only).unwrap(),
        ] {
            assert_eq!(ranges(plan), [range(92, 1)]); // Raw admission first.
        }
        let internal = supplied(&[(94, &[compliance]), (92, &[0x60])]);
        for plan in [
            capability_plan(standard, Some(request), &internal).unwrap(),
            read_plan(standard, request, &internal).unwrap(),
        ] {
            assert_eq!(ranges(plan), [range(64, 1)]); // Then the binding's PL4 gate.
        }
        assert_eq!(
            get(standard, concept, &revision_only).unwrap_err().kind(),
            ErrorKind::NotSupplied
        );

        for (options, diag) in [(0x22, 0x60), (0x62, 0x50)] {
            let mut view = supplied(&[(94, &[compliance]), (64, &[options]), (92, &[diag])]);
            // Even a cached nonzero byte cannot override negative admission.
            add(&mut view, payload, RangeOutcome::Bytes(vec![35]));
            assert!(read_plan(standard, request, &view)
                .unwrap()
                .reads
                .is_empty());
            assert_eq!(
                supports(standard, concept, &view).unwrap(),
                Support::Unsupported(Reason::NotAdvertised)
            );
            assert_eq!(
                get(standard, concept, &view).unwrap_err().kind(),
                ErrorKind::Unsupported
            );
        }

        let mut view = supplied(&[(94, &[compliance]), (64, &[0x62]), (92, &[0x60])]);
        assert!(capability_plan(standard, Some(request), &view)
            .unwrap()
            .reads
            .is_empty());
        assert_eq!(
            supports(standard, concept, &view).unwrap(),
            Support::Supported
        );
        assert_eq!(
            ranges(read_plan(standard, request, &view).unwrap()),
            [payload]
        );
        assert_eq!(
            get(standard, concept, &view).unwrap_err().kind(),
            ErrorKind::NotSupplied
        );
        let mut missing = view.clone();
        add(&mut missing, payload, RangeOutcome::Absent);
        assert!(read_plan(standard, request, &missing)
            .unwrap()
            .reads
            .is_empty());
        assert_eq!(
            supports(standard, concept, &missing).unwrap(),
            Support::Unsupported(Reason::NotSupplied)
        );
        assert_eq!(
            get(standard, concept, &missing).unwrap_err().kind(),
            ErrorKind::NotSupplied
        );

        add(&mut view, payload, RangeOutcome::Bytes(vec![35]));
        assert!(read_plan(standard, request, &view)
            .unwrap()
            .reads
            .is_empty());
        assert_eq!(get(standard, concept, &view).unwrap(), Value::Quantity(3.5));
    }
}

#[test]
fn reach_requires_technology_evidence_before_data() {
    // SFF-8472 Rev 12.4 §6.6: the same byte can describe OM3 or a cable.
    let standard = decided(3, 0x09);
    let revision_only = revision_view(3, 0x09);
    for name in ["reach.om3", "reach.cable_additional"] {
        let concept = Concept::from_name(name).unwrap_or_else(|| panic!("missing concept {name}"));
        let request = Request::Concept(concept);
        let payload = range(19, 1);
        let contains_payload = |r: Range| {
            (r.address, r.page, r.bank) == (payload.address, payload.page, payload.bank)
                && r.offset <= payload.offset
                && u16::from(payload.offset) < u16::from(r.offset) + r.len
        };
        for plan in [
            capability_plan(standard, Some(request), &revision_only).unwrap(),
            read_plan(standard, request, &revision_only).unwrap(),
        ] {
            assert!(
                !plan.reads.is_empty(),
                "{name}: missing technology evidence"
            );
            assert!(
                plan.reads.iter().all(|r| !contains_payload(r.range)),
                "{name}: payload requested before its interpretation was known"
            );
        }

        // Hold every advertisement, but no payload. The capability plan is
        // done for positive, absent and contradictory evidence. Only the
        // positively selected interpretation plans the byte, exactly once.
        // Rev 12.4 uses byte 36 independently even with byte 10 bit 1 clear.
        for (sx, tech, ext, expected) in [
            (1, 0, 0, "reach.om3"),
            (0, 4, 0, "reach.cable_additional"),
            (0, 0, 0, ""),
            (1, 4, 0, ""),
            (0, 12, 0, ""),
            (1, 0, 0x1c, ""),
            (0, 0, 0x0b, "reach.cable_additional"),
        ] {
            let technology = [0, 0, 0, sx, 0, tech, 0, 0];
            let view = supplied(&[
                (0, &[3, 4, if sx == 0 { 0x23 } else { 7 }]),
                (3, &technology),
                (36, &[ext]),
                (94, &[0x09]),
            ]);
            let context = format!("{name}, {technology:?}, byte 36={ext:02x}");
            assert!(
                capability_plan(standard, Some(request), &view)
                    .unwrap()
                    .reads
                    .is_empty(),
                "{context}"
            );
            let reads = read_plan(standard, request, &view).unwrap().reads;
            if name == expected {
                assert_eq!(
                    reads.iter().map(|r| r.range).collect::<Vec<_>>(),
                    [payload],
                    "{context}"
                );
                assert_eq!(
                    supports(standard, concept, &view).unwrap(),
                    Support::Supported
                );
            } else {
                assert!(reads.is_empty(), "{context}: {reads:?}");
                assert_eq!(
                    supports(standard, concept, &view).unwrap(),
                    Support::Unsupported(Reason::NotAdvertised)
                );
            }
        }

        // Byte 6 advertises 1000BASE-SX, byte 8 a passive cable. A payload
        // already in the snapshot cannot resolve those contradictory claims.
        let mut bytes = [0u8; 128];
        bytes[..3].copy_from_slice(&[3, 4, 7]);
        bytes[6] = 1;
        bytes[8] = 4;
        bytes[19] = 0x86;
        bytes[94] = 0x09;
        let cached = supplied(&[(0, &bytes)]);
        assert!(
            matches!(
                supports(standard, concept, &cached).unwrap(),
                Support::Unsupported(_)
            ),
            "{name}: contradictory module advertised support"
        );
        assert!(
            get(standard, concept, &cached).is_err(),
            "{name}: cached byte 19 was interpreted despite contradictory evidence"
        );
    }
}

#[test]
fn advertisement_is_staged_before_optional_clei_data() {
    let standard = decided(0x11, 0x0a);
    let mut view = revision_view(0x11, 0x0a);
    add(&mut view, range(195, 1), RangeOutcome::Bytes(vec![0x80]));
    let prelude = read_plan(standard, Request::Concept(Concept::Clei), &view).unwrap();
    assert_eq!(
        prelude.reads.iter().map(|r| r.range).collect::<Vec<_>>(),
        [range(129, 1)]
    );
    add(&mut view, range(129, 1), RangeOutcome::Bytes(vec![0]));
    assert!(read_plan(standard, Request::Concept(Concept::Clei), &view)
        .unwrap()
        .reads
        .is_empty());
    assert!(identity(standard, &revision_view(0x11, 0x0a))
        .unwrap()
        .clei
        .is_none());
    view.ranges.pop();
    add(&mut view, range(129, 1), RangeOutcome::Bytes(vec![0x10]));
    // Every capability is answered before a single data byte has been supplied.
    let caps = capabilities(standard, &view).unwrap();
    assert_eq!(
        caps.iter()
            .find(|c| c.concept == Concept::Clei)
            .unwrap()
            .support,
        Support::Supported
    );
    let remaining = read_plan(standard, Request::Concept(Concept::Clei), &view).unwrap();
    assert_eq!(remaining.reads.len(), 1);
    // SFF-8636 page 02h CLEI: bytes 128..137; the plan is not the whole page.
    assert_eq!(
        remaining.reads[0].range,
        Range {
            page: 2,
            ..range(128, 10)
        }
    );
    assert!(remaining.reads[0].optional);
    add(
        &mut view,
        Range {
            page: 2,
            ..range(128, 128)
        },
        RangeOutcome::Absent,
    );
    assert!(read_plan(standard, Request::Concept(Concept::Clei), &view)
        .unwrap()
        .reads
        .is_empty());
}

#[test]
fn enum_codes_and_provenance_fail_closed_and_blanks_are_absent() {
    let standard = decided(0x1e, 0x53);
    let mut view = supplied(&[(0, &[0xff]), (129, &[b' '; 16]), (182, &[0, 0])]);
    // SFF-8024 0xff is the vendor-specific entry, explicitly unified: none.
    assert_eq!(
        get(standard, Concept::FormFactor, &view).unwrap(),
        Value::Enumeration {
            name: "vendor_specific".into(),
            unified: None,
        }
    );
    assert_eq!(
        get(standard, Concept::VendorName, &view)
            .unwrap_err()
            .kind(),
        ErrorKind::NotSupplied
    );
    assert_eq!(
        get(standard, Concept::DateCodeYear, &view)
            .unwrap_err()
            .kind(),
        ErrorKind::NotSupplied
    );
    view.ranges.remove(0);
    let identity = identity(standard, &view).unwrap();
    assert!(identity.vendor_name.is_none() && identity.date_code.is_none());
    view.ranges[0].stamp.generation = ModuleGeneration(99);
    assert_eq!(
        get(standard, Concept::VendorName, &view)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn wavelength_plays_out_layout_and_medium_qualifiers_before_its_payload() {
    let concept = Concept::WavelengthNm;
    let request = Request::Concept(concept);
    let ranges = |plan: openxcvr::xcvr::pure::ReadPlan| {
        plan.reads.into_iter().map(|r| r.range).collect::<Vec<_>>()
    };
    // `bound`: the revision has a binding whose advertisement is negative.
    // Otherwise the revision has no binding at all and nothing can be planned.
    let absent = |standard, view: &Snapshot, reason, bound: bool| {
        if bound {
            for plan in [
                capability_plan(standard, Some(request), view).unwrap(),
                read_plan(standard, request, view).unwrap(),
            ] {
                assert!(plan.reads.is_empty(), "{plan:?}");
            }
        } else {
            assert_eq!(
                read_plan(standard, request, view).unwrap_err().kind(),
                ErrorKind::Unsupported
            );
        }
        assert_eq!(
            supports(standard, concept, view).unwrap(),
            Support::Unsupported(reason)
        );
        assert_eq!(
            get(standard, concept, view).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
    };
    let nm = |standard, view: &Snapshot, expected: f64| {
        assert_eq!(
            supports(standard, concept, view).unwrap(),
            Support::Supported
        );
        let Value::Quantity(nm) = get(standard, concept, view).unwrap() else {
            panic!("expected a wavelength quantity")
        };
        assert!((nm - expected).abs() < 1e-9, "{expected} nm, got {nm}");
    };

    // CMIS 3.0–5.4 §8.4.3: Page 01h[138..139] exists only for paged memory and
    // is an optical reading only for MMF (01h) or SMF (02h) media types.
    let payload = Range {
        page: 1,
        ..range(138, 2)
    };
    for byte in [0x30, 0x40, 0x50, 0x51, 0x52, 0x53, 0x54] {
        let standard = decided(0x1e, byte);
        assert_eq!(standard.family, Family::Cmis);
        let mut view = revision_view(0x1e, byte);
        for expected in [range(2, 1), range(85, 1)] {
            for plan in [
                capability_plan(standard, Some(request), &view).unwrap(),
                read_plan(standard, request, &view).unwrap(),
            ] {
                assert_eq!(ranges(plan), [expected]);
            }
            assert_eq!(
                get(standard, concept, &view).unwrap_err().kind(),
                ErrorKind::NotSupplied
            );
            add(&mut view, expected, RangeOutcome::Bytes(vec![0]));
        }
        // Every qualifier answered: MMF (01h) reads exactly the two payload bytes.
        view.ranges.last_mut().unwrap().outcome = RangeOutcome::Bytes(vec![1]);
        assert_eq!(
            ranges(read_plan(standard, request, &view).unwrap()),
            [payload]
        );
        view.ranges.last_mut().unwrap().outcome = RangeOutcome::Bytes(vec![0]);
        absent(standard, &view, Reason::NotAdvertised, true);
        // Flat memory: Page 01h is not implemented, so a cached page is never read.
        for media_type in [1u8, 2, 4] {
            let mut view = supplied(&[(0, &[0x1e, byte]), (2, &[0x80]), (85, &[media_type])]);
            add(&mut view, payload, RangeOutcome::Bytes(vec![0x77, 0xdd]));
            absent(standard, &view, Reason::NotAdvertised, true);
        }
        // Paged, but not an optical media type: undefined, copper, BASE-T or custom.
        for media_type in [0u8, 3, 4, 5, 0x40, 0xff] {
            let mut view = supplied(&[(0, &[0x1e, byte]), (2, &[0]), (85, &[media_type])]);
            add(&mut view, payload, RangeOutcome::Bytes(vec![0x77, 0xdd]));
            absent(standard, &view, Reason::NotAdvertised, true);
        }
        for media_type in [1u8, 2] {
            let mut view = supplied(&[(0, &[0x1e, byte]), (2, &[0]), (85, &[media_type])]);
            assert_eq!(
                get(standard, concept, &view).unwrap_err().kind(),
                ErrorKind::NotSupplied
            );
            // Exactly the two payload bytes: never byte 140 (tolerance) or a whole page.
            assert_eq!(
                ranges(read_plan(standard, request, &view).unwrap()),
                [payload]
            );
            assert!(capability_plan(standard, Some(request), &view)
                .unwrap()
                .reads
                .is_empty());
            add(&mut view, payload, RangeOutcome::Bytes(vec![0x77, 0xdd]));
            nm(standard, &view, 1534.25); // CMIS 5.x §8.4.3 Example 1: 30685 = 0x77DD.
                                          // 00h is "not specified", not a 0 nm transmitter.
            let mut zero = supplied(&[(0, &[0x1e, byte]), (2, &[0]), (85, &[media_type])]);
            add(&mut zero, payload, RangeOutcome::Bytes(vec![0, 0]));
            assert!(read_plan(standard, request, &zero)
                .unwrap()
                .reads
                .is_empty());
            assert_eq!(
                get(standard, concept, &zero).unwrap_err().kind(),
                ErrorKind::NotSupplied
            );
        }
    }

    // SFF-8472 12.3–12.5a §8.1: A0h byte 8 bits 2 (passive cable) and 3 (active
    // cable) must both be clear before A0h[60..61] denotes integer nanometres.
    let payload = range(60, 2);
    for compliance in [0x08, 0x09, 0x0a] {
        let standard = decided(3, compliance);
        let revision_only = revision_view(3, compliance);
        for plan in [
            capability_plan(standard, Some(request), &revision_only).unwrap(),
            read_plan(standard, request, &revision_only).unwrap(),
        ] {
            assert_eq!(ranges(plan), [range(8, 1)]);
        }
        for flags in [4u8, 8, 12] {
            let mut view = supplied(&[(94, &[compliance]), (8, &[flags])]);
            add(&mut view, payload, RangeOutcome::Bytes(vec![3, 82]));
            absent(standard, &view, Reason::NotAdvertised, true);
        }
        for flags in [0u8, 1, 0xf3] {
            let mut view = supplied(&[(94, &[compliance]), (8, &[flags])]);
            assert_eq!(
                ranges(read_plan(standard, request, &view).unwrap()),
                [payload]
            );
            add(&mut view, payload, RangeOutcome::Bytes(vec![3, 82]));
            nm(standard, &view, 850.0);
            let mut zero = supplied(&[(94, &[compliance]), (8, &[flags])]);
            add(&mut zero, payload, RangeOutcome::Bytes(vec![0, 0]));
            assert_eq!(
                get(standard, concept, &zero).unwrap_err().kind(),
                ErrorKind::NotSupplied
            );
        }
    }
    // Editions before 12.3 have no registered evidence for the rule: no binding.
    for compliance in [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07] {
        let standard = decided(3, compliance);
        let view = supplied(&[(94, &[compliance]), (8, &[0]), (60, &[3, 82])]);
        absent(standard, &view, Reason::RevisionHasNone, false);
    }

    // SFF-8636 2.11/2.12 §6.3.19 + Table 6-20: only transmitter technology codes
    // 0–7 and 9 make 00h[186..187] a wavelength in 0.05 nm; 8 is undefined and
    // A..F are copper attenuation.
    let payload = range(186, 2);
    for compliance in [0x09, 0x0a] {
        let standard = decided(0x0c, compliance);
        let revision_only = revision_view(0x0c, compliance);
        for plan in [
            capability_plan(standard, Some(request), &revision_only).unwrap(),
            read_plan(standard, request, &revision_only).unwrap(),
        ] {
            assert_eq!(ranges(plan), [range(147, 1)]);
        }
        for technology in [8u8, 10, 11, 12, 13, 14, 15] {
            let mut view = supplied(&[(0, &[0x0c, compliance]), (147, &[technology << 4])]);
            add(&mut view, payload, RangeOutcome::Bytes(vec![0x42, 0x68]));
            absent(standard, &view, Reason::NotAdvertised, true);
        }
        for technology in [0u8, 1, 7, 9] {
            let mut view = supplied(&[(0, &[0x0c, compliance]), (147, &[technology << 4])]);
            assert_eq!(
                ranges(read_plan(standard, request, &view).unwrap()),
                [payload]
            );
            add(&mut view, payload, RangeOutcome::Bytes(vec![0x42, 0x68]));
            nm(standard, &view, 850.0); // 0x4268 = 17000 = 850 nm / 0.05 nm.
        }
        let zero = supplied(&[(0, &[0x0c, compliance]), (147, &[0]), (186, &[0, 0])]);
        assert_eq!(
            get(standard, concept, &zero).unwrap_err().kind(),
            ErrorKind::NotSupplied
        );
    }
    for compliance in [0x03, 0x04, 0x05, 0x06, 0x07, 0x08] {
        let standard = decided(0x0c, compliance);
        let view = supplied(&[(0, &[0x0c, compliance]), (147, &[0]), (186, &[0x42, 0x68])]);
        absent(standard, &view, Reason::RevisionHasNone, false);
    }
}

#[test]
fn sfp_smf_requires_two_supplied_operands_but_no_payload_to_advertise() {
    let request = Request::Concept(Concept::ReachSmf);
    for revision in [8, 9, 10] {
        let standard = decided(3, revision);
        let revision_only = revision_view(3, revision);
        let cap = capability_plan(standard, Some(request), &revision_only).unwrap();
        assert!(cap.reads.iter().all(|r| !matches!(r.range.offset, 14..=18)));
        let first = read_plan(standard, request, &revision_only).unwrap();
        if revision == 8 {
            assert_eq!(
                first.reads.iter().map(|r| r.range).collect::<Vec<_>>(),
                [range(14, 2)]
            );
        } else {
            assert!(!first.reads.is_empty());
            assert!(first
                .reads
                .iter()
                .all(|r| !matches!(r.range.offset, 14..=18)));
        }

        let optic = [7, 0, 0, 0, 1, 0, 0, 0, 0]; // A0h 2..=10, LC and 1000BASE-SX.
        let mut view = supplied(&[(0, &[3, 4]), (2, &optic), (36, &[0]), (94, &[revision])]);
        assert!(capability_plan(standard, Some(request), &view)
            .unwrap()
            .reads
            .is_empty());
        assert_eq!(
            supports(standard, Concept::ReachSmf, &view).unwrap(),
            Support::Supported
        );
        assert_eq!(
            read_plan(standard, request, &view)
                .unwrap()
                .reads
                .iter()
                .map(|r| r.range)
                .collect::<Vec<_>>(),
            [range(14, 2)]
        );
        add(&mut view, range(14, 1), RangeOutcome::Bytes(vec![1]));
        assert_eq!(
            get(standard, Concept::ReachSmf, &view).unwrap_err().kind(),
            ErrorKind::NotSupplied
        );
        assert_eq!(
            read_plan(standard, request, &view)
                .unwrap()
                .reads
                .iter()
                .map(|r| r.range)
                .collect::<Vec<_>>(),
            [range(15, 1)]
        );
        add(&mut view, range(15, 1), RangeOutcome::Bytes(vec![0]));
        assert_eq!(
            get(standard, Concept::ReachSmf, &view).unwrap(),
            Value::Quantity(1000.0)
        );
        assert!(read_plan(standard, request, &view)
            .unwrap()
            .reads
            .is_empty());
    }
    let older = decided(3, 7);
    assert_eq!(
        supports(older, Concept::ReachSmf, &revision_view(3, 7)).unwrap(),
        Support::Unsupported(Reason::RevisionHasNone)
    );
    assert_eq!(
        read_plan(older, request, &revision_view(3, 7))
            .unwrap_err()
            .kind(),
        ErrorKind::Unsupported
    );
}

#[test]
fn qsfp_smf_direct_kilometres_do_not_fall_back_when_unadvertised_or_missing() {
    let concept = Concept::ReachSmf;
    let request = Request::Concept(concept);
    let covers = |plan: &openxcvr::xcvr::pure::ReadPlan, byte: u8| {
        plan.reads.iter().any(|read| {
            let start = read.range.offset;
            let end = start.saturating_add(u8::try_from(read.range.len).unwrap_or(u8::MAX));
            (start..end).contains(&byte)
        })
    };
    for compliance in [0x09, 0x0a] {
        let standard = decided(0x11, compliance);
        let revision_only = revision_view(0x11, compliance);
        // The two optical clauses are staged. Neither round reads byte 142.
        for plan in [
            capability_plan(standard, Some(request), &revision_only).unwrap(),
            read_plan(standard, request, &revision_only).unwrap(),
        ] {
            assert!(covers(&plan, 130), "{plan:?}");
            assert!(!covers(&plan, 142), "{plan:?}");
        }
        let connector = supplied(&[(0, &[0x11, compliance]), (130, &[0x07])]);
        for plan in [
            capability_plan(standard, Some(request), &connector).unwrap(),
            read_plan(standard, request, &connector).unwrap(),
        ] {
            assert!(covers(&plan, 147), "{plan:?}");
            assert!(!covers(&plan, 142), "{plan:?}");
        }
        // Qualified, but byte 142 was not captured. Capability does not
        // treat an unread byte as absence; get does not invent metres, and
        // the value plan asks for 142 rather than another SMF form.
        let mut missing = supplied(&[(0, &[0x11, compliance]), (130, &[0x07]), (147, &[0x40])]);
        assert!(capability_plan(standard, Some(request), &missing)
            .unwrap()
            .reads
            .is_empty());
        let planned = read_plan(standard, request, &missing).unwrap();
        assert!(covers(&planned, 142), "{planned:?}");
        assert_eq!(
            supports(standard, concept, &missing).unwrap(),
            Support::Supported
        );
        assert_eq!(
            get(standard, concept, &missing).unwrap_err().kind(),
            ErrorKind::NotSupplied
        );
        add(&mut missing, range(142, 1), RangeOutcome::Absent);
        assert_eq!(
            supports(standard, concept, &missing).unwrap(),
            Support::Unsupported(Reason::NotSupplied)
        );
        assert!(read_plan(standard, request, &missing)
            .unwrap()
            .reads
            .is_empty());
        // The same selectors with the byte present decode kilometres.
        // 0, 1 and 255 are not exact; a present sentinel is NotSupplied,
        // not an unsupported module and not a greater-than quantity.
        for (wire, metres) in [
            (2u8, Some(2_000.0)),
            (73, Some(73_000.0)),
            (254, Some(254_000.0)),
            (0, None),
            (1, None),
            (255, None),
        ] {
            let view = supplied(&[
                (0, &[0x11, compliance]),
                (130, &[0x07]),
                (142, &[wire]),
                (147, &[0x40]),
            ]);
            assert_eq!(
                supports(standard, concept, &view).unwrap(),
                Support::Supported,
                "byte {wire}"
            );
            assert!(capability_plan(standard, Some(request), &view)
                .unwrap()
                .reads
                .is_empty());
            assert!(read_plan(standard, request, &view)
                .unwrap()
                .reads
                .is_empty());
            match metres {
                Some(metres) => assert_eq!(
                    get(standard, concept, &view).unwrap(),
                    Value::Quantity(metres)
                ),
                None => assert_eq!(
                    get(standard, concept, &view).unwrap_err().kind(),
                    ErrorKind::NotSupplied,
                    "byte {wire}"
                ),
            }
        }
        // Unadvertised selectors ignore a populated byte 142.
        for (connector, tech) in [(0x23, 0x40), (0x07, 0xa0), (0x21, 0x40)] {
            let view = supplied(&[
                (0, &[0x11, compliance]),
                (130, &[connector]),
                (142, &[73]),
                (147, &[tech]),
            ]);
            for plan in [
                capability_plan(standard, Some(request), &view).unwrap(),
                read_plan(standard, request, &view).unwrap(),
            ] {
                assert!(
                    plan.reads.is_empty(),
                    "conn={connector:#x} tech={tech:#x} {plan:?}"
                );
            }
            assert_eq!(
                supports(standard, concept, &view).unwrap(),
                Support::Unsupported(Reason::NotAdvertised)
            );
            assert_eq!(
                get(standard, concept, &view).unwrap_err().kind(),
                ErrorKind::Unsupported
            );
        }
    }
    let older = decided(0x11, 0x08);
    let populated = supplied(&[
        (0, &[0x11, 0x08]),
        (130, &[0x07]),
        (142, &[2]),
        (147, &[0x40]),
    ]);
    assert_eq!(
        supports(older, concept, &populated).unwrap(),
        Support::Unsupported(Reason::RevisionHasNone)
    );
    assert!(capability_plan(older, Some(request), &populated)
        .unwrap()
        .reads
        .is_empty());
    assert_eq!(
        read_plan(older, request, &populated).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    assert_eq!(
        get(older, concept, &populated).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
}

#[test]
fn classic_applications_refuse_missing_layout_and_inconsistent_supplied_input() {
    let lower =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-0-osfp-2x400g-fr4.lower.bin");
    assert_eq!(lower[1], 0x50);
    let standard = decided(lower[0], lower[1]);
    let request = Request::Concept(Concept::Applications);
    // All eight lower slots are occupied. Without offset 2 the supplied
    // bytes do not establish whether 01h can extend the list.
    let mut view = supplied(&[(1, &lower[1..2]), (85, &lower[85..117])]);
    assert_eq!(
        get(standard, Concept::Applications, &view)
            .unwrap_err()
            .kind(),
        ErrorKind::NotSupplied
    );
    // The 5.0 layout byte is qualified; acquire it before planning Page 01h.
    let plan = read_plan(standard, request, &view).unwrap();
    assert_eq!(plan.reads.len(), 1);
    assert_eq!(plan.reads[0].range, range(2, 1));

    add(&mut view, range(2, 1), RangeOutcome::Bytes(vec![0x80]));
    let Value::List(applications) = get(standard, Concept::Applications, &view).unwrap() else {
        panic!("expected flat list")
    };
    assert_eq!(applications.len(), 8);
    // A matching reported revision is evidence, not merely a decoded Standard.
    view.ranges[0].outcome = RangeOutcome::Bytes(vec![0x51]);
    assert_eq!(
        get(standard, Concept::Applications, &view)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    view.ranges[0].outcome = RangeOutcome::Bytes(vec![0x50]);
    view.ranges[1].stamp.freshness = Freshness::Historical;
    assert_eq!(
        get(standard, Concept::Applications, &view)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn curated_detection_and_transport_types_are_available_at_both_entry_points() {
    use openxcvr::prelude as p;
    use openxcvr::{detect, Detected, TransportErrorDetail, TransportErrorKind};

    type Detect = fn(
        &mut dyn openxcvr::core::transport::Transport,
    ) -> Result<Detected, openxcvr::ModuleError>;
    let _: [Detect; 2] = [detect, p::detect];
    let _: Option<Detected> = None::<p::Detected>;
    let _: Option<TransportErrorDetail> = None::<p::TransportErrorDetail>;
    let _: TransportErrorKind = p::TransportErrorKind::Timeout;
}
