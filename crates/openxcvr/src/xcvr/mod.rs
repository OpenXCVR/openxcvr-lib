//! Unified, schema-driven transceiver API. The pure layer performs no I/O.
mod application_select;
mod captures;
pub mod compose;
pub mod controls;
mod diagnostics;
pub mod error;
mod execute;
mod firmware;
mod firmware_update;
mod handle;
mod health;
mod indexed;
pub mod json;
#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
mod kmod;
mod media;
mod monitoring;
mod open;
pub mod pure;
mod readings;
pub mod revision;
mod status;
mod stepper;
mod summary;
pub mod underneath;
pub use crate::generated::unified::{
    Applications, Area, Concept, Connector, DataPathState, Dbm, Firmware, Health, HealthVerdict,
    Identity, Lane, LatchedFlags, Media, MediaType, ModuleState, Monitoring, NamedValue, Readings,
    Standard, Status, TrippedBound, Value,
};
pub use application_select::{
    plan_select_application, ApplicationSelectFailure, ApplicationSelectOutcome,
    ApplicationSelectStepper,
};
pub use controls::{ControlConfirmation, ControlLanes, ControlPlan, ControlRequest, ControlWrite};
pub use diagnostics::{
    plan_diagnostics, DiagnosticMeasurement, DiagnosticsOutcome, DiagnosticsStepper,
};
pub use error::{ErrorKind, TransportErrorDetail, XcvrError};
pub use execute::{apply_application_select, apply_control, run_cdb, CdbReply, ControlOutcome};
pub use firmware_update::{
    plan_firmware_update, FirmwareFailure, FirmwareUpdateOutcome, FirmwareUpdateStepper,
};
pub use handle::{ReadRequest, Step, Xcvr};
#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
pub use open::open_i2c_transport;
#[doc(hidden)]
pub use open::open_unlabelled_bytes;
pub use open::{
    open_bytes, open_eeprom, open_i2c, open_kmod, open_path, open_sx_core, open_transport, Bytes,
    I2cSource, Page,
};
#[cfg(target_os = "linux")]
pub use open::{
    open_eeprom_transport, open_mst, open_mst_transport, open_sx_core_transport, read_mst_switch,
};
#[cfg(target_os = "linux")]
pub use openxcvr_transports::mst_vsc::{MstCage, MstSwitch, MstTarget};
pub use revision::OpenOptions;
pub use stepper::{StepAction, StepFailure, StepOutcome};
pub use summary::Summary;
pub use underneath::{
    FamilyAccess, FamilyModule, FieldData, FieldLocation, FieldReading, LeftOut, PageSet, RawPage,
    UnresolvedPage, UnresolvedReason, WriteOnlyBits,
};
