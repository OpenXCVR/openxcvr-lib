//! Language-neutral lowering of [`UnifiedModel`] (`ir::unified_lower`).
//!
//! Flattens unified concepts, validates area/kind/cardinality invariants,
//! classifies area callability and carrier shapes (lane arrays, record lists,
//! lane records), and builds edition-level support matrix rows once for all
//! unified targets (Rust, C, Markdown, Python, Go, PHP, and future JSON Schema
//! / FFI generators).
//!
//! Strictly DAG-clean: depends only on `crate::ir::*`.

use std::collections::{BTreeSet, HashMap};

use anyhow::{bail, Context};

use crate::ir::unified::{
    ControlPlanCall, RevisionSurface, UnifiedArea, UnifiedAreaDocument, UnifiedConcept,
    UnifiedModel,
};

/// The five areas aggregated into the C `openxcvr_unified_summary` struct.
pub const SUMMARY_AREAS: [&str; 5] = ["identity", "media", "readings", "health", "status"];

/// Canonical value kind of a unified concept or record member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnifiedValueKind {
    Text,
    Count,
    Flag,
    /// Numeric quantity in any unit other than `dBm`.
    Quantity,
    /// Optical power quantity in `dBm` (`kind: quantity`, `unit: dBm`),
    /// represented with explicit `no_power` handling across targets.
    Dbm,
    Enumeration,
    Record,
}

impl UnifiedValueKind {
    pub fn parse(kind: &str, unit: Option<&str>, name: &str) -> anyhow::Result<Self> {
        Ok(match kind {
            "text" => Self::Text,
            "count" => Self::Count,
            "flag" => Self::Flag,
            "quantity" if unit == Some("dBm") => Self::Dbm,
            "quantity" => Self::Quantity,
            "enumeration" => Self::Enumeration,
            "record" => Self::Record,
            other => bail!("concept {name} has unknown kind {other}"),
        })
    }

    /// Rust `ConceptKind` variant name (`Dbm` is still `ConceptKind::Quantity`).
    pub const fn rust_concept_kind(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Count => "Count",
            Self::Flag => "Flag",
            Self::Quantity | Self::Dbm => "Quantity",
            Self::Enumeration => "Enumeration",
            Self::Record => "Record",
        }
    }

    /// Canonical schema/descriptor kind name (`"dbm"` for dBm quantities).
    pub const fn descriptor_kind(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Count => "count",
            Self::Flag => "flag",
            Self::Quantity => "quantity",
            Self::Dbm => "dbm",
            Self::Enumeration => "enumeration",
            Self::Record => "record",
        }
    }

    pub const fn is_lane_storage_kind(self) -> bool {
        matches!(
            self,
            Self::Quantity
                | Self::Dbm
                | Self::Count
                | Self::Record
                | Self::Flag
                | Self::Enumeration
        )
    }
}

/// Effective cardinality of a unified concept (record members inherit their
/// parent record's cardinality).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnifiedCardinality {
    Module,
    Lane,
}

impl UnifiedCardinality {
    pub fn parse(cardinality: &str, name: &str) -> anyhow::Result<Self> {
        match cardinality {
            "module" => Ok(Self::Module),
            "lane" => Ok(Self::Lane),
            other => bail!("concept {name} has unknown cardinality {other}"),
        }
    }

    pub const fn is_lane(self) -> bool {
        matches!(self, Self::Lane)
    }

    pub const fn rust_variant(self) -> &'static str {
        match self {
            Self::Module => "Module",
            Self::Lane => "Lane",
        }
    }
}

