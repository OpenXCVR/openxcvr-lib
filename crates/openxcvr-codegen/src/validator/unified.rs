use std::collections::{BTreeMap, BTreeSet, HashSet};

use anyhow::{bail, ensure, Context};

use crate::emitters::rust::catalog::{
    check_span_prerequisite, derive_rows, page_locations, parse_lsb_wide, spec_family,
    CatalogPageInfo, DerivedRow, EmittedBindingLsb, EmittedScaled, EmittedScaling,
};
use crate::ir::enums::{EntryValue, EnumEntry, EnumSchema, UnifiedCounterpart};
use crate::ir::pages::{CmisSmfLengthSpec, EnumNameBefore, PageField, PageSchema};
use crate::ir::unified::{
    ComplianceByte, ComplianceName, ComplianceSource, ComplianceTable, ComplianceTest,
    FamilySurface, ResolvedBinding, ResolvedCmisSmf, ResolvedCmisSmfExtension,
    ResolvedComplianceSource, ResolvedComplianceTest, ResolvedCounterpart, ResolvedEntryValue,
    ResolvedEnumEntry, ResolvedEvidence, ResolvedFactor, ResolvedVariantCase, RevisionSurface,
    UnifiedConcept, UnifiedModel,
};
use crate::ir::version::{applicable_revs, applicable_revs_for_entry, resolve_field_for_rev, Rev};
use crate::parser::unified::UnifiedSchemas;
use crate::presence::{classify_binding_presence, scalar_code_kind, EmittedPresence};

/// Catalog unit names that convert to a vocabulary dimension. A row unit
/// outside this table does not convert, whatever the schema string says.
const CATALOG_UNIT_DIMENSIONS: &[(&str, &[&str])] = &[
    ("Celsius", &["temperature"]),
    ("Volt", &["voltage"]),
    ("Ampere", &["current"]),
    ("Watt", &["optical_power", "electrical_power"]),
    ("DecibelMilliwatt", &["optical_power"]),
    ("Meter", &["length"]),
    ("Ratio", &["ratio"]),
    ("Decibel", &["signal_to_noise"]),
];

/// One family's pages, enumerations and catalog facts for
/// [`validate_unified_bindings`].
pub struct UnifiedFamilyInput<'a> {
    pub spec: &'a str,
    pub pages: &'a [PageSchema],
    pub enums: &'a [EnumSchema],
    pub catalog_info: &'a BTreeMap<String, CatalogPageInfo>,
}

/// Reject unified bindings the generator cannot prove, as one build failure.
///
/// Every violation is collected and returned together, sorted. Each message
/// names the family, the page id, the field and the concept. A failure about
/// one revision or one lane names that revision or lane too.
///
/// Field facts come from [`derive_rows`]. `provides` is read from the page
/// field whose name at the row's first covered family revision is the row
/// name (`renamed_from` / `aliased_to` included).
///
/// # Scale entries
///
/// A row providing the `scale` role is read through its enumeration, one
/// entry at a time. Inline entries are deserialized into [`EnumEntry`] the
/// same way [`validate_inline_enums`](super::validate_inline_enums) does, including entries carried on
/// variant cases. An entry carries the scale when it has `factor`.
/// `unified: none` is the explicit statement that the entry has no factor,
/// and that entry is accepted without one. Any other entry — a unified
/// value with no factor, or an entry that says nothing — is a build failure.
pub fn validate_unified_bindings(
    unified: &UnifiedSchemas,
    families: &[UnifiedFamilyInput<'_>],
) -> anyhow::Result<UnifiedModel> {
    let mut failures = Vec::new();
    validate_unified_codes(unified, &mut failures);
    let concepts = index_concepts(unified, &mut failures);
    validate_health_records(unified, &mut failures);
    let mut plans = std::collections::BTreeSet::new();
    for area in &unified.areas {
        let plan_only = unified
            .vocabulary
            .areas
            .iter()
            .any(|a| a.name == area.area && a.plan_only);
        for concept in &area.concepts {
            if let Some(plan) = concept.plan {
                let cardinality = if plan == crate::ir::unified::ControlPlanCall::TxDisable {
                    "lane"
                } else {
                    "module"
                };
                if !plan_only
                    || concept.kind != "flag"
                    || concept.cardinality.as_deref() != Some(cardinality)
                    || !plans.insert(plan)
                {
                    failures.push(format!(
                        "{}: {} must name a unique {cardinality} flag in a plan-only area",
                        concept.name,
                        plan.method()
                    ));
                }
            }
            if concept
                .members
                .iter()
                .flatten()
                .any(|member| member.plan.is_some())
            {
                failures.push(format!(
                    "{}: record members cannot declare control plans",
                    concept.name
                ));
            }
        }
    }

    for area in unified
        .areas
        .iter()
        .filter(|a| !a.compliance_tables.is_empty())
    {
        if !area.concepts.iter().any(|c| {
            c.name == "applications"
                && c.kind == "record"
                && c.cardinality.as_deref() == Some("module")
                && c.list == Some(true)
        }) {
            failures.push(format!(
                "{}: compliance_tables require an applications module record list",
                area.area
            ));
        }
        for table in &area.compliance_tables {
            if !matches!(table.spec.as_str(), "sff-8472" | "sff-8636")
                || !valid_name(&table.namespace)
                || table.passive.trim().is_empty()
                || table.revisions.is_empty()
                || table.sources.is_empty()
            {
                failures.push(format!(
                    "{}: invalid compliance table or missing passive-byte provenance",
                    table.namespace
                ));
            }
        }
    }
    let mut surfaces = Vec::new();
    for family in families {
        if let Some(surface) = validate_family(unified, &concepts, family, &mut failures) {
            surfaces.push(surface);
        }
    }
    failures.sort();
    failures.dedup();
    if failures.is_empty() {
        Ok(UnifiedModel {
            vocabulary: unified.vocabulary.clone(),
            areas: unified.areas.clone(),
            families: surfaces,
        })
    } else {
        bail!(
            "unified binding validation failed with {} error(s):\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}

/// Codes are ABI identities, not vocabulary positions. Validate each namespace
/// independently; concept codes include record members across every area.
fn validate_unified_codes(unified: &UnifiedSchemas, failures: &mut Vec<String>) {
    fn check(
        code: Option<i32>,
        item: String,
        seen: &mut BTreeMap<i32, String>,
        failures: &mut Vec<String>,
    ) {
        let Some(code) = code.filter(|code| *code > 0) else {
            failures.push(format!(
                "unified: {item} code must be an explicit positive int32 integer"
            ));
            return;
        };
        if let Some(previous) = seen.insert(code, item.clone()) {
            failures.push(format!(
                "unified: {item} duplicate code {code} (already used by {previous})"
            ));
        }
    }
    let mut areas = BTreeMap::new();
    for area in &unified.vocabulary.areas {
        check(
            area.code,
            format!("area {}", area.name),
            &mut areas,
            failures,
        );
    }
    for enumeration in &unified.vocabulary.enumerations {
        let mut values = BTreeMap::new();
        for value in &enumeration.values {
            check(
                value.code,
                format!("enumeration {} value {}", enumeration.name, value.name),
                &mut values,
                failures,
            );
        }
    }
    fn concepts(
        items: &[UnifiedConcept],
        prefix: &str,
        seen: &mut BTreeMap<i32, String>,
        failures: &mut Vec<String>,
    ) {
        for concept in items {
            let full = format!("{prefix}{}", concept.name);
            check(concept.code, format!("concept {full}"), seen, failures);
            if let Some(members) = &concept.members {
                concepts(members, &format!("{full}."), seen, failures);
            }
        }
    }
    let mut seen = BTreeMap::new();
    for area in &unified.areas {
        concepts(&area.concepts, "", &mut seen, failures);
    }
}

struct FamilyCtx<'a> {
    spec: &'a str,
    unified: &'a UnifiedSchemas,
    concepts: &'a BTreeMap<String, &'a UnifiedConcept>,
    enums: &'a [EnumSchema],
    revisions: &'a [((u8, u8), Rev)],
}

struct Accepted<'a> {
    full_name: &'a str,
    concept: &'a UnifiedConcept,
    role: Option<&'a str>,
}

struct BoundRow {
    page_id: String,
    /// Schema field name (`PageField::name`), used to find the field again.
    schema_name: String,
    /// Catalog row name for this span: the field name at the revisions it covers.
    row_name: String,
    field: String,
    concept: String,
    role: Option<String>,
    since: Option<(u8, u8)>,
    until: Option<(u8, u8)>,
    presence: EmittedPresence,
    selector_acquisition: bool,
    alternative: bool,
    project_lane: Option<u16>,
    instance: Option<crate::ir::pages::BindingInstance>,
    lsb: Option<EmittedBindingLsb>,
    omit_raw: Vec<u64>,
    omit_storage_byte: Option<u8>,
    cmis_smf: Option<ResolvedCmisSmf>,
    enum_name_before: Option<EnumNameBefore>,
    evidence: Vec<(Rev, ResolvedEvidence)>,
    lanes: Option<(i64, i64)>,
}

enum Lane {
    All,
    Index(i64),
}

fn index_concepts<'a>(
    unified: &'a UnifiedSchemas,
    failures: &mut Vec<String>,
) -> BTreeMap<String, &'a UnifiedConcept> {
    let mut concepts = BTreeMap::new();
    for area in &unified.areas {
        for concept in &area.concepts {
            insert_concept(&mut concepts, concept.name.clone(), concept, failures);
            if let Some(members) = &concept.members {
                for member in members {
                    insert_concept(
                        &mut concepts,
                        format!("{}.{}", concept.name, member.name),
                        member,
                        failures,
                    );
                }
            }
        }
    }
    // C constants and Rust variants flatten the record/member separator.
    // Check the entire concept namespace, not one area at a time.
    let mut identifiers = BTreeMap::new();
    for name in concepts.keys() {
        let identifier = name.replace('.', "_");
        if let Some(previous) = identifiers.insert(identifier.clone(), name) {
            failures.push(format!(
                "unified: concept {name} and concept {previous} identifier collision after replacing '.' with '_': {identifier}"
            ));
        }
    }
    concepts
}

