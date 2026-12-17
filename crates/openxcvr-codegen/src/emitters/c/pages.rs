use crate::ir::decoded_page::{DecodedField, DecodedPage, InstanceLoop, Position, WireShape};
use crate::ir::naming::{CNaming, NamingPolicy};
use crate::ir::pages::{FieldType, PageSchema};

pub(super) fn c_type(f: WireShape<'_>) -> Option<&'static str> {
    match f.ty {
        FieldType::Bool => Some("bool"),
        FieldType::U2
        | FieldType::U3
        | FieldType::U4
        | FieldType::U5
        | FieldType::U6
        | FieldType::U7
        | FieldType::U8 => Some("uint8_t"),
        // Two-byte enum_ref fields (SFF-8636 v2.12 § 7 Table 7-1 / SFF-8472
        // v12.5a § 13 Table 13-1 "128-129 | 2 | Format ID | CA1Bh") carry a
        // 16-bit big-endian enum value; the member must hold the full width
        // (mirrors the Rust emitter's u16 enum backing).
        FieldType::EnumRef if f.size_bytes == Some(2) => Some("uint16_t"),
        FieldType::EnumRef => Some("uint8_t"),
        FieldType::I8 => Some("int8_t"),
        FieldType::U16Be | FieldType::U16Le | FieldType::F16Be | FieldType::X16Be => {
            Some("uint16_t")
        }
        FieldType::I16Be => Some("int16_t"),
        FieldType::U32Be => Some("uint32_t"),
        FieldType::I32Be => Some("int32_t"),
        FieldType::U64Le | FieldType::U64Be => Some("uint64_t"),
        FieldType::Bytes => Some("uint8_t"),
        FieldType::Ascii => Some("char"),
        _ => None,
    }
}

/// Eight wire bytes assembled into a `uint64_t`. Every byte is cast before
/// it is shifted, matching `extract_raw` in `bindings/c/src/observation.c`:
/// little-endian is `bytes[i] << (8 * i)`, big-endian is MSB at the lowest
/// address.
fn assemble_u64(file_offset: usize, little_endian: bool) -> String {
    let terms: Vec<String> = (0..8)
        .map(|i| {
            let shift = if little_endian { i * 8 } else { (7 - i) * 8 };
            format!("((uint64_t)buf[{}] << {shift})", file_offset + i)
        })
        .collect();
    format!("({})", terms.join(" | "))
}

fn decode_expr(f: WireShape<'_>, pos: Position) -> String {
    let o = pos.byte as usize;
    let bit_offset = pos.bit_offset();
    // Single width defaulting rule (shared with bit_coverage and the docs
    // emitter): recorded bit_width when present, else the wire-type implied
    // width. A byte-wide default leaked high bits for implicit-width U2..U7
    // fields such as CMIS Page 01h media_lane_count_app (raw 0xA5 -> 165).
    let bit_width = f.bit_width;
    match f.ty {
        FieldType::Bool => format!("(((buf[{o}] >> {bit_offset}) & 0x1u) != 0)"),
        FieldType::U2
        | FieldType::U3
        | FieldType::U4
        | FieldType::U5
        | FieldType::U6
        | FieldType::U7 => {
            let mask = (1u32 << bit_width) - 1;
            format!("(uint8_t)((buf[{o}] >> {bit_offset}) & 0x{mask:X}u)")
        }
        FieldType::U8 => format!("buf[{o}]"),
        // Two-byte enum_ref fields read the full 16-bit big-endian enum
        // value (SFF-8636 v2.12 § 7 / SFF-8472 v12.5a § 13 "128-129 | 2 |
        // Format ID | CA1Bh"); the struct member is uint16_t (see c_type).
        FieldType::EnumRef if f.size_bytes == Some(2) => {
            format!(
                "(uint16_t)(((uint16_t)buf[{o}] << 8) | (uint16_t)buf[{}])",
                o + 1
            )
        }
        FieldType::EnumRef => format!("buf[{o}]"),
        FieldType::I8 => format!("(int8_t)buf[{o}]"),
        FieldType::U16Be | FieldType::F16Be | FieldType::X16Be => {
            format!(
                "(uint16_t)(((uint16_t)buf[{o}] << 8) | (uint16_t)buf[{}])",
                o + 1
            )
        }
        FieldType::U16Le => {
            format!(
                "(uint16_t)((uint16_t)buf[{o}] | ((uint16_t)buf[{}] << 8))",
                o + 1
            )
        }
        FieldType::I16Be => {
            format!(
                "(int16_t)(((uint16_t)buf[{o}] << 8) | (uint16_t)buf[{}])",
                o + 1
            )
        }
        FieldType::U32Be => {
            format!(
                "(((uint32_t)buf[{o}] << 24) | ((uint32_t)buf[{}] << 16) | ((uint32_t)buf[{}] << 8) | (uint32_t)buf[{}])",
                o + 1,
                o + 2,
                o + 3
            )
        }
        FieldType::I32Be => {
            format!(
                "(int32_t)(((uint32_t)buf[{o}] << 24) | ((uint32_t)buf[{}] << 16) | ((uint32_t)buf[{}] << 8) | (uint32_t)buf[{}])",
                o + 1,
                o + 2,
                o + 3
            )
        }
        FieldType::U64Le => assemble_u64(o, true),
        FieldType::U64Be => assemble_u64(o, false),
        _ => "0".to_string(),
    }
}

pub(super) struct FieldEmit {
    pub decl: String,
    pub assign: String,
    pub needs_ascii_helper: bool,
}

fn wire_type_comment(ty: &FieldType) -> &'static str {
    match ty {
        FieldType::F16Be => {
            " /* CMIS F16 raw bits (5-bit exp, 11-bit mantissa); decode with openxcvr_cmis_f16_to_double */"
        }
        FieldType::X16Be => " /* Q8.8 fixed-point raw bits */",
        _ => "",
    }
}

fn emit_scalar_field(
    f: DecodedField<'_>,
    name: &str,
    page_size: i64,
    destination: &str,
) -> Option<FieldEmit> {
    let pos = f.scalar_position()?;
    if f.source.variants.is_some() {
        return None;
    }
    if matches!(f.wire.ty, FieldType::Bitmap | FieldType::Composite) {
        return None;
    }
    if matches!(f.wire.ty, FieldType::Ascii | FieldType::Bytes)
        && f.wire.size_bytes.is_none_or(|size| size == 0)
    {
        return None;
    }
    if matches!(f.wire.ty, FieldType::Bytes)
        && (f.source.bit_offset.is_some()
            || f.source.bit_offset_expr.is_some()
            || f.source.bit_width.is_some())
    {
        return None;
    }
    let ty = c_type(f.wire)?;
    let file_off = pos.byte;
    if file_off < 0 || page_size < 0 {
        return None;
    }

    if matches!(f.wire.ty, FieldType::Ascii) {
        let size = f.wire.size_bytes.unwrap() as usize;
        let end = (file_off as usize).checked_add(size)?;
        if end > page_size as usize {
            return None;
        }
        return Some(FieldEmit {
            decl: format!("    {ty} {name}[{}];\n", size + 1),
            assign: format!(
                "    openxcvr_copy_ascii({destination}{name}, sizeof({destination}{name}), &buf[{file_off}], {size});\n"
            ),
            needs_ascii_helper: true,
        });
    }
    if matches!(f.wire.ty, FieldType::Bytes) {
        let size = f.wire.size_bytes.unwrap() as usize;
        let end = (file_off as usize).checked_add(size)?;
        if end > page_size as usize {
            return None;
        }
        return Some(FieldEmit {
            decl: format!("    {ty} {name}[{size}];\n"),
            assign: format!(
                "    {{ size_t i; for (i = 0; i < {size}; ++i) {{ {destination}{name}[i] = buf[{file_off} + i]; }} }}\n"
            ),
            needs_ascii_helper: false,
        });
    }

    let comment = wire_type_comment(f.wire.ty);
    Some(FieldEmit {
        decl: format!("    {ty} {name};{comment}\n"),
        assign: format!("    {destination}{name} = {};\n", decode_expr(f.wire, pos)),
        needs_ascii_helper: false,
    })
}

