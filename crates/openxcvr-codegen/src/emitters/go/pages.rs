use crate::ir::decoded_page::{DecodedField, DecodedPage, InstanceLoop, Position, WireShape};
use crate::ir::naming::{GoNaming, NamingPolicy};
#[cfg(test)]
use crate::ir::pages::InstancesDesc;
use crate::ir::pages::{FieldType, PageSchema};

#[path = "page_decode.rs"]
mod page_decode;
use page_decode::{decode_scalar_go, go_type, needs_binary};

struct FieldEmit {
    field_name: String,
    field_type: String,
    decode_expr: String,
    needs_binary: bool,
    needs_strings: bool,
}

fn emit_scalar_field(f: DecodedField<'_>) -> Option<FieldEmit> {
    let pos = f.scalar_position()?;
    if matches!(
        f.wire.ty,
        FieldType::Ascii | FieldType::Bytes | FieldType::Composite
    ) && f.wire.size_bytes.is_none()
    {
        return None;
    }
    let has_bit = f.bit.recorded.is_some() || f.bit.expression.is_some();
    let go = go_type(f.wire, has_bit)?;
    if pos.byte < 0 {
        return None;
    }

    let needs_binary = needs_binary(f.wire, has_bit, f.setter_eligible);
    let needs_strings = matches!(f.wire.ty, FieldType::Ascii);
    let camel = GoNaming.field_name(&f.source.name);
    let decode_expr = decode_scalar_go(f.wire, pos);

    Some(FieldEmit {
        field_name: camel,
        field_type: go.to_string(),
        decode_expr,
        needs_binary,
        needs_strings,
    })
}

fn emit_instanced_field(f: DecodedField<'_>, inst: InstanceLoop<'_>) -> Option<FieldEmit> {
    if matches!(
        f.wire.ty,
        FieldType::Ascii | FieldType::Bytes | FieldType::Composite
    ) && f.wire.size_bytes.is_none()
    {
        return None;
    }
    let has_bit = f.bit.recorded.is_some() || f.bit.expression.is_some();
    let go_elem = go_type(f.wire, has_bit)?;
    let count = inst.count() as usize;

    let mut elems: Vec<String> = Vec::with_capacity(count);
    for i in inst.indices() {
        let pos = f.instance_position(i).ok()?;
        if pos.byte < 0 || pos.bit_offset() < 0 {
            return None;
        }
        elems.push(decode_scalar_go(f.wire, pos));
    }

    let list_literal = format!("[]{go_elem}{{{}}}", elems.join(", "));
    let camel = GoNaming.field_name(&f.source.name);

    Some(FieldEmit {
        field_name: camel,
        field_type: format!("[]{go_elem}"),
        decode_expr: list_literal,
        needs_binary: needs_binary(f.wire, has_bit, f.setter_eligible),
        needs_strings: matches!(f.wire.ty, FieldType::Ascii),
    })
}

// ─── encode (per-field setters; spec D1) ─────────────────────────────────────

