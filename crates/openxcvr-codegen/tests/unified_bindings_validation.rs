//! The generator rejects unified bindings it cannot prove.
//!
//! Fixtures are YAML loaded through the real parsers and
//! [`catalog_info_from_pages`]. Nothing here builds IR structs by hand.

use std::collections::BTreeMap;
use std::path::PathBuf;

use openxcvr_codegen::emitters::rust::catalog::{catalog_info_from_pages, CatalogPageInfo};
use openxcvr_codegen::emitters::{c, go, markdown, php, python};
use openxcvr_codegen::ir::enums::EnumSchema;
use openxcvr_codegen::ir::pages::PageSchema;
use openxcvr_codegen::ir::unified::{UnifiedFile, UnifiedModel};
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
  - name: agree_bounded
    roles: [coarse, fine]
    description: An exact distance consistent with both metre declarations.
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

    let mut loaded_pages = Vec::new();
    for (name, yaml) in pages {
        let path = dir.path().join(name);
        std::fs::write(&path, yaml).expect("page");
        loaded_pages
            .push(load_page_schema(&path).unwrap_or_else(|err| panic!("parse {name}: {err:#}")));
    }
    let info = catalog_info_from_pages(&loaded_pages);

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
fn real_families_validate_and_selector_only_areas_do_not_get_passive_calls() {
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
        let loaded_pages: Vec<_> = page_paths
            .iter()
            .map(|path| {
                load_page_schema(path).unwrap_or_else(|err| panic!("{}: {err:#}", path.display()))
            })
            .collect();
        let info = catalog_info_from_pages(&loaded_pages);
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
    let mut model = validate_unified_bindings(&unified, &families)
        .unwrap_or_else(|err| panic!("real families must validate: {err:#}"));
    assert_area_call(&model, "monitoring", "vdm", "Vdm", true);
    assert_area_call(&model, "controls", "control_plan", "ControlPlan", false);
    let monitoring = model
        .areas
        .iter_mut()
        .find(|a| a.area == "monitoring")
        .unwrap();
    // Keep one real selector-multiplexed count binding. It must retain its
    // typed integer lane carrier, but must not publish the passive VDM call.
    monitoring
        .concepts
        .retain(|c| c.name == "host_side_error_count");
    assert_eq!(monitoring.concepts.len(), 1);
    assert_area_call(&model, "monitoring", "vdm", "Vdm", false);
    let files = c::unified::emit_unified(&model).unwrap();
    assert!(files[0]
        .contents
        .contains("OPENXCVR_UNIFIED_CONCEPT_HOST_SIDE_ERROR_COUNT"));
    assert!(files[1]
        .contents
        .contains("let (lane, Leaf::Count(value)) = row?"));
    let matrix = &markdown::unified::emit_unified(&model).unwrap()[0].contents;
    assert!(matrix.lines().any(|line| {
        line.starts_with("| `host_side_error_count` |") && line.contains("selector-acquired")
    }));
}

fn has_text(files: &[UnifiedFile], needle: &str) -> bool {
    files.iter().any(|file| file.contents.contains(needle))
}

fn assert_area_call(model: &UnifiedModel, area: &str, call: &str, pascal: &str, expected: bool) {
    let php = php::unified::emit_unified(model).unwrap();
    let direct = php
        .iter()
        .find(|f| f.path.ends_with("Types.php"))
        .unwrap()
        .contents
        .split_once("public const DIRECT_AREA_CALLS = [\n")
        .unwrap()
        .1
        .split_once("];\n")
        .unwrap()
        .0;
    assert_eq!(
        direct.contains(&format!("'{area}' => '{call}',")),
        expected,
        "PHP DIRECT_AREA_CALLS for {call}"
    );
    assert_eq!(
        has_text(&php, &format!("int32_t openxcvr_unified_read_{call}_json(")),
        expected,
        "PHP FFI declaration for {call}"
    );
    assert_eq!(
        has_text(&php, &format!("public function {call}(")),
        expected,
        "PHP method {call}"
    );

    let c = c::unified::emit_unified(model).unwrap();
    assert_eq!(
        has_text(&c, &format!("int32_t openxcvr_unified_read_{call}(")),
        expected,
        "C declaration for {call}"
    );
    assert_eq!(
        has_text(
            &c,
            &format!("$bind!(openxcvr_unified_read_{call}, openxcvr_unified_read_{call}_json,")
        ),
        expected,
        "C export for {call}"
    );

    let python = python::unified::emit_unified(model).unwrap();
    assert_eq!(
        has_text(&python, &format!("\"{call}\": \"{area}\",")),
        expected,
        "Python AREA_CALLS for {call}"
    );

    let go = go::unified::emit_unified(model).unwrap();
    let go_calls = go[0]
        .contents
        .split_once("var AreaCalls = map[string]string{")
        .unwrap()
        .1
        .split_once("}\n")
        .unwrap()
        .0;
    assert_eq!(
        go_calls
            .split_whitespace()
            .collect::<String>()
            .contains(&format!("\"{area}\":\"{call}\",")),
        expected,
        "Go AreaCalls for {call}"
    );
    assert_eq!(
        has_text(&go, &format!("func (x *Xcvr) {pascal}(")),
        expected,
        "Go method {pascal}"
    );
}

