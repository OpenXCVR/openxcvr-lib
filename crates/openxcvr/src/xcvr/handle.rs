//! Caller-directed acquisition: a source and its decided standard, no retained observations.
use super::{pure, Area, Concept, ErrorKind, Identity, Standard, Value, XcvrError};
use openxcvr_core::{transport::Transport, types::management::*, Family};

/// A module opened over an owned transport. Every query acquires a fresh snapshot.
/// No query writes, probes, caches observations, or owns a clock or schedule.
pub struct Xcvr {
    pub(crate) source: Box<dyn Transport>,
    pub(crate) standard: Standard,
}

impl Xcvr {
    /// Family and revision established at open, including any explicit assumption.
    pub fn standard(&self) -> Standard {
        self.standard
    }

    /// Read and decode only identity and its prerequisites.
    pub fn identity(&mut self) -> Result<Identity, XcvrError> {
        let standard = self.standard;
        let view = acquire(self.source.as_mut(), Some(standard.family), |view| {
            pure::read_plan(standard, pure::Request::Area(Area::Identity), view)
        })?;
        pure::identity(standard, &view)
    }

    /// Read and decode one named concept.
    pub fn get(&mut self, concept: Concept) -> Result<Value, XcvrError> {
        let standard = self.standard;
        let view = acquire(self.source.as_mut(), Some(standard.family), |view| {
            pure::read_plan(standard, pure::Request::Concept(concept), view)
        })?;
        pure::get(standard, concept, &view)
    }

    /// Answer from advertisements only, without acquiring data rows.
    pub fn supports(&mut self, concept: Concept) -> Result<pure::Support, XcvrError> {
        let standard = self.standard;
        let view = acquire(self.source.as_mut(), Some(standard.family), |view| {
            pure::capability_plan(standard, Some(pure::Request::Concept(concept)), view)
        })?;
        pure::supports(standard, concept, &view)
    }

    /// List all concepts using advertisements only, without acquiring data rows.
    pub fn capabilities(&mut self) -> Result<Vec<pure::Capability>, XcvrError> {
        let standard = self.standard;
        let view = acquire(self.source.as_mut(), Some(standard.family), |view| {
            pure::capability_plan(standard, None, view)
        })?;
        pure::capabilities(standard, &view)
    }
}

fn internal(message: &str) -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidData,
        None,
        format!("Internal acquisition error: {message}."),
    )
}

pub(crate) fn acquire(
    source: &mut dyn Transport,
    family: Option<Family>,
    plan: impl Fn(&Snapshot) -> Result<pure::ReadPlan, XcvrError>,
) -> Result<Snapshot, XcvrError> {
    let mut view = Snapshot {
        validity_interval: (MonoTime(0), MonoTime(0)),
        generation: ModuleGeneration(0),
        epoch: CacheEpoch(0),
        ranges: Vec::new(),
    };
    // Staging is bounded even if a future planner accidentally keeps expanding.
    // Every planned byte must also be new, so a repeated plan fails immediately.
    for _ in 0..256 {
        let next = plan(&view)?;
        if next.reads.is_empty() {
            return Ok(view);
        }
        for planned in next.reads {
            let range = planned.range;
            range
                .validate()
                .map_err(|_| internal("planner returned an invalid range"))?;
            if (u32::from(range.offset)..range.end()).any(|offset| {
                view.get(Range {
                    offset: offset as u8,
                    len: 1,
                    ..range
                })
                .is_some()
            }) {
                return Err(internal("planner repeated answered bytes"));
            }
            // Range addresses are seven-bit. Existing SFF-8472 adapters use
            // 0xA0 / 0xA2 (adapter/pages.rs, mmap.rs); unified::detect first
            // reads the identifier at 0x50, then A0h byte 94. Match that order.
            let detected = family.or_else(|| {
                let head = supplied_bytes(
                    &view,
                    Range {
                        address: 0x50,
                        bank: 0,
                        page: 0,
                        offset: 0,
                        len: 2,
                    },
                    view.generation,
                    view.epoch,
                )
                .ok()?;
                super::revision::family(head[0], head[1]).ok()
            });
            let slave = if detected == Some(Family::Sff8472) {
                range.address << 1
            } else {
                range.address
            };
            let mut bytes = vec![0; usize::from(range.len)];
            let outcome = match source.read(slave, range.page, range.bank, range.offset, &mut bytes)
            {
                Ok(()) => RangeOutcome::Bytes(bytes),
                Err(error) if super::open::is_capture_absent(&error) => RangeOutcome::Absent,
                Err(error) => {
                    let subject = format!(
                        "address=0x{:02x} bank={} page=0x{:02x} offset={} length={}",
                        range.address, range.bank, range.page, range.offset, range.len
                    );
                    return Err(XcvrError::new(
                        ErrorKind::Transport,
                        Some(subject.clone()),
                        format!("Read {subject}: {error}"),
                    ));
                }
            };
            view.ranges.push(RangeObservation {
                range,
                outcome,
                stamp: ObservationStamp {
                    generation: view.generation,
                    epoch: view.epoch,
                    started_at: MonoTime(0),
                    completed_at: MonoTime(0),
                    // No Transport variant exists. Supplied is the non-daemon
                    // provenance for caller-directed transports and captures.
                    source: ObservationSource::Supplied,
                    freshness: Freshness::Fresh,
                    consumed_effects: Vec::new(),
                },
                requester: ReadRequester::PassiveInspection,
            });
        }
    }
    Err(internal("planner exceeded the round limit"))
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
    fn a_repeated_plan_fails_instead_of_spinning() {
        let range = Range {
            address: 0x50,
            bank: 0,
            page: 0,
            offset: 0,
            len: 1,
        };
        let error = acquire(&mut BufTransport::from_slice(&[0]), None, |_| {
            Ok(plan(range))
        })
        .unwrap_err();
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
        let view = acquire(h.source.as_mut(), Some(Family::Sff8472), |view| {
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
}
