use openxcvr_core::{
    error::{IoError, ModuleError},
    transport::I2C_ADDR_MODULE,
};
use std::cell::RefCell;

use super::{CmisModule, CmisTransport, Ctx};

impl<T: CmisTransport> CmisModule<T> {
    /// Build a module handle, reading the 128-byte Lower memory page once via
    /// `Transport::read`, then freezing the detected rev for the lifetime of
    /// the handle. Returns [`openxcvr_core::DetectError`] when the rev byte
    /// (Lower:1, CMIS 5.3 § 8.2.1) is missing or unknown; the `?` on the read
    /// propagates `ModuleError` into `DetectError::Transport` via `#[from]`.
    pub fn new(mut transport: T) -> Result<Self, openxcvr_core::DetectError> {
        let mut buf = [0u8; 128];
        transport.read(I2C_ADDR_MODULE, 0x00, 0, 0, &mut buf)?;
        let ctx = Ctx::from_lower_memory(&buf)?;
        Ok(Self::with_ctx(transport, ctx))
    }

    /// Borrow or own a transport with a caller-established CMIS revision.
    /// This constructor performs no I/O; callers must establish the context
    /// against the same module and must not substitute an assumed revision.
    pub fn with_ctx(transport: T, ctx: Ctx) -> Self {
        Self {
            transport: RefCell::new(transport),
            ctx,
        }
    }

    /// The CMIS revision detected once at construction (Lower:1).
    pub fn detected_rev(&self) -> openxcvr_core::Rev {
        self.ctx.detected_rev
    }

    /// The frozen detect-once context.
    pub fn ctx(&self) -> &Ctx {
        &self.ctx
    }
}

/// Buffer-backed convenience constructor for callers that already have a
/// complete EEPROM dump in memory (unit tests, offline fixture decode).
/// sysfs/HIL callers continue using `new` with their own transport.
impl CmisModule<openxcvr_core::transport::BufTransport> {
    /// Build a module handle from a complete 128-byte lower-memory dump.
    pub fn from_bytes(buf: &[u8]) -> Result<Self, openxcvr_core::DetectError> {
        Self::new(openxcvr_core::transport::BufTransport::from_slice(buf))
    }
}

impl CmisModule<crate::CmisMmapTransport> {
    /// Attach the bank-0 lane/status capture to an offline module.
    pub fn with_page_11h(self, path: impl AsRef<std::path::Path>) -> Result<Self, ModuleError> {
        let transport = self
            .transport
            .into_inner()
            .with_page_11h(path)
            .map_err(|e| ModuleError::Io(IoError::with_source(e.to_string(), e)))?;
        Self::new(transport).map_err(ModuleError::from)
    }
}
