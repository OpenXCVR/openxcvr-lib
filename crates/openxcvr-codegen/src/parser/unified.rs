//! Loaders for `schemas/unified/`.
//!
//! One vocabulary document plus every area file. Parse errors name the file.
//! Key vocabulary is enforced by the IR (`deny_unknown_fields`); this module
//! does not re-check the structure `tools/validate-schemas.py` already owns.

use crate::ir::unified::{UnifiedAreaDocument, UnifiedVocabulary};
use crate::parser::index::probe_schema_kind;
use anyhow::{bail, Context, Result};
use std::path::Path;

pub const UNIFIED_VOCABULARY_SCHEMA: &str = "openxcvr.unified_vocabulary.v1";
pub const UNIFIED_AREA_SCHEMA: &str = "openxcvr.unified_area.v1";

/// The vocabulary document and every area document under one `schemas/unified/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifiedSchemas {
    pub vocabulary: UnifiedVocabulary,
    pub areas: Vec<UnifiedAreaDocument>,
}

pub fn load_unified_vocabulary(path: &Path) -> Result<UnifiedVocabulary> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    serde_norway::from_str(&content)
        .with_context(|| format!("failed to parse unified vocabulary from {}", path.display()))
}

pub fn load_unified_area(path: &Path) -> Result<UnifiedAreaDocument> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    serde_norway::from_str(&content)
        .with_context(|| format!("failed to parse unified area from {}", path.display()))
}

/// Load `dir` (the `schemas/unified/` tree): the one vocabulary document and
/// every area file. Files are visited in path order. A document whose
/// `schema:` is neither vocabulary nor area fails naming that file.
pub fn load_unified_schemas(dir: &Path) -> Result<UnifiedSchemas> {
    let mut paths = Vec::new();
    let entries = std::fs::read_dir(dir)
        .with_context(|| format!("failed to read unified schema directory {}", dir.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| {
            format!("failed to read unified schema directory {}", dir.display())
        })?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "yaml") {
            paths.push(path);
        }
    }
    paths.sort();

    let mut vocabulary = None;
    let mut areas = Vec::new();
    for path in &paths {
        match probe_schema_kind(path).as_deref() {
            Some(UNIFIED_VOCABULARY_SCHEMA) => {
                if vocabulary.is_some() {
                    bail!(
                        "unified: more than one vocabulary document: {}",
                        path.display()
                    );
                }
                vocabulary = Some(load_unified_vocabulary(path)?);
            }
            Some(UNIFIED_AREA_SCHEMA) => areas.push(load_unified_area(path)?),
            Some(other) => bail!("{}: no unified header (schema {other})", path.display()),
            None => bail!("{}: no unified header", path.display()),
        }
    }

    let vocabulary = vocabulary
        .with_context(|| format!("unified: missing vocabulary document in {}", dir.display()))?;
    // A schema may keep two closely related calls together. Normalize the
    // concepts into one document per callable area before testing or emitting.
    let mut companions = std::collections::BTreeMap::<String, UnifiedAreaDocument>::new();
    let primary: std::collections::BTreeSet<_> = areas.iter().map(|a| a.area.clone()).collect();
    for doc in &mut areas {
        let mut retained = Vec::new();
        for mut concept in std::mem::take(&mut doc.concepts) {
            if concept.members.iter().flatten().any(|m| m.area.is_some()) {
                bail!("{}: a record member cannot declare an area", concept.name);
            }
            if let Some(area) = concept.area.take() {
                if primary.contains(&area) || !vocabulary.areas.iter().any(|a| a.name == area) {
                    bail!("{}: invalid companion area {area}", concept.name);
                }
                companions
                    .entry(area.clone())
                    .or_insert_with(|| UnifiedAreaDocument {
                        schema: doc.schema.clone(),
                        kind: doc.kind.clone(),
                        area,
                        concepts: Vec::new(),
                        compliance_tables: Vec::new(),
                    })
                    .concepts
                    .push(concept);
            } else {
                retained.push(concept);
            }
        }
        doc.concepts = retained;
    }
    areas.extend(companions.into_values());
    Ok(UnifiedSchemas { vocabulary, areas })
}
