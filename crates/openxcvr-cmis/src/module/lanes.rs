use openxcvr_core::{
    error::ModuleError,
    types::{LaneFlags, LaneStatus, ModuleFlags},
};

use super::{projection::Page11Common, CmisModule, CmisTransport};

impl<T: CmisTransport> CmisModule<T> {
    // Per-lane monitors, flags and Data-Path state on paged modules
    // (CMIS 5.3 § 8.10). One 128-byte read of Page 11h bank 0 per call.
    pub(super) fn read_page_11h(&self) -> Result<Page11Common, ModuleError> {
        self.read_projected(0x11, 128, |projection, buf| projection.page_11h(buf))
    }

    // Page 01h:160 bits 4-3 (CMIS 5.3 Table 8-52). The reserved 0b11
    // code leaves bias undefined without failing the rest of the lane block.
    // One 128-byte read of Page 01h bank 0 per call.
    pub(super) fn tx_bias_multiplier(&self) -> Result<Option<f32>, ModuleError> {
        let factor =
            self.read_projected(0x01, 128, |projection, buf| projection.page_01h_bias(buf))?;
        Ok(match factor {
            0 => Some(1.0),
            1 => Some(2.0),
            2 => Some(4.0),
            _ => None,
        })
    }

    pub(super) fn read_lane_count(&self) -> Result<u8, ModuleError> {
        // Page 11h reports a full 8-lane status block; flat-memory modules
        // (no banked upper memory, CMIS 5.3 § 8.2.2) expose no per-lane view.
        if self.read_lower()?.memory_model {
            return Err(ModuleError::Unsupported);
        }
        Ok(8)
    }

    pub(super) fn read_lanes(&self) -> Result<Vec<LaneStatus>, ModuleError> {
        let lower = self.read_lower()?;
        if lower.memory_model {
            // Flat-memory: no banked Page 11h, so no per-lane status.
            return Err(ModuleError::Unsupported);
        }
        let p11 = self.read_page_11h()?;
        let mult = self.tx_bias_multiplier()?;
        // Bind the schema-owned DPSM name projection ONCE from the frozen
        // detect-once context, before iteration: `read_lower` above already
        // refused any unadmitted frozen rev, so a valid frozen context must
        // bind the generated factory — refusal here is unreachable, never a
        // permissive fallback. Packing is the single local operation on the
        // frozen rev's components (MajorRevision byte, Lower:1).
        let rev = self.detected_rev();
        let rev_byte = (rev.major << 4) | rev.minor;
        let project =
            crate::generated::CmisDataPathState::for_revision(rev_byte).unwrap_or_else(|| {
                unreachable!(
                    "frozen rev {rev:?} (byte {rev_byte:#04x}) must bind the \
                     schema-owned DPSM projection; read_lower refuses unadmitted \
                     contexts before this point"
                )
            });
        let lanes = (0..8)
            .map(|i| LaneStatus {
                index: (i + 1) as u8,
                // OpticalPower{Tx,Rx} LSB = 0.1 µW → mW (linear, NOT f16be);
                // LaserBiasTx LSB = 2 µA × multiplier → mA. CMIS 5.3 § 8.10.4.
                rx_power_mw: Some(round_to(p11.optical_power_rx[i] as f32 * 0.0001, 4)),
                tx_power_mw: Some(round_to(p11.optical_power_tx[i] as f32 * 0.0001, 4)),
                tx_bias_ma: mult.map(|m| round_to(p11.laser_bias_tx[i] as f32 * 0.002 * m, 3)),
                // Per-lane latched clear-on-read status flags (§ 8.10.3):
                // rx_los ← LOSFlagRx<lane> (Table 8-88), tx_fault ←
                // FailureFlagTx<lane> (Table 8-87). Both exist in every
                // admitted revision's generated reader, so they always
                // surface — never None on a paged module.
                rx_los: Some(p11.los_flag_rx[i]),
                // CMIS Page 11h has no TxDisable status bit (it is a
                // control bit on Page 10h), so tx_disable stays None.
                tx_disable: None,
                tx_fault: Some(p11.failure_flag_tx[i]),
                // Public dp_state label: the schema-owned projection bound
                // above is the single name authority for the frozen revision
                // — its literal string for named raws (including raw 0's
                // "Reserved0" display), and the existing `Unknown<n>`
                // formatting for unnamed raws (reserved ranges; pre-4.0
                // 5h-7h per CMIS 3.0 Table 66).
                dp_state: Some(match project(p11.dp_state_host_lane[i].repr()) {
                    Some(name) => name.to_string(),
                    None => crate::generated::CmisDataPathState::Unknown(
                        p11.dp_state_host_lane[i].repr(),
                    )
                    .name(),
                }),
                // Per-lane signal flags, the same Page 11h bytes `flags()`
                // already reads through the alarm/warning trees: latched
                // Tx LOS / Tx CDR LOL / Tx Adaptive Input EQ Fail, host
                // lane i (§ 8.10.3 Table 8-87), and latched Rx CDR LOL,
                // media lane i (§ 8.10.3 Table 8-88). Every generated
                // revision reader (v3_0…v5_4) decodes them, so every
                // admitted frozen revision surfaces them — same-index
                // host/media lanes, the existing `flags()` convention.
                tx_los: Some(p11.los_flag_tx[i]),
                tx_cdr_lol: Some(p11.cdr_lol_flag_tx[i]),
                rx_cdr_lol: Some(p11.cdr_lol_flag_rx[i]),
                tx_adaptive_eq_fault: Some(p11.adaptive_input_eq_fail_flag_tx[i]),
            })
            .collect();
        Ok(lanes)
    }

