//! Canonical JSON IR dump (`openxcvr-codegen dump-ir --format json`).
//!
//! Emits resolved family/page/field IR from the Rust parser, revision resolver,
//! and expression evaluator, together with the structured volatility-conformance
//! schema closure, declaration accounting, template inventory, and expanded
//! field occurrences so downstream Python tooling (`tools/volatility_conformance/`)
//! consumes a single Rust source of truth with zero parallel YAML/AST parsing.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use serde_json::{json, Map as JsonMap, Value as JsonValue};

use crate::expr::compute;
use crate::ir::field_meta::{ConditionLiteral, PresentWhen};
use crate::ir::pages::{BankCode, ChangeSourceMetadata, PageField, PageSchema, ReadEffectScope};
use crate::ir::schema_kinds::normalize_path;
use crate::ir::version::{
    applicable_revs, family_revs_for_spec, resolve_field_for_rev, Family, Rev,
};
use crate::parser::index::{load_index_file, IndexCache};
use crate::parser::pages::load_page_schema_with_cache;

use super::structural::yaml_to_json;

const REFERENCE_KEYS: &[&str] = &[
    "imports",
    "includes",
    "field_includes",
    "cdb_commands",
    "state_machines",
    "tom_messages",
];

const NON_MEMORY_MAP_KINDS: &[&str] = &[
    "enum",
    "enum_registry",
    "cdb_command",
    "state_machine",
    "tom_message",
];

const KIND_UNRESOLVED_INPUT: &str = "unresolved_input";
const KIND_SKIPPED_FIELD: &str = "skipped_field_or_range";
const KIND_UNACCOUNTED_INPUT: &str = "unaccounted_schema_input";

/// Top-level JSON envelope emitted by `openxcvr-codegen dump-ir --format json`.
#[derive(Debug, Serialize)]
pub struct IrDump {
    pub format_version: u32,
    pub schemas_root: String,
    pub families: BTreeMap<String, FamilyIrDump>,
}

/// Resolved IR and conformance accounting for one schema family.
#[derive(Debug, Serialize)]
pub struct FamilyIrDump {
    pub family: String,
    pub declared_revision: Option<String>,
    pub revisions: Vec<String>,
    pub closure_files: Vec<String>,
    pub pages: Option<Vec<CanonicalPageIr>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub page_parse_errors: Vec<String>,
    pub conformance: ConformanceIrDump,
}

#[derive(Debug, Serialize)]
pub struct CanonicalPageIr {
    pub id: String,
    pub title: String,
    pub schema: String,
    pub source_path: String,
    pub page_address: String,
    pub page_select: Option<String>,
    pub size_bytes: Option<u32>,
    pub is_banked: bool,
    pub banking: Option<JsonValue>,
    pub bank_limits: Option<JsonValue>,
    pub present_when: Option<JsonValue>,
    pub spec: Option<JsonValue>,
    pub fields: Vec<CanonicalFieldIr>,
}

#[derive(Debug, Serialize)]
pub struct CanonicalFieldIr {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
    pub offset: Option<u32>,
    pub offset_expr: Option<String>,
    pub bit_offset: Option<u32>,
    pub bit_offset_expr: Option<String>,
    pub bit_width: Option<u32>,
    pub size_bytes: Option<u32>,
    pub effective_bit_width: u32,
    pub byte_width: Option<u32>,
    pub instances: Option<JsonValue>,
    pub occurrences: Vec<ResolvedOccurrenceIr>,
    pub access: Option<String>,
    pub is_dynamic: Option<bool>,
    pub write_trigger: Option<JsonValue>,
    pub read_effect: Option<String>,
    pub read_effect_scope: Option<String>,
    pub read_effect_provenance: Option<JsonValue>,
    pub change_source: Option<String>,
    pub since: Option<String>,
    pub until: Option<String>,
    pub present_when: Option<JsonValue>,
    pub template: Option<String>,
    pub unit: Option<String>,
    pub enum_ref: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub resolved_revisions: BTreeMap<String, ResolvedRevFieldIr>,
}

#[derive(Debug, Serialize)]
pub struct ResolvedOccurrenceIr {
    pub instance: Option<i64>,
    pub byte_lo: i64,
    pub byte_hi: i64,
    pub bit_lo: Option<u32>,
    pub bit_hi: Option<u32>,
    pub reserved: bool,
}

#[derive(Debug, Serialize)]
pub struct ResolvedRevFieldIr {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
    pub bit_width: Option<u32>,
    pub access: Option<String>,
    pub is_dynamic: Option<bool>,
    pub read_effect: Option<String>,
    pub read_effect_scope: Option<String>,
    pub read_effect_provenance: Option<JsonValue>,
}

#[derive(Debug, Serialize)]
pub struct ConformanceIrDump {
    pub declarations: ConformanceDeclarations,
    pub template_definitions: BTreeMap<String, Vec<TemplateDefEntry>>,
    pub fields: Vec<ConformanceFieldIr>,
    pub load_errors: Vec<JsonValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields_error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ConformanceDeclarations {
    pub declared: BTreeMap<String, DeclaredEntry>,
    pub errors: Vec<JsonValue>,
    pub classification: BTreeMap<String, String>,
}

#[derive(Debug, Serialize)]
pub struct DeclaredEntry {
    pub file: String,
    pub pages: Vec<String>,
    pub name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TemplateDefEntry {
    pub source: String,
    pub body: JsonValue,
}

#[derive(Debug, Serialize)]
pub struct ConformanceFieldIr {
    pub name: String,
    pub page_id: String,
    pub page_address: String,
    pub page_select: Option<String>,
    pub origin: String,
    pub byte_lo: i64,
    pub byte_hi: i64,
    pub bit_lo: Option<i64>,
    pub bit_hi: Option<i64>,
    pub access: Option<JsonValue>,
    pub is_dynamic: Option<JsonValue>,
    pub write_trigger: Option<JsonValue>,
    pub marking_source: String,
    pub template: Option<String>,
    pub retired: Vec<String>,
    pub since: Option<JsonValue>,
    pub until: Option<JsonValue>,
    pub present_when: Option<JsonValue>,
    pub decl: String,
    pub uid: String,
    pub overrides: Vec<String>,
    pub changes: Vec<JsonValue>,
    pub read_effect: Option<JsonValue>,
    pub read_effect_scope: Option<JsonValue>,
    pub read_effect_provenance: Option<JsonValue>,
}

/// Render canonical IR JSON for all families under `schemas_root` (or the
/// comma-separated `family_filter`).
pub fn dump_ir_json(
    schemas_root: &Path,
    format: &str,
    family_filter: Option<&str>,
) -> Result<String> {
    ensure!(
        format == "json",
        "unsupported dump-ir --format {format:?}; expected \"json\""
    );
    ensure!(
        schemas_root.is_dir(),
        "schema root is not a directory: {}",
        schemas_root.display()
    );
    let dump = build_ir_dump(schemas_root, family_filter)?;
    serde_json::to_string_pretty(&dump).context("failed to serialize IR dump as JSON")
}

/// Build the structured [`IrDump`] in memory.
pub fn build_ir_dump(schemas_root: &Path, family_filter: Option<&str>) -> Result<IrDump> {
    let schemas_canon = canonical_path(schemas_root);
    let target_families = resolve_target_families(&schemas_canon, family_filter)?;

    let mut families = BTreeMap::new();
    for family in target_families {
        let fam_dump = build_family_ir_dump(&schemas_canon, &family)?;
        families.insert(family, fam_dump);
    }

    Ok(IrDump {
        format_version: 1,
        schemas_root: to_posix(&schemas_canon),
        families,
    })
}

fn resolve_target_families(schemas_root: &Path, filter: Option<&str>) -> Result<Vec<String>> {
    if let Some(raw) = filter {
        let mut out = Vec::new();
        for part in raw.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_string());
            }
        }
        ensure!(
            !out.is_empty(),
            "--family resolved to an empty list; refusing to dump nothing"
        );
        return Ok(out);
    }

    let mut discovered = Vec::new();
    for entry in std::fs::read_dir(schemas_root).with_context(|| {
        format!(
            "failed to read schemas directory {}",
            schemas_root.display()
        )
    })? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() && path.join("_index.yaml").is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                discovered.push(name.to_string());
            }
        }
    }
    discovered.sort();
    Ok(discovered)
}