#[test]
fn passive_areas_use_full_member_paths_and_all_bindings() {
    let selector = r#"
  - name: selector
    offset: 0
    size_bytes: 1
    type: u8
    content_switch:
      data_range: [16, 16]
      bound:
        - { since: "3.0", settling: tddcs, provenance: Synthetic }
  - name: selected_year
    offset: 16
    size_bytes: 1
    type: u8
    until: "5.3"
    present_when: { field: selector, equals: 1 }
    provides: date_code.year
"#;
    let expiry = r#"  - name: expiry
    code: 9
    cardinality: module
    kind: record
    description: Expiry date.
    members:
      - { name: year, code: 10, kind: count, description: Expiry year. }
"#;
    for (extra, field, expected) in [
        ("", "", false),
        (
            expiry,
            r#"
  - name: expiry_year
    offset: 1
    size_bytes: 1
    type: u8
    provides: expiry.year
"#,
            true,
        ),
        (
            "",
            r#"
  - name: passive_year
    offset: 1
    size_bytes: 1
    type: u8
    since: "5.3"
    provides: date_code.year
"#,
            true,
        ),
    ] {
        let mut case = load_case(
            &[("mon.yaml", &page(&format!("{selector}{field}")))],
            &[],
            extra,
        );
        case.unified.areas[0]
            .concepts
            .retain(|c| matches!(c.name.as_str(), "date_code" | "expiry"));
        let model = validate_unified_bindings(
            &case.unified,
            &[UnifiedFamilyInput {
                spec: "cmis",
                pages: &case.pages,
                enums: &case.enums,
                catalog_info: &case.info,
            }],
        )
        .unwrap();
        assert!(model.families[0]
            .revisions
            .iter()
            .flat_map(|rev| &rev.bindings)
            .any(|b| b.concept == "date_code.year" && b.selector_acquisition));
        assert_area_call(&model, "readings", "readings", "Readings", expected);
    }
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

#[test]
fn binding_floor_precedes_overlap_and_prerequisite_checks() {
    let fields = r#"
  - name: early
    offset: 0
    type: ascii
    until: '5.0'
    provides: vendor_name
  - name: late
    offset: 1
    type: ascii
    provides: { concept: vendor_name, since: '5.0', present_when: 'advertised == true' }
  - name: advertised
    offset: 2
    type: bool
    since: '5.0'
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], "");
    validate(&case).unwrap_or_else(|err| panic!("{err}"));
    let early = fields.replace(
        "concept: vendor_name, since: '5.0'",
        "concept: vendor_name, since: '4.0'",
    );
    let case = load_case(&[("mon.yaml", &page(&early))], &[], "");
    let msg = rejection(&case, "late", "vendor_name");
    assert!(msg.contains("does not apply at revision 4.0"), "{msg}");
    assert!(
        msg.contains("Mon.early and Mon.late: concept vendor_name for lane all at revision 4.0"),
        "{msg}"
    );
}

#[test]
fn composite_role_floors_cannot_leave_partial_interpretations() {
    let fields = r#"
  - name: base
    offset: 0
    type: u8
    provides: { concept: reach.om3, role: value, since: '5.0', lsb_units: '1 m' }
  - name: scale
    offset: 1
    type: u8
    enum_inline: [{ value: 0, name: one, factor: 1 }]
    provides: { concept: reach.om3, role: scale, since: '5.0' }
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], "");
    validate(&case).unwrap_or_else(|err| panic!("{err}"));
    let mismatched = fields.replace("role: value, since: '5.0'", "role: value, since: '4.0'");
    let case = load_case(&[("mon.yaml", &page(&mismatched))], &[], "");
    let msg = rejection(&case, "base", "reach.om3");
    assert!(
        msg.contains("missing role scale") && msg.contains("revision 4.0"),
        "{msg}"
    );
}

const LASER_TEMPERATURE: &str = "  - { name: laser_temperature_c, code: 53, cardinality: module, kind: quantity, unit: C, description: Absolute laser temperature. }\n";

#[test]
fn signed_binding_lsb_requires_an_unscaled_raw_scalar_quantity() {
    let fields = "  - name: monitor\n    offset: 0\n    type: i16be\n    provides: { concept: laser_temperature_c, lsb_units: '1/256 deg C' }\n";
    for kind in ["i8", "i16be", "i32be"] {
        let fields = fields.replace("i16be", kind);
        let case = load_case(&[("mon.yaml", &page(&fields))], &[], LASER_TEMPERATURE);
        validate(&case).unwrap_or_else(|err| panic!("{kind}: {err:#}"));
    }
    for (invalid, expected) in [
        (
            fields.replace(
                "    provides:",
                "    encoding: { kind: scaled_signed, lsb_units: '1 deg C' }\n    provides:",
            ),
            "invalid provides.lsb_units",
        ),
        (
            fields.replace("type: i16be", "type: f16be\n    unit: ratio"),
            "invalid provides.lsb_units",
        ),
        (
            fields.replace("1/256 deg C", "0 deg C"),
            "invalid provides.lsb_units",
        ),
        (
            fields.replace("1/256 deg C", "-1/256 deg C"),
            "invalid provides.lsb_units",
        ),
        (fields.replace("1/256 deg C", "1/256 V"), "cannot convert"),
        (
            fields.replace("concept: laser_temperature_c", "concept: date_code.year"),
            "invalid provides.lsb_units",
        ),
    ] {
        let case = load_case(&[("mon.yaml", &page(&invalid))], &[], LASER_TEMPERATURE);
        let err = validate(&case).expect_err("invalid binding LSB");
        assert!(format!("{err:#}").contains(expected), "{invalid}: {err:#}");
    }
}

#[test]
fn unique_alternatives_require_distinct_guarded_direct_module_sources() {
    let fields = r#"  - name: aux2
    offset: 0
    type: i16be
    provides: { concept: laser_temperature_c, alternative: true, present_when: 'a == true', lsb_units: '1/256 deg C' }
  - name: aux3
    offset: 2
    type: i16be
    provides: { concept: laser_temperature_c, alternative: true, present_when: 'b == true', lsb_units: '1/256 deg C' }
  - name: a
    offset: 4
    type: bool
  - name: b
    offset: 5
    type: bool
"#;
    let validate_fields = |fields: &str, concepts: &str| {
        let case = load_case(&[("mon.yaml", &page(fields))], &[], concepts);
        validate(&case).map_err(|err| format!("{err:#}"))
    };
    validate_fields(fields, LASER_TEMPERATURE).unwrap();
    let repeated_row = fields[..fields.find("  - name: aux3").unwrap()]
        .replace("    provides: {", "    provides:\n      - {")
        + "      - { concept: laser_temperature_c, alternative: true, present_when: 'b == true', lsb_units: '1/256 deg C' }\n"
        + &fields[fields.find("  - name: a\n").unwrap()..];
    for (invalid, expected) in [
        (
            fields.replace("alternative: true, ", ""),
            "for lane all at revision",
        ),
        (
            fields.replacen("alternative: true, ", "", 1),
            "for lane all at revision",
        ),
        (
            fields.replace("present_when: 'b == true', ", ""),
            "provides.alternative requires",
        ),
        (
            fields.replace("present_when: 'b == true'", "present_when: []"),
            "empty binding condition",
        ),
        (
            fields.replace(
                "    provides:",
                "    instances: { index: lane, start: 1, end: 1 }\n    provides:",
            ),
            "provides.alternative requires",
        ),
        (repeated_row, "Mon.aux2 and Mon.aux2"),
    ] {
        let err = validate_fields(&invalid, LASER_TEMPERATURE).unwrap_err();
        assert!(err.contains(expected), "{invalid}: {err}");
    }
    let lane_concept = LASER_TEMPERATURE.replace("cardinality: module", "cardinality: lane");
    assert!(validate_fields(
        &fields.replace("alternative: true,", "project_lane: 1, alternative: true,"),
        &lane_concept
    )
    .unwrap_err()
    .contains("provides.alternative requires"));
    let composite = LASER_TEMPERATURE.replace(
        "description:",
        "composite: { operation: scale, roles: [value, scale] }, description:",
    );
    assert!(validate_fields(
        &fields.replace("alternative: true,", "form: direct, alternative: true,"),
        &composite
    )
    .unwrap_err()
    .contains("provides.alternative requires"));
}