// Health result shape and the join to a single reading are validated once;
// emitters and runtime need no independently maintained list of readings.
fn validate_health_records(unified: &UnifiedSchemas, failures: &mut Vec<String>) {
    let readings = unified.areas.iter().find(|a| a.area == "readings");
    let mut seen = BTreeSet::new();
    for area in &unified.areas {
        for record in &area.concepts {
            if record.members.iter().flatten().any(|m| m.reading.is_some()) {
                failures.push(format!(
                    "{}: reading is only valid on a health record",
                    record.name
                ));
            }
            if area.area != "health" && record.reading.is_none() {
                continue;
            }
            let reading = readings.and_then(|a| {
                a.concepts
                    .iter()
                    .find(|c| Some(&c.name) == record.reading.as_ref())
            });
            let expected = [
                "high_alarm",
                "low_alarm",
                "high_warning",
                "low_warning",
                "verdict",
                "tripped_bound",
            ];
            let valid = area.area == "health"
                && record.kind == "record"
                && record.list != Some(true)
                && reading.is_some_and(|r| {
                    r.kind == "quantity"
                        && r.list != Some(true)
                        && r.cardinality == record.cardinality
                        && record.members.as_deref().is_some_and(|members| {
                            members.len() == expected.len()
                                && members
                                    .iter()
                                    .zip(expected)
                                    .enumerate()
                                    .all(|(i, (m, name))| {
                                        m.name == name
                                            && m.list != Some(true)
                                            && m.composite.is_none()
                                            && match i {
                                                0..=3 => m.kind == "quantity" && m.unit == r.unit,
                                                4 => {
                                                    m.kind == "enumeration"
                                                        && m.enumeration.as_deref()
                                                            == Some("health_verdict")
                                                }
                                                _ => {
                                                    m.kind == "enumeration"
                                                        && m.enumeration.as_deref()
                                                            == Some("tripped_bound")
                                                }
                                            }
                                    })
                        })
                        && seen.insert(&r.name)
                });
            if !valid {
                failures.push(format!("{}: expected a health record with four bounds, verdict and tripped_bound, matching a unique readings quantity", record.name));
            }
        }
    }
}

fn insert_concept<'a>(
    concepts: &mut BTreeMap<String, &'a UnifiedConcept>,
    name: String,
    concept: &'a UnifiedConcept,
    failures: &mut Vec<String>,
) {
    if concepts.insert(name.clone(), concept).is_some() {
        failures.push(format!("unified: duplicate concept {name}"));
    }
}

