use openxcvr_codegen::emitters::rust::catalog::{catalog_info_from_pages, derive_pages};
use openxcvr_codegen::parser::{index::IndexLoader, pages::load_page_schema};
use openxcvr_codegen::presence::EmittedPresence;
use std::path::Path;

#[test]
fn every_declared_page_condition_is_classified() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    for (spec, expected) in [("cmis", 50), ("sff-8636", 4), ("sff-8472", 3)] {
        let paths = IndexLoader::collect_page_schemas(&root, Some(spec)).unwrap();
        let schemas = paths
            .iter()
            .map(|p| load_page_schema(p).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            schemas.iter().filter(|s| s.present_when.is_some()).count(),
            expected
        );
        let info = catalog_info_from_pages(&schemas);
        let pages = derive_pages(&schemas, spec, &info).unwrap();
        for schema in schemas.iter().filter(|s| s.present_when.is_some()) {
            let entries = pages
                .iter()
                .filter(|p| p.id == schema.id)
                .collect::<Vec<_>>();
            assert!(!entries.is_empty());
            for p in entries {
                assert!(
                    !matches!(p.presence, EmittedPresence::Unconditional),
                    "{}",
                    p.id
                );
                // References not introduced until a later revision are explicit
                // Unsupported spans, not unclassified expression syntax.
                if let EmittedPresence::Unsupported { expr } = &p.presence {
                    assert!(expr.contains("reference unavailable"), "{expr}");
                }
            }
        }
    }
}
fn synthetic(text: &str) -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("page.yaml");
    std::fs::write(&path, text).unwrap();
    let page = load_page_schema(&path).map_err(|e| e.to_string())?;
    let info = catalog_info_from_pages(std::slice::from_ref(&page));
    derive_pages(&[page], "cmis", &info).map(|_| ())
}
#[test]
fn banked_page_without_limits_is_rejected() {
    let error = synthetic("schema: openxcvr.page.v1\nkind: page\nid: Test\ntitle: Test\npage_address: 10h\nbanking: {}\nfields: []\n").unwrap_err();
    assert!(error.contains("without bank_limits"), "{error}");
}
#[test]
fn recursive_page_cycle_is_rejected() {
    let error = synthetic("schema: openxcvr.page.v1\nkind: page\nid: Test\ntitle: Test\npage_address: 10h\npresent_when: ad == 1\nfields:\n  - {name: ad, offset: 128, type: u8}\n").unwrap_err();
    assert!(error.contains("cycle"), "{error}");
}

#[test]
fn bank_limit_dependency_cycle_is_rejected() {
    let error=synthetic("schema: openxcvr.page.v1\nkind: page\nid: Test\ntitle: Test\npage_address: 10h\nbanking: {}\nbank_limits: {field: ad, codes: {0: 0}}\nfields:\n  - {name: ad, offset: 128, type: u8}\n").unwrap_err();
    assert!(error.contains("cycle"), "{error}");
}
#[test]
fn explicit_null_page_condition_is_malformed() {
    let error=synthetic("schema: openxcvr.page.v1\nkind: page\nid: Test\ntitle: Test\npage_address: 10h\npresent_when: null\nfields: []\n").unwrap_err();
    assert!(error.contains("null"), "{error}");
}

#[test]
fn unconditional_pages_are_exactly_the_cited_mandatory_ones() {
    // A page may stay unconditional only with a normative citation comment
    // (CMIS 5.3 § 8.1.2; SFF-8636 Rev 2.12 § 6.1; SFF-8472 Rev 12.5a § 1).
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let expected = [
        ("cmis", "lower-memory.yaml"),
        ("cmis", "page-00h-administrative.yaml"),
        ("cmis", "page-01h-advertising.yaml"),
        ("cmis", "page-02h-thresholds.yaml"),
        ("cmis", "page-10h-lane-control.yaml"),
        ("cmis", "page-11h-lane-status.yaml"),
        ("sff-8636", "lower-memory.yaml"),
        ("sff-8636", "page-00h-upper-administrative.yaml"),
        ("sff-8636", "page-03h-thresholds-and-controls.yaml"),
        ("sff-8472", "page-a0h-base-memory.yaml"),
        ("sff-8472", "page-a2h-diagnostics-base.yaml"),
        ("sff-8472", "page-a2h-00h-user-eeprom.yaml"),
    ];
    for (spec, _) in &expected {
        let paths = IndexLoader::collect_page_schemas(&root, Some(spec)).unwrap();
        let unconditional: Vec<String> = paths
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap().to_string())
            .filter(|name| {
                let text = std::fs::read_to_string(root.join(spec).join(name)).unwrap();
                !text.contains(
                    "
present_when:",
                )
            })
            .collect();
        let wanted: Vec<String> = expected
            .iter()
            .filter(|(s, _)| s == spec)
            .map(|(_, name)| name.to_string())
            .collect();
        assert_eq!(unconditional, wanted, "{spec}");
    }
    for (spec, name) in &expected {
        let text = std::fs::read_to_string(root.join(spec).join(name)).unwrap();
        assert!(
            text.contains("# Mandatory page: no present_when.") && text.contains("§"),
            "{spec}/{name} must cite the normative mandatory-page sentence"
        );
    }
}

#[test]
fn revision_qualified_bank_codes_validate_and_resolve_spans() {
    use openxcvr_codegen::ir::{pages::BankCode, version::Rev};
    let code: BankCode = serde_norway::from_str("{banks: 3, since: '4.0', until: '5.4'}").unwrap();
    assert_eq!(code.at_revision(Rev::V3_0).unwrap(), None);
    assert_eq!(code.at_revision(Rev::V4_0).unwrap(), Some(3));
    assert_eq!(code.at_revision(Rev::V5_3).unwrap(), Some(3));
    assert_eq!(code.at_revision(Rev::V5_4).unwrap(), None);
    for bad in [
        "{banks: 3, since: '3.9'}",
        "{banks: 3, since: '5.4', until: '4.0'}",
        "{banks: 3, since: '12.5'}",
    ] {
        let code: BankCode = serde_norway::from_str(bad).unwrap();
        assert!(code.at_revision(Rev::V4_0).is_err(), "{bad}");
    }
}
