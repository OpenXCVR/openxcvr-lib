use crate::ir::decoded_page::{
    DecodedField, DecodedPage, Endian, LoweredWireKind, Position, WireShape,
};
use crate::ir::naming::{NamingPolicy, TypeScriptNaming};
#[cfg(test)]
use crate::ir::pages::InstancesDesc;
use crate::ir::pages::{FieldType, PageSchema};

fn ts_type(kind: LoweredWireKind) -> &'static str {
    match kind {
        LoweredWireKind::Bool => "boolean",
        LoweredWireKind::Int { size: 8, .. } => "bigint",
        LoweredWireKind::BitmapBytes { size } if size >= 7 => "bigint",
        LoweredWireKind::BitSlice { .. }
        | LoweredWireKind::Int { .. }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { .. }
        | LoweredWireKind::BitmapBytes { .. } => "number",
        LoweredWireKind::Ascii { .. } => "string",
        LoweredWireKind::Bytes { .. } => "Uint8Array",
    }
}

/// Whether decoding/encoding this field needs the `DataView` (multi-byte primitive).
fn needs_view(kind: LoweredWireKind) -> bool {
    matches!(
        kind,
        LoweredWireKind::Int {
            size: 2 | 4 | 8,
            ..
        } | LoweredWireKind::Raw16Be { .. }
            | LoweredWireKind::EnumRef { size: 2 }
            | LoweredWireKind::BitmapBytes {
                size: 2 | 4 | 5 | 6 | 8
            }
    )
}

