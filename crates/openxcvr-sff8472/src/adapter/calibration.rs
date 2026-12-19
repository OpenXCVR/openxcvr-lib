use super::a2h::A2h;
use openxcvr_core::error::ModuleError;

pub(super) enum CalMode {
    Internal,
    External,
}

pub(super) fn cal_mode(a2h: &A2h<'_>) -> Result<CalMode, ModuleError> {
    match a2h.diagnostics_type & 0x30 {
        0x20 => Ok(CalMode::Internal),
        0x10 => Ok(CalMode::External),
        _ => Err(ModuleError::Decode(
            "A0h:92 - exactly one of internal or external calibration must be set".into(),
        )),
    }
}

/// Returns (slope_u16, offset_i16) pairs:
/// [0]=tx_bias, [1]=tx_power, [2]=temp, [3]=vcc
/// Layout: 4 pairs x 4 bytes = 16 bytes at A2h:76-91.
/// Each pair: slope (u16 BE 8.8 fixed-point) at [i*4, i*4+1]; offset (i16 BE) at [i*4+2, i*4+3].
pub(super) fn linear_constants(t: &mut A2h<'_>) -> Result<[(u16, i16); 4], ModuleError> {
    let mut buf = [0u8; 16];
    t.read(76, &mut buf)?;
    let mut out = [(0u16, 0i16); 4];
    for i in 0..4 {
        let slope = u16::from_be_bytes([buf[i * 4], buf[i * 4 + 1]]);
        let offset = i16::from_be_bytes([buf[i * 4 + 2], buf[i * 4 + 3]]);
        out[i] = (slope, offset);
    }
    Ok(out)
}

pub(super) fn apply_linear_f64(raw: f64, slope: u16, offset: i16) -> f64 {
    (f64::from(slope) / 256.0) * raw + f64::from(offset)
}

pub(super) fn apply_linear(raw: impl Into<f32>, slope: u16, offset: i16) -> f32 {
    apply_linear_f64(f64::from(raw.into()), slope, offset) as f32
}

/// Rx power polynomial coefficients at A2h bytes 56-75, highest degree first.
/// Rejects NaN and infinite coefficients fail-closed so corrupted external
/// calibration constants never produce false-clear or contradictory results.
pub(super) fn rx_power_coefficients(t: &mut A2h<'_>) -> Result<[f64; 5], ModuleError> {
    let mut buf = [0u8; 20];
    t.read(56, &mut buf)?;
    let mut coeffs = [0.0f64; 5];
    for (i, dst) in coeffs.iter_mut().enumerate() {
        let value = f64::from(f32::from_be_bytes([
            buf[i * 4],
            buf[i * 4 + 1],
            buf[i * 4 + 2],
            buf[i * 4 + 3],
        ]));
        if !value.is_finite() {
            return Err(ModuleError::Decode(
                format!("A2h:56-75 - non-finite Rx power calibration coefficient {i}").into(),
            ));
        }
        *dst = value;
    }
    Ok(coeffs)
}

pub(super) fn apply_rx_power_polynomial(raw: u16, coeffs: [f64; 5]) -> Result<f64, ModuleError> {
    let r = f64::from(raw);
    let value = coeffs[0] * r * r * r * r
        + coeffs[1] * r * r * r
        + coeffs[2] * r * r
        + coeffs[3] * r
        + coeffs[4];
    if !value.is_finite() {
        return Err(ModuleError::Decode(
            "A2h:56-75 - non-finite calibrated Rx power value".into(),
        ));
    }
    Ok(value)
}

pub(super) fn rx_power_polynomial(t: &mut A2h<'_>, raw: u16) -> Result<f64, ModuleError> {
    apply_rx_power_polynomial(raw, rx_power_coefficients(t)?)
}
