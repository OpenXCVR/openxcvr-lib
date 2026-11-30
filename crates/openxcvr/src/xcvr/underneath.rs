//! Schema-named fields and explicit memory windows over caller-owned sources.
use super::{handle::Source, pure, ErrorKind, Page, Standard, Xcvr, XcvrError};
use crate::{
    catalog::{self, FamilyCatalog, FieldEntry, FieldKind, FieldQuery, LaneSelection},
    observation::{self, FieldAdmissionReason, FieldValue, ObservationState, PlannedRead},
    CmisModule, ModuleError, Sff8472Module, Sff8636Module,
};
use openxcvr_core::{
    field_catalog::{row_in_window, CatalogPage, CatalogRow, FieldPresence},
    observation::{evaluate_page_presence, evaluate_presence, PresenceOutcome},
    transport::Transport,
    types::management::{
        supplied_bytes, ByteView, InputError, Range, RangeObservation, ReadEffect, Snapshot,
    },
    DetectError, Family,
};
use std::{collections::BTreeSet, fmt};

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

/// A known-present page withheld because its read effects were not consented to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    /// Skipped window.
    pub page: Page,
    /// Skipped bank.
    pub bank: u8,
    /// State-changing effects precluding a passive read.
    pub effects: Vec<ReadEffect>,
    /// Clearing call, only if it can consent to all the page's effects.
    pub use_instead: Option<&'static str>,
}

/// Why passive evidence cannot settle a catalog window's presence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnresolvedReason {
    /// The source did not establish memory layout and it cannot be read passively.
    LayoutUnestablished,
    /// The schema says passive advertisement cannot settle presence.
    NoPassiveAdvertisement,
    /// A declared advertisement operand is undefined at the decoded revision.
    AdvertisementUndefinedAtRevision,
}

impl UnresolvedReason {
    /// Stable reason token used by the canonical encoder.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LayoutUnestablished => "layout_unestablished",
            Self::NoPassiveAdvertisement => "no_passive_advertisement",
            Self::AdvertisementUndefinedAtRevision => "advertisement_undefined_at_revision",
        }
    }

    fn refusal(self, subject: &str) -> XcvrError {
        let detail = match self {
            Self::LayoutUnestablished => {
                "the memory layout was not established and cannot be read passively"
            }
            Self::NoPassiveAdvertisement => {
                "the schema declares no conclusive passive advertisement"
            }
            Self::AdvertisementUndefinedAtRevision => {
                "the schema's advertisement is undefined at this revision"
            }
        };
        error(
            ErrorKind::Unsupported,
            subject,
            format!("Page presence is unknown: {detail}."),
        )
    }
}

/// A catalog window that was not probed and could not be classified passively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnresolvedPage {
    /// Candidate bank; multiple banks can remain unresolved for the same page.
    pub bank: u8,
    /// Candidate window.
    pub page: Page,
    /// Why its presence could not be classified.
    pub reason: UnresolvedReason,
}

/// Available family pages and the windows omitted from the set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageSet {
    /// Revision provenance of the set and of every page.
    pub standard: Standard,
    /// Complete pages, ordered by bank and page.
    pub pages: Vec<RawPage>,
    /// Supplied or advertised pages omitted because of their effects.
    pub left_out: Vec<LeftOut>,
    /// Catalog windows outside the capture extent or proven not advertised.
    pub absent: Vec<(u8, Page)>,
    /// Unproved candidates, ordered by bank and page. They are never read or absent.
    pub unresolved: Vec<UnresolvedPage>,
}

/// Native family access over the caller's borrowed transport.
#[derive(Debug)]
pub struct FamilyAccess<'a> {
    /// The handle's strict (non-assumed) standard.
    pub standard: Standard,
    /// Advanced, caller-directed adapter; its methods are not unified reads.
    pub module: FamilyModule<'a>,
}

