//! Legacy revision-dispatch helpers retained for source compatibility.
//!
//! Use [`CmisModule`](crate::CmisModule) accessors for revision-aware decoding.

use crate::ctx::Ctx;
use openxcvr_core::Rev;

/// Legacy marker trait for per-revision generated module collections.
#[deprecated(
    note = "Use CmisModule's revision-aware accessors or the concrete generated reader types directly."
)]
pub trait CmisRevModules {}

/// Resolve a [`Ctx`] to the matching `generated/v{rev}/` module label.
#[deprecated(
    note = "Use Ctx::detected_rev or CmisModule::detected_rev and match on Rev instead of a module label."
)]
pub fn rev_dispatch_label(ctx: &Ctx) -> &'static str {
    use Rev as R;
    match ctx.detected_rev {
        r if r == R::CMIS_3_0 => "v3_0",
        r if r == R::CMIS_4_0 => "v4_0",
        r if r == R::CMIS_5_0 => "v5_0",
        r if r == R::CMIS_5_1 => "v5_1",
        r if r == R::CMIS_5_2 => "v5_2",
        r if r == R::CMIS_5_3 => "v5_3",
        r if r == R::CMIS_5_4 => "v5_4",
        _ => "unknown",
    }
}
