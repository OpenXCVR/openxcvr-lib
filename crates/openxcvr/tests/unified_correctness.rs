//! Spec §9 correctness, not unified-output parity: compare decoded results
//! against independently authored family evidence and raw fixture bytes.
#[path = "support/independent.rs"]
mod independent;

use independent::{family_name, read_record, Facts, Fixture};
use openxcvr::{
    core::rev::{Family, Rev},
    xcvr::{
        open_bytes, open_path, Area, Bytes, Concept, Connector, ErrorKind, Identity, MediaType,
        OpenOptions, ReadRequest, Standard, Xcvr, XcvrError,
    },
};
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn compare(actual: &Facts, expected: &Facts, oracle: &str, context: &str) {
    for (concept, expected) in expected {
        let actual = actual.get(concept);
        assert!(
            actual == Some(expected),
            "{context}: identity.{concept}: expected {expected}, actual {}; oracle: {oracle}",
            actual.map_or_else(|| "<no such concept>".into(), Value::to_string)
        );
    }
}

fn reject(result: Result<Xcvr, XcvrError>, oracle: &str, context: &str) {
    match result {
        Ok(handle) => panic!(
            "{context}: expected unknown_revision, actual {:?}; oracle: {oracle}",
            handle.standard()
        ),
        Err(error) => assert_eq!(
            error.kind(),
            ErrorKind::UnknownRevision,
            "{context}: expected unknown_revision, actual {error:?}; oracle: {oracle}"
        ),
    }
}

fn actual_identity(identity: &Identity, raw_identifier: u8) -> Facts {
    let date = identity.date_code.as_ref();
    json!({
        "identifier.raw": raw_identifier,
        "form_factor": identity.form_factor.as_ref().map(|f| json!({
            "name": f.name,
            "unified": f.value.map(|u| u.name()),
        })),
        "vendor_name": identity.vendor_name,
        "vendor_oui": identity.vendor_oui,
        "part_number": identity.part_number,
        "hardware_revision": identity.hardware_revision,
        "serial_number": identity.serial_number,
        "date_code.year": date.and_then(|d| d.year),
        "date_code.month": date.and_then(|d| d.month),
        "date_code.day": date.and_then(|d| d.day),
        "date_code.lot": date.and_then(|d| d.lot.as_deref()),
        "clei": identity.clei,
    })
    .as_object()
    .unwrap()
    .clone()
}

fn check_connector(handle: &mut Xcvr, standard: Standard, code: u8, context: &str) {
    let (name, unified) = independent::connector_entry(code);
    let media = handle.media().unwrap_or_else(|e| {
        panic!("{context}: media.connector: expected entry {name} for 0x{code:02x}, actual {e:?}")
    });
    assert_eq!(media.standard, standard, "{context}: media standard");
    let connector = media.connector.expect("connector bytes supplied");
    assert_eq!(
        (
            connector.name.as_str(),
            connector.value.map(Connector::name)
        ),
        (name, unified),
        "{context}: media.connector: code 0x{code:02x}; SFF-8024 4.14 Table 4-3",
    );
    let named = handle.get(Concept::Connector).unwrap();
    assert_eq!(named.concept, Concept::Connector);
    assert_eq!(named.standard, standard);
    assert_eq!(
        named.value,
        openxcvr::xcvr::Value::Enumeration {
            name: name.into(),
            unified,
        }
    );
}

