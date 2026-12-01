//! Schema-named fields and explicit memory windows over caller-owned sources.

mod family_pages;
mod field;
mod raw_page;

pub(super) use family_pages::{decode_family_pages, family_pages_plan};
pub use family_pages::{
    FamilyAccess, FamilyModule, HandleTransport, LeftOut, PageSet, UnresolvedPage, UnresolvedReason,
};
pub(super) use field::{decode_field, field_plan, resolve_field};
pub use field::{FieldData, FieldLocation, FieldReading};
pub(super) use raw_page::{decode_raw_page, raw_page_plan, validate_window};
pub use raw_page::{RawPage, WriteOnlyBits};

use super::{pure, ErrorKind, Page, Standard, XcvrError};
use crate::{
    catalog::{self, CatalogRow, FamilyCatalog},
    observation::{self, engine, PlannedRead},
};
use openxcvr_core::types::management::{supplied_bytes, InputError, Range, ReadEffect, Snapshot};

fn error(kind: ErrorKind, subject: &str, message: impl Into<String>) -> XcvrError {
    XcvrError::new(kind, Some(subject.into()), message)
}

fn missing(subject: &str) -> XcvrError {
    error(
        ErrorKind::NotSupplied,
        subject,
        format!("Bytes for {subject} were not supplied."),
    )
}

fn catalog(standard: Standard) -> &'static FamilyCatalog {
    catalog::family_catalog(standard.family).expect("opened standard has a catalog")
}

fn row_page(row: &CatalogRow) -> Option<Page> {
    schema_page(row.address, row.page, row.page_label)
}

fn schema_page(address: u8, selector: u8, label: &str) -> Option<Page> {
    match (address, selector, label) {
        (0x50, 0, "A0h") => Some(Page::A0),
        (0x51, 0, "A2h") => Some(Page::A2),
        (0x51, _, _) => None,
        (_, _, "lower") => Some(Page::Lower),
        (_, selector, _) => Some(Page::Upper(selector)),
    }
}

fn effect_error(
    subject: &str,
    reason: observation::FieldPlanRefusalReason,
    hint: &str,
) -> XcvrError {
    let e = pure::effect_error(
        reason,
        if reason == observation::FieldPlanRefusalReason::WriteOnly {
            "Write-only bits do not have a readable value."
        } else {
            hint
        },
    );
    error(e.kind(), subject, e.message())
}

fn unknown_effect(subject: &str) -> XcvrError {
    error(
        ErrorKind::StateChangingRead,
        subject,
        "The catalog declares an unknown read effect; no clearing call can consent to it.",
    )
}

fn declared_effects(standard: Standard, range: Range) -> Vec<ReadEffect> {
    engine::underneath_effects(catalog(standard), standard.decoded_revision, range)
}

fn require_passive(standard: Standard, range: Range, subject: &str) -> Result<(), XcvrError> {
    if declared_effects(standard, range).contains(&ReadEffect::Unknown) {
        return Err(unknown_effect(subject));
    }
    pure::check_passive_with_hint(standard, &[range], "A prerequisite must remain passive.")
        .map_err(|e| error(e.kind(), subject, e.message()))
}

fn bytes(view: &Snapshot, range: Range, subject: &str) -> Result<Vec<u8>, XcvrError> {
    supplied_bytes(view, range, view.generation, view.epoch).map_err(|e| match e {
        InputError::InsufficientInput { .. } => missing(subject),
        _ => pure::input(e),
    })
}

fn planned(range: Range, purpose: &'static str) -> PlannedRead {
    PlannedRead {
        range,
        purpose,
        optional: false,
    }
}

fn plan(standard: Standard, reads: Vec<PlannedRead>) -> pure::ReadPlan {
    pure::ReadPlan {
        standard: Some(standard),
        reads,
    }
}

pub(super) fn with_effect_uncertainty(
    standard: Standard,
    error: XcvrError,
    attempted: impl IntoIterator<Item = Range>,
) -> XcvrError {
    let mut effects = Vec::new();
    for range in attempted {
        for effect in
            engine::state_changing_effects(catalog(standard), standard.decoded_revision, range)
        {
            let name = effect_name(effect);
            if !effects.contains(&name) {
                effects.push(name);
            }
        }
    }
    if effects.is_empty() {
        return error;
    }
    error.append_message(&format!(
        " The read may have caused: {}.",
        effects.join(", ")
    ))
}

/// Stable token used in unified result encodings.
pub fn effect_name(effect: ReadEffect) -> &'static str {
    match effect {
        ReadEffect::None => "none",
        ReadEffect::Unknown => "unknown",
        ReadEffect::Uncovered => "uncovered",
        ReadEffect::ClearOnRead => "clear_on_read",
        ReadEffect::AcknowledgeStartupInterrupt => "acknowledge_on_read",
        ReadEffect::WriteOnly => "write_only",
    }
}
