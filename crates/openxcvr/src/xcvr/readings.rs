//! Decode admitted observations into the generated readings area.
use super::{pure, Area, Concept, Dbm, ErrorKind, Readings, Standard, Value, XcvrError};
use crate::{
    catalog::{self, FieldEntry, FieldQuery, LaneSelection},
    generated::unified::Binding,
    observation::PlannedRead,
};
use openxcvr_core::{
    field_catalog::{CatalogRow, ExternalLinear, PrerequisiteEquals, Scaling, Unit},
    observation::{
        evaluate_presence, field_raw_code, optical_power_dbm, prerequisite_raw_code,
        FieldObservation, FieldValue, ObservationState, OpticalDbmValue, PresenceOutcome,
    },
    rev::{Family, Rev},
    types::management::{ByteView, Range, Snapshot},
};

/// Catalog locations of the external variant, in schema order. Linear rows
/// contribute slope then offset. The Rx polynomial contributes its five
/// coefficient ranges and nothing else. Absent coefficients are not zeros.
fn declared_external_ranges(entry: &FieldEntry<'_>) -> Option<Vec<Range>> {
    let bank = entry.bank;
    match &entry.row.scaling {
        Scaling::Linear {
            external: Some(ExternalLinear { slope, offset }),
            ..
        } => Some(vec![slope.range(bank), offset.range(bank)]),
        Scaling::Polynomial {
            external: Some(external),
            ..
        } => Some(
            external
                .coefficients
                .iter()
                .map(|loc| loc.range(bank))
                .collect(),
        ),
        _ => None,
    }
}

/// The binding has already admitted a calibration mode from the flags. Reuse
/// the observer's catalog selector and constant locations, not a second map.
/// Internal mode needs no coefficients. An unreadable selector is an error,
/// not a fallback to either variant.
pub(super) fn external_constants(
    entry: &FieldEntry<'_>,
    concept: Concept,
    view: &Snapshot,
) -> Result<Option<Vec<Range>>, XcvrError> {
    let Some(ranges) = declared_external_ranges(entry) else {
        return Ok(None);
    };
    let selector = entry
        .row
        .discriminator
        .as_ref()
        .ok_or_else(|| pure::invalid(concept, "calibration lacks a discriminator"))?;
    let flags = pure::bytes(view, selector.loc.range(entry.bank))?;
    let Some(&flag) = flags.first() else {
        return Err(pure::missing(concept.name()));
    };
    Ok((flag & (1 << selector.bit) != 0).then_some(ranges))
}

/// Narrow only the planning row to the selected dependencies. Decoding still
/// observes the original catalog row with its original calibration rules.
/// Internal mode drops the external ranges. External mode keeps the catalog
/// ranges. A missing selector does not select internal.
pub(super) fn internal_plan_row(
    entry: &FieldEntry<'_>,
    concept: Concept,
    view: &Snapshot,
) -> Result<Option<CatalogRow>, XcvrError> {
    if declared_external_ranges(entry).is_none() {
        return Ok(None);
    }
    if external_constants(entry, concept, view)?.is_some() {
        return Ok(None);
    }
    let mut row = entry.row.clone();
    row.scaling = match row.scaling {
        Scaling::Linear { internal, .. } => Scaling::Linear {
            internal,
            external: None,
        },
        Scaling::Polynomial { internal, .. } => Scaling::Polynomial {
            internal,
            external: None,
        },
        other => other,
    };
    Ok(Some(row))
}

/// Present the already calibrated observer value without a second conversion.
pub(super) fn dbm(concept: Concept, source: &FieldObservation) -> Result<Dbm, XcvrError> {
    if source.state == ObservationState::Valid {
        if let Some(FieldValue::Scaled {
            value,
            unit: Unit::DecibelMilliwatt,
        }) = source.value
        {
            if value.is_finite() {
                return Ok(Dbm::Value(value));
            }
        }
    }
    match optical_power_dbm(source).value {
        OpticalDbmValue::Value(value) => Ok(Dbm::Value(value)),
        OpticalDbmValue::NoPower => Ok(Dbm::NoPower),
        _ => Err(pure::invalid(
            concept,
            "optical observation did not yield finite dBm or zero power",
        )),
    }
}

pub(super) fn decode(
    standard: Standard,
    values: Vec<(Concept, Value)>,
) -> Result<Readings, XcvrError> {
    if values.is_empty() {
        return Err(pure::missing(Area::Readings.name()));
    }
    Readings::from_values(standard, values).map_err(|e| pure::invalid(e.concept, e.detail))
}