fn decode_scalar_ts(f: WireShape<'_>, pos: Position) -> String {
    let op = f.lower_op(pos);
    let o = op.byte;
    let bo = op.bit;

    match op.kind {
        LoweredWireKind::Bool => format!("((buf[{o}] >> {bo}) & 0x1) !== 0"),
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
        | LoweredWireKind::BitmapBytes { size: 1 } => format!("buf[{o}]"),
        LoweredWireKind::Int {
            size: 1,
            signed: true,
            ..
        } => format!("((buf[{o}] << 24) >> 24)"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { size: 2 }
        | LoweredWireKind::BitmapBytes { size: 2 } => format!("dv.getUint16({o}, false)"),
        LoweredWireKind::Int {
            size: 2,
            signed: true,
            endian: Endian::Big,
        } => format!("dv.getInt16({o}, false)"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Little,
        } => format!("dv.getUint16({o}, true)"),
        LoweredWireKind::Int {
            size: 4,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::BitmapBytes { size: 4 } => format!("dv.getUint32({o}, false)"),
        LoweredWireKind::Int {
            size: 4,
            signed: true,
            endian: Endian::Big,
        } => format!("dv.getInt32({o}, false)"),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Little,
        } => format!("dv.getBigUint64({o}, true)"),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::BitmapBytes { size: 8 } => format!("dv.getBigUint64({o}, false)"),
        // Number bitwise shifts wrap at 32 bits. These sums are
        // exact for every 40- or 48-bit unsigned value.
        LoweredWireKind::BitmapBytes { size: 6 } => format!(
            "buf[{o}] * 0x10000000000 + buf[{}] * 0x100000000 + dv.getUint32({}, false)",
            o + 1,
            o + 2
        ),
        LoweredWireKind::BitmapBytes { size: 5 } => {
            format!("buf[{o}] * 0x100000000 + dv.getUint32({}, false)", o + 1)
        }
        LoweredWireKind::BitmapBytes { size: 3 } => {
            format!(
                "((buf[{o}] << 16) | (buf[{}] << 8) | buf[{}]) >>> 0",
                o + 1,
                o + 2
            )
        }
        LoweredWireKind::BitmapBytes { size } => (0..size)
            .map(|i| {
                let byte = format!("BigInt(buf[{}])", o + i);
                let shift = (size - i - 1) * 8;
                if shift == 0 {
                    byte
                } else {
                    format!("({byte} << {shift}n)")
                }
            })
            .collect::<Vec<_>>()
            .join(" | "),
        LoweredWireKind::Ascii { size } => {
            let end = o + size;
            format!("trimTrailingSpaces(new TextDecoder().decode(buf.subarray({o}, {end})))")
        }
        LoweredWireKind::Bytes { size, .. } => {
            let end = o + size;
            format!("buf.slice({o}, {end})")
        }
        _ => unreachable!("unexpected lowered wire kind: {:?}", op.kind),
    }
}

struct FieldEmit {
    decl: String,
    init: String,
    needs_view: bool,
    needs_trim: bool,
}

fn emit_scalar_field(f: DecodedField<'_>) -> Option<FieldEmit> {
    let pos = f.scalar_read_position()?;
    let kind = f.field_wire_kind();
    let ts = ts_type(kind);
    let name = TypeScriptNaming.field_name(&f.source.name);
    Some(FieldEmit {
        decl: format!("  {name}: {ts};\n"),
        init: format!("    {name}: {},\n", decode_scalar_ts(f.wire, pos)),
        needs_view: needs_view(kind),
        needs_trim: matches!(f.wire.ty, FieldType::Ascii),
    })
}

fn emit_instanced_field(f: DecodedField<'_>) -> Option<FieldEmit> {
    let kind = f.field_wire_kind();
    let ts_elem = ts_type(kind);
    let positions = f.instance_read_positions()?;
    let elems: Vec<String> = positions
        .into_iter()
        .map(|pos| decode_scalar_ts(f.wire, pos))
        .collect();
    let name = TypeScriptNaming.field_name(&f.source.name);
    Some(FieldEmit {
        decl: format!("  {name}: {ts_elem}[];\n"),
        init: format!("    {name}: [{}],\n", elems.join(", ")),
        needs_view: needs_view(kind),
        needs_trim: matches!(f.wire.ty, FieldType::Ascii),
    })
}

/// Encode statement — inverse of `decode_scalar_ts`. Uses `dv` for multi-byte
/// primitives; sub-byte fields use read-modify-write.
fn encode_scalar_ts(f: WireShape<'_>, pos: Position) -> String {
    let op = f.lower_op(pos);
    let o = op.byte;
    let bo = op.bit;
    match op.kind {
        LoweredWireKind::Bool => {
            format!("buf[{o}] = (buf[{o}] & ~(1 << {bo})) | ((value ? 1 : 0) << {bo});")
        }
        LoweredWireKind::BitSlice { mask, .. } => format!(
            "buf[{o}] = (buf[{o}] & ~(0x{mask:X} << {bo})) | ((value & 0x{mask:X}) << {bo});"
        ),
        LoweredWireKind::Int { size: 1, .. }
        | LoweredWireKind::EnumRef { size: 1 }
        | LoweredWireKind::BitmapBytes { size: 1 } => format!("buf[{o}] = value & 0xFF;"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { size: 2 }
        | LoweredWireKind::BitmapBytes { size: 2 } => format!("dv.setUint16({o}, value, false);"),
        LoweredWireKind::Int {
            size: 2,
            signed: true,
            endian: Endian::Big,
        } => format!("dv.setInt16({o}, value, false);"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Little,
        } => format!("dv.setUint16({o}, value, true);"),
        LoweredWireKind::Int {
            size: 4,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::BitmapBytes { size: 4 } => format!("dv.setUint32({o}, value, false);"),
        LoweredWireKind::Int {
            size: 4,
            signed: true,
            endian: Endian::Big,
        } => format!("dv.setInt32({o}, value, false);"),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Little,
        } => format!("dv.setBigUint64({o}, value, true);"),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::BitmapBytes { size: 8 } => {
            format!("dv.setBigUint64({o}, value, false);")
        }
        LoweredWireKind::BitmapBytes { size: n @ (5 | 6) } => {
            let mut writes = (0..n - 4)
                .map(|i| {
                    let divisor = 1u64 << (8 * (n - 1 - i));
                    format!("buf[{}] = (value / 0x{divisor:X}) & 0xFF;", o + i)
                })
                .collect::<Vec<_>>();
            writes.push(format!("dv.setUint32({}, value, false);", o + (n - 4)));
            writes.join(" ")
        }
        LoweredWireKind::BitmapBytes { size: 3 } => format!(
            "for (let i = 0; i < 3; i++) buf[{o} + i] = (value >>> ((2 - i) * 8)) & 0xFF;"
        ),
        LoweredWireKind::BitmapBytes { size } => format!(
            "for (let i = 0; i < {size}; i++) buf[{o} + i] = Number((value >> BigInt(({size} - 1 - i) * 8)) & 0xFFn);"
        ),
        LoweredWireKind::Ascii { size } => format!(
            "for (let i = 0; i < {size}; i++) buf[{o} + i] = i < value.length ? value.charCodeAt(i) : 0x20;"
        ),
        LoweredWireKind::Bytes { size, .. } => format!("buf.set(value.subarray(0, {size}), {o});"),
        _ => unreachable!("unexpected lowered wire kind: {:?}", op.kind),
    }
}

/// Emit a page-prefixed `set<Type><Field>` for a writable field (barrel
/// re-exports flatten names, so the page prefix avoids collisions).
fn emit_setter_ts(f: DecodedField<'_>, type_name: &str) -> Option<String> {
    if !f.setter_eligible || !f.has_known_byte_extent() {
        return None;
    }
    let kind = f.field_wire_kind();
    let ts = ts_type(kind);
    let dv = if needs_view(kind) {
        "  const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);\n"
    } else {
        ""
    };

    if let Some(pos) = f.scalar_setter_position() {
        let suffix = TypeScriptNaming.enum_variant(&f.source.name);
        let body = encode_scalar_ts(f.wire, pos);
        return Some(format!(
            "\nexport function set{type_name}{suffix}(buf: Uint8Array, value: {ts}): void {{\n{dv}  {body}\n}}\n"
        ));
    }

    if let Some(positions) = f.instance_setter_positions() {
        let suffix = TypeScriptNaming.enum_variant(&f.source.name);
        let mut arms = String::new();
        for (n, pos) in positions.into_iter().enumerate() {
            arms.push_str(&format!(
                "    case {n}: {} break;\n",
                encode_scalar_ts(f.wire, pos)
            ));
        }
        return Some(format!(
            "\nexport function set{type_name}{suffix}(buf: Uint8Array, index: number, value: {ts}): void {{\n{dv}  switch (index) {{\n{arms}  }}\n}}\n"
        ));
    }
    None
}

pub fn emit_page(schema: &PageSchema) -> String {
    let page = DecodedPage::new(schema);
    let type_name = TypeScriptNaming.type_name(&schema.id);
    let min_size = page.min_size();

    let mut decls = String::new();
    let mut inits = String::new();
    let mut needs_view = false;
    let mut needs_trim = false;

    for f in page.value_fields() {
        let emit_opt = if f.instances.is_some() {
            emit_instanced_field(f)
        } else {
            emit_scalar_field(f)
        };
        match emit_opt {
            Some(emit) => {
                needs_view |= emit.needs_view;
                needs_trim |= emit.needs_trim;
                decls.push_str(&emit.decl);
                inits.push_str(&emit.init);
            }
            None => panic!("{}: cannot emit field {}", schema.id, f.source.name),
        }
    }

    let view_decl = if needs_view {
        "  const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);\n"
    } else {
        ""
    };

    let helper = if needs_trim {
        "function trimTrailingSpaces(s: string): string {\n  let end = s.length;\n  while (end > 0 && s.charCodeAt(end - 1) === 0x20) end--;\n  return s.slice(0, end);\n}\n\n"
    } else {
        ""
    };

    let mut out = format!(
        "// Generated by openxcvr-codegen. DO NOT EDIT.\n\n\
         {helper}\
         export interface {type_name} {{\n{decls}}}\n\n\
         export function decode{type_name}(buf: Uint8Array): {type_name} {{\n\
         \x20 if (buf.length < {min_size}) {{\n\
         \x20\x20\x20 throw new Error(`expected >={min_size} bytes, got ${{buf.length}}`);\n\
         \x20 }}\n{view_decl}  return {{\n{inits}  }};\n}}\n"
    );
    if let Some((family, domain)) = super::super::facade_revision_domain(schema) {
        let bytes = domain
            .iter()
            .map(|rev| format!("0x{:02X}", rev.family_rev_byte()))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "\nconst {family}RevisionBytes = new Set([{bytes}]);\n\n\
             /** Whether the schema models this wire revision. */\n\
             export function is{family}RevisionByteSupported(revision: number): boolean {{\n\
             \x20 return {family}RevisionBytes.has(revision);\n}}\n"
        ));
    }
    for f in page.value_fields() {
        if let Some(s) = emit_setter_ts(f, &type_name) {
            out.push_str(&s);
        }
    }

    // Emit recomputeChecksums if the schema has any sum8 checksum fields.
    let checksums = page.checksum_plan();
    if !checksums.is_empty() {
        out.push_str(&format!(
            "\nexport function recomputeChecksums{type_name}(buf: Uint8Array): void {{\n"
        ));
        for entry in &checksums.entries {
            let chk_idx = entry.target_idx;
            out.push_str(&format!(
                "  let sum{chk_idx} = 0;\n  for (let i = {}; i <= {}; i++) sum{chk_idx} = (sum{chk_idx} + buf[i]) & 0xFF;\n  buf[{chk_idx}] = sum{chk_idx};\n",
                entry.start_idx, entry.end_idx
            ));
        }
        out.push_str("}\n");
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::pages::{PageField, PageSchema};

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
    fn sff8472_bitmaps_use_exact_unsigned_number_reads_and_writes() {
        let six = field(
            "signal_integrity_control_advertisement",
            60,
            FieldType::Bitmap,
            Some(6),
        );
        let four = field("enhanced_control_registers", 71, FieldType::Bitmap, Some(4));
        fn df(f: &PageField) -> DecodedField<'_> {
            DecodedField::new(f, 0)
        }
        let pos = |byte: i64| Position {
            flat_byte: byte,
            byte,
            bit: None,
        };
        // 01 02 83 04 05 06 AA BB: use unsigned low 32 bits and exclude AA BB.
        assert_eq!(
            decode_scalar_ts(df(&six).wire, pos(60)),
            "buf[60] * 0x10000000000 + buf[61] * 0x100000000 + dv.getUint32(62, false)"
        );
        assert_eq!(encode_scalar_ts(df(&six).wire, pos(60)), "buf[60] = (value / 0x10000000000) & 0xFF; buf[61] = (value / 0x100000000) & 0xFF; dv.setUint32(62, value, false);");
        // 80 00 00 01 must be 0x80000001, not a signed 32-bit value.
        assert_eq!(
            decode_scalar_ts(df(&four).wire, pos(71)),
            "dv.getUint32(71, false)"
        );
        assert_eq!(
            encode_scalar_ts(df(&four).wire, pos(71)),
            "dv.setUint32(71, value, false);"
        );
        for f in [&four, &six] {
            let kind = df(f).field_wire_kind();
            assert_eq!(ts_type(kind), "number");
            assert!(needs_view(kind));
        }
    }

    #[test]
    fn bitmap_types_views_and_odd_width_writes_follow_byte_width() {
        fn df(f: &PageField) -> DecodedField<'_> {
            DecodedField::new(f, 0)
        }
        let pos0 = Position {
            flat_byte: 0,
            byte: 0,
            bit: None,
        };
        for size in 1..=8 {
            let f = field("test_bitmap", 0, FieldType::Bitmap, Some(size));
            let kind = df(&f).field_wire_kind();
            assert_eq!(needs_view(kind), matches!(size, 2 | 4 | 5 | 6 | 8));
            assert_eq!(ts_type(kind), if size >= 7 { "bigint" } else { "number" });
            assert_eq!(
                encode_scalar_ts(df(&f).wire, pos0).contains("setBigUint64"),
                size == 8
            );
        }
        let mut f = field("test_bitmap", 0, FieldType::Bitmap, Some(3));
        assert_eq!(
            decode_scalar_ts(df(&f).wire, pos0),
            "((buf[0] << 16) | (buf[1] << 8) | buf[2]) >>> 0"
        );
        assert!(encode_scalar_ts(df(&f).wire, pos0).contains("i < 3"));
        f.size_bytes = Some(5);
        assert_eq!(
            decode_scalar_ts(df(&f).wire, pos0),
            "buf[0] * 0x100000000 + dv.getUint32(1, false)"
        );
        assert!(encode_scalar_ts(df(&f).wire, pos0).ends_with("dv.setUint32(1, value, false);"));
        f.size_bytes = Some(7);
        assert!(decode_scalar_ts(df(&f).wire, pos0).starts_with("(BigInt(buf[0]) << 48n)"));
        assert!(decode_scalar_ts(df(&f).wire, pos0).ends_with("| BigInt(buf[6])"));
        assert!(encode_scalar_ts(df(&f).wire, pos0).contains("i < 7"));
        f.size_bytes = Some(8);
        assert_eq!(
            decode_scalar_ts(df(&f).wire, pos0),
            "dv.getBigUint64(0, false)"
        );
    }

    #[test]
    fn emits_interface_and_decoder() {
        let out = emit_page(&page(vec![
            field("cmis_revision", 1, FieldType::U8, Some(1)),
            field("temp_mon_value", 14, FieldType::I16Be, Some(2)),
            field("vendor_name", 129, FieldType::Ascii, Some(16)),
        ]));
        assert!(out.contains("export interface CmisLowerMemory {"), "{out}");
        assert!(out.contains("cmisRevision: number;"), "{out}");
        assert!(out.contains("tempMonValue: number;"), "{out}");
        assert!(
            out.contains("export function decodeCmisLowerMemory(buf: Uint8Array)"),
            "{out}"
        );
        assert!(out.contains("const dv = new DataView("), "{out}");
        assert!(out.contains("dv.getInt16(14, false)"), "{out}");
        assert!(out.contains("cmisRevision: buf[1],"), "{out}");
    }

    #[test]
    fn omits_dataview_when_only_byte_access() {
        let out = emit_page(&page(vec![field("a", 0, FieldType::U8, Some(1))]));
        assert!(
            !out.contains("new DataView("),
            "dv should be omitted\n{out}"
        );
    }

    #[test]
    fn test_ascii_trim_trailing_spaces() {
        let page_with_ascii = page(vec![
            field("field1", 0, FieldType::Ascii, Some(16)),
            field("field2", 16, FieldType::Ascii, Some(16)),
        ]);
        let page_no_ascii = page(vec![field("a", 0, FieldType::U8, Some(1))]);

        let out_ascii = emit_page(&page_with_ascii);
        assert!(
            !out_ascii.contains(".replace(/"),
            "should not emit .replace(/"
        );
        assert!(
            out_ascii.contains("function trimTrailingSpaces("),
            "should contain trimTrailingSpaces helper"
        );
        assert!(
            !out_ascii.contains("export function trimTrailingSpaces("),
            "trimTrailingSpaces helper must not be exported"
        );
        let helper_count = out_ascii.matches("function trimTrailingSpaces(").count();
        assert_eq!(helper_count, 1, "helper should be emitted exactly once");
        let call_count = out_ascii.matches("trimTrailingSpaces(").count();
        // 1 definition + 2 calls = 3 occurrences
        assert_eq!(
            call_count, 3,
            "helper should be defined once and called twice"
        );

        let out_no_ascii = emit_page(&page_no_ascii);
        assert!(
            !out_no_ascii.contains("trimTrailingSpaces"),
            "page without ascii should not contain trimTrailingSpaces"
        );
    }

    #[test]
    fn test_instanced_ascii_trim_helper() {
        let mut ascii_field = field("instanced_ascii", 0, FieldType::Ascii, Some(4));
        ascii_field.instances = Some(InstancesDesc {
            index: "lane".into(),
            start: 1,
            end: 3,
        });
        ascii_field.offset_expr = Some("0 + (lane - 1) * 4".into());

        let u8_field = field("status", 12, FieldType::U8, Some(1));
        let page_schema = page(vec![ascii_field, u8_field]);

        let output = emit_page(&page_schema);
        let trim_helper_def = "function trimTrailingSpaces(";
        assert_eq!(output.matches(trim_helper_def).count(), 1);
        assert!(!output.contains("export function trimTrailingSpaces("));

        let trim_helper_call = "trimTrailingSpaces(new TextDecoder()";
        assert_eq!(output.matches(trim_helper_call).count(), 3);
    }

    #[test]
    fn two_byte_enum_ref_decodes_full_width() {
        // SFF-8636 v2.12 § 7 / SFF-8472 v12.5a § 13: "Format ID (Bytes
        // 128-129)", 16-bit big-endian value (CA1Bh / 100Bh). A one-byte read
        // truncates it.
        let f = field("format_id", 0, FieldType::EnumRef, Some(2));
        let out = emit_page(&page(vec![f]));
        assert!(
            out.contains("formatId: dv.getUint16(0, false)"),
            "2-byte enum must decode as big-endian u16\n---\n{out}"
        );
        assert!(
            out.contains("const dv = new DataView("),
            "2-byte enum decode requires the DataView\n---\n{out}"
        );
    }
}
