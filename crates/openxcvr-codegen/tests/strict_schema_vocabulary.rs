//! Strict schema vocabulary: unknown keys in schema documents must be
//! rejected, and every schema document a production loader exists for must
//! keep loading through those loaders.
//!
//! Coverage, measured against the `schemas/` tree (the counts below are the
//! current census, recorded so the next reader knows what these guards own;
//! loader and template assertions are floors and path pins, while bucket
//! totality is an exact census):
//!
//! * the **298 strict-namespace documents** — 156 `openxcvr.page.v1` +
//!   6 `openxcvr.page.v2` + 86 `openxcvr.enum.v2` +
//!   2 `openxcvr.state_machine.v1` + 1 `openxcvr.state_machine.v2` +
//!   33 `openxcvr.cdb_command.v1` +
//!   4 `openxcvr.tom_message.v1` + 1 `openxcvr.calibration.v1` +
//!   1 `openxcvr.unified_vocabulary.v1` + 8 `openxcvr.unified_area.v1` — each
//!   loaded by its production loader;
//! * the **16 strict index documents** — 15 `openxcvr.schema_index.v1` +
//!   1 `openxcvr.cdb_command_index.v1` — each loaded strictly through
//!   `IndexFile` (and their 36 templates validated);
//! * the **118 field/entry fragments**, deserialized transitively by the
//!   strict documents that include them.
//!
//! All 432 schema files under `schemas/` are covered across these buckets:
//! 298 strict documents + 16 strict index documents + 118 fragments = 432 schema
//! files total. The unified area documents are controls, firmware, health,
//! identity, media, monitoring, readings and status.
//!
//! The callable validator owns traversal and dispatch. These tests pin its
//! coverage on the real tree and keep paired controls for strict loaders:
//! the same document with a correctly spelled key must load.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use openxcvr_codegen::parser::calibration::load_calibration_schema;
use openxcvr_codegen::parser::cdb_commands::load_cdb_command_schema;
use openxcvr_codegen::parser::enums::load_enum_schema;
use openxcvr_codegen::parser::index::{load_index_file, IndexLoader};
use openxcvr_codegen::parser::pages::load_page_schema;
use openxcvr_codegen::parser::state_machines::load_state_machine_schema;
use openxcvr_codegen::parser::tom_messages::load_tom_message_schema;
use openxcvr_codegen::parser::unified::load_unified_area;

use openxcvr_codegen::validator::validate_schema_vocabulary;

const PAGE_HEADER: &str =
    "schema: openxcvr.page.v1\nkind: page\nid: P\ntitle: P\npage_address: 00h\n";
const ENUM_HEADER: &str = "schema: openxcvr.enum.v2\nkind: enum\nid: E\ntitle: E\n";

// ── guard: the whole schemas/ tree loads through the production loaders ─────

fn schema_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas")
}

#[test]
fn every_schema_document_loads_through_the_production_loaders() {
    let root = schema_root();
    let census = validate_schema_vocabulary(&root).expect("strict production schema census");
    assert!(census.documents.len() >= 100);
    // The leading `---` in the ELSFP pages must not hide either document.
    for rel in [
        "elsfp-1.0/page-1ah-lane-mgmt.yaml",
        "elsfp-1.0/page-1bh-lane-controls-monitors.yaml",
        "unified/media.yaml",
    ] {
        assert!(
            census.documents.contains_key(&root.join(rel)),
            "not loaded: {rel}"
        );
    }
}

#[test]
fn every_schema_yaml_file_is_in_a_covered_bucket() {
    let census =
        validate_schema_vocabulary(&schema_root()).expect("strict production schema census");
    assert_eq!(
        census.documents.len() + census.indexes.len() + census.fragments.len(),
        432
    );
    assert_eq!(census.documents.len(), 298);
    assert_eq!(census.indexes.len(), 16);
    assert_eq!(census.fragments.len(), 118);
    let mut kinds = BTreeMap::new();
    for kind in census.documents.into_values() {
        *kinds.entry(kind).or_default() += 1;
    }
    assert_eq!(
        kinds,
        BTreeMap::from([
            ("openxcvr.calibration.v1".to_string(), 1),
            ("openxcvr.cdb_command.v1".to_string(), 33),
            ("openxcvr.enum.v2".to_string(), 86),
            ("openxcvr.page.v1".to_string(), 156),
            ("openxcvr.page.v2".to_string(), 6),
            ("openxcvr.state_machine.v1".to_string(), 2),
            ("openxcvr.state_machine.v2".to_string(), 1),
            ("openxcvr.tom_message.v1".to_string(), 4),
            ("openxcvr.unified_area.v1".to_string(), 8),
            ("openxcvr.unified_vocabulary.v1".to_string(), 1),
        ]),
        "strict-namespace category counts drifted"
    );
}

#[test]
fn every_index_template_in_the_tree_loads() {
    let root = schema_root();
    let census = validate_schema_vocabulary(&root).expect("strict production schema census");
    assert!(census.indexes.len() >= 5);
    // This index owns no pages and would escape the page-load template pass.
    assert!(census.indexes[&root.join("cmis/cdb-commands/_index.yaml")] > 0);
    assert!(census.indexes.values().sum::<usize>() >= 30);
    IndexLoader::collect_page_schemas(&root, None).expect("unfiltered production page loader");
}

#[test]
fn census_rejects_empty_or_uncovered_input() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let err = validate_schema_vocabulary(root).unwrap_err();
    assert!(err.to_string().contains("no production schema documents"));
    std::fs::write(root.join("page.yaml"), format!("{PAGE_HEADER}fields: []\n")).unwrap();
    for (bytes, expected) in [
        (&b"\xff"[..], "failed to read schema input"),
        (&b"fields: [\n"[..], "failed to parse schema input"),
        (&b"fields: []\n"[..], "uncovered fragment"),
        (
            &b"schema: openxcvr.unknown.v1\n"[..],
            "uncovered schema namespace",
        ),
    ] {
        let path = root.join("extra.yml");
        std::fs::write(&path, bytes).unwrap();
        let err = format!("{:#}", validate_schema_vocabulary(root).unwrap_err());
        assert!(err.contains("extra.yml") && err.contains(expected), "{err}");
        std::fs::remove_file(path).unwrap();
    }
    assert_eq!(validate_schema_vocabulary(root).unwrap().documents.len(), 1);
}

