//! Shared catalog planning, range coalescing and read-effect classification.

use crate::catalog::{family_catalog, FieldEntry, Scaling};
use openxcvr_core::field_catalog::{row_in_window, FieldPresence};
use openxcvr_core::observation::{
    evaluate_page_presence, evaluate_presence, evaluate_presence_with, PresenceOutcome,
};
use openxcvr_core::rev::{Family, Rev};
use openxcvr_core::types::management::{
    ByteView, CacheEpoch, InputError, ModuleGeneration, Range, ReadEffect,
};

/// One planned acquisition: the exact byte range, whether absence is an
/// expected decode outcome rather than an acquisition failure, and the
/// catalog field these bytes serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedRead {
    /// The exact byte range to acquire.
    pub range: Range,
    /// A missing optional range is an expected `NotSupplied` outcome in
    /// the decode, not an acquisition failure. Optional ranges are exactly
    /// the upper-page ones (page != 0): a flat-memory module implements
    /// only page 00h — CMIS `memory_model` (lower memory byte 2 bit 7,
    /// 1b = "Flat memory (Page 00h supported only)") and SFF-8636
    /// `flat_memory` (byte 2 bit 2, 1b = "Flat memory; lower memory and
    /// upper page 00h only"). The SFF families' basic-set bytes all live
    /// in always-present windows (SFF-8636 lower page; SFF-8472 A0h/A2h).
    pub optional: bool,
    /// The field these bytes serve: the catalog row's effective name for
    /// monitor, gate and constant ranges, and the discriminator's schema
    /// field path for discriminator ranges.
    pub purpose: &'static str,
}

impl PlannedRead {
    /// A range in an upper page (page != 0) is optional: flat-memory
    /// modules do not implement it (see the field documentation).
    pub(crate) fn new(range: Range, purpose: &'static str) -> Self {
        Self {
            range,
            optional: range.page != 0,
            purpose,
        }
    }
}

/// Output bounds for one field read plan. Bounds are literal, including
/// zero: a zero allowance admits nothing, and no omitted/unlimited grant
/// is inferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldPlanLimits {
    /// How many resolved entries one plan accepts.
    pub max_entries: usize,
    /// How many coalesced ranges one plan may return.
    pub max_ranges: usize,
}

/// The default bounds: a show-style query resolves tens of entries; 256
/// leaves generous headroom while bounding the plan's wire payload.
pub const FIELD_PLAN_DEFAULT_LIMITS: FieldPlanLimits = FieldPlanLimits {
    max_entries: 256,
    max_ranges: 256,
};

/// Why a resolved entry was excluded from a field read plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldPlanRefusalReason {
    /// Reading the entry's bytes (or a byte merged with them, or a byte
    /// the decode of this entry needs) clears a latched flag.
    ClearOnRead,
    /// Reading the entry's bytes completes a startup-interrupt
    /// acknowledgment.
    AcknowledgeOnRead,
    /// The entry's bytes (or a byte merged with them, or a byte the
    /// decode of this entry needs) are write-only: a read of a
    /// write-only location returns undefined or vendor-specific bytes,
    /// so no honest value exists and none is ever planned or decoded.
    WriteOnly,
    /// Presence cannot be evaluated.
    UnsupportedPresence,
}

impl FieldPlanRefusalReason {
    /// Stable identifier for events, refusals and tests.
    pub const fn id(self) -> &'static str {
        match self {
            FieldPlanRefusalReason::ClearOnRead => "clear-on-read",
            FieldPlanRefusalReason::AcknowledgeOnRead => "acknowledge-on-read",
            FieldPlanRefusalReason::WriteOnly => "write-only",
            FieldPlanRefusalReason::UnsupportedPresence => "unsupported-presence",
        }
    }
}

/// One refused entry: which field instance, and why its bytes appear in
/// no planned range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldPlanRefusal {
    /// The catalog row's effective name at the requested revision.
    pub field: &'static str,
    /// Instance index for per-lane (or other) instanced fields.
    pub lane: Option<u16>,
    /// Why the entry was refused.
    pub reason: FieldPlanRefusalReason,
}

/// The acquisition plan for a set of resolved entries.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldReadPlan {
    /// The exact ordered acquisition ranges: sorted by
    /// (address, page, bank, offset), coalesced where adjacent ranges
    /// touch or overlap within one selection. A coalesced range's
    /// `purpose` names its lowest-offset contributor.
    pub reads: Vec<PlannedRead>,
    /// Entries refused before planning, in entry order, with typed
    /// reasons. Their bytes appear in no planned range, so a consumer
    /// that acquires the plan never touches them.
    pub refusals: Vec<FieldPlanRefusal>,
}