fn canonical_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| normalize_path(path))
}

fn to_posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn decl_path(path: &Path, schemas_canon: &Path) -> String {
    let canon = canonical_path(path);
    match canon.strip_prefix(schemas_canon) {
        Ok(rel) => to_posix(rel),
        Err(_) => to_posix(&canon),
    }
}

fn load_yaml_value(path: &Path) -> Result<serde_norway::Value> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read YAML file {}", path.display()))?;
    serde_norway::from_str(&text)
        .with_context(|| format!("Failed to parse YAML file {}", path.display()))
}

fn map_get<'a>(val: &'a serde_norway::Value, key: &str) -> Option<&'a serde_norway::Value> {
    val.as_mapping()?
        .get(serde_norway::Value::String(key.to_string()))
}

fn map_contains(val: &serde_norway::Value, key: &str) -> bool {
    val.as_mapping()
        .is_some_and(|m| m.contains_key(serde_norway::Value::String(key.to_string())))
}

fn yaml_to_string_scalar(val: &serde_norway::Value) -> String {
    match val {
        serde_norway::Value::String(s) => s.clone(),
        serde_norway::Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        serde_norway::Value::Number(n) => n.to_string(),
        serde_norway::Value::Null => "None".to_string(),
        other => format!("{other:?}"),
    }
}

fn find_closure_files(
    family: &str,
    schemas_canon: &Path,
) -> Result<(Vec<PathBuf>, BTreeMap<PathBuf, serde_norway::Value>)> {
    let index_file = schemas_canon.join(family).join("_index.yaml");
    ensure!(
        index_file.is_file(),
        "Missing _index.yaml for family '{family}' at {}",
        index_file.display()
    );

    let mut closure: BTreeMap<PathBuf, serde_norway::Value> = BTreeMap::new();
    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    queue.push_back(canonical_path(&index_file));

    while let Some(current) = queue.pop_front() {
        if closure.contains_key(&current) {
            continue;
        }
        ensure!(
            current.is_file(),
            "Referenced schema file does not exist: {}",
            current.display()
        );
        let data = load_yaml_value(&current)?;
        if let Some(map) = data.as_mapping() {
            let parent = current.parent().unwrap_or(schemas_canon);
            for &key in REFERENCE_KEYS {
                if let Some(seq) = map
                    .get(serde_norway::Value::String(key.to_string()))
                    .and_then(|v| v.as_sequence())
                {
                    for item in seq {
                        if item.is_null() {
                            continue;
                        }
                        let rel = yaml_to_string_scalar(item);
                        let ref_path = canonical_path(&parent.join(rel));
                        if !closure.contains_key(&ref_path) {
                            queue.push_back(ref_path);
                        }
                    }
                }
            }
        }
        closure.insert(current, data);
    }

    let files: Vec<PathBuf> = closure.keys().cloned().collect();
    Ok((files, closure))
}

fn build_family_ir_dump(schemas_canon: &Path, family: &str) -> Result<FamilyIrDump> {
    let (files, data) = find_closure_files(family, schemas_canon)?;
    let index_path = canonical_path(&schemas_canon.join(family).join("_index.yaml"));
    let index_data = &data[&index_path];

    let declared_revision = map_get(index_data, "spec")
        .and_then(|s| map_get(s, "revision"))
        .and_then(|r| {
            if r.is_null() {
                None
            } else {
                let s = yaml_to_string_scalar(r);
                let trimmed = s.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            }
        });

    let revisions: Vec<String> = match Family::from_spec_id(family) {
        Some(fam) => fam.revs().iter().map(|r| r.as_str().to_string()).collect(),
        None => declared_revision.clone().into_iter().collect(),
    };

    let (pages, page_parse_errors) = build_canonical_pages(schemas_canon, family, &index_path);
    let conformance = build_conformance_dump(schemas_canon, family, &index_path, &files, &data)?;

    Ok(FamilyIrDump {
        family: family.to_string(),
        declared_revision,
        revisions,
        closure_files: files.iter().map(|p| to_posix(p)).collect(),
        pages,
        page_parse_errors,
        conformance,
    })
}

fn build_canonical_pages(
    schemas_canon: &Path,
    family: &str,
    index_path: &Path,
) -> (Option<Vec<CanonicalPageIr>>, Vec<String>) {
    let index = match load_index_file(index_path) {
        Ok(idx) => idx,
        Err(err) => return (None, vec![format!("{}: {err:#}", index_path.display())]),
    };

    let family_dir = index_path.parent().unwrap_or(schemas_canon);
    let mut index_cache = IndexCache::new();
    index_cache.insert(normalize_path(index_path), index.clone());

    let mut pages = Vec::new();
    let mut errors = Vec::new();
    let mut seen = BTreeSet::new();

    for inc in &index.includes {
        let page_path = canonical_path(&family_dir.join(inc));
        if !seen.insert(page_path.clone()) {
            continue;
        }
        let Some(kind) = crate::parser::index::probe_schema_kind(&page_path) else {
            continue;
        };
        if !crate::ir::schema_kinds::PAGE_SCHEMAS.contains(&kind.as_str()) {
            continue;
        }
        match load_page_schema_with_cache(
            &page_path,
            &|p| decl_path(p, schemas_canon),
            &mut index_cache,
        ) {
            Ok(schema) => pages.push(canonical_page_from_schema(
                schemas_canon,
                family,
                &page_path,
                &schema,
            )),
            Err(err) => errors.push(format!("{}: {err:#}", decl_path(&page_path, schemas_canon))),
        }
    }

    if errors.is_empty() {
        (Some(pages), errors)
    } else {
        (None, errors)
    }
}