// ── misspelled keys must fail loud and be named ─────────────────────────────

/// A field-level `acess:` for `access:` inside a page document.
#[test]
fn rejects_misspelled_page_field_key() {
    let bad = format!(
        "{PAGE_HEADER}fields:\n  - name: f\n    offset: 0\n    size_bytes: 1\n    type: u8\n    acess: rw\n"
    );
    let good = bad.replace("acess:", "access:");
    let dir = tempfile::tempdir().expect("tempdir");
    let page = dir.path().join("page.yaml");
    std::fs::write(&page, &good).expect("write control page");
    load_page_schema(&page).unwrap_or_else(|e| {
        panic!("control must load: the document is valid apart from the typo under test: {e:#}")
    });
    std::fs::write(&page, &bad).expect("write page");

    let err = load_page_schema(&page).expect_err("`acess:` must be rejected, not silently dropped");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("acess"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("page.yaml"),
        "error must name the document: {msg}"
    );
}

/// A misspelled key inside an `_index.yaml` template: the error must also
/// name the template and its `_index.yaml`, or the author cannot find the
/// defect (MetadataTemplate is only reachable through the template path).
#[test]
fn rejects_misspelled_template_key_naming_the_template_and_its_index() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("_index.yaml"),
        "kind: memory_map\ntemplates:\n  base:\n    acess: rw\n",
    )
    .expect("write index");
    let pages = dir.path().join("pages");
    std::fs::create_dir_all(&pages).expect("mkdir pages");
    let page = pages.join("p.yaml");
    std::fs::write(
        &page,
        format!(
            "{PAGE_HEADER}fields:\n  - name: f\n    offset: 0\n    size_bytes: 1\n    type: u8\n    template: base\n"
        ),
    )
    .expect("write page");

    let err = load_page_schema(&page)
        .expect_err("a misspelled template key must be rejected, not silently dropped");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("acess"),
        "error must name the misspelled key: {msg}"
    );
    assert!(msg.contains("base"), "error must name the template: {msg}");
    assert!(
        msg.contains("_index.yaml"),
        "error must name the template's _index.yaml: {msg}"
    );
}

/// An entry-level `descripton:` for `description:` inside an enum document.
#[test]
fn rejects_misspelled_enum_entry_key() {
    let bad = format!("{ENUM_HEADER}entries:\n  - value: 1\n    name: a\n    descripton: typo\n");
    let good = bad.replace("descripton:", "description:");
    let dir = tempfile::tempdir().expect("tempdir");
    let enum_path = dir.path().join("enum.yaml");
    std::fs::write(&enum_path, &good).expect("write control enum");
    load_enum_schema(&enum_path).unwrap_or_else(|e| {
        panic!("control must load: the document is valid apart from the typo under test: {e:#}")
    });
    std::fs::write(&enum_path, &bad).expect("write enum");

    let err = load_enum_schema(&enum_path)
        .expect_err("`descripton:` must be rejected, not silently dropped");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("descripton"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("enum.yaml"),
        "error must name the document: {msg}"
    );
}

// ── fragment wrappers: the one key gives them must be exact ────────

/// A field fragment whose wrapper key is misspelled (`fieldz:` for
/// `fields:`). gives a fragment exactly one key, and a typo there
/// silently discards the whole fragment's fields with every gate green, so
/// the wrapper must deny unknown keys too.
#[test]
fn rejects_misspelled_fragment_wrapper_key_in_field_include() {
    let dir = tempfile::tempdir().expect("tempdir");
    let page = dir.path().join("page.yaml");
    let fragment = dir.path().join("part.yaml");
    let fragment_body = "  - name: g\n    offset: 1\n    size_bytes: 1\n    type: u8\n";
    // Control: the correctly spelled wrapper loads, and the fragment's
    // field really lands in the page (2 fields: inline + included).
    std::fs::write(&fragment, format!("fields:\n{fragment_body}")).expect("write control fragment");
    std::fs::write(
        &page,
        format!(
            "{PAGE_HEADER}field_includes:\n  - part.yaml\nfields:\n  - name: f\n    offset: 0\n    size_bytes: 1\n    type: u8\n"
        ),
    )
    .expect("write control page");
    let schema = load_page_schema(&page).unwrap_or_else(|e| {
        panic!("control must load: the document is valid apart from the typo under test: {e:#}")
    });
    assert_eq!(
        schema.fields.len(),
        2,
        "control must load the inline field and the fragment's field"
    );
    // The typo: `fieldz:` instead of `fields:`.
    std::fs::write(&fragment, format!("fieldz:\n{fragment_body}")).expect("rewrite fragment");

    let err =
        load_page_schema(&page).expect_err("`fieldz:` must be rejected, not silently dropped");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("fieldz"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("part.yaml"),
        "error must name the fragment file: {msg}"
    );
}

/// An entry fragment whose wrapper key is misspelled (`entriez:` for
/// `entries:`): same contract as the field fragment above.
#[test]
fn rejects_misspelled_fragment_wrapper_key_in_entry_include() {
    let dir = tempfile::tempdir().expect("tempdir");
    let enum_path = dir.path().join("enum.yaml");
    let fragment = dir.path().join("part.yaml");
    let fragment_body = "  - value: 2\n    name: b\n";
    // Control: the correctly spelled wrapper loads, and the fragment's
    // entry really lands in the enum (2 entries: inline + included).
    std::fs::write(&fragment, format!("entries:\n{fragment_body}"))
        .expect("write control fragment");
    std::fs::write(
        &enum_path,
        format!(
            "{ENUM_HEADER}entry_includes:\n  - part.yaml\nentries:\n  - value: 1\n    name: a\n"
        ),
    )
    .expect("write control enum");
    let schema = load_enum_schema(&enum_path).unwrap_or_else(|e| {
        panic!("control must load: the document is valid apart from the typo under test: {e:#}")
    });
    assert_eq!(
        schema.entries.len(),
        2,
        "control must load the inline entry and the fragment's entry"
    );
    // The typo: `entriez:` instead of `entries:`.
    std::fs::write(&fragment, format!("entriez:\n{fragment_body}")).expect("rewrite fragment");

    let err = load_enum_schema(&enum_path)
        .expect_err("`entriez:` must be rejected, not silently dropped");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("entriez"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("part.yaml"),
        "error must name the fragment file: {msg}"
    );
}