fn validate_family(
    unified: &UnifiedSchemas,
    concepts: &BTreeMap<String, &UnifiedConcept>,
    family: &UnifiedFamilyInput<'_>,
    failures: &mut Vec<String>,
) -> Option<FamilySurface> {
    let Some(spec_family) = spec_family(family.spec) else {
        failures.push(format!("{}: unknown spec family", family.spec));
        return None;
    };
    let rows = match derive_rows(family.pages, family.spec, family.catalog_info) {
        Ok(rows) => rows,
        Err(err) => {
            failures.push(format!("{}: catalog derivation failed: {err}", family.spec));
            return None;
        }
    };
    let presence = match page_locations(family.pages, family.spec, family.catalog_info)
        .and_then(|pages| classify_binding_presence(&pages, spec_family, family.catalog_info))
    {
        Ok(presence) => presence,
        Err(error) => {
            failures.push(format!("{}: {error}", family.spec));
            return None;
        }
    };
    let revisions: Vec<((u8, u8), Rev)> = spec_family
        .revs
        .iter()
        .copied()
        .zip(spec_family.rev_domain())
        .collect();
    let ctx = FamilyCtx {
        spec: family.spec,
        unified,
        concepts,
        enums: family.enums,
        revisions: &revisions,
    };
    let domain: Vec<Rev> = revisions.iter().map(|(_, rev)| *rev).collect();
    let claims = field_claims(family.pages, &domain, spec_family.single_rev());
    let mut interpretations = Vec::new();
    for row in &rows {
        let Some(rev) = first_span_rev(row.since, row.until, &revisions) else {
            failures.push(unmatched_row(family.spec, &row.page_id, &row.name));
            continue;
        };
        let key = (row.page_id.clone(), rev, row.name.clone());
        let claimed = claims.get(&key).map(Vec::as_slice).unwrap_or(&[]);
        let field = match claimed {
            [field] => *field,
            [] => {
                failures.push(unmatched_row(family.spec, &row.page_id, &row.name));
                continue;
            }
            many => {
                failures.push(ambiguous_row(family.spec, &row.page_id, &row.name, many));
                continue;
            }
        };
        let Some(provides) = &field.provides else {
            continue;
        };
        for (index, (name, mapping)) in provides.bindings().enumerate() {
            interpretations.push((row, field, rev, index, name, mapping));
        }
    }
    let mut bindings = Vec::new();
    for (row, field, rev, index, name, mapping) in interpretations {
        let label = field_mention(&field.name, &row.name, rev);
        let role = mapping.and_then(|m| m.role.as_deref());
        let form = mapping.and_then(|m| m.form.as_deref());
        let Some(accepted) = accept_binding(&ctx, &row.page_id, &label, name, role, form, failures)
        else {
            continue;
        };
        let at = located(ctx.spec, &row.page_id, &label, accepted.full_name);
        let bound = |text: Option<&str>, key: &str| {
            text.map(|text| {
                revisions
                    .iter()
                    .find(|(_, rev)| rev.as_str() == text)
                    .map(|(version, _)| *version)
                    .ok_or_else(|| format!("{at}: invalid provides.{key} revision {text:?}"))
            })
            .transpose()
        };
        let (floor, ceiling) = match (
            bound(mapping.and_then(|m| m.since.as_deref()), "since"),
            bound(mapping.and_then(|m| m.until.as_deref()), "until"),
        ) {
            (Ok(floor), Ok(ceiling)) => (floor, ceiling),
            (Err(error), _) | (_, Err(error)) => {
                failures.push(error);
                continue;
            }
        };
        if floor.zip(ceiling).is_some_and(|(start, end)| start >= end) {
            failures.push(format!(
                "{at}: provides.until must be later than provides.since"
            ));
            continue;
        }
        let since = row.since.max(floor);
        let until = match (row.until, ceiling) {
            (Some(row), Some(binding)) => Some(row.min(binding)),
            (row, binding) => row.or(binding),
        };
        if first_span_rev(since, until, &revisions).is_none() {
            // A derived raw segment may end before the binding starts, e.g.
            // the row was renamed at the first revision of the binding.
            continue;
        }
        let condition = presence
            .get(&(row.page_id.clone(), field.name.clone(), index, None))
            .map(|classified| &classified.condition);
        let evidence = mapping.map_or(&[][..], |m| m.evidence.as_slice());
        let mut compiled = Vec::new();
        if !evidence.is_empty() {
            if accepted.concept.kind != "enumeration"
                || accepted.role.is_some()
                || row.instances.is_some()
                || condition.is_some()
                || mapping.is_some_and(|m| m.enum_name_before.is_some())
            {
                failures.push(format!("{at}: provides.evidence requires a direct, unconditional scalar enumeration binding"));
            }
            let allowed = unified_value_names(ctx.unified, accepted.concept).unwrap_or_default();
            let mut names = BTreeSet::new();
            for rule in evidence {
                if !valid_name(&rule.name)
                    || !names.insert(&rule.name)
                    || !allowed.contains(&rule.unified)
                    || rule.group.as_ref().is_some_and(|g| !allowed.contains(g))
                {
                    failures.push(format!(
                        "{at}: invalid provides.evidence rule {}",
                        rule.name
                    ));
                }
                let Some(classified) = presence.get(&(
                    row.page_id.clone(),
                    field.name.clone(),
                    index,
                    Some(rule.name.clone()),
                )) else {
                    continue;
                };
                let guard_until = rule.guard_before.as_ref().and_then(|guard| {
                    let guard_end = revisions
                        .iter()
                        .find(|(_, rev)| rev.as_str() == guard.until);
                    if guard_end.is_none_or(|(end, _)| {
                        !revisions.iter().any(|(version, _)| {
                            version < end && span_covers(since, until, *version)
                        })
                    }) {
                        failures.push(format!(
                            "{at}: invalid provides.evidence.guard_before bound for {}",
                            rule.name
                        ));
                    }
                    guard_end.map(|(version, _)| *version)
                });
                for &(version, rev) in &revisions {
                    if span_covers(since, until, version) {
                        let condition = match &classified.guard {
                            Some(guard) if guard_until.is_some_and(|end| version < end) => {
                                EmittedPresence::All(vec![
                                    guard.clone(),
                                    classified.condition.clone(),
                                ])
                            }
                            _ => classified.condition.clone(),
                        };
                        if let Err(error) =
                            check_span_prerequisite(&row.page_id, field, &condition, rev)
                        {
                            failures.push(format!("{at}: provides.evidence: {error}"));
                        }
                        compiled.push((
                            rev,
                            ResolvedEvidence {
                                rule: rule.clone(),
                                condition,
                            },
                        ));
                    }
                }
            }
        }
        if let Some(alias) = mapping.and_then(|m| m.enum_name_before.as_ref()) {
            let alias_end = revisions
                .iter()
                .find(|(_, rev)| rev.as_str() == alias.until);
            let enum_has_entry = field.enum_ref.as_ref().is_some_and(|id| {
                ctx.enums.iter().any(|schema| {
                    &schema.id == id && schema.entries.iter().any(|entry| entry.name == alias.entry)
                })
            });
            if accepted.concept.kind != "enumeration"
                || !valid_name(&alias.name)
                || !enum_has_entry
                || alias_end.is_none_or(|(end, _)| {
                    !revisions
                        .iter()
                        .any(|(version, _)| *version < *end && span_covers(since, until, *version))
                })
            {
                failures.push(format!(
                    "{at}: invalid provides.enum_name_before for {}",
                    alias.entry
                ));
            }
        }
        if let Some(condition) = condition {
            for &(version, rev) in &revisions {
                if span_covers(since, until, version) {
                    if let Err(error) = check_span_prerequisite(&row.page_id, field, condition, rev)
                    {
                        failures.push(format!("{at}: provides.present_when: {error}"));
                    }
                }
            }
        }
        let signed = matches!(row.kind, "I8" | "I16Be" | "I32Be");
        let lsb = mapping.and_then(|m| m.lsb_units.as_deref()).and_then(|text| {
            match parse_lsb_wide(text) {
                Ok((num, den, unit, None)) if num != 0
                    && needs_unit(&accepted.concept.kind, accepted.role)
                    && (matches!(row.scaling, EmittedScaling::None)
                        || (!signed && matches!(row.scaling, EmittedScaling::Scaled(EmittedScaled { signed: false, .. }))))
                    && scalar_code_kind(row.kind, u32::from(row.bit_width))
                    && row.kind != "F16Be" =>
                    Some(EmittedBindingLsb { num, den, unit }),
                _ => {
                    failures.push(format!("{at}: invalid provides.lsb_units {text:?}; expected an unsigned raw or fixed-scaled quantity or an unscaled signed raw quantity, and a positive LSB with unit"));
                    None
                }
            }
        });
        let omit_raw = mapping.map_or(&[][..], |m| m.omit_raw.as_slice());
        if !omit_raw.is_empty()
            && (!needs_unit(&accepted.concept.kind, accepted.role)
                || !scalar_code_kind(row.kind, u32::from(row.bit_width))
                || omit_raw
                    .iter()
                    .any(|&code| row.bit_width < 64 && code >> row.bit_width != 0)
                || omit_raw.iter().collect::<BTreeSet<_>>().len() != omit_raw.len())
        {
            failures.push(format!(
                "{at}: provides.omit_raw requires unique in-range scalar quantity codes"
            ));
        }
        let omit_storage = mapping.and_then(|m| m.omit_if_storage_byte);
        let omit_storage_byte = match omit_storage {
            None => None,
            Some(code) => {
                let quantity_direct =
                    accepted.role.is_none() && accepted.concept.kind == "quantity";
                let quantity_value =
                    accepted.role == Some("value") && accepted.concept.kind == "quantity";
                let one_byte = row.len == 1 && row.instances.is_none();
                if (quantity_direct || quantity_value) && one_byte && code <= u64::from(u8::MAX) {
                    Some(code as u8)
                } else {
                    failures.push(format!(
                        "{at}: provides.omit_if_storage_byte requires one in-range octet on a one-byte quantity value or direct binding"
                    ));
                    None
                }
            }
        };
        if accepted.role.is_some()
            && accepted
                .concept
                .composite
                .as_ref()
                .is_some_and(|c| c.operation == "agree_bounded")
        {
            // The combining operation consumes integer metres. Use the raw
            // row's validated rational, and restrict the extent to a domain
            // whose exact result also fits the public binary64 quantity.
            let integral_metres = matches!(row.scaling, EmittedScaling::Scaled(EmittedScaled {
                signed: false, num, den: 1, unit: "Meter", ..
            }) if num > 0);
            if accepted.concept.unit.as_deref() != Some("m")
                || row.kind != "U8"
                || row.bit_width != 8
                || row.instances.is_some()
                || !integral_metres
                || lsb.is_some()
                || !omit_raw.is_empty()
            {
                failures.push(format!("{at}: agree_bounded requires unsigned octet quantity operands with integral metre LSBs and no binding-level scaling or omission"));
            }
        }
        if accepted
            .concept
            .composite
            .as_ref()
            .is_some_and(|c| c.operation == "count_clear")
            && (accepted.concept.kind != "count"
                || accepted.role.is_none()
                || row.kind != "Bool"
                || row.bit_width != 1
                || row.instances.is_some()
                || !matches!(row.scaling, EmittedScaling::None))
        {
            failures.push(format!(
                "{at}: count_clear requires a count concept bound to scalar Boolean operands"
            ));
        }
        check_unit(
            ctx.unified,
            &at,
            accepted.concept,
            accepted.role,
            lsb.as_ref()
                .map(|lsb| lsb.unit)
                .or_else(|| row_unit(row))
                .or_else(|| {
                    mapping
                        .and_then(|item| item.cmis_smf_length.as_ref())
                        .map(|_| "Meter")
                }),
            failures,
        );
        let cmis_smf = mapping
            .and_then(|m| m.cmis_smf_length.as_ref())
            .and_then(|spec| {
                CmisSmfCheck {
                    at: &at,
                    concept: accepted.full_name,
                    role: accepted.role,
                    form,
                    primary: row,
                    plain: lsb.is_none()
                        && omit_raw.is_empty()
                        && omit_storage_byte.is_none()
                        && evidence.is_empty(),
                    rows: &rows,
                    pages: family.pages,
                    revisions: &revisions,
                    since,
                    until,
                    failures,
                }
                .compile(spec)
            });
        if accepted.concept.kind == "flag" && (row.kind != "Bool" || row.bit_width != 1) {
            failures.push(format!("{at}: a flag binding requires a Boolean field"));
        }
        let project_lane = mapping.and_then(|m| m.project_lane);
        let cardinality = accepted.concept.cardinality.as_deref().or_else(|| {
            let (parent, _) = accepted.full_name.split_once('.')?;
            ctx.concepts.get(parent)?.cardinality.as_deref()
        });
        let health_bound = accepted
            .full_name
            .split_once('.')
            .is_some_and(|(parent, _)| {
                ctx.concepts
                    .get(parent)
                    .is_some_and(|c| c.reading.is_some())
            });
        let instance = mapping.and_then(|m| m.instance);
        let source_instances = row.instances.as_ref();
        use crate::ir::pages::BindingInstance;
        let stride_lanes = match instance {
            Some(BindingInstance::Index(index)) => {
                if !source_instances.is_some_and(|dim| {
                    dim.index != "lane" && (dim.first..=dim.last).contains(&i64::from(index))
                }) || project_lane.is_some()
                    || !matches!(accepted.concept.kind.as_str(), "quantity" | "flag")
                    || accepted.role.is_some()
                    || accepted.concept.list == Some(true)
                {
                    failures.push(format!("{at}: provides.instance requires an in-range index of a non-lane dimension and a direct quantity or flag"));
                }
                None
            }
            Some(BindingInstance::LaneStride { first, step }) => {
                let lanes = source_instances.and_then(|dim| {
                    let (first, step) = (i64::from(first), i64::from(step));
                    (dim.index != "lane"
                        && step > 1
                        && first >= dim.first
                        && first - dim.first < step
                        && first <= dim.last
                        && (dim.last - dim.first + 1) % step == 0)
                        .then(|| (1, 1 + (dim.last - first) / step))
                });
                if lanes.is_none()
                    || project_lane.is_some()
                    || cardinality != Some("lane")
                    || accepted.concept.kind != "flag"
                    || row.kind != "Bool"
                    || accepted.role.is_some()
                    || accepted.concept.list == Some(true)
                {
                    failures.push(format!("{at}: a lane stride requires a complete regular group of non-lane Boolean instances and a direct lane flag"));
                }
                lanes
            }
            None => None,
        };
        if health_bound && instance.is_none() {
            failures.push(format!("{at}: a health bound requires provides.instance"));
        }
        let lane_source = source_instances.is_some_and(|instances| instances.index == "lane");
        if let Some(lane) = project_lane {
            if cardinality != Some("lane")
                || !matches!(accepted.concept.kind.as_str(), "quantity" | "flag")
                || accepted.concept.composite.is_some()
                || accepted.concept.list == Some(true)
                || accepted.full_name.contains('.')
            {
                failures.push(format!(
                    "{at}: provides.project_lane requires a direct lane quantity or flag"
                ));
            }
            if source_instances.is_some() {
                failures.push(format!(
                    "{at}: provides.project_lane requires a scalar source"
                ));
            }
            if lane != 1 {
                failures.push(format!("{at}: provides.project_lane must be 1"));
            }
        } else if cardinality == Some("lane")
            && !lane_source
            && stride_lanes.is_none()
            && !(health_bound && instance.is_some())
        {
            failures.push(format!("{at}: a lane concept without a lane source requires explicit provides.project_lane"));
        }
        let alternative = mapping.is_some_and(|m| m.alternative);
        if alternative
            && (cardinality != Some("module")
                || accepted.role.is_some()
                || accepted.concept.composite.is_some()
                || accepted.concept.list == Some(true)
                || (accepted.full_name.contains('.') && !health_bound)
                || (source_instances.is_some() && instance.is_none())
                || !scalar_code_kind(row.kind, u32::from(row.bit_width))
                || condition.is_none())
        {
            failures.push(format!(
                "{at}: provides.alternative requires a direct module-scoped scalar binding with provides.present_when"
            ));
        }
        let binding = BoundRow {
            page_id: row.page_id.clone(),
            schema_name: field.name.clone(),
            row_name: row.name.clone(),
            field: label,
            concept: accepted.full_name.to_string(),
            role: accepted.role.map(str::to_string),
            since,
            until,
            presence: condition.cloned().unwrap_or(EmittedPresence::Unconditional),
            selector_acquisition: selector_acquisition(&row.presence),
            alternative,
            project_lane,
            instance,
            lsb,
            omit_raw: omit_raw.to_vec(),
            omit_storage_byte,
            cmis_smf,
            enum_name_before: mapping.and_then(|m| m.enum_name_before.clone()),
            evidence: compiled,
            lanes: stride_lanes.or_else(|| {
                project_lane.map_or_else(
                    || source_instances.map(|instances| (instances.first, instances.last)),
                    |lane| Some((i64::from(lane), i64::from(lane))),
                )
            }),
        };
        if evidence.is_empty() {
            check_enums(
                &ctx,
                &at,
                field,
                &binding,
                accepted.concept,
                accepted.role,
                failures,
            );
        }
        bindings.push(binding);
    }
    check_duplicates(&ctx, &bindings, &revisions, failures);
    check_composites(&ctx, &bindings, failures);
    let mut surface = build_surface(family, &bindings, &rows, &revisions, failures);
    for table in unified
        .areas
        .iter()
        .flat_map(|area| &area.compliance_tables)
    {
        if table.spec != family.spec {
            continue;
        }
        let mut editions = BTreeSet::new();
        for edition in &table.revisions {
            let Some((index, (_, rev))) = revisions
                .iter()
                .enumerate()
                .find(|(_, (_, rev))| rev.as_str() == edition)
            else {
                failures.push(format!(
                    "{}: unknown compliance edition {edition}",
                    table.namespace
                ));
                continue;
            };
            if !editions.insert(index) {
                failures.push(format!(
                    "{}: duplicate compliance edition {edition}",
                    table.namespace
                ));
                continue;
            }
            let compiled = &mut surface.revisions[index].compliance;
            for source in &table.sources {
                match compile_compliance(
                    table,
                    source,
                    &rows,
                    family.enums,
                    *rev,
                    revisions[index].0,
                ) {
                    Ok(row)
                        if !compiled.iter().any(|prior| {
                            prior.at == row.at && prior.namespace == row.namespace
                        }) =>
                    {
                        compiled.push(row)
                    }
                    Ok(_) => failures.push(format!(
                        "{} {edition}: duplicate compliance source at byte {}",
                        table.namespace, source.byte
                    )),
                    Err(error) => failures.push(format!(
                        "{} {edition} byte {}: {error}",
                        table.namespace, source.byte
                    )),
                }
            }
        }
    }
    Some(surface)
}

