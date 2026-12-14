//! Shared admission for status and the explicitly clearing flag call.
use super::{
    pure::{self, ReadPlan, Reason, Request},
    Area, Concept, ErrorKind, Lane, LatchedFlags, Standard, Status, Value, XcvrError,
};
use crate::generated::unified::{Binding, Cardinality, ConceptKind};
use crate::observation::{coalesce_field_reads, underneath_effects, PlannedRead};
use openxcvr_core::{
    field_catalog::FieldEntry,
    observation::{field_raw_code, PresenceOutcome},
    types::management::{Range, ReadEffect, Snapshot},
};

pub(super) fn handles(request: Request) -> bool {
    matches!(area(request), Area::Status | Area::LatchedFlags)
}

fn area(request: Request) -> Area {
    match request {
        Request::Area(area) => area,
        Request::Concept(concept) => concept.area(),
    }
}

/// Effect consent is confined to the named operation, never the provenance of
/// supplied bytes or an open option. Advertisements must always be passive.
/// Live reads (`capture == false`) never read a range carrying an explicit
/// `ReadEffect::Unknown`; captures enforce the passive/clearing contract on
/// state-changing effects (`ClearOnRead`, `AcknowledgeStartupInterrupt`).
fn check_range(
    catalog: &crate::catalog::FamilyCatalog,
    rev: openxcvr_core::Rev,
    range: Range,
    subject: &str,
    capture: bool,
    clearing: bool,
) -> Result<(), XcvrError> {
    let effects = underneath_effects(catalog, rev, range);
    let effect = if !capture && effects.contains(&ReadEffect::Unknown) {
        ReadEffect::Unknown
    } else if effects.contains(&ReadEffect::AcknowledgeStartupInterrupt) {
        ReadEffect::AcknowledgeStartupInterrupt
    } else if effects.contains(&ReadEffect::ClearOnRead) && !clearing {
        ReadEffect::ClearOnRead
    } else {
        return Ok(());
    };
    Err(refusal(subject, effect, Some(range)))
}

fn check(
    entry: &FieldEntry<'_>,
    range: Range,
    concept: Concept,
    capture: bool,
    clearing: bool,
) -> Result<(), XcvrError> {
    check_range(
        entry.catalog.expect("generated binding"),
        entry.rev,
        range,
        concept.name(),
        capture,
        clearing,
    )
}

fn refusal(subject: &str, effect: ReadEffect, range: Option<Range>) -> XcvrError {
    let (kind, hint) = match effect {
        ReadEffect::ClearOnRead => (ErrorKind::StateChangingRead,
            "Use latched_flags() for status and alarm flags or field_clearing(name, lane) for a named field."),
        ReadEffect::AcknowledgeStartupInterrupt => (ErrorKind::StateChangingRead,
            "Use field_clearing(name, lane) or raw_page_clearing(bank, page) instead."),
        ReadEffect::WriteOnly => (ErrorKind::InvalidRequest, "A write-only field cannot qualify a read."),
        _ => (ErrorKind::StateChangingRead, "No clearing call can consent to an unknown effect."),
    };
    let location = range.map_or_else(
        || " in the advertisement".into(),
        |range| format!(" at page {:#04x}, byte {}", range.page, range.offset),
    );
    XcvrError::new(
        kind,
        Some(subject.into()),
        format!(
            "Read refused ({}){location}. {hint}",
            super::underneath::effect_name(effect)
        ),
    )
}

#[derive(Default)]
struct Selection {
    entries: Vec<(&'static Binding, FieldEntry<'static>)>,
    prelude: Vec<PlannedRead>,
}

