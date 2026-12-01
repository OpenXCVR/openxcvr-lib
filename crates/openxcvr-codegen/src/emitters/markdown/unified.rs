//! The Markdown unified surface: cross-family unified concept support matrix.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use crate::ir::unified::{RevisionSurface, UnifiedAreaDocument, UnifiedFile, UnifiedModel};

use super::{finish_doc, md_code, md_text, GENERATED_BY};

struct MatrixRow<'a> {
    name: String,
    support: RowSupport<'a>,
}

// Edition-level counterparts to the special cases in xcvr::pure::supports_with_layout.
// The matrix does not predict a specific module's advertisement or supplied extent.
enum RowSupport<'a> {
    Bindings(Vec<String>),
    Health {
        reading: &'a str,
        bounds: Vec<String>,
    },
    Applications,
    Vdm,
}

impl MatrixRow<'_> {
    fn coverage(
        &self,
        spec: &str,
        rev: &RevisionSurface,
        bound: &BTreeSet<(&str, bool)>,
    ) -> (bool, bool) {
        let direct = |name| bound.contains(&(name, false));
        match &self.support {
            RowSupport::Bindings(members) => {
                let covered = |selector| {
                    bound.contains(&(self.name.as_str(), selector))
                        || members
                            .iter()
                            .any(|m| bound.contains(&(m.as_str(), selector)))
                };
                (covered(false), covered(true))
            }
            RowSupport::Health { reading, bounds } => {
                (direct(reading) && bounds.iter().all(|b| direct(b)), false)
            }
            RowSupport::Applications => {
                let cmis_descriptor = spec == "cmis" && direct("applications.host_interface_code");
                let compliance = !rev.compliance.is_empty();
                let edition = (rev.major, rev.minor);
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
            RowSupport::Vdm => (rev.has_vdm_advertisement, false),
        }
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct BindingKey {
    concept: String,
    role: Option<String>,
    page_id: String,
    field: String,
    selector_acquisition: bool,
}

fn family_display_name(spec: &str) -> &str {
    match spec {
        "cmis" => "CMIS",
        "sff-8636" => "SFF-8636",
        "sff-8472" => "SFF-8472",
        other => other,
    }
}

fn format_run(start: usize, end: usize, rev_labels: &[String]) -> String {
    if start == end {
        rev_labels[start].clone()
    } else {
        format!("{}–{}", rev_labels[start], rev_labels[end])
    }
}

fn format_revision_runs(indices: &[usize], rev_labels: &[String]) -> String {
    if indices.is_empty() {
        return "—".to_string();
    }
    let mut runs = Vec::new();
    let mut start = indices[0];
    let mut end = indices[0];
    for &idx in &indices[1..] {
        if idx == end + 1 {
            end = idx;
        } else {
            runs.push(format_run(start, end, rev_labels));
            start = idx;
            end = idx;
        }
    }
    runs.push(format_run(start, end, rev_labels));
    runs.join(", ")
}

fn collect_matrix_rows(model: &UnifiedModel) -> Vec<MatrixRow<'_>> {
    let mut area_docs: HashMap<&str, Vec<&UnifiedAreaDocument>> = HashMap::new();
    for doc in &model.areas {
        area_docs.entry(doc.area.as_str()).or_default().push(doc);
    }
    let mut rows = Vec::new();
    for area in &model.vocabulary.areas {
        let Some(docs) = area_docs.get(area.name.as_str()) else {
            continue;
        };
        for doc in docs {
            for concept in &doc.concepts {
                let members: Vec<_> = concept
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
                        RowSupport::Health { reading, bounds }
                    } else if concept.name == "applications" && concept.list == Some(true) {
                        RowSupport::Applications
                    } else if concept.name == "vdm_observables" && concept.list == Some(true) {
                        RowSupport::Vdm
                    } else {
                        RowSupport::Bindings(if member.is_none() {
                            members.clone()
                        } else {
                            Vec::new()
                        })
                    }
                };
                rows.push(MatrixRow {
                    name: concept.name.clone(),
                    support: support(None),
                });
                rows.extend(members.iter().enumerate().map(|(i, name)| MatrixRow {
                    name: name.clone(),
                    support: support(Some(i)),
                }));
            }
        }
    }
    rows
}

