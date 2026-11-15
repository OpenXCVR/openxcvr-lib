//! The generator rejects unified bindings it cannot prove.
//!
//! Fixtures are YAML loaded through the real parsers and
//! [`page_catalog_info`]. Nothing here builds IR structs by hand.

use std::collections::BTreeMap;
use std::path::PathBuf;

use openxcvr_codegen::emitters::rust::catalog::{page_catalog_info, CatalogPageInfo};
use openxcvr_codegen::ir::enums::EnumSchema;
use openxcvr_codegen::ir::pages::PageSchema;
use openxcvr_codegen::parser::enums::load_enum_schema;
use openxcvr_codegen::parser::index::IndexLoader;
use openxcvr_codegen::parser::pages::load_page_schema;
use openxcvr_codegen::parser::unified::{load_unified_schemas, UnifiedSchemas};
use openxcvr_codegen::validator::{validate_unified_bindings, UnifiedFamilyInput};

const VOCABULARY: &str = r#"schema: openxcvr.unified_vocabulary.v1
kind: unified_vocabulary
id: unified
title: Test vocabulary
units:
  - { name: C, dimension: temperature, description: Degrees Celsius. }
  - { name: V, dimension: voltage, description: Volts. }
  - { name: mA, dimension: current, description: Milliamperes. }
  - { name: dBm, dimension: optical_power, description: Optical power in dBm. }
  - { name: mW, dimension: optical_power, description: Optical power in milliwatts. }
  - { name: W, dimension: electrical_power, description: Electrical power in watts. }
  - { name: nm, dimension: length, description: Nanometres. }
  - { name: m, dimension: length, description: Metres. }
operations:
  - name: scale
    roles: [value, scale]
    description: The value operand times the scale factor.
enumerations:
  - name: module_state
    description: Module state.
    values:
      - { name: ready, code: 1, description: Ready. }
      - { name: fault, code: 2, description: Fault. }
  - name: link_state
    description: Link state.
    values:
      - { name: down, code: 1, description: Down. }
      - { name: up, code: 2, description: Up. }
areas:
  - { name: readings, code: 1, call: readings, description: Readings. }
"#;

fn area_document(extra: &str) -> String {
    format!(
        r#"schema: openxcvr.unified_area.v1
kind: unified_area
area: readings
concepts:
  - name: tx_power
    code: 1
    cardinality: lane
    kind: quantity
    unit: mW
    description: Lane transmit optical power.
  - name: module_state
    code: 2
    cardinality: module
    kind: enumeration
    enumeration: module_state
    description: The module state.
  - name: link_state
    code: 3
    cardinality: module
    kind: enumeration
    enumeration: link_state
    description: The link state.
  - name: vendor_name
    code: 4
    cardinality: module
    kind: text
    description: The vendor name.
  - name: date_code
    code: 5
    cardinality: module
    kind: record
    description: The module date code.
    members:
      - name: year
        code: 6
        kind: count
        description: The full year.
  - name: reach
    code: 7
    cardinality: module
    kind: record
    description: Reach by medium.
    members:
      - name: om3
        code: 8
        kind: quantity
        unit: m
        description: OM3 reach in metres.
        composite:
          operation: scale
          roles: [value, scale]
{extra}"#
    )
}

struct Case {
    unified: UnifiedSchemas,
    pages: Vec<PageSchema>,
    enums: Vec<EnumSchema>,
    info: BTreeMap<String, CatalogPageInfo>,
}

