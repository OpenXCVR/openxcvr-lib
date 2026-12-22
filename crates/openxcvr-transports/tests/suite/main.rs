//! Consolidated integration tests for `openxcvr-transports`.

#[cfg(target_os = "linux")]
mod eeprom_file;
#[cfg(all(target_os = "linux", feature = "hid", feature = "linux-i2c"))]
mod error_mapping;
#[cfg(feature = "hid")]
mod held_info;
#[cfg(all(target_os = "linux", any(feature = "hid", feature = "linux-i2c")))]
mod host_state;
#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
mod i2cdev_bus;
mod memory;
mod profiles;
mod select_uncertainty;
#[allow(dead_code)]
#[path = "../support/mod.rs"]
mod support;
#[cfg(target_os = "linux")]
mod sx_core;
