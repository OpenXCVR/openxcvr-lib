use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::ir::pages::{
    MetadataTemplate, PageField, PageSchema, ReadEffectMetadata, ReadEffectScope,
};
use crate::ir::schema_kinds::PAGE_SCHEMAS;
use crate::ir::version::{applicable_revs, family_revs_for_spec, resolve_field_for_rev, Rev};
use crate::parser::index::{load_index_file, load_index_file_cached, IndexCache};

/// Recognised page schema namespace strings (re-exported from `ir::schema_kinds`).
pub(crate) const ALLOWED_PAGE_SCHEMAS: &[&str] = PAGE_SCHEMAS;

#[derive(Debug, thiserror::Error)]
pub enum ParsePageError {
    #[error("page {page:?}: checked_c requires a CMIS spec identity, not {spec:?}")]
    CheckedCSpec { page: String, spec: String },
    #[error("field {field:?}: read_effect none requires nonempty read_effect_provenance")]
    UncitedReadEffectNone { field: String },
    #[error("field {field:?}: contradictory read-effect assertions")]
    ConflictingReadEffect { field: String },
    #[error("YAML parse error: {source}")]
    Yaml {
        #[from]
        source: serde_norway::Error,
    },
    // keep in sync with ALLOWED_PAGE_SCHEMAS
    #[error(
        "unsupported schema namespace: {namespace}; allowed: openxcvr.page.v1, openxcvr.page.v2"
    )]
    UnsupportedNamespace { namespace: String },
    /// A `since`, `until`, `changed_in[].rev`, `renamed_from.rev`, or
    /// `aliased_to[].rev` string is not a valid family revision
    /// (CMIS 3.0-5.4, SFF-8636 1.3-2.12, SFF-8472 9.3-12.5; intermediate
    /// published revisions snap to the nearest admitted revision).
    /// § "Alternatives Considered" mandates fail-loud, not silent
    /// fallthrough.
    #[error(
        "field {field:?}: invalid rev string {value:?} in {key:?}; \
         valid values: CMIS 3.0, 4.0, 5.0, 5.1, 5.2, 5.3, 5.4; \
         SFF-8636 1.3, 1.4, 1.5, 2.0, 2.5, 2.8, 2.11, 2.12; \
         SFF-8472 9.3, 9.5, 10.2, 10.4, 11.0, 11.3, 11.4, 12.3, 12.4, 12.5"
    )]
    InvalidRevString {
        field: String,
        key: &'static str,
        value: String,
    },
    /// A malformed `content_switch` declaration on a field.
    #[error("field {field:?}: malformed content_switch: {reason}")]
    ContentSwitch { field: String, reason: String },
}

/// Validate a field's `content_switch` declaration (B2): rev strings parse,
/// settling names are known, the data range is a sane inclusive window
/// range, and the bounds are non-empty and ascending.
fn validate_content_switch(field: &crate::ir::pages::PageField) -> Result<(), ParsePageError> {
    use crate::ir::pages::ContentSwitchDesc;
    let Some(switch) = &field.content_switch else {
        return Ok(());
    };
    let invalid = |reason: String| ParsePageError::ContentSwitch {
        field: field.name.clone(),
        reason,
    };
    let ContentSwitchDesc {
        data_range: [start, end],
        bound,
    } = switch;
    if end < start {
        return Err(invalid(format!(
            "data_range [{start}, {end}] is not ascending"
        )));
    }
    if *end > 255 {
        return Err(invalid(format!(
            "data_range end {end} is outside the 256-byte page window"
        )));
    }
    if bound.is_empty() {
        return Err(invalid(
            "bound must declare at least one settling entry".into(),
        ));
    }
    let mut previous: Option<Rev> = None;
    for entry in bound {
        let rev = entry.since;
        if let Some(previous) = previous {
            if rev <= previous {
                return Err(invalid(format!(
                    "bound revisions must be ascending, got {} after {}",
                    rev.as_str(),
                    previous.as_str()
                )));
            }
        }
        previous = Some(rev);
        match entry.settling.as_str() {
            "tnack_advertised" | "tddcs" => {}
            other => {
                return Err(invalid(format!(
                    "unknown settling {other:?}; expected tnack_advertised or tddcs"
                )))
            }
        }
    }
    Ok(())
}

/// Validate `content_switch` declarations over every field in a slice.
/// Revision strings are already parsed and validated as typed [`Rev`] values
/// during deserialization.
fn validate_all_field_content_switches(fields: &[PageField]) -> Result<(), ParsePageError> {
    for field in fields {
        validate_content_switch(field)?;
    }
    Ok(())
}