#[test]
fn scaled_quantity_sentinels_are_checked_in_the_wire_domain() {
    let extra = "  - { name: test_length, code: 9, cardinality: module, kind: quantity, unit: m, description: A length. }\n";
    let fields = r#"
  - name: length
    offset: 0
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "0.1 m" }
    provides: { concept: test_length, omit_raw: [0, 255] }
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], extra);
    validate(&case).unwrap_or_else(|err| panic!("{err}"));
    for codes in ["0, 0", "0, 256"] {
        let invalid = fields.replace("0, 255", codes);
        let case = load_case(&[("mon.yaml", &page(&invalid))], &[], extra);
        let msg = rejection(&case, "length", "test_length");
        assert!(
            msg.contains("unique in-range scalar quantity codes"),
            "{msg}"
        );
    }
}

#[test]
fn invalid_binding_metadata_fails_closed() {
    for (binding, expected) in [
        ("since: '12.4'", "invalid provides.since"),
        ("until: '12.4'", "invalid provides.until"),
        ("since: '5.0', until: '5.0'", "must be later"),
        ("present_when: []", "empty binding condition"),
        ("present_when: null", "neither a mapping nor a string"),
        ("present_when: 'length == 0'", "own payload"),
        ("present_when: 'missing == 1'", "unknown field reference"),
        ("omit_raw: [256]", "in-range"),
        ("lsb_units: '10 V'", "cannot convert"),
    ] {
        let extra = "  - { name: test_length, code: 9, cardinality: module, kind: quantity, unit: m, description: A length. }\n";
        let lsb = if binding.starts_with("lsb_units") {
            ""
        } else {
            "lsb_units: '10 m', "
        };
        let fields = format!("  - name: length\n    offset: 0\n    type: u8\n    provides: {{ concept: test_length, {lsb}{binding} }}\n");
        let case = load_case(&[("mon.yaml", &page(&fields))], &[], extra);
        let msg = format!("{:#}", validate(&case).unwrap_err());
        assert!(msg.contains(expected), "{binding}: {msg}");
    }
}

#[test]
fn interpretations_keep_their_independent_windows_and_prerequisites() {
    let fields = r#"
  - name: length
    offset: 0
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "10 m" }
    provides:
      - { concept: test_length, until: '5.0', present_when: ['early == true'] }
      - { concept: test_length, since: '5.0', lsb_units: '1 m', present_when: ['late == true'] }
  - name: early
    offset: 1
    type: bool
    until: '5.0'
  - name: late
    offset: 2
    type: bool
    since: '5.0'
"#;
    let extra = "  - { name: test_length, code: 9, cardinality: module, kind: quantity, unit: m, description: A length. }\n";
    let case = load_case(&[("mon.yaml", &page(fields))], &[], extra);
    validate(&case).unwrap_or_else(|err| panic!("{err}"));
    let overlap = fields.replace(
        "concept: test_length, until: '5.0'",
        "concept: test_length, until: '5.1'",
    );
    let case = load_case(&[("mon.yaml", &page(&overlap))], &[], extra);
    let error = rejection(&case, "length", "test_length");
    assert!(error.contains("does not apply at revision 5.0"), "{error}");
    assert!(error.contains("for lane all at revision 5.0"), "{error}");
}

#[test]
fn bounded_agreement_needs_both_integral_metre_octets() {
    let fields = r#"
  - name: km
    offset: 0
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "1 km" }
    provides: { concept: test_length, role: coarse }
  - name: hm
    offset: 1
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "100 m" }
    provides: { concept: test_length, role: fine }
"#;
    let extra = r#"  - name: test_length
    code: 9
    cardinality: module
    kind: quantity
    unit: m
    description: A length.
    composite: { operation: agree_bounded, roles: [coarse, fine] }
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], extra);
    validate(&case).unwrap_or_else(|err| panic!("{err}"));
    for (bad, detail) in [
        (fields.replace("100 m", "0.1 m"), "integral metre LSBs"),
        (
            fields.replace("role: fine", "role: fine, omit_raw: [0]"),
            "no binding-level scaling or omission",
        ),
        (
            fields.replace("role: fine", "role: fine, since: '5.0'"),
            "missing role fine",
        ),
    ] {
        let case = load_case(&[("mon.yaml", &page(&bad))], &[], extra);
        let error = rejection(
            &case,
            if detail == "missing role fine" {
                "km"
            } else {
                "hm"
            },
            "test_length",
        );
        assert!(error.contains(detail), "{error}");
    }
}

const LENGTH_COMPOSITE: &str = r#"  - name: test_length
    code: 9
    cardinality: module
    kind: quantity
    unit: m
    description: A length.
    composite: { operation: agree_bounded, roles: [coarse, fine] }
"#;

