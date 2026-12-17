use crate::ir::decoded_page::{
    DecodedField, DecodedPage, Endian, LoweredWireKind, Position, WireShape,
};
use crate::ir::naming::{JavaNaming, NamingPolicy};
use crate::ir::pages::PageSchema;

/// Java scalar type. `java.math.BigInteger` for u64 (always non-negative); `long` for
/// values exceeding signed 32-bit (u32be, 4/8-byte bitmaps); `int` otherwise
/// (Java has no unsigned types).
fn java_type(kind: LoweredWireKind) -> &'static str {
    match kind {
        LoweredWireKind::Bool => "boolean",
        LoweredWireKind::Int {
            size: 4,
            signed: false,
            ..
        } => "long",
        LoweredWireKind::Int { size: 8, .. } => "java.math.BigInteger",
        LoweredWireKind::BitmapBytes { size } if size >= 4 => "long",
        LoweredWireKind::BitSlice { .. }
        | LoweredWireKind::Int { .. }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { .. }
        | LoweredWireKind::BitmapBytes { .. } => "int",
        LoweredWireKind::Ascii { .. } => "String",
        LoweredWireKind::Bytes { .. } => "byte[]",
    }
}

fn b(o: usize) -> String {
    format!("(buf[{o}] & 0xFF)")
}

fn be_uint(o: usize, size: usize, as_long: bool) -> String {
    let terms: Vec<String> = (0..size)
        .map(|i| {
            let shift = (size - i - 1) * 8;
            let byte = if as_long {
                format!("(long) {}", b(o + i))
            } else {
                b(o + i)
            };
            if shift == 0 {
                byte
            } else {
                format!("({byte} << {shift})")
            }
        })
        .collect();
    format!("({})", terms.join(" | "))
}

fn decode_scalar_java(f: WireShape<'_>, pos: Position) -> String {
    let op = f.lower_op(pos);
    let o = op.byte;
    let bo = op.bit;

    match op.kind {
        LoweredWireKind::Bool => format!("(({} >> {bo}) & 0x1) != 0", b(o)),
        LoweredWireKind::BitSlice { mask, .. } => {
            if bo == 0 {
                format!("({} & 0x{mask:X})", b(o))
            } else {
                format!("(({} >> {bo}) & 0x{mask:X})", b(o))
            }
        }
        LoweredWireKind::Int {
            size: 1,
            signed: false,
            ..
        }
        | LoweredWireKind::EnumRef { size: 1 } => b(o),
        LoweredWireKind::Int {
            size: 1,
            signed: true,
            ..
        } => format!("(int) buf[{o}]"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { size: 2 } => be_uint(o, 2, false),
        LoweredWireKind::Int {
            size: 2,
            signed: true,
            endian: Endian::Big,
        } => format!("(int) (short) {}", be_uint(o, 2, false)),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Little,
        } => format!("({} | ({} << 8))", b(o), b(o + 1)),
        LoweredWireKind::Int {
            size: 4,
            signed: false,
            endian: Endian::Big,
        } => be_uint(o, 4, true),
        LoweredWireKind::Int {
            size: 4,
            signed: true,
            endian: Endian::Big,
        } => format!(
            "(({} << 24) | ({} << 16) | ({} << 8) | {})",
            b(o),
            b(o + 1),
            b(o + 2),
            b(o + 3)
        ),
        // Signum 1 plus a big-endian magnitude: the value is always >= 0,
        // including magnitudes whose high bit is set (which a Java long would
        // treat as negative).
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Little,
        } => format!(
            "new java.math.BigInteger(1, new byte[] {{ buf[{}], buf[{}], buf[{}], buf[{}], buf[{}], buf[{}], buf[{}], buf[{}] }})",
            o + 7,
            o + 6,
            o + 5,
            o + 4,
            o + 3,
            o + 2,
            o + 1,
            o
        ),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Big,
        } => format!(
            "new java.math.BigInteger(1, new byte[] {{ buf[{}], buf[{}], buf[{}], buf[{}], buf[{}], buf[{}], buf[{}], buf[{}] }})",
            o,
            o + 1,
            o + 2,
            o + 3,
            o + 4,
            o + 5,
            o + 6,
            o + 7
        ),
        LoweredWireKind::BitmapBytes { size } => be_uint(o, size, size >= 4),
        LoweredWireKind::Ascii { size } => format!(
            "new String(buf, {o}, {size}, java.nio.charset.StandardCharsets.US_ASCII).replaceAll(\"[ ]+$\", \"\")"
        ),
        LoweredWireKind::Bytes { size, .. } => {
            format!("java.util.Arrays.copyOfRange(buf, {o}, {})", o + size)
        }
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
    let ty = java_type(f.field_wire_kind()).to_string();
    Some(FieldEmit {
        ty,
        name: JavaNaming.field_name(&f.source.name),
        init: decode_scalar_java(f.wire, pos),
    })
}

