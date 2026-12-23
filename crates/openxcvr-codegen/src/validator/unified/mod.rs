mod bindings;
mod compliance;
mod surface;
mod vocabulary;

use std::collections::BTreeMap;

use anyhow::bail;

use crate::ir::catalog::CatalogPageInfo;
use crate::ir::enums::{EnumEntry, EnumSchema};
use crate::ir::pages::{BindingInstance, EnumNameBefore, PageSchema};
use crate::ir::presence::EmittedPresence;
use crate::ir::unified::{
    EmittedBindingLsb, ResolvedCmisSmf, ResolvedEvidence, UnifiedConcept, UnifiedModel,
};
use crate::ir::version::{applicable_revs_for_entry, Rev};
use crate::parser::unified::UnifiedSchemas;

/// One family's pages, enumerations and catalog facts for
/// [`validate_unified_bindings`].
pub struct UnifiedFamilyInput<'a> {
    pub spec: &'a str,
    pub pages: &'a [PageSchema],
    pub enums: &'a [EnumSchema],
    pub catalog_info: &'a BTreeMap<String, CatalogPageInfo>,
}

/// Reject unified bindings the generator cannot prove, as one build failure.
///
/// Every violation is collected and returned together, sorted. Each message
/// names the family, the page id, the field and the concept. A failure about
/// one revision or one lane names that revision or lane too.
///
/// Field facts come from [`crate::lower::derive_rows`]. `provides` is read from
/// the page field whose name at the row's first covered family revision is the
/// row name (`renamed_from` / `aliased_to` included).
///
/// # Scale entries
///
/// A row providing the `scale` role is read through its enumeration, one
/// entry at a time. Inline entries are decoded into [`EnumEntry`] the same way
/// [`validate_inline_enums`](super::validate_inline_enums) does, including
/// entries carried on variant cases. An entry carries the scale when it has
/// `factor`. `unified: none` is the explicit statement that the entry has no
/// factor, and that entry is accepted without one. Any other entry — a unified
/// value with no factor, or an entry that says nothing — is a build failure.
/// Validate unified vocabulary and area document structure independently of
/// ABI code assignment and family bindings.
pub fn validate_unified_schemas_structure(unified: &UnifiedSchemas) -> anyhow::Result<()> {
    let mut failures = Vec::new();
    vocabulary::validate_unified_structure(unified, &mut failures);
    failures.sort();
    failures.dedup();
    if failures.is_empty() {
        Ok(())
    } else {
        bail!(
            "unified structure validation failed with {} error(s):\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}

pub fn validate_unified_bindings(
    unified: &UnifiedSchemas,
    families: &[UnifiedFamilyInput<'_>],
) -> anyhow::Result<UnifiedModel> {
    let mut failures = Vec::new();
    vocabulary::validate_unified_codes(unified, &mut failures);
    let concepts = vocabulary::index_concepts(unified, &mut failures);
    vocabulary::validate_health_records(unified, &mut failures);
    vocabulary::validate_control_plans(unified, &mut failures);
    vocabulary::validate_compliance_table_headers(unified, &mut failures);

    let mut surfaces = Vec::new();
    for family in families {
        if let Some(surface) = bindings::validate_family(unified, &concepts, family, &mut failures)
        {
            surfaces.push(surface);
        }
    }
    failures.sort();
    failures.dedup();
    if failures.is_empty() {
        Ok(UnifiedModel {
            vocabulary: unified.vocabulary.clone(),
            areas: unified.areas.clone(),
            families: surfaces,
        })
    } else {
        bail!(
            "unified binding validation failed with {} error(s):\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}

pub(super) struct FamilyCtx<'a> {
    pub spec: &'a str,
    pub unified: &'a UnifiedSchemas,
    pub concepts: &'a BTreeMap<String, &'a UnifiedConcept>,
    pub enums: &'a [EnumSchema],
    pub revisions: &'a [Rev],
}

pub(super) struct Accepted<'a> {
    pub full_name: &'a str,
    pub concept: &'a UnifiedConcept,
    pub role: Option<&'a str>,
}

pub(super) struct BoundRow {
    pub page_id: String,
    /// Schema field name (`PageField::name`), used to find the field again.
    pub schema_name: String,
    /// Catalog row name for this span: the field name at the revisions it covers.
    pub row_name: String,
    pub field: String,
    pub concept: String,
    pub role: Option<String>,
    pub since: Option<Rev>,
    pub until: Option<Rev>,
    pub presence: EmittedPresence,
    pub selector_acquisition: bool,
    pub alternative: bool,
    pub project_lane: Option<u16>,
    pub instance: Option<BindingInstance>,
    pub lsb: Option<EmittedBindingLsb>,
    pub omit_raw: Vec<u64>,
    pub omit_storage_byte: Option<u8>,
    pub count_offset: u32,
    pub cmis_smf: Option<ResolvedCmisSmf>,
    pub enum_name_before: Option<EnumNameBefore>,
    pub evidence: Vec<(Rev, ResolvedEvidence)>,
    pub lanes: Option<(i64, i64)>,
}

pub(super) enum Lane {
    All,
    Index(i64),
}

pub(super) fn span_covers(since: Option<Rev>, until: Option<Rev>, rev: Rev) -> bool {
    since.is_none_or(|start| start <= rev) && until.is_none_or(|end| rev < end)
}

/// `None` keeps every entry (a row whose span covers no family revision).
/// A revision keeps the entry when [`applicable_revs_for_entry`] says so.
pub(super) fn entry_applies(entry: &EnumEntry, rev: Option<Rev>) -> bool {
    match rev {
        None => true,
        Some(rev) => applicable_revs_for_entry(entry, &[rev]).contains(&rev),
    }
}
