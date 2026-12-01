//! Schema-to-package contracts for the legacy C tables and TypeScript barrel.
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use openxcvr_codegen::{ir::enums::EnumSchema, validator::validate_enums};

fn enum_yaml(id: &str, spec: &str, entries: &str) -> String {
    format!("schema: openxcvr.enum.v2\nkind: enum\nid: {id}\ntitle: Synthetic enum\nspec: {{id: {spec}, revision: '1.0'}}\nentries:\n{entries}\n")
}

fn validate_tagged(id: &str, spec: &str, value: &str, tags: &str) -> anyhow::Result<()> {
    let yaml = enum_yaml(
        id,
        spec,
        &format!("  - {{value: {value}, name: a, tags: [{tags}]}}"),
    );
    validate_enums(&[serde_norway::from_str::<EnumSchema>(&yaml).unwrap()])
}

#[test]
fn legacy_tag_validation_checks_value_conflicts_enum_family_and_wire_width() {
    const ROUTING: &str = "Sff8024Identifier";
    const COMPLIANCE: &str = "Sff8636RevisionCompliance";
    for (id, spec, value, tags, expected) in [
        (
            ROUTING,
            "sff-8024",
            "3",
            "LegacyRouting::cmis, Descriptive",
            None,
        ),
        (COMPLIANCE, "sff-8636", "3", "ReportedRevision::1.3", None),
        (
            ROUTING,
            "sff-8024",
            "3",
            "LegacyRouting::unified",
            Some("invalid LegacyRouting"),
        ),
        (
            ROUTING,
            "sff-8024",
            "3",
            "LegacyRouting",
            Some("invalid LegacyRouting"),
        ),
        (
            ROUTING,
            "sff-8024",
            "3",
            "LegacyRouting::cmis, LegacyRouting::sff-8472",
            Some("conflicting LegacyRouting"),
        ),
        (
            ROUTING,
            "sff-8024",
            "3",
            "LegacyRouting::cmis, LegacyRouting::cmis",
            Some("duplicate or conflicting LegacyRouting"),
        ),
        (
            COMPLIANCE,
            "sff-8636",
            "3",
            "LegacyRouting::cmis",
            Some("LegacyRouting requires"),
        ),
        (
            ROUTING,
            "cmis",
            "3",
            "LegacyRouting::cmis",
            Some("LegacyRouting requires"),
        ),
        (
            ROUTING,
            "sff-8024",
            "'3..4'",
            "LegacyRouting::cmis",
            Some("LegacyRouting requires"),
        ),
        (
            ROUTING,
            "sff-8024",
            "256",
            "LegacyRouting::cmis",
            Some("must fit in a byte"),
        ),
        (
            COMPLIANCE,
            "sff-8636",
            "3",
            "ReportedRevision::2.256",
            Some("invalid ReportedRevision"),
        ),
        (
            COMPLIANCE,
            "sff-8636",
            "3",
            "ReportedRevision::12.5",
            Some("belongs to a different family"),
        ),
        (
            COMPLIANCE,
            "sff-8636",
            "3",
            "ReportedRevision::1.3, ReportedRevision::1.4",
            Some("conflicting ReportedRevision"),
        ),
        (
            COMPLIANCE,
            "sff-8636",
            "'3..4'",
            "ReportedRevision::2.12",
            Some("ReportedRevision requires"),
        ),
        (
            "AnotherEnum",
            "sff-8636",
            "3",
            "ReportedRevision::2.12",
            Some("ReportedRevision requires"),
        ),
        (
            ROUTING,
            "sff-8024",
            "3",
            "LegacyRouting::cmis, ReportedRevision::2.12",
            Some("ReportedRevision requires"),
        ),
    ] {
        let result = validate_tagged(id, spec, value, tags);
        if let Some(expected) = expected {
            let diagnostic = format!("{:#}", result.unwrap_err());
            assert!(diagnostic.contains(&format!("{id}.a")), "{diagnostic}");
            assert!(diagnostic.contains(expected), "{diagnostic}");
        } else {
            result.unwrap();
        }
    }
}

