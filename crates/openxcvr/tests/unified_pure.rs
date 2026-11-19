//! Spec-derived expectations: constants here are witnesses, not decoder outputs.
use openxcvr::core::{
    rev::{Family, Rev},
    types::management::*,
};
use openxcvr::generated::unified::{self as tables, *};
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
        // Known major 4 must stay at 4.0, not jump to the family's 5.4.
        (0x1e, 0x41, Family::Cmis, Rev::CMIS_4_0, true),
        (0x1e, 0x60, Family::Cmis, Rev::CMIS_5_4, true),
        (0x1e, 0x00, Family::Cmis, Rev::CMIS_5_4, true),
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
fn capability_reasons_and_real_binding_coverage_gap() {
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
    // Each family's concept set is invariant across revisions: no real binding
    // can witness RevisionHasNone yet. Prove the gap rather than invent a row.
    for family in tables::FAMILIES {
        let first = family.revisions[0].bindings;
        for rev in family.revisions {
            assert_eq!(
                first.iter().map(|b| b.concept).collect::<Vec<_>>(),
                rev.bindings.iter().map(|b| b.concept).collect::<Vec<_>>()
            );
            for binding in rev.bindings {
                let entries = openxcvr::catalog::resolve(
                    rev.rev,
                    &openxcvr::catalog::FieldQuery {
                        pattern: binding.field,
                        page: Some(binding.page_id),
                        bank: 0,
                        lane: openxcvr::catalog::LaneSelection::Unspecified,
                    },
                )
                .unwrap();
                assert!(entries.iter().all(|e| matches!(
                    e.row.presence,
                    openxcvr::core::field_catalog::FieldPresence::Unconditional
                ) || binding.concept == Concept::Clei));
            }
        }
    }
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