fn load_case(pages: &[(&str, &str)], enums: &[(&str, &str)], extra: &str) -> Case {
    let dir = tempfile::tempdir().expect("tempdir");
    let unified_dir = dir.path().join("unified");
    std::fs::create_dir_all(&unified_dir).expect("unified dir");
    std::fs::write(unified_dir.join("vocabulary.yaml"), VOCABULARY).expect("vocabulary");
    std::fs::write(unified_dir.join("readings.yaml"), area_document(extra)).expect("area");
    let unified = load_unified_schemas(&unified_dir).expect("unified schemas");

    let mut page_paths = Vec::new();
    let mut loaded_pages = Vec::new();
    for (name, yaml) in pages {
        let path = dir.path().join(name);
        std::fs::write(&path, yaml).expect("page");
        loaded_pages
            .push(load_page_schema(&path).unwrap_or_else(|err| panic!("parse {name}: {err:#}")));
        page_paths.push(path);
    }
    let info = page_catalog_info(&page_paths).expect("catalog info");

    let mut loaded_enums = Vec::new();
    for (name, yaml) in enums {
        let path = dir.path().join(name);
        std::fs::write(&path, yaml).expect("enum");
        loaded_enums
            .push(load_enum_schema(&path).unwrap_or_else(|err| panic!("parse {name}: {err:#}")));
    }
    Case {
        unified,
        pages: loaded_pages,
        enums: loaded_enums,
        info,
    }
}

fn page(fields: &str) -> String {
    format!(
        "schema: openxcvr.page.v1\nkind: page\nid: Mon\ntitle: Mon\npage_address: lower\nfields:\n{fields}"
    )
}

fn validate(case: &Case) -> Result<(), impl std::fmt::Display> {
    validate_as(case, "cmis")
}

fn validate_as(case: &Case, spec: &'static str) -> Result<(), impl std::fmt::Display> {
    let family = UnifiedFamilyInput {
        spec,
        pages: &case.pages,
        enums: &case.enums,
        catalog_info: &case.info,
    };
    validate_unified_bindings(&case.unified, &[family]).map(|_| ())
}

fn rejection(case: &Case, field: &str, concept: &str) -> String {
    let err = validate(case).expect_err("expected a binding failure");
    let msg = format!("{err:#}");
    assert!(
        msg.contains(field),
        "message must name field {field}: {msg}"
    );
    let concept_label = format!("concept {concept}");
    assert!(
        msg.contains(&concept_label),
        "message must name {concept_label}: {msg}"
    );
    assert!(msg.contains("cmis "), "message must name the family: {msg}");
    msg
}

const MODULE_STATE_ENUM: &str = r#"schema: openxcvr.enum.v2
kind: enum
id: ModuleState
title: Module state
entries:
  - value: 0
    name: ready
    unified: ready
  - value: 1
    name: fault
    unified: fault
  - value: 2
    name: other
    unified: none
"#;

fn scaled(name: &str, offset: u32, lsb: &str, extra: &str) -> String {
    format!(
        r#"
  - name: {name}
    offset: {offset}
    size_bytes: 2
    type: u16be
    encoding: {{ kind: scaled_unsigned, lsb_units: "{lsb}" }}
{extra}"#
    )
}

#[test]
fn allowed_bindings_pass() {
    let fields = format!(
        "{}{}{}{}{}{}{}",
        scaled(
            "tx_power",
            0,
            "0.1 uW",
            "    instances: { index: lane, start: 1, end: 8 }\n    provides: tx_power\n"
        ),
        r#"
  - name: om3_base
    offset: 16
    size_bytes: 2
    type: u16be
    encoding: { kind: scaled_unsigned, lsb_units: "1 m" }
    provides:
      concept: reach.om3
      role: value
"#,
        r#"
  - name: om3_scale
    offset: 18
    size_bytes: 1
    type: u8
    provides:
      concept: reach.om3
      role: scale
    enum_inline:
      - value: 0
        name: times_1
        factor: 1
      - value: 1
        name: times_10
        factor: 10
      - value: 2
        name: unspecified
        unified: none
"#,
        r#"
  - name: module_state
    offset: 19
    size_bytes: 1
    type: enum_ref
    enum_ref: ModuleState
    provides: module_state
"#,
        r#"
  - name: link_state
    offset: 20
    size_bytes: 1
    type: u8
    provides: link_state
    variants:
      discriminator: { field: Mon.media_kind }
      cases:
        - when: { value: 0 }
          enum_inline:
            - value: 0
              name: down
              unified: down
            - value: 1
              name: up
              unified: up
        - when: { value: 1 }
          enum_inline:
            - value: 0
              name: down
              unified: down
            - value: 1
              name: unused
              unified: none
"#,
        r#"
  - name: vendor_name
    offset: 40
    size_bytes: 16
    type: ascii
    provides: vendor_name
"#,
        r#"
  - name: date_year
    offset: 56
    size_bytes: 1
    type: u8
    provides: date_code.year
"#
    );
    let case = load_case(
        &[("mon.yaml", &page(&fields))],
        &[("module-state.yaml", MODULE_STATE_ENUM)],
        "",
    );
    validate(&case).unwrap_or_else(|err| panic!("allowed bindings must pass: {err:#}"));
}

