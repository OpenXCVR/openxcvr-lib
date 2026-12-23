#![doc(html_root_url = "https://docs.rs/openxcvr/0.3.0")]
#![warn(missing_docs)]
//! Unified Rust API for SFF-8636, SFF-8472, and CMIS pluggable optical and copper network
//! transceivers.
//!
//! Network transceivers are managed through register reads and writes against a paged
//! byte-addressable memory map. Three governing standards describe overlapping memory models
//! with different vocabularies for the same concepts:
//!
//! - **CMIS** — QSFP-DD, OSFP, DSFP and the other CMIS form factors. Banked + paged upper
//!   memory. Lower-memory byte 1 is the revision; 3.0, 4.0 and 5.0–5.4 are known.
//! - **SFF-8636** — QSFP+, QSFP28. Paged upper memory. Lower-memory byte 1 is the
//!   compliance code.
//! - **SFF-8472** — SFP, SFP+, SFP28. Two-address (A0h + A2h) map with paged regions. A0h
//!   byte 94 is the compliance code.
//!
//! [`crate::core::Rev::known_for`] lists the revisions each family recognizes. All three
//! families share a large fragment of vocabulary (vendor identity strings, telemetry
//! encodings, threshold ordering, SFF-8024 enum tables) but diverge in others.
//!
//! # Quick start
//!
//! The unified `xcvr` API is the front door. [`open_path`] opens a capture
//! on disk, [`open_bytes`] opens supplied bytes, and [`open_transport`],
//! [`open_i2c`], [`open_eeprom`], [`open_sx_core`], `open_mst` and [`open_kmod`] open
//! caller-owned or live sources; each returns an [`Xcvr`] handle whose queries answer in
//! the unified vocabulary ([`Identity`], [`Media`], [`Readings`],
//! [`Health`], [`Status`]) and carry the [`Standard`] they were decoded
//! under. Opening reads the identifier and the revision byte. An unknown
//! identifier is refused; an unknown revision is refused unless
//! [`OpenOptions::assume_nearest_revision`] is set for that open, and then
//! the result's [`Standard::assumed`] is `true`. [`prelude`] is the single
//! import for the types a consumer touches: `use openxcvr::prelude::*;`.
//! The same curated front-door names are also re-exported at the crate root.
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
//! The repository's Rust quickstart (`docs/guides/quickstart.md`) builds a
//! complete program against the committed synthetic sample, and
//! `crates/openxcvr/examples/` holds runnable examples.
//!
//! # Caller-owned acquisition
//!
//! A caller that performs its own I/O does not need a source-backed handle.
//! [`Step`] (from [`Step::open`] or a handle's `begin_*` methods) returns
//! each read the library needs; the caller performs it and supplies the bytes.
//! [`xcvr::pure`] plans and decodes over a caller-owned snapshot and performs
//! no I/O. A control plan lists the writes for the caller to perform, and the
//! procedure steppers in [`xcvr`] return the next read, write or wait; the
//! caller executes it and decides what to do after a failure. The older
//! supplied-input modules [`observation`], [`catalog`] and [`live`] remain
//! for basic observations, catalog-resolved fields and identity.
//!
//! # Advanced layer
//!
//! The retained [`Module`] trait is the canonical L2 surface; per-spec adapters
//! translate from this CMIS-named vocabulary down to each spec's native
//! L1 location. It is a separate API, not another name for [`Xcvr`].
//! Construct a [`UnifiedModule`] via the spec-specific
//! positional `open_*_mmap` constructors —
//! [`UnifiedModule::open_sff8472_mmap`], [`UnifiedModule::open_sff8636_mmap`], or
//! [`UnifiedModule::open_cmis_mmap`] — or box an adapter built over your own
//! transport with [`UnifiedModule::open_custom`]. Power users can downcast to the
//! spec-native module type via the [`UnifiedModule`] enum's variants.
//!
//! The SFF `open_*_mmap` constructors do not detect a revision, so
//! [`Module::detected_rev`] is `None` for them. [`UnifiedModule::open_cmis_mmap`]
//! detects the CMIS revision and needs lower memory plus Pages 00h–05h; no committed
//! CMIS capture includes Pages 03h–05h, so CMIS fixtures open through
//! [`CmisModule::from_bytes`] instead.
//!
//! ```no_run
//! use openxcvr::{Module, UnifiedModule};
//!
//! # #[allow(deprecated)]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let module = UnifiedModule::open_sff8636_mmap(
//!     "tests/fixtures/sff-8636/finisar-ftl410qe3c-40g-sr4.lower.bin",
//!     "tests/fixtures/sff-8636/finisar-ftl410qe3c-40g-sr4.page-00h.bin",
//!     "tests/fixtures/sff-8636/finisar-ftl410qe3c-40g-sr4.page-01h.bin",
//!     "tests/fixtures/sff-8636/finisar-ftl410qe3c-40g-sr4.page-02h.bin",
//!     "tests/fixtures/sff-8636/finisar-ftl410qe3c-40g-sr4.page-03h.bin",
//! )?;
//! let info = module.vendor_info()?;
//! println!("vendor: {}", info.name);
//! # Ok(()) }
//! ```
//!
//! # Dispatch
//!
//! [`dispatch_identifier`] takes byte 0 (the SFF-8024 Identifier) plus byte 1 and
//! returns a [`SpecKind`] for callers who need to inspect the spec-family decision
//! without opening a module. QSFP-DD (`0x18`) and OSFP (`0x19`) are CMIS whatever
//! byte 1 says, and byte 1 is then the CMIS revision (SFF-8024 Rev 4.14 Table 3-1
//! names CMIS as their only management interface). Byte 1 does not affect routing
//! for any identifier. Routing is not revision admission.