fn check(fixture: &Fixture) {
    let family = fixture.family;
    let reported_revision = fixture.revision_byte();
    let context = format!(
        "{} ({family:?} revision byte 0x{reported_revision:02X})",
        fixture.stem.display()
    );
    let golden = read_record(&fixture.golden);
    let construction = read_record(&fixture.construction);
    assert!(
        golden.is_some() || construction.is_some(),
        "{context}: no family golden or construction record"
    );
    let strict = OpenOptions::default();
    if let Some(golden) = &golden {
        let oracle = fixture.golden.display().to_string();
        match golden["decode_status"].as_str() {
            Some("ok") => {}
            Some("rejected") => {
                assert!(
                    construction.is_none(),
                    "{context}: rejected golden conflicts with construction record"
                );
                assert_eq!(
                    golden["rejection"]["reason"],
                    format!("unknown_major_revision: 0x{reported_revision:02x}"),
                    "{context}: rejection reason in {oracle}"
                );
                reject(open_path(&fixture.stem, strict), &oracle, &context);
                return;
            }
            status => panic!("{context}: invalid decode_status {status:?} in {oracle}"),
        }
    }

    // 00h is a defined "unspecified compliance" code in both SFF families.
    // Successful legacy goldens remain comparable under §3's explicit
    // fallback, but do not authorize a strict open. Never opt in for a
    // rejected golden or any other unknown revision.
    let unspecified = matches!(family, Family::Sff8636 | Family::Sff8472)
        && reported_revision == 0
        && golden.is_some()
        && construction.is_none();
    let (options, revision) = if unspecified {
        reject(
            open_path(&fixture.stem, strict),
            "SFF unspecified compliance; spec §3",
            &context,
        );
        (
            strict.with_assume_nearest_revision(true),
            Rev::known_for(family).last().copied(),
        )
    } else {
        let revision = match family {
            Family::Cmis => Rev::from_major_byte_cmis(reported_revision),
            Family::Sff8636 => Rev::from_compliance_byte_sff8636(reported_revision),
            Family::Sff8472 => Rev::from_compliance_byte_sff8472(reported_revision),
            _ => unreachable!(),
        };
        (strict, revision)
    };
    let decoded_revision =
        revision.unwrap_or_else(|| panic!("{context}: successful oracle but no known revision"));
    let standard = Standard {
        family,
        reported_revision,
        decoded_revision,
        assumed: unspecified,
    };
    let context = format!("{context} ({standard:?})");
    let mut handle = open_path(&fixture.stem, options)
        .unwrap_or_else(|e| panic!("{context}: expected open under {standard:?}, actual {e:?}"));
    assert_eq!(
        handle.standard(),
        standard,
        "{context}: standard; oracle: family revision table and reported byte"
    );
    let identity = handle
        .identity()
        .unwrap_or_else(|e| panic!("{context}: expected identity, actual {e:?}"));
    assert_eq!(identity.standard, standard, "{context}: identity standard");
    // Structured form factor exposes names, not the raw wire byte.
    let identifier = handle
        .field("sff8024_identifier", None)
        .unwrap_or_else(|e| panic!("{context}: expected identity.identifier.raw, actual {e:?}"));
    let [raw] = identifier.raw.as_slice() else {
        panic!(
            "{context}: identity.identifier.raw: expected one byte, actual {:02X?}",
            identifier.raw
        )
    };
    let actual = actual_identity(&identity, *raw);
    let mut checked = BTreeSet::new();
    if let Some(golden) = &golden {
        let oracle = fixture.golden.display().to_string();
        if family == Family::Cmis {
            assert_eq!(
                golden["_metadata"]["cmis_version"],
                decoded_revision.as_str(),
                "{context}: CMIS reported revision; oracle: {oracle}"
            );
        }
        let expected = independent::golden_identity(golden, &format!("{context}; {oracle}"));
        compare(&actual, &expected, &oracle, &context);
        checked.extend(expected.into_iter().map(|(concept, _)| concept));
        let expected = fixture.adapter_identity(unspecified, &context);
        compare(
            &actual,
            &expected,
            "family Module adapter; family page reader for CLEI",
            &context,
        );
        checked.extend(expected.into_iter().map(|(concept, _)| concept));
    }
    if let Some(record) = &construction {
        let oracle = fixture.construction.display().to_string();
        for (key, actual) in [
            ("family", json!(family_name(family))),
            ("reported_revision", json!(reported_revision)),
            ("decoded_revision", json!(decoded_revision.as_str())),
            ("assumed", json!(standard.assumed)),
        ] {
            assert_eq!(
                actual, record[key],
                "{context}: standard.{key}; oracle: {oracle}"
            );
        }
        let expected = independent::construction_identity(record, &format!("{context}; {oracle}"));
        compare(&actual, &expected, &oracle, &context);
        checked.extend(expected.into_iter().map(|(concept, _)| concept));
    }
    // DateCode is a record; its independently compared facts are its leaves.
    for concept in Area::Identity
        .concepts()
        .iter()
        .filter(|&&concept| concept != Concept::DateCode)
        .map(|concept| concept.name())
        .chain(["identifier.raw"])
    {
        assert!(
            checked.contains(concept),
            "{context}: identity.{concept}: no independent expectation"
        );
    }
    let media_bytes = fixture.connector_image();
    let code = media_bytes[fixture.connector_offset()];
    check_connector(&mut handle, standard, code, &context);
    check_media_type(
        &mut handle,
        fixture.advertised_media(decoded_revision),
        &context,
    );
    if family == Family::Sff8472 {
        check_reach(
            &mut handle,
            independent::byte19_reaches(
                &media_bytes,
                (
                    standard.decoded_revision.major,
                    standard.decoded_revision.minor,
                ),
            ),
            &context,
        );
    } else if family == Family::Sff8636 {
        let expected =
            independent::sff8636_fibre_reaches(&media_bytes[128..], standard.decoded_revision);
        let expected_cable =
            independent::sff8636_cable_actual(&media_bytes[128..], standard.decoded_revision);
        let media = handle.media().unwrap();
        let reach = media.reach.as_ref();
        let got = (
            reach.and_then(|reach| reach.om3),
            reach.and_then(|reach| reach.om2),
            reach.and_then(|reach| reach.om1),
            reach.and_then(|reach| reach.om4),
        );
        assert_eq!(got, expected, "{context}: SFF-8636 §§6.3.9–6.3.12");
        assert_eq!(
            reach.and_then(|reach| reach.cable_actual),
            expected_cable,
            "{context}: SFF-8636 §6.3.12 cable_actual"
        );
        assert!(
            !(got.3.is_some() && expected_cable.is_some()),
            "{context}: SFF-8636 §6.3.12 dual interpretation"
        );
        assert_eq!(
            reach.and_then(|reach| reach.smf),
            independent::sff8636_smf_reach(&media_bytes[128..], standard.decoded_revision),
            "{context}: SFF-8636 §6.3.8 byte 142"
        );
        for (name, value) in [
            (
                "reach.cable_additional",
                reach.and_then(|reach| reach.cable_additional),
            ),
            (
                "reach.cable_supported",
                reach.and_then(|reach| reach.cable_supported),
            ),
        ] {
            assert_eq!(value, None, "{context}: {name} is outside this slice");
        }
    } else {
        check_reach(&mut handle, (None, None), &context);
    }
    check_advertised_watts(
        &mut handle,
        fixture.advertised_watts(decoded_revision),
        &context,
    );
    check_wavelength(
        &mut handle,
        fixture.nominal_wavelength_nm(decoded_revision),
        &context,
    );
    check_lane_counts(&mut handle, fixture, &context);
    if family == Family::Cmis {
        check_classic_applications(&mut handle, fixture, &context);
    } else {
        check_sff_applications(&mut handle, fixture, &context);
    }
}

fn check_sff_applications(handle: &mut Xcvr, fixture: &Fixture, context: &str) {
    use openxcvr::xcvr::json as wire;
    let standard = handle.standard();
    let area: Value = serde_json::from_str(
        &wire::area(Area::Media, standard, &handle.media().unwrap().values()).unwrap(),
    )
    .unwrap();
    let actual = handle.get(Concept::Applications);
    if let Some(expected) = fixture.sff_application_result() {
        let named = actual.unwrap_or_else(|e| panic!("{context}: complete SFF declarations: {e}"));
        assert_eq!(named.standard, standard, "{context}");
        let named: Value = serde_json::from_str(
            &wire::concept(named.concept, named.standard, &named.value).unwrap(),
        )
        .unwrap();
        assert_eq!(named["value"], expected, "{context}");
        assert_eq!(area["values"]["applications"], expected, "{context}");
    } else {
        assert!(
            area["values"].get("applications").is_none(),
            "{context}: no qualified list"
        );
        assert_eq!(
            actual.unwrap_err().kind(),
            ErrorKind::Unsupported,
            "{context}"
        );
    }
}

