//! Stable errors of the unified API.
use openxcvr_core::{error::ModuleError, DetectError};
use openxcvr_transports::{classify, Error as TransportError};
use std::{error::Error, fmt, sync::Arc};

/// Machine-readable error classification. Match this, not the message.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The module does not support the request.
    Unsupported,
    /// The revision byte is not recognized.
    UnknownRevision,
    /// The identifier byte is not recognized.
    UnknownIdentifier,
    /// Required bytes were not supplied.
    NotSupplied,
    /// Supplied bytes cannot be decoded.
    InvalidData,
    /// The transport failed.
    Transport,
    /// The read would change module state.
    StateChangingRead,
    /// The request cannot be performed by this call.
    InvalidRequest,
    /// The module has not finished startup and cannot supply valid monitor data.
    NotReady,
}
impl ErrorKind {
    /// Complete list of error kinds, in stable interface code order.
    pub const ALL: [ErrorKind; 9] = [
        Self::Unsupported,
        Self::UnknownRevision,
        Self::UnknownIdentifier,
        Self::NotSupplied,
        Self::InvalidData,
        Self::Transport,
        Self::StateChangingRead,
        Self::InvalidRequest,
        Self::NotReady,
    ];

    /// Stable spelling shared by the language surfaces.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::UnknownRevision => "unknown_revision",
            Self::UnknownIdentifier => "unknown_identifier",
            Self::NotSupplied => "not_supplied",
            Self::InvalidData => "invalid_data",
            Self::Transport => "transport",
            Self::StateChangingRead => "state_changing_read",
            Self::InvalidRequest => "invalid_request",
            Self::NotReady => "not_ready",
        }
    }
}

/// Structured provenance of a failure reported by `openxcvr-transports`.
/// Equality compares only the kind and write uncertainty, not the source.
#[derive(Debug, Clone)]
pub struct TransportErrorDetail {
    /// The transport's classification, independent of the unified error kind.
    pub kind: openxcvr_transports::ErrorKind,
    /// A write (including a page or bank selection) may have reached the device.
    pub write_may_have_applied: bool,
    source: Option<Arc<dyn Error + Send + Sync>>,
}
impl PartialEq for TransportErrorDetail {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.write_may_have_applied == other.write_may_have_applied
    }
}
impl Eq for TransportErrorDetail {}

/// One error shape for all unified calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcvrError {
    kind: ErrorKind,
    subject: Option<String>,
    message: String,
    transport_detail: Option<TransportErrorDetail>,
}
impl XcvrError {
    /// Construct the unified error shape for language interfaces and transports.
    pub fn new(kind: ErrorKind, subject: Option<String>, message: impl Into<String>) -> Self {
        Self {
            kind,
            subject,
            message: message.into(),
            transport_detail: None,
        }
    }
    pub(super) fn with_transport_source(mut self, source: TransportError) -> Self {
        self.transport_detail = Some(TransportErrorDetail {
            kind: source.kind,
            write_may_have_applied: source.write_may_have_applied,
            source: Some(Arc::new(source)),
        });
        self
    }
    pub(super) fn with_transport_cause(
        self,
        error: &(dyn Error + 'static),
        redacted_detail: Option<&str>,
    ) -> Self {
        let Some(source) = classify::transport_failure(error) else {
            return self;
        };
        let source = match redacted_detail {
            // Keep the typed cause classifiable without retaining raw text or
            // any caller-supplied error in the redacted source chain.
            Some(detail) => TransportError {
                kind: source.kind,
                write_may_have_applied: source.write_may_have_applied,
                detail: detail.into(),
            },
            None => source.clone(),
        };
        self.with_transport_source(source)
    }
    pub(super) fn append_message(mut self, suffix: &str) -> Self {
        self.message.push_str(suffix);
        self
    }
    pub(super) fn with_subject(mut self, subject: &str) -> Self {
        self.subject = Some(subject.into());
        self
    }
    /// Machine-readable classification.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }
    /// Concept or source concerned, when applicable.
    pub fn subject(&self) -> Option<&str> {
        self.subject.as_deref()
    }
    /// Sentence intended for people.
    pub fn message(&self) -> &str {
        &self.message
    }
    /// Transport kind and write uncertainty, when a typed transport cause is known.
    /// The source of a redacted error retains these facts but no raw transport text.
    pub fn transport_detail(&self) -> Option<&TransportErrorDetail> {
        self.transport_detail.as_ref()
    }

    /// A failed transfer on a caller's transport, keeping the transport's own
    /// classification. `subject` names the operation.
    pub fn from_transfer(subject: &str, error: &ModuleError) -> Self {
        Self::new(
            ErrorKind::Transport,
            Some(subject.into()),
            error.to_string(),
        )
        .with_transport_cause(error, None)
    }

    /// Convert an adapter error while retaining its classification and diagnostic message.
    pub fn from_module_error(error: ModuleError) -> Self {
        let (kind, message) = match &error {
            ModuleError::Detection(cause) => {
                let kind = match cause.as_ref() {
                    DetectError::UnsupportedRev { .. } => ErrorKind::UnknownRevision,
                    DetectError::Transport(_) => ErrorKind::Transport,
                    _ => ErrorKind::InvalidData,
                };
                (kind, format!("{error}: {cause}"))
            }
            ModuleError::UnknownIdentifier(_) => (ErrorKind::UnknownIdentifier, error.to_string()),
            ModuleError::Io(_) => (ErrorKind::Transport, error.to_string()),
            ModuleError::Unsupported | ModuleError::UnsupportedField { .. } => {
                (ErrorKind::Unsupported, error.to_string())
            }
            ModuleError::Decode(_) => (ErrorKind::InvalidData, error.to_string()),
            _ => (ErrorKind::InvalidData, error.to_string()),
        };
        let unified = Self::new(kind, None, message);
        if kind == ErrorKind::Transport {
            unified.with_transport_cause(&error, None)
        } else {
            unified
        }
    }
}

impl fmt::Display for XcvrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl Error for XcvrError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.transport_detail()?
            .source
            .as_deref()
            .map(|source| source as _)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openxcvr_transports::ErrorKind as TransportKind;

