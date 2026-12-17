use crate::ir::decoded_page::{
    DecodedField, DecodedPage, Endian, LoweredWireKind, Position, WireShape,
};
use crate::ir::pages::PageSchema;
#[cfg(test)]
use crate::ir::pages::{FieldType, InstancesDesc};

// ─── type helpers ─────────────────────────────────────────────────────────────

pub(super) fn py_type(f: WireShape<'_>) -> Option<&'static str> {
    Some(match f.wire_kind(false) {
        LoweredWireKind::Bool => "bool",
        LoweredWireKind::BitSlice { .. }
        | LoweredWireKind::Int { .. }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { .. } // stored as raw int; hand-written layer does IntEnum
        | LoweredWireKind::BitmapBytes { .. } => "int",
        LoweredWireKind::Ascii { .. } => "str",
        LoweredWireKind::Bytes { .. } => "bytes",
    })
}

pub(super) fn field_needs_struct(f: WireShape<'_>) -> bool {
    matches!(
        f.wire_kind(false),
        LoweredWireKind::Int {
            size: 1,
            signed: true,
            ..
        } | LoweredWireKind::Int {
            size: 2 | 4 | 8,
            ..
        } | LoweredWireKind::Raw16Be { .. }
            | LoweredWireKind::EnumRef { size: 2 }
    )
}

// ─── decode expression builders ───────────────────────────────────────────────

pub(super) fn decode_scalar(f: WireShape<'_>, pos: Position) -> String {
    let op = f.lower_op(pos);
    let o = op.byte;
    let bit_offset = op.bit;

    match op.kind {
        LoweredWireKind::Bool => format!("bool((buf[{o}] >> {bit_offset}) & 0x1)"),
        LoweredWireKind::BitSlice { mask, .. } => {
            if bit_offset == 0 {
                format!("buf[{o}] & 0x{mask:X}")
            } else {
                format!("(buf[{o}] >> {bit_offset}) & 0x{mask:X}")
            }
        }
        LoweredWireKind::Int {
            size: 1,
            signed: false,
            ..
        }
        | LoweredWireKind::EnumRef { size: 1 } => format!("buf[{o}]"),
        LoweredWireKind::Int {
            size: 1,
            signed: true,
            ..
        } => format!("struct.unpack_from('b', buf, {o})[0]"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { size: 2 } => {
            format!("struct.unpack_from('>H', buf, {o})[0]")
        }
        LoweredWireKind::Int {
            size: 2,
            signed: true,
            endian: Endian::Big,
        } => format!("struct.unpack_from('>h', buf, {o})[0]"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Little,
        } => format!("struct.unpack_from('<H', buf, {o})[0]"),
        LoweredWireKind::Int {
            size: 4,
            signed: false,
            endian: Endian::Big,
        } => format!("struct.unpack_from('>I', buf, {o})[0]"),
        LoweredWireKind::Int {
            size: 4,
            signed: true,
            endian: Endian::Big,
        } => format!("struct.unpack_from('>i', buf, {o})[0]"),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Little,
        } => format!("struct.unpack_from('<Q', buf, {o})[0]"),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Big,
        } => format!("struct.unpack_from('>Q', buf, {o})[0]"),
        LoweredWireKind::BitmapBytes { size: 1 } => format!("buf[{o}]"),
        LoweredWireKind::BitmapBytes { size } => {
            let end = o + size;
            format!("int.from_bytes(buf[{o}:{end}], 'big')")
        }
        LoweredWireKind::Ascii { size } => {
            let end = o + size;
            format!("buf[{o}:{end}].decode('ascii', errors='replace').rstrip()")
        }
        LoweredWireKind::Bytes { size, .. } => {
            let end = o + size;
            format!("bytes(buf[{o}:{end}])")
        }
        _ => unreachable!("unexpected lowered wire kind: {:?}", op.kind),
    }
}

// ─── simple scalar field ──────────────────────────────────────────────────────