fn check_classic_applications(handle: &mut Xcvr, fixture: &Fixture, context: &str) {
    use openxcvr::xcvr::{json as wire, Value as Decoded};
    let standard = handle.standard();
    let media = handle.media().unwrap();
    let named = handle.get(Concept::Applications);
    let Some((media_type, expected)) = fixture.classic_application_tuples() else {
        assert!(
            media.applications.is_none(),
            "{context}: no complete classic list"
        );
        assert!(
            matches!(
                named.unwrap_err().kind(),
                ErrorKind::Unsupported | ErrorKind::NotSupplied | ErrorKind::InvalidData
            ),
            "{context}"
        );
        return;
    };
    let apps = media
        .applications
        .as_ref()
        .expect("complete application tuple oracle");
    assert_eq!(
        apps.len(),
        expected.len(),
        "{context}: application list extent"
    );
    for (slot, (app, [host, media, hl, ml])) in apps.iter().zip(expected).enumerate() {
        let lanes = |code: u8| (1..=8).contains(&code).then_some(u64::from(code));
        assert_eq!(app.declaration_kind.as_deref(), Some("cmis_descriptor"));
        assert_eq!(
            app.media_type_code,
            Some(u64::from(media_type)),
            "{context}"
        );
        assert_eq!(
            (
                app.host_interface_code,
                app.media_interface_code,
                app.host_lane_count,
                app.media_lane_count
            ),
            (
                Some(u64::from(host)),
                Some(u64::from(media)),
                lanes(hl),
                lanes(ml)
            ),
            "{context}: classic slot {}",
            slot + 1
        );
    }
    let named = named.unwrap();
    assert_eq!(named.standard, standard);
    assert!(matches!(named.value, Decoded::List(_)));
    let named: Value =
        serde_json::from_str(&wire::concept(named.concept, standard, &named.value).unwrap())
            .unwrap();
    let area: Value =
        serde_json::from_str(&wire::area(Area::Media, standard, &media.values()).unwrap()).unwrap();
    assert_eq!(
        named["value"], area["values"]["applications"],
        "{context}: named versus media"
    );
    if fixture.stem.ends_with("fboss-cmis-4-0-osfp-2x400g-dr4") {
        assert_eq!(standard.reported_revision, 0x40);
        // The two tables are SFF-8024 4.14 Tables 4-5 and 4-7, as selected
        // by CMIS 4.0 Table 8-12. Check all three records' public names.
        for (app, (host, media)) in apps.iter().zip([
            ("gaui_400g_4_l_c2m", "base_400g_dr4"),
            ("gaui_100g_1_l_c2m", "base_100g_dr"),
            ("gaui_800g_8_l_c2m", "base_800g_dr8"),
        ]) {
            assert_eq!(
                app.host_interface_namespace.as_deref(),
                Some("Sff8024HostElectricalInterface")
            );
            assert_eq!(
                app.media_interface_namespace.as_deref(),
                Some("Sff8024SmfMediaInterface")
            );
            assert_eq!(app.host_interface_name.as_deref(), Some(host));
            assert_eq!(app.media_interface_name.as_deref(), Some(media));
        }
    }
}

fn check_lane_counts(handle: &mut Xcvr, fixture: &Fixture, context: &str) {
    use openxcvr::xcvr::{
        pure::{Reason, Support},
        Value as Decoded,
    };
    // The fixture's reported edition and resolved Standard were checked above.
    // CMIS 5.0–5.4 §8.1.2/§8.4.4 describe the banked management extent;
    // §8.3.7 defines the active-low media flags. Only 5.4 Table 8-58
    // defines the extended BankSupported code. No such row is a host count.
    let expected = if fixture.family == Family::Cmis {
        let lower = std::fs::read(fixture.part("lower")).unwrap();
        let upper = fixture.connector_image();
        let advertising = independent::read_optional(&fixture.part("page-01h"));
        let upper01 = |byte: usize| advertising.as_ref()?.get(byte - 128).copied();
        let one_bank = match (lower[1], upper01(142).map(|v| v & 3)) {
            (0x50..=0x54, Some(0)) => true,
            (0x54, Some(3)) => upper01(174).is_some_and(|v| v % 32 == 0),
            _ => false,
        };
        if lower[2] < 128 && one_bank {
            upper.get(210).map(|v| u64::from((255 - v).count_ones()))
        } else {
            None
        }
    } else {
        None
    };
    let media = handle.media().unwrap();
    assert_eq!(
        media.host_lane_count, None,
        "{context}: no module host count"
    );
    assert_eq!(
        media.media_lane_count, expected,
        "{context}: byte-210 oracle"
    );
    assert_eq!(
        handle.supports(Concept::HostLaneCount).unwrap(),
        Support::Unsupported(Reason::FamilyHasNone),
        "{context}"
    );
    let named = handle.get(Concept::MediaLaneCount);
    match expected {
        Some(count) => {
            let named = named.unwrap_or_else(|e| panic!("{context}: expected {count}: {e}"));
            assert_eq!(named.value, Decoded::Count(count), "{context}");
            assert_eq!(named.standard, handle.standard(), "{context}");
        }
        None => assert!(
            matches!(
                named.unwrap_err().kind(),
                ErrorKind::Unsupported | ErrorKind::NotSupplied
            ),
            "{context}"
        ),
    }
}

