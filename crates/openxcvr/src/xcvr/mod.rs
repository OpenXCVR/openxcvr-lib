//! Unified, schema-driven transceiver API. The pure layer performs no I/O.
pub mod error;
pub mod pure;
pub mod revision;
pub use crate::generated::unified::{Area, Concept, Identity, Standard, Value};
pub use error::{ErrorKind, XcvrError};
pub use revision::OpenOptions;
