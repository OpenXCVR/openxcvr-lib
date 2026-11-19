//! Caller-directed acquisition, shared by transport handles and supplied-byte steps.
use super::{
    json, open::Capture, pure, Area, Concept, ErrorKind, Identity, NamedValue, OpenOptions,
    Standard, XcvrError,
};
use openxcvr_core::{transport::Transport, types::management::*, Family};
use std::collections::VecDeque;

pub(crate) enum Source {
    Capture(Capture),
    Transport(Box<dyn Transport>),
}

/// An opened module. Queries use fresh observations, never writes or a cache.
/// A step-opened handle has no transport; use its `begin_*` operations instead.
pub struct Xcvr {
    pub(crate) source: Option<Source>,
    pub(crate) standard: Standard,
    pub(crate) flat_memory: Option<bool>,
}

impl Xcvr {
    /// Family and revision established at open.
    pub fn standard(&self) -> Standard {
        self.standard
    }
    fn run(&mut self, operation: Operation) -> Result<Output, XcvrError> {
        let source = self.source.as_mut().ok_or_else(|| invalid("No transport; use begin_read_area, begin_get, begin_supports or begin_capabilities and supply step reads."))?;
        let view = acquire(source, operation.family(), |v| {
            operation.plan_with_layout(v, self.flat_memory)
        })?;
        operation.decode_with_layout(&view, self.flat_memory, |range| {
            matches!(&*source, Source::Capture(capture)
                if !capture.supplies(ReadRequest::for_range(range, operation.family())))
        })
    }
    /// Read identity and its prerequisites.
    pub fn identity(&mut self) -> Result<Identity, XcvrError> {
        match self.run(Operation::Area(self.standard, Area::Identity))? {
            Output::Identity(v) => Ok(*v),
            _ => unreachable!(),
        }
    }
    /// Read one concept with the standard used to decode it.
    pub fn get(&mut self, concept: Concept) -> Result<NamedValue, XcvrError> {
        match self.run(Operation::Get(self.standard, concept))? {
            Output::Value(v) => Ok(v),
            _ => unreachable!(),
        }
    }
    /// Answer from advertisements and, for a capture, its known byte extent.
    /// Never reads the concept data to check whether it is available.
    pub fn supports(&mut self, concept: Concept) -> Result<pure::Support, XcvrError> {
        match self.run(Operation::Supports(self.standard, concept))? {
            Output::Support(v) => Ok(v),
            _ => unreachable!(),
        }
    }
    /// List capabilities using the same evidence as [`Self::supports`].
    pub fn capabilities(&mut self) -> Result<Vec<pure::Capability>, XcvrError> {
        match self.run(Operation::Capabilities(self.standard))? {
            Output::Capabilities(v) => Ok(v),
            _ => unreachable!(),
        }
    }
    /// Begin an independent area operation; it never touches this handle's transport.
    pub fn begin_read_area(&self, area: Area) -> Step {
        Step::with_layout(Operation::Area(self.standard, area), self.flat_memory)
    }
    /// Begin an independent concept operation.
    pub fn begin_get(&self, concept: Concept) -> Step {
        Step::with_layout(Operation::Get(self.standard, concept), self.flat_memory)
    }
    /// Begin a support operation using the step supplier's advertisements.
    /// The supplier has no extent contract; this handle's capture extent does
    /// not apply to independently supplied reads.
    pub fn begin_supports(&self, concept: Concept) -> Step {
        Step::with_layout(
            Operation::Supports(self.standard, concept),
            self.flat_memory,
        )
    }
    /// Begin an independent capabilities operation (see [`Self::begin_supports`]).
    pub fn begin_capabilities(&self) -> Step {
        Step::with_layout(Operation::Capabilities(self.standard), self.flat_memory)
    }
}