// ── templates: every template in an _index.yaml is validated ───────────────

/// A typo in an `_index.yaml` template that no field references must still
/// be rejected: the template is declared vocabulary whether or not a field
/// currently inherits it, and an unused template's defect must fail loud
/// now instead of the day a field starts referencing it.
#[test]
fn rejects_typo_in_unreferenced_index_template() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("_index.yaml"),
        "kind: memory_map\ntemplates:\n  used:\n    access: rw\n  unused:\n    acess: rw\n",
    )
    .expect("write index");
    let pages = dir.path().join("pages");
    std::fs::create_dir_all(&pages).expect("mkdir pages");
    let page = pages.join("p.yaml");
    std::fs::write(
        &page,
        format!(
            "{PAGE_HEADER}fields:\n  - name: f\n    offset: 0\n    size_bytes: 1\n    type: u8\n    template: used\n"
        ),
    )
    .expect("write page");

    let err = load_page_schema(&page)
        .expect_err("a typo in an unreferenced template must be rejected, not silently dropped");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("acess"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("unused"),
        "error must name the template no field references: {msg}"
    );
    assert!(
        msg.contains("_index.yaml"),
        "error must name the template's _index.yaml: {msg}"
    );
}

// ── cdb_command_registry: an index no page lives under is still gated ───────

/// The real `schemas/cmis/cdb-commands/_index.yaml`: a `cdb_command_registry`
/// whose templates no page can inherit, because no page lives under that
/// directory. It is the tree's one index the page-load template pass never
/// reads (review B3), so the loader itself must gate its templates.
fn cdb_commands_index() -> PathBuf {
    schema_root().join("cmis/cdb-commands/_index.yaml")
}

/// Rewrite the real cdb-commands index into `dir`, misspelling the first
/// `access:` inside `template` as `acess:`. The fixture mirrors the corpus
/// file exactly because it is the corpus file, read at run time — it cannot
/// drift from what the schemas tree actually declares.
fn write_cdb_commands_index_with_typo(dir: &Path, template: &str) -> PathBuf {
    let content =
        std::fs::read_to_string(cdb_commands_index()).expect("read the real cdb-commands index");
    let marker = format!("  {template}:");
    let (head, tail) = content
        .split_once(&marker)
        .unwrap_or_else(|| panic!("{template} must be a template of the real cdb-commands index"));
    let index = dir.join("_index.yaml");
    std::fs::write(
        &index,
        format!("{head}{marker}{}", tail.replacen("access:", "acess:", 1)),
    )
    .expect("write index");
    index
}

/// Review B3's named artifact: a typo in the unreferenced `cdb_payload`
/// template must fail the production loader, naming the template and the
/// index file. Before this round nothing read this index at all, so the
/// typo passed every gate.
#[test]
fn rejects_typo_in_cdb_command_registry_cdb_payload_template() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Control: the real index, unmodified, must load through the loader.
    std::fs::copy(cdb_commands_index(), dir.path().join("_index.yaml"))
        .expect("copy the real cdb-commands index");
    IndexLoader::collect_page_schemas(dir.path(), None).unwrap_or_else(|e| {
        panic!("control must load: the real cdb-commands index is valid: {e:#}")
    });
    // The typo: `acess:` in `cdb_payload`, a template no field references.
    write_cdb_commands_index_with_typo(dir.path(), "cdb_payload");

    let err = IndexLoader::collect_page_schemas(dir.path(), None)
        .expect_err("a typo in the unreferenced cdb_payload template must fail, not pass silently");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("acess"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("cdb_payload"),
        "error must name the template: {msg}"
    );
    assert!(
        msg.contains("_index.yaml"),
        "error must name the index file: {msg}"
    );
}

/// Same contract for `cdb_cmd_parameter`, the registry's other parameter
/// template: every template in the index is gated, not only the one the
/// review named.
#[test]
fn rejects_typo_in_cdb_command_registry_cdb_cmd_parameter_template() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Control: the real index, unmodified, must load through the loader.
    std::fs::copy(cdb_commands_index(), dir.path().join("_index.yaml"))
        .expect("copy the real cdb-commands index");
    IndexLoader::collect_page_schemas(dir.path(), None).unwrap_or_else(|e| {
        panic!("control must load: the real cdb-commands index is valid: {e:#}")
    });
    // The typo: `acess:` in `cdb_cmd_parameter`.
    write_cdb_commands_index_with_typo(dir.path(), "cdb_cmd_parameter");

    let err = IndexLoader::collect_page_schemas(dir.path(), None)
        .expect_err("a typo in the cdb_cmd_parameter template must fail, not pass silently");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("acess"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("cdb_cmd_parameter"),
        "error must name the template: {msg}"
    );
    assert!(
        msg.contains("_index.yaml"),
        "error must name the index file: {msg}"
    );
}

// ── flattened FieldMetadata keys: typo rejected, valid key still lands ─────

/// `emit_valeu:` — a typo of the `FieldMetadata` key `emit_value` flattened
/// into `PageField` — must be rejected, while a correctly spelled
/// `emit_value:` still populates the field's metadata. Pins that
/// `deny_unknown_fields` and `#[serde(flatten)]` coexist on `PageField`
/// rather than the deny swallowing the flattened vocabulary.
#[test]
fn rejects_misspelled_flattened_metadata_key_on_page_field() {
    let bad = format!(
        "{PAGE_HEADER}fields:\n  - name: f\n    offset: 0\n    size_bytes: 1\n    type: u8\n    emit_valeu: false\n"
    );
    let good = bad.replace("emit_valeu:", "emit_value:");
    let dir = tempfile::tempdir().expect("tempdir");
    let page = dir.path().join("page.yaml");
    std::fs::write(&page, &good).expect("write control page");
    let schema = load_page_schema(&page).unwrap_or_else(|e| {
        panic!("control must load: the document is valid apart from the typo under test: {e:#}")
    });
    assert_eq!(
        schema.fields[0].metadata.emit_value,
        Some(false),
        "a valid emit_value must populate the flattened metadata"
    );
    std::fs::write(&page, &bad).expect("write page");

    let err =
        load_page_schema(&page).expect_err("`emit_valeu:` must be rejected, not silently dropped");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("emit_valeu"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("page.yaml"),
        "error must name the document: {msg}"
    );
}

