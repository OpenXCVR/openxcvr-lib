use std::collections::{BTreeMap, BTreeSet};

use crate::ir::catalog::{page_locations, spec_family};
use crate::ir::enums::{EnumEntry, EnumSchema, UnifiedCounterpart};
use crate::ir::field_meta::InlineEnumBlock;
use crate::ir::pages::{
    BindingInstance, CmisSmfExtensionSpec, CmisSmfLengthSpec, PageField, PageSchema,
};
use crate::ir::presence::EmittedPresence;
use crate::ir::unified::{
    EmittedBindingLsb, FamilySurface, ResolvedCmisSmf, ResolvedCmisSmfExtension, ResolvedEvidence,
    UnifiedConcept,
};
use crate::ir::version::{applicable_revs, resolve_field_for_rev, Rev};
use crate::lower::{
    check_span_prerequisite, derive_rows, parse_lsb_wide, DerivedRow, EmittedScaled, EmittedScaling,
};
use crate::parser::unified::UnifiedSchemas;
use crate::presence::{classify_binding_presence, scalar_code_kind};

use super::compliance::compile_family_compliance;
use super::surface::{build_surface, page_field};
use super::vocabulary::valid_name;
use super::{entry_applies, span_covers, Accepted, BoundRow, FamilyCtx, Lane, UnifiedFamilyInput};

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

