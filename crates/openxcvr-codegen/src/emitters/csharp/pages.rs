use crate::ir::decoded_page::{
    DecodedField, DecodedPage, Endian, LoweredWireKind, Position, WireShape,
};
use crate::ir::naming::{CSharpNaming, NamingPolicy};
use crate::ir::pages::PageSchema;

/// C# scalar type. `ulong` for u64; `long` for values exceeding signed 32-bit
/// (u32be, 4/8-byte bitmaps); `int` otherwise.
fn cs_type(kind: LoweredWireKind) -> &'static str {
    match kind {
        LoweredWireKind::Bool => "bool",
        LoweredWireKind::Int {
            size: 4,
            signed: false,
            ..
        } => "long",
        LoweredWireKind::Int { size: 8, .. } => "ulong",
        LoweredWireKind::BitmapBytes { size } if size >= 4 => "long",
        LoweredWireKind::BitSlice { .. }
        | LoweredWireKind::Int { .. }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { .. }
        | LoweredWireKind::BitmapBytes { .. } => "int",
        LoweredWireKind::Ascii { .. } => "string",
        LoweredWireKind::Bytes { .. } => "byte[]",
    }
}

fn bp(method: &str, o: usize, len: usize) -> String {
    format!("System.Buffers.Binary.BinaryPrimitives.{method}(buf.AsSpan({o}, {len}))")
}

fn decode_scalar_cs(f: WireShape<'_>, pos: Position) -> String {
    let op = f.lower_op(pos);
    let o = op.byte;
    let bo = op.bit;

    match op.kind {
        LoweredWireKind::Bool => format!("((buf[{o}] >> {bo}) & 0x1) != 0"),
        LoweredWireKind::BitSlice { mask, .. } => {
            if bo == 0 {
                format!("(buf[{o}] & 0x{mask:X})")
            } else {
                format!("((buf[{o}] >> {bo}) & 0x{mask:X})")
            }
        }
        LoweredWireKind::Int {
            size: 1,
            signed: false,
            ..
        }
        | LoweredWireKind::EnumRef { size: 1 }
        | LoweredWireKind::BitmapBytes { size: 1 } => format!("(int)buf[{o}]"),
        LoweredWireKind::Int {
            size: 1,
            signed: true,
            ..
        } => format!("(int)(sbyte)buf[{o}]"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { size: 2 }
        | LoweredWireKind::BitmapBytes { size: 2 } => {
            format!("(int){}", bp("ReadUInt16BigEndian", o, 2))
        }
        LoweredWireKind::Int {
            size: 2,
            signed: true,
            endian: Endian::Big,
        } => format!("(int){}", bp("ReadInt16BigEndian", o, 2)),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Little,
        } => format!("(int){}", bp("ReadUInt16LittleEndian", o, 2)),
        LoweredWireKind::Int {
            size: 4,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::BitmapBytes { size: 4 } => {
            format!("(long){}", bp("ReadUInt32BigEndian", o, 4))
        }
        LoweredWireKind::Int {
            size: 4,
            signed: true,
            endian: Endian::Big,
        } => bp("ReadInt32BigEndian", o, 4),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Little,
        } => bp("ReadUInt64LittleEndian", o, 8),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Big,
        } => bp("ReadUInt64BigEndian", o, 8),
        LoweredWireKind::BitmapBytes { size: 8 } => {
            format!("(long){}", bp("ReadUInt64BigEndian", o, 8))
        }
        LoweredWireKind::BitmapBytes { size } => {
            let ty = if size == 3 { "int" } else { "long" };
            (0..size)
                .map(|i| {
                    let byte = format!("({ty})buf[{}]", o + i);
                    let shift = (size - i - 1) * 8;
                    if shift == 0 {
                        byte
                    } else {
                        format!("({byte} << {shift})")
                    }
                })
                .collect::<Vec<_>>()
                .join(" | ")
        }
        LoweredWireKind::Ascii { size } => {
            format!("System.Text.Encoding.ASCII.GetString(buf, {o}, {size}).TrimEnd(' ')")
        }
        LoweredWireKind::Bytes { size, .. } => format!("buf[{o}..{}]", o + size),
        _ => unreachable!("unexpected lowered wire kind: {:?}", op.kind),
    }
}

struct FieldEmit {
    ty: String,
    name: String,
    init: String,
}

fn array_type(elem: &str) -> String {
    if elem == "byte[]" {
        "byte[][]".to_string()
    } else {
        format!("{elem}[]")
    }
}

fn emit_scalar_field(f: DecodedField<'_>) -> Option<FieldEmit> {
    let pos = f.scalar_read_position()?;
    let ty = cs_type(f.field_wire_kind()).to_string();
    Some(FieldEmit {
        ty,
        name: CSharpNaming.field_name(&f.source.name),
        init: decode_scalar_cs(f.wire, pos),
    })
}

