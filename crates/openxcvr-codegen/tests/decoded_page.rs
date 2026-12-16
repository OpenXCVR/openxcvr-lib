//! Decoded-page lowering and checked C preflight on synthetic inputs.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use openxcvr_codegen::emitters::{
    c::CEmitter, csharp::CSharpEmitter, go::GoEmitter, java::JavaEmitter, openapi::OpenApiEmitter,
    php::PhpEmitter, python::PythonEmitter, rust::RustEmitter, typescript::TypeScriptEmitter,
    Emitter,
};
use openxcvr_codegen::ir::checked::plan_checked_c_page;
use openxcvr_codegen::ir::decoded_page::{DecodedField, DecodedPage};
use openxcvr_codegen::ir::pages::{FieldType, PageSchema};
use openxcvr_codegen::ir::version::Rev;
use openxcvr_codegen::parser::pages::parse_page_schema;

const FIELDS: &str = r#"  - name: status_bits
    type: u4
    access: rw
    offset_expr: 131 + (lane - 2) / 2
    bit_offset_expr: 4 * ((lane - 2) % 2)
    instances: {index: lane, start: 2, end: 4}
  - { name: ready, type: bool, offset: 143, bit_offset: 1, access: ro }
  - { name: word, type: u16be, offset: 149 }
  - { name: hidden, type: u8, offset: 155, access: rw, emit_value: false }
"#;

fn page_yaml(id: &str, extra: &str, fields: &str) -> String {
    format!("schema: openxcvr.page.v2\nkind: page\nid: {id}\ntitle: T\npage_address: 01h\nsize_bytes: 128\n{extra}fields:\n{fields}")
}

fn synthetic_page() -> PageSchema {
    parse_page_schema(&page_yaml("SyntheticPage", "", FIELDS)).unwrap()
}

fn make_index(dir: &Path, page_files: &[&str]) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("_index.yaml"),
        format!(
            "kind: memory_map\nincludes: [dummy.yaml, {}]\n",
            page_files.join(", ")
        ),
    )
    .unwrap();
    fs::write(dir.join("dummy.yaml"), "schema: openxcvr.enum.v2\nkind: enum\nid: DummyEnum\ntitle: Dummy\nentries:\n  - { value: 0, name: zero }\n").unwrap();
}

fn generate(dir: &Path, spec: &str, lang: &str, out: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_openxcvr-codegen"))
        .args(["generate", "--schemas"])
        .arg(dir)
        .args(["--spec", spec, "--lang", lang, "--out"])
        .arg(out)
        .output()
        .unwrap()
}

#[test]
fn lowers_flat_and_page_relative_positions_and_wire_shapes() {
    let mut schema = synthetic_page();
    let upper = DecodedPage::new(&schema);
    let scalar = upper
        .value_fields()
        .find(|f| f.source.name == "word")
        .unwrap();
    assert_eq!(scalar.wire.ty, &FieldType::U16Be);
    assert_eq!(scalar.wire.bit_width, 16);
    assert_eq!(scalar.wire.payload_bytes(), 2);
    assert_eq!(scalar.scalar_position().unwrap().flat_byte, 149);
    assert_eq!(scalar.scalar_position().unwrap().byte, 21);
    assert_eq!(scalar.scalar_position().unwrap().at_slice_start().byte, 0);

    // The same recorded address in a 256-byte window needs no rebasing.
    schema.size_bytes = Some(256);
    let full = DecodedPage::new(&schema);
    let scalar = full
        .value_fields()
        .find(|f| f.source.name == "word")
        .unwrap();
    assert_eq!(full.base, 0);
    assert_eq!(scalar.scalar_position().unwrap().byte, 149);
}