fn check_media_type(handle: &mut Xcvr, expected: Option<(&str, Option<&str>)>, context: &str) {
    let expected = expected.map(|(name, class)| (name.to_owned(), class));
    let named = match handle.get(Concept::MediaType) {
        Ok(value) => {
            assert_eq!(value.standard, handle.standard());
            assert_eq!(value.concept, Concept::MediaType);
            let openxcvr::xcvr::Value::Enumeration { name, unified } = value.value else {
                panic!("{context}: media_type: expected enumeration, got {value:?}");
            };
            Some((name, unified))
        }
        Err(e) if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::NotSupplied) => None,
        Err(e) => panic!("{context}: media_type: {e:?}"),
    };
    let media = handle.media().unwrap();
    assert_eq!(media.standard, handle.standard());
    let area = media
        .media_type
        .map(|item| (item.name, item.value.map(MediaType::name)));
    for (surface, actual) in [("get", named), ("media", area)] {
        assert_eq!(
            actual, expected,
            "{context}: {surface}.media_type; exact-edition byte oracle"
        );
    }
}

fn check_wavelength(handle: &mut Xcvr, expected: Option<f64>, context: &str) {
    let named = match handle.get(Concept::WavelengthNm) {
        Ok(value) => {
            assert_eq!(value.standard, handle.standard());
            assert_eq!(value.concept, Concept::WavelengthNm);
            let openxcvr::xcvr::Value::Quantity(nm) = value.value else {
                panic!("{context}: expected nanometres, got {value:?}");
            };
            Some(nm)
        }
        Err(e) if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::NotSupplied) => None,
        Err(e) => panic!("{context}: wavelength_nm: {e:?}"),
    };
    let media = handle.media().unwrap();
    assert_eq!(media.standard, handle.standard());
    for (surface, actual) in [("named", named), ("media", media.wavelength_nm)] {
        // Independent division and the decoder's LSB multiplication can round differently.
        assert!(
            match (actual, expected) {
                (Some(actual), Some(expected)) => (actual - expected).abs() <= 1e-12 * expected,
                (None, None) => true,
                _ => false,
            },
            "{context}: {surface}.wavelength_nm: expected {expected:?} nm, got {actual:?} nm; exact-edition byte oracle"
        );
    }
}

/// Paired cases over every fixture: the qualifier and payload bytes are set
/// to known witnesses and the result is compared with the byte oracle, so a
/// capture's own zero words cannot make the check vacuous.
#[test]
fn wavelength_matches_independent_byte_oracle() {
    let nm = |handle: &mut Xcvr| match handle.get(Concept::WavelengthNm) {
        Ok(v) => match v.value {
            openxcvr::xcvr::Value::Quantity(nm) => Some(nm),
            other => panic!("wavelength: {other:?}"),
        },
        Err(e) if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::NotSupplied) => None,
        Err(e) => panic!("wavelength: {e:?}"),
    };
    let close = |actual: Option<f64>, expected: Option<f64>, context: &str| {
        assert!(
            match (actual, expected) {
                (Some(a), Some(e)) => (a - e).abs() <= 1e-12 * e,
                (None, None) => true,
                _ => false,
            },
            "{context}: expected {expected:?} nm, got {actual:?} nm"
        );
    };
    let cmis_editions = [
        Rev::CMIS_3_0,
        Rev::CMIS_4_0,
        Rev::CMIS_5_0,
        Rev::CMIS_5_1,
        Rev::CMIS_5_2,
        Rev::CMIS_5_3,
        Rev::CMIS_5_4,
    ];
    for fixture in independent::fixtures(Family::Cmis) {
        let image = fixture.connector_image();
        let page_01h =
            independent::read_optional(&fixture.part("page-01h")).unwrap_or_else(|| vec![0; 128]);
        for edition in cmis_editions {
            for (memory_model, media_type, wire) in [
                (0x00, 1u8, 0x6626u16), // 1307.5 nm
                (0x00, 2, 0x77dd),      // 1534.25 nm
                (0x00, 2, 0x65cf),      // 1302.36 nm: range centre of a multi-wavelength module
                (0x80, 2, 0x77dd),      // flat memory: Page 01h is not implemented
                (0x00, 4, 0x77dd),      // active cable
                (0x00, 0, 0x77dd),      // undefined
                (0x00, 0x40, 0x77dd),   // custom
                (0x00, 1, 0x0000),      // unspecified
            ] {
                let mut bytes = image.clone();
                bytes[1] = edition.major * 16 + edition.minor;
                bytes[2] = (bytes[2] & 0x7f) | memory_model;
                bytes[85] = media_type;
                let mut page = page_01h.clone();
                page[10..12].copy_from_slice(&wire.to_be_bytes());
                page[255 - 128] = page[130 - 128..255 - 128]
                    .iter()
                    .fold(0u8, |sum, b| sum.wrapping_add(*b));
                let mut handle = open_bytes(
                    Bytes::Pages(&[
                        ("lower", &bytes[..128]),
                        ("page-00h", &bytes[128..]),
                        ("page-01h", &page),
                    ]),
                    OpenOptions::default(),
                )
                .unwrap();
                assert_eq!(handle.standard().decoded_revision, edition);
                let context = format!(
                    "{} {:?} memory_model=0x{memory_model:02x} media_type=0x{media_type:02x} 01h[138..139]=0x{wire:04x}",
                    fixture.stem.display(),
                    edition
                );
                let expected = independent::cmis_wavelength_nm(&bytes[..128], Some(&page), edition);
                close(nm(&mut handle), expected, &context);
                close(handle.media().unwrap().wavelength_nm, expected, &context);
            }
        }
    }
    for fixture in independent::fixtures(Family::Sff8472) {
        let image = fixture.connector_image();
        for compliance in [0x08, 0x09, 0x0a] {
            let edition = Rev {
                family: Family::Sff8472,
                major: 12,
                minor: compliance - 5,
            };
            for (flags, wire) in [
                (0x00, 850u16), // 850 nm
                (0x04, 0x0100), // passive cable compliance word
                (0x08, 0x0400), // active cable compliance word
                (0x0c, 0x0300), // both
                (0x00, 0x0000), // unspecified
                (0xf3, 850),    // other byte-8 bits do not select the cable word
            ] {
                let mut bytes = image.clone();
                bytes[94] = compliance;
                bytes[8] = flags;
                bytes[60..62].copy_from_slice(&wire.to_be_bytes());
                bytes[63] = bytes[..63].iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
                let mut handle =
                    open_bytes(Bytes::Pages(&[("a0h", &bytes)]), OpenOptions::default()).unwrap();
                assert_eq!(handle.standard().decoded_revision, edition);
                let context = format!(
                    "{} {edition:?} A0h[8]=0x{flags:02x} A0h[60..61]=0x{wire:04x}",
                    fixture.stem.display()
                );
                let expected = independent::sff8472_wavelength_nm(&bytes, edition);
                close(nm(&mut handle), expected, &context);
                close(handle.media().unwrap().wavelength_nm, expected, &context);
            }
        }
    }
    for fixture in independent::fixtures(Family::Sff8636) {
        let image = fixture.connector_image();
        // SFF-8636 Table 6-4 compliance codes, not BCD.
        for (code, edition) in [(0x09, Rev::SFF8636_2_11), (0x0a, Rev::SFF8636_2_12)] {
            for (technology, wire) in [
                (0x0u8, 0x4268u16), // 850 nm VCSEL
                (0x9, 0x7468),      // 1490 nm DFB
                (0x7, 0x4268),      // 1550 nm EML
                (0x8, 0x4268),      // other/undefined: not positive optical evidence
                (0xa, 0x0003),      // copper unequalized: attenuation
                (0xf, 0x4268),      // copper linear active
                (0x0, 0x0000),      // unspecified
            ] {
                let mut bytes = image.clone();
                bytes[1] = code;
                let upper = &mut bytes[128..];
                upper[147 - 128] = (upper[147 - 128] & 0x0f) | (technology << 4);
                upper[186 - 128..188 - 128].copy_from_slice(&wire.to_be_bytes());
                upper[191 - 128] = upper[..191 - 128]
                    .iter()
                    .fold(0u8, |sum, b| sum.wrapping_add(*b));
                let mut handle = open_bytes(
                    Bytes::Pages(&[("lower", &bytes[..128]), ("page-00h", &bytes[128..])]),
                    OpenOptions::default(),
                )
                .unwrap();
                assert_eq!(handle.standard().decoded_revision, edition);
                let context = format!(
                    "{} {edition:?} 00h[147.7:4]=0x{technology:x} 00h[186..187]=0x{wire:04x}",
                    fixture.stem.display()
                );
                let expected = independent::sff8636_wavelength_nm(&bytes[128..], edition);
                close(nm(&mut handle), expected, &context);
                close(handle.media().unwrap().wavelength_nm, expected, &context);
            }
        }
    }
}

