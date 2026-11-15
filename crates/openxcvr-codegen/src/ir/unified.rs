//! Unified vocabulary and area documents (`schemas/unified/`).
//!
//! Unknown keys are rejected on every struct (`deny_unknown_fields`): a
//! misspelled concept key fails naming that key. Structural rules (which
//! keys a kind requires, name shape, declared references) stay with
//! `tools/validate-schemas.py` and the binding checks; this module only
//! carries the grammar.

use std::path::PathBuf;

use serde::Deserialize;

/// One file a unified emitter returns. `path` is relative to `--out`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifiedFile {
    /// Path relative to the generator `--out` directory.
    pub path: PathBuf,
    /// File contents.
    pub contents: String,
}

/// `schemas/unified/vocabulary.yaml` (`openxcvr.unified_vocabulary.v1`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedVocabulary {
    pub schema: String,
    pub kind: String,
    pub id: String,
    pub title: String,
    pub units: Vec<UnifiedUnit>,
    pub operations: Vec<UnifiedOperation>,
    pub enumerations: Vec<UnifiedEnumeration>,
    pub areas: Vec<UnifiedArea>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedUnit {
    pub name: String,
    pub dimension: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedOperation {
    pub name: String,
    pub roles: Vec<String>,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedEnumeration {
    pub name: String,
    pub description: String,
    pub values: Vec<UnifiedEnumerationValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedEnumerationValue {
    pub name: String,
    /// Stable positive ABI code. Invalid/missing inputs are diagnosed by the validator.
    #[serde(default, deserialize_with = "deserialize_code")]
    pub code: Option<i32>,
    pub description: String,
}

/// An area declared by the vocabulary (`name`, `call`, `description`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedArea {
    pub name: String,
    /// Stable positive ABI code. Invalid/missing inputs are diagnosed by the validator.
    #[serde(default, deserialize_with = "deserialize_code")]
    pub code: Option<i32>,
    pub call: String,
    pub description: String,
}

/// One area file (`openxcvr.unified_area.v1`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedAreaDocument {
    pub schema: String,
    pub kind: String,
    pub area: String,
    pub concepts: Vec<UnifiedConcept>,
}

/// A concept, or a record member (members omit `cardinality` and are never
/// themselves records). Optional keys stay `None` when the document omits
/// them — absence is not a default.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedConcept {
    pub name: String,
    /// Stable positive ABI code. Invalid/missing inputs are diagnosed by the validator.
    #[serde(default, deserialize_with = "deserialize_code")]
    pub code: Option<i32>,
    #[serde(default)]
    pub cardinality: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub enumeration: Option<String>,
    #[serde(default)]
    pub members: Option<Vec<UnifiedConcept>>,
    #[serde(default)]
    pub list: Option<bool>,
    #[serde(default)]
    pub composite: Option<UnifiedComposite>,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedComposite {
    pub operation: String,
    pub roles: Vec<String>,
}

/// Language-neutral unified surface, built by the validator from the rows it
/// checked. Emitters read this; they do not re-derive bindings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifiedModel {
    /// The vocabulary document the bindings were checked against.
    pub vocabulary: UnifiedVocabulary,
    /// Area documents, in path order, whose concepts were indexed.
    pub areas: Vec<UnifiedAreaDocument>,
    /// One entry per family that was checked, in the order given to the validator.
    pub families: Vec<FamilySurface>,
}

/// Bindings in force for one family, one revision table per known revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FamilySurface {
    /// Family spec id (`cmis`, `sff-8636`, `sff-8472`).
    pub spec: String,
    /// Every revision in the family's domain, including revisions with no bindings.
    pub revisions: Vec<RevisionSurface>,
}

/// Bindings whose span covers one family revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionSurface {
    /// Major number of the family revision.
    pub major: u8,
    /// Minor number of the family revision.
    pub minor: u8,
    /// Bindings in force at this revision, ordered by concept, role, page, field.
    pub bindings: Vec<ResolvedBinding>,
}

/// One concept binding at one revision, with the enumeration entries and
/// variant cases resolved for that revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedBinding {
    /// Concept full name (`date_code.year`).
    pub concept: String,
    /// Operand role when the binding is composite; absent for a direct binding.
    pub role: Option<String>,
    /// Page schema id of the family field.
    pub page_id: String,
    /// Catalog row name of the field at this revision.
    pub field: String,
    /// Entries of a field-level `enum_ref` or `enum_inline`, resolved at this revision.
    pub entries: Vec<ResolvedEnumEntry>,
    /// `variants.discriminator.field` when the field has a variants block.
    pub discriminator: Option<String>,
    /// Variant cases in schema order. Enumeration entries live on the case
    /// that decodes them, not on [`ResolvedBinding::entries`].
    pub variants: Vec<ResolvedVariantCase>,
}

/// One `variants.cases` entry at one revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedVariantCase {
    /// Discriminator value from `when.value`, rendered as a decimal or string.
    pub when: String,
    /// `enum_ref` on the case, when the case names one.
    pub enum_ref: Option<String>,
    /// Entries the case decodes, resolved at this revision. Empty when the
    /// case does not decode through an enumeration.
    pub entries: Vec<ResolvedEnumEntry>,
}

/// One family enumeration entry after revision filtering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEnumEntry {
    /// Entry name in the family enumeration.
    pub name: String,
    /// Raw code or inclusive range.
    pub value: ResolvedEntryValue,
    /// `None` when the entry omits `unified`. [`ResolvedCounterpart::None`]
    /// is the explicit `unified: none`.
    pub unified: Option<ResolvedCounterpart>,
    /// `factor` on a scale operand's entry.
    pub factor: Option<ResolvedFactor>,
}

/// A family enumeration code, kept as declared (single or inclusive range).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedEntryValue {
    /// One code.
    Single(u64),
    /// Inclusive range, as declared.
    Range { start: u64, end: u64 },
}

/// What `unified:` says on a family enumeration entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedCounterpart {
    /// `unified: none`.
    None,
    /// `unified: <value>`.
    Value(String),
}

/// A scale `factor`. Integers stay decimal; every other finite or non-finite
/// value is its IEEE-754 bits so the model stays ordered and comparable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedFactor {
    /// A finite integral factor.
    Integer(i64),
    /// [`f64::to_bits`] of any other factor.
    Bits(u64),
}

// Keep malformed codes in the model as absent so validation can name the item,
// rather than reporting only a YAML line or truncating an out-of-range integer.
fn deserialize_code<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<i32>, D::Error> {
    let value = serde_norway::Value::deserialize(deserializer)?;
    Ok(value.as_i64().and_then(|code| i32::try_from(code).ok()))
}
