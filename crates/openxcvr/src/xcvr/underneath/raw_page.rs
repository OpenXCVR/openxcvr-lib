use super::{
    bytes, catalog, declared_effects, effect_error, error, family_pages::SET_CLEARING, missing,
    plan, planned, require_passive, resolve_field, row_page, schema_page, unknown_effect, LeftOut,
    UnresolvedReason,
};
use crate::{
    catalog::{CatalogRow, FamilyCatalog, FieldEntry},
    observation::{self, engine, PlannedRead},
    xcvr::{pure, ErrorKind, Page, Standard, XcvrError},
};
use openxcvr_core::{
    field_catalog::{CatalogPage, FieldPresence},
    observation::{evaluate_page_presence, evaluate_presence, PresenceOutcome},
    types::management::{ByteView, InputError, Range, RangeObservation, ReadEffect, Snapshot},
    Family,
};
use std::fmt;

/// Bits whose returned wire value is not a readable field value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteOnlyBits {
    /// Absolute byte offset.
    pub offset: u8,
    /// Write-only bits (LSB numbering).
    pub mask: u8,
}

/// A complete memory window from a caller-owned source; never padded.
#[derive(Clone, PartialEq, Eq)]
pub struct RawPage {
    /// Revision provenance.
    pub standard: Standard,
    /// Read bank.
    pub bank: u8,
    /// Read window.
    pub page: Page,
    /// Offset of the first byte.
    pub offset: u8,
    /// Uninterpreted wire bytes. Do not log; inspect `write_only` before decoding.
    pub bytes: Vec<u8>,
    /// Byte masks of write-only bits, in offset order.
    pub write_only: Vec<WriteOnlyBits>,
    /// Schema effects that the explicitly clearing read may have caused.
    pub effects: Vec<ReadEffect>,
}

impl fmt::Debug for RawPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawPage")
            .field("standard", &self.standard)
            .field("page", &self.page)
            .field("bank", &self.bank)
            .field("len", &self.bytes.len())
            .field("effects", &self.effects)
            .finish_non_exhaustive()
    }
}
fn page_meta(standard: Standard, page: Page) -> Option<&'static CatalogPage> {
    catalog(standard).pages.iter().find(|meta| {
        engine::page_applies(meta, standard.decoded_revision)
            && schema_page(meta.address, meta.page, meta.label) == Some(page)
    })
}

fn entry_for_row(
    catalog: &'static FamilyCatalog,
    standard: Standard,
    row: &'static CatalogRow,
    bank: u8,
) -> FieldEntry<'static> {
    FieldEntry {
        row,
        rev: standard.decoded_revision,
        bank,
        lane: None,
        offset: row.offset,
        bit_offset: row.bit_offset,
        revision_probe: catalog.revision_probe.as_ref(),
        catalog: Some(catalog),
        flat_memory: None,
    }
}
const PAGE_CLEARING: &str = "Use raw_page_clearing(bank, page) instead.";
enum LayoutCheck {
    Ready,
    Flat,
    Need(PlannedRead),
}

fn layout(
    standard: Standard,
    page: Page,
    flat: Option<bool>,
    capture: Option<&[Page]>,
    view: &Snapshot,
) -> Result<LayoutCheck, XcvrError> {
    use LayoutCheck::*;
    if !matches!(page, Page::Upper(p) if p != 0) {
        return Ok(Ready);
    }
    if let Some(flat) = flat {
        return Ok(if flat { Flat } else { Ready });
    }
    if standard.family != Family::Cmis || capture.is_some() {
        // The capture supplies its own extent, without a live selector. Do
        // not read SFF-8636 byte 2 to establish a passive layout.
        return Ok(Ready);
    }
    let entry = resolve_field(standard, "memory_model", None)?;
    let range = entry.range();
    require_passive(standard, range, &page.label())?;
    if let Some(read) = pure::unanswered([planned(range, entry.name())], view).pop() {
        return Ok(Need(read));
    }
    let raw = bytes(view, range, &page.label())?;
    Ok(if raw[0] & (1 << entry.bit_offset) != 0 {
        Flat
    } else {
        Ready
    })
}

/// A physical window; even SFP's full-address results use one transfer per
/// 128-byte window. Planning and decoding both use these exact coordinates.
pub(super) struct Window {
    pub(super) bank: u8,
    pub(super) page: Page,
    pub(super) ranges: Vec<Range>,
    pub(super) effects: Vec<ReadEffect>,
}

