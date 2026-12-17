//! Parser and planner for media interface variants.
//!
//! Case values accept YAML integers and integer strings (decimal or 0x hex) in the range 0..255.

use std::collections::{BTreeMap, HashMap};

use anyhow::{bail, Context, Result};

use crate::ir::enums::{EntryValue, EnumSchema};
use crate::ir::pages::{FieldVariants, PageSchema, VariantCases, VariantMapTarget, VariantWhen};

#[allow(clippy::type_complexity)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaInterfacePlan {
    pub tables: Vec<(
        u8,
        String, /*enum id*/
        Vec<(u8, u8, String) /*lo, hi, name*/>,
    )>,
}

impl MediaInterfacePlan {
    pub fn resolve(&self, media_type: u8, code: u8) -> Option<&str> {
        for (mt, _enum_id, entries) in &self.tables {
            if *mt == media_type {
                for (lo, hi, name) in entries {
                    if code >= *lo && code <= *hi {
                        return Some(name.as_str());
                    }
                }
                return None;
            }
        }
        None
    }
}

pub fn plan_from_schemas(
    pages: &[PageSchema],
    enums: &[EnumSchema],
) -> Result<Option<MediaInterfacePlan>> {
    let mut declarations = Vec::new();
    let mut pages_missing_variants = Vec::new();
    let mut has_media_interface_field = false;

    for page in pages {
        for field in &page.fields {
            if field.name == "media_interface_id_app" {
                has_media_interface_field = true;
                if let Some(ref variants_val) = field.variants {
                    let decl = parse_declaration(&page.id, &field.name, variants_val)?;
                    declarations.push((page.id.clone(), decl));
                } else {
                    pages_missing_variants.push(page.id.clone());
                }
            }
        }
    }

    if !has_media_interface_field {
        return Ok(None);
    }

    if !pages_missing_variants.is_empty() {
        let missing_page = &pages_missing_variants[0];
        bail!("page '{missing_page}' field 'media_interface_id_app': field is missing 'variants'");
    }

    if declarations.is_empty() {
        return Ok(None);
    }

    // Check that declarations agree after normalizing media_type and lower_memory.media_type
    let (first_page, first_decl) = &declarations[0];
    for (page_id, decl) in &declarations[1..] {
        if decl != first_decl {
            bail!(
                "page '{page_id}' field 'media_interface_id_app': declarations disagree with page '{first_page}'"
            );
        }
    }

    // Build plan from first_decl
    let enum_map: HashMap<&str, &EnumSchema> = enums.iter().map(|e| (e.id.as_str(), e)).collect();

    let mut tables = Vec::new();
    for (&case_val, enum_id) in &first_decl.cases {
        let enum_schema = enum_map.get(enum_id.as_str()).ok_or_else(|| {
            anyhow::anyhow!(
                "page '{first_page}' field 'media_interface_id_app': referenced enum '{enum_id}' not found"
            )
        })?;

        let mut entries: Vec<(u8, u8, String)> = Vec::new();
        for entry in &enum_schema.entries {
            if entry.name.is_empty()
                || !entry
                    .name
                    .chars()
                    .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
            {
                bail!(
                    "page '{first_page}' field 'media_interface_id_app': enum '{enum_id}' entry '{}': name does not match ^[a-z0-9_]+$",
                    entry.name
                );
            }
            match &entry.value {
                EntryValue::Single(v) => {
                    if *v > 255 {
                        bail!(
                            "page '{first_page}' field 'media_interface_id_app': enum '{enum_id}' entry '{}': value {v} is outside range 0..255",
                            entry.name
                        );
                    }
                    let byte_val = *v as u8;
                    entries.push((byte_val, byte_val, entry.name.clone()));
                }
                EntryValue::Range { start, end } => {
                    if start > end {
                        bail!(
                            "page '{first_page}' field 'media_interface_id_app': enum '{enum_id}' entry '{}': range lo > hi ({start} > {end})",
                            entry.name
                        );
                    }
                    if *start > 255 || *end > 255 {
                        bail!(
                            "page '{first_page}' field 'media_interface_id_app': enum '{enum_id}' entry '{}': range bound > 255 ({start}..{end})",
                            entry.name
                        );
                    }
                    entries.push((*start as u8, *end as u8, entry.name.clone()));
                }
            }
        }

        // Check for duplicate / overlapping codes covering the same code
        let mut covered = [0u8; 256];
        for (lo, hi, name) in &entries {
            for c in *lo..=*hi {
                if covered[c as usize] > 0 {
                    bail!(
                        "page '{first_page}' field 'media_interface_id_app': enum '{enum_id}' has overlapping entries covering the same code 0x{c:02x} ('{name}')"
                    );
                }
                covered[c as usize] += 1;
            }
        }

        entries.sort_by_key(|(lo, hi, _)| (*lo, *hi));
        tables.push((case_val, enum_id.clone(), entries));
    }

    tables.sort_by_key(|(val, _, _)| *val);

    Ok(Some(MediaInterfacePlan { tables }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NormalizedDeclaration {
    discriminator: String,
    cases: BTreeMap<u8, String>,
}

fn parse_declaration(
    page_id: &str,
    field_name: &str,
    variants: &FieldVariants,
) -> Result<NormalizedDeclaration> {
    let FieldVariants::Structured(structured) = variants else {
        bail!("page '{page_id}' field '{field_name}': variants must be a mapping");
    };

    if structured.has_non_string_key {
        bail!("page '{page_id}' field '{field_name}': variants key must be a string");
    }
    if let Some(key_str) = structured.extra_keys.first() {
        bail!(
            "page '{page_id}' field '{field_name}': unexpected key '{key_str}' in variants (only 'discriminator' and 'cases' accepted)"
        );
    }

    // Discriminator
    let disc = structured.discriminator.as_ref().ok_or_else(|| {
        anyhow::anyhow!("page '{page_id}' field '{field_name}': variants missing 'discriminator'")
    })?;
    if disc.non_mapping {
        bail!("page '{page_id}' field '{field_name}': discriminator must be a mapping");
    }
    if disc.has_non_string_key {
        bail!("page '{page_id}' field '{field_name}': discriminator key must be a string");
    }
    if let Some(key_str) = disc.extra_keys.first() {
        bail!(
            "page '{page_id}' field '{field_name}': unexpected key '{key_str}' in discriminator (only 'field' accepted)"
        );
    }

    let field_val = disc.field.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "page '{page_id}' field '{field_name}': discriminator missing string 'field'"
        )
    })?;

    let normalized_disc = match field_val {
        "media_type" | "lower_memory.media_type" => "media_type".to_string(),
        other => {
            bail!(
                "page '{page_id}' field '{field_name}': unsupported discriminator field '{other}'"
            );
        }
    };

    // Cases
    let cases_val = structured.cases.as_ref().ok_or_else(|| {
        anyhow::anyhow!("page '{page_id}' field '{field_name}': variants missing 'cases'")
    })?;

    let mut cases = BTreeMap::new();
    match cases_val {
        VariantCases::Sequence(seq) => {
            for case_item in seq {
                if case_item.non_mapping {
                    bail!("page '{page_id}' field '{field_name}': case item must be a mapping");
                }
                if case_item.has_non_string_key {
                    bail!("page '{page_id}' field '{field_name}': case item key must be a string");
                }
                if let Some(key_str) = case_item.extra_keys.first() {
                    bail!(
                        "page '{page_id}' field '{field_name}': unexpected key '{key_str}' in case item (only 'when' and 'enum_ref' accepted)"
                    );
                }
                for (present, key_str) in [
                    (case_item.enum_inline.is_some(), "enum_inline"),
                    (case_item.ty.is_some(), "type"),
                    (case_item.encoding.is_some(), "encoding"),
                    (case_item.description.is_some(), "description"),
                ] {
                    if present {
                        bail!(
                            "page '{page_id}' field '{field_name}': unexpected key '{key_str}' in case item (only 'when' and 'enum_ref' accepted)"
                        );
                    }
                }

                let byte_val = match case_item.when.as_ref() {
                    Some(VariantWhen::Value {
                        value,
                        extra_keys,
                        has_non_string_key,
                    }) => {
                        if *has_non_string_key {
                            bail!(
                                "page '{page_id}' field '{field_name}': case 'when' key must be a string"
                            );
                        }
                        if let Some(key_str) = extra_keys.first() {
                            bail!(
                                "page '{page_id}' field '{field_name}': unexpected key '{key_str}' in case 'when' (only 'value' accepted)"
                            );
                        }
                        value.parse_u8().map_err(anyhow::Error::msg).with_context(|| {
                            format!(
                                "page '{page_id}' field '{field_name}': case value not an integer in 0..255"
                            )
                        })?
                    }
                    Some(VariantWhen::MappingMissingValue {
                        extra_keys,
                        has_non_string_key,
                        ..
                    }) => {
                        if *has_non_string_key {
                            bail!(
                                "page '{page_id}' field '{field_name}': case 'when' key must be a string"
                            );
                        }
                        if let Some(key_str) = extra_keys.first() {
                            bail!(
                                "page '{page_id}' field '{field_name}': unexpected key '{key_str}' in case 'when' (only 'value' accepted)"
                            );
                        }
                        bail!("page '{page_id}' field '{field_name}': case 'when' missing 'value'");
                    }
                    Some(VariantWhen::Range { .. }) => {
                        bail!(
                            "page '{page_id}' field '{field_name}': unexpected key 'range' in case 'when' (only 'value' accepted)"
                        );
                    }
                    Some(VariantWhen::Bare(_)) | None => {
                        bail!(
                            "page '{page_id}' field '{field_name}': case item missing 'when' mapping"
                        );
                    }
                };
                let enum_ref = case_item.enum_ref.as_deref().ok_or_else(|| {
                    anyhow::anyhow!(
                        "page '{page_id}' field '{field_name}': case item missing string 'enum_ref'"
                    )
                })?;

                if cases.contains_key(&byte_val) {
                    bail!(
                        "page '{page_id}' field '{field_name}': duplicate case value 0x{byte_val:02x}"
                    );
                }
                cases.insert(byte_val, enum_ref.to_string());
            }
        }
        VariantCases::Mapping(entries) => {
            for (k, target) in entries {
                let byte_val = k.parse_u8().map_err(anyhow::Error::msg).with_context(|| {
                    format!(
                        "page '{page_id}' field '{field_name}': case value not an integer in 0..255"
                    )
                })?;
                let enum_ref = match target {
                    VariantMapTarget::EnumRef(s) => s.clone(),
                    VariantMapTarget::Mapping {
                        enum_ref,
                        extra_keys,
                        has_non_string_key,
                    } => {
                        if *has_non_string_key {
                            bail!(
                                "page '{page_id}' field '{field_name}': case mapping key must be a string"
                            );
                        }
                        if let Some(key_str) = extra_keys.first() {
                            bail!(
                                "page '{page_id}' field '{field_name}': unexpected key '{key_str}' in case mapping (only 'enum_ref' accepted)"
                            );
                        }
                        enum_ref.clone().ok_or_else(|| {
                            anyhow::anyhow!(
                                "page '{page_id}' field '{field_name}': case mapping missing 'enum_ref'"
                            )
                        })?
                    }
                    VariantMapTarget::Invalid => {
                        bail!(
                            "page '{page_id}' field '{field_name}': unexpected value in cases mapping"
                        );
                    }
                };
                if cases.contains_key(&byte_val) {
                    bail!(
                        "page '{page_id}' field '{field_name}': duplicate case value 0x{byte_val:02x}"
                    );
                }
                cases.insert(byte_val, enum_ref);
            }
        }
        VariantCases::Invalid => {
            bail!("page '{page_id}' field '{field_name}': cases must be a sequence or mapping");
        }
    }

    Ok(NormalizedDeclaration {
        discriminator: normalized_disc,
        cases,
    })
}
