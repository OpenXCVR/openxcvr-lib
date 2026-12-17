//! Pure page-catalog location metadata and spec-family definitions.
//!
//! Lives under `ir/` so `presence`, `lower`, `validator`, `emitters`, and
//! `dispatch` share one zero-I/O representation without layer cycles.

use std::collections::BTreeMap;

use crate::ir::pages::PageSchema;
use crate::ir::version::{Family, Rev};

/// Page-level catalog facts derived from a loaded [`PageSchema`] (zero disk I/O):
/// banking presence, SFF-8472 `page_select` byte, and source file path for
/// diagnostics and namespace resolution.
#[derive(Debug, Clone, Default)]
pub struct CatalogPageInfo {
    pub banked: bool,
    pub page_select: Option<u8>,
    /// Root schema file path, when known — presence generation errors name
    /// it alongside the field and reference.
    pub path: Option<String>,
}

/// Build [`CatalogPageInfo`] directly from already-parsed [`PageSchema`] values
/// without re-reading YAML files from disk.
pub fn catalog_info_from_pages(pages: &[PageSchema]) -> BTreeMap<String, CatalogPageInfo> {
    let mut map = BTreeMap::new();
    for page in pages {
        map.insert(
            page.id.clone(),
            CatalogPageInfo {
                banked: page.is_banked(),
                page_select: page.page_select_byte(),
                path: page.source_path.as_ref().map(|p| p.display().to_string()),
            },
        );
    }
    map
}

/// Spec identity for catalog emission. Revision domains and constant names
/// derive directly from [`crate::ir::version::Family::revs`] and
/// [`Rev::core_const_name`] instead of duplicating per-family revision tables.
pub struct SpecFamily {
    pub spec: &'static str,
    /// Modeled revision-domain family in `ir::version`.
    pub family: Family,
    /// Rust constant fragments for the family, e.g. `Family::Cmis`.
    pub family_const: &'static str,
}

pub const SPEC_FAMILIES: &[SpecFamily] = &[
    SpecFamily {
        spec: "cmis",
        family: Family::Cmis,
        family_const: "Family::Cmis",
    },
    SpecFamily {
        spec: "sff-8636",
        family: Family::Sff8636,
        family_const: "Family::Sff8636",
    },
    SpecFamily {
        spec: "sff-8472",
        family: Family::Sff8472,
        family_const: "Family::Sff8472",
    },
];

impl SpecFamily {
    /// The family's canonical revision domain from `ir::version::Family::revs`.
    pub fn rev_domain(&self) -> &'static [Rev] {
        self.family.revs()
    }

    /// Single-revision families have no span model: every field emits one
    /// unbounded row (no since/until boundaries are observable).
    pub fn single_rev(&self) -> bool {
        self.rev_domain().len() <= 1
    }

    /// Look up the revision matching `(major, minor)` in this family's domain.
    pub fn find_rev(&self, major: u8, minor: u8) -> Option<Rev> {
        self.rev_domain()
            .iter()
            .copied()
            .find(|rev| rev.parts() == (major, minor))
    }

    /// Render a revision in this family as a Rust `openxcvr_core::Rev` expression.
    pub fn rust_rev_expr(&self, rev: Rev) -> String {
        if let Some(constant) = rev.core_const_name() {
            constant.to_string()
        } else {
            let (major, minor) = rev.parts();
            format!(
                "Rev {{ family: {}, major: {major}, minor: {minor} }}",
                self.family_const
            )
        }
    }
}

pub fn spec_family(spec: &str) -> Option<&'static SpecFamily> {
    SPEC_FAMILIES.iter().find(|f| f.spec == spec)
}

/// One page's resolved location facts.
#[derive(Clone)]
pub(crate) struct PageLocation {
    pub schema: PageSchema,
    pub address: u8,
    pub page: u8,
    pub banked: bool,
}

pub(crate) fn page_location(
    schema: &PageSchema,
    spec: &str,
    info: &BTreeMap<String, CatalogPageInfo>,
) -> Result<PageLocation, String> {
    let page_info = info.get(&schema.id);
    let page_select = page_info
        .and_then(|i| i.page_select)
        .or_else(|| schema.page_select_byte());
    let (address, page) = match (spec, schema.page_address.trim()) {
        ("sff-8472", "A0h") => (0x50u8, 0u8),
        ("sff-8472", "A2h") => (0x51u8, page_select.unwrap_or(0)),
        (_, "lower") => (0x50u8, 0u8),
        _ => {
            let hex = schema
                .page_address
                .trim()
                .strip_suffix('h')
                .and_then(|digits| u8::from_str_radix(digits, 16).ok())
                .ok_or_else(|| {
                    format!(
                        "unmapped page_address {:?} for spec {spec}",
                        schema.page_address
                    )
                })?;
            (0x50u8, hex)
        }
    };
    Ok(PageLocation {
        schema: schema.clone(),
        address,
        page,
        banked: page_info.is_some_and(|i| i.banked) || schema.is_banked(),
    })
}

/// Build the page locations for a spec's schemas.
pub(crate) fn page_locations(
    schemas: &[PageSchema],
    spec: &str,
    info: &BTreeMap<String, CatalogPageInfo>,
) -> Result<Vec<PageLocation>, String> {
    schemas
        .iter()
        .map(|schema| page_location(schema, spec, info))
        .collect()
}
