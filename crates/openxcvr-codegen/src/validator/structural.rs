//! Structural, hygiene, import-cycle, and opt-in volatility checks for schema trees.
//!
//! Consolidates the checks formerly executed by `tools/maintainer_tools/schema_checks/checks.py`
//! directly inside the Rust validator so `openxcvr-codegen validate` is the single
//! fail-closed authority with zero PyYAML dependency.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use walkdir::WalkDir;

use crate::ir::field_meta::FieldEncoding;
use crate::ir::pages::{FieldType, PageSchema, ReadEffectMetadata};
use crate::ir::schema_kinds::normalize_path;
use crate::ir::version::{family_revs_for_spec, Rev};
use crate::parser::index::IndexFile;

/// Substrings that indicate unfinished draft content in any schema YAML file.
pub const DRAFT_MARKERS: &[&str] = &["REVIEW", "TODO", "TBD"];

/// Families accepted by `--volatility=<family>[,<family>...]`.
pub const VOLATILITY_FAMILIES: &[&str] = &[
    "cmis",
    "sff-8636",
    "sff-8472",
    "c-cmis-1.4",
    "c-cmis-1.5",
    "elsfp-1.0",
    "cmis-ff-1.0",
    "cmis-lt-1.0",
];

/// Families that may carry committed volatility-conformance receipts verified
/// by `tools/check-volatility-conformance.py --check`.
pub const CONFORMANCE_RECEIPT_FAMILIES: &[&str] = &["cmis", "sff-8636", "sff-8472"];

const INDEX_REF_KEYS: &[&str] = &[
    "imports",
    "includes",
    "cdb_commands",
    "state_machines",
    "tom_messages",
];
const FRAGMENT_REF_KEYS: &[&str] = &["field_includes", "entry_includes"];

/// Options controlling structural warnings and advisories during validation.
#[derive(Debug, Clone, Copy, Default)]
pub struct StructuralOptions {
    /// Promote structural warnings (not unit advisories) to failures.
    pub strict: bool,
    /// Report uncovered byte ranges and intra-byte holes.
    pub report_gaps: bool,
    /// Report numeric scalar fields lacking a `unit:` annotation.
    pub report_units: bool,
}

/// Collected outcomes of the structural validation pass.
#[derive(Debug, Default)]
pub struct StructuralReport {
    pub files_checked: usize,
    pub enum_count: usize,
    pub failures: Vec<String>,
    pub warnings: Vec<String>,
    pub advisories: Vec<String>,
}

/// Walk every `.yaml`/`.yml` file under `root`, verify UTF-8 readability, and
/// reject any remaining draft marker (`REVIEW`, `TODO`, `TBD`).
pub fn check_draft_markers(root: &Path, failures: &mut Vec<String>) -> usize {
    let mut files = 0usize;
    for path in iter_yaml_files(root) {
        files += 1;
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                for marker in DRAFT_MARKERS {
                    if text.contains(marker) {
                        failures.push(format!(
                            "{}: draft marker remains: {marker}",
                            path.display()
                        ));
                    }
                }
            }
            Err(err) => {
                failures.push(format!(
                    "{}: failed to read UTF-8 text: {err}",
                    path.display()
                ));
            }
        }
    }
    files
}

/// Return all `.yaml` / `.yml` files under `root` in deterministic sorted order.
pub fn iter_yaml_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in WalkDir::new(root).sort_by_file_name().into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|ext| ext == "yaml" || ext == "yml")
        {
            out.push(path.to_path_buf());
        }
    }
    out.sort();
    out
}

fn canonical_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| normalize_path(path))
}

