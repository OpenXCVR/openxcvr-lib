//! Stable errors of the unified API.
use std::fmt;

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
}
impl ErrorKind {
    /// Complete list of error kinds, in stable interface code order.
    pub const ALL: [ErrorKind; 8] = [
        Self::Unsupported,
        Self::UnknownRevision,
        Self::UnknownIdentifier,
        Self::NotSupplied,
        Self::InvalidData,
        Self::Transport,
        Self::StateChangingRead,
        Self::InvalidRequest,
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
        }
    }
}

/// One error shape for all unified calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcvrError {
    kind: ErrorKind,
    subject: Option<String>,
    message: String,
}
impl XcvrError {
    /// Construct the unified error shape for language interfaces and transports.
    pub fn new(kind: ErrorKind, subject: Option<String>, message: impl Into<String>) -> Self {
        Self {
            kind,
            subject,
            message: message.into(),
        }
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
}
impl fmt::Display for XcvrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for XcvrError {}

#[cfg(test)]
mod tests {
    use super::ErrorKind;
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
            };
            assert_eq!(ErrorKind::ALL[index], kind);
        }
    }
}
