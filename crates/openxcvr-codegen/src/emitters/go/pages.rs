use crate::ir::decoded_page::{
    DecodedField, DecodedPage, Endian, LoweredWireKind, Position, WireShape,
};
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
    let pos = f.scalar_read_position()?;
    let kind = f.field_wire_kind();
    let go = go_type(kind);

    let needs_binary = needs_binary(kind, f.setter_eligible);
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

fn emit_instanced_field(f: DecodedField<'_>) -> Option<FieldEmit> {
    let kind = f.field_wire_kind();
    let go_elem = go_type(kind);
    let positions = f.instance_read_positions()?;
    let elems: Vec<String> = positions
        .into_iter()
        .map(|pos| decode_scalar_go(f.wire, pos))
        .collect();

    let list_literal = format!("[]{go_elem}{{{}}}", elems.join(", "));
    let camel = GoNaming.field_name(&f.source.name);

    Some(FieldEmit {
        field_name: camel,
        field_type: format!("[]{go_elem}"),
        decode_expr: list_literal,
        needs_binary: needs_binary(kind, f.setter_eligible),
        needs_strings: matches!(f.wire.ty, FieldType::Ascii),
    })
}

// ─── encode (per-field setters; spec D1) ─────────────────────────────────────

/// Encode body (tab-indented) — inverse of `decode_scalar_go` — writing `value`
/// into `buf`. Sub-byte fields use read-modify-write (Go `&^` = AND-NOT).
fn encode_scalar_go(f: WireShape<'_>, pos: Position) -> String {
    let op = f.lower_op(pos);
    let o = op.byte;
    let bo = op.bit;
    match op.kind {
        LoweredWireKind::Bool => format!(
            "\tif value {{\n\t\tbuf[{o}] |= 1 << {bo}\n\t}} else {{\n\t\tbuf[{o}] &^= 1 << {bo}\n\t}}"
        ),
        LoweredWireKind::BitSlice { mask, .. } => format!(
            "\tbuf[{o}] = (buf[{o}] &^ byte(({mask:#x}<<{bo})&0xFF)) | byte((value&{mask:#x})<<{bo})"
        ),
        LoweredWireKind::Int { size: 1, .. }
        | LoweredWireKind::EnumRef { size: 1 }
        | LoweredWireKind::BitmapBytes { size: 1 } => format!("\tbuf[{o}] = byte(value)"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { size: 2 }
        | LoweredWireKind::BitmapBytes { size: 2 } => {
            format!("\tbinary.BigEndian.PutUint16(buf[{o}:], uint16(value))")
        }
        LoweredWireKind::Int {
            size: 2,
            signed: true,
            endian: Endian::Big,
        } => format!("\tbinary.BigEndian.PutUint16(buf[{o}:], uint16(int16(value)))"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Little,
        } => format!("\tbinary.LittleEndian.PutUint16(buf[{o}:], uint16(value))"),
        LoweredWireKind::Int {
            size: 4,
            signed: false,
            endian: Endian::Big,
        } => format!("\tbinary.BigEndian.PutUint32(buf[{o}:], value)"),
        LoweredWireKind::Int {
            size: 4,
            signed: true,
            endian: Endian::Big,
        } => format!("\tbinary.BigEndian.PutUint32(buf[{o}:], uint32(int32(value)))"),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Little,
        } => format!("\tbinary.LittleEndian.PutUint64(buf[{o}:], value)"),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::BitmapBytes { size: 8 } => {
            format!("\tbinary.BigEndian.PutUint64(buf[{o}:], value)")
        }
        LoweredWireKind::BitmapBytes { size: 4 } => {
            format!("\tbinary.BigEndian.PutUint32(buf[{o}:], uint32(value))")
        }
        LoweredWireKind::BitmapBytes { size } => format!(
            "\tfor i := 0; i < {size}; i++ {{\n\t\tbuf[{o}+i] = byte(value >> (({size} - 1 - i) * 8))\n\t}}"
        ),
        LoweredWireKind::Ascii { size } => format!(
            "\ts := []byte(value)\n\tfor i := 0; i < {size}; i++ {{\n\t\tif i < len(s) {{\n\t\t\tbuf[{o}+i] = s[i]\n\t\t}} else {{\n\t\t\tbuf[{o}+i] = ' '\n\t\t}}\n\t}}"
        ),
        LoweredWireKind::Bytes { size, .. } => format!("\tcopy(buf[{o}:{}], value)", o + size),
        _ => unreachable!("unexpected lowered wire kind: {:?}", op.kind),
    }
}

/// Emit a type-prefixed `Set<Type><Field>` for a writable scalar field. The Go
/// package is flat, so setters carry the type-name prefix like the decoders.
fn emit_setter_go(f: DecodedField<'_>, type_name: &str) -> Option<String> {
    if !f.setter_eligible || !f.has_known_byte_extent() {
        return None;
    }
    let gotype = go_type(f.field_wire_kind());
    let field = GoNaming.field_name(&f.source.name);

    // Scalar.
    if let Some(pos) = f.scalar_setter_position() {
        let body = encode_scalar_go(f.wire, pos);
        return Some(format!(
            "\nfunc Set{type_name}{field}(buf []byte, value {gotype}) {{\n{body}\n}}\n"
        ));
    }

    // Instanced: switch on index.
    if let Some(positions) = f.instance_setter_positions() {
        let mut arms = String::new();
        for (n, pos) in positions.into_iter().enumerate() {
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
    let type_name = GoNaming.type_name(&schema.id);
    let func_name = format!("Decode{type_name}");
    let min_size = page.min_size();

    let mut fields = Vec::new();
    let mut needs_binary = false;
    let mut needs_strings = false;

    for f in page.value_fields() {
        let emit_opt = if f.instances.is_some() {
            emit_instanced_field(f)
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
    let checksums = page.checksum_plan();
    if !checksums.is_empty() {
        out.push_str(&format!(
            "\nfunc Recompute{type_name}Checksums(buf []byte) {{\n"
        ));
        for entry in &checksums.entries {
            out.push_str(&format!(
                "\t{{\n\t\tvar c byte\n\t\tfor _, b := range buf[{}:{}] {{\n\t\t\tc += b\n\t\t}}\n\t\tbuf[{}] = c\n\t}}\n",
                entry.start_idx,
                entry.end_excl(),
                entry.target_idx
            ));
        }
        out.push_str("}\n");
    }

    super::format_go(&out)
}

#[cfg(test)]
#[path = "pages_tests.rs"]
mod pages_tests;
