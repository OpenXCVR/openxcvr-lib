use openxcvr_codegen::expr::compute;
use openxcvr_codegen::parser::index::IndexLoader;
use openxcvr_codegen::parser::pages::{load_page_schema, parse_page_schema};
use std::fs;

fn page(spec: &str, fields: &str) -> String {
    format!(
        "schema: openxcvr.page.v1\nkind: page\nid: Synthetic\ntitle: Synthetic\npage_address: lower\nspec: {{id: {spec}}}\nfields:\n{fields}"
    )
}

#[test]
fn rejects_dangling_field_templates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("page.yaml");
    fs::write(
        &path,
        page(
            "cmis",
            "  - {name: test_field, offset: 0, size_bytes: 1, type: u8, template: missing}",
        ),
    )
    .unwrap();
    for templates in [None, Some(""), Some("templates: {known: {access: ro}}\n")] {
        if let Some(templates) = templates {
            fs::write(
                dir.path().join("_index.yaml"),
                format!("kind: memory_map\n{templates}"),
            )
            .unwrap();
        }
        let err = load_page_schema(&path).unwrap_err().to_string();
        assert!(
            err.contains("test_field") && err.contains("missing"),
            "{err}"
        );
    }
}

#[test]
fn rejects_unrecognized_include_namespace() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("_index.yaml"),
        "kind: memory_map\nincludes: [page.yaml]\n",
    )
    .unwrap();
    fs::write(dir.path().join("page.yaml"), "schema: openxcvr.page.v99\n").unwrap();
    let err = IndexLoader::collect_page_schemas(dir.path(), None)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("openxcvr.page.v99") && err.contains("page.yaml"),
        "{err}"
    );
}

#[test]
fn accepts_yaml_schema_headers_and_skips_other_recognized_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("_index.yaml"),
        "kind: memory_map\nincludes: [page.yaml, enum.yaml]\n",
    )
    .unwrap();
    let page = root.join("page.yaml");
    let enumeration = root.join("enum.yaml");
    fs::write(&page, "schema: 'openxcvr.page.v2' # page namespace\n").unwrap();
    fs::write(&enumeration, "{schema: openxcvr.enum.v2, kind: enum}\n").unwrap();
    assert_eq!(
        IndexLoader::collect_page_schemas(root, None).unwrap(),
        [page]
    );
    assert_eq!(
        IndexLoader::collect_enum_schemas(root, None).unwrap(),
        [enumeration]
    );
}

#[test]
fn validates_sff_revision_read_effects() {
    for (spec, rev) in [("sff-8636", "2.12"), ("sff-8472", "12.4")] {
        let yaml = page(
            spec,
            &format!(
                "  - name: status\n    offset: 0\n    size_bytes: 1\n    type: u8\n    changed_in:\n      - {{rev: '{rev}', read_effect: none}}\n"
            ),
        );
        let err = parse_page_schema(&yaml).unwrap_err().to_string();
        assert!(
            err.contains("status") && err.contains("read_effect none"),
            "{err}"
        );
    }
}

#[test]
fn validates_sff_revision_byte_effect_conflicts() {
    let yaml = page(
        "sff-8472",
        "  - name: status\n    offset: 0\n    type: bool\n    bit_offset: 0\n    changed_in:\n      - {rev: '12.4', read_effect: clear_on_read, read_effect_scope: byte}\n  - name: control\n    offset: 0\n    type: bool\n    bit_offset: 1\n    read_effect: none\n    read_effect_provenance: synthetic\n",
    );
    let err = parse_page_schema(&yaml).unwrap_err().to_string();
    assert!(
        err.contains("control") && err.contains("contradictory read-effect"),
        "{err}"
    );
}

#[test]
fn evaluates_arithmetic_without_panics_or_wrapping() {
    for (expr, input, expected) in [
        ("x + 1", i64::MAX, "overflow"),
        ("x - 1", i64::MIN, "overflow"),
        ("x * 2", i64::MAX, "overflow"),
        ("x / -1", i64::MIN, "overflow"),
        ("x % -1", i64::MIN, "overflow"),
        ("-x", i64::MIN, "overflow"),
        ("x / 0", 1, "division by zero"),
        ("x % 0", 1, "modulo by zero"),
    ] {
        let err = compute(expr, "x", input).unwrap_err();
        assert!(err.contains(expected), "{expr}: {err}");
    }
    assert_eq!(compute("x + 1", "x", i64::MAX - 1), Ok(i64::MAX));
    assert_eq!(compute("x - 1", "x", i64::MIN + 1), Ok(i64::MIN));
}
