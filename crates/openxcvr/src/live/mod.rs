//! Caller-directed layout discovery and its pure supplied-input companion.
//! Neither path owns live management state. Supplied decoding is not permission
//! to read a device: in particular SFF-8636 byte 2 acknowledges startup.

mod bus;
mod supplied;

use openxcvr_core::types::management::Range;

#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
pub(crate) use bus::DiscoveryCause;
pub use bus::{discover_layout, discover_layout_with_options, Discovered, DiscoveryError};
pub use openxcvr_core::types::ModuleIdentifier;
pub use supplied::{
    cmis_identity_layout, cmis_readiness_poll_intent, decode_cmis_identity_supplied,
    decode_identifier_supplied, discover_layout_supplied, IdentifierError, LayoutDiscoveryError,
    PollIntentRefusal, CMIS_MODULE_STATE_OFFSET,
};

fn lower_range(offset: u8, len: u16) -> Range {
    Range {
        address: 0x50,
        bank: 0,
        page: 0,
        offset,
        len,
    }
}

#[cfg(test)]
mod tests {
    use super::{bus, supplied};
    use crate::live::{
        Discovered, DiscoveryError, IdentifierError, LayoutDiscoveryError, ModuleIdentifier,
        PollIntentRefusal,
    };
    use std::any::TypeId;

    #[test]
    fn legacy_live_exports_keep_their_type_identity() {
        assert_eq!(
            TypeId::of::<(Discovered, DiscoveryError)>(),
            TypeId::of::<(bus::Discovered, bus::DiscoveryError)>(),
        );
        assert_eq!(
            TypeId::of::<(IdentifierError, LayoutDiscoveryError, PollIntentRefusal)>(),
            TypeId::of::<(
                supplied::IdentifierError,
                supplied::LayoutDiscoveryError,
                supplied::PollIntentRefusal,
            )>(),
        );
        assert_eq!(
            TypeId::of::<ModuleIdentifier>(),
            TypeId::of::<crate::ModuleIdentifier>(),
        );
        assert_eq!(
            TypeId::of::<ModuleIdentifier>(),
            TypeId::of::<crate::prelude::ModuleIdentifier>(),
        );
    }
}