pub fn parse_page_schema(yaml: &str) -> Result<PageSchema, ParsePageError> {
    let mut parsed: PageSchema = serde_norway::from_str(yaml)?;
    if !ALLOWED_PAGE_SCHEMAS.contains(&parsed.schema.as_str()) {
        return Err(ParsePageError::UnsupportedNamespace {
            namespace: parsed.schema.clone(),
        });
    }
    if let Some(spec) = parsed
        .spec
        .as_ref()
        .filter(|spec| parsed.checked_c && spec.id != "cmis")
    {
        return Err(ParsePageError::CheckedCSpec {
            page: parsed.id,
            spec: spec.id.clone(),
        });
    }
    // Validate all rev strings up front.
    // Only v2 schemas carry version metadata, but the check is harmless on v1
    // since all Option fields will be None.
    capture_setter_policy(&mut parsed.fields);
    prepare_fields(&mut parsed)?;
    Ok(parsed)
}

fn capture_setter_policy(fields: &mut [PageField]) {
    for field in fields {
        field.explicit_access = field.access;
        if field.setter_eligible.is_none() {
            field.setter_eligible = Some(field.emits_setter());
        }
        if let Some(changes) = &mut field.changed_in {
            for entry in changes {
                if let Some(access) = entry.access {
                    entry.setter_eligible = Some(access.emits_setter());
                }
            }
        }
    }
}

fn validate_effects(field: &PageField) -> Result<(), ParsePageError> {
    let effects = field.read_effects();
    if effects.contains(&ReadEffectMetadata::None) && effects.len() > 1 {
        return Err(ParsePageError::ConflictingReadEffect {
            field: field.name.clone(),
        });
    }
    if effects.contains(&ReadEffectMetadata::None)
        && !field
            .metadata
            .read_effect_provenance
            .as_ref()
            .is_some_and(|value| match value {
                serde_norway::Value::String(text) => !text.trim().is_empty(),
                serde_norway::Value::Mapping(map) => !map.is_empty(),
                serde_norway::Value::Sequence(items) => !items.is_empty(),
                _ => false,
            })
    {
        return Err(ParsePageError::UncitedReadEffectNone {
            field: field.name.clone(),
        });
    }
    Ok(())
}

fn prepare_fields(page: &mut PageSchema) -> Result<(), ParsePageError> {
    let family_revs = family_revs_for_spec(page.spec.as_ref().map(|spec| spec.id.as_str()));
    let fields = &mut page.fields;
    validate_all_field_content_switches(fields)?;
    for field in fields.iter_mut() {
        // Capture output policy before template inheritance so template
        // access defaults do not retroactively enable setters.
        if field.setter_eligible.is_none() {
            field.setter_eligible = Some(field.emits_setter());
        }
        validate_effects(field)?;
        for rev in family_revs {
            validate_effects(&resolve_field_for_rev(field, *rev))?;
        }
    }
    // A physical byte effect cannot coexist with an explicit side-effect-free
    // assertion on another constituent of that same byte, at that revision.
    for rev in family_revs {
        let applicable: Vec<_> = fields
            .iter()
            .filter(|f| applicable_revs(f, family_revs).contains(rev))
            .map(|f| resolve_field_for_rev(f, *rev))
            .collect();
        for effect in &applicable {
            if effect.metadata.read_effect_scope != Some(ReadEffectScope::Byte)
                || !effect
                    .read_effects()
                    .iter()
                    .any(|e| *e != ReadEffectMetadata::None)
            {
                continue;
            }
            let Ok(footprint) = effect.bit_coverage() else {
                continue;
            };
            for other in &applicable {
                if other.metadata.read_effect != Some(ReadEffectMetadata::None) {
                    continue;
                }
                let Ok(bits) = other.bit_coverage() else {
                    continue;
                };
                if bits.keys().any(|byte| footprint.contains_key(byte)) {
                    return Err(ParsePageError::ConflictingReadEffect {
                        field: other.name.clone(),
                    });
                }
            }
        }
    }
    Ok(())
}

const ALLOWED_TEMPLATE_FIELD_TYPES: &[&str] = &[
    "Alarm",
    "BlindControl",
    "CapabilityAdvertisement",
    "CapabilityFlag",
    "Configuration",
    "Control",
    "Flag",
    "Informational",
    "Mask",
    "Monitor",
    "OperationalParameter",
    "Reserved",
    "Status",
    "Storage",
    "SupplementDefined",
    "Telemetry",
    "Threshold",
    "VendorSpecific",
    "Warning",
];