// CMIS media monitors are all-or-nothing physical lane lists; SFF lane
// lists have their own availability policy.
pub(super) fn is_cmis_lane_monitor(standard: Standard, concept: Concept) -> bool {
    standard.family == Family::Cmis
        && matches!(
            concept,
            Concept::TxPowerDbm | Concept::TxBiasMa | Concept::RxPowerDbm
        )
}

pub(super) fn lane_monitor_unavailable(error: &XcvrError) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotSupplied | ErrorKind::Unsupported
    )
}

pub(super) enum LaneMonitorIssue {
    Need(PlannedRead),
    Error(XcvrError),
}

impl From<XcvrError> for LaneMonitorIssue {
    fn from(error: XcvrError) -> Self {
        Self::Error(error)
    }
}

impl LaneMonitorIssue {
    pub(super) fn into_error(self, concept: Concept) -> XcvrError {
        match self {
            Self::Need(read) => monitor_error(
                concept,
                ErrorKind::NotSupplied,
                format!("missing {}", read.purpose),
            ),
            Self::Error(error) => error,
        }
    }
}

fn monitor_error(concept: Concept, kind: ErrorKind, detail: impl std::fmt::Display) -> XcvrError {
    let monitor = match concept {
        Concept::TxBiasMa => "TX bias",
        Concept::RxPowerDbm => "RX",
        _ => "TX",
    };
    XcvrError::new(
        kind,
        Some(concept.name().into()),
        format!("CMIS {monitor}: {detail}."),
    )
}

pub(super) struct CmisLaneMonitor<'a> {
    standard: Standard,
    binding: &'a Binding,
    view: &'a Snapshot,
    flat_memory: Option<bool>,
}

impl<'a> CmisLaneMonitor<'a> {
    pub(super) fn new(
        standard: Standard,
        binding: &'a Binding,
        view: &'a Snapshot,
        flat_memory: Option<bool>,
    ) -> Self {
        Self {
            standard,
            binding,
            view,
            flat_memory,
        }
    }

    fn error(&self, kind: ErrorKind, detail: impl std::fmt::Display) -> XcvrError {
        monitor_error(self.binding.concept, kind, detail)
    }

    fn bias(&self) -> bool {
        self.binding.concept == Concept::TxBiasMa
    }

    fn rx(&self) -> bool {
        self.binding.concept == Concept::RxPowerDbm
    }

    pub(super) fn exact_revision(&self) -> Result<(), LaneMonitorIssue> {
        if self.standard.assumed {
            return Err(self
                .error(ErrorKind::Unsupported, "requires an exact edition")
                .into());
        }
        // The 5.4 schema is the most recent published edition. Do not
        // extrapolate bias or RX admission when a new edition is added.
        if (self.bias() || self.rx())
            && !matches!(
                self.standard.decoded_revision,
                Rev::CMIS_5_3 | Rev::CMIS_5_4
            )
        {
            return Err(self
                .error(ErrorKind::Unsupported, "unqualified monitor edition")
                .into());
        }
        let revision = pure::revision_range(Family::Cmis);
        if self.view.get(revision).and_then(|o| o.bytes()).is_some()
            && pure::bytes(self.view, revision)?[0] != self.standard.reported_revision
        {
            return Err(pure::invalid(
                self.binding.concept,
                "reported revision contradicts the decided edition",
            )
            .into());
        }
        Ok(())
    }

    pub(super) fn acquire(
        &self,
        range: Range,
        purpose: &'static str,
    ) -> Result<Vec<u8>, LaneMonitorIssue> {
        let planned = pure::read(range, purpose);
        match pure::unanswered([planned], self.view).as_slice() {
            [read] if read.range == range => Err(LaneMonitorIssue::Need(*read)),
            [] if self
                .view
                .get(range)
                .and_then(|observation| observation.bytes())
                .is_some() =>
            {
                pure::bytes(self.view, range).map_err(Into::into)
            }
            _ => Err(self
                .error(
                    ErrorKind::NotSupplied,
                    format!("missing complete {purpose}"),
                )
                .into()),
        }
    }

    fn present(
        &self,
        outcome: PresenceOutcome,
        purpose: &'static str,
    ) -> Result<bool, LaneMonitorIssue> {
        match outcome {
            PresenceOutcome::Advertised => Ok(true),
            PresenceOutcome::NotAdvertised => Ok(false),
            PresenceOutcome::Need(range)
            | PresenceOutcome::Unknown {
                missing: Some(range),
                ..
            } => {
                // A Need may mean the capture already answered that it lacks this byte.
                self.acquire(range, purpose)?;
                Err(pure::invalid(self.binding.concept, format!("unresolved {purpose}")).into())
            }
            PresenceOutcome::Invalid => Err(pure::invalid(self.binding.concept, purpose).into()),
            other => Err(self
                .error(ErrorKind::Unsupported, format!("{purpose}: {other:?}"))
                .into()),
        }
    }