fn emit_instanced_field(f: DecodedField<'_>) -> Option<FieldEmit> {
    let elem = cs_type(f.field_wire_kind());
    let positions = f.instance_read_positions()?;
    let elems: Vec<String> = positions
        .into_iter()
        .map(|pos| decode_scalar_cs(f.wire, pos))
        .collect();
    Some(FieldEmit {
        ty: array_type(elem),
        name: CSharpNaming.field_name(&f.source.name),
        init: format!("new {} {{ {} }}", array_type(elem), elems.join(", ")),
    })
}

/// C# encode body — inverse of `decode_scalar_cs` — into `byte[] buf`.
fn encode_scalar_cs(f: WireShape<'_>, pos: Position) -> String {
    let op = f.lower_op(pos);
    let o = op.byte;
    let bo = op.bit;
    let bp = "System.Buffers.Binary.BinaryPrimitives";
    match op.kind {
        LoweredWireKind::Bool => {
            format!("buf[{o}] = (byte)((buf[{o}] & ~(1 << {bo})) | ((value ? 1 : 0) << {bo}));")
        }
        LoweredWireKind::BitSlice { mask, .. } => format!(
            "buf[{o}] = (byte)((buf[{o}] & ~(0x{mask:X} << {bo})) | ((value & 0x{mask:X}) << {bo}));"
        ),
        LoweredWireKind::Int { size: 1, .. }
        | LoweredWireKind::EnumRef { size: 1 }
        | LoweredWireKind::BitmapBytes { size: 1 } => format!("buf[{o}] = (byte)value;"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { size: 2 }
        | LoweredWireKind::BitmapBytes { size: 2 } => {
            format!("{bp}.WriteUInt16BigEndian(buf.AsSpan({o}, 2), (ushort)value);")
        }
        LoweredWireKind::Int {
            size: 2,
            signed: true,
            endian: Endian::Big,
        } => format!("{bp}.WriteInt16BigEndian(buf.AsSpan({o}, 2), (short)value);"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Little,
        } => format!("{bp}.WriteUInt16LittleEndian(buf.AsSpan({o}, 2), (ushort)value);"),
        LoweredWireKind::Int {
            size: 4,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::BitmapBytes { size: 4 } => {
            format!("{bp}.WriteUInt32BigEndian(buf.AsSpan({o}, 4), (uint)value);")
        }
        LoweredWireKind::Int {
            size: 4,
            signed: true,
            endian: Endian::Big,
        } => format!("{bp}.WriteInt32BigEndian(buf.AsSpan({o}, 4), value);"),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Little,
        } => format!("{bp}.WriteUInt64LittleEndian(buf.AsSpan({o}, 8), value);"),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Big,
        } => format!("{bp}.WriteUInt64BigEndian(buf.AsSpan({o}, 8), value);"),
        LoweredWireKind::BitmapBytes { size: 8 } => {
            format!("{bp}.WriteUInt64BigEndian(buf.AsSpan({o}, 8), (ulong)value);")
        }
        LoweredWireKind::BitmapBytes { size } => format!(
            "for (int i = 0; i < {size}; i++) buf[{o} + i] = (byte)((value >> (({size} - 1 - i) * 8)) & 0xFF);"
        ),
        LoweredWireKind::Ascii { size } => format!(
            "var s = System.Text.Encoding.ASCII.GetBytes(value);\n            for (int i = 0; i < {size}; i++) buf[{o} + i] = i < s.Length ? s[i] : (byte)' ';"
        ),
        LoweredWireKind::Bytes { size, .. } => format!(
            "for (int i = 0; i < {size}; i++) buf[{o} + i] = i < value.Length ? value[i] : (byte)0;"
        ),
        _ => unreachable!("unexpected lowered wire kind: {:?}", op.kind),
    }
}

/// Emit a static `Set<Field>(byte[], value)` for a writable scalar field.
fn emit_setter_cs(f: DecodedField<'_>) -> Option<String> {
    if !f.setter_eligible || !f.has_known_byte_extent() {
        return None;
    }
    let ty = cs_type(f.field_wire_kind());
    let method = CSharpNaming.field_name(&f.source.name);

    // Scalar.
    if let Some(pos) = f.scalar_setter_position() {
        let body = encode_scalar_cs(f.wire, pos);
        return Some(format!(
            "\n        public static void Set{method}(byte[] buf, {ty} value)\n        {{\n            {body}\n        }}\n"
        ));
    }

    // Instanced: switch on index.
    if let Some(positions) = f.instance_setter_positions() {
        let mut arms = String::new();
        for (n, pos) in positions.into_iter().enumerate() {
            let body: String = encode_scalar_cs(f.wire, pos)
                .lines()
                .map(|l| format!("                    {}", l.trim_start()))
                .collect::<Vec<_>>()
                .join("\n");
            arms.push_str(&format!(
                "                case {n}:\n{body}\n                    break;\n"
            ));
        }
        return Some(format!(
            "\n        public static void Set{method}(byte[] buf, int index, {ty} value)\n        {{\n            switch (index)\n            {{\n{arms}            }}\n        }}\n"
        ));
    }
    None
}

