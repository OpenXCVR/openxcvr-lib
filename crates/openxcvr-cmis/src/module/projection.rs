use openxcvr_core::{error::ModuleError, Rev};

use crate::generated;

/// Lower-memory fields used by the module's identity, monitoring and flags.
#[derive(Debug)]
pub(super) struct LowerCommon {
    pub(super) sff8024_identifier: crate::generated::Sff8024Identifier,
    pub(super) cmis_revision: u8,
    pub(super) memory_model: bool,
    pub(super) temp_mon_value: i16,
    pub(super) vcc_mon_voltage: u16,
    pub(super) interrupt_deasserted: bool,
    pub(super) temp_mon_high_alarm_flag: bool,
    pub(super) temp_mon_low_alarm_flag: bool,
    pub(super) vcc_mon_high_alarm_flag: bool,
    pub(super) vcc_mon_low_alarm_flag: bool,
}

/// Page 00h (Administrative) identity fields consumed by `vendor_info`.
#[derive(Debug)]
pub(super) struct Page00Common {
    pub(super) vendor_name: [u8; 16],
    pub(super) vendor_oui: [u8; 3],
    pub(super) vendor_pn: [u8; 16],
    pub(super) vendor_rev: [u8; 2],
    pub(super) vendor_sn: [u8; 16],
    pub(super) date_code_year: [u8; 2],
    pub(super) date_code_month: [u8; 2],
    pub(super) date_code_day_of_month: [u8; 2],
    pub(super) date_code_lot_code: [u8; 2],
}

/// Page 11h (Lane Status) fields used by `lanes` and `flags`. Revision
/// windows (e.g. reserved versus named DP states) belong to the generated
/// readers. This projection carries only the fields present in all seven.
#[derive(Debug)]
pub(super) struct Page11Common {
    pub(super) dp_state_host_lane: [crate::generated::CmisDataPathState; 8],
    pub(super) los_flag_tx: [bool; 8],
    pub(super) cdr_lol_flag_tx: [bool; 8],
    pub(super) adaptive_input_eq_fail_flag_tx: [bool; 8],
    pub(super) cdr_lol_flag_rx: [bool; 8],
    pub(super) optical_power_tx: [u16; 8],
    pub(super) optical_power_rx: [u16; 8],
    pub(super) laser_bias_tx: [u16; 8],
    pub(super) optical_power_high_alarm_flag_tx: [bool; 8],
    pub(super) optical_power_low_alarm_flag_tx: [bool; 8],
    pub(super) optical_power_high_warning_flag_tx: [bool; 8],
    pub(super) optical_power_low_warning_flag_tx: [bool; 8],
    pub(super) optical_power_high_alarm_flag_rx: [bool; 8],
    pub(super) optical_power_low_alarm_flag_rx: [bool; 8],
    pub(super) optical_power_high_warning_flag_rx: [bool; 8],
    pub(super) optical_power_low_warning_flag_rx: [bool; 8],
    pub(super) laser_bias_high_alarm_flag_tx: [bool; 8],
    pub(super) laser_bias_low_alarm_flag_tx: [bool; 8],
    pub(super) laser_bias_high_warning_flag_tx: [bool; 8],
    pub(super) laser_bias_low_warning_flag_tx: [bool; 8],
    pub(super) failure_flag_tx: [bool; 8],
    pub(super) los_flag_rx: [bool; 8],
}

// Only the handle's projected fields are exposed here, never the generated
// union views. No offsets, masks, scaling or semantic remaps are duplicated.
pub(super) trait Projection {
    fn lower(&self, buf: &[u8; 128]) -> LowerCommon;
    fn page_00h(&self, buf: &[u8; 128]) -> Page00Common;
    fn page_11h(&self, buf: &[u8; 128]) -> Page11Common;
    fn page_01h_bias(&self, buf: &[u8; 128]) -> u8;
}