#[test]
fn mixed_variant_enumeration_is_rejected() {
    let fields = r#"
  - name: link_state
    offset: 0
    size_bytes: 1
    type: u8
    provides: link_state
    variants:
      discriminator: { field: Mon.media_kind }
      cases:
        - when: { value: 0 }
          enum_inline:
            - value: 0
              name: down
              unified: down
            - value: 1
              name: up
              unified: up
        - when: { value: 1 }
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], "");
    let msg = rejection(&case, "link_state", "link_state");
    assert!(
        msg.contains("mix a case that decodes through an enumeration"),
        "{msg}"
    );
    assert!(msg.contains("a case that does not"), "{msg}");
}

#[test]
fn undeclared_concept_is_rejected() {
    let fields = r#"
  - name: mystery
    offset: 0
    size_bytes: 1
    type: u8
    provides: not_a_concept
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], "");
    let msg = rejection(&case, "mystery", "not_a_concept");
    assert!(msg.contains("not a declared concept"), "{msg}");
}

#[test]
fn record_bound_directly_is_rejected() {
    let fields = r#"
  - name: date_code
    offset: 0
    size_bytes: 1
    type: u8
    provides: date_code
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], "");
    let msg = rejection(&case, "date_code", "date_code");
    assert!(msg.contains("record"), "{msg}");
}

#[test]
fn composite_bound_directly_is_rejected() {
    let fields = r#"
  - name: om3_direct
    offset: 0
    size_bytes: 1
    type: u8
    provides: reach.om3
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], "");
    let msg = rejection(&case, "om3_direct", "reach.om3");
    assert!(msg.contains("composite"), "{msg}");
}

#[test]
fn unknown_role_is_rejected() {
    let fields = r#"
  - name: om3_bias
    offset: 0
    size_bytes: 1
    type: u8
    provides:
      concept: reach.om3
      role: bias
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], "");
    let msg = rejection(&case, "om3_bias", "reach.om3");
    assert!(msg.contains("bias"), "{msg}");
}

#[test]
fn wrong_unit_is_rejected() {
    let fields = scaled("tx_millivolt", 0, "1 mV", "    provides: tx_power\n");
    let case = load_case(&[("mon.yaml", &page(&fields))], &[], "");
    let msg = rejection(&case, "tx_millivolt", "tx_power");
    assert!(msg.contains("cannot convert"), "{msg}");
}

#[test]
fn unitless_quantity_is_rejected() {
    let fields = r#"
  - name: tx_raw
    offset: 0
    size_bytes: 2
    type: u16be
    provides: tx_power
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], "");
    let msg = rejection(&case, "tx_raw", "tx_power");
    assert!(msg.contains("requires a convertible unit"), "{msg}");
}

fn lane_power(name: &str, offset: u32, start: i64, end: i64, window: &str) -> String {
    scaled(
        name,
        offset,
        "0.1 uW",
        &format!(
            "    instances: {{ index: lane, start: {start}, end: {end} }}\n    provides: tx_power\n{window}"
        ),
    )
}

