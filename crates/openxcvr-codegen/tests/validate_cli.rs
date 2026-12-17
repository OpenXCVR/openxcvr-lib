//! Comprehensive Rust validation and CLI tests covering all structural,
//! hygiene, import-cycle, checksum, bank-limit, offset/gap/unit,
//! `read_effect_provenance`, unified vocabulary/area, cross-family revision,
//! `tests/schema-v2-validation/`, and `--volatility` checks.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use openxcvr_codegen::ir::pages::PageSchema;
use openxcvr_codegen::parser::unified::load_unified_schemas;
use openxcvr_codegen::validator::{
    check_draft_markers, parse_volatility_flags, validate_bank_limits, validate_import_cycles,
    validate_interpretation_provenance, validate_page_checksums, validate_page_offsets,
    validate_schema_vocabulary, validate_unified_schemas_structure, validate_volatility_structure,
    StructuralOptions,
};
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

fn run_validate(schemas: &Path, extra_args: &[&str]) -> Output {
    Command::new(codegen_bin())
        .arg("validate")
        .arg(format!("--schemas={}", schemas.display()))
        .args(extra_args)
        .current_dir(repo_root())
        .output()
        .expect("run openxcvr-codegen validate")
}

fn combined_output(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn write_file(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, contents).expect("write file");
}

fn parse_page(yaml: &str) -> PageSchema {
    serde_norway::from_str(yaml).expect("parse synthetic PageSchema")
}

const MINIMAL_PAGE_V2: &str = r#"schema: openxcvr.page.v2
kind: page
id: Test
page_address: lower
title: Test
size_bytes: 2
fields:
  - name: value
    offset: 0
    size_bytes: 1
    type: u8
    since: "5.2"
"#;

// ---------------------------------------------------------------------------
// Real schemas/ validation & CLI flags
// ---------------------------------------------------------------------------

#[test]
fn real_schemas_validate_cli_passes_default_gaps_units_and_strict() {
    let schemas = repo_root().join("schemas");

    let out = run_validate(&schemas, &[]);
    let text = combined_output(&out);
    assert!(out.status.success(), "default validate failed:\n{text}");
    assert!(
        text.contains("Schema validation passed for") && text.contains("86 enum(s)"),
        "unexpected output:\n{text}"
    );

    let out_strict = run_validate(&schemas, &["--strict"]);
    assert!(
        out_strict.status.success(),
        "--strict failed:\n{}",
        combined_output(&out_strict)
    );

    let out_units = run_validate(&schemas, &["--units", "--strict"]);
    let text_units = combined_output(&out_units);
    assert!(
        out_units.status.success(),
        "--units --strict should not promote unit advisories:\n{text_units}"
    );
    assert!(
        text_units.contains("unit advisory(ies)"),
        "expected unit advisories:\n{text_units}"
    );

    let out_gaps = run_validate(&schemas, &["--gaps"]);
    let text_gaps = combined_output(&out_gaps);
    assert!(
        out_gaps.status.success(),
        "--gaps without --strict should be non-fatal:\n{text_gaps}"
    );
    assert!(
        text_gaps.contains("warning(s) (non-fatal"),
        "expected non-fatal gap warnings:\n{text_gaps}"
    );

    let out_help = Command::new(codegen_bin())
        .args(["validate", "--help"])
        .output()
        .expect("run validate --help");
    let text_help = combined_output(&out_help);
    assert!(out_help.status.success(), "{text_help}");
    assert!(
        text_help.contains("union their families"),
        "help should document repeated --volatility union:\n{text_help}"
    );
}

// ---------------------------------------------------------------------------
// tests/schema-v2-validation/ fixtures (ok + all 5 bad-* fail closed)
// ---------------------------------------------------------------------------

#[test]
fn schema_v2_validation_fixtures_ok_pass_and_bad_fail_closed() {
    let base = repo_root().join("tests/schema-v2-validation");
    for ok_dir in ["ok", "ok-comments-flow"] {
        let out = run_validate(&base.join(ok_dir), &[]);
        let text = combined_output(&out);
        assert!(
            out.status.success(),
            "fixture {ok_dir} should pass:\n{text}"
        );
    }
    for bad_dir in [
        "bad-rev",
        "bad-aliased-rev",
        "bad-enum-ref",
        "bad-rename",
        "bad-flow-rev",
    ] {
        let out = run_validate(&base.join(bad_dir), &[]);
        let text = combined_output(&out);
        assert_eq!(
            out.status.code(),
            Some(1),
            "fixture {bad_dir} must fail with exit code 1, got {:?}:\n{text}",
            out.status.code()
        );
    }
}

// ---------------------------------------------------------------------------
// Draft markers & non-UTF-8 fail closed
// ---------------------------------------------------------------------------