/// Generated from `schemas/unified`. The front door re-exports its intentional
/// types later. Public only so the integration tests can reach it.
#[doc(hidden)]
pub mod generated {
    /// Unified surface emitted from the vocabulary and the family bindings.
    pub mod unified;
}
pub mod catalog;
pub(crate) mod engine;
pub mod live;
pub mod observation;
pub mod prelude;
pub mod programming;
pub mod raw;
pub mod raw_read;
pub mod raw_write;
pub mod rich;
pub mod unified;
pub mod validated_write;
pub mod xcvr;

#[cfg(doctest)]
mod doc_snippets;

// Unified front door: the curated `xcvr` API at the crate root. The same
// names are available through `prelude`; `xcvr::ModuleState` is renamed
// here (and in the prelude) so it does not collide with the core
// `ModuleState` vocabulary type.
pub use xcvr::pure::{Capability, Reason, Support};
pub use xcvr::ModuleState as UnifiedModuleState;
pub use xcvr::{
    open_bytes, open_eeprom, open_i2c, open_kmod, open_path, open_sx_core, open_transport,
    Applications, Area, Bytes, Concept, Connector, DataPathState, Dbm, ErrorKind, FamilyAccess,
    FamilyModule, FieldData, FieldLocation, FieldReading, Health, HealthVerdict, I2cSource,
    Identity, Lane, LatchedFlags, LeftOut, Media, MediaType, NamedValue, OpenOptions, Page,
    PageSet, RawPage, ReadRequest, Readings, Standard, Status, Step, Summary, TransportErrorDetail,
    TrippedBound, UnresolvedPage, UnresolvedReason, Value, WriteOnlyBits, Xcvr, XcvrError,
};

#[cfg(target_os = "linux")]
pub use xcvr::{open_mst, read_mst_switch, MstCage, MstSwitch, MstTarget};

// Advanced layer: the unified any-version detection entry points and the
// positional `UnifiedModule` constructors.
pub use unified::{detect, dispatch_identifier, Detected, SpecKind, UnifiedModule};

// Curated re-exports: the most consumer-facing types from openxcvr-core promoted to crate root.
// Power users can still reach everything via `openxcvr::core::*`.
pub use openxcvr_core::access;
pub use openxcvr_core::error::ModuleError;
pub use openxcvr_core::module::Module;
pub use openxcvr_core::types::{
    ChecksumEntry, ChecksumStatus, LaneFlags, LaneStatus, ModuleFlags, ModuleIdentifier, VendorInfo,
};

// Per-spec adapter types — promoted so consumers can match on `UnifiedModule` variants
// or instantiate adapters directly without a `use openxcvr_<spec>::` line.
pub use openxcvr_cmis::{
    capability_meanings, firmware_info, firmware_management_features, managed_cdb, CmisModule,
};
pub use openxcvr_sff8472::adapter::Sff8472Module;
pub use openxcvr_sff8636::adapter::Sff8636Module;

// Transport failure classification works on both XcvrError and ModuleError.
// Re-export it so callers need no extra dependency.
pub use openxcvr_transports::{classify, ErrorKind as TransportErrorKind};

// Power-user access to the full openxcvr-core surface.
pub use openxcvr_core as core;
