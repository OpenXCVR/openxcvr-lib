use std::collections::HashSet;

use anyhow::{bail, ensure};

use crate::ir::enums::{EntryValue, EnumEntry, EnumSchema, UnifiedCounterpart};
use crate::ir::field_meta::{FieldVariants, VariantWhen};
use crate::ir::pages::{PageField, PageSchema};
use crate::ir::unified::{
    FamilySurface, ResolvedBinding, ResolvedCounterpart, ResolvedEntryValue, ResolvedEnumEntry,
    ResolvedFactor, ResolvedVariantCase, RevisionSurface,
};
use crate::ir::version::{resolve_field_for_rev, Rev};
use crate::lower::DerivedRow;

use super::{entry_applies, span_covers, BoundRow, UnifiedFamilyInput};

/// The bindings in force at each family revision, from the rows
/// [`super::bindings::validate_family`] checked. Enumeration entries and
/// variant cases are resolved with the same revision filter as the checks.
pub(super) fn build_surface(
    family: &UnifiedFamilyInput<'_>,
    bindings: &[BoundRow],
    rows: &[DerivedRow],
    revisions: &[Rev],
    failures: &mut Vec<String>,
) -> FamilySurface {
    let mut revision_surfaces = Vec::with_capacity(revisions.len());
    for &rev in revisions {
        let mut at = Vec::new();
        for binding in bindings {
            if !span_covers(binding.since, binding.until, rev) {
                continue;
            }
            let Some(field) = page_field(family.pages, &binding.page_id, &binding.schema_name)
            else {
                continue;
            };
            let resolved = resolve_field_for_rev(field, rev);
            // On an indexed quantity the inline names label the source
            // dimension (for example `severity`), not the selected word's
            // numeric payload. Do not publish them as wire enum entries.
            let (mut entries, discriminator, variants) =
                if binding.evidence.is_empty() && binding.instance.is_none() {
                    match resolved_decode(&resolved, family.enums, rev) {
                        Ok(decoded) => decoded,
                        Err(error) => {
                            failures.push(format!(
                                "{} {}: concept {} at revision {}: {error}",
                                family.spec,
                                binding.field,
                                binding.concept,
                                rev.as_str()
                            ));
                            continue;
                        }
                    }
                } else {
                    (Vec::new(), None, Vec::new())
                };
            if let Some(alias) = &binding.enum_name_before {
                if revisions
                    .iter()
                    .any(|&end| end.as_str() == alias.until && rev < end)
                {
                    match entries.iter_mut().find(|entry| entry.name == alias.entry) {
                        Some(entry) => entry.name.clone_from(&alias.name),
                        None => failures.push(format!(
                            "{} {}: concept {}: provides.enum_name_before: revision {} has no entry {}",
                            family.spec,
                            binding.field,
                            binding.concept,
                            rev.as_str(),
                            alias.entry
                        )),
                    }
                }
            }
            at.push(ResolvedBinding {
                concept: binding.concept.clone(),
                role: binding.role.clone(),
                page_id: binding.page_id.clone(),
                field: binding.row_name.clone(),
                project_lane: binding.project_lane,
                instance: binding.instance,
                presence: binding.presence.clone(),
                selector_acquisition: binding.selector_acquisition,
                alternative: binding.alternative,
                lsb: binding.lsb,
                omit_raw: binding.omit_raw.clone(),
                omit_storage_byte: binding.omit_storage_byte,
                count_offset: binding.count_offset,
                cmis_smf: binding.cmis_smf.clone(),
                evidence: binding
                    .evidence
                    .iter()
                    .filter_map(|(edition, rule)| (*edition == rev).then_some(rule))
                    .cloned()
                    .collect(),
                entries,
                discriminator,
                variants,
            });
        }
        at.sort_by(|left, right| {
            (&left.concept, &left.role, &left.page_id, &left.field).cmp(&(
                &right.concept,
                &right.role,
                &right.page_id,
                &right.field,
            ))
        });
        revision_surfaces.push(RevisionSurface {
            rev,
            bindings: at,
            compliance: Vec::new(),
            has_vdm_advertisement: family.spec == "cmis"
                && rows.iter().any(|row| {
                    row.page_id == "CmisPage2FhVdmAdvertisement"
                        && row.name == "vdm_support"
                        && span_covers(row.since, row.until, rev)
                }),
        });
    }
    FamilySurface {
        spec: family.spec.to_string(),
        revisions: revision_surfaces,
    }
}

