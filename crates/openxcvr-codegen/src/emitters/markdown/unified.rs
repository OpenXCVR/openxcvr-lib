//! The Markdown unified surface; emits nothing yet.

use crate::ir::unified::{UnifiedFile, UnifiedModel};

/// Emit the Markdown unified surface.
pub fn emit_unified(model: &UnifiedModel) -> anyhow::Result<Vec<UnifiedFile>> {
    let _ = model;
    Ok(Vec::new())
}