    pub(super) fn read_flags(&self) -> Result<ModuleFlags, ModuleError> {
        let lower = self.read_lower()?;
        if lower.memory_model {
            // Flat-memory: the per-lane flag tree lives on Page 11h, which is
            // absent. Keep `flags` null at the JSON layer (parity contract).
            return Err(ModuleError::Unsupported);
        }
        let p11 = self.read_page_11h()?;
        // Remap CMIS source flags to the contract's per-lane keys: tx_power ←
        // OpticalPower*Tx, tx_bias ← LaserBias*Tx, rx_power ← OpticalPower*Rx
        // (LaserBias is Tx-only, so there are no rx_bias flags).
        let lanes = (0..8)
            .map(|i| LaneFlags {
                tx_power_high_alarm: p11.optical_power_high_alarm_flag_tx[i],
                tx_power_low_alarm: p11.optical_power_low_alarm_flag_tx[i],
                tx_power_high_warning: p11.optical_power_high_warning_flag_tx[i],
                tx_power_low_warning: p11.optical_power_low_warning_flag_tx[i],
                tx_bias_high_alarm: p11.laser_bias_high_alarm_flag_tx[i],
                tx_bias_low_alarm: p11.laser_bias_low_alarm_flag_tx[i],
                tx_bias_high_warning: p11.laser_bias_high_warning_flag_tx[i],
                tx_bias_low_warning: p11.laser_bias_low_warning_flag_tx[i],
                rx_power_high_alarm: p11.optical_power_high_alarm_flag_rx[i],
                rx_power_low_alarm: p11.optical_power_low_alarm_flag_rx[i],
                rx_power_high_warning: p11.optical_power_high_warning_flag_rx[i],
                rx_power_low_warning: p11.optical_power_low_warning_flag_rx[i],
            })
            .collect();
        Ok(ModuleFlags {
            data_not_ready: None,
            interrupt_asserted: Some(!lower.interrupt_deasserted),
            temp_high_alarm: lower.temp_mon_high_alarm_flag,
            temp_low_alarm: lower.temp_mon_low_alarm_flag,
            supply_high_alarm: lower.vcc_mon_high_alarm_flag,
            supply_low_alarm: lower.vcc_mon_low_alarm_flag,
            lanes,
        })
    }
}

/// Round `x` to `places` decimal digits (matches the reference decoder's
/// `round(x, places)` and the C/Go aggregators, so the cross-binding JSON
/// agrees on the same decimal precision).
fn round_to(x: f32, places: u32) -> f32 {
    let factor = 10f32.powi(places as i32);
    (x * factor).round() / factor
}