fn kilometres(binding: &str) -> String {
    let body = if binding.is_empty() {
        "concept: test_length".to_string()
    } else {
        format!("concept: test_length, {binding}")
    };
    format!(
        r#"
  - name: km
    offset: 0
    type: u8
    encoding: {{ kind: scaled_unsigned, lsb_units: "1 km" }}
    provides: {{ {body} }}
"#
    )
}

#[test]
fn direct_form_of_a_quantity_composite_is_one_binding() {
    let fields = kilometres("form: direct, omit_raw: [0, 1, 255]");
    let case = load_case(&[("mon.yaml", &page(&fields))], &[], LENGTH_COMPOSITE);
    validate(&case).unwrap_or_else(|err| panic!("{err}"));
    // A mapping with neither form nor role is still a direct bind, and fails.
    let untagged = kilometres("");
    let case = load_case(&[("mon.yaml", &page(&untagged))], &[], LENGTH_COMPOSITE);
    let msg = rejection(&case, "km", "test_length");
    assert!(msg.contains("cannot be bound directly"), "{msg}");
}

#[test]
fn direct_form_rejects_the_wrong_shape() {
    for (extra, fields, detail) in [
        (
            LENGTH_COMPOSITE,
            kilometres("form: sideways"),
            "unknown provides.form",
        ),
        (
            LENGTH_COMPOSITE,
            kilometres("form: direct, role: coarse"),
            "cannot carry a role",
        ),
        (
            "",
            "\n  - name: power\n    offset: 0\n    type: u8\n    encoding: { kind: scaled_unsigned, lsb_units: \"1 mW\" }\n    provides: { concept: tx_power, form: direct }\n".to_string(),
            "requires a composite quantity",
        ),
        (
            "",
            "\n  - name: state\n    offset: 0\n    type: u8\n    provides: { concept: module_state, form: direct }\n".to_string(),
            "requires a quantity",
        ),
        (
            "",
            "\n  - name: when\n    offset: 0\n    type: u8\n    provides: { concept: date_code, form: direct }\n".to_string(),
            "cannot bind a record",
        ),
        (
            "  - name: test_length\n    code: 9\n    cardinality: module\n    kind: quantity\n    unit: m\n    list: true\n    description: Length notes.\n    composite: { operation: agree_bounded, roles: [coarse, fine] }\n",
            kilometres("form: direct"),
            "cannot bind a list",
        ),
        (
            LENGTH_COMPOSITE,
            kilometres("form: direct, lsb_units: '10 V'"),
            "cannot convert",
        ),
    ] {
        let case = load_case(&[("mon.yaml", &page(&fields))], &[], extra);
        let msg = format!("{:#}", validate(&case).unwrap_err());
        assert!(msg.contains(detail), "{detail}: {msg}");
    }
}

#[test]
fn direct_form_excludes_roles_and_other_directs_on_the_same_lane() {
    let flags = r#"
  - name: early
    offset: 2
    type: bool
  - name: late
    offset: 3
    type: bool
"#;
    let both = format!(
        r#"
{flags}
  - name: km
    offset: 0
    type: u8
    encoding: {{ kind: scaled_unsigned, lsb_units: "1 km" }}
    provides: {{ concept: test_length, role: coarse, present_when: 'early == true' }}
  - name: hm
    offset: 1
    type: u8
    encoding: {{ kind: scaled_unsigned, lsb_units: "100 m" }}
    provides: {{ concept: test_length, role: fine, present_when: 'early == true' }}
  - name: whole
    offset: 4
    type: u8
    encoding: {{ kind: scaled_unsigned, lsb_units: "1 km" }}
    provides: {{ concept: test_length, form: direct, omit_raw: [0, 1, 255], present_when: 'late == true' }}
"#
    );
    let case = load_case(&[("mon.yaml", &page(&both))], &[], LENGTH_COMPOSITE);
    let msg = rejection(&case, "whole", "test_length");
    assert!(msg.contains("direct form and a composed role"), "{msg}");
    let pair = format!(
        r#"
{flags}
  - name: first
    offset: 0
    type: u8
    encoding: {{ kind: scaled_unsigned, lsb_units: "1 km" }}
    provides: {{ concept: test_length, form: direct, present_when: 'early == true' }}
  - name: second
    offset: 1
    type: u8
    encoding: {{ kind: scaled_unsigned, lsb_units: "1 km" }}
    provides: {{ concept: test_length, form: direct, omit_raw: [255], present_when: 'late == true' }}
"#
    );
    let case = load_case(&[("mon.yaml", &page(&pair))], &[], LENGTH_COMPOSITE);
    let msg = rejection(&case, "second", "test_length");
    assert!(msg.contains("multiple direct bindings"), "{msg}");
}

#[test]
fn direct_form_may_occupy_a_disjoint_revision_or_lane() {
    let split = r#"
  - name: early
    offset: 0
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "1 km" }
    provides: { concept: test_length, form: direct, until: '5.0', omit_raw: [0, 1, 255] }
  - name: km
    offset: 1
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "1 km" }
    provides: { concept: test_length, role: coarse, since: '5.0' }
  - name: hm
    offset: 2
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "100 m" }
    provides: { concept: test_length, role: fine, since: '5.0' }
"#;
    let case = load_case(&[("mon.yaml", &page(split))], &[], LENGTH_COMPOSITE);
    validate(&case).unwrap_or_else(|err| panic!("disjoint revisions must pass: {err:#}"));

    let overlap = r#"
  - name: low_value
    offset: 0
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "1 m" }
    instances: { index: lane, start: 1, end: 4 }
    provides: { concept: reach.om3, role: value }
  - name: low_scale
    offset: 8
    type: u8
    instances: { index: lane, start: 1, end: 4 }
    enum_inline: [{ value: 0, name: one, factor: 1 }]
    provides: { concept: reach.om3, role: scale }
  - name: high_direct
    offset: 16
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "2 m" }
    instances: { index: lane, start: 5, end: 8 }
    provides: { concept: reach.om3, form: direct, omit_raw: [0] }
  - name: other_direct
    offset: 24
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "2 m" }
    instances: { index: lane, start: 5, end: 8 }
    provides: { concept: reach.om3, form: direct }
