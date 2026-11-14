//! The unified vocabulary and the family binding keys parse into the IR.
//!
//! Real documents under `schemas/unified/` load through the production
//! loader. Synthetic page and enumeration documents cover both `provides`
//! forms, `unified: <value>`, `unified: none`, and `factor`, and show that
//! an omitted key stays absent. A metadata template that carries `provides`
//! is rejected; a field row's own binding survives revision resolution and
//! is not a `changed_in` key.

use std::path::PathBuf;

use openxcvr_codegen::ir::enums::UnifiedCounterpart;
use openxcvr_codegen::ir::pages::{FieldType, Provides};
use openxcvr_codegen::ir::version::{resolve_field_for_rev, Rev};
use openxcvr_codegen::parser::enums::load_enum_schema;
use openxcvr_codegen::parser::pages::load_page_schema;
use openxcvr_codegen::parser::unified::load_unified_schemas;

fn unified_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/unified")
}

#[test]
fn real_unified_documents_load() {
    let loaded = load_unified_schemas(&unified_dir()).expect("schemas/unified loads");
    assert_eq!(loaded.vocabulary.schema, "openxcvr.unified_vocabulary.v1");
    assert_eq!(loaded.vocabulary.id, "unified");
    let form_factor = loaded
        .vocabulary
        .enumerations
        .iter()
        .find(|enumeration| enumeration.name == "form_factor")
        .expect("form_factor enumeration");
    assert_eq!(form_factor.values.len(), 17, "form_factor value census");

    assert_eq!(loaded.areas.len(), 1, "identity is the only area file");
    let identity = &loaded.areas[0];
    assert_eq!(identity.area, "identity");
    assert_eq!(identity.concepts.len(), 8, "eight identity concepts");
    let date_code = identity
        .concepts
        .iter()
        .find(|concept| concept.name == "date_code")
        .expect("date_code");
    assert_eq!(date_code.kind, "record");
    let members: Vec<_> = date_code
        .members
        .as_ref()
        .expect("date_code members")
        .iter()
        .map(|member| member.name.as_str())
        .collect();
    assert_eq!(members, ["year", "month", "day", "lot"]);

    let vendor_name = identity
        .concepts
        .iter()
        .find(|concept| concept.name == "vendor_name")
        .expect("vendor_name");
    assert!(vendor_name.unit.is_none());
    assert!(vendor_name.enumeration.is_none());
    assert!(vendor_name.members.is_none());
    assert!(vendor_name.list.is_none());
    assert!(vendor_name.composite.is_none());
    let year = &date_code.members.as_ref().expect("members")[0];
    assert!(
        year.cardinality.is_none(),
        "a record member does not repeat cardinality"
    );
}

#[test]
fn provides_parses_both_forms_and_absent_stays_absent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let page = dir.path().join("page.yaml");
    std::fs::write(
        &page,
        "schema: openxcvr.page.v1\nkind: page\nid: P\ntitle: P\npage_address: 00h\nfields:\n  - name: plain\n    offset: 0\n    size_bytes: 1\n    type: u8\n  - name: optical_power_tx\n    offset: 1\n    size_bytes: 1\n    type: u8\n    provides: tx_power\n  - name: length_om3_base\n    offset: 2\n    size_bytes: 1\n    type: u8\n    provides:\n      concept: reach.om3\n      role: value\n",
    )
    .expect("write page");

    let schema = load_page_schema(&page).expect("page with provides loads");
    assert!(schema.fields[0].provides.is_none());
    assert_eq!(
        schema.fields[1].provides,
        Some(Provides::Concept("tx_power".to_string()))
    );
    assert_eq!(
        schema.fields[2].provides,
        Some(Provides::Operand {
            concept: "reach.om3".to_string(),
            role: "value".to_string(),
        })
    );
}

