use super::{
    bytes, catalog, declared_effects, effect_error, error, missing, plan, planned,
    raw_page::{page_check, PageCheck},
    require_passive, row_page, unknown_effect,
};
use crate::{
    catalog::{CatalogRow, FieldEntry, FieldKind, LaneSelection},
    observation::{self, engine, FieldAdmissionReason, FieldValue, ObservationState},
    xcvr::{pure, ErrorKind, Page, Standard, XcvrError},
};
use openxcvr_core::{
    field_catalog::FieldPresence,
    types::management::{ReadEffect, Snapshot},
};
use std::fmt;

/// The value of one schema field, without changing its unit or interpretation.
#[derive(Clone, PartialEq)]
pub enum FieldData {
    /// A physical value in the reported unit.
    Scaled(f64),
    /// An unscaled wire code.
    Raw(u64),
    /// A schema ASCII field without trailing padding.
    Text(String),
    /// An opaque, bitmap or composite field in wire order.
    Bytes(Vec<u8>),
}

impl fmt::Debug for FieldData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Scaled(_) => "Scaled(..)",
            Self::Raw(_) => "Raw(..)",
            Self::Text(_) => "Text(..)",
            Self::Bytes(_) => "Bytes(..)",
        })
    }
}

/// Physical and schema coordinates of one resolved instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldLocation {
    /// Page schema identifier.
    pub page_id: &'static str,
    /// Logical memory window.
    pub page: Page,
    /// Bank in that window.
    pub bank: u8,
    /// Absolute byte offset within the address space.
    pub offset: u8,
    /// Number of bytes covering this field.
    pub len: u16,
    /// Field bit offset within its initial byte.
    pub bit_offset: u8,
    /// Field bit width.
    pub bit_width: u16,
}

/// A field result and the entire wire bytes that covered it.
#[derive(Clone, PartialEq)]
pub struct FieldReading {
    /// Revision provenance.
    pub standard: Standard,
    /// Effective catalog name (not the caller's alias).
    pub name: &'static str,
    /// One-based requested lane/instance, across banks when applicable.
    pub lane: Option<u16>,
    /// Decoded value.
    pub value: FieldData,
    /// Schema or decoded physical unit, if declared.
    pub unit: Option<&'static str>,
    /// Resolved location.
    pub location: FieldLocation,
    /// Bytes as read, including sibling bits. These are not separate values.
    pub raw: Vec<u8>,
}

