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
