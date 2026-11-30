//! Shared oracle for the Python, Go, and TypeScript facade revision tests.
//! Refresh with `OPENXCVR_WRITE_FACADE_REVISIONS=1 cargo test -p openxcvr-core --test facade_revision_acceptance`.

use openxcvr_core::rev::Rev;

#[test]
fn facade_revision_acceptance_matches_rust() {
    let cmis: Vec<_> = (0..=u8::MAX)
        .map(|byte| Rev::from_major_byte_cmis(byte).is_some())
        .collect();
    let sff8636: Vec<_> = (0..=u8::MAX)
        .map(|byte| Rev::from_compliance_byte_sff8636(byte).is_some())
        .collect();
    let sff8472: Vec<_> = (0..=u8::MAX)
        .map(|byte| Rev::from_compliance_byte_sff8472(byte).is_some())
        .collect();
    let expected = format!(
        "{{\n  \"cmis\": {},\n  \"sff-8636\": {},\n  \"sff-8472\": {}\n}}\n",
        serde_json::to_string(&cmis).unwrap(),
        serde_json::to_string(&sff8636).unwrap(),
        serde_json::to_string(&sff8472).unwrap(),
    );
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/facade-revision-acceptance.json"
    );
    if std::env::var("OPENXCVR_WRITE_FACADE_REVISIONS").as_deref() == Ok("1") {
        std::fs::write(fixture, &expected).unwrap();
    }
    assert_eq!(std::fs::read_to_string(fixture).unwrap(), expected);
}