    #[test]
    fn equality_includes_transport_facts_but_not_the_source() {
        fn require_traits<T: Clone + PartialEq + Eq>() {}
        require_traits::<XcvrError>();

        let unified = || XcvrError::new(ErrorKind::Transport, None, "same message");
        let first = unified().with_transport_source(TransportError::new(TransportKind::Busy, "a"));
        let second = unified().with_transport_source(TransportError::new(TransportKind::Busy, "b"));
        let mut no_source = first.clone();
        no_source.transport_detail.as_mut().unwrap().source = None;
        assert_eq!(first, second);
        assert_eq!(first, no_source);
        assert_ne!(first, unified());
        assert_ne!(
            first,
            unified().with_transport_source(TransportError::new(TransportKind::Timeout, "a"))
        );
        assert_ne!(
            first,
            unified()
                .with_transport_source(TransportError::new(TransportKind::Busy, "a").uncertain())
        );
    }

    #[test]
    fn module_errors_map_to_unified_kinds() {
        use openxcvr_core::error::FieldSite;

        let site = FieldSite::new("00h", 0x50, 14, "temperature");
        for (error, kind, detail) in [
            (
                DetectError::UnsupportedRev {
                    detected_byte: 0x60,
                    known_revs: &[],
                }
                .into(),
                ErrorKind::UnknownRevision,
                "0x60",
            ),
            (
                ModuleError::UnknownIdentifier(0xff),
                ErrorKind::UnknownIdentifier,
                "0xff",
            ),
            (
                ModuleError::Io("bus gone".into()),
                ErrorKind::Transport,
                "bus gone",
            ),
            (
                ModuleError::Unsupported,
                ErrorKind::Unsupported,
                "not exposed",
            ),
            (
                ModuleError::unsupported_field(site.clone()),
                ErrorKind::Unsupported,
                "temperature",
            ),
            (
                ModuleError::decode_at(site, "invalid checksum"),
                ErrorKind::InvalidData,
                "invalid checksum",
            ),
        ] {
            let error = XcvrError::from_module_error(error);
            assert_eq!(error.kind(), kind);
            assert!(error.message().contains(detail), "{error}");
        }
    }

    #[test]
    fn detection_transport_error_keeps_typed_transport_detail() {
        use openxcvr_core::error::IoError;

        let cause = TransportError::new(TransportKind::Timeout, "probe timed out").uncertain();
        let io = ModuleError::Io(IoError::with_source(cause.to_string(), cause));
        let error = XcvrError::from_module_error(ModuleError::from(DetectError::Transport(io)));
        assert_eq!(error.kind(), ErrorKind::Transport);
        assert!(error.message().contains("probe timed out"));
        let detail = error.transport_detail().unwrap();
        assert_eq!(detail.kind, TransportKind::Timeout);
        assert!(detail.write_may_have_applied);
        assert!(classify::is_timeout(&error));
    }

    #[test]
    fn complete_kind_list() {
        for kind in ErrorKind::ALL {
            // A new kind must be added to ALL; this match is intentionally exhaustive.
            let index = match kind {
                ErrorKind::Unsupported => 0,
                ErrorKind::UnknownRevision => 1,
                ErrorKind::UnknownIdentifier => 2,
                ErrorKind::NotSupplied => 3,
                ErrorKind::InvalidData => 4,
                ErrorKind::Transport => 5,
                ErrorKind::StateChangingRead => 6,
                ErrorKind::InvalidRequest => 7,
                ErrorKind::NotReady => 8,
            };
            assert_eq!(ErrorKind::ALL[index], kind);
        }
    }
}