fn write(root: &Path, path: &str, text: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn success(output: Output) {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn generate(root: &Path, args: &[&str]) {
    success(
        Command::new(env!("CARGO_BIN_EXE_openxcvr-codegen"))
            .current_dir(root)
            .args(["generate", "--schemas", "schemas"])
            .args(args)
            .output()
            .unwrap(),
    );
}

#[test]
fn c99_tables_are_private_and_follow_tags_instead_of_names_or_since() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "schemas/test/_index.yaml",
        "kind: memory_map\nincludes: [identifier.yaml, qsfp.yaml, sfp.yaml]\n",
    );
    write(
        root,
        "schemas/test/identifier.yaml",
        &enum_yaml(
            "Sff8024Identifier",
            "sff-8024",
            r#"
  - {value: 0x18, name: cmis_implied_by_name, description: CMIS}
  - {value: 0xfe, name: arbitrary, tags: ['LegacyRouting::sff-8472']}
"#,
        ),
    );
    write(
        root,
        "schemas/test/qsfp.yaml",
        &enum_yaml(
            "Sff8636RevisionCompliance",
            "sff-8636",
            r#"
  - {value: 0x03, name: arbitrary, description: 'Custom "meaning"', since: '1.4', tags: ['ReportedRevision::1.3']}
  - {value: 0x0a, name: rev_2_12, description: SFF-8636 Rev 2.12, since: '2.12'}
  - {value: '0x0b..0xff', name: reserved, description: Not the legacy fallback}
"#,
        ),
    );
    write(
        root,
        "schemas/test/sfp.yaml",
        &enum_yaml(
            "Sff8472ComplianceCode",
            "sff-8472",
            r#"
  - {value: 0x80, name: arbitrary, description: SFP, tags: ['ReportedRevision::12.5']}
"#,
        ),
    );
    generate(
        root,
        &["--spec", "test", "--lang", "c", "--out", "generated"],
    );
    let umbrella = fs::read_to_string(root.join("generated/openxcvr_generated.h")).unwrap();
    assert!(!umbrella.contains(".inc"));
    for file in [
        "sff8024_legacy_routing",
        "sff8636_compliance",
        "sff8472_compliance",
    ] {
        assert!(root.join(format!("generated/catalog/{file}.inc")).is_file());
    }
    match Command::new("cc").arg("--version").output() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("SKIP legacy table compilation: cc is absent (CI requires cc)");
            return;
        }
        output => success(output.unwrap()),
    }
    write(
        root,
        "test.c",
        r#"
#include <assert.h>
#include <stdint.h>
#include <string.h>
#include "openxcvr/openxcvr.h"
typedef struct {
    const char *meaning;
    int has_reports;
    uint8_t reports_major;
    uint8_t reports_minor;
} compliance_code_t;
#include "generated/catalog/sff8024_legacy_routing.inc"
#include "generated/catalog/sff8636_compliance.inc"
#include "generated/catalog/sff8472_compliance.inc"
int main(void) {
    assert(SFF8024_LEGACY_ROUTING[0xfe] == OPENXCVR_SPEC_SFF8472);
    assert(SFF8024_LEGACY_ROUTING[0x18] == 0);
    assert(strcmp(SFF8636_COMPLIANCE[3].meaning, "Custom \"meaning\"") == 0);
    assert(SFF8636_COMPLIANCE[3].has_reports && SFF8636_COMPLIANCE[3].reports_major == 1);
    assert(SFF8636_COMPLIANCE[3].reports_minor == 3);
    assert(!SFF8636_COMPLIANCE[0x0a].has_reports);
    assert(SFF8636_COMPLIANCE[0xff].meaning == NULL);
    assert(SFF8472_COMPLIANCE[0x80].has_reports && SFF8472_COMPLIANCE[0x80].reports_major == 12);
    assert(SFF8472_COMPLIANCE[0x80].reports_minor == 5 && !SFF8472_COMPLIANCE[0x0a].has_reports);
    return 0;
}
"#,
    );
    let c_binding = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bindings/c");
    success(
        Command::new("cc")
            .current_dir(root)
            .args([
                "-std=c99",
                "-pedantic-errors",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-I",
            ])
            .arg(c_binding.join("include"))
            .arg("-I")
            .arg(c_binding.join("generated"))
            .args(["test.c", "-o", "test"])
            .output()
            .unwrap(),
    );
    success(Command::new(root.join("test")).output().unwrap());
}

#[test]
fn typescript_subset_barrel_discovers_new_entities_and_excludes_nonpackage_outputs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let out = "bindings/typescript/generated";
    write(
        root,
        "schemas/shared/_index.yaml",
        "kind: memory_map\nincludes: [shared.yaml]\n",
    );
    write(
        root,
        "schemas/shared/shared.yaml",
        &enum_yaml("SharedState", "shared", "  - {value: 0, name: ready}"),
    );
    for (spec, id) in [
        ("cmis", "CmisSample"),
        ("sff-8636", "Sff8636Sample"),
        ("sff-8472", "Sff8472Sample"),
        ("cmis-lt-1.0", "CompanionSample"),
    ] {
        write(
            root,
            &format!("schemas/{spec}/_index.yaml"),
            "kind: memory_map\nimports: [../shared/_index.yaml]\nincludes: [enum.yaml]\n",
        );
        write(
            root,
            &format!("schemas/{spec}/enum.yaml"),
            &enum_yaml(id, spec, "  - {value: 0, name: ready}"),
        );
    }
    write(
        root,
        &format!("{out}/stale_page.ts"),
        "export const Stale = 1;\n",
    );
    let barrel = || fs::read_to_string(root.join("bindings/typescript/index.ts")).unwrap();
    generate(root, &["--spec-set", "sff-8472"]);
    let before = barrel();
    assert!(!before.contains("added_page"));
    for token in ["cmis_sample.js", "sff8636_sample.js", "sff8472_sample.js"] {
        assert!(before.contains(token), "{before}");
    }
    assert_eq!(before.matches("shared_state.js").count(), 1);
    assert!(!root.join(out).join("enums/cmis_sample.ts").exists());
    write(
        root,
        "schemas/sff-8472/_index.yaml",
        "kind: memory_map\nimports: [../shared/_index.yaml]\nincludes: [enum.yaml, page.yaml]\n",
    );
    write(root, "schemas/sff-8472/page.yaml", "schema: openxcvr.page.v2\nkind: page\nid: AddedPage\ntitle: Synthetic addition\npage_address: '01h'\nsize_bytes: 128\nfields:\n  - {name: value, offset: 128, type: u8}\n");
    generate(
        root,
        &["--spec", "sff-8472", "--lang", "typescript", "--out", out],
    );
    let after = barrel();
    assert_eq!(
        after.replace("export * from \"./generated/added_page.js\";\n", ""),
        before
    );
    assert_ne!(after, before);
    assert!(root.join(out).join("added_page.ts").exists());
    generate(
        root,
        &[
            "--spec",
            "cmis-lt-1.0",
            "--lang",
            "typescript",
            "--out",
            out,
        ],
    );
    assert!(root.join(out).join("enums/companion_sample.ts").exists());
    assert_eq!(barrel(), after);
    assert!(!after.contains("stale_page.js") && !after.contains("companion_sample.js"));
    generate(root, &["--spec-set", "sff-8472"]);
    assert_eq!(barrel(), after);
}
