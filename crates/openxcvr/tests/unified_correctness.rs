//! Spec §9 correctness, not unified-output parity: compare identity against
//! the fixture's construction record or independently authored family evidence.
#[path = "support/independent.rs"]
mod independent;

use independent::{family_name, read_record, Facts, Fixture};
use openxcvr::{
    core::rev::{Family, Rev},
    xcvr::{open_path, Area, Concept, ErrorKind, Identity, OpenOptions, Standard, Xcvr, XcvrError},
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