struct FieldEmit {
    decl: String,
    unpack: Option<String>, // pre-decode line (struct.unpack_from)
    init: String,           // value expression in cls(...)
}

fn emit_scalar_field(f: DecodedField<'_>) -> Option<FieldEmit> {
    let pos = f.scalar_read_position()?;
    let py = py_type(f.wire)?;
    let decode_expr = decode_scalar(f.wire, pos);

    Some(FieldEmit {
        decl: format!("{}: {py}", f.source.name),
        unpack: None,
        init: decode_expr,
    })
}

// ─── instanced array field ────────────────────────────────────────────────────

fn emit_instanced_field(f: DecodedField<'_>) -> Option<FieldEmit> {
    let py = py_type(f.wire)?;
    let positions = f.instance_read_positions()?;
    let elems: Vec<String> = positions
        .into_iter()
        .map(|pos| decode_scalar(f.wire, pos))
        .collect();

    let list_literal = format!("[{}]", elems.join(", "));
    let var = format!("{}_vals", f.source.name);

    Some(FieldEmit {
        decl: format!("{}: list[{py}]", f.source.name),
        unpack: Some(format!("{var} = {list_literal}")),
        init: var,
    })
}

// ─── encode (per-field setters; spec D1) ───────────────────────────────────────

/// Encode statement(s) — inverse of `decode_scalar` — writing `value` into the
/// mutable `buf` (a bytearray). Sub-byte fields use read-modify-write.
fn encode_scalar(f: WireShape<'_>, pos: Position) -> String {
    let op = f.lower_op(pos);
    let o = op.byte;
    let bo = op.bit;
    match op.kind {
        LoweredWireKind::Bool => {
            format!("buf[{o}] = (buf[{o}] & ~(1 << {bo})) | ((int(value) & 1) << {bo})")
        }
        LoweredWireKind::BitSlice { mask, .. } => {
            format!(
                "buf[{o}] = (buf[{o}] & ~(0x{mask:X} << {bo})) | ((value & 0x{mask:X}) << {bo})"
            )
        }
        LoweredWireKind::Int {
            size: 1,
            signed: false,
            ..
        }
        | LoweredWireKind::EnumRef { size: 1 }
        | LoweredWireKind::BitmapBytes { size: 1 } => format!("buf[{o}] = value & 0xFF"),
        LoweredWireKind::Int {
            size: 1,
            signed: true,
            ..
        } => format!("struct.pack_into('b', buf, {o}, value)"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { size: 2 } => {
            format!("struct.pack_into('>H', buf, {o}, value)")
        }
        LoweredWireKind::Int {
            size: 2,
            signed: true,
            endian: Endian::Big,
        } => format!("struct.pack_into('>h', buf, {o}, value)"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Little,
        } => format!("struct.pack_into('<H', buf, {o}, value)"),
        LoweredWireKind::Int {
            size: 4,
            signed: false,
            endian: Endian::Big,
        } => format!("struct.pack_into('>I', buf, {o}, value)"),
        LoweredWireKind::Int {
            size: 4,
            signed: true,
            endian: Endian::Big,
        } => format!("struct.pack_into('>i', buf, {o}, value)"),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Little,
        } => format!("struct.pack_into('<Q', buf, {o}, value)"),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Big,
        } => format!("struct.pack_into('>Q', buf, {o}, value)"),
        LoweredWireKind::BitmapBytes { size } => {
            format!("buf[{o}:{}] = value.to_bytes({size}, 'big')", o + size)
        }
        LoweredWireKind::Ascii { size } => {
            format!(
                "buf[{o}:{}] = value.encode('ascii')[:{size}].ljust({size}, b' ')",
                o + size
            )
        }
        LoweredWireKind::Bytes { size, .. } => {
            format!(
                "buf[{o}:{}] = bytes(value)[:{size}].ljust({size}, b'\\x00')",
                o + size
            )
        }
        _ => unreachable!("unexpected lowered wire kind: {:?}", op.kind),
    }
}

