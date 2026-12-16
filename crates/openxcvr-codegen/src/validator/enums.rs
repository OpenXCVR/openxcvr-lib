use std::collections::{BTreeSet, HashSet};

use anyhow::{bail, ensure, Context};

use crate::ir::enums::{EntryValue, EnumEntry, EnumSchema};
use crate::ir::pages::{FieldType, PageField, PageSchema};
use crate::ir::version::{Family, Rev};

pub fn validate_enums(schemas: &[EnumSchema]) -> anyhow::Result<()> {
    ensure!(!schemas.is_empty(), "no enum schemas loaded");

    let mut ids = HashSet::new();
    for schema in schemas {
        ensure!(
            schema.schema == "openxcvr.enum.v2",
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
///
/// Contract (schema-owned DPSM repair, spec § 2.2):
///
/// 1. `since`/`until` must be known family revision strings (`Rev::parse`
///    over 3.0/4.0/5.0/5.1/5.2/5.3/5.4); `5.5`, `3.1`, `4`, `v4.0` are errors
///    naming the entry and value.
/// 2. The applicability window over the known family domain must be
///    non-empty — equal, inverted and empty-intersection windows are
///    errors, never silently unreachable entries.
/// 3. Entry revision metadata — including rejected unsupported markers — is
///    CMIS-only: `spec.id` must be `cmis`. No CMIS revision domain is ever
///    applied to SFF.
/// 4. `changed_in`/`renamed_from`/`aliased_to` are declared but
///    not implemented; any presence rejects. This slice does not claim
///    the full enum vocabulary.
///
/// The raw-union duplicate/overlap rules stay revision-blind: entries with
/// the same value or overlapping ranges are rejected by `validate_enums`
/// regardless of their revision windows.
fn validate_enum_revision_metadata(schemas: &[EnumSchema]) -> anyhow::Result<()> {
    use crate::ir::version::{applicable_revs_for_entry, Rev};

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
                let has_family = spec_id
                    .and_then(crate::ir::version::Family::from_spec_id)
                    .is_some();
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
            // Must run before the window check: the resolver contract panics
            // on unvalidated rev strings.
            for (key, value) in [("since", &entry.since), ("until", &entry.until)] {
                if let Some(raw) = value {
                    Rev::parse(raw).with_context(|| {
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
                let family_revs = crate::ir::version::family_revs_for_spec(
                    schema.spec.as_ref().map(|s| s.id.as_str()),
                );
                ensure!(
                    !applicable_revs_for_entry(entry, family_revs).is_empty(),
                    "{}.{}: empty revision window (since {:?}, until {:?}) over the family domain",
                    schema.id,
                    entry.name,
                    entry.since,
                    entry.until
                );
            }
        }
    }

    Ok(())
}

struct E2cExemption {
    page_ids: &'static [&'static str],
    field_name: &'static str,
    expected_codes: &'static [u64],
    primary_source: &'static str,
}

/// Partial inline enum blocks whose printed spec tables omit some wire codes (§A4).
const E2C_PARTIAL_CODE_TABLES: &[E2cExemption] = &[
    // 1. C-CMIS 1.4 Table 11 pp.19-20: tx_filter_type codes 1..=3 printed.
    E2cExemption {
        page_ids: &["CCmisPage31hMediaLaneProvisioning"],
        field_name: "tx_filter_type",
        expected_codes: &[1, 2, 3],
        primary_source: "C-CMIS 1.4 Table 11 pp.19-20",
    },
    // 1a. C-CMIS 01.0 Table 10 p.17, 01.1 Table 10 p.17, 01.2 Table 11 p.18
    // and 01.3 Table 11 p.19 print the same three tx filter codes and no others.
    E2cExemption {
        page_ids: &[
            "CCmis10Page31hMediaLaneProvisioning",
            "CCmis11Page31hMediaLaneProvisioning",
            "CCmis12Page31hMediaLaneProvisioning",
            "CCmis13Page31hMediaLaneProvisioning",
        ],
        field_name: "tx_filter_type",
        expected_codes: &[1, 2, 3],
        primary_source:
            "C-CMIS 01.0 Table 10 p.17; 01.1 Table 10 p.17; 01.2 Table 11 p.18; 01.3 Table 11 p.19",
    },
    // 1b. C-CMIS 1.5 Table 11 p.23: tx_filter_type codes 1..=3 printed
    // (same partial table as 1.4, own page id per the revision-suffixed
    // companion namespace).
    E2cExemption {
        page_ids: &["CCmis15Page31hMediaLaneProvisioning"],
        field_name: "tx_filter_type",
        expected_codes: &[1, 2, 3],
        primary_source: "C-CMIS 1.5 Table 11 p.23",
    },
    // 1c. C-CMIS 1.5 Table 13 p.27: txFilterTypeValue codes 1..=3 printed
    // (new in 1.5, the applied-value readback of tx_filter_type).
    E2cExemption {
        page_ids: &["CCmis15Page33hMediaLaneFlagsAndStatus"],
        field_name: "tx_filter_type_value",
        expected_codes: &[1, 2, 3],
        primary_source: "C-CMIS 1.5 Table 13 p.27",
    },
    // 2. CMIS 5.3 Table 8-166 p.269: commit_redirection code 1b printed.
    E2cExemption {
        page_ids: &["CmisPage1DhHostLaneSwitching"],
        field_name: "commit_redirection",
        expected_codes: &[1],
        primary_source: "CMIS 5.3 Table 8-166 p.269",
    },
    // 2b. CMIS 5.4 Table 8-196 p.318: commit_media_lane_redirection code 1b
    // printed (Page 6Dh media lane switching; WO/SC commit trigger).
    E2cExemption {
        page_ids: &["CmisPage6DhMediaLaneSwitching"],
        field_name: "commit_media_lane_redirection",
        expected_codes: &[1],
        primary_source: "CMIS 5.4 Table 8-196 p.318",
    },
    // 3. CMIS 5.3 Table 8-169 p.273: monitored_resource codes 0..=7 and 15 printed.
    E2cExemption {
        page_ids: &["CmisPage20hVdmDescriptors1To64"],
        field_name: "monitored_resource",
        expected_codes: &[0, 1, 2, 3, 4, 5, 6, 7, 15],
        primary_source: "CMIS 5.3 Table 8-169 p.273",
    },
    // 4. ELSFP 1.0 Table 6 p.20: save_restore_status codes 01h-08h printed.
    E2cExemption {
        page_ids: &["ElsfpPage1ahLaneMgmt"],
        field_name: "save_restore_status",
        expected_codes: &[1, 2, 3, 4, 5, 6, 7, 8],
        primary_source: "ELSFP 1.0 Table 6 p.20",
    },
];

fn lookup_e2c(page_id: &str, field_name: &str) -> Option<&'static E2cExemption> {
    E2C_PARTIAL_CODE_TABLES
        .iter()
        .find(|e| e.field_name == field_name && e.page_ids.contains(&page_id))
}

fn field_type_inline_bit_width(ty: &FieldType) -> Option<u32> {
    match ty {
        FieldType::Bool => Some(1),
        FieldType::U2 => Some(2),
        FieldType::U3 => Some(3),
        FieldType::U4 => Some(4),
        FieldType::U5 => Some(5),
        FieldType::U6 => Some(6),
        FieldType::U7 => Some(7),
        FieldType::U8 | FieldType::I8 => Some(8),
        FieldType::U16Be
        | FieldType::I16Be
        | FieldType::U16Le
        | FieldType::F16Be
        | FieldType::X16Be => Some(16),
        FieldType::U32Be | FieldType::I32Be => Some(32),
        FieldType::U64Le | FieldType::U64Be => Some(64),
        FieldType::Ascii
        | FieldType::Bitmap
        | FieldType::Bytes
        | FieldType::Composite
        | FieldType::EnumRef => None,
    }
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
        if let Some(w) = field_type_inline_bit_width(ty) {
            return Ok(w);
        }
    }
    if let Some(w) = field.bit_width {
        return Ok(w);
    }
    if let Some(w) = field_type_inline_bit_width(&field.ty) {
        return Ok(w);
    }
    bail!(
        "cannot resolve effective bit width for field '{}' (type '{:?}')",
        field.name,
        field.ty
    )
}

fn check_negative_value(entry_val: &serde_norway::Value) -> Option<i64> {
    if let Some(map) = entry_val.as_mapping() {
        if let Some(val) = map.get("value") {
            if let Some(i) = val.as_i64() {
                if i < 0 {
                    return Some(i);
                }
            }
            if let Some(s) = val.as_str() {
                for part in s.split("..") {
                    let trimmed = part.trim();
                    if trimmed.starts_with('-') {
                        if let Ok(i) = trimmed.parse::<i64>() {
                            if i < 0 {
                                return Some(i);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

fn validate_single_inline_block(
    schema: &PageSchema,
    field: &PageField,
    block_origin: &str,
    block_val: &serde_norway::Value,
    ci_bit_width: Option<u32>,
    ci_ty: Option<&FieldType>,
    failures: &mut Vec<String>,
) {
    let entries_seq = match block_val.as_sequence() {
        Some(s) => s,
        None => {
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

    for entry_val in entries_seq {
        let is_neg = check_negative_value(entry_val);
        if let Some(neg) = is_neg {
            failures.push(format!(
                "{}.{} ({block_origin}): negative value in enum_inline: {neg}",
                schema.id, field.name
            ));
            has_negative = true;
        }

        let entry: EnumEntry = match serde_norway::from_value(entry_val.clone()) {
            Ok(e) => e,
            Err(err) => {
                failures.push(format!(
                    "{}.{} ({block_origin}): failed to parse entry: {err}",
                    schema.id, field.name
                ));
                continue;
            }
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
        if !names.insert(entry.name.clone()) {
            failures.push(format!(
                "{}.{} ({block_origin}): duplicate entry name '{}'",
                schema.id, field.name, entry.name
            ));
        }

        if is_neg.is_some() {
            continue;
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

    // Exemption E2-c (spec-verified partial code tables)
    if let Some(e2c) = lookup_e2c(&schema.id, &field.name) {
        // R1: Width fit
        for &(_start, end) in &entry_spans {
            if end > max_val {
                failures.push(format!(
                    "{}.{} ({block_origin}): value {end} exceeds width {w} (max {max_val})",
                    schema.id, field.name
                ));
            }
        }

        // R4: Totality over expected printed code set
        let expected_set: BTreeSet<u64> = e2c.expected_codes.iter().copied().collect();
        if covered != expected_set {
            let missing: Vec<_> = expected_set.difference(&covered).copied().collect();
            let extra: Vec<_> = covered.difference(&expected_set).copied().collect();
            failures.push(format!(
                "{}.{} ({block_origin}): covered set does not match printed code set from {} (missing: {missing:?}, extra: {extra:?})",
                schema.id, field.name, e2c.primary_source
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
    use crate::ir::version::Rev;
    let mut failures: Vec<String> = Vec::new();

    for schema in schemas {
        for field in &schema.fields {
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
                    let mut highest_val: Option<&serde_norway::Value> = None;
                    let mut parse_failed = false;

                    for change in &inline_changes {
                        match Rev::parse(&change.rev) {
                            Ok(rev) => {
                                if highest_rev.is_none() || Some(rev) > highest_rev {
                                    highest_rev = Some(rev);
                                    highest_val = change.enum_inline.as_ref();
                                }
                            }
                            Err(err) => {
                                failures.push(format!(
                                    "{}.{} (changed_in {}): invalid revision: {err}",
                                    schema.id, field.name, change.rev
                                ));
                                parse_failed = true;
                            }
                        }
                    }

                    if !parse_failed {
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
            // : validate each changed_in[].enum_ref through the same
            // registry.  A typo in a versioned enum_ref would otherwise silently
            // produce wrong per-rev output.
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