/// Detect cycles across top-level `_index.yaml` references (`imports`, `includes`,
/// `cdb_commands`, `state_machines`, `tom_messages`) and non-index fragment
/// includes (`field_includes`, `entry_includes`) using canonical paths.
pub fn validate_import_cycles(root: &Path, failures: &mut Vec<String>) {
    let files = iter_yaml_files(root);
    let mut graph: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    let mut labels: BTreeMap<PathBuf, String> = BTreeMap::new();

    for path in &files {
        let canon = canonical_path(path);
        labels
            .entry(canon.clone())
            .or_insert_with(|| path.display().to_string());
        graph.entry(canon.clone()).or_default();

        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let Ok(doc) = serde_norway::from_str::<serde_norway::Value>(&text) else {
            continue;
        };
        let Some(map) = doc.as_mapping() else {
            continue;
        };

        let ref_keys = if path.file_name().is_some_and(|n| n == "_index.yaml") {
            INDEX_REF_KEYS
        } else {
            FRAGMENT_REF_KEYS
        };
        let parent = canon.parent().unwrap_or_else(|| Path::new("."));
        let edges = graph.entry(canon.clone()).or_default();
        for &key in ref_keys {
            let Some(raw_refs) = map.get(serde_norway::Value::String(key.to_string())) else {
                continue;
            };
            if raw_refs.is_null() {
                continue;
            }
            let Some(seq) = raw_refs.as_sequence() else {
                failures.push(format!("{}: {key} must be a list of paths", path.display()));
                continue;
            };
            for item in seq {
                if let Some(rel) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    edges.push(canonical_path(&parent.join(rel)));
                }
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Color {
        White,
        Grey,
        Black,
    }

    let mut color: BTreeMap<PathBuf, Color> =
        graph.keys().map(|n| (n.clone(), Color::White)).collect();

    fn visit(
        node: &PathBuf,
        stack: &mut Vec<PathBuf>,
        graph: &BTreeMap<PathBuf, Vec<PathBuf>>,
        labels: &BTreeMap<PathBuf, String>,
        color: &mut BTreeMap<PathBuf, Color>,
        failures: &mut Vec<String>,
    ) {
        color.insert(node.clone(), Color::Grey);
        if let Some(neighbors) = graph.get(node) {
            for nxt in neighbors {
                let Some(&c) = color.get(nxt) else {
                    continue;
                };
                match c {
                    Color::Grey => {
                        if let Some(pos) = stack.iter().position(|p| p == nxt) {
                            let mut cycle_nodes: Vec<String> = stack[pos..]
                                .iter()
                                .map(|n| {
                                    labels
                                        .get(n)
                                        .cloned()
                                        .unwrap_or_else(|| n.display().to_string())
                                })
                                .collect();
                            cycle_nodes.push(
                                labels
                                    .get(nxt)
                                    .cloned()
                                    .unwrap_or_else(|| nxt.display().to_string()),
                            );
                            failures.push(format!(
                                "import cycle in schema references: {}",
                                cycle_nodes.join(" -> ")
                            ));
                        }
                    }
                    Color::White => {
                        stack.push(nxt.clone());
                        visit(nxt, stack, graph, labels, color, failures);
                        stack.pop();
                    }
                    Color::Black => {}
                }
            }
        }
        color.insert(node.clone(), Color::Black);
    }

    let nodes: Vec<PathBuf> = graph.keys().cloned().collect();
    for node in &nodes {
        if color.get(node) == Some(&Color::White) {
            let mut stack = vec![node.clone()];
            visit(node, &mut stack, &graph, &labels, &mut color, failures);
        }
    }
}

/// True when `s` matches a dotted numeric revision string with optional
/// single lowercase letter suffix (e.g. `"3.0"`, `"12.5a"`, `"2.11"`).
fn is_revision_token(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let body = if bytes.last().is_some_and(u8::is_ascii_lowercase) {
        &s[..s.len() - 1]
    } else {
        s
    };
    let mut parts = body.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut count = 1usize;
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        count += 1;
    }
    count >= 2
}

/// Validate `read_effect_provenance` when it carries `kind: interpretation`
/// (or interpretation-specific keys `interpretation` / `applies_to`).
pub fn validate_interpretation_provenance(
    location: &str,
    value: &serde_norway::Value,
    failures: &mut Vec<String>,
) {
    let Some(map) = value.as_mapping() else {
        return;
    };
    let kind_val = map.get(serde_norway::Value::String("kind".into()));
    let has_interp = map.contains_key(serde_norway::Value::String("interpretation".into()));
    let has_applies = map.contains_key(serde_norway::Value::String("applies_to".into()));
    let is_interp_kind = kind_val.and_then(|v| v.as_str()) == Some("interpretation");
    if !(is_interp_kind || has_interp || has_applies) {
        return;
    }

    let ctx = format!("{location}: read_effect_provenance");
    if !is_interp_kind {
        failures.push(format!(
            "{ctx}: interpretation metadata requires kind: interpretation"
        ));
    }

    let applies_ok = map
        .get(serde_norway::Value::String("applies_to".into()))
        .and_then(|v| v.as_sequence())
        .is_some_and(|seq| {
            if seq.is_empty() {
                return false;
            }
            let mut seen = BTreeSet::new();
            seq.iter().all(|item| {
                item.as_str()
                    .is_some_and(|rev| is_revision_token(rev) && seen.insert(rev))
            })
        });
    if !applies_ok {
        failures.push(format!(
            "{ctx}: applies_to must be a nonempty list of distinct quoted revision strings"
        ));
    }

    for key in ["interpretation", "source", "basis"] {
        let ok = map
            .get(serde_norway::Value::String(key.into()))
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty());
        if !ok {
            failures.push(format!(
                "{ctx}: interpretation requires a nonempty {key} string"
            ));
        }
    }
}