#[test]
fn duplicate_bindings_on_the_same_lane_are_rejected() {
    let fields = format!(
        "{}{}",
        lane_power("tx_power_a", 0, 1, 4, ""),
        lane_power("tx_power_b", 8, 1, 4, "")
    );
    let case = load_case(&[("mon.yaml", &page(&fields))], &[], "");
    let msg = rejection(&case, "tx_power_a", "tx_power");
    assert!(msg.contains("tx_power_b"), "{msg}");
    assert!(msg.contains("lane 1"), "{msg}");
    assert!(msg.contains("revision 3.0"), "{msg}");
}

#[test]
fn duplicate_bindings_on_disjoint_lanes_are_allowed() {
    let fields = format!(
        "{}{}",
        lane_power("tx_power_low", 0, 1, 4, ""),
        lane_power("tx_power_high", 8, 5, 8, "")
    );
    let case = load_case(&[("mon.yaml", &page(&fields))], &[], "");
    validate(&case).unwrap_or_else(|err| panic!("disjoint lanes must pass: {err:#}"));
}

#[test]
fn duplicate_bindings_on_disjoint_revisions_are_allowed() {
    let fields = format!(
        "{}{}",
        lane_power("tx_power_early", 0, 1, 4, "    until: \"5.0\"\n"),
        lane_power("tx_power_late", 8, 1, 4, "    since: \"5.0\"\n")
    );
    let case = load_case(&[("mon.yaml", &page(&fields))], &[], "");
    validate(&case).unwrap_or_else(|err| panic!("disjoint revisions must pass: {err:#}"));
}

#[test]
fn composite_with_one_role_is_rejected() {
    let fields = r#"
  - name: om3_base
    offset: 0
    size_bytes: 2
    type: u16be
    encoding: { kind: scaled_unsigned, lsb_units: "1 m" }
    provides:
      concept: reach.om3
      role: value
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], "");
    let msg = rejection(&case, "om3_base", "reach.om3");
    assert!(msg.contains("missing role scale"), "{msg}");
    assert!(msg.contains("revision 3.0"), "{msg}");
}

#[test]
fn undeclared_operation_is_rejected() {
    let extra = r#"
  - name: bad_op
    cardinality: module
    kind: quantity
    unit: m
    description: A composite whose operation is not in the closed set.
    composite:
      operation: multiply
      roles: [value, scale]
"#;
    let fields = r#"
  - name: bad_value
    offset: 0
    size_bytes: 2
    type: u16be
    encoding: { kind: scaled_unsigned, lsb_units: "1 m" }
    provides:
      concept: bad_op
      role: value
  - name: bad_scale
    offset: 2
    size_bytes: 1
    type: u8
    provides:
      concept: bad_op
      role: scale
    enum_inline:
      - value: 0
        name: times_1
        factor: 1
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], extra);
    let msg = rejection(&case, "bad_value", "bad_op");
    assert!(msg.contains("outside the closed set"), "{msg}");
    assert!(msg.contains("multiply"), "{msg}");
}

#[test]
fn composite_roles_must_match_the_operation() {
    let extra = r#"
  - name: short_roles
    cardinality: module
    kind: quantity
    unit: m
    description: Roles do not match the scale operation.
    composite:
      operation: scale
      roles: [value]
"#;
    let fields = r#"
  - name: short_value
    offset: 0
    size_bytes: 2
    type: u16be
    encoding: { kind: scaled_unsigned, lsb_units: "1 m" }
    provides:
      concept: short_roles
      role: value
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], extra);
    let msg = rejection(&case, "short_value", "short_roles");
    assert!(msg.contains("differ"), "{msg}");
}

#[test]
fn enumeration_entry_without_unified_is_rejected() {
    let fields = r#"
  - name: state_inline
    offset: 0
    size_bytes: 1
    type: u8
    provides: module_state
    enum_inline:
      - value: 0
        name: ready
        unified: ready
      - value: 1
        name: bare
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], "");
    let msg = rejection(&case, "state_inline", "module_state");
    assert!(msg.contains("bare"), "{msg}");
    assert!(msg.contains("no unified value"), "{msg}");
}

