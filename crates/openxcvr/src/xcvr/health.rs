//! Passive health over the admitted live readings and their schema-bound thresholds.
use super::{
    pure, readings, Area, Concept, Dbm, ErrorKind, Health, HealthVerdict, Lane, Standard,
    TrippedBound, Value, XcvrError,
};
use crate::{
    catalog::{self, FieldQuery, LaneSelection},
    generated::unified::Binding,
    observation::PlannedRead,
};
use openxcvr_core::{
    threshold::{evaluate, Thresholds},
    types::management::{ByteView, Range, Snapshot},
    Family,
};
use pure::{Reason, Request, Support};

pub(super) struct Query<'a> {
    standard: Standard,
    view: &'a Snapshot,
    flat: Option<bool>,
}

impl<'a> Query<'a> {
    pub(super) fn new(standard: Standard, view: &'a Snapshot, flat: Option<bool>) -> Self {
        Self {
            standard,
            view,
            flat: flat.or_else(|| view.flat_memory(standard.family)),
        }
    }

    fn records(request: Option<Request>) -> impl Iterator<Item = Concept> {
        Area::Health
            .concepts()
            .iter()
            .copied()
            .filter(move |record| {
                record.health_reading().is_some()
                    && request.is_none_or(|r| match r {
                        Request::Area(a) => a == Area::Health,
                        Request::Concept(c) => c.record().unwrap_or(c) == *record,
                    })
            })
    }