fn render_support_matrix(model: &UnifiedModel) -> String {
    let mut out = String::new();
    out.push_str("# Unified concept support matrix\n\n");
    out.push_str(GENERATED_BY);
    out.push_str("\n\n");
    out.push_str(
        "A unified concept is a family-independent transceiver property declared under \
         `schemas/unified/`. This page combines the family field bindings with the edition \
         prerequisites for derived concepts. `yes` means modeled family-edition support, \
         not guaranteed advertisement or available data on every physical module. \
         `selector-acquired` identifies fields that require a settled selector acquisition \
         rather than a direct read; `—` means no modeled support at that edition. \
         Health requires a supported reading and its required thresholds. \
         Application and passive VDM members describe support in their parent record lists, \
         not separate runtime read requests or a guarantee that each record has every member. \
         Firmware values available only from caller-supplied CDB outcomes are not counted \
         as passive capability support.\n",
    );

    let rows = collect_matrix_rows(model);

    for family in &model.families {
        let display = family_display_name(&family.spec);
        out.push_str(&format!("\n## {}\n\n", md_text(display)));

        let rev_labels: Vec<String> = family
            .revisions
            .iter()
            .map(|r| format!("{}.{}", r.major, r.minor))
            .collect();
        let mut header = vec!["Concept".to_string()];
        for rev in &rev_labels {
            header.push(md_text(rev));
        }
        out.push_str(&format!("| {} |\n", header.join(" | ")));
        out.push_str(&format!("|{}|\n", vec!["---"; header.len()].join("|")));

        let bound_per_rev: Vec<BTreeSet<(&str, bool)>> = family
            .revisions
            .iter()
            .map(|rev| {
                rev.bindings
                    .iter()
                    .map(|b| (b.concept.as_str(), b.selector_acquisition))
                    .collect()
            })
            .collect();

        for row in &rows {
            let mut cells = Vec::with_capacity(1 + family.revisions.len());
            cells.push(format!("`{}`", md_code(&row.name)));
            for (rev, bound) in family.revisions.iter().zip(&bound_per_rev) {
                cells.push(
                    match row.coverage(&family.spec, rev, bound) {
                        (true, true) => "yes + selector-acquired",
                        (true, false) => "yes",
                        (false, true) => "selector-acquired",
                        (false, false) => "—",
                    }
                    .to_string(),
                );
            }
            out.push_str(&format!("| {} |\n", cells.join(" | ")));
        }

        out.push_str(&format!(
            "\n### {} direct field bindings\n\n",
            md_text(display)
        ));
        let mut binding_revs: BTreeMap<BindingKey, Vec<usize>> = BTreeMap::new();
        for (rev_idx, rev) in family.revisions.iter().enumerate() {
            for binding in &rev.bindings {
                let key = BindingKey {
                    concept: binding.concept.clone(),
                    role: binding.role.clone(),
                    page_id: binding.page_id.clone(),
                    field: binding.field.clone(),
                    selector_acquisition: binding.selector_acquisition,
                };
                let indices = binding_revs.entry(key).or_default();
                if indices.last().copied() != Some(rev_idx) {
                    indices.push(rev_idx);
                }
            }
        }

        if binding_revs.is_empty() {
            out.push_str("No direct field bindings recorded for this family.\n");
        } else {
            out.push_str("| Concept | Role | Page | Field | Revisions |\n");
            out.push_str("|---|---|---|---|---|\n");
            for (key, indices) in &binding_revs {
                let role_cell = match &key.role {
                    Some(role) => format!("`{}`", md_code(role)),
                    None => "—".to_string(),
                };
                let mut revs = format_revision_runs(indices, &rev_labels);
                if key.selector_acquisition {
                    revs.push_str(" (selector-acquired)");
                }
                out.push_str(&format!(
                    "| `{}` | {} | `{}` | `{}` | {} |\n",
                    md_code(&key.concept),
                    role_cell,
                    md_code(&key.page_id),
                    md_code(&key.field),
                    md_text(&revs),
                ));
            }
        }
    }

    finish_doc(out)
}