fn emit_instanced_field(f: DecodedField<'_>) -> Option<FieldEmit> {
    let elem = java_type(f.field_wire_kind());
    let positions = f.instance_read_positions()?;
    let elems: Vec<String> = positions
        .into_iter()
        .map(|pos| decode_scalar_java(f.wire, pos))
        .collect();
    Some(FieldEmit {
        ty: array_type(elem),
        name: JavaNaming.field_name(&f.source.name),
        init: format!("new {} {{ {} }}", array_type(elem), elems.join(", ")),
    })
}

fn put_java(o: usize, size: usize, le: bool) -> String {
    (0..size)
        .map(|i| {
            let shift = if le { i * 8 } else { (size - 1 - i) * 8 };
            if shift == 0 {
                format!("buf[{}] = (byte) value;", o + i)
            } else {
                format!("buf[{}] = (byte) (value >> {shift});", o + i)
            }
        })
        .collect::<Vec<_>>()
        .join("\n        ")
}

/// Write a BigInteger in [0, 2^64-1] as 8 bytes. Out of range throws
/// IllegalArgumentException. `toByteArray` is big-endian two's-complement and
/// may carry a leading zero when the high bit is set; the loop keeps the low 8.
fn encode_u64_java(o: usize, le: bool) -> String {
    let index = if le {
        format!("{o} + (7 - u64i)")
    } else {
        format!("{o} + u64i")
    };
    [
        "if (value == null || value.signum() < 0 || value.bitLength() > 64) {",
        "throw new IllegalArgumentException(\"u64 out of range: \" + value);",
        "}",
        "byte[] u64mag = value.toByteArray();",
        "for (int u64i = 0; u64i < 8; u64i++) {",
        "int u64mi = u64mag.length - 8 + u64i;",
        &format!("buf[{index}] = u64mi >= 0 ? u64mag[u64mi] : (byte) 0;"),
        "}",
    ]
    .join("\n        ")
}

/// Java encode body — inverse of `decode_scalar_java` — into `byte[] buf`.
fn encode_scalar_java(f: WireShape<'_>, pos: Position) -> String {
    let op = f.lower_op(pos);
    let o = op.byte;
    let bo = op.bit;
    match op.kind {
        LoweredWireKind::Bool => {
            format!("buf[{o}] = (byte) ((buf[{o}] & ~(1 << {bo})) | ((value ? 1 : 0) << {bo}));")
        }
        LoweredWireKind::BitSlice { mask, .. } => format!(
            "buf[{o}] = (byte) ((buf[{o}] & ~(0x{mask:X} << {bo})) | ((value & 0x{mask:X}) << {bo}));"
        ),
        LoweredWireKind::Int { size: 1, .. } | LoweredWireKind::EnumRef { size: 1 } => {
            format!("buf[{o}] = (byte) value;")
        }
        LoweredWireKind::Int {
            size: 2,
            endian: Endian::Big,
            ..
        }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { size: 2 } => put_java(o, 2, false),
        LoweredWireKind::Int {
            size: 2,
            endian: Endian::Little,
            ..
        } => put_java(o, 2, true),
        LoweredWireKind::Int {
            size: 4,
            endian: Endian::Big,
            ..
        } => put_java(o, 4, false),
        LoweredWireKind::Int {
            size: 8,
            endian: Endian::Little,
            ..
        } => encode_u64_java(o, true),
        LoweredWireKind::Int {
            size: 8,
            endian: Endian::Big,
            ..
        } => encode_u64_java(o, false),
        LoweredWireKind::BitmapBytes { size } => put_java(o, size, false),
        LoweredWireKind::Ascii { size } => format!(
            "byte[] s = value.getBytes(java.nio.charset.StandardCharsets.US_ASCII);\n        for (int i = 0; i < {size}; i++) buf[{o} + i] = i < s.length ? s[i] : (byte) ' ';"
        ),
        LoweredWireKind::Bytes { size, .. } => {
            format!("for (int i = 0; i < {size}; i++) buf[{o} + i] = i < value.length ? value[i] : 0;")
        }
        _ => unreachable!("unexpected lowered wire kind: {:?}", op.kind),
    }
}

