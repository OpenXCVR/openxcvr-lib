use std::collections::{BTreeMap, BTreeSet};

use crate::ir::schema_kinds::{UNIFIED_AREA_SCHEMA, UNIFIED_VOCABULARY_SCHEMA};
use crate::ir::unified::{ControlPlanCall, UnifiedConcept};
use crate::parser::unified::UnifiedSchemas;

const UNIFIED_CONCEPT_KINDS: &[&str] =
    &["text", "quantity", "flag", "enumeration", "count", "record"];
const UNIFIED_CARDINALITIES: &[&str] = &["module", "lane"];

/// Strict `snake_case` identifier: `^[a-z][a-z0-9]*(_[a-z0-9]+)*$`.
fn is_unified_snake(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_lowercase() {
        return false;
    }
    let mut prev_underscore = false;
    for &b in &bytes[1..] {
        if b == b'_' {
            if prev_underscore {
                return false;
            }
            prev_underscore = true;
        } else if b.is_ascii_lowercase() || b.is_ascii_digit() {
            prev_underscore = false;
        } else {
            return false;
        }
    }
    !prev_underscore
}

/// Unit identifier: `^[A-Za-z][A-Za-z0-9]*$`.
fn is_unified_unit(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes[0].is_ascii_alphabetic()
        && bytes[1..].iter().all(u8::is_ascii_alphanumeric)
}

fn is_nonempty_text(s: &str) -> bool {
    !s.trim().is_empty()
}