// Implement this uniform projection against each revision's concrete reader
// types. Keep all revision-to-reader bindings in the one selection seam.
macro_rules! projections {
    ($($rev:path => $projection:ident, $readers:ident);+ $(;)?) => {
        $(
            struct $projection;

            impl Projection for $projection {
                fn lower(&self, buf: &[u8; 128]) -> LowerCommon {
                    let page = generated::$readers::CmisLowerMemory::decode(buf);
                    #[cfg(test)]
                    record_decoded_lower_type(std::any::type_name_of_val(&page));
                    LowerCommon {
                        sff8024_identifier: page.sff8024_identifier,
                        cmis_revision: page.cmis_revision,
                        memory_model: page.memory_model,
                        temp_mon_value: page.temp_mon_value,
                        vcc_mon_voltage: page.vcc_mon_voltage,
                        interrupt_deasserted: page.interrupt_deasserted,
                        temp_mon_high_alarm_flag: page.temp_mon_high_alarm_flag,
                        temp_mon_low_alarm_flag: page.temp_mon_low_alarm_flag,
                        vcc_mon_high_alarm_flag: page.vcc_mon_high_alarm_flag,
                        vcc_mon_low_alarm_flag: page.vcc_mon_low_alarm_flag,
                    }
                }

                fn page_00h(&self, buf: &[u8; 128]) -> Page00Common {
                    let page = generated::$readers::CmisPage00hAdministrative::decode(buf);
                    #[cfg(test)]
                    record_decoded_page00_type(std::any::type_name_of_val(&page));
                    Page00Common {
                        vendor_name: page.vendor_name,
                        vendor_oui: page.vendor_oui,
                        vendor_pn: page.vendor_pn,
                        vendor_rev: page.vendor_rev,
                        vendor_sn: page.vendor_sn,
                        date_code_year: page.date_code_year,
                        date_code_month: page.date_code_month,
                        date_code_day_of_month: page.date_code_day_of_month,
                        date_code_lot_code: page.date_code_lot_code,
                    }
                }

                fn page_11h(&self, buf: &[u8; 128]) -> Page11Common {
                    let page = generated::$readers::CmisPage11hLaneStatus::decode(buf);
                    #[cfg(test)]
                    record_decoded_page11_type(std::any::type_name_of_val(&page));
                    Page11Common {
                        dp_state_host_lane: page.dp_state_host_lane,
                        los_flag_tx: page.los_flag_tx,
                        cdr_lol_flag_tx: page.cdr_lol_flag_tx,
                        adaptive_input_eq_fail_flag_tx: page.adaptive_input_eq_fail_flag_tx,
                        cdr_lol_flag_rx: page.cdr_lol_flag_rx,
                        optical_power_tx: page.optical_power_tx,
                        optical_power_rx: page.optical_power_rx,
                        laser_bias_tx: page.laser_bias_tx,
                        optical_power_high_alarm_flag_tx: page.optical_power_high_alarm_flag_tx,
                        optical_power_low_alarm_flag_tx: page.optical_power_low_alarm_flag_tx,
                        optical_power_high_warning_flag_tx: page.optical_power_high_warning_flag_tx,
                        optical_power_low_warning_flag_tx: page.optical_power_low_warning_flag_tx,
                        optical_power_high_alarm_flag_rx: page.optical_power_high_alarm_flag_rx,
                        optical_power_low_alarm_flag_rx: page.optical_power_low_alarm_flag_rx,
                        optical_power_high_warning_flag_rx: page.optical_power_high_warning_flag_rx,
                        optical_power_low_warning_flag_rx: page.optical_power_low_warning_flag_rx,
                        laser_bias_high_alarm_flag_tx: page.laser_bias_high_alarm_flag_tx,
                        laser_bias_low_alarm_flag_tx: page.laser_bias_low_alarm_flag_tx,
                        laser_bias_high_warning_flag_tx: page.laser_bias_high_warning_flag_tx,
                        laser_bias_low_warning_flag_tx: page.laser_bias_low_warning_flag_tx,
                        failure_flag_tx: page.failure_flag_tx,
                        los_flag_rx: page.los_flag_rx,
                    }
                }

                fn page_01h_bias(&self, buf: &[u8; 128]) -> u8 {
                    let page = generated::$readers::CmisPage01hAdvertising::decode(buf);
                    #[cfg(test)]
                    record_decoded_page01_type(std::any::type_name_of_val(&page));
                    page.tx_bias_current_scaling_factor
                }
            }
        )+

        pub(super) fn for_revision(rev: Rev) -> Result<&'static dyn Projection, ModuleError> {
            match rev {
                $($rev => Ok(&$projection),)+
                _ => Err(ModuleError::Unsupported),
            }
        }
    };
}

projections! {
    Rev::CMIS_3_0 => V3_0, v3_0;
    Rev::CMIS_4_0 => V4_0, v4_0;
    Rev::CMIS_5_0 => V5_0, v5_0;
    Rev::CMIS_5_1 => V5_1, v5_1;
    Rev::CMIS_5_2 => V5_2, v5_2;
    Rev::CMIS_5_3 => V5_3, v5_3;
    Rev::CMIS_5_4 => V5_4, v5_4;
}

// Tests observe the compiler-derived type of the actual decoded page, not
// the intended revision. Release builds carry no witness.
#[cfg(test)]
use std::cell::RefCell;

#[cfg(test)]
thread_local! {
    static DECODED_LOWER_TYPES: RefCell<Vec<&'static str>> =
        const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn record_decoded_lower_type(ty: &'static str) {
    DECODED_LOWER_TYPES.with(|log| log.borrow_mut().push(ty));
}

#[cfg(test)]
pub(super) fn take_decoded_lower_types() -> Vec<&'static str> {
    DECODED_LOWER_TYPES.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

#[cfg(test)]
thread_local! {
    static DECODED_PAGE00_TYPES: RefCell<Vec<&'static str>> =
        const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn record_decoded_page00_type(ty: &'static str) {
    DECODED_PAGE00_TYPES.with(|log| log.borrow_mut().push(ty));
}

#[cfg(test)]
pub(super) fn take_decoded_page00_types() -> Vec<&'static str> {
    DECODED_PAGE00_TYPES.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

#[cfg(test)]
thread_local! {
    static DECODED_PAGE11_TYPES: RefCell<Vec<&'static str>> =
        const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn record_decoded_page11_type(ty: &'static str) {
    DECODED_PAGE11_TYPES.with(|log| log.borrow_mut().push(ty));
}

#[cfg(test)]
pub(super) fn take_decoded_page11_types() -> Vec<&'static str> {
    DECODED_PAGE11_TYPES.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

#[cfg(test)]
thread_local! {
    static DECODED_PAGE01_TYPES: RefCell<Vec<&'static str>> =
        const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn record_decoded_page01_type(ty: &'static str) {
    DECODED_PAGE01_TYPES.with(|log| log.borrow_mut().push(ty));
}

#[cfg(test)]
pub(super) fn take_decoded_page01_types() -> Vec<&'static str> {
    DECODED_PAGE01_TYPES.with(|log| std::mem::take(&mut *log.borrow_mut()))
}