#[test]
fn lowers_instance_bounds_expressions_and_setter_guards() {
    let schema = synthetic_page();
    let page = DecodedPage::new(&schema);
    let lanes = page.value_fields().next().unwrap();
    assert_eq!(lanes.wire.packed_bits(), 4);
    assert_eq!(lanes.wire.declared_bit_width, None);
    let inst = lanes.instances.unwrap();
    assert_eq!(
        (inst.index, inst.start, inst.end, inst.count()),
        ("lane", 2, 4, 3)
    );
    assert!(lanes.scalar_position().is_none());
    assert_eq!(lanes.byte.expression, Some("131 + (lane - 2) / 2"));
    let positions: Vec<_> = inst
        .indices()
        .map(|i| {
            let pos = lanes.instance_position(i).unwrap();
            let setter = lanes.instance_setter_position(i).unwrap();
            assert_eq!((pos.byte, pos.bit), (setter.byte, setter.bit));
            (pos.flat_byte, pos.byte, pos.bit_offset())
        })
        .collect();
    assert_eq!(positions, [(131, 3, 0), (131, 3, 4), (132, 4, 0)]);
    assert!(lanes.instance_setter_position(1).is_none());
    assert!(lanes.instance_setter_position(5).is_none());
    assert!(lanes.scalar_setter_position().is_none());

    let ready = page
        .value_fields()
        .find(|f| f.source.name == "ready")
        .unwrap();
    assert_eq!(ready.scalar_position().unwrap().bit_offset(), 1);
    assert!(ready.scalar_setter_position().is_none());
    assert!(page.value_fields().all(|f| f.source.name != "hidden"));
    assert!(!DecodedField::new(&schema.fields[3], page.base).setter_eligible);

    let mut malformed = schema.fields[0].clone();
    for expr in ["unknown + 1", "127", "1 / 0"] {
        malformed.offset_expr = Some(expr.into());
        assert!(DecodedField::new(&malformed, page.base)
            .instance_setter_position(2)
            .is_none());
    }
    malformed.offset_expr = Some("131".into());
    malformed.bit_offset_expr = Some("-1".into());
    assert!(DecodedField::new(&malformed, page.base)
        .instance_setter_position(2)
        .is_none());
}

#[test]
fn all_emitters_use_the_lowered_field_shape() {
    let schema = synthetic_page();
    let cases: &[(&str, &dyn Emitter, &str, &str, &str)] = &[
        (
            "Rust",
            &RustEmitter,
            "(buf[3] >> 4) & 0x0f",
            "set_status_bits",
            "set_ready",
        ),
        (
            "Python",
            &PythonEmitter,
            "(buf[3] >> 4) & 0xF",
            "set_status_bits",
            "set_ready",
        ),
        (
            "Go",
            &GoEmitter,
            "(buf[3] >> 4) & 0xF",
            "SetSyntheticPageStatusBits",
            "SetSyntheticPageReady",
        ),
        (
            "PHP",
            &PhpEmitter,
            "(ord($buf[3]) >> 4) & 0xF",
            "setStatusBits",
            "setReady",
        ),
        (
            "TypeScript",
            &TypeScriptEmitter,
            "(buf[3] >> 4) & 0xF",
            "setSyntheticPageStatusBits",
            "setSyntheticPageReady",
        ),
        (
            "Java",
            &JavaEmitter,
            "(buf[3] & 0xFF) >> 4",
            "setStatusBits",
            "setReady",
        ),
        (
            "C#",
            &CSharpEmitter,
            "(buf[3] >> 4) & 0xF",
            "SetStatusBits",
            "SetReady",
        ),
    ];
    for (lang, emitter, extraction, writable, read_only) in cases {
        let code = emitter.emit_page(&schema);
        assert!(
            code.contains(extraction),
            "{lang}: missing {extraction}:\n{code}"
        );
        assert!(
            code.contains(writable),
            "{lang}: missing {writable}:\n{code}"
        );
        assert!(
            !code.contains(read_only),
            "{lang}: unexpected {read_only}:\n{code}"
        );
    }
    let c = CEmitter.emit_page_source(&schema, "pages/synthetic_page.h");
    assert!(c.contains("out->status_bits[1] = (uint8_t)((buf[3] >> 4) & 0xFu);"));
    assert!(c.contains("out->status_bits[2] = (uint8_t)((buf[4] >> 0) & 0xFu);"));

    let api: serde_json::Value = serde_json::from_str(&OpenApiEmitter.emit_page(&schema)).unwrap();
    let status = &api["properties"]["status_bits"];
    assert_eq!(status["minItems"], 3);
    assert_eq!(status["maxItems"], 3);
    assert_eq!(status["items"]["maximum"], 15);
    assert!(api["properties"].get("hidden").is_none());

    let tmp = tempfile::tempdir().unwrap();
    let cmis = tmp.path().join("schemas/cmis");
    make_index(&cmis, &["synthetic.yaml"]);
    fs::write(
        cmis.join("synthetic.yaml"),
        page_yaml("SyntheticPage", "", FIELDS),
    )
    .unwrap();
    let out = tmp.path().join("reference");
    let output = generate(&tmp.path().join("schemas"), "cmis", "markdown", &out);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let md = fs::read_to_string(out.join("cmis/pages/synthetic_page.md")).unwrap();
    assert!(md.contains("`status_bits` ×3 (`lane` 2–4) | `131 + (lane - 2) / 2` | `4 * ((lane - 2) % 2)` | 4 | `u4`"));
    assert!(md.contains("`word` | 149 | — | 16 | `u16be`"));
}