/// The same flattened-key typo on an `_index.yaml` template must be
/// rejected, and a correctly spelled `emit_value:` on the template must
/// still populate the inheriting field's metadata.
#[test]
fn rejects_misspelled_flattened_metadata_key_on_index_template() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pages = dir.path().join("pages");
    std::fs::create_dir_all(&pages).expect("mkdir pages");
    let page = pages.join("p.yaml");
    std::fs::write(
        &page,
        format!(
            "{PAGE_HEADER}fields:\n  - name: f\n    offset: 0\n    size_bytes: 1\n    type: u8\n    template: base\n"
        ),
    )
    .expect("write page");

    // Control: a valid `emit_value:` on the template populates the
    // inheriting field's metadata.
    std::fs::write(
        dir.path().join("_index.yaml"),
        "kind: memory_map\ntemplates:\n  base:\n    emit_value: false\n",
    )
    .expect("write control index");
    let schema = load_page_schema(&page).unwrap_or_else(|e| {
        panic!("control must load: the document is valid apart from the typo under test: {e:#}")
    });
    assert_eq!(
        schema.fields[0].metadata.emit_value,
        Some(false),
        "a valid template emit_value must populate the inheriting field's metadata"
    );

    // The typo: `emit_valeu:` on the template.
    std::fs::write(
        dir.path().join("_index.yaml"),
        "kind: memory_map\ntemplates:\n  base:\n    emit_valeu: false\n",
    )
    .expect("rewrite index");
    let err = load_page_schema(&page)
        .expect_err("a template's `emit_valeu:` must be rejected, not silently dropped");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("emit_valeu"),
        "error must name the misspelled key: {msg}"
    );
    assert!(msg.contains("base"), "error must name the template: {msg}");
    assert!(
        msg.contains("_index.yaml"),
        "error must name the template's _index.yaml: {msg}"
    );
}

// ── strict _index.yaml vocabulary ──────────────────────────────────────────

fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &dst.join(entry.file_name()))?;
        } else {
            std::fs::copy(entry.path(), dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

fn setup_cmis_fixture() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let cmis_src = schema_root().join("cmis");
    let sff8024_src = schema_root().join("sff-8024");
    copy_dir_all(&cmis_src, &dir.path().join("cmis")).expect("copy cmis");
    copy_dir_all(&sff8024_src, &dir.path().join("sff-8024")).expect("copy sff-8024");
    let cmis_index = dir.path().join("cmis/_index.yaml");
    (dir, cmis_index)
}

/// A misspelled top-level `templates:` key (`templatez:`) in `schemas/cmis/_index.yaml`.
/// Review Adv-2 / PR #99 follow-up: previously `templatez:` silently passed every gate
/// and dropped 3 templates, mutating 128 lines of generated catalog code.
#[test]
fn rejects_misspelled_templates_key_in_index() {
    let (dir, cmis_index) = setup_cmis_fixture();
    // Control: the unmodified real cmis schemas load cleanly.
    IndexLoader::collect_page_schemas(dir.path(), Some("cmis"))
        .unwrap_or_else(|e| panic!("control must load: unmodified cmis index is valid: {e:#}"));

    // The typo: `templates:` renamed `templatez:` in schemas/cmis/_index.yaml.
    let content = std::fs::read_to_string(&cmis_index).expect("read index");
    let bad = content.replace("templates:", "templatez:");
    assert_ne!(content, bad, "index must declare templates:");
    std::fs::write(&cmis_index, bad).expect("write index");

    let err = IndexLoader::collect_page_schemas(dir.path(), Some("cmis"))
        .expect_err("`templatez:` in _index.yaml must fail, not silently drop templates");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("templatez"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("_index.yaml"),
        "error must name the index file: {msg}"
    );
}

/// A typo inside `spec:` (`tytle:` for `title:`) in `schemas/cmis/_index.yaml`.
#[test]
fn rejects_misspelled_spec_key_in_index() {
    let (dir, cmis_index) = setup_cmis_fixture();
    // Control: the unmodified real cmis schemas load cleanly.
    IndexLoader::collect_page_schemas(dir.path(), Some("cmis"))
        .unwrap_or_else(|e| panic!("control must load: unmodified cmis index is valid: {e:#}"));

    // The typo: `title:` renamed `tytle:` inside spec:.
    let content = std::fs::read_to_string(&cmis_index).expect("read index");
    let bad = content.replace("title:", "tytle:");
    assert_ne!(content, bad, "index must declare title:");
    std::fs::write(&cmis_index, bad).expect("write index");

    let err = IndexLoader::collect_page_schemas(dir.path(), Some("cmis"))
        .expect_err("`tytle:` in _index.yaml spec must fail, not pass silently");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("tytle"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("_index.yaml"),
        "error must name the index file: {msg}"
    );
}

/// An unknown top-level key in `schemas/cmis/_index.yaml`.
#[test]
fn rejects_unknown_top_level_key_in_index() {
    let (dir, cmis_index) = setup_cmis_fixture();
    // Control: the unmodified real cmis schemas load cleanly.
    IndexLoader::collect_page_schemas(dir.path(), Some("cmis"))
        .unwrap_or_else(|e| panic!("control must load: unmodified cmis index is valid: {e:#}"));

    // The typo: unknown top-level key.
    let content = std::fs::read_to_string(&cmis_index).expect("read index");
    let bad = format!("unknown_top_level_key: true\n{content}");
    std::fs::write(&cmis_index, bad).expect("write index");

    let err = IndexLoader::collect_page_schemas(dir.path(), Some("cmis"))
        .expect_err("unknown top-level key in _index.yaml must fail, not pass silently");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("unknown_top_level_key"),
        "error must name the unknown key: {msg}"
    );
    assert!(
        msg.contains("_index.yaml"),
        "error must name the index file: {msg}"
    );
}