fn emit_instanced_field(
    f: DecodedField<'_>,
    inst: InstanceLoop<'_>,
    name: &str,
    page_size: i64,
    destination: &str,
) -> Option<FieldEmit> {
    if f.source.variants.is_some()
        || matches!(
            f.wire.ty,
            FieldType::Ascii | FieldType::Bitmap | FieldType::Composite
        )
    {
        return None;
    }
    if matches!(f.wire.ty, FieldType::Bytes)
        && (f.wire.size_bytes.is_none_or(|size| size == 0)
            || f.source.bit_offset.is_some()
            || f.source.bit_offset_expr.is_some()
            || f.source.bit_width.is_some())
    {
        return None;
    }
    if page_size < 0 {
        return None;
    }
    let ty = c_type(f.wire)?;
    let count = inst.count() as usize;
    let mut assign = String::new();
    for (slot, idx) in inst.indices().enumerate() {
        let pos = f.instance_position(idx).ok()?;
        let file_off = pos.byte;
        if file_off < 0 {
            return None;
        }
        if matches!(f.wire.ty, FieldType::Bytes) {
            let size = f.wire.size_bytes.unwrap() as usize;
            let end = (file_off as usize).checked_add(size)?;
            if end > page_size as usize {
                return None;
            }
            assign.push_str(&format!(
                "    {{ size_t i; for (i = 0; i < {size}; ++i) {{ {destination}{name}[{slot}][i] = buf[{file_off} + i]; }} }}\n"
            ));
            continue;
        }
        if pos.bit_offset() < 0 {
            return None;
        }
        assign.push_str(&format!(
            "    {destination}{name}[{slot}] = {};\n",
            decode_expr(f.wire, pos)
        ));
    }
    let comment = wire_type_comment(f.wire.ty);
    let decl = if matches!(f.wire.ty, FieldType::Bytes) {
        let size = f.wire.size_bytes.unwrap() as usize;
        format!("    {ty} {name}[{count}][{size}];\n")
    } else {
        format!("    {ty} {name}[{count}];{comment}\n")
    };
    Some(FieldEmit {
        decl,
        assign,
        needs_ascii_helper: false,
    })
}

/// Shared raw/checked extraction; the field name is the stable public member
/// identity, while all other metadata may be revision-resolved.
pub(super) fn emit_field_to(
    f: DecodedField<'_>,
    name: &str,
    page_size: i64,
    destination: &str,
) -> Option<FieldEmit> {
    if let Some(inst) = f.instances {
        emit_instanced_field(f, inst, name, page_size, destination)
    } else {
        emit_scalar_field(f, name, page_size, destination)
    }
}

const SUPPLIED_WIRE_READER_COMMENT: &str =
    "/* wire-value reader: no variant interpretation, no calibration */";

fn supplied_fields(schema: &PageSchema, header: bool) -> String {
    if !matches!(
        schema.id.as_str(),
        "CmisPage00hAdministrative"
            | "Sff8636Page00hUpperAdministrative"
            | "Sff8636LowerMemory"
            | "page_a0h_base_memory"
            | "page_a2h_diagnostics_base"
    ) {
        return String::new();
    }
    let suffix = CNaming.type_name(&schema.id);
    let mut out = String::new();
    for f in DecodedPage::new(schema).value_fields() {
        if let Some(inst) = f.instances {
            out.push_str(&supplied_instanced_reader(f, inst, &suffix, header));
            continue;
        }
        out.push_str(&supplied_fixed_reader(f, &suffix, header));
    }
    out
}

/// Fixed-offset supplied readers. Ascii/Bytes keep the identity-API shape
/// byte-identical. Scalars and bitmaps expose wire values without changing
/// the page structs or interpreting variants.
fn supplied_fixed_reader(f: DecodedField<'_>, suffix: &str, header: bool) -> String {
    let Some(pos) = f.scalar_position() else {
        return String::new();
    };
    let offset = pos.flat_byte;
    let name = &f.source.name;

    enum Out {
        Ascii(usize),
        Bytes(usize),
        U16,
        I16,
        U16Le,
        BigEndian { size: usize, signed: bool },
        Bitmap1,
        BitmapBits { shift: u32, width: u32 },
    }
    let kind = match &f.wire.ty {
        FieldType::Ascii if f.source.variants.is_none() => match f.wire.size_bytes {
            Some(size) => Out::Ascii(size as usize),
            None => return String::new(),
        },
        FieldType::Bytes if f.source.variants.is_none() => match f.wire.size_bytes {
            Some(size) => Out::Bytes(size as usize),
            None => return String::new(),
        },
        FieldType::U16Be if f.wire.size_bytes == Some(2) && pos.bit.is_none() => Out::U16,
        FieldType::I16Be if f.wire.size_bytes == Some(2) && pos.bit.is_none() => Out::I16,
        FieldType::U16Le if f.wire.size_bytes == Some(2) && pos.bit.is_none() => Out::U16Le,
        FieldType::U32Be | FieldType::I32Be
            if f.wire.size_bytes == Some(4) && pos.bit.is_none() =>
        {
            Out::BigEndian {
                size: 4,
                signed: *f.wire.ty == FieldType::I32Be,
            }
        }
        FieldType::Bitmap => match (
            f.wire.size_bytes,
            pos.bit.and_then(|b| u32::try_from(b).ok()),
            f.wire.declared_bit_width,
        ) {
            (Some(1), None, _) => Out::Bitmap1,
            (Some(size @ 2..=8), None, _) => Out::BigEndian {
                size: size as usize,
                signed: false,
            },
            (None | Some(1), Some(shift), Some(width @ 1..=7)) if shift <= 8 - width => {
                Out::BitmapBits { shift, width }
            }
            _ => return String::new(),
        },
        _ => return String::new(),
    };

    let (ty, size, decode) = match kind {
        Out::Ascii(size) => (
            "char",
            size,
            format!(
                "openxcvr_copy_ascii(out, {}, buf + start, {size});",
                size + 1
            ),
        ),
        Out::Bytes(size) => (
            "uint8_t",
            size,
            format!("for (size_t i = 0; i < {size}; ++i) out[i] = buf[start + i];"),
        ),
        Out::U16 => (
            "uint16_t",
            2,
            "*out = (uint16_t)(((uint16_t)buf[start] << 8) | (uint16_t)buf[start + 1]);"
                .to_string(),
        ),
        Out::I16 => (
            "int16_t",
            2,
            "*out = (int16_t)(((uint16_t)buf[start] << 8) | (uint16_t)buf[start + 1]);".to_string(),
        ),
        Out::U16Le => (
            "uint16_t",
            2,
            "*out = (uint16_t)((uint16_t)buf[start] | ((uint16_t)buf[start + 1] << 8));"
                .to_string(),
        ),
        Out::BigEndian { size, signed } => {
            let wire_ty = match size {
                2 => "uint16_t",
                3 | 4 => "uint32_t",
                _ => "uint64_t",
            };
            let terms: Vec<_> = (0..size)
                .map(|i| {
                    let index = if i == 0 {
                        "start".to_string()
                    } else {
                        format!("start + {i}")
                    };
                    let shift = 8 * (size - 1 - i);
                    format!("(({wire_ty})buf[{index}] << {shift})")
                })
                .collect();
            let expression = terms.join(" | ");
            if signed {
                ("int32_t", size, format!("*out = (int32_t)({expression});"))
            } else {
                (wire_ty, size, format!("*out = {expression};"))
            }
        }
        Out::Bitmap1 => ("uint8_t", 1, "*out = buf[start];".to_string()),
        Out::BitmapBits { shift, width } => {
            let mask = (1u32 << width) - 1;
            (
                "uint8_t",
                1,
                format!("*out = (uint8_t)((buf[start] >> {shift}) & 0x{mask:X}u);"),
            )
        }
    };

    let function = format!("openxcvr_decode_{suffix}_{name}_supplied");
    let signature = format!(
        "openxcvr_status {function}(const uint8_t *buf, size_t offset, size_t len, {ty} *out)"
    );
    let wire_comment = if matches!(kind, Out::Ascii(_) | Out::Bytes(_)) {
        String::new()
    } else {
        format!("{SUPPLIED_WIRE_READER_COMMENT}\n")
    };
    if header {
        let macro_name = format!("OPENXCVR_{suffix}_{name}").to_uppercase();
        format!(
            "#define {macro_name}_OFFSET {offset}\n#define {macro_name}_LEN {size}\n{wire_comment}{signature};\n"
        )
    } else {
        format!(
            "\n{wire_comment}{signature} {{\n    if (buf == NULL || out == NULL || offset > 256 || len > 256 - offset) return OPENXCVR_ERR_INVALID_ARGUMENT;\n    if (offset > {offset}) return OPENXCVR_ERR_INSUFFICIENT_INPUT;\n    size_t start = {offset} - offset;\n    if (start > len || {size} > len - start) return OPENXCVR_ERR_INSUFFICIENT_INPUT;\n    {decode}\n    return OPENXCVR_OK;\n}}\n"
        )
    }
}

