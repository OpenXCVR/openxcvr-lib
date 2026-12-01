//! Pure catalog and physical-read facts. The facades choose ordering,
//! consent, limits and error conversions; there is no snapshot or I/O owner.
use crate::catalog::{
    self, CatalogError, CatalogRow, FamilyCatalog, FieldEntry, FieldQuery, LaneSelection, Scaling,
};
use openxcvr_core::field_catalog::{
    row_in_window, AccessKind, CatalogPage, FieldPresence, PrerequisiteEquals,
};
use openxcvr_core::observation::{evaluate_page_presence, evaluate_presence, PresenceOutcome};
use openxcvr_core::rev::Rev;
use openxcvr_core::types::management::{
    supplied_bytes, ByteView, CacheEpoch, InputError, ModuleGeneration, Range, RangeObservation,
    ReadEffect,
};

pub(crate) fn resolve_entries(
    revision: Rev,
    field: &str,
    page: &str,
    bank: u8,
    lane: LaneSelection,
) -> Result<Vec<FieldEntry<'static>>, CatalogError> {
    catalog::resolve(
        revision,
        &FieldQuery {
            pattern: field,
            page: Some(page),
            bank,
            lane,
        },
    )
}

pub(crate) fn supports_revision(catalog: &FamilyCatalog, revision: Rev) -> bool {
    catalog.supported_revs.contains(&revision)
}

pub(crate) fn applicable_rows(
    rows: &[CatalogRow],
    revision: Rev,
) -> impl Iterator<Item = &CatalogRow> {
    rows.iter().filter(move |row| row_in_window(row, revision))
}

pub(crate) fn page_applies(page: &CatalogPage, revision: Rev) -> bool {
    page.since.is_none_or(|r| revision >= r) && page.until.is_none_or(|r| revision < r)
}

fn addressed_rows(
    rows: &[CatalogRow],
    revision: Rev,
    range: Range,
) -> impl Iterator<Item = &CatalogRow> {
    // Banked footprints have the same layout in every bank. Unbanked rows
    // also keep their existing physical overlap semantics here.
    applicable_rows(rows, revision)
        .filter(move |row| row.address == range.address && row.page == range.page)
}

/// The enclosing span of one field's instance dimension: the exact bytes
/// the field's every instance occupies (a plain field is its own span).
pub(super) fn entry_span(entry: &FieldEntry<'_>) -> Range {
    let base = entry.range();
    match &entry.row.instances {
        Some(dimension) if !dimension.offsets.is_empty() => {
            let first = u32::from(dimension.offsets[0]);
            let last = u32::from(dimension.offsets[dimension.offsets.len() - 1])
                + u32::from(entry.row.len);
            Range {
                offset: first as u8,
                len: (last - first) as u16,
                ..base
            }
        }
        _ => base,
    }
}

/// Whether a row's scaling is qualified by the TxBiasCurrentScalingFactor
/// advertisement (the schema's `lsb_units` caveat, generated onto the row).
pub(super) fn scaling_needs_bias_advertisement(entry: &FieldEntry<'_>) -> bool {
    matches!(
        &entry.row.scaling,
        Scaling::Scaled(lsb)
            if lsb.note.is_some_and(|note| note.contains("TxBiasCurrentScalingFactor"))
    )
}

/// Restrictive effects from applicable overlapping rows, in stable precedence order.
pub(crate) fn restrictive_effects(
    catalog: &FamilyCatalog,
    revision: Rev,
    range: Range,
) -> Vec<ReadEffect> {
    effects_in_rows(catalog.rows, revision, range)
}

fn effects_in_rows(rows: &[CatalogRow], revision: Rev, range: Range) -> Vec<ReadEffect> {
    effects_in_rows_matching(rows, revision, range, &RESTRICTIVE)
}