/// The standard supplies positive byte-wide read-effect evidence. The catalog
/// must describe the referenced bits and must not contradict that evidence,
/// even through a different field name or an overlapping raw view.
fn compliance_byte(
    rows: &[DerivedRow],
    page_id: &str,
    byte: u8,
    mask: u8,
    edition: (u8, u8),
) -> anyhow::Result<ComplianceByte> {
    let footprints = |row: &DerivedRow| {
        let mut bits = 0;
        let mut cover = |offset: i64, bit: i64| {
            let from = 8 * (offset - i64::from(byte)) + bit;
            for wire_bit in 0..8 {
                if (from..from + i64::from(row.bit_width)).contains(&wire_bit) {
                    bits |= 1 << wire_bit;
                }
            }
        };
        if let Some(instances) = &row.instances {
            for (&offset, &bit) in instances.offsets.iter().zip(&instances.bit_offsets) {
                cover(offset, bit);
            }
        } else {
            cover(i64::from(row.offset), i64::from(row.bit_offset));
        }
        bits
    };
    let mut occupied = 0;
    let mut physical = None;
    let active = || {
        rows.iter()
            .filter(|row| span_covers(row.since, row.until, edition))
    };
    for row in active().filter(|row| row.page_id == page_id) {
        let bits = footprints(row);
        if bits != 0 {
            ensure!(!row.banked, "compliance read cannot select a bank");
            occupied |= bits;
            physical = Some((row.address, row.page));
        }
    }
    ensure!(
        mask != 0 && occupied & mask == mask,
        "compliance bit outside the {page_id}:{byte} catalog footprint"
    );
    let (address, page) = physical.context("no physical compliance byte")?;
    for row in active().filter(|row| row.address == address && row.page == page) {
        if footprints(row) != 0 {
            ensure!(
                row.access != "Wo" && row.read_effects.iter().all(|effect| *effect == "None"),
                "passive compliance read conflicts with {} at {page_id}:{byte}",
                row.name
            );
        }
    }
    Ok(ComplianceByte {
        address,
        page,
        byte,
    })
}

