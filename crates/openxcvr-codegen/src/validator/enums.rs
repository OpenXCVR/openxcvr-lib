use std::collections::{BTreeSet, HashSet};

use anyhow::{bail, ensure, Context};

use crate::ir::enums::{EntryValue, EnumEntry, EnumSchema};
use crate::ir::field_meta::{InlineEnumBlock, InlineEnumEntry};
use crate::ir::pages::{FieldType, PageField, PageSchema};
use crate::ir::schema_kinds::ENUM_SCHEMAS;
use crate::ir::version::{applicable_revs_for_entry, family_revs_for_spec, Family, Rev};

pub fn validate_enums(schemas: &[EnumSchema]) -> anyhow::Result<()> {
    ensure!(!schemas.is_empty(), "no enum schemas loaded");

    let mut ids = HashSet::new();
    for schema in schemas {
        ensure!(
            ENUM_SCHEMAS.contains(&schema.schema.as_str()),
            "{}: unexpected enum schema {}",
            schema.id,
            schema.schema
        );
        ensure!(
            schema.kind == "enum",
            "{}: unexpected enum kind {}",
            schema.id,
            schema.kind
        );
        ensure!(!schema.id.trim().is_empty(), "enum schema has empty id");
        ensure!(
            ids.insert(schema.id.as_str()),
            "duplicate enum id {}",
            schema.id
        );
        ensure!(
            !schema.entries.is_empty(),
            "{}: enum has no entries",
            schema.id
        );

        let mut names = HashSet::new();
        let mut ranges: Vec<(u64, u64, &str)> = Vec::new();
        for entry in &schema.entries {
            ensure!(
                !entry.name.trim().is_empty(),
                "{}: enum entry has empty name",
                schema.id
            );
            ensure!(
                names.insert(entry.name.as_str()),
                "{}: duplicate enum entry name {}",
                schema.id,
                entry.name
            );
            let (start, end) = match entry.value {
                EntryValue::Single(value) => (value, value),
                EntryValue::Range { start, end } => {
                    ensure!(
                        start <= end,
                        "{}.{}: inverted range {}..{}",
                        schema.id,
                        entry.name,
                        start,
                        end
                    );
                    (start, end)
                }
            };
            for (prev_start, prev_end, prev_name) in &ranges {
                ensure!(
                    end < *prev_start || start > *prev_end,
                    "{}.{} overlaps enum entry {}",
                    schema.id,
                    entry.name,
                    prev_name
                );
            }
            ranges.push((start, end, entry.name.as_str()));
            validate_legacy_protocol_tags(schema, entry, end)?;
        }
    }

    validate_enum_revision_metadata(schemas)?;

    Ok(())
}

impl EnumEntry {
    /// The two enum-entry tag namespaces with legacy C protocol semantics.
    /// Other tags remain descriptive metadata.
    pub(crate) fn legacy_protocol_tags(&self) -> anyhow::Result<(Option<Family>, Option<Rev>)> {
        let mut routing = None;
        let mut reported = None;
        for tag in &self.tags {
            let (key, value) = tag.split_once("::").unwrap_or((tag, ""));
            match key {
                "LegacyRouting" => {
                    ensure!(
                        routing.is_none(),
                        "duplicate or conflicting LegacyRouting tags"
                    );
                    routing = Some(Family::from_spec_id(value).with_context(|| {
                        format!("invalid LegacyRouting tag {tag:?}; expected cmis, sff-8636 or sff-8472")
                    })?);
                }
                "ReportedRevision" => {
                    ensure!(
                        reported.is_none(),
                        "duplicate or conflicting ReportedRevision tags"
                    );
                    reported = Some(Rev::parse(value).with_context(|| {
                        format!("invalid ReportedRevision tag {tag:?}; expected a known revision")
                    })?);
                }
                _ => {}
            }
        }
        Ok((routing, reported))
    }
}

fn validate_legacy_protocol_tags(
    schema: &EnumSchema,
    entry: &EnumEntry,
    end: u64,
) -> anyhow::Result<()> {
    let location = || format!("{}.{}", schema.id, entry.name);
    let (routing, reported) = entry.legacy_protocol_tags().with_context(location)?;
    let owner = schema.spec.as_ref().map(|spec| spec.id.as_str());
    if matches!(
        schema.id.as_str(),
        "Sff8024Identifier" | "Sff8636RevisionCompliance" | "Sff8472ComplianceCode"
    ) {
        ensure!(
            end <= u8::MAX.into(),
            "{}: legacy protocol codes must fit in a byte",
            location()
        );
    }
    if routing.is_some() {
        ensure!(
            schema.id == "Sff8024Identifier"
                && owner == Some("sff-8024")
                && entry.value.as_single().is_some(),
            "{}: LegacyRouting requires a single byte entry in Sff8024Identifier (sff-8024)",
            location(),
        );
    }
    if let Some(rev) = reported {
        let family = match (schema.id.as_str(), owner) {
            ("Sff8636RevisionCompliance", Some("sff-8636")) => Some(Family::Sff8636),
            ("Sff8472ComplianceCode", Some("sff-8472")) => Some(Family::Sff8472),
            _ => None,
        };
        ensure!(
            family.is_some() && entry.value.as_single().is_some(),
            "{}: ReportedRevision requires a single byte entry in the SFF-8636 or SFF-8472 compliance enum",
            location(),
        );
        ensure!(
            family == Some(rev.family()),
            "{}: ReportedRevision {} belongs to a different family",
            location(),
            rev.as_str()
        );
    }
    Ok(())
}