fn check_advertised_watts(handle: &mut Xcvr, expected: Option<f64>, context: &str) {
    let named = match handle.get(Concept::MaxPowerW) {
        Ok(value) => {
            assert_eq!(value.standard, handle.standard());
            assert_eq!(value.concept, Concept::MaxPowerW);
            let openxcvr::xcvr::Value::Quantity(watts) = value.value else {
                panic!("{context}: expected watts, got {value:?}");
            };
            Some(watts)
        }
        Err(e) if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::NotSupplied) => None,
        Err(e) => panic!("{context}: max_power_w: {e:?}"),
    };
    let media = handle.media().unwrap();
    assert_eq!(media.standard, handle.standard());
    for (surface, actual) in [("named", named), ("media", media.max_power_w)] {
        // Independent division and the decoder's LSB multiplication can round differently.
        assert!(
            match (actual, expected) {
                (Some(actual), Some(expected)) => (actual - expected).abs() < 1e-12,
                (None, None) => true,
                _ => false,
            },
            "{context}: {surface}.max_power_w: expected {expected:?} W, got {actual:?} W; exact-edition byte oracle"
        );
    }
}

fn check_reach(handle: &mut Xcvr, expected: (Option<f64>, Option<f64>), context: &str) {
    let media = handle.media().unwrap();
    let reach = media.reach.as_ref();
    assert_eq!(
        reach.and_then(|r| r.om3),
        expected.0,
        "{context}: reach.om3; SFF-8472 §6.6"
    );
    assert_eq!(
        reach.and_then(|r| r.cable_additional),
        expected.1,
        "{context}: reach.cable_additional; SFF-8472 Table 6-1"
    );
}

#[test]
fn sff8472_reach_matches_independent_byte19_oracle() {
    for fixture in independent::fixtures(Family::Sff8472) {
        let mut bytes = fixture.connector_image();
        if !matches!(bytes[94], 8..=10) {
            continue;
        }
        for (byte6, cabled, extended, bit1) in [
            (0, 0, 0, 0),
            (1, 0, 0, 0),
            (0, 4, 0, 0),
            (1, 4, 0, 0),
            (0, 8, 0, 0),
            (0, 12, 0, 0),
            (4, 12, 0, 0), // CX is not enough to resolve both cable flags.
            (1, 0, 0x1c, 0),
            (1, 0, 0x1c, 2),
            (0, 0, 0x0b, 0),
            (0, 0, 0x0b, 2),
            (1, 8, 0x01, 0),
            (1, 8, 0x01, 2),
            (0, 0, 0x1c, 0),
            (8, 0, 0, 0),
        ] {
            bytes[3..=10].fill(0);
            bytes[2] = match (cabled, extended) {
                (_, 0x01 | 0x0b) => 0x23,
                (0, _) => 7,
                _ => 0x21,
            };
            bytes[6] = byte6;
            bytes[8] = cabled;
            bytes[10] = bit1;
            bytes[36] = extended;
            bytes[60..62].copy_from_slice(if cabled == 0 { &[0x03, 0x52] } else { &[1, 0] });
            for byte in [0, 6, 0x46, 0x86, 0xc6, 0xff] {
                bytes[19] = byte;
                bytes[63] = bytes[..63].iter().copied().fold(0, u8::wrapping_add);
                let mut x =
                    open_bytes(Bytes::Pages(&[("a0h", &bytes)]), OpenOptions::default()).unwrap();
                let context = format!(
                    "{} {:?}; byte 6={byte6:02x}, 8={cabled:02x}, 10={bit1:02x}, 36={extended:02x}, 19={byte:02x}",
                    fixture.stem.display(),
                    x.standard()
                );
                assert_eq!(x.standard().reported_revision, bytes[94]);
                let edition = (12, bytes[94] - 5);
                assert_eq!(
                    (
                        x.standard().decoded_revision.major,
                        x.standard().decoded_revision.minor
                    ),
                    edition
                );
                check_reach(
                    &mut x,
                    independent::byte19_reaches(&bytes, edition),
                    &context,
                );
            }
        }
    }
}

