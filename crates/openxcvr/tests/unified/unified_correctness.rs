//! Spec §9 correctness, not unified-output parity: compare decoded results
//! against independently authored family evidence and raw fixture bytes.
use crate::independent;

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
            // 202. Page 01h bytes 161-162 hold the CDR bits that gate the bypass
            // bits beside them. Bytes 200-201 are power class and maximum power,
            // 212 the technology. Page 01h byte 132 follows alone (the capture is
            // not selector 11, so byte 137 is not read); bytes 138-141 are the
            // wavelength and its tolerance.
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
                        ReadRequest {
                            slave_addr,
                            page: 1,
                            bank: 0,
                            offset: 161,
                            len: 2,
                        },
                        payload(200),
                        byte(212),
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
                            len: 4,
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
                        // 00h:200 E0h and 212 06h; 01h:140-141 0514h, 161 09h, 162 3Dh.
                        "power_class": 8,
                        // 1300 x 0.005 nm, as the decoder's binary product rounds it.
                        "wavelength_tolerance_nm": 6.499999999999999,
                        "media_technology": {"name": "nm1310_eml", "unified": "eml_1310nm"},
                        "tx_cdr_supported": true, "tx_cdr_bypass_supported": false,
                        "rx_cdr_supported": true, "rx_cdr_bypass_supported": false,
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

fn check_module_readings(xcvr: &mut Xcvr, want: (Option<f64>, Option<f64>), context: &str) {
    use openxcvr::xcvr::Value::Quantity;
    let result = xcvr.readings();
    if want == (None, None) {
        let error = result.unwrap_err();
        assert!(
            matches!(
                error.kind(),
                ErrorKind::Unsupported | ErrorKind::NotSupplied
            ),
            "{context}: expected no readings, got {error:?}"
        );
    } else {
        let result =
            result.unwrap_or_else(|error| panic!("{context}: expected {want:?}: {error:?}"));
        assert_eq!(result.standard, xcvr.standard(), "{context}: provenance");
        assert_quantity(result.temperature_c, want.0, "temperature_c", context);
        assert_quantity(result.supply_voltage_v, want.1, "supply_voltage_v", context);
    }
    for (concept, expected) in [
        (Concept::TemperatureC, want.0),
        (Concept::SupplyVoltageV, want.1),
    ] {
        match xcvr.get(concept) {
            Ok(named) => {
                assert_eq!((named.concept, named.standard), (concept, xcvr.standard()));
                let Quantity(value) = named.value else {
                    panic!("{context}: expected quantity")
                };
                assert_quantity(Some(value), expected, concept.name(), context);
            }
            Err(error) => assert!(
                expected.is_none()
                    && matches!(
                        error.kind(),
                        ErrorKind::Unsupported | ErrorKind::NotSupplied
                    ),
                "{context}: {} expected {expected:?}, got {error:?}",
                concept.name()
            ),
        }
    }
}

fn assert_quantity(got: Option<f64>, want: Option<f64>, concept: &str, context: &str) {
    assert!(
        match (got, want) {
            (Some(got), Some(want)) => (got - want).abs() < 1e-12,
            _ => got == want,
        },
        "{context}: {concept}: expected {want:?}, got {got:?}"
    );
}

#[test]
fn cmis_laser_temperature_matches_independent_signed_cmis_53_words() {
    use openxcvr::xcvr::{pure::Support, Value::Quantity};
    let fixture = independent::fixtures(Family::Cmis)
        .into_iter()
        .find(|f| f.stem.ends_with("fboss-cmis-5-3-osfp-800g-zr"))
        .unwrap();
    let mut lower = std::fs::read(fixture.part("lower")).unwrap();
    let mut page1 = std::fs::read(fixture.part("page-01h")).unwrap();
    let concept = Concept::LaserTemperatureC;
    let check = |mut xcvr: Xcvr, lower: &[u8], page1: &[u8], want: f64, context: &str| {
        let expected = independent::cmis_53_laser_temperature(lower, page1);
        assert_eq!(
            expected,
            Some(want),
            "{context}: independent CMIS 5.3 reading"
        );
        let readings = xcvr.readings().unwrap();
        assert_quantity(
            readings.laser_temperature_c,
            expected,
            concept.name(),
            context,
        );
        assert!(readings.tec_current_ma.is_none());
        assert_eq!(
            xcvr.get(concept).unwrap().value,
            Quantity(want),
            "{context}"
        );
        assert_eq!(xcvr.supports(concept).unwrap(), Support::Supported);
        let caps = xcvr.capabilities().unwrap();
        assert_eq!(
            caps.iter().find(|c| c.concept == concept).unwrap().support,
            Support::Supported
        );
    };
    assert_eq!(lower[20..22], [0x2d, 0x52]);
    check(
        open_path(&fixture.stem, OpenOptions::default()).unwrap(),
        &lower,
        &page1,
        45.3203125,
        "fboss-cmis-5-3-osfp-800g-zr Aux2 raw 0x2d52",
    );
    page1[31] = (page1[31] & !0x08) | 0x10;
    page1[17] &= !0x04;
    for (raw, want) in [(0xff80_u16, -0.5), (0x8000, -128.0)] {
        lower[22..24].copy_from_slice(&raw.to_be_bytes());
        let handle = open_bytes(
            Bytes::Pages(&[("lower", &lower), ("page-01h", &page1)]),
            OpenOptions::default(),
        )
        .unwrap();
        check(
            handle,
            &lower,
            &page1,
            want,
            &format!("CMIS 5.3 Aux3 raw {raw:#06x}"),
        );
    }
}

#[test]
fn cmis_module_readings_match_exact_edition_fixture_bytes() {
    for fixture in independent::fixtures(Family::Cmis) {
        let lower = std::fs::read(fixture.part("lower")).unwrap();
        let rev = match lower[1] {
            0x05 => {
                // Anomalous, not a declaration of 5.0.
                assert_eq!(
                    open_path(&fixture.stem, OpenOptions::default())
                        .err()
                        .unwrap()
                        .kind(),
                    ErrorKind::UnknownRevision
                );
                continue;
            }
            0x30 => Rev::CMIS_3_0,
            0x40 => Rev::CMIS_4_0,
            0x50 => Rev::CMIS_5_0,
            0x51 => Rev::CMIS_5_1,
            0x52 => Rev::CMIS_5_2,
            0x53 => Rev::CMIS_5_3,
            0x54 => Rev::CMIS_5_4,
            other => panic!(
                "{}: qualify CMIS revision {other:#04x}",
                fixture.stem.display()
            ),
        };
        let upper = independent::read_optional(&fixture.part("page-01h")).unwrap_or_default();
        // First use original captures (in particular the signed 5.1 FR4-Lite
        // sample); then perturb each revision's independent advertisement bits.
        let mut handle = open_path(&fixture.stem, OpenOptions::default()).unwrap();
        assert_eq!(handle.standard().decoded_revision, rev);
        assert_eq!(handle.standard().reported_revision, lower[1]);
        let context = format!("{} CMIS {}", fixture.stem.display(), rev.as_str());
        check_module_readings(
            &mut handle,
            independent::cmis_module_readings(&lower, &upper),
            &context,
        );
        if lower[2] & 0x80 != 0 {
            continue;
        }
        let mut lower = lower;
        let mut upper = upper;
        for (flags, temp, vcc) in [
            (1_u8, -416_i16, 30_000_u16),
            (2, -1, 33_079),
            (3, i16::MIN, 0),
            (3, 0, 32_000),
        ] {
            upper[31] = flags;
            lower[14..16].copy_from_slice(&temp.to_be_bytes());
            lower[16..18].copy_from_slice(&vcc.to_be_bytes());
            let mut handle = open_bytes(
                Bytes::Pages(&[("lower", &lower), ("page-01h", &upper)]),
                OpenOptions::default(),
            )
            .unwrap();
            check_module_readings(
                &mut handle,
                independent::cmis_module_readings(&lower, &upper),
                &format!("{context}: flags={flags}, words={temp}/{vcc}"),
            );
        }
    }
}