/// Central revision-metadata gate for enum schemas, invoked once at the end of
/// [`validate_enums`] after its unchanged structural/name/overlap checks.
/// Both real callers — the CLI generate sequence and the Markdown top-index
/// probe — thereby reject invalid metadata before resolution/emission.
fn validate_enum_revision_metadata(schemas: &[EnumSchema]) -> anyhow::Result<()> {
    for schema in schemas {
        for entry in &schema.entries {
            // Rule 4 first: unsupported vocabulary fails visibly.
            for (key, value) in [
                ("changed_in", &entry.changed_in),
                ("renamed_from", &entry.renamed_from),
                ("aliased_to", &entry.aliased_to),
            ] {
                if let Some(raw) = value {
                    bail!(
                        "{}.{}: unsupported revision metadata key {} (value {raw:?}); \
                         declared but not implemented; only since/until are interpreted",
                        schema.id,
                        entry.name,
                        key
                    );
                }
            }

            let has_metadata = entry.since.is_some()
                || entry.until.is_some()
                || entry.changed_in.is_some()
                || entry.renamed_from.is_some()
                || entry.aliased_to.is_some();

            // Rule 3: revision metadata requires a spec family with a
            // modeled revision domain (cmis, sff-8636, sff-8472).
            if has_metadata {
                let spec_id = schema.spec.as_ref().map(|spec| spec.id.as_str());
                let has_family = spec_id.and_then(Family::from_spec_id).is_some();
                ensure!(
                    has_family,
                    "{}.{}: entry revision metadata requires spec.id cmis | sff-8636 | sff-8472; \
                     this schema records {}",
                    schema.id,
                    entry.name,
                    spec_id.unwrap_or("<no spec block>")
                );
            }

            // Rule 1: known family revision strings, named by entry and value.
            for (key, value) in [("since", &entry.since), ("until", &entry.until)] {
                if let Some(spec) = value {
                    spec.validate().with_context(|| {
                        format!(
                            "{}.{}: {key} must be a known CMIS family revision string",
                            schema.id, entry.name
                        )
                    })?;
                }
            }

            // Rule 2: non-empty applicability over the schema's own family
            // domain (CMIS when the schema carries no spec block, matching
            // the resolver's domain choice).
            if entry.since.is_some() || entry.until.is_some() {
                let family_revs = family_revs_for_spec(schema.spec.as_ref().map(|s| s.id.as_str()));
                ensure!(
                    !applicable_revs_for_entry(entry, family_revs).is_empty(),
                    "{}.{}: empty revision window (since {:?}, until {:?}) over the family domain",
                    schema.id,
                    entry.name,
                    entry.since.as_ref().map(|r| r.as_str()),
                    entry.until.as_ref().map(|r| r.as_str())
                );
            }
        }
    }

    Ok(())
}

fn resolve_effective_bit_width(
    field: &PageField,
    changed_in_bit_width: Option<u32>,
    changed_in_ty: Option<&FieldType>,
) -> anyhow::Result<u32> {
    if let Some(w) = changed_in_bit_width {
        return Ok(w);
    }
    if let Some(ty) = changed_in_ty {
        if let Some(w) = ty.fixed_bit_width() {
            return Ok(w);
        }
    }
    if let Some(w) = field.bit_width {
        return Ok(w);
    }
    if let Some(w) = field.ty.fixed_bit_width() {
        return Ok(w);
    }
    bail!(
        "cannot resolve effective bit width for field '{}' (type '{:?}')",
        field.name,
        field.ty
    )
}