impl fmt::Debug for FieldReading {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FieldReading")
            .field("standard", &self.standard)
            .field("name", &self.name)
            .field("lane", &self.lane)
            .field("location", &self.location)
            .finish_non_exhaustive()
    }
}
pub(in crate::xcvr) fn resolve_field(
    standard: Standard,
    name: &str,
    lane: Option<u16>,
) -> Result<FieldEntry<'static>, XcvrError> {
    let invalid = |message| error(ErrorKind::InvalidRequest, name, message);
    if name.is_empty() || name.contains(['*', '?']) {
        return Err(invalid(
            "Supply a single exact schema name, not a glob.".to_owned(),
        ));
    }
    let (page, field) = name
        .rsplit_once('.')
        .map_or((None, name), |(p, f)| (Some(p), f));
    let catalog = catalog(standard);
    let rev = standard.decoded_revision;
    let named = |row: &&CatalogRow| {
        page.is_none_or(|p| {
            p == row.page_id
                || p == row.page_label
                || row_page(row).is_some_and(|page| p == page.label())
        }) && (row.name == field || row.aliased_to.iter().any(|alias| alias.name == field))
    };
    let mut rows = engine::applicable_rows(catalog.rows, rev).filter(named);
    let Some(row) = rows.next() else {
        return Err(if catalog.rows.iter().any(|r| named(&r)) {
            error(
                ErrorKind::Unsupported,
                name,
                "The field is not defined at this revision.",
            )
        } else {
            invalid("Unknown schema field.".into())
        });
    };
    let candidates = rows.map(|r| r.page_id).collect::<Vec<_>>();
    if !candidates.is_empty() {
        return Err(invalid(format!(
            "Ambiguous name; qualify it with {} or {}.",
            row.page_id,
            candidates.join(", ")
        )));
    }
    if row_page(row).is_none() {
        return Err(invalid(
            "Nonzero SFF-8472 A2h selectors are not addressable by this API.".into(),
        ));
    }
    let (bank, instance) = match (&row.instances, lane) {
        (None, None) => (0, LaneSelection::Unspecified),
        (Some(dim), Some(lane)) if lane != 0 => {
            if row.banked && dim.index == "lane" {
                let bank = u8::try_from((lane - 1) / dim.count()).map_err(|_| {
                    error(
                        ErrorKind::Unsupported,
                        name,
                        "Lane exceeds the bank address space.",
                    )
                })?;
                (
                    bank,
                    LaneSelection::One(dim.first + (lane - 1) % dim.count()),
                )
            } else if lane <= dim.count() {
                (0, LaneSelection::One(dim.first + lane - 1))
            } else {
                return Err(invalid(format!(
                    "Lane/instance {lane} is outside 1..={}.",
                    dim.count()
                )));
            }
        }
        _ => return Err(invalid(
            "A one-based lane/instance is required for instanced fields and forbidden otherwise."
                .into(),
        )),
    };
    let mut entry = engine::resolve_entries(rev, row.name, row.page_id, bank, instance)
        .map_err(|e| invalid(e.to_string()))?[0];
    entry.lane = lane;
    Ok(entry)
}

const FIELD_CLEARING: &str = "Use field_clearing(name, lane) instead.";
fn selector_evidence_needed(presence: &FieldPresence) -> bool {
    match presence {
        FieldPresence::Equals(p)
        | FieldPresence::Compare {
            prerequisite: p, ..
        } => p.content_switch.is_some(),
        FieldPresence::All(parts) | FieldPresence::Any(parts) => {
            parts.iter().any(selector_evidence_needed)
        }
        _ => false,
    }
}