#[test]
fn sff8636_module_readings_match_211_and_212_fixture_bytes() {
    for fixture in independent::fixtures(Family::Sff8636) {
        let lower = std::fs::read(fixture.part("lower")).unwrap();
        let rev = match lower[1] {
            0 => continue, // No declared edition.
            0x03..=0x08 => {
                let mut handle = open_path(&fixture.stem, OpenOptions::default()).unwrap();
                assert_eq!(handle.standard().reported_revision, lower[1]);
                assert_eq!(
                    handle.readings().unwrap_err().kind(),
                    ErrorKind::Unsupported
                );
                continue;
            }
            0x09 => Rev::SFF8636_2_11,
            0x0a => Rev::SFF8636_2_12,
            other => panic!(
                "{}: qualify SFF-8636 revision {other:#04x}",
                fixture.stem.display()
            ),
        };
        let mut lower = lower;
        let mut upper = std::fs::read(fixture.part("page-00h")).unwrap();
        lower[22..24].copy_from_slice(&(-608_i16).to_be_bytes());
        lower[26..28].copy_from_slice(&32_567_u16.to_be_bytes());
        for flags in [0, 0x10, 0x20, 0x30] {
            upper[92] = flags;
            let mut handle = open_bytes(
                Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
                OpenOptions::default(),
            )
            .unwrap();
            assert_eq!(handle.standard().reported_revision, lower[1]);
            assert_eq!(handle.standard().decoded_revision, rev);
            check_module_readings(
                &mut handle,
                independent::qsfp_module_readings(&lower, &upper),
                &format!(
                    "{} SFF-8636 {}: byte 220={flags:#04x}",
                    fixture.stem.display(),
                    rev.as_str()
                ),
            );
        }
    }
}

#[test]
fn sfp_transmit_readings_match_exact_edition_literals() {
    use openxcvr::xcvr::{Dbm, Value as Decoded};

    let power = Concept::from_name("tx_power_dbm").expect("declare TX power");
    let bias = Concept::from_name("tx_bias_ma").expect("declare TX bias");
    let mut witnessed = BTreeSet::new();
    for fixture in independent::fixtures(Family::Sff8472) {
        let mut a0 = std::fs::read(fixture.part("a0h")).unwrap();
        if !matches!(a0[94], 0x08..=0x0a) {
            continue;
        }
        witnessed.insert(a0[94]);
        let mut a2 = std::fs::read(fixture.part("a2h")).unwrap();
        // SFF-8472 Rev 12.3, 12.4 and 12.5a, each §§9.2–9.3 and Table 9-6:
        // bias slope 1.5, offset −250 counts (2 µA/LSB);
        // TX power slope 1.25, offset −2500 counts (0.1 µW/LSB).
        a2[76..84].copy_from_slice(&[1, 128, 0xff, 0x06, 1, 64, 0xf6, 0x3c]);
        for (flags, bias_count, power_count, expected_ma, expected_dbm) in [
            (0x60, 750_u16, 10_000_u16, 1.5, Some(0.0)),
            (0x60, 500, 1_000, 1.0, Some(-10.0)),
            (0x60, 0, 0, 0.0, None),
            (0x50, 750, 10_000, 1.75, Some(0.0)),
            (0x50, 500, 2_800, 1.0, Some(-10.0)),
            (0x50, 750, 2_000, 1.75, None), // nonzero raw, calibrated to exactly 0 W
        ] {
            a0[92] = flags;
            a2[100..102].copy_from_slice(&bias_count.to_be_bytes());
            a2[102..104].copy_from_slice(&power_count.to_be_bytes());
            let mut handle = open_bytes(
                Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
                OpenOptions::default(),
            )
            .unwrap();
            assert_eq!(handle.standard().reported_revision, a0[94]);
            assert!(!handle.standard().assumed);
            let context = format!(
                "{} revision={:#04x} flags={flags:#04x} words={bias_count}/{power_count}",
                fixture.stem.display(),
                a0[94]
            );
            for (concept, expected) in [
                (
                    power,
                    Decoded::Dbm(expected_dbm.map_or(Dbm::NoPower, Dbm::Value)),
                ),
                (bias, Decoded::Quantity(expected_ma)),
            ] {
                let named = handle
                    .get(concept)
                    .unwrap_or_else(|e| panic!("{context}: {e:?}"));
                let Decoded::Lanes(lanes) = named.value else {
                    panic!("{context}: {} is not lanes", concept.name());
                };
                assert_eq!(lanes.len(), 1, "{context}");
                assert_eq!(lanes[0].lane, 1, "{context}");
                match (&lanes[0].value, expected) {
                    (Decoded::Dbm(Dbm::Value(got)), Decoded::Dbm(Dbm::Value(expected)))
                    | (Decoded::Quantity(got), Decoded::Quantity(expected)) => assert!(
                        (*got - expected).abs() < 1e-12,
                        "{context}: {} got {got}, expected {expected}",
                        concept.name()
                    ),
                    (got, expected) => assert_eq!(got, &expected, "{context}"),
                }
            }
        }
    }
    assert_eq!(witnessed, BTreeSet::from([0x08, 0x09, 0x0a]));
}

#[test]
fn sfp_receive_power_matches_exact_edition_literals() {
    use openxcvr::xcvr::{Dbm, Value as Decoded};

    let rx = Concept::from_name("rx_power_dbm").expect("declare RX power");
    let mut witnessed = BTreeSet::new();
    for fixture in independent::fixtures(Family::Sff8472) {
        let mut a0 = std::fs::read(fixture.part("a0h")).unwrap();
        if !matches!(a0[94], 0x08..=0x0a) {
            continue;
        }
        witnessed.insert(a0[94]);
        let mut a2 = std::fs::read(fixture.part("a2h")).unwrap();
        // SFF-8472 Rev 12.3, 12.4 and 12.5a §§9.2–9.3 item 5 and Table 9-6:
        // ADC at A2h 104, 0.1 µW/count; degree 0 at 72, degree 1 at 68,
        // degree 4 at 56. The counts below are chosen so the polynomial is
        // not the identity and is not a single term.
        a2[56..76].fill(0);
        a2[72..76].copy_from_slice(&1000.0f32.to_be_bytes());
        a2[68..72].copy_from_slice(&100.0f32.to_be_bytes());
        a2[64..68].copy_from_slice(&10.0f32.to_be_bytes());
        let raw = 3u16;
        let counts = 10.0 * f64::from(raw * raw) + 100.0 * f64::from(raw) + 1000.0;
        let watts = counts / 10_000_000.0;
        let expected = 10.0 * ((watts * 1000.0).log10());
        for (flags, word, expected_dbm) in [
            (0x60, 10_000u16, Some(0.0)),
            (0x60, 0, None),
            (0x50, raw, Some(expected)),
            (0x50, 0, Some(0.0)), // positive degree 0; raw zero is not no_power
        ] {
            a0[92] = flags;
            if flags == 0x50 && word == 0 {
                a2[56..76].fill(0);
                a2[72..76].copy_from_slice(&10_000.0f32.to_be_bytes());
            }
            a2[104..106].copy_from_slice(&word.to_be_bytes());
            let mut handle = open_bytes(
                Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
                OpenOptions::default(),
            )
            .unwrap();
            assert_eq!(handle.standard().reported_revision, a0[94]);
            assert!(!handle.standard().assumed);
            let named = handle.get(rx).unwrap();
            let Decoded::Lanes(lanes) = named.value else {
                panic!("{} is not lanes", rx.name());
            };
            assert_eq!(lanes.len(), 1);
            assert_eq!(lanes[0].lane, 1);
            match (&lanes[0].value, expected_dbm) {
                (Decoded::Dbm(Dbm::Value(got)), Some(expected)) => assert!(
                    (*got - expected).abs() < 1e-9,
                    "{} flags={flags:#04x} raw={word}: got {got}, expected {expected}",
                    fixture.stem.display()
                ),
                (Decoded::Dbm(Dbm::NoPower), None) => {}
                (got, expected) => panic!(
                    "{} flags={flags:#04x} raw={word}: got {got:?}, expected {expected:?}",
                    fixture.stem.display()
                ),
            }
            if flags == 0x50 && word == 0 {
                a2[56..76].fill(0);
                a2[72..76].copy_from_slice(&1000.0f32.to_be_bytes());
                a2[68..72].copy_from_slice(&100.0f32.to_be_bytes());
                a2[64..68].copy_from_slice(&10.0f32.to_be_bytes());
            }
        }
        a0[92] = 0x50;
        a2[56..76].fill(0);
        a2[104..106].copy_from_slice(&4_000u16.to_be_bytes());
        let mut handle = open_bytes(
            Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
            OpenOptions::default(),
        )
        .unwrap();
        let Decoded::Lanes(lanes) = handle.get(rx).unwrap().value else {
            panic!("lanes");
        };
        assert_eq!(lanes[0].value, Decoded::Dbm(Dbm::NoPower));
    }
    assert_eq!(witnessed, BTreeSet::from([0x08, 0x09, 0x0a]));
}