fn has_nonempty_provenance(value: Option<&serde_norway::Value>) -> bool {
    value.is_some_and(|v| match v {
        serde_norway::Value::String(text) => !text.trim().is_empty(),
        serde_norway::Value::Mapping(map) => !map.is_empty(),
        serde_norway::Value::Sequence(items) => !items.is_empty(),
        _ => false,
    })
}

/// Validate `read_effect` / `read_effect_provenance` on `_index.yaml` templates
/// (including unused templates that never reach a page).
pub fn validate_template_read_effects(path: &Path, index: &IndexFile, failures: &mut Vec<String>) {
    let Some(templates) = &index.templates else {
        return;
    };
    for (name, tmpl) in templates {
        let loc = format!("{}: template {name:?}", path.display());
        let mut effect = tmpl.metadata.read_effect;
        let mut prov = tmpl.metadata.read_effect_provenance.as_ref();
        if let Some(val) = prov {
            validate_interpretation_provenance(&loc, val, failures);
        }
        if effect == Some(ReadEffectMetadata::None) && !has_nonempty_provenance(prov) {
            failures.push(format!(
                "{loc}: read_effect none requires nonempty read_effect_provenance"
            ));
        }
        if let Some(changes) = &tmpl.changed_in {
            let mut sorted: Vec<_> = changes.iter().collect();
            sorted.sort_by_key(|e| e.rev);
            for entry in sorted {
                if entry.metadata.read_effect.is_some() {
                    effect = entry.metadata.read_effect;
                } else if entry.metadata.read_effect_cleared {
                    effect = None;
                }
                if entry.metadata.read_effect_provenance.is_some() {
                    prov = entry.metadata.read_effect_provenance.as_ref();
                }
                let entry_loc = format!(
                    "{}: template {name:?} revision {}",
                    path.display(),
                    entry.rev.as_str()
                );
                if let Some(val) = entry.metadata.read_effect_provenance.as_ref() {
                    validate_interpretation_provenance(&entry_loc, val, failures);
                }
                if effect == Some(ReadEffectMetadata::None) && !has_nonempty_provenance(prov) {
                    failures.push(format!(
                        "{entry_loc}: read_effect none requires nonempty read_effect_provenance"
                    ));
                }
            }
        }
    }
}

