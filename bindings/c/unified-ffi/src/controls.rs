//! Native plan owner, plus the callback-free acquisition adapter used by PHP.
use super::*;
use openxcvr::{
    core::types::management::{
        CacheEpoch, Freshness, ModuleGeneration, MonoTime, ObservationSource, ObservationStamp,
        Range, RangeObservation, RangeOutcome, ReadRequester, Snapshot,
    },
    xcvr::{controls as core, ReadRequest},
};

#[path = "../../../../crates/openxcvr/src/xcvr/json/control_plan.rs"]
mod wire;

pub struct openxcvr_unified_control_plan {
    concept: Concept,
    value: core::ControlPlan,
}

fn request(c: i32, lane: u16, on: bool) -> Result<core::ControlRequest<'static>> {
    use core::{ControlLanes, ControlRequest};
    match control_plan_call(c) {
        Some(ControlPlanCall::TxDisable) => {
            let lanes = if lane == 0 {
                ControlLanes::All
            } else {
                ControlLanes::Lane(lane)
            };
            Ok(ControlRequest::TxDisable(lanes, on))
        }
        Some(ControlPlanCall::LowPower) if lane == 0 => Ok(ControlRequest::LowPower(on)),
        Some(ControlPlanCall::Reset) if lane == 0 && !on => Ok(ControlRequest::Reset),
        Some(_) => Err(invalid("Unexpected lane or on argument for this control.")),
        None => Err(invalid("Concept has no single-exchange control planner.")),
    }
}

fn own(concept: Concept, value: core::ControlPlan) -> *mut openxcvr_unified_control_plan {
    Box::into_raw(Box::new(openxcvr_unified_control_plan { concept, value }))
}

fn parse_control_bool(on: u8) -> Result<bool> {
    match on {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(invalid("Control boolean argument must be 0 or 1.")),
    }
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_plan_control(
    p: *const openxcvr_unified_xcvr,
    c: i32,
    lane: u16,
    on: u8,
    out: *mut *mut openxcvr_unified_control_plan,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        let on = parse_control_bool(on)?;
        let value = handle(p, |h| match request(c, lane, on)? {
            core::ControlRequest::TxDisable(lanes, on) => h.plan_tx_disable(lanes, on),
            core::ControlRequest::LowPower(on) => h.plan_low_power(on),
            core::ControlRequest::Reset => h.plan_reset(),
            _ => unreachable!(),
        })?;
        Ok(own(concept(c)?, value))
    })
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_control_plan_to_json(
    p: *const openxcvr_unified_control_plan,
    out: *mut *mut c_char,
    len: *mut usize,
) -> i32 {
    json_output(out, len, || {
        let plan = p.as_ref().ok_or_else(|| invalid("NULL control plan"))?;
        wire::encode(plan.concept, &plan.value)
    })
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_control_plan_check(
    p: *const openxcvr_unified_control_plan,
    readback: *const openxcvr_unified_bytes,
    count: usize,
    out: *mut bool,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        let plan = &p
            .as_ref()
            .ok_or_else(|| invalid("NULL control plan"))?
            .value;
        if count != plan.confirmations().len() {
            return Ok(false);
        }
        let spans = if count == 0 {
            &[]
        } else {
            if readback.is_null() {
                return Err(invalid("NULL readback array"));
            }
            // The plan bounds count; only exact-length spans need dereferencing.
            slice::from_raw_parts(readback, count)
        };
        let mut bytes = Vec::with_capacity(count);
        for (span, confirmation) in spans.iter().zip(plan.confirmations()) {
            if span.len != confirmation.range.len {
                return Ok(false);
            }
            if span.data.is_null() {
                return Err(invalid("NULL readback bytes"));
            }
            bytes.push(slice::from_raw_parts(span.data, span.len).to_vec());
        }
        Ok(plan.check(&bytes))
    })
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_control_plan_free(p: *mut openxcvr_unified_control_plan) {
    swallow(|| {
        if !p.is_null() {
            drop(Box::from_raw(p));
        }
    });
}

