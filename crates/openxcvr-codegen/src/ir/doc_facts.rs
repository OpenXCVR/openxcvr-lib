//! Shared schema-recorded documentation metadata facts (`ir::doc_facts`).
//!
//! Extracts recorded metadata straight off `PageField`, `EnumSchema`,
//! `EnumEntry`, and `SpecRef` once for all documentation and annotation
//! targets (Rust rustdoc in `emitters/rust/field_docs.rs`, Markdown reference
//! docs in `emitters/markdown/`, and OpenAPI/JSON Schema annotations in
//! `emitters/openapi/`).
//!
//! Every fact here is strictly schema-recorded: nothing is inferred from
//! names, types, or one revision's citation. Strictly DAG-clean: depends only
//! on `crate::ir::*`.

use crate::ir::enums::{EnumEntry, EnumSchema};
use crate::ir::pages::{PageField, SpecRef};
use crate::ir::version::{family_revs_for_spec, Rev, RevSpec};

/// Render a raw YAML scalar for inline documentation text.
pub fn yaml_scalar(v: &serde_norway::Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_string();
    }
    if let Some(b) = v.as_bool() {
        return b.to_string();
    }
    if let Some(n) = v.as_u64() {
        return n.to_string();
    }
    if let Some(n) = v.as_i64() {
        return n.to_string();
    }
    if let Some(f) = v.as_f64() {
        return format!("{f}");
    }
    format!("{v:?}")
}

/// Render a YAML sequence of scalars (`[141, 142]` → `141, 142`).
pub fn yaml_scalar_seq(v: &serde_norway::Value) -> Option<String> {
    let seq = v.as_sequence()?;
    Some(seq.iter().map(yaml_scalar).collect::<Vec<_>>().join(", "))
}

/// Recorded description text, trimmed, if non-empty. A recorded but
/// whitespace-only description counts as not recorded; nothing substitutes.
pub fn recorded_description(description: Option<&str>) -> Option<&str> {
    description.map(str::trim).filter(|d| !d.is_empty())
}

/// One recorded erratum entry from `spec.errata`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErratumFact {
    /// Mapping form `{ revision, source }`.
    Mapped { revision: String, source: String },
    /// Plain scalar form.
    Plain(String),
}

/// Extract one recorded erratum from a raw YAML value.
pub fn extract_erratum(value: &serde_norway::Value) -> ErratumFact {
    if let Some(map) = value.as_mapping() {
        let revision = map.get("revision").map(yaml_scalar).unwrap_or_default();
        let source = map.get("source").map(yaml_scalar).unwrap_or_default();
        ErratumFact::Mapped { revision, source }
    } else {
        ErratumFact::Plain(yaml_scalar(value))
    }
}

/// Recorded specification identity (`spec:` block).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecFact<'a> {
    pub id: &'a str,
    pub revision: Option<&'a str>,
    pub errata: Vec<ErratumFact>,
}

/// Extract recorded spec identity and errata from a [`SpecRef`].
pub fn extract_spec_fact(spec: &SpecRef) -> SpecFact<'_> {
    SpecFact {
        id: spec.id.as_str(),
        revision: spec.revision.as_deref(),
        errata: spec.errata.iter().map(extract_erratum).collect(),
    }
}

/// Recorded provenance metadata extracted from a YAML `provenance:` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProvenanceFact {
    /// Ordered `(key, rendered_value)` pairs from a YAML mapping (sequence
    /// values joined with `", "`).
    Mapping(Vec<(String, String)>),
    /// Plain-string or non-mapping provenance value.
    Scalar(String),
}

impl ProvenanceFact {
    /// Extract the recorded `quote` value from a mapping provenance block, if present.
    pub fn quote(&self) -> Option<&str> {
        match self {
            ProvenanceFact::Mapping(entries) => entries
                .iter()
                .find(|(k, _)| k == "quote")
                .map(|(_, v)| v.as_str()),
            ProvenanceFact::Scalar(_) => None,
        }
    }

    /// Mapping entries excluding `quote`, preserving recorded key order.
    pub fn entries_without_quote(&self) -> Vec<(&str, &str)> {
        match self {
            ProvenanceFact::Mapping(entries) => entries
                .iter()
                .filter(|(k, _)| k != "quote")
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect(),
            ProvenanceFact::Scalar(_) => Vec::new(),
        }
    }
}

/// Extract a [`ProvenanceFact`] from a recorded YAML provenance value.
pub fn extract_provenance(value: &serde_norway::Value) -> ProvenanceFact {
    if let Some(map) = value.as_mapping() {
        let entries = map
            .iter()
            .map(|(k, v)| {
                let key = yaml_scalar(k);
                let rendered = if v.is_sequence() {
                    yaml_scalar_seq(v).unwrap_or_else(|| yaml_scalar(v))
                } else {
                    yaml_scalar(v)
                };
                (key, rendered)
            })
            .collect();
        ProvenanceFact::Mapping(entries)
    } else {
        ProvenanceFact::Scalar(yaml_scalar(value))
    }
}

/// Recorded documentation facts extracted from a resolved [`PageField`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDocFacts<'a> {
    pub description: Option<&'a str>,
    /// Explicit field `unit` or string `encoding.unit` (never `lsb_units`).
    /// Shared by Rust rustdoc and OpenAPI `x-openxcvr-unit`.
    pub recorded_unit: Option<String>,
    /// Markdown table unit cell: field `unit`, else `encoding.markdown_unit()`.
    pub markdown_unit: Option<String>,
    /// Recorded `encoding.lsb_units` scaling metadata, kept separate from units.
    pub lsb_units: Option<&'a str>,
    pub since: Option<Rev>,
    pub until: Option<Rev>,
    pub provenance: Option<ProvenanceFact>,
}