/// One flattened concept (top-level concept or record member), in area
/// document order.
#[derive(Debug, Clone)]
pub struct LoweredConcept<'a> {
    pub area: &'a str,
    pub plan_only: bool,
    /// Full dotted concept name (e.g. `"date_code.year"`).
    pub full_name: String,
    /// Underscore-joined identifier stem (`full_name.replace('.', "_")`).
    pub snake_ident: String,
    pub source: &'a UnifiedConcept,
    pub code: Option<i32>,
    pub kind: UnifiedValueKind,
    /// Effective cardinality (members inherit parent's cardinality).
    pub cardinality: UnifiedCardinality,
    /// True for record members, false for top-level concepts.
    pub is_member: bool,
    /// True when this is a member of a `lane`-cardinality parent record.
    pub inherited_lane: bool,
    pub list: bool,
    /// Parent record concept name for members, else `None`.
    pub parent_record: Option<String>,
    /// Dotted full names of immediate members (non-empty for records).
    pub member_full_names: Vec<String>,
    pub unit: Option<&'a str>,
    pub enumeration: Option<&'a str>,
    pub composite: Option<&'a str>,
    pub reading: Option<&'a str>,
    pub description: &'a str,
}

impl LoweredConcept<'_> {
    /// Require a valid positive ABI code (used by C/Python/Go/PHP emitters).
    pub fn require_code(&self) -> anyhow::Result<i32> {
        require_positive_code(self.code, &self.full_name)
    }

    /// True if this concept is a readable top-level `lane`-cardinality
    /// non-list concept with a supported C lane storage carrier.
    pub fn is_lane_storage(&self) -> bool {
        !self.plan_only
            && !self.is_member
            && self.cardinality.is_lane()
            && !self.list
            && self.kind.is_lane_storage_kind()
    }

    /// True if this concept is a readable module-cardinality `list: true` record.
    pub fn is_record_list(&self) -> bool {
        !self.plan_only
            && !self.is_member
            && self.kind == UnifiedValueKind::Record
            && self.list
            && !self.cardinality.is_lane()
    }

    /// True if this concept is a readable `lane`-cardinality non-list record.
    pub fn is_lane_record(&self) -> bool {
        !self.plan_only
            && !self.is_member
            && self.cardinality.is_lane()
            && self.kind == UnifiedValueKind::Record
            && !self.list
    }
}

/// One vocabulary area lowered with its callability and matching area docs.
#[derive(Debug, Clone)]
pub struct LoweredArea<'a> {
    pub area: &'a UnifiedArea,
    pub plan_only: bool,
    /// True when the area has a callable method (matches `UnifiedModel::area_calls`).
    pub callable: bool,
    /// True when the area publishes a direct C FFI export.
    pub direct_c_export: bool,
    /// Matching area documents in model order.
    pub docs: Vec<&'a UnifiedAreaDocument>,
}

impl<'a> LoweredArea<'a> {
    /// Primary concepts slice for this area (matches `model.areas.iter().find`).
    pub fn primary_concepts(&self) -> &'a [UnifiedConcept] {
        self.docs
            .first()
            .map_or(&[][..], |doc| doc.concepts.as_slice())
    }

    /// Require a valid positive ABI code for this area.
    pub fn require_code(&self) -> anyhow::Result<i32> {
        require_positive_code(self.area.code, &self.area.name)
    }
}

/// Edition-level support classification for one row in the unified support matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoweredRowSupport<'a> {
    Bindings(Vec<String>),
    Health {
        reading: &'a str,
        bounds: Vec<String>,
    },
    Applications,
    Vdm,
}

/// One concept/member row in the cross-family unified support matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredMatrixRow<'a> {
    pub name: String,
    pub support: LoweredRowSupport<'a>,
}