/// Emit a static `RecomputeChecksums(byte[] buf)` for every page that has
/// ≥1 sum8 checksum field. Mirrors the Rust emitter's block.
fn emit_recompute_checksums_cs(page: DecodedPage<'_>) -> String {
    let checksums = page.checksum_plan();
    if checksums.is_empty() {
        return String::new();
    }

    let mut out = String::new();
    out.push_str("\n        public static void RecomputeChecksums(byte[] buf)\n        {\n");
    for entry in &checksums.entries {
        out.push_str(&format!(
            "            {{ byte sum = 0; for (int i = {}; i <= {}; i++) sum += buf[i]; buf[{}] = sum; }}\n",
            entry.start_idx, entry.end_idx, entry.target_idx
        ));
    }
    out.push_str("        }\n");
    out
}

pub fn emit_page(schema: &PageSchema) -> String {
    let page = DecodedPage::new(schema);
    let type_name = CSharpNaming.type_name(&schema.id);
    let min_size = page.min_size();

    let mut emits: Vec<FieldEmit> = Vec::new();
    for f in page.value_fields() {
        let emit_opt = if f.instances.is_some() {
            emit_instanced_field(f)
        } else {
            emit_scalar_field(f)
        };
        match emit_opt {
            Some(e) => emits.push(e),
            None => panic!("{}: cannot emit field {}", schema.id, f.source.name),
        }
    }

    let params: String = emits
        .iter()
        .map(|e| format!("        {} {}", e.ty, e.name))
        .collect::<Vec<_>>()
        .join(",\n");
    let args: String = emits
        .iter()
        .map(|e| format!("                {}", e.init))
        .collect::<Vec<_>>()
        .join(",\n");

    let setters: String = page.value_fields().filter_map(emit_setter_cs).collect();

    let recompute = emit_recompute_checksums_cs(page);

    format!(
        "// Generated by openxcvr-codegen. DO NOT EDIT.\n\
         using System;\n\n\
         namespace OpenXcvr.Generated\n{{\n\
         \x20\x20\x20\x20public sealed record {type_name}(\n{params}\n    )\n    {{\n\
         \x20\x20\x20\x20\x20\x20\x20\x20public static {type_name} Decode(byte[] buf)\n        {{\n\
         \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20if (buf.Length < {min_size})\n            {{\n\
         \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20throw new ArgumentException($\"expected >={min_size} bytes, got {{buf.Length}}\");\n\
         \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20}}\n\
         \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20return new {type_name}(\n{args}\n            );\n\
         \x20\x20\x20\x20\x20\x20\x20\x20}}\n{setters}{recompute}    }}\n}}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::pages::{FieldType, PageField, PageSchema};

    fn field(name: &str, offset: u32, ty: FieldType, size: Option<u32>) -> PageField {
        PageField {
            name: name.to_string(),
            display_name: None,
            offset: Some(offset),
            offset_expr: None,
            bit_offset: None,
            bit_offset_expr: None,
            bit_width: None,
            size_bytes: size,
            ty,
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

    fn page(fields: Vec<PageField>) -> PageSchema {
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
            fields,
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        }
    }

    #[test]
    fn emits_record_and_decoder() {
        let out = emit_page(&page(vec![
            field("cmis_revision", 1, FieldType::U8, Some(1)),
            field("temp_mon_value", 14, FieldType::I16Be, Some(2)),
        ]));
        assert!(
            out.contains("public sealed record CmisLowerMemory("),
            "{out}"
        );
        assert!(out.contains("int CmisRevision"), "{out}");
        assert!(
            out.contains("public static CmisLowerMemory Decode(byte[] buf)"),
            "{out}"
        );
        assert!(
            out.contains("ReadInt16BigEndian(buf.AsSpan(14, 2))"),
            "{out}"
        );
        assert!(out.contains("(int)buf[1]"), "{out}");
    }

    #[test]
    fn two_byte_enum_ref_decodes_full_width() {
        // SFF-8636 v2.12 § 7 / SFF-8472 v12.5a § 13: "Format ID (Bytes
        // 128-129)", 16-bit big-endian value (CA1Bh / 100Bh). A one-byte read
        // truncates it.
        let f = field("format_id", 0, FieldType::EnumRef, Some(2));
        let out = emit_page(&page(vec![f]));
        assert!(
            out.contains(
                "(int)System.Buffers.Binary.BinaryPrimitives.ReadUInt16BigEndian(buf.AsSpan(0, 2))"
            ),
            "2-byte enum must decode as big-endian u16\n---\n{out}"
        );
    }

    fn writable(name: &str, offset: u32, ty: FieldType) -> PageField {
        let mut f = field(name, offset, ty, Some(8));
        f.access = Some(crate::ir::pages::Access::Rw);
        f
    }

    #[test]
    fn sff8472_bitmaps_use_exact_width_and_preserve_bit_31() {
        let six = field(
            "signal_integrity_control_advertisement",
            60,
            FieldType::Bitmap,
            Some(6),
        );
        let four = field("enhanced_control_registers", 71, FieldType::Bitmap, Some(4));
        let pos = |byte: i64| Position {
            flat_byte: byte,
            byte,
            bit: None,
        };
        assert_eq!(
            cs_type(DecodedField::new(&six, 0).field_wire_kind()),
            "long"
        );
        assert_eq!(
            cs_type(DecodedField::new(&four, 0).field_wire_kind()),
            "long"
        );
        // 01 02 83 04 05 06 AA BB must exclude the two sentinel bytes.
        assert_eq!(
            decode_scalar_cs(DecodedField::new(&six, 0).wire, pos(60)),
            concat!(
                "((long)buf[60] << 40) | ((long)buf[61] << 32) | ((long)buf[62] << 24) | ",
                "((long)buf[63] << 16) | ((long)buf[64] << 8) | (long)buf[65]"
            )
        );
        // 80 00 00 01 must be read unsigned before widening to long.
        assert_eq!(
            decode_scalar_cs(DecodedField::new(&four, 0).wire, pos(71)),
            "(long)System.Buffers.Binary.BinaryPrimitives.ReadUInt32BigEndian(buf.AsSpan(71, 4))"
        );
        assert!(encode_scalar_cs(DecodedField::new(&four, 0).wire, pos(71))
            .contains("WriteUInt32BigEndian(buf.AsSpan(71, 4), (uint)value)"));
        for n in [3, 5, 6, 7] {
            let f = field("bitmap", 60, FieldType::Bitmap, Some(n));
            let ty = if n == 3 { "int" } else { "long" };
            assert_eq!(cs_type(DecodedField::new(&f, 0).field_wire_kind()), ty);
            assert!(decode_scalar_cs(DecodedField::new(&f, 0).wire, pos(60))
                .ends_with(&format!("({ty})buf[{}]", 60 + n - 1)));
            assert_eq!(
                encode_scalar_cs(DecodedField::new(&f, 0).wire, pos(60)),
                format!("for (int i = 0; i < {n}; i++) buf[60 + i] = (byte)((value >> (({n} - 1 - i) * 8)) & 0xFF);")
            );
        }
    }

    #[test]
    fn u64_is_ulong_without_a_signed_cast_and_u32_stays_long() {
        let out = emit_page(&page(vec![
            writable("counter_le", 0, FieldType::U64Le),
            writable("counter_be", 8, FieldType::U64Be),
            field("module_power_up_time", 16, FieldType::U32Be, Some(4)),
        ]));
        assert!(out.contains("ulong CounterLe"), "{out}");
        assert!(out.contains("ulong CounterBe"), "{out}");
        assert!(out.contains("long ModulePowerUpTime"), "{out}");
        assert!(
            out.contains(
                "System.Buffers.Binary.BinaryPrimitives.ReadUInt64LittleEndian(buf.AsSpan(0, 8))"
            ),
            "{out}"
        );
        assert!(
            out.contains(
                "System.Buffers.Binary.BinaryPrimitives.ReadUInt64BigEndian(buf.AsSpan(8, 8))"
            ),
            "{out}"
        );
        assert!(
            !out.contains("(long)System.Buffers.Binary.BinaryPrimitives.ReadUInt64"),
            "{out}"
        );
        assert!(
            out.contains("WriteUInt64LittleEndian(buf.AsSpan(0, 8), value)"),
            "{out}"
        );
        assert!(
            out.contains("WriteUInt64BigEndian(buf.AsSpan(8, 8), value)"),
            "{out}"
        );
        assert!(!out.contains("(ulong)value"), "writer must not cast\n{out}");
        assert!(
            out.contains("void SetCounterLe(byte[] buf, ulong value)"),
            "{out}"
        );
    }
}
