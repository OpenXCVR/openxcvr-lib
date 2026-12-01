//! Fail-closed census of the YAML tree through the production loaders.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use walkdir::WalkDir;

use crate::ir::{enums::EnumSchema, pages::PageSchema, state_machines::StateMachineSchema};
use crate::parser::{
    calibration::load_calibration_schema,
    cdb_commands::load_cdb_command_schema,
    enums::load_enum_schema,
    index::{load_index_file, normalize_path, probe_schema_kind, IndexFile},
    pages::load_page_schema,
    state_machines::load_state_machine_schema,
    tom_messages::load_tom_message_schema,
    unified::{load_unified_area, load_unified_vocabulary},
};

const PAGES: &[&str] = crate::parser::pages::ALLOWED_PAGE_SCHEMAS;
const ENUM: &str = "openxcvr.enum.v2";
const MACHINES: &[&str] = &["openxcvr.state_machine.v1", "openxcvr.state_machine.v2"];
const CDB: &str = "openxcvr.cdb_command.v1";
const TOM: &str = "openxcvr.tom_message.v1";

#[derive(Debug, Default)]
pub struct SchemaCensus {
    /// Successfully loaded documents and their schema namespaces.
    pub documents: BTreeMap<PathBuf, String>,
    /// Successfully loaded indexes and their validated template counts.
    pub indexes: BTreeMap<PathBuf, usize>,
    /// Fragments actually deserialized by at least one production loader.
    pub fragments: BTreeSet<PathBuf>,
    pub(super) pages: Vec<(PathBuf, PageSchema)>,
    pub(super) enums: Vec<EnumSchema>,
    pub(super) machines: Vec<StateMachineSchema>,
}

/// Validate the vocabulary of every YAML input, including indexes with no
/// pages and fragments included transitively by page or enum loaders. Unlike
/// the repository census tests, this accepts partial trees and does not pin
/// file counts; it does require at least one production schema document.
pub fn validate_schema_vocabulary(root: &Path) -> Result<SchemaCensus> {
    ensure!(
        root.is_dir(),
        "schema root is not a directory: {}",
        root.display()
    );
    let mut census = SchemaCensus::default();
    let mut consumed = BTreeSet::new();
    let mut indexes = Vec::new();
    let mut failures = Vec::new();
    for entry in WalkDir::new(root).sort_by_file_name() {
        let entry = entry.with_context(|| format!("walking schema root {}", root.display()))?;
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|ext| ext == "yaml" || ext == "yml")
        {
            continue;
        }
        let result = (|| {
            ensure!(
                entry.file_type().is_file(),
                "schema input is not a regular file"
            );
            if entry.file_name() == "_index.yaml" {
                let index = load_schema_index(path)?;
                // The production index loader already validates every template.
                census.indexes.insert(
                    path.to_owned(),
                    index.templates.as_ref().map_or(0, BTreeMap::len),
                );
                indexes.push((path.to_owned(), index));
            } else if let Some(kind) = probe_schema_kind(path) {
                match kind.as_str() {
                    kind if PAGES.contains(&kind) => {
                        let page = load_page_schema(path)?;
                        record_includes(path, &page.field_includes, &mut consumed);
                        census.pages.push((path.to_owned(), page));
                    }
                    ENUM => {
                        let en = load_enum_schema(path)?;
                        record_includes(path, &en.entry_includes, &mut consumed);
                        census.enums.push(en);
                    }
                    kind if MACHINES.contains(&kind) => {
                        census.machines.push(load_state_machine_schema(path)?);
                    }
                    CDB => {
                        load_cdb_command_schema(path)?;
                    }
                    TOM => {
                        load_tom_message_schema(path)?;
                    }
                    "openxcvr.calibration.v1" => {
                        load_calibration_schema(path)?;
                    }
                    "openxcvr.unified_vocabulary.v1" => {
                        load_unified_vocabulary(path)?;
                    }
                    "openxcvr.unified_area.v1" => {
                        load_unified_area(path)?;
                    }
                    _ => bail!("uncovered schema namespace {kind}"),
                }
                census.documents.insert(path.to_owned(), kind);
            } else {
                let content =
                    std::fs::read_to_string(path).context("failed to read schema input")?;
                let doc: serde_norway::Value =
                    serde_norway::from_str(&content).context("failed to parse schema input")?;
                ensure!(
                    doc.get("schema").is_none()
                        && (doc.get("fields").is_some() || doc.get("entries").is_some()),
                    "uncovered input: not an index, known document, or fragment"
                );
                census.fragments.insert(path.to_owned());
            }
            Ok(())
        })();
        if let Err(error) = result {
            failures.push(format!("{}: {error:#}", path.display()));
        }
    }
    for path in &census.fragments {
        if !consumed.contains(&normalize_path(path)) {
            failures.push(format!(
                "{}: uncovered fragment: no production document includes it",
                path.display()
            ));
        }
    }
    ensure!(
        failures.is_empty(),
        "strict schema vocabulary failed:\n{}",
        failures.join("\n")
    );
    ensure!(
        !census.documents.is_empty(),
        "no production schema documents found under {}",
        root.display()
    );

    validate_index_references(&census, &indexes)?;
    Ok(census)
}

/// The validation command requires both headers on a schema tree's indexes;
/// the lower-level loader also serves fixtures with headerless indexes.
fn load_schema_index(path: &Path) -> Result<IndexFile> {
    let index = load_index_file(path)?;
    ensure!(
        index.kind.is_some(),
        "{}: schema index must declare `kind:`",
        path.display()
    );
    ensure!(
        index.schema.is_some(),
        "{}: schema index must declare `schema:`",
        path.display()
    );
    Ok(index)
}

fn record_includes(path: &Path, includes: &[String], consumed: &mut BTreeSet<PathBuf>) {
    consumed.extend(
        includes
            .iter()
            .map(|rel| normalize_path(&path.with_file_name(rel))),
    );
}

fn validate_index_references(
    census: &SchemaCensus,
    indexes: &[(PathBuf, IndexFile)],
) -> Result<()> {
    let index_paths: BTreeSet<_> = census.indexes.keys().map(|p| normalize_path(p)).collect();
    let documents: BTreeMap<_, _> = census
        .documents
        .iter()
        .map(|(path, kind)| (normalize_path(path), kind.as_str()))
        .collect();
    let includes = [PAGES, &[ENUM]].concat();
    for (path, index) in indexes {
        for import in &index.imports {
            ensure!(
                index_paths.contains(&normalize_path(&path.with_file_name(import))),
                "{}: imports entry is not a covered index: {import}",
                path.display()
            );
        }
        for (key, names, kinds) in [
            ("includes", &index.includes, includes.as_slice()),
            ("cdb_commands", &index.cdb_commands, &[CDB][..]),
            ("state_machines", &index.state_machines, MACHINES),
            ("tom_messages", &index.tom_messages, &[TOM][..]),
        ] {
            for name in names {
                let target = normalize_path(&path.with_file_name(name));
                ensure!(
                    documents
                        .get(&target)
                        .is_some_and(|kind| kinds.contains(kind)),
                    "{}: {key} entry is missing or not a covered {} document: {name}",
                    path.display(),
                    kinds.join(" / ")
                );
            }
        }
    }
    Ok(())
}
