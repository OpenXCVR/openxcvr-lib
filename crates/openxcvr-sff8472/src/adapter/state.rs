use super::a2h::A2h;
use super::flags::{
    TEMP_HIGH_ALARM, TEMP_HIGH_WARNING, TEMP_LOW_ALARM, TEMP_LOW_WARNING, VCC_HIGH_ALARM,
    VCC_HIGH_WARNING, VCC_LOW_ALARM, VCC_LOW_WARNING,
};
use super::pages::{read_a0h, read_a2h};
use openxcvr_core::{error::ModuleError, transport::Transport, types::ModuleState};

use crate::ctx::Ctx;

/// Reads module state from the projected A0h and A2h pages.
///
/// `data_not_ready` decodes the explicit A2h:110.0 Data_Not_Ready bit
/// (Table 9-16). SFF-8472 has no interrupt line, so `interrupt_asserted`
/// stays `None`.
///
/// The status string uses live A2h:110 pin states (Table 9-16), not
/// the A0h option advertisements. A0h:92.6 still controls `no_ddi`.
/// Temperature and VCC alarms and warnings aggregate both directions
/// from the A2h diagnostics projection (Table 9-17).
pub(super) fn module_state(
    t: &mut dyn Transport,
    ctx: Option<Ctx>,
) -> Result<ModuleState, ModuleError> {
    let a0h = read_a0h(t, ctx)?;
    if !a0h.digital_diagnostics_implemented {
        return Ok(ModuleState {
            status: "no_ddi".to_string(),
            data_not_ready: None,
            interrupt_asserted: None,
            temp_alarm: false,
            temp_warning: false,
            vcc_alarm: false,
            vcc_warning: false,
        });
    }
    let mut access =
        A2h::from_advertisement(t, a0h.diagnostics_type).ok_or(ModuleError::Unsupported)?;
    let a2h = read_a2h(&mut access, ctx)?;
    let f = &a2h.alarm_warning_flag;

    let mut status_parts = Vec::new();
    if a2h.tx_fault_state || a2h.rx_los_state {
        status_parts.push("fault".to_string());
    }
    if a2h.tx_disable_state {
        status_parts.push("tx_disabled".to_string());
    }
    if status_parts.is_empty() {
        status_parts.push("operational".to_string());
    }

    Ok(ModuleState {
        status: status_parts.join(","),
        data_not_ready: Some(a2h.data_not_ready), // A2h:110.0, Table 9-16
        interrupt_asserted: None,                 // SFF-8472 has no explicit interrupt bit
        temp_alarm: f[TEMP_HIGH_ALARM] || f[TEMP_LOW_ALARM],
        temp_warning: f[TEMP_HIGH_WARNING] || f[TEMP_LOW_WARNING],
        vcc_alarm: f[VCC_HIGH_ALARM] || f[VCC_LOW_ALARM],
        vcc_warning: f[VCC_HIGH_WARNING] || f[VCC_LOW_WARNING],
    })
}
