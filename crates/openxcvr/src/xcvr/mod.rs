//! Unified, schema-driven transceiver API. The pure layer performs no I/O.
pub mod compose;
pub mod error;
mod handle;
pub mod json;
mod open;
pub mod pure;
pub mod revision;
pub use crate::generated::unified::{Area, Concept, Identity, Standard, Value};
pub use error::{ErrorKind, XcvrError};
pub use handle::{ReadRequest, Step, Xcvr};
pub use open::{open_bytes, open_path, open_transport, Bytes};
pub use revision::OpenOptions;