/// Instanced sub-byte Bitmap supplied reader (SFF-8636 lower-memory lane
/// alarm/warning nibbles): one function writing all N instance wire values,
/// in instance order, into out[0..N). `_OFFSET` is the lowest byte of the
/// field's footprint, `_LEN` its byte span, `_COUNT` the instance count.
fn supplied_instanced_reader(
    f: DecodedField<'_>,
    inst: InstanceLoop<'_>,
    suffix: &str,
    header: bool,
) -> String {
    if !matches!(&f.wire.ty, FieldType::Bitmap)
        || f.wire.declared_bit_width.is_none()
        || f.wire.declared_bit_width.unwrap() >= 8
        || f.wire.declared_bit_width.unwrap() == 0
        || f.source.variants.is_some()
    {
        return String::new();
    }
    let width = f.wire.declared_bit_width.unwrap();
    let mask = (1u32 << width) - 1;

    let mut flats = Vec::new();
    let mut shifts = Vec::new();
    for idx in inst.indices() {
        if f.byte.expression.is_none() {
            return String::new();
        }
        let Ok(pos) = f.instance_position(idx) else {
            return String::new();
        };
        let flat = pos.flat_byte;
        let bit = pos.bit_offset();
        if flat < 0 || bit < 0 {
            return String::new();
        }
        flats.push(flat as u32);
        shifts.push(bit as u32);
    }
    let lowest = *flats.iter().min().unwrap();
    let highest = *flats.iter().max().unwrap();
    let span = highest - lowest + 1;
    let count = flats.len();

    let name = &f.source.name;
    let function = format!("openxcvr_decode_{suffix}_{name}_supplied");
    let signature = format!(
        "openxcvr_status {function}(const uint8_t *buf, size_t offset, size_t len, uint8_t *out)"
    );
    if header {
        let macro_name = format!("OPENXCVR_{suffix}_{name}").to_uppercase();
        return format!(
            "#define {macro_name}_OFFSET {lowest}\n#define {macro_name}_LEN {span}\n#define {macro_name}_COUNT {count}\n{SUPPLIED_WIRE_READER_COMMENT}\n{signature};\n"
        );
    }

    let mut decode = String::new();
    for (slot, (flat, shift)) in flats.iter().zip(&shifts).enumerate() {
        let byte = if *flat == lowest {
            "start".to_string()
        } else {
            format!("start + {}", flat - lowest)
        };
        decode.push_str(&format!(
            "    out[{slot}] = (uint8_t)((buf[{byte}] >> {shift}) & 0x{mask:X}u);\n"
        ));
    }
    format!(
        "\n{SUPPLIED_WIRE_READER_COMMENT}\n{signature} {{\n    if (buf == NULL || out == NULL || offset > 256 || len > 256 - offset) return OPENXCVR_ERR_INVALID_ARGUMENT;\n    if (offset > {lowest}) return OPENXCVR_ERR_INSUFFICIENT_INPUT;\n    size_t start = {lowest} - offset;\n    if (start > len || {span} > len - start) return OPENXCVR_ERR_INSUFFICIENT_INPUT;\n{decode}    return OPENXCVR_OK;\n}}\n"
    )
}

pub(super) const ASCII_HELPER: &str = concat!(
    "static void openxcvr_copy_ascii(char *dst, size_t dst_len, const uint8_t *src, size_t src_len) {\n",
    "    size_t n = src_len;\n",
    "    while (n > 0 && src[n - 1] == ' ') {\n",
    "        n--;\n",
    "    }\n",
    "    if (n >= dst_len) {\n",
    "        n = dst_len - 1;\n",
    "    }\n",
    "    for (size_t i = 0; i < n; i++) {\n",
    "        dst[i] = (char)src[i];\n",
    "    }\n",
    "    dst[n] = '\\0';\n",
    "}\n\n",
);

fn max_checksum_page_size(schema: &PageSchema, recompute_base: i64) -> i64 {
    if let Some(declared_size) = schema.size_bytes {
        declared_size as i64
    } else {
        // Transceiver EEPROM pages are at most 256 bytes (flat 0..256);
        // upper-only pages (recompute_base == 128) span at most 128 bytes.
        (256 - recompute_base).max(0)
    }
}

fn checksum_required_len(
    schema: &PageSchema,
    recompute_base: i64,
    chksum_fields: &[(u32, u32, u32)],
) -> i64 {
    let mut req = schema.size_bytes.unwrap_or(128) as i64;
    let max_size = max_checksum_page_size(schema, recompute_base);
    for &(flat_offset, flat_start, flat_end) in chksum_fields {
        let chk_idx = flat_offset as i64 - recompute_base;
        let cov_start = flat_start as i64 - recompute_base;
        let cov_end = flat_end as i64 - recompute_base;
        assert!(
            chk_idx >= 0
                && chk_idx < max_size
                && cov_start >= 0
                && cov_start <= cov_end
                && cov_end < max_size,
            "{}: checksum at flat {} covering flat [{},{}] \
             out of bounds for recompute_base {recompute_base}, max_size {max_size}",
            schema.id,
            flat_offset,
            flat_start,
            flat_end,
        );
        req = req.max(chk_idx + 1).max(cov_end + 1);
    }
    req
}

fn validate_checksum_bounds(
    schema: &PageSchema,
    recompute_base: i64,
    chksum_fields: &[(u32, u32, u32)],
) {
    let _ = checksum_required_len(schema, recompute_base, chksum_fields);
}

pub fn emit_page_header(schema: &PageSchema) -> String {
    let type_suffix = CNaming.type_name(&schema.id);
    let type_name = format!("openxcvr_{type_suffix}");
    let func_name = format!("openxcvr_decode_{type_suffix}");
    let page = DecodedPage::new(schema);
    let page_size = schema.size_bytes.unwrap_or(128) as i64;

    let mut decls = String::new();
    for f in page.value_fields() {
        let emit = emit_field_to(f, &f.source.name, page_size, "out->");
        if let Some(field) = emit {
            decls.push_str(&field.decl);
        }
    }
    if decls.is_empty() {
        decls.push_str("    uint8_t _unused;\n");
    }

    // checksum recompute declaration: emit for pages with ≥1 sum8 field.
    let recompute_base = page.base;
    let chksum_fields: Vec<_> = schema
        .value_fields()
        .filter_map(|f| {
            let offset = f.offset?;
            let (flat_start, flat_end) = f.checksum_region()?;
            Some((offset, flat_start, flat_end))
        })
        .collect();
    let recompute_decl = if chksum_fields.is_empty() {
        String::new()
    } else {
        validate_checksum_bounds(schema, recompute_base, &chksum_fields);
        format!(
            "openxcvr_status openxcvr_{type_suffix}_recompute_checksums(uint8_t *buf, size_t len);\n"
        )
    };

    format!(
        concat!(
            "/* Generated by openxcvr-codegen. DO NOT EDIT. */\n",
            "#pragma once\n\n",
            "#ifndef __KERNEL__\n",
            "#include <stdbool.h>\n",
            "#include <stddef.h>\n",
            "#include <stdint.h>\n",
            "#else\n",
            "#include <linux/stddef.h>\n",
            "#include <linux/types.h>\n",
            "#endif\n\n",
            "#include \"openxcvr/status.h\"\n\n",
            "#ifdef __cplusplus\n",
            "extern \"C\" {{\n",
            "#endif\n\n",
            "typedef struct {type_name} {{\n",
            "{decls}",
            "}} {type_name};\n\n",
            "openxcvr_status {func_name}(const uint8_t *buf, size_t len, {type_name} *out);\n",
            "{recompute_decl}",
            "{supplied_decl}",
            "\n#ifdef __cplusplus\n",
            "}}\n",
            "#endif\n",
        ),
        type_name = type_name,
        func_name = func_name,
        decls = decls,
        recompute_decl = recompute_decl,
        supplied_decl = supplied_fields(schema, true),
    )
}