#[derive(Clone, Copy)]
enum Operation {
    Open(OpenOptions),
    Area(Standard, Area),
    Get(Standard, Concept),
    Supports(Standard, Concept),
    Capabilities(Standard),
}
enum Output {
    Standard(Standard),
    Identity(Box<Identity>),
    Value(NamedValue),
    Support(pure::Support),
    Capabilities(Vec<pure::Capability>),
}
impl Operation {
    fn family(self) -> Option<Family> {
        match self {
            Self::Open(_) => None,
            Self::Area(s, _) | Self::Get(s, _) | Self::Supports(s, _) | Self::Capabilities(s) => {
                Some(s.family)
            }
        }
    }
    fn plan(self, view: &Snapshot) -> Result<pure::ReadPlan, XcvrError> {
        self.plan_with_layout(view, None)
    }
    fn plan_with_layout(
        self,
        view: &Snapshot,
        flat: Option<bool>,
    ) -> Result<pure::ReadPlan, XcvrError> {
        match self {
            Self::Open(_) => Ok(pure::standard_plan(view)),
            Self::Area(s, a) => pure::read_plan_with_layout(s, pure::Request::Area(a), view, flat),
            Self::Get(s, c) => {
                pure::read_plan_with_layout(s, pure::Request::Concept(c), view, flat)
            }
            Self::Supports(s, c) => {
                pure::capability_plan_with_layout(s, Some(pure::Request::Concept(c)), view, flat)
            }
            Self::Capabilities(s) => pure::capability_plan_with_layout(s, None, view, flat),
        }
    }
    fn decode(self, view: &Snapshot) -> Result<Output, XcvrError> {
        self.decode_with_layout(view, None, |_| false)
    }
    fn decode_with_layout(
        self,
        view: &Snapshot,
        flat: Option<bool>,
        known_absent: impl Fn(Range) -> bool,
    ) -> Result<Output, XcvrError> {
        match self {
            Self::Open(o) => pure::standard(view, o).map(Output::Standard),
            Self::Area(s, Area::Identity) => {
                pure::identity_with_layout(s, view, flat).map(|v| Output::Identity(Box::new(v)))
            }
            Self::Area(_, a) => Err(XcvrError::new(
                ErrorKind::Unsupported,
                Some(a.name().into()),
                "The module does not support this area.",
            )),
            Self::Get(standard, concept) => {
                let value = pure::get_with_layout(standard, concept, view, flat)?;
                Ok(Output::Value(NamedValue {
                    concept,
                    standard,
                    value,
                }))
            }
            Self::Supports(s, c) => {
                pure::supports_with_layout(s, c, view, flat, known_absent).map(Output::Support)
            }
            Self::Capabilities(s) => pure::capabilities_with_layout(s, view, flat, known_absent)
                .map(Output::Capabilities),
        }
    }
    fn encode(self, output: Output) -> Result<String, XcvrError> {
        match (self, output) {
            (Self::Area(_, a), Output::Identity(v)) => json::area(a, v.standard, &v.values()),
            (Self::Get(..), Output::Value(v)) => json::concept(v.concept, v.standard, &v.value),
            (Self::Supports(s, c), Output::Support(support)) => json::capabilities(
                s,
                &[pure::Capability {
                    standard: s,
                    concept: c,
                    support,
                }],
            ),
            (Self::Capabilities(s), Output::Capabilities(v)) => json::capabilities(s, &v),
            _ => unreachable!(),
        }
    }
}

/// One planned read, in the exact argument order/conventions of `Transport::read`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadRequest {
    /// Transport slave address (including SFF-8472's A0/A2 mapping).
    pub slave_addr: u8,
    /// Page selector.
    pub page: u8,
    /// Bank selector.
    pub bank: u8,
    /// Byte offset.
    pub offset: u8,
    /// Exact byte count required by `supply`.
    pub len: usize,
}

impl ReadRequest {
    fn for_range(range: Range, family: Option<Family>) -> Self {
        Self {
            slave_addr: if family == Some(Family::Sff8472) {
                range.address << 1
            } else {
                range.address
            },
            page: range.page,
            bank: range.bank,
            offset: range.offset,
            len: usize::from(range.len),
        }
    }
}