/// Encode body (tab-indented) — inverse of `decode_scalar_go` — writing `value`
/// into `buf`. Sub-byte fields use read-modify-write (Go `&^` = AND-NOT).
fn encode_scalar_go(f: WireShape<'_>, pos: Position) -> String {
    let o = pos.byte as usize;
    let bo = pos.bit_offset();
    match f.ty {
        FieldType::Bool => format!(
            "\tif value {{\n\t\tbuf[{o}] |= 1 << {bo}\n\t}} else {{\n\t\tbuf[{o}] &^= 1 << {bo}\n\t}}"
        ),
        FieldType::U2 | FieldType::U3 | FieldType::U4
        | FieldType::U5 | FieldType::U6 | FieldType::U7 => {
            let mask = (1u32 << f.packed_bits()) - 1;
            format!(
                "\tbuf[{o}] = (buf[{o}] &^ byte(({mask:#x}<<{bo})&0xFF)) | byte((value&{mask:#x})<<{bo})"
            )
        }
        FieldType::U8 | FieldType::I8 => format!("\tbuf[{o}] = byte(value)"),
        // Two-byte enum_ref values encode big-endian at the field width —
        // the exact inverse of decode_scalar_go's enum branch.
        FieldType::EnumRef if f.size_bytes == Some(2) => {
            format!("\tbinary.BigEndian.PutUint16(buf[{o}:], uint16(value))")
        }
        FieldType::EnumRef => format!("\tbuf[{o}] = byte(value)"),
        FieldType::U16Be => format!("\tbinary.BigEndian.PutUint16(buf[{o}:], uint16(value))"),
        FieldType::I16Be => {
            format!("\tbinary.BigEndian.PutUint16(buf[{o}:], uint16(int16(value)))")
        }
        FieldType::U16Le => format!("\tbinary.LittleEndian.PutUint16(buf[{o}:], uint16(value))"),
        FieldType::U32Be => format!("\tbinary.BigEndian.PutUint32(buf[{o}:], value)"),
        FieldType::I32Be => {
            format!("\tbinary.BigEndian.PutUint32(buf[{o}:], uint32(int32(value)))")
        }
        FieldType::U64Le => format!("\tbinary.LittleEndian.PutUint64(buf[{o}:], value)"),
        FieldType::U64Be => format!("\tbinary.BigEndian.PutUint64(buf[{o}:], value)"),
        FieldType::F16Be | FieldType::X16Be => {
            format!("\tbinary.BigEndian.PutUint16(buf[{o}:], uint16(value))")
        }
        FieldType::Bitmap => {
            if f.is_bit_slice(pos) {
                let mask = (1u64 << f.packed_bits()) - 1;
                format!(
                    "\tbuf[{o}] = (buf[{o}] &^ byte(({mask:#x}<<{bo})&0xFF)) | byte((value&{mask:#x})<<{bo})"
                )
            } else {
                match f.size_bytes.unwrap_or(1) {
                    1 => format!("\tbuf[{o}] = byte(value)"),
                    2 => format!("\tbinary.BigEndian.PutUint16(buf[{o}:], uint16(value))"),
                    4 => format!("\tbinary.BigEndian.PutUint32(buf[{o}:], uint32(value))"),
                    8 => format!("\tbinary.BigEndian.PutUint64(buf[{o}:], value)"),
                    n => format!("\tfor i := 0; i < {n}; i++ {{\n\t\tbuf[{o}+i] = byte(value >> (({n} - 1 - i) * 8))\n\t}}"),
                }
            }
        }
        FieldType::Ascii => {
            let n = f.size_bytes.unwrap_or(1) as usize;
            format!(
                "\ts := []byte(value)\n\tfor i := 0; i < {n}; i++ {{\n\t\tif i < len(s) {{\n\t\t\tbuf[{o}+i] = s[i]\n\t\t}} else {{\n\t\t\tbuf[{o}+i] = ' '\n\t\t}}\n\t}}"
            )
        }
        FieldType::Bytes | FieldType::Composite => {
            let n = f.size_bytes.unwrap_or(1) as usize;
            format!("\tcopy(buf[{o}:{}], value)", o + n)
        }
    }
}

/// Emit a type-prefixed `Set<Type><Field>` for a writable scalar field. The Go
/// package is flat, so setters carry the type-name prefix like the decoders.
/// Instanced Go setters are deferred (Wave 2 follow-up).
fn emit_setter_go(f: DecodedField<'_>, type_name: &str) -> Option<String> {
    if !f.setter_eligible {
        return None;
    }
    if matches!(
        f.wire.ty,
        FieldType::Ascii | FieldType::Bytes | FieldType::Composite
    ) && f.wire.size_bytes.is_none()
    {
        return None;
    }
    let has_bit = f.bit.recorded.is_some() || f.bit.expression.is_some();
    let gotype = go_type(f.wire, has_bit)?;
    let field = GoNaming.field_name(&f.source.name);

    // Scalar.
    if let Some(pos) = f.scalar_setter_position() {
        let body = encode_scalar_go(f.wire, pos);
        return Some(format!(
            "\nfunc Set{type_name}{field}(buf []byte, value {gotype}) {{\n{body}\n}}\n"
        ));
    }

    // Instanced: switch on index.
    if let Some(inst) = f.instances {
        let mut arms = String::new();
        for (n, i) in inst.indices().enumerate() {
            let pos = f.instance_setter_position(i)?;
            let body: String = encode_scalar_go(f.wire, pos)
                .lines()
                .map(|l| format!("\t{l}"))
                .collect::<Vec<_>>()
                .join("\n");
            arms.push_str(&format!("\tcase {n}:\n{body}\n"));
        }
        return Some(format!(
            "\nfunc Set{type_name}{field}(buf []byte, index int, value {gotype}) {{\n\tswitch index {{\n{arms}\t}}\n}}\n"
        ));
    }
    None
}