pub(super) fn page_field<'a>(
    pages: &'a [PageSchema],
    page_id: &str,
    name: &str,
) -> Option<&'a PageField> {
    pages
        .iter()
        .find(|page| page.id == page_id)?
        .fields
        .iter()
        .find(|field| field.name == name)
}

type ResolvedDecode = (
    Vec<ResolvedEnumEntry>,
    Option<String>,
    Vec<ResolvedVariantCase>,
);

fn resolved_decode(
    field: &PageField,
    enums: &[EnumSchema],
    rev: Rev,
) -> anyhow::Result<ResolvedDecode> {
    let mut entries = Vec::new();
    if let Some(id) = &field.enum_ref {
        entries.extend(enum_ref_entries(id, enums, rev));
    }
    if let Some(inline) = &field.enum_inline {
        if let Ok(parsed) = inline.decode_strict() {
            entries.extend(
                parsed
                    .iter()
                    .filter(|entry| entry_applies(entry, Some(rev)))
                    .map(resolved_entry),
            );
        }
    }
    let (discriminator, variants) = field
        .variants
        .as_ref()
        .map(|variants| variant_surface(variants, enums, rev))
        .transpose()?
        .unwrap_or_default();
    Ok((entries, discriminator, variants))
}

fn enum_ref_entries(id: &str, enums: &[EnumSchema], rev: Rev) -> Vec<ResolvedEnumEntry> {
    enums
        .iter()
        .find(|schema| schema.id == id)
        .map(|schema| {
            schema
                .entries
                .iter()
                .filter(|entry| entry_applies(entry, Some(rev)))
                .map(resolved_entry)
                .collect()
        })
        .unwrap_or_default()
}

fn variant_surface(
    variants: &FieldVariants,
    enums: &[EnumSchema],
    rev: Rev,
) -> anyhow::Result<(Option<String>, Vec<ResolvedVariantCase>)> {
    let discriminator = variants.discriminator_field().map(str::to_string);
    let Some(cases) = variants.sequence_cases() else {
        return Ok((discriminator, Vec::new()));
    };
    let mut resolved = Vec::new();
    let mut codes = HashSet::new();
    for case in cases {
        if case.non_mapping {
            continue;
        }
        let when = when_code(case.when.as_ref())?;
        ensure!(codes.insert(when), "duplicate variant selector code {when}");
        let enum_ref = case.enum_ref.clone();
        let mut entries = Vec::new();
        if let Some(id) = enum_ref.as_deref() {
            entries.extend(enum_ref_entries(id, enums, rev));
        }
        if let Some(inline) = &case.enum_inline {
            if let Ok(parsed) = inline.decode_strict() {
                entries.extend(
                    parsed
                        .iter()
                        .filter(|entry| entry_applies(entry, Some(rev)))
                        .map(resolved_entry),
                );
            }
        }
        resolved.push(ResolvedVariantCase {
            when,
            enum_ref,
            entries,
        });
    }
    Ok((discriminator, resolved))
}

fn when_code(when: Option<&VariantWhen>) -> anyhow::Result<u64> {
    match when {
        Some(VariantWhen::Value { value, .. } | VariantWhen::Bare(value)) => {
            value.parse_unified_code().map_err(anyhow::Error::msg)
        }
        Some(
            VariantWhen::Range { raw_debug, .. }
            | VariantWhen::MappingMissingValue { raw_debug, .. },
        ) => bail!("variant case `when` is not an unsigned code or native boolean ({raw_debug:?})"),
        None => bail!("variant case `when` is not an unsigned code or native boolean (\"\")"),
    }
}

fn resolved_entry(entry: &EnumEntry) -> ResolvedEnumEntry {
    ResolvedEnumEntry {
        name: entry.name.clone(),
        value: match &entry.value {
            EntryValue::Single(value) => ResolvedEntryValue::Single(*value),
            EntryValue::Range { start, end } => ResolvedEntryValue::Range {
                start: *start,
                end: *end,
            },
        },
        unified: match &entry.unified {
            None => None,
            Some(UnifiedCounterpart::None) => Some(ResolvedCounterpart::None),
            Some(UnifiedCounterpart::Value(value)) => {
                Some(ResolvedCounterpart::Value(value.clone()))
            }
        },
        factor: entry.factor.map(resolved_factor),
    }
}

fn resolved_factor(value: f64) -> ResolvedFactor {
    if value.is_finite() {
        let rounded = value.round();
        if (value - rounded).abs() <= f64::EPSILON * 8.0
            && rounded >= i64::MIN as f64
            && rounded <= i64::MAX as f64
        {
            return ResolvedFactor::Integer(rounded as i64);
        }
    }
    ResolvedFactor::Bits(value.to_bits())
}