fn assert_qsfp_lanes(
    xcvr: &mut Xcvr,
    concept: Concept,
    typed: Option<&[openxcvr::xcvr::Lane<openxcvr::xcvr::Dbm>]>,
    expected: Option<[Option<f64>; 4]>,
    context: &str,
) {
    use openxcvr::xcvr::{Dbm, Value as Decoded};
    let result = xcvr.get(concept);
    let Some(expected) = expected else {
        assert!(typed.is_none(), "{context}: {}", concept.name());
        assert_eq!(
            result.unwrap_err().kind(),
            ErrorKind::Unsupported,
            "{context}: {}",
            concept.name()
        );
        return;
    };
    let Decoded::Lanes(named) = result.unwrap().value else {
        panic!("{context}: {} missing lane list", concept.name())
    };
    let typed =
        typed.unwrap_or_else(|| panic!("{context}: {} missing typed lanes", concept.name()));
    assert_eq!(named.len(), 4, "{context}");
    assert_eq!(typed.len(), 4, "{context}");
    for (index, ((named, typed), want)) in named.iter().zip(typed).zip(expected).enumerate() {
        assert_eq!(named.lane, (index + 1) as u16, "{context}");
        assert_eq!(
            (named.lane, &named.value),
            (typed.lane, &Decoded::Dbm(typed.value)),
            "{context}"
        );
        let got = match typed.value {
            Dbm::NoPower => None,
            Dbm::Value(dbm) => Some(dbm),
        };
        assert_quantity(
            got,
            want,
            concept.name(),
            &format!("{context}: lane {}", named.lane),
        );
    }
}

#[test]
fn qsfp_tx_power_matches_exact_edition_literals() {
    let samples = [0x27, 0x10, 0, 0, 0x03, 0xe8, 0, 100];
    let mut witnessed = BTreeSet::new();
    for fixture in independent::fixtures(Family::Sff8636) {
        let mut lower = std::fs::read(fixture.part("lower")).unwrap();
        if !matches!(lower[1], 0x09 | 0x0a) {
            continue;
        }
        witnessed.insert(lower[1]);
        let mut upper = std::fs::read(fixture.part("page-00h")).unwrap();
        let recorded_flags = upper[92];
        let recorded_tx: [u8; 8] = lower[50..58].try_into().unwrap();
        let recorded_rx: [u8; 8] = lower[34..42].try_into().unwrap();
        // Recorded bytes, reserved/type bits, and the two opposing masks.
        // Nonzero samples sit in both regions so a clear bit cannot be inferred
        // from a zero word.
        for (flags, tx_words, rx_words) in [
            (recorded_flags, recorded_tx, recorded_rx),
            (0xcb, samples, samples),
            (0xcf, samples, samples),
            (0x04, samples, samples),
            (0x08, samples, samples),
        ] {
            lower[50..58].copy_from_slice(&tx_words);
            lower[34..42].copy_from_slice(&rx_words);
            upper[92] = flags;
            let mut xcvr = open_bytes(
                Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
                OpenOptions::default(),
            )
            .unwrap();
            let context = format!(
                "SFF-8636 revision {:#04x}, advertisement {flags:#04x}",
                lower[1]
            );
            let expected_tx = independent::qsfp_tx_dbm(&lower, &upper);
            let expected_rx = independent::qsfp_rx_dbm(&lower, &upper);
            if expected_tx.is_none() && expected_rx.is_none() {
                assert_qsfp_lanes(&mut xcvr, Concept::TxPowerDbm, None, None, &context);
                assert_qsfp_lanes(&mut xcvr, Concept::RxPowerDbm, None, None, &context);
                continue;
            }
            let typed = xcvr.readings().unwrap();
            assert!(typed.tx_bias_ma.is_none(), "{context}");
            assert_qsfp_lanes(
                &mut xcvr,
                Concept::TxPowerDbm,
                typed.tx_power_dbm.as_deref(),
                expected_tx,
                &context,
            );
            assert_qsfp_lanes(
                &mut xcvr,
                Concept::RxPowerDbm,
                typed.rx_power_dbm.as_deref(),
                expected_rx,
                &context,
            );
        }
    }
    assert_eq!(witnessed, BTreeSet::from([0x09, 0x0a]));
}

#[test]
fn cmis_tx_power_matches_independent_edition_literals() {
    use openxcvr::xcvr::{Dbm, Value as ReadingValue};
    let lower =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.lower.bin");
    let page0 =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-00h.bin");
    let page1 =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-01h.bin");
    let page11 =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-11h.bin");
    assert_eq!(lower[..3], [0x19, 0x53, 0x4a]);
    assert_eq!(page0[210 - 128], 0xfe); // CMIS 5.3 Table 8-35: only lane 1 implemented.
    assert_eq!(page1[142 - 128] & 3, 0);
    assert_eq!(page1[160 - 128] & 2, 2);
    assert_eq!(page11[154 - 128..156 - 128], [0x31, 0x52]);
    let mut xcvr = open_bytes(
        Bytes::Pages(&[
            ("lower", lower),
            ("page-00h", page0),
            ("page-01h", page1),
            ("page-11h", page11),
        ]),
        OpenOptions::default(),
    )
    .unwrap();
    let named = xcvr.get(Concept::TxPowerDbm).unwrap();
    let ReadingValue::Lanes(lanes) = named.value else {
        panic!("not a TX lane list")
    };
    assert_eq!(lanes.len(), 1);
    assert_eq!(lanes[0].lane, 1);
    let ReadingValue::Dbm(Dbm::Value(power)) = lanes[0].value else {
        panic!("not a TX measurement")
    };
    // CMIS 5.3 Table 8-89: 12626 × 0.1 µW = 1.2626 mW.
    assert!((power - 1.012658).abs() < 1e-5, "lane 1 power {power} dBm");
    let mut step = xcvr.begin_get(Concept::TxPowerDbm);
    let mut trace = Vec::new();
    while let Some(r) = step.next_read().unwrap() {
        assert_eq!((r.slave_addr, r.bank), (0x50, 0));
        let offset = usize::from(r.offset);
        let (data, at) = match r.page {
            0 if offset < 128 => (lower, offset),
            0 => (page0, offset - 128),
            1 => (page1, offset - 128),
            0x11 => (page11, offset - 128),
            _ => panic!("unexpected read {r:?}"),
        };
        trace.push((r.page, r.offset, r.len));
        step.supply(&data[at..at + r.len]).unwrap();
    }
    assert_eq!(
        trace,
        [
            (0, 1, 1),
            (0, 2, 1),
            (1, 160, 1),
            (1, 142, 1),
            (0, 0, 1),
            (0, 210, 1),
            (0x11, 154, 2)
        ]
    );
    let result = step.finish_json().unwrap().unwrap();
    eprintln!("Unmodified FBOSS CMIS 5.3: {trace:?} => {result}");
    let json: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(json["value"].as_array().unwrap().len(), 1);
    assert_eq!(json["value"][0]["lane"], 1);
    assert!((json["value"][0]["value"]["dbm"].as_f64().unwrap() - 1.012658).abs() < 1e-5);
    let area = xcvr.readings().unwrap();
    let typed = area.tx_power_dbm.unwrap();
    assert_eq!(typed.len(), 1);
    assert_eq!(typed[0].lane, 1);
    assert_eq!(typed[0].value, Dbm::Value(power));
}

