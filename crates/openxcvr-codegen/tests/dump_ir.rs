//! Tests for `openxcvr-codegen dump-ir --format json` and `build_ir_dump`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use openxcvr_codegen::validator::{build_ir_dump, dump_ir_json};
use serde_json::Value;
use tempfile::TempDir;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn codegen_bin() -> &'static str {
    env!("CARGO_BIN_EXE_openxcvr-codegen")
}

fn write_file(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir");
    }
    fs::write(path, contents).expect("write");
}

#[test]
fn dump_ir_cli_emits_canonical_json_for_real_schemas() {
    let schemas = repo_root().join("schemas");
    let out = Command::new(codegen_bin())
        .args([
            "dump-ir",
            "--format",
            "json",
            "--schemas",
            schemas.to_str().unwrap(),
            "--family",
            "cmis,sff-8636,sff-8472",
        ])
        .output()
        .expect("run dump-ir");

    assert!(
        out.status.success(),
        "dump-ir failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let payload: Value =
        serde_json::from_slice(&out.stdout).expect("dump-ir output must be valid JSON");
    assert_eq!(payload["format_version"], 1);

    let families = payload["families"].as_object().expect("families object");
    assert_eq!(families.len(), 3);

    for (family, expected_min_pages, expected_min_fields) in [
        ("cmis", 50usize, 6000usize),
        ("sff-8636", 6usize, 800usize),
        ("sff-8472", 5usize, 300usize),
    ] {
        let fam = &families[family];
        assert_eq!(fam["family"], family);
        assert!(
            fam["declared_revision"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "{family} missing declared_revision"
        );
        assert!(
            fam["closure_files"]
                .as_array()
                .is_some_and(|a| !a.is_empty()),
            "{family} missing closure_files"
        );

        let pages = fam["pages"]
            .as_array()
            .unwrap_or_else(|| panic!("{family} canonical pages should parse cleanly"));
        assert!(
            pages.len() >= expected_min_pages,
            "{family} had {} pages",
            pages.len()
        );
        assert!(
            fam.get("page_parse_errors").is_none(),
            "{family} had page_parse_errors: {:?}",
            fam.get("page_parse_errors")
        );

        let conf = &fam["conformance"];
        assert!(
            conf.get("fields_error").is_none(),
            "{family} had fields_error: {:?}",
            conf.get("fields_error")
        );
        assert!(
            conf["load_errors"].as_array().is_some_and(Vec::is_empty),
            "{family} had load_errors: {:?}",
            conf["load_errors"]
        );
        assert!(
            conf["declarations"]["errors"]
                .as_array()
                .is_some_and(Vec::is_empty),
            "{family} had declaration errors: {:?}",
            conf["declarations"]["errors"]
        );
        let fields = conf["fields"].as_array().expect("conformance fields");
        assert!(
            fields.len() >= expected_min_fields,
            "{family} had {} conformance fields",
            fields.len()
        );
    }

    // Verify canonical page IR includes resolved occurrences, banking, access, and read_effect
    let cmis_pages = families["cmis"]["pages"].as_array().unwrap();
    let lower = cmis_pages
        .iter()
        .find(|p| p["page_address"] == "lower")
        .expect("CMIS lower page present");
    let lower_fields = lower["fields"].as_array().unwrap();
    assert!(
        lower_fields
            .iter()
            .any(|f| f["occurrences"].as_array().is_some_and(|o| !o.is_empty())),
        "CMIS lower fields should carry resolved occurrences"
    );
    assert!(
        cmis_pages.iter().any(|p| p["is_banked"] == true),
        "CMIS should include banked pages"
    );
}

#[test]
fn dump_ir_discovers_all_families_when_no_filter_supplied() {
    let schemas = repo_root().join("schemas");
    let dump = build_ir_dump(&schemas, None).expect("build full IR dump");
    assert_eq!(dump.format_version, 1);
    for fam in ["cmis", "sff-8636", "sff-8472"] {
        assert!(
            dump.families.contains_key(fam),
            "full dump missing family {fam}"
        );
    }
}

#[test]
fn dump_ir_rejects_invalid_arguments_and_captures_synthetic_errors() {
    let schemas = repo_root().join("schemas");
    assert!(dump_ir_json(&schemas, "yaml", Some("cmis"))
        .unwrap_err()
        .to_string()
        .contains("unsupported dump-ir --format"));
    assert!(dump_ir_json(&schemas, "json", Some(" , "))
        .unwrap_err()
        .to_string()
        .contains("empty list"));

    // Synthetic malformed field produces structured conformance.load_errors
    let tmp = TempDir::new().expect("tempdir");
    write_file(
        &tmp.path().join("cmis/_index.yaml"),
        r#"schema: openxcvr.schema_index.v1
kind: memory_map
spec:
  id: cmis
  revision: "5.3"
includes:
  - lower.yaml
"#,
    );
    write_file(
        &tmp.path().join("cmis/lower.yaml"),
        r#"kind: page
id: Lower
page_address: lower
size_bytes: 2
fields:
  - name: bad_bit_no_width
    offset: 0
    bit_offset: 0
    access: ro
    flags:
      is_dynamic: false
"#,
    );
    let dump = build_ir_dump(tmp.path(), Some("cmis")).expect("synthetic dump");
    let fam = &dump.families["cmis"];
    assert!(
        !fam.conformance.load_errors.is_empty(),
        "expected structured load_error for missing bit_width"
    );

    // Non-mapping imported index still returns closure_files & unaccounted_schema_input
    // while deferring template error into conformance.fields_error
    write_file(
        &tmp.path().join("cmis/shared-list.yaml"),
        "- name: stray\n  offset: 0\n  size_bytes: 1\n  access: ro\n",
    );
    write_file(
        &tmp.path().join("cmis/_index.yaml"),
        r#"schema: openxcvr.schema_index.v1
kind: memory_map
spec:
  id: cmis
  revision: "5.3"
imports:
  - shared-list.yaml
includes:
  - lower.yaml
"#,
    );
    let dump = build_ir_dump(tmp.path(), Some("cmis")).expect("dump with non-mapping import");
    let fam = &dump.families["cmis"];
    assert!(fam
        .closure_files
        .iter()
        .any(|p| p.ends_with("shared-list.yaml")));
    assert!(fam
        .conformance
        .declarations
        .errors
        .iter()
        .any(|e| e["kind"] == "unaccounted_schema_input"));
    assert!(
        fam.conformance
            .fields_error
            .as_deref()
            .is_some_and(|e| e.contains("Imported index is not a mapping")),
        "expected fields_error for non-mapping import, got {:?}",
        fam.conformance.fields_error
    );
}