pub(in crate::xcvr) fn field_plan(
    standard: Standard,
    mut entry: FieldEntry<'static>,
    subject: &str,
    clearing: bool,
    view: &Snapshot,
    flat: Option<bool>,
    capture: Option<&[Page]>,
) -> Result<pure::ReadPlan, XcvrError> {
    if declared_effects(standard, entry.range()).contains(&ReadEffect::Unknown) {
        return Err(unknown_effect(subject));
    }
    if let Some(reason) = observation::field_effect_refusal(catalog(standard), &entry, clearing) {
        return Err(effect_error(subject, reason, FIELD_CLEARING));
    }
    if selector_evidence_needed(&entry.row.presence) {
        return Err(error(
            ErrorKind::InvalidRequest,
            subject,
            "This field requires settled selector acquisition evidence.",
        ));
    }
    let page = row_page(entry.row).expect("resolved field has an addressable page");
    match page_check(standard, entry.bank, page, flat, capture, view)? {
        PageCheck::Need(read) => return Ok(plan(standard, vec![read])),
        PageCheck::NotCaptured => return Err(missing(subject)),
        PageCheck::NotAdvertised => {
            return Err(error(
                ErrorKind::Unsupported,
                subject,
                format!("{} bank {} is not advertised.", page.label(), entry.bank),
            ))
        }
        PageCheck::Unresolved(reason) => return Err(reason.refusal(subject)),
        PageCheck::Present => entry.flat_memory = flat,
    }
    let reads = pure::advertisement_reads(standard, &[entry], view)
        .map_err(|e| error(e.kind(), subject, e.message()))?;
    for read in &reads {
        require_passive(standard, read.range, subject)?;
    }
    if !reads.is_empty() {
        return Ok(plan(standard, reads));
    }
    let revision = bytes(view, pure::revision_range(standard.family), subject)?[0];
    if revision != standard.reported_revision {
        return Err(error(
            ErrorKind::InvalidData,
            subject,
            "The supplied revision byte differs from the opened standard.",
        ));
    }
    let remaining = if clearing {
        observation::field_read_remaining_clearing(&entry, view, view.generation, view.epoch)
    } else {
        observation::field_read_remaining_decoded(
            standard.family,
            standard.decoded_revision,
            &[entry],
            view,
            view.generation,
            view.epoch,
        )
    }
    .map_err(pure::input)?;
    if let Some(refusal) = remaining.refusals.first() {
        use FieldAdmissionReason::*;
        return Err(match &refusal.reason {
            Effect(reason) => {
                effect_error(subject, *reason, "A decode dependency must remain passive.")
            }
            PreludeMissing { .. }
            | UnknownPresence {
                missing: Some(_), ..
            } => missing(subject),
            PrerequisiteUndecodable { .. }
            | UnsupportedRevision { .. }
            | ComplianceRefused { .. } => error(
                ErrorKind::InvalidData,
                subject,
                "The supplied field prerequisites are invalid.",
            ),
            other => error(
                ErrorKind::Unsupported,
                subject,
                format!(
                    "Field unavailable on {} bank {}: {other:?}.",
                    page.label(),
                    entry.bank
                ),
            ),
        });
    }
    if !remaining.acquisition_required.is_empty() {
        return Err(error(
            ErrorKind::InvalidRequest,
            subject,
            "This field requires settled selector acquisition evidence.",
        ));
    }
    for dependency in &remaining.reads {
        if dependency.range != entry.range() {
            require_passive(standard, dependency.range, subject)?;
            if pure::unavailable(view, dependency.range) {
                return Err(missing(subject));
            }
        }
    }
    let mut reads = pure::unanswered(remaining.reads, view);
    if reads.is_empty() && clearing {
        reads = pure::unanswered([planned(entry.range(), entry.row.name)], view);
    }
    Ok(plan(standard, reads))
}

pub(in crate::xcvr) fn decode_field(
    standard: Standard,
    entry: FieldEntry<'static>,
    subject: &str,
    clearing: bool,
    view: &Snapshot,
) -> Result<FieldReading, XcvrError> {
    let range = entry.range();
    let raw = bytes(view, range, subject)?;
    let (value, unit) = match entry.row.kind {
        FieldKind::Ascii => (
            FieldData::Text(String::from_utf8_lossy(pure::trim(&raw)).into_owned()),
            entry.row.unit,
        ),
        FieldKind::Bytes | FieldKind::Bitmap | FieldKind::Composite => {
            (FieldData::Bytes(raw.clone()), entry.row.unit)
        }
        _ => {
            let observation = observation::observe_field_decoded(
                &entry,
                view,
                view.generation,
                view.epoch,
                clearing,
            );
            match observation.value {
                Some(FieldValue::Scaled { value, unit }) if value.is_finite() => {
                    (FieldData::Scaled(value), Some(unit.name()))
                }
                Some(FieldValue::Raw(code)) => (FieldData::Raw(code), entry.row.unit),
                _ if matches!(
                    observation.state,
                    ObservationState::NotSupplied | ObservationState::Uncalibrated
                ) =>
                {
                    return Err(missing(subject))
                }
                _ => {
                    return Err(error(
                        ErrorKind::InvalidData,
                        subject,
                        format!("Field has no decodable value: {:?}.", observation.state),
                    ))
                }
            }
        }
    };
    Ok(FieldReading {
        standard,
        name: entry.row.name,
        lane: entry.lane,
        value,
        unit,
        location: FieldLocation {
            page_id: entry.row.page_id,
            page: row_page(entry.row).unwrap(),
            bank: range.bank,
            offset: range.offset,
            len: range.len,
            bit_offset: entry.bit_offset,
            bit_width: entry.width_bits(),
        },
        raw,
    })
}