"#;
    let case = load_case(&[("mon.yaml", &page(overlap))], &[], "");
    let msg = format!("{:#}", validate(&case).unwrap_err());
    assert!(msg.contains("multiple direct bindings"), "{msg}");

    let legal = r#"
  - name: low_value
    offset: 0
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "1 m" }
    instances: { index: lane, start: 1, end: 4 }
    provides: { concept: reach.om3, role: value }
  - name: low_scale
    offset: 8
    type: u8
    instances: { index: lane, start: 1, end: 4 }
    enum_inline: [{ value: 0, name: one, factor: 1 }]
    provides: { concept: reach.om3, role: scale }
  - name: high_direct
    offset: 16
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "2 m" }
    instances: { index: lane, start: 5, end: 8 }
    provides: { concept: reach.om3, form: direct, omit_raw: [0] }
"#;
    let case = load_case(&[("mon.yaml", &page(legal))], &[], "");
    validate(&case).unwrap_or_else(|err| panic!("disjoint lanes must pass: {err:#}"));
}

#[test]
fn storage_octet_exclusion_is_a_one_byte_quantity_value_or_direct_binding() {
    let paired = r#"
  - name: base
    offset: 0
    bit_offset: 0
    bit_width: 6
    type: u6
    encoding: { kind: scaled_unsigned, lsb_units: "1 m" }
    provides: { concept: reach.om3, role: value, omit_if_storage_byte: 255, omit_raw: [0] }
  - name: mult
    offset: 0
    bit_offset: 6
    bit_width: 2
    type: u2
    enum_inline:
      - { value: 0, name: tenth, factor: 0.1 }
      - { value: 1, name: one, factor: 1 }
      - { value: 2, name: ten, factor: 10 }
      - { value: 3, name: hundred, factor: 100 }
    provides: { concept: reach.om3, role: scale }
"#;
    let case = load_case(&[("mon.yaml", &page(paired))], &[], "");
    validate(&case).unwrap_or_else(|err| {
        panic!("masked omission and whole-byte exclusion must both be legal: {err:#}")
    });

    let direct = r#"
  - name: whole
    offset: 0
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "1 m" }
    provides: { concept: reach.om3, form: direct, omit_if_storage_byte: 255, omit_raw: [0, 1] }
"#;
    let case = load_case(&[("mon.yaml", &page(direct))], &[], "");
    validate(&case)
        .unwrap_or_else(|err| panic!("direct form may exclude its storage octet: {err:#}"));

    let plain = r#"
  - name: power
    offset: 0
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "1 mW" }
    provides: { concept: tx_power, project_lane: 1, omit_if_storage_byte: 0 }
"#;
    let case = load_case(&[("mon.yaml", &page(plain))], &[], "");
    validate(&case).unwrap_or_else(|err| {
        panic!("an ordinary quantity may exclude its storage octet: {err:#}")
    });

    let on_scale = paired.replace("role: scale", "role: scale, omit_if_storage_byte: 255");
    let case = load_case(&[("mon.yaml", &page(&on_scale))], &[], "");
    let msg = rejection(&case, "mult", "reach.om3");
    assert!(msg.contains("omit_if_storage_byte"), "{msg}");

    let wide = r#"
  - name: base
    offset: 0
    size_bytes: 2
    type: u16be
    encoding: { kind: scaled_unsigned, lsb_units: "1 m" }
    provides: { concept: reach.om3, role: value, omit_if_storage_byte: 255 }
  - name: mult
    offset: 2
    type: u8
    enum_inline: [{ value: 0, name: one, factor: 1 }]
    provides: { concept: reach.om3, role: scale }
"#;
    let case = load_case(&[("mon.yaml", &page(wide))], &[], "");
    let msg = rejection(&case, "base", "reach.om3");
    assert!(msg.contains("one-byte"), "{msg}");

    let out_of_range = paired.replace("omit_if_storage_byte: 255", "omit_if_storage_byte: 256");
    let case = load_case(&[("mon.yaml", &page(&out_of_range))], &[], "");
    let msg = rejection(&case, "base", "reach.om3");
    assert!(msg.contains("in-range"), "{msg}");
}

/// An older name may be given for an inline code, but only for one that exists.
#[test]
fn enum_name_before_names_an_inline_code() {
    let fields = |entry: &str| {
        page(&format!(
            r#"
  - name: link
    offset: 0
    size_bytes: 1
    type: u8
    provides:
      concept: link_state
      enum_name_before: {{ entry: {entry}, until: "5.3", name: off }}
    enum_inline:
      - {{ value: 0, name: down, unified: down }}
      - {{ value: 1, name: up, unified: up }}
"#
        ))
    };
    validate(&load_case(&[("mon.yaml", &fields("down"))], &[], ""))
        .unwrap_or_else(|err| panic!("an inline code may have an older name: {err:#}"));
    let msg = rejection(
        &load_case(&[("mon.yaml", &fields("dwon"))], &[], ""),
        "link",
        "link_state",
    );
    assert!(msg.contains("has no entry dwon"), "{msg}");

    // The name must be there in each edition that the older name covers.
    let renamed = fields("down")
        + r#"    changed_in:
      - rev: "4.0"
        enum_inline:
          - { value: 0, name: legacy_down, unified: down }
          - { value: 1, name: up, unified: up }
      - rev: "5.3"
        enum_inline:
          - { value: 0, name: down, unified: down }
          - { value: 1, name: up, unified: up }
"#;
    let msg = rejection(
        &load_case(&[("mon.yaml", &renamed)], &[], ""),
        "link",
        "link_state",
    );
    assert!(msg.contains("revision 4.0 has no entry down"), "{msg}");
}