/// An unknown kind value in `schemas/cmis/_index.yaml`.
#[test]
fn rejects_unknown_kind_value_in_index() {
    let (dir, cmis_index) = setup_cmis_fixture();
    // Control: the unmodified real cmis schemas load cleanly.
    IndexLoader::collect_page_schemas(dir.path(), Some("cmis"))
        .unwrap_or_else(|e| panic!("control must load: unmodified cmis index is valid: {e:#}"));

    // The typo: unknown kind value.
    let content = std::fs::read_to_string(&cmis_index).expect("read index");
    let bad = content.replace("kind: memory_map", "kind: unknown_kind");
    assert_ne!(content, bad, "index must declare kind: memory_map");
    std::fs::write(&cmis_index, bad).expect("write index");

    let err = IndexLoader::collect_page_schemas(dir.path(), Some("cmis"))
        .expect_err("unknown kind value in _index.yaml must fail, not pass silently");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("unknown_kind") || msg.contains("kind"),
        "error must name the unknown kind or key: {msg}"
    );
    assert!(
        msg.contains("_index.yaml"),
        "error must name the index file: {msg}"
    );
}

// ── one strict index reader: the page-load path and the namespace value ─────

/// Adv-C: the page-load path must read the nearest `_index.yaml` through
/// the same strict reader (`load_index_file`) the index loader and the
/// markdown emitter use, not a private lenient `Value` parse. With
/// `templates:` misspelled as `templatez:` in the nearest index,
/// `load_page_schema` used to return Ok and silently drop every template
/// the page's fields inherit; it must fail loud naming the key and index.
#[test]
fn load_page_schema_rejects_misspelled_templates_key_in_the_nearest_index() {
    let (dir, cmis_index) = setup_cmis_fixture();
    // Control: the unmodified real cmis page loads and really inherits from
    // the index's templates — `access: ro` comes from `vdm_descriptor_field`,
    // the page's templated fields declare no access of their own.
    let page = dir.path().join("cmis/page-20h-vdm-descriptors-1-64.yaml");
    let control = load_page_schema(&page).unwrap_or_else(|e| {
        panic!(
            "control must load: the real cmis page inherits a template from the real index: {e:#}"
        )
    });
    assert!(
        control
            .fields
            .iter()
            .any(|f| f.access == Some(openxcvr_codegen::ir::pages::Access::Ro)),
        "control must inherit `access: ro` from the index's vdm_descriptor_field template"
    );

    // The typo: `templates:` renamed `templatez:` in the nearest index.
    let content = std::fs::read_to_string(&cmis_index).expect("read index");
    let bad = content.replace("templates:", "templatez:");
    assert_ne!(content, bad, "index must declare templates:");
    std::fs::write(&cmis_index, bad).expect("write index");

    let err = load_page_schema(&page).expect_err(
        "`templatez:` in the nearest index must fail the page load, not silently drop templates",
    );
    let msg = format!("{err:#}");
    assert!(
        msg.contains("templatez"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("_index.yaml"),
        "error must name the index file: {msg}"
    );
}

/// Adv-B: the index `schema:` namespace must be checked against the declared
/// index namespaces, as page documents are checked against
/// `ALLOWED_PAGE_SCHEMAS`. `openxcvr.schema_index.v2` in the real cmis index
/// must be rejected naming the value and the file; it used to parse as a
/// free-form `Option<String>` that nothing consumes.
#[test]
fn rejects_unknown_index_schema_namespace() {
    let (_dir, cmis_index) = setup_cmis_fixture();
    // Control: the unmodified real cmis index loads through the strict reader.
    load_index_file(&cmis_index)
        .unwrap_or_else(|e| panic!("control must load: the real cmis index is valid: {e:#}"));

    // The typo: schema: openxcvr.schema_index.v1 → openxcvr.schema_index.v2.
    let content = std::fs::read_to_string(&cmis_index).expect("read index");
    let bad = content.replace("openxcvr.schema_index.v1", "openxcvr.schema_index.v2");
    assert_ne!(content, bad, "index must declare openxcvr.schema_index.v1");
    std::fs::write(&cmis_index, bad).expect("write index");

    let err = load_index_file(&cmis_index)
        .expect_err("an unknown index schema namespace must fail, not parse as free-form text");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("openxcvr.schema_index.v2"),
        "error must name the unknown namespace value: {msg}"
    );
    assert!(
        msg.contains("_index.yaml"),
        "error must name the index file: {msg}"
    );
}

// ── state-machine rejection tests ─────────────────────────────────────────

/// An unknown top-level key in a copy of the real module state machine
/// (`schemas/cmis/state-machines/module-state-machine.yaml`) must be
/// rejected by `load_state_machine_schema`: the v2-typed parser keeps the
/// `deny_unknown_fields` discipline the strict vocabulary guard owns, so a
/// key outside the declared v1/v2 vocabulary fails loud naming the key and
/// the document instead of being silently dropped.
#[test]
fn rejects_unknown_key_in_state_machine() {
    let src = schema_root().join("cmis/state-machines/module-state-machine.yaml");
    let content = std::fs::read_to_string(&src).expect("read state machine");
    let dir = tempfile::tempdir().expect("tempdir");
    let machine = dir.path().join("machine.yaml");
    std::fs::write(&machine, &content).expect("write control machine");
    load_state_machine_schema(&machine).unwrap_or_else(|e| {
        panic!("control must load: the real state-machine document is valid: {e:#}")
    });

    let bad = format!("unknown_top_level_key: true\n{content}");
    std::fs::write(&machine, bad).expect("write bad machine");
    let err = load_state_machine_schema(&machine)
        .expect_err("unknown top-level key in state_machine must fail, not pass silently");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("unknown_top_level_key"),
        "error must name the unknown key: {msg}"
    );
    assert!(
        msg.contains("machine.yaml"),
        "error must name the document file: {msg}"
    );
}

// ── cdb_command, tom_message, and calibration rejection tests ──────────────

#[test]
fn rejects_unknown_top_level_key_in_cdb_command() {
    let src = schema_root().join("cmis/cdb-commands/0040-module-features.yaml");
    let content = std::fs::read_to_string(&src).expect("read cdb command");
    let dir = tempfile::tempdir().expect("tempdir");
    let cmd_file = dir.path().join("cmd.yaml");
    std::fs::write(&cmd_file, &content).expect("write control cmd");
    load_cdb_command_schema(&cmd_file).unwrap_or_else(|e| {
        panic!("control must load: the real cdb command document is valid: {e:#}")
    });

    let bad = format!("unknown_top_level_key: true\n{content}");
    std::fs::write(&cmd_file, bad).expect("write bad cmd");
    let err = load_cdb_command_schema(&cmd_file)
        .expect_err("unknown top-level key in cdb_command must fail, not pass silently");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("unknown_top_level_key"),
        "error must name the unknown key: {msg}"
    );
    assert!(
        msg.contains("cmd.yaml"),
        "error must name the document file: {msg}"
    );
}