/// Why a field read plan was refused.
/// Why a field read plan was refused.
#[derive(Debug, thiserror::Error)]
pub enum FieldPlanError {
    /// The family has no field-read planning.
    #[error("unsupported family {0:?} for the field read plan")]
    UnsupportedFamily(Family),
    /// The revision has no field-read planning.
    #[error("unsupported revision {rev:?} for the field read plan")]
    UnsupportedRevision {
        /// The revision that was refused.
        rev: Rev,
    },
    /// An entry resolved at a different revision than the planned one.
    #[error(
        "entry {field:?} (lane {lane:?}) resolved at {entry_rev:?}, not the planned revision {rev:?}"
    )]
    EntryRevisionMismatch {
        /// The entry's field name.
        field: &'static str,
        /// The entry's instance index, when instanced.
        lane: Option<u16>,
        /// The revision the entry resolved at.
        entry_rev: Rev,
        /// The revision the plan runs at.
        rev: Rev,
    },
    /// More entries than the plan limit.
    #[error("too many entries: {count} > {limit}")]
    TooManyEntries {
        /// The supplied entry count.
        count: usize,
        /// The plan's entry limit.
        limit: usize,
    },
    /// More planned ranges than the plan limit.
    #[error("too many planned ranges: {count} > {limit}")]
    TooManyRanges {
        /// The resulting range count.
        count: usize,
        /// The plan's range limit.
        limit: usize,
    },
    /// A monitor field's catalog row is absent at the revision.
    #[error("catalog row for {page}::{name} absent at {rev:?}")]
    MonitorRowAbsent {
        /// The row's page id.
        page: &'static str,
        /// The row's field name.
        name: &'static str,
        /// The revision the row is absent at.
        rev: Rev,
    },
    /// The supplied view failed validation.
    #[error("invalid planned range: {0}")]
    Input(InputError),
}

/// Structural per-entry validation, shared by both planning rounds and
/// run before any family-gate logic or admission walk: the entry's row
/// must apply at the entry's revision (`since`/`until`, the same test
/// `field_catalog::resolve` applies — `resolve` never returns rows
/// outside their window, so only a hand-built entry can carry one),
/// and every range an entry can contribute — its own range, its
/// `Equals` prerequisite's range with the prerequisite's content-switch
/// data window (bank per the prerequisite's own policy) and its
/// remaining decode-dependency ranges (variant discriminator,
/// external-calibration constants) — must be a valid `Range`, mapped to
/// [`FieldPlanError::Input`] exactly as the lazy validation sites inside
/// the walks map it. A structurally malformed entry is a plan-level
/// error (rule 8), never an admission refusal: without this pass a
/// malformed entry would escape as a cheaper outcome whenever an
/// earlier rule disposes of it — a view lacking the gate byte, a
/// refusing gate, an `Unsupported` presence. An inapplicable row is
/// named [`FieldPlanError::MonitorRowAbsent`] (row absent at the
/// revision), not the revision-mismatch variant: by the time this runs
/// `validate_field_entries` has already established that the entry's
/// revision equals the planned revision. This mirrors C's
/// `plan_row_valid`, which applies `row_applicable` and validates the
/// content-switch location alongside every other prerequisite
/// location.
pub(crate) fn validate_entry_structure(entry: &FieldEntry<'_>) -> Result<(), FieldPlanError> {
    if !row_in_window(entry.row, entry.rev) {
        return Err(FieldPlanError::MonitorRowAbsent {
            page: entry.row.page_id,
            name: entry.row.name,
            rev: entry.rev,
        });
    }
    entry.range().validate().map_err(FieldPlanError::Input)?;
    if let FieldPresence::Equals(prerequisite) = &entry.row.presence {
        let bank = if prerequisite.banked { entry.bank } else { 0 };
        prerequisite
            .loc
            .range(bank)
            .validate()
            .map_err(FieldPlanError::Input)?;
        if let Some(switch) = &prerequisite.content_switch {
            switch
                .data
                .range(bank)
                .validate()
                .map_err(FieldPlanError::Input)?;
        }
    }
    for (need, _) in entry_remaining_dependencies(entry) {
        need.validate().map_err(FieldPlanError::Input)?;
    }
    Ok(())
}

/// All restrictive effects, in stable precedence order, over every applicable
/// overlapping row and instance. A banked row applies to every bank.
pub(crate) fn restrictive_effects(
    catalog: &crate::catalog::FamilyCatalog,
    revision: Rev,
    range: Range,
) -> Vec<ReadEffect> {
    if let Some(flags) = range_effect_flags(catalog, revision, range) {
        let mut found = Vec::new();
        if flags & EFFECT_WRITE_ONLY != 0 {
            found.push(ReadEffect::WriteOnly);
        }
        if flags & EFFECT_CLEAR_ON_READ != 0 {
            found.push(ReadEffect::ClearOnRead);
        }
        if flags & EFFECT_ACK_STARTUP != 0 {
            found.push(ReadEffect::AcknowledgeStartupInterrupt);
        }
        return found;
    }
    effects_in_rows(catalog.rows, revision, range)
}