#[test]
fn cmis_tx_power_preserves_nonadjacent_physical_ids_and_scale() {
    use openxcvr::xcvr::{Dbm, Value as ReadingValue};
    let lower =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-0-osfp-2x400g-fr4.lower.bin");
    assert_eq!(lower[1], 0x50);
    let mut page0 = [0; 128];
    let mut page1 = [0; 128];
    let mut page11 = [0; 128];
    // CMIS 5.0 Tables 8-31 and 8-79. Clear bits 1 and 6 describe
    // lanes 2 and 7, whose 1000 and 100 count words are -10 and -20 dBm.
    page0[82] = 0xbd;
    page1[32] = 0x02;
    page11[26..40].copy_from_slice(&[0x27, 0x10, 0x03, 0xe8, 0, 0, 0, 0, 0, 0, 0x55, 0x55, 0, 100]);
    let mut xcvr = open_bytes(
        Bytes::Pages(&[
            ("lower", lower),
            ("page-00h", &page0),
            ("page-01h", &page1),
            ("page-11h", &page11),
        ]),
        OpenOptions::default(),
    )
    .unwrap();
    let ReadingValue::Lanes(named) = xcvr.get(Concept::TxPowerDbm).unwrap().value else {
        panic!("not a TX lane list")
    };
    let area = xcvr.readings().unwrap().tx_power_dbm.unwrap();
    assert_eq!(named.len(), 2);
    assert_eq!(area.len(), 2);
    for (i, (lane, dbm)) in [(2, -10.0), (7, -20.0)].into_iter().enumerate() {
        assert_eq!((named[i].lane, area[i].lane), (lane, lane));
        for value in [&named[i].value, &ReadingValue::Dbm(area[i].value)] {
            let ReadingValue::Dbm(Dbm::Value(got)) = value else {
                panic!("not a TX measurement")
            };
            assert!((got - dbm).abs() < 1e-9, "lane {lane} power {got} dBm");
        }
    }
}

#[test]
fn cmis_tx_bias_matches_independent_53_capture() {
    use openxcvr::xcvr::Value as ReadingValue;
    let lower =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.lower.bin");
    let page0 =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-00h.bin");
    let page1 =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-01h.bin");
    let page11 =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-11h.bin");
    assert_eq!(lower[..3], [0x19, 0x53, 0x4a]);
    assert_eq!(page0[210 - 128], 0xfe);
    assert_eq!(page1[142 - 128] & 3, 0);
    assert_eq!(page1[160 - 128], 0x17);
    assert_eq!(page11[170 - 128..172 - 128], [0x70, 0x99]);
    let mut xcvr = open_bytes(
        Bytes::Pages(&[
            ("lower", lower),
            ("page-00h", page0),
            ("page-01h", page1),
            ("page-11h", page11),
        ]),
        OpenOptions::default(),
    )
    .unwrap();
    let ReadingValue::Lanes(named) = xcvr.get(Concept::TxBiasMa).unwrap().value else {
        panic!("not a bias lane list")
    };
    let area = xcvr.readings().unwrap().tx_bias_ma.unwrap();
    assert_eq!((named.len(), area.len()), (1, 1));
    assert_eq!((named[0].lane, area[0].lane), (1, 1));
    let ReadingValue::Quantity(named_ma) = named[0].value else {
        panic!("not a bias quantity")
    };
    // CMIS 5.3 Tables 8-52 and 8-89: 28825 × 4 × 2 µA = 230.6 mA.
    for (surface, ma) in [("named", named_ma), ("typed area", area[0].value)] {
        assert!(
            (ma - 230.6).abs() < 1e-9,
            "{surface}: lane 1 bias {ma} mA, expected 230.6"
        );
    }
}

#[test]
fn cmis_rx_power_matches_independent_53_capture() {
    use openxcvr::xcvr::{Dbm, Value as ReadingValue};
    let lower =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.lower.bin");
    let page0 =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-00h.bin");
    let page1 =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-01h.bin");
    let page11 =
        include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-11h.bin");
    assert_eq!(lower[..2], [0x19, 0x53]);
    assert_eq!(page0[210 - 128], 0xfe);
    assert_eq!(page1[151 - 128], 0x18);
    assert_eq!(page1[160 - 128], 0x17);
    assert_eq!(page11[186 - 128..188 - 128], [0x33, 0x6f]);
    // CMIS 5.3 Tables 8-49/52/89: average RX; 13167 × 0.1 µW = 1.3167 mW.
    let expected = 10.0 * 1.3167_f64.log10();
    let mut xcvr = open_bytes(
        Bytes::Pages(&[
            ("lower", lower),
            ("page-00h", page0),
            ("page-01h", page1),
            ("page-11h", page11),
        ]),
        OpenOptions::default(),
    )
    .unwrap();
    let ReadingValue::Lanes(named) = xcvr.get(Concept::RxPowerDbm).unwrap().value else {
        panic!("not an RX lane list");
    };
    let area = xcvr.readings().unwrap().rx_power_dbm.unwrap();
    assert_eq!((named.len(), area.len()), (1, 1));
    assert_eq!((named[0].lane, area[0].lane), (1, 1));
    let ReadingValue::Dbm(Dbm::Value(named_dbm)) = named[0].value else {
        panic!("not an RX measurement");
    };
    let Dbm::Value(area_dbm) = area[0].value else {
        panic!("not a typed RX measurement");
    };
    for (surface, dbm) in [("named", named_dbm), ("typed area", area_dbm)] {
        assert!(
            (dbm - expected).abs() < 1e-12,
            "{surface}: lane 1 RX {dbm} dBm, expected {expected}"
        );
    }
    eprintln!("Unmodified CMIS 5.3 FBOSS: lane 1 RX {named_dbm} dBm (expected {expected})");
}

fn compare_health_node(got: &Value, want: &Value, path: &str) {
    if let (Some(g), Some(w)) = (got.as_f64(), want.as_f64()) {
        assert!((g - w).abs() < 1e-10, "{path}: expected {w}, actual {g}");
    } else if let (Some(g), Some(w)) = (got.as_object(), want.as_object()) {
        assert_eq!(g.len(), w.len(), "{path}: member count");
        for (member, value) in w {
            compare_health_node(&got[member], value, &format!("{path}.{member}"));
        }
    } else if let (Some(g), Some(w)) = (got.as_array(), want.as_array()) {
        assert_eq!(g.len(), w.len(), "{path}: lane count");
        for (got, want) in g.iter().zip(w) {
            compare_health_node(got, want, path);
        }
    } else {
        assert_eq!(got, want, "{path}");
    }
}