/// Validate `encoding.kind == checksum` fields on one page schema:
/// well-formed `[start, end]` `covers_range` within page bounds, excluding the
/// checksum's own offset, with `algorithm: sum8`.
pub fn validate_page_checksums(path_label: &str, page: &PageSchema, failures: &mut Vec<String>) {
    let size = page.size_bytes;
    let addr = page.page_address.to_ascii_lowercase();
    let base: u64 =
        if matches!(addr.as_str(), "lower" | "a0h" | "a2h") || size.is_some_and(|s| s > 128) {
            0
        } else {
            128
        };
    let hi = size.map(|s| base + u64::from(s));

    for field in &page.fields {
        let Some(FieldEncoding::Structured(enc)) = &field.encoding else {
            continue;
        };
        if enc.kind.as_deref() != Some("checksum") {
            continue;
        }
        let name = &field.name;
        let Some(range) = enc.covers_range.as_ref().filter(|r| r.len() == 2) else {
            failures.push(format!(
                "{path_label}: checksum field '{name}' missing/invalid covers_range"
            ));
            continue;
        };
        let (start, end) = (range[0], range[1]);
        if start > end {
            failures.push(format!(
                "{path_label}: checksum '{name}' covers_range start > end"
            ));
        }
        if let Some(hi) = hi {
            if start < base || end >= hi {
                failures.push(format!(
                    "{path_label}: checksum '{name}' covers_range [{start},{end}] outside page [{base},{hi})"
                ));
            }
        }
        if let Some(off) = field.offset.map(u64::from) {
            if start <= off && off <= end {
                failures.push(format!(
                    "{path_label}: checksum '{name}' covers its own byte (offset {off} in [{start},{end}])"
                ));
            }
        }
        if enc.algorithm.as_deref() != Some("sum8") {
            failures.push(format!(
                "{path_label}: checksum '{name}' algorithm must be 'sum8'"
            ));
        }
    }
}

/// Validate declarative `bank_limits` on a page schema.
///
/// Unbanked pages may never declare `bank_limits`. Banked pages belonging to
/// catalog families (`cmis`, `sff-8636`, `sff-8472`, when `require_on_banked`
/// is true) must declare valid `bank_limits`.
pub fn validate_bank_limits(
    path: &Path,
    page: &PageSchema,
    require_on_banked: bool,
    failures: &mut Vec<String>,
) {
    let label = path.display();
    let Some(limits) = &page.bank_limits else {
        if page.banking.is_some() && require_on_banked {
            failures.push(format!("{label}: banked page requires bank_limits.field"));
        }
        return;
    };

    if page.banking.is_none() {
        failures.push(format!("{label}: bank_limits on unbanked page"));
        return;
    }

    if limits.field.trim().is_empty() {
        failures.push(format!("{label}: banked page requires bank_limits.field"));
        return;
    }

    let has_codes = !limits.codes.is_empty();
    if has_codes == limits.count {
        failures.push(format!(
            "{label}: bank_limits requires either codes or count: true"
        ));
    }

    let family_revs = family_revs_for_spec(page.spec.as_ref().map(|s| s.id.as_str()));
    for (code, entry) in &limits.codes {
        if let crate::ir::pages::BankCode::Revision(span) = entry {
            let parse_rev = |raw: &Option<String>| -> Result<Option<Rev>, ()> {
                match raw.as_deref() {
                    None => Ok(None),
                    Some(s) => match Rev::parse(s) {
                        Ok(rev) if family_revs.contains(&rev) => Ok(Some(rev)),
                        _ => Err(()),
                    },
                }
            };
            let ok = match (parse_rev(&span.since), parse_rev(&span.until)) {
                (Ok(since), Ok(until)) => since.zip(until).is_none_or(|(s, u)| s < u),
                _ => false,
            };
            if !ok {
                failures.push(format!(
                    "{label}: bank_limits.codes[{code}] must map raw codes to maximum banks or valid revision spans"
                ));
            }
        }
    }

    if let Some(ext) = &limits.extended {
        if ext.field.trim().is_empty()
            || Rev::parse(&ext.since).is_ok_and(|r| !family_revs.contains(&r))
            || Rev::parse(&ext.since).is_err()
        {
            failures.push(format!("{label}: malformed bank_limits.extended"));
        } else if limits.codes.contains_key(&ext.code) || limits.count {
            failures.push(format!("{label}: ambiguous bank_limits escape code"));
        }
    }
}