/// Emit a `set_<field>` @staticmethod for a writable, statically-placed field.
fn emit_setter(f: DecodedField<'_>) -> Option<String> {
    if !f.setter_eligible || !f.has_known_byte_extent() {
        return None;
    }
    let py = py_type(f.wire)?;

    // Scalar.
    if let Some(pos) = f.scalar_setter_position() {
        let body = encode_scalar(f.wire, pos);
        return Some(format!(
            "\n    @staticmethod\n    def set_{}(buf: bytearray, value: {py}) -> None:\n        {body}\n",
            f.source.name
        ));
    }

    // Instanced.
    if let Some(positions) = f.instance_setter_positions() {
        let mut arms = String::new();
        for (n, pos) in positions.into_iter().enumerate() {
            let kw = if n == 0 { "if" } else { "elif" };
            arms.push_str(&format!(
                "        {kw} index == {n}:\n            {}\n",
                encode_scalar(f.wire, pos)
            ));
        }
        return Some(format!(
            "\n    @staticmethod\n    def set_{}(buf: bytearray, index: int, value: {py}) -> None:\n{arms}",
            f.source.name
        ));
    }
    None
}

// ─── main emitter ─────────────────────────────────────────────────────────────

pub fn emit_page(schema: &PageSchema) -> String {
    let page = DecodedPage::new(schema);
    let class_name = &schema.id;
    let min_size = page.min_size();

    let mut decls = String::new();
    let mut unpacks = String::new();
    let mut inits = String::new();
    let mut needs_struct = false;

    for f in page.value_fields() {
        let emit_opt = if f.instances.is_some() {
            emit_instanced_field(f)
        } else {
            emit_scalar_field(f)
        };

        if let Some(emit) = emit_opt {
            decls.push_str(&format!("    {}\n", emit.decl));
            if let Some(u) = emit.unpack {
                unpacks.push_str(&format!("        {u}\n"));
            }
            inits.push_str(&format!("            {} = {},\n", f.source.name, emit.init));
            if field_needs_struct(f.wire) {
                needs_struct = true;
            }
        } else {
            panic!("{}: cannot emit field {}", schema.id, f.source.name);
        }
    }

    if decls.is_empty() {
        decls.push_str("    pass\n");
    }

    // encode: per-field setters for writable fields (RMW for bit-fields).
    let mut setters = String::new();
    for f in page.value_fields() {
        if let Some(s) = emit_setter(f) {
            setters.push_str(&s);
        }
    }

    // checksum recompute: emit recompute_checksums() for pages with ≥1 sum8 field.
    let checksums = page.checksum_plan();
    if !checksums.is_empty() {
        setters.push_str(
            "\n    @staticmethod\n    def recompute_checksums(buf: bytearray) -> None:\n",
        );
        for entry in &checksums.entries {
            setters.push_str(&format!(
                "        buf[{}] = sum(buf[{}:{}]) & 0xFF\n",
                entry.target_idx,
                entry.start_idx,
                entry.end_excl()
            ));
        }
    }

    let mut imports =
        "from __future__ import annotations\nfrom dataclasses import dataclass\n".to_string();
    if needs_struct {
        imports.push_str("import struct\n");
    }

    format!(
        concat!(
            "# Generated by openxcvr-codegen. DO NOT EDIT.\n",
            "{imports}\n\n",
            "@dataclass\n",
            "class {class_name}:\n",
            "{decls}\n",
            "    @classmethod\n",
            "    def decode(cls, buf: bytes) -> {class_name}:\n",
            "        if len(buf) < {min_size}:\n",
            "            raise ValueError(f\"expected >={min_size} bytes, got {{len(buf)}}\")\n",
            "{unpacks}",
            "        return cls(\n",
            "{inits}",
            "        )\n",
            "{setters}",
        ),
        imports = imports,
        class_name = class_name,
        decls = decls,
        min_size = min_size,
        unpacks = unpacks,
        inits = inits,
        setters = setters,
    )
}

#[cfg(test)]
#[path = "pages_tests.rs"]
mod pages_tests;
