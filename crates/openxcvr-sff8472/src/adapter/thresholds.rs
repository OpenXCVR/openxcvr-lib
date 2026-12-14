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
    calibration::{
        apply_linear, apply_rx_power_polynomial, cal_mode, linear_constants, rx_power_coefficients,
        CalMode,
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
/// bound, in schema order, using the same formula as its live monitor.
fn thresholds<T: Copy + PartialEq + Default>(
    raw: [T; 4],
    to_physical: impl Fn(T) -> f32,
) -> Thresholds {
    if raw == [T::default(); 4] {
        return Thresholds::default();
    }
    let [high_alarm, low_alarm, high_warning, low_warning] = raw.map(|v| Some(to_physical(v)));
    Thresholds {
        high_alarm,
        low_alarm,
        high_warning,
        low_warning,
    }
}

/// Evaluate the five base monitors. `measurement` of `None` (a monitor the
/// module does not implement) keeps its evaluation within bounds.
fn decide(measurement: Option<f32>, thresholds: &Thresholds) -> ThresholdEvaluation {
    match measurement {
        Some(value) => openxcvr_core::threshold::evaluate(value, thresholds),
        None => ThresholdEvaluation::default(),
    }
}

pub(super) fn evaluate_thresholds(
    t: &mut dyn Transport,
    ctx: Option<Ctx>,
) -> Result<Sff8472ThresholdEvaluations, ModuleError> {
    let a2h = read_a2h(t, ctx)?;
    // Calibrated measurements through the module accessors' own reads:
    // temperature/voltage from the monitoring helpers, the three lane
    // monitors from lanes() (which applies the calibration mode).
    let temperature = super::monitoring::temperature_celsius(t)?;
    let supply_voltage = super::monitoring::supply_voltage_v(t)?;
    let lane = super::lanes::lanes(t, ctx)?;
    let lane = lane
        .first()
        .ok_or_else(|| ModuleError::Io("SFF-8472 lane projection returned no channel".into()))?;

    let external = match cal_mode(t)? {
        CalMode::Internal => None,
        CalMode::External => Some((linear_constants(t)?, rx_power_coefficients(t)?)),
    };
    let linear = |raw: f32, i: usize| match external {
        None => raw,
        Some((coeffs, _)) => apply_linear(raw, coeffs[i].0, coeffs[i].1),
    };
    let rx = |raw: u16| match external {
        None => f32::from(raw),
        Some((_, coeffs)) => apply_rx_power_polynomial(raw, coeffs),
    };

    Ok(Sff8472ThresholdEvaluations {
        temperature: decide(
            temperature,
            &thresholds(a2h.temperature_threshold, |v| linear(v.into(), 2) / 256.0),
        ),
        supply_voltage: decide(
            supply_voltage,
            &thresholds(a2h.supply_voltage_threshold, |v| {
                linear(v.into(), 3) * 0.0001
            }),
        ),
        tx_bias: decide(
            lane.tx_bias_ma,
            &thresholds(a2h.tx_bias_threshold, |v| linear(v.into(), 0) * 0.002),
        ),
        tx_power: decide(
            lane.tx_power_mw,
            &thresholds(a2h.tx_power_threshold, |v| linear(v.into(), 1) / 10_000.0),
        ),
        rx_power: decide(
            lane.rx_power_mw,
            &thresholds(a2h.rx_power_threshold, |v| rx(v) / 10_000.0),
        ),
    })
}