/// Validate unified vocabulary and area document structure (headers, naming,
/// uniqueness, kind-specific keys, declared references, composite roles,
/// flat records, inherited member cardinality, and descriptions).
pub(super) fn validate_unified_structure(unified: &UnifiedSchemas, failures: &mut Vec<String>) {
    let vocab = &unified.vocabulary;
    if vocab.schema != UNIFIED_VOCABULARY_SCHEMA || vocab.kind != "unified_vocabulary" {
        failures.push(format!(
            "unified: header schema/kind mismatch for a unified vocabulary (schema {:?}, kind {:?})",
            vocab.schema, vocab.kind
        ));
    }
    if vocab.id != "unified" {
        failures.push("unified: id must be 'unified'".to_string());
    }
    if !is_nonempty_text(&vocab.title) || vocab.title.contains('\n') {
        failures.push("unified: title is required".to_string());
    }

    let mut units = BTreeSet::new();
    for unit in &vocab.units {
        if !is_unified_unit(&unit.name) {
            failures.push(format!(
                "unified: unit name {:?} is not a unit name",
                unit.name
            ));
        } else if !units.insert(unit.name.as_str()) {
            failures.push(format!("unified: duplicate unit name {:?}", unit.name));
        }
        if !is_unified_snake(&unit.dimension) {
            failures.push(format!(
                "unified: unit {:?}: dimension {:?} is not snake_case",
                unit.name, unit.dimension
            ));
        }
        if !is_nonempty_text(&unit.description) {
            failures.push(format!(
                "unified: unit {:?}: description is required",
                unit.name
            ));
        }
    }

    let mut operation_names = BTreeSet::new();
    let mut operations: BTreeMap<&str, &[String]> = BTreeMap::new();
    for op in &vocab.operations {
        let name_ok = if !is_unified_snake(&op.name) {
            failures.push(format!(
                "unified: operation name {:?} is not snake_case",
                op.name
            ));
            false
        } else if !operation_names.insert(op.name.as_str()) {
            failures.push(format!("unified: duplicate operation name {:?}", op.name));
            false
        } else {
            true
        };
        if !is_nonempty_text(&op.description) {
            failures.push(format!(
                "unified: operation {:?}: description is required",
                op.name
            ));
        }
        let mut roles_ok = !op.roles.is_empty();
        if !roles_ok {
            failures.push(format!(
                "unified: operation {:?}: roles must be a non-empty list",
                op.name
            ));
        } else {
            let mut seen_roles = BTreeSet::new();
            for role in &op.roles {
                if !is_unified_snake(role) {
                    failures.push(format!(
                        "unified: operation {:?}: role {:?} is not snake_case",
                        op.name, role
                    ));
                    roles_ok = false;
                } else if !seen_roles.insert(role.as_str()) {
                    failures.push(format!(
                        "unified: operation {:?}: duplicate role {:?}",
                        op.name, role
                    ));
                    roles_ok = false;
                }
            }
        }
        if name_ok && roles_ok {
            operations.insert(op.name.as_str(), op.roles.as_slice());
        }
    }

    let mut enumerations = BTreeSet::new();
    for en in &vocab.enumerations {
        if !is_unified_snake(&en.name) {
            failures.push(format!(
                "unified: enumeration name {:?} is not snake_case",
                en.name
            ));
        } else if !enumerations.insert(en.name.as_str()) {
            failures.push(format!("unified: duplicate enumeration name {:?}", en.name));
        }
        if !is_nonempty_text(&en.description) {
            failures.push(format!(
                "unified: enumeration {:?}: description is required",
                en.name
            ));
        }
        if en.values.is_empty() {
            failures.push(format!(
                "unified: enumeration {:?}: values must be a non-empty list",
                en.name
            ));
            continue;
        }
        let mut seen_values = BTreeSet::new();
        for val in &en.values {
            if val.name == "none" {
                failures.push(format!(
                    "unified: enumeration {:?}: value 'none' is reserved",
                    en.name
                ));
            } else if !is_unified_snake(&val.name) {
                failures.push(format!(
                    "unified: enumeration {:?}: value {:?} is not snake_case",
                    en.name, val.name
                ));
            } else if !seen_values.insert(val.name.as_str()) {
                failures.push(format!(
                    "unified: enumeration {:?}: duplicate value {:?}",
                    en.name, val.name
                ));
            }
            if !is_nonempty_text(&val.description) {
                failures.push(format!(
                    "unified: enumeration {:?} value {:?}: description is required",
                    en.name, val.name
                ));
            }
        }
    }

    let mut areas = BTreeSet::new();
    let mut calls = BTreeSet::new();
    for area in &vocab.areas {
        if !is_unified_snake(&area.name) {
            failures.push(format!(
                "unified: area name {:?} is not snake_case",
                area.name
            ));
        } else if !areas.insert(area.name.as_str()) {
            failures.push(format!("unified: duplicate area name {:?}", area.name));
        }
        if !is_nonempty_text(&area.description) {
            failures.push(format!(
                "unified: area {:?}: description is required",
                area.name
            ));
        }
        if !is_unified_snake(&area.call) {
            failures.push(format!(
                "unified: area {:?}: call {:?} is not snake_case",
                area.name, area.call
            ));
        } else if !calls.insert(area.call.as_str()) {
            failures.push(format!("unified: duplicate area call {:?}", area.call));
        }
    }

    let mut seen_areas = BTreeSet::new();
    let mut concepts = BTreeSet::new();
    for doc in &unified.areas {
        if doc.schema != UNIFIED_AREA_SCHEMA || doc.kind != "unified_area" {
            failures.push(format!(
                "unified: area {:?}: header schema/kind mismatch for a unified area (schema {:?}, kind {:?})",
                doc.area, doc.schema, doc.kind
            ));
        }
        if !is_unified_snake(&doc.area) {
            failures.push(format!("unified: area {:?} is not snake_case", doc.area));
        } else if !areas.contains(doc.area.as_str()) {
            failures.push(format!(
                "unified: area {:?} is not a declared area",
                doc.area
            ));
        } else if !seen_areas.insert(doc.area.as_str()) {
            failures.push(format!("unified: area {:?} is already declared", doc.area));
        }

        for concept in &doc.concepts {
            check_unified_concept(
                concept,
                "",
                false,
                &units,
                &operations,
                &enumerations,
                &mut concepts,
                failures,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn check_unified_concept(
    concept: &UnifiedConcept,
    prefix: &str,
    in_member: bool,
    units: &BTreeSet<&str>,
    operations: &BTreeMap<&str, &[String]>,
    enumerations: &BTreeSet<&str>,
    concepts: &mut BTreeSet<String>,
    failures: &mut Vec<String>,
) {
    let full = if !is_unified_snake(&concept.name) {
        failures.push(format!(
            "unified: concept name {:?} is not snake_case",
            concept.name
        ));
        "<invalid>".to_string()
    } else {
        let full = if prefix.is_empty() {
            concept.name.clone()
        } else {
            format!("{prefix}.{}", concept.name)
        };
        if !concepts.insert(full.clone()) {
            failures.push(format!("unified: duplicate concept name '{full}'"));
        }
        full
    };

    if in_member {
        if concept.cardinality.is_some() {
            failures.push(format!(
                "unified: concept '{full}': cardinality is inherited from the record"
            ));
        }
    } else if !concept
        .cardinality
        .as_deref()
        .is_some_and(|c| UNIFIED_CARDINALITIES.contains(&c))
    {
        failures.push(format!(
            "unified: concept '{full}': cardinality must be 'module' or 'lane'"
        ));
    }

    if !is_nonempty_text(&concept.description) {
        failures.push(format!(
            "unified: concept '{full}': description is required"
        ));
    }

    let kind = concept.kind.as_str();
    if !UNIFIED_CONCEPT_KINDS.contains(&kind) {
        failures.push(format!(
            "unified: concept '{full}': kind {:?} is not a unified value kind",
            concept.kind
        ));
        return;
    }

    if kind == "quantity" {
        match concept.unit.as_deref() {
            None => failures.push(format!(
                "unified: concept '{full}': kind quantity requires unit"
            )),
            Some(unit) if !units.contains(unit) => failures.push(format!(
                "unified: concept '{full}': undeclared unit {unit:?}"
            )),
            Some(_) => {}
        }
    } else if concept.unit.is_some() {
        failures.push(format!(
            "unified: concept '{full}': unit is only valid on kind quantity"
        ));
    }

    if kind == "enumeration" {
        match concept.enumeration.as_deref() {
            None => failures.push(format!(
                "unified: concept '{full}': kind enumeration requires enumeration"
            )),
            Some(en) if !enumerations.contains(en) => failures.push(format!(
                "unified: concept '{full}': undeclared enumeration {en:?}"
            )),
            Some(_) => {}
        }
    } else if concept.enumeration.is_some() {
        failures.push(format!(
            "unified: concept '{full}': enumeration is only valid on kind enumeration"
        ));
    }

    if kind == "record" {
        if in_member {
            failures.push(format!("unified: concept '{full}': nested record"));
        } else {
            match concept.members.as_deref() {
                None | Some([]) => failures.push(format!(
                    "unified: concept '{full}': kind record requires members"
                )),
                Some(members) => {
                    for member in members {
                        check_unified_concept(
                            member,
                            &full,
                            true,
                            units,
                            operations,
                            enumerations,
                            concepts,
                            failures,
                        );
                    }
                }
            }
        }
    } else if concept.members.is_some() {
        failures.push(format!(
            "unified: concept '{full}': members are only valid on kind record"
        ));
    }

    if let Some(composite) = &concept.composite {
        if !matches!(kind, "quantity" | "count") {
            failures.push(format!(
                "unified: concept '{full}': composite is only valid on kind quantity or count"
            ));
        } else if let Some(&expected_roles) = operations.get(composite.operation.as_str()) {
            if composite.roles.as_slice() != expected_roles {
                failures.push(format!(
                    "unified: concept '{full}': composite roles {:?} do not equal operation {} roles {:?}",
                    composite.roles, composite.operation, expected_roles
                ));
            }
        } else {
            failures.push(format!(
                "unified: concept '{full}': undeclared operation {:?}",
                composite.operation
            ));
        }
    }
}

/// Codes are ABI identities, not vocabulary positions. Validate each namespace
/// independently; concept codes include record members across every area.
pub(super) fn validate_unified_codes(unified: &UnifiedSchemas, failures: &mut Vec<String>) {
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

pub(super) fn index_concepts<'a>(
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

// Health result shape and the join to a single reading are validated once;
// emitters and runtime need no independently maintained list of readings.
pub(super) fn validate_health_records(unified: &UnifiedSchemas, failures: &mut Vec<String>) {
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
                failures.push(format!(
                    "{}: expected a health record with four bounds, verdict and tripped_bound, matching a unique readings quantity",
                    record.name
                ));
            }
        }
    }
}

pub(super) fn validate_control_plans(unified: &UnifiedSchemas, failures: &mut Vec<String>) {
    let mut plans = BTreeSet::new();
    for area in &unified.areas {
        let plan_only = unified
            .vocabulary
            .areas
            .iter()
            .any(|a| a.name == area.area && a.plan_only);
        for concept in &area.concepts {
            if let Some(plan) = concept.plan {
                let cardinality = if plan == ControlPlanCall::TxDisable {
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
}

pub(super) fn validate_compliance_table_headers(
    unified: &UnifiedSchemas,
    failures: &mut Vec<String>,
) {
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
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