fn canonical_page_from_schema(
    schemas_canon: &Path,
    family: &str,
    page_path: &Path,
    schema: &PageSchema,
) -> CanonicalPageIr {
    let spec_id = schema.spec.as_ref().map(|s| s.id.as_str()).or(Some(family));
    let family_revs = family_revs_for_spec(spec_id);

    let banking = schema.banking.as_ref().map(|b| {
        json!({
            "bank_select_field": b.bank_select_field,
            "per_bank_dimension": b.per_bank_dimension,
            "bank_count_field": b.bank_count_field,
            "dimension_size": b.dimension_size,
        })
    });

    let bank_limits = schema.bank_limits.as_ref().map(|bl| {
        let mut codes = JsonMap::new();
        for (k, v) in &bl.codes {
            let val = match v {
                BankCode::Banks(n) => json!(n),
                BankCode::Revision(span) => json!({
                    "banks": span.banks,
                    "since": span.since,
                    "until": span.until,
                }),
            };
            codes.insert(k.to_string(), val);
        }
        let extended = bl.extended.as_ref().map(|e| {
            json!({
                "code": e.code,
                "field": e.field,
                "since": e.since,
            })
        });
        json!({
            "field": bl.field,
            "codes": codes,
            "count": bl.count,
            "extended": extended,
        })
    });

    let spec = schema.spec.as_ref().map(|s| {
        json!({
            "id": s.id,
            "revision": s.revision,
            "source": s.source,
            "parity_deferred": s.parity_deferred,
        })
    });

    let fields = schema
        .fields
        .iter()
        .map(|f| canonical_field_from_ir(f, family_revs))
        .collect();

    CanonicalPageIr {
        id: schema.id.clone(),
        title: schema.title.clone(),
        schema: schema.schema.clone(),
        source_path: decl_path(page_path, schemas_canon),
        page_address: schema.page_address.clone(),
        page_select: schema.page_select.as_ref().map(|ps| ps.raw.clone()),
        size_bytes: schema.size_bytes,
        is_banked: schema.is_banked(),
        banking,
        bank_limits,
        present_when: schema.present_when.as_ref().map(present_when_to_json),
        spec,
        fields,
    }
}

fn present_when_to_json(pw: &PresentWhen) -> JsonValue {
    match pw {
        PresentWhen::Expr(expr) => JsonValue::String(expr.clone()),
        PresentWhen::MapEquals { field, equals, .. } => {
            let eq = match equals {
                ConditionLiteral::Bool(b) => json!(b),
                ConditionLiteral::U64(n) => json!(n),
                ConditionLiteral::Str(s) => json!(s),
                ConditionLiteral::Invalid(s) => json!(s),
            };
            json!({ "field": field, "equals": eq })
        }
        PresentWhen::All(items) => {
            JsonValue::Array(items.iter().map(present_when_to_json).collect())
        }
        PresentWhen::MapUnsupported { raw_debug, .. }
        | PresentWhen::Malformed { raw_debug, .. } => JsonValue::String(raw_debug.clone()),
    }
}

fn read_effect_scope_name(scope: ReadEffectScope) -> &'static str {
    match scope {
        ReadEffectScope::Field => "field",
        ReadEffectScope::Byte => "byte",
    }
}

fn change_source_name(src: ChangeSourceMetadata) -> &'static str {
    match src {
        ChangeSourceMetadata::Static => "static",
        ChangeSourceMetadata::Dynamic => "dynamic",
        ChangeSourceMetadata::Unknown => "unknown",
    }
}