/// Validate every already-deserialized [`MetadataTemplate`] in an `_index.yaml`
/// `templates:` map without re-reading or re-parsing YAML from disk.
pub(crate) fn validate_templates_map(
    templates: &BTreeMap<String, MetadataTemplate>,
    index: &Path,
    label: &dyn Fn(&Path) -> String,
) -> Result<usize> {
    for (name, parsed) in templates {
        if parsed
            .behavior
            .as_ref()
            .and_then(|b| b.reserved_instances.as_ref())
            .is_some()
        {
            anyhow::bail!(
                "template {name:?} in {}: behavior.reserved_instances belongs on an instanced field",
                label(index)
            );
        }
        if let Some(ft) = parsed.field_type.as_deref() {
            if !ALLOWED_TEMPLATE_FIELD_TYPES.contains(&ft) {
                anyhow::bail!(
                    "template {name:?} in {}: unknown field_type {ft:?}",
                    label(index)
                );
            }
        }
    }
    Ok(templates.len())
}

/// Validate the `templates:` map of one `_index.yaml`, returning the number of
/// templates validated.
pub fn validate_index_templates(index: &Path) -> Result<usize> {
    let loaded = load_index_file(index)?;
    Ok(loaded.templates.as_ref().map_or(0, BTreeMap::len))
}

fn resolve_template(
    index_path: &Path,
    template_name: &str,
    label: &dyn Fn(&Path) -> String,
    index_cache: &mut IndexCache,
    visited: &mut std::collections::BTreeSet<std::path::PathBuf>,
) -> Result<Option<MetadataTemplate>> {
    let key = crate::parser::index::normalize_path(index_path);
    if !visited.insert(key) {
        return Ok(None);
    }
    let index_file = load_index_file_cached(index_path, label, index_cache)?;
    if let Some(found) = index_file
        .templates
        .as_ref()
        .and_then(|templates| templates.get(template_name))
    {
        return Ok(Some(found.clone()));
    }
    let imports = index_file.imports.clone();
    let parent = index_path.parent().unwrap_or_else(|| Path::new("."));
    for import in imports {
        let import_path = crate::parser::index::normalize_path(&parent.join(&import));
        anyhow::ensure!(
            import_path.is_file(),
            "missing import {} referenced by {}",
            label(&import_path),
            label(index_path)
        );
        if let Some(found) =
            resolve_template(&import_path, template_name, label, index_cache, visited)?
        {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

fn inherit_templates(
    schema: &mut PageSchema,
    path: &Path,
    label: &dyn Fn(&Path) -> String,
    index_cache: &mut IndexCache,
) -> Result<()> {
    // The nearest owning index (and recursively its imported `_index.yaml` files)
    // supplies templates, with nearer definitions taking precedence. Do not change
    // the emitter's historical policy when previously ignored template metadata
    // is expanded.
    let Some(index) = path
        .parent()
        .into_iter()
        .flat_map(Path::ancestors)
        .map(|dir| dir.join("_index.yaml"))
        .find(|index| index.is_file())
    else {
        if let Some((field, template)) = schema
            .fields
            .iter()
            .find_map(|field| field.template.as_deref().map(|name| (&field.name, name)))
        {
            anyhow::bail!(
                "field {field:?} in {}: unknown template {template:?} (no owning index)",
                label(path)
            );
        }
        return Ok(());
    };
    let _ = load_index_file_cached(&index, label, index_cache)?;
    for field in &mut schema.fields {
        let Some(template_name) = field.template.as_ref() else {
            continue;
        };
        let mut visited = std::collections::BTreeSet::new();
        let mut inherited =
            resolve_template(&index, template_name, label, index_cache, &mut visited)?
                .with_context(|| {
                    format!(
                "field {:?} in {}: unknown template {template_name:?} in {} (or its imports)",
                field.name,
                label(path),
                label(&index)
            )
                })?;
        if let Some(changes) = &mut inherited.changed_in {
            for entry in changes {
                if let Some(access) = entry.access {
                    entry.setter_eligible = Some(access.emits_setter());
                }
            }
        }
        if field.setter_eligible.is_none() {
            field.setter_eligible = Some(field.emits_setter());
        }
        if field.access.is_none() {
            field.access = inherited.access;
        }
        if field.field_category.is_none() {
            field.field_category = inherited.field_type;
        }
        if !inherited.tags.is_empty() {
            let mut merged = inherited.tags;
            for tag in field.tags.drain(..) {
                if !merged.contains(&tag) {
                    merged.push(tag);
                }
            }
            field.tags = merged;
        }
        // Whole-object replacement: an explicit field `scope` replaces the
        // template scope rather than merging scope keys.
        if field.scope.is_none() {
            field.scope = inherited.scope;
        }
        if let Some(mut flags) = inherited.flags {
            if let Some(explicit) = &field.flags {
                flags.inherit(explicit);
            }
            field.flags = Some(flags);
        }
        if let Some(mut behavior) = inherited.behavior {
            if let Some(explicit) = &field.behavior {
                behavior.inherit(explicit);
            }
            field.behavior = Some(behavior);
        }
        if field.provenance.is_none() {
            field.provenance = inherited.provenance;
        }
        if field.since.is_none() {
            field.since = inherited.since;
        }
        if field.until.is_none() {
            field.until = inherited.until;
        }
        if let Some(mut changes) = inherited.changed_in {
            // Stable ordering keeps field overrides after template defaults at
            // the same revision. Merge equal-revision entries key-wise before
            // resolving, so access-derived defaults cannot erase explicit flags.
            changes.extend(field.changed_in.take().unwrap_or_default());
            changes.sort_by_key(|e| e.rev);
            let mut merged: Vec<crate::ir::pages::ChangedInEntry> = Vec::new();
            for entry in changes {
                if let Some(previous) = merged.last_mut().filter(|e| e.rev == entry.rev) {
                    previous.inherit(&entry);
                } else {
                    merged.push(entry);
                }
            }
            field.changed_in = Some(merged);
        }
        let mut metadata = inherited.metadata;
        metadata.inherit(&field.metadata);
        field.metadata = metadata;
    }
    Ok(())
}

/// gives a field fragment exactly one key (`fields:`); an unknown
/// top-level key — a misspelling of `fields:` — would otherwise discard the
/// whole fragment's fields silently with every gate green, so unknown keys
/// are denied on the wrapper too, not only on its elements.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PageFieldFragment {
    #[serde(default)]
    fields: Vec<PageField>,
}

pub fn load_page_schema(path: &Path) -> Result<PageSchema> {
    let mut cache = IndexCache::new();
    load_page_schema_with_cache(path, &|path| path.display().to_string(), &mut cache)
}

pub(crate) fn load_page_schema_with_cache(
    path: &Path,
    label: &dyn Fn(&Path) -> String,
    index_cache: &mut IndexCache,
) -> Result<PageSchema> {
    let content =
        std::fs::read_to_string(path).with_context(|| format!("failed to read {}", label(path)))?;
    let mut schema: PageSchema = parse_page_schema(&content)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("failed to parse page schema from {}", label(path)))?;
    schema.source_path = Some(path.to_path_buf());

    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    for include in &schema.field_includes {
        let include_path = base_dir.join(include);
        let content = std::fs::read_to_string(&include_path).with_context(|| {
            format!(
                "failed to read field include {} referenced by {}",
                label(&include_path),
                label(path)
            )
        })?;
        let mut fragment: PageFieldFragment =
            serde_norway::from_str(&content).with_context(|| {
                format!(
                    "failed to parse field include {} referenced by {}",
                    label(&include_path),
                    label(path)
                )
            })?;
        capture_setter_policy(&mut fragment.fields);
        schema.fields.extend(fragment.fields);
    }

    // Inherit templates from the cached owning index and re-run effect/content-switch
    // checks against the merged field set.
    inherit_templates(&mut schema, path, label, index_cache)?;
    prepare_fields(&mut schema)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("rev validation failed for {}", label(path)))?;

    Ok(schema)
}