impl Window {
    pub(super) fn new(standard: Standard, bank: u8, page: Page) -> Result<Self, XcvrError> {
        let (address, selector, offsets): (_, _, &[_]) = match (standard.family, page) {
            (Family::Cmis | Family::Sff8636, Page::Lower) => (0x50, 0, &[0]),
            (Family::Cmis | Family::Sff8636, Page::Upper(p)) => (0x50, p, &[128]),
            (Family::Sff8472, Page::A0) => (0x50, 0, &[0, 128]),
            (Family::Sff8472, Page::A2) => (0x51, 0, &[0, 128]),
            _ => {
                return Err(error(
                    ErrorKind::InvalidRequest,
                    &page.label(),
                    "Memory window is not addressable for this family.",
                ))
            }
        };
        if bank != 0
            && (standard.family != Family::Cmis
                || !page_meta(standard, page).is_some_and(|p| p.banked))
        {
            return Err(error(
                ErrorKind::InvalidRequest,
                &page.label(),
                "A nonzero bank requires a banked CMIS page.",
            ));
        }
        let ranges: Vec<_> = offsets
            .iter()
            .map(|&offset| Range {
                address,
                page: selector,
                bank,
                offset,
                len: 128,
            })
            .collect();
        let mut effects = Vec::new();
        for &range in &ranges {
            for effect in declared_effects(standard, range) {
                if !effects.contains(&effect) {
                    effects.push(effect);
                }
            }
        }
        Ok(Self {
            bank,
            page,
            ranges,
            effects,
        })
    }

    pub(super) fn can_read(&self, clearing: bool) -> bool {
        self.effects
            .iter()
            .all(|&e| observation::clearing_consents(clearing, e))
    }

    pub(super) fn withhold(self) -> LeftOut {
        LeftOut {
            page: self.page,
            bank: self.bank,
            use_instead: self.can_read(true).then_some(SET_CLEARING),
            effects: self.effects,
        }
    }

    pub(super) fn reads(&self) -> impl Iterator<Item = PlannedRead> + '_ {
        self.ranges
            .iter()
            .copied()
            .map(|r| planned(r, "page window"))
    }

    pub(super) fn decode(self, standard: Standard, view: &Snapshot) -> Result<RawPage, XcvrError> {
        let label = self.page.label();
        let mut payload = Vec::with_capacity(self.ranges.len() * 128);
        let mut write_only = Vec::new();
        for &range in &self.ranges {
            payload.extend(bytes(view, range, &label)?);
            for offset in u32::from(range.offset)..range.end() {
                let offset = offset as u8;
                let mask = engine::write_only_mask(
                    catalog(standard),
                    standard.decoded_revision,
                    Range {
                        offset,
                        len: 1,
                        ..range
                    },
                );
                if mask != 0 {
                    write_only.push(WriteOnlyBits { offset, mask });
                }
            }
        }
        Ok(RawPage {
            standard,
            bank: self.bank,
            page: self.page,
            offset: self.ranges[0].offset,
            bytes: payload,
            write_only,
            effects: self.effects,
        })
    }
}

pub(super) enum PageCheck {
    Present,
    NotAdvertised,
    NotCaptured,
    Need(PlannedRead),
    Unresolved(UnresolvedReason),
}

// Admission may use the layout established at open or by layout() above, not
// infer it anew from payload bytes (notably SFF-8636's acknowledgment byte).
struct AdmissionView<'a> {
    snapshot: &'a Snapshot,
    flat: Option<bool>,
}

impl ByteView for AdmissionView<'_> {
    fn flat_memory(&self, _: Family) -> Option<bool> {
        self.flat
    }

    fn get(&self, range: Range) -> Option<&RangeObservation> {
        self.snapshot.get(range)
    }

    fn validate_view(&self) -> Result<(), InputError> {
        self.snapshot.validate_view()
    }
}

fn declared_reason(presence: &FieldPresence) -> Option<UnresolvedReason> {
    match presence {
        FieldPresence::Unsupported { .. } => {
            Some(UnresolvedReason::AdvertisementUndefinedAtRevision)
        }
        FieldPresence::PassiveUnknown { .. } => Some(UnresolvedReason::NoPassiveAdvertisement),
        _ => None,
    }
}

