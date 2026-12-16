//! Rev-aware adapter dispatch.
//!
//! Resolves a detected [`Ctx`](crate::ctx::Ctx) to the matching per-rev generated module set
//! (`generated/v{rev}/`). Phase B implementations live as functions per
//! accessor (see `adapter/dpsm.rs`, `adapter/cdb.rs` in Task B9) rather than
//! as one type-erased trait object — Rust's monomorphization gives us free
//! dispatch.

use crate::ctx::Ctx;

/// Mark trait for per-rev generated module collections. Each
/// `generated/v{rev}/mod.rs` will implement this; today the body is empty
/// because Phase B2–B7 just authored the schemas — the codegen run that
/// produces these modules is the same `cargo run -p openxcvr-codegen` we
/// already invoked in B2 Step 3.
pub trait CmisRevModules {}

/// Resolve a [`Ctx`] to the matching `generated/v{rev}/` module label.
pub fn rev_dispatch_label(ctx: &Ctx) -> &'static str {
    ctx.detected_rev
        .cmis_capabilities()
        .map_or("unknown", |cap| cap.module_label)
}