impl FieldDocFacts<'_> {
    /// Recorded `since` / `until` phrases (`["since 4.0", "until 5.2"]`).
    pub fn bounds_phrases(&self) -> Vec<String> {
        format_rev_bounds(self.since.map(Rev::as_str), self.until.map(Rev::as_str))
    }
}

/// Extract all schema-recorded documentation facts from a [`PageField`].
pub fn extract_field_doc_facts(field: &PageField) -> FieldDocFacts<'_> {
    let recorded_unit = field.unit.clone().or_else(|| {
        field
            .encoding
            .as_ref()
            .and_then(|e| e.unit_string())
            .map(str::to_string)
    });
    let markdown_unit = field.unit.clone().or_else(|| {
        field
            .encoding
            .as_ref()
            .and_then(|e| e.markdown_unit())
            .map(str::to_string)
    });
    let lsb_units = field.encoding.as_ref().and_then(|e| e.lsb_units_display());
    FieldDocFacts {
        description: recorded_description(field.description.as_deref()),
        recorded_unit,
        markdown_unit,
        lsb_units,
        since: field.since,
        until: field.until,
        provenance: field.provenance.as_ref().map(extract_provenance),
    }
}

/// Recorded documentation facts extracted from one [`EnumEntry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumEntryDocFacts<'a> {
    pub description: Option<&'a str>,
    pub since: Option<&'a RevSpec>,
    pub until: Option<&'a RevSpec>,
}

impl EnumEntryDocFacts<'_> {
    /// Recorded `since` / `until` phrases (`["since 4.0", "until 5.2"]`).
    pub fn bounds_phrases(&self) -> Vec<String> {
        format_rev_bounds(
            self.since.map(RevSpec::as_str),
            self.until.map(RevSpec::as_str),
        )
    }
}

/// Extract recorded documentation facts from an [`EnumEntry`].
pub fn extract_enum_entry_doc_facts(entry: &EnumEntry) -> EnumEntryDocFacts<'_> {
    EnumEntryDocFacts {
        description: recorded_description(entry.description.as_deref()),
        since: entry.since.as_ref(),
        until: entry.until.as_ref(),
    }
}

/// Format recorded `(since, until)` revision strings into `["since ...", "until ..."]`.
pub fn format_rev_bounds(since: Option<&str>, until: Option<&str>) -> Vec<String> {
    [
        since.map(|v| format!("since {v}")),
        until.map(|v| format!("until {v}")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The recorded revision-applicability statement for an enum schema, plus the
/// entries whose `since`/`until` windows it summarizes. Shared verbatim by
/// Markdown reference, Rust rustdoc, and OpenAPI annotations.
///
/// Unannotated enums keep the canonical-catalog disclosure: revision is not
/// modeled for them, and nothing implies the enum applies to every revision.
pub fn enum_revision_applicability(schema: &EnumSchema) -> (String, Vec<&EnumEntry>) {
    let annotated: Vec<&EnumEntry> = schema
        .entries
        .iter()
        .filter(|e| e.since.is_some() || e.until.is_some())
        .collect();
    if annotated.is_empty() {
        (
            "Revision applicability: not modeled — this enum is a canonical catalog, not a \
             revision-qualified contract; the enum IR carries no revision metadata, and \
             revision annotations in the source schema are not interpreted"
                .to_string(),
            annotated,
        )
    } else {
        let domain_revs = family_revs_for_spec(schema.spec.as_ref().map(|s| s.id.as_str()));
        let domain = domain_revs
            .iter()
            .map(|r| r.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let family = match schema.spec.as_ref().map(|s| s.id.as_str()) {
            Some("sff-8636") => "SFF-8636",
            Some("sff-8472") => "SFF-8472",
            _ => "CMIS",
        };
        (
            format!(
                "Revision applicability: revision-qualified — entry revision windows are \
                 interpreted within the known {family} family domain ({domain}); entries without a \
                 window apply throughout that domain only, never outside it"
            ),
            annotated,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provenance_extracts_quote_and_preserves_order() {
        let v: serde_norway::Value = serde_norway::from_str(
            "section: '§ 8.2.1'\npdf_pages: [141, 142]\nquote: 'Exact text.'",
        )
        .unwrap();
        let fact = extract_provenance(&v);
        assert_eq!(fact.quote(), Some("Exact text."));
        assert_eq!(
            fact.entries_without_quote(),
            vec![("section", "§ 8.2.1"), ("pdf_pages", "141, 142")]
        );
    }

    #[test]
    fn erratum_extracts_mapped_and_plain_forms() {
        let mapped: serde_norway::Value =
            serde_norway::from_str("{ revision: '5.3', source: 'errata-1' }").unwrap();
        assert_eq!(
            extract_erratum(&mapped),
            ErratumFact::Mapped {
                revision: "5.3".into(),
                source: "errata-1".into(),
            }
        );
        let plain: serde_norway::Value = serde_norway::from_str("'errata-2'").unwrap();
        assert_eq!(
            extract_erratum(&plain),
            ErratumFact::Plain("errata-2".into())
        );
    }

    #[test]
    fn recorded_description_trims_and_ignores_blank() {
        assert_eq!(recorded_description(Some("  hello  ")), Some("hello"));
        assert_eq!(recorded_description(Some("   \n\t  ")), None);
        assert_eq!(recorded_description(None), None);
    }
}