fn effects_in_rows(
    rows: &[crate::catalog::CatalogRow],
    revision: Rev,
    range: Range,
) -> Vec<ReadEffect> {
    effects_in_rows_matching(rows, revision, range, &RESTRICTIVE)
}

fn effects_in_rows_matching(
    rows: &[crate::catalog::CatalogRow],
    revision: Rev,
    range: Range,
    effects: &[ReadEffect],
) -> Vec<ReadEffect> {
    let mut found = Vec::new();
    for row in rows.iter().filter(|row| {
        row.address == range.address && row.page == range.page && row_in_window(row, revision)
    }) {
        if row
            .read_effects
            .iter()
            .any(|effect| effects.contains(effect))
            && footprints(row, revision.family).any(|(offset, _)| {
                u32::from(offset) < range.end()
                    && u32::from(range.offset) < u32::from(offset) + u32::from(row.len)
            })
        {
            for &effect in row.read_effects {
                if effects.contains(&effect) && !found.contains(&effect) {
                    found.push(effect);
                }
            }
        }
    }
    found.sort_by_key(|effect| effects.iter().position(|e| e == effect));
    found
}

const RESTRICTIVE: [ReadEffect; 3] = [
    ReadEffect::WriteOnly,
    ReadEffect::ClearOnRead,
    ReadEffect::AcknowledgeStartupInterrupt,
];

pub(crate) fn restrictive_effect(
    catalog: &crate::catalog::FamilyCatalog,
    revision: Rev,
    range: Range,
) -> Option<FieldPlanRefusalReason> {
    if let Some(flags) = range_effect_flags(catalog, revision, range) {
        return if flags & EFFECT_WRITE_ONLY != 0 {
            Some(effect_reason(ReadEffect::WriteOnly))
        } else if flags & EFFECT_CLEAR_ON_READ != 0 {
            Some(effect_reason(ReadEffect::ClearOnRead))
        } else if flags & EFFECT_ACK_STARTUP != 0 {
            Some(effect_reason(ReadEffect::AcknowledgeStartupInterrupt))
        } else {
            None
        };
    }
    restrictive_effects(catalog, revision, range)
        .first()
        .copied()
        .map(effect_reason)
}

pub(crate) fn state_changing_effects(
    catalog: &crate::catalog::FamilyCatalog,
    revision: Rev,
    range: Range,
) -> Vec<ReadEffect> {
    restrictive_effects(catalog, revision, range)
        .into_iter()
        .filter(|e| *e != ReadEffect::WriteOnly)
        .collect()
}

/// Declared effects for caller-owned underneath transfers. Explicit Unknown
/// is not consentable; an undeclared bit in a raw page is not an Unknown row.
pub(crate) fn underneath_effects(
    catalog: &crate::catalog::FamilyCatalog,
    revision: Rev,
    range: Range,
) -> Vec<ReadEffect> {
    if let Some(flags) = range_effect_flags(catalog, revision, range) {
        let mut found = Vec::new();
        if flags & EFFECT_CLEAR_ON_READ != 0 {
            found.push(ReadEffect::ClearOnRead);
        }
        if flags & EFFECT_ACK_STARTUP != 0 {
            found.push(ReadEffect::AcknowledgeStartupInterrupt);
        }
        if flags & EFFECT_UNKNOWN != 0 {
            found.push(ReadEffect::Unknown);
        }
        return found;
    }
    effects_in_rows_matching(
        catalog.rows,
        revision,
        range,
        &[
            ReadEffect::ClearOnRead,
            ReadEffect::AcknowledgeStartupInterrupt,
            ReadEffect::Unknown,
        ],
    )
}

fn footprints(
    row: &crate::catalog::CatalogRow,
    family: Family,
) -> impl Iterator<Item = (u16, u8)> + '_ {
    std::iter::once((row.offset, row.bit_offset)).chain(row.instances.iter().flat_map(move |dim| {
        row.instance_indices(family).map(move |index| {
            let slot = usize::from(index - dim.first);
            (dim.offsets[slot], dim.bit_offsets[slot])
        })
    }))
}