fn check_health(
    mut handle: Xcvr,
    witnesses: Vec<independent::HealthWitness>,
    context: &str,
    coverage: &mut BTreeSet<(Family, Concept)>,
) {
    use openxcvr::xcvr::{json as wire, pure::Support};
    let health = handle
        .health()
        .unwrap_or_else(|e| panic!("{context}: {e:?}"));
    assert_eq!(health.standard, handle.standard(), "{context}");
    let typed: Value =
        serde_json::from_str(&wire::area(Area::Health, health.standard, &health.values()).unwrap())
            .unwrap();
    assert_eq!(
        typed["values"].as_object().unwrap().len(),
        witnesses.len(),
        "{context}: only independently admitted health records"
    );
    for witness in witnesses {
        let concept = Concept::from_name(witness.name).expect("health record is declared");
        let path = format!("{context}: health.{}", witness.name);
        let expected = if witness.samples[0].0.is_some() {
            Value::Array(
                witness
                    .samples
                    .iter()
                    .map(|&(lane, sample)| json!({"lane": lane, "value": witness.expected(sample)}))
                    .collect(),
            )
        } else {
            witness.expected(witness.samples[0].1)
        };
        compare_health_node(&typed["values"][witness.name], &expected, &path);
        let named = handle.get(concept).unwrap();
        let named: Value =
            serde_json::from_str(&wire::concept(concept, named.standard, &named.value).unwrap())
                .unwrap();
        compare_health_node(&named["value"], &expected, &path);
        for &member in concept.members() {
            let key = member.name().split_once('.').unwrap().1;
            let want = if let Some(lanes) = expected.as_array() {
                Value::Array(
                    lanes
                        .iter()
                        .filter_map(|row| {
                            row["value"]
                                .get(key)
                                .map(|v| json!({"lane": row["lane"], "value": v}))
                        })
                        .collect(),
                )
            } else {
                expected[key].clone()
            };
            let path = format!("{context}: health.{} by get", member.name());
            assert_eq!(
                handle.supports(member).unwrap(),
                Support::Supported,
                "{path}"
            );
            if want.is_null() || want.as_array().is_some_and(Vec::is_empty) {
                assert_eq!(
                    handle.get(member).unwrap_err().kind(),
                    ErrorKind::Unsupported,
                    "{path}"
                );
            } else {
                let named = handle.get(member).unwrap();
                let actual: Value = serde_json::from_str(
                    &wire::concept(member, named.standard, &named.value).unwrap(),
                )
                .unwrap();
                compare_health_node(&actual["value"], &want, &path);
                coverage.insert((handle.standard().family, member));
            }
        }
    }
}

#[test]
fn health_thresholds_and_verdicts_match_independent_wire_tables() {
    let mut coverage = BTreeSet::new();
    let put = |buf: &mut [u8], at, words: [u16; 4]| {
        for (dst, word) in buf[at..at + 8].chunks_exact_mut(2).zip(words) {
            dst.copy_from_slice(&word.to_be_bytes());
        }
    };
    let thresholds = [5000, 100, 4000, 500];
    let temperature = [2560, (-2560i16) as u16, 1280, (-1280i16) as u16];
    fn cmp(pages: &[(&str, &[u8])]) -> Xcvr {
        open_bytes(Bytes::Pages(pages), OpenOptions::default()).unwrap()
    }
    // Real CMIS capture plus independent edits that expose every table row,
    // both alternative selectors, x4 bias scaling and nonconsecutive lanes.
    let cmis = independent::fixtures(Family::Cmis)
        .into_iter()
        .find(|f| f.stem.ends_with("fboss-cmis-5-3-osfp-800g-zr"))
        .unwrap();
    let mut lower = std::fs::read(cmis.part("lower")).unwrap();
    let mut p0 = std::fs::read(cmis.part("page-00h")).unwrap();
    let mut p1 = std::fs::read(cmis.part("page-01h")).unwrap();
    let mut p2 = std::fs::read(cmis.part("page-02h")).unwrap();
    let mut p11 = std::fs::read(cmis.part("page-11h")).unwrap();
    check_health(
        cmp(&[
            ("lower", &lower),
            ("page-00h", &p0),
            ("page-01h", &p1),
            ("page-02h", &p2),
            ("page-11h", &p11),
        ]),
        independent::cmis_53_health(&lower, &p0, &p1, &p2, &p11),
        "CMIS 5.3 capture, Tables 8-62/63",
        &mut coverage,
    );
    p0[82] = 0xbd;
    p1[17] = 0;
    p1[23] |= 0x10;
    p1[32] = 0x17;
    for (base, words) in [
        (0, temperature),
        (8, thresholds),
        (24, temperature),
        (32, [5120, (-3840i16) as u16, 3840, (-1280i16) as u16]),
        (48, thresholds),
        (56, thresholds),
        (64, thresholds),
    ] {
        put(&mut p2, base, words);
    }
    for aux in [0x08, 0x10] {
        p1[31] = 3 | aux;
        for (at, word) in [(14u8, 1280u16), (16, 500), (20, 0), (22, 3840)] {
            lower[usize::from(at)..usize::from(at) + 2].copy_from_slice(&word.to_be_bytes());
        }
        for (at, words) in [
            (26, [0, 5000, 0, 0]),
            (42, [0, 4000, 0, 0]),
            (58, [0, 100, 0, 0]),
        ] {
            put(&mut p11, at, words);
        }
        for at in [38, 54, 70] {
            p11[at..at + 2].copy_from_slice(&2000u16.to_be_bytes());
        }
        check_health(
            cmp(&[
                ("lower", &lower),
                ("page-00h", &p0),
                ("page-01h", &p1),
                ("page-02h", &p2),
                ("page-11h", &p11),
            ]),
            independent::cmis_53_health(&lower, &p0, &p1, &p2, &p11),
            &format!("CMIS 5.3 Tables 8-62/63 Aux bit {aux:#04x}"),
            &mut coverage,
        );
    }
    for edition in ["2-11", "2-12"] {
        let fixture = independent::fixtures(Family::Sff8636)
            .into_iter()
            .find(|f| f.stem.ends_with(format!("synthetic-sff8636-rev{edition}")))
            .unwrap();
        let mut lower = std::fs::read(fixture.part("lower")).unwrap();
        let mut upper = std::fs::read(fixture.part("page-00h")).unwrap();
        let mut page3 = std::fs::read(fixture.part("page-03h")).unwrap();
        lower[2] &= !4;
        upper[92] |= 0x3c;
        for (base, words) in [
            (0, temperature),
            (16, thresholds),
            (48, [5000, 0, 4000, 500]),
            (64, thresholds),
        ] {
            put(&mut page3, base, words);
        }
        lower[22..24].copy_from_slice(&(-2560_i16).to_be_bytes());
        lower[26..28].copy_from_slice(&2000_u16.to_be_bytes());
        put(&mut lower, 34, [0, 4000, 500, 2000]);
        put(&mut lower, 50, [5000, 100, 500, 4000]);
        check_health(
            cmp(&[
                ("lower", &lower),
                ("page-00h", &upper),
                ("page-03h", &page3),
            ]),
            independent::qsfp_health(&lower, &upper, &page3),
            &format!("SFF-8636 {edition} Table 6-28"),
            &mut coverage,
        );
    }
    for edition in ["12-3", "12-4", "12-5"] {
        let fixture = independent::fixtures(Family::Sff8472)
            .into_iter()
            .find(|f| f.stem.ends_with(format!("synthetic-sff8472-rev{edition}")))
            .unwrap();
        let mut a0 = std::fs::read(fixture.part("a0h")).unwrap();
        let mut a2 = std::fs::read(fixture.part("a2h")).unwrap();
        for (base, words) in [
            (0, temperature),
            (8, thresholds),
            (16, thresholds),
            (24, [5000, 0, 4000, 500]),
            (32, [10, 0, 7, 3]),
        ] {
            put(&mut a2, base, words);
        }
        put(&mut a2, 96, [1280, 4000, 100, 0]);
        a2[104..106].copy_from_slice(&3u16.to_be_bytes());
        for (i, coeff) in [2.0_f32, 3.0, 5.0, 7.0, 110.0].into_iter().enumerate() {
            a2[56 + i * 4..60 + i * 4].copy_from_slice(&coeff.to_be_bytes());
        }
        for (i, (slope, offset)) in [(384_u16, -24_i16), (320, 120), (512, -900), (128, 123)]
            .into_iter()
            .enumerate()
        {
            let start = 76 + i * 4;
            a2[start..start + 2].copy_from_slice(&slope.to_be_bytes());
            a2[start + 2..start + 4].copy_from_slice(&offset.to_be_bytes());
        }
        for flags in [0x60, 0x50] {
            a0[92] = flags;
            check_health(
                cmp(&[("a0h", &a0), ("a2h", &a2)]),
                independent::sfp_health(&a0, &a2),
                &format!("SFF-8472 {edition} Table 9-5 and §9.4 calibration flags {flags:#04x}"),
                &mut coverage,
            );
        }
    }
    for family in [Family::Cmis, Family::Sff8636, Family::Sff8472] {
        for rev in Rev::known_for(family) {
            for binding in openxcvr::generated::unified::bindings(family, *rev).unwrap() {
                if binding.concept.area() == Area::Health {
                    assert!(
                        coverage.contains(&(family, binding.concept)),
                        "no independent witness for {family:?} {}",
                        binding.concept.name()
                    );
                }
            }
        }
    }
}