/// An independent open or query in progress. Owns its plan and observations,
/// never a transport or a borrowed handle. Errors of the operation are terminal
/// outcomes: `next_read` returns None, and the matching finish returns the error.
/// Misuse errors leave the operation unchanged. Finishing never frees the step.
pub struct Step {
    operation: Operation,
    acquisition: Acquisition<Box<Planner>>,
    result: Option<Result<Output, XcvrError>>,
    finished: bool,
    flat_memory: Option<bool>,
}
type Planner = dyn Fn(&Snapshot) -> Result<pure::ReadPlan, XcvrError>;
impl Step {
    /// Begin an open with caller-supplied reads.
    pub fn open(options: OpenOptions) -> Self {
        Self::new(Operation::Open(options))
    }
    fn new(operation: Operation) -> Self {
        Self::with_layout(operation, None)
    }
    fn with_layout(operation: Operation, flat_memory: Option<bool>) -> Self {
        Self {
            flat_memory,
            operation,
            acquisition: Acquisition::new(
                operation.family(),
                Box::new(move |v| operation.plan_with_layout(v, flat_memory)),
            ),
            result: None,
            finished: false,
        }
    }
    /// Obtain the outstanding read, idempotently, or None when finishable.
    pub fn next_read(&mut self) -> Result<Option<ReadRequest>, XcvrError> {
        if self.finished {
            return Err(invalid("Step already finished."));
        }
        if self.result.is_some() {
            return Ok(None);
        }
        match self.acquisition.next() {
            Ok(Some(read)) => Ok(Some(read)),
            Ok(None) => {
                self.result = Some(self.operation.decode_with_layout(
                    &self.acquisition.view,
                    self.flat_memory,
                    |_| false,
                ));
                Ok(None)
            }
            Err(error) => {
                self.result = Some(Err(error));
                Ok(None)
            }
        }
    }
    /// Answer the outstanding read exactly once; wrong lengths are retryable.
    pub fn supply(&mut self, bytes: &[u8]) -> Result<(), XcvrError> {
        if self.finished || self.result.is_some() {
            return Err(invalid("No outstanding read."));
        }
        self.acquisition.supply(bytes)?;
        self.next_read()?;
        Ok(())
    }
    /// Terminate an outstanding read with the caller's transport error message.
    pub fn supply_failure(&mut self, message: Option<&str>) -> Result<(), XcvrError> {
        if self.finished || self.result.is_some() {
            return Err(invalid("No outstanding read."));
        }
        let error = self.acquisition.failure(message)?;
        self.result = Some(Err(error));
        Ok(())
    }
    fn take(&mut self, open: bool) -> Result<Result<Output, XcvrError>, XcvrError> {
        if self.finished
            || open != matches!(self.operation, Operation::Open(_))
            || self.result.is_none()
        {
            return Err(invalid(
                "Wrong finish kind, unfinished or already finished step.",
            ));
        }
        self.finished = true;
        Ok(self.result.take().unwrap())
    }
    /// Finish an open. The outer Result diagnoses misuse without consuming it;
    /// the inner Result is the terminal operation outcome.
    pub fn finish_open(&mut self) -> Result<Result<Xcvr, XcvrError>, XcvrError> {
        Ok(self.take(true)?.map(|v| match v {
            Output::Standard(standard) => Xcvr {
                source: None,
                flat_memory: None,
                standard,
            },
            _ => unreachable!(),
        }))
    }
    /// Finish a query using the direct calls' canonical encoder. Outer errors
    /// diagnose misuse; inner errors are the operation's terminal outcome.
    pub fn finish_json(&mut self) -> Result<Result<String, XcvrError>, XcvrError> {
        let result = self.take(false)?;
        Ok(result.and_then(|v| self.operation.encode(v)))
    }
}

fn invalid(message: &str) -> XcvrError {
    XcvrError::new(ErrorKind::InvalidRequest, None, message)
}
fn internal(message: &str) -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidData,
        None,
        format!("Internal acquisition error: {message}."),
    )
}