#[test]
fn rejects_unknown_field_key_in_cdb_command() {
    let src = schema_root().join("cmis/cdb-commands/0040-module-features.yaml");
    let content = std::fs::read_to_string(&src).expect("read cdb command");
    let dir = tempfile::tempdir().expect("tempdir");
    let cmd_file = dir.path().join("cmd.yaml");
    std::fs::write(&cmd_file, &content).expect("write control cmd");
    load_cdb_command_schema(&cmd_file).unwrap_or_else(|e| {
        panic!("control must load: the real cdb command document is valid: {e:#}")
    });

    let bad = content.replace("offset: 136", "offfset: 136");
    assert_ne!(content, bad, "document must declare offset: 136");
    std::fs::write(&cmd_file, bad).expect("write bad cmd");
    let err = load_cdb_command_schema(&cmd_file)
        .expect_err("misspelled field key in cdb_command must fail, not pass silently");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("offfset"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("cmd.yaml"),
        "error must name the document file: {msg}"
    );
}

#[test]
fn rejects_unknown_top_level_key_in_tom_message() {
    let src = schema_root().join("sff-8472/tom-messages/tom-2a0h-ctrl-cmd-rsp.yaml");
    let content = std::fs::read_to_string(&src).expect("read tom message");
    let dir = tempfile::tempdir().expect("tempdir");
    let tom_file = dir.path().join("tom.yaml");
    std::fs::write(&tom_file, &content).expect("write control tom");
    load_tom_message_schema(&tom_file).unwrap_or_else(|e| {
        panic!("control must load: the real tom message document is valid: {e:#}")
    });

    let bad = format!("unknown_top_level_key: true\n{content}");
    std::fs::write(&tom_file, bad).expect("write bad tom");
    let err = load_tom_message_schema(&tom_file)
        .expect_err("unknown top-level key in tom_message must fail, not pass silently");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("unknown_top_level_key"),
        "error must name the unknown key: {msg}"
    );
    assert!(
        msg.contains("tom.yaml"),
        "error must name the document file: {msg}"
    );
}

#[test]
fn rejects_unknown_field_key_in_tom_message() {
    let src = schema_root().join("sff-8472/tom-messages/tom-2a0h-ctrl-cmd-rsp.yaml");
    let content = std::fs::read_to_string(&src).expect("read tom message");
    let dir = tempfile::tempdir().expect("tempdir");
    let tom_file = dir.path().join("tom.yaml");
    std::fs::write(&tom_file, &content).expect("write control tom");
    load_tom_message_schema(&tom_file).unwrap_or_else(|e| {
        panic!("control must load: the real tom message document is valid: {e:#}")
    });

    let bad = content.replace("offset_bits: 0", "offfset_bits: 0");
    assert_ne!(content, bad, "document must declare offset_bits: 0");
    std::fs::write(&tom_file, bad).expect("write bad tom");
    let err = load_tom_message_schema(&tom_file)
        .expect_err("misspelled field key in tom_message must fail, not pass silently");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("offfset_bits"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("tom.yaml"),
        "error must name the document file: {msg}"
    );
}

#[test]
fn rejects_unknown_top_level_key_in_calibration() {
    let src = schema_root().join("sff-8472/calibration-internal-vs-external.yaml");
    let content = std::fs::read_to_string(&src).expect("read calibration");
    let dir = tempfile::tempdir().expect("tempdir");
    let cal_file = dir.path().join("cal.yaml");
    std::fs::write(&cal_file, &content).expect("write control cal");
    load_calibration_schema(&cal_file).unwrap_or_else(|e| {
        panic!("control must load: the real calibration document is valid: {e:#}")
    });

    let bad = format!("unknown_top_level_key: true\n{content}");
    std::fs::write(&cal_file, bad).expect("write bad cal");
    let err = load_calibration_schema(&cal_file)
        .expect_err("unknown top-level key in calibration must fail, not pass silently");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("unknown_top_level_key"),
        "error must name the unknown key: {msg}"
    );
    assert!(
        msg.contains("cal.yaml"),
        "error must name the document file: {msg}"
    );
}

#[test]
fn rejects_unknown_nested_key_in_calibration() {
    let src = schema_root().join("sff-8472/calibration-internal-vs-external.yaml");
    let content = std::fs::read_to_string(&src).expect("read calibration");
    let dir = tempfile::tempdir().expect("tempdir");
    let cal_file = dir.path().join("cal.yaml");
    std::fs::write(&cal_file, &content).expect("write control cal");
    load_calibration_schema(&cal_file).unwrap_or_else(|e| {
        panic!("control must load: the real calibration document is valid: {e:#}")
    });

    let bad = content.replace("page_address: A0h", "page_addrez: A0h");
    assert_ne!(content, bad, "document must declare page_address: A0h");
    std::fs::write(&cal_file, bad).expect("write bad cal");
    let err = load_calibration_schema(&cal_file)
        .expect_err("misspelled key in calibration must fail, not pass silently");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("page_addrez"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("cal.yaml"),
        "error must name the document file: {msg}"
    );
}

// ── PR #101 Adv-2: schema: presence pin on real _index.yaml files ──────────