fn status_facts(
    area: Area,
    standard: Standard,
    values: &[(Concept, openxcvr::xcvr::Value)],
) -> Facts {
    let wire = openxcvr::xcvr::json::area(area, standard, values).unwrap();
    serde_json::from_str::<Value>(&wire).unwrap()["values"]
        .as_object()
        .unwrap()
        .clone()
}

fn check_status_values(actual: &Facts, expected: &Facts, context: &str) {
    for (concept, expected) in expected {
        assert_eq!(actual.get(concept), Some(expected), "{context}: {concept}");
    }
    assert_eq!(actual.len(), expected.len(), "{context}: extra concepts");
}

#[test]
fn status_and_latched_flags_match_primary_byte_formulas() {
    for edition in [0x30, 0x40, 0x50, 0x51, 0x52, 0x53, 0x54] {
        let mut lower = [0; 128];
        lower[..2].copy_from_slice(&[0x18, edition]);
        let mut ads = [0; 128];
        ads[155 - 128] = 2;
        ads[159 - 128] = 0x3f;
        ads[160 - 128] = 7;
        let mut controls = [0; 128];
        let mut lanes = [0; 256];
        let context =
            format!("CMIS {edition:02x} Tables 18–19/65–66, 8-2/3 and 8-57/58, 8-6/7 and 8-83/84");
        // This walks every status code, including reserved module codes, and
        // tests both values of each disable and low-power control in every lane.
        for code in 0..8 {
            lower[3] = (code << 1) | 1;
            lower[26] = if code % 2 == 0 { 0x40 } else { 0x50 };
            controls[2] = if code % 2 == 0 { 0xa6 } else { 0x59 };
            lanes[128..132].copy_from_slice(if edition == 0x30 {
                &[0x21, 0x43, 0x04, 0x81]
            } else {
                &[0x21, 0x43, 0x65, 0x87]
            });
            let mut h = open_bytes(
                Bytes::Pages(&[
                    ("lower", &lower),
                    ("page-01h", &ads),
                    ("page-10h", &controls),
                    ("page-11h", &lanes[128..]),
                ]),
                OpenOptions::default(),
            )
            .unwrap();
            let result = h.status().unwrap_or_else(|e| panic!("{context}: {e:?}"));
            let expected = json!({
                "module_state": independent::cmis_module_state(edition, lower[3]),
                "low_power": independent::bit(lower[26], 4),
                "tx_disabled": independent::lane_bits(controls[2], 0, 8),
                "data_path_state": independent::cmis_data_path_state(&lanes),
            });
            assert_eq!(result.standard, h.standard());
            check_status_values(
                &status_facts(Area::Status, result.standard, &result.values()),
                expected.as_object().unwrap(),
                &context,
            );
        }
        // The same latched status flags are intentionally not visible via the
        // passive area/get, even though this fixture already supplies the bytes.
        ads[157 - 128] = 7;
        ads[158 - 128] = 6;
        for mask in [0x96, 0x69] {
            lower[9..12].copy_from_slice(&[mask, mask.rotate_left(1), mask.rotate_left(3)]);
            for (i, byte) in lanes[135..153].iter_mut().enumerate() {
                *byte = mask.rotate_left(i as u32 % 8);
            }
            let mut h = open_bytes(
                Bytes::Pages(&[
                    ("lower", &lower),
                    ("page-01h", &ads),
                    ("page-11h", &lanes[128..]),
                ]),
                OpenOptions::default(),
            )
            .unwrap();
            let expected = independent::cmis_flags(&lower, &lanes);
            let result = h.latched_flags().unwrap();
            assert_eq!(result.standard, h.standard());
            check_status_values(
                &status_facts(Area::LatchedFlags, result.standard, &result.values()),
                &expected,
                &context,
            );
            for c in [
                Concept::RxLos,
                Concept::TxLos,
                Concept::TxFault,
                Concept::RxCdrLol,
                Concept::TxCdrLol,
            ] {
                assert_eq!(
                    h.get(c).unwrap_err().kind(),
                    ErrorKind::StateChangingRead,
                    "{context}: {}",
                    c.name()
                );
            }
            // Mixed module: status() returns only the passive status fields
            // and omits all five clear-on-read lane flags.
            let passive_status = h.status().unwrap_or_else(|e| panic!("{context}: {e:?}"));
            let expected_passive = json!({
                "module_state": independent::cmis_module_state(edition, lower[3]),
                "low_power": independent::bit(lower[26], 4),
                "data_path_state": independent::cmis_data_path_state(&lanes),
            });
            check_status_values(
                &status_facts(
                    Area::Status,
                    passive_status.standard,
                    &passive_status.values(),
                ),
                expected_passive.as_object().unwrap(),
                &context,
            );
        }
    }
    for edition in [9, 10] {
        let mut lower = [0; 128];
        lower[..3].copy_from_slice(&[0x11, edition, 2]);
        let mut ads = [0; 128];
        ads[194 - 128] = 0x30;
        ads[195 - 128] = 0x1a;
        ads[220 - 128] = 0x34;
        for mask in [0x96u8, 0x69] {
            for (i, byte) in lower[3..15].iter_mut().enumerate() {
                *byte = mask.rotate_left(i as u32 % 8);
            }
            lower[86] = mask;
            lower[93] = if mask & 1 == 0 { 3 } else { 1 };
            let mut h = open_bytes(
                Bytes::Pages(&[("lower", &lower), ("page-00h", &ads)]),
                OpenOptions::default(),
            )
            .unwrap();
            let result = h.latched_flags().unwrap();
            check_status_values(
                &status_facts(Area::LatchedFlags, result.standard, &result.values()),
                &independent::qsfp_flags(&lower),
                "SFF-8636 Tables 6-5 to 6-7",
            );
            let expected_low_power = json!(independent::bit(lower[93], 1));
            let expected_tx_disabled = independent::lane_bits(lower[86], 0, 4);
            for (c, value) in [
                (Concept::LowPower, expected_low_power.clone()),
                (Concept::TxDisabled, expected_tx_disabled.clone()),
            ] {
                let named = h.get(c).unwrap();
                let actual: Value = serde_json::from_str(
                    &openxcvr::xcvr::json::concept(c, named.standard, &named.value).unwrap(),
                )
                .unwrap();
                assert_eq!(actual["value"], value, "SFF-8636 Table 6-10: {}", c.name());
            }
            for c in [
                Concept::RxLos,
                Concept::TxLos,
                Concept::TxFault,
                Concept::RxCdrLol,
                Concept::TxCdrLol,
            ] {
                assert_eq!(
                    h.get(c).unwrap_err().kind(),
                    ErrorKind::StateChangingRead,
                    "SFF-8636 {}",
                    c.name()
                );
            }
            let passive_status = h.status().unwrap();
            let expected_passive = json!({
                "low_power": expected_low_power,
                "tx_disabled": expected_tx_disabled,
            });
            check_status_values(
                &status_facts(
                    Area::Status,
                    passive_status.standard,
                    &passive_status.values(),
                ),
                expected_passive.as_object().unwrap(),
                "SFF-8636 Table 6-10 passive status",
            );
        }
    }
    for edition in [8, 9, 10] {
        let mut a0 = [0; 256];
        a0[0] = 3;
        a0[93] = 0x70;
        a0[94] = edition;
        let mut a2 = [0; 256];
        for byte in [0x83, 0x7c] {
            a2[110] = byte;
            let mut h = open_bytes(
                Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
                OpenOptions::default(),
            )
            .unwrap();
            let result = h.status().unwrap();
            let expected = json!({"rx_los": independent::lane_bits(byte, 1, 1),
                "tx_fault": independent::lane_bits(byte, 2, 1), "tx_disabled": independent::lane_bits(byte, 7, 1)});
            check_status_values(
                &status_facts(Area::Status, result.standard, &result.values()),
                expected.as_object().unwrap(),
                "SFF-8472 A2h status/control table",
            );
            assert_eq!(
                h.latched_flags().unwrap_err().kind(),
                ErrorKind::Unsupported
            );
        }
    }
}

