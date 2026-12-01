use std::collections::{HashMap, HashSet};

use anyhow::{bail, ensure};

use crate::expr::compute;
use crate::ir::decoded_page::WireShape;
use crate::ir::pages::{page_base, FieldType, InstancesDesc, PageField, PageSchema};
use crate::ir::version::{applicable_revs, resolve_field_for_rev, Rev};
use crate::parser::pages::ALLOWED_PAGE_SCHEMAS;

use super::enums::validate_inline_enums;

pub(crate) fn validate_checked_c_owner(
    schema: &PageSchema,
    owner: Option<&str>,
) -> anyhow::Result<()> {
    ensure!(
        !schema.checked_c || owner == Some("cmis"),
        "{}: checked_c is only valid for pages owned by cmis (found {owner:?})",
        schema.id
    );
    Ok(())
}

pub fn validate_pages(schemas: &[PageSchema]) -> anyhow::Result<()> {
    // An enum-only namespace (SFF-8024) is a valid generate target. Rejecting
    // an empty page list here made `generate --spec sff-8024` fail even though
    // the registry loads and its enums render.
    if schemas.is_empty() {
        return Ok(());
    }

    let mut ids = HashSet::new();
    for schema in schemas {
        if let Some(spec) = &schema.spec {
            validate_checked_c_owner(schema, Some(&spec.id))?;
        }
        let family_revs =
            crate::ir::version::family_revs_for_spec(schema.spec.as_ref().map(|s| s.id.as_str()));
        ensure!(
            ALLOWED_PAGE_SCHEMAS.contains(&schema.schema.as_str()),
            "{}: unexpected page schema {}",
            schema.id,
            schema.schema
        );
        ensure!(
            schema.kind == "page",
            "{}: unexpected page kind {}",
            schema.id,
            schema.kind
        );
        ensure!(!schema.id.trim().is_empty(), "page schema has empty id");
        ensure!(
            ids.insert(schema.id.as_str()),
            "duplicate page id {}",
            schema.id
        );
        ensure!(
            !schema.fields.is_empty(),
            "{}: page has no fields",
            schema.id
        );

        let mut field_names = HashSet::new();
        for field in &schema.fields {
            ensure!(
                field_names.insert(field.name.as_str()),
                "{}: duplicate field name {}",
                schema.id,
                field.name
            );
            let revisions = applicable_revs(field, family_revs);
            ensure!(
                !revisions.is_empty(),
                "{}: field {} has an empty revision window (since {:?}, until {:?})",
                schema.id,
                field.name,
                field.since,
                field.until
            );
            validate_field_addressing(schema, field)?;
            for &rev in &revisions {
                validate_field_addressing(schema, &resolve_field_for_rev(field, rev))?;
            }
        }
        check_occupancy(schema, family_revs)?;
    }

    validate_inline_enums(schemas)?;

    Ok(())
}

/// `behavior.part_of`, when present, is the raw value of that key.
fn behavior_part_of(field: &PageField) -> Option<&serde_norway::Value> {
    field.behavior.as_ref()?.get("part_of")
}

