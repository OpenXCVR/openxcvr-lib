pub mod dump_ir;
mod enums;
mod pages;
pub mod structural;
mod unified;
mod vocabulary;

pub use dump_ir::{build_ir_dump, dump_ir_json, IrDump};

pub use enums::{validate_enums, validate_inline_enums, validate_page_enum_refs};
pub(crate) use pages::validate_checked_c_owner;
pub use pages::{validate_pages, validate_volatility};
pub use structural::{
    check_draft_markers, parse_volatility_flags, validate_bank_limits, validate_import_cycles,
    validate_interpretation_provenance, validate_page_checksums, validate_page_offsets,
    validate_template_read_effects, validate_volatility_structure, StructuralOptions,
    StructuralReport, CONFORMANCE_RECEIPT_FAMILIES, DRAFT_MARKERS, VOLATILITY_FAMILIES,
};
pub use unified::{
    validate_unified_bindings, validate_unified_schemas_structure, UnifiedFamilyInput,
};
pub use vocabulary::{validate_schema_vocabulary, SchemaCensus};

use std::path::Path;

use anyhow::{ensure, Context, Result};

use crate::{
    ir::catalog::{catalog_info_from_pages, SPEC_FAMILIES},
    parser::unified::load_unified_schemas,
    presence,
};

impl SchemaCensus {
    /// Validate loaded IR without entering any output or emission path.
    pub fn validate_ir(&self, root: &Path) -> Result<()> {
        if !self.enums.is_empty() {
            validate_enums(&self.enums)?;
        }
        let pages: Vec<_> = self.pages.iter().map(|(_, page)| page.clone()).collect();
        for (path, page) in &self.pages {
            validate_checked_c_owner(page, presence::namespace_of(root, path).as_deref())
                .with_context(|| format!("{}", path.display()))?;
        }
        validate_pages(&pages)?;
        validate_page_enum_refs(&pages, &self.enums)?;
        for machine in &self.machines {
            if let Some(id) = &machine.state_enum {
                ensure!(
                    self.enums.iter().any(|en| &en.id == id),
                    "{}: unknown state_enum {id}",
                    machine.id
                );
            }
            if let Some(id) = &machine.parent_machine {
                ensure!(
                    self.machines.iter().any(|parent| &parent.id == id),
                    "{}: unknown parent_machine {id}",
                    machine.id
                );
            }
        }
        let info = catalog_info_from_pages(&pages);
        presence::validate_presence_by_namespace(root, &self.pages, &info)
            .map_err(anyhow::Error::msg)?;

        if root.join("unified").is_dir() {
            let unified = load_unified_schemas(&root.join("unified"))?;
            validate_unified_schemas_structure(&unified)?;
            let families: Vec<_> = SPEC_FAMILIES
                .iter()
                .map(|family| {
                    (
                        family.spec,
                        self.pages
                            .iter()
                            .filter(|(path, _)| {
                                presence::namespace_of(root, path).as_deref() == Some(family.spec)
                            })
                            .map(|(_, page)| page.clone())
                            .collect::<Vec<_>>(),
                    )
                })
                .filter(|(_, pages)| !pages.is_empty())
                .collect();
            let inputs: Vec<_> = families
                .iter()
                .map(|(spec, pages)| UnifiedFamilyInput {
                    spec,
                    pages,
                    enums: &self.enums,
                    catalog_info: &info,
                })
                .collect();
            validate_unified_bindings(&unified, &inputs)?;
        }
        Ok(())
    }

    /// Run the structural, hygiene, bank-limit, offset, gap, and unit checks
    /// directly in Rust over the loaded schema census.
    pub fn validate_structural(&self, root: &Path, opts: StructuralOptions) -> StructuralReport {
        let mut report = StructuralReport {
            enum_count: self.enums.len(),
            ..StructuralReport::default()
        };
        report.files_checked = check_draft_markers(root, &mut report.failures);
        for (path, index) in &self.index_files {
            validate_template_read_effects(path, index, &mut report.failures);
        }
        for (path, page) in &self.pages {
            validate_page_offsets(
                path,
                page,
                opts.report_gaps,
                &mut report.warnings,
                &mut report.advisories,
            );
            let parent_is_catalog = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .is_some_and(|dir| matches!(dir, "cmis" | "sff-8636" | "sff-8472"));
            let spec_is_catalog = page
                .spec
                .as_ref()
                .is_some_and(|s| matches!(s.id.as_str(), "cmis" | "sff-8636" | "sff-8472"));
            validate_bank_limits(
                path,
                page,
                parent_is_catalog || spec_is_catalog,
                &mut report.failures,
            );
        }
        if opts.strict {
            report.failures.append(&mut report.warnings);
        }
        report
    }

    /// Run the typed D1 checks only for the requested families. The default
    /// structural pass must not require complete D1 markings on every family.
    pub fn validate_volatility_for(&self, root: &Path, family: &str) -> Result<()> {
        validate_volatility_structure(root, family)?;
        let pages: Vec<_> = self
            .pages
            .iter()
            .filter(|(path, _)| presence::namespace_of(root, path).as_deref() == Some(family))
            .map(|(_, page)| page.clone())
            .collect();
        ensure!(
            !pages.is_empty(),
            "volatility[{family}]: no page schemas loaded"
        );
        validate_volatility(&pages).with_context(|| format!("volatility[{family}]"))
    }
}

#[cfg(test)]
mod tests;