fn compile_compliance(
    table: &ComplianceTable,
    source: &ComplianceSource,
    rows: &[DerivedRow],
    enums: &[EnumSchema],
    rev: Rev,
    edition: (u8, u8),
) -> anyhow::Result<ResolvedComplianceSource> {
    let encoded = source.enum_ref.is_some();
    ensure!(
        encoded == source.bits.is_empty(),
        "expected exactly one of bits or enum_ref"
    );
    let test = |test: &ComplianceTest| -> anyhow::Result<ResolvedComplianceTest> {
        ensure!(test.equals & !test.mask == 0, "selector value outside mask");
        Ok(ResolvedComplianceTest {
            at: compliance_byte(
                rows,
                test.page.as_deref().unwrap_or(&table.page),
                test.byte,
                test.mask,
                edition,
            )?,
            mask: test.mask,
            equals: test.equals,
        })
    };
    let qualifier = source.qualifier.as_ref().map(test).transpose()?;
    let mut mask = if encoded { u8::MAX } else { 0 };
    for (&bit, name) in &source.bits {
        ensure!(bit < 8, "invalid wire bit {bit}");
        mask |= 1 << bit;
        match name {
            ComplianceName::Plain(name) => {
                ensure!(!name.trim().is_empty(), "empty compliance name")
            }
            ComplianceName::Qualified(names) => {
                let qualifier = qualifier
                    .as_ref()
                    .context("qualified compliance name needs a qualifier")?;
                ensure!(
                    qualifier.equals == 0
                        && !names.is_empty()
                        && names.iter().all(
                            |(raw, name)| raw & !qualifier.mask == 0 && !name.trim().is_empty()
                        ),
                    "invalid qualifier name or code"
                );
            }
        }
    }
    let names = if let Some(id) = &source.enum_ref {
        ensure!(
            rows.iter().any(|row| row.page_id == table.page
                && row.offset == u16::from(source.byte)
                && row.len == 1
                && row.bit_width == 8
                && row.instances.is_none()
                && row.enum_ref.as_ref() == Some(id)
                && span_covers(row.since, row.until, edition)),
            "missing one-byte catalog enumeration {id}"
        );
        let schema = enums
            .iter()
            .find(|schema| &schema.id == id)
            .with_context(|| format!("unknown compliance enumeration {id}"))?;
        schema
            .entries
            .iter()
            .filter_map(|entry| {
                let code = u8::try_from(entry.value.as_single()?).ok()?;
                if code == 0
                    || !entry_applies(entry, Some(rev))
                    || entry.name.starts_with("reserved")
                {
                    return None;
                }
                Some((code, entry.description.clone()?))
            })
            .collect()
    } else {
        Vec::new()
    };
    Ok(ResolvedComplianceSource {
        at: compliance_byte(rows, &table.page, source.byte, mask, edition)?,
        namespace: table.namespace.clone(),
        bits: source.bits.clone(),
        names,
        when: source.when.iter().map(test).collect::<Result<_, _>>()?,
        direct_when: source.direct_when.as_ref().map(test).transpose()?,
        qualifier,
    })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The bindings in force at each family revision, from the rows
/// [`validate_family`] checked. Enumeration entries and variant cases are
/// resolved with the same revision filter as the checks.
fn build_surface(
    family: &UnifiedFamilyInput<'_>,
    bindings: &[BoundRow],
    rows: &[DerivedRow],
    revisions: &[((u8, u8), Rev)],
    failures: &mut Vec<String>,
) -> FamilySurface {
    let mut revision_surfaces = Vec::with_capacity(revisions.len());
    for &((major, minor), rev) in revisions {
        let mut at = Vec::new();
        for binding in bindings {
            if !span_covers(binding.since, binding.until, (major, minor)) {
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
                    .any(|(end, r)| r.as_str() == alias.until && (major, minor) < *end)
                {
                    for entry in entries.iter_mut().filter(|entry| entry.name == alias.entry) {
                        entry.name.clone_from(&alias.name);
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
            major,
            minor,
            bindings: at,
            compliance: Vec::new(),
            has_vdm_advertisement: family.spec == "cmis"
                && rows.iter().any(|row| {
                    row.page_id == "CmisPage2FhVdmAdvertisement"
                        && row.name == "vdm_support"
                        && span_covers(row.since, row.until, (major, minor))
                }),
        });
    }
    FamilySurface {
        spec: family.spec.to_string(),
        revisions: revision_surfaces,
    }
}

fn page_field<'a>(pages: &'a [PageSchema], page_id: &str, name: &str) -> Option<&'a PageField> {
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
        if let Ok(parsed) = decode_inline(inline) {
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
    variants: &serde_norway::Value,
    enums: &[EnumSchema],
    rev: Rev,
) -> anyhow::Result<(Option<String>, Vec<ResolvedVariantCase>)> {
    let discriminator = variants
        .get("discriminator")
        .and_then(|value| value.as_mapping())
        .and_then(|map| map.get("field"))
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let Some(cases) = variants.get("cases").and_then(|value| value.as_sequence()) else {
        return Ok((discriminator, Vec::new()));
    };
    let mut resolved = Vec::new();
    let mut codes = HashSet::new();
    for case in cases {
        let Some(map) = case.as_mapping() else {
            continue;
        };
        let when = when_code(map.get("when"))?;
        ensure!(codes.insert(when), "duplicate variant selector code {when}");
        let enum_ref = map
            .get("enum_ref")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let mut entries = Vec::new();
        if let Some(id) = enum_ref.as_deref() {
            entries.extend(enum_ref_entries(id, enums, rev));
        }
        if let Some(inline) = map.get("enum_inline") {
            if let Ok(parsed) = decode_inline(inline) {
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

fn when_code(value: Option<&serde_norway::Value>) -> anyhow::Result<u64> {
    let value = value.map(|value| value.get("value").unwrap_or(value));
    if let Some(flag) = value.and_then(serde_norway::Value::as_bool) {
        return Ok(u64::from(flag));
    }
    // Keep the previous integer token interpretation, including decimal
    // strings, without making quoted booleans into native booleans.
    let token = value.map(yaml_scalar).unwrap_or_default();
    token.parse::<u64>().with_context(|| {
        format!("variant case `when` is not an unsigned code or native boolean ({token:?})")
    })
}

fn yaml_scalar(value: &serde_norway::Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_string();
    }
    if let Some(number) = value.as_i64() {
        return number.to_string();
    }
    if let Some(number) = value.as_u64() {
        return number.to_string();
    }
    if let Some(number) = value.as_f64() {
        if number.is_finite() && number.fract() == 0.0 && number.abs() < 1e15 {
            return format!("{}", number as i64);
        }
        return format!("{number}");
    }
    format!("{value:?}")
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

/// `(page_id, revision, name at that revision)` for every field, at the
/// revisions where the field applies.
///
/// A single-revision family emits the unresolved field, so that revision is
/// keyed by `field.name`. Every other revision uses
/// [`resolve_field_for_rev`], and only inside the field's own window: outside
/// it the field does not exist, even where its resolved name equals the name
/// of a field that does.
fn field_claims<'a>(
    pages: &'a [PageSchema],
    revisions: &[Rev],
    single_rev: bool,
) -> BTreeMap<(String, Rev, String), Vec<&'a PageField>> {
    let mut claims: BTreeMap<(String, Rev, String), Vec<&PageField>> = BTreeMap::new();
    for page in pages {
        for field in &page.fields {
            let applicable = applicable_revs(field, revisions);
            for &rev in revisions {
                if !single_rev && !applicable.contains(&rev) {
                    continue;
                }
                let name = if single_rev {
                    field.name.clone()
                } else {
                    resolve_field_for_rev(field, rev).name
                };
                claims
                    .entry((page.id.clone(), rev, name))
                    .or_default()
                    .push(field);
            }
        }
    }
    claims
}

fn first_span_rev(
    since: Option<(u8, u8)>,
    until: Option<(u8, u8)>,
    revisions: &[((u8, u8), Rev)],
) -> Option<Rev> {
    revisions.iter().find_map(|((major, minor), rev)| {
        span_covers(since, until, (*major, *minor)).then_some(*rev)
    })
}

fn field_mention(schema_name: &str, row_name: &str, rev: Rev) -> String {
    if schema_name == row_name {
        schema_name.to_string()
    } else {
        format!("{schema_name} (named {row_name} at {})", rev.as_str())
    }
}

fn unmatched_row(spec: &str, page_id: &str, row_name: &str) -> String {
    format!("{spec} {page_id}.{row_name}: catalog row matches no field")
}

fn ambiguous_row(spec: &str, page_id: &str, row_name: &str, fields: &[&PageField]) -> String {
    let names = fields
        .iter()
        .map(|field| field.name.as_str())
        .collect::<Vec<_>>()
        .join(" and ");
    format!("{spec} {page_id}.{row_name}: catalog row is claimed by {names}")
}

fn located(spec: &str, page_id: &str, field: &str, concept: &str) -> String {
    format!("{spec} {page_id}.{field}: concept {concept}")
}

fn accept_binding<'a>(
    ctx: &FamilyCtx<'a>,
    page_id: &str,
    field: &str,
    name: &'a str,
    role: Option<&'a str>,
    form: Option<&'a str>,
    failures: &mut Vec<String>,
) -> Option<Accepted<'a>> {
    let at = located(ctx.spec, page_id, field, name);
    let Some(concept) = ctx.concepts.get(name).copied() else {
        failures.push(format!("{at} is not a declared concept"));
        return None;
    };
    if let Some(form) = form {
        if form != "direct" {
            failures.push(format!("{at}: unknown provides.form {form:?}"));
            return None;
        }
        let error = if role.is_some() {
            Some("form direct cannot carry a role")
        } else if concept.kind == "record" {
            Some("form direct cannot bind a record")
        } else if concept.list == Some(true) {
            Some("form direct cannot bind a list")
        } else if concept.kind != "quantity" {
            Some("form direct requires a quantity")
        } else if concept.composite.is_none() {
            Some("form direct requires a composite quantity")
        } else {
            None
        };
        if let Some(error) = error {
            failures.push(format!("{at}: {error}"));
            return None;
        }
        return Some(Accepted {
            full_name: name,
            concept,
            role: None,
        });
    }
    let error = match (role, &concept.composite) {
        (None, _) if concept.kind == "record" => {
            Some("is a record and cannot be bound directly".to_string())
        }
        (None, Some(_)) => Some("is composite and cannot be bound directly".to_string()),
        (Some(_), None) => Some("is not a composite concept".to_string()),
        (Some(role), Some(composite)) if !composite.roles.iter().any(|r| r == role) => {
            Some(format!("has no role {role}"))
        }
        _ => None,
    };
    if let Some(error) = error {
        failures.push(format!("{at} {error}"));
        return None;
    }
    Some(Accepted {
        full_name: name,
        concept,
        role,
    })
}

fn selector_acquisition(presence: &EmittedPresence) -> bool {
    match presence {
        EmittedPresence::Equals(prerequisite) | EmittedPresence::Compare { prerequisite, .. } => {
            prerequisite.content_switch.is_some()
        }
        EmittedPresence::All(parts) | EmittedPresence::Any(parts) => {
            parts.iter().any(selector_acquisition)
        }
        _ => false,
    }
}

fn needs_unit(kind: &str, role: Option<&str>) -> bool {
    kind == "quantity" && role != Some("scale")
}

fn check_unit(
    unified: &UnifiedSchemas,
    at: &str,
    concept: &UnifiedConcept,
    role: Option<&str>,
    unit: Option<&str>,
    failures: &mut Vec<String>,
) {
    if !needs_unit(concept.kind.as_str(), role) {
        return;
    }
    let Some(dimension) = concept_dimension(unified, concept) else {
        failures.push(format!("{at} has no declared unit"));
        return;
    };
    let Some(unit) = unit else {
        failures.push(format!("{at} requires a convertible unit"));
        return;
    };
    if !unit_converts(unit, dimension) {
        failures.push(format!(
            "{at} unit {unit:?} cannot convert to dimension {dimension}"
        ));
    }
}

fn concept_dimension<'a>(unified: &'a UnifiedSchemas, concept: &UnifiedConcept) -> Option<&'a str> {
    let unit = concept.unit.as_deref()?;
    unified
        .vocabulary
        .units
        .iter()
        .find(|candidate| candidate.name == unit)
        .map(|candidate| candidate.dimension.as_str())
}

