//! Operation-local access to the directly addressable SFF-8472 diagnostics window.
use openxcvr_core::{
    error::ModuleError,
    transport::{Transport, I2C_ADDR_SFF8472_BASE, I2C_ADDR_SFF8472_DIAG},
};

pub(super) struct A2h<'a> {
    transport: &'a mut dyn Transport,
    pub(super) diagnostics_type: u8,
}

impl<'a> A2h<'a> {
    pub(super) fn open(transport: &'a mut dyn Transport) -> Result<Self, ModuleError> {
        let mut byte = [0];
        transport.read(I2C_ADDR_SFF8472_BASE, 0, 0, 92, &mut byte)?;
        Self::from_advertisement(transport, byte[0]).ok_or(ModuleError::Unsupported)
    }

    pub(super) fn from_advertisement(
        transport: &'a mut dyn Transport,
        diagnostics_type: u8,
    ) -> Option<Self> {
        // DMI implemented (bit 6) and no address-change sequence (bit 2).
        (diagnostics_type & 0x44 == 0x40).then_some(Self {
            transport,
            diagnostics_type,
        })
    }

    pub(super) fn read(&mut self, offset: u8, out: &mut [u8]) -> Result<(), ModuleError> {
        self.transport
            .read(I2C_ADDR_SFF8472_DIAG, 0, 0, offset, out)
    }

    pub(super) fn write(&mut self, offset: u8, data: &[u8]) -> Result<(), ModuleError> {
        self.transport
            .write(I2C_ADDR_SFF8472_DIAG, 0, 0, offset, data)
    }
}