fn is_numeric_type(ty: &FieldType) -> bool {
    matches!(
        ty,
        FieldType::U2
            | FieldType::U3
            | FieldType::U4
            | FieldType::U5
            | FieldType::U6
            | FieldType::U7
            | FieldType::U8
            | FieldType::I8
            | FieldType::U16Be
            | FieldType::I16Be
            | FieldType::U16Le
            | FieldType::U32Be
            | FieldType::I32Be
            | FieldType::U64Le
            | FieldType::U64Be
            | FieldType::F16Be
            | FieldType::X16Be
    )
}

fn map_contains(big: &BTreeMap<u32, u8>, small: &BTreeMap<u32, u8>) -> bool {
    small
        .iter()
        .all(|(byte, mask)| big.get(byte).is_some_and(|bm| (bm & mask) == *mask))
}

/// Structural offset checks on one `kind: page` schema:
/// - Partial offset overlap warning (`--strict`-promotable)
/// - Byte gaps and intra-byte holes warnings (when `report_gaps` is true, `--strict`-promotable)
/// - Missing units advisory (surfaced only under `--units`, never promoted to error)
pub fn validate_page_offsets(
    path: &Path,
    page: &PageSchema,
    report_gaps: bool,
    warnings: &mut Vec<String>,
    advisories: &mut Vec<String>,
) {
    let label = path.display();
    let mut occupied: Vec<(&str, BTreeMap<u32, u8>)> = Vec::new();

    for f in &page.fields {
        if f.instances.is_some()
            || f.offset_expr.is_some()
            || f.variants.is_some()
            || f.present_when.is_some()
        {
            continue;
        }
        if is_numeric_type(&f.ty) && f.unit.is_none() && f.bit_width.is_none() {
            advisories.push(format!(
                "{label}: numeric field '{}' ({}) has no units:",
                f.name,
                f.ty.wire_name()
            ));
        }
        let Some(offset) = f.offset else {
            continue;
        };
        let mut occ = BTreeMap::new();
        if let (Some(bw), Some(bo)) = (f.bit_width, f.bit_offset) {
            if bw > 0 && bw <= 8 && bo < 8 && bo + bw <= 8 {
                let mask = (((1u16 << bw) - 1) as u8) << bo;
                occ.insert(offset, mask);
            }
        } else if let Some(size) = f.size_bytes {
            for b in offset..offset.saturating_add(size) {
                occ.insert(b, 0xFF);
            }
        }
        if !occ.is_empty() {
            occupied.push((f.name.as_str(), occ));
        }
    }

    for i in 0..occupied.len() {
        let (ni, oi) = &occupied[i];
        for (nj, oj) in &occupied[i + 1..] {
            let shared_byte = oi
                .iter()
                .find_map(|(&b, &mi)| oj.get(&b).filter(|&&mj| (mi & mj) != 0).map(|_| b));
            let Some(b) = shared_byte else {
                continue;
            };
            if map_contains(oi, oj) || map_contains(oj, oi) {
                continue;
            }
            warnings.push(format!(
                "{label}: partial offset overlap at byte {b}: '{ni}' and '{nj}' intersect but neither contains the other"
            ));
        }
    }

    if report_gaps {
        let mut all_bytes = BTreeSet::new();
        for field in &page.fields {
            // An instantiated footprint or conditional field still describes
            // these bytes (the revision-specific D1 check is separate).
            if let Ok(footprint) = field.bit_coverage() {
                all_bytes.extend(footprint.into_keys());
            }
        }
        if let Some(size) = page.size_bytes.filter(|_| !all_bytes.is_empty()) {
            // Upper-half pages use absolute offsets; start of the physical
            // page is not necessarily the first field (which may be missing).
            let base = crate::ir::pages::page_base(page) as u32;
            let missing: Vec<u32> = (base..base.saturating_add(size))
                .filter(|b| !all_bytes.contains(b))
                .collect();
            if !missing.is_empty() {
                warnings.push(format!(
                    "{label}: {} byte(s) with no covering field (first: {})",
                    missing.len(),
                    missing[0]
                ));
            }
        }

        let dynamic_addressing = page.fields.iter().any(|f| {
            f.instances.is_some()
                || f.offset_expr.is_some()
                || f.variants.is_some()
                || f.present_when.is_some()
        });
        if !dynamic_addressing {
            let mut bit_masks: BTreeMap<u32, u8> = BTreeMap::new();
            for f in &page.fields {
                if let (Some(bw), Some(bo), Some(off)) = (f.bit_width, f.bit_offset, f.offset) {
                    if bw > 0 && bw <= 8 && bo < 8 && bo + bw <= 8 {
                        let mask = (((1u16 << bw) - 1) as u8) << bo;
                        *bit_masks.entry(off).or_default() |= mask;
                    }
                }
            }
            for (b, mask) in bit_masks {
                let holes: Vec<u32> = (0..8).filter(|bit| ((mask >> bit) & 1) == 0).collect();
                if !holes.is_empty() {
                    warnings.push(format!(
                        "{label}: byte {b}: bits {holes:?} have no explicit bit field (intra-byte hole; a whole-byte container is not marking evidence)"
                    ));
                }
            }
        }
    }
}