fn row_unit(row: &DerivedRow) -> Option<&str> {
    match &row.scaling {
        EmittedScaling::Scaled(scaled) => Some(scaled.unit),
        EmittedScaling::Linear { internal, .. } | EmittedScaling::Polynomial { internal, .. } => {
            Some(internal.unit)
        }
        EmittedScaling::F16 { unit } => Some(*unit),
        EmittedScaling::None | EmittedScaling::Other { .. } => row.unit.as_deref(),
    }
}

fn unit_converts(unit: &str, dimension: &str) -> bool {
    CATALOG_UNIT_DIMENSIONS
        .iter()
        .any(|(name, dimensions)| *name == unit && dimensions.contains(&dimension))
}

fn check_enums(
    ctx: &FamilyCtx<'_>,
    at: &str,
    field: &PageField,
    binding: &BoundRow,
    concept: &UnifiedConcept,
    role: Option<&str>,
    failures: &mut Vec<String>,
) {
    let enumeration = role.is_none() && concept.kind == "enumeration";
    let scale = role == Some("scale");
    if !enumeration && !scale {
        return;
    }
    let allowed = if enumeration {
        match unified_value_names(ctx.unified, concept) {
            Ok(names) => Some(names),
            Err(err) => {
                failures.push(format!("{at} {err}"));
                None
            }
        }
    } else {
        None
    };
    // The entries are resolved per revision, so each failure names the
    // revisions where it holds: one message per failure, not one per revision.
    let mut revisions_of: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut saw_revision = false;
    for ((major, minor), rev) in ctx.revisions {
        if !span_covers(binding.since, binding.until, (*major, *minor)) {
            continue;
        }
        saw_revision = true;
        let resolved = resolve_field_for_rev(field, *rev);
        let mut at_rev = Vec::new();
        check_resolved_enums(
            at,
            &resolved,
            ctx.enums,
            Some(*rev),
            enumeration,
            scale,
            allowed.as_ref(),
            &mut at_rev,
        );
        for message in at_rev {
            revisions_of.entry(message).or_default().push(rev.as_str());
        }
    }
    for (message, revs) in revisions_of {
        failures.push(format!("{message} (at {})", revs.join(", ")));
    }
    if !saw_revision {
        check_resolved_enums(
            at,
            field,
            ctx.enums,
            None,
            enumeration,
            scale,
            allowed.as_ref(),
            failures,
        );
    }
}

fn unified_value_names(
    unified: &UnifiedSchemas,
    concept: &UnifiedConcept,
) -> Result<BTreeSet<String>, String> {
    let Some(name) = concept.enumeration.as_deref() else {
        return Err("has no unified enumeration".to_string());
    };
    let Some(enumeration) = unified
        .vocabulary
        .enumerations
        .iter()
        .find(|candidate| candidate.name == name)
    else {
        return Err(format!("enumeration {name} is not declared"));
    };
    Ok(enumeration
        .values
        .iter()
        .map(|value| value.name.clone())
        .collect())
}

/// Scale-operand entries, and enumeration-concept entries, of one resolved field.
///
/// A scale entry carries its factor, or it carries `unified: none` as the
/// explicit statement that it has no factor. An enumeration-concept entry
/// carries `unified` (a declared value, or `none`).
#[allow(clippy::too_many_arguments)]
fn check_resolved_enums(
    at: &str,
    field: &PageField,
    enums: &[EnumSchema],
    rev: Option<Rev>,
    enumeration: bool,
    scale: bool,
    allowed: Option<&BTreeSet<String>>,
    failures: &mut Vec<String>,
) {
    let mut found = false;
    let mut entries = Vec::new();
    if let Some(id) = &field.enum_ref {
        push_enum_ref(at, id, enums, rev, &mut entries, &mut found, failures);
    }
    if let Some(inline) = &field.enum_inline {
        push_inline(at, inline, rev, &mut entries, &mut found, failures);
    }
    push_variant_cases(
        at,
        field,
        enums,
        rev,
        &mut entries,
        &mut found,
        failures,
        enumeration,
    );
    if !found {
        failures.push(format!("{at} does not decode with an enumeration"));
        return;
    }
    if enumeration {
        for entry in &entries {
            match &entry.unified {
                None => failures.push(format!(
                    "{at} enumeration entry {} has no unified value",
                    entry.name
                )),
                Some(UnifiedCounterpart::None) => {}
                Some(UnifiedCounterpart::Value(value)) => {
                    if let Some(allowed) = allowed {
                        if !allowed.contains(value) {
                            failures.push(format!(
                                "{at} enumeration entry {} unified value {value} is not declared",
                                entry.name
                            ));
                        }
                    }
                }
            }
        }
    }
    if scale {
        check_scale_entries(at, &entries, failures);
    }
}