// Core's terminal Unsupported can also mean a missing bank limit, corrupt
// metadata or a recursion failure. Identify only the surviving *declared*
// operands; use core's own evaluator for each scalar (including its recursive
// prerequisites). This pass cannot request reads.
enum DeclaredCondition {
    True,
    False,
    Unresolved(UnresolvedReason),
}

fn declared_condition(
    presence: &FieldPresence,
    evaluate_scalar: &impl Fn(&FieldPresence) -> PresenceOutcome,
    depth: u8,
) -> Option<DeclaredCondition> {
    use DeclaredCondition::*;
    use FieldPresence::*;
    if depth > 32 {
        return None;
    }
    if let Some(reason) = declared_reason(presence) {
        return Some(Unresolved(reason));
    }
    match presence {
        Unconditional => Some(True),
        All(parts) | Any(parts) => {
            let any = matches!(presence, Any(_));
            let mut unresolved = None;
            let mut failed = false;
            for part in *parts {
                match declared_condition(part, evaluate_scalar, depth + 1) {
                    Some(True) if any => return Some(True),
                    Some(False) if !any => return Some(False),
                    Some(Unresolved(reason)) => {
                        // An undefined operand takes precedence over a passive-unknown residue.
                        unresolved = unresolved.max(Some(reason));
                    }
                    None => failed = true,
                    _ => {}
                }
            }
            if failed {
                None
            } else {
                Some(unresolved.map_or(if any { False } else { True }, Unresolved))
            }
        }
        Equals(_) | Compare { .. } => match evaluate_scalar(presence) {
            PresenceOutcome::Advertised => Some(True),
            PresenceOutcome::NotAdvertised => Some(False),
            _ => None,
        },
        Unsupported { .. } | PassiveUnknown { .. } => unreachable!(),
    }
}

fn unresolved_residue(
    standard: Standard,
    bank: u8,
    presence: &FieldPresence,
    view: &AdmissionView<'_>,
) -> Option<UnresolvedReason> {
    if !matches!(presence, FieldPresence::Any(_) | FieldPresence::All(_)) {
        return None;
    }
    let catalog = catalog(standard);
    // Evaluate scalar leaves as field conditions on an unconditional base
    // window, not on the dependent page (which would re-enter its junction).
    let anchor = engine::applicable_rows(catalog.rows, standard.decoded_revision).find(|row| {
        matches!(row_page(row), Some(Page::Lower | Page::A0))
            && page_meta(standard, row_page(row).unwrap())
                .is_some_and(|p| p.id == row.page_id && p.presence == FieldPresence::Unconditional)
    });
    let evaluate_scalar = |operand: &FieldPresence| {
        let Some(anchor) = anchor else {
            return PresenceOutcome::Invalid;
        };
        let row = CatalogRow {
            presence: operand.clone(),
            ..anchor.clone()
        };
        evaluate_presence(
            &FieldEntry {
                row: &row,
                ..entry_for_row(catalog, standard, anchor, bank)
            },
            view,
            view.snapshot.generation,
            view.snapshot.epoch,
        )
    };
    match declared_condition(presence, &evaluate_scalar, 0) {
        Some(DeclaredCondition::Unresolved(reason)) => Some(reason),
        _ => None,
    }
}

