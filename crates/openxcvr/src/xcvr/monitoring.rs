//! Schema-gated passive VDM over supplied observations.
use super::{pure, Area, Concept, ErrorKind, Monitoring, Standard, Value, XcvrError};
use crate::catalog::{self, FieldEntry, FieldQuery, LaneSelection};
use openxcvr_cmis::ops::vdm::{self, PassiveObservable, PassivePart, VdmSampleValue};
use openxcvr_core::{
    observation::{evaluate_presence, field_raw_code},
    types::management::{Range, Snapshot},
    Family, Rev,
};
use pure::{ReadPlan, Reason, Support};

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
            flat,
        }
    }

    fn entry(&self, page: &str, field: &str) -> Result<FieldEntry<'static>, XcvrError> {
        let mut entries = catalog::resolve(
            self.standard.decoded_revision,
            &FieldQuery {
                pattern: field,
                page: Some(page),
                lane: LaneSelection::Unspecified,
                bank: 0,
            },
        )
        .map_err(pure::input)?;
        Ok(entries.remove(0))
    }

    fn advertisement(
        &self,
        mut supply: impl FnMut(Range) -> Result<Option<Vec<u8>>, XcvrError>,
    ) -> Result<Result<u8, Reason>, XcvrError> {
        if self.standard.family != Family::Cmis {
            return Ok(Err(Reason::FamilyHasNone));
        }
        if self.standard.decoded_revision < Rev::CMIS_4_0 {
            return Ok(Err(Reason::RevisionHasNone));
        }
        let flat = if let Some(flat) = self.flat {
            flat
        } else {
            let memory = self.entry("lower", "memory_model")?;
            let Some(bytes) = supply(memory.range())? else {
                return Ok(Err(Reason::NotSupplied));
            };
            field_raw_code(&bytes, &memory).ok_or_else(|| pure::input("invalid memory model"))? != 0
        };
        if flat {
            return Ok(Err(Reason::NotAdvertised));
        }
        let mut entry = self.entry("2Fh", "vdm_support")?;
        entry.flat_memory = self.flat;
        match evaluate_presence(&entry, self.view, self.view.generation, self.view.epoch) {
            openxcvr_core::observation::PresenceOutcome::Need(range) => {
                supply(range)?;
                Ok(Err(Reason::NotSupplied))
            }
            outcome => match pure::presence_support(outcome)? {
                Support::Supported => {
                    Ok(supply(entry.range())?.map_or(Err(Reason::NotSupplied), |b| Ok(b[0])))
                }
                Support::Unsupported(reason) => Ok(Err(reason)),
            },
        }
    }

    pub(super) fn plan(&self, capability: bool, capture: bool) -> Result<ReadPlan, XcvrError> {
        let mut reads = Vec::new();
        let attempt = (|| {
            let mut supply = |range| {
                let bytes = self.supplied(range)?;
                if bytes.is_none() {
                    reads.extend(pure::unanswered([pure::read(range, "VDM")], self.view));
                }
                Ok(bytes)
            };
            match self.advertisement(&mut supply)? {
                Ok(advertisement) if !capability || capture => {
                    vdm::passive_observables(advertisement, |part, range| {
                        if !capability || part == PassivePart::Descriptor {
                            supply(range)
                        } else {
                            Ok(None)
                        }
                    })?;
                }
                Err(reason) if reads.is_empty() && !capability => {
                    return Err(pure::unavailable_value(Concept::VdmObservables, reason));
                }
                _ => {}
            }
            Ok(())
        })();
        match attempt {
            Err(e) if capability && e.kind() == ErrorKind::StateChangingRead => reads.clear(),
            result => result?,
        }
        Ok(ReadPlan {
            standard: Some(self.standard),
            reads,
        })
    }

    pub(super) fn support(
        &self,
        known_absent: &dyn Fn(Range) -> bool,
    ) -> Result<Support, XcvrError> {
        match self.passive_support(known_absent) {
            Err(e) if e.kind() == ErrorKind::StateChangingRead => {
                Ok(Support::Unsupported(Reason::NotSupplied))
            }
            result => result,
        }
    }

    fn passive_support(&self, known_absent: &dyn Fn(Range) -> bool) -> Result<Support, XcvrError> {
        match self.advertisement(|range| self.supplied(range))? {
            Ok(advertisement) => {
                // Live capabilities need only advertisement. With capture or
                // caller-supplied descriptors, check the actual active extent
                // without fetching samples or thresholds.
                let mut missing = false;
                vdm::passive_observables(advertisement, |part, range| {
                    missing |= known_absent(range) || pure::unavailable(self.view, range);
                    if part == PassivePart::Descriptor {
                        self.supplied(range)
                    } else {
                        pure::check_area_passive(self.standard, Area::Monitoring, range)?;
                        Ok(None)
                    }
                })?;
                Ok(if missing {
                    Support::Unsupported(Reason::NotSupplied)
                } else {
                    Support::Supported
                })
            }
            Err(reason) => Ok(Support::Unsupported(reason)),
        }
    }

    fn supplied(&self, range: Range) -> Result<Option<Vec<u8>>, XcvrError> {
        pure::check_area_passive(self.standard, Area::Monitoring, range)?;
        match pure::bytes(self.view, range) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == ErrorKind::NotSupplied => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn value(&self) -> Result<Value, XcvrError> {
        let advertisement = self
            .advertisement(|range| self.supplied(range))?
            .map_err(|reason| pure::unavailable_value(Concept::VdmObservables, reason))?;
        let observables = vdm::passive_observables(advertisement, |_, range| self.supplied(range))?
            .filter(|items| {
                items
                    .iter()
                    .all(|item| item.sample.is_some() && item.thresholds.is_some())
            })
            .ok_or_else(|| pure::missing(Concept::VdmObservables.name()))?;
        Ok(Value::List(
            observables.into_iter().map(observable).collect(),
        ))
    }

    pub(super) fn area(&self) -> Result<Monitoring, XcvrError> {
        Monitoring::from_values(
            self.standard,
            vec![(Concept::VdmObservables, self.value()?)],
        )
        .map_err(|e| pure::invalid(e.concept, e.detail))
    }
}

