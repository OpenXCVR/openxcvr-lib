//! Classify errors whose cause came from this crate's transport layer,
//! so callers can branch on the actionable condition without walking the
//! source chain themselves.
//!
//! The paged memory layer wraps every transport failure as
//! [`ModuleError::Io`] while preserving this crate's [`Error`] in the
//! `Error::source` chain. These helpers walk that chain and answer the two
//! questions a caller usually has:
//!
//! - [`is_timeout`] — did a transfer deadline expire?
//! - [`is_retryable`] — is resubmitting the identical operation safe?
//!
//! An error with no transport failure in its source chain answers
//! `false` to both: it is either not transport-caused or not classifiable
//! from here, and the caller should inspect it directly.
//!
//! [`ModuleError`]: openxcvr_core::error::ModuleError
//! [`ModuleError::Io`]: openxcvr_core::error::ModuleError::Io

use crate::Error;
use error_ref::AsDynError;

mod error_ref {
    use std::error::Error;

    // A generic `Error + ?Sized` cannot be coerced to `dyn Error` on stable
    // Rust. Handle the sized and trait-object inputs separately so the walk
    // can downcast the original error, not just its sources.
    pub trait AsDynError: Error + 'static {
        fn as_dyn_error(&self) -> &(dyn Error + 'static);
    }

    impl<T: Error + 'static> AsDynError for T {
        fn as_dyn_error(&self) -> &(dyn Error + 'static) {
            self
        }
    }

    macro_rules! impl_error_ref {
        ($($object:ty),+ $(,)?) => {$(
            impl AsDynError for $object {
                fn as_dyn_error(&self) -> &(dyn Error + 'static) {
                    self
                }
            }
        )+};
    }
    impl_error_ref!(
        dyn Error,
        dyn Error + Send,
        dyn Error + Sync,
        dyn Error + Send + Sync
    );
}

/// The first transport-layer [`Error`] at or below `error`, if any.
///
/// Walks the whole `Error::source` chain (a `ModuleError::Detection` can
/// nest a transport-caused `ModuleError::Io` two levels down). `None`
/// means no transport-layer failure is visible — never guess a cause.
pub fn transport_failure(error: &(impl AsDynError + ?Sized)) -> Option<&Error> {
    let mut source = Some(error.as_dyn_error());
    while let Some(current) = source {
        if let Some(transport) = current.downcast_ref::<Error>() {
            return Some(transport);
        }
        // `Box<Error>` and `Arc<Error>` are errors themselves whose `source()`
        // skips the wrapped value, so look through them explicitly.
        if let Some(transport) = current.downcast_ref::<Box<Error>>() {
            return Some(transport);
        }
        if let Some(transport) = current.downcast_ref::<std::sync::Arc<Error>>() {
            return Some(transport);
        }
        source = current.source();
    }
    None
}

/// True when a transport transfer deadline expired ([`Error::is_timeout`]).
/// See [`transport_failure`] for how the cause is located.
pub fn is_timeout(error: &(impl AsDynError + ?Sized)) -> bool {
    transport_failure(error).is_some_and(Error::is_timeout)
}

/// True when the error was caused by a transport failure that may
/// clear by itself, and resubmitting the identical operation is not
/// known-harmful ([`Error::is_retryable`]). A failure whose write may have
/// applied is never retryable. `false` also covers non-transport-caused
/// errors and opaque transport I/O the caller must inspect itself.
///
/// This says nothing about retry *policy* (delay, backoff, attempt budget) —
/// that stays with the caller. This predicate only knows the transport
/// failure, not the operation's read effects. Do not use it to replay
/// a clear-on-read or acknowledge-on-read access.
pub fn is_retryable(error: &(impl AsDynError + ?Sized)) -> bool {
    transport_failure(error).is_some_and(Error::is_retryable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Error, ErrorKind};
    use openxcvr_core::error::{IoError, ModuleError};

    fn wrap(kind: ErrorKind, uncertain: bool) -> ModuleError {
        let mut transport = Error::new(kind, "test double failure");
        if uncertain {
            transport = transport.uncertain();
        }
        ModuleError::Io(IoError::with_source(transport.to_string(), transport))
    }

    #[test]
    fn timeout_is_classified_through_the_source_chain() {
        let error = wrap(ErrorKind::Timeout, false);
        assert!(is_timeout(&error));
        assert!(transport_failure(&error).is_some());
    }

    #[test]
    fn dyn_error_classifies_root_and_nested_causes() {
        let error = wrap(ErrorKind::Timeout, false);
        let nested: &(dyn std::error::Error + 'static) = &error;
        let transport = transport_failure(nested).unwrap();
        let direct: &(dyn std::error::Error + Send + Sync) = transport;
        assert_eq!(transport_failure(direct), Some(transport));
        assert!(is_timeout(direct));
        assert!(is_retryable(direct));
    }

    #[test]
    fn smart_pointer_roots_and_wrapped_module_errors_classify() {
        use std::sync::Arc;
        let root = || Error::new(ErrorKind::Timeout, "test double failure");
        assert!(is_timeout(&Arc::new(root())));
        assert!(is_timeout(&Box::new(root())));
        assert!(is_timeout(&Arc::new(wrap(ErrorKind::Timeout, false))));
        assert!(!is_retryable(&Arc::new(root().uncertain())));
    }

    #[test]
    fn retryable_requires_uncertain_free_transient_kind() {
        assert!(is_retryable(&wrap(ErrorKind::Busy, false)));
        assert!(is_retryable(&wrap(ErrorKind::Nack, false)));
        assert!(is_retryable(&wrap(ErrorKind::Timeout, false)));
        // A write that may have applied is never safe to replay.
        assert!(!is_retryable(&wrap(ErrorKind::Timeout, true)));
        assert!(!is_retryable(&wrap(ErrorKind::Disconnected, false)));
        assert!(!is_retryable(&wrap(ErrorKind::PermissionDenied, false)));
        assert!(!is_retryable(&wrap(ErrorKind::Protocol, false)));
    }

    #[test]
    fn non_transport_errors_are_not_classified_as_transport_failures() {
        assert!(transport_failure(&ModuleError::Unsupported).is_none());
        assert!(!is_timeout(&ModuleError::Unsupported));
        let message_only = ModuleError::Io("read-only transport".into());
        assert!(transport_failure(&message_only).is_none());
    }

    #[test]
    fn detection_nested_transport_failure_is_found() {
        // DetectError::Transport wraps a ModuleError that wraps this crate's
        // Error: the chain is walked all the way down.
        let nested = openxcvr_core::DetectError::Transport(wrap(ErrorKind::Timeout, false));
        let error = ModuleError::Detection(Box::new(nested));
        assert!(is_timeout(&error));
    }
}