// Sub-byte schema rows use LSB numbering. Multi-byte fields occupy their
// declared span (whole bytes); a read's bank does not change the bit layout.
pub(crate) fn bit_mask(offset: u16, bit: u8, width: u16, byte: u8) -> u8 {
    let first = u32::from(offset) * 8 + u32::from(bit);
    let base = u32::from(byte) * 8;
    let start = first.max(base);
    let end = (first + u32::from(width)).min(base + 8);
    if start >= end {
        0
    } else {
        (((1u16 << (end - start)) - 1) << (start - base)) as u8
    }
}

fn passive_row(row: &crate::catalog::CatalogRow) -> bool {
    use crate::catalog::AccessKind;
    matches!(
        row.access,
        AccessKind::Ro | AccessKind::Rw | AccessKind::Rww
    ) && row.read_effects == [ReadEffect::None]
}

const EFFECT_PASSIVE: u8 = 1 << 0;
const EFFECT_WRITE_ONLY: u8 = 1 << 1;
const EFFECT_CLEAR_ON_READ: u8 = 1 << 2;
const EFFECT_ACK_STARTUP: u8 = 1 << 3;
const EFFECT_UNKNOWN: u8 = 1 << 4;

type EffectWindows = std::collections::HashMap<(Rev, u8, u8), [u8; 256]>;

fn effect_windows(catalog: &crate::catalog::FamilyCatalog) -> EffectWindows {
    let mut state = std::collections::HashMap::new();
    for &revision in catalog.supported_revs {
        for row in catalog
            .rows
            .iter()
            .filter(|row| row_in_window(row, revision))
        {
            let (covered, blocked, flags) = state
                .entry((revision, row.address, row.page))
                .or_insert(([0u8; 256], [false; 256], [0u8; 256]));
            let passive = passive_row(row);
            let mut row_flags = 0u8;
            for &effect in row.read_effects {
                match effect {
                    ReadEffect::WriteOnly => row_flags |= EFFECT_WRITE_ONLY,
                    ReadEffect::ClearOnRead => row_flags |= EFFECT_CLEAR_ON_READ,
                    ReadEffect::AcknowledgeStartupInterrupt => row_flags |= EFFECT_ACK_STARTUP,
                    ReadEffect::Unknown => row_flags |= EFFECT_UNKNOWN,
                    ReadEffect::None | ReadEffect::Uncovered => {}
                }
            }
            for (offset, bit) in footprints(row, revision.family) {
                let end = (u32::from(offset) + u32::from(row.len)).min(256);
                for byte in u32::from(offset)..end {
                    let b = byte as usize;
                    flags[b] |= row_flags;
                    if passive {
                        covered[b] |= bit_mask(offset, bit, row.bit_width, byte as u8);
                    } else {
                        blocked[b] = true;
                    }
                }
            }
        }
    }
    state
        .into_iter()
        .map(|(key, (covered, blocked, mut flags))| {
            for i in 0..256 {
                if covered[i] == u8::MAX && !blocked[i] {
                    flags[i] |= EFFECT_PASSIVE;
                }
            }
            (key, flags)
        })
        .collect()
}

fn builtin_effect_windows(
    catalog: &crate::catalog::FamilyCatalog,
    revision: Rev,
) -> Option<&'static EffectWindows> {
    use std::sync::OnceLock;
    static CMIS: OnceLock<EffectWindows> = OnceLock::new();
    static SFF8636: OnceLock<EffectWindows> = OnceLock::new();
    static SFF8472: OnceLock<EffectWindows> = OnceLock::new();

    // Compare against the known statics, never a cache key from a borrowed
    // address. Rows have a banked flag, but no bank-specific layout.
    if catalog.supported_revs.contains(&revision)
        && family_catalog(catalog.family).is_some_and(|builtin| std::ptr::eq(catalog, builtin))
    {
        let cache = match catalog.family {
            Family::Cmis => &CMIS,
            Family::Sff8636 => &SFF8636,
            Family::Sff8472 => &SFF8472,
            Family::CCmis | Family::Elsfp => return None,
        };
        return Some(cache.get_or_init(|| effect_windows(catalog)));
    }
    None
}

fn range_effect_flags(
    catalog: &crate::catalog::FamilyCatalog,
    revision: Rev,
    range: Range,
) -> Option<u8> {
    if range.validate().is_err() {
        return None;
    }
    let windows = builtin_effect_windows(catalog, revision)?;
    let Some(bytes) = windows.get(&(revision, range.address, range.page)) else {
        return Some(0);
    };
    let mut combined = 0u8;
    for &b in &bytes[usize::from(range.offset)..range.end() as usize] {
        combined |= b;
    }
    Some(combined)
}