fn effects_in_rows_matching(
    rows: &[CatalogRow],
    revision: Rev,
    range: Range,
    effects: &[ReadEffect],
) -> Vec<ReadEffect> {
    let mut found = Vec::new();
    for row in addressed_rows(rows, revision, range) {
        if row
            .read_effects
            .iter()
            .any(|effect| effects.contains(effect))
            && footprints(row).any(|(offset, _)| {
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

pub(crate) fn state_changing_effects(
    catalog: &FamilyCatalog,
    revision: Rev,
    range: Range,
) -> Vec<ReadEffect> {
    restrictive_effects(catalog, revision, range)
        .into_iter()
        .filter(|e| *e != ReadEffect::WriteOnly)
        .collect()
}

/// Explicit changes of state and declared unknown effects, in stable order.
/// An undeclared bit in a raw page is not a declared Unknown effect.
pub(crate) fn underneath_effects(
    catalog: &FamilyCatalog,
    revision: Rev,
    range: Range,
) -> Vec<ReadEffect> {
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

fn footprints(row: &CatalogRow) -> impl Iterator<Item = (u16, u8)> + '_ {
    std::iter::once((row.offset, row.bit_offset)).chain(row.instances.iter().flat_map(|dim| {
        dim.offsets
            .iter()
            .copied()
            .zip(dim.bit_offsets.iter().copied())
    }))
}

// Sub-byte schema rows use LSB numbering. Multi-byte fields occupy their
// declared span (whole bytes); a read's bank does not change the bit layout.
fn bit_mask(offset: u16, bit: u8, width: u16, byte: u8) -> u8 {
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

/// True only if every bit of the physical read is classified passive and
/// no applicable alias or instance carries incomplete or conflicting metadata.
pub(crate) fn range_is_qualified_passive(
    catalog: &FamilyCatalog,
    revision: Rev,
    range: Range,
) -> bool {
    (u32::from(range.offset)..range.end()).all(|byte| {
        let mut covered = 0;
        for row in addressed_rows(catalog.rows, revision, range) {
            for (offset, bit) in footprints(row) {
                if byte < u32::from(offset) || byte >= u32::from(offset) + u32::from(row.len) {
                    continue;
                }
                if !matches!(
                    row.access,
                    AccessKind::Ro | AccessKind::Rw | AccessKind::Rww
                ) || row.read_effects != [ReadEffect::None]
                {
                    return false;
                }
                covered |= bit_mask(offset, bit, row.bit_width, byte as u8);
            }
        }
        covered == u8::MAX
    })
}

pub(crate) fn write_only_mask(catalog: &FamilyCatalog, revision: Rev, at: Range) -> u8 {
    addressed_rows(catalog.rows, revision, at)
        .filter(|row| row.read_effects.contains(&ReadEffect::WriteOnly))
        .flat_map(|row| {
            footprints(row)
                .map(move |(offset, bit)| bit_mask(offset, bit, row.bit_width, at.offset))
        })
        .fold(0, |mask, bits| mask | bits)
}

pub(super) fn field_has_write_only_bits(catalog: &FamilyCatalog, entry: &FieldEntry<'_>) -> bool {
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

/// The variant-discriminator range, when the row carries one.
pub(super) fn entry_discriminator(entry: &FieldEntry<'_>) -> Option<(Range, &'static str)> {
    entry
        .row
        .discriminator
        .as_ref()
        .map(|discriminator| (discriminator.loc.range(entry.bank), discriminator.field))
}

/// The declared external-calibration constant ranges, when the row's
/// scaling declares them.
pub(super) fn entry_constants(entry: &FieldEntry<'_>) -> Vec<(Range, &'static str)> {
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
pub(super) fn equality_prerequisites(presence: &FieldPresence) -> Vec<&PrerequisiteEquals> {
    match presence {
        FieldPresence::Equals(p) => vec![p],
        FieldPresence::All(parts) => parts.iter().flat_map(equality_prerequisites).collect(),
        _ => Vec::new(),
    }
}

fn empty_presence(entry: &FieldEntry<'_>) -> PresenceOutcome {
    empty_evaluate(entry, false)
}

pub(super) fn empty_page_presence(entry: &FieldEntry<'_>) -> PresenceOutcome {
    empty_evaluate(entry, true)
}

fn empty_evaluate(entry: &FieldEntry<'_>, page_only: bool) -> PresenceOutcome {
    struct Empty;
    impl ByteView for Empty {
        fn get(&self, _: Range) -> Option<&RangeObservation> {
            None
        }
    }
    if page_only {
        evaluate_page_presence(entry, &Empty, ModuleGeneration(0), CacheEpoch(0))
    } else {
        evaluate_presence(entry, &Empty, ModuleGeneration(0), CacheEpoch(0))
    }
}

pub(super) fn entry_prerequisite(entry: &FieldEntry<'_>) -> Option<(Range, &'static str)> {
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

/// The non-prerequisite decode dependencies — the variant discriminator
/// and the declared external-calibration constants — which the remaining
/// round plans for an admitted entry: the prerequisite itself belongs to
/// the prelude round and is never re-listed.
pub(super) fn entry_remaining_dependencies(entry: &FieldEntry<'_>) -> Vec<(Range, &'static str)> {
    let mut needs = Vec::new();
    if let Some(discriminator) = entry_discriminator(entry) {
        needs.push(discriminator);
    }
    needs.extend(entry_constants(entry));
    needs
}

/// The bytes at one prelude-planned range, classified the way both plan
/// rounds classify prelude reads: `Ok(Some(bytes))` when the view
/// supplies the range, `Ok(None)` when it does not (the caller turns
/// that into its typed missing-byte outcome), and the view error
/// otherwise (stale generation/epoch, malformed view).
pub(super) fn admission_bytes(
    range: Range,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Result<Option<Vec<u8>>, InputError> {
    match supplied_bytes(view, range, generation, epoch) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(InputError::InsufficientInput { .. }) => Ok(None),
        Err(other) => Err(other),
    }
}

/// Validate the data, selector and decode-dependency ranges of a resolved entry.
pub(super) fn validate_entry_ranges(entry: &FieldEntry<'_>) -> Result<(), InputError> {
    entry.range().validate()?;
    if let FieldPresence::Equals(prerequisite) = &entry.row.presence {
        let bank = if prerequisite.banked { entry.bank } else { 0 };
        prerequisite.loc.range(bank).validate()?;
        if let Some(switch) = &prerequisite.content_switch {
            switch.data.range(bank).validate()?;
        }
    }
    for (need, _) in entry_remaining_dependencies(entry) {
        need.validate()?;
    }
    Ok(())
}

#[cfg(test)]
mod unified_effect_tests {
    use super::*;

    #[test]
    fn overlapping_effects_are_order_independent_and_revision_bounded() {
        let catalog = catalog::family_catalog(openxcvr_core::Family::Cmis).unwrap();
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