fn validate_single_inline_block(
    schema: &PageSchema,
    field: &PageField,
    block_origin: &str,
    block: &InlineEnumBlock,
    ci_bit_width: Option<u32>,
    ci_ty: Option<&FieldType>,
    failures: &mut Vec<String>,
) {
    let entries_seq = match block {
        InlineEnumBlock::Entries(s) => s,
        InlineEnumBlock::NotASequence => {
            failures.push(format!(
                "{}.{} ({block_origin}): enum_inline must be a sequence",
                schema.id, field.name
            ));
            return;
        }
    };
    if entries_seq.is_empty() {
        failures.push(format!(
            "{}.{} ({block_origin}): enum_inline sequence is empty",
            schema.id, field.name
        ));
        return;
    }

    let w = match resolve_effective_bit_width(field, ci_bit_width, ci_ty) {
        Ok(w) => w,
        Err(e) => {
            failures.push(format!(
                "{}.{} ({block_origin}): {e}",
                schema.id, field.name
            ));
            return;
        }
    };

    let max_val: u64 = if w >= 64 { u64::MAX } else { (1u64 << w) - 1 };

    let mut names = HashSet::new();
    let mut entry_spans: Vec<(u64, u64)> = Vec::new();
    let mut has_negative = false;

    for raw_entry in entries_seq {
        let entry = match raw_entry {
            InlineEnumEntry::NegativeValue { value, .. } => {
                failures.push(format!(
                    "{}.{} ({block_origin}): negative value in enum_inline: {value}",
                    schema.id, field.name
                ));
                has_negative = true;
                continue;
            }
            InlineEnumEntry::Invalid(err) => {
                failures.push(format!(
                    "{}.{} ({block_origin}): failed to parse entry: {err}",
                    schema.id, field.name
                ));
                continue;
            }
            InlineEnumEntry::Valid { entry: e, .. } => e,
        };

        match entry.legacy_protocol_tags() {
            Ok((None, None)) => {}
            Ok(_) => failures.push(format!(
                "{}.{} ({block_origin}): LegacyRouting and ReportedRevision tags do not apply to inline enum entries",
                schema.id, field.name
            )),
            Err(error) => failures.push(format!(
                "{}.{} ({block_origin}): {error:#}",
                schema.id, field.name
            )),
        }

        // R3: Unique names
        if !names.insert(entry.name.as_str()) {
            failures.push(format!(
                "{}.{} ({block_origin}): duplicate entry name '{}'",
                schema.id, field.name, entry.name
            ));
        }

        let (start, end) = match entry.value {
            EntryValue::Single(v) => (v, v),
            EntryValue::Range { start, end } => {
                if start > end {
                    failures.push(format!(
                        "{}.{} ({block_origin}): inverted range {start}..{end}",
                        schema.id, field.name
                    ));
                    continue;
                }
                (start, end)
            }
        };

        entry_spans.push((start, end));
    }

    // R2: Disjointness and covered code collection
    let mut covered = BTreeSet::new();
    for &(start, end) in &entry_spans {
        if end.saturating_sub(start) <= 65536 {
            for val in start..=end {
                if !covered.insert(val) {
                    failures.push(format!(
                        "{}.{} ({block_origin}): overlapping value {val}",
                        schema.id, field.name
                    ));
                    break;
                }
            }
        }
    }

    // Exemption E1 (instance-index legends)
    let is_e1_exempt = if let Some(inst) = &field.instances {
        if inst.start >= 0 && inst.start <= inst.end {
            let expected_inst: BTreeSet<u64> = (inst.start as u64..=inst.end as u64).collect();
            let w_bound = if w >= 64 { u64::MAX } else { (1u64 << w) - 1 };
            covered == expected_inst && (entries_seq.len() as u64 > w_bound || w >= 16)
        } else {
            false
        }
    } else {
        false
    };

    if is_e1_exempt {
        return;
    }

    // Declarative partial-table exemption (`enum_inline_coverage:`)
    if let Some(cov) = &field.enum_inline_coverage {
        if !cov.partial {
            failures.push(format!(
                "{}.{} ({block_origin}): enum_inline_coverage.partial must be true",
                schema.id, field.name
            ));
        }
        if cov.provenance.trim().is_empty() {
            failures.push(format!(
                "{}.{} ({block_origin}): enum_inline_coverage.provenance must be non-empty",
                schema.id, field.name
            ));
        }
        if cov.codes.is_empty() {
            failures.push(format!(
                "{}.{} ({block_origin}): enum_inline_coverage.codes must be non-empty",
                schema.id, field.name
            ));
        }
        // R1: Width fit
        for &(_start, end) in &entry_spans {
            if end > max_val {
                failures.push(format!(
                    "{}.{} ({block_origin}): value {end} exceeds width {w} (max {max_val})",
                    schema.id, field.name
                ));
            }
        }

        // R4: Totality over declared printed code set
        let expected_set: BTreeSet<u64> = cov.codes.iter().copied().collect();
        if covered != expected_set {
            let missing: Vec<_> = expected_set.difference(&covered).copied().collect();
            let extra: Vec<_> = covered.difference(&expected_set).copied().collect();
            failures.push(format!(
                "{}.{} ({block_origin}): covered set does not match printed code set from {} (missing: {missing:?}, extra: {extra:?})",
                schema.id, field.name, cov.provenance
            ));
        }
        return;
    }

    // Normal block: R1 width fit
    for &(_start, end) in &entry_spans {
        if end > max_val {
            failures.push(format!(
                "{}.{} ({block_origin}): value {end} exceeds width {w} (max {max_val})",
                schema.id, field.name
            ));
        }
    }

    // Normal block: R4 totality over 0..=max_val
    if !has_negative {
        let mut missing_val: Option<u64> = None;
        if w <= 16 {
            for expected in 0..=max_val {
                if !covered.contains(&expected) {
                    missing_val = Some(expected);
                    break;
                }
            }
        } else {
            let mut sorted_spans = entry_spans.clone();
            sorted_spans.sort_by_key(|&(s, _)| s);
            let mut cur = 0u64;
            for &(s, e) in &sorted_spans {
                if s > cur {
                    missing_val = Some(cur);
                    break;
                }
                if e >= cur {
                    cur = e.saturating_add(1);
                }
            }
            if missing_val.is_none() && cur <= max_val {
                missing_val = Some(cur);
            }
        }

        if let Some(missing) = missing_val {
            failures.push(format!(
                "{}.{} ({block_origin}): missing value {missing} over range 0..={max_val}",
                schema.id, field.name
            ));
        }
    }
}