    // The vocabulary validator proves the four bounds are the first members,
    // followed by the verdict and the selected bound.
    fn bounds(record: Concept, member: Option<Concept>) -> &'static [Concept] {
        let bounds = &record.members()[..4];
        if let Some(i) = member.and_then(|m| bounds.iter().position(|&b| b == m)) {
            &bounds[i..=i]
        } else {
            bounds
        }
    }

    pub(super) fn plan(
        &self,
        request: Option<Request>,
        capture: bool,
        capability: bool,
    ) -> Result<Vec<PlannedRead>, XcvrError> {
        let bindings = pure::bound(self.standard)?;
        let member = match request {
            Some(Request::Concept(c)) => Some(c),
            _ => None,
        };
        let mode = pure::ReadMode::new(capture, !capability && member.is_some());
        for record in Self::records(request) {
            let bounds = Self::bounds(record, member);
            let sources: Vec<_> = bindings
                .iter()
                .filter(|b| bounds.contains(&b.concept))
                .collect();
            if sources.is_empty() || self.flat == Some(true) {
                continue;
            }
            if self.standard.family == Family::Sff8636 && self.flat.is_none() {
                // Lower byte 2 acknowledges the startup interrupt. Only copy
                // it from an existing capture, never request it of a module.
                if capture {
                    let entries = catalog::resolve(
                        self.standard.decoded_revision,
                        &FieldQuery {
                            pattern: "flat_memory",
                            lane: LaneSelection::Unspecified,
                            page: Some("lower"),
                            bank: 0,
                        },
                    )
                    .map_err(pure::input)?;
                    let reads = pure::unanswered(
                        [pure::read(entries[0].range(), "captured memory model")],
                        self.view,
                    );
                    if !reads.is_empty() {
                        return Ok(reads);
                    }
                }
                continue;
            }
            let resolved = pure::resolve_bindings(self.standard, &sources, self.flat)?;
            let reads =
                pure::binding_advertisement_reads(self.standard, &resolved, self.view, mode)?;
            if !reads.is_empty() {
                return Ok(reads);
            }
            if self.threshold_support(bindings, bounds, &|_| false)? != Support::Supported {
                continue;
            }
            let reading = record.health_reading().unwrap();
            let requested_reading = Request::Concept(reading);
            let prelude = pure::capability_plan_with_layout(
                self.standard,
                Some(requested_reading),
                self.view,
                self.flat,
                capture,
            )?;
            if !prelude.reads.is_empty() {
                return Ok(prelude.reads);
            }
            if capability
                || self.reading_support(bindings, reading, &|_| false)? != Support::Supported
            {
                continue;
            }
            // Do not request live samples when even one required bound is
            // absent. The threshold planner uses the same calibrated observation
            // path as Readings (including external-only constants and coherency).
            let thresholds = pure::plan_bindings_with_layout(
                self.standard,
                &sources,
                self.view,
                self.flat,
                mode,
            )?;
            if !thresholds.reads.is_empty() {
                return Ok(thresholds.reads);
            }
            match pure::read_plan_with_layout(
                self.standard,
                requested_reading,
                self.view,
                self.flat,
                capture,
                None,
            ) {
                Ok(plan) if !plan.reads.is_empty() => return Ok(plan.reads),
                Ok(_) => {}
                Err(e) if readings::lane_monitor_unavailable(&e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(Vec::new())
    }

    fn threshold_support(
        &self,
        bindings: &[Binding],
        bounds: &[Concept],
        known_absent: &dyn Fn(Range) -> bool,
    ) -> Result<Support, XcvrError> {
        for &bound in bounds {
            if !bindings.iter().any(|b| b.concept == bound) {
                return Ok(Support::Unsupported(pure::unbound_reason(
                    self.standard,
                    bound,
                )));
            }
        }
        if self.flat == Some(true) {
            return Ok(Support::Unsupported(Reason::NotAdvertised));
        }
        if self.standard.family == Family::Sff8636 && self.flat.is_none() {
            return Ok(Support::Unsupported(Reason::NotSupplied));
        }
        for &bound in bounds {
            let support = pure::binding_support(
                self.standard,
                bindings,
                bound,
                self.view,
                self.flat,
                known_absent,
            )?;
            if support != Support::Supported {
                return Ok(support);
            }
        }
        Ok(Support::Supported)
    }

    fn reading_support(
        &self,
        bindings: &[Binding],
        reading: Concept,
        known_absent: &dyn Fn(Range) -> bool,
    ) -> Result<Support, XcvrError> {
        pure::binding_support(
            self.standard,
            bindings,
            reading,
            self.view,
            self.flat,
            known_absent,
        )
    }

    pub(super) fn support(
        &self,
        concept: Concept,
        known_absent: &dyn Fn(Range) -> bool,
    ) -> Result<Support, XcvrError> {
        let record = concept.record().unwrap_or(concept);
        let bounds = Self::bounds(record, Some(concept));
        let bindings = pure::bound(self.standard)?;
        let support = self.threshold_support(bindings, bounds, known_absent)?;
        if support != Support::Supported {
            return Ok(support);
        }
        self.reading_support(bindings, record.health_reading().unwrap(), known_absent)
    }

    pub(super) fn area(&self) -> Result<Health, XcvrError> {
        let mut values = Vec::new();
        for record in Self::records(None) {
            match self.get(record) {
                Ok(Value::Record(members)) => values.extend(members),
                Ok(value) => values.push((record, value)),
                Err(e) if readings::lane_monitor_unavailable(&e) => {}
                Err(e) => return Err(e),
            }
        }
        if values.is_empty() {
            return Err(XcvrError::new(
                ErrorKind::Unsupported,
                Some(Area::Health.name().into()),
                "The module has no supplied health readings with thresholds.",
            ));
        }
        Health::from_values(self.standard, values).map_err(|e| pure::invalid(e.concept, e.detail))
    }

    pub(super) fn get(&self, concept: Concept) -> Result<Value, XcvrError> {
        let record = concept.record().unwrap_or(concept);
        let reading = record.health_reading().unwrap();
        let bounds = Self::bounds(record, Some(concept));
        let unavailable = || {
            XcvrError::new(
                ErrorKind::Unsupported,
                Some(concept.name().into()),
                "The reading or required thresholds are unavailable.",
            )
        };
        let omit = |e: XcvrError| {
            if readings::lane_monitor_unavailable(&e) {
                unavailable()
            } else {
                e
            }
        };
        if self.support(concept, &|_| false).map_err(omit)? != Support::Supported {
            return Err(unavailable());
        }
        let live =
            pure::get_with_layout(self.standard, reading, self.view, self.flat).map_err(omit)?;
        let thresholds = bounds
            .iter()
            .map(|&c| {
                pure::get_leaf(self.standard, c, self.view, self.flat)
                    .map(|v| (c, v))
                    .map_err(omit)
            })
            .collect::<Result<Vec<_>, _>>()?;
        // Zero in all four words is an unprogrammed set, not four limits at
        // zero: no quantity can be inside it. The standards do not define this
        // case, so report the stored bounds without a verdict. One zero bound
        // among programmed ones is still a limit.
        let mut unset = bounds.len() == 4;
        for &bound in bounds {
            unset = unset
                && pure::stored_word_is_zero(self.standard, bound, self.view, self.flat)
                    .map_err(omit)?;
        }
        let value = |live| {
            if bounds.len() == 1 {
                return Ok(Some(thresholds[0].1.clone()));
            }
            let mut members = thresholds.clone();
            if !unset {
                let (verdict, tripped) = decide(live, &members, concept)?;
                members.push((record.members()[4], enumeration(verdict.name())));
                if let Some(bound) = tripped {
                    members.push((record.members()[5], enumeration(bound.name())));
                }
            }
            Ok(if concept == record {
                Some(Value::Record(members))
            } else {
                members
                    .into_iter()
                    .find(|(c, _)| *c == concept)
                    .map(|(_, v)| v)
            })
        };
        match live {
            Value::Lanes(lanes) => {
                let mut result = Vec::new();
                for lane in lanes {
                    if let Some(value) = value(lane.value)? {
                        result.push(Lane {
                            lane: lane.lane,
                            value,
                        });
                    }
                }
                if result.is_empty() {
                    Err(unavailable())
                } else {
                    Ok(Value::Lanes(result))
                }
            }
            live => value(live)?.ok_or_else(unavailable),
        }
    }
}

fn enumeration(name: &'static str) -> Value {
    Value::Enumeration {
        name: name.into(),
        unified: Some(name),
    }
}

fn comparable(value: &Value, concept: Concept) -> Result<f64, XcvrError> {
    // Compare optical power on a linear scale; zero needs neither NaN nor
    // negative infinity. The JSON projection retains Dbm::NoPower instead.
    let number = match value {
        Value::Quantity(v) => *v,
        Value::Dbm(Dbm::Value(dbm)) => 10f64.powf(dbm / 10.0),
        Value::Dbm(Dbm::NoPower) => 0.0,
        _ => return Err(pure::invalid(concept, "expected a measured quantity")),
    };
    if !number.is_finite() {
        return Err(pure::invalid(concept, "non-finite health comparison"));
    }
    Ok(number)
}

fn decide(
    live: Value,
    members: &[(Concept, Value)],
    concept: Concept,
) -> Result<(HealthVerdict, Option<TrippedBound>), XcvrError> {
    let measurement = comparable(&live, concept)?;
    let mut bounds = [0.0; 4];
    for (bound, (member, value)) in bounds.iter_mut().zip(members) {
        *bound = comparable(value, *member)?;
    }
    let mut sample = measurement as f32;
    let mut values = bounds.map(|b| b as f32);
    // The core evaluator takes f32. If narrowing would change an ordering
    // (e.g. very close externally calibrated SFP samples), encode just the
    // exact order relative to the sample. Inclusive equality is preserved.
    if bounds
        .iter()
        .zip(values)
        .any(|(b, v)| measurement.partial_cmp(b) != sample.partial_cmp(&v))
    {
        sample = 0.0;
        values = bounds.map(|b| {
            if b < measurement {
                -1.0
            } else if b > measurement {
                1.0
            } else {
                0.0
            }
        });
    }
    let [high_alarm, low_alarm, high_warning, low_warning] = values.map(Some);
    let result = evaluate(
        sample,
        &Thresholds {
            high_alarm,
            low_alarm,
            high_warning,
            low_warning,
        },
    )
    .ok_or_else(|| pure::invalid(concept, "non-finite health comparison"))?;
    // Alarm outranks warning. Within either class, prefer high over low if
    // inverted bounds cause both to trip. No assertion about EEPROM validity.
    Ok(if result.high_alarm {
        (HealthVerdict::Alarm, Some(TrippedBound::HighAlarm))
    } else if result.low_alarm {
        (HealthVerdict::Alarm, Some(TrippedBound::LowAlarm))
    } else if result.high_warning {
        (HealthVerdict::Warning, Some(TrippedBound::HighWarning))
    } else if result.low_warning {
        (HealthVerdict::Warning, Some(TrippedBound::LowWarning))
    } else {
        (HealthVerdict::Ok, None)
    })
}