/// The direct `behavior.part_of` parent of every child row, as schema field
/// indices, at each revision where the child applies.
///
/// A child names another field of the same page. At every revision where the
/// child applies, the parent applies, does not itself carry `part_of` (so the
/// relation cannot nest or cycle), and holds every bit of the child.
fn part_of_parents(
    schema: &PageSchema,
    family_revs: &[Rev],
) -> anyhow::Result<HashMap<(usize, Rev), usize>> {
    let mut parents = HashMap::new();
    for (index, field) in schema.fields.iter().enumerate() {
        for &rev in &applicable_revs(field, family_revs) {
            let resolved = resolve_field_for_rev(field, rev);
            let Some(part_of) = behavior_part_of(&resolved) else {
                continue;
            };
            let Some(parent_name) = part_of.as_str() else {
                bail!(
                    "{}: field {}: behavior.part_of must be a string",
                    schema.id,
                    field.name
                );
            };
            ensure!(
                parent_name != field.name,
                "{}: field {}: behavior.part_of names itself",
                schema.id,
                field.name
            );
            let Some(parent_index) = schema
                .fields
                .iter()
                .position(|candidate| candidate.name == parent_name)
            else {
                bail!(
                    "{}: field {}: behavior.part_of names unknown field {}",
                    schema.id,
                    field.name,
                    parent_name
                );
            };
            let parent = &schema.fields[parent_index];
            ensure!(
                applicable_revs(parent, family_revs).contains(&rev),
                "{}: field {}: behavior.part_of parent {} is absent in revision {}",
                schema.id,
                field.name,
                parent_name,
                rev.as_str()
            );
            let parent_resolved = resolve_field_for_rev(parent, rev);
            if let Some(grandparent) = behavior_part_of(&parent_resolved) {
                bail!(
                    "{}: field {}: behavior.part_of parent {} is itself part of {} in revision {}",
                    schema.id,
                    field.name,
                    parent_name,
                    grandparent.as_str().unwrap_or("another row"),
                    rev.as_str()
                );
            }
            let mut parent_bits = HashSet::new();
            for span in field_spans(schema, &parent_resolved)? {
                parent_bits.extend(span.bits());
            }
            for span in field_spans(schema, &resolved)? {
                for (byte, bit) in span.bits() {
                    ensure!(
                        parent_bits.contains(&(byte, bit)),
                        "{}: field {} is outside parent {} at byte {} bit {} in revision {}",
                        schema.id,
                        field.name,
                        parent_name,
                        byte,
                        bit,
                        rev.as_str()
                    );
                }
            }
            parents.insert((index, rev), parent_index);
        }
    }
    Ok(parents)
}

/// Reject rows that overlap at a revision where both apply.
///
/// The union view can contain mutually exclusive revision fields, so rows
/// collide only at a shared revision. Every row occupies its bits, and two
/// occupants collide unless they are a child and its own `part_of` parent.
/// Any other pair that includes a child collides. A pair without a child keeps
/// the long-standing rule: a row that is conditional (`present_when`), has
/// variants, or is a bitmap or composite may overlap anything. Such rows are
/// entered only on pages with a child, the only place they can collide.
fn check_occupancy(schema: &PageSchema, family_revs: &[Rev]) -> anyhow::Result<()> {
    let parents = part_of_parents(schema, family_revs)?;
    let exempt: Vec<bool> = schema
        .fields
        .iter()
        .map(|field| {
            field.present_when.is_some()
                || field.variants.is_some()
                || matches!(field.ty, FieldType::Bitmap | FieldType::Composite)
        })
        .collect();
    let collides = |a: usize, b: usize, rev: Rev| {
        if parents.get(&(a, rev)) == Some(&b) || parents.get(&(b, rev)) == Some(&a) {
            false
        } else if parents.contains_key(&(a, rev)) || parents.contains_key(&(b, rev)) {
            true
        } else {
            !exempt[a] && !exempt[b]
        }
    };
    let mut occupied: HashMap<(Rev, i64, u32), Vec<usize>> = HashMap::new();
    for (index, field) in schema.fields.iter().enumerate() {
        if exempt[index] && parents.is_empty() {
            continue;
        }
        for &rev in &applicable_revs(field, family_revs) {
            let resolved = resolve_field_for_rev(field, rev);
            for span in field_spans(schema, &resolved)? {
                for (byte, bit) in span.bits() {
                    let occupants = occupied.entry((rev, byte, bit)).or_default();
                    if let Some(&other) =
                        occupants.iter().find(|&&other| collides(index, other, rev))
                    {
                        bail!(
                            "{}: fields {} and {} overlap at byte {} bit {} in revision {}",
                            schema.id,
                            schema.fields[other].name,
                            field.name,
                            byte,
                            bit,
                            rev.as_str()
                        );
                    }
                    occupants.push(index);
                }
            }
        }
    }
    Ok(())
}

pub(super) struct BitSpan {
    byte: i64,
    pub(super) bit_start: u32,
    pub(super) bit_width: u32,
    byte_width: u32,
}

impl BitSpan {
    fn bits(&self) -> Vec<(i64, u32)> {
        if self.bit_width < 8 || self.byte_width == 1 {
            return (self.bit_start..self.bit_start + self.bit_width)
                .map(|bit| (self.byte, bit))
                .collect();
        }

        let mut bits = Vec::new();
        for byte in self.byte..self.byte + self.byte_width as i64 {
            for bit in 0..8 {
                bits.push((byte, bit));
            }
        }
        bits
    }
}

