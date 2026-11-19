//! Emit the schema-derived Rust field and page catalogs.
use std::collections::BTreeMap;

use crate::ir::pages::PageSchema;
use crate::presence::EmittedPresence;

// Keep the original public catalog API available to callers.
pub use crate::lower::{
    derive_pages, derive_rows, page_catalog_info, spec_family, CatalogPageInfo, DerivedPage,
    DerivedRow, EmittedBindingLsb, EmittedInstances, EmittedLoc, EmittedScaled, EmittedScaling,
    SpecFamily, SPEC_FAMILIES,
};

// ─── Rust emission ──────────────────────────────────────────────────────────

fn rust_rev(family: &SpecFamily, rev: Option<(u8, u8)>) -> String {
    match rev {
        None => "None".to_string(),
        Some((major, minor)) => {
            if !family.rev_consts.is_empty() {
                let index = family
                    .revs
                    .iter()
                    .position(|&(m, n)| m == major && n == minor)
                    .expect("rev in family table");
                format!("Some({})", family.rev_consts[index])
            } else {
                format!(
                    "Some(Rev {{ family: {}, major: {major}, minor: {minor} }})",
                    family.family_const
                )
            }
        }
    }
}

pub(crate) fn rust_scaled(scaled: &EmittedScaled) -> String {
    let note = match &scaled.note {
        Some(note) => format!("Some({note:?})"),
        None => "None".to_string(),
    };
    format!(
        "ScaledLsb {{ signed: {}, num: {}, den: {}, unit: Unit::{}, note: {} }}",
        scaled.signed, scaled.num, scaled.den, scaled.unit, note
    )
}

fn rust_loc(loc: &EmittedLoc) -> String {
    format!(
        "FieldLoc {{ address: {}, page: {}, offset: {}, len: {} }}",
        loc.address, loc.page, loc.offset, loc.len
    )
}