#[test]
fn unified_value_outside_the_enumeration_is_rejected() {
    let fields = r#"
  - name: state_inline
    offset: 0
    size_bytes: 1
    type: u8
    provides: module_state
    enum_inline:
      - value: 0
        name: ready
        unified: ready
      - value: 1
        name: weird
        unified: imaginary
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], "");
    let msg = rejection(&case, "state_inline", "module_state");
    assert!(msg.contains("imaginary"), "{msg}");
    assert!(msg.contains("not declared"), "{msg}");
}

fn lane_power_extra(name: &str, offset: u32, extra: &str) -> String {
    lane_power(name, offset, 1, 8, extra)
}

#[test]
fn renamed_from_duplicate_before_the_rename_is_rejected() {
    let fields = format!(
        "{}{}",
        lane_power_extra(
            "tx_power_new",
            0,
            "    renamed_from: { rev: \"5.0\", old_name: tx_power_old }\n"
        ),
        lane_power_extra("tx_power_early", 16, "    until: \"5.0\"\n"),
    );
    let case = load_case(&[("mon.yaml", &page(&fields))], &[], "");
    let msg = rejection(&case, "tx_power_new", "tx_power");
    assert!(msg.contains("tx_power_early"), "{msg}");
    assert!(
        msg.contains("revision 3.0"),
        "duplicate must be reported at an old revision: {msg}"
    );
    assert!(
        msg.contains("named tx_power_old at 3.0"),
        "message must name the pre-rename row: {msg}"
    );
}

#[test]
fn aliased_to_duplicate_at_the_alias_is_rejected() {
    let fields = format!(
        "{}{}",
        lane_power_extra(
            "tx_power",
            0,
            "    aliased_to:\n      - { rev: \"5.0\", new_name: tx_power_alias }\n"
        ),
        lane_power_extra("tx_power_late", 16, "    since: \"5.0\"\n"),
    );
    let case = load_case(&[("mon.yaml", &page(&fields))], &[], "");
    let msg = rejection(&case, "tx_power", "tx_power");
    assert!(msg.contains("tx_power_late"), "{msg}");
    assert!(
        msg.contains("revision 5.0"),
        "duplicate must be reported where the alias applies: {msg}"
    );
    assert!(
        msg.contains("named tx_power_alias at 5.0"),
        "message must name the alias row: {msg}"
    );
}

#[test]
fn a_field_outside_its_window_claims_no_row() {
    // tx_power_new exists from 5.0 and was called tx_power_early until 5.2;
    // the field it replaced held that name until 5.0. Before 5.0 the new
    // field resolves to the old name but does not exist, so it must not
    // claim the old field's rows.
    let fields = format!(
        "{}{}",
        lane_power_extra("tx_power_early", 16, "    until: \"5.0\"\n"),
        lane_power_extra(
            "tx_power_new",
            0,
            "    since: \"5.0\"\n    renamed_from: { rev: \"5.2\", old_name: tx_power_early }\n"
        ),
    );
    let case = load_case(&[("mon.yaml", &page(&fields))], &[], "");
    if let Err(err) = validate(&case) {
        panic!("revision-disjoint fields sharing a name must pass: {err}");
    }
}

#[test]
fn operand_on_a_concept_that_is_not_composite_is_rejected() {
    let fields = scaled(
        "tx_power_value",
        0,
        "0.1 uW",
        "    provides: { concept: tx_power, role: value }\n",
    );
    let case = load_case(&[("mon.yaml", &page(&fields))], &[], "");
    let msg = rejection(&case, "tx_power_value", "tx_power");
    assert!(msg.contains("is not a composite concept"), "{msg}");
}

fn module_state_enum(entry_window: &str) -> String {
    format!(
        r#"schema: openxcvr.enum.v2
kind: enum
id: ModuleState
title: Module state
entries:
  - value: 0
    name: historical
{entry_window}"#,
    )
}

fn module_state_field(window: &str) -> String {
    format!(
        r#"
  - name: module_state
    offset: 0
    size_bytes: 1
    type: enum_ref
    enum_ref: ModuleState
    provides: module_state
{window}"#,
    )
}