#[cfg(test)]
mod tests {
    use super::{load_page_schema, parse_page_schema, validate_index_templates};
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "openxcvr-codegen-pages-{name}-{}-{nonce}",
            std::process::id()
        ))
    }

    #[test]
    fn load_page_schema_merges_field_includes() {
        let dir = temp_dir("merge");
        fs::create_dir_all(dir.join("fields")).unwrap();
        fs::write(
            dir.join("fields/part.yaml"),
            r#"fields:
  - name: included_field
    offset: 1
    size_bytes: 1
    type: u8
"#,
        )
        .unwrap();
        fs::write(
            dir.join("page.yaml"),
            r#"schema: openxcvr.page.v1
kind: page
id: TestPage
title: Test Page
page_address: 00h
field_includes:
  - fields/part.yaml
fields:
  - name: inline_field
    offset: 0
    size_bytes: 1
    type: u8
"#,
        )
        .unwrap();

        let schema = load_page_schema(&dir.join("page.yaml")).unwrap();

        assert_eq!(schema.fields.len(), 2);
        assert_eq!(schema.fields[0].name, "inline_field");
        assert_eq!(schema.fields[1].name, "included_field");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn load_page_schema_reports_missing_field_include() {
        let dir = temp_dir("missing");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("page.yaml"),
            r#"schema: openxcvr.page.v1
kind: page
id: TestPage
title: Test Page
page_address: 00h
field_includes:
  - fields/missing.yaml
fields: []
"#,
        )
        .unwrap();

        let err = load_page_schema(&dir.join("page.yaml")).unwrap_err();

        assert!(err.to_string().contains("failed to read field include"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_unknown_schema_namespace_version() {
        // v3 does not exist; the parser must reject, not accept.
        let yaml = r#"
schema: openxcvr.page.v3
kind: page
id: TestPage
title: T
page_address: "0x00"
"#;
        let err = parse_page_schema(yaml).expect_err("must reject v3");
        let msg = format!("{err}");
        assert!(
            msg.contains("openxcvr.page.v3") || msg.contains("unsupported schema namespace"),
            "expected namespace-version rejection, got: {msg}",
        );
    }

    #[test]
    fn accepts_v1_and_v2_namespaces() {
        let v1 = r#"
schema: openxcvr.page.v1
kind: page
id: TestPage
title: T
page_address: "0x00"
"#;
        parse_page_schema(v1).expect("v1 must parse");

        let v2 = r#"
schema: openxcvr.page.v2
kind: page
id: TestPage
title: T
page_address: "0x00"
"#;
        parse_page_schema(v2).expect("v2 must parse");
    }

    #[test]
    fn parses_field_since_until_changed_in() {
        let yaml = r#"
schema: openxcvr.page.v2
kind: page
id: TestPage
title: Test
page_address: "0x00"
fields:
  - name: f_old
    offset: 0
    type: u8
    until: "4.0"
  - name: f_new
    offset: 1
    type: u8
    since: "4.0"
  - name: f_changed
    offset: 2
    type: enum_ref
    enum_ref: dpsm-state
    changed_in:
      - rev: "4.0"
        enum_ref: dpsm-state-v4
        note: "4-state to 8-state widening"
"#;
        let parsed = parse_page_schema(yaml).expect("parse");
        assert_eq!(parsed.fields[0].until, Some(crate::ir::version::Rev::V4_0));
        assert_eq!(parsed.fields[1].since, Some(crate::ir::version::Rev::V4_0));
        let ci = parsed.fields[2].changed_in.as_ref().expect("changed_in");
        assert_eq!(ci.len(), 1);
        assert_eq!(ci[0].rev, crate::ir::version::Rev::V4_0);
        assert_eq!(ci[0].enum_ref.as_deref(), Some("dpsm-state-v4"));
    }

    /// fail-loud: a typo in `since:` (e.g. "v4.0" instead of "4.0")
    /// must be rejected at parse time, not silently produce wrong output.
    #[test]
    fn rejects_invalid_since_rev_string() {
        let yaml = r#"
schema: openxcvr.page.v2
kind: page
id: TestPage
title: T
page_address: "0x00"
fields:
  - name: bad_field
    offset: 0
    type: u8
    since: "v4.0"
"#;
        let err = parse_page_schema(yaml).expect_err("must reject 'v4.0' as since value");
        let msg = format!("{err}");
        assert!(
            msg.contains("v4.0") || msg.contains("invalid rev"),
            "expected invalid-rev error mentioning 'v4.0', got: {msg}"
        );
    }

    /// fail-loud: a typo in `changed_in[].rev` must also be rejected.
    #[test]
    fn rejects_invalid_changed_in_rev_string() {
        let yaml = r#"
schema: openxcvr.page.v2
kind: page
id: TestPage
title: T
page_address: "0x00"
fields:
  - name: f
    offset: 0
    type: u8
    changed_in:
      - rev: "40"
        note: "typo"
"#;
        let err = parse_page_schema(yaml).expect_err("must reject '40' as changed_in rev");
        let msg = format!("{err}");
        assert!(
            msg.contains("40") || msg.contains("invalid rev"),
            "expected invalid-rev error, got: {msg}"
        );
    }

    /// fail-loud: a typo in `renamed_from.rev` must be rejected.
    #[test]
    fn rejects_invalid_renamed_from_rev_string() {
        let yaml = r#"
schema: openxcvr.page.v2
kind: page
id: TestPage
title: T
page_address: "0x00"
fields:
  - name: new_field
    offset: 0
    type: u8
    renamed_from:
      rev: "5.x"
      old_name: old_field
"#;
        let err = parse_page_schema(yaml).expect_err("must reject '5.x' as renamed_from rev");
        let msg = format!("{err}");
        assert!(
            msg.contains("5.x") || msg.contains("invalid rev"),
            "expected invalid-rev error, got: {msg}"
        );
    }

    /// fail-loud (production-path): `since: "40"` in a
    /// `field_includes` fragment must be rejected by `load_page_schema`.
    #[test]
    fn load_page_schema_rejects_invalid_since_in_field_includes() {
        let dir = temp_dir("bad-since");
        fs::create_dir_all(dir.join("fields")).unwrap();
        fs::write(
            dir.join("fields/part.yaml"),
            r#"fields:
  - name: bad_since_field
    offset: 1
    size_bytes: 1
    type: u8
    since: "40"
"#,
        )
        .unwrap();
        fs::write(
            dir.join("page.yaml"),
            r#"schema: openxcvr.page.v2
kind: page
id: TestPage
title: Test Page
page_address: 00h
field_includes:
  - fields/part.yaml
fields:
  - name: inline_field
    offset: 0
    size_bytes: 1
    type: u8
"#,
        )
        .unwrap();

        let err = load_page_schema(&dir.join("page.yaml"))
            .expect_err("must reject invalid since: \"40\" in field_includes fragment");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("invalid rev string"),
            "expected 'invalid rev string', got: {msg}"
        );
        assert!(msg.contains("40"), "expected '40' in error, got: {msg}");
        assert!(
            msg.contains("since"),
            "expected 'since' in error, got: {msg}"
        );
        fs::remove_dir_all(&dir).ok();
    }

    /// fail-loud (production-path): `changed_in[].rev: "4_0"` in a
    /// `field_includes` fragment must be rejected by `load_page_schema`.
    #[test]
    fn load_page_schema_rejects_invalid_changed_in_rev_in_field_includes() {
        let dir = temp_dir("bad-changed-in");
        fs::create_dir_all(dir.join("fields")).unwrap();
        fs::write(
            dir.join("fields/part.yaml"),
            r#"fields:
  - name: bad_changed_in_field
    offset: 1
    size_bytes: 1
    type: enum_ref
    enum_ref: dpsm-state
    changed_in:
      - rev: "4_0"
        enum_ref: dpsm-state-v4
"#,
        )
        .unwrap();
        fs::write(
            dir.join("page.yaml"),
            r#"schema: openxcvr.page.v2
kind: page
id: TestPage
title: Test Page
page_address: 00h
field_includes:
  - fields/part.yaml
fields:
  - name: inline_field
    offset: 0
    size_bytes: 1
    type: u8
"#,
        )
        .unwrap();

        let err = load_page_schema(&dir.join("page.yaml"))
            .expect_err("must reject invalid changed_in.rev: \"4_0\" in field_includes fragment");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("invalid rev string"),
            "expected 'invalid rev string', got: {msg}"
        );
        assert!(msg.contains("4_0"), "expected '4_0' in error, got: {msg}");
        assert!(
            msg.contains("changed_in[].rev"),
            "expected 'changed_in[].rev' in error, got: {msg}"
        );
        fs::remove_dir_all(&dir).ok();
    }

    /// fail-loud (production-path): `renamed_from.rev: "5x1"` in a
    /// `field_includes` fragment must be rejected by `load_page_schema`.
    #[test]
    fn load_page_schema_rejects_invalid_renamed_from_rev_in_field_includes() {
        let dir = temp_dir("bad-renamed-from");
        fs::create_dir_all(dir.join("fields")).unwrap();
        fs::write(
            dir.join("fields/part.yaml"),
            r#"fields:
  - name: bad_renamed_from_field
    offset: 1
    size_bytes: 1
    type: u8
    renamed_from:
      rev: "5x1"
      old_name: legacy_name
"#,
        )
        .unwrap();
        fs::write(
            dir.join("page.yaml"),
            r#"schema: openxcvr.page.v2
kind: page
id: TestPage
title: Test Page
page_address: 00h
field_includes:
  - fields/part.yaml
fields:
  - name: inline_field
    offset: 0
    size_bytes: 1
    type: u8
"#,
        )
        .unwrap();

        let err = load_page_schema(&dir.join("page.yaml"))
            .expect_err("must reject invalid renamed_from.rev: \"5x1\" in field_includes fragment");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("invalid rev string"),
            "expected 'invalid rev string', got: {msg}"
        );
        assert!(msg.contains("5x1"), "expected '5x1' in error, got: {msg}");
        assert!(
            msg.contains("renamed_from.rev"),
            "expected 'renamed_from.rev' in error, got: {msg}"
        );
        fs::remove_dir_all(&dir).ok();
    }

    /// fail-loud (production-path): `aliased_to[].rev: "6.0"` (unknown
    /// revision) in a `field_includes` fragment must be rejected.
    #[test]
    fn load_page_schema_rejects_invalid_aliased_to_rev_in_field_includes() {
        let dir = temp_dir("bad-aliased-to");
        fs::create_dir_all(dir.join("fields")).unwrap();
        fs::write(
            dir.join("fields/part.yaml"),
            r#"fields:
  - name: bad_aliased_to_field
    offset: 1
    size_bytes: 1
    type: u8
    aliased_to:
      - rev: "6.0"
        new_name: future_name
"#,
        )
        .unwrap();
        fs::write(
            dir.join("page.yaml"),
            r#"schema: openxcvr.page.v2
kind: page
id: TestPage
title: Test Page
page_address: 00h
field_includes:
  - fields/part.yaml
fields:
  - name: inline_field
    offset: 0
    size_bytes: 1
    type: u8
"#,
        )
        .unwrap();

        let err = load_page_schema(&dir.join("page.yaml"))
            .expect_err("must reject unknown aliased_to.rev: \"6.0\" in field_includes fragment");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("invalid rev string"),
            "expected 'invalid rev string', got: {msg}"
        );
        assert!(msg.contains("6.0"), "expected '6.0' in error, got: {msg}");
        assert!(
            msg.contains("aliased_to[].rev"),
            "expected 'aliased_to[].rev' in error, got: {msg}"
        );
        fs::remove_dir_all(&dir).ok();
    }

    /// Field-level units are recorded under two spellings in the schema
    /// corpus: `unit:` (cmis, sff families) and `units:` (elsfp-1.0). The IR
    /// must deserialize both into `PageField::unit` — dropping the plural
    /// spelling would silently lose recorded units.
    #[test]
    fn parses_unit_singular_spelling() {
        let yaml = r#"
schema: openxcvr.page.v2
kind: page
id: TestPage
title: T
page_address: "0x00"
fields:
  - name: f
    offset: 0
    type: u16be
    unit: "0.1 ms"
"#;
        let parsed = parse_page_schema(yaml).expect("parse");
        assert_eq!(parsed.fields[0].unit.as_deref(), Some("0.1 ms"));
    }

    #[test]
    fn rejects_retired_unit_plural_spelling() {
        let yaml = r#"
schema: openxcvr.page.v2
kind: page
id: TestPage
title: T
page_address: "0x00"
fields:
  - name: f
    offset: 0
    type: u16be
    units: "10 uW/LSB"
"#;
        let err = parse_page_schema(yaml).expect_err("retired plural `units:` must be rejected");
        assert!(
            err.to_string().contains("units"),
            "error should name retired key `units`: {err}"
        );
    }

    /// Page-level `spec:` and `provenance:` blocks must survive into the IR —
    /// the markdown reference emitter cites them.
    #[test]
    fn parses_page_level_spec_and_provenance() {
        let yaml = r#"
schema: openxcvr.page.v2
kind: page
id: TestPage
title: T
page_address: lower
spec:
  id: cmis
  revision: "5.3"
  errata:
    - revision: "1.0"
      source: docs/stds/cmis/OIF-CMIS-05-Errata-01.0.pdf
provenance:
  spec: CMIS 5.3 § 8.2
  pdf_pages: [141, 142]
fields:
  - name: f
    offset: 0
    type: u8
"#;
        let parsed = parse_page_schema(yaml).expect("parse");
        let spec = parsed.spec.as_ref().expect("spec block captured");
        assert_eq!(spec.id, "cmis");
        assert_eq!(spec.revision.as_deref(), Some("5.3"));
        assert_eq!(spec.errata.len(), 1);
        let prov = parsed.provenance.as_ref().expect("provenance captured");
        assert_eq!(
            prov.get("spec").and_then(|v| v.as_str()),
            Some("CMIS 5.3 § 8.2")
        );
    }

    #[test]
    fn inherit_templates_propagates_field_type_tags_and_scope() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("_index.yaml"),
            r#"schema: openxcvr.schema_index.v1