pub fn validate_inline_enums(schemas: &[PageSchema]) -> anyhow::Result<()> {
    let mut failures: Vec<String> = Vec::new();

    for schema in schemas {
        for field in &schema.fields {
            if field.enum_inline_coverage.is_some() && field.enum_inline.is_none() {
                failures.push(format!(
                    "{}.{}: enum_inline_coverage requires enum_inline",
                    schema.id, field.name
                ));
            }
            if let Some(base_val) = &field.enum_inline {
                validate_single_inline_block(
                    schema,
                    field,
                    "base",
                    base_val,
                    None,
                    None,
                    &mut failures,
                );
            }

            if let Some(changed_in) = &field.changed_in {
                for change in changed_in {
                    if let Some(ci_val) = &change.enum_inline {
                        let origin = format!("changed_in {}", change.rev);
                        validate_single_inline_block(
                            schema,
                            field,
                            &origin,
                            ci_val,
                            change.bit_width,
                            change.ty.as_ref(),
                            &mut failures,
                        );
                    }
                }

                // R5: base block == highest changed_in block
                let inline_changes: Vec<_> = changed_in
                    .iter()
                    .filter(|c| c.enum_inline.is_some())
                    .collect();

                if !inline_changes.is_empty() {
                    let mut highest_rev: Option<Rev> = None;
                    let mut highest_val: Option<&InlineEnumBlock> = None;

                    for change in &inline_changes {
                        if highest_rev.is_none() || Some(change.rev) > highest_rev {
                            highest_rev = Some(change.rev);
                            highest_val = change.enum_inline.as_ref();
                        }
                    }

                    if let Some(highest_val) = highest_val {
                        let base_val = field.enum_inline.as_ref();
                        if base_val != Some(highest_val) {
                            failures.push(format!(
                                "{}.{} (base): base enum_inline must equal highest changed_in (rev {}) block",
                                schema.id,
                                field.name,
                                highest_rev.map(|r| r.as_str()).unwrap_or("unknown")
                            ));
                        }
                    }
                }
            }
        }
    }

    if !failures.is_empty() {
        bail!(
            "inline enum validation failed with {} error(s):\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    Ok(())
}

pub fn validate_page_enum_refs(pages: &[PageSchema], enums: &[EnumSchema]) -> anyhow::Result<()> {
    let enum_ids: HashSet<&str> = enums.iter().map(|schema| schema.id.as_str()).collect();
    for page in pages {
        for field in &page.fields {
            if let Some(enum_ref) = &field.enum_ref {
                ensure!(
                    enum_ids.contains(enum_ref.as_str()),
                    "{}.{}: unknown enum_ref {}",
                    page.id,
                    field.name,
                    enum_ref
                );
            }
            // Validate each changed_in[].enum_ref through the same registry.
            if let Some(entries) = &field.changed_in {
                for entry in entries {
                    if let Some(ci_enum_ref) = &entry.enum_ref {
                        ensure!(
                            enum_ids.contains(ci_enum_ref.as_str()),
                            "{}.{}: changed_in[rev={}]: unknown enum_ref {}",
                            page.id,
                            field.name,
                            entry.rev,
                            ci_enum_ref
                        );
                    }
                }
            }
        }
    }

    Ok(())
}
