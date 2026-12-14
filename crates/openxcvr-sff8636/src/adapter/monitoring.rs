use openxcvr_core::{
    error::ModuleError,
    transport::{Transport, I2C_ADDR_MODULE},
    Rev,
};

use super::{lower::LowerCommon, Ctx};

pub(super) fn supports_temperature(
    t: &mut dyn Transport,
    ctx: Option<Ctx>,
) -> Result<bool, ModuleError> {
    monitor_supported(t, ctx, 1 << 5)
}

pub(super) fn supports_supply_voltage(
    t: &mut dyn Transport,
    ctx: Option<Ctx>,
) -> Result<bool, ModuleError> {
    monitor_supported(t, ctx, 1 << 4)
}

fn monitor_supported(
    t: &mut dyn Transport,
    ctx: Option<Ctx>,
    mask: u8,
) -> Result<bool, ModuleError> {
    // Interpret these Diagnostic Monitoring Type bits only for the editions
    // that define them (Table 6-24). Earlier and undetected modules retain
    // the legacy behavior of reading their Lower monitor values.
    if !matches!(
        ctx.map(|ctx| ctx.detected_rev),
        Some(Rev::SFF8636_2_11 | Rev::SFF8636_2_12)
    ) {
        return Ok(true);
    }
    let mut capabilities = [0];
    t.read(I2C_ADDR_MODULE, 0, 0, 220, &mut capabilities)?;
    Ok(capabilities[0] & mask != 0)
}

pub(super) fn temperature_celsius(lower: &LowerCommon) -> Option<f32> {
    Some(lower.temperature as f32 / 256.0)
}

pub(super) fn supply_voltage_v(lower: &LowerCommon) -> Option<f32> {
    Some(lower.supply_voltage as f32 * 0.0001)
}
