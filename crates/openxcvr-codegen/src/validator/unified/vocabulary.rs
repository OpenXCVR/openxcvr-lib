use std::collections::{BTreeMap, BTreeSet};

use crate::ir::unified::{ControlPlanCall, UnifiedConcept};
use crate::parser::unified::UnifiedSchemas;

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
