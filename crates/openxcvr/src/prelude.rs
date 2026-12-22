//! Consumer front door.
//!
//! `use openxcvr::prelude::*;` is the single import for the primary unified
//! API, [`Xcvr`] (`xcvr::Xcvr`): the open functions ([`open_path`],
//! [`open_bytes`], [`open_transport`], [`open_i2c`], [`open_eeprom`],
//! [`open_sx_core`], [`open_kmod`]) and the handle's unified vocabulary ([`Identity`],
//! [`Media`], [`Readings`], [`Health`], [`Status`], [`Summary`]).
//! Everything here is a re-export; the module adds no behaviour. The
//! unified module-state type is [`UnifiedModuleState`]; [`ModuleState`]
//! remains the core trait's vocabulary type.
//!
//! ```no_run
//! use openxcvr::prelude::*;
//!
//! # fn main() -> Result<(), XcvrError> {
//! let mut module = open_path("capture.lower.bin", OpenOptions::default())?;
//! let identity = module.identity()?;
//! println!("identity: {identity:?}");
//! # Ok(()) }
//! ```
//!
//! [`open_bytes`] needs no file: the bytes themselves prove the family and
//! revision at open.
//!
//! ```
//! use openxcvr::prelude::*;
//!
//! # fn main() -> Result<(), XcvrError> {
//! let mut lower = [0u8; 128];
//! lower[0] = 0x18;
//! lower[1] = 0x53;
//! let module = open_bytes(Bytes::Flat(&lower), OpenOptions::default())?;
//! assert_eq!(module.standard().decoded_revision, Rev::CMIS_5_3);
//! # Ok(()) }
//! ```
//!
//! # Advanced layer
//!
//! [`UnifiedModule`] is the retained [`Module`]-trait layer for positional
//! mmap constructors and custom transports. It is not the primary unified
//! API. The per-spec family adapters remain at the crate root.
//!
//! [`evaluate()`](crate::prelude::evaluate) is the alarm/warning threshold decision
//! ([`openxcvr_core::threshold::evaluate`]), not access, thermal, or
//! state-machine evaluation.
//!
//! ```
//! use openxcvr::prelude::*;
//!
//! # fn main() -> Result<(), ModuleError> {
//! let kind = dispatch_identifier(0x03, 0x00)?;
//! assert_eq!(kind, SpecKind::Sff8472);
//! let decision = evaluate(
//!     25.0,
//!     &Thresholds {
//!         high_alarm: Some(80.0),
//!         ..Thresholds::default()
//!     },
//! )
//! .expect("finite measurement and thresholds");
//! assert!(decision.is_within_bounds());
//! # Ok(())
//! # }
//! ```

pub use crate::unified::{detect, dispatch_identifier, Detected, SpecKind, UnifiedModule};
pub use crate::xcvr::pure::{Capability, Reason, Support};
pub use crate::xcvr::ModuleState as UnifiedModuleState;
pub use crate::xcvr::{
    open_bytes, open_eeprom, open_i2c, open_kmod, open_path, open_sx_core, open_transport,
    Applications, Area, Bytes, Concept, Connector, DataPathState, Dbm, ErrorKind, FamilyAccess,
    FamilyModule, FieldData, FieldLocation, FieldReading, Health, HealthVerdict, I2cSource,
    Identity, Lane, LatchedFlags, LeftOut, Media, MediaType, NamedValue, OpenOptions, Page,
    PageSet, RawPage, ReadRequest, Readings, Standard, Status, Step, Summary, TransportErrorDetail,
    TrippedBound, UnresolvedPage, UnresolvedReason, Value, WriteOnlyBits, Xcvr, XcvrError,
};
pub use openxcvr_core::error::{DecodeError, FieldSite, IoError, ModuleError};
pub use openxcvr_core::module::Module;
pub use openxcvr_core::rev::Family;
pub use openxcvr_core::revision_report::{
    field_availability, FieldAvailability, FieldStatus, RevisionReport, RevisionReportError,
    RevisionWindow,
};
pub use openxcvr_core::threshold::{evaluate, ThresholdEvaluation, Thresholds};
pub use openxcvr_core::types::{
    Application, ChecksumStatus, LaneFlags, LaneStatus, ModuleFlags, ModuleIdentifier, ModuleState,
    VendorInfo,
};
pub use openxcvr_core::Rev;
pub use openxcvr_transports::ErrorKind as TransportErrorKind;