    fn field(&self, page: &str, name: &str) -> Result<FieldEntry<'static>, XcvrError> {
        let rows = catalog::resolve(
            self.standard.decoded_revision,
            &FieldQuery {
                pattern: name,
                lane: LaneSelection::Unspecified,
                page: Some(page),
                bank: 0,
            },
        )
        .map_err(pure::input)?;
        match rows.as_slice() {
            [entry] => Ok(FieldEntry {
                flat_memory: self.flat_memory,
                ..*entry
            }),
            _ => Err(pure::invalid(
                self.binding.concept,
                format!("expected one schema row for {page}.{name}"),
            )),
        }
    }

    fn code(&self, entry: &FieldEntry<'_>, purpose: &'static str) -> Result<u64, LaneMonitorIssue> {
        let bytes = self.acquire(entry.range(), purpose)?;
        field_raw_code(&bytes, entry)
            .ok_or_else(|| pure::invalid(self.binding.concept, purpose).into())
    }

    fn bank_code(&self, p: &PrerequisiteEquals) -> Result<u64, LaneMonitorIssue> {
        let bytes = self.acquire(p.loc.range(0), p.field)?;
        prerequisite_raw_code(p, &bytes)
            .ok_or_else(|| pure::invalid(self.binding.concept, p.field).into())
    }

    pub(super) fn lanes(&self) -> Result<Option<Vec<FieldEntry<'static>>>, LaneMonitorIssue> {
        use openxcvr_cmis::generated::Sff8024Identifier;
        self.exact_revision()?;
        let mut entries = pure::entries(self.standard, self.binding)?;
        for entry in &mut entries {
            entry.flat_memory = self.flat_memory;
        }
        let first = entries
            .first()
            .ok_or_else(|| pure::invalid(self.binding.concept, "no schema lane rows"))?;
        let model = self.field("CmisLowerMemory", "memory_model")?;
        if self.flat_memory == Some(true) || self.code(&model, "paged memory qualification")? != 0 {
            return Ok(None);
        }
        if !self.present(
            pure::advertised(first, self.binding, self.view),
            if self.bias() {
                "TX bias monitor advertisement"
            } else if self.rx() {
                "average RX monitor advertisement"
            } else {
                "TX monitor advertisement"
            },
        )? {
            // The bias binding checks both presence and scale. Distinguish
            // an advertised monitor with a reserved scale from an absent one.
            if self.bias() {
                let support = self.field("CmisPage01hAdvertising", "tx_bias_mon_supported")?;
                if self.code(&support, "TX bias monitor advertisement")? != 0 {
                    return Err(self
                        .error(
                            ErrorKind::Unsupported,
                            "reserved TxBiasCurrentScalingFactor code",
                        )
                        .into());
                }
            }
            return Ok(None);
        }
        let rev = self.standard.decoded_revision;
        let limits = first
            .catalog
            .and_then(|catalog| {
                catalog.pages.iter().find(|page| {
                    page.id == self.binding.page_id
                        && page.since.is_none_or(|r| rev >= r)
                        && page.until.is_none_or(|r| rev < r)
                })
            })
            .and_then(|page| page.bank_limits.as_ref())
            .ok_or_else(|| {
                pure::invalid(
                    self.binding.concept,
                    "missing edition-specific lane bank schema",
                )
            })?;
        let code = self.bank_code(&limits.prerequisite)?;
        let max_bank = if let Some((_, extra)) = limits
            .extended
            .as_ref()
            .filter(|(escape, _)| *escape == code)
        {
            Some(self.bank_code(extra)?)
        } else {
            limits
                .codes
                .iter()
                .find(|(c, _)| *c == code)
                .map(|(_, max)| u64::from(*max))
        };
        match max_bank {
            Some(0) => {}
            Some(_) => {
                return Err(self
                    .error(
                        ErrorKind::Unsupported,
                        "multi-bank lane population is not supported",
                    )
                    .into())
            }
            None => {
                return Err(self
                    .error(
                        ErrorKind::Unsupported,
                        "reserved lane-bank code cannot establish one bank",
                    )
                    .into())
            }
        }
        match rev {
            // Tables 34 / 8-22: this optional register has no separate
            // implementation advertisement. Neither its bytes nor power words prove it.
            Rev::CMIS_3_0 | Rev::CMIS_4_0 => {
                return Err(self
                    .error(
                        ErrorKind::NotSupplied,
                        "no implementation evidence for the optional near-end media lane mask",
                    )
                    .into())
            }
            // Table 8-31 in each edition requires the flags.
            Rev::CMIS_5_0 | Rev::CMIS_5_1 => {}
            // Tables 8-32 / 8-35 / 8-36 reserve the mask above eight HOST lanes.
            // Each edition's §8.2.1 identifier has physical form-factor meaning.
            // Its refs [2]/[3] define the QSFP-DD 8x / OSFP Octal connectors;
            // OSFP-XD and other identifiers do not inherit that bound.
            Rev::CMIS_5_2 | Rev::CMIS_5_3 | Rev::CMIS_5_4 => {
                let entry = self.field("CmisLowerMemory", "sff8024_identifier")?;
                let code = self.code(&entry, "physical host-lane bound (form factor)")?;
                if !matches!(
                    Sff8024Identifier::from_rev(self.standard.reported_revision, code as u8),
                    Sff8024Identifier::QsfpDd | Sff8024Identifier::Osfp
                ) {
                    return Err(self.error(ErrorKind::NotSupplied, "no qualification that the module has at most eight host lanes; near-end mask cannot be interpreted").into());
                }
            }
            _ => {
                return Err(self
                    .error(ErrorKind::Unsupported, "unqualified lane mask edition")
                    .into())
            }
        }
        let mut populated = Vec::new();
        for entry in entries {
            let lane = entry
                .lane
                .ok_or_else(|| pure::invalid(self.binding.concept, "missing schema lane ID"))?;
            let flag = self.field(
                "CmisPage00hAdministrative",
                &format!("media_lane_unsupported_lane_{lane}"),
            )?;
            if self.code(&flag, "near-end media lane mask")? == 0 {
                populated.push(entry);
            }
        }
        if populated.is_empty() {
            return Err(self
                .error(
                    ErrorKind::NotSupplied,
                    "monitor advertised but no populated near-end media lanes",
                )
                .into());
        }
        Ok(Some(populated))
    }

    pub(super) fn support(&self) -> Result<pure::Support, XcvrError> {
        use pure::{Reason, Support};
        match self.lanes() {
            Ok(Some(_)) => Ok(Support::Supported),
            Ok(None) => Ok(Support::Unsupported(Reason::NotAdvertised)),
            Err(issue) => {
                let error = issue.into_error(self.binding.concept);
                if lane_monitor_unavailable(&error) {
                    Ok(Support::Unsupported(Reason::NotSupplied))
                } else {
                    Err(error)
                }
            }
        }
    }

    pub(super) fn sample(&self, entry: &FieldEntry<'_>) -> Result<u64, LaneMonitorIssue> {
        self.code(
            entry,
            if self.bias() {
                "coherent TX bias word"
            } else if self.rx() {
                "coherent RX power word"
            } else {
                "coherent TX power word"
            },
        )
    }

    pub(super) fn check_samples(&self, lanes: &[FieldEntry<'_>]) -> Result<(), LaneMonitorIssue> {
        let mut possible_na = None;
        for entry in lanes {
            let raw = self.sample(entry)?;
            // CMIS 5.4 Table 7-8: RX has separate NA codes for unused
            // (0) and in-use (1) lanes. The population mask knows neither
            // activity nor whether a particular sample is valid.
            if raw == 0 || (self.rx() && raw == 1) {
                possible_na = possible_na.or(entry.lane.map(|lane| (lane, raw)));
            }
        }
        let Some((lane, raw)) =
            possible_na.filter(|_| self.standard.decoded_revision == Rev::CMIS_5_4)
        else {
            return Ok(());
        };
        // §7.10: only an applicable declaration with NA disabled resolves
        // the ambiguity. An absent feature or page does not establish that.
        let feature = self.field(
            "CmisPage0ChModuleManagement",
            "consolidated_pm_feature_support",
        )?;
        let sample = if self.rx() {
            format!("raw {raw}")
        } else {
            "zero".into()
        };
        let present = evaluate_presence(&feature, self.view, self.view.generation, self.view.epoch);
        if !self.present(
            present,
            "Page 0Ch advertisement for ambiguous monitor sample",
        )? || self.code(&feature, "Consolidated PM feature support")? == 0
        {
            return Err(self
                .error(
                    ErrorKind::NotSupplied,
                    format!("lane {lane} {sample} has no NA support qualification"),
                )
                .into());
        }
        let details = self.field("CmisPage0ChModuleManagement", "na_supported")?;
        if self.code(&details, "PM NA support detail")? != 0 {
            let detail = if self.rx() {
                format!("lane {lane} {sample} could represent NA")
            } else {
                format!("lane {lane} reports pseudo-NA, not measured zero")
            };
            return Err(self.error(ErrorKind::NotSupplied, detail).into());
        }
        Ok(())
    }
}