#[test]
fn sff8472_reach_matches_independent_section_6_literals() {
    // Rev 12.3/12.4/12.5a §§6.1–6.5, A0h 14–18. The same payload
    // on 1000BASE-SX, passive copper and active copper is not one claim.
    for fixture in independent::fixtures(Family::Sff8472) {
        let mut bytes = fixture.connector_image();
        let revision = bytes[94];
        if !matches!(revision, 8..=10) {
            continue;
        }
        bytes[14..19].copy_from_slice(&[26, 255, 13, 9, 44]);
        for (connector, sx, cable, smf, om4, supported, actual) in [
            (7, 1, 0, Some(26000.0), Some(440.0), None, None),
            (
                0x21,
                0,
                4,
                (revision == 8).then_some(26000.0),
                None,
                Some(44.0),
                None,
            ),
            (
                0x21,
                0,
                8,
                (revision == 8).then_some(26000.0),
                None,
                None,
                Some(44.0),
            ),
        ] {
            bytes[2] = connector;
            bytes[3..=10].fill(0);
            bytes[6] = sx;
            bytes[8] = cable;
            bytes[63] = bytes[..63].iter().copied().fold(0, u8::wrapping_add);
            let mut x =
                open_bytes(Bytes::Pages(&[("a0h", &bytes)]), OpenOptions::default()).unwrap();
            assert_eq!(x.standard().reported_revision, revision);
            let openxcvr::xcvr::Value::Record(reach) = x.get(Concept::Reach).unwrap().value else {
                panic!("reach must be a record");
            };
            for (name, value) in [
                ("reach.om1", Some(90.0)),
                ("reach.om2", Some(130.0)),
                ("reach.smf", smf),
                ("reach.om4", om4),
                ("reach.cable_supported", supported),
                ("reach.cable_actual", actual),
            ] {
                let got = reach.iter().find(|(c, _)| c.name() == name).map(|(_, v)| v);
                let want = value.map(openxcvr::xcvr::Value::Quantity);
                assert_eq!(
                    got,
                    want.as_ref(),
                    "{}: 12.{}, SX={sx}, cable={cable}, {name}",
                    fixture.stem.display(),
                    revision - 5
                );
            }
        }
    }
}

fn check_family(family: Family) {
    let fixtures = independent::fixtures(family);
    for fixture in &fixtures {
        check(fixture);
    }
    eprintln!(
        "{}: checked {} fixture contracts",
        family_name(family),
        fixtures.len()
    );
}

