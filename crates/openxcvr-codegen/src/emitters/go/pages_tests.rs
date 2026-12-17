use super::*;
use crate::ir::pages::{PageField, PageSchema};

fn u8_field(name: &str, offset: u32) -> PageField {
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

fn i16be_field(name: &str, offset: u32) -> PageField {
    PageField {
        name: name.to_string(),
        display_name: None,
        offset: Some(offset),
        offset_expr: None,
        bit_offset: None,
        bit_offset_expr: None,
        bit_width: None,
        size_bytes: Some(2),
        ty: FieldType::I16Be,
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

fn lower_schema() -> PageSchema {
    PageSchema {
        spec: None,
        provenance: None,
        schema: "openxcvr.page.v1".to_string(),
        kind: "page".to_string(),
        id: "CmisLowerMemory".to_string(),
        title: "Test".to_string(),
        page_address: "lower".to_string(),
        checked_c: false,
        size_bytes: Some(128),
        field_includes: vec![],
        fields: vec![
            u8_field("sff8024_identifier", 0),
            i16be_field("temp_mon_value", 14),
        ],
        present_when: None,
        banking: None,
        bank_limits: None,
        page_select: None,
        page_select_field: None,
        source_path: None,
    }
}

fn upper_schema() -> PageSchema {
    PageSchema {
        spec: None,
        provenance: None,
        schema: "openxcvr.page.v1".to_string(),
        kind: "page".to_string(),
        id: "CmisPage00hAdministrative".to_string(),
        title: "Test".to_string(),
        page_address: "00h".to_string(),
        checked_c: false,
        size_bytes: Some(128),
        field_includes: vec![],
        fields: vec![
            u8_field("connector_type", 128), // flat 128 → file offset 0
        ],
        present_when: None,
        banking: None,
        bank_limits: None,
        page_select: None,
        page_select_field: None,
        source_path: None,
    }
}

fn instanced_expr_schema() -> PageSchema {
    let mut field = u8_field("adaptive_input_eq_store_tx", 135);
    field.offset = None;
    field.offset_expr = Some("135 + (lane - 1) / 4".to_string());
    field.bit_offset_expr = Some("((lane - 1) % 4) * 2".to_string());
    field.bit_width = Some(2);
    field.ty = FieldType::U2;
    field.instances = Some(InstancesDesc {
        index: "lane".to_string(),
        start: 1,
        end: 5,
    });

    PageSchema {
        spec: None,
        provenance: None,
        schema: "openxcvr.page.v1".to_string(),
        kind: "page".to_string(),
        id: "CmisPage10hLaneControl".to_string(),
        title: "Test".to_string(),
        page_address: "10h".to_string(),
        checked_c: false,
        size_bytes: Some(128),
        field_includes: vec![],
        fields: vec![field],
        present_when: None,
        banking: None,
        bank_limits: None,
        page_select: None,
        page_select_field: None,
        source_path: None,
    }
}

#[test]
fn test_lower_page_offsets() {
    let code = emit_page(&lower_schema());
    assert!(code.contains("package generated"));
    assert!(code.contains("type CmisLowerMemory struct"));
    assert!(code.contains("func DecodeCmisLowerMemory(buf []byte)"));
    // U8 at flat 0, lower base=0, file_off=0
    assert!(
        code.contains("Sff8024Identifier: int(buf[0])"),
        "wrong U8 decode\n---\n{code}"
    );
    // I16Be at flat 14, lower base=0, file_off=14
    assert!(
        code.contains("TempMonValue:      int(int16(binary.BigEndian.Uint16(buf[14:16])))"),
        "wrong I16Be decode\n---\n{code}"
    );
    assert!(
        code.contains("\"encoding/binary\""),
        "must import encoding/binary for I16Be"
    );
}

#[test]
fn test_upper_page_offsets() {
    let code = emit_page(&upper_schema());
    // connector_type at flat 128, upper base=128, file_off=0
    assert!(
        code.contains("ConnectorType: int(buf[0])"),
        "upper page offset must subtract 128\n---\n{code}"
    );
    assert!(
        !code.contains("\"encoding/binary\""),
        "no binary needed for U8"
    );
}

#[test]
fn test_instanced_field_evaluates_offset_and_bit_offset_exprs() {
    let code = emit_page(&instanced_expr_schema());
    assert!(
            code.contains(
                "AdaptiveInputEqStoreTx: []int{int(buf[7] & 0x3), int((buf[7] >> 2) & 0x3), int((buf[7] >> 4) & 0x3), int((buf[7] >> 6) & 0x3), int(buf[8] & 0x3)}"
            ),
            "instanced offset/bit expressions decoded incorrectly\n---\n{code}"
        );
}

#[test]
fn two_byte_enum_ref_decodes_full_width() {
    // SFF-8636 v2.12 § 7 / SFF-8472 v12.5a § 13: "Format ID (Bytes 128-129)",
    // 16-bit big-endian value (CA1Bh / 100Bh). A one-byte read truncates it.
    let mut f = u8_field("format_id", 0);
    f.ty = FieldType::EnumRef;
    f.size_bytes = Some(2);
    f.enum_ref = Some("Sff8636Page22hFormatId".to_string());
    let mut schema = lower_schema();
    schema.fields = vec![f];
    let code = emit_page(&schema);
    assert!(
        code.contains("FormatId: int(binary.BigEndian.Uint16(buf[0:2]))"),
        "2-byte enum must decode as big-endian u16\n---\n{code}"
    );
    assert!(
        !code.contains("FormatId: int(buf[0])"),
        "2-byte enum must not truncate to the first byte\n---\n{code}"
    );
    assert!(
        code.contains("\"encoding/binary\""),
        "2-byte enum decode requires the encoding/binary import\n---\n{code}"
    );
}

#[test]
fn sff8472_bitmaps_and_u32be_do_not_depend_on_go_int_width() {
    let mut signal = u8_field("signal_integrity_control_advertisement", 60);
    signal.ty = FieldType::Bitmap;
    signal.size_bytes = Some(6);
    signal.access = Some(crate::ir::pages::Access::Rw);
    let mut enhanced = signal.clone();
    enhanced.name = "enhanced_control_registers".into();
    enhanced.offset = Some(71);
    enhanced.size_bytes = Some(4);
    let mut word = enhanced.clone();
    word.ty = FieldType::U32Be;

    fn df(f: &PageField) -> DecodedField<'_> {
        DecodedField::new(f, 0)
    }
    let pos = |byte: i64| Position {
        flat_byte: byte,
        byte,
        bit: None,
    };
    // 01 02 83 04 05 06 AA BB: keep the high bytes on 386 without reading AA BB.
    assert_eq!(
        decode_scalar_go(df(&signal).wire, pos(60)),
        concat!(
            "uint64(buf[60])<<40 | uint64(buf[61])<<32 | uint64(buf[62])<<24 | ",
            "uint64(buf[63])<<16 | uint64(buf[64])<<8 | uint64(buf[65])"
        )
    );
    // 80 00 00 01 must be non-negative and have bit 31 set on 386.
    assert_eq!(
        decode_scalar_go(df(&enhanced).wire, pos(71)),
        "uint64(binary.BigEndian.Uint32(buf[71:75]))"
    );
    assert_eq!(
        decode_scalar_go(df(&word).wire, pos(71)),
        "binary.BigEndian.Uint32(buf[71:75])"
    );
    assert_eq!(go_type(df(&signal).field_wire_kind()), "uint64");
    assert_eq!(go_type(df(&enhanced).field_wire_kind()), "uint64");
    assert_eq!(go_type(df(&word).field_wire_kind()), "uint32");
    for n in [3, 5, 6, 7] {
        let mut f = signal.clone();
        f.size_bytes = Some(n);
        assert!(!needs_binary(
            df(&f).field_wire_kind(),
            df(&f).setter_eligible
        ));
        assert_eq!(encode_scalar_go(df(&f).wire, pos(60)), format!("\tfor i := 0; i < {n}; i++ {{\n\t\tbuf[60+i] = byte(value >> (({n} - 1 - i) * 8))\n\t}}"));
    }

    let mut eight = signal.clone();
    eight.size_bytes = Some(8);
    assert!(decode_scalar_go(df(&eight).wire, pos(60)).starts_with("uint64(buf[60])<<56"));
    assert!(decode_scalar_go(df(&eight).wire, pos(60)).ends_with("| uint64(buf[67])"));
    assert!(needs_binary(
        df(&eight).field_wire_kind(),
        df(&eight).setter_eligible
    ));
    assert_eq!(
        encode_scalar_go(df(&eight).wire, pos(60)),
        "\tbinary.BigEndian.PutUint64(buf[60:], value)"
    );
    eight.access = None;
    assert!(!needs_binary(
        df(&eight).field_wire_kind(),
        df(&eight).setter_eligible
    ));

    let mut checksum = u8_field("cc_dmi", 95);
    checksum.encoding = Some(
        serde_norway::from_str("{ kind: checksum, algorithm: sum8, covers_range: [0, 94] }")
            .unwrap(),
    );
    let mut schema = lower_schema();
    schema.id = "page_a2h_diagnostics_base".into();
    schema.fields = vec![signal, enhanced, checksum];
    let out = emit_page(&schema);
    for declaration in [
        "type PageA2hDiagnosticsBase struct",
        "func DecodePageA2hDiagnosticsBase(buf []byte) (*PageA2hDiagnosticsBase, error)",
        "func SetPageA2hDiagnosticsBaseSignalIntegrityControlAdvertisement(buf []byte, value uint64)",
        "func SetPageA2hDiagnosticsBaseEnhancedControlRegisters(buf []byte, value uint64)",
        "func RecomputePageA2hDiagnosticsBaseChecksums(buf []byte)",
    ] {
        assert!(out.contains(declaration), "missing {declaration} in {out}");
    }
}
