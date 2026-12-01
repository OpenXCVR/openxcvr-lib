//! Validation entry points, grouped internally by the rule they enforce.
mod enums;
mod pages;
mod unified;
mod volatility;

pub use enums::{validate_enums, validate_inline_enums, validate_page_enum_refs};
pub(crate) use pages::validate_checked_c_owner;
pub use pages::validate_pages;
pub use unified::{validate_unified_bindings, UnifiedFamilyInput};
pub use volatility::validate_volatility;

mod vocabulary;

pub use vocabulary::{validate_schema_vocabulary, SchemaCensus};

use std::path::Path;

use anyhow::{ensure, Context, Result};

use crate::{
    ir::catalog::{page_catalog_info, SPEC_FAMILIES},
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
        let info = page_catalog_info(
            &self
                .pages
                .iter()
                .map(|(path, _)| path.clone())
                .collect::<Vec<_>>(),
        )
        .map_err(anyhow::Error::msg)?;
        presence::validate_presence_by_namespace(root, &self.pages, &info)
            .map_err(anyhow::Error::msg)?;

        if root.join("unified").is_dir() {
            let unified = load_unified_schemas(&root.join("unified"))?;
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

    /// Run the typed D1 checks only for the requested families. The default
    /// structural pass must not require complete D1 markings on every family.
    pub fn validate_volatility_for(&self, root: &Path, family: &str) -> Result<()> {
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