pub(super) struct ControlStep {
    standard: Standard,
    concept: Concept,
    request: core::ControlRequest<'static>,
    view: Snapshot,
    outstanding: Option<Range>,
    result: Option<Result<core::ControlPlan>>,
    finished: bool,
}

impl ControlStep {
    fn new(standard: Standard, concept: Concept, request: core::ControlRequest<'static>) -> Self {
        Self {
            standard,
            concept,
            request,
            view: Snapshot {
                validity_interval: (MonoTime(0), MonoTime(0)),
                generation: ModuleGeneration(0),
                epoch: CacheEpoch(0),
                ranges: Vec::new(),
            },
            outstanding: None,
            result: None,
            finished: false,
        }
    }

    pub(super) fn next_read(&mut self) -> Result<Option<ReadRequest>> {
        if self.finished {
            return Err(invalid("Step already finished."));
        }
        if self.result.is_some() {
            return Ok(None);
        }
        if self.outstanding.is_none() {
            match core::control_read_plan(self.standard, self.request, &self.view) {
                Ok(plan) => match plan.reads.as_slice() {
                    [] => {
                        self.result =
                            Some(core::control_plan(self.standard, self.request, &self.view))
                    }
                    [read] => self.outstanding = Some(read.range),
                    _ => self.result = Some(Err(internal())),
                },
                Err(error) => self.result = Some(Err(error)),
            }
        }
        Ok(self.outstanding.map(|r| ReadRequest {
            slave_addr: if self.standard.family == Family::Sff8472 {
                r.address << 1
            } else {
                r.address
            },
            page: r.page,
            bank: r.bank,
            offset: r.offset,
            len: usize::from(r.len),
        }))
    }

    pub(super) fn supply(&mut self, bytes: &[u8]) -> Result<()> {
        let range = self
            .outstanding
            .ok_or_else(|| invalid("No outstanding read."))?;
        if bytes.len() != usize::from(range.len) {
            return Err(invalid(
                "Supplied bytes must exactly match the requested length.",
            ));
        }
        self.outstanding = None;
        self.view.ranges.push(RangeObservation {
            range,
            outcome: RangeOutcome::Bytes(bytes.to_vec()),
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
        self.next_read()?;
        Ok(())
    }

    pub(super) fn supply_failure(&mut self, message: Option<&str>) -> Result<()> {
        let r = self
            .outstanding
            .take()
            .ok_or_else(|| invalid("No outstanding read."))?;
        let subject = format!(
            "address=0x{:02x} bank={} page=0x{:02x} offset={} length={}",
            r.address, r.bank, r.page, r.offset, r.len
        );
        let message = format!("Read {subject}: {}", message.unwrap_or(""));
        self.result = Some(Err(XcvrError::new(
            ErrorKind::Transport,
            Some(subject),
            message,
        )));
        Ok(())
    }

    fn finish(&mut self) -> Result<*mut openxcvr_unified_control_plan> {
        let result = self
            .result
            .take()
            .ok_or_else(|| invalid("Unfinished or already finished control step."))?;
        self.finished = true;
        result.map(|plan| own(self.concept, plan))
    }
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_begin_control(
    p: *const openxcvr_unified_xcvr,
    c: i32,
    lane: u16,
    on: u8,
    out: *mut *mut openxcvr_unified_step,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        let on = parse_control_bool(on)?;
        handle(p, |h| {
            let step = ControlStep::new(h.standard(), concept(c)?, request(c, lane, on)?);
            Ok(Box::into_raw(Box::new(openxcvr_unified_step {
                value: StepKind::Control(step),
            })))
        })
    })
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_finish_control(
    p: *mut openxcvr_unified_step,
    out: *mut *mut openxcvr_unified_control_plan,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || match step(p)? {
        StepKind::Control(step) => step.finish(),
        StepKind::Query(_) => Err(invalid("Not a control step.")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_bool_u8_rejects_values_above_one() {
        assert!(!parse_control_bool(0).unwrap());
        assert!(parse_control_bool(1).unwrap());
        for bad in [2u8, 3, 42, 255] {
            assert_eq!(
                parse_control_bool(bad).unwrap_err().kind(),
                openxcvr::xcvr::ErrorKind::InvalidRequest
            );
        }
    }
}
