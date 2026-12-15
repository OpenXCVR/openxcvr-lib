//! Transfer steps for caller-driven CMIS operation walks.
//!
//! Each reduction consumes the plan for one outstanding transfer. These are
//! protocol steps, not admission or transfer receipts: the owner must correlate
//! the result, enforce module/selector custody and exclusive access, and choose
//! poll cadence and any wall-clock deadline. Do not retry a failed write by
//! replaying the plan. No rollback or retry is implied by a terminal error.

use openxcvr_core::{error::ModuleError, transport::I2C_ADDR_MODULE, types::management::Range};

use crate::module::CmisTransport;

/// One exact transfer offered by a pure operation plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransferStep<'a> {
    /// Read the complete range without widening it.
    Read(Range),
    /// Write the supplied bytes to the complete range.
    Write {
        /// Physical destination.
        range: Range,
        /// Fully computed write payload.
        bytes: &'a [u8],
    },
    /// A poll is one read, not a loop. The caller schedules it.
    Poll {
        /// Physical source of the observation.
        range: Range,
        /// Polls left in this phase, including this read.
        remaining: u32,
    },
}

/// Successful result of the offered transfer. Pass backend failures separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferResult<'a> {
    /// The exact bytes returned by a read or poll.
    Read(&'a [u8]),
    /// The entire write completed successfully.
    Written,
}

/// A successful reduction either offers the next step or ends the walk.
#[derive(Debug)]
pub enum Walk<P, O> {
    /// Continue with this plan; its action has not been executed.
    Next(P),
    /// The operation completed with this typed result.
    Complete(O),
}

pub(crate) fn range(page: u8, bank: u8, offset: u8, len: u16) -> Range {
    Range {
        address: I2C_ADDR_MODULE,
        page,
        bank,
        offset,
        len,
    }
}

impl<'a> TransferStep<'a> {
    pub(crate) fn write(page: u8, bank: u8, offset: u8, bytes: &'a [u8]) -> Self {
        Self::Write {
            range: range(page, bank, offset, bytes.len() as u16),
            bytes,
        }
    }

    pub(crate) fn accept<'b>(
        self,
        result: Result<TransferResult<'b>, ModuleError>,
    ) -> Result<&'b [u8], ModuleError> {
        match (self, result?) {
            (Self::Read(r) | Self::Poll { range: r, .. }, TransferResult::Read(bytes))
                if bytes.len() == usize::from(r.len) =>
            {
                Ok(bytes)
            }
            (Self::Write { .. }, TransferResult::Written) => Ok(&[]),
            _ => Err(ModuleError::Decode(
                "result does not match the CMIS transfer step".into(),
            )),
        }
    }
}

// Compatibility driver only. None of the plan constructors or reducers call it.
pub(crate) fn drive<P, O, E>(
    transport: &mut impl CmisTransport,
    mut plan: P,
    action: impl for<'a> Fn(&'a P) -> TransferStep<'a>,
    step: impl Fn(P, Result<TransferResult<'_>, ModuleError>) -> Result<Walk<P, O>, E>,
) -> Result<O, E> {
    let mut scratch = [0; 128];
    loop {
        let result = match action(&plan) {
            TransferStep::Read(r) | TransferStep::Poll { range: r, .. } => {
                let bytes = &mut scratch[..usize::from(r.len)];
                bytes.fill(0);
                transport
                    .read(r.address, r.page, r.bank, r.offset, bytes)
                    .map(|()| TransferResult::Read(bytes))
            }
            TransferStep::Write { range: r, bytes } => transport
                .write(r.address, r.page, r.bank, r.offset, bytes)
                .map(|()| TransferResult::Written),
        };
        match step(plan, result)? {
            Walk::Next(next) => plan = next,
            Walk::Complete(outcome) => return Ok(outcome),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use openxcvr_core::transport::Transport;

    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum Transfer {
        Read(u8, u8, u8, u8, Vec<u8>),
        Write(u8, u8, u8, u8, Vec<u8>),
    }

    // Literal expectations: address, page, bank, offset and wire bytes.
    impl Transfer {
        pub(crate) fn read(page: u8, bank: u8, offset: u8, bytes: &[u8]) -> Self {
            Self::Read(0x50, page, bank, offset, bytes.to_vec())
        }

        pub(crate) fn write(page: u8, bank: u8, offset: u8, bytes: &[u8]) -> Self {
            Self::Write(0x50, page, bank, offset, bytes.to_vec())
        }
    }

    pub(crate) fn assert_same_trace<
        T,
        P,
        O: PartialEq + std::fmt::Debug,
        D: std::fmt::Debug,
        E: std::fmt::Debug,
    >(
        fake: impl Fn() -> T,
        legacy: impl FnOnce(&mut Recorder<T>) -> Result<O, D>,
        mut plan: P,
        action: impl for<'a> Fn(&'a P) -> TransferStep<'a>,
        step: impl Fn(P, Result<TransferResult<'_>, ModuleError>) -> Result<Walk<P, O>, E>,
        (expected_outcome, expected_trace): (O, &[Transfer]),
    ) where
        T: CmisTransport,
    {
        // Both executors must match the pre-plan wire sequence. Comparing only
        // with each other would let a shared reducer regression pass unnoticed.
        let mut legacy_bus = Recorder(fake(), Vec::new());
        assert_eq!(
            legacy(&mut legacy_bus).unwrap(),
            expected_outcome,
            "driver outcome"
        );
        assert_eq!(legacy_bus.1, expected_trace, "driver wire trace");
        // Emulate a separate executor using only the public effect/result types,
        // not the compatibility driver's dispatch function.
        let mut plan_bus = Recorder(fake(), Vec::new());
        loop {
            let mut bytes = Vec::new();
            let result = match action(&plan) {
                TransferStep::Read(r) | TransferStep::Poll { range: r, .. } => {
                    bytes.resize(usize::from(r.len), 0);
                    plan_bus
                        .read(r.address, r.page, r.bank, r.offset, &mut bytes)
                        .map(|()| TransferResult::Read(&bytes))
                }
                TransferStep::Write { range: r, bytes } => {
                    assert_eq!(usize::from(r.len), bytes.len());
                    plan_bus
                        .write(r.address, r.page, r.bank, r.offset, bytes)
                        .map(|()| TransferResult::Written)
                }
            };
            match step(plan, result).unwrap() {
                Walk::Next(next) => plan = next,
                Walk::Complete(outcome) => {
                    assert_eq!(outcome, expected_outcome, "plan outcome");
                    assert_eq!(plan_bus.1, expected_trace, "plan wire trace");
                    return;
                }
            }
        }
    }

    pub(crate) struct Recorder<T>(T, Vec<Transfer>);
    impl<T: Transport> Transport for Recorder<T> {
        fn read(
            &mut self,
            address: u8,
            page: u8,
            bank: u8,
            offset: u8,
            bytes: &mut [u8],
        ) -> Result<(), ModuleError> {
            self.0.read(address, page, bank, offset, bytes)?;
            self.1
                .push(Transfer::Read(address, page, bank, offset, bytes.to_vec()));
            Ok(())
        }
        fn write(
            &mut self,
            address: u8,
            page: u8,
            bank: u8,
            offset: u8,
            bytes: &[u8],
        ) -> Result<(), ModuleError> {
            self.1
                .push(Transfer::Write(address, page, bank, offset, bytes.to_vec()));
            self.0.write(address, page, bank, offset, bytes)
        }
        fn probe(&mut self) -> Result<(), ModuleError> {
            panic!("operation drivers must not probe")
        }
    }
    impl<T: CmisTransport> CmisTransport for Recorder<T> {}
}