pub(super) fn page_check(
    standard: Standard,
    bank: u8,
    page: Page,
    flat: Option<bool>,
    capture: Option<&[Page]>,
    view: &Snapshot,
) -> Result<PageCheck, XcvrError> {
    use PageCheck::*;
    let label = page.label();
    if capture.is_some_and(|extent| bank != 0 || !extent.contains(&page)) {
        return Ok(NotCaptured);
    }
    match layout(standard, page, flat, capture, view)? {
        LayoutCheck::Need(r) => return Ok(Need(r)),
        LayoutCheck::Flat => return Ok(NotAdvertised),
        LayoutCheck::Ready => {}
    }
    let Some(meta) = page_meta(standard, page) else {
        return if capture.is_some() {
            Ok(Present)
        } else {
            Err(error(
                ErrorKind::Unsupported,
                &label,
                "There is no page admission metadata at this revision.",
            ))
        };
    };
    if let Some(reason) = declared_reason(&meta.presence) {
        return Ok(Unresolved(reason));
    }
    let catalog = catalog(standard);
    // Core's page-only entry point takes a row for its coordinates, not
    // its field data. A page's current declaration can have a usable
    // advertisement even without any fields at this revision (e.g. CMIS
    // 3.0 page 14h). Never decode a field through this coordinate carrier.
    let row = catalog
        .rows
        .iter()
        .find(|row| {
            row.page_id == meta.id
                && row.address == meta.address
                && row.page == meta.page
                && row.banked == meta.banked
        })
        .ok_or_else(|| {
            error(
                ErrorKind::Unsupported,
                &label,
                "The catalog has no row carrying this page's coordinates.",
            )
        })?;
    let mut entry = entry_for_row(catalog, standard, row, bank);
    entry.flat_memory = flat;
    let admission = AdmissionView {
        snapshot: view,
        flat,
    };
    match evaluate_page_presence(&entry, &admission, view.generation, view.epoch) {
        // SFF-8636 Table 6-3: byte 195 adds page declarations, not layout
        // evidence. A passive declaration can disprove presence, but it
        // cannot admit a non-capture nonzero page without established paging.
        PresenceOutcome::Advertised
            if standard.family == Family::Sff8636
                && matches!(page, Page::Upper(p) if p != 0)
                && flat.is_none()
                && capture.is_none() =>
        {
            Ok(Unresolved(UnresolvedReason::LayoutUnestablished))
        }
        PresenceOutcome::Advertised => Ok(Present),
        PresenceOutcome::NotAdvertised => Ok(NotAdvertised),
        PresenceOutcome::Need(range)
        | PresenceOutcome::Unknown {
            missing: Some(range),
            ..
        } => {
            require_passive(standard, range, &label)?;
            pure::unanswered([planned(range, "page presence")], view)
                .pop()
                .map(Need)
                .ok_or_else(|| missing(&label))
        }
        outcome @ (PresenceOutcome::Unknown { missing: None, .. }
        | PresenceOutcome::Unsupported(_)) => {
            if let Some(reason) = unresolved_residue(standard, bank, &meta.presence, &admission) {
                return Ok(Unresolved(reason));
            }
            let detail = match outcome {
                PresenceOutcome::Unknown { reasons, .. } => reasons.join("; "),
                PresenceOutcome::Unsupported(reason) => reason.into(),
                _ => unreachable!(),
            };
            Err(error(
                ErrorKind::Unsupported,
                &label,
                format!("Page presence is unknown: {detail}."),
            ))
        }
        PresenceOutcome::Invalid => Err(error(
            ErrorKind::InvalidData,
            &label,
            "Invalid page presence evidence.",
        )),
        PresenceOutcome::Effect(ReadEffect::Unknown) => Err(unknown_effect(&label)),
        PresenceOutcome::Effect(effect) => Err(effect_error(
            &label,
            observation::effect_reason(effect),
            "Page admission must remain passive.",
        )),
    }
}

pub(in crate::xcvr) fn validate_window(
    standard: Standard,
    bank: u8,
    page: Page,
) -> Result<(), XcvrError> {
    Window::new(standard, bank, page).map(|_| ())
}

pub(in crate::xcvr) fn raw_page_plan(
    standard: Standard,
    bank: u8,
    page: Page,
    clearing: bool,
    view: &Snapshot,
    flat: Option<bool>,
    capture: Option<&[Page]>,
) -> Result<pure::ReadPlan, XcvrError> {
    let window = Window::new(standard, bank, page)?;
    if !window.can_read(clearing) {
        let label = page.label();
        if !window.can_read(true) {
            return Err(unknown_effect(&label));
        }
        return Err(effect_error(
            &label,
            observation::effect_reason(window.effects[0]),
            PAGE_CLEARING,
        ));
    }
    let reads = match page_check(standard, bank, page, flat, capture, view)? {
        PageCheck::Need(read) => vec![read],
        PageCheck::NotCaptured => return Err(missing(&page.label())),
        PageCheck::NotAdvertised => {
            return Err(error(
                ErrorKind::Unsupported,
                &page.label(),
                "The window or bank is not advertised.",
            ))
        }
        PageCheck::Unresolved(reason) => return Err(reason.refusal(&page.label())),
        PageCheck::Present => pure::unanswered(window.reads(), view),
    };
    Ok(plan(standard, reads))
}