fn rust_scaling(scaling: &EmittedScaling) -> String {
    match scaling {
        EmittedScaling::None => "Scaling::None".to_string(),
        EmittedScaling::Scaled(scaled) => format!("Scaling::Scaled({})", rust_scaled(scaled)),
        EmittedScaling::Linear { internal, slope, offset } => format!(
            "Scaling::Linear {{ internal: {}, external: Some(ExternalLinear {{ slope: {}, offset: {} }}) }}",
            rust_scaled(internal),
            rust_loc(slope),
            rust_loc(offset)
        ),
        EmittedScaling::Polynomial { internal, coefficients } => format!(
            "Scaling::Polynomial {{ internal: {}, external: Some(ExternalPoly {{ \
             coefficients: [{}] }}) }}",
            rust_scaled(internal),
            coefficients
                .iter()
                .map(rust_loc)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        EmittedScaling::Other { kind } => format!("Scaling::Other {{ kind: {kind:?} }}"),
        EmittedScaling::F16 { unit } => {
            format!("Scaling::F16 {{ unit: Unit::{unit} }}")
        }
    }
}

fn rust_row(row: &DerivedRow) -> String {
    let mut out = String::new();
    out.push_str("CatalogRow {\n");
    out.push_str(&format!("name: {:?},\n", row.name));
    // display_name falls back to the schema name when the schema has none.
    let display_name = row.display_name.clone().unwrap_or_else(|| row.name.clone());
    out.push_str(&format!("display_name: {display_name:?},\n"));
    out.push_str(&format!("page_id: {:?},\n", row.page_id));
    out.push_str(&format!("page_label: {:?},\n", row.page_label));
    out.push_str(&format!(
        "address: {}, page: {}, banked: {},\n",
        row.address, row.page, row.banked
    ));
    out.push_str(&format!("offset: {}, len: {},\n", row.offset, row.len));
    out.push_str(&format!(
        "bit_offset: {}, bit_width: {},\n",
        row.bit_offset, row.bit_width
    ));
    out.push_str(&format!("kind: FieldKind::{},\n", row.kind));
    let enum_ref = row
        .enum_ref
        .as_ref()
        .map(|name| format!("Some({name:?})"))
        .unwrap_or_else(|| "None".to_string());
    out.push_str(&format!("enum_ref: {enum_ref},\n"));
    out.push_str(&format!("scaling: {},\n", rust_scaling(&row.scaling)));
    let discriminator = match &row.discriminator {
        Some((path, loc, bit)) => format!(
            "Some(VariantDiscriminator {{ field: {path:?}, loc: {}, bit: {bit} }})",
            rust_loc(loc)
        ),
        None => "None".to_string(),
    };
    out.push_str(&format!("discriminator: {discriminator},\n"));
    out.push_str(&format!("access: AccessKind::{},\n", row.access));
    let effects = row
        .read_effects
        .iter()
        .map(|effect| format!("ReadEffect::{effect}"))
        .collect::<Vec<_>>()
        .join(", ");
    out.push_str(&format!("read_effects: &[{effects}],\n"));
    let change_source = row
        .change_source
        .map(|source| format!("Some(ChangeSource::{source})"))
        .unwrap_or_else(|| "None".to_string());
    out.push_str(&format!("change_source: {change_source},\n"));
    let instances = match &row.instances {
        Some(inst) => format!(
            "Some(InstanceDimension {{ index: {:?}, first: {}, last: {}, offsets: &[{}], bit_offsets: &[{}] }})",
            inst.index,
            inst.first,
            inst.last,
            inst.offsets.iter().map(|o| o.to_string()).collect::<Vec<_>>().join(", "),
            inst.bit_offsets.iter().map(|o| o.to_string()).collect::<Vec<_>>().join(", ")
        ),
        None => "None".to_string(),
    };
    out.push_str(&format!("instances: {instances},\n"));
    // since/until need the family for constant names; the caller patches
    // them via `rust_rev` and they are appended by `emit_catalog`.
    out.push_str("__SINCE__,\n__UNTIL__,\n");
    let renamed_from = match &row.renamed_from {
        Some((rev, old_name)) => {
            format!("Some(RenameRecord {{ rev: {rev:?}, name: {old_name:?} }})")
        }
        None => "None".to_string(),
    };
    out.push_str(&format!("renamed_from: {renamed_from},\n"));
    let aliases = row
        .aliased_to
        .iter()
        .map(|(rev, name)| format!("RenameRecord {{ rev: {rev:?}, name: {name:?} }}"))
        .collect::<Vec<_>>()
        .join(", ");
    out.push_str(&format!("aliased_to: &[{aliases}],\n"));
    let tags = row
        .tags
        .iter()
        .map(|tag| format!("{tag:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    out.push_str(&format!("tags: &[{tags}],\n"));
    let category = row
        .category
        .as_ref()
        .map(|category| format!("Some({category:?})"))
        .unwrap_or_else(|| "None".to_string());
    out.push_str(&format!("category: {category},\n"));
    let unit = row
        .unit
        .as_ref()
        .map(|unit| format!("Some({unit:?})"))
        .unwrap_or_else(|| "None".to_string());
    out.push_str(&format!("unit: {unit},\n"));
    out.push_str(&format!("presence: {},\n", rust_presence(&row.presence)));
    out.push_str("},\n");
    out
}

/// Render one row's presence metadata as a core `FieldPresence` literal.
pub(crate) fn rust_presence(presence: &EmittedPresence) -> String {
    match presence {
        EmittedPresence::Unconditional => "FieldPresence::Unconditional".to_string(),
        EmittedPresence::Unsupported { expr } => {
            format!("FieldPresence::Unsupported {{ expr: {expr:?} }}")
        }
        EmittedPresence::PassiveUnknown { reason } => {
            format!("FieldPresence::PassiveUnknown {{ reason: {reason:?} }}")
        }
        EmittedPresence::Any(parts) => format!(
            "FieldPresence::Any(&[{}])",
            parts
                .iter()
                .map(rust_presence)
                .collect::<Vec<_>>()
                .join(",")
        ),
        EmittedPresence::All(parts) => format!(
            "FieldPresence::All(&[{}])",
            parts
                .iter()
                .map(rust_presence)
                .collect::<Vec<_>>()
                .join(",")
        ),
        EmittedPresence::Compare { prerequisite, op } => {
            let eq = rust_presence(&EmittedPresence::Equals(prerequisite.clone()));
            let inner = eq
                .strip_prefix("FieldPresence::Equals(")
                .unwrap()
                .strip_suffix(')')
                .unwrap();
            let op = match op.as_str() {
                "!=" => "Ne",
                ">" => "Gt",
                ">=" => "Ge",
                "<" => "Lt",
                "<=" => "Le",
                _ => "Eq",
            };
            format!("FieldPresence::Compare {{ prerequisite: {inner}, op: openxcvr_core::field_catalog::CompareOp::{op} }}")
        }
        EmittedPresence::Equals(equals) => {
            let content_switch = match &equals.content_switch {
                None => "None".to_string(),
                Some(switch) => format!(
                    "Some(ContentSwitch {{ data: {}, bound: &[{}] }})",
                    rust_loc(&switch.data),
                    switch
                        .bound
                        .iter()
                        .map(|bound| {
                            let settling = match bound.settling {
                                crate::presence::Settling::TnackAdvertised => {
                                    "SettlingKind::TnackAdvertised"
                                }
                                crate::presence::Settling::Tddcs => "SettlingKind::Tddcs",
                            };
                            format!(
                                "SwitchBound {{ since: {}, settling: {settling} }}",
                                rust_rev_bound(bound.since)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
            format!(
                "FieldPresence::Equals(PrerequisiteEquals {{ \
                 field: {:?}, loc: {}, banked: {}, kind: FieldKind::{}, \
                 bit_offset: {}, bit_width: {}, expected: {}, \
                 content_switch: {content_switch} }})",
                equals.field,
                rust_loc(&equals.loc),
                equals.banked,
                equals.kind,
                equals.bit_offset,
                equals.bit_width,
                equals.expected
            )
        }
    }
}

/// Render a switch bound's `since` as a core `Rev` (or `None`).
fn rust_rev_bound(since: Option<(u8, u8)>) -> String {
    match since {
        None => "None".to_string(),
        Some((major, minor)) => {
            format!("Some(Rev {{ family: Family::Cmis, major: {major}, minor: {minor} }})")
        }
    }
}

/// Derive the family's reported-revision probe from the schemas: the CMIS
/// lower-memory `cmis_revision` row's location (byte 1), schema-derived so
/// the core decoder needs no family-crate dependency. Families without a
/// self-reported revision byte (the SFF families use compliance codes,
/// gated at the facade) emit `None`.
fn rust_revision_probe(schemas: &[PageSchema], spec: &str) -> Result<String, String> {
    match spec {
        "cmis" => {
            let schema = schemas
                .iter()
                .find(|schema| schema.id == "CmisLowerMemory")
                .ok_or_else(|| {
                    "catalog emission: CmisLowerMemory schema absent; \
                     cannot derive the revision probe"
                        .to_string()
                })?;
            let field = schema
                .fields
                .iter()
                .find(|field| field.name == "cmis_revision")
                .ok_or_else(|| {
                    "catalog emission: CmisLowerMemory has no cmis_revision field; \
                     cannot derive the revision probe"
                        .to_string()
                })?;
            let offset = u16::try_from(field.offset.unwrap_or(1))
                .map_err(|_| "cmis_revision offset overflow".to_string())?;
            Ok(format!(
                "Some(RevisionProbe {{ field: \"cmis_revision\", \
                 loc: FieldLoc {{ address: 0x50, page: 0, offset: {offset}, len: 1 }} }})"
            ))
        }
        _ => Ok("None".to_string()),
    }
}

/// Emit the private instance projection used by the Rust core resolver.
pub fn emit_reserved_instances(
    spec: &str,
    schemas: &[PageSchema],
    info: &BTreeMap<String, CatalogPageInfo>,
) -> Result<String, String> {
    let family = spec_family(spec).ok_or_else(|| format!("unknown catalog spec {spec:?}"))?;
    let rows = derive_rows(schemas, spec, info)?;
    let mut out = String::from("// Generated by openxcvr-codegen. DO NOT EDIT.\n&[\n");
    for row in rows {
        if let Some(range) = row.reserved_instances {
            use std::fmt::Write;
            writeln!(out, "    ReservedInstances {{ page_id: {:?}, name: {:?}, since: {}, until: {}, start: {}, end: {} }},",
                row.page_id, row.name, rust_rev(family, row.since), rust_rev(family, row.until), range.start, range.end).unwrap();
        }
    }
    out.push_str("]\n");
    Ok(out)
}

fn cmis_classification_dispatch(schemas: &[PageSchema]) -> String {
    use super::pages::{has_read_classifications, is_versioned};
    use crate::ir::version::Rev;
    let mut out = String::from(
        "/// Internal lookup for the revision's generated byte-classification table.\n\
         #[doc(hidden)]\n\
         pub type ReadClassificationTable = fn() -> [openxcvr_core::types::management::ByteClassification; 128];\n\
         #[doc(hidden)]\n\
         pub fn read_classification_table(revision: Rev, page_id: &str) -> Option<ReadClassificationTable> {\n\
         match (revision, page_id) {\n",
    );
    for page in schemas {
        // Mailbox metadata is managed by CDB, never a general raw table.
        if page.id == "CmisPage9FhCdbMessage" {
            continue;
        }
        for &rev in Rev::CMIS_ALL {
            if !has_read_classifications(&page.id, rev) {
                continue;
            }
            let module = if is_versioned(page) {
                format!("super::v{}", rev.dirname())
            } else {
                // All fields have the same metadata at every edition.
                "super".into()
            };
            out.push_str(&format!(
                "(Rev::CMIS_{}, {:?}) => Some({module}::{}::read_classifications),\n",
                rev.dirname().to_uppercase(),
                page.id,
                page.id,
            ));
        }
    }
    out.push_str("_ => None,\n}\n}\n");
    out
}

/// Emit the Rust family catalog module for one spec.
pub fn emit_catalog(
    spec: &str,
    schemas: &[PageSchema],
    info: &BTreeMap<String, CatalogPageInfo>,
) -> Result<String, String> {
    let family =
        spec_family(spec).ok_or_else(|| format!("catalog emission does not know spec {spec:?}"))?;
    let rows = derive_rows(schemas, spec, info)?;
    let mut out = String::new();
    out.push_str("// Generated by openxcvr-codegen. DO NOT EDIT.\n");
    out.push_str(&format!("// Regenerate with: tools/regen-rust.sh {spec}\n"));
    out.push_str(&format!(
        "//! Schema-derived field catalog for {} ({} rows, one per field revision span).\n",
        spec.to_uppercase(),
        rows.len()
    ));
    out.push_str("use openxcvr_core::field_catalog::{\n");
    out.push_str(
        "    AccessKind, CatalogRow, ContentSwitch, ExternalLinear, ExternalPoly, FamilyCatalog,\n",
    );
    out.push_str(
        "    FieldKind, FieldLoc, FieldPresence, InstanceDimension, PrerequisiteEquals,\n",
    );
    out.push_str(
        "    RenameRecord, RevisionProbe, ScaledLsb, Scaling, SettlingKind, SwitchBound, Unit,\n",
    );
    out.push_str("    VariantDiscriminator,\n};\n");
    out.push_str("use openxcvr_core::rev::{Family, Rev};\n");
    out.push_str("use openxcvr_core::types::management::{ChangeSource, ReadEffect};\n\n");
    if spec == "cmis" {
        out.push_str(&cmis_classification_dispatch(schemas));
    }
    out.push_str(&rust_pages(schemas, spec, info)?);
    out.push_str("pub static CATALOG: FamilyCatalog = FamilyCatalog {\n");
    out.push_str(&format!("family: {},\n", family.family_const));
    out.push_str(&format!(
        "revision_probe: {},\n",
        rust_revision_probe(schemas, spec)?
    ));
    if family.rev_consts.is_empty() {
        let revs = family
            .revs
            .iter()
            .map(|(major, minor)| {
                format!(
                    "Rev {{ family: {}, major: {major}, minor: {minor} }}",
                    family.family_const
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!("supported_revs: &[{revs}],\n"));
    } else {
        let revs = family
            .rev_consts
            .iter()
            .map(|constant| constant.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!("supported_revs: &[{revs}],\n"));
    }
    out.push_str("pages: PAGES,\n");
    out.push_str("rows: &[\n");
    for row in &rows {
        let rendered = rust_row(row)
            .replace(
                "__SINCE__",
                &format!("since: {}", rust_rev(family, row.since)),
            )
            .replace(
                "__UNTIL__",
                &format!("until: {}", rust_rev(family, row.until)),
            );
        out.push_str(&rendered);
    }
    out.push_str("],\n};\n");
    Ok(out)
}

fn rust_pages(
    schemas: &[PageSchema],
    spec: &str,
    info: &BTreeMap<String, CatalogPageInfo>,
) -> Result<String, String> {
    let family = spec_family(spec).unwrap();
    let mut out =
        String::from("pub static PAGES: &[openxcvr_core::field_catalog::CatalogPage] = &[\n");
    for p in derive_pages(schemas, spec, info)? {
        let prerequisite = |presence: &EmittedPresence| -> Result<String, String> {
            let text = rust_presence(presence);
            text.strip_prefix("FieldPresence::Equals(")
                .and_then(|s| s.strip_suffix(')'))
                .map(str::to_string)
                .ok_or_else(|| format!("{}: unavailable bank-limit reference", p.id))
        };
        let limits = match p.limits {
            None => "None".into(),
            Some((ref e, ref codes, count, ref extended)) => {
                let extension = match extended {
                    None => "None".into(),
                    Some((code, e)) => format!("Some(({code},{}))", prerequisite(e)?),
                };
                // Missing revision-specific bank metadata fails closed via
                // page Unsupported, while retaining required structural limits.
                match prerequisite(e) {
                    Ok(e) => format!("Some(openxcvr_core::field_catalog::BankLimits {{ prerequisite:{e},codes:&{codes:?},count:{count},extended:{extension} }})"),
                    Err(_) => {out.push_str(&format!("openxcvr_core::field_catalog::CatalogPage {{ id:{:?},label:{:?},address:{},page:{},banked:{},since:{},until:{},bank_limits:None,presence:FieldPresence::Unsupported {{expr:\"bank limit reference unavailable at decoded revision\"}} }},\n",p.id,p.label,p.address,p.page,p.banked,rust_rev(family,p.since),rust_rev(family,p.until)));continue;}
                }
            }
        };
        out.push_str(&format!("openxcvr_core::field_catalog::CatalogPage {{id:{:?},label:{:?},address:{},page:{},banked:{},since:{},until:{},bank_limits:{limits},presence:{} }},\n",p.id,p.label,p.address,p.page,p.banked,rust_rev(family,p.since),rust_rev(family,p.until),rust_presence(&p.presence)));
    }
    out.push_str("];\n");
    Ok(out)
}