#[test]
fn connector_area_steps_follow_the_fixture_memory_map() {
    // Revisions checked against the actual compliance bytes, not stem names.
    let cases = [
        (
            Family::Cmis,
            "fboss-cmis-4-0-osfp-2x400g-dr4",
            0x40,
            Rev::CMIS_4_0,
            0x27,
            &[0x27][..],
        ),
        (
            Family::Sff8636,
            "finisar-ftlc9551repm-100g-sr4",
            0x07,
            Rev::SFF8636_2_5,
            0x0c,
            &[0x0c, 0x0e, 0x1f, 0x80, 0xff],
        ),
        (
            Family::Sff8472,
            "finisar-ftlx8571d3bcl-mup0wb0",
            0x03,
            Rev::SFF8472_10_2,
            0x07,
            &[0x07][..],
        ),
    ];
    for (family, stem, reported_revision, decoded_revision, captured, codes) in cases {
        let fixture = independent::fixtures(family)
            .into_iter()
            .find(|f| f.stem.ends_with(stem))
            .unwrap();
        let mut bytes = fixture.connector_image();
        let offset = fixture.connector_offset();
        assert_eq!(fixture.revision_byte(), reported_revision, "{stem}");
        assert_eq!(bytes[offset], captured, "{stem}: raw capture code");
        let standard = Standard {
            family,
            reported_revision,
            decoded_revision,
            assumed: false,
        };
        let (slave_addr, revision_offset) = if family == Family::Sff8472 {
            (0xa0, 94)
        } else {
            (0x50, 1)
        };
        // Upper pages are answered from their own capture, never from the 00h image.
        let page_01h =
            (family == Family::Cmis).then(|| std::fs::read(fixture.part("page-01h")).unwrap());
        for &code in codes {
            bytes[offset] = code;
            let mut handle = open_bytes(Bytes::Flat(&bytes), OpenOptions::default()).unwrap();
            assert_eq!(handle.standard(), standard, "{stem}");
            let mut area = handle.begin_read_area(Area::Media);
            let mut reads = Vec::new();
            while let Some(read) = area.next_read().unwrap() {
                reads.push(read);
                let (image, base) = match read.page {
                    // Upper-page captures hold bytes 128-255 only.
                    1 => (page_01h.as_deref().unwrap(), 128),
                    _ => (&bytes[..], 0),
                };
                let start = usize::from(read.offset) - base;
                area.supply(&image[start..start + read.len]).unwrap();
            }
            let output = area
                .finish_json()
                .unwrap()
                .unwrap_or_else(|e| panic!("{stem} ({standard:?}) connector 0x{code:02x}: {e}"));
            let byte = |offset: u8| ReadRequest {
                slave_addr,
                page: 0,
                bank: 0,
                offset,
                len: 1,
            };
            // Exact bytes in planner order. The CMIS 4.0 DR4 capture also carries
            // the nominal wavelength and a selector-00 SMF length of 500 m.
            // Byte 2 selects the layout. Byte 85 is the cable-length selector as
            // well as the wavelength medium, so it is staged in the first
            // advertisement round, before the revision byte is re-read. Connector
            // 203 is the next advertisement round and is not widened onto byte
            // 202. Page 01h byte 132 follows alone (the capture is not selector
            // 11, so byte 137 is not read); bytes 138-139 are the wavelength.
            // The far-end lane code is not read once byte 85 is not a cable family.
            // Only then do classic descriptor reads start, one host byte at a
            // time. FF at 98 never admits its following payload.
            let payload = |offset| ReadRequest {
                len: 2,
                ..byte(offset)
            };
            let (expected_reads, values) = if family == Family::Cmis {
                (
                    vec![
                        byte(2),
                        byte(85),
                        byte(revision_offset),
                        byte(203),
                        byte(201),
                        ReadRequest {
                            slave_addr,
                            page: 1,
                            bank: 0,
                            offset: 132,
                            len: 1,
                        },
                        ReadRequest {
                            slave_addr,
                            page: 1,
                            bank: 0,
                            offset: 138,
                            len: 2,
                        },
                        byte(86),
                        payload(87),
                        byte(90),
                        payload(91),
                        byte(94),
                        payload(95),
                        byte(98),
                    ],
                    // Canonical JSON writes integral quantities without a decimal point.
                    // 0x05 is selector 00, base 5, times 100 m.
                    json!({"connector": null, "max_power_w": 17, "reach": {"smf": 500}, "wavelength_nm": 1311,
                        "applications": ([
                            (0x50, "gaui_400g_4_l_c2m", 0x1c, "base_400g_dr4", 4),
                            (0x4c, "gaui_100g_1_l_c2m", 0x14, "base_100g_dr", 1),
                            (0x52, "gaui_800g_8_l_c2m", 0x56, "base_800g_dr8", 8),
                        ].map(|(host, host_name, media, media_name, lanes)| json!({
                            "declaration_kind": "cmis_descriptor", "media_type_code": 2,
                            "host_interface_namespace": "Sff8024HostElectricalInterface",
                            "media_interface_namespace": "Sff8024SmfMediaInterface",
                            "host_interface_code": host, "media_interface_code": media,
                            "host_interface_name": host_name, "media_interface_name": media_name,
                            "host_lane_count": lanes, "media_lane_count": lanes,
                        })))
                    }),
                )
            } else {
                (
                    vec![byte(revision_offset), byte(offset as u8)],
                    json!({"connector": null}),
                )
            };
            assert_eq!(reads, expected_reads, "{stem}: exact media reads");
            let (name, unified) = independent::connector_entry(code);
            let mut values = values;
            values["connector"] = json!({"name": name, "unified": unified});
            if let Some((name, unified)) = fixture.advertised_media(decoded_revision) {
                values["media_type"] = json!({"name": name, "unified": unified});
            }
            assert_eq!(
                serde_json::from_str::<Value>(&output).unwrap(),
                json!({
                    "area": "media",
                    "standard": {
                        "family": family_name(family),
                        "reported_revision": reported_revision,
                        "decoded_revision": decoded_revision.as_str(),
                        "assumed": false,
                    },
                    "values": values,
                }),
                "{stem}: code 0x{code:02x}; SFF-8024 4.14 Table 4-3",
            );
            check_connector(&mut handle, standard, code, stem);
        }
    }
}

#[test]
fn cmis_identity_matches_independent_sources() {
    check_family(Family::Cmis);
}

#[test]
fn sff8636_identity_matches_independent_sources() {
    check_family(Family::Sff8636);
}

#[test]
fn sff8472_identity_matches_independent_sources() {
    check_family(Family::Sff8472);
}

#[test]
fn sff8636_fibre_reaches_match_the_independent_length_sections() {
    // Rev 2.11/2.12 §§6.3.9–6.3.12. The oracle reads those sections, not the schema.
    for minor in [8, 11, 12] {
        let stem = format!("synthetic-sff8636-rev2-{minor}");
        let fixture = independent::fixtures(Family::Sff8636)
            .into_iter()
            .find(|fixture| fixture.stem.ends_with(&stem))
            .unwrap();
        let lower = std::fs::read(fixture.part("lower")).unwrap();
        let edition = match lower[1] {
            0x08 => Rev::SFF8636_2_8,
            0x09 => Rev::SFF8636_2_11,
            0x0a => Rev::SFF8636_2_12,
            other => panic!("{stem}: compliance {other:#04x}"),
        };
        let base = std::fs::read(fixture.part("page-00h")).unwrap();
        for (connector, tech, lengths) in [
            (0x07_u8, 0_u8, [3, 5, 7, 1]),
            (0x0c, 0, [255, 9, 0, 255]),
            (0x07, 0x04, [9, 13, 4, 1]),
            (0x23, 0, [3, 5, 7, 1]),
            (0x21, 0x0a, [0, 0, 9, 1]),
            (0x21, 0, [4, 4, 4, 1]),
            (0x00, 0, [3, 5, 7, 1]),
            (0x07, 0x08, [3, 5, 7, 1]),
            (0x80, 0, [3, 5, 7, 1]),
        ] {
            let mut upper = base.clone();
            upper[130 - 128] = connector;
            upper[147 - 128] = tech << 4;
            upper[143 - 128..147 - 128].copy_from_slice(&lengths);
            let mut handle = open_bytes(
                Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
                OpenOptions::default(),
            )
            .unwrap();
            assert_eq!(handle.standard().reported_revision, lower[1]);
            assert_eq!(handle.standard().decoded_revision, edition);
            assert!(!handle.standard().assumed);
            let expected = independent::sff8636_fibre_reaches(&upper, edition);
            let expected_cable = independent::sff8636_cable_actual(&upper, edition);
            let reach = handle.media().unwrap().reach;
            let got = (
                reach.as_ref().and_then(|reach| reach.om3),
                reach.as_ref().and_then(|reach| reach.om2),
                reach.as_ref().and_then(|reach| reach.om1),
                reach.as_ref().and_then(|reach| reach.om4),
            );
            assert_eq!(
                got, expected,
                "{stem}: connector {connector:#04x}, tech {tech:#x}, lengths {lengths:?}"
            );
            assert_eq!(
                reach.as_ref().and_then(|reach| reach.cable_actual),
                expected_cable,
                "{stem}: cable_actual: connector {connector:#04x}, tech {tech:#x}, lengths {lengths:?}"
            );
            assert_eq!(
                reach.as_ref().and_then(|reach| reach.smf),
                independent::sff8636_smf_reach(&upper, edition),
                "{stem}: smf byte 142={}: connector {connector:#04x}, tech {tech:#x}",
                upper[142 - 128]
            );
        }
    }
}