pub(in crate::xcvr) fn decode_raw_page(
    standard: Standard,
    bank: u8,
    page: Page,
    view: &Snapshot,
) -> Result<RawPage, XcvrError> {
    Window::new(standard, bank, page)?.decode(standard, view)
}
#[cfg(test)]
mod tests {
    use super::super::{decode_field, family_pages::catalog_pages, field_plan, FieldData};
    use super::*;
    use crate::catalog::{self, FieldQuery, LaneSelection};
    use openxcvr_core::{
        field_catalog::{resolve, row_in_window},
        types::management::*,
    };

    fn synthetic_observation(range: Range, value: Vec<u8>) -> RangeObservation {
        RangeObservation {
            range,
            outcome: RangeOutcome::Bytes(value),
            stamp: ObservationStamp {
                generation: ModuleGeneration(0),
                epoch: CacheEpoch(0),
                started_at: MonoTime(0),
                completed_at: MonoTime(0),
                source: ObservationSource::Supplied,
                freshness: Freshness::Fresh,
                consumed_effects: Vec::new(),
            },
            requester: ReadRequester::PassiveInspection,
        }
    }

    fn empty() -> Snapshot {
        Snapshot {
            validity_interval: (MonoTime(0), MonoTime(0)),
            generation: ModuleGeneration(0),
            epoch: CacheEpoch(0),
            ranges: Vec::new(),
        }
    }

    fn revision_byte(rev: openxcvr_core::Rev) -> u8 {
        (0..=255).find(|&byte| match rev.family {
            Family::Cmis => openxcvr_core::Rev::from_major_byte_cmis(byte),
            Family::Sff8636 => openxcvr_core::Rev::from_compliance_byte_sff8636(byte),
            Family::Sff8472 => openxcvr_core::Rev::from_compliance_byte_sff8472(byte),
            _ => None,
        } == Some(rev)).unwrap()
    }

    fn standard_for(rev: openxcvr_core::Rev) -> Standard {
        Standard {
            family: rev.family,
            decoded_revision: rev,
            reported_revision: revision_byte(rev),
            assumed: false,
        }
    }