pub fn emit_page(schema: &PageSchema) -> String {
    let page = DecodedPage::new(schema);
    let base = page.base;
    let type_name = GoNaming.type_name(&schema.id);
    let func_name = format!("Decode{type_name}");
    let min_size = schema.size_bytes.unwrap_or(128);

    let mut fields = Vec::new();
    let mut needs_binary = false;
    let mut needs_strings = false;

    for f in page.value_fields() {
        let emit_opt = if let Some(instances) = f.instances {
            emit_instanced_field(f, instances)
        } else {
            emit_scalar_field(f)
        };

        if let Some(emit) = emit_opt {
            needs_binary |= emit.needs_binary;
            needs_strings |= emit.needs_strings;
            fields.push(emit);
        } else {
            panic!("{}: cannot emit field {}", schema.id, f.source.name);
        }
    }

    let decls = if fields.is_empty() {
        "\t_ struct{}\n".to_string()
    } else {
        let max_field_len = fields.iter().map(|f| f.field_name.len()).max().unwrap_or(0);
        let mut d = String::new();
        for f in &fields {
            let pad = " ".repeat(max_field_len - f.field_name.len() + 1);
            d.push_str(&format!("\t{}{pad}{}\n", f.field_name, f.field_type));
        }
        d
    };

    let inits = if fields.is_empty() {
        String::new()
    } else {
        let max_key_len = fields
            .iter()
            .map(|f| f.field_name.len() + 1)
            .max()
            .unwrap_or(0);
        let mut ini = String::new();
        for f in &fields {
            let pad = " ".repeat(max_key_len - (f.field_name.len() + 1) + 1);
            ini.push_str(&format!("\t\t{}:{pad}{},\n", f.field_name, f.decode_expr));
        }
        ini
    };

    let mut imports = vec!["\"fmt\"".to_string()];
    if needs_binary {
        imports.push("\"encoding/binary\"".to_string());
    }
    if needs_strings {
        imports.push("\"strings\"".to_string());
    }
    imports.sort();
    let import_block = format!("import (\n\t{}\n)\n", imports.join("\n\t"));

    let mut out = format!(
        concat!(
            "// Generated by openxcvr-codegen. DO NOT EDIT.\n",
            "package generated\n\n",
            "{import_block}\n",
            "type {type_name} struct {{\n",
            "{decls}",
            "}}\n\n",
            "func {func_name}(buf []byte) (*{type_name}, error) {{\n",
            "\tif len(buf) < {min_size} {{\n",
            "\t\treturn nil, fmt.Errorf(\"expected >={min_size} bytes, got %d\", len(buf))\n",
            "\t}}\n",
            "\treturn &{type_name}{{\n",
            "{inits}",
            "\t}}, nil\n",
            "}}\n",
        ),
        import_block = import_block,
        type_name = type_name,
        func_name = func_name,
        decls = decls,
        min_size = min_size,
        inits = inits,
    );
    if let Some((family, domain)) = super::super::facade_revision_domain(schema) {
        let bytes = domain
            .iter()
            .map(|rev| format!("0x{:02X}", rev.family_rev_byte()))
            .collect::<Vec<_>>()
            .join(", ");
        let name = format!("Is{family}RevisionByteSupported");
        out.push_str(&format!(
            "\n// {name} reports whether the schema models this wire revision.\n\
             func {name}(revision int) bool {{\n\
             \tswitch revision {{\n\
             \tcase {bytes}:\n\
             \t\treturn true\n\
             \t}}\n\
             \treturn false\n}}\n"
        ));
    }
    for f in page.value_fields() {
        if let Some(s) = emit_setter_go(f, &type_name) {
            out.push_str(&s);
        }
    }

    // checksum recompute: emit RecomputeXxxChecksums() for every page that has
    // ≥1 sum8 checksum field.
    let chksum_fields: Vec<_> = schema
        .value_fields()
        .filter_map(|f| {
            let offset = f.offset?;
            let (flat_start, flat_end) = f.checksum_region()?;
            Some((offset, flat_start, flat_end))
        })
        .collect();
    if !chksum_fields.is_empty() {
        let size = schema.size_bytes.unwrap_or(128) as i64;
        out.push_str(&format!(
            "\nfunc Recompute{type_name}Checksums(buf []byte) {{\n"
        ));
        for (flat_offset, flat_start, flat_end) in &chksum_fields {
            let chk_idx = *flat_offset as i64 - base;
            let cov_start = *flat_start as i64 - base;
            let cov_end = *flat_end as i64 - base;
            assert!(
                chk_idx >= 0
                    && chk_idx < size
                    && cov_start >= 0
                    && cov_start <= cov_end
                    && cov_end < size,
                "{}: checksum at flat {flat_offset} covering flat [{flat_start},{flat_end}] \
                 out of bounds for page_base {base}, size {size}",
                schema.id
            );
            // Go slice upper bound is exclusive: buf[cov_start:cov_end+1] == Rust buf[cov_start..=cov_end]
            let cov_end_excl = cov_end + 1;
            out.push_str(&format!(
                "\t{{\n\t\tvar c byte\n\t\tfor _, b := range buf[{cov_start}:{cov_end_excl}] {{\n\t\t\tc += b\n\t\t}}\n\t\tbuf[{chk_idx}] = c\n\t}}\n"
            ));
        }
        out.push_str("}\n");
    }

    super::format_go(&out)
}

#[cfg(test)]
#[path = "pages_tests.rs"]
mod pages_tests;