kind: memory_map
spec:
  id: test
  revision: "1.0"
templates:
  telemetry_module:
    access: ro
    field_type: Telemetry
    tags: [Monitor, Module]
    scope: { module: true }
includes:
  - page.yaml
"#,
        )
        .unwrap();
        let page_path = dir.path().join("page.yaml");
        std::fs::write(
            &page_path,
            r#"schema: openxcvr.page.v2
kind: page
id: TestTemplatePage
title: T
page_address: lower
fields:
  - name: inherited_all
    template: telemetry_module
    offset: 0
    type: u16be
  - name: explicit_override
    template: telemetry_module
    offset: 2
    type: u16be
    field_type: Informational
    tags: [Module, Custom]
    scope: { lane: 1 }
"#,
        )
        .unwrap();
        let page = load_page_schema(&page_path).expect("load");
        let f0 = &page.fields[0];
        assert_eq!(f0.field_category.as_deref(), Some("Telemetry"));
        assert_eq!(f0.tags, vec!["Monitor", "Module"]);
        assert_eq!(
            f0.scope
                .as_ref()
                .and_then(|s| s.get("module"))
                .and_then(|v| v.as_bool()),
            Some(true)
        );
        let f1 = &page.fields[1];
        assert_eq!(f1.field_category.as_deref(), Some("Informational"));
        assert_eq!(f1.tags, vec!["Monitor", "Module", "Custom"]);
        assert_eq!(
            f1.scope
                .as_ref()
                .and_then(|s| s.get("lane"))
                .and_then(|v| v.as_i64()),
            Some(1)
        );
    }

    #[test]
    fn deserialize_templates_rejects_unknown_field_type() {
        let dir = temp_dir("bad-template-field-type");
        fs::create_dir_all(&dir).unwrap();
        let idx = dir.join("_index.yaml");
        fs::write(
            &idx,
            r#"schema: openxcvr.schema_index.v1
kind: memory_map
spec:
  id: test
  revision: "1.0"
templates:
  bad_tpl:
    access: ro
    field_type: NotARealCategory
includes: []
"#,
        )
        .unwrap();
        let err = validate_index_templates(&idx).unwrap_err().to_string();
        let _ = fs::remove_dir_all(&dir);
        assert!(
            err.contains("unknown field_type") && err.contains("NotARealCategory"),
            "{err}"
        );
    }

    #[test]
    fn inherit_templates_resolves_transitively_through_imported_indexes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base_dir = dir.path().join("base");
        let mid_dir = dir.path().join("mid");
        let leaf_dir = dir.path().join("leaf");
        fs::create_dir_all(&base_dir).unwrap();
        fs::create_dir_all(&mid_dir).unwrap();
        fs::create_dir_all(&leaf_dir).unwrap();

        fs::write(
            base_dir.join("_index.yaml"),
            r#"schema: openxcvr.schema_index.v1
kind: enum_registry
templates:
  shared_tpl:
    field_type: Informational
    tags: [Information]
    access: ro
  overridden_tpl:
    field_type: Informational
    tags: [FromBase]
    access: ro
"#,
        )
        .unwrap();
        fs::write(
            mid_dir.join("_index.yaml"),
            r#"schema: openxcvr.schema_index.v1
kind: enum_registry
imports:
  - ../base/_index.yaml
"#,
        )
        .unwrap();
        fs::write(
            leaf_dir.join("_index.yaml"),
            r#"schema: openxcvr.schema_index.v1
kind: memory_map
imports:
  - ../mid/_index.yaml
templates:
  overridden_tpl:
    field_type: Control
    tags: [FromLeaf]
    access: rw
includes:
  - page.yaml
"#,
        )
        .unwrap();
        let page_path = leaf_dir.join("page.yaml");
        fs::write(
            &page_path,
            r#"schema: openxcvr.page.v1
kind: page
id: TestImportedTemplatePage
title: T
page_address: lower
fields:
  - name: f_shared
    template: shared_tpl
    offset: 0
    type: u8
  - name: f_local_override
    template: overridden_tpl
    offset: 1
    type: u8
"#,
        )
        .unwrap();

        let page = load_page_schema(&page_path).expect("load with imported templates");
        assert_eq!(
            page.fields[0].field_category.as_deref(),
            Some("Informational")
        );
        assert_eq!(page.fields[0].tags, vec!["Information"]);
        assert_eq!(page.fields[0].access, Some(crate::ir::pages::Access::Ro));
        assert_eq!(page.fields[1].field_category.as_deref(), Some("Control"));
        assert_eq!(page.fields[1].tags, vec!["FromLeaf"]);
        assert_eq!(page.fields[1].access, Some(crate::ir::pages::Access::Rw));
    }

    #[test]
    fn inherit_templates_handles_import_cycles_without_infinite_recursion() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a_dir = dir.path().join("a");
        let b_dir = dir.path().join("b");
        fs::create_dir_all(&a_dir).unwrap();
        fs::create_dir_all(&b_dir).unwrap();

        fs::write(
            a_dir.join("_index.yaml"),
            "schema: openxcvr.schema_index.v1\nkind: memory_map\nimports:\n  - ../b/_index.yaml\n",
        )
        .unwrap();
        fs::write(
            b_dir.join("_index.yaml"),
            "schema: openxcvr.schema_index.v1\nkind: memory_map\nimports:\n  - ../a/_index.yaml\n",
        )
        .unwrap();
        let page_path = a_dir.join("page.yaml");
        fs::write(
            &page_path,
            r#"schema: openxcvr.page.v1
kind: page
id: CyclePage
title: T
page_address: lower
fields:
  - name: f
    template: nonexistent
    offset: 0
    type: u8
"#,
        )
        .unwrap();

        let err = load_page_schema(&page_path).expect_err("unknown template in cycle must fail");
        assert!(
            format!("{err:#}").contains("unknown template \"nonexistent\""),
            "{err:#}"
        );
    }
}