#[test]
fn sff_family_reads_a_shared_sff_8024_enumeration() {
    // SFF-8636 and SFF-8472 decode through SFF-8024 enumerations, whose spec
    // id names no family. Their entries apply at every SFF revision, so one
    // without a unified value is rejected there too.
    let enumeration = r#"schema: openxcvr.enum.v2
kind: enum
id: SharedIdentifier
title: Shared identifier
spec:
  id: sff-8024
  revision: "4.14"
entries:
  - value: 0
    name: ready
    unified: ready
  - value: 1
    name: unmapped
"#;
    let field = "\n  - name: module_state\n    offset: 0\n    size_bytes: 1\n    type: enum_ref\n    enum_ref: SharedIdentifier\n    provides: module_state\n";
    let case = load_case(
        &[("mon.yaml", &page(field))],
        &[("shared.yaml", enumeration)],
        "",
    );
    for spec in ["sff-8636", "sff-8472"] {
        let err = validate_as(&case, spec).expect_err("an entry without unified must be rejected");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("unmapped has no unified value"),
            "{spec}: {msg}"
        );
        assert!(msg.contains(&format!("{spec} ")), "{spec}: {msg}");
    }
}

#[test]
fn enum_ref_range_entry_is_checked_like_an_inline_one() {
    let enumeration = r#"schema: openxcvr.enum.v2
kind: enum
id: ModuleState
title: Module state
entries:
  - value: 0
    name: ready
    unified: ready
  - value: "0x80..0xff"
    name: vendor_specific
"#;
    let case = load_case(
        &[("mon.yaml", &page(&module_state_field("")))],
        &[("module-state.yaml", enumeration)],
        "",
    );
    let msg = rejection(&case, "module_state", "module_state");
    assert!(
        msg.contains("vendor_specific has no unified value"),
        "{msg}"
    );
}

#[test]
fn enum_entry_ending_before_the_row_needs_no_unified() {
    let case = load_case(
        &[(
            "mon.yaml",
            &page(&module_state_field("    since: \"5.0\"\n")),
        )],
        &[(
            "module-state.yaml",
            &module_state_enum("    until: \"5.0\"\n"),
        )],
        "",
    );
    validate(&case).unwrap_or_else(|err| {
        panic!("an entry whose window ends before the row must pass: {err:#}")
    });
}

#[test]
fn enum_entry_inside_the_row_without_unified_is_rejected() {
    let case = load_case(
        &[(
            "mon.yaml",
            &page(&module_state_field("    since: \"5.0\"\n")),
        )],
        &[(
            "module-state.yaml",
            &module_state_enum("    since: \"5.0\"\n    until: \"5.1\"\n"),
        )],
        "",
    );
    let msg = rejection(&case, "module_state", "module_state");
    // The entry applies only at 5.0 (until is exclusive), and the message
    // names that revision.
    assert!(
        msg.contains("enumeration entry historical has no unified value (at 5.0)"),
        "{msg}"
    );
}

#[test]
fn enum_entry_failing_at_several_revisions_is_one_message_naming_them() {
    let case = load_case(
        &[(
            "mon.yaml",
            &page(&module_state_field("    since: \"5.0\"\n")),
        )],
        &[("module-state.yaml", &module_state_enum(""))],
        "",
    );
    let msg = rejection(&case, "module_state", "module_state");
    let lines: Vec<&str> = msg
        .lines()
        .filter(|line| line.contains("historical has no unified value"))
        .collect();
    assert_eq!(lines.len(), 1, "one message for the entry: {msg}");
    assert!(lines[0].contains("(at 5.0, 5.1"), "{msg}");
    assert!(!lines[0].contains("4.0"), "the row starts at 5.0: {msg}");
}