#[test]
fn captured_status_and_latched_flags_match_wire_bytes_and_advertisements() {
    for family in [Family::Cmis, Family::Sff8636, Family::Sff8472] {
        for fixture in independent::fixtures(family) {
            let assumed = family != Family::Cmis && fixture.revision_byte() == 0;
            let options = OpenOptions::default().with_assume_nearest_revision(assumed);
            let mut h = match open_path(&fixture.stem, options) {
                Ok(h) => h,
                Err(error) => {
                    assert_eq!(
                        error.kind(),
                        ErrorKind::UnknownRevision,
                        "{}",
                        fixture.stem.display()
                    );
                    continue;
                }
            };
            let context = fixture.stem.display().to_string();
            let (status, latched, cor, invalid_dp) =
                independent::captured_status(&fixture, &h.standard().decoded_revision.as_str());
            for (name, expected) in &status {
                let concept = Concept::ALL
                    .iter()
                    .copied()
                    .find(|c| c.name() == name)
                    .unwrap();
                let named = h
                    .get(concept)
                    .unwrap_or_else(|e| panic!("{context} {name}: {e:?}"));
                let json: Value = serde_json::from_str(
                    &openxcvr::xcvr::json::concept(concept, named.standard, &named.value).unwrap(),
                )
                .unwrap();
                assert_eq!(json["value"], *expected, "{context} {name}");
            }
            if invalid_dp {
                assert_eq!(
                    h.status().unwrap_err().kind(),
                    ErrorKind::InvalidData,
                    "{context}"
                );
            } else if !status.is_empty() {
                let result = h.status().unwrap_or_else(|e| panic!("{context}: {e:?}"));
                check_status_values(
                    &status_facts(Area::Status, result.standard, &result.values()),
                    &status,
                    &context,
                );
            } else if cor {
                assert_eq!(
                    h.status().unwrap_err().kind(),
                    ErrorKind::StateChangingRead,
                    "{context}"
                );
            } else {
                assert!(
                    matches!(
                        h.status().unwrap_err().kind(),
                        ErrorKind::Unsupported | ErrorKind::NotSupplied
                    ),
                    "{context}"
                );
            }
            if !latched.is_empty() {
                let result = h
                    .latched_flags()
                    .unwrap_or_else(|e| panic!("{context}: {e:?}"));
                check_status_values(
                    &status_facts(Area::LatchedFlags, result.standard, &result.values()),
                    &latched,
                    &context,
                );
            } else {
                assert!(
                    matches!(
                        h.latched_flags().unwrap_err().kind(),
                        ErrorKind::Unsupported | ErrorKind::NotSupplied
                    ),
                    "{context}"
                );
            }
        }
    }
}

fn area_facts(
    area: Area,
    standard: Standard,
    values: &[(Concept, openxcvr::xcvr::Value)],
) -> Value {
    let encoded = openxcvr::xcvr::json::area(area, standard, values).unwrap();
    serde_json::from_str::<Value>(&encoded).unwrap()["values"].clone()
}

// Exact field sets (no unsupported value can pass), with a tolerance only
// for independently computed floating-point wire quantities.
fn compare_area(actual: &Value, expected: &Value, at: &str) {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => {
            assert_eq!(
                actual.keys().collect::<Vec<_>>(),
                expected.keys().collect::<Vec<_>>(),
                "{at}: keys differ"
            );
            for (key, value) in expected {
                compare_area(&actual[key], value, &format!("{at}.{key}"));
            }
        }
        (Value::Array(actual), Value::Array(expected)) => {
            assert_eq!(actual.len(), expected.len(), "{at}: list lengths differ");
            for (i, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                compare_area(actual, expected, &format!("{at}[{i}]"));
            }
        }
        (Value::Number(a), Value::Number(b)) if a.is_f64() || b.is_f64() => {
            let (actual, expected) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            assert!(
                (actual - expected).abs() <= expected.abs() * 1e-6,
                "{at}: expected {expected}, actual {actual}"
            );
        }
        _ => assert_eq!(actual, expected, "{at}"),
    }
}

fn assert_concept_witnesses(concepts: impl IntoIterator<Item = Concept>, witnesses: &[&Value]) {
    for concept in concepts {
        let found = witnesses
            .iter()
            .any(|root| match concept.name().split_once('.') {
                Some((name, member)) => root[name].as_array().map_or_else(
                    || root[name].get(member).is_some(),
                    |records| records.iter().any(|record| record.get(member).is_some()),
                ),
                None => root.get(concept.name()).is_some(),
            });
        assert!(
            found,
            "{}: no independent witness for {}",
            concept.area().name(),
            concept.name()
        );
    }
}

#[test]
fn vdm_matches_cmis_54_fixture_construction() {
    let fixture = fixtures_for_vdm();
    let expected = json!({ "vdm_observables": independent::vdm_observables(&fixture, &read_record(&fixture.golden).unwrap()) });
    // Page 14h diagnostics share the area but have their own acquisition
    // witnesses in unified_diagnostics, not in the passive VDM result.
    let vdm_concepts = Area::Monitoring
        .concepts()
        .iter()
        .copied()
        .filter(|c| *c == Concept::VdmObservables || c.name().starts_with("vdm_observables."));
    assert_concept_witnesses(vdm_concepts, &[&expected]);
    let mut h = open_path(&fixture.stem, OpenOptions::default()).unwrap();
    let result = h.vdm().expect("CMIS 5.4 fixture supplies VDM");
    assert_eq!(result.standard, h.standard());
    let actual = area_facts(Area::Monitoring, result.standard, &result.values());
    compare_area(&actual, &expected, "CMIS 5.4 fixture VDM");
}

fn fixtures_for_vdm() -> Fixture {
    independent::fixtures(Family::Cmis)
        .into_iter()
        .find(|fixture| fixture.stem.ends_with("synthetic-cmis-5-4-qsfp-dd-vdm"))
        .expect("synthetic CMIS 5.4 VDM fixture")
}