impl LoweredMatrixRow<'_> {
    /// Evaluate `(direct_supported, selector_acquired_supported)` at one family revision.
    pub fn coverage(
        &self,
        spec: &str,
        rev: &RevisionSurface,
        bound: &BTreeSet<(&str, bool)>,
    ) -> (bool, bool) {
        let direct = |name| bound.contains(&(name, false));
        match &self.support {
            LoweredRowSupport::Bindings(members) => {
                let covered = |selector| {
                    bound.contains(&(self.name.as_str(), selector))
                        || members
                            .iter()
                            .any(|m| bound.contains(&(m.as_str(), selector)))
                };
                (covered(false), covered(true))
            }
            LoweredRowSupport::Health { reading, bounds } => {
                (direct(reading) && bounds.iter().all(|b| direct(b)), false)
            }
            LoweredRowSupport::Applications => {
                let cmis_descriptor = spec == "cmis" && direct("applications.host_interface_code");
                let compliance = !rev.compliance.is_empty();
                let edition = rev.rev.parts();
                let provided = match self.name.as_str() {
                    "applications" | "applications.declaration_kind" => {
                        cmis_descriptor || compliance
                    }
                    "applications.compliance_namespace"
                    | "applications.compliance_byte"
                    | "applications.compliance_bit"
                    | "applications.compliance_code"
                    | "applications.compliance_name" => compliance,
                    "applications.host_interface_namespace"
                    | "applications.media_interface_namespace"
                    | "applications.media_type_code" => cmis_descriptor,
                    "applications.host_interface_name" | "applications.media_interface_name" => {
                        cmis_descriptor && edition >= (4, 0)
                    }
                    "applications.application_number" => {
                        cmis_descriptor && matches!(edition, (5, 3 | 4))
                    }
                    // Wire fields, including the CMIS 5.4-only interface groups.
                    name => cmis_descriptor && direct(name),
                };
                (provided, false)
            }
            LoweredRowSupport::Vdm => (rev.has_vdm_advertisement, false),
        }
    }
}

/// Shared lowered representation of a [`UnifiedModel`] consumed by all
/// unified emitters (Rust, C, Markdown, Python, Go, PHP).
#[derive(Debug, Clone)]
pub struct LoweredUnified<'a> {
    pub model: &'a UnifiedModel,
    /// Flattened concepts (including record members) in area-document order.
    pub concepts: Vec<LoweredConcept<'a>>,
    /// Vocabulary areas in vocabulary order with callability & docs resolved.
    pub areas: Vec<LoweredArea<'a>>,
    /// Caller-executed control plans in area-document order.
    pub control_plans: Vec<(&'a UnifiedConcept, ControlPlanCall)>,
    /// True when all five [`SUMMARY_AREAS`] exist in the vocabulary.
    pub has_summary: bool,
}