/// True only if every bit of the physical read is classified passive and
/// no applicable alias or instance carries incomplete or conflicting metadata.
pub(crate) fn range_is_qualified_passive(
    catalog: &crate::catalog::FamilyCatalog,
    revision: Rev,
    range: Range,
) -> bool {
    if range.validate().is_err() {
        return false;
    }
    if let Some(windows) = builtin_effect_windows(catalog, revision) {
        return windows
            .get(&(revision, range.address, range.page))
            .is_some_and(|bytes| {
                bytes[usize::from(range.offset)..range.end() as usize]
                    .iter()
                    .all(|&flags| flags & EFFECT_PASSIVE != 0)
            });
    }
    scan_passive_range(catalog, revision, range)
}

fn scan_passive_range(
    catalog: &crate::catalog::FamilyCatalog,
    revision: Rev,
    range: Range,
) -> bool {
    (u32::from(range.offset)..range.end()).all(|byte| {
        let mut covered = 0;
        for row in catalog.rows.iter().filter(|row| {
            row.address == range.address && row.page == range.page && row_in_window(row, revision)
        }) {
            for (offset, bit) in footprints(row, revision.family) {
                if byte < u32::from(offset) || byte >= u32::from(offset) + u32::from(row.len) {
                    continue;
                }
                if !passive_row(row) {
                    return false;
                }
                covered |= bit_mask(offset, bit, row.bit_width, byte as u8);
            }
        }
        covered == u8::MAX
    })
}

pub(crate) fn write_only_mask(
    catalog: &crate::catalog::FamilyCatalog,
    revision: Rev,
    at: Range,
) -> u8 {
    let one_byte = Range { len: 1, ..at };
    if let Some(flags) = range_effect_flags(catalog, revision, one_byte) {
        if flags & EFFECT_WRITE_ONLY == 0 {
            return 0;
        }
    }
    catalog
        .rows
        .iter()
        .filter(|row| {
            row.address == at.address
                && row.page == at.page
                && row_in_window(row, revision)
                && row.read_effects.contains(&ReadEffect::WriteOnly)
        })
        .flat_map(|row| {
            footprints(row, revision.family)
                .map(move |(offset, bit)| bit_mask(offset, bit, row.bit_width, at.offset))
        })
        .fold(0, |mask, bits| mask | bits)
}

pub(crate) fn field_has_write_only_bits(
    catalog: &crate::catalog::FamilyCatalog,
    entry: &FieldEntry<'_>,
) -> bool {
    let range = entry.range();
    entry.row.read_effects.contains(&ReadEffect::WriteOnly)
        || (u32::from(range.offset)..range.end()).any(|offset| {
            let offset = offset as u8;
            let bits = bit_mask(entry.offset, entry.bit_offset, entry.width_bits(), offset);
            bits & write_only_mask(
                catalog,
                entry.rev,
                Range {
                    offset,
                    len: 1,
                    ..range
                },
            ) != 0
        })
}

pub(crate) fn clearing_consents(clearing: bool, effect: ReadEffect) -> bool {
    clearing
        && matches!(
            effect,
            ReadEffect::ClearOnRead | ReadEffect::AcknowledgeStartupInterrupt
        )
}

pub(crate) fn field_effect_refusal(
    catalog: &crate::catalog::FamilyCatalog,
    entry: &FieldEntry<'_>,
    clearing: bool,
) -> Option<FieldPlanRefusalReason> {
    if field_has_write_only_bits(catalog, entry) {
        return Some(FieldPlanRefusalReason::WriteOnly);
    }
    state_changing_effects(catalog, entry.rev, entry.range())
        .into_iter()
        .find(|&effect| !clearing_consents(clearing, effect))
        .map(effect_reason)
}

/// The variant-discriminator range, when the row carries one.
fn entry_discriminator(entry: &FieldEntry<'_>) -> Option<(Range, &'static str)> {
    entry
        .row
        .discriminator
        .as_ref()
        .map(|discriminator| (discriminator.loc.range(entry.bank), discriminator.field))
}

/// The declared external-calibration constant ranges, when the row's
/// scaling declares them.
fn entry_constants(entry: &FieldEntry<'_>) -> Vec<(Range, &'static str)> {
    match &entry.row.scaling {
        Scaling::Linear {
            external: Some(external),
            ..
        } => vec![
            (external.slope.range(entry.bank), entry.row.name),
            (external.offset.range(entry.bank), entry.row.name),
        ],
        Scaling::Polynomial {
            external: Some(external),
            ..
        } => external
            .coefficients
            .iter()
            .map(|loc| (loc.range(entry.bank), entry.row.name))
            .collect(),
        _ => Vec::new(),
    }
}