#[test]
fn firmware_matches_cmis_registers_and_completed_reply_construction() {
    use openxcvr_cmis::{
        adapter::cdb::{CmisCdbFirmwareManagementFeaturesResponse, CmisCdbGetFirmwareInfoResponse},
        managed_cdb::{CdbEvidence, CdbOutcome},
    };
    // Register witness includes every bank and both flags and counters that
    // are independently supplied by Page 0Dh. No Page 9Fh is supplied.
    let mut lower = [0u8; 128];
    lower[..3].copy_from_slice(&[0x18, 0x54, 0]);
    lower[39..41].copy_from_slice(&[7, 8]);
    let mut advertising = [0u8; 128];
    advertising[..2].copy_from_slice(&[6, 5]);
    advertising[45] = 0x40;
    let mut management = [0u8; 128];
    for (at, literal) in [
        (20, [1, 2, 0x12, 0x34]),
        (56, [3, 4, 0x23, 0x45]),
        (92, [5, 6, 0x34, 0x56]),
    ] {
        management[at..at + 4].copy_from_slice(&literal);
    }
    let mut register_witness = None;
    for banks in [0x8f, 0x81, 0x01, 0x03, 0x04, 0x0c, 0] {
        management[0] = banks;
        let expected = independent::firmware_registers(&lower, &advertising, Some(&management));
        let mut h = open_bytes(
            Bytes::Pages(&[
                ("lower", &lower),
                ("page-01h", &advertising),
                ("page-0dh", &management),
            ]),
            OpenOptions::default(),
        )
        .unwrap();
        let result = h
            .firmware()
            .expect("advertised firmware registers supplied");
        assert_eq!(result.standard, h.standard());
        let actual = area_facts(Area::Firmware, result.standard, &result.values());
        compare_area(&actual, &expected, "CMIS 5.4 passive firmware registers");
        if banks == 0x8f {
            register_witness = Some(expected);
        }
    }

    // 5.3 §9.7.1 Table 9-19: literal major, minor and big-endian build.
    let image = |version: [u8; 4]| {
        let mut bytes = vec![0; 36];
        bytes[..4].copy_from_slice(&version);
        bytes
    };
    let images = CdbOutcome::Completed {
        reply: CmisCdbGetFirmwareInfoResponse {
            firmware_status: vec![0x21],
            image_information: vec![0x07],
            image_a_firmware: image([5, 6, 0x13, 0x57]),
            image_b_firmware: image([7, 8, 0x24, 0x68]),
            factory_boot_firmware: image([9, 10, 0x34, 0x56]),
        },
        evidence: CdbEvidence::default(),
    };
    let standard = Standard {
        family: Family::Cmis,
        reported_revision: 0x53,
        decoded_revision: Rev::CMIS_5_3,
        assumed: false,
    };
    for (capabilities, flags, durations) in [
        (0x80, [true, false, false, false], [258, 3, 4, 5, 6]),
        (0x04, [false, true, false, false], [258, 3, 4, 5, 6]),
        (0x08, [false, false, false, false], [2580, 30, 40, 50, 60]),
        (0x02, [false, false, true, false], [258, 3, 4, 5, 6]),
        (0x01, [false, false, false, true], [258, 3, 4, 5, 6]),
    ] {
        let [readback, skipping, copy, abort] = flags;
        // 5.3 §9.4.2 Table 9-9: capabilities, mechanisms and duration words.
        let features = CdbOutcome::CompletedFirmwareManagementFeatures {
            reply: CmisCdbFirmwareManagementFeaturesResponse {
                bytes: [
                    0,
                    capabilities,
                    15,
                    0xff,
                    17,
                    0x11,
                    0x10,
                    1,
                    1,
                    2,
                    0,
                    3,
                    0,
                    4,
                    0,
                    5,
                    0,
                    6,
                ],
            },
            evidence: CdbEvidence::default(),
        };
        let expected = json!({
            "running_firmware": {"major": 5, "minor": 6, "build": 4951},
            "firmware_image_a": {"major": 5, "minor": 6, "build": 4951},
            "firmware_image_b": {"major": 7, "minor": 8, "build": 9320},
            "firmware_fixed_image": {"major": 9, "minor": 10, "build": 13398},
            "firmware_management": {
                "image_readback": readback, "skipping_erased_blocks": skipping, "copy_cmd": copy, "abort_cmd": abort,
                "write_mechanism": {"name": "lpl_and_epl", "unified": "lpl_and_epl"},
                "read_mechanism": {"name": "epl", "unified": "epl"},
                "hitless_restart": {"name": "best_effort", "unified": "best_effort"},
                "start_cmd_payload_size": 15, "erased_byte": 255, "read_write_length_extension": 17,
                "max_duration_start_ms": durations[0], "max_duration_abort_ms": durations[1],
                "max_duration_write_ms": durations[2], "max_duration_complete_ms": durations[3],
                "max_duration_copy_ms": durations[4],
            },
        });
        assert_concept_witnesses(
            Area::Firmware.concepts().iter().copied(),
            &[register_witness.as_ref().unwrap(), &expected],
        );
        let result =
            openxcvr::xcvr::pure::firmware_from_cdb(standard, &[images.clone(), features]).unwrap();
        assert_eq!(result.standard, standard);
        let actual = area_facts(Area::Firmware, result.standard, &result.values());
        compare_area(&actual, &expected, "CMIS 5.3 firmware CDB");
    }
    let bank_b_running = CdbOutcome::Completed {
        reply: CmisCdbGetFirmwareInfoResponse {
            firmware_status: vec![0x34],
            image_information: vec![0x02],
            // Deliberately nonzero garbage so ignoring the presence bits fails.
            image_a_firmware: image([31, 32, 0x11, 0x11]),
            image_b_firmware: image([7, 8, 0x24, 0x68]),
            factory_boot_firmware: image([33, 34, 0x22, 0x22]),
        },
        evidence: CdbEvidence::default(),
    };
    let result = openxcvr::xcvr::pure::firmware_from_cdb(standard, &[bank_b_running]).unwrap();
    compare_area(
        &area_facts(Area::Firmware, standard, &result.values()),
        &json!({
            "running_firmware": {"major": 7, "minor": 8, "build": 9320},
            "firmware_image_b": {"major": 7, "minor": 8, "build": 9320},
        }),
        "CMIS 5.3 firmware CDB with only Bank B image information",
    );
}

#[test]
fn firmware_register_sentinels_match_independent_oracle() {
    use openxcvr::xcvr::pure::Support;
    for rev in [0x53, 0x54] {
        for (running, inactive) in [
            ([0, 0], [2, 0]),
            ([255, 255], [0, 255]),
            ([0, 7], [0, 0]),
            ([255, 3], [255, 255]),
            ([0, 0], [255, 255]),
        ] {
            let mut lower = [0u8; 128];
            lower[..3].copy_from_slice(&[0x18, rev, 0]);
            lower[39..41].copy_from_slice(&running);
            let mut advertising = [0u8; 128];
            advertising[..2].copy_from_slice(&inactive);
            let expected = independent::firmware_registers(&lower, &advertising, None);
            let mut h = open_bytes(
                Bytes::Pages(&[("lower", &lower), ("page-01h", &advertising)]),
                OpenOptions::default(),
            )
            .unwrap();
            let context = format!("CMIS {rev:#04x}, running {running:?}, inactive {inactive:?}");
            if expected.as_object().unwrap().is_empty() {
                assert_eq!(
                    h.firmware().unwrap_err().kind(),
                    ErrorKind::Unsupported,
                    "{context}"
                );
            } else {
                let result = h.firmware().unwrap();
                let actual = area_facts(Area::Firmware, result.standard, &result.values());
                compare_area(&actual, &expected, &context);
            }
            for concept in [Concept::RunningFirmware, Concept::InactiveFirmware] {
                for &item in [concept]
                    .iter()
                    .chain(concept.members())
                    .filter(|&&item| item != Concept::RunningFirmwareBuild)
                {
                    assert_eq!(
                        h.supports(item).unwrap(),
                        Support::Supported,
                        "{context}: {item:?}"
                    );
                    if expected.get(concept.name()).is_none() {
                        assert_eq!(
                            h.get(item).unwrap_err().kind(),
                            ErrorKind::Unsupported,
                            "{context}: {item:?}"
                        );
                    } else {
                        assert!(h.get(item).is_ok(), "{context}: {item:?}");
                    }
                }
            }
        }
    }
}