fn canonical_field_from_ir(field: &PageField, family_revs: &[Rev]) -> CanonicalFieldIr {
    let reserved = field.reserved_instance_range().ok().flatten();
    let byte_width = field.byte_width().ok();
    let effective_bit_width = field.effective_bit_width();
    let mut occurrences = Vec::new();

    if let Some(inst) = &field.instances {
        for i in inst.start..=inst.end {
            let off = match (&field.offset_expr, field.offset) {
                (Some(expr), _) => compute(expr, &inst.index, i).ok(),
                (None, Some(o)) => Some(i64::from(o)),
                (None, None) => None,
            };
            let bit_lo = match (&field.bit_offset_expr, field.bit_offset) {
                (Some(expr), _) => compute(expr, &inst.index, i)
                    .ok()
                    .and_then(|v| u32::try_from(v).ok()),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            if let Some(byte_lo) = off {
                let (byte_hi, bit_hi) = if let Some(bl) = bit_lo {
                    (byte_lo, Some(bl + effective_bit_width.saturating_sub(1)))
                } else {
                    let span = i64::from(byte_width.unwrap_or(1));
                    (byte_lo + span - 1, None)
                };
                let is_res =
                    reserved.is_some_and(|r| i >= i64::from(r.start) && i <= i64::from(r.end));
                occurrences.push(ResolvedOccurrenceIr {
                    instance: Some(i),
                    byte_lo,
                    byte_hi,
                    bit_lo,
                    bit_hi,
                    reserved: is_res,
                });
            }
        }
    } else if let Some(off) = field.offset {
        let byte_lo = i64::from(off);
        let (byte_hi, bit_lo, bit_hi) = if let Some(bl) = field.bit_offset {
            (
                byte_lo,
                Some(bl),
                Some(bl + effective_bit_width.saturating_sub(1)),
            )
        } else {
            let span = i64::from(byte_width.unwrap_or(1));
            (byte_lo + span - 1, None, None)
        };
        occurrences.push(ResolvedOccurrenceIr {
            instance: None,
            byte_lo,
            byte_hi,
            bit_lo,
            bit_hi,
            reserved: false,
        });
    }

    let mut resolved_revisions = BTreeMap::new();
    if field.changed_in.is_some() || field.renamed_from.is_some() || field.aliased_to.is_some() {
        for rev in applicable_revs(field, family_revs) {
            let rf = resolve_field_for_rev(field, rev);
            resolved_revisions.insert(
                rev.as_str().to_string(),
                ResolvedRevFieldIr {
                    name: rf.name.clone(),
                    ty: rf.ty.wire_name().to_string(),
                    bit_width: rf.bit_width,
                    access: rf.access.map(|a| a.canonical_name().to_string()),
                    is_dynamic: rf.flags.as_ref().and_then(|fl| fl.is_dynamic),
                    read_effect: rf
                        .metadata
                        .read_effect
                        .map(|e| e.canonical_name().to_string()),
                    read_effect_scope: rf
                        .metadata
                        .read_effect_scope
                        .map(|s| read_effect_scope_name(s).to_string()),
                    read_effect_provenance: rf
                        .metadata
                        .read_effect_provenance
                        .as_ref()
                        .map(yaml_to_json),
                },
            );
        }
    }

    CanonicalFieldIr {
        name: field.name.clone(),
        ty: field.ty.wire_name().to_string(),
        offset: field.offset,
        offset_expr: field.offset_expr.clone(),
        bit_offset: field.bit_offset,
        bit_offset_expr: field.bit_offset_expr.clone(),
        bit_width: field.bit_width,
        size_bytes: field.size_bytes,
        effective_bit_width,
        byte_width,
        instances: field.instances.as_ref().map(|i| {
            json!({
                "index": i.index,
                "start": i.start,
                "end": i.end,
            })
        }),
        occurrences,
        access: field.access.map(|a| a.canonical_name().to_string()),
        is_dynamic: field.flags.as_ref().and_then(|fl| fl.is_dynamic),
        write_trigger: field
            .behavior
            .as_ref()
            .and_then(|b| b.get_extra("write_trigger"))
            .map(yaml_to_json),
        read_effect: field
            .metadata
            .read_effect
            .map(|e| e.canonical_name().to_string()),
        read_effect_scope: field
            .metadata
            .read_effect_scope
            .map(|s| read_effect_scope_name(s).to_string()),
        read_effect_provenance: field
            .metadata
            .read_effect_provenance
            .as_ref()
            .map(yaml_to_json),
        change_source: field
            .change_source()
            .map(|cs| change_source_name(cs).to_string()),
        since: field.since.map(|r| r.as_str().to_string()),
        until: field.until.map(|r| r.as_str().to_string()),
        present_when: field.present_when.as_ref().map(present_when_to_json),
        template: field.template.clone(),
        unit: field.unit.clone(),
        enum_ref: field.enum_ref.clone(),
        resolved_revisions,
    }
}

// ---------------------------------------------------------------------------
// Conformance accounting & expanded field resolution (single Rust loader)
// ---------------------------------------------------------------------------

fn is_truthy_yaml(val: &serde_norway::Value) -> bool {
    match val {
        serde_norway::Value::Null => false,
        serde_norway::Value::Bool(b) => *b,
        serde_norway::Value::Number(n) => n
            .as_i64()
            .map(|i| i != 0)
            .or_else(|| n.as_u64().map(|u| u != 0))
            .or_else(|| n.as_f64().map(|f| f != 0.0))
            .unwrap_or(false),
        serde_norway::Value::String(s) => !s.is_empty(),
        serde_norway::Value::Sequence(s) => !s.is_empty(),
        serde_norway::Value::Mapping(m) => !m.is_empty(),
        serde_norway::Value::Tagged(t) => is_truthy_yaml(&t.value),
    }
}

fn carries_fields(doc: &serde_norway::Value) -> bool {
    if doc.is_sequence() {
        return true;
    }
    if doc.is_mapping() {
        return map_get(doc, "fields").is_some_and(is_truthy_yaml)
            || map_get(doc, "field_includes").is_some_and(is_truthy_yaml);
    }
    false
}

fn build_conformance_dump(
    schemas_canon: &Path,
    family: &str,
    index_path: &Path,
    files: &[PathBuf],
    data: &BTreeMap<PathBuf, serde_norway::Value>,
) -> Result<ConformanceIrDump> {
    let declarations = build_declarations(schemas_canon, index_path, files, data);
    let template_definitions = build_template_definitions(schemas_canon, index_path, data)?;
    let (fields, load_errors, fields_error) =
        match build_conformance_fields(schemas_canon, family, index_path, data) {
            Ok((f, errs)) => (f, errs, None),
            Err(err) => (Vec::new(), Vec::new(), Some(format!("{err:#}"))),
        };

    Ok(ConformanceIrDump {
        declarations,
        template_definitions,
        fields,
        load_errors,
        fields_error,
    })
}

fn build_declarations(
    schemas_canon: &Path,
    index_path: &Path,
    files: &[PathBuf],
    data: &BTreeMap<PathBuf, serde_norway::Value>,
) -> ConformanceDeclarations {
    let index_data = &data[index_path];
    let index_parent = index_path.parent().unwrap_or(schemas_canon);

    let mut imported: BTreeSet<PathBuf> = BTreeSet::new();
    if let Some(seq) = map_get(index_data, "imports").and_then(|v| v.as_sequence()) {
        for item in seq {
            if !item.is_null() {
                imported.insert(canonical_path(
                    &index_parent.join(yaml_to_string_scalar(item)),
                ));
            }
        }
    }

    let mut included: BTreeSet<PathBuf> = BTreeSet::new();
    if let Some(seq) = map_get(index_data, "includes").and_then(|v| v.as_sequence()) {
        for item in seq {
            if !item.is_null() {
                included.insert(canonical_path(
                    &index_parent.join(yaml_to_string_scalar(item)),
                ));
            }
        }
    }

    let mut fragments: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for p in &included {
        if let Some(d) = data.get(p) {
            if map_get(d, "kind").and_then(|v| v.as_str()) == Some("page") {
                if let Some(fis) = map_get(d, "field_includes").and_then(|v| v.as_sequence()) {
                    let p_dir = p.parent().unwrap_or(index_parent);
                    for r in fis {
                        if !r.is_null() {
                            let fp = canonical_path(&p_dir.join(yaml_to_string_scalar(r)));
                            fragments.entry(fp).or_default().push(p.clone());
                        }
                    }
                }
            }
        }
    }

    let mut declared: BTreeMap<String, DeclaredEntry> = BTreeMap::new();
    let mut errors: Vec<JsonValue> = Vec::new();
    let mut classification: BTreeMap<String, String> = BTreeMap::new();

    let declare = |path: &Path,
                   payload: Option<&serde_norway::Value>,
                   pages: &[PathBuf],
                   declared: &mut BTreeMap<String, DeclaredEntry>| {
        let rel = decl_path(path, schemas_canon);
        let page_rels: Vec<String> = pages
            .iter()
            .map(|pg| decl_path(pg, schemas_canon))
            .collect();
        match payload {
            Some(serde_norway::Value::Sequence(seq)) => {
                for (idx, raw) in seq.iter().enumerate() {
                    let name = map_get(raw, "name")
                        .filter(|v| !v.is_null())
                        .map(yaml_to_string_scalar);
                    declared.insert(
                        format!("{rel}#{idx}"),
                        DeclaredEntry {
                            file: rel.clone(),
                            pages: page_rels.clone(),
                            name,
                        },
                    );
                }
            }
            Some(val) if is_truthy_yaml(val) => {
                declared.insert(
                    format!("{rel}#*"),
                    DeclaredEntry {
                        file: rel,
                        pages: page_rels,
                        name: None,
                    },
                );
            }
            _ => {}
        }
    };

    for p in files {
        let d = &data[p];
        let rel = decl_path(p, schemas_canon);
        let kind = map_get(d, "kind").and_then(|v| v.as_str());

        if let Some(frag_pages) = fragments.get(p) {
            classification.insert(rel, "field_includes_fragment".to_string());
            let payload = if d.is_sequence() {
                Some(d)
            } else if d.is_mapping() {
                map_get(d, "fields")
            } else {
                Some(d)
            };
            declare(p, payload, frag_pages, &mut declared);
        } else if d.is_mapping() && kind.is_some_and(|k| NON_MEMORY_MAP_KINDS.contains(&k)) {
            classification.insert(rel, "non_memory_map".to_string());
        } else if included.contains(p) {
            if d.is_mapping() && kind == Some("page") {
                classification.insert(rel, "page_include".to_string());
                declare(
                    p,
                    map_get(d, "fields"),
                    std::slice::from_ref(p),
                    &mut declared,
                );
            } else {
                classification.insert(rel, "non_page_include".to_string());
                let payload = if d.is_sequence() {
                    Some(d)
                } else if d.is_mapping() {
                    map_get(d, "fields")
                        .filter(|v| is_truthy_yaml(v))
                        .or_else(|| map_get(d, "field_includes"))
                } else {
                    None
                };
                declare(p, payload, std::slice::from_ref(p), &mut declared);
            }
        } else if p == index_path || imported.contains(p) {
            classification.insert(rel.clone(), "index_or_import".to_string());
            if carries_fields(d) {
                errors.push(json!({
                    "kind": KIND_UNACCOUNTED_INPUT,
                    "decl_file": rel,
                    "message": format!(
                        "index or imported file '{rel}' declares fields (a top-level list, fields or field_includes) outside any page included by the family index; load_family_fields never loads them, so they are never compared"
                    ),
                }));
            }
        } else if carries_fields(d) {
            classification.insert(rel.clone(), "unsupported_nested_reference".to_string());
            errors.push(json!({
                "kind": KIND_UNACCOUNTED_INPUT,
                "decl_file": rel,
                "message": format!(
                    "closure file '{rel}' declares fields but is reached only through a nested reference (not a page included by the family index nor a field_includes fragment of one); this schema form is unsupported and its fields would be hashed but never compared"
                ),
            }));
        } else {
            classification.insert(rel, "no_field_payload".to_string());
        }
    }

    ConformanceDeclarations {
        declared,
        errors,
        classification,
    }
}

fn build_template_definitions(
    schemas_canon: &Path,
    index_path: &Path,
    data: &BTreeMap<PathBuf, serde_norway::Value>,
) -> Result<BTreeMap<String, Vec<TemplateDefEntry>>> {
    let mut out: BTreeMap<String, Vec<TemplateDefEntry>> = BTreeMap::new();
    let index_data = &data[index_path];
    if !index_data.is_mapping() {
        return Ok(out);
    }
    let index_parent = index_path.parent().unwrap_or(schemas_canon);
    let mut sources: Vec<(PathBuf, &serde_norway::Value)> = Vec::new();
    if let Some(imports) = map_get(index_data, "imports").and_then(|v| v.as_sequence()) {
        for imp in imports {
            if !imp.is_null() {
                let imp_path = canonical_path(&index_parent.join(yaml_to_string_scalar(imp)));
                if let Some(imp_data) = data.get(&imp_path) {
                    sources.push((imp_path, imp_data));
                }
            }
        }
    }
    sources.push((index_path.to_path_buf(), index_data));

    for (path, doc) in sources {
        let Some(tmpls) = map_get(doc, "templates").and_then(|v| v.as_mapping()) else {
            continue;
        };
        let src = decl_path(&path, schemas_canon);
        for (k, body) in tmpls {
            let name = yaml_to_string_scalar(k);
            out.entry(name).or_default().push(TemplateDefEntry {
                source: src.clone(),
                body: yaml_to_json(body),
            });
        }
    }
    Ok(out)
}

fn load_family_templates_raw(
    index_path: &Path,
    data: &BTreeMap<PathBuf, serde_norway::Value>,
) -> Result<BTreeMap<String, serde_norway::Value>> {
    let index_data = &data[index_path];
    ensure!(
        index_data.is_mapping(),
        "Family index is not a mapping: {}",
        index_path.display()
    );
    let index_parent = index_path.parent().unwrap_or_else(|| Path::new("."));
    let mut templates = BTreeMap::new();

    if let Some(imports) = map_get(index_data, "imports").and_then(|v| v.as_sequence()) {
        for imp in imports {
            if imp.is_null() {
                continue;
            }
            let imp_path = canonical_path(&index_parent.join(yaml_to_string_scalar(imp)));
            ensure!(
                imp_path.is_file(),
                "Imported index does not exist: {}",
                imp_path.display()
            );
            let imp_data = data.get(&imp_path).with_context(|| {
                format!("Imported index not in closure: {}", imp_path.display())
            })?;
            ensure!(
                imp_data.is_mapping(),
                "Imported index is not a mapping: {}",
                imp_path.display()
            );
            if let Some(tmpls) = map_get(imp_data, "templates").and_then(|v| v.as_mapping()) {
                for (k, v) in tmpls {
                    templates.insert(yaml_to_string_scalar(k), v.clone());
                }
            }
        }
    }
    if let Some(tmpls) = map_get(index_data, "templates").and_then(|v| v.as_mapping()) {
        for (k, v) in tmpls {
            templates.insert(yaml_to_string_scalar(k), v.clone());
        }
    }
    Ok(templates)
}

struct ResolvedMarking {
    access: Option<JsonValue>,
    is_dynamic: Option<JsonValue>,
    write_trigger: Option<JsonValue>,
    marking_source: String,
    template: Option<String>,
    retired: Vec<String>,
}

fn yaml_int_strict(val: &serde_norway::Value) -> Option<i64> {
    if val.is_bool() {
        return None;
    }
    val.as_i64()
        .or_else(|| val.as_u64().and_then(|u| i64::try_from(u).ok()))
}

fn yaml_int_coerced(val: &serde_norway::Value) -> Option<i64> {
    if let Some(i) = yaml_int_strict(val) {
        return Some(i);
    }
    if let Some(b) = val.as_bool() {
        return Some(i64::from(b));
    }
    if let Some(s) = val.as_str() {
        return s.trim().parse::<i64>().ok();
    }
    None
}

fn opt_json(val: Option<&serde_norway::Value>) -> Option<JsonValue> {
    val.filter(|v| !v.is_null()).map(yaml_to_json)
}

fn resolve_conformance_marking(
    raw: &serde_norway::Value,
    templates: &BTreeMap<String, serde_norway::Value>,
    origin: &str,
) -> Result<ResolvedMarking> {
    let field_name = map_get(raw, "name")
        .filter(|v| !v.is_null())
        .map(yaml_to_string_scalar);
    for key in ["flags", "behavior"] {
        if let Some(v) = map_get(raw, key) {
            if !v.is_null() && !v.is_mapping() {
                bail!(
                    "Field {:?} {key} is not a mapping ({origin}); its volatility marking cannot be read",
                    field_name
                );
            }
        }
    }

    let mut retired: Vec<String> = Vec::new();
    let mut access = opt_json(map_get(raw, "access"));
    let mut is_dynamic = map_get(raw, "flags").and_then(|f| opt_json(map_get(f, "is_dynamic")));
    let behavior = map_get(raw, "behavior").filter(|v| v.is_mapping());
    let mut write_trigger = behavior.and_then(|b| opt_json(map_get(b, "write_trigger")));
    let mut marking_source = if access.is_some() || is_dynamic.is_some() {
        "field".to_string()
    } else {
        "none".to_string()
    };

    let template_name = map_get(raw, "template")
        .filter(|v| !v.is_null())
        .map(yaml_to_string_scalar);

    if let Some(tname) = &template_name {
        let Some(tmpl) = templates.get(tname) else {
            bail!(
                "Field {:?} references unknown template {tname:?} ({origin})",
                field_name
            );
        };
        let tmpl_is_valid = (tmpl.is_null() || tmpl.is_mapping())
            && map_get(tmpl, "behavior").is_none_or(|v| v.is_null() || v.is_mapping())
            && map_get(tmpl, "flags").is_none_or(|v| v.is_null() || v.is_mapping());
        if !tmpl_is_valid {
            bail!("Template {tname:?} (or its flags/behavior) is not a mapping ({origin})");
        }
        if map_get(tmpl, "behavior").is_some_and(|b| map_contains(b, "reserved_instances")) {
            bail!("behavior.reserved_instances belongs on an instanced field, not a template");
        }
        if access.is_none() && map_contains(tmpl, "access") {
            access = opt_json(map_get(tmpl, "access"));
        }
        if is_dynamic.is_none() {
            is_dynamic = map_get(tmpl, "flags").and_then(|f| opt_json(map_get(f, "is_dynamic")));
        }
        if !behavior.is_some_and(|b| map_contains(b, "write_trigger")) {
            write_trigger =
                map_get(tmpl, "behavior").and_then(|b| opt_json(map_get(b, "write_trigger")));
        }
        let tmpl_has_access = map_contains(tmpl, "access");
        let tmpl_has_dyn = map_get(tmpl, "flags")
            .and_then(|f| map_get(f, "is_dynamic"))
            .is_some_and(|v| !v.is_null());
        if marking_source == "none" && (tmpl_has_access || tmpl_has_dyn) {
            marking_source = format!("template:{tname}");
        }
    }

    let mut apply_latching = |latching: Option<&serde_norway::Value>, prefix: &str| {
        let Some(val) = latching.filter(|v| !v.is_null()) else {
            return;
        };
        let label = yaml_to_string_scalar(val);
        retired.push(format!("{prefix}={label}"));
        let acc_str = access.as_ref().and_then(|v| v.as_str());
        if matches!(
            label.as_str(),
            "clear_on_read" | "clear_on_read_when_condition_clears"
        ) {
            if access.is_none() || acc_str == Some("ro") {
                access = Some(JsonValue::String("ro_cor".to_string()));
            }
        } else if label == "implementation_defined" && (access.is_none() || acc_str == Some("ro")) {
            access = Some(JsonValue::String("unknown".to_string()));
        }
    };

    apply_latching(
        behavior.and_then(|b| map_get(b, "latching")),
        "behavior.latching",
    );
    if let Some(tname) = &template_name {
        if let Some(tmpl) = templates.get(tname) {
            let tmpl_beh = map_get(tmpl, "behavior").filter(|v| v.is_mapping());
            apply_latching(
                tmpl_beh.and_then(|b| map_get(b, "latching")),
                "template.behavior.latching",
            );
        }
    }

    if let Some(acc) = access.as_ref().and_then(|v| v.as_str()).map(str::to_string) {
        if matches!(acc.as_str(), "cor" | "rw_with_state_guard") {
            retired.push(format!("access={acc}"));
            if acc == "cor" {
                access = Some(JsonValue::String("ro_cor".to_string()));
            } else if acc == "rw_with_state_guard" {
                access = Some(JsonValue::String("rw".to_string()));
            }
        }
    }

    Ok(ResolvedMarking {
        access,
        is_dynamic,
        write_trigger,
        marking_source,
        template: template_name,
        retired,
    })
}

fn check_reserved_instance_range(
    raw: &serde_norway::Value,
    access: Option<&JsonValue>,
) -> Result<Option<(i64, i64)>> {
    let Some(behavior) = map_get(raw, "behavior").filter(|v| v.is_mapping()) else {
        return Ok(None);
    };
    if !map_contains(behavior, "reserved_instances") {
        return Ok(None);
    }
    let hole = map_get(behavior, "reserved_instances").unwrap();
    let dim = map_get(raw, "instances");
    let valid = (|| -> Option<(i64, i64)> {
        let hole_map = hole.as_mapping()?;
        if hole_map.len() != 2 {
            return None;
        }
        let hs = yaml_int_strict(hole_map.get(serde_norway::Value::String("start".into()))?)?;
        let he = yaml_int_strict(hole_map.get(serde_norway::Value::String("end".into()))?)?;
        let dim_map = dim?.as_mapping()?;
        let ds = yaml_int_strict(dim_map.get(serde_norway::Value::String("start".into()))?)?;
        let de = yaml_int_strict(dim_map.get(serde_norway::Value::String("end".into()))?)?;
        if !(0 <= ds && ds < hs && hs <= he && he < de && de <= 65535) {
            return None;
        }
        if map_get(raw, "type").and_then(|v| v.as_str()) != Some("bool") {
            return None;
        }
        if map_get(raw, "bit_width").and_then(yaml_int_strict) != Some(1) {
            return None;
        }
        if let Some(sb) = map_get(raw, "size_bytes").filter(|v| !v.is_null()) {
            if yaml_int_strict(sb) != Some(1) {
                return None;
            }
        }
        if access.and_then(|v| v.as_str()) != Some("ro_cor") {
            return None;
        }
        if let Some(flags) = map_get(raw, "flags").filter(|v| v.is_mapping()) {
            if map_get(flags, "is_writable").is_some_and(is_truthy_yaml)
                || map_get(flags, "is_ever_writable").is_some_and(is_truthy_yaml)
            {
                return None;
            }
        }
        Some((hs, he))
    })();
    match valid {
        Some(range) => Ok(Some(range)),
        None => bail!(
            "behavior.reserved_instances requires one interior range of an instanced, one-bit boolean field with ro_cor access and no setter"
        ),
    }
}

fn conformance_field_extent(
    raw: &serde_norway::Value,
    off: i64,
    bit_lo_v: Option<i64>,
) -> Result<(i64, Option<i64>, Option<i64>)> {
    if let Some(bit_lo) = bit_lo_v {
        let Some(bw_val) = map_get(raw, "bit_width").filter(|v| !v.is_null()) else {
            bail!("bit field carries no bit_width; its bit span would default to one bit");
        };
        let bw = yaml_int_coerced(bw_val)
            .ok_or_else(|| anyhow::anyhow!("invalid bit_width {bw_val:?}"))?;
        let bit_hi = bit_lo + bw - 1;
        if !(0 <= bit_lo && bit_lo <= bit_hi && bit_hi <= 7) {
            bail!("bit span {bit_lo}-{bit_hi} does not fit inside one byte");
        }
        return Ok((off, Some(bit_lo), Some(bit_hi)));
    }
    let size_val = map_get(raw, "size_bytes").filter(|v| !v.is_null());
    let size = size_val.and_then(yaml_int_coerced);
    match size {
        Some(s) if s >= 1 => Ok((off + s - 1, None, None)),
        _ => bail!(
            "byte field carries no positive size_bytes ({size_val:?}); its extent would default to one byte"
        ),
    }
}

fn build_conformance_fields(
    schemas_canon: &Path,
    family: &str,
    index_path: &Path,
    data: &BTreeMap<PathBuf, serde_norway::Value>,
) -> Result<(Vec<ConformanceFieldIr>, Vec<JsonValue>)> {
    let templates = load_family_templates_raw(index_path, data)?;
    let family_dir = schemas_canon.join(family);
    let index_data = &data[index_path];

    let mut fields: Vec<ConformanceFieldIr> = Vec::new();
    let mut errors: Vec<JsonValue> = Vec::new();

    let includes = map_get(index_data, "includes")
        .and_then(|v| v.as_sequence())
        .cloned()
        .unwrap_or_default();

    for inc_val in includes {
        if inc_val.is_null() {
            continue;
        }
        let inc_str = yaml_to_string_scalar(&inc_val);
        let inc_path = canonical_path(&family_dir.join(&inc_str));
        ensure!(
            inc_path.is_file(),
            "Included page file does not exist: {}",
            inc_path.display()
        );
        let inc_decl = decl_path(&inc_path, schemas_canon);
        let page_data = data
            .get(&inc_path)
            .with_context(|| format!("Included page not in closure: {}", inc_path.display()))?;

        let is_page = page_data.is_mapping()
            && map_get(page_data, "kind").and_then(|v| v.as_str()) == Some("page");
        if !is_page {
            if carries_fields(page_data) {
                let kind_label = if page_data.is_mapping() {
                    map_get(page_data, "kind")
                        .and_then(|v| v.as_str())
                        .map(|s| format!("'{s}'"))
                        .unwrap_or_else(|| "None".to_string())
                } else {
                    "'list'".to_string()
                };
                errors.push(json!({
                    "kind": KIND_SKIPPED_FIELD,
                    "include": inc_str,
                    "decl_file": inc_decl,
                    "page": JsonValue::Null,
                    "message": format!(
                        "Included file '{inc_str}' carries fields but is not kind: page (kind: {kind_label}); its fields would be silently dropped"
                    ),
                }));
            }
            continue;
        }

        let page_id = map_get(page_data, "id")
            .filter(|v| is_truthy_yaml(v))
            .map(yaml_to_string_scalar)
            .unwrap_or_else(|| {
                inc_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_string()
            });

        let Some(page_addr_val) = map_get(page_data, "page_address").filter(|v| is_truthy_yaml(v))
        else {
            errors.push(json!({
                "kind": KIND_UNRESOLVED_INPUT,
                "include": inc_str,
                "decl_file": inc_decl,
                "page": page_id,
                "message": format!("Page file '{inc_str}' declares no page_address; its fields cannot be placed"),
            }));
            continue;
        };
        let page_address = yaml_to_string_scalar(page_addr_val);
        let page_select = map_get(page_data, "page_select")
            .filter(|v| !v.is_null())
            .map(|v| yaml_to_string_scalar(v).to_ascii_lowercase());

        let raw_fields_val = map_get(page_data, "fields").filter(|v| !v.is_null());
        let mut page_fields: Vec<(&serde_norway::Value, String, usize)> = Vec::new();
        if let Some(rf) = raw_fields_val {
            let Some(seq) = rf.as_sequence() else {
                errors.push(json!({
                    "kind": KIND_SKIPPED_FIELD,
                    "include": inc_str,
                    "decl_file": inc_decl,
                    "page": page_id,
                    "message": format!("Page file '{inc_str}' fields is not a list; its fields would be silently dropped"),
                }));
                continue;
            };
            for (i, raw) in seq.iter().enumerate() {
                page_fields.push((raw, inc_decl.clone(), i));
            }
        }

        if let Some(fis) = map_get(page_data, "field_includes").and_then(|v| v.as_sequence()) {
            let inc_dir = inc_path.parent().unwrap_or(&family_dir);
            for fi_val in fis {
                if fi_val.is_null() {
                    continue;
                }
                let fi_str = yaml_to_string_scalar(fi_val);
                let fi_path = canonical_path(&inc_dir.join(&fi_str));
                ensure!(
                    fi_path.is_file(),
                    "field_includes file does not exist: {}",
                    fi_path.display()
                );
                let fi_decl = decl_path(&fi_path, schemas_canon);
                let fi_data = data.get(&fi_path).with_context(|| {
                    format!("field_includes file not in closure: {}", fi_path.display())
                })?;
                if let Some(seq) = map_get(fi_data, "fields").and_then(|v| v.as_sequence()) {
                    for (i, raw) in seq.iter().enumerate() {
                        page_fields.push((raw, fi_decl.clone(), i));
                    }
                } else if let Some(seq) = fi_data.as_sequence() {
                    for (i, raw) in seq.iter().enumerate() {
                        page_fields.push((raw, fi_decl.clone(), i));
                    }
                } else {
                    errors.push(json!({
                        "kind": KIND_SKIPPED_FIELD,
                        "include": fi_str,
                        "decl_file": fi_decl,
                        "page": page_id,
                        "message": format!(
                            "field_includes file '{fi_str}' is neither a mapping with a fields list nor a list; its fields would be silently dropped"
                        ),
                    }));
                }
            }
        }

        let origin = inc_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();

        for (raw, decl_file, decl_idx) in page_fields {
            let decl = format!("{decl_file}#{decl_idx}");
            let occ = if decl_file == inc_decl {
                decl.clone()
            } else {
                format!("{inc_decl}>{decl}")
            };
            if !raw.is_mapping() {
                errors.push(json!({
                    "kind": KIND_SKIPPED_FIELD,
                    "field": "<non-mapping entry>",
                    "decl": decl,
                    "page": page_id,
                    "message": format!(
                        "fields list in '{decl_file}' contains a non-mapping entry ({raw:?}); it would be silently dropped"
                    ),
                }));
                continue;
            }
            let name = map_get(raw, "name")
                .filter(|v| is_truthy_yaml(v))
                .map(yaml_to_string_scalar)
                .unwrap_or_else(|| "<unnamed>".to_string());

            let marking = match resolve_conformance_marking(raw, &templates, &origin) {
                Ok(m) => m,
                Err(err) => {
                    errors.push(json!({
                        "kind": KIND_UNRESOLVED_INPUT,
                        "field": name,
                        "decl": decl,
                        "page": page_id,
                        "message": err.to_string(),
                    }));
                    continue;
                }
            };
            let reserved = match check_reserved_instance_range(raw, marking.access.as_ref()) {
                Ok(r) => r,
                Err(err) => {
                    errors.push(json!({
                        "kind": KIND_UNRESOLVED_INPUT,
                        "field": name,
                        "decl": decl,
                        "page": page_id,
                        "message": err.to_string(),
                    }));
                    continue;
                }
            };

            let tmpl_val = marking
                .template
                .as_deref()
                .and_then(|t| templates.get(t))
                .filter(|v| v.is_mapping());
            let inherit_effect_key = |key: &str| -> Option<JsonValue> {
                if map_contains(raw, key) {
                    opt_json(map_get(raw, key))
                } else {
                    tmpl_val.and_then(|t| opt_json(map_get(t, key)))
                }
            };

            let overrides: Vec<String> = if map_get(raw, "changed_in").is_some_and(is_truthy_yaml) {
                vec!["changed_in".to_string()]
            } else {
                Vec::new()
            };
            let changes: Vec<JsonValue> = map_get(raw, "changed_in")
                .and_then(|v| v.as_sequence())
                .map(|seq| seq.iter().map(yaml_to_json).collect())
                .unwrap_or_default();

            let since = opt_json(map_get(raw, "since"));
            let until = opt_json(map_get(raw, "until"));
            let present_when = opt_json(map_get(raw, "present_when"));
            let read_effect = inherit_effect_key("read_effect");
            let read_effect_scope = inherit_effect_key("read_effect_scope");
            let read_effect_provenance = inherit_effect_key("read_effect_provenance");

            let offset_expr = map_get(raw, "offset_expr")
                .filter(|v| !v.is_null())
                .map(yaml_to_string_scalar);
            let bit_expr = map_get(raw, "bit_offset_expr")
                .filter(|v| !v.is_null())
                .map(yaml_to_string_scalar);
            let instances = map_get(raw, "instances").filter(|v| !v.is_null());

            if instances.is_some() && offset_expr.is_none() && bit_expr.is_none() {
                errors.push(json!({
                    "kind": KIND_SKIPPED_FIELD,
                    "field": name,
                    "decl": decl,
                    "page": page_id,
                    "message": format!(
                        "Field '{name}' carries instances without offset_expr/bit_offset_expr; the instance range would collapse to a single occurrence"
                    ),
                }));
                continue;
            }

            if offset_expr.is_some() || bit_expr.is_some() {
                let Some(inst) = instances.filter(|v| v.is_mapping() && map_contains(v, "index"))
                else {
                    errors.push(json!({
                        "kind": KIND_SKIPPED_FIELD,
                        "field": name,
                        "decl": decl,
                        "page": page_id,
                        "message": format!(
                            "Field '{name}' uses offset expressions without instances; cannot be located in the memory map"
                        ),
                    }));
                    continue;
                };
                let idx_name = yaml_to_string_scalar(map_get(inst, "index").unwrap());
                let Some(start_val) = map_get(inst, "start").filter(|v| !v.is_null()) else {
                    errors.push(json!({
                        "kind": KIND_SKIPPED_FIELD,
                        "field": name,
                        "decl": decl,
                        "page": page_id,
                        "message": format!(
                            "Field '{name}' instances carry no explicit start; the first occurrence would silently default"
                        ),
                    }));
                    continue;
                };
                let Some(start) = yaml_int_coerced(start_val) else {
                    errors.push(json!({
                        "kind": KIND_SKIPPED_FIELD,
                        "field": name,
                        "decl": decl,
                        "page": page_id,
                        "message": format!("Field '{name}' instances start is not an integer"),
                    }));
                    continue;
                };
                let end_opt = map_get(inst, "end").filter(|v| !v.is_null());
                let count_opt = map_get(inst, "count").filter(|v| !v.is_null());
                if let (Some(ev), Some(cv)) = (end_opt, count_opt) {
                    let (Some(e), Some(c)) = (yaml_int_coerced(ev), yaml_int_coerced(cv)) else {
                        errors.push(json!({
                            "kind": KIND_SKIPPED_FIELD,
                            "field": name,
                            "decl": decl,
                            "page": page_id,
                            "message": format!("Field '{name}' instances end/count are not integers"),
                        }));
                        continue;
                    };
                    if e != start + c - 1 {
                        errors.push(json!({
                            "kind": KIND_SKIPPED_FIELD,
                            "field": name,
                            "decl": decl,
                            "page": page_id,
                            "message": format!(
                                "Field '{name}' instances carry disagreeing end ({e}) and count ({c}); the instance range is ambiguous"
                            ),
                        }));
                        continue;
                    }
                }
                let end = if let Some(ev) = end_opt {
                    match yaml_int_coerced(ev) {
                        Some(e) => e,
                        None => {
                            errors.push(json!({
                                "kind": KIND_SKIPPED_FIELD,
                                "field": name,
                                "decl": decl,
                                "page": page_id,
                                "message": format!("Field '{name}' instances end is not an integer"),
                            }));
                            continue;
                        }
                    }
                } else if let Some(cv) = count_opt {
                    match yaml_int_coerced(cv) {
                        Some(c) => start + c - 1,
                        None => {
                            errors.push(json!({
                                "kind": KIND_SKIPPED_FIELD,
                                "field": name,
                                "decl": decl,
                                "page": page_id,
                                "message": format!("Field '{name}' instances count is not an integer"),
                            }));
                            continue;
                        }
                    }
                } else {
                    errors.push(json!({
                        "kind": KIND_SKIPPED_FIELD,
                        "field": name,
                        "decl": decl,
                        "page": page_id,
                        "message": format!(
                            "Field '{name}' instances carry neither end nor count; the range would silently default to one occurrence"
                        ),
                    }));
                    continue;
                };

                if end < start {
                    errors.push(json!({
                        "kind": KIND_SKIPPED_FIELD,
                        "field": name,
                        "decl": decl,
                        "page": page_id,
                        "message": format!(
                            "Field '{name}' instances range end {end} < start {start}; the field would silently expand to zero occurrences"
                        ),
                    }));
                    continue;
                }

                for i in start..=end {
                    let located = (|| -> Result<(i64, i64, Option<i64>, Option<i64>)> {
                        let off = if let Some(expr) = &offset_expr {
                            compute(expr, &idx_name, i).map_err(anyhow::Error::msg)?
                        } else {
                            map_get(raw, "offset")
                                .and_then(yaml_int_coerced)
                                .ok_or_else(|| anyhow::anyhow!("missing integer offset"))?
                        };
                        let bit_lo_v = if let Some(expr) = &bit_expr {
                            Some(compute(expr, &idx_name, i).map_err(anyhow::Error::msg)?)
                        } else if let Some(bv) = map_get(raw, "bit_offset").filter(|v| !v.is_null())
                        {
                            Some(
                                yaml_int_coerced(bv)
                                    .ok_or_else(|| anyhow::anyhow!("invalid bit_offset {bv:?}"))?,
                            )
                        } else {
                            None
                        };
                        let (byte_hi, bit_lo, bit_hi) =
                            conformance_field_extent(raw, off, bit_lo_v)?;
                        Ok((off, byte_hi, bit_lo, bit_hi))
                    })();

                    let (off, byte_hi, bit_lo, bit_hi) = match located {
                        Ok(v) => v,
                        Err(err) => {
                            errors.push(json!({
                                "kind": KIND_SKIPPED_FIELD,
                                "field": name,
                                "decl": decl,
                                "page": page_id,
                                "message": format!("Field '{name}' instance {i} could not be located: {err}"),
                            }));
                            continue;
                        }
                    };

                    let in_reserved = reserved.is_some_and(|(rs, re)| i >= rs && i <= re);
                    fields.push(ConformanceFieldIr {
                        name: name.clone(),
                        page_id: page_id.clone(),
                        page_address: page_address.clone(),
                        page_select: page_select.clone(),
                        origin: origin.clone(),
                        byte_lo: off,
                        byte_hi,
                        bit_lo,
                        bit_hi,
                        access: if in_reserved {
                            Some(JsonValue::String("unknown".to_string()))
                        } else {
                            marking.access.clone()
                        },
                        is_dynamic: if in_reserved {
                            None
                        } else {
                            marking.is_dynamic.clone()
                        },
                        write_trigger: if in_reserved {
                            None
                        } else {
                            marking.write_trigger.clone()
                        },
                        marking_source: if in_reserved {
                            "reserved_instance".to_string()
                        } else {
                            marking.marking_source.clone()
                        },
                        template: marking.template.clone(),
                        retired: marking.retired.clone(),
                        since: since.clone(),
                        until: until.clone(),
                        present_when: present_when.clone(),
                        decl: decl.clone(),
                        uid: format!("{occ}@{i}"),
                        overrides: overrides.clone(),
                        changes: changes.clone(),
                        read_effect: read_effect.clone(),
                        read_effect_scope: read_effect_scope.clone(),
                        read_effect_provenance: read_effect_provenance.clone(),
                    });
                }
            } else {
                let Some(off_val) = map_get(raw, "offset").filter(|v| !v.is_null()) else {
                    errors.push(json!({
                        "kind": KIND_SKIPPED_FIELD,
                        "field": name,
                        "decl": decl,
                        "page": page_id,
                        "message": format!("Field '{name}' has no offset; cannot be located"),
                    }));
                    continue;
                };
                let located = (|| -> Result<(i64, i64, Option<i64>, Option<i64>)> {
                    let off = yaml_int_coerced(off_val)
                        .ok_or_else(|| anyhow::anyhow!("invalid offset {off_val:?}"))?;
                    let bit_lo_v =
                        if let Some(bv) = map_get(raw, "bit_offset").filter(|v| !v.is_null()) {
                            Some(
                                yaml_int_coerced(bv)
                                    .ok_or_else(|| anyhow::anyhow!("invalid bit_offset {bv:?}"))?,
                            )
                        } else {
                            None
                        };
                    let (byte_hi, bit_lo, bit_hi) = conformance_field_extent(raw, off, bit_lo_v)?;
                    Ok((off, byte_hi, bit_lo, bit_hi))
                })();
                let (off, byte_hi, bit_lo, bit_hi) = match located {
                    Ok(v) => v,
                    Err(err) => {
                        errors.push(json!({
                            "kind": KIND_SKIPPED_FIELD,
                            "field": name,
                            "decl": decl,
                            "page": page_id,
                            "message": format!("Field '{name}' could not be located: {err}"),
                        }));
                        continue;
                    }
                };

                fields.push(ConformanceFieldIr {
                    name,
                    page_id: page_id.clone(),
                    page_address: page_address.clone(),
                    page_select: page_select.clone(),
                    origin: origin.clone(),
                    byte_lo: off,
                    byte_hi,
                    bit_lo,
                    bit_hi,
                    access: marking.access,
                    is_dynamic: marking.is_dynamic,
                    write_trigger: marking.write_trigger,
                    marking_source: marking.marking_source,
                    template: marking.template,
                    retired: marking.retired,
                    since,
                    until,
                    present_when,
                    decl,
                    uid: occ,
                    overrides,
                    changes,
                    read_effect,
                    read_effect_scope,
                    read_effect_provenance,
                });
            }
        }
    }

    Ok((fields, errors))
}