/// The native adapter for a handle's family.
pub enum FamilyModule<'a> {
    /// CMIS.
    Cmis(Box<CmisModule<HandleTransport<'a>>>),
    /// SFF-8636.
    Sff8636(Sff8636Module<HandleTransport<'a>>),
    /// SFF-8472.
    Sff8472(Sff8472Module<HandleTransport<'a>>),
}

impl fmt::Debug for FamilyModule<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Cmis(_) => "Cmis(..)",
            Self::Sff8636(_) => "Sff8636(..)",
            Self::Sff8472(_) => "Sff8472(..)",
        })
    }
}

/// Borrow of the transport explicitly supplied by the caller at open.
pub struct HandleTransport<'a>(&'a mut dyn Transport);

impl Transport for HandleTransport<'_> {
    fn read(&mut self, a: u8, p: u8, b: u8, o: u8, out: &mut [u8]) -> Result<(), ModuleError> {
        self.0.read(a, p, b, o, out)
    }
    fn write(&mut self, a: u8, p: u8, b: u8, o: u8, data: &[u8]) -> Result<(), ModuleError> {
        self.0.write(a, p, b, o, data)
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        self.0.probe()
    }
}
impl openxcvr_cmis::module::CmisTransport for HandleTransport<'_> {}

impl Xcvr {
    /// Borrow the native module over an explicitly supplied transport. This call
    /// does not write; subsequent use of the adapter is caller-directed and
    /// has exactly the authority of that transport. No library-opened device
    /// transport or assumed revision is handed out here.
    pub fn family(&mut self) -> Result<FamilyAccess<'_>, XcvrError> {
        let standard = self.standard;
        if standard.assumed {
            return Err(error(
                ErrorKind::UnknownRevision,
                "family",
                "A native adapter requires a reported, known revision.",
            ));
        }
        let Some(Source::Transport(transport)) = self.source.as_mut() else {
            return Err(error(
                ErrorKind::InvalidRequest,
                "family",
                "Native access requires an explicitly caller-supplied transport.",
            ));
        };
        let transport = HandleTransport(transport.as_mut());
        let module = match standard.family {
            Family::Cmis => FamilyModule::Cmis(Box::new(CmisModule::with_ctx(
                transport,
                openxcvr_cmis::ctx::Ctx {
                    detected_rev: standard.decoded_revision,
                },
            ))),
            Family::Sff8636 => {
                let module = Sff8636Module::open(transport).map_err(detect_error)?;
                check_detected(standard, module.detected_rev())?;
                FamilyModule::Sff8636(module)
            }
            Family::Sff8472 => {
                let module = Sff8472Module::open(transport).map_err(detect_error)?;
                check_detected(standard, module.detected_rev())?;
                FamilyModule::Sff8472(module)
            }
            _ => {
                return Err(error(
                    ErrorKind::Unsupported,
                    "family",
                    "No native adapter for this family.",
                ))
            }
        };
        Ok(FamilyAccess { standard, module })
    }

    /// Catalog-defined windows and schema-possible banks at the decoded revision.
    /// This does not assert advertisement, capture extent, or access permission.
    pub fn catalog_pages(&self) -> Vec<(u8, Page)> {
        catalog_pages(self.standard).into_iter().collect()
    }
}

fn check_detected(
    standard: Standard,
    detected: Option<openxcvr_core::Rev>,
) -> Result<(), XcvrError> {
    if detected == Some(standard.decoded_revision) {
        return Ok(());
    }
    Err(error(
        ErrorKind::InvalidData,
        "family",
        "Native adapter revision differs from the opened standard.",
    ))
}

fn detect_error(e: DetectError) -> XcvrError {
    if e.is_unsupported_revision() {
        error(ErrorKind::UnknownRevision, "family", e.to_string())
    } else {
        error(
            ErrorKind::Transport,
            "family",
            "Native adapter revision read failed.",
        )
    }
}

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

fn applies(standard: Standard, page: &CatalogPage) -> bool {
    let rev = standard.decoded_revision;
    page.since.is_none_or(|r| rev >= r) && page.until.is_none_or(|r| rev < r)
}