#[test]
fn draft_markers_and_non_utf8_fail_closed() {
    let tmp = TempDir::new().expect("tempdir");
    for marker in ["REVIEW", "TODO", "TBD"] {
        let dir = tmp.path().join(format!("marker-{marker}"));
        write_file(
            &dir.join("page.yaml"),
            &format!("{MINIMAL_PAGE_V2}# {marker}\n"),
        );
        let mut failures = Vec::new();
        let checked = check_draft_markers(&dir, &mut failures);
        assert_eq!(checked, 1);
        assert!(
            failures
                .iter()
                .any(|f| f.contains(&format!("draft marker remains: {marker}"))),
            "expected draft marker {marker} failure, got {failures:?}"
        );

        let out = run_validate(&dir, &[]);
        let text = combined_output(&out);
        assert_eq!(out.status.code(), Some(1), "{text}");
        assert!(
            text.contains(&format!("draft marker remains: {marker}")),
            "{text}"
        );
    }

    let utf8_dir = tmp.path().join("bad-utf8");
    fs::create_dir_all(&utf8_dir).expect("mkdir");
    fs::write(utf8_dir.join("bad.yaml"), [0xff, 0xfe, 0x00, b'x']).expect("write bytes");

    let mut failures = Vec::new();
    check_draft_markers(&utf8_dir, &mut failures);
    assert!(
        failures
            .iter()
            .any(|f| f.contains("failed to read UTF-8 text")),
        "expected UTF-8 failure, got {failures:?}"
    );

    let out = run_validate(&utf8_dir, &[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "non-UTF-8 file must fail cleanly with exit 1:\n{}",
        combined_output(&out)
    );
}

// ---------------------------------------------------------------------------
// Import cycle detection (2-node, 3-node, fragment, acyclic DAG, real tree)
// ---------------------------------------------------------------------------

#[test]
fn import_cycle_two_node_detected() {
    let tmp = TempDir::new().expect("tempdir");
    write_file(
        &tmp.path().join("a/_index.yaml"),
        "schema: openxcvr.schema_index.v1\nkind: memory_map\nimports: [../b/_index.yaml]\n",
    );
    write_file(
        &tmp.path().join("b/_index.yaml"),
        "schema: openxcvr.schema_index.v1\nkind: memory_map\nimports: [../a/_index.yaml]\n",
    );
    let mut failures = Vec::new();
    validate_import_cycles(tmp.path(), &mut failures);
    assert!(
        failures.iter().any(|f| f.contains("import cycle")),
        "expected 2-node cycle, got {failures:?}"
    );

    let out = run_validate(tmp.path(), &[]);
    let text = combined_output(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("import cycle"), "{text}");
}

#[test]
fn import_cycle_three_node_detected() {
    let tmp = TempDir::new().expect("tempdir");
    write_file(
        &tmp.path().join("a/_index.yaml"),
        "imports: [../b/_index.yaml]\n",
    );
    write_file(
        &tmp.path().join("b/_index.yaml"),
        "imports: [../c/_index.yaml]\n",
    );
    write_file(
        &tmp.path().join("c/_index.yaml"),
        "imports: [../a/_index.yaml]\n",
    );
    let mut failures = Vec::new();
    validate_import_cycles(tmp.path(), &mut failures);
    assert!(
        failures.iter().any(|f| f.contains("import cycle")),
        "expected 3-node cycle, got {failures:?}"
    );
}

#[test]
fn import_cycle_fragment_detected() {
    let tmp = TempDir::new().expect("tempdir");
    write_file(
        &tmp.path().join("frag1.yaml"),
        "field_includes: [frag2.yaml]\n",
    );
    write_file(
        &tmp.path().join("frag2.yaml"),
        "field_includes: [frag1.yaml]\n",
    );
    let mut failures = Vec::new();
    validate_import_cycles(tmp.path(), &mut failures);
    assert!(
        failures.iter().any(|f| f.contains("import cycle")),
        "expected fragment cycle, got {failures:?}"
    );
}

#[test]
fn import_cycles_acyclic_diamond_and_real_schemas_pass() {
    let tmp = TempDir::new().expect("tempdir");
    write_file(
        &tmp.path().join("shared/_index.yaml"),
        "schema: openxcvr.schema_index.v1\nkind: memory_map\n",
    );
    write_file(
        &tmp.path().join("left/_index.yaml"),
        "imports: [../shared/_index.yaml]\n",
    );
    write_file(
        &tmp.path().join("right/_index.yaml"),
        "imports: [../shared/_index.yaml]\n",
    );
    write_file(
        &tmp.path().join("top/_index.yaml"),
        "imports: [../left/_index.yaml, ../right/_index.yaml]\n",
    );
    let mut failures = Vec::new();
    validate_import_cycles(tmp.path(), &mut failures);
    assert!(failures.is_empty(), "acyclic diamond failed: {failures:?}");

    let mut real_failures = Vec::new();
    validate_import_cycles(&repo_root().join("schemas"), &mut real_failures);
    assert!(
        real_failures.is_empty(),
        "real schemas/ reported import cycle: {real_failures:?}"
    );
}

// ---------------------------------------------------------------------------
// Checksum covers_range bounds, self-exclusion, and algorithm
// ---------------------------------------------------------------------------

fn checksum_page(addr: &str, size: u32, offset: u32, covers: &str, alg: &str) -> PageSchema {
    parse_page(&format!(
        r#"schema: openxcvr.page.v1
kind: page
id: ChecksumTest
title: ChecksumTest
page_address: "{addr}"
size_bytes: {size}
fields:
  - name: cc_base
    offset: {offset}
    size_bytes: 1
    type: u8
    encoding:
      kind: checksum
      algorithm: {alg}
      covers_range: {covers}
"#
    ))
}

#[test]
fn checksum_validation_rules() {
    // Valid A0h checksum [0, 62] at offset 63
    let mut errs = Vec::new();
    validate_page_checksums(
        "fake",
        &checksum_page("A0h", 256, 63, "[0, 62]", "sum8"),
        &mut errs,
    );
    assert!(errs.is_empty(), "valid checksum failed: {errs:?}");

    // Covers self (offset 63 inside [0, 63])
    errs.clear();
    validate_page_checksums(
        "fake",
        &checksum_page("A0h", 256, 63, "[0, 63]", "sum8"),
        &mut errs,
    );
    assert!(
        errs.iter().any(|e| e.contains("covers its own byte")),
        "expected covers-self error: {errs:?}"
    );

    // Out of range [0, 260] on 256-byte page
    errs.clear();
    validate_page_checksums(
        "fake",
        &checksum_page("A0h", 256, 63, "[0, 260]", "sum8"),
        &mut errs,
    );
    assert!(
        errs.iter().any(|e| e.contains("outside page")),
        "expected out-of-range error: {errs:?}"
    );

    // Upper page base 128: [128, 221] at offset 222 on 128-byte page 00h
    errs.clear();
    validate_page_checksums(
        "fake",
        &checksum_page("00h", 128, 222, "[128, 221]", "sum8"),
        &mut errs,
    );
    assert!(errs.is_empty(), "upper page checksum failed: {errs:?}");

    // Bad algorithm
    errs.clear();
    validate_page_checksums(
        "fake",
        &checksum_page("A0h", 256, 63, "[0, 62]", "crc8"),
        &mut errs,
    );
    assert!(
        errs.iter().any(|e| e.contains("sum8")),
        "expected algorithm error: {errs:?}"
    );

    // Inverted range [62, 0]
    errs.clear();
    validate_page_checksums(
        "fake",
        &checksum_page("A0h", 256, 63, "[62, 0]", "sum8"),
        &mut errs,
    );
    assert!(
        errs.iter().any(|e| e.contains("start > end")),
        "expected start > end error: {errs:?}"
    );
}

// ---------------------------------------------------------------------------
// Bank limits validation
// ---------------------------------------------------------------------------

#[test]
fn bank_limits_validation_accepts_valid_and_rejects_invalid() {
    let fake = Path::new("schemas/cmis/page.yaml");

    let invalid_cases = [
        // Missing bank_limits on catalog banked page
        r#"
schema: openxcvr.page.v1
kind: page
id: Banked
title: Banked
page_address: "10h"
size_bytes: 128
spec: { id: cmis }
banking:
  bank_select_field: bank_select
  per_bank_dimension: lane
  dimension_size: 8
fields: []
"#,
        // bank_limits on unbanked page
        r#"
schema: openxcvr.page.v1
kind: page
id: Unbanked
title: Unbanked
page_address: "00h"
size_bytes: 128
spec: { id: cmis }
bank_limits:
  field: banks_supported
  count: true
fields: []
"#,
        // Neither codes nor count
        r#"
schema: openxcvr.page.v1
kind: page
id: Banked
title: Banked
page_address: "10h"
size_bytes: 128
spec: { id: cmis }
banking:
  bank_select_field: bank_select
  per_bank_dimension: lane
  dimension_size: 8
bank_limits:
  field: banks_supported
fields: []
"#,
        // Both codes and count: true
        r#"
schema: openxcvr.page.v1
kind: page
id: Banked
title: Banked
page_address: "10h"
size_bytes: 128
spec: { id: cmis }
banking:
  bank_select_field: bank_select
  per_bank_dimension: lane
  dimension_size: 8
bank_limits:
  field: banks_supported
  count: true
  codes: { 0: 0 }
fields: []
"#,
        // Bad revision in span
        r#"
schema: openxcvr.page.v1
kind: page
id: Banked
title: Banked
page_address: "10h"
size_bytes: 128
spec: { id: cmis }
banking:
  bank_select_field: bank_select
  per_bank_dimension: lane
  dimension_size: 8
bank_limits:
  field: banks_supported
  codes:
    2: { banks: 3, since: "3.9" }
fields: []
"#,
        // Inverted revision span since > until
        r#"
schema: openxcvr.page.v1
kind: page
id: Banked
title: Banked
page_address: "10h"
size_bytes: 128
spec: { id: cmis }
banking:
  bank_select_field: bank_select
  per_bank_dimension: lane
  dimension_size: 8
bank_limits:
  field: banks_supported
  codes:
    2: { banks: 3, since: "5.4", until: "4.0" }
fields: []
"#,
        // Ambiguous extended escape code colliding with codes
        r#"
schema: openxcvr.page.v1
kind: page
id: Banked
title: Banked
page_address: "10h"
size_bytes: 128
spec: { id: cmis }
banking:
  bank_select_field: bank_select
  per_bank_dimension: lane
  dimension_size: 8
bank_limits:
  field: banks_supported
  codes: { 3: 3 }
  extended: { code: 3, field: extra, since: "5.4" }
fields: []
"#,
    ];

    for (idx, yaml) in invalid_cases.iter().enumerate() {
        let page = parse_page(yaml);
        let mut errs = Vec::new();
        validate_bank_limits(fake, &page, true, &mut errs);
        assert!(
            !errs.is_empty(),
            "invalid bank_limits case #{idx} unexpectedly passed"
        );
    }

    let valid_cases = [
        r#"
schema: openxcvr.page.v1
kind: page
id: Banked
title: Banked
page_address: "10h"
size_bytes: 128
spec: { id: cmis }
banking:
  bank_select_field: bank_select
  per_bank_dimension: lane
  dimension_size: 8
bank_limits:
  field: banks_supported
  codes:
    2: { banks: 3, since: "4.0", until: "5.4" }
fields: []
"#,
        r#"
schema: openxcvr.page.v1
kind: page
id: Banked
title: Banked
page_address: "10h"
size_bytes: 128
spec: { id: cmis }
banking:
  bank_select_field: bank_select
  per_bank_dimension: lane
  dimension_size: 8
bank_limits:
  field: banks_supported
  count: true
fields: []
"#,
        r#"
schema: openxcvr.page.v1
kind: page
id: Banked
title: Banked
page_address: "10h"
size_bytes: 128
spec: { id: cmis }
banking:
  bank_select_field: bank_select
  per_bank_dimension: lane
  dimension_size: 8
bank_limits:
  field: banks_supported
  codes: { 0: 0 }
  extended: { code: 3, field: extra, since: "5.4" }
fields: []
"#,
    ];

    for (idx, yaml) in valid_cases.iter().enumerate() {
        let page = parse_page(yaml);
        let mut errs = Vec::new();
        validate_bank_limits(fake, &page, true, &mut errs);
        assert!(
            errs.is_empty(),
            "valid bank_limits case #{idx} failed: {errs:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Offset overlaps, containment, bitmaps, present_when, computed, gaps, units
// ---------------------------------------------------------------------------

#[test]
fn page_offset_checks_overlaps_gaps_intrabyte_holes_and_units() {
    let fake = Path::new("schemas/fake/page.yaml");

    // Partial overlap flagged
    let page = parse_page(
        r#"schema: openxcvr.page.v1
kind: page
id: Overlap
title: Overlap
page_address: lower
size_bytes: 128
fields:
  - { name: a, offset: 10, size_bytes: 4, type: u32be }
  - { name: b, offset: 12, size_bytes: 4, type: u32be }
"#,
    );
    let (mut warns, mut adv) = (Vec::new(), Vec::new());
    validate_page_offsets(fake, &page, false, &mut warns, &mut adv);
    assert!(
        warns.iter().any(|w| w.contains("partial offset overlap")),
        "expected partial overlap warning: {warns:?}"
    );

    // Containment skipped
    let page = parse_page(
        r#"schema: openxcvr.page.v1
kind: page
id: Contain
title: Contain
page_address: lower
size_bytes: 128
fields:
  - { name: parent, offset: 20, size_bytes: 8, type: bytes }
  - { name: child, offset: 22, size_bytes: 2, type: u16be }
"#,
    );
    warns.clear();
    adv.clear();
    validate_page_offsets(fake, &page, false, &mut warns, &mut adv);
    assert!(warns.is_empty(), "containment warned: {warns:?}");

    // Full-byte bitmap + named bits skipped
    let page = parse_page(
        r#"schema: openxcvr.page.v1
kind: page
id: Bitmap
title: Bitmap
page_address: lower
size_bytes: 128
fields:
  - { name: flags, offset: 92, size_bytes: 1, type: u8 }
  - { name: bit6, offset: 92, bit_offset: 6, bit_width: 1, type: bool }
  - { name: bit5, offset: 92, bit_offset: 5, bit_width: 1, type: bool }
"#,
    );
    warns.clear();
    adv.clear();
    validate_page_offsets(fake, &page, false, &mut warns, &mut adv);
    assert!(warns.is_empty(), "bitmap+bits warned: {warns:?}");

    // Conditional present_when overlay skipped
    let page = parse_page(
        r#"schema: openxcvr.page.v1
kind: page
id: Cond
title: Cond
page_address: lower
size_bytes: 128
fields:
  - { name: ext, offset: 56, size_bytes: 36, type: bytes, present_when: "x == 1" }
  - { name: reserved, offset: 75, size_bytes: 20, type: bytes }
"#,
    );
    warns.clear();
    adv.clear();
    validate_page_offsets(fake, &page, false, &mut warns, &mut adv);
    assert!(warns.is_empty(), "present_when overlay warned: {warns:?}");

    // Computed offset_expr skipped
    let page = parse_page(
        r#"schema: openxcvr.page.v1
kind: page
id: Computed
title: Computed
page_address: lower
size_bytes: 128
fields:
  - { name: inst, offset_expr: "3 + (bit / 8)", type: bool, instances: { index: bit, start: 0, end: 63 } }
  - { name: scalar, offset: 3, size_bytes: 1, type: u8 }
"#,
    );
    warns.clear();
    adv.clear();
    validate_page_offsets(fake, &page, false, &mut warns, &mut adv);
    assert!(warns.is_empty(), "computed field warned: {warns:?}");

    // Missing units advisory
    let page = parse_page(
        r#"schema: openxcvr.page.v1
kind: page
id: Units
title: Units
page_address: lower
size_bytes: 128
fields:
  - { name: n, offset: 0, size_bytes: 1, type: u8 }
"#,
    );
    warns.clear();
    adv.clear();
    validate_page_offsets(fake, &page, false, &mut warns, &mut adv);
    assert!(
        adv.iter().any(|a| a.contains("no units")),
        "expected missing units advisory: {adv:?}"
    );

    // Byte gaps AND intra-byte hole reported under report_gaps = true
    let page = parse_page(
        r#"schema: openxcvr.page.v1
kind: page
id: Gaps
title: Gaps
page_address: lower
size_bytes: 8
fields:
  - { name: a, offset: 0, size_bytes: 1, type: u8 }
  - { name: hi, offset: 5, bit_offset: 0, bit_width: 4, type: u4 }
  - { name: tail, offset: 6, size_bytes: 2, type: bytes }
"#,
    );
    warns.clear();
    adv.clear();
    validate_page_offsets(fake, &page, true, &mut warns, &mut adv);
    assert!(
        warns
            .iter()
            .any(|w| w.contains("byte(s) with no covering field")),
        "expected byte gap warning: {warns:?}"
    );
    assert!(
        warns.iter().any(|w| w.contains("intra-byte hole")
            && w.contains("byte 5")
            && w.contains("4, 5, 6, 7")),
        "expected intra-byte hole warning: {warns:?}"
    );
}

// ---------------------------------------------------------------------------
// read_effect_provenance: uncited none + kind: interpretation schema checks
// ---------------------------------------------------------------------------

#[test]
fn read_effect_provenance_interpretation_and_uncited_none_checks() {
    // Bad interpretation payloads
    let bad_payloads = [
        r#"{ kind: interpretation, interpretation: "x", source: "s", basis: "b" }"#, // missing applies_to
        r#"{ kind: interpretation, applies_to: [], interpretation: "x", source: "s", basis: "b" }"#, // empty applies_to
        r#"{ kind: interpretation, applies_to: [4.0], interpretation: "x", source: "s", basis: "b" }"#, // unquoted float
        r#"{ kind: interpretation, applies_to: ["4.0", "4.0"], interpretation: "x", source: "s", basis: "b" }"#, // duplicate rev
        r#"{ kind: interpretation, applies_to: ["bad"], interpretation: "x", source: "s", basis: "b" }"#, // bad rev token
        r#"{ kind: interpretation, applies_to: ["4.0"], interpretation: "", source: "s", basis: "b" }"#, // empty interpretation
        r#"{ kind: interpretation, applies_to: ["4.0"], interpretation: "x", source: "  ", basis: "b" }"#, // blank source
        r#"{ kind: interpretation, applies_to: ["4.0"], interpretation: "x", source: "s" }"#, // missing basis
        r#"{ kind: standard_text, applies_to: ["4.0"], interpretation: "x", source: "s", basis: "b" }"#, // wrong kind
    ];
    for (idx, raw) in bad_payloads.iter().enumerate() {
        let val: serde_norway::Value = serde_norway::from_str(raw).expect("parse yaml");
        let mut errs = Vec::new();
        validate_interpretation_provenance("test", &val, &mut errs);
        assert!(
            !errs.is_empty(),
            "bad interpretation payload #{idx} unexpectedly passed"
        );
    }

    // Valid interpretation payload (including letter-suffixed revision like 12.5a)
    let valid: serde_norway::Value = serde_norway::from_str(
        r#"{ kind: interpretation, applies_to: ["3.0", "12.5a"], interpretation: "cmis_byte2", source: "CMIS 4.0", basis: "lineaged" }"#,
    )
    .expect("parse valid interpretation");
    let mut errs = Vec::new();
    validate_interpretation_provenance("test", &valid, &mut errs);
    assert!(errs.is_empty(), "valid interpretation failed: {errs:?}");

    // CLI rejects uncited read_effect: none in a field_includes fragment AND in unused _index.yaml template
    let tmp = TempDir::new().expect("tempdir");
    write_file(
        &tmp.path().join("cmis/page.yaml"),
        r#"schema: openxcvr.page.v1
kind: page
id: FragTest
title: FragTest
page_address: lower
size_bytes: 2
field_includes:
  - fields/part.yaml
"#,
    );
    write_file(
        &tmp.path().join("cmis/fields/part.yaml"),
        r#"fields:
  - name: bad_field
    offset: 0
    size_bytes: 1
    type: u8
    access: ro
    read_effect: none
    read_effect_scope: field
"#,
    );
    let out = run_validate(tmp.path(), &[]);
    let text = combined_output(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(
        text.contains("read_effect") && text.contains("provenance"),
        "expected uncited read_effect provenance error:\n{text}"
    );

    // Fix fragment with citation, then add an unused template with uncited read_effect: none
    write_file(
        &tmp.path().join("cmis/fields/part.yaml"),
        r#"fields:
  - name: ok_field
    offset: 0
    size_bytes: 1
    type: u8
    access: ro
    read_effect: none
    read_effect_scope: field
    read_effect_provenance: "CMIS 5.3 Table 8-2"
"#,
    );
    write_file(
        &tmp.path().join("cmis/_index.yaml"),
        r#"schema: openxcvr.schema_index.v1
kind: memory_map
includes:
  - page.yaml
templates:
  unused_bad:
    access: ro
    read_effect: none
"#,
    );
    let out = run_validate(tmp.path(), &[]);
    let text = combined_output(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(
        text.contains("unused_bad") && text.contains("read_effect none requires nonempty"),
        "expected unused template read_effect error:\n{text}"
    );
}

// ---------------------------------------------------------------------------
// Cross-family revision checks (page.v1 / page.v2 across CMIS, SFF-8636, SFF-8472)
// ---------------------------------------------------------------------------

#[test]
fn cross_family_revisions_accepted_when_valid_and_rejected_when_foreign() {
    let tmp = TempDir::new().expect("tempdir");

    // SFF-8636: valid "2.11" passes, foreign CMIS "5.3" fails
    let s86 = tmp.path().join("sff8636-ok");
    write_file(
        &s86.join("sff-8636/page.yaml"),
        r#"schema: openxcvr.page.v2
kind: page
id: S86
title: S86
page_address: lower
size_bytes: 1
spec: { id: sff-8636 }
fields:
  - name: status
    offset: 0
    size_bytes: 1
    type: u8
    since: "2.11"
"#,
    );
    let out = run_validate(&s86, &[]);
    assert!(out.status.success(), "{}", combined_output(&out));

    let s86_bad = tmp.path().join("sff8636-bad");
    write_file(
        &s86_bad.join("sff-8636/page.yaml"),
        r#"schema: openxcvr.page.v2
kind: page
id: S86Bad
title: S86Bad
page_address: lower
size_bytes: 1
spec: { id: sff-8636 }
fields:
  - name: status
    offset: 0
    size_bytes: 1
    type: u8
    since: "5.3"
"#,
    );
    let out = run_validate(&s86_bad, &[]);
    let text = combined_output(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("invalid rev string"), "{text}");

    // SFF-8472 with field_includes fragment: valid "12.5" passes, foreign "5.3" fails
    let s84 = tmp.path().join("sff8472-frag");
    write_file(
        &s84.join("sff-8472/page.yaml"),
        r#"schema: openxcvr.page.v2
kind: page
id: S84
title: S84
page_address: A2h
size_bytes: 256
spec: { id: sff-8472 }
field_includes: [frag.yaml]
"#,
    );
    write_file(
        &s84.join("sff-8472/frag.yaml"),
        r#"fields:
  - name: status
    offset: 0
    size_bytes: 1
    type: u8
    since: "12.5"
"#,
    );
    let out = run_validate(&s84, &[]);
    assert!(out.status.success(), "{}", combined_output(&out));

    write_file(
        &s84.join("sff-8472/frag.yaml"),
        r#"fields:
  - name: status
    offset: 0
    size_bytes: 1
    type: u8
    since: "5.3"
"#,
    );
    let out = run_validate(&s84, &[]);
    let text = combined_output(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("invalid rev string"), "{text}");

    // CMIS: foreign SFF-8472 rev "12.5" fails
    let cmis_bad = tmp.path().join("cmis-bad");
    write_file(
        &cmis_bad.join("cmis/page.yaml"),
        r#"schema: openxcvr.page.v2
kind: page
id: CmisBad
title: CmisBad
page_address: lower
size_bytes: 1
spec: { id: cmis }
fields:
  - name: status
    offset: 0
    size_bytes: 1
    type: u8
    since: "12.5"
"#,
    );
    let out = run_validate(&cmis_bad, &[]);
    let text = combined_output(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("invalid rev string"), "{text}");
}

// ---------------------------------------------------------------------------
// Unified vocabulary & area structural validation
// ---------------------------------------------------------------------------

const MINIMAL_UNIFIED_VOCAB: &str = r#"schema: openxcvr.unified_vocabulary.v1
kind: unified_vocabulary
id: unified
title: Unified transceiver concepts
units:
  - name: C
    dimension: temperature
    description: Degrees Celsius.
operations:
  - name: scale
    roles: [value, scale]
    description: The value operand times the factor.
enumerations:
  - name: form_factor
    description: Module form factor.
    values:
      - name: sfp_sff8472
        code: 1
        description: SFF-8024 identifier 0x03.
areas:
  - name: identity
    code: 1
    call: identity
    description: Module identity.
"#;

const MINIMAL_UNIFIED_AREA: &str = r#"schema: openxcvr.unified_area.v1
kind: unified_area
area: identity
concepts:
  - name: vendor_name
    code: 1
    cardinality: module
    kind: text
    description: Vendor name with trailing pad spaces removed.
"#;

#[test]
fn unified_real_tree_and_structural_rules() {
    let real_unified = load_unified_schemas(&repo_root().join("schemas/unified"))
        .expect("load real schemas/unified");
    validate_unified_schemas_structure(&real_unified)
        .expect("real schemas/unified should satisfy structural validation");

    // Minimal valid unified tree passes CLI
    let tmp = TempDir::new().expect("tempdir");
    let ok_root = tmp.path().join("ok");
    write_file(
        &ok_root.join("unified/vocabulary.yaml"),
        MINIMAL_UNIFIED_VOCAB,
    );
    write_file(&ok_root.join("unified/identity.yaml"), MINIMAL_UNIFIED_AREA);
    let out = run_validate(&ok_root, &[]);
    assert!(out.status.success(), "{}", combined_output(&out));

    // Reject unit on text concept
    let bad_unit = tmp.path().join("bad-unit");
    write_file(
        &bad_unit.join("unified/vocabulary.yaml"),
        MINIMAL_UNIFIED_VOCAB,
    );
    write_file(
        &bad_unit.join("unified/identity.yaml"),
        r#"schema: openxcvr.unified_area.v1
kind: unified_area
area: identity
concepts:
  - name: vendor_name
    cardinality: module
    kind: text
    unit: C
    description: Bad unit on text concept.
"#,
    );
    let out = run_validate(&bad_unit, &[]);
    assert_eq!(out.status.code(), Some(1), "{}", combined_output(&out));

    // Reject reserved enum value 'none'
    let bad_none = tmp.path().join("bad-none");
    write_file(
        &bad_none.join("unified/vocabulary.yaml"),
        &MINIMAL_UNIFIED_VOCAB.replace("sfp_sff8472", "none"),
    );
    write_file(
        &bad_none.join("unified/identity.yaml"),
        MINIMAL_UNIFIED_AREA,
    );
    let out = run_validate(&bad_none, &[]);
    let text = combined_output(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("none"), "{text}");

    // Reject nested record
    let bad_nested = tmp.path().join("bad-nested");
    write_file(
        &bad_nested.join("unified/vocabulary.yaml"),
        MINIMAL_UNIFIED_VOCAB,
    );
    write_file(
        &bad_nested.join("unified/identity.yaml"),
        r#"schema: openxcvr.unified_area.v1
kind: unified_area
area: identity
concepts:
  - name: outer
    cardinality: module
    kind: record
    description: Outer record.
    members:
      - name: inner
        kind: record
        description: Nested record forbidden.
        members:
          - name: leaf
            kind: text
            description: Leaf.
"#,
    );
    let out = run_validate(&bad_nested, &[]);
    let text = combined_output(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("record"), "{text}");

    // Reject undeclared area
    let bad_area = tmp.path().join("bad-area");
    write_file(
        &bad_area.join("unified/vocabulary.yaml"),
        MINIMAL_UNIFIED_VOCAB,
    );
    write_file(
        &bad_area.join("unified/other.yaml"),
        &MINIMAL_UNIFIED_AREA.replace("area: identity", "area: undeclared_area"),
    );
    let out = run_validate(&bad_area, &[]);
    let text = combined_output(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("undeclared"), "{text}");

    // Reject non-snake_case concept name
    let bad_snake = tmp.path().join("bad-snake");
    write_file(
        &bad_snake.join("unified/vocabulary.yaml"),
        MINIMAL_UNIFIED_VOCAB,
    );
    write_file(
        &bad_snake.join("unified/identity.yaml"),
        &MINIMAL_UNIFIED_AREA.replace("vendor_name", "VendorName"),
    );
    let out = run_validate(&bad_snake, &[]);
    let text = combined_output(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("snake_case"), "{text}");
}

// ---------------------------------------------------------------------------
// Combined CLI error paths (malformed YAML, unknown key, enum_ref, missing include, bad tag, strict gaps)
// ---------------------------------------------------------------------------

#[test]
fn cli_rejects_malformed_unknown_key_enum_ref_missing_include_bad_tag_and_strict_gaps() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    let page = root.join("page.yaml");

    for (source, expected) in [
        (
            "schema: openxcvr.page.v2\nfields: [\n".to_string(),
            "failed to parse",
        ),
        (MINIMAL_PAGE_V2.replace("    since:", "    sincs:"), "sincs"),
        (
            MINIMAL_PAGE_V2.replace("    since:", "    enum_ref: Missing\n    since:"),
            "unknown enum_ref Missing",
        ),
    ] {
        write_file(&page, &source);
        let out = run_validate(root, &[]);
        let text = combined_output(&out);
        assert_eq!(out.status.code(), Some(1), "{text}");
        assert!(text.contains(expected), "expected {expected:?} in:\n{text}");
    }

    // Valid page with 1-byte gap -> non-fatal under --gaps, fatal under --gaps --strict, ok under --units --strict
    write_file(&page, MINIMAL_PAGE_V2);
    let out = run_validate(root, &["--units", "--strict"]);
    let text = combined_output(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("unit advisory(ies)"), "{text}");

    let out = run_validate(root, &["--gaps"]);
    let text = combined_output(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("warning(s) (non-fatal"), "{text}");

    let out = run_validate(root, &["--gaps", "--strict"]);
    let text = combined_output(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(
        text.contains("FAIL") && text.contains("byte(s) with no covering field"),
        "{text}"
    );

    // Missing include in _index.yaml
    write_file(
        &root.join("_index.yaml"),
        "schema: openxcvr.schema_index.v1\nkind: memory_map\nincludes: [missing.yaml]\n",
    );
    let out = run_validate(root, &[]);
    let text = combined_output(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("includes entry is missing"), "{text}");
    fs::remove_file(root.join("_index.yaml")).expect("rm index");

    // Invalid LegacyRouting tag in enum
    write_file(
        &root.join("identifier.yaml"),
        r#"schema: openxcvr.enum.v2
kind: enum
id: Identifier
title: Identifier
entries:
  - name: A
    value: 1
    tags: [LegacyRouting::unknown]
"#,
    );
    let out = run_validate(root, &[]);
    let text = combined_output(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("invalid LegacyRouting tag"), "{text}");
}

// ---------------------------------------------------------------------------
// --volatility flag parsing, structure checks, and opt-in semantics
// ---------------------------------------------------------------------------

#[test]
fn volatility_flag_parsing_rejects_empty_unknown_and_unions_repeated_flags() {
    assert!(parse_volatility_flags(&[]).expect("empty").is_empty());
    assert!(parse_volatility_flags(&["".to_string()])
        .unwrap_err()
        .to_string()
        .contains("names no family"));
    assert!(parse_volatility_flags(&["   ".to_string()])
        .unwrap_err()
        .to_string()
        .contains("names no family"));
    assert!(parse_volatility_flags(&[",,,".to_string()])
        .unwrap_err()
        .to_string()
        .contains("names no family"));
    assert!(parse_volatility_flags(&["cmis,bogus".to_string()])
        .unwrap_err()
        .to_string()
        .contains("unknown volatility family"));
    assert_eq!(
        parse_volatility_flags(&["cmis".to_string(), "sff-8636,cmis".to_string()]).expect("union"),
        vec!["cmis".to_string(), "sff-8636".to_string()]
    );

    // Bare --volatility without `=` rejected by clap
    let out = run_validate(&repo_root().join("schemas"), &["--volatility"]);
    assert!(!out.status.success());
}

#[test]
fn volatility_structure_checks_conflicting_templates_duplicate_includes_and_missing_markings() {
    let tmp = TempDir::new().expect("tempdir");
    let schemas = tmp.path().join("schemas");

    // Clean 1-byte CMIS tree
    write_file(
        &schemas.join("cmis/_index.yaml"),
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
        &schemas.join("cmis/lower.yaml"),
        r#"schema: openxcvr.page.v1
kind: page
id: Lower
title: Lower
page_address: lower
size_bytes: 1
spec:
  id: cmis
  revision: "5.3"
field_includes:
  - fields/part.yaml
"#,
    );
    write_file(
        &schemas.join("cmis/fields/part.yaml"),
        r#"fields:
  - name: id_byte
    offset: 0
    size_bytes: 1
    type: u8
    access: ro
    flags:
      is_dynamic: false
    read_effect: none
    read_effect_scope: field
    read_effect_provenance: "CMIS 5.3 Table 8-2"
"#,
    );

    // Clean tree passes with --volatility=cmis
    let out = run_validate(&schemas, &["--volatility=cmis"]);
    assert!(out.status.success(), "{}", combined_output(&out));

    // Removing access passes default validate, fails --volatility=cmis
    write_file(
        &schemas.join("cmis/fields/part.yaml"),
        r#"fields:
  - name: id_byte
    offset: 0
    size_bytes: 1
    type: u8
    flags:
      is_dynamic: false
"#,
    );
    let out_default = run_validate(&schemas, &[]);
    assert!(
        out_default.status.success(),
        "{}",
        combined_output(&out_default)
    );
    let out_vol = run_validate(&schemas, &["--volatility=cmis"]);
    let text_vol = combined_output(&out_vol);
    assert_eq!(out_vol.status.code(), Some(1), "{text_vol}");
    assert!(text_vol.contains("missing access marking"), "{text_vol}");

    // Duplicate includes entry fails validate_volatility_structure
    write_file(
        &schemas.join("cmis/_index.yaml"),
        r#"schema: openxcvr.schema_index.v1
kind: memory_map
spec:
  id: cmis
  revision: "5.3"
includes:
  - lower.yaml
  - lower.yaml
"#,
    );
    let err =
        validate_volatility_structure(&schemas, "cmis").expect_err("duplicate include must fail");
    assert!(err.to_string().contains("duplicated include"), "{err:#}");

    // Conflicting template definition between imported index and family index fails
    write_file(
        &schemas.join("shared/_index.yaml"),
        r#"schema: openxcvr.schema_index.v1
kind: memory_map
templates:
  shared_ro:
    access: ro
    flags:
      is_dynamic: false
"#,
    );
    write_file(
        &schemas.join("cmis/_index.yaml"),
        r#"schema: openxcvr.schema_index.v1
kind: memory_map
spec:
  id: cmis
  revision: "5.3"
imports:
  - ../shared/_index.yaml
includes:
  - lower.yaml
templates:
  shared_ro:
    access: rw
    flags:
      is_dynamic: true
"#,
    );
    let err = validate_volatility_structure(&schemas, "cmis")
        .expect_err("conflicting template must fail");
    assert!(err.to_string().contains("conflicting_templates"), "{err:#}");

    // Also verify SchemaCensus::validate_structural reports zero warnings on clean tree
    let census = validate_schema_vocabulary(&repo_root().join("schemas")).expect("census");
    let report = census.validate_structural(
        &repo_root().join("schemas"),
        StructuralOptions {
            strict: true,
            report_gaps: false,
            report_units: false,
        },
    );
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert!(report.enum_count >= 86);
}