#[test]
fn checked_members_use_distinct_offsets_from_each_revision_view() {
    let schema = parse_page_schema(&page_yaml(
        "RelocatedValue",
        "checked_c: true\n",
        r#"  - { name: legacy, type: u8, offset: 130, until: "5.0" }
  - { name: current, type: u8, offset: 147, since: "5.0" }
"#,
    ))
    .unwrap();
    let plan = plan_checked_c_page(&schema).unwrap();
    let old = &plan.revisions[&Rev::V4_0].fields;
    let current = &plan.revisions[&Rev::V5_0].fields;
    assert_eq!(plan.members[0].original_name, "legacy");
    assert_eq!(plan.members[1].original_name, "current");
    assert!(old[1].is_none() && current[0].is_none());
    for (field, expected) in [
        (old[0].as_ref().unwrap(), 2),
        (current[1].as_ref().unwrap(), 19),
    ] {
        assert_eq!(
            DecodedField::new(field, 128)
                .scalar_position()
                .unwrap()
                .byte,
            expected
        );
    }
}

#[test]
fn marker_failure_precedes_writes_even_with_a_ready_selected_page() {
    let tmp = tempfile::tempdir().unwrap();
    let schemas = tmp.path().join("schemas");
    let cmis = schemas.join("cmis");
    make_index(&cmis, &["good.yaml", "bad.yaml"]);
    fs::write(
        cmis.join("good.yaml"),
        page_yaml("MarkerOnlyGood", "checked_c: true\n", FIELDS),
    )
    .unwrap();
    let bad_fields = r#"  - name: grows
    offset: 151
    type: u8
    changed_in:
      - { rev: "5.0", type: u16be }
"#;
    let bad_path = cmis.join("bad.yaml");
    fs::write(
        &bad_path,
        page_yaml("MarkerOnlyBad", "checked_c: true\n", bad_fields),
    )
    .unwrap();
    let out = tmp.path().join("out");
    let rejected = generate(&schemas, "cmis", "c", &out);
    assert!(!rejected.status.success());
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(
        stderr.contains("MarkerOnlyBad.grows revision 5.0"),
        "{stderr}"
    );
    assert!(!out.exists(), "C preflight created outputs before refusal");

    // The same field is fine for raw C; omitting the marker leaves it out
    // of checked generation. A different page ID still opts in by marker.
    fs::write(bad_path, page_yaml("MarkerOnlyBad", "", bad_fields)).unwrap();
    let accepted = generate(&schemas, "cmis", "c", &out);
    assert!(
        accepted.status.success(),
        "{}",
        String::from_utf8_lossy(&accepted.stderr)
    );
    assert!(out.join("pages/marker_only_good_revision.h").is_file());
    assert!(out.join("pages/marker_only_bad.h").is_file());
    assert!(!out.join("pages/marker_only_bad_revision.h").exists());
}