#[test]
fn enumeration_without_a_decoder_is_rejected() {
    let fields = r#"
  - name: module_state
    offset: 0
    size_bytes: 1
    type: u8
    provides: module_state
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], "");
    let msg = rejection(&case, "module_state", "module_state");
    assert!(msg.contains("does not decode with an enumeration"), "{msg}");
}

#[test]
fn scale_entry_without_factor_is_rejected() {
    let fields = r#"
  - name: om3_base
    offset: 0
    size_bytes: 2
    type: u16be
    encoding: { kind: scaled_unsigned, lsb_units: "1 m" }
    provides:
      concept: reach.om3
      role: value
  - name: om3_scale
    offset: 2
    size_bytes: 1
    type: u8
    provides:
      concept: reach.om3
      role: scale
    enum_inline:
      - value: 0
        name: times_10
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], "");
    let msg = rejection(&case, "om3_scale", "reach.om3");
    assert!(msg.contains("times_10"), "{msg}");
    assert!(msg.contains("no factor"), "{msg}");
}

#[test]
fn real_families_have_no_bindings_yet() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let unified = load_unified_schemas(&root.join("unified")).expect("schemas/unified");
    let specs = ["cmis", "sff-8636", "sff-8472"];
    let mut pages = Vec::new();
    let mut enums = Vec::new();
    let mut infos = Vec::new();
    for spec in specs {
        let page_paths = IndexLoader::collect_page_schemas(&root, Some(spec))
            .unwrap_or_else(|err| panic!("{spec} pages: {err:#}"));
        let enum_paths = IndexLoader::collect_enum_schemas(&root, Some(spec))
            .unwrap_or_else(|err| panic!("{spec} enums: {err:#}"));
        assert!(!page_paths.is_empty(), "{spec} has pages");
        let info =
            page_catalog_info(&page_paths).unwrap_or_else(|err| panic!("{spec} catalog: {err}"));
        let loaded_pages: Vec<_> = page_paths
            .iter()
            .map(|path| {
                load_page_schema(path).unwrap_or_else(|err| panic!("{}: {err:#}", path.display()))
            })
            .collect();
        let loaded_enums: Vec<_> = enum_paths
            .iter()
            .map(|path| {
                load_enum_schema(path).unwrap_or_else(|err| panic!("{}: {err:#}", path.display()))
            })
            .collect();
        pages.push(loaded_pages);
        enums.push(loaded_enums);
        infos.push(info);
    }
    let families: Vec<UnifiedFamilyInput<'_>> = specs
        .into_iter()
        .enumerate()
        .map(|(index, spec)| UnifiedFamilyInput {
            spec,
            pages: &pages[index],
            enums: &enums[index],
            catalog_info: &infos[index],
        })
        .collect();
    validate_unified_bindings(&unified, &families)
        .unwrap_or_else(|err| panic!("real families must validate: {err:#}"));
}

#[test]
fn stable_codes_reject_missing_non_integer_non_positive_and_out_of_range() {
    // Each namespace, including record members, must diagnose the named item.
    for (document, needle, item) in [
        (VOCABULARY.to_string(), "code: 1, call:", "area readings"),
        (
            VOCABULARY.to_string(),
            "code: 1, description: Ready.",
            "enumeration module_state value ready",
        ),
        (area_document(""), "code: 1\n", "concept tx_power"),
        (area_document(""), "code: 6\n", "concept date_code.year"),
    ] {
        for invalid in [
            "",
            "code: 0",
            "code: -1",
            "code: 1.5",
            "code: 1.0",
            "code: null",
            "code: [1]",
            "code: {x: 1}",
            "code: '1'",
            "code: true",
            "code: 2147483648",
        ] {
            let replacement = if needle.contains(",") {
                if invalid.is_empty() {
                    needle.replacen("code: 1, ", "", 1)
                } else {
                    needle.replacen("code: 1", invalid, 1)
                }
            } else if invalid.is_empty() {
                "# omitted code\n".into()
            } else {
                format!("{invalid}\n")
            };
            assert!(document.contains(needle));
            let mutated = document.replacen(needle, &replacement, 1);
            let (vocab, area) = if item.starts_with("concept") {
                (VOCABULARY.to_string(), mutated)
            } else {
                (mutated, area_document(""))
            };
            let schemas = UnifiedSchemas {
                vocabulary: serde_norway::from_str(&vocab).unwrap(),
                areas: vec![serde_norway::from_str(&area).unwrap()],
            };
            let err = validate_unified_bindings(&schemas, &[])
                .unwrap_err()
                .to_string();
            assert!(
                err.contains(item) && err.contains("positive int32 integer"),
                "{invalid:?}: {err}"
            );
        }
    }
}

