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

    let area = |name| {
        loaded
            .areas
            .iter()
            .find(|area| area.area == name)
            .unwrap_or_else(|| panic!("missing {name} area"))
    };
    let readings = area("readings");
    for (name, code, unit) in [
        ("laser_temperature_c", 53, "C"),
        ("tec_current_ma", 54, "mA"),
    ] {
        let concept = readings.concepts.iter().find(|c| c.name == name).unwrap();
        assert_eq!(concept.code, Some(code));
        assert_eq!(concept.kind, "quantity");
        assert_eq!(concept.cardinality.as_deref(), Some("module"));
        assert_eq!(concept.unit.as_deref(), Some(unit));
    }
    let health = area("health");
    assert_eq!(health.concepts.len(), readings.concepts.len());
    for record in &health.concepts {
        let name = record
            .reading
            .as_deref()
            .expect("health names the live reading");
        let reading = readings.concepts.iter().find(|c| c.name == name).unwrap();
        assert_eq!(record.cardinality, reading.cardinality);
        let members = record.members.as_deref().unwrap();
        assert_eq!(
            members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
            [
                "high_alarm",
                "low_alarm",
                "high_warning",
                "low_warning",
                "verdict",
                "tripped_bound"
            ]
        );
        assert!(members[..4]
            .iter()
            .all(|m| m.unit == reading.unit && m.cardinality.is_none()));
    }
    let identity = area("identity");
    let media = area("media");
    let media_concept = |name| {
        media
            .concepts
            .iter()
            .find(|concept| concept.name == name)
            .unwrap_or_else(|| panic!("missing {name} concept"))
    };
    let connector = media_concept("connector");
    assert_eq!(connector.name, "connector");
    assert_eq!(connector.code, Some(13));
    assert_eq!(connector.kind, "enumeration");
    assert_eq!(connector.cardinality.as_deref(), Some("module"));
    assert_eq!(connector.enumeration.as_deref(), Some("connector"));

    let reach = media_concept("reach");
    assert_eq!(
        (reach.name.as_str(), reach.code, reach.kind.as_str()),
        ("reach", Some(14), "record")
    );
    let reach_members = reach.members.as_deref().expect("reach members");
    let reach_member = |name| {
        reach_members
            .iter()
            .find(|member| member.name == name)
            .unwrap_or_else(|| panic!("missing reach.{name}"))
    };
    let om3 = reach_member("om3");
    let cable = reach_member("cable_additional");
    assert_eq!(
        (om3.name.as_str(), om3.code, om3.unit.as_deref()),
        ("om3", Some(15), Some("m"))
    );
    assert!(om3.composite.is_none());
    assert_eq!(
        (cable.name.as_str(), cable.code, cable.unit.as_deref()),
        ("cable_additional", Some(16), Some("m"))
    );
    let om5 = reach_member("om5");
    assert_eq!(
        (om5.name.as_str(), om5.code, om5.unit.as_deref()),
        ("om5", Some(26), Some("m"))
    );
    assert!(om5.composite.is_none());
    let composite = cable
        .composite
        .as_ref()
        .expect("cable length combines the fields");
    assert_eq!(composite.operation, "scale");
    assert_eq!(composite.roles, ["value", "scale"]);

    let power = media_concept("max_power_w");
    assert_eq!(
        (
            power.name.as_str(),
            power.code,
            power.kind.as_str(),
            power.unit.as_deref()
        ),
        ("max_power_w", Some(17), "quantity", Some("W"))
    );
    assert_eq!(power.cardinality.as_deref(), Some("module"));

    let wavelength = media_concept("wavelength_nm");
    assert_eq!(
        (
            wavelength.code,
            wavelength.kind.as_str(),
            wavelength.cardinality.as_deref(),
            wavelength.unit.as_deref()
        ),
        (Some(18), "quantity", Some("module"), Some("nm"))
    );
    assert!(loaded
        .vocabulary
        .units
        .iter()
        .any(|unit| unit.name == "nm" && unit.dimension == "length"));

    // Codes are ABI identities: these were never used before and stay fixed.
    for (name, code, kind) in [
        ("power_class", 312, "count"),
        ("media_technology", 313, "enumeration"),
        ("wavelength_tolerance_nm", 314, "quantity"),
        ("tx_cdr_supported", 315, "flag"),
        ("rx_cdr_supported", 316, "flag"),
        ("tx_cdr_bypass_supported", 317, "flag"),
        ("rx_cdr_bypass_supported", 318, "flag"),
    ] {
        let concept = media_concept(name);
        assert_eq!((concept.code, concept.kind.as_str()), (Some(code), kind));
        assert_eq!(concept.cardinality.as_deref(), Some("module"));
    }

    let media_type = media_concept("media_type");
    assert_eq!(
        (
            media_type.code,
            media_type.kind.as_str(),
            media_type.cardinality.as_deref(),
            media_type.enumeration.as_deref()
        ),
        (Some(19), "enumeration", Some("module"), Some("media_type"))
    );
    assert!(media_type.unit.is_none());
    let media_values = &loaded
        .vocabulary
        .enumerations
        .iter()
        .find(|e| e.name == "media_type")
        .expect("media_type enumeration")
        .values;
    for (name, code) in [
        ("optical_mmf", 1),
        ("optical_smf", 2),
        ("optical", 3),
        ("copper", 4),
        ("active_cable", 5),
        ("base_t", 6),
    ] {
        let value = media_values
            .iter()
            .find(|value| value.name == name)
            .unwrap_or_else(|| panic!("missing media_type.{name}"));
        assert_eq!(value.code, Some(code), "media_type.{name}");
    }

    let canonical = loaded
        .vocabulary
        .enumerations
        .iter()
        .find(|enumeration| enumeration.name == "connector")
        .expect("connector enumeration");
    let registry = load_enum_schema(&unified_dir().join("../sff-8024/connector-types.yaml"))
        .expect("shared connector enumeration");
    assert_eq!(registry.id, "Sff8024ConnectorType");
    let mut defined = Vec::new();
    for entry in registry.entries {
        let expected = match entry.value.as_single() {
            None | Some(0) => UnifiedCounterpart::None,
            Some(_) => {
                defined.push(entry.name.clone());
                UnifiedCounterpart::Value(entry.name.clone())
            }
        };
        assert_eq!(entry.unified, Some(expected), "{}", entry.name);
    }
    assert_eq!(defined.len(), 22, "SFF-8024 4.14 Table 4-3 defined kinds");
    assert!(canonical
        .values
        .iter()
        .map(|value| value.name.as_str())
        .eq(defined.iter().map(String::as_str)));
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
        Some(Provides::Mapping(Box::new(
            openxcvr_codegen::ir::pages::ProvidesMapping {
                concept: "reach.om3".to_string(),
                form: None,
                role: Some("value".to_string()),
                since: None,
                until: None,
                project_lane: None,
                instance: None,
                present_when: None,
                lsb_units: None,
                alternative: false,
                omit_raw: vec![],
                omit_if_storage_byte: None,
                count_offset: None,
                cmis_smf_length: None,
                enum_name_before: None,
                evidence: vec![],
            }
        )))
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
        Some(Provides::Mapping(Box::new(
            openxcvr_codegen::ir::pages::ProvidesMapping {
                concept: "reach.om3".to_string(),
                form: None,
                role: Some("scale".to_string()),
                since: None,
                until: None,
                project_lane: None,
                instance: None,
                present_when: None,
                lsb_units: None,
                alternative: false,
                omit_raw: vec![],
                omit_if_storage_byte: None,
                count_offset: None,
                cmis_smf_length: None,
                enum_name_before: None,
                evidence: vec![],
            }
        )))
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