/// Parse `--volatility=<family>[,<family>...]` flag values, failing closed on
/// empty, whitespace-only, commas-only, or unknown families.
pub fn parse_volatility_flags(raw_flags: &[String]) -> Result<Vec<String>> {
    let mut families = Vec::new();
    let mut errors = Vec::new();

    for value in raw_flags {
        let mut named = 0usize;
        let mut occ_errors = 0usize;
        for part in value.split(',') {
            let name = part.trim();
            if name.is_empty() {
                continue;
            }
            if !VOLATILITY_FAMILIES.contains(&name) {
                occ_errors += 1;
                errors.push(format!(
                    "unknown volatility family {name:?}; supported: {}",
                    VOLATILITY_FAMILIES.join(", ")
                ));
            } else {
                named += 1;
                if !families.iter().any(|existing| existing == name) {
                    families.push(name.to_string());
                }
            }
        }
        if named == 0 && occ_errors == 0 {
            errors.push(format!(
                "--volatility={value:?} names no family; expected --volatility=<family>[,<family>...] with a family from: {}",
                VOLATILITY_FAMILIES.join(", ")
            ));
        }
    }

    ensure!(errors.is_empty(), "{}", errors.join("\n"));
    Ok(families)
}

/// Family-level structural checks for opt-in `--volatility=<family>`:
/// - Conflicting template definitions across the family index and its imports
/// - Duplicated `includes:` or `field_includes:` entries
/// - Family-owned `kind: page` files reached in closure but missing from `_index.yaml` `includes:`
pub fn validate_volatility_structure(root: &Path, family: &str) -> Result<()> {
    let family_dir = root.join(family);
    let index_path = family_dir.join("_index.yaml");
    ensure!(
        index_path.is_file(),
        "volatility[{family}]: missing _index.yaml at {}",
        index_path.display()
    );
    let index_canon = canonical_path(&index_path);
    let index_text = std::fs::read_to_string(&index_path)
        .with_context(|| format!("volatility[{family}]: cannot read {}", index_path.display()))?;
    let index_val: serde_norway::Value =
        serde_norway::from_str(&index_text).with_context(|| {
            format!(
                "volatility[{family}]: cannot parse {}",
                index_path.display()
            )
        })?;
    let Some(index_map) = index_val.as_mapping() else {
        bail!("volatility[{family}]: _index.yaml is not a mapping");
    };

    let mut failures = Vec::new();

    // 1. Conflicting template definitions across imports + family index.
    let mut template_defs: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut template_sources = Vec::new();
    if let Some(imports) = index_map
        .get(serde_norway::Value::String("imports".into()))
        .and_then(|v| v.as_sequence())
    {
        for imp in imports {
            if let Some(rel) = imp.as_str() {
                let p = canonical_path(&family_dir.join(rel));
                if let Ok(t) = std::fs::read_to_string(&p) {
                    if let Ok(v) = serde_norway::from_str::<serde_norway::Value>(&t) {
                        template_sources.push((p, v));
                    }
                }
            }
        }
    }
    template_sources.push((index_canon.clone(), index_val.clone()));

    for (src_path, doc) in &template_sources {
        let Some(tmpls) = doc
            .as_mapping()
            .and_then(|m| m.get(serde_norway::Value::String("templates".into())))
            .and_then(|v| v.as_mapping())
        else {
            continue;
        };
        let src_label = src_path
            .strip_prefix(canonical_path(root))
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| src_path.display().to_string());
        for (k, body) in tmpls {
            let Some(name) = k.as_str() else { continue };
            let canonical_body = canonical_yaml_json(body);
            template_defs
                .entry(name.to_string())
                .or_default()
                .push((src_label.clone(), canonical_body));
        }
    }
    for (name, defs) in &template_defs {
        let distinct: BTreeSet<&str> = defs.iter().map(|(_, b)| b.as_str()).collect();
        if distinct.len() > 1 {
            let sources: Vec<&str> = defs.iter().map(|(s, _)| s.as_str()).collect();
            failures.push(format!(
                "volatility[{family}] conflicting_templates: template {name:?} is defined differently in {sources:?}"
            ));
        }
    }

    // 2. Duplicate includes / field_includes entries.
    let mut included_pages = BTreeSet::new();
    let mut seen_includes = BTreeSet::new();
    let mut fragment_files = BTreeSet::new();
    if let Some(includes) = index_map
        .get(serde_norway::Value::String("includes".into()))
        .and_then(|v| v.as_sequence())
    {
        for inc in includes {
            let Some(rel) = inc.as_str() else { continue };
            let p = canonical_path(&family_dir.join(rel));
            if !seen_includes.insert(p.clone()) {
                failures.push(format!(
                    "volatility[{family}] unaccounted_input: duplicated include {rel:?} in _index.yaml"
                ));
            }
            included_pages.insert(p.clone());
            if let Ok(t) = std::fs::read_to_string(&p) {
                if let Ok(doc) = serde_norway::from_str::<serde_norway::Value>(&t) {
                    if doc
                        .as_mapping()
                        .and_then(|m| m.get(serde_norway::Value::String("kind".into())))
                        .and_then(|v| v.as_str())
                        == Some("page")
                    {
                        let mut seen_frags = BTreeSet::new();
                        if let Some(fis) = doc
                            .as_mapping()
                            .and_then(|m| {
                                m.get(serde_norway::Value::String("field_includes".into()))
                            })
                            .and_then(|v| v.as_sequence())
                        {
                            let p_dir = p.parent().unwrap_or(&family_dir);
                            for fi in fis {
                                let Some(fi_rel) = fi.as_str() else { continue };
                                let fp = canonical_path(&p_dir.join(fi_rel));
                                if !seen_frags.insert(fp.clone()) {
                                    failures.push(format!(
                                        "volatility[{family}] unaccounted_input: duplicated field_include {fi_rel:?} in {rel:?}"
                                    ));
                                }
                                fragment_files.insert(fp);
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. Family-owned `kind: page` in closure but not in `_index.yaml` `includes:`.
    let root_canon = canonical_path(root);
    let mut closure = BTreeSet::new();
    let mut queue = vec![index_canon];
    while let Some(cur) = queue.pop() {
        if !closure.insert(cur.clone()) {
            continue;
        }
        let Ok(t) = std::fs::read_to_string(&cur) else {
            continue;
        };
        let Ok(doc) = serde_norway::from_str::<serde_norway::Value>(&t) else {
            continue;
        };
        let Some(map) = doc.as_mapping() else {
            continue;
        };
        let cur_dir = cur.parent().unwrap_or(&family_dir);
        for &key in &[
            "imports",
            "includes",
            "field_includes",
            "cdb_commands",
            "state_machines",
            "tom_messages",
        ] {
            if let Some(seq) = map
                .get(serde_norway::Value::String(key.into()))
                .and_then(|v| v.as_sequence())
            {
                for item in seq {
                    if let Some(rel) = item.as_str() {
                        let next = canonical_path(&cur_dir.join(rel));
                        if !closure.contains(&next) {
                            queue.push(next);
                        }
                    }
                }
            }
        }
    }

    for path in &closure {
        if included_pages.contains(path) || fragment_files.contains(path) {
            continue;
        }
        let Ok(t) = std::fs::read_to_string(path) else {
            continue;
        };
        let Ok(doc) = serde_norway::from_str::<serde_norway::Value>(&t) else {
            continue;
        };
        if doc
            .as_mapping()
            .and_then(|m| m.get(serde_norway::Value::String("kind".into())))
            .and_then(|v| v.as_str())
            != Some("page")
        {
            continue;
        }
        let rel = path
            .strip_prefix(&root_canon)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.display().to_string());
        let first = rel.split('/').next().unwrap_or("");
        if first != family && root_canon.join(first).join("_index.yaml").is_file() {
            continue;
        }
        failures.push(format!(
            "volatility[{family}] unaccounted_input: page {rel:?} is in the hashed closure but not in _index.yaml includes:"
        ));
    }

    ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// Convert a `serde_norway::Value` into a deterministically key-sorted JSON string
/// for order-independent template body comparison.
pub(crate) fn canonical_yaml_json(val: &serde_norway::Value) -> String {
    let json_val = yaml_to_json(val);
    serde_json::to_string(&json_val).unwrap_or_else(|_| format!("{val:?}"))
}

pub(crate) fn yaml_to_json(val: &serde_norway::Value) -> serde_json::Value {
    match val {
        serde_norway::Value::Null => serde_json::Value::Null,
        serde_norway::Value::Bool(b) => serde_json::Value::Bool(*b),
        serde_norway::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                serde_json::Value::Number(i.into())
            } else if let Some(u) = n.as_u64() {
                serde_json::Value::Number(u.into())
            } else if let Some(f) = n.as_f64().and_then(serde_json::Number::from_f64) {
                serde_json::Value::Number(f)
            } else {
                serde_json::Value::String(n.to_string())
            }
        }
        serde_norway::Value::String(s) => serde_json::Value::String(s.clone()),
        serde_norway::Value::Sequence(seq) => {
            serde_json::Value::Array(seq.iter().map(yaml_to_json).collect())
        }
        serde_norway::Value::Mapping(map) => {
            let mut entries: BTreeMap<String, serde_json::Value> = BTreeMap::new();
            for (k, v) in map {
                let key = match k {
                    serde_norway::Value::String(s) => s.clone(),
                    serde_norway::Value::Number(n) => n.to_string(),
                    serde_norway::Value::Bool(b) => b.to_string(),
                    serde_norway::Value::Null => "null".to_string(),
                    other => format!("{other:?}"),
                };
                entries.insert(key, yaml_to_json(v));
            }
            let mut obj = serde_json::Map::new();
            for (k, v) in entries {
                obj.insert(k, v);
            }
            serde_json::Value::Object(obj)
        }
        serde_norway::Value::Tagged(tagged) => yaml_to_json(&tagged.value),
    }
}