/// Read a scale operand's enumeration entries.
///
/// An entry carries the scale when `factor` is present. `unified: none` is
/// the explicit statement that the entry has no factor; that entry is
/// accepted without one. A unified value with no factor, or an entry that
/// says nothing, is a build failure.
fn check_scale_entries(at: &str, entries: &[EnumEntry], failures: &mut Vec<String>) {
    for entry in entries {
        let states_no_factor = matches!(entry.unified, Some(UnifiedCounterpart::None));
        if entry.factor.is_none() && !states_no_factor {
            failures.push(format!(
                "{at} enumeration entry {} has no factor; unified: none states that it has none",
                entry.name
            ));
        }
    }
}

fn push_enum_ref(
    at: &str,
    id: &str,
    enums: &[EnumSchema],
    rev: Option<Rev>,
    entries: &mut Vec<EnumEntry>,
    found: &mut bool,
    failures: &mut Vec<String>,
) {
    *found = true;
    // Entries are judged at the row's own revision, range entries included,
    // exactly as inline entries are. Not `resolve_enum_entries_for_rev`: it
    // resolves over the enumeration's spec domain (CMIS for a shared SFF-8024
    // enumeration, so nothing applies at an SFF revision) and drops ranges.
    match enums.iter().find(|schema| schema.id == id) {
        Some(schema) => entries.extend(
            schema
                .entries
                .iter()
                .filter(|entry| entry_applies(entry, rev))
                .cloned(),
        ),
        None => failures.push(format!("{at} enum_ref {id} is not a family enumeration")),
    }
}

fn push_inline(
    at: &str,
    value: &serde_norway::Value,
    rev: Option<Rev>,
    entries: &mut Vec<EnumEntry>,
    found: &mut bool,
    failures: &mut Vec<String>,
) {
    *found = true;
    match decode_inline(value) {
        Ok(parsed) => entries.extend(parsed.into_iter().filter(|entry| entry_applies(entry, rev))),
        Err(err) => failures.push(format!("{at} {err}")),
    }
}

#[allow(clippy::too_many_arguments)]
fn push_variant_cases(
    at: &str,
    field: &PageField,
    enums: &[EnumSchema],
    rev: Option<Rev>,
    entries: &mut Vec<EnumEntry>,
    found: &mut bool,
    failures: &mut Vec<String>,
    enumeration: bool,
) {
    let Some(variants) = &field.variants else {
        return;
    };
    let Some(cases) = variants.get("cases").and_then(|value| value.as_sequence()) else {
        return;
    };
    // An enumeration concept used to treat the whole variants block as decoded
    // when any case carried an enumeration. A block that mixes those cases
    // with a case that does not decode through an enumeration is rejected.
    if enumeration {
        let mut decoded = 0usize;
        let mut plain = 0usize;
        for case in cases {
            let Some(map) = case.as_mapping() else {
                continue;
            };
            if case_has_enumeration(map) {
                decoded += 1;
            } else {
                plain += 1;
            }
        }
        if decoded > 0 && plain > 0 {
            failures.push(format!(
                "{at} variants mix a case that decodes through an enumeration with a case that does not"
            ));
            *found = true;
            return;
        }
    }
    for case in cases {
        let Some(map) = case.as_mapping() else {
            continue;
        };
        if let Some(id) = map.get("enum_ref").and_then(|value| value.as_str()) {
            push_enum_ref(at, id, enums, rev, entries, found, failures);
        }
        if let Some(inline) = map.get("enum_inline") {
            push_inline(at, inline, rev, entries, found, failures);
        }
    }
}

fn case_has_enumeration(map: &serde_norway::Mapping) -> bool {
    map.get("enum_ref")
        .and_then(|value| value.as_str())
        .is_some()
        || map.get("enum_inline").is_some()
}

/// `None` keeps every entry (a row whose span covers no family revision).
/// A revision keeps the entry when [`applicable_revs_for_entry`] says so.
fn entry_applies(entry: &EnumEntry, rev: Option<Rev>) -> bool {
    match rev {
        None => true,
        Some(rev) => applicable_revs_for_entry(entry, &[rev]).contains(&rev),
    }
}

/// Deserialize `enum_inline` entries the way [`validate_inline_enums`](super::validate_inline_enums) does,
/// including single-value and range entry variants.
fn decode_inline(value: &serde_norway::Value) -> Result<Vec<EnumEntry>, String> {
    let Some(entries) = value.as_sequence() else {
        return Err("enum_inline must be a sequence".to_string());
    };
    if entries.is_empty() {
        return Err("enum_inline sequence is empty".to_string());
    }
    let mut parsed = Vec::with_capacity(entries.len());
    for entry in entries {
        parsed.push(
            serde_norway::from_value(entry.clone())
                .map_err(|err| format!("failed to parse enum_inline entry: {err}"))?,
        );
    }
    Ok(parsed)
}

struct CmisSmfCheck<'a> {
    at: &'a str,
    concept: &'a str,
    role: Option<&'a str>,
    form: Option<&'a str>,
    primary: &'a DerivedRow,
    plain: bool,
    rows: &'a [DerivedRow],
    pages: &'a [PageSchema],
    revisions: &'a [((u8, u8), Rev)],
    since: Option<(u8, u8)>,
    until: Option<(u8, u8)>,
    failures: &'a mut Vec<String>,
}

impl CmisSmfCheck<'_> {
    fn fail(&mut self, detail: impl Into<String>) {
        let detail = detail.into();
        self.failures.push(format!("{}: {detail}", self.at));
    }

    fn compile(mut self, spec: &CmisSmfLengthSpec) -> Option<ResolvedCmisSmf> {
        let mut ok = true;
        if self.concept != "reach.smf" || self.role.is_some() || self.form != Some("direct") {
            self.fail("cmis_smf_length is only the direct reach.smf conversion");
            ok = false;
        }
        if !self.plain {
            self.fail("cmis_smf_length cannot carry an LSB, omission, or evidence");
            ok = false;
        }
        let primary = self.primary;
        if primary.bit_offset != 0
            || primary.bit_width != 6
            || primary.kind != "U6"
            || primary.len != 1
            || primary.instances.is_some()
        {
            self.fail("cmis_smf_length requires the six-bit base at bit 0 of one octet");
            ok = false;
        }
        let factors_m = match metre_factors(&spec.factors_m) {
            Some(factors) if (2..=3).contains(&factors.len()) => factors,
            Some(_) => {
                self.fail("cmis_smf_length.factors_m lists selectors 0 and 1, and optionally 2");
                ok = false;
                Vec::new()
            }
            None => {
                self.fail("cmis_smf_length.factors_m must be positive metre factors");
                ok = false;
                Vec::new()
            }
        };
        let extension = spec
            .extension
            .as_ref()
            .and_then(|extension| self.extension(extension, &mut ok));
        ok.then_some(ResolvedCmisSmf {
            factors_m,
            extension,
        })
    }

    fn extension(
        &mut self,
        extension: &crate::ir::pages::CmisSmfExtensionSpec,
        ok: &mut bool,
    ) -> Option<ResolvedCmisSmfExtension> {
        let factors = match metre_factors(&extension.factors_m) {
            Some(factors) if factors.len() == 4 => factors,
            _ => {
                self.fail(
                    "cmis_smf_length.extension.factors_m requires four positive metre factors",
                );
                *ok = false;
                Vec::new()
            }
        };
        if extension.field == self.primary.name {
            self.fail("cmis_smf_length.extension.field cannot be the primary row");
            *ok = false;
        }
        if let Some(field) = page_field(self.pages, &self.primary.page_id, &extension.field) {
            if field
                .provides
                .as_ref()
                .is_some_and(|provides| provides.bindings().any(|(name, _)| name == "reach.smf"))
            {
                self.fail("cmis_smf_length.extension is not a reach.smf operand");
                *ok = false;
            }
        } else {
            self.fail(format!(
                "cmis_smf_length.extension.field {:?} is not on {}",
                extension.field, self.primary.page_id
            ));
            *ok = false;
        }
        for &(version, _) in self.revisions {
            if !span_covers(self.since, self.until, version) {
                continue;
            }
            let covering: Vec<_> = self
                .rows
                .iter()
                .filter(|candidate| {
                    candidate.page_id == self.primary.page_id
                        && candidate.name == extension.field
                        && span_covers(candidate.since, candidate.until, version)
                })
                .collect();
            let shaped = matches!(
                covering.as_slice(),
                [candidate]
                    if candidate.bit_offset == 6
                        && candidate.bit_width == 2
                        && candidate.kind == "U2"
                        && candidate.len == 1
                        && candidate.instances.is_none()
            );
            if !shaped {
                self.fail(format!(
                    "cmis_smf_length.extension {:?} at {}.{} must be bits 7:6 of one octet",
                    extension.field, version.0, version.1
                ));
                *ok = false;
            }
        }
        Some(ResolvedCmisSmfExtension {
            page_id: self.primary.page_id.clone(),
            field: extension.field.clone(),
            factors_m: factors,
        })
    }
}