pub fn emit_page_source(schema: &PageSchema, header_path: &str) -> String {
    let type_suffix = CNaming.type_name(&schema.id);
    let type_name = format!("openxcvr_{type_suffix}");
    let func_name = format!("openxcvr_decode_{type_suffix}");
    let min_size = schema.size_bytes.unwrap_or(128);
    let page = DecodedPage::new(schema);
    let page_size = min_size as i64;

    let mut assigns = String::new();
    let mut needs_ascii_helper = false;
    for f in page.value_fields() {
        let emit = emit_field_to(f, &f.source.name, page_size, "out->");
        if let Some(field) = emit {
            needs_ascii_helper |= field.needs_ascii_helper;
            assigns.push_str(&field.assign);
        }
    }

    let ascii_helper = if needs_ascii_helper { ASCII_HELPER } else { "" };

    // checksum recompute definition: emit for pages with ≥1 sum8 field.
    let recompute_base = page.base;
    let chksum_fields: Vec<_> = schema
        .value_fields()
        .filter_map(|f| {
            let offset = f.offset?;
            let (flat_start, flat_end) = f.checksum_region()?;
            Some((offset, flat_start, flat_end))
        })
        .collect();
    let recompute_def = if chksum_fields.is_empty() {
        String::new()
    } else {
        let mut body = String::new();
        let req_len = checksum_required_len(schema, recompute_base, &chksum_fields);
        for (flat_offset, flat_start, flat_end) in &chksum_fields {
            let chk_idx = *flat_offset as i64 - recompute_base;
            let cov_start = *flat_start as i64 - recompute_base;
            let cov_end = *flat_end as i64 - recompute_base;
            let cov_end_excl = cov_end + 1;
            body.push_str(&format!(
                "    {{ uint8_t c = 0; for (size_t i = {cov_start}; i < {cov_end_excl}; i++) c += buf[i]; buf[{chk_idx}] = c; }}\n"
            ));
        }
        format!(
            "\nopenxcvr_status openxcvr_{type_suffix}_recompute_checksums(uint8_t *buf, size_t len) {{\n\
             \x20   if (buf == NULL) {{\n\
             \x20       return OPENXCVR_ERR_INVALID_ARGUMENT;\n\
             \x20   }}\n\
             \x20   if (len < {req_len}) {{\n\
             \x20       return OPENXCVR_ERR_SHORT_BUFFER;\n\
             \x20   }}\n\
             {body}\
             \x20   return OPENXCVR_OK;\n\
             }}\n"
        )
    };

    format!(
        concat!(
            "/* Generated by openxcvr-codegen. DO NOT EDIT. */\n",
            "#include \"{header_path}\"\n\n",
            "{ascii_helper}",
            "openxcvr_status {func_name}(const uint8_t *buf, size_t len, {type_name} *out) {{\n",
            "    if (buf == NULL || out == NULL) {{\n",
            "        return OPENXCVR_ERR_INVALID_ARGUMENT;\n",
            "    }}\n",
            "    if (len < {min_size}) {{\n",
            "        return OPENXCVR_ERR_SHORT_BUFFER;\n",
            "    }}\n",
            "{assigns}",
            "    return OPENXCVR_OK;\n",
            "}}\n",
            "{recompute_def}",
            "{supplied_def}",
        ),
        header_path = header_path,
        ascii_helper = ascii_helper,
        func_name = func_name,
        type_name = type_name,
        min_size = min_size,
        assigns = assigns,
        recompute_def = recompute_def,
        supplied_def = supplied_fields(schema, false),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::pages::{FieldType, InstancesDesc, PageField, PageSchema};

    fn field(name: &str, offset: u32, ty: FieldType) -> PageField {
        PageField {
            name: name.to_string(),
            display_name: None,
            offset: Some(offset),
            offset_expr: None,
            bit_offset: None,
            bit_offset_expr: None,
            bit_width: None,
            size_bytes: Some(1),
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

    #[test]
    fn emits_page_header_and_source() {
        let mut ascii = field("vendor_name", 96, FieldType::Ascii);
        ascii.size_bytes = Some(16);
        let mut temp = field("temperature_raw", 14, FieldType::I16Be);
        temp.size_bytes = Some(2);
        let mut flag = field("memory_model_paged", 2, FieldType::Bool);
        flag.bit_offset = Some(7);
        flag.bit_width = Some(1);

        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "CmisLowerMemory".to_string(),
            title: "Lower".to_string(),
            page_address: "lower".to_string(),
            checked_c: false,
            size_bytes: Some(128),
            field_includes: vec![],
            fields: vec![field("identifier", 0, FieldType::U8), flag, temp, ascii],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };

        let h = emit_page_header(&schema);
        assert!(
            h.contains("typedef struct openxcvr_cmis_lower_memory"),
            "{h}"
        );
        assert!(h.contains("uint8_t identifier;"), "{h}");
        assert!(h.contains("bool memory_model_paged;"), "{h}");
        assert!(h.contains("int16_t temperature_raw;"), "{h}");
        assert!(h.contains("char vendor_name[17];"), "{h}");

        let c = emit_page_source(&schema, "pages/cmis_lower_memory.h");
        assert!(c.contains("len < 128"), "{c}");
        assert!(c.contains("out->identifier = buf[0];"), "{c}");
        assert!(c.contains("buf[2] >> 7"), "{c}");
        assert!(c.contains("openxcvr_copy_ascii"), "{c}");
        assert!(c.contains("(int16_t)(((uint16_t)buf[14] << 8)"), "{c}");
    }

    #[test]
    fn emits_both_halves_of_256_byte_page_at_page_relative_offsets() {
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
            fields: vec![
                field("lower_half", 0, FieldType::U8),
                field("upper_half", 200, FieldType::U8),
            ],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };

        let h = emit_page_header(&schema);
        assert!(h.contains("uint8_t lower_half;"), "{h}");
        assert!(h.contains("uint8_t upper_half;"), "{h}");

        let c = emit_page_source(&schema, "pages/sff8472_a0h_memory.h");
        assert!(c.contains("len < 256"), "{c}");
        assert!(c.contains("out->lower_half = buf[0];"), "{c}");
        assert!(c.contains("out->upper_half = buf[200];"), "{c}");
    }

    #[test]
    fn emits_instanced_array() {
        let mut lane = field("lane_status", 128, FieldType::U8);
        lane.offset = None;
        lane.offset_expr = Some("128 + lane".to_string());
        lane.instances = Some(InstancesDesc {
            index: "lane".to_string(),
            start: 0,
            end: 3,
        });
        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "CmisPage11hLaneStatus".to_string(),
            title: "Lane Status".to_string(),
            page_address: "0x11".to_string(),
            checked_c: false,
            size_bytes: Some(128),
            field_includes: vec![],
            fields: vec![lane],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };
        let h = emit_page_header(&schema);
        let c = emit_page_source(&schema, "pages/cmis_page11h_lane_status.h");
        assert!(h.contains("uint8_t lane_status[4];"), "{h}");
        assert!(c.contains("out->lane_status[0] = buf[0];"), "{c}");
        assert!(c.contains("out->lane_status[3] = buf[3];"), "{c}");
    }

    /// Regression for issue #195: instanced fields with a per-instance
    /// `bit_offset_expr` must thread the resolved bit offset into each element,
    /// not collapse every lane to the same static shift. Models the real CMIS
    /// Page 11h indexing: `instances {index: lane, start: 1, end: 8}`.
    #[test]
    fn emits_instanced_array_with_bit_offset() {
        // Nibble field: even lanes -> low nibble (>>0), odd lanes -> high nibble
        // (>>4); two lanes per byte. offset_expr "128 + (lane - 1) / 2",
        // bit_offset_expr "((lane - 1) % 2) * 4", base 128.
        let mut nibble = field("dp_state_host_lane", 0, FieldType::U4);
        nibble.offset = None;
        nibble.offset_expr = Some("128 + (lane - 1) / 2".to_string());
        nibble.bit_offset_expr = Some("((lane - 1) % 2) * 4".to_string());
        nibble.bit_width = Some(4);
        nibble.instances = Some(InstancesDesc {
            index: "lane".to_string(),
            start: 1,
            end: 8,
        });

        // Bool flag: all 8 lanes in one byte, bit = lane - 1.
        let mut flag = field("dp_state_changed_flag", 0, FieldType::Bool);
        flag.offset = None;
        flag.offset_expr = Some("135".to_string());
        flag.bit_offset_expr = Some("lane - 1".to_string());
        flag.bit_width = Some(1);
        flag.instances = Some(InstancesDesc {
            index: "lane".to_string(),
            start: 1,
            end: 8,
        });

        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "CmisPage11hLaneStatus".to_string(),
            title: "Lane Status".to_string(),
            page_address: "0x11".to_string(),
            checked_c: false,
            size_bytes: Some(128),
            field_includes: vec![],
            fields: vec![nibble, flag],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };

        let h = emit_page_header(&schema);
        let c = emit_page_source(&schema, "pages/cmis_page11h_lane_status.h");

        assert!(h.contains("uint8_t dp_state_host_lane[8];"), "{h}");
        assert!(h.contains("bool dp_state_changed_flag[8];"), "{h}");

        // Exact alternating nibble shifts across the 8 lanes (the #195 bug
        // produced "buf[0] >> 0" for both lane[0] and lane[1]).
        let nibble_expected = [
            ("dp_state_host_lane[0]", 0, 0),
            ("dp_state_host_lane[1]", 0, 4),
            ("dp_state_host_lane[2]", 1, 0),
            ("dp_state_host_lane[3]", 1, 4),
            ("dp_state_host_lane[4]", 2, 0),
            ("dp_state_host_lane[5]", 2, 4),
            ("dp_state_host_lane[6]", 3, 0),
            ("dp_state_host_lane[7]", 3, 4),
        ];
        for (slot, byte, shift) in nibble_expected {
            let line = format!("out->{slot} = (uint8_t)((buf[{byte}] >> {shift}) & 0xFu);");
            assert!(c.contains(&line), "missing `{line}` in:\n{c}");
        }

        // Bool flag bit spread 0..7 within the same byte (file offset 7).
        for (slot, shift) in (0..8).map(|i| (i, i)) {
            let line = format!(
                "out->dp_state_changed_flag[{slot}] = (((buf[7] >> {shift}) & 0x1u) != 0);"
            );
            assert!(c.contains(&line), "missing `{line}` in:\n{c}");
        }
    }

    /// Implicit sub-byte widths: U2..U7 fields without a recorded `bit_width`
    /// must mask to their wire-type width (the `effective_bit_width()` rule),
    /// not the legacy byte-wide `unwrap_or(8)` default. Models the real CMIS
    /// Page 01h `media_lane_count_app` (u4, implicit width, 7 app slots) whose
    /// decode previously emitted `& 0xFFu`, so a raw 0xA5 decoded as 165.
    #[test]
    fn emits_implicit_subbyte_width_masks_from_wire_type() {
        let mut u2 = field("implicit_u2", 128, FieldType::U2);
        u2.bit_width = None;
        let mut u3 = field("implicit_u3", 129, FieldType::U3);
        u3.bit_width = None;
        let mut u4 = field("implicit_u4", 130, FieldType::U4);
        u4.bit_width = None;
        let mut u5 = field("implicit_u5", 131, FieldType::U5);
        u5.bit_width = None;
        let mut u6 = field("implicit_u6", 132, FieldType::U6);
        u6.bit_width = None;
        let mut u7 = field("implicit_u7", 133, FieldType::U7);
        u7.bit_width = None;

        // Explicit width still overrides the wire-type implied width.
        let mut explicit = field("explicit_u4_width2", 134, FieldType::U4);
        explicit.bit_width = Some(2);

        // Real defect shape: implicit-width instanced u4 (CMIS Page 01h
        // media_lane_count_app, 7 application slots, flat 225 + 4*(app-1)).
        let mut instanced = field("media_lane_count_app", 0, FieldType::U4);
        instanced.offset = None;
        instanced.offset_expr = Some("225 + 4 * (app - 1)".to_string());
        instanced.bit_width = None;
        instanced.instances = Some(InstancesDesc {
            index: "app".to_string(),
            start: 1,
            end: 7,
        });

        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "CmisPage01hAdvertising".to_string(),
            title: "Page 01h Advertising".to_string(),
            page_address: "0x01".to_string(),
            checked_c: false,
            size_bytes: Some(128),
            field_includes: vec![],
            fields: vec![u2, u3, u4, u5, u6, u7, explicit, instanced],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };

        let c = emit_page_source(&schema, "pages/cmis_page01h_advertising.h");

        assert!(
            c.contains("out->implicit_u2 = (uint8_t)((buf[0] >> 0) & 0x3u);"),
            "{c}"
        );
        assert!(
            c.contains("out->implicit_u3 = (uint8_t)((buf[1] >> 0) & 0x7u);"),
            "{c}"
        );
        assert!(
            c.contains("out->implicit_u4 = (uint8_t)((buf[2] >> 0) & 0xFu);"),
            "{c}"
        );
        assert!(
            c.contains("out->implicit_u5 = (uint8_t)((buf[3] >> 0) & 0x1Fu);"),
            "{c}"
        );
        assert!(
            c.contains("out->implicit_u6 = (uint8_t)((buf[4] >> 0) & 0x3Fu);"),
            "{c}"
        );
        assert!(
            c.contains("out->implicit_u7 = (uint8_t)((buf[5] >> 0) & 0x7Fu);"),
            "{c}"
        );
        assert!(
            c.contains("out->explicit_u4_width2 = (uint8_t)((buf[6] >> 0) & 0x3u);"),
            "{c}"
        );

        // All seven instanced slots mask to the u4 nibble width; the
        // pre-fix emitter produced 0xFFu here (raw 0xA5 -> 165, not 5).
        for (slot, byte) in [
            (0, 97),
            (1, 101),
            (2, 105),
            (3, 109),
            (4, 113),
            (5, 117),
            (6, 121),
        ] {
            let line = format!(
                "out->media_lane_count_app[{slot}] = (uint8_t)((buf[{byte}] >> 0) & 0xFu);"
            );
            assert!(c.contains(&line), "missing `{line}` in:\n{c}");
        }
    }

    /// Checksum recompute emission: a page with a sum8 checksum field
    /// must emit both the declaration in the header and the free-function definition
    /// in the source with the correct buf-relative indices and loop bounds.
    ///
    /// Uses a synthetic upper-page schema (page_address "0x00", size_bytes 128).
    /// The covers_range [128, 190] and checksum at flat 191 maps to buf indices
    /// [0, 62] and 63 after subtracting recompute_base=128.
    /// Additive supplied-reader arms (SFF C aggregate decoders, design R2/R3
    /// C-a): the `page_a2h_diagnostics_base` page admits fixed-offset scalar
    /// readers for U16Be/I16Be (variants included — wire value, not
    /// interpretation) and whole-byte Bitmap fields.
    #[test]
    fn supplied_scalar_readers_for_u16be_i16be_and_bitmap1() {
        let mut temperature = field("temperature", 96, FieldType::I16Be);
        temperature.size_bytes = Some(2);
        temperature.variants = Some(crate::ir::field_meta::FieldVariants::Malformed(
            "dispatch on supply type".to_string(),
        ));
        let mut supply_voltage = field("supply_voltage", 98, FieldType::U16Be);
        supply_voltage.size_bytes = Some(2);
        supply_voltage.variants = Some(crate::ir::field_meta::FieldVariants::Malformed(
            "dispatch on supply type".to_string(),
        ));
        let mut status_control = field("status_control", 110, FieldType::Bitmap);
        status_control.size_bytes = Some(1);

        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "page_a2h_diagnostics_base".to_string(),
            title: "SFF-8472 A2h Diagnostics".to_string(),
            page_address: "A2h".to_string(),
            checked_c: false,
            size_bytes: Some(256),
            field_includes: vec![],
            fields: vec![temperature, supply_voltage, status_control],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };

        let h = emit_page_header(&schema);
        let c = emit_page_source(&schema, "pages/page_a2h_diagnostics_base.h");

        assert!(
            h.contains("#define OPENXCVR_PAGE_A2H_DIAGNOSTICS_BASE_TEMPERATURE_OFFSET 96\n#define OPENXCVR_PAGE_A2H_DIAGNOSTICS_BASE_TEMPERATURE_LEN 2\n/* wire-value reader: no variant interpretation, no calibration */\nopenxcvr_status openxcvr_decode_page_a2h_diagnostics_base_temperature_supplied(const uint8_t *buf, size_t offset, size_t len, int16_t *out);\n"),
            "temperature reader missing/wrong in header:\n{h}"
        );
        assert!(
            h.contains("openxcvr_decode_page_a2h_diagnostics_base_supply_voltage_supplied(const uint8_t *buf, size_t offset, size_t len, uint16_t *out);"),
            "supply_voltage u16be reader missing in header:\n{h}"
        );
        assert!(
            h.contains("openxcvr_decode_page_a2h_diagnostics_base_status_control_supplied(const uint8_t *buf, size_t offset, size_t len, uint8_t *out);"),
            "status_control bitmap reader missing in header:\n{h}"
        );

        // Big-endian assembly with the sign-preserving int16_t cast, the
        // whole-byte bitmap read, and the shared bounds checks.
        assert!(
            c.contains("*out = (int16_t)(((uint16_t)buf[start] << 8) | (uint16_t)buf[start + 1]);"),
            "i16be assembly missing in source:\n{c}"
        );
        assert!(
            c.contains(
                "*out = (uint16_t)(((uint16_t)buf[start] << 8) | (uint16_t)buf[start + 1]);"
            ),
            "u16be assembly missing in source:\n{c}"
        );
        assert!(
            c.contains("*out = buf[start];"),
            "bitmap-1 read missing in source:\n{c}"
        );
        assert!(
            c.contains("if (buf == NULL || out == NULL || offset > 256 || len > 256 - offset) return OPENXCVR_ERR_INVALID_ARGUMENT;"),
            "NULL/overflow guard missing in source:\n{c}"
        );
        assert!(
            c.matches("if (offset > 96) return OPENXCVR_ERR_INSUFFICIENT_INPUT;")
                .count()
                >= 1,
            "per-field insufficient-input guard missing in source:\n{c}"
        );
    }

    #[test]
    fn supplied_fixed_scalar_readers() {
        for (field_type, size, c_type, decode) in [
            (
                FieldType::U32Be,
                4,
                "uint32_t",
                "*out = ((uint32_t)buf[start] << 24) | ((uint32_t)buf[start + 1] << 16) | ((uint32_t)buf[start + 2] << 8) | ((uint32_t)buf[start + 3] << 0);",
            ),
            (
                FieldType::I32Be,
                4,
                "int32_t",
                "*out = (int32_t)(((uint32_t)buf[start] << 24) | ((uint32_t)buf[start + 1] << 16) | ((uint32_t)buf[start + 2] << 8) | ((uint32_t)buf[start + 3] << 0));",
            ),
            (
                FieldType::U16Le,
                2,
                "uint16_t",
                "*out = (uint16_t)((uint16_t)buf[start] | ((uint16_t)buf[start + 1] << 8));",
            ),
        ] {
            let mut scalar = field("scalar", 60, field_type);
            scalar.size_bytes = Some(size);
            let header = supplied_fixed_reader(DecodedField::new(&scalar, 0), "test_page", true);
            assert_eq!(
                header,
                format!("#define OPENXCVR_TEST_PAGE_SCALAR_OFFSET 60\n#define OPENXCVR_TEST_PAGE_SCALAR_LEN {size}\n{SUPPLIED_WIRE_READER_COMMENT}\nopenxcvr_status openxcvr_decode_test_page_scalar_supplied(const uint8_t *buf, size_t offset, size_t len, {c_type} *out);\n")
            );
            let source = supplied_fixed_reader(DecodedField::new(&scalar, 0), "test_page", false);
            assert!(source.contains(decode), "{source}");

            scalar.size_bytes = Some(size - 1);
            assert!(supplied_fixed_reader(DecodedField::new(&scalar, 0), "test_page", true).is_empty());
            scalar.size_bytes = Some(size);
            scalar.bit_offset = Some(0);
            assert!(supplied_fixed_reader(DecodedField::new(&scalar, 0), "test_page", true).is_empty());
        }
    }

    #[test]
    fn supplied_fixed_whole_byte_bitmap_readers() {
        let mut bitmap = field("bitmap", 60, FieldType::Bitmap);
        for (size, c_type, high_shift) in [
            (2, "uint16_t", 8),
            (3, "uint32_t", 16),
            (4, "uint32_t", 24),
            (5, "uint64_t", 32),
            (6, "uint64_t", 40),
            (7, "uint64_t", 48),
            (8, "uint64_t", 56),
        ] {
            bitmap.size_bytes = Some(size);
            let header = supplied_fixed_reader(DecodedField::new(&bitmap, 0), "test_page", true);
            assert_eq!(
                header,
                format!("#define OPENXCVR_TEST_PAGE_BITMAP_OFFSET 60\n#define OPENXCVR_TEST_PAGE_BITMAP_LEN {size}\n{SUPPLIED_WIRE_READER_COMMENT}\nopenxcvr_status openxcvr_decode_test_page_bitmap_supplied(const uint8_t *buf, size_t offset, size_t len, {c_type} *out);\n")
            );
            let source = supplied_fixed_reader(DecodedField::new(&bitmap, 0), "test_page", false);
            assert!(
                source.contains(&format!("{size} > len - start")),
                "{source}"
            );
            assert!(
                source.contains(&format!("*out = (({c_type})buf[start] << {high_shift})")),
                "{source}"
            );
            assert!(
                source.contains(&format!("(({c_type})buf[start + {}] << 0);", size - 1)),
                "{source}"
            );
        }
        bitmap.size_bytes = Some(9);
        assert!(supplied_fixed_reader(DecodedField::new(&bitmap, 0), "test_page", true).is_empty());
    }

    #[test]
    fn supplied_fixed_sub_byte_bitmap_reader() {
        let mut bitmap = field("nibble", 113, FieldType::Bitmap);
        bitmap.bit_offset = Some(4);
        bitmap.bit_width = Some(4);
        for size in [None, Some(1)] {
            bitmap.size_bytes = size;
            let header = supplied_fixed_reader(DecodedField::new(&bitmap, 0), "test_page", true);
            assert_eq!(
                header,
                format!("#define OPENXCVR_TEST_PAGE_NIBBLE_OFFSET 113\n#define OPENXCVR_TEST_PAGE_NIBBLE_LEN 1\n{SUPPLIED_WIRE_READER_COMMENT}\nopenxcvr_status openxcvr_decode_test_page_nibble_supplied(const uint8_t *buf, size_t offset, size_t len, uint8_t *out);\n")
            );
            let source = supplied_fixed_reader(DecodedField::new(&bitmap, 0), "test_page", false);
            assert!(source.contains("1 > len - start"), "{source}");
            assert!(
                source.contains("*out = (uint8_t)((buf[start] >> 4) & 0xFu);"),
                "{source}"
            );
        }

        for (size, shift, width) in [
            (1, 5, Some(4)),
            (1, u32::MAX, Some(1)),
            (1, 0, Some(0)),
            (1, 0, Some(8)),
            (1, 0, None),
            (2, 0, Some(4)),
        ] {
            bitmap.size_bytes = Some(size);
            bitmap.bit_offset = Some(shift);
            bitmap.bit_width = width;
            assert!(
                supplied_fixed_reader(DecodedField::new(&bitmap, 0), "test_page", true).is_empty()
            );
        }
    }

    /// Instanced sub-byte Bitmap fields (SFF-8636 lower-memory lane
    /// alarm/warning nibbles, bytes 9-14) get one reader writing all N
    /// instance values in instance order, with _OFFSET/_LEN/_COUNT macros
    /// where _OFFSET is the lowest byte and _LEN the byte span.
    #[test]
    fn supplied_instanced_bitmap_nibble_reader() {
        let mut nibble = field("rx_power_alarm_warning_flag", 0, FieldType::Bitmap);
        nibble.offset = None;
        nibble.offset_expr = Some("9 + (lane - 1) / 2".to_string());
        nibble.bit_offset_expr = Some("4 * (1 - ((lane - 1) % 2))".to_string());
        nibble.bit_width = Some(4);
        nibble.instances = Some(InstancesDesc {
            index: "lane".to_string(),
            start: 1,
            end: 4,
        });

        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "Sff8636LowerMemory".to_string(),
            title: "SFF-8636 Lower Memory".to_string(),
            page_address: "lower".to_string(),
            checked_c: false,
            size_bytes: Some(128),
            field_includes: vec![],
            fields: vec![nibble],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };

        let h = emit_page_header(&schema);
        let c = emit_page_source(&schema, "pages/sff8636_lower_memory.h");

        assert!(
            h.contains("#define OPENXCVR_SFF8636_LOWER_MEMORY_RX_POWER_ALARM_WARNING_FLAG_OFFSET 9\n#define OPENXCVR_SFF8636_LOWER_MEMORY_RX_POWER_ALARM_WARNING_FLAG_LEN 2\n#define OPENXCVR_SFF8636_LOWER_MEMORY_RX_POWER_ALARM_WARNING_FLAG_COUNT 4\n/* wire-value reader: no variant interpretation, no calibration */\nopenxcvr_status openxcvr_decode_sff8636_lower_memory_rx_power_alarm_warning_flag_supplied(const uint8_t *buf, size_t offset, size_t len, uint8_t *out);\n"),
            "instanced nibble reader macros/signature wrong in header:\n{h}"
        );

        for (slot, delta, shift) in [(0, 0, 4), (1, 0, 0), (2, 1, 4), (3, 1, 0)] {
            let base_idx = if delta == 0 { "start" } else { "start + 1" };
            let line = format!("out[{slot}] = (uint8_t)((buf[{base_idx}] >> {shift}) & 0xFu);");
            assert!(c.contains(&line), "missing `{line}` in:\n{c}");
        }
        assert!(
            c.contains("if (offset > 9) return OPENXCVR_ERR_INSUFFICIENT_INPUT;"),
            "lowest-byte insufficient-input guard missing in source:\n{c}"
        );
        assert!(
            c.contains(
                "if (start > len || 2 > len - start) return OPENXCVR_ERR_INSUFFICIENT_INPUT;"
            ),
            "span guard missing in source:\n{c}"
        );
    }

    /// Pages outside the allowlist produce no supplied readers at all.
    #[test]
    fn supplied_readers_absent_for_non_allowlisted_page() {
        let mut rate = field("rx_power", 104, FieldType::U16Be);
        rate.size_bytes = Some(2);
        let mut name = field("vendor_name", 20, FieldType::Ascii);
        name.size_bytes = Some(16);

        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "Sff8636Page02hUserEeprom".to_string(),
            title: "SFF-8636 Page 02h".to_string(),
            page_address: "0x02".to_string(),
            checked_c: false,
            size_bytes: Some(128),
            field_includes: vec![],
            fields: vec![rate, name],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };

        let h = emit_page_header(&schema);
        let c = emit_page_source(&schema, "pages/sff8636_page02h_user_eeprom.h");
        assert!(!h.contains("_supplied"), "unexpected supplied decl:\n{h}");
        assert!(!c.contains("_supplied"), "unexpected supplied def:\n{c}");
        assert!(!h.contains("wire-value reader"), "{h}");
    }

    #[test]
    fn emits_checksum_recompute() {
        // Build the encoding map for a sum8 checksum covering flat [128, 190].
        let encoding_yaml: crate::ir::field_meta::FieldEncoding =
            serde_norway::from_str("kind: checksum\nalgorithm: sum8\ncovers_range: [128, 190]\n")
                .expect("encoding yaml");

        let mut chk = field("cc_base", 191, FieldType::U8);
        chk.encoding = Some(encoding_yaml);

        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "Sff8636Page00hAdministrative".to_string(),
            title: "SFF-8636 Page 00h".to_string(),
            page_address: "0x00".to_string(),
            checked_c: false,
            size_bytes: Some(128),
            field_includes: vec![],
            fields: vec![field("identifier", 128, FieldType::U8), chk],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };

        let h = emit_page_header(&schema);
        let c = emit_page_source(&schema, "pages/sff8636_page00h_administrative.h");

        // Header must declare the bounded recompute symbol.
        assert!(
            h.contains(
                "openxcvr_status openxcvr_sff8636_page00h_administrative_recompute_checksums(uint8_t *buf, size_t len);"
            ),
            "missing recompute decl in header:\n{h}"
        );

        // Source must define the function with bounds checks and correct buf indices:
        // chk_idx = 191 - 128 = 63, cov_start = 128 - 128 = 0, cov_end+1 = 63.
        assert!(
            c.contains(
                "openxcvr_status openxcvr_sff8636_page00h_administrative_recompute_checksums(uint8_t *buf, size_t len)"
            ),
            "missing recompute definition in source:\n{c}"
        );
        assert!(
            c.contains("for (size_t i = 0; i < 63; i++) c += buf[i]; buf[63] = c;"),
            "recompute loop body wrong:\n{c}"
        );
    }

    #[test]
    fn two_byte_enum_ref_decodes_full_width() {
        // SFF-8636 v2.12 § 7 / SFF-8472 v12.5a § 13: "Format ID (Bytes
        // 128-129)", 16-bit big-endian value (CA1Bh / 100Bh). A one-byte
        // read truncates it.
        let mut f = field("format_id", 0, FieldType::EnumRef);
        f.size_bytes = Some(2);
        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "CmisLowerMemory".to_string(),
            title: "Lower".to_string(),
            page_address: "lower".to_string(),
            checked_c: false,
            size_bytes: Some(128),
            field_includes: vec![],
            fields: vec![f],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };
        let h = emit_page_header(&schema);
        assert!(
            h.contains("uint16_t format_id;"),
            "2-byte enum member must be uint16_t\n---\n{h}"
        );
        let c = emit_page_source(&schema, "pages/cmis_lower_memory.h");
        assert!(
            c.contains("out->format_id = (uint16_t)(((uint16_t)buf[0] << 8) | (uint16_t)buf[1]);"),
            "2-byte enum must decode as big-endian u16\n---\n{c}"
        );
    }

    /// `u64le` and `u64be` are struct members. Each of the eight wire bytes
    /// is cast to `uint64_t` before it is shifted, LSB-first or MSB-first.
    #[test]
    fn emits_u64_both_byte_orders() {
        let mut le = field("counter_le", 0, FieldType::U64Le);
        le.size_bytes = Some(8);
        let mut be = field("counter_be", 8, FieldType::U64Be);
        be.size_bytes = Some(8);
        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "CmisLowerMemory".to_string(),
            title: "Lower".to_string(),
            page_address: "lower".to_string(),
            checked_c: false,
            size_bytes: Some(128),
            field_includes: vec![],
            fields: vec![le, be],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };
        let h = emit_page_header(&schema);
        assert!(h.contains("uint64_t counter_le;"), "{h}");
        assert!(h.contains("uint64_t counter_be;"), "{h}");

        let c = emit_page_source(&schema, "pages/cmis_lower_memory.h");
        let le_terms: Vec<String> = (0..8)
            .map(|i| format!("((uint64_t)buf[{i}] << {})", i * 8))
            .collect();
        let le_expr = format!("out->counter_le = ({});", le_terms.join(" | "));
        assert!(
            c.contains(&le_expr),
            "little-endian u64 decode missing:\n{c}"
        );

        let be_terms: Vec<String> = (0..8)
            .map(|i| format!("((uint64_t)buf[{}] << {})", 8 + i, (7 - i) * 8))
            .collect();
        let be_expr = format!("out->counter_be = ({});", be_terms.join(" | "));
        assert!(c.contains(&be_expr), "big-endian u64 decode missing:\n{c}");
        assert_ne!(le_expr, be_expr);
    }

    #[test]
    fn emits_remaining_wire_types_bounded_checksums_and_guards() {
        let mut u32_f = field("freq", 0, FieldType::U32Be);
        u32_f.size_bytes = Some(4);
        let mut i32_f = field("delta", 4, FieldType::I32Be);
        i32_f.size_bytes = Some(4);
        let mut u16le_f = field("snr", 8, FieldType::U16Le);
        u16le_f.size_bytes = Some(2);
        let mut f16_f = field("ber", 10, FieldType::F16Be);
        f16_f.size_bytes = Some(2);
        let mut x16_f = field("xmon", 12, FieldType::X16Be);
        x16_f.size_bytes = Some(2);
        let mut bytes_f = field("oui", 14, FieldType::Bytes);
        bytes_f.size_bytes = Some(3);
        let mut inst_bytes = field("coeff", 0, FieldType::Bytes);
        inst_bytes.offset = None;
        inst_bytes.offset_expr = Some("20 + 2 * i".to_string());
        inst_bytes.size_bytes = Some(2);
        inst_bytes.instances = Some(InstancesDesc {
            index: "i".to_string(),
            start: 0,
            end: 1,
        });
        let mut chk = field("page_checksum", 127, FieldType::U8);
        chk.encoding = Some(
            serde_norway::from_str("kind: checksum\nalgorithm: sum8\ncovers_range: [0, 126]\n")
                .unwrap(),
        );

        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "CmisLowerMemory".to_string(),
            title: "Lower".to_string(),
            page_address: "lower".to_string(),
            checked_c: false,
            size_bytes: Some(128),
            field_includes: vec![],
            fields: vec![
                u32_f, i32_f, u16le_f, f16_f, x16_f, bytes_f, inst_bytes, chk,
            ],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };
        let h = emit_page_header(&schema);
        assert!(h.contains("#ifndef __KERNEL__"), "{h}");
        assert!(h.contains("extern \"C\""), "{h}");
        assert!(h.contains("uint32_t freq;"), "{h}");
        assert!(h.contains("int32_t delta;"), "{h}");
        assert!(h.contains("uint16_t snr;"), "{h}");
        assert!(h.contains("uint16_t ber; /* CMIS F16 raw bits"), "{h}");
        assert!(
            h.contains("uint16_t xmon; /* Q8.8 fixed-point raw bits */"),
            "{h}"
        );
        assert!(h.contains("uint8_t oui[3];"), "{h}");
        assert!(h.contains("uint8_t coeff[2][2];"), "{h}");
        assert!(
            h.contains("openxcvr_status openxcvr_cmis_lower_memory_recompute_checksums(uint8_t *buf, size_t len);"),
            "{h}"
        );

        let c = emit_page_source(&schema, "pages/cmis_lower_memory.h");
        assert!(c.contains("((uint32_t)buf[0] << 24)"), "{c}");
        assert!(c.contains("(int32_t)("), "{c}");
        assert!(
            c.contains("(uint16_t)buf[8] | ((uint16_t)buf[9] << 8)"),
            "{c}"
        );
        assert!(
            c.contains("out->ber = (uint16_t)(((uint16_t)buf[10] << 8) | (uint16_t)buf[11]);"),
            "{c}"
        );
        assert!(
            c.contains("out->xmon = (uint16_t)(((uint16_t)buf[12] << 8) | (uint16_t)buf[13]);"),
            "{c}"
        );
        assert!(c.contains("out->oui[i] = buf[14 + i];"), "{c}");
        assert!(c.contains("out->coeff[1][i] = buf[22 + i];"), "{c}");
        assert!(c.contains("if (buf == NULL)"), "{c}");
        assert!(c.contains("if (len < 128)"), "{c}");
    }

    #[test]
    fn bytes_emitter_rejects_oob_and_bit_addressed_fields_and_checksum_handles_none_size() {
        let mut oob_scalar = field("oob_scalar", 126, FieldType::Bytes);
        oob_scalar.size_bytes = Some(4); // 126 + 4 > 128
        let mut bit_scalar = field("bit_scalar", 10, FieldType::Bytes);
        bit_scalar.size_bytes = Some(2);
        bit_scalar.bit_offset = Some(2);
        let mut oob_inst = field("oob_inst", 0, FieldType::Bytes);
        oob_inst.offset = None;
        oob_inst.offset_expr = Some("124 + 4 * i".to_string());
        oob_inst.size_bytes = Some(4);
        oob_inst.instances = Some(InstancesDesc {
            index: "i".to_string(),
            start: 0,
            end: 1, // slot 1 at 128 + 4 > 128
        });
        let mut bit_inst = field("bit_inst", 0, FieldType::Bytes);
        bit_inst.offset = None;
        bit_inst.offset_expr = Some("20 + 2 * i".to_string());
        bit_inst.size_bytes = Some(2);
        bit_inst.bit_offset_expr = Some("0".to_string());
        bit_inst.instances = Some(InstancesDesc {
            index: "i".to_string(),
            start: 0,
            end: 1,
        });
        let mut chk = field("cc_ext", 255, FieldType::U8);
        chk.encoding = Some(
            serde_norway::from_str("kind: checksum\nalgorithm: sum8\ncovers_range: [128, 254]\n")
                .unwrap(),
        );
        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "TestUnboundedSizePage".to_string(),
            title: "Test".to_string(),
            page_address: "lower".to_string(),
            checked_c: false,
            size_bytes: None,
            field_includes: vec![],
            fields: vec![oob_scalar, bit_scalar, oob_inst, bit_inst, chk],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };
        let h = emit_page_header(&schema);
        assert!(h.contains("#include \"openxcvr/status.h\""), "{h}");
        assert!(h.contains("#include <linux/stddef.h>"), "{h}");
        assert!(!h.contains("oob_scalar"), "{h}");
        assert!(!h.contains("bit_scalar"), "{h}");
        assert!(!h.contains("oob_inst"), "{h}");
        assert!(!h.contains("bit_inst"), "{h}");
        let c = emit_page_source(&schema, "pages/test_unbounded_size_page.h");
        assert!(
            c.contains("if (len < 256)"),
            "size_bytes: None must guard against max(128, chk_idx+1, cov_end+1) == 256:\n{c}"
        );
    }

    #[test]
    #[should_panic(expected = "out of bounds")]
    fn checksum_none_size_rejects_excessive_covers_range() {
        let mut chk = field("cc_bad", 255, FieldType::U8);
        chk.encoding = Some(
            serde_norway::from_str(
                "kind: checksum\nalgorithm: sum8\ncovers_range: [128, 100000]\n",
            )
            .unwrap(),
        );
        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: "TestExcessiveChecksumRange".to_string(),
            title: "Test".to_string(),
            page_address: "lower".to_string(),
            checked_c: false,
            size_bytes: None,
            field_includes: vec![],
            fields: vec![chk],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };
        let _ = emit_page_source(&schema, "pages/test_excessive_checksum_range.h");
    }
}