#[test]
fn metadata_template_carrying_provides_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let page = dir.path().join("page.yaml");
    std::fs::write(
        &page,
        "schema: openxcvr.page.v1\nkind: page\nid: P\ntitle: P\npage_address: 00h\nfields:\n  - name: f\n    offset: 0\n    size_bytes: 1\n    type: u8\n    template: base\n",
    )
    .expect("write page");
    let control = "kind: memory_map\ntemplates:\n  base:\n    access: ro\n";
    std::fs::write(dir.path().join("_index.yaml"), control).expect("write control index");
    let schema =
        load_page_schema(&page).expect("control must load: the same template without provides");
    assert!(schema.fields[0].provides.is_none());

    let bad = control.replace(
        "    access: ro\n",
        "    access: ro\n    provides: tx_power\n",
    );
    assert_ne!(control, bad);
    std::fs::write(dir.path().join("_index.yaml"), bad).expect("write template");
    let err = load_page_schema(&page).expect_err("a metadata template must not carry provides");
    let msg = format!("{err:#}");
    assert!(msg.contains("provides"), "error must name provides: {msg}");
}

#[test]
fn provides_survives_resolve_field_for_rev() {
    let dir = tempfile::tempdir().expect("tempdir");
    let page = dir.path().join("page.yaml");
    std::fs::write(
        &page,
        "schema: openxcvr.page.v1\nkind: page\nid: P\ntitle: P\npage_address: 00h\nfields:\n  - name: resolved\n    offset: 2\n    size_bytes: 1\n    type: u8\n    provides:\n      concept: reach.om3\n      role: scale\n    changed_in:\n      - { rev: '5.0', type: u16be }\n",
    )
    .expect("write page");

    let schema = load_page_schema(&page).expect("field provides loads");
    let earlier = resolve_field_for_rev(&schema.fields[0], Rev::V4_0);
    assert_eq!(earlier.ty, FieldType::U8);
    assert_eq!(
        earlier.provides,
        Some(Provides::Operand {
            concept: "reach.om3".to_string(),
            role: "scale".to_string(),
        })
    );
    let later = resolve_field_for_rev(&schema.fields[0], Rev::V5_0);
    assert_eq!(later.ty, FieldType::U16Be);
    assert_eq!(later.provides, earlier.provides);
}

#[test]
fn provides_is_rejected_on_changed_in() {
    let dir = tempfile::tempdir().expect("tempdir");
    let page = dir.path().join("page.yaml");
    std::fs::write(
        &page,
        "schema: openxcvr.page.v2\nkind: page\nid: P\ntitle: P\npage_address: lower\nsize_bytes: 128\nfields:\n  - name: f\n    offset: 0\n    size_bytes: 1\n    type: u8\n    changed_in:\n      - rev: '5.0'\n        provides: tx_power\n",
    )
    .expect("write page");
    let err = load_page_schema(&page).expect_err("provides is not a changed_in key");
    let msg = format!("{err:#}");
    assert!(msg.contains("provides"), "error must name the key: {msg}");
}

#[test]
fn unified_value_none_and_factor_parse_and_absent_stays_absent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let enum_path = dir.path().join("enum.yaml");
    std::fs::write(
        &enum_path,
        "schema: openxcvr.enum.v2\nkind: enum\nid: E\ntitle: E\nentries:\n  - value: 1\n    name: times_10m\n    unified: times_10\n    factor: 10\n  - value: 2\n    name: unspecified\n    unified: none\n  - value: 3\n    name: plain\n",
    )
    .expect("write enum");

    let schema = load_enum_schema(&enum_path).expect("enum bindings load");
    assert_eq!(
        schema.entries[0].unified,
        Some(UnifiedCounterpart::Value("times_10".to_string()))
    );
    assert_eq!(schema.entries[0].factor, Some(10.0));
    assert_eq!(
        schema.entries[1].unified,
        Some(UnifiedCounterpart::None),
        "unified: none is distinct from an absent key"
    );
    assert!(schema.entries[1].factor.is_none());
    assert!(schema.entries[2].unified.is_none());
    assert!(schema.entries[2].factor.is_none());

    let cloned = schema.entries[0].clone();
    assert_eq!(cloned.unified, schema.entries[0].unified);
    assert_eq!(cloned.factor, schema.entries[0].factor);
}