#[test]
fn stable_codes_are_unique_within_their_namespace() {
    let control = UnifiedSchemas {
        vocabulary: serde_norway::from_str(VOCABULARY).unwrap(),
        areas: vec![serde_norway::from_str(&area_document("")).unwrap()],
    };
    validate_unified_bindings(&control, &[]).unwrap(); // enum values may share codes across enums
    let mut duplicate_area = control.clone();
    let mut area = duplicate_area.vocabulary.areas[0].clone();
    area.name = "other".into();
    duplicate_area.vocabulary.areas.push(area);
    let mut duplicate_value = control.clone();
    duplicate_value.vocabulary.enumerations[0].values[1].code = Some(1);
    let mut duplicate_member = control.clone();
    duplicate_member.areas[0].concepts[4]
        .members
        .as_mut()
        .unwrap()[0]
        .code = Some(1);
    let mut duplicate_across_areas = control.clone();
    let mut area = duplicate_across_areas.areas[0].clone();
    area.area = "other".into();
    area.concepts.truncate(1);
    area.concepts[0].name = "other_power".into();
    duplicate_across_areas.areas.push(area);
    for (schemas, item) in [
        (duplicate_area, "area other"),
        (duplicate_value, "enumeration module_state value fault"),
        (duplicate_member, "concept date_code.year"),
        (duplicate_across_areas, "concept other_power"),
    ] {
        let err = validate_unified_bindings(&schemas, &[])
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(item) && err.contains("duplicate code 1"),
            "{err}"
        );
    }
}

#[test]
fn colliding_flattened_concept_names_are_rejected() {
    let record = r#"
  - name: a
    code: 101
    cardinality: module
    kind: record
    description: A record.
    members:
      - {name: b, code: 102, kind: count, description: A member.}
"#;
    let flat = r#"
  - {name: a_b, code: 103, cardinality: module, kind: count, description: A concept.}
"#;
    let document = |area: &str, concepts: &str| {
        format!("schema: openxcvr.unified_area.v1\nkind: unified_area\narea: {area}\nconcepts:\n{concepts}")
    };
    // The same counterexample must fail within one area and across areas.
    for across_areas in [false, true] {
        let mut vocabulary = VOCABULARY.to_string();
        let areas = if across_areas {
            vocabulary.push_str(
                "  - {name: identity, code: 2, call: identity, description: Identity.}\n",
            );
            vec![document("readings", record), document("identity", flat)]
        } else {
            vec![document("readings", &format!("{record}{flat}"))]
        };
        let schemas = UnifiedSchemas {
            vocabulary: serde_norway::from_str(&vocabulary).unwrap(),
            areas: areas
                .iter()
                .map(|area| serde_norway::from_str(area).unwrap())
                .collect(),
        };
        // A non-colliding name, with otherwise identical codes and shape, passes.
        let control = UnifiedSchemas {
            vocabulary: schemas.vocabulary.clone(),
            areas: areas
                .iter()
                .map(|area| {
                    serde_norway::from_str(&area.replace("name: a_b,", "name: a_c,")).unwrap()
                })
                .collect(),
        };
        validate_unified_bindings(&control, &[]).unwrap();
        let err = validate_unified_bindings(&schemas, &[])
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("concept a.b") && err.contains("concept a_b"),
            "{err}"
        );
        assert!(
            err.contains("identifier collision") && err.contains("a_b"),
            "{err}"
        );
    }
}