fn validate_field_addressing(schema: &PageSchema, field: &PageField) -> anyhow::Result<()> {
    ensure!(
        !field.name.trim().is_empty(),
        "{}: field has empty name",
        schema.id
    );
    ensure!(
        field.offset.is_some() ^ field.offset_expr.is_some(),
        "{}.{}: exactly one of offset or offset_expr is required",
        schema.id,
        field.name
    );

    if matches!(
        field.ty,
        FieldType::Ascii | FieldType::Bytes | FieldType::Composite
    ) {
        ensure!(
            field.size_bytes.unwrap_or(0) > 0,
            "{}.{}: {} field requires positive size_bytes",
            schema.id,
            field.name,
            field_type_name(&field.ty)
        );
    }

    if let Some(inst) = &field.instances {
        ensure!(
            inst.start <= inst.end,
            "{}.{}: invalid instance range {}..{}",
            schema.id,
            field.name,
            inst.start,
            inst.end
        );
        ensure!(
            !inst.index.trim().is_empty(),
            "{}.{}: instance index name is empty",
            schema.id,
            field.name
        );
    } else {
        ensure!(
            field.offset_expr.is_none() && field.bit_offset_expr.is_none(),
            "{}.{}: expressions require instances",
            schema.id,
            field.name
        );
    }

    for span in field_spans(schema, field)? {
        ensure!(
            span.byte >= 0,
            "{}.{}: negative page-relative byte offset {}",
            schema.id,
            field.name,
            span.byte
        );
        let page_size = schema.size_bytes.unwrap_or(128) as i64;
        ensure!(
            span.byte + span.byte_width as i64 <= page_size,
            "{}.{}: byte span {}..{} exceeds page size {}",
            schema.id,
            field.name,
            span.byte,
            span.byte + span.byte_width as i64 - 1,
            page_size
        );
        ensure!(
            span.bit_width > 0 && span.bit_width <= 8,
            "{}.{}: invalid bit_width {}",
            schema.id,
            field.name,
            span.bit_width
        );
        ensure!(
            span.bit_start < 8 && span.bit_start + span.bit_width <= 8,
            "{}.{}: bit span {}..{} crosses a byte",
            schema.id,
            field.name,
            span.bit_start,
            span.bit_start + span.bit_width - 1
        );
    }

    Ok(())
}

pub(super) fn field_spans(schema: &PageSchema, field: &PageField) -> anyhow::Result<Vec<BitSpan>> {
    let base = page_base(schema);
    let byte_width = byte_width(field)?;
    let bit_width = WireShape::new(field).packed_bits();

    let mut spans = Vec::new();
    if let Some(inst) = &field.instances {
        for i in inst.start..=inst.end {
            let flat = resolve_offset(field, inst, i, &schema.id)?;
            let bit_start = resolve_bit_offset(field, inst, i, &schema.id)?;
            spans.push(BitSpan {
                byte: flat - base,
                bit_start,
                bit_width,
                byte_width,
            });
        }
    } else {
        spans.push(BitSpan {
            byte: field.offset.unwrap() as i64 - base,
            bit_start: field.bit_offset.unwrap_or(0),
            bit_width,
            byte_width,
        });
    }
    Ok(spans)
}

fn resolve_offset(
    field: &PageField,
    inst: &InstancesDesc,
    i: i64,
    page_id: &str,
) -> anyhow::Result<i64> {
    if let Some(expr) = &field.offset_expr {
        compute(expr, &inst.index, i).map_err(|e| {
            anyhow::anyhow!(
                "{}.{}: bad offset_expr {:?}: {e}",
                page_id,
                field.name,
                expr
            )
        })
    } else {
        Ok(field.offset.unwrap() as i64)
    }
}

