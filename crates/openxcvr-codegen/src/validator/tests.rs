use super::validate_pages;
use crate::ir::pages::{FieldType, PageField, PageSchema};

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
        enum_inline_coverage: None,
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
        source_path: None,
    };

    validate_pages(&[schema]).expect("both halves are valid within an A0h page");
}
