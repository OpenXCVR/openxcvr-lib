//! Pure management decisions over caller-supplied values.
//!
//! [`scheduling`], [`operations`], [`cache`], [`lifecycle`], and [`thermal`]
//! return decisions, states, or planned effects.
//! They do not own a module, cache, clock, admission queue, or executor.
//! Coordinate and stamp types stay in [`crate::types::management`], which
//! re-exports these modules so
//! `openxcvr_core::types::management::{scheduling, operations, cache, lifecycle, thermal}`
//! are the same types as the ones declared here.

pub mod cache;
pub mod lifecycle;
pub mod operations;
pub mod scheduling;
pub mod thermal;

pub use cache::*;
pub use lifecycle::*;
pub use operations::*;
pub use scheduling::*;
pub use thermal::*;
