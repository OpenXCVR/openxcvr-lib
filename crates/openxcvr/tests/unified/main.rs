//! Consolidated unified API integration tests for `openxcvr`.

#[allow(dead_code)]
#[path = "../support/independent.rs"]
mod independent;
mod unified_application_select;
mod unified_capture_layouts;
mod unified_compose;
mod unified_controls;
mod unified_correctness;
mod unified_diagnostics;
mod unified_error_provenance;
mod unified_execute;
mod unified_firmware_stepper;
mod unified_handle;
mod unified_health;
mod unified_hotswap_and_safety;
mod unified_io_discipline;
mod unified_json;
mod unified_lane_editions;
#[cfg(target_os = "linux")]
mod unified_live_opens;
mod unified_media_applications;
mod unified_media_details;
mod unified_media_lanes;
mod unified_media_power;
mod unified_media_reach;
mod unified_media_type;
mod unified_media_wavelength;
mod unified_no_zero;
mod unified_pure;
mod unified_readings;
mod unified_status;
mod unified_steps;
mod unified_support_matrix;
mod unified_tables;
mod unified_underneath;
mod unified_vdm_firmware;