fn metre_factors(values: &[u64]) -> Option<Vec<u32>> {
    values
        .iter()
        .map(|value| u32::try_from(*value).ok().filter(|factor| *factor > 0))
        .collect()
}

fn span_covers(since: Option<(u8, u8)>, until: Option<(u8, u8)>, rev: (u8, u8)) -> bool {
    since.is_none_or(|start| start <= rev) && until.is_none_or(|end| rev < end)
}

fn overlapping_lane(left: Option<(i64, i64)>, right: Option<(i64, i64)>) -> Option<Lane> {
    match (left, right) {
        (None, None) => Some(Lane::All),
        (None, Some((first, _))) | (Some((first, _)), None) => Some(Lane::Index(first)),
        (Some((left_first, left_last)), Some((right_first, right_last))) => {
            let first = left_first.max(right_first);
            let last = left_last.min(right_last);
            (first <= last).then_some(Lane::Index(first))
        }
    }
}

fn lane_label(lane: &Lane) -> String {
    match lane {
        Lane::All => "all".to_string(),
        Lane::Index(index) => index.to_string(),
    }
}

fn check_duplicates(
    ctx: &FamilyCtx<'_>,
    bindings: &[BoundRow],
    revisions: &[((u8, u8), Rev)],
    failures: &mut Vec<String>,
) {
    for (index, left) in bindings.iter().enumerate() {
        for right in bindings.iter().skip(index + 1) {
            if left.concept != right.concept || left.role != right.role {
                continue;
            }
            // Explicit, individually validated alternatives may coexist only
            // when they name distinct catalog rows. Every other overlap is
            // still checked by revision and lane below.
            if left.alternative
                && right.alternative
                && (left.page_id != right.page_id || left.row_name != right.row_name)
            {
                continue;
            }
            // Record-list instance indices are local to their schema page.
            // This does not relax scalar or same-page duplicate detection.
            if left.page_id != right.page_id
                && left.lanes.is_some()
                && right.lanes.is_some()
                && left.concept.split_once('.').is_some_and(|(parent, _)| {
                    ctx.concepts
                        .get(parent)
                        .is_some_and(|c| c.list == Some(true))
                })
            {
                continue;
            }
            let Some(lane) = overlapping_lane(left.lanes, right.lanes) else {
                continue;
            };
            let role = match &left.role {
                Some(role) => format!(" role {role}"),
                None => String::new(),
            };
            for ((major, minor), _) in revisions {
                if span_covers(left.since, left.until, (*major, *minor))
                    && span_covers(right.since, right.until, (*major, *minor))
                {
                    failures.push(format!(
                        "{} {}.{} and {}.{}: concept {}{role} for lane {} at revision {major}.{minor}",
                        ctx.spec,
                        left.page_id,
                        left.field,
                        right.page_id,
                        right.field,
                        left.concept,
                        lane_label(&lane),
                    ));
                }
            }
        }
    }
}

fn check_composites(ctx: &FamilyCtx<'_>, bindings: &[BoundRow], failures: &mut Vec<String>) {
    for (name, concept) in ctx.concepts {
        let Some(composite) = &concept.composite else {
            continue;
        };
        let labels = binding_labels(bindings, name);
        match ctx
            .unified
            .vocabulary
            .operations
            .iter()
            .find(|operation| operation.name == composite.operation)
        {
            None => failures.push(with_fields(
                ctx.spec,
                &labels,
                &format!(
                    "concept {name} operation {} is outside the closed set",
                    composite.operation
                ),
            )),
            Some(operation) if operation.roles != composite.roles => failures.push(with_fields(
                ctx.spec,
                &labels,
                &format!(
                    "concept {name} roles [{}] differ from operation {} roles [{}]",
                    composite.roles.join(", "),
                    operation.name,
                    operation.roles.join(", ")
                ),
            )),
            Some(_) => {}
        }
        for ((major, minor), _) in ctx.revisions {
            let rows: Vec<&BoundRow> = bindings
                .iter()
                .filter(|binding| {
                    binding.concept == *name
                        && span_covers(binding.since, binding.until, (*major, *minor))
                })
                .collect();
            // No binding at this revision is allowed. Each overlapping-lane
            // group is then either one direct form or the complete role set.
            // Predicates do not split a group; disjoint lanes and revision
            // spans are separate groups.
            for group in lane_groups(&rows) {
                let directs = group
                    .iter()
                    .filter(|binding| binding.role.is_none())
                    .count();
                let mut roles: BTreeMap<&str, Vec<&BoundRow>> = BTreeMap::new();
                for binding in group.iter().filter(|binding| binding.role.is_some()) {
                    if let Some(role) = binding.role.as_deref() {
                        roles.entry(role).or_default().push(binding);
                    }
                }
                let present = binding_labels_of(group.iter().copied());
                let lane = lane_label(&representative_lane(&group));
                if directs > 0 && !roles.is_empty() {
                    failures.push(with_fields(
                        ctx.spec,
                        &present,
                        &format!(
                            "concept {name} at revision {major}.{minor} for lane {lane} binds a direct form and a composed role"
                        ),
                    ));
                    continue;
                }
                if directs > 1 {
                    failures.push(with_fields(
                        ctx.spec,
                        &present,
                        &format!(
                            "concept {name} at revision {major}.{minor} for lane {lane} has multiple direct bindings"
                        ),
                    ));
                    continue;
                }
                if directs == 1 {
                    continue;
                }
                for role in &composite.roles {
                    if roles.contains_key(role.as_str()) {
                        continue;
                    }
                    failures.push(with_fields(
                        ctx.spec,
                        &present,
                        &format!(
                            "concept {name} at revision {major}.{minor} is missing role {role}"
                        ),
                    ));
                }
            }
        }
    }
}

fn lane_groups<'a>(rows: &[&'a BoundRow]) -> Vec<Vec<&'a BoundRow>> {
    fn find(parent: &mut [usize], mut index: usize) -> usize {
        while parent[index] != index {
            parent[index] = parent[parent[index]];
            index = parent[index];
        }
        index
    }
    let mut parent: Vec<usize> = (0..rows.len()).collect();
    for left in 0..rows.len() {
        for right in left + 1..rows.len() {
            if overlapping_lane(rows[left].lanes, rows[right].lanes).is_some() {
                let root = find(&mut parent, left);
                let other = find(&mut parent, right);
                parent[other] = root;
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<&BoundRow>> = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        groups
            .entry(find(&mut parent, index))
            .or_default()
            .push(row);
    }
    groups.into_values().collect()
}

fn representative_lane(group: &[&BoundRow]) -> Lane {
    if let Some(lane) = group.iter().find_map(|row| row.lanes) {
        return overlapping_lane(Some(lane), Some(lane)).unwrap_or(Lane::All);
    }
    Lane::All
}

fn binding_labels(bindings: &[BoundRow], concept: &str) -> String {
    binding_labels_of(bindings.iter().filter(|binding| binding.concept == concept))
}

fn binding_labels_of<'a>(bindings: impl IntoIterator<Item = &'a BoundRow>) -> String {
    let mut labels: Vec<String> = bindings
        .into_iter()
        .map(|binding| format!("{}.{}", binding.page_id, binding.field))
        .collect();
    labels.sort();
    labels.dedup();
    labels.join(" and ")
}

fn with_fields(spec: &str, labels: &str, rest: &str) -> String {
    if labels.is_empty() {
        format!("{spec}: {rest}")
    } else {
        format!("{spec} {labels}: {rest}")
    }
}
