//! Unified vocabulary and area documents (`schemas/unified/`).
//!
//! Unknown keys are rejected on every struct (`deny_unknown_fields`): a
//! misspelled concept key fails naming that key. Structural rules (which
//! keys a kind requires, name shape, declared references) stay with
//! `tools/validate-schemas.py` and the binding checks; this module only
//! carries the grammar.

use std::{collections::BTreeMap, path::PathBuf};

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
    /// The concepts describe writes, not a callable area of read results.
    #[serde(default)]
    pub plan_only: bool,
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
    #[serde(default)]
    pub compliance_tables: Vec<ComplianceTable>,
}

/// A published compliance table, bound only at the editions actually checked.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComplianceTable {
    pub spec: String,
    pub revisions: Vec<String>,
    pub page: String,
    pub namespace: String,
    /// Provenance for passive access to the complete source and selector bytes.
    pub passive: String,
    pub sources: Vec<ComplianceSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComplianceSource {
    pub byte: u8,
    #[serde(default)]
    pub bits: BTreeMap<u8, ComplianceName>,
    pub enum_ref: Option<String>,
    /// An empty list is unconditional; otherwise any matching selector admits the source.
    #[serde(default)]
    pub when: Vec<ComplianceTest>,
    /// A supplied image can contain bytes not directly addressable on a transport.
    pub direct_when: Option<ComplianceTest>,
    pub qualifier: Option<ComplianceTest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum ComplianceName {
    Plain(String),
    /// Names keyed by the masked wire value; unassigned values get no name.
    Qualified(BTreeMap<u8, String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComplianceTest {
    pub page: Option<String>,
    pub byte: u8,
    pub mask: u8,
    #[serde(default)]
    pub equals: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComplianceByte {
    pub address: u8,
    pub page: u8,
    pub byte: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedComplianceSource {
    pub at: ComplianceByte,
    pub namespace: String,
    pub bits: BTreeMap<u8, ComplianceName>,
    pub names: Vec<(u8, String)>,
    pub when: Vec<ResolvedComplianceTest>,
    pub direct_when: Option<ResolvedComplianceTest>,
    pub qualifier: Option<ResolvedComplianceTest>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedComplianceTest {
    pub at: ComplianceByte,
    pub mask: u8,
    pub equals: u8,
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
    /// Caller-executed control operation; absent for record-only control concepts.
    pub plan: Option<ControlPlanCall>,
    /// Live readings concept evaluated by a health record.
    #[serde(default)]
    pub reading: Option<String>,
    pub description: String,
    /// A separate callable area in the same schema file.
    pub area: Option<String>,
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

/// The single-exchange planner and its fixed argument shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlPlanCall {
    TxDisable,
    LowPower,
    Reset,
}

impl ControlPlanCall {
    pub fn method(self) -> &'static str {
        match self {
            Self::TxDisable => "plan_tx_disable",
            Self::LowPower => "plan_low_power",
            Self::Reset => "plan_reset",
        }
    }
}

impl UnifiedModel {
    pub fn control_plans(&self) -> impl Iterator<Item = (&UnifiedConcept, ControlPlanCall)> {
        self.areas
            .iter()
            .flat_map(|area| &area.concepts)
            .filter_map(|concept| concept.plan.map(|call| (concept, call)))
    }

    /// Callable areas, paired with whether they have a direct C export.
    /// Plan-only areas never publish a passive call. Empty vocabulary areas retain their wrapper placeholders. An area
    /// populated exclusively by selector-acquired concepts has no passive call.
    pub(crate) fn area_calls(&self) -> impl Iterator<Item = (&UnifiedArea, bool)> {
        let mut passive = BTreeMap::new();
        for binding in self
            .families
            .iter()
            .flat_map(|family| &family.revisions)
            .flat_map(|revision| &revision.bindings)
        {
            *passive.entry(binding.concept.as_str()).or_insert(false) |=
                !binding.selector_acquisition;
        }
        self.vocabulary.areas.iter().filter_map(move |area| {
            if area.plan_only {
                return None;
            }
            let mut concepts = self
                .areas
                .iter()
                .filter(|doc| doc.area == area.name)
                .flat_map(|doc| &doc.concepts)
                .peekable();
            if concepts.peek().is_none() {
                return Some((area, false));
            }
            concepts
                .any(|c| !selector_only(c, &c.name, &passive))
                .then_some((area, true))
        })
    }
}

fn selector_only(concept: &UnifiedConcept, path: &str, passive: &BTreeMap<&str, bool>) -> bool {
    match passive.get(path) {
        Some(has_passive_binding) => !has_passive_binding,
        // Record members have independent bindings. Unbound leaves may be
        // supplied by a special decoder (e.g. passive VDM) or derived.
        None => concept.members.as_ref().is_some_and(|members| {
            !members.is_empty()
                && members.iter().all(|member| {
                    selector_only(member, &format!("{path}.{}", member.name), passive)
                })
        }),
    }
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
    /// Typed family revision.
    pub rev: crate::ir::version::Rev,
    /// Bindings in force at this revision, ordered by concept, role, page, field.
    pub bindings: Vec<ResolvedBinding>,
    /// Declaration sources in published table and byte order.
    pub compliance: Vec<ResolvedComplianceSource>,
    /// Whether the raw CMIS VDM advertisement field exists at this edition.
    pub has_vdm_advertisement: bool,
}

impl RevisionSurface {
    pub const fn major(&self) -> u8 {
        self.rev.parts().0
    }

    pub const fn minor(&self) -> u8 {
        self.rev.parts().1
    }
}

/// An interpretation-specific LSB of a unified binding over a raw scalar,
/// exact in the base unit after its SI prefix. The family catalog's 32-bit
/// `ScaledLsb` cannot hold scales such as `0.05 nm` (1/20_000_000_000 m), so
/// only the binding carries this 64-bit rational; no catalog row reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmittedBindingLsb {
    pub num: u64,
    pub den: u64,
    pub unit: &'static str,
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
    /// Fixed result lane when the binding projects one scalar source.
    pub project_lane: Option<u16>,
    /// Exact index of a non-lane source dimension, if selected.
    pub instance: Option<crate::ir::pages::BindingInstance>,
    /// Requires unique advertisement among this concept's sources.
    pub alternative: bool,
    /// The catalog row requires a settled selector acquisition, not a direct read.
    pub selector_acquisition: bool,
    /// Binding-only advertisement, independent of the raw catalog row.
    pub presence: crate::ir::presence::EmittedPresence,
    /// Optional LSB of an interpretation of a raw scalar, exact in its base
    /// unit after the SI prefix (64-bit, unlike the catalog row's 32-bit one).
    pub lsb: Option<EmittedBindingLsb>,
    /// Scalar codes that do not denote an exact value.
    pub omit_raw: Vec<u64>,
    /// Storage octet that does not denote an exact value, compared before the
    /// subfield mask. `None` when the binding has no such exclusion.
    pub omit_storage_byte: Option<u8>,
    /// Added to the raw code of a direct count; zero when none is declared.
    pub count_offset: u32,
    /// CMIS single-mode length conversion, when this direct binding declares one.
    pub cmis_smf: Option<ResolvedCmisSmf>,
    /// Positive observations combined to form a supplied enumeration.
    pub evidence: Vec<ResolvedEvidence>,
    /// Entries of a field-level `enum_ref` or `enum_inline`, resolved at this revision.
    pub entries: Vec<ResolvedEnumEntry>,
    /// `variants.discriminator.field` when the field has a variants block.
    pub discriminator: Option<String>,
    /// Variant cases in schema order. Enumeration entries live on the case
    /// that decodes them, not on [`ResolvedBinding::entries`].
    pub variants: Vec<ResolvedVariantCase>,
}

/// Edition-specific CMIS single-mode factors, in selector order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCmisSmf {
    /// Metre factor for selectors `0..factors_m.len()`. Later selectors are reserved
    /// unless [`ResolvedCmisSmf::extension`] covers selector 3.
    pub factors_m: Vec<u32>,
    /// Selector 3's later row. Absent when that selector is reserved.
    pub extension: Option<ResolvedCmisSmfExtension>,
}

/// The named extension row and its four metre factors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCmisSmfExtension {
    /// Page schema id of the extension row.
    pub page_id: String,
    /// Catalog field name. The address stays in the catalog.
    pub field: String,
    /// Metre factors for the extension field's four codes.
    pub factors_m: Vec<u32>,
}

/// A validated positive claim and its passive prerequisites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEvidence {
    pub rule: crate::ir::pages::EnumerationEvidence,
    pub condition: crate::ir::presence::EmittedPresence,
}

/// One `variants.cases` entry at one revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedVariantCase {
    /// Validated discriminator code. Native YAML booleans lower to 0 or 1.
    pub when: u64,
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