#[test]
fn sff8636_cable_actual_matches_the_independent_length_section() {
    // Rev 2.11/2.12 §6.3.12 and Table 6-20 vs earlier editions (2.5, 2.8).
    let fixtures = independent::fixtures(Family::Sff8636);
    for (stem, expected_rev) in [
        ("finisar-ftlc9551repm-100g-sr4", Rev::SFF8636_2_5),
        ("synthetic-sff8636-rev2-8", Rev::SFF8636_2_8),
        ("synthetic-sff8636-rev2-11", Rev::SFF8636_2_11),
        ("synthetic-sff8636-rev2-12", Rev::SFF8636_2_12),
    ] {
        let fixture = fixtures
            .iter()
            .find(|fixture| fixture.stem.ends_with(stem))
            .unwrap();
        let lower = std::fs::read(fixture.part("lower")).unwrap();
        let base = std::fs::read(fixture.part("page-00h")).unwrap();
        for connector in [
            0x00_u8, 0x01, 0x07, 0x0c, 0x0e, 0x20, 0x21, 0x22, 0x23, 0x28, 0x80,
        ] {
            for tech in 0x0_u8..=0x0f {
                for byte146 in [0_u8, 1, 2, 17, 254, 255] {
                    let mut upper = base.clone();
                    upper[130 - 128] = connector;
                    upper[147 - 128] = tech << 4;
                    upper[145 - 128] = 9;
                    upper[146 - 128] = byte146;
                    let mut handle = open_bytes(
                        Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
                        OpenOptions::default(),
                    )
                    .unwrap();
                    assert_eq!(handle.standard().decoded_revision, expected_rev);
                    let expected_cable = independent::sff8636_cable_actual(&upper, expected_rev);
                    let expected_fibre = independent::sff8636_fibre_reaches(&upper, expected_rev);
                    let media = handle.media().unwrap();
                    let reach = media.reach.as_ref();
                    let got_cable = reach.and_then(|r| r.cable_actual);
                    let got_om4 = reach.and_then(|r| r.om4);
                    assert!(
                        !(got_cable.is_some() && got_om4.is_some()),
                        "{stem}: dual interpretation for conn={connector:#04x} tech={tech:#x} b146={byte146}"
                    );
                    assert_eq!(
                        got_cable, expected_cable,
                        "{stem}: media.cable_actual conn={connector:#04x} tech={tech:#x} b146={byte146}"
                    );
                    assert_eq!(
                        got_om4, expected_fibre.3,
                        "{stem}: media.om4 conn={connector:#04x} tech={tech:#x} b146={byte146}"
                    );
                    let named_cable = match handle.get(Concept::ReachCableActual) {
                        Ok(v) => match v.value {
                            openxcvr::xcvr::Value::Quantity(m) => Some(m),
                            other => panic!("unexpected value {other:?}"),
                        },
                        Err(e)
                            if matches!(
                                e.kind(),
                                ErrorKind::Unsupported | ErrorKind::NotSupplied
                            ) =>
                        {
                            None
                        }
                        Err(e) => panic!("unexpected error {e:?}"),
                    };
                    assert_eq!(
                        named_cable, expected_cable,
                        "{stem}: get(reach.cable_actual) conn={connector:#04x} tech={tech:#x} b146={byte146}"
                    );
                }
            }
        }
    }
}

#[test]
fn cmis_cable_actual_matches_the_independent_length_section() {
    // Bytes 85/211/202, not the fixture name. The Credo capture is 04h/02h/0Fh.
    for fixture in independent::fixtures(Family::Cmis) {
        let lower_path = fixture.part("lower");
        let upper_path = fixture.part("page-00h");
        if !lower_path.exists() || !upper_path.exists() {
            continue;
        }
        let lower = std::fs::read(&lower_path).unwrap();
        let upper = std::fs::read(&upper_path).unwrap();
        let mut handle = match open_bytes(
            Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
            OpenOptions::default(),
        ) {
            Ok(handle) => handle,
            Err(error) if error.kind() == ErrorKind::UnknownRevision => continue,
            Err(error) => panic!("{}: {error}", fixture.stem.display()),
        };
        let edition = handle.standard().decoded_revision;
        if edition.family != Family::Cmis {
            continue;
        }
        let expected = independent::cmis_cable_actual(&lower, &upper, edition);
        let got = handle
            .media()
            .unwrap()
            .reach
            .and_then(|reach| reach.cable_actual);
        match (got, expected) {
            (Some(got), Some(expected)) if (got - expected).abs() < 1e-12 => {}
            (None, None) => {}
            _ => panic!(
                "{} rev {}.{}, bytes 85/211/202 {:02x}/{:02x}/{:02x}: expected {expected:?}, got {got:?}",
                fixture.stem.display(),
                edition.major,
                edition.minor,
                lower[85],
                upper[211 - 128],
                upper[202 - 128]
            ),
        }
        if fixture.stem.ends_with("fboss-cmis-5-1-osfp-credo-800g-aec") {
            assert_eq!(
                (lower[85], upper[211 - 128] & 31, upper[202 - 128]),
                (4, 2, 0x0f)
            );
            assert_eq!(expected, Some(1.5));
        }
    }
}