impl<'a> LoweredUnified<'a> {
    /// Validate and lower a [`UnifiedModel`] once for target emitters.
    pub fn lower(model: &'a UnifiedModel) -> anyhow::Result<Self> {
        let mut area_plan_only: HashMap<&'a str, bool> = HashMap::new();
        for area in &model.vocabulary.areas {
            area_plan_only.insert(area.name.as_str(), area.plan_only);
        }

        let mut concepts = Vec::new();
        for document in &model.areas {
            let Some(&plan_only) = area_plan_only.get(document.area.as_str()) else {
                bail!(
                    "unified area document `{}` is not declared in the vocabulary",
                    document.area
                );
            };
            for concept in &document.concepts {
                let raw_cardinality = concept.cardinality.as_deref().ok_or_else(|| {
                    anyhow::anyhow!("concept {} has no cardinality", concept.name)
                })?;
                let cardinality = UnifiedCardinality::parse(raw_cardinality, &concept.name)?;
                let kind =
                    UnifiedValueKind::parse(&concept.kind, concept.unit.as_deref(), &concept.name)?;
                let member_full_names: Vec<String> = concept
                    .members
                    .as_ref()
                    .map(|members| {
                        members
                            .iter()
                            .map(|member| format!("{}.{}", concept.name, member.name))
                            .collect()
                    })
                    .unwrap_or_default();

                concepts.push(LoweredConcept {
                    area: &document.area,
                    plan_only,
                    full_name: concept.name.clone(),
                    snake_ident: concept.name.replace('.', "_"),
                    source: concept,
                    code: concept.code,
                    kind,
                    cardinality,
                    is_member: false,
                    inherited_lane: false,
                    list: concept.list.unwrap_or(false),
                    parent_record: None,
                    member_full_names,
                    unit: concept.unit.as_deref(),
                    enumeration: concept.enumeration.as_deref(),
                    composite: concept.composite.as_ref().map(|c| c.operation.as_str()),
                    reading: concept.reading.as_deref(),
                    description: &concept.description,
                });

                if let Some(members) = &concept.members {
                    for member in members {
                        let full_name = format!("{}.{}", concept.name, member.name);
                        let member_kind = UnifiedValueKind::parse(
                            &member.kind,
                            member.unit.as_deref(),
                            &full_name,
                        )?;
                        if member_kind == UnifiedValueKind::Record {
                            bail!("concept {full_name} is a record member that is itself a record");
                        }
                        concepts.push(LoweredConcept {
                            area: &document.area,
                            plan_only,
                            snake_ident: full_name.replace('.', "_"),
                            full_name,
                            source: member,
                            code: member.code,
                            kind: member_kind,
                            cardinality,
                            is_member: true,
                            inherited_lane: cardinality.is_lane(),
                            list: member.list.unwrap_or(false),
                            parent_record: Some(concept.name.clone()),
                            member_full_names: Vec::new(),
                            unit: member.unit.as_deref(),
                            enumeration: member.enumeration.as_deref(),
                            composite: member.composite.as_ref().map(|c| c.operation.as_str()),
                            reading: member.reading.as_deref(),
                            description: &member.description,
                        });
                    }
                }
            }
        }

        let call_map: HashMap<&str, bool> = model
            .area_calls()
            .map(|(area, direct)| (area.name.as_str(), direct))
            .collect();
        let mut docs_by_area: HashMap<&'a str, Vec<&'a UnifiedAreaDocument>> = HashMap::new();
        for doc in &model.areas {
            docs_by_area.entry(doc.area.as_str()).or_default().push(doc);
        }

        let areas = model
            .vocabulary
            .areas
            .iter()
            .map(|area| {
                let direct = call_map.get(area.name.as_str()).copied();
                LoweredArea {
                    area,
                    plan_only: area.plan_only,
                    callable: direct.is_some(),
                    direct_c_export: direct.unwrap_or(false),
                    docs: docs_by_area
                        .get(area.name.as_str())
                        .cloned()
                        .unwrap_or_default(),
                }
            })
            .collect();

        let control_plans = model.control_plans().collect();
        let has_summary = SUMMARY_AREAS
            .iter()
            .all(|name| model.vocabulary.areas.iter().any(|a| a.name == *name));

        Ok(Self {
            model,
            concepts,
            areas,
            control_plans,
            has_summary,
        })
    }