#[test]
fn real_index_schema_pin_catches_missing_schema() {
    let (dir, cmis_index) = setup_cmis_fixture();
    let content = std::fs::read_to_string(&cmis_index).expect("read index");
    let bad = content
        .lines()
        .filter(|l| !l.trim_start().starts_with("schema:"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_ne!(content, bad, "index must declare schema:");
    std::fs::write(&cmis_index, bad).expect("write index");

    // Deleting `schema:` must be caught by the real-index validation pin!
    let err = validate_schema_vocabulary(dir.path())
        .expect_err("deleting `schema:` from a copy of a real _index.yaml must be caught by the schema presence pin");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("schema"),
        "error must name missing schema: {msg}"
    );
}

// ── unified vocabulary: new strict namespaces reject misspelled keys ─

const AREA_DOC: &str = "schema: openxcvr.unified_area.v1\nkind: unified_area\narea: identity\nconcepts:\n  - name: vendor_name\n    code: 1\n    cardinality: module\n    kind: text\n    description: The vendor name.\n";

/// A concept-level `descripton:` for `description:` inside an area document.
#[test]
fn rejects_misspelled_concept_key() {
    let bad = AREA_DOC.replace("    description:", "    descripton:");
    let dir = tempfile::tempdir().expect("tempdir");
    let area = dir.path().join("area.yaml");
    std::fs::write(&area, AREA_DOC).expect("write control area");
    load_unified_area(&area).unwrap_or_else(|e| {
        panic!("control must load: the document is valid apart from the typo under test: {e:#}")
    });
    std::fs::write(&area, &bad).expect("write area");

    let err =
        load_unified_area(&area).expect_err("`descripton:` must be rejected, not silently dropped");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("descripton"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("area.yaml"),
        "error must name the document: {msg}"
    );
}

/// A `rol:` for `role:` inside the composite `provides` mapping.
#[test]
fn rejects_misspelled_key_in_composite_provides() {
    let good = format!(
        "{PAGE_HEADER}fields:\n  - name: f\n    offset: 0\n    size_bytes: 1\n    type: u8\n    provides:\n      concept: reach.om3\n      role: value\n"
    );
    let bad = good.replace("role:", "rol:");
    let dir = tempfile::tempdir().expect("tempdir");
    let page = dir.path().join("page.yaml");
    std::fs::write(&page, &good).expect("write control page");
    load_page_schema(&page).unwrap_or_else(|e| {
        panic!("control must load: the document is valid apart from the typo under test: {e:#}")
    });
    std::fs::write(&page, &bad).expect("write page");

    let err = load_page_schema(&page).expect_err("`rol:` must be rejected, not silently dropped");
    let msg = format!("{err:#}");
    // `rol` is a prefix of `role`, so match serde's unknown-key wording: without
    // the guard the same document fails only with "missing field `role`".
    assert!(
        msg.contains("unknown field `rol`"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("page.yaml"),
        "error must name the document: {msg}"
    );
}

/// `form: direct` is a provides key. A misspelling is an unknown field.
#[test]
fn accepts_provides_form_and_rejects_a_misspelling() {
    let good = format!(
        "{PAGE_HEADER}fields:\n  - name: f\n    offset: 0\n    size_bytes: 1\n    type: u8\n    provides:\n      concept: reach.om3\n      form: direct\n"
    );
    let bad = good.replace("form:", "frm:");
    let dir = tempfile::tempdir().expect("tempdir");
    let page = dir.path().join("page.yaml");
    std::fs::write(&page, &good).expect("write control page");
    let schema = load_page_schema(&page)
        .unwrap_or_else(|e| panic!("control must load: form is a provides key: {e:#}"));
    match schema.fields[0].provides.as_ref() {
        Some(openxcvr_codegen::ir::pages::Provides::Mapping(mapping)) => {
            assert_eq!(mapping.form.as_deref(), Some("direct"));
        }
        other => panic!("expected a provides mapping, got {other:?}"),
    }
    std::fs::write(&page, &bad).expect("write page");
    let err = load_page_schema(&page).expect_err("`frm:` must be rejected, not silently dropped");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("unknown field `frm`"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("page.yaml"),
        "error must name the document: {msg}"
    );
}

/// `omit_if_storage_byte` is one provides key. A misspelling is an unknown field.
#[test]
fn accepts_omit_if_storage_byte_and_rejects_a_misspelling() {
    let good = format!(
        "{PAGE_HEADER}fields:\n  - name: f\n    offset: 0\n    size_bytes: 1\n    type: u8\n    provides:\n      concept: reach.om3\n      omit_if_storage_byte: 255\n"
    );
    let bad = good.replace("omit_if_storage_byte:", "omit_if_storage_byt:");
    let dir = tempfile::tempdir().expect("tempdir");
    let page = dir.path().join("page.yaml");
    std::fs::write(&page, &good).expect("write control page");
    let schema = load_page_schema(&page).unwrap_or_else(|e| {
        panic!("control must load: omit_if_storage_byte is a provides key: {e:#}")
    });
    match schema.fields[0].provides.as_ref() {
        Some(openxcvr_codegen::ir::pages::Provides::Mapping(mapping)) => {
            assert_eq!(mapping.omit_if_storage_byte, Some(255));
        }
        other => panic!("expected a provides mapping, got {other:?}"),
    }
    std::fs::write(&page, &bad).expect("write page");
    let err = load_page_schema(&page).expect_err("misspelled key must be rejected");
    let msg = format!("{err:#}");
    assert!(msg.contains("unknown field `omit_if_storage_byt`"), "{msg}");
}

#[test]
fn accepts_provides_alternative_and_rejects_a_misspelling() {
    let good = format!(
        "{PAGE_HEADER}fields:\n  - name: f\n    offset: 0\n    type: i16be\n    provides: {{ concept: laser_temperature_c, alternative: true, lsb_units: '1/256 deg C' }}\n"
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let page = dir.path().join("page.yaml");
    std::fs::write(&page, &good).expect("write control page");
    let schema = load_page_schema(&page).expect("alternative is a provides key");
    let Some(openxcvr_codegen::ir::pages::Provides::Mapping(mapping)) =
        schema.fields[0].provides.as_ref()
    else {
        panic!("expected a provides mapping")
    };
    assert!(mapping.alternative);
    assert_eq!(mapping.lsb_units.as_deref(), Some("1/256 deg C"));
    for (bad, expected) in [
        (
            good.replace("alternative:", "alternativ:"),
            "unknown field `alternativ`",
        ),
        (
            good.replace("alternative: true", "alternative: unique"),
            "expected a boolean",
        ),
    ] {
        std::fs::write(&page, bad).expect("write invalid page");
        let err = load_page_schema(&page).expect_err("invalid alternative");
        assert!(format!("{err:#}").contains(expected), "{err:#}");
    }
}

/// An entry-level `unifed:` for `unified:` inside an enumeration document.
#[test]
fn rejects_misspelled_unified_entry_key() {
    let good =
        format!("{ENUM_HEADER}entries:\n  - value: 1\n    name: a\n    unified: sfp_sff8472\n");
    let bad = good.replace("unified:", "unifed:");
    let dir = tempfile::tempdir().expect("tempdir");
    let enum_path = dir.path().join("enum.yaml");
    std::fs::write(&enum_path, &good).expect("write control enum");
    load_enum_schema(&enum_path).unwrap_or_else(|e| {
        panic!("control must load: the document is valid apart from the typo under test: {e:#}")
    });
    std::fs::write(&enum_path, &bad).expect("write enum");

    let err =
        load_enum_schema(&enum_path).expect_err("`unifed:` must be rejected, not silently dropped");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("unifed"),
        "error must name the misspelled key: {msg}"
    );
    assert!(
        msg.contains("enum.yaml"),
        "error must name the document: {msg}"
    );
}

#[test]
fn rejects_misspelled_stable_code_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("identity.yaml");
    std::fs::write(&path, AREA_DOC).unwrap();
    assert_eq!(load_unified_area(&path).unwrap().concepts[0].code, Some(1));
    std::fs::write(&path, AREA_DOC.replace("code:", "cod:")).unwrap();
    let err = format!("{:#}", load_unified_area(&path).unwrap_err());
    assert!(err.contains("unknown field `cod`"), "{err}");
}

#[test]
fn bank_limits_nested_keys_are_strict() {
    let valid = "schema: openxcvr.page.v1\nkind: page\nid: Test\ntitle: Test\npage_address: 10h\nbanking: {}\nbank_limits: {field: ad, codes: {0: 0, 2: {banks: 3, since: '4.0', until: '5.4'}}, extended: {code: 3, field: extra, since: '5.4'}}\nfields: []\n";
    assert!(serde_norway::from_str::<openxcvr_codegen::ir::pages::PageSchema>(valid).is_ok());
    for bad in [
        valid.replace("codes:", "typo:"),
        valid.replace("since:", "sinc:"),
        valid.replace("banks:", "bankz:"),
        valid.replace("until:", "untli:"),
    ] {
        assert!(serde_norway::from_str::<openxcvr_codegen::ir::pages::PageSchema>(&bad).is_err());
    }
}

#[test]
fn rejects_misspelled_binding_instance_key() {
    let good = format!(
        "{PAGE_HEADER}fields:\n  - name: threshold\n    type: u16be\n    offset_expr: '2 * severity'\n    instances: {{ index: severity, start: 0, end: 3 }}\n    provides: {{ concept: temperature_c_health.low_alarm, instance: 1 }}\n"
    );
    let dir = tempfile::tempdir().unwrap();
    let page = dir.path().join("threshold.yaml");
    std::fs::write(&page, &good).unwrap();
    let schema = load_page_schema(&page).expect("instance loads");
    let Some(openxcvr_codegen::ir::pages::Provides::Mapping(binding)) = &schema.fields[0].provides
    else {
        panic!("expected indexed binding");
    };
    assert_eq!(
        binding.instance,
        Some(openxcvr_codegen::ir::pages::BindingInstance::Index(1))
    );
    std::fs::write(&page, good.replace("instance:", "instnce:")).unwrap();
    let error = format!("{:#}", load_page_schema(&page).unwrap_err());
    assert!(error.contains("instnce"), "{error}");
}

#[test]
fn checked_c_accepts_only_an_unquoted_true_page_marker() {
    use openxcvr_codegen::parser::pages::parse_page_schema;

    let fields = "fields:\n  - { name: field, offset: 128, type: u8 }\n";
    assert!(
        !parse_page_schema(&format!("{PAGE_HEADER}{fields}"))
            .unwrap()
            .checked_c
    );
    assert!(
        parse_page_schema(&format!("{PAGE_HEADER}checked_c: true\n{fields}"))
            .unwrap()
            .checked_c
    );
    for value in ["false", "'true'", "1", "yes", "null", "", "[]", "{}"] {
        let err =
            parse_page_schema(&format!("{PAGE_HEADER}checked_c: {value}\n{fields}")).unwrap_err();
        assert!(err.to_string().contains("checked_c"), "{value:?}: {err}");
    }
    for key in ["checked_C", "check_c"] {
        let err = parse_page_schema(&format!("{PAGE_HEADER}{key}: true\n{fields}")).unwrap_err();
        assert!(err.to_string().contains(key), "{key}: {err}");
    }
    let err = parse_page_schema(&format!(
        "{PAGE_HEADER}checked_c: true\nchecked_c: true\n{fields}"
    ))
    .unwrap_err();
    assert!(
        err.to_string().contains("duplicate field `checked_c`"),
        "{err}"
    );
}

#[test]
fn checked_c_is_rejected_on_a_non_cmis_page() {
    use openxcvr_codegen::{dispatch, parser::pages::parse_page_schema, validator::validate_pages};

    let yaml = format!(
        "{PAGE_HEADER}checked_c: true\nfields:\n  - {{ name: field, offset: 128, type: u8 }}\n"
    );
    let wrong_spec = format!("{yaml}spec: {{ id: sff-8636 }}\n");
    assert!(parse_page_schema(&wrong_spec)
        .unwrap_err()
        .to_string()
        .contains("checked_c requires a CMIS spec identity"));
    let sff = serde_norway::from_str(&wrong_spec).unwrap();
    assert!(validate_pages(&[sff])
        .unwrap_err()
        .to_string()
        .contains("checked_c is only valid for pages owned by cmis"));

    // Even with a CMIS spec claim, ownership comes from the schema path.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("sff-8636");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("_index.yaml"),
        "kind: memory_map\nincludes: [dummy.yaml, page.yaml]\n",
    )
    .unwrap();
    std::fs::write(dir.join("dummy.yaml"), "schema: openxcvr.enum.v2\nkind: enum\nid: DummyEnum\ntitle: Dummy\nentries:\n  - { value: 0, name: zero }\n").unwrap();
    std::fs::write(
        dir.join("page.yaml"),
        format!("{yaml}spec: {{ id: cmis }}\n"),
    )
    .unwrap();
    let out = tmp.path().join("out");
    let error = dispatch::generate(tmp.path(), Some("sff-8636"), &out, "c").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("checked_c is only valid for pages owned by cmis"),
        "{error}"
    );
    assert!(!out.exists());
}