/// `count_offset` turns a zero-based code into the count it denotes. It is legal
/// only where one scalar code is the whole module count.
#[test]
fn count_offset_is_for_a_direct_module_count_of_one_scalar_code() {
    let class = "  - { name: class, code: 9, cardinality: module, kind: count, description: A class number. }\n";
    let good = r#"
  - name: class_code
    offset: 0
    bit_offset: 5
    bit_width: 3
    type: u3
    provides: { concept: class, count_offset: 1 }
"#;
    let check = |fields: &str| load_case(&[("mon.yaml", &page(fields))], &[], class);
    validate(&check(good)).unwrap_or_else(|err| panic!("a direct count may be offset: {err:#}"));

    let row = |shape: &str, provides: &str| {
        format!("  - name: class_code\n    offset: 0\n{shape}    provides: {{ {provides}, count_offset: 1 }}\n")
    };
    for (bad, concept) in [
        // An offset of zero says nothing.
        (good.replace("count_offset: 1", "count_offset: 0"), "class"),
        // Several instances are not one module count.
        (
            row(
                "    type: u8\n    instances: { index: slot, start: 1, end: 2 }\n",
                "concept: class",
            ),
            "class",
        ),
        // Decimal text has its own decoder.
        (
            row("    size_bytes: 2\n    type: ascii\n", "concept: class"),
            "class",
        ),
        // A scaled field decodes to a quantity, not to a code.
        (
            row(
                "    type: u8\n    encoding: { kind: scaled_unsigned, lsb_units: \"1 mW\" }\n",
                "concept: class",
            ),
            "class",
        ),
        // So does a half-precision field, without an encoding of its own.
        (
            row(
                "    size_bytes: 2\n    type: f16be\n    unit: ratio\n",
                "concept: class",
            ),
            "class",
        ),
        // A record member may use another decoder.
        (
            row("    type: u8\n", "concept: date_code.year"),
            "date_code.year",
        ),
        // Not a count.
        (
            row(
                "    type: u8\n    encoding: { kind: scaled_unsigned, lsb_units: \"1 mW\" }\n",
                "concept: tx_power, project_lane: 1",
            ),
            "tx_power",
        ),
    ] {
        let msg = rejection(&check(&bad), "class_code", concept);
        assert!(msg.contains("count_offset"), "{bad}\n{msg}");
    }
}

