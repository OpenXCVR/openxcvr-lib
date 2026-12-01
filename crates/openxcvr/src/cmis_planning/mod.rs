//! Pure CMIS preflights exposed through the existing crate-root modules.

pub mod programming;
pub mod raw;
pub mod raw_write;

#[cfg(test)]
mod tests {
    use super::{programming, raw, raw_write};
    use crate::{programming as legacy_programming, raw as legacy_raw, raw_write as legacy_write};
    use std::any::TypeId;

    fn assert_same_type<A: 'static, B: 'static>() {
        assert_eq!(TypeId::of::<A>(), TypeId::of::<B>());
    }

    #[test]
    fn legacy_modules_export_the_original_planning_types() {
        assert_same_type::<
            (
                legacy_raw::RawRequest<'static>,
                legacy_raw::RawDescription,
                legacy_raw::RawRefusal,
            ),
            (
                raw::RawRequest<'static>,
                raw::RawDescription,
                raw::RawRefusal,
            ),
        >();
        assert_same_type::<
            (
                legacy_write::RawWritePlan<'static>,
                legacy_write::RawWritePlanRefusal,
            ),
            (
                raw_write::RawWritePlan<'static>,
                raw_write::RawWritePlanRefusal,
            ),
        >();
        assert_same_type::<
            (
                legacy_programming::PreparedNamedProgramming,
                legacy_programming::NamedProgrammingContinuation,
                legacy_programming::ProgrammingReadReceipt,
                legacy_programming::ProgrammingContinuationRefusal,
            ),
            (
                programming::PreparedNamedProgramming,
                programming::NamedProgrammingContinuation,
                programming::ProgrammingReadReceipt,
                programming::ProgrammingContinuationRefusal,
            ),
        >();
        assert_same_type::<
            (
                legacy_programming::VendorProgrammingOptions,
                legacy_programming::PasswordEntryEvidence,
            ),
            (
                openxcvr_cmis::vendor_programming::VendorProgrammingOptions,
                openxcvr_cmis::password_entry::PasswordEntryEvidence,
            ),
        >();
    }
}