/// The presence-prerequisite range, when the row carries an `Equals`
/// condition (banked per the prerequisite's own bank policy — the
/// prelude round's per-entry contribution).
pub(crate) fn equality_prerequisites(
    presence: &FieldPresence,
) -> Vec<&openxcvr_core::field_catalog::PrerequisiteEquals> {
    match presence {
        FieldPresence::Equals(p) => vec![p],
        FieldPresence::All(parts) => parts.iter().flat_map(equality_prerequisites).collect(),
        _ => Vec::new(),
    }
}
fn empty_presence(entry: &FieldEntry<'_>) -> PresenceOutcome {
    empty_evaluate(entry, false)
}
pub(crate) fn empty_page_presence(entry: &FieldEntry<'_>) -> PresenceOutcome {
    empty_evaluate(entry, true)
}
fn empty_evaluate(entry: &FieldEntry<'_>, page_only: bool) -> PresenceOutcome {
    struct Empty;
    impl ByteView for Empty {
        fn get(&self, _: Range) -> Option<&openxcvr_core::types::management::RangeObservation> {
            None
        }
    }
    if page_only {
        evaluate_page_presence(entry, &Empty, ModuleGeneration(0), CacheEpoch(0))
    } else {
        evaluate_presence(entry, &Empty, ModuleGeneration(0), CacheEpoch(0))
    }
}
pub(crate) fn effect_reason(effect: ReadEffect) -> FieldPlanRefusalReason {
    match effect {
        ReadEffect::WriteOnly => FieldPlanRefusalReason::WriteOnly,
        ReadEffect::ClearOnRead => FieldPlanRefusalReason::ClearOnRead,
        _ => FieldPlanRefusalReason::AcknowledgeOnRead,
    }
}
/// Next safe passive advertisement round for arbitrary fields. Repeated calls
/// with the newly supplied bytes stage recursive prerequisites, never data.
pub fn field_read_prerequisites(
    entries: &[FieldEntry<'_>],
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Result<FieldReadPlan, FieldPlanError> {
    field_read_prerequisites_with(
        entries.iter().map(|entry| (entry, None)),
        view,
        generation,
        epoch,
    )
}

pub(crate) fn field_read_prerequisites_with<'a, 'row: 'a>(
    entries: impl IntoIterator<Item = (&'a FieldEntry<'row>, Option<&'a FieldPresence>)>,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Result<FieldReadPlan, FieldPlanError> {
    let mut planned = Vec::new();
    let mut refusals = Vec::new();
    for (entry, binding) in entries {
        validate_entry_structure(entry)?;
        match evaluate_presence_with(entry, binding, view, generation, epoch) {
            PresenceOutcome::Need(range)
            | PresenceOutcome::Unknown {
                missing: Some(range),
                ..
            } => planned.push((range, entry.row.name)),
            PresenceOutcome::Effect(effect) => refusals.push(FieldPlanRefusal {
                field: entry.row.name,
                lane: entry.lane,
                reason: effect_reason(effect),
            }),
            // Selector-content checks apply to raw rows only. The generator
            // rejects selectors as additional passive binding conditions.
            PresenceOutcome::Advertised => {
                for p in equality_prerequisites(&entry.row.presence) {
                    if p.content_switch.is_some() {
                        planned.push((p.loc.range(if p.banked { entry.bank } else { 0 }), p.field));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(FieldReadPlan {
        reads: coalesce_reads(planned, FIELD_PLAN_DEFAULT_LIMITS)?,
        refusals,
    })
}

pub(crate) fn coalesce_field_reads(
    reads: Vec<PlannedRead>,
) -> Result<Vec<PlannedRead>, FieldPlanError> {
    coalesce_reads(
        reads.into_iter().map(|r| (r.range, r.purpose)).collect(),
        FIELD_PLAN_DEFAULT_LIMITS,
    )
}

pub(crate) fn entry_prerequisite(entry: &FieldEntry<'_>) -> Option<(Range, &'static str)> {
    match empty_presence(entry) {
        PresenceOutcome::Need(range)
        | PresenceOutcome::Unknown {
            missing: Some(range),
            ..
        } => Some((range, entry.row.name)),
        PresenceOutcome::Advertised => match &entry.row.presence {
            FieldPresence::Equals(p) if p.content_switch.is_some() => {
                Some((p.loc.range(if p.banked { entry.bank } else { 0 }), p.field))
            }
            _ => None,
        },
        _ => None,
    }
}

/// One resolved entry's decode dependencies, as byte ranges with purposes.
/// The variant discriminator (`decode_scaling` reads it before it can know
/// which calibration variant applies), the declared external-calibration
/// constants, and the presence prerequisite byte (a row gated on another
/// field's value reads that field's bytes first); purposes follow the
/// basic plan's convention (constants carry the row's name, the
/// discriminator its schema field path).
pub(crate) fn entry_dependencies(entry: &FieldEntry<'_>) -> Vec<(Range, &'static str)> {
    let mut needs = Vec::new();
    if let Some(discriminator) = entry_discriminator(entry) {
        needs.push(discriminator);
    }
    if let Some(prerequisite) = entry_prerequisite(entry) {
        needs.push(prerequisite);
    }
    needs.extend(entry_constants(entry));
    needs
}

/// The non-prerequisite decode dependencies — the variant discriminator
/// and the declared external-calibration constants — which the remaining
/// round plans for an admitted entry: the prerequisite itself belongs to
/// the prelude round and is never re-listed.
pub(crate) fn entry_remaining_dependencies(entry: &FieldEntry<'_>) -> Vec<(Range, &'static str)> {
    let mut needs = Vec::new();
    if let Some(discriminator) = entry_discriminator(entry) {
        needs.push(discriminator);
    }
    needs.extend(entry_constants(entry));
    needs
}

/// Sort planned (range, purpose) pairs deterministically by
/// (address, page, bank, offset, len) and coalesce touching or
/// overlapping ranges inside one (address, bank, page) selection; the
/// merged purpose is the lowest-offset contributor's. Refused bytes are
/// excluded by construction, so no merged range absorbs an effectful
/// byte. The plan's range bound applies to the coalesced result.
pub(crate) fn coalesce_reads(
    mut planned: Vec<(Range, &'static str)>,
    limits: FieldPlanLimits,
) -> Result<Vec<PlannedRead>, FieldPlanError> {
    planned.sort_by_key(|(range, _)| {
        (
            range.address,
            range.page,
            range.bank,
            range.offset,
            range.len,
        )
    });
    let mut reads: Vec<PlannedRead> = Vec::with_capacity(planned.len());
    for (range, purpose) in planned {
        match reads.last_mut() {
            Some(last)
                if last.range.address == range.address
                    && last.range.bank == range.bank
                    && last.range.page == range.page
                    && u32::from(range.offset) <= last.range.end() =>
            {
                let merged_end = last.range.end().max(range.end());
                last.range.len = (merged_end - u32::from(last.range.offset)) as u16;
            }
            _ => reads.push(PlannedRead::new(range, purpose)),
        }
    }
    if reads.len() > limits.max_ranges {
        return Err(FieldPlanError::TooManyRanges {
            count: reads.len(),
            limit: limits.max_ranges,
        });
    }
    Ok(reads)
}

#[cfg(test)]
mod unified_effect_tests {
    use super::*;
    use crate::catalog::family_catalog;

    #[test]
    fn passive_windows_match_row_scan_for_all_built_in_revisions_and_bytes() {
        use std::collections::BTreeSet;
        for family in [
            Family::Cmis,
            Family::Sff8636,
            Family::Sff8472,
            Family::CCmis,
            Family::Elsfp,
        ] {
            let Some(catalog) = family_catalog(family) else {
                continue;
            };
            let mut windows: BTreeSet<_> = catalog
                .pages
                .iter()
                .map(|p| (p.address, p.page))
                .chain(catalog.rows.iter().map(|r| (r.address, r.page)))
                .collect();
            for address in windows
                .iter()
                .map(|&(address, _)| address)
                .collect::<BTreeSet<_>>()
            {
                let missing = (0..=u8::MAX)
                    .find(|&page| !windows.contains(&(address, page)))
                    .unwrap();
                windows.insert((address, missing));
            }
            windows.insert((0x7f, 0));
            for row in catalog.rows {
                // Pin the invariant that write_only_mask's EFFECT_WRITE_ONLY
                // early exit relies on: every row and instance footprint's bit
                // span stays inside its declared byte length.
                assert!(
                    u32::from(row.bit_offset) + u32::from(row.bit_width) <= u32::from(row.len) * 8,
                    "{family:?} row {} bit span ({}+{}) exceeds {} bytes",
                    row.name,
                    row.bit_offset,
                    row.bit_width,
                    row.len
                );
                if let Some(dim) = &row.instances {
                    for &bit in dim.bit_offsets {
                        assert!(
                            u32::from(bit) + u32::from(row.bit_width) <= u32::from(row.len) * 8,
                            "{family:?} row {} instance bit span ({}+{}) exceeds {} bytes",
                            row.name,
                            bit,
                            row.bit_width,
                            row.len
                        );
                    }
                }
            }
            let mut saw_passive = false;
            let mut saw_unqualified = false;
            for &revision in catalog.supported_revs {
                for &(address, page) in &windows {
                    for offset in 0..=u8::MAX {
                        let range = Range {
                            address,
                            page,
                            bank: 0,
                            offset,
                            len: 1,
                        };
                        let expected = scan_passive_range(catalog, revision, range);
                        saw_passive |= expected;
                        saw_unqualified |= !expected;
                        assert_eq!(
                            range_is_qualified_passive(catalog, revision, range),
                            expected,
                            "{revision:?}, {range:?}"
                        );
                        assert_eq!(
                            range_is_qualified_passive(
                                catalog,
                                revision,
                                Range { bank: 1, ..range }
                            ),
                            expected
                        );
                        assert_eq!(
                            restrictive_effects(catalog, revision, range),
                            effects_in_rows(catalog.rows, revision, range),
                            "restrictive_effects mismatch {revision:?}, {range:?}"
                        );
                        assert_eq!(
                            restrictive_effect(catalog, revision, range),
                            effects_in_rows(catalog.rows, revision, range)
                                .first()
                                .copied()
                                .map(effect_reason),
                            "restrictive_effect mismatch {revision:?}, {range:?}"
                        );
                        assert_eq!(
                            underneath_effects(catalog, revision, range),
                            effects_in_rows_matching(
                                catalog.rows,
                                revision,
                                range,
                                &[
                                    ReadEffect::ClearOnRead,
                                    ReadEffect::AcknowledgeStartupInterrupt,
                                    ReadEffect::Unknown,
                                ]
                            ),
                            "underneath_effects mismatch {revision:?}, {range:?}"
                        );
                        let expected_wo = catalog
                            .rows
                            .iter()
                            .filter(|row| {
                                row.address == range.address
                                    && row.page == range.page
                                    && row_in_window(row, revision)
                                    && row.read_effects.contains(&ReadEffect::WriteOnly)
                            })
                            .flat_map(|row| {
                                footprints(row, revision.family).map(move |(offset, bit)| {
                                    bit_mask(offset, bit, row.bit_width, range.offset)
                                })
                            })
                            .fold(0, |mask, bits| mask | bits);
                        assert_eq!(
                            write_only_mask(catalog, revision, range),
                            expected_wo,
                            "write_only_mask mismatch {revision:?}, {range:?}"
                        );
                        if address == 0x7f {
                            assert!(!expected);
                        }
                    }
                }
            }
            assert!(saw_passive && saw_unqualified, "{family:?}");
        }
    }

    #[test]
    fn synthetic_catalog_does_not_share_its_familys_passive_windows() {
        let builtin = family_catalog(Family::Cmis).unwrap();
        let revision = Rev::CMIS_5_3;
        let range = Range {
            address: 0x50,
            page: 0,
            bank: 0,
            offset: 1,
            len: 1,
        };
        assert!(range_is_qualified_passive(builtin, revision, range));
        let mut synthetic = builtin.clone();
        assert!(range_is_qualified_passive(&synthetic, revision, range));
        synthetic.rows = &[];
        assert!(!range_is_qualified_passive(&synthetic, revision, range));
        assert!(range_is_qualified_passive(builtin, revision, range));
    }

    #[test]
    fn overlapping_effects_are_order_independent_and_revision_bounded() {
        let catalog = family_catalog(Family::Cmis).unwrap();
        let base = catalog
            .rows
            .iter()
            .find(|r| r.name == "module_state_changed_flag")
            .unwrap();
        let mut rows = [
            crate::catalog::CatalogRow {
                read_effects: &[ReadEffect::AcknowledgeStartupInterrupt],
                ..base.clone()
            },
            crate::catalog::CatalogRow {
                read_effects: &[ReadEffect::Unknown, ReadEffect::ClearOnRead],
                since: Some(Rev::CMIS_5_3),
                until: Some(Rev::CMIS_5_4),
                ..base.clone()
            },
            crate::catalog::CatalogRow {
                read_effects: &[ReadEffect::WriteOnly],
                ..base.clone()
            },
        ];
        let range = Range {
            address: base.address,
            page: base.page,
            bank: 0,
            offset: base.offset as u8,
            len: 1,
        };
        assert_eq!(
            effects_in_rows(&rows, Rev::CMIS_5_2, range),
            [
                ReadEffect::WriteOnly,
                ReadEffect::AcknowledgeStartupInterrupt
            ]
        );
        let forward = effects_in_rows(&rows, Rev::CMIS_5_3, range);
        rows.reverse();
        assert_eq!(forward, effects_in_rows(&rows, Rev::CMIS_5_3, range));
        assert_eq!(
            forward,
            [
                ReadEffect::WriteOnly,
                ReadEffect::ClearOnRead,
                ReadEffect::AcknowledgeStartupInterrupt
            ]
        );
        assert_eq!(
            effects_in_rows(&rows, Rev::CMIS_5_4, range),
            [
                ReadEffect::WriteOnly,
                ReadEffect::AcknowledgeStartupInterrupt
            ]
        );
    }
}