pub(super) fn validate_family(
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
    let revisions = spec_family.rev_domain();
    let ctx = FamilyCtx {
        spec: family.spec,
        unified,
        concepts,
        enums: family.enums,
        revisions,
    };
    let claims = field_claims(family.pages, revisions, spec_family.single_rev());
    let mut interpretations = Vec::new();
    for row in &rows {
        let Some(rev) = first_span_rev(row.since, row.until, revisions) else {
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
                    .copied()
                    .find(|rev| rev.as_str() == text)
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
        if first_span_rev(since, until, revisions).is_none() {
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
                failures.push(format!(
                    "{at}: provides.evidence requires a direct, unconditional scalar enumeration binding"
                ));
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
                        .copied()
                        .find(|r| r.as_str() == guard.until);
                    if guard_end.is_none_or(|end| {
                        !revisions
                            .iter()
                            .copied()
                            .any(|r| r < end && span_covers(since, until, r))
                    }) {
                        failures.push(format!(
                            "{at}: invalid provides.evidence.guard_before bound for {}",
                            rule.name
                        ));
                    }
                    guard_end
                });
                for &rev in revisions {
                    if span_covers(since, until, rev) {
                        let condition = match &classified.guard {
                            Some(guard) if guard_until.is_some_and(|end| rev < end) => {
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
                .copied()
                .find(|r| r.as_str() == alias.until);
            if accepted.concept.kind != "enumeration"
                || !valid_name(&alias.name)
                || alias_end.is_none_or(|end| {
                    !revisions
                        .iter()
                        .copied()
                        .any(|r| r < end && span_covers(since, until, r))
                })
            {
                failures.push(format!(
                    "{at}: invalid provides.enum_name_before for {}",
                    alias.entry
                ));
            }
        }
        if let Some(condition) = condition {
            for &rev in revisions {
                if span_covers(since, until, rev) {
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
                    revisions,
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
            failures.push(format!(
                "{at}: a lane concept without a lane source requires explicit provides.project_lane"
            ));
        }
        let count_offset = mapping.and_then(|m| m.count_offset);
        if count_offset == Some(0)
            || count_offset.is_some()
                && (accepted.concept.kind != "count"
                    || accepted.role.is_some()
                    || accepted.full_name.contains('.')
                    || cardinality != Some("module")
                    || source_instances.is_some()
                    || field.encoding.is_some()
                    || !row.kind.starts_with('U')
                    || row.bit_width > 32)
        {
            failures.push(format!(
                "{at}: provides.count_offset requires a nonzero offset on a direct module count of one unsigned code"
            ));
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
            count_offset: count_offset.unwrap_or(0),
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
    check_duplicates(&ctx, &bindings, revisions, failures);
    check_composites(&ctx, &bindings, failures);
    let mut surface = build_surface(family, &bindings, &rows, revisions, failures);
    compile_family_compliance(unified, family, &rows, revisions, &mut surface, failures);
    Some(surface)
}

/// `(page_id, revision, name at that revision)` for every field, at the
/// revisions where the field applies.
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

fn first_span_rev(since: Option<Rev>, until: Option<Rev>, revisions: &[Rev]) -> Option<Rev> {
    revisions
        .iter()
        .copied()
        .find(|&rev| span_covers(since, until, rev))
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
    let mut revisions_of: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut saw_revision = false;
    for &rev in ctx.revisions {
        if !span_covers(binding.since, binding.until, rev) {
            continue;
        }
        saw_revision = true;
        let resolved = resolve_field_for_rev(field, rev);
        let mut at_rev = Vec::new();
        check_resolved_enums(
            at,
            &resolved,
            ctx.enums,
            Some(rev),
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
    inline: &InlineEnumBlock,
    rev: Option<Rev>,
    entries: &mut Vec<EnumEntry>,
    found: &mut bool,
    failures: &mut Vec<String>,
) {
    *found = true;
    match inline.decode_strict() {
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
    let Some(cases) = field.variants.as_ref().and_then(|v| v.sequence_cases()) else {
        return;
    };
    if enumeration {
        let mut decoded = 0usize;
        let mut plain = 0usize;
        for case in cases {
            if case.non_mapping {
                continue;
            }
            if case.enum_ref.is_some() || case.enum_inline.is_some() {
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
        if case.non_mapping {
            continue;
        }
        if let Some(id) = case.enum_ref.as_deref() {
            push_enum_ref(at, id, enums, rev, entries, found, failures);
        }
        if let Some(inline) = &case.enum_inline {
            push_inline(at, inline, rev, entries, found, failures);
        }
    }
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
    revisions: &'a [Rev],
    since: Option<Rev>,
    until: Option<Rev>,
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
        extension: &CmisSmfExtensionSpec,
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
        for &rev in self.revisions {
            if !span_covers(self.since, self.until, rev) {
                continue;
            }
            let covering: Vec<_> = self
                .rows
                .iter()
                .filter(|candidate| {
                    candidate.page_id == self.primary.page_id
                        && candidate.name == extension.field
                        && span_covers(candidate.since, candidate.until, rev)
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
                    "cmis_smf_length.extension {:?} at {} must be bits 7:6 of one octet",
                    extension.field,
                    rev.as_str()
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
    revisions: &[Rev],
    failures: &mut Vec<String>,
) {
    for (index, left) in bindings.iter().enumerate() {
        for right in bindings.iter().skip(index + 1) {
            if left.concept != right.concept || left.role != right.role {
                continue;
            }
            if left.alternative
                && right.alternative
                && (left.page_id != right.page_id || left.row_name != right.row_name)
            {
                continue;
            }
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
            for &rev in revisions {
                if span_covers(left.since, left.until, rev)
                    && span_covers(right.since, right.until, rev)
                {
                    failures.push(format!(
                        "{} {}.{} and {}.{}: concept {}{role} for lane {} at revision {}",
                        ctx.spec,
                        left.page_id,
                        left.field,
                        right.page_id,
                        right.field,
                        left.concept,
                        lane_label(&lane),
                        rev.as_str(),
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
        for &rev in ctx.revisions {
            let rows: Vec<&BoundRow> = bindings
                .iter()
                .filter(|binding| {
                    binding.concept == *name && span_covers(binding.since, binding.until, rev)
                })
                .collect();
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
                            "concept {name} at revision {} for lane {lane} binds a direct form and a composed role",
                            rev.as_str()
                        ),
                    ));
                    continue;
                }
                if directs > 1 {
                    failures.push(with_fields(
                        ctx.spec,
                        &present,
                        &format!(
                            "concept {name} at revision {} for lane {lane} has multiple direct bindings",
                            rev.as_str()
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
                            "concept {name} at revision {} is missing role {role}",
                            rev.as_str()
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
