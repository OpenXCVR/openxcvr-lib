//! Actions and caller reports for procedures that do not execute their own I/O.

use openxcvr_core::types::management::Range;
use std::time::Duration;

/// The next caller action, or the terminal outcome of a procedure.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StepAction<T, E> {
    /// Perform one write with this exact transport footprint.
    Write {
        /// Address, page, bank, offset and length.
        range: Range,
        /// Bytes to write, exactly `range.len` bytes.
        bytes: Vec<u8>,
    },
    /// Perform one read with this exact transport footprint.
    Read {
        /// Address, page, bank, offset and length.
        range: Range,
    },
    /// Wait for a caller-chosen duration within the inclusive bounds.
    Wait {
        /// Minimum wait.
        min: Duration,
        /// Maximum wait (`Duration::MAX` if the protocol imposes no upper bound).
        max: Duration,
    },
    /// The procedure has finished; no more actions are needed.
    Finished {
        /// The procedure-specific result.
        outcome: T,
    },
    /// Do not perform more actions. Effects already attempted are not undone.
    Failure {
        /// The cause of the stop.
        reason: StepFailure<E>,
    },
}

/// The result of performing the current action, excluding its elapsed time.
#[derive(Debug)]
#[non_exhaustive]
pub enum StepOutcome {
    /// The write succeeded.
    Written,
    /// The read succeeded and returned these bytes.
    Read(Vec<u8>),
    /// The caller waited; pass the actual duration when reporting this result.
    Waited,
    /// The caller declined or could not complete the action. For a write this
    /// does not prove that the module did not observe the write.
    Failed(String),
}

/// Why a procedure stopped before success.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StepFailure<E> {
    /// The caller reported a failed or declined action.
    ActionFailed(String),
    /// The supplied outcome did not match the outstanding action.
    UnexpectedOutcome,
    /// A successful read did not supply the exact number of bytes requested.
    ReadLength {
        /// Number of requested bytes.
        expected: usize,
        /// Number of supplied bytes.
        actual: usize,
    },
    /// The reported wait was outside the issued bounds.
    WaitOutOfBounds,
    /// A protocol- or procedure-specific failure.
    Procedure(E),
}

impl<T, E> StepAction<T, E> {
    pub(super) fn is_terminal(&self) -> bool {
        matches!(self, Self::Finished { .. } | Self::Failure { .. })
    }

    pub(super) fn accept(
        &self,
        outcome: StepOutcome,
        elapsed: Duration,
    ) -> Result<Vec<u8>, StepFailure<E>> {
        match (self, outcome) {
            (_, StepOutcome::Failed(message)) => Err(StepFailure::ActionFailed(message)),
            (Self::Write { .. }, StepOutcome::Written) => Ok(Vec::new()),
            (Self::Read { range }, StepOutcome::Read(bytes)) => {
                let expected = usize::from(range.len);
                if bytes.len() != expected {
                    return Err(StepFailure::ReadLength {
                        expected,
                        actual: bytes.len(),
                    });
                }
                Ok(bytes)
            }
            (Self::Wait { min, max }, StepOutcome::Waited) => {
                if (*min..=*max).contains(&elapsed) {
                    Ok(Vec::new())
                } else {
                    Err(StepFailure::WaitOutOfBounds)
                }
            }
            _ => Err(StepFailure::UnexpectedOutcome),
        }
    }
}
