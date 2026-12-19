//! Pure alarm/warning evaluation of the SFF-8472 base monitors against
//! their A2h threshold sets (§ 9.4, Table 9-5).
//!
//! The library decides, the daemon executes: every entry pairs one
//! calibrated measurement with its threshold set through
//! [`openxcvr_core::threshold::evaluate`] and returns the decision. No
//! I/O beyond the reads the module accessors already make, no clocks, no
//! retained state — the same (measurement, thresholds) pair always yields
//! the same decision.

use openxcvr_core::{
    error::ModuleError,
    threshold::{ThresholdEvaluation, Thresholds},
    transport::Transport,
};

use super::{
    a2h::A2h,
    calibration::{
        apply_linear_f64, apply_rx_power_polynomial, cal_mode, linear_constants,
        rx_power_coefficients, CalMode,
    },
    pages::read_a2h,
};
use crate::ctx::Ctx;

/// The threshold decisions for the five SFF-8472 base monitors
/// (temperature, supply voltage, TX bias, TX output power, received
/// optical power). An entry whose monitor or thresholds the module does
/// not implement stays within bounds (its bound set is `None`-disabled),
/// never a spurious alarm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sff8472ThresholdEvaluations {
    /// Internally measured module temperature.
    pub temperature: ThresholdEvaluation,
    /// Internally measured supply voltage.
    pub supply_voltage: ThresholdEvaluation,
    /// Measured TX bias current.
    pub tx_bias: ThresholdEvaluation,
    /// Measured TX output power.
    pub tx_power: ThresholdEvaluation,
    /// Measured received optical power.
    pub rx_power: ThresholdEvaluation,
}

/// Disable an all-zero raw set before applying external calibration, which
/// can turn even a raw zero into a non-zero value. Otherwise convert every
/// bound, in schema order, using the same `f64` formula as its live monitor.
fn thresholds<T: Copy + PartialEq + Default>(
    raw: [T; 4],
    to_physical: impl Fn(T) -> Result<f64, ModuleError>,
) -> Result<[Option<f64>; 4], ModuleError> {
    if raw == [T::default(); 4] {
        return Ok([None; 4]);
    }
    let mut out = [None; 4];
    for (dst, v) in out.iter_mut().zip(raw) {
        *dst = Some(to_physical(v)?);
    }
    Ok(out)
}

/// Evaluate one calibrated monitor against its `f64` bounds while delegating
/// the decision to [`openxcvr_core::threshold::evaluate`]. Rejects non-finite
/// values fail-closed and preserves exact `f64` ordering whenever narrowing
/// to `f32` would overflow or alter a comparison (matching `openxcvr::xcvr::health`
/// and the Go/Python/TypeScript bindings).
fn decide_f64(
    measurement: f64,
    bounds: [Option<f64>; 4],
) -> Result<ThresholdEvaluation, ModuleError> {
    if !measurement.is_finite() || bounds.iter().any(|b| b.is_some_and(|v| !v.is_finite())) {
        return Err(ModuleError::Decode(
            "A2h:56-75 - non-finite SFF-8472 threshold comparison".into(),
        ));
    }
    let mut sample = measurement as f32;
    let mut values = bounds.map(|b| b.map(|v| v as f32));
    let order_changed = !sample.is_finite()
        || bounds
            .iter()
            .zip(values)
            .any(|(orig, narrowed)| match (orig, narrowed) {
                (Some(b), Some(v)) => {
                    !v.is_finite() || measurement.partial_cmp(b) != sample.partial_cmp(&v)
                }
                _ => false,
            });
    if order_changed {
        sample = 0.0;
        values = bounds.map(|b| {
            b.map(|v| {
                if v < measurement {
                    -1.0
                } else if v > measurement {
                    1.0
                } else {
                    0.0
                }
            })
        });
    }
    let [high_alarm, low_alarm, high_warning, low_warning] = values;
    openxcvr_core::threshold::evaluate(
        sample,
        &Thresholds {
            high_alarm,
            low_alarm,
            high_warning,
            low_warning,
        },
    )
    .ok_or_else(|| {
        ModuleError::Decode("A2h:56-75 - non-finite SFF-8472 threshold comparison".into())
    })
}

pub(super) fn evaluate_thresholds(
    t: &mut dyn Transport,
    ctx: Option<Ctx>,
) -> Result<Sff8472ThresholdEvaluations, ModuleError> {
    let mut access = A2h::open(t)?;
    let mode = cal_mode(&access)?;
    let a2h = read_a2h(&mut access, ctx)?;
    // Read the five base live monitors at A2h:96..=105 together so monitor
    // evaluation and threshold comparison use identical f64 calibration
    // arithmetic without prematurely narrowing through f32.
    let mut monitors = [0u8; 10];
    access.read(96, &mut monitors)?;
    let temp_raw = i16::from_be_bytes([monitors[0], monitors[1]]);
    let vcc_raw = u16::from_be_bytes([monitors[2], monitors[3]]);
    let tx_bias_raw = u16::from_be_bytes([monitors[4], monitors[5]]);
    let tx_power_raw = u16::from_be_bytes([monitors[6], monitors[7]]);
    let rx_power_raw = u16::from_be_bytes([monitors[8], monitors[9]]);

    let external = match mode {
        CalMode::Internal => None,
        CalMode::External => Some((
            linear_constants(&mut access)?,
            rx_power_coefficients(&mut access)?,
        )),
    };
    let linear = |raw: f64, i: usize| match external {
        None => raw,
        Some((coeffs, _)) => apply_linear_f64(raw, coeffs[i].0, coeffs[i].1),
    };
    let rx = |raw: u16| -> Result<f64, ModuleError> {
        match external {
            None => Ok(f64::from(raw)),
            Some((_, coeffs)) => apply_rx_power_polynomial(raw, coeffs),
        }
    };

    Ok(Sff8472ThresholdEvaluations {
        temperature: decide_f64(
            linear(f64::from(temp_raw), 2) * (1.0 / 256.0),
            thresholds(a2h.temperature_threshold, |v| {
                Ok(linear(f64::from(v), 2) * (1.0 / 256.0))
            })?,
        )?,
        supply_voltage: decide_f64(
            linear(f64::from(vcc_raw), 3) * 0.0001,
            thresholds(a2h.supply_voltage_threshold, |v| {
                Ok(linear(f64::from(v), 3) * 0.0001)
            })?,
        )?,
        tx_bias: decide_f64(
            linear(f64::from(tx_bias_raw), 0) * 0.002,
            thresholds(a2h.tx_bias_threshold, |v| {
                Ok(linear(f64::from(v), 0) * 0.002)
            })?,
        )?,
        tx_power: decide_f64(
            linear(f64::from(tx_power_raw), 1) * 0.0001,
            thresholds(a2h.tx_power_threshold, |v| {
                Ok(linear(f64::from(v), 1) * 0.0001)
            })?,
        )?,
        rx_power: decide_f64(
            rx(rx_power_raw)? * 0.0001,
            thresholds(a2h.rx_power_threshold, |v| Ok(rx(v)? * 0.0001))?,
        )?,
    })
}