#[test]
fn cmis_cable_length_census_is_scale_or_the_existing_direct_form() {
    use openxcvr_codegen::ir::unified::ResolvedFactor;
    use openxcvr_codegen::presence::EmittedPresence;

    fn comparisons(presence: &EmittedPresence, out: &mut Vec<(String, String, u64)>) {
        match presence {
            EmittedPresence::All(parts) | EmittedPresence::Any(parts) => {
                for part in parts {
                    comparisons(part, out);
                }
            }
            EmittedPresence::Compare { prerequisite, op } => {
                out.push((
                    prerequisite.field.clone(),
                    op.clone(),
                    prerequisite.expected,
                ));
            }
            EmittedPresence::Equals(equals) => {
                out.push((equals.field.clone(), "==".into(), equals.expected));
            }
            _ => {}
        }
    }

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let unified = load_unified_schemas(&root.join("unified")).expect("schemas/unified");
    let specs = ["cmis", "sff-8636", "sff-8472"];
    let mut pages = Vec::new();
    let mut enums = Vec::new();
    let mut infos = Vec::new();
    for spec in specs {
        let page_paths = IndexLoader::collect_page_schemas(&root, Some(spec)).unwrap();
        let enum_paths = IndexLoader::collect_enum_schemas(&root, Some(spec)).unwrap();
        let loaded_pages: Vec<_> = page_paths
            .iter()
            .map(|path| load_page_schema(path).unwrap())
            .collect();
        let info = catalog_info_from_pages(&loaded_pages);
        pages.push(loaded_pages);
        enums.push(
            enum_paths
                .iter()
                .map(|path| load_enum_schema(path).unwrap())
                .collect::<Vec<_>>(),
        );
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
    let model = validate_unified_bindings(&unified, &families).expect("real families");
    let tenth = ResolvedFactor::Bits(0.1_f64.to_bits());
    let mut seen = 0u32;
    for family in &model.families {
        for revision in &family.revisions {
            let rows: Vec<_> = revision
                .bindings
                .iter()
                .filter(|binding| binding.concept == "reach.cable_actual")
                .collect();
            let rev = revision.rev.parts();
            match family.spec.as_str() {
                "cmis" => {
                    assert_eq!(rows.len(), 2, "CMIS {rev:?}");
                    let value = rows
                        .iter()
                        .find(|b| b.role.as_deref() == Some("value"))
                        .unwrap();
                    let scale = rows
                        .iter()
                        .find(|b| b.role.as_deref() == Some("scale"))
                        .unwrap();
                    assert_eq!(value.field, "base_length");
                    assert_eq!(scale.field, "length_multiplier");
                    assert_eq!(value.omit_storage_byte, Some(255));
                    assert_eq!(scale.omit_storage_byte, None);
                    assert!(scale.omit_raw.is_empty());
                    if rev >= (5, 0) {
                        assert_eq!(value.omit_raw, &[0], "CMIS {rev:?}");
                    } else {
                        assert!(value.omit_raw.is_empty(), "CMIS {rev:?}");
                    }
                    let factors: Vec<_> = scale
                        .entries
                        .iter()
                        .map(|entry| entry.factor.clone())
                        .collect();
                    assert_eq!(
                        factors,
                        vec![
                            Some(tenth.clone()),
                            Some(ResolvedFactor::Integer(1)),
                            Some(ResolvedFactor::Integer(10)),
                            Some(ResolvedFactor::Integer(100)),
                        ]
                    );
                    let lane_max = if rev >= (5, 3) { 27 } else { 26 };
                    for binding in [value, scale] {
                        let mut found = Vec::new();
                        comparisons(&binding.presence, &mut found);
                        found.sort();
                        assert_eq!(
                            found,
                            vec![
                                ("far_end_configuration".into(), "<=".into(), lane_max),
                                ("far_end_configuration".into(), ">=".into(), 1),
                                ("lower_memory.media_type".into(), "==".into(), 3),
                                ("lower_memory.media_type".into(), "==".into(), 4),
                            ],
                            "CMIS {rev:?} {}",
                            binding.field
                        );
                    }
                    seen += 2;
                }
                "sff-8636" => {
                    if matches!(rev, (2, 11) | (2, 12)) {
                        assert_eq!(rows.len(), 1, "QSFP {rev:?}");
                        assert!(rows[0].role.is_none());
                        assert_eq!(rows[0].field, "length_cable_or_om4");
                        assert_eq!(rows[0].omit_storage_byte, None);
                        assert_eq!(rows[0].omit_raw, &[0, 1, 255]);
                        seen += 1;
                    } else {
                        assert!(rows.is_empty(), "QSFP {rev:?}");
                    }
                }
                "sff-8472" => {
                    if rev >= (12, 3) {
                        assert_eq!(rows.len(), 1, "SFP {rev:?}");
                        assert!(rows[0].role.is_none());
                        assert_eq!(rows[0].omit_storage_byte, None);
                        assert_eq!(rows[0].omit_raw, &[0, 255]);
                        seen += 1;
                    } else {
                        assert!(rows.is_empty(), "SFP {rev:?}");
                    }
                }
                other => panic!("unexpected family {other}"),
            }
        }
    }
    // Seven CMIS editions × two operands, two QSFP editions, and SFP 12.3–12.5.
    assert_eq!(seen, 7 * 2 + 2 + 3);

    for family in &model.families {
        if family.spec != "cmis" {
            let smf = family.revisions.iter().flat_map(|revision| {
                revision
                    .bindings
                    .iter()
                    .filter(|binding| binding.concept == "reach.smf" && binding.cmis_smf.is_some())
            });
            assert!(
                smf.count() == 0,
                "{} must not use the CMIS conversion",
                family.spec
            );
            continue;
        }
        for revision in &family.revisions {
            let rev = revision.rev.parts();
            let rows: Vec<_> = revision
                .bindings
                .iter()
                .filter(|binding| binding.concept == "reach.smf")
                .collect();
            assert_eq!(rows.len(), 1, "CMIS {rev:?}");
            assert!(rows[0].role.is_none());
            assert_eq!(rows[0].field, "base_length_smf");
            assert!(rows[0].omit_raw.is_empty());
            assert!(rows[0].omit_storage_byte.is_none());
            let spec = rows[0].cmis_smf.as_ref().expect("conversion");
            let factors: Vec<_> = match rev {
                (3, 0) | (4, 0) => vec![100, 1000],
                _ => vec![100, 1000, 10000],
            };
            assert_eq!(spec.factors_m, factors, "CMIS {rev:?}");
            if rev >= (5, 3) {
                let extension = spec.extension.as_ref().expect("extension");
                assert_eq!(extension.field, "length_multiplier_smf2");
                assert_eq!(extension.factors_m, vec![50000, 100000, 200000, 500000]);
            } else {
                assert!(spec.extension.is_none(), "CMIS {rev:?}");
            }
            let mut found = Vec::new();
            comparisons(&rows[0].presence, &mut found);
            assert!(found
                .iter()
                .any(|item| item.0 == "lower_memory.memory_model" && item.2 == 0));
            assert!(found
                .iter()
                .any(|item| item.0 == "lower_memory.media_type" && item.2 == 2));
            let connectors: Vec<_> = found
                .iter()
                .filter(|item| item.0 == "page_00h_administrative.connector_type")
                .map(|item| item.2)
                .collect();
            for excluded in [0x00, 0x0b, 0x23] {
                assert!(
                    !connectors.contains(&excluded),
                    "CMIS {rev:?} {excluded:#x}"
                );
            }
            assert!(connectors.contains(&0x07), "CMIS {rev:?}");
            assert!(
                revision
                    .bindings
                    .iter()
                    .all(|binding| binding.field != "length_multiplier_smf2"),
                "extension is not an operand"
            );
        }
    }
}

#[test]
fn record_list_member_instances_are_local_to_their_source_page() {
    let area = r#"
  - name: declarations
    code: 9
    cardinality: module
    kind: record
    list: true
    description: Ordered declarations.
    members:
      - { name: code, code: 10, kind: count, description: Raw code. }
"#;
    let instanced = |field| {
        format!(
            r#"
  - name: {field}
    offset_expr: "4 * (slot - 1)"
    type: u8
    instances: {{ index: slot, start: 1, end: 2 }}
    provides: {{ concept: declarations.code, since: "4.0", until: "5.3" }}
"#
        )
    };
    let first = instanced("first");
    let second = instanced("second");
    let lower = page(&first);
    let upper = page(&second)
        .replace("Mon", "Upper")
        .replace("lower", "01h");
    let case = load_case(&[("mon.yaml", &lower), ("upper.yaml", &upper)], &[], area);
    validate(&case).unwrap_or_else(|err| panic!("local page instances must pass: {err:#}"));
    let second = second.replace("4 * (slot - 1)", "16 + 4 * (slot - 1)");
    let overlapping = page(&format!("{first}{second}"));
    let case = load_case(&[("mon.yaml", &overlapping)], &[], area);
    let msg = rejection(&case, "second", "declarations.code");
    assert!(msg.contains("lane 1 at revision 4.0"), "{msg}");
}

#[test]
fn compliance_tables_require_mask_footprints_and_nonconflicting_passive_evidence() {
    let sources = r#"  - name: declaration
    offset: 3
    bit_offset: 4
    bit_width: 1
    type: bool
    access: ro
  - name: selector
    offset: 4
    type: u8
    access: ro
"#;
    let extra = r#"  - { name: applications, code: 9, cardinality: module, kind: record, list: true, description: Application declarations. }
compliance_tables:
  - spec: sff-8472
    revisions: ["12.4"]
    page: Mon
    namespace: example_table
    passive: "test edition: static identification bytes"
    sources:
      - byte: 3
        bits: {4: "Example interface"}
        when: [{byte: 4, mask: 2, equals: 2}]
"#;
    let check = |fields: &str, extra: &str| {
        let fixture = page(fields).replace("page_address: lower", "page_address: A0h");
        validate_as(
            &load_case(&[("mon.yaml", &fixture)], &[], extra),
            "sff-8472",
        )
        .map_err(|e| format!("{e:#}"))
    };
    check(sources, extra).unwrap();
    for (invalid, message) in [
        (
            extra.replace("bits: {4:", "bits: {3:"),
            "outside the Mon:3 catalog footprint",
        ),
        (
            extra.replace("equals: 2", "equals: 4"),
            "selector value outside mask",
        ),
        (
            extra
                .replace("static identification bytes", "")
                .replace("test edition: ", ""),
            "missing passive-byte provenance",
        ),
        (extra.replace("12.4", "12.99"), "unknown compliance edition"),
    ] {
        let err = check(sources, &invalid).unwrap_err();
        assert!(err.contains(message), "{err}");
    }
    // The planner reads a whole byte. A restrictive effect on another bit
    // must veto the read, even when its field never supplies a list member.
    let alias = format!(
        "{sources}{}",
        r#"  - name: restrictive_alias
    offset: 3
    bit_offset: 0
    bit_width: 1
    type: bool
    access: ro
    read_effect: clear_on_read
"#
    );
    assert!(check(&alias, extra)
        .unwrap_err()
        .contains("passive compliance read conflicts with restrictive_alias"));
}

fn selector_case(selector: &str, cases: &str) -> Case {
    let fields = format!(
        r#"
  - name: selector
    offset: 0
    type: {selector}
  - name: selected
    offset: 1
    type: u8
    provides: test_count
    variants:
      discriminator: {{ field: selector }}
      cases:
{cases}
"#
    );
    let extra = "  - { name: test_count, code: 9, cardinality: module, kind: count, description: A selected count. }\n";
    load_case(&[("mon.yaml", &page(&fields))], &[], extra)
}

fn emit_selector_case(case: &Case) -> anyhow::Result<String> {
    let model = validate_unified_bindings(
        &case.unified,
        &[UnifiedFamilyInput {
            spec: "cmis",
            pages: &case.pages,
            enums: &case.enums,
            catalog_info: &case.info,
        }],
    )?;
    let files = openxcvr_codegen::emitters::rust::unified::emit_unified(&model)?;
    Ok(files
        .into_iter()
        .map(|file| file.contents)
        .collect::<Vec<_>>()
        .join("\n"))
}

#[test]
fn variant_selectors_keep_native_booleans_distinct_from_strings() {
    let cases = "        - when: { value: false }\n        - when: { value: true }";
    let emitted = emit_selector_case(&selector_case("bool", cases)).unwrap();
    for code in [0, 1] {
        assert!(emitted.contains(&format!("VariantCase {{ when: {code},")));
    }
    for flag in ["true", "false"] {
        let quoted = cases.replace(flag, &format!("'{flag}'"));
        let msg = rejection(&selector_case("bool", &quoted), "selected", "test_count");
        assert!(msg.contains("variant case `when`"), "{msg}");
    }
}

#[test]
fn variant_selectors_reject_ambiguous_lowered_codes() {
    for cases in [
        "        - when: { value: false }\n        - when: { value: 0 }",
        "        - when: true\n        - when: { value: '1' }",
        "        - when: 7\n        - when: { value: 7 }",
    ] {
        let msg = rejection(&selector_case("u8", cases), "selected", "test_count");
        assert!(msg.contains("duplicate variant selector code"), "{msg}");
        assert!(msg.contains("revision 3.0"), "{msg}");
    }
}

#[test]
fn variant_selectors_preserve_integer_codes() {
    let cases = "        - when: { value: 7 }\n        - when: 11\n        - when: { value: '19' }";
    let emitted = emit_selector_case(&selector_case("u8", cases)).unwrap();
    for code in [7, 11, 19] {
        assert!(emitted.contains(&format!("VariantCase {{ when: {code},")));
    }
}

#[test]
fn scalar_lane_projection_is_explicit_and_cannot_relabel_a_lane() {
    let module = "  - { name: module_power, code: 9, cardinality: module, kind: quantity, unit: mW, description: Module power. }\n";
    let projected = "    provides: { concept: tx_power, project_lane: 1 }\n";
    let scalar = |extra: &str| scaled("monitor", 0, "0.1 uW", extra);
    let checked = |fields: &str| load_case(&[("mon.yaml", &page(fields))], &[], module);

    // Deleting the declaration is not equivalent to a single-lane binding.
    let msg = rejection(
        &checked(&scalar("    provides: tx_power\n")),
        "monitor",
        "tx_power",
    );
    assert!(
        msg.contains("requires explicit provides.project_lane"),
        "{msg}"
    );
    validate(&checked(&scalar(projected))).unwrap_or_else(|e| panic!("{e}"));

    for (declaration, concept, error) in [
        (
            projected.replace("tx_power", "module_power"),
            "module_power",
            "requires a direct lane quantity",
        ),
        (
            format!("    instances: {{ index: lane, start: 1, end: 1 }}\n{projected}"),
            "tx_power",
            "requires a scalar source",
        ),
        (projected.replace(": 1", ": 2"), "tx_power", "must be 1"),
    ] {
        let msg = rejection(&checked(&scalar(&declaration)), "monitor", concept);
        assert!(msg.contains(error), "{msg}");
    }
}

#[test]
fn a_numeric_instance_selects_the_dimension_not_an_enum_payload() {
    let extra = "  - {name: bound, code: 55, cardinality: module, kind: quantity, unit: V, description: Bound.}\n";
    let fields = r#"
  - name: thresholds
    instances: { index: severity, start: 0, end: 1 }
    offset_expr: "2 * severity"
    size_bytes: 2
    type: u16be
    encoding: { kind: scaled_unsigned, lsb_units: "100 uV" }
    enum_inline:
      - { value: 0, name: high_alarm, description: High. }
      - { value: 1, name: low_alarm, description: Low. }
    provides: { concept: bound, instance: 1 }
"#;
    let case = load_case(&[("mon.yaml", &page(fields))], &[], extra);
    let family = UnifiedFamilyInput {
        spec: "cmis",
        pages: &case.pages,
        enums: &case.enums,
        catalog_info: &case.info,
    };
    let model = validate_unified_bindings(&case.unified, &[family]).unwrap();
    for revision in &model.families[0].revisions {
        let bound = revision
            .bindings
            .iter()
            .find(|b| b.concept == "bound")
            .unwrap();
        assert_eq!(
            bound.instance,
            Some(openxcvr_codegen::ir::pages::BindingInstance::Index(1))
        );
        assert!(bound.entries.is_empty() && bound.variants.is_empty());
    }
    let invalid = fields.replace("instance: 1", "instance: 2");
    let case = load_case(&[("mon.yaml", &page(&invalid))], &[], extra);
    assert!(rejection(&case, "thresholds", "bound").contains("in-range index"));
}