/// Emit a static `set<Field>(byte[], value)` for a writable scalar field.
fn emit_setter_java(f: DecodedField<'_>) -> Option<String> {
    if !f.setter_eligible || !f.has_known_byte_extent() {
        return None;
    }
    let ty = java_type(f.field_wire_kind());
    let method = crate::ir::naming::pascal_segments(&f.source.name);

    // Scalar.
    if let Some(pos) = f.scalar_setter_position() {
        let body = encode_scalar_java(f.wire, pos);
        return Some(format!(
            "\n    public static void set{method}(byte[] buf, {ty} value) {{\n        {body}\n    }}\n"
        ));
    }

    // Instanced: switch on index.
    if let Some(positions) = f.instance_setter_positions() {
        let mut arms = String::new();
        for (n, pos) in positions.into_iter().enumerate() {
            let body: String = encode_scalar_java(f.wire, pos)
                .lines()
                .map(|l| format!("                {}", l.trim_start()))
                .collect::<Vec<_>>()
                .join("\n");
            arms.push_str(&format!(
                "            case {n}:\n{body}\n                break;\n"
            ));
        }
        return Some(format!(
            "\n    public static void set{method}(byte[] buf, int index, {ty} value) {{\n        switch (index) {{\n{arms}        }}\n    }}\n"
        ));
    }
    None
}