    #[test]
    fn sff8636_established_layout_controls_page_admission() {
        let standard = standard_for(openxcvr_core::Rev::SFF8636_2_12);
        let ad = Range {
            address: 0x50,
            bank: 0,
            page: 0,
            offset: 195,
            len: 1,
        };
        let page = Page::Upper(0x21);
        for clearing in [false, true] {
            let mut view = empty();
            let plan = |view: &Snapshot, flat| {
                raw_page_plan(standard, 0, page, clearing, view, flat, None)
            };
            // A known-flat module doesn't need even the advertisement read.
            assert!(plan(&view, Some(true))
                .unwrap_err()
                .message()
                .contains("not advertised"));
            assert_eq!(
                plan(&view, Some(false)).unwrap().reads,
                [planned(ad, "page presence")]
            );

            view.ranges.push(synthetic_observation(ad, vec![0]));
            assert!(plan(&view, Some(false))
                .unwrap_err()
                .message()
                .contains("not advertised"));
            view.ranges[0].outcome = RangeOutcome::Bytes(vec![1]);
            assert!(plan(&view, Some(true))
                .unwrap_err()
                .message()
                .contains("not advertised"));
            let reads = plan(&view, Some(false)).unwrap().reads;
            assert_eq!(
                reads.iter().map(|r| r.range).collect::<Vec<_>>(),
                [Range {
                    page: 0x21,
                    offset: 128,
                    len: 128,
                    ..ad
                }]
            );

            // Malformed advertisement evidence is invalid, not missing layout.
            view.ranges[0].outcome = RangeOutcome::Bytes(vec![]);
            assert_eq!(
                plan(&view, None).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
        }
        // Table 6-3 declares 03h as the minimum for paging, without byte 195.
        assert!(matches!(
            page_check(standard, 0, Page::Upper(3), Some(false), None, &empty()).unwrap(),
            PageCheck::Present
        ));
    }

    #[test]
    fn catalog_sweep_checks_page_admission_and_clearing_advice() {
        let mut windows = 0;
        let mut outcomes = [0; 5];
        let mut effect_kinds = [0; 3];
        for family in [Family::Cmis, Family::Sff8636, Family::Sff8472] {
            let catalog = catalog::family_catalog(family).unwrap();
            for &rev in catalog.supported_revs {
                let standard = standard_for(rev);
                // Supply the layout independently for CMIS: some of its live
                // revisions cannot establish it passively. SFF-8636 gets no
                // layout evidence, just as for a caller transport.
                let flat = (family == Family::Cmis).then_some(false);
                for (bank, page) in catalog_pages(standard) {
                    windows += 1;
                    let check =
                        |view: &Snapshot| page_check(standard, bank, page, flat, None, view);
                    for fill in [0, 0xff] {
                        let mut view = empty();
                        // Make each passive prerequisite explicit, with both
                        // negative and positive advertisement bytes. Fail on
                        // any unrecognized Unsupported, Effect or Invalid.
                        let mut completed = false;
                        for _ in 0..16 {
                            let result = check(&view).unwrap_or_else(|e| {
                                panic!("{} bank {bank} {page:?}: {e}", rev.as_str())
                            });
                            let index = match result {
                                PageCheck::Present => {
                                    assert!(
                                        family != Family::Sff8636
                                            || !matches!(page, Page::Upper(p) if p != 0),
                                        "{} {page:?} admitted without layout",
                                        rev.as_str()
                                    );
                                    0
                                }
                                PageCheck::NotAdvertised => 1,
                                PageCheck::Unresolved(UnresolvedReason::LayoutUnestablished) => 2,
                                PageCheck::Unresolved(UnresolvedReason::NoPassiveAdvertisement) => {
                                    3
                                }
                                PageCheck::Unresolved(
                                    UnresolvedReason::AdvertisementUndefinedAtRevision,
                                ) => 4,
                                PageCheck::NotCaptured => panic!("no capture in the sweep"),
                                PageCheck::Need(read) => {
                                    let r = read.range;
                                    require_passive(standard, r, "sweep").unwrap();
                                    assert!(family != Family::Sff8636 || r.offset > 2);
                                    view.ranges
                                        .push(synthetic_observation(r, vec![fill; r.len.into()]));
                                    continue;
                                }
                            };
                            outcomes[index] += 1;
                            completed = true;
                            break;
                        }
                        assert!(completed, "{} bank {bank} {page:?}", rev.as_str());
                    }
                    let w = Window::new(standard, bank, page).unwrap();
                    let declared: Vec<_> = catalog
                        .rows
                        .iter()
                        .filter(|r| row_in_window(r, rev) && row_page(r) == Some(page))
                        .flat_map(|r| r.read_effects.iter().copied())
                        .collect();
                    let known = declared.iter().any(|e| {
                        matches!(
                            e,
                            ReadEffect::ClearOnRead | ReadEffect::AcknowledgeStartupInterrupt
                        )
                    });
                    let unknown = declared.contains(&ReadEffect::Unknown);
                    assert_eq!(w.can_read(false), !known && !unknown, "{rev:?} {page:?}");
                    assert_eq!(w.can_read(true), !unknown, "{rev:?} {page:?}");
                    if known || unknown {
                        assert_eq!(w.withhold().use_instead, (!unknown).then_some(SET_CLEARING));
                        effect_kinds[if !unknown {
                            0
                        } else if !known {
                            1
                        } else {
                            2
                        }] += 1;
                    }
                }
            }
        }
        assert!(outcomes.iter().all(|&count| count > 0));
        assert!(effect_kinds.iter().all(|&count| count > 0));
        println!("{windows} revision/window/bank combinations; passive outcomes {outcomes:?}; withheld effect cases {effect_kinds:?}");
    }

    #[test]
    fn terminal_metadata_failures_are_not_declared_opaque_operands() {
        // A generic Unsupported in a live operand cannot be erased by a
        // sibling's declared PassiveUnknown. Neither can Invalid or Effect.
        let meta = page_meta(
            standard_for(openxcvr_core::Rev::CMIS_5_3),
            Page::Upper(0x18),
        )
        .unwrap();
        for failure in [
            PresenceOutcome::Unsupported("internal sentinel"),
            PresenceOutcome::Invalid,
            PresenceOutcome::Effect(ReadEffect::ClearOnRead),
        ] {
            assert!(declared_condition(&meta.presence, &|_| failure.clone(), 0).is_none());
        }
    }

    #[test]
    fn catalog_sweep_checks_both_field_plan_modes_and_zero_latches() {
        let mut tested = 0;
        let mut latches = 0;
        let mut unsupported_selectors = 0;
        for family in [Family::Cmis, Family::Sff8636, Family::Sff8472] {
            let catalog = catalog::family_catalog(family).unwrap();
            for &rev in catalog.supported_revs {
                let standard = standard_for(rev);
                // This sweep exercises payload planning through admitted pages.
                // The page sweep separately checks unknown SFF-8636 layout.
                let flat = matches!(family, Family::Cmis | Family::Sff8636).then_some(false);
                for row in catalog.rows.iter().filter(|r| row_in_window(r, rev)) {
                    let entry = resolve(
                        catalog,
                        rev,
                        &FieldQuery {
                            pattern: row.name,
                            page: Some(row.page_id),
                            lane: LaneSelection::Unspecified,
                            bank: 0,
                        },
                    )
                    .unwrap()[0];
                    tested += 1;
                    if row_page(row).is_none() {
                        assert_eq!(
                            resolve_field(
                                standard,
                                &format!("{}.{}", row.page_id, row.name),
                                row.instances.as_ref().map(|_| 1)
                            )
                            .unwrap_err()
                            .kind(),
                            ErrorKind::InvalidRequest
                        );
                        unsupported_selectors += 1;
                        continue;
                    }
                    let effects = observation::restrictive_effects(catalog, rev, entry.range());
                    let wo = observation::field_effect_refusal(catalog, &entry, true)
                        == Some(observation::FieldPlanRefusalReason::WriteOnly);
                    let changing = effects.iter().any(|e| {
                        matches!(
                            e,
                            ReadEffect::ClearOnRead | ReadEffect::AcknowledgeStartupInterrupt
                        )
                    });
                    let mut snapshot = empty();
                    let result =
                        field_plan(standard, entry, row.name, false, &snapshot, flat, None);
                    if declared_effects(standard, entry.range()).contains(&ReadEffect::Unknown) {
                        for refusal in [
                            result,
                            field_plan(standard, entry, row.name, true, &snapshot, flat, None),
                        ] {
                            assert_eq!(refusal.unwrap_err().kind(), ErrorKind::StateChangingRead);
                        }
                        continue;
                    }
                    if wo {
                        assert_eq!(
                            result.unwrap_err().kind(),
                            ErrorKind::InvalidRequest,
                            "{} {}",
                            rev.as_str(),
                            row.name
                        );
                        assert_eq!(
                            field_plan(standard, entry, row.name, true, &snapshot, flat, None)
                                .unwrap_err()
                                .kind(),
                            ErrorKind::InvalidRequest
                        );
                    } else if changing {
                        assert_eq!(
                            result.unwrap_err().kind(),
                            ErrorKind::StateChangingRead,
                            "{} {}",
                            rev.as_str(),
                            row.name
                        );
                    } else {
                        assert_ne!(
                            result.as_ref().err().map(XcvrError::kind),
                            Some(ErrorKind::StateChangingRead)
                        );
                    }
                    if !row.read_effects.contains(&ReadEffect::ClearOnRead) || wo {
                        continue;
                    }
                    // Synthesized advertisements are independent from the zero
                    // latch byte. Where a page is optional, present evidence is
                    // necessary even for an explicitly clearing operation.
                    for _ in 0..16 {
                        let next =
                            field_plan(standard, entry, row.name, true, &snapshot, flat, None)
                                .unwrap();
                        if next.reads.is_empty() {
                            break;
                        }
                        let target = next.reads.iter().any(|r| r.range == entry.range());
                        if target {
                            assert_eq!(next.reads.len(), 1, "clearing target must be isolated");
                        }
                        for read in next.reads {
                            let r = read.range;
                            let mut value = vec![0; r.len.into()];
                            if r == pure::revision_range(family) {
                                value[0] = standard.reported_revision;
                            } else if !target && read.purpose != "memory_model" {
                                // Each tested optional-page prerequisite is a
                                // positive advertisement bit; leave FlatMem clear.
                                value.fill(0xff);
                            }
                            snapshot.ranges.push(synthetic_observation(r, value));
                        }
                    }
                    let reading = decode_field(standard, entry, row.name, true, &snapshot).unwrap();
                    assert!(reading.raw.iter().all(|&b| b == 0));
                    assert!(
                        reading.value == FieldData::Raw(0)
                            || reading.value == FieldData::Bytes(vec![0; entry.row.len.into()])
                    );
                    latches += 1;
                }
            }
        }
        assert!(tested > 1_000 && latches > 100 && unsupported_selectors > 0);
        println!("{tested} revision/field combinations; {latches} zero latch decodes; {unsupported_selectors} unsupported selectors");
    }
}
