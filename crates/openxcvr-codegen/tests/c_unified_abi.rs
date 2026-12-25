//! Compile and execute both encodings, including every generated layout field.
//! Synthetic codes deliberately have gaps and differ from vocabulary positions.
use std::{collections::BTreeMap, fs, process::Command};

use openxcvr_codegen::{
    emitters::c::unified::emit_unified,
    ir::unified::{UnifiedFile, UnifiedModel},
    parser::unified::UnifiedSchemas,
    validator::validate_unified_bindings,
};

fn model() -> UnifiedModel {
    let vocabulary = serde_norway::from_str(
        r#"
schema: openxcvr.unified_vocabulary.v1
kind: unified_vocabulary
id: unified
title: All kinds
units:
  - {name: C, dimension: temperature, description: Celsius.}
  - {name: dBm, dimension: optical_power, description: Optical power.}
operations: []
enumerations:
  - name: state
    description: A state.
    values:
      - {name: ready, code: 19, description: Ready.}
      - {name: fault, code: 7, description: Fault.}
areas:
  - {name: readings, code: 41, call: readings, description: Readings.}
  - {name: identity, code: 2, call: identity, description: Identity.}
  - {name: media, code: 101, call: media, description: Media.}
  - {name: health, code: 103, call: health, description: Health.}
  - {name: status, code: 107, call: status, description: Status.}
"#,
    )
    .unwrap();
    let area = serde_norway::from_str(r#"
schema: openxcvr.unified_area.v1
kind: unified_area
area: readings
concepts:
  - {name: label, code: 11, cardinality: module, kind: text, description: Text.}
  - {name: number, code: 29, cardinality: module, kind: count, description: Count.}
  - {name: enabled, code: 5, cardinality: module, kind: flag, description: Flag.}
  - {name: temperature, code: 37, cardinality: module, kind: quantity, unit: C, description: Celsius.}
  - {name: power, code: 23, cardinality: module, kind: quantity, unit: dBm, description: dBm.}
  - {name: state, code: 31, cardinality: module, kind: enumeration, enumeration: state, description: State.}
  - name: date
    code: 43
    cardinality: module
    kind: record
    description: Record.
    members:
      - {name: year, code: 47, kind: count, description: Year.}
      - {name: lot, code: 53, kind: text, description: Lot.}
      - {name: flags, code: 59, kind: flag, list: true, description: Flags.}
  - {name: names, code: 61, cardinality: module, kind: text, list: true, description: Names.}
  - {name: powers, code: 67, cardinality: lane, kind: quantity, unit: dBm, description: Powers.}
  - {name: counters, code: 71, cardinality: lane, kind: count, list: true, description: Lane lists.}
  - name: history
    code: 73
    cardinality: module
    kind: record
    list: true
    description: Record list.
    members:
      - {name: value, code: 79, kind: count, description: Value.}
  - name: lanes
    code: 83
    cardinality: lane
    kind: record
    description: Lane records.
    members:
      - {name: state, code: 89, kind: enumeration, enumeration: state, description: State.}
"#).unwrap();
    let identity = serde_norway::from_str(
        r#"
schema: openxcvr.unified_area.v1
kind: unified_area
area: identity
concepts:
  - {name: vendor, code: 97, cardinality: module, kind: text, description: Vendor.}
"#,
    )
    .unwrap();
    validate_unified_bindings(
        &UnifiedSchemas {
            vocabulary,
            areas: vec![area, identity],
        },
        &[],
    )
    .unwrap()
}

fn outputs() -> Vec<UnifiedFile> {
    emit_unified(&model()).unwrap()
}

#[test]
fn codes_are_vocabulary_identities_not_positions() {
    let files = outputs();
    let header = &files[0].contents;
    let rust = &files[1].contents;
    // Literal vocabulary identities from the synthetic YAML above and fixed
    // carrier ABI identities, including the procedure report discriminants.
    // Do not derive this oracle from the model, emitter, or emitted header.
    assert!(header
        .lines()
        .any(|line| line == "uint32_t openxcvr_unified_abi_version(void);"));
    let expected = BTreeMap::from([
        ("ABI_VERSION", 1),
        ("ERROR_KIND_UNSUPPORTED", 1),
        ("ERROR_KIND_UNKNOWN_REVISION", 2),
        ("ERROR_KIND_UNKNOWN_IDENTIFIER", 3),
        ("ERROR_KIND_NOT_SUPPLIED", 4),
        ("ERROR_KIND_INVALID_DATA", 5),
        ("ERROR_KIND_TRANSPORT", 6),
        ("ERROR_KIND_STATE_CHANGING_READ", 7),
        ("ERROR_KIND_INVALID_REQUEST", 8),
        ("ERROR_KIND_NOT_READY", 9),
        ("FAMILY_CMIS", 1),
        ("FAMILY_SFF_8636", 2),
        ("FAMILY_SFF_8472", 3),
        ("REASON_FAMILY_HAS_NONE", 1),
        ("REASON_REVISION_HAS_NONE", 2),
        ("REASON_NOT_ADVERTISED", 3),
        ("REASON_NOT_SUPPLIED", 4),
        ("CONCEPT_LABEL", 11),
        ("CONCEPT_NUMBER", 29),
        ("CONCEPT_ENABLED", 5),
        ("CONCEPT_TEMPERATURE", 37),
        ("CONCEPT_POWER", 23),
        ("CONCEPT_STATE", 31),
        ("CONCEPT_DATE", 43),
        ("CONCEPT_DATE_YEAR", 47),
        ("CONCEPT_DATE_LOT", 53),
        ("CONCEPT_DATE_FLAGS", 59),
        ("CONCEPT_NAMES", 61),
        ("CONCEPT_POWERS", 67),
        ("CONCEPT_COUNTERS", 71),
        ("CONCEPT_HISTORY", 73),
        ("CONCEPT_HISTORY_VALUE", 79),
        ("CONCEPT_LANES", 83),
        ("CONCEPT_LANES_STATE", 89),
        ("CONCEPT_VENDOR", 97),
        ("AREA_READINGS", 41),
        ("AREA_IDENTITY", 2),
        ("AREA_MEDIA", 101),
        ("AREA_HEALTH", 103),
        ("AREA_STATUS", 107),
        ("MEDIA_VERSION", 1),
        ("HEALTH_VERSION", 1),
        ("STATUS_VERSION", 1),
        ("SUMMARY_VERSION", 1),
        ("FIELD_VERSION", 1),
        ("RAW_PAGE_VERSION", 1),
        ("PAGE_SET_VERSION", 1),
        ("FIELD_KIND_SCALED", 1),
        ("FIELD_KIND_RAW", 2),
        ("FIELD_KIND_TEXT", 3),
        ("FIELD_KIND_BYTES", 4),
        ("PROCEDURE_REPORT_KIND_WRITTEN", 1),
        ("PROCEDURE_REPORT_KIND_READ", 2),
        ("PROCEDURE_REPORT_KIND_WAITED", 3),
        ("PROCEDURE_REPORT_KIND_FAILED", 4),
        ("CONTROL_OUTCOME_CONFIRMED", 1),
        ("CONTROL_OUTCOME_UNCHANGED", 2),
        ("CONTROL_OUTCOME_NOT_HELD", 3),
        ("TRANSPORT_ERROR_KIND_NONE", 0),
        ("TRANSPORT_ERROR_KIND_INVALID", 1),
        ("TRANSPORT_ERROR_KIND_UNSUPPORTED", 2),
        ("TRANSPORT_ERROR_KIND_BUSY", 3),
        ("TRANSPORT_ERROR_KIND_PERMISSION_DENIED", 4),
        ("TRANSPORT_ERROR_KIND_DISCONNECTED", 5),
        ("TRANSPORT_ERROR_KIND_TIMEOUT", 6),
        ("TRANSPORT_ERROR_KIND_NACK", 7),
        ("TRANSPORT_ERROR_KIND_PROTOCOL", 8),
        ("TRANSPORT_ERROR_KIND_SHORT_TRANSFER", 9),
        ("TRANSPORT_ERROR_KIND_IO", 10),
        ("CDB_REPLY_VERSION", 1),
        ("MST_SWITCH_VERSION", 1),
        ("STATE_NONE", 0),
        ("STATE_READY", 19),
        ("STATE_FAULT", 7),
        ("READINGS_VERSION", 1),
        ("IDENTITY_VERSION", 1),
    ]);
    let mut constants = BTreeMap::new();
    for line in header.lines() {
        if let Some(rest) = line.strip_prefix("#define OPENXCVR_UNIFIED_") {
            if rest == "H" {
                continue; // Include guard, not an ABI constant.
            }
            let (name, value) = rest.split_once(' ').unwrap();
            let value = if name == "ABI_VERSION" {
                value.strip_suffix('u').expect("unsigned C ABI version")
            } else {
                value
            };
            assert!(
                constants
                    .insert(name, value.parse::<i32>().unwrap())
                    .is_none(),
                "duplicate C constant {name}"
            );
        }
    }
    assert_eq!(
        constants, expected,
        "C constant inventory differs from the vocabulary and carrier ABI"
    );
    for (name, value) in &expected {
        let name = format!("OPENXCVR_UNIFIED_{name}");
        let suffix = if name == "OPENXCVR_UNIFIED_ABI_VERSION" {
            "u"
        } else {
            ""
        };
        assert!(
            header
                .lines()
                .any(|line| line == format!("#define {name} {value}{suffix}")),
            "wrong C constant {name}: {value}"
        );
        let ty = if name.ends_with("_VERSION") {
            "u32"
        } else {
            "i32"
        };
        assert!(
            rust.lines()
                .any(|line| line == format!("pub const {name}: {ty} = {value};")),
            "wrong Rust constant {name}: {value}"
        );
    }
}

fn run(command: &mut Command) -> std::process::Output {
    let output = command
        .output()
        .unwrap_or_else(|e| panic!("{command:?}: {e}"));
    assert!(
        output.status.success(),
        "{command:?}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

// Use a named struct for C99 alignment and unsigned long for the small ABI
// dimensions, since some Windows C runtimes do not support %zu.
fn emit_layout(name: &str, declarations: &mut String, c: &mut String, rust: &mut String) {
    declarations.push_str(&format!(
        "struct openxcvr_align_{name} {{ char pad; {name} value; }};\n"
    ));
    c.push_str(&format!(
        "printf(\"{name}.size=%lu\\n\", (unsigned long)sizeof({name}));\n\
         printf(\"{name}.align=%lu\\n\", (unsigned long)offsetof(struct openxcvr_align_{name}, value));\n"
    ));
    rust.push_str(&format!("println!(\"{name}.size={{}}\", core::mem::size_of::<{name}>());\nprintln!(\"{name}.align={{}}\", core::mem::align_of::<{name}>());\n"));
}

#[test]
fn c_and_rust_layouts_and_typed_setters_agree() {
    match Command::new("cc").arg("--version").output() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("SKIP c_unified_abi: cc is absent (CI requires cc)");
            return;
        }
        Err(err) => panic!("cannot run cc: {err}"),
        Ok(output) => assert!(output.status.success(), "cc --version failed"),
    }
    let dir = tempfile::tempdir().unwrap();
    let files = outputs();
    for file in &files {
        let path = dir.path().join(&file.path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, &file.contents).unwrap();
    }
    let header = &files[0].contents;
    let mut c_declarations =
        String::from("#include <stdio.h>\n#include \"include/openxcvr/unified.h\"\n");
    let mut c = String::from("int main(void) {\n");
    let mut rust = String::from("#[allow(dead_code)]\n#[path = \"unified-ffi/src/generated.rs\"] mod generated;\nuse generated::*;\nfn main() {\n");
    // Walk the complete published inventory, not a hand-picked ABI subset.
    // Offset-of-based alignment is C99, unlike C11 _Alignof.
    let mut current = "";
    let mut fields = BTreeMap::<&str, Vec<(&str, &str)>>::new();
    for line in header.lines() {
        if let Some(rest) = line.strip_prefix("typedef struct ") {
            if rest.ends_with(';') {
                continue;
            } // Opaque handle declaration.
            current = rest.strip_suffix(" {").unwrap();
            assert!(
                fields.insert(current, vec![]).is_none(),
                "duplicate struct {current}"
            );
            emit_layout(current, &mut c_declarations, &mut c, &mut rust);
        } else if line.starts_with('}') && !current.is_empty() {
            assert_eq!(line, format!("}} {current};"));
            current = "";
        } else if !current.is_empty() && line.starts_with("    ") {
            let (ty, field) = if let Some((_, rest)) = line.split_once("(*") {
                // Keep the literal callback signature in the inventory oracle.
                (line.trim(), rest.split_once(')').unwrap().0)
            } else {
                line.trim()
                    .strip_suffix(';')
                    .unwrap()
                    .rsplit_once(' ')
                    .unwrap()
            };
            fields.get_mut(current).unwrap().push((ty, field));
            c.push_str(&format!(
                "printf(\"{current}.{field}=%lu\\n\", (unsigned long)offsetof({current}, {field}));\n"
            ));
            rust.push_str(&format!("println!(\"{current}.{field}={{}}\", core::mem::offset_of!({current}, r#{field}));\n"));
        } else if let Some(rest) = line.strip_prefix("#define OPENXCVR_UNIFIED_") {
            if let Some((name, _)) = rest.split_once(' ') {
                let name = format!("OPENXCVR_UNIFIED_{name}");
                c.push_str(&format!("printf(\"{name}=%ld\\n\", (long){name});\n"));
                rust.push_str(&format!("println!(\"{name}={{}}\", {name});\n"));
            }
        } else if let Some(rest) = line.strip_prefix("typedef int32_t ") {
            let name = rest.trim_end_matches(';');
            emit_layout(name, &mut c_declarations, &mut c, &mut rust);
        }
    }
    // Complete literal oracle, hand-written from the synthetic vocabulary and
    // c12.md B. Types and order are contract, not just C/Rust agreement.
    let expected: BTreeMap<_, _> = EXPECTED_STRUCTS
        .iter()
        .map(|&(name, members)| (name, members.to_vec()))
        .collect();
    assert_eq!(
        fields, expected,
        "C struct inventory differs from vocabulary"
    );
    c.push_str(r#"
if (offsetof(openxcvr_unified_options, assume_nearest_revision) != sizeof(size_t) ||
    offsetof(openxcvr_unified_options, acknowledge_startup_interrupt) != sizeof(size_t) + sizeof(bool) ||
    sizeof(((openxcvr_unified_options *)0)->acknowledge_startup_interrupt) != sizeof(bool)) return 1;
return 0;
}
"#);
    rust.push_str(SETTER_TESTS);
    // Compare every logical field after rejected operations; reading struct
    // padding as bytes would be UB, even after starting from a zeroed value.
    rust.push_str("let before = format!(\"{:?}\", result);\n");
    for (concept, leaf) in [
        (97, "Leaf::Text { data: text, len: 3 }"),
        (11, "Leaf::Count(999)"),
        (43, "Leaf::Count(2)"),
        (47, "Leaf::Flag(false)"),
        (59, "Leaf::Count(0)"),
        (61, "Leaf::Text { data: text, len: 3 }"),
        (67, "Leaf::Quantity(2.0)"),
        (999, "Leaf::Flag(true)"),
    ] {
        rust.push_str(&format!("assert!(result.set({concept}, {leaf}).is_err());\nassert_eq!(format!(\"{{:?}}\", result), before);\n"));
    }
    rust.push_str("}\n");
    c_declarations.push_str(&c);
    fs::write(dir.path().join("c.c"), c_declarations).unwrap();
    fs::write(dir.path().join("rust.rs"), rust).unwrap();
    let c_exe = format!("c{}", std::env::consts::EXE_SUFFIX);
    let rust_exe = format!("rust{}", std::env::consts::EXE_SUFFIX);
    run(Command::new("cc").current_dir(dir.path()).args([
        "-std=c99",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-pedantic",
        "c.c",
        "-o",
        &c_exe,
    ]));
    run(Command::new("rustc").current_dir(dir.path()).args([
        "--edition",
        "2021",
        "-Dwarnings",
        "rust.rs",
        "-o",
        &rust_exe,
    ]));
    let c = run(&mut Command::new(dir.path().join(c_exe)));
    let rust = run(&mut Command::new(dir.path().join(rust_exe)));
    assert_eq!(
        String::from_utf8(c.stdout).unwrap().replace("\r\n", "\n"),
        String::from_utf8(rust.stdout)
            .unwrap()
            .replace("\r\n", "\n"),
        "C/Rust ABI layout or constants diverged"
    );
}

// Each tuple is (C type, member name). List wraps the kind; lane wraps that
// element (including its list, if any). Neither wrapper adds per-element has_.
const EXPECTED_STRUCTS: &[(&str, &[(&str, &str)])] = &[
    ("openxcvr_unified_bytes", &[("const uint8_t *", "data"), ("size_t", "len")]),
    ("openxcvr_unified_page_input", &[("const char *", "label"), ("openxcvr_unified_bytes", "bytes")]),
    ("openxcvr_unified_field", &[
        ("size_t", "size"), ("uint32_t", "version"), ("openxcvr_unified_standard", "standard"),
        ("openxcvr_unified_text", "name"), ("uint16_t", "lane"), ("openxcvr_unified_text", "unit"),
        ("openxcvr_unified_field_kind", "kind"), ("double", "scaled"), ("uint64_t", "raw_code"),
        ("openxcvr_unified_text", "text"), ("openxcvr_unified_bytes", "bytes"),
        ("openxcvr_unified_text", "page_id"), ("openxcvr_unified_text", "page"),
        ("uint8_t", "bank"), ("uint8_t", "offset"), ("uint16_t", "len"),
        ("uint8_t", "bit_offset"), ("uint16_t", "bit_width"), ("openxcvr_unified_bytes", "raw"),
    ]),
    ("openxcvr_unified_write_only_bits", &[("uint8_t", "offset"), ("uint8_t", "mask")]),
    ("openxcvr_unified_raw_page", &[
        ("size_t", "size"), ("uint32_t", "version"), ("openxcvr_unified_standard", "standard"),
        ("uint8_t", "bank"), ("openxcvr_unified_text", "page"), ("uint8_t", "offset"),
        ("openxcvr_unified_bytes", "bytes"), ("const openxcvr_unified_write_only_bits *", "write_only"),
        ("size_t", "write_only_count"), ("const openxcvr_unified_text *", "effects"), ("size_t", "effect_count"),
    ]),
    ("openxcvr_unified_omitted_page", &[
        ("uint8_t", "bank"), ("openxcvr_unified_text", "page"), ("const openxcvr_unified_text *", "effects"),
        ("size_t", "effect_count"), ("openxcvr_unified_text", "use_instead"), ("openxcvr_unified_text", "reason"),
    ]),
    ("openxcvr_unified_page_set", &[
        ("size_t", "size"), ("uint32_t", "version"), ("openxcvr_unified_standard", "standard"),
        ("const openxcvr_unified_raw_page *", "pages"), ("size_t", "pages_count"),
        ("const openxcvr_unified_omitted_page *", "left_out"), ("size_t", "left_out_count"),
        ("const openxcvr_unified_omitted_page *", "absent"), ("size_t", "absent_count"),
        ("const openxcvr_unified_omitted_page *", "unresolved"), ("size_t", "unresolved_count"),
    ]),
    ("openxcvr_unified_transport_error", &[
        ("openxcvr_unified_transport_error_kind", "kind"), ("bool", "write_may_have_applied"),
    ]),
    ("openxcvr_unified_cdb_reply", &[
        ("size_t", "size"), ("uint32_t", "version"), ("uint8_t", "status"), ("openxcvr_unified_bytes", "bytes"),
    ]),
    ("openxcvr_unified_mst_cage", &[
        ("uint16_t", "cage"), ("uint8_t", "slot"), ("uint8_t", "module"), ("bool", "present"),
        ("uint8_t", "oper_status"), ("uint8_t", "error_type"),
    ]),
    ("openxcvr_unified_mst_switch", &[
        ("size_t", "size"), ("uint32_t", "version"), ("openxcvr_unified_text", "device"),
        ("openxcvr_unified_text", "chip"), ("openxcvr_unified_text", "firmware"), ("openxcvr_unified_text", "psid"),
        ("const openxcvr_unified_mst_cage *", "cages"), ("size_t", "cage_count"),
        ("const openxcvr_unified_text *", "error_texts"),
    ]),
    (
        "openxcvr_unified_media",
        &[
            ("size_t", "size"),
            ("uint32_t", "version"),
            ("openxcvr_unified_standard", "standard"),
        ],
    ),
    (
        "openxcvr_unified_health",
        &[
            ("size_t", "size"),
            ("uint32_t", "version"),
            ("openxcvr_unified_standard", "standard"),
        ],
    ),
    (
        "openxcvr_unified_status",
        &[
            ("size_t", "size"),
            ("uint32_t", "version"),
            ("openxcvr_unified_standard", "standard"),
        ],
    ),
    (
        "openxcvr_unified_summary",
        &[
            ("size_t", "size"),
            ("uint32_t", "version"),
            ("openxcvr_unified_standard", "standard"),
            ("openxcvr_unified_identity *", "identity"),
            ("openxcvr_unified_media *", "media"),
            ("openxcvr_unified_readings *", "readings"),
            ("openxcvr_unified_health *", "health"),
            ("openxcvr_unified_status *", "status"),
        ],
    ),
    ("openxcvr_unified_options", &[
        ("size_t", "size"), ("bool", "assume_nearest_revision"),
        ("bool", "acknowledge_startup_interrupt"),
    ]),
    ("openxcvr_unified_error", &[("size_t", "size"), ("uint32_t", "version"), ("openxcvr_unified_error_kind", "kind"), ("openxcvr_unified_text", "subject"), ("openxcvr_unified_text", "message")]),
    ("openxcvr_unified_capability_list", &[("size_t", "size"), ("uint32_t", "version"), ("openxcvr_unified_standard", "standard"), ("const openxcvr_unified_capability *", "items"), ("size_t", "count")]),
    ("openxcvr_unified_transport", &[
        ("size_t", "size"), ("void *", "ctx"),
        ("int32_t (*read)(void *ctx, uint8_t slave_addr, uint8_t page, uint8_t bank, uint8_t offset, uint8_t *buf, size_t len);", "read"),
        ("int32_t (*write)(void *ctx, uint8_t slave_addr, uint8_t page, uint8_t bank, uint8_t offset, const uint8_t *data, size_t len);", "write"),
    ]),
    ("openxcvr_unified_read_request", &[
        ("size_t", "size"), ("uint8_t", "slave_addr"), ("uint8_t", "page"),
        ("uint8_t", "bank"), ("uint8_t", "offset"), ("size_t", "len"),
    ]),
    (
        "openxcvr_unified_text",
        &[("const char *", "data"), ("size_t", "len")],
    ),
    (
        "openxcvr_unified_dbm",
        &[("bool", "no_power"), ("double", "dbm")],
    ),
    (
        "openxcvr_unified_standard",
        &[
            ("openxcvr_unified_family", "family"),
            ("uint8_t", "reported_revision"),
            ("uint8_t", "decoded_major"),
            ("uint8_t", "decoded_minor"),
            ("bool", "assumed"),
        ],
    ),
    (
        "openxcvr_unified_capability",
        &[
            ("openxcvr_unified_concept", "concept"),
            ("bool", "supported"),
            ("openxcvr_unified_reason", "reason"),
        ],
    ),
    (
        "openxcvr_unified_state_value",
        &[
            ("openxcvr_unified_text", "name"),
            ("openxcvr_unified_state", "value"),
        ],
    ),
    (
        "openxcvr_unified_date_record",
        &[
            ("bool", "has_year"),
            ("uint64_t", "year"),
            ("openxcvr_unified_text", "lot"),
            ("bool", "has_flags"),
            ("openxcvr_unified_date_flags_list", "flags"),
        ],
    ),
    (
        "openxcvr_unified_date_flags_list",
        &[("const bool *", "items"), ("size_t", "count")],
    ),
    (
        "openxcvr_unified_names_list",
        &[
            ("const openxcvr_unified_text *", "items"),
            ("size_t", "count"),
        ],
    ),
    (
        "openxcvr_unified_powers_lane",
        &[("uint16_t", "lane"), ("openxcvr_unified_dbm", "value")],
    ),
    (
        "openxcvr_unified_powers_lanes",
        &[
            ("const openxcvr_unified_powers_lane *", "items"),
            ("size_t", "count"),
        ],
    ),
    (
        "openxcvr_unified_counters_list",
        &[("const uint64_t *", "items"), ("size_t", "count")],
    ),
    (
        "openxcvr_unified_counters_lane",
        &[
            ("uint16_t", "lane"),
            ("openxcvr_unified_counters_list", "value"),
        ],
    ),
    (
        "openxcvr_unified_counters_lanes",
        &[
            ("const openxcvr_unified_counters_lane *", "items"),
            ("size_t", "count"),
        ],
    ),
    (
        "openxcvr_unified_history_record",
        &[("bool", "has_value"), ("uint64_t", "value")],
    ),
    (
        "openxcvr_unified_history_list",
        &[
            ("const openxcvr_unified_history_record *", "items"),
            ("size_t", "count"),
        ],
    ),
    (
        "openxcvr_unified_lanes_record",
        &[
            ("bool", "has_state"),
            ("openxcvr_unified_state_value", "state"),
        ],
    ),
    (
        "openxcvr_unified_lanes_lane",
        &[
            ("uint16_t", "lane"),
            ("openxcvr_unified_lanes_record", "value"),
        ],
    ),
    (
        "openxcvr_unified_lanes_lanes",
        &[
            ("const openxcvr_unified_lanes_lane *", "items"),
            ("size_t", "count"),
        ],
    ),
    (
        "openxcvr_unified_readings",
        &[
            ("size_t", "size"),
            ("uint32_t", "version"),
            ("openxcvr_unified_standard", "standard"),
            ("openxcvr_unified_text", "label"),
            ("bool", "has_number"),
            ("uint64_t", "number"),
            ("bool", "has_enabled"),
            ("bool", "enabled"),
            ("bool", "has_temperature"),
            ("double", "temperature"),
            ("bool", "has_power"),
            ("openxcvr_unified_dbm", "power"),
            ("bool", "has_state"),
            ("openxcvr_unified_state_value", "state"),
            ("bool", "has_date"),
            ("openxcvr_unified_date_record", "date"),
            ("bool", "has_names"),
            ("openxcvr_unified_names_list", "names"),
            ("bool", "has_powers"),
            ("openxcvr_unified_powers_lanes", "powers"),
            ("bool", "has_counters"),
            ("openxcvr_unified_counters_lanes", "counters"),
            ("bool", "has_history"),
            ("openxcvr_unified_history_list", "history"),
            ("bool", "has_lanes"),
            ("openxcvr_unified_lanes_lanes", "lanes"),
        ],
    ),
    (
        "openxcvr_unified_identity",
        &[
            ("size_t", "size"),
            ("uint32_t", "version"),
            ("openxcvr_unified_standard", "standard"),
            ("openxcvr_unified_text", "vendor"),
        ],
    ),
];

const SETTER_TESTS: &str = r#"
let text = b"a\0b\0".as_ptr().cast();
let mut result = openxcvr_unified_readings::new();
assert_eq!(result.size, core::mem::size_of_val(&result));
assert_eq!(result.version, OPENXCVR_UNIFIED_READINGS_VERSION);
assert!(result.label.data.is_null());
assert!(!result.has_number && !result.has_date && !result.has_names);
result.set(11, Leaf::Text { data: text, len: 3 }).unwrap();
assert_eq!((result.label.data, result.label.len), (text, 3));
result.set(29, Leaf::Count(u64::MAX)).unwrap();
assert!(result.has_number && result.number == u64::MAX);
result.set(5, Leaf::Flag(true)).unwrap();
assert!(result.has_enabled && result.enabled);
result.set(37, Leaf::Quantity(1.25)).unwrap();
assert!(result.has_temperature && result.temperature == 1.25);
result.set(23, Leaf::Dbm { no_power: true, dbm: 0.0 }).unwrap();
assert!(result.has_power && result.power.no_power && result.power.dbm == 0.0);
result.set(31, Leaf::Enumeration { name_data: text, name_len: 3, code: 0 }).unwrap();
assert!(result.has_state);
assert_eq!(result.state.value, OPENXCVR_UNIFIED_STATE_NONE);
assert_eq!((result.state.name.data, result.state.name.len), (text, 3));
result.set(31, Leaf::Enumeration { name_data: text, name_len: 3, code: 19 }).unwrap();
assert_eq!(result.state.value, OPENXCVR_UNIFIED_STATE_READY);
result.set(47, Leaf::Count(2026)).unwrap();
assert!(result.has_date && result.date.has_year && result.date.year == 2026);
result.set(53, Leaf::Text { data: text, len: 3 }).unwrap();
assert_eq!(result.date.lot.data, text);
let flags = [true, false];
result.set(59, Leaf::DateFlagsList(openxcvr_unified_date_flags_list { items: flags.as_ptr(), count: 2 })).unwrap();
assert!(result.has_date && result.date.has_flags);
assert_eq!((result.date.flags.items, result.date.flags.count), (flags.as_ptr(), 2));
let record = result.date;
result.set(43, Leaf::DateRecord(record)).unwrap();
assert!(result.has_date && result.date.year == 2026);
result.set(61, Leaf::NamesList(openxcvr_unified_names_list { items: core::ptr::null(), count: 0 })).unwrap();
assert!(result.has_names && result.names.items.is_null() && result.names.count == 0);
let powers = [openxcvr_unified_powers_lane { lane: 2, value: openxcvr_unified_dbm { no_power: false, dbm: -3.0 } }];
result.set(67, Leaf::PowersLanes(openxcvr_unified_powers_lanes { items: powers.as_ptr(), count: 1 })).unwrap();
assert!(result.has_powers);
assert_eq!((result.powers.items, result.powers.count), (powers.as_ptr(), 1));
let counts = [12, 34];
let counters = [openxcvr_unified_counters_lane { lane: 8, value: openxcvr_unified_counters_list { items: counts.as_ptr(), count: 2 } }];
result.set(71, Leaf::CountersLanes(openxcvr_unified_counters_lanes { items: counters.as_ptr(), count: 1 })).unwrap();
assert!(result.has_counters && result.counters.items == counters.as_ptr() && result.counters.count == 1);
let history = [openxcvr_unified_history_record { has_value: true, value: 5 }];
result.set(73, Leaf::HistoryList(openxcvr_unified_history_list { items: history.as_ptr(), count: 1 })).unwrap();
assert!(result.has_history && result.history.items == history.as_ptr());
let mut records = RecordListStorage::default();
assert!(records.project(73, vec![vec![(29, Leaf::Count(1))]]).is_err());
let owned = records.project(73, vec![vec![(79, Leaf::Count(7))], vec![(79, Leaf::Count(9))]]).unwrap();
result.set(73, owned).unwrap();
assert_eq!(result.history.count, 2);
// SAFETY: the frozen list remains owned by `records` during readback.
let rows = unsafe { core::slice::from_raw_parts(result.history.items, result.history.count) };
assert!(rows[0].has_value && rows[0].value == 7 && rows[1].has_value && rows[1].value == 9);
assert!(records.project(73, vec![]).is_err());
let mut empty_records = RecordListStorage::default();
result.set(73, empty_records.project(73, vec![]).unwrap()).unwrap();
assert!(result.has_history && result.history.items.is_null() && result.history.count == 0);
let lanes = [openxcvr_unified_lanes_lane { lane: 3, value: openxcvr_unified_lanes_record { has_state: true, state: result.state } }];
result.set(83, Leaf::LanesLanes(openxcvr_unified_lanes_lanes { items: lanes.as_ptr(), count: 1 })).unwrap();
assert!(result.has_lanes && result.lanes.items == lanes.as_ptr());
let typed = project_lane_record(83, [(89, Leaf::Enumeration { name_data: text, name_len: 3, code: 19 })]).unwrap();
let mut storage = LaneStorage::default();
let owned = storage.project(83, [Ok((7, typed))]).unwrap();
result.set(83, owned).unwrap();
assert_eq!(result.lanes.count, 1);
// SAFETY: `storage` still owns the item and is not mutated during readback.
let lane = unsafe { &*result.lanes.items };
assert_eq!(lane.lane, 7);
assert!(lane.value.has_state && lane.value.state.value == OPENXCVR_UNIFIED_STATE_READY);
assert!(project_lane_record(83, [(29, Leaf::Count(0))]).is_err());
let mut identity = openxcvr_unified_identity::default();
identity.set(97, Leaf::Text { data: text, len: 3 }).unwrap();
assert_eq!((identity.vendor.data, identity.vendor.len), (text, 3));
let identity_before = format!("{:?}", identity);
assert!(identity.set(11, Leaf::Text { data: text, len: 3 }).is_err());
assert_eq!(format!("{:?}", identity), identity_before);
assert_eq!(concept_code("date.year"), Some(47));
assert_eq!(concept_code("not_a_concept"), None);
assert_eq!(area_code("readings"), Some(41));
assert_eq!(area_code("not_an_area"), None);
assert_eq!(reason_code("family_has_none"), Some(1));
assert_eq!(reason_code("revision_has_none"), Some(2));
assert_eq!(reason_code("not_advertised"), Some(3));
assert_eq!(reason_code("not_supplied"), Some(4));
assert_eq!(reason_code("not_a_reason"), None);
assert_eq!(state_code("ready"), Some(19));
assert_eq!(state_code("fault"), Some(7));
assert_eq!(state_code("none"), Some(0));
assert_eq!(state_code("unknown"), None);
"#;

#[test]
fn area_prototypes_follow_calls_and_omit_unpublished_empty_areas() {
    let published = outputs();
    let rust = &published[1].contents;
    assert!(rust.contains("macro_rules! bind_published_areas"));
    assert!(rust.contains("openxcvr_unified_read_identity,"));
    assert!(rust.contains("openxcvr_unified_read_identity_json,"));
    assert!(rust.contains("openxcvr_unified_identity_free,"));
    assert!(rust.contains("openxcvr_unified_read_readings,"));
    assert!(rust.contains("openxcvr::xcvr::Area::Identity"));
    assert!(rust.contains("openxcvr::xcvr::Area::Readings"));
    let mut model = model();
    model.vocabulary.areas[0].call = "scan".into();
    model
        .areas
        .iter_mut()
        .find(|a| a.area == "identity")
        .unwrap()
        .concepts
        .clear();
    let files = emit_unified(&model).unwrap();
    let header = &files[0].contents;
    assert!(header.contains("int32_t openxcvr_unified_read_scan(openxcvr_unified_xcvr *xcvr, openxcvr_unified_readings **out, openxcvr_unified_error **err);"));
    assert!(header.contains("int32_t openxcvr_unified_read_scan_json(openxcvr_unified_xcvr *xcvr, char **json, size_t *len);"));
    assert!(
        header.contains("void openxcvr_unified_readings_free(openxcvr_unified_readings *value);")
    );
    assert!(!header.contains("openxcvr_unified_read_readings("));
    assert!(!header.contains("openxcvr_unified_read_identity("));
    assert!(!header.contains("openxcvr_unified_identity_free("));
    let rust = &files[1].contents;
    assert!(rust.contains("openxcvr_unified_read_scan,"));
    assert!(rust.contains("openxcvr_unified_read_scan_json,"));
    assert!(rust.contains("openxcvr_unified_readings_free,"));
    assert!(rust.contains("openxcvr::xcvr::Area::Readings"));
    assert!(!rust.contains("openxcvr_unified_read_identity,"));
    assert!(!rust.contains("openxcvr_unified_identity_free,"));
    assert!(!rust.contains("openxcvr_unified_read_readings,"));
}