struct Acquisition<P> {
    view: Snapshot,
    family: Option<Family>,
    plan: P,
    reads: VecDeque<Range>,
    outstanding: Option<(Range, ReadRequest)>,
    rounds: usize,
}
impl<P: Fn(&Snapshot) -> Result<pure::ReadPlan, XcvrError>> Acquisition<P> {
    fn new(family: Option<Family>, plan: P) -> Self {
        Self {
            view: Snapshot {
                validity_interval: (MonoTime(0), MonoTime(0)),
                generation: ModuleGeneration(0),
                epoch: CacheEpoch(0),
                ranges: Vec::new(),
            },
            family,
            plan,
            reads: VecDeque::new(),
            outstanding: None,
            rounds: 0,
        }
    }
    fn next(&mut self) -> Result<Option<ReadRequest>, XcvrError> {
        if let Some((_, request)) = self.outstanding {
            return Ok(Some(request));
        }
        if self.reads.is_empty() {
            if self.rounds == 256 {
                return Err(internal("planner exceeded the round limit"));
            }
            self.rounds += 1;
            self.reads = (self.plan)(&self.view)?
                .reads
                .into_iter()
                .map(|r| r.range)
                .collect();
            if self.reads.is_empty() {
                return Ok(None);
            }
        }
        let range = self.reads.pop_front().unwrap();
        range
            .validate()
            .map_err(|_| internal("planner returned an invalid range"))?;
        if (u32::from(range.offset)..range.end()).any(|offset| {
            self.view
                .get(Range {
                    offset: offset as u8,
                    len: 1,
                    ..range
                })
                .is_some()
        }) {
            return Err(internal("planner repeated answered bytes"));
        }
        let detected = self.family.or_else(|| {
            let head = supplied_bytes(
                &self.view,
                Range {
                    address: 0x50,
                    bank: 0,
                    page: 0,
                    offset: 0,
                    len: 2,
                },
                self.view.generation,
                self.view.epoch,
            )
            .ok()?;
            super::revision::family(head[0], head[1]).ok()
        });
        let request = ReadRequest::for_range(range, detected);
        self.outstanding = Some((range, request));
        Ok(Some(request))
    }
    fn record(&mut self, range: Range, outcome: RangeOutcome) {
        self.view.ranges.push(RangeObservation {
            range,
            outcome,
            stamp: ObservationStamp {
                generation: self.view.generation,
                epoch: self.view.epoch,
                started_at: MonoTime(0),
                completed_at: MonoTime(0),
                source: ObservationSource::Supplied,
                freshness: Freshness::Fresh,
                consumed_effects: Vec::new(),
            },
            requester: ReadRequester::PassiveInspection,
        });
    }
    fn answer_prefix(&mut self, bytes: &[u8]) -> Result<(), XcvrError> {
        let (range, _) = self
            .outstanding
            .take()
            .ok_or_else(|| invalid("No outstanding read."))?;
        let len = bytes.len() as u16;
        debug_assert!(len <= range.len);
        if len != 0 {
            self.record(Range { len, ..range }, RangeOutcome::Bytes(bytes.to_vec()));
        }
        if len < range.len {
            // A coalesced capture read can contain complete fields followed
            // by missing bytes. Keep the supplied prefix without padding it.
            self.record(
                Range {
                    offset: (u16::from(range.offset) + len) as u8,
                    len: range.len - len,
                    ..range
                },
                RangeOutcome::Absent,
            );
        }
        Ok(())
    }
    fn supply(&mut self, bytes: &[u8]) -> Result<(), XcvrError> {
        let (_, read) = self
            .outstanding
            .ok_or_else(|| invalid("No outstanding read."))?;
        if bytes.len() != read.len {
            return Err(invalid(
                "Supplied bytes must exactly match the requested length.",
            ));
        }
        self.answer_prefix(bytes)
    }
    fn failure(&self, message: Option<&str>) -> Result<XcvrError, XcvrError> {
        let (range, _) = self
            .outstanding
            .ok_or_else(|| invalid("No outstanding read."))?;
        let subject = format!(
            "address=0x{:02x} bank={} page=0x{:02x} offset={} length={}",
            range.address, range.bank, range.page, range.offset, range.len
        );
        Ok(XcvrError::new(
            ErrorKind::Transport,
            Some(subject.clone()),
            format!("Read {subject}: {}", message.unwrap_or("")),
        ))
    }
}
fn acquire(
    source: &mut Source,
    family: Option<Family>,
    plan: impl Fn(&Snapshot) -> Result<pure::ReadPlan, XcvrError>,
) -> Result<Snapshot, XcvrError> {
    let mut acquisition = Acquisition::new(family, plan);
    while let Some(r) = acquisition.next()? {
        match source {
            Source::Capture(capture) => acquisition.answer_prefix(capture.prefix(r))?,
            Source::Transport(transport) => {
                let mut bytes = vec![0; r.len];
                if let Err(e) = transport.read(r.slave_addr, r.page, r.bank, r.offset, &mut bytes) {
                    return Err(acquisition.failure(Some(&e.to_string()))?);
                }
                acquisition.supply(&bytes)?;
            }
        }
    }
    Ok(acquisition.view)
}