#[allow(clippy::too_many_arguments)]
fn evaluate_bindings(
    bindings: &[(&'static Binding, Vec<FieldEntry<'static>>)],
    view: &Snapshot,
    flat: Option<bool>,
    capture: bool,
    clearing: bool,
    result: &mut Selection,
    unresolved: &mut Option<XcvrError>,
) -> Result<(), XcvrError> {
    for (binding, entries) in bindings {
        let mut bank = 0;
        loop {
            let mut next_bank = false;
            for mut entry in entries.iter().copied() {
                entry.flat_memory = flat;
                entry.bank = bank;
                match pure::advertised(&entry, binding, view) {
                    PresenceOutcome::Advertised => {
                        check(&entry, entry.range(), binding.concept, capture, clearing)?;
                        next_bank = entry.row.banked;
                        if next_bank {
                            let dim = entry.row.instances.as_ref().expect("banked lane row");
                            entry.lane =
                                entry.lane.map(|lane| u16::from(bank) * dim.count() + lane);
                        }
                        result.entries.push((binding, entry));
                    }
                    PresenceOutcome::Need(range)
                    | PresenceOutcome::Unknown {
                        missing: Some(range),
                        ..
                    } => {
                        check(&entry, range, binding.concept, capture, false)?;
                        let reads =
                            pure::unanswered([pure::read(range, "status advertisement")], view);
                        if reads.is_empty() {
                            unresolved.get_or_insert_with(|| pure::missing(binding.concept.name()));
                        }
                        result.prelude.extend(reads);
                        // The same page and field advertisement serves the bank.
                        break;
                    }
                    PresenceOutcome::NotAdvertised => break,
                    PresenceOutcome::Effect(effect) => {
                        return Err(refusal(binding.concept.name(), effect, None));
                    }
                    outcome => {
                        let error = pure::presence_support(outcome).unwrap_err();
                        if !matches!(
                            error.kind(),
                            ErrorKind::NotSupplied | ErrorKind::Unsupported
                        ) {
                            return Err(error);
                        }
                        unresolved.get_or_insert(error);
                        break;
                    }
                }
            }
            if !next_bank || bank == u8::MAX {
                break;
            }
            bank += 1;
        }
    }
    Ok(())
}

fn select(
    standard: Standard,
    request: Request,
    view: &Snapshot,
    flat: Option<bool>,
    capture: bool,
    clearing: bool,
) -> Result<Selection, XcvrError> {
    view.validate().map_err(pure::input)?;
    let mut result = Selection::default();
    let bindings = pure::bound(standard)?;
    let relevant: Vec<_> = bindings
        .iter()
        .filter(|b| match request {
            Request::Area(area) => b.concept.area() == area,
            Request::Concept(concept) => b.concept == concept,
        })
        .collect();
    if relevant.is_empty() {
        return Err(match request {
            Request::Area(area) => unsupported(area),
            Request::Concept(c) => pure::unavailable_value(c, pure::unbound_reason(standard, c)),
        });
    }
    if !clearing && area(request) == Area::LatchedFlags {
        let subject = match request {
            Request::Area(area) => area.name(),
            Request::Concept(concept) => concept.name(),
        };
        return Err(refusal(subject, ReadEffect::ClearOnRead, None));
    }
    // For aggregate passive `status()`, exclude bindings whose own catalog row
    // is clear-on-read up front so passive fields are returned while latched
    // flags stay absent (never catching `StateChangingRead` to drop an unsafe
    // neighbor on a passive field). If no passive status field exists on the
    // module, inspect the excluded latched bindings so an all-latched module
    // still refuses with `state_changing_read` naming `latched_flags()`.
    let split_latched = request == Request::Area(Area::Status) && !clearing;
    let mut primary = Vec::new();
    let mut latched_only = Vec::new();
    for binding in relevant {
        let entries = pure::entries(standard, binding)?;
        let is_clear_on_read_source = entries
            .iter()
            .any(|entry| entry.row.read_effects.contains(&ReadEffect::ClearOnRead));
        if split_latched && is_clear_on_read_source {
            latched_only.push((binding, entries));
        } else {
            primary.push((binding, entries));
        }
    }
    let mut unresolved = None;
    evaluate_bindings(
        &primary,
        view,
        flat,
        capture,
        clearing,
        &mut result,
        &mut unresolved,
    )?;
    if result.entries.is_empty() && result.prelude.is_empty() && !latched_only.is_empty() {
        evaluate_bindings(
            &latched_only,
            view,
            flat,
            capture,
            false,
            &mut result,
            &mut unresolved,
        )?;
    }
    if result.entries.is_empty() && result.prelude.is_empty() {
        return Err(unresolved.unwrap_or_else(|| match request {
            Request::Area(area) => unsupported(area),
            Request::Concept(c) => pure::unavailable_value(c, Reason::NotAdvertised),
        }));
    }
    Ok(result)
}

fn unsupported(area: Area) -> XcvrError {
    XcvrError::new(
        ErrorKind::Unsupported,
        Some(area.name().into()),
        format!("The module does not support {}.", area.name()),
    )
}