fn catalog_pages(standard: Standard) -> BTreeSet<(u8, Page)> {
    let mut pages = BTreeSet::new();
    for meta in catalog(standard)
        .pages
        .iter()
        .filter(|p| applies(standard, p))
    {
        if let Some(page) = schema_page(meta.address, meta.page, meta.label) {
            let max = meta.bank_limits.as_ref().map_or(0, |limits| {
                let bound = |width: u16| u8::MAX >> (8 - width.min(8));
                let code_max = limits
                    .codes
                    .iter()
                    .map(|&(_, bank)| bank)
                    .max()
                    .unwrap_or(0);
                if limits.count {
                    bound(limits.prerequisite.bit_width).saturating_sub(1)
                } else if let Some((_, extra)) = &limits.extended {
                    code_max.max(bound(extra.bit_width))
                } else {
                    code_max
                }
            });
            for bank in 0..=max {
                pages.insert((bank, page));
            }
        }
    }
    pages
}

fn page_meta(standard: Standard, page: Page) -> Option<&'static CatalogPage> {
    catalog(standard).pages.iter().find(|meta| {
        applies(standard, meta) && schema_page(meta.address, meta.page, meta.label) == Some(page)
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

pub(super) fn resolve_field(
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
    let mut rows = catalog
        .rows
        .iter()
        .filter(named)
        .filter(|r| row_in_window(r, rev));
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
    let mut entry = catalog::resolve(
        rev,
        &FieldQuery {
            pattern: row.name,
            page: Some(row.page_id),
            lane: instance,
            bank,
        },
    )
    .map_err(|e| invalid(e.to_string()))?[0];
    entry.lane = lane;
    Ok(entry)
}

const FIELD_CLEARING: &str = "Use field_clearing(name, lane) instead.";
const PAGE_CLEARING: &str = "Use raw_page_clearing(bank, page) instead.";
const SET_CLEARING: &str = "family_pages_clearing()";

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
    observation::underneath_effects(catalog(standard), standard.decoded_revision, range)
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

pub(super) fn field_plan(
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

pub(super) fn decode_field(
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
struct Window {
    bank: u8,
    page: Page,
    ranges: Vec<Range>,
    effects: Vec<ReadEffect>,
}

impl Window {
    fn new(standard: Standard, bank: u8, page: Page) -> Result<Self, XcvrError> {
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

    fn can_read(&self, clearing: bool) -> bool {
        self.effects
            .iter()
            .all(|&e| observation::clearing_consents(clearing, e))
    }

    fn withhold(self) -> LeftOut {
        LeftOut {
            page: self.page,
            bank: self.bank,
            use_instead: self.can_read(true).then_some(SET_CLEARING),
            effects: self.effects,
        }
    }

    fn reads(&self) -> impl Iterator<Item = PlannedRead> + '_ {
        self.ranges
            .iter()
            .copied()
            .map(|r| planned(r, "page window"))
    }

    fn decode(self, standard: Standard, view: &Snapshot) -> Result<RawPage, XcvrError> {
        let label = self.page.label();
        let mut payload = Vec::with_capacity(self.ranges.len() * 128);
        let mut write_only = Vec::new();
        for &range in &self.ranges {
            payload.extend(bytes(view, range, &label)?);
            for offset in u32::from(range.offset)..range.end() {
                let offset = offset as u8;
                let mask = observation::write_only_mask(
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

enum PageCheck {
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
    let anchor = catalog.rows.iter().find(|row| {
        row_in_window(row, standard.decoded_revision)
            && matches!(row_page(row), Some(Page::Lower | Page::A0))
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

fn page_check(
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

pub(super) fn validate_window(standard: Standard, bank: u8, page: Page) -> Result<(), XcvrError> {
    Window::new(standard, bank, page).map(|_| ())
}

pub(super) fn raw_page_plan(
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

pub(super) fn decode_raw_page(
    standard: Standard,
    bank: u8,
    page: Page,
    view: &Snapshot,
) -> Result<RawPage, XcvrError> {
    Window::new(standard, bank, page)?.decode(standard, view)
}

#[derive(Default)]
struct PageSelection {
    windows: Vec<Window>,
    left_out: Vec<LeftOut>,
    absent: Vec<(u8, Page)>,
    unresolved: Vec<UnresolvedPage>,
    prelude: Vec<PlannedRead>,
}

fn select_pages(
    standard: Standard,
    clearing: bool,
    view: &Snapshot,
    flat: Option<bool>,
    capture: Option<&[Page]>,
) -> Result<PageSelection, XcvrError> {
    view.validate().map_err(pure::input)?;
    let mut selected = PageSelection::default();
    for (bank, page) in catalog_pages(standard) {
        if capture.is_some_and(|extent| bank != 0 || !extent.contains(&page)) {
            selected.absent.push((bank, page));
            continue;
        }
        let window = Window::new(standard, bank, page)?;
        match page_check(standard, bank, page, flat, capture, view)? {
            PageCheck::NotAdvertised | PageCheck::NotCaptured => selected.absent.push((bank, page)),
            PageCheck::Need(read) => {
                // A single earliest dependency keeps each planning round
                // passive and prevents overlapping prerequisite requests.
                selected.prelude.push(read);
                break;
            }
            PageCheck::Unresolved(reason) => {
                // An unresolved page condition cannot establish the actual
                // bank limit; retain every schema-possible candidate.
                selected
                    .unresolved
                    .push(UnresolvedPage { bank, page, reason });
            }
            PageCheck::Present if !window.can_read(clearing) => {
                selected.left_out.push(window.withhold());
            }
            PageCheck::Present => selected.windows.push(window),
        }
    }
    Ok(selected)
}

pub(super) fn family_pages_plan(
    standard: Standard,
    clearing: bool,
    view: &Snapshot,
    flat: Option<bool>,
    capture: Option<&[Page]>,
) -> Result<pure::ReadPlan, XcvrError> {
    let selected = select_pages(standard, clearing, view, flat, capture)?;
    if !selected.prelude.is_empty() {
        return Ok(plan(standard, selected.prelude));
    }
    for changing in [false, true] {
        let mut pending = Vec::new();
        for window in selected
            .windows
            .iter()
            .filter(|w| changing != w.effects.is_empty())
        {
            if window
                .ranges
                .iter()
                .any(|&range| pure::unavailable(view, range))
            {
                return Err(missing(&window.page.label()));
            }
            pending.extend(pure::unanswered(window.reads(), view));
        }
        if !pending.is_empty() {
            return Ok(plan(standard, pending));
        }
    }
    Ok(plan(standard, Vec::new()))
}

pub(super) fn decode_family_pages(
    standard: Standard,
    clearing: bool,
    view: &Snapshot,
    flat: Option<bool>,
    capture: Option<&[Page]>,
) -> Result<PageSet, XcvrError> {
    let selected = select_pages(standard, clearing, view, flat, capture)?;
    let pages = selected
        .windows
        .into_iter()
        .map(|window| window.decode(standard, view))
        .collect::<Result<_, _>>()?;
    Ok(PageSet {
        standard,
        pages,
        left_out: selected.left_out,
        absent: selected.absent,
        unresolved: selected.unresolved,
    })
}

pub(super) fn with_effect_uncertainty(
    standard: Standard,
    error: XcvrError,
    attempted: impl IntoIterator<Item = Range>,
) -> XcvrError {
    let mut effects = Vec::new();
    for range in attempted {
        for effect in
            observation::state_changing_effects(catalog(standard), standard.decoded_revision, range)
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
    XcvrError::new(
        error.kind(),
        error.subject().map(str::to_owned),
        format!(
            "{} The read may have caused: {}.",
            error.message(),
            effects.join(", ")
        ),
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use openxcvr_core::{field_catalog::resolve, types::management::*};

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
