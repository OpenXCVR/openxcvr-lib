use std::cell::RefCell;

use openxcvr_core::{
    error::ModuleError,
    module::Module,
    rev::Rev,
    transport::{Transport, I2C_ADDR_MODULE},
    types::{ChecksumStatus, LaneStatus, ModuleFlags, VendorInfo},
};

use crate::ctx::Ctx;

mod capture;
mod control;
mod identity;
mod lanes;
mod monitoring;
mod projection;

#[cfg(test)]
mod fault_injection_tests;
#[cfg(test)]
mod tests;

/// Marker trait for transports usable by [`CmisModule`].
pub trait CmisTransport: Transport {}

// Orphan rules forbid `impl CmisTransport for BufTransport` inside
// openxcvr-core (neither the marker trait nor the type would be local to
// that crate), so the single-line marker impl lives here next to the trait.
impl CmisTransport for openxcvr_core::transport::BufTransport {}

/// A revision-frozen CMIS module handle over any [`CmisTransport`].
pub struct CmisModule<T: CmisTransport> {
    transport: RefCell<T>,
    ctx: Ctx,
}

// Resolve (or refuse) the frozen revision before I/O, then project only the
// acquired page. Decoder selection does not qualify the physical read's
// acquisition footprint.
impl<T: CmisTransport> CmisModule<T> {
    fn read_projected<P>(
        &self,
        page: u8,
        offset: u8,
        project: impl FnOnce(&dyn projection::Projection, &[u8; 128]) -> P,
    ) -> Result<P, ModuleError> {
        let projection = projection::for_revision(self.ctx.detected_rev)?;
        let mut buf = [0; 128];
        self.transport
            .borrow_mut()
            .read(I2C_ADDR_MODULE, page, 0, offset, &mut buf)?;
        Ok(project(projection, &buf))
    }
}

impl<T: CmisTransport> Module for CmisModule<T> {
    fn vendor_info(&self) -> Result<VendorInfo, ModuleError> {
        self.read_vendor_info()
    }

    fn identifier(&self) -> Result<u8, ModuleError> {
        self.read_identifier()
    }

    fn temperature_celsius(&self) -> Result<Option<f32>, ModuleError> {
        self.read_temperature_celsius()
    }

    fn supply_voltage_v(&self) -> Result<Option<f32>, ModuleError> {
        self.read_supply_voltage_v()
    }

    fn lane_count(&self) -> Result<u8, ModuleError> {
        self.read_lane_count()
    }

    fn lanes(&self) -> Result<Vec<LaneStatus>, ModuleError> {
        self.read_lanes()
    }

    fn flags(&self) -> Result<ModuleFlags, ModuleError> {
        self.read_flags()
    }

    fn checksums(&self) -> Result<ChecksumStatus, ModuleError> {
        // CMIS has no identity-byte checksum (unlike SFF-8472/SFF-8636).
        Ok(ChecksumStatus::default())
    }

    fn detected_rev(&self) -> Option<Rev> {
        Some(CmisModule::detected_rev(self))
    }
}
