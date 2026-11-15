//! The Go unified surface; emits nothing yet.

use crate::ir::unified::{UnifiedFile, UnifiedModel};

/// Emit the Go unified surface.
pub fn emit_unified(model: &UnifiedModel) -> anyhow::Result<Vec<UnifiedFile>> {
    let _ = model;
    Ok(Vec::new())
}