    pub fn readable_concepts(&self) -> impl Iterator<Item = &LoweredConcept<'a>> {
        self.concepts.iter().filter(|c| !c.plan_only)
    }

    pub fn readable_areas(&self) -> impl Iterator<Item = &LoweredArea<'a>> {
        self.areas.iter().filter(|a| !a.plan_only)
    }

    pub fn callable_areas(&self) -> impl Iterator<Item = &LoweredArea<'a>> {
        self.areas.iter().filter(|a| a.callable)
    }

    pub fn lane_storage_concepts(&self) -> Vec<&LoweredConcept<'a>> {
        self.concepts
            .iter()
            .filter(|c| c.is_lane_storage())
            .collect()
    }

    pub fn record_list_concepts(&self) -> Vec<&LoweredConcept<'a>> {
        self.concepts
            .iter()
            .filter(|c| c.is_record_list())
            .collect()
    }

    pub fn lane_record_concepts(&self) -> Vec<&LoweredConcept<'a>> {
        self.concepts
            .iter()
            .filter(|c| c.is_lane_record())
            .collect()
    }

    /// Build cross-family support matrix rows in vocabulary-area order.
    pub fn matrix_rows(&self) -> Vec<LoweredMatrixRow<'a>> {
        let mut rows = Vec::new();
        for area in &self.areas {
            for doc in &area.docs {
                for concept in &doc.concepts {
                    let members: Vec<String> = concept
                        .members
                        .iter()
                        .flatten()
                        .map(|m| format!("{}.{}", concept.name, m.name))
                        .collect();
                    let support = |member: Option<usize>| {
                        if let Some(reading) = concept.reading.as_deref() {
                            // The validator fixes the first four health members as bounds.
                            // A single bound needs only itself and the live reading; the
                            // record, verdict and tripped bound require all four bounds.
                            let bounds = match member {
                                Some(i) if i < 4 => vec![members[i].clone()],
                                _ => members[..4].to_vec(),
                            };
                            LoweredRowSupport::Health { reading, bounds }
                        } else if concept.name == "applications" && concept.list == Some(true) {
                            LoweredRowSupport::Applications
                        } else if concept.name == "vdm_observables" && concept.list == Some(true) {
                            LoweredRowSupport::Vdm
                        } else {
                            LoweredRowSupport::Bindings(if member.is_none() {
                                members.clone()
                            } else {
                                Vec::new()
                            })
                        }
                    };
                    rows.push(LoweredMatrixRow {
                        name: concept.name.clone(),
                        support: support(None),
                    });
                    rows.extend(
                        members
                            .iter()
                            .enumerate()
                            .map(|(i, name)| LoweredMatrixRow {
                                name: name.clone(),
                                support: support(Some(i)),
                            }),
                    );
                }
            }
        }
        rows
    }
}

/// Validate that a unified ABI code is present and strictly positive.
pub fn require_positive_code(code: Option<i32>, name: &str) -> anyhow::Result<i32> {
    code.filter(|value| *value > 0).with_context(|| {
        format!("{name}: missing or invalid stable code (validate the model first)")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::unified::UnifiedVocabulary;

    fn empty_model() -> UnifiedModel {
        UnifiedModel {
            vocabulary: UnifiedVocabulary {
                schema: "openxcvr.unified_vocabulary.v1".into(),
                kind: "unified_vocabulary".into(),
                id: "test".into(),
                title: "Test".into(),
                units: vec![],
                operations: vec![],
                enumerations: vec![],
                areas: vec![UnifiedArea {
                    name: "readings".into(),
                    code: Some(1),
                    call: "readings".into(),
                    plan_only: false,
                    description: "Readings.".into(),
                }],
            },
            areas: vec![UnifiedAreaDocument {
                schema: "openxcvr.unified_area.v1".into(),
                kind: "unified_area".into(),
                area: "readings".into(),
                concepts: vec![UnifiedConcept {
                    name: "tx_power".into(),
                    code: Some(10),
                    cardinality: Some("lane".into()),
                    kind: "quantity".into(),
                    unit: Some("dBm".into()),
                    enumeration: None,
                    members: None,
                    list: None,
                    composite: None,
                    plan: None,
                    reading: None,
                    description: "Tx optical power.".into(),
                    area: None,
                }],
                compliance_tables: vec![],
            }],
            families: vec![],
        }
    }

    #[test]
    fn lowers_dbm_lane_concept_and_areas() {
        let model = empty_model();
        let lowered = LoweredUnified::lower(&model).unwrap();
        assert_eq!(lowered.concepts.len(), 1);
        assert_eq!(lowered.concepts[0].kind, UnifiedValueKind::Dbm);
        assert_eq!(lowered.concepts[0].cardinality, UnifiedCardinality::Lane);
        assert!(lowered.concepts[0].is_lane_storage());
        assert_eq!(lowered.concepts[0].require_code().unwrap(), 10);
        assert_eq!(lowered.lane_storage_concepts().len(), 1);
        assert_eq!(lowered.matrix_rows().len(), 1);
    }

    #[test]
    fn rejects_undeclared_area_document() {
        let mut model = empty_model();
        model.areas[0].area = "ghost".into();
        let err = LoweredUnified::lower(&model).unwrap_err();
        assert!(err.to_string().contains("not declared in the vocabulary"));
    }
}
