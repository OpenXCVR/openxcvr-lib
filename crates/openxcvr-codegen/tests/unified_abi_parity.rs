//! Cross-surface parity checks for generated Unified FFI ABI declarations,
//! Unified JSON Schema, and generated C enum/catalog/scaling tables.

use std::fs;
use std::path::Path;

use openxcvr_codegen::ir::unified_abi::{CLIENT_FUNCTIONS, UNIFIED_ABI_VERSION};

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

#[test]
fn unified_abi_manifest_matches_c_header_and_generated_client_bindings() {
    let root = repo_root();
    let unified_h = fs::read_to_string(root.join("bindings/c/include/openxcvr/unified.h")).unwrap();
    let py_abi =
        fs::read_to_string(root.join("bindings/python/openxcvr/_generated/unified_abi.py"))
            .unwrap();
    let php_abi =
        fs::read_to_string(root.join("bindings/php/src/Unified/Generated/NativeDeclarations.php"))
            .unwrap();
    let go_abi =
        fs::read_to_string(root.join("bindings/go/unified/native_abi_generated.go")).unwrap();

    assert!(
        unified_h.contains(&format!(
            "#define OPENXCVR_UNIFIED_ABI_VERSION {UNIFIED_ABI_VERSION}u"
        )),
        "unified.h ABI version macro must match ir::unified_abi"
    );
    assert!(py_abi.contains(&format!("EXPECTED_ABI_VERSION = {UNIFIED_ABI_VERSION}")));
    assert!(php_abi.contains(&format!(
        "public const EXPECTED_ABI_VERSION = {UNIFIED_ABI_VERSION};"
    )));
    assert!(go_abi.contains(&format!(
        "const expectedAbiVersion uint32 = {UNIFIED_ABI_VERSION}"
    )));

    for func in CLIENT_FUNCTIONS {
        let sym = func.symbol();
        assert!(
            unified_h.contains(&format!("{sym}(")),
            "unified.h missing declared client symbol {sym}"
        );
        if func.python && func.suffix != "abi_version" {
            assert!(
                py_abi.contains(&format!("{:?}:", func.suffix)),
                "Python unified_abi.py missing {}",
                func.suffix
            );
        }
        if func.php {
            assert!(
                php_abi.contains(&format!("{sym}(")),
                "PHP NativeDeclarations.php missing {sym}"
            );
        }
        if func.go {
            assert!(
                go_abi.contains(&format!("{:?},", func.suffix)),
                "Go native_abi_generated.go missing {}",
                func.suffix
            );
        }
    }

    // Verify all direct area JSON calls emitted in unified.h are bound across Python, PHP, and Go.
    for line in unified_h.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("int32_t openxcvr_unified_read_") {
            if let Some((call, _)) = rest.split_once("_json(") {
                if matches!(
                    call,
                    "summary"
                        | "field"
                        | "field_clearing"
                        | "raw_page"
                        | "raw_page_clearing"
                        | "family"
                        | "family_clearing"
                ) {
                    continue;
                }
                let suffix = format!("read_{call}_json");
                assert!(
                    py_abi.contains(&format!("{suffix:?}:")),
                    "Python unified_abi.py missing direct area {suffix}"
                );
                assert!(
                    php_abi.contains(&format!("openxcvr_unified_{suffix}(")),
                    "PHP NativeDeclarations.php missing direct area {suffix}"
                );
                assert!(
                    go_abi.contains(&format!("{suffix:?},")),
                    "Go native_abi_generated.go missing direct area {suffix}"
                );
            }
        }
    }
}

#[test]
fn unified_json_schema_is_valid_and_covers_core_envelopes() {
    let root = repo_root();
    let raw = fs::read_to_string(root.join("bindings/openapi/generated/unified.schema.json"))
        .expect("unified.schema.json must exist");
    let doc: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
    assert_eq!(
        doc["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    assert_eq!(doc["type"], "object");
    let defs = doc["$defs"].as_object().expect("$defs object");
    for key in [
        "Standard",
        "Dbm",
        "Enumerated",
        "Error",
        "Summary",
        "Capabilities",
        "Capability",
        "Value",
        "ControlPlan",
        "Field",
        "RawPage",
        "PageSet",
        "ProcedureTrace",
        "AreaIdentity",
        "AreaMedia",
        "AreaReadings",
        "AreaHealth",
        "AreaStatus",
    ] {
        assert!(
            defs.contains_key(key),
            "unified.schema.json missing $defs/{key}"
        );
    }
}