pub(crate) fn open_owned(mut source: Source, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    let operation = Operation::Open(options);
    let view = acquire(&mut source, None, |v| operation.plan(v))?;
    match operation.decode(&view)? {
        Output::Standard(standard) => Ok(Xcvr {
            source: Some(source),
            flat_memory: None,
            standard,
        }),
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core::transport::BufTransport,
        observation::PlannedRead,
        xcvr::{open_path, OpenOptions},
    };

    fn plan(range: Range) -> pure::ReadPlan {
        pure::ReadPlan {
            standard: None,
            reads: vec![PlannedRead {
                range,
                purpose: "test witness",
                optional: false,
            }],
        }
    }

    #[test]
    fn round_limit_counts_plans_not_reads() {
        let range = Range {
            address: 0x50,
            page: 0,
            bank: 0,
            offset: 0,
            len: 1,
        };
        let mut acquisition = Acquisition::new(None, |v: &Snapshot| {
            let mut p = plan(Range {
                page: v.ranges.len() as u8,
                bank: (v.ranges.len() / 256) as u8,
                ..range
            });
            if v.ranges.is_empty() {
                p.reads
                    .extend((1..300).map(|i| crate::observation::PlannedRead {
                        range: Range {
                            page: (i % 256) as u8,
                            bank: (i / 256) as u8,
                            ..range
                        },
                        purpose: "many reads",
                        optional: false,
                    }));
            }
            Ok(p)
        });
        for _ in 0..300 {
            acquisition.next().unwrap().unwrap();
            acquisition.supply(&[0]).unwrap();
        }
        assert_eq!(acquisition.rounds, 1);
        for _ in 1..256 {
            acquisition.next().unwrap().unwrap();
            acquisition.supply(&[0]).unwrap();
        }
        assert!(acquisition
            .next()
            .unwrap_err()
            .message()
            .contains("round limit"));
    }

    #[test]
    fn same_round_detection_and_range_guards() {
        let range = Range {
            address: 0x50,
            bank: 0,
            page: 0,
            offset: 0,
            len: 2,
        };
        let mut acquisition = Acquisition::new(None, |_: &Snapshot| {
            let mut p = plan(range);
            p.reads.extend(
                plan(Range {
                    offset: 94,
                    len: 1,
                    ..range
                })
                .reads,
            );
            Ok(p)
        });
        assert_eq!(acquisition.next().unwrap().unwrap().slave_addr, 0x50);
        acquisition.supply(&[3, 0]).unwrap();
        assert_eq!(acquisition.next().unwrap().unwrap().slave_addr, 0xa0);
        let mut invalid = Acquisition::new(None, |_: &Snapshot| {
            Ok(plan(Range {
                offset: 255,
                len: 2,
                ..range
            }))
        });
        assert!(invalid
            .next()
            .unwrap_err()
            .message()
            .contains("invalid range"));
    }

    #[test]
    fn a_repeated_plan_fails_instead_of_spinning() {
        let range = Range {
            address: 0x50,
            bank: 0,
            page: 0,
            offset: 0,
            len: 1,
        };
        let mut source = Source::Transport(Box::new(BufTransport::from_slice(&[0])));
        let error = acquire(&mut source, None, |_| Ok(plan(range))).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(error.message().contains("repeated answered bytes"));
    }

    #[test]
    fn sfp_diagnostics_map_seven_bit_51_to_transport_a2() {
        // Task 9 binds identity only (A0h); explicitly exercise the acquisition
        // mechanism for A2h against the same independent diagnostics fixture.
        let stem = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/sff-8472/finisar-ftlx8571d3bcl-mup0wb0");
        let mut h = open_path(&stem, OpenOptions::default()).unwrap();
        let range = Range {
            address: 0x51,
            bank: 0,
            page: 0,
            offset: 96,
            len: 14,
        };
        let view = acquire(h.source.as_mut().unwrap(), Some(Family::Sff8472), |view| {
            if view.ranges.is_empty() {
                Ok(plan(range))
            } else {
                Ok(pure::ReadPlan {
                    standard: None,
                    reads: vec![],
                })
            }
        })
        .unwrap();
        let capture = std::fs::read(stem.with_extension("a2h.bin")).unwrap();
        assert_eq!(view.ranges[0].bytes().unwrap(), &capture[96..110]);
    }
    #[test]
    fn established_flat_layout_applies_to_direct_and_step_operations() {
        let mut bytes = vec![0; 256];
        bytes[0] = 0x11;
        bytes[1] = 0x0a;
        // Both advertisements true, but a flat layout still excludes page 02h.
        bytes[129] = 0x10;
        bytes[195] = 0x80;
        let mut handle =
            super::super::open_transport(BufTransport::from_slice(&bytes), OpenOptions::default())
                .unwrap();
        handle.flat_memory = Some(true); // the fact open_i2c retains from Layout
        assert_eq!(
            handle.supports(Concept::Clei).unwrap(),
            pure::Support::Unsupported(pure::Reason::NotAdvertised)
        );
        assert_eq!(
            handle.get(Concept::Clei).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        let mut step = handle.begin_get(Concept::Clei);
        while let Some(read) = step.next_read().unwrap() {
            assert_eq!((read.page, read.offset, read.len), (0, 1, 1));
            step.supply(&[0x0a]).unwrap();
        }
        assert_eq!(
            step.finish_json().unwrap().unwrap_err().kind(),
            ErrorKind::Unsupported
        );
    }
}
