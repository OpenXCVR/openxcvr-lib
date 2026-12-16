mod enums;
mod pages;
mod unified;

pub use enums::{validate_enums, validate_inline_enums, validate_page_enum_refs};
pub(crate) use pages::validate_checked_c_owner;
pub use pages::{validate_pages, validate_volatility};
pub use unified::{validate_unified_bindings, UnifiedFamilyInput};

#[cfg(test)]
mod tests;
