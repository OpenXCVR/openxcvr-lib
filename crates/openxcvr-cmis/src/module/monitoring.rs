use openxcvr_core::error::ModuleError;

use super::{projection::LowerCommon, CmisModule, CmisTransport};

impl<T: CmisTransport> CmisModule<T> {
    // Lower memory projection reads exactly one full 128-byte Lower page
    // per call, using the frozen revision (not any newly read revision byte).
    pub(super) fn read_lower(&self) -> Result<LowerCommon, ModuleError> {
        self.read_projected(0x00, 0, |projection, buf| projection.lower(buf))
    }

    pub(super) fn read_temperature_celsius(&self) -> Result<Option<f32>, ModuleError> {
        Ok(Some(self.read_lower()?.temp_mon_value as f32 / 256.0))
    }

    pub(super) fn read_supply_voltage_v(&self) -> Result<Option<f32>, ModuleError> {
        Ok(Some(self.read_lower()?.vcc_mon_voltage as f32 * 0.0001))
    }
}