fn resolve_bit_offset(
    field: &PageField,
    inst: &InstancesDesc,
    i: i64,
    page_id: &str,
) -> anyhow::Result<u32> {
    let value = if let Some(expr) = &field.bit_offset_expr {
        compute(expr, &inst.index, i).map_err(|e| {
            anyhow::anyhow!(
                "{}.{}: bad bit_offset_expr {:?}: {e}",
                page_id,
                field.name,
                expr
            )
        })?
    } else {
        field.bit_offset.unwrap_or(0) as i64
    };
    ensure!(
        value >= 0,
        "{}.{}: negative bit offset {}",
        page_id,
        field.name,
        value
    );
    Ok(value as u32)
}

fn byte_width(field: &PageField) -> anyhow::Result<u32> {
    if is_sub_byte(field) {
        return Ok(1);
    }

    let width = match field.ty {
        FieldType::Bool
        | FieldType::U2
        | FieldType::U3
        | FieldType::U4
        | FieldType::U5
        | FieldType::U6
        | FieldType::U7
        | FieldType::U8
        | FieldType::I8
        | FieldType::EnumRef => 1,
        FieldType::U16Be
        | FieldType::I16Be
        | FieldType::U16Le
        | FieldType::F16Be
        | FieldType::X16Be => 2,
        FieldType::U32Be | FieldType::I32Be => 4,
        FieldType::U64Le | FieldType::U64Be => 8,
        FieldType::Ascii | FieldType::Bytes | FieldType::Composite | FieldType::Bitmap => {
            field.size_bytes.unwrap_or(1)
        }
    };

    ensure!(width > 0, "{}: byte width must be positive", field.name);
    Ok(width)
}

pub(super) fn is_sub_byte(field: &PageField) -> bool {
    matches!(
        field.ty,
        FieldType::Bool
            | FieldType::U2
            | FieldType::U3
            | FieldType::U4
            | FieldType::U5
            | FieldType::U6
            | FieldType::U7
    ) || field.bit_offset.is_some()
        || field.bit_offset_expr.is_some()
        || field.bit_width.is_some()
}

fn field_type_name(ty: &FieldType) -> &'static str {
    match ty {
        FieldType::Bool => "bool",
        FieldType::U2 => "u2",
        FieldType::U3 => "u3",
        FieldType::U4 => "u4",
        FieldType::U5 => "u5",
        FieldType::U6 => "u6",
        FieldType::U7 => "u7",
        FieldType::U8 => "u8",
        FieldType::I8 => "i8",
        FieldType::U16Be => "u16be",
        FieldType::I16Be => "i16be",
        FieldType::U16Le => "u16le",
        FieldType::U32Be => "u32be",
        FieldType::I32Be => "i32be",
        FieldType::U64Le => "u64le",
        FieldType::U64Be => "u64be",
        FieldType::F16Be => "f16be",
        FieldType::X16Be => "x16be",
        FieldType::Ascii => "ascii",
        FieldType::Bitmap => "bitmap",
        FieldType::Bytes => "bytes",
        FieldType::Composite => "composite",
        FieldType::EnumRef => "enum_ref",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(name: &str, offset: u32) -> PageField {
        PageField {
            name: name.to_string(),
            display_name: None,
            offset: Some(offset),
            offset_expr: None,
            bit_offset: None,
            bit_offset_expr: None,
            bit_width: None,
            size_bytes: Some(1),
            ty: FieldType::U8,
            enum_ref: None,
            composite_ref: None,
            encoding: None,
            unit: None,
            access: None,
            metadata: Default::default(),
            setter_eligible: None,
            explicit_access: None,
            field_category: None,
            tags: vec![],
            flags: None,
            description: None,
            instances: None,
            variants: None,
            present_when: None,
            content_switch: None,
            enum_inline: None,
            provenance: None,
            scope: None,
            behavior: None,
            constraints: None,
            default_value: None,
            template: None,
            supplement: None,
            since: None,
            until: None,
            changed_in: None,
            renamed_from: None,
            aliased_to: None,
            provides: None,
        }
    }

    #[test]
    fn validates_fields_in_both_halves_of_256_byte_page() {
        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "Sff8472A0hMemory".to_string(),
            title: "SFF-8472 A0h Memory".to_string(),
            page_address: "A0h".to_string(),
            checked_c: false,
            size_bytes: Some(256),
            field_includes: vec![],
            fields: vec![field("lower_half", 0), field("upper_half", 200)],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
        };

        validate_pages(&[schema]).expect("both halves are valid within an A0h page");
    }
}