#[test]
fn versioned_sff_pages_keep_supported_output_and_report_skips() {
    for (spec, rev) in [("sff-8636", "2.0"), ("sff-8472", "12.5")] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(spec);
        make_index(&dir, &["good.yaml", "bad.yaml", "unversioned.yaml"]);
        let identity = format!("spec: {{ id: {spec} }}\n");
        let inputs = [
            ("good.yaml", "SffGood", format!("  - {{ name: appears, offset: 131, type: u8, since: \"{rev}\" }}\n")),
            ("bad.yaml", "SffBad", format!("  - name: grows\n    offset: 131\n    type: u8\n    changed_in:\n      - {{ rev: \"{rev}\", type: u16be }}\n")),
            ("unversioned.yaml", "SffUnversioned", "  - { name: steady, offset: 131, type: u8 }\n".to_owned()),
        ];
        for (path, id, fields) in inputs {
            fs::write(dir.join(path), page_yaml(id, &identity, &fields)).unwrap();
        }
        let out = tmp.path().join("out");
        let output = generate(tmp.path(), spec, "c", &out);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert!(
            stderr.contains(&format!(
                "checked C page skipped (SffBad): SffBad.grows revision {rev}"
            )),
            "{stderr}"
        );
        let pages: PathBuf = out.join("pages");
        assert!(pages.join("sff_good_revision.h").is_file());
        assert!(pages.join("sff_bad.h").is_file());
        assert!(!pages.join("sff_bad_revision.h").exists());
        assert!(pages.join("sff_unversioned.h").is_file());
        assert!(!pages.join("sff_unversioned_revision.h").exists());
    }
}

#[test]
fn checked_lower_page_without_size_bytes_defaults_to_128_bytes() {
    let yaml = r#"schema: openxcvr.page.v2
kind: page
id: LowerCheckedDefault
title: Lower Checked Default
page_address: lower
checked_c: true
fields:
  - { name: head_flag, offset: 2, type: u8 }
  - { name: tail_flag, offset: 127, type: u8, since: "5.0" }
"#;
    let schema = parse_page_schema(yaml).unwrap();
    let out = openxcvr_codegen::emitters::c::revision::plan_checked_page(
        &schema,
        "pages/lower_checked_default_revision.h",
    )
    .unwrap();
    assert!(
        out.source.contains("len < 128"),
        "expected 128-byte lower page length check, got:\n{}",
        out.source
    );
    assert!(
        !out.source.contains("len < 256"),
        "lower page with omitted size_bytes must not require 256 bytes"
    );

    let oob_yaml = r#"schema: openxcvr.page.v2
kind: page
id: LowerCheckedOob
title: Lower Checked Oob
page_address: lower
checked_c: true
fields:
  - { name: past_lower, offset: 128, type: u8 }
"#;
    let oob = parse_page_schema(oob_yaml).unwrap();
    let err = openxcvr_codegen::emitters::c::revision::plan_checked_page(
        &oob,
        "pages/lower_checked_oob_revision.h",
    )
    .unwrap_err();
    assert!(err.contains("128-byte page"), "unexpected error: {err}");
}

#[test]
fn supplement_and_nospec_runs_exclude_checked_cmis_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let schemas = tmp.path().join("schemas");
    let cmis = schemas.join("cmis");
    make_index(&cmis, &["checked.yaml"]);
    fs::write(
        cmis.join("checked.yaml"),
        page_yaml("CheckedPage", "checked_c: true\n", FIELDS),
    )
    .unwrap();

    // No-spec run (spec omitted): checked C emission is skipped even for checked_c: true.
    let out_nospec = tmp.path().join("out-nospec");
    let status_nospec = std::process::Command::new(env!("CARGO_BIN_EXE_openxcvr-codegen"))
        .args([
            "generate",
            "--schemas",
            schemas.to_str().unwrap(),
            "--lang",
            "c",
            "--out",
            out_nospec.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        status_nospec.status.success(),
        "{}",
        String::from_utf8_lossy(&status_nospec.stderr)
    );
    assert!(out_nospec.join("pages/checked_page.h").is_file());
    assert!(!out_nospec.join("pages/checked_page_revision.h").exists());

    // Supplement spec importing the checked CMIS page: also excluded from checked C.
    let supp = schemas.join("c-cmis-1.5");
    fs::create_dir_all(&supp).unwrap();
    fs::write(
        supp.join("_index.yaml"),
        "schema: openxcvr.schema_index.v1\nspec:\n  id: c-cmis-1.5\n  title: Synthetic C-CMIS\n  revision: \"01.5\"\nimports:\n  - ../cmis/_index.yaml\nkind: memory_map\nincludes: []\n",
    )
    .unwrap();
    let out_supp = tmp.path().join("out-supp");
    let status_supp = generate(&schemas, "c-cmis-1.5", "c", &out_supp);
    assert!(
        status_supp.status.success(),
        "{}",
        String::from_utf8_lossy(&status_supp.stderr)
    );
    assert!(!out_supp.join("pages/checked_page_revision.h").exists());
}