fn sample(value: VdmSampleValue) -> (&'static str, f64) {
    match value {
        VdmSampleValue::U16(v) => ("u16", v.into()),
        VdmSampleValue::I16(v) => ("i16", v.into()),
        VdmSampleValue::F16(v) => ("f16", v.into()),
    }
}

fn observable(observable: PassiveObservable) -> Value {
    use Concept::*;
    let mut members = vec![
        (
            VdmObservablesInstance,
            Value::Count(observable.instance.into()),
        ),
        (
            VdmObservablesObservableType,
            Value::Count(observable.observable_type.into()),
        ),
        (
            VdmObservablesMonitoredResource,
            Value::Count(observable.monitored_resource.into()),
        ),
        (
            VdmObservablesThresholdSet,
            Value::Count(observable.threshold_set.into()),
        ),
    ];
    if let Some((raw, value)) = observable.sample {
        let (encoding, value) = sample(value);
        members.extend([
            (VdmObservablesSampleRaw, Value::Count(raw.into())),
            (VdmObservablesSampleEncoding, Value::Text(encoding.into())),
            (VdmObservablesSample, Value::Quantity(value)),
        ]);
    }
    if let Some(bounds) = observable.thresholds {
        members.extend(
            [
                VdmObservablesHighAlarm,
                VdmObservablesLowAlarm,
                VdmObservablesHighWarning,
                VdmObservablesLowWarning,
            ]
            .into_iter()
            .zip(bounds.map(|v| Value::Quantity(sample(v).1))),
        );
    }
    Value::Record(members)
}