pub(super) fn plan(
    standard: Standard,
    request: Request,
    view: &Snapshot,
    flat: Option<bool>,
    capture: bool,
    clearing: bool,
) -> Result<ReadPlan, XcvrError> {
    let selected = select(standard, request, view, flat, capture, clearing)?;
    let clearing_reads = clearing && selected.prelude.is_empty();
    let reads = if selected.prelude.is_empty() {
        selected
            .entries
            .iter()
            .map(|(binding, entry)| pure::read(entry.range(), binding.concept.name()))
            .collect()
    } else {
        selected.prelude
    };
    // Every constituent was checked above. Coalescing joins only overlapping
    // and adjacent bytes, so a shared flag byte is acquired exactly once;
    // re-check each final coalesced range before returning it to any caller.
    let reads = pure::unanswered(coalesce_field_reads(reads).map_err(pure::input)?, view);
    if !reads.is_empty() {
        let catalog = crate::catalog::family_catalog(standard.family)
            .expect("generated binding requires family catalog");
        let subject = match request {
            Request::Area(area) => area.name(),
            Request::Concept(concept) => concept.name(),
        };
        for read in &reads {
            check_range(
                catalog,
                standard.decoded_revision,
                read.range,
                subject,
                capture,
                clearing_reads,
            )?;
        }
    }
    Ok(ReadPlan {
        standard: Some(standard),
        reads,
    })
}

fn values(
    standard: Standard,
    request: Request,
    view: &Snapshot,
    flat: Option<bool>,
    clearing: bool,
) -> Result<Vec<(Concept, Value)>, XcvrError> {
    let selected = select(standard, request, view, flat, true, clearing)?;
    let mut values = Vec::new();
    for (binding, entry) in selected.entries {
        let concept = binding.concept;
        let value = if concept.kind() == ConceptKind::Flag {
            let bytes = match pure::bytes(view, entry.range()) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == ErrorKind::NotSupplied => continue,
                Err(error) => return Err(error),
            };
            let raw = field_raw_code(&bytes, &entry)
                .ok_or_else(|| pure::invalid(concept, "expected a Boolean field"))?;
            Value::Flag(raw != 0)
        } else {
            match pure::decode(standard, binding, &entry, view) {
                Ok(Some(value)) => value,
                Ok(None) => continue,
                Err(error) if error.kind() == ErrorKind::NotSupplied => continue,
                Err(error) => return Err(error),
            }
        };
        if concept.cardinality() == Cardinality::Lane {
            let lane = binding
                .project_lane
                .or(entry.lane)
                .ok_or_else(|| pure::invalid(concept, "expected a lane number"))?;
            let value = Lane { lane, value };
            if let Some((_, Value::Lanes(lanes))) = values.iter_mut().find(|(c, _)| *c == concept) {
                lanes.push(value);
            } else {
                values.push((concept, Value::Lanes(vec![value])));
            }
        } else {
            values.push((concept, value));
        }
    }
    if values.is_empty() {
        return Err(pure::missing(match request {
            Request::Area(area) => area.name(),
            Request::Concept(c) => c.name(),
        }));
    }
    Ok(values)
}

pub(super) fn get(
    standard: Standard,
    concept: Concept,
    view: &Snapshot,
    flat: Option<bool>,
) -> Result<Value, XcvrError> {
    let mut values = values(standard, Request::Concept(concept), view, flat, false)?;
    Ok(values.pop().expect("one supplied concept").1)
}

pub(super) fn status(
    standard: Standard,
    view: &Snapshot,
    flat: Option<bool>,
) -> Result<Status, XcvrError> {
    pure::verify_standard_if_present(standard, view)?;
    Status::from_values(
        standard,
        values(standard, Request::Area(Area::Status), view, flat, false)?,
    )
    .map_err(|e| pure::invalid(e.concept, e.detail))
}

pub(super) fn latched_flags(
    standard: Standard,
    view: &Snapshot,
    flat: Option<bool>,
) -> Result<LatchedFlags, XcvrError> {
    pure::verify_standard_if_present(standard, view)?;
    LatchedFlags::from_values(
        standard,
        values(
            standard,
            Request::Area(Area::LatchedFlags),
            view,
            flat,
            true,
        )?,
    )
    .map_err(|e| pure::invalid(e.concept, e.detail))
}
