//! Consolidated integration tests for `openxcvr-core`.

mod access_v2;
mod cmis_f16;
mod field_catalog;
#[cfg(all(feature = "linux-i2c", target_os = "linux"))]
mod linux_i2c;
mod observation;
mod operation_plans;
mod password_entry_access;
mod program_fields_access;
mod read_planning;
mod scheduling_fencing;
mod selector_state;
mod shared_contracts;