/// Emit the Markdown unified surface.
pub fn emit_unified(model: &UnifiedModel) -> anyhow::Result<Vec<UnifiedFile>> {
    Ok(vec![UnifiedFile {
        path: PathBuf::from("unified/support-matrix.md"),
        contents: render_support_matrix(model),
    }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emitters::rust::catalog::{page_catalog_info, CatalogPageInfo, SPEC_FAMILIES};
    use crate::ir::enums::EnumSchema;
    use crate::ir::pages::PageSchema;
    use crate::parser::enums::load_enum_schema;
    use crate::parser::index::IndexLoader;
    use crate::parser::pages::load_page_schema;
    use crate::parser::unified::load_unified_schemas;
    use crate::validator::{
        validate_enums, validate_page_enum_refs, validate_pages, validate_unified_bindings,
        UnifiedFamilyInput,
    };
    use std::path::Path;

    struct LoadedFamily {
        spec: &'static str,
        pages: Vec<PageSchema>,
        enums: Vec<EnumSchema>,
        info: BTreeMap<String, CatalogPageInfo>,
    }

    fn load_real_unified_model() -> UnifiedModel {
        let schemas = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
        let unified = load_unified_schemas(&schemas.join("unified")).unwrap();
        let mut loaded = Vec::new();
        for family in SPEC_FAMILIES {
            if !schemas.join(family.spec).join("_index.yaml").is_file() {
                continue;
            }
            let enum_paths =
                IndexLoader::collect_enum_schemas(&schemas, Some(family.spec)).unwrap();
            let enums: Vec<EnumSchema> = enum_paths
                .iter()
                .map(|p| load_enum_schema(p).unwrap())
                .collect();
            validate_enums(&enums).unwrap();

            let page_paths =
                IndexLoader::collect_page_schemas(&schemas, Some(family.spec)).unwrap();
            let pages: Vec<PageSchema> = page_paths
                .iter()
                .map(|p| load_page_schema(p).unwrap())
                .collect();
            validate_pages(&pages).unwrap();
            validate_page_enum_refs(&pages, &enums).unwrap();
            let info = page_catalog_info(&page_paths).unwrap();
            loaded.push(LoadedFamily {
                spec: family.spec,
                pages,
                enums,
                info,
            });
        }
        let inputs: Vec<UnifiedFamilyInput<'_>> = loaded
            .iter()
            .map(|family| UnifiedFamilyInput {
                spec: family.spec,
                pages: &family.pages,
                enums: &family.enums,
                catalog_info: &family.info,
            })
            .collect();
        validate_unified_bindings(&unified, &inputs).unwrap()
    }

    fn family_matrix_rows<'a>(doc: &'a str, family_heading: &str) -> Vec<Vec<&'a str>> {
        let section_header = format!("## {family_heading}");
        let start = doc
            .lines()
            .position(|l| l == section_header)
            .unwrap_or_else(|| panic!("missing section {section_header}"));
        let mut rows = Vec::new();
        for line in doc.lines().skip(start + 1) {
            if line.starts_with("## ") || line.starts_with("### ") {
                break;
            }
            if line.starts_with('|') {
                let cells: Vec<&str> = line
                    .trim_matches('|')
                    .split('|')
                    .map(|c| c.trim())
                    .collect();
                rows.push(cells);
            }
        }
        rows
    }

    fn find_concept_row<'a>(rows: &'a [Vec<&'a str>], concept: &str) -> &'a [&'a str] {
        let target = format!("`{concept}`");
        rows.iter()
            .find(|r| r.first().copied() == Some(target.as_str()))
            .unwrap_or_else(|| panic!("missing concept row {target}"))
    }

    #[test]
    fn support_matrix_real_schemas_coverage_and_determinism() {
        let model = load_real_unified_model();
        let files1 = emit_unified(&model).unwrap();
        let files2 = emit_unified(&model).unwrap();
        assert_eq!(files1, files2, "rendering twice must give identical bytes");
        assert_eq!(files1.len(), 1);
        assert_eq!(files1[0].path, PathBuf::from("unified/support-matrix.md"));

        let doc = &files1[0].contents;
        assert!(doc.starts_with("# Unified concept support matrix\n"));
        assert!(doc.contains(GENERATED_BY));
        assert!(doc.contains("modeled family-edition support"));
        assert!(doc.contains("not guaranteed advertisement"));
        assert!(doc.contains("### CMIS direct field bindings"));
        assert!(doc.contains("### SFF-8636 direct field bindings"));
        assert!(doc.contains("### SFF-8472 direct field bindings"));

        // vendor_name is yes at every revision of all three families.
        for (heading, expected_revs) in [
            ("CMIS", 7usize),
            ("SFF-8636", 8usize),
            ("SFF-8472", 10usize),
        ] {
            let rows = family_matrix_rows(doc, heading);
            // Header + separator + concept rows
            assert!(rows.len() > 2, "{heading} matrix missing rows");
            assert_eq!(rows[0].len(), 1 + expected_revs);

            let vendor_row = find_concept_row(&rows, "vendor_name");
            assert_eq!(vendor_row.len(), 1 + expected_revs);
            assert!(
                vendor_row[1..].iter().all(|&cell| cell == "yes"),
                "{heading} vendor_name must be yes at every revision: {vendor_row:?}"
            );

            // date_code is a record whose members are bound, so the record row is yes.
            let date_code_row = find_concept_row(&rows, "date_code");
            assert!(
                date_code_row[1..].iter().all(|&cell| cell == "yes"),
                "{heading} date_code record row must be yes: {date_code_row:?}"
            );
        }

        // date_code.day is yes at every SFF-8472 revision.
        let sff8472_rows = family_matrix_rows(doc, "SFF-8472");
        let day_row = find_concept_row(&sff8472_rows, "date_code.day");
        assert!(
            day_row[1..].iter().all(|&cell| cell == "yes"),
            "SFF-8472 date_code.day must be yes at every revision: {day_row:?}"
        );

        // clei is not bound in SFF-8472, so it must be — everywhere in SFF-8472.
        let clei_8472 = find_concept_row(&sff8472_rows, "clei");
        assert!(
            clei_8472[1..].iter().all(|&cell| cell == "—"),
            "SFF-8472 clei must be — at every revision: {clei_8472:?}"
        );

        // applications: CMIS has direct member bindings at every edition;
        // SFF-8636 and SFF-8472 have modeled compliance-table support only at
        // qualified editions (2.11–2.12 and 11.0, 12.3–12.5 respectively).
        let cmis_rows = family_matrix_rows(doc, "CMIS");
        assert_eq!(
            cmis_rows[0],
            ["Concept", "3.0", "4.0", "5.0", "5.1", "5.2", "5.3", "5.4"]
        );
        let cmis_apps = find_concept_row(&cmis_rows, "applications");
        assert_eq!(
            &cmis_apps[1..],
            &["yes", "yes", "yes", "yes", "yes", "yes", "yes"],
            "CMIS applications must be yes at every revision"
        );

        let sff8636_rows = family_matrix_rows(doc, "SFF-8636");
        assert_eq!(
            sff8636_rows[0],
            ["Concept", "1.3", "1.4", "1.5", "2.0", "2.5", "2.8", "2.11", "2.12"]
        );
        let sff8636_apps = find_concept_row(&sff8636_rows, "applications");
        assert_eq!(
            &sff8636_apps[1..],
            &["—", "—", "—", "—", "—", "—", "yes", "yes"],
            "SFF-8636 applications must be yes only at qualified 2.11–2.12 (2.5 stays —)"
        );

        assert_eq!(
            sff8472_rows[0],
            [
                "Concept", "9.3", "9.5", "10.2", "10.4", "11.0", "11.3", "11.4", "12.3", "12.4",
                "12.5"
            ]
        );
        let sff8472_apps = find_concept_row(&sff8472_rows, "applications");
        assert_eq!(
            &sff8472_apps[1..],
            &["—", "—", "—", "—", "yes", "—", "—", "yes", "yes", "yes"],
            "SFF-8472 applications must be yes only at qualified 11.0 and 12.3–12.5 (10.2 stays —)"
        );

        // SFF compliance members follow the parent, but descriptor members do not.
        for rows in [&sff8472_rows, &sff8636_rows] {
            let parent = &find_concept_row(rows, "applications")[1..];
            for name in [
                "declaration_kind",
                "compliance_namespace",
                "compliance_byte",
                "compliance_bit",
                "compliance_code",
                "compliance_name",
            ] {
                assert_eq!(
                    &find_concept_row(rows, &format!("applications.{name}"))[1..],
                    parent,
                    "applications.{name}"
                );
            }
            assert!(
                find_concept_row(rows, "applications.host_interface_namespace")[1..]
                    .iter()
                    .all(|&cell| cell == "—")
            );
        }
        for (name, expected) in [
            (
                "applications.host_interface_name",
                ["—", "yes", "yes", "yes", "yes", "yes", "yes"],
            ),
            (
                "applications.media_interface_name",
                ["—", "yes", "yes", "yes", "yes", "yes", "yes"],
            ),
            (
                "applications.application_number",
                ["—", "—", "—", "—", "—", "yes", "yes"],
            ),
            (
                "applications.host_interface_group",
                ["—", "—", "—", "—", "—", "—", "yes"],
            ),
            (
                "applications.media_interface_group",
                ["—", "—", "—", "—", "—", "—", "yes"],
            ),
            ("applications.compliance_name", ["—"; 7]),
            ("running_firmware.build", ["—"; 7]),
            ("firmware_management.image_readback", ["—"; 7]),
            (
                "firmware_image_a.build",
                ["—", "—", "—", "—", "—", "—", "yes"],
            ),
            (
                "host_side_ber",
                [
                    "—",
                    "—",
                    "selector-acquired",
                    "selector-acquired",
                    "selector-acquired",
                    "selector-acquired",
                    "selector-acquired",
                ],
            ),
        ] {
            assert_eq!(
                &find_concept_row(&cmis_rows, name)[1..],
                &expected,
                "{name}"
            );
        }
        for (rows, cmis) in [
            (&cmis_rows, true),
            (&sff8472_rows, false),
            (&sff8636_rows, false),
        ] {
            for row in rows.iter().filter(|r| r[0].starts_with("`vdm_observables")) {
                assert_eq!(row[1], "—", "{} on the earliest edition", row[0]);
                assert!(
                    row[2..]
                        .iter()
                        .all(|&cell| cell == if cmis { "yes" } else { "—" }),
                    "{row:?}"
                );
            }
        }
    }

    #[test]
    fn support_matrix_unbound_concept_record_rule_and_gapped_runs() {
        let dir = tempfile::tempdir().unwrap();
        let unified_dir = dir.path().join("unified");
        std::fs::create_dir_all(&unified_dir).unwrap();
        std::fs::write(
            unified_dir.join("vocabulary.yaml"),
            r#"schema: openxcvr.unified_vocabulary.v1
kind: unified_vocabulary
id: unified
title: Test vocabulary
units:
  - { name: m, dimension: length, description: Metres. }
operations:
  - name: scale
    roles: [value, scale]
    description: The value operand times the scale factor.
enumerations: []
areas:
  - { name: empty_area, code: 1, call: empty, description: Area with no file. }
  - { name: media, code: 2, call: media, description: Media area. }
"#,
        )
        .unwrap();
        std::fs::write(
            unified_dir.join("media.yaml"),
            r#"schema: openxcvr.unified_area.v1
kind: unified_area
area: media
concepts:
  - name: unbound_concept
    code: 1
    cardinality: module
    kind: text
    description: Not bound by any family.
  - name: reach
    code: 2
    cardinality: module
    kind: record
    description: Reach by medium.
    members:
      - name: om3
        code: 3
        kind: quantity
        unit: m
        description: OM3 reach.
        composite:
          operation: scale
          roles: [value, scale]
      - name: om4
        code: 4
        kind: quantity
        unit: m
        description: OM4 reach.
  - name: unbound_record
    code: 5
    cardinality: module
    kind: record
    description: Record with no bound members.
    members:
      - name: inner
        code: 6
        kind: count
        description: Unbound member.
"#,
        )
        .unwrap();
        let page_path = dir.path().join("page.yaml");
        std::fs::write(
            &page_path,
            r#"schema: openxcvr.page.v1
kind: page
id: MediaPage
title: Media Page
page_address: 00h
fields:
  - name: om3_val_early
    offset: 128
    size_bytes: 1
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "1 m" }
    until: "1.4"
    provides: { concept: reach.om3, role: value }
  - name: om3_scale_early
    offset: 129
    size_bytes: 1
    type: u8
    until: "1.4"
    provides: { concept: reach.om3, role: scale }
    enum_inline:
      - { value: 0, name: x1, factor: 1, description: x1 }
  - name: om3_val_late
    offset: 130
    size_bytes: 1
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "1 m" }
    since: "2.0"
    provides: { concept: reach.om3, role: value }
  - name: om3_scale_late
    offset: 131
    size_bytes: 1
    type: u8
    since: "2.0"
    provides: { concept: reach.om3, role: scale }
    enum_inline:
      - { value: 0, name: x1, factor: 1, description: x1 }
  - name: om4_len
    offset: 132
    size_bytes: 1
    type: u8
    encoding: { kind: scaled_unsigned, lsb_units: "1 m" }
    since: "1.3"
    until: "1.4"
    provides: reach.om4
"#,
        )
        .unwrap();
        let unified = load_unified_schemas(&unified_dir).unwrap();
        let page = load_page_schema(&page_path).unwrap();
        let info = page_catalog_info(&[page_path]).unwrap();
        let model = validate_unified_bindings(
            &unified,
            &[UnifiedFamilyInput {
                spec: "sff-8636",
                pages: &[page],
                enums: &[],
                catalog_info: &info,
            }],
        )
        .unwrap();

        let files = emit_unified(&model).unwrap();
        let doc = &files[0].contents;
        let rows = family_matrix_rows(doc, "SFF-8636");

        // Unbound concept is — everywhere.
        let unbound_row = find_concept_row(&rows, "unbound_concept");
        assert!(unbound_row[1..].iter().all(|&c| c == "—"));

        // Unbound record and its member are — everywhere.
        let unbound_rec = find_concept_row(&rows, "unbound_record");
        assert!(unbound_rec[1..].iter().all(|&c| c == "—"));

        // reach record row is yes at 1.3 (both om3 and om4), — at 1.4 and 1.5, yes at 2.0–2.12 (om3).
        let reach_row = find_concept_row(&rows, "reach");
        assert_eq!(
            &reach_row[1..],
            &["yes", "—", "—", "yes", "yes", "yes", "yes", "yes"]
        );

        // Single binding has Role = — and single revision `1.3`.
        assert!(doc.contains("| `reach.om4` | — | `MediaPage` | `om4_len` | 1.3 |"));

        // Gapped binding across 1.3 and 2.0–2.12 if same field had a gap, or separate fields per span:
        assert!(doc.contains("| `reach.om3` | `value` | `MediaPage` | `om3_val_early` | 1.3 |"));
        assert!(doc.contains("| `reach.om3` | `value` | `MediaPage` | `om3_val_late` | 2.0–2.12 |"));

        // Direct test of format_revision_runs with a gap.
        let labels: Vec<String> = ["1.3", "1.4", "1.5", "2.0", "2.5", "2.8", "2.11", "2.12"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(
            format_revision_runs(&[0, 3, 4, 5, 6, 7], &labels),
            "1.3, 2.0–2.12"
        );
    }
}