pub fn emit_page(schema: &PageSchema) -> String {
    let page = DecodedPage::new(schema);
    let type_name = JavaNaming.type_name(&schema.id);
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

    let decls: String = emits
        .iter()
        .map(|e| format!("    public final {} {};\n", e.ty, e.name))
        .collect();
    let params: String = emits
        .iter()
        .map(|e| format!("{} {}", e.ty, e.name))
        .collect::<Vec<_>>()
        .join(", ");
    let assigns: String = emits
        .iter()
        .map(|e| format!("        this.{n} = {n};\n", n = e.name))
        .collect();
    let args: String = emits
        .iter()
        .map(|e| format!("            {}", e.init))
        .collect::<Vec<_>>()
        .join(",\n");

    let setters: String = page.value_fields().filter_map(emit_setter_java).collect();

    // checksum recompute: emit recomputeChecksums() for every page that has
    // ≥1 sum8 checksum field.
    let checksums = page.checksum_plan();
    let checksum = if !checksums.is_empty() {
        let mut lines = String::new();
        for entry in &checksums.entries {
            lines.push_str(&format!(
                "        {{ int s = 0; for (int i = {}; i <= {}; i++) s += (buf[i] & 0xFF); buf[{}] = (byte) s; }}\n",
                entry.start_idx, entry.end_idx, entry.target_idx
            ));
        }
        format!("\n    public static void recomputeChecksums(byte[] buf) {{\n{lines}    }}\n")
    } else {
        String::new()
    };

    format!(
        "// Generated by openxcvr-codegen. DO NOT EDIT.\n\
         package com.openxcvr.generated;\n\n\
         public final class {type_name} {{\n{decls}\n\
         \x20\x20\x20\x20public {type_name}({params}) {{\n{assigns}\x20\x20\x20\x20}}\n\n\
         \x20\x20\x20\x20public static {type_name} decode(byte[] buf) {{\n\
         \x20\x20\x20\x20\x20\x20\x20\x20if (buf.length < {min_size}) {{\n\
         \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20throw new IllegalArgumentException(\"expected >={min_size} bytes, got \" + buf.length);\n\
         \x20\x20\x20\x20\x20\x20\x20\x20}}\n\
         \x20\x20\x20\x20\x20\x20\x20\x20return new {type_name}(\n{args}\n        );\n\
         \x20\x20\x20\x20}}\n{setters}{checksum}}}\n"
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
    fn sff8472_bitmaps_widen_each_byte_before_shifting() {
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
            java_type(DecodedField::new(&six, 0).field_wire_kind()),
            "long"
        );
        assert_eq!(
            java_type(DecodedField::new(&four, 0).field_wire_kind()),
            "long"
        );
        // 01 02 83 04 05 06 AA BB: include neither sentinel, and widen
        // byte 61 before shifting by 32 and the high bit of byte 62 before shifting by 24.
        assert_eq!(
            decode_scalar_java(DecodedField::new(&six, 0).wire, pos(60)),
            concat!(
                "(((long) (buf[60] & 0xFF) << 40) | ((long) (buf[61] & 0xFF) << 32) | ",
                "((long) (buf[62] & 0xFF) << 24) | ((long) (buf[63] & 0xFF) << 16) | ",
                "((long) (buf[64] & 0xFF) << 8) | (long) (buf[65] & 0xFF))"
            )
        );
        // 80 00 00 01 must be 0x80000001L, not a negative int.
        assert_eq!(
            decode_scalar_java(DecodedField::new(&four, 0).wire, pos(71)),
            concat!(
                "(((long) (buf[71] & 0xFF) << 24) | ((long) (buf[72] & 0xFF) << 16) | ",
                "((long) (buf[73] & 0xFF) << 8) | (long) (buf[74] & 0xFF))"
            )
        );
    }

    #[test]
    fn emits_class_and_decoder() {
        let out = emit_page(&page(vec![
            field("cmis_revision", 1, FieldType::U8, Some(1)),
            field("temp_mon_value", 14, FieldType::I16Be, Some(2)),
            field("module_power_up_time", 144, FieldType::U32Be, Some(4)),
        ]));
        assert!(
            out.contains("public final class CmisLowerMemory {"),
            "{out}"
        );
        assert!(out.contains("public final int cmisRevision;"), "{out}");
        assert!(
            out.contains("public final long modulePowerUpTime;"),
            "{out}"
        );
        assert!(
            out.contains("public static CmisLowerMemory decode(byte[] buf)"),
            "{out}"
        );
        assert!(out.contains("(buf[1] & 0xFF)"), "{out}");
        assert!(out.contains("(int) (short)"), "i16be cast\n{out}");
    }

    #[test]
    fn two_byte_enum_ref_decodes_full_width() {
        // SFF-8636 v2.12 § 7 / SFF-8472 v12.5a § 13: "Format ID (Bytes
        // 128-129)", 16-bit big-endian value (CA1Bh / 100Bh). A one-byte read
        // truncates it.
        let f = field("format_id", 0, FieldType::EnumRef, Some(2));
        let out = emit_page(&page(vec![f]));
        assert!(
            out.contains("(((buf[0] & 0xFF) << 8) | (buf[1] & 0xFF))"),
            "2-byte enum must decode as big-endian u16\n---\n{out}"
        );
        assert!(
            !out.contains("this.formatId = (buf[0] & 0xFF);"),
            "2-byte enum must not truncate to the first byte\n---\n{out}"
        );
    }

    fn writable(name: &str, offset: u32, ty: FieldType) -> PageField {
        let mut f = field(name, offset, ty, Some(8));
        f.access = Some(crate::ir::pages::Access::Rw);
        f
    }

    #[test]
    fn u64_is_non_negative_big_integer_and_u32_stays_long() {
        let out = emit_page(&page(vec![
            writable("counter_le", 0, FieldType::U64Le),
            writable("counter_be", 8, FieldType::U64Be),
            field("module_power_up_time", 16, FieldType::U32Be, Some(4)),
        ]));
        assert!(
            out.contains("public final java.math.BigInteger counterLe;"),
            "{out}"
        );
        assert!(
            out.contains("public final java.math.BigInteger counterBe;"),
            "{out}"
        );
        assert!(
            out.contains("public final long modulePowerUpTime;"),
            "{out}"
        );
        assert!(
            out.contains(
                "new java.math.BigInteger(1, new byte[] { buf[7], buf[6], buf[5], buf[4], buf[3], buf[2], buf[1], buf[0] })"
            ),
            "u64le magnitude must be little-endian bytes reversed into big-endian order\n{out}"
        );
        assert!(
            out.contains(
                "new java.math.BigInteger(1, new byte[] { buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15] })"
            ),
            "u64be magnitude must be wire order\n{out}"
        );
        assert!(
            out.contains("void setCounterLe(byte[] buf, java.math.BigInteger value)"),
            "{out}"
        );
        assert!(
            out.contains("void setCounterBe(byte[] buf, java.math.BigInteger value)"),
            "{out}"
        );
        assert!(out.contains("value.bitLength() > 64"), "{out}");
        assert!(out.contains("IllegalArgumentException"), "{out}");
        assert!(out.contains("buf[0 + (7 - u64i)]"), "le writer\n{out}");
        assert!(out.contains("buf[8 + u64i]"), "be writer\n{out}");
        assert!(
            !out.contains("(long) (buf[0] & 0xFF)"),
            "u64 must not decode as a signed long\n{out}"
        );
    }
}
