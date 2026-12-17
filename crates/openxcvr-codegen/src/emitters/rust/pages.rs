use std::path::Path;

use crate::ir::decoded_page::{DecodedField, DecodedPage, Position, WireShape};
use crate::ir::naming::{NamingPolicy, RustNaming};
use crate::ir::pages::{page_base, FieldType, PageSchema};

// ─── helpers ──────────────────────────────────────────────────────────────────

/// Rust type for a scalar field (Some) or None if special handling needed.
fn scalar_rust_type(f: WireShape<'_>) -> Option<&'static str> {
    if f.enum_ref.is_some() {
        return None; // returned separately via enum_ref
    }
    match f.ty {
        FieldType::Bool => Some("bool"),
        FieldType::U2
        | FieldType::U3
        | FieldType::U4
        | FieldType::U5
        | FieldType::U6
        | FieldType::U7
        | FieldType::U8 => Some("u8"),
        FieldType::I8 => Some("i8"),
        FieldType::U16Be | FieldType::U16Le => Some("u16"),
        FieldType::I16Be => Some("i16"),
        FieldType::U32Be => Some("u32"),
        FieldType::I32Be => Some("i32"),
        FieldType::U64Le | FieldType::U64Be => Some("u64"),
        FieldType::F16Be | FieldType::X16Be => Some("u16"),
        FieldType::EnumRef => None,
        _ => None,
    }
}

/// Effective Rust type string for a field (enum name if present, else scalar,
/// or [u8; N] for ascii/bytes with a known size).
fn effective_type(f: WireShape<'_>) -> Option<String> {
    if let Some(name) = f.enum_ref {
        return Some(name.to_owned());
    }
    match f.ty {
        FieldType::Ascii | FieldType::Bytes => f.size_bytes.map(|n| format!("[u8; {n}]")),
        _ => scalar_rust_type(f).map(|s| s.to_string()),
    }
}

/// Minimum array length to emit a strided loop / arithmetic setter instead of
/// an unrolled literal or per-index match. Arrays of 1–3 elements stay
/// unrolled because the literal is at least as compact as a closure.
const STRIDED_MIN_COUNT: usize = 4;

fn uses_bit_offset(f: WireShape<'_>) -> bool {
    if f.enum_ref.is_some() && f.size_bytes == Some(2) {
        return false;
    }
    matches!(
        f.ty,
        FieldType::Bool
            | FieldType::U2
            | FieldType::U3
            | FieldType::U4
            | FieldType::U5
            | FieldType::U6
            | FieldType::U7
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StridedLayout {
    base_byte: usize,
    byte_stride: usize,
    per_byte: usize,
    base_bit: u8,
    bit_stride: i8,
}

impl StridedLayout {
    fn infer(positions: &[Position], uses_bit: bool) -> Option<Self> {
        let count = positions.len();
        if count < STRIDED_MIN_COUNT {
            return None;
        }
        if positions
            .iter()
            .any(|p| p.byte < 0 || (uses_bit && !(0..8).contains(&p.bit_offset())))
        {
            return None;
        }
        let base_byte = positions[0].byte as usize;
        let base_bit = if uses_bit {
            positions[0].bit_offset() as u8
        } else {
            0
        };

        // Case 1: linear byte stride with constant bit offset (or whole-byte type).
        let byte_diff = positions[1].byte - positions[0].byte;
        if byte_diff >= 0 {
            let byte_stride = byte_diff as usize;
            let linear_ok = positions.iter().enumerate().all(|(k, p)| {
                p.byte as usize == base_byte + k * byte_stride
                    && (!uses_bit || p.bit_offset() as u8 == base_bit)
            });
            if linear_ok {
                return Some(Self {
                    base_byte,
                    byte_stride,
                    per_byte: 1,
                    base_bit,
                    bit_stride: 0,
                });
            }
        }

        // Case 2: sub-byte packed elements (ascending or descending bit stride).
        if uses_bit && positions[1].byte == positions[0].byte {
            let per_byte = positions
                .iter()
                .take_while(|p| p.byte == positions[0].byte)
                .count();
            if per_byte < 2 {
                return None;
            }
            let bit_diff = positions[1].bit_offset() - positions[0].bit_offset();
            if bit_diff == 0 || !(-7..=7).contains(&bit_diff) {
                return None;
            }
            let bit_stride = bit_diff as i8;
            let byte_stride = if per_byte < count {
                let d = positions[per_byte].byte - positions[0].byte;
                if d < 0 {
                    return None;
                }
                d as usize
            } else {
                0
            };
            let packed_ok = positions.iter().enumerate().all(|(k, p)| {
                let expected_byte = base_byte + (k / per_byte) * byte_stride;
                let expected_bit =
                    i64::from(base_bit) + ((k % per_byte) as i64) * i64::from(bit_stride);
                p.byte as usize == expected_byte
                    && p.bit_offset() == expected_bit
                    && (0..8).contains(&expected_bit)
            });
            if packed_ok {
                return Some(Self {
                    base_byte,
                    byte_stride,
                    per_byte,
                    base_bit,
                    bit_stride,
                });
            }
        }

        None
    }

    fn byte_expr(self, var: &str) -> String {
        if self.byte_stride == 0 {
            return self.base_byte.to_string();
        }
        let step = if self.per_byte == 1 {
            var.to_string()
        } else {
            format!("{var} / {}", self.per_byte)
        };
        let scaled = if self.byte_stride == 1 {
            step
        } else if self.per_byte == 1 {
            format!("{var} * {}", self.byte_stride)
        } else {
            format!("({var} / {}) * {}", self.per_byte, self.byte_stride)
        };
        if self.base_byte == 0 {
            scaled
        } else {
            format!("{} + {scaled}", self.base_byte)
        }
    }

    fn bit_expr(self, var: &str, count: usize) -> String {
        if self.bit_stride == 0 {
            return self.base_bit.to_string();
        }
        let abs_stride = usize::from(self.bit_stride.unsigned_abs());
        let rem = if self.per_byte >= count {
            var.to_string()
        } else {
            format!("{var} % {}", self.per_byte)
        };
        let scaled = if abs_stride == 1 {
            rem
        } else if self.per_byte >= count {
            format!("{var} * {abs_stride}")
        } else {
            format!("({var} % {}) * {abs_stride}", self.per_byte)
        };
        if self.bit_stride > 0 {
            if self.base_bit == 0 {
                scaled
            } else {
                format!("{} + {scaled}", self.base_bit)
            }
        } else {
            format!("{} - {scaled}", self.base_bit)
        }
    }

    /// Return `(bindings, byte_ident_or_lit, bit_ident_or_lit)` so compound
    /// arithmetic is computed once in local bindings and never duplicated.
    fn local_bindings(
        self,
        var: &str,
        count: usize,
        uses_bit: bool,
    ) -> (Vec<String>, String, String) {
        let mut lets = Vec::new();
        let byte_expr = self.byte_expr(var);
        let byte_ref = if self.byte_stride == 0 || byte_expr == var {
            byte_expr
        } else {
            lets.push(format!("let byte = {byte_expr};"));
            "byte".to_string()
        };
        let bit_ref = if !uses_bit || self.bit_stride == 0 {
            self.base_bit.to_string()
        } else {
            let bit_expr = self.bit_expr(var, count);
            if bit_expr == var {
                bit_expr
            } else {
                lets.push(format!("let bit = {bit_expr};"));
                "bit".to_string()
            }
        };
        (lets, byte_ref, bit_ref)
    }

    fn uses_index(self, uses_bit: bool) -> bool {
        self.byte_stride != 0 || (uses_bit && self.bit_stride != 0)
    }
}

fn offset_plus(base: &str, delta: usize) -> String {
    if delta == 0 {
        return base.to_string();
    }
    if let Ok(n) = base.parse::<usize>() {
        (n + delta).to_string()
    } else {
        format!("{base} + {delta}")
    }
}

// Rust's typed sub-byte values use the named primitive's width. The
// recorded width can cover a larger schema footprint (e.g. a complete NAD
// block-index byte); it does not widen the existing Rust value contract.
/// Decode expression for a single (offset, bit_offset) pair.
///
/// `emit_rev` selects the enum decode site: `None` is the flat union page
/// (the deliberately revision-unqualified `Enum::from(..)` view), while
/// `Some(rev)` is a per-revision page under `v{rev}/`, whose enum fields
/// decode through the revision-qualified `Enum::from_rev(rev_byte, ..)`
/// (`rev_byte` = `rev.family_rev_byte()`: packed-BCD CMIS major byte or SFF
/// compliance code) so a raw reserved at that
/// revision never borrows a later revision's named state.
fn decode_at(f: WireShape<'_>, pos: Position, emit_rev: Option<crate::ir::version::Rev>) -> String {
    let o = (pos.byte as usize).to_string();
    let bit_offset = pos.bit_offset().to_string();
    decode_expr(f, &o, &bit_offset, emit_rev)
}

fn decode_expr(
    f: WireShape<'_>,
    o: &str,
    bit_offset: &str,
    emit_rev: Option<crate::ir::version::Rev>,
) -> String {
    if let Some(enum_name) = f.enum_ref {
        // For multi-byte enum fields, read the raw value at the correct width.
        let (raw, cast) = match f.size_bytes {
            Some(2) => (
                format!("u16::from_be_bytes([buf[{o}], buf[{}]])", offset_plus(o, 1)),
                "u16",
            ),
            _ => (raw_numeric_expr(f, o, bit_offset), "u8"),
        };
        // Total `From` (see emitters/rust/enums.rs): unmapped values fold into the
        // enum's `Unknown(repr)` catch-all instead of panicking — decode stays
        // total on untrusted EEPROM. The per-revision form layers the schema's
        // entry since/until windows on top of that totality.
        return match emit_rev {
            None => format!("{enum_name}::from({raw} as {cast})"),
            Some(rev) => format!(
                "{enum_name}::from_rev({:#04x}, {raw} as {cast})",
                rev.family_rev_byte()
            ),
        };
    }

    match f.ty {
        FieldType::Bool => {
            format!("(buf[{o}] >> {bit_offset}) & 1 != 0")
        }
        FieldType::U2 | FieldType::U3 | FieldType::U4
        | FieldType::U5 | FieldType::U6 | FieldType::U7 => {
            let bits = f.bit_width;
            let mask = (1u32 << bits) - 1;
            if bits == 8 && bit_offset == "0" {
                format!("buf[{o}]")
            } else if bit_offset == "0" {
                format!("buf[{o}] & {mask:#04x}")
            } else {
                format!("(buf[{o}] >> {bit_offset}) & {mask:#04x}")
            }
        }
        FieldType::U8 | FieldType::EnumRef => format!("buf[{o}]"),
        FieldType::I8 => format!("buf[{o}] as i8"),
        FieldType::U16Be => format!(
            "u16::from_be_bytes([buf[{o}], buf[{}]])",
            offset_plus(o, 1)
        ),
        FieldType::I16Be => format!(
            "i16::from_be_bytes([buf[{o}], buf[{}]])",
            offset_plus(o, 1)
        ),
        FieldType::U16Le => format!(
            "u16::from_le_bytes([buf[{o}], buf[{}]])",
            offset_plus(o, 1)
        ),
        FieldType::U32Be => format!(
            "u32::from_be_bytes([buf[{o}], buf[{}], buf[{}], buf[{}]])",
            offset_plus(o, 1),
            offset_plus(o, 2),
            offset_plus(o, 3)
        ),
        FieldType::I32Be => format!(
            "i32::from_be_bytes([buf[{o}], buf[{}], buf[{}], buf[{}]])",
            offset_plus(o, 1),
            offset_plus(o, 2),
            offset_plus(o, 3)
        ),
        FieldType::U64Le => format!(
            "u64::from_le_bytes([buf[{o}], buf[{}], buf[{}], buf[{}], buf[{}], buf[{}], buf[{}], buf[{}]])",
            offset_plus(o, 1),
            offset_plus(o, 2),
            offset_plus(o, 3),
            offset_plus(o, 4),
            offset_plus(o, 5),
            offset_plus(o, 6),
            offset_plus(o, 7)
        ),
        FieldType::U64Be => format!(
            "u64::from_be_bytes([buf[{o}], buf[{}], buf[{}], buf[{}], buf[{}], buf[{}], buf[{}], buf[{}]])",
            offset_plus(o, 1),
            offset_plus(o, 2),
            offset_plus(o, 3),
            offset_plus(o, 4),
            offset_plus(o, 5),
            offset_plus(o, 6),
            offset_plus(o, 7)
        ),
        FieldType::F16Be | FieldType::X16Be => {
            format!(
                "u16::from_be_bytes([buf[{o}], buf[{}]])",
                offset_plus(o, 1)
            )
        }
        FieldType::Ascii | FieldType::Bytes => {
            let n = f.size_bytes.unwrap_or(1) as usize;
            format!(
                "<[u8; {n}]>::try_from(&buf[{o}..{}]).unwrap()",
                offset_plus(o, n)
            )
        }
        _ => format!("buf[{o}] /* unsupported type */"),
    }
}

fn raw_numeric_expr(f: WireShape<'_>, o: &str, bit_offset: &str) -> String {
    match f.ty {
        FieldType::Bool => format!("(buf[{o}] >> {bit_offset}) & 1"),
        FieldType::U2
        | FieldType::U3
        | FieldType::U4
        | FieldType::U5
        | FieldType::U6
        | FieldType::U7 => {
            let bits = f.bit_width;
            let mask = (1u32 << bits) - 1;
            if bits == 8 && bit_offset == "0" {
                format!("buf[{o}]")
            } else if bit_offset == "0" {
                format!("buf[{o}] & {mask:#04x}")
            } else {
                format!("(buf[{o}] >> {bit_offset}) & {mask:#04x}")
            }
        }
        _ => format!("buf[{o}]"),
    }
}

// ─── encode (per-field setters; spec D1) ─────────────────────────────────────

/// Encode statement — the exact inverse of `decode_at`. Writes `value` into
/// `buf` at `(offset, bit_offset)`. Sub-byte fields use read-modify-write so
/// neighbouring bits in the byte are preserved.
fn encode_at(f: WireShape<'_>, pos: Position) -> String {
    let o = (pos.byte as usize).to_string();
    let bit_offset = pos.bit_offset().to_string();
    encode_expr(f, &o, &bit_offset)
}

fn encode_expr(f: WireShape<'_>, o: &str, bit_offset: &str) -> String {
    if f.enum_ref.is_some() {
        return match f.size_bytes {
            Some(2) => format!(
                "buf[{o}..{}].copy_from_slice(&(value.repr() as u16).to_be_bytes());",
                offset_plus(o, 2)
            ),
            // Sub-byte enum fields (bool/u2..u7 backing) get the same masked
            // read-modify-write as the non-enum branch below, so neighbouring
            // bits survive and the value lands at the field's bit span — the
            // decode side already extracts through `raw_numeric_expr`'s masks,
            // and encode is its exact inverse. `repr()` is masked to the field
            // width, matching non-enum raw-setter overflow semantics (an
            // out-of-range repr folds into the width instead of spilling into
            // neighbours). Full-byte enums (u8/enum_ref) and u16 enums keep
            // their whole-byte / big-endian behaviour unchanged.
            _ => match f.ty {
                FieldType::Bool => format!(
                    "buf[{o}] = (buf[{o}] & !(1u8 << {bit_offset})) | (((value.repr() as u8) & 1u8) << {bit_offset});"
                ),
                FieldType::U2
                | FieldType::U3
                | FieldType::U4
                | FieldType::U5
                | FieldType::U6
                | FieldType::U7 => {
                    let bits = f.bit_width;
                    let mask = (1u32 << bits) - 1;
                    if bits == 8 && bit_offset == "0" {
                        format!("buf[{o}] = value.repr() as u8;")
                    } else {
                        format!(
                            "buf[{o}] = (buf[{o}] & !({mask:#04x}u8 << {bit_offset})) | (((value.repr() as u8) & {mask:#04x}) << {bit_offset});"
                        )
                    }
                }
                _ => format!("buf[{o}] = value.repr() as u8;"),
            },
        };
    }

    match f.ty {
        FieldType::Bool => format!(
            "buf[{o}] = (buf[{o}] & !(1u8 << {bit_offset})) | ((value as u8) << {bit_offset});"
        ),
        FieldType::U2
        | FieldType::U3
        | FieldType::U4
        | FieldType::U5
        | FieldType::U6
        | FieldType::U7 => {
            let bits = f.bit_width;
            let mask = (1u32 << bits) - 1;
            if bits == 8 && bit_offset == "0" {
                format!("buf[{o}] = value;")
            } else {
                format!(
                    "buf[{o}] = (buf[{o}] & !({mask:#04x}u8 << {bit_offset})) | ((value & {mask:#04x}) << {bit_offset});"
                )
            }
        }
        FieldType::U8 => format!("buf[{o}] = value;"),
        FieldType::I8 => format!("buf[{o}] = value as u8;"),
        FieldType::U16Be | FieldType::I16Be | FieldType::F16Be | FieldType::X16Be => {
            format!(
                "buf[{o}..{}].copy_from_slice(&value.to_be_bytes());",
                offset_plus(o, 2)
            )
        }
        FieldType::U16Le => {
            format!(
                "buf[{o}..{}].copy_from_slice(&value.to_le_bytes());",
                offset_plus(o, 2)
            )
        }
        FieldType::U32Be | FieldType::I32Be => {
            format!(
                "buf[{o}..{}].copy_from_slice(&value.to_be_bytes());",
                offset_plus(o, 4)
            )
        }
        FieldType::U64Le => {
            format!(
                "buf[{o}..{}].copy_from_slice(&value.to_le_bytes());",
                offset_plus(o, 8)
            )
        }
        FieldType::U64Be => {
            format!(
                "buf[{o}..{}].copy_from_slice(&value.to_be_bytes());",
                offset_plus(o, 8)
            )
        }
        FieldType::Ascii | FieldType::Bytes => {
            let n = f.size_bytes.unwrap_or(1) as usize;
            format!("buf[{o}..{}].copy_from_slice(&value);", offset_plus(o, n))
        }
        _ => "/* unsupported field type for encode */".to_string(),
    }
}

/// Emit `set_<field>` for a writable, statically-placed field. Instanced fields
/// get an `index` parameter dispatched through a compact strided range match
/// (or a per-index match for short / non-uniform layouts). Returns None for
/// non-writable / non-emittable (variants/composite/variable-length) fields.
///
/// Mutator contract (settled, hardening): the buffer parameter is the page's
/// fixed-size `&mut [u8; N]` (N = declared page size, mirroring the decode
/// side's `&[u8; N]`), never a caller-sized slice — a short buffer is a
/// compile error, not a runtime panic. Instanced setters validate the
/// index and return a typed error instead of silently ignoring it.
fn emit_setter(f: DecodedField<'_>, size: usize) -> Option<String> {
    if !f.setter_eligible || f.source.variants.is_some() {
        return None;
    }

    // Scalar (no instances, no variants, static offset).
    if let Some(pos) = f.scalar_setter_position() {
        if matches!(f.wire.ty, FieldType::Ascii | FieldType::Bytes) && f.wire.size_bytes.is_none() {
            return None;
        }
        let ty = effective_type(f.wire)?;
        let fname = RustNaming.field_name(&f.source.name);
        let body = encode_at(f.wire, pos);
        return Some(format!(
            "    pub fn set_{fname}(buf: &mut [u8; {size}], value: {ty}) {{\n        {body}\n    }}\n"
        ));
    }

    // Instanced: compact strided arithmetic when uniform, otherwise one match arm per index.
    if let Some(inst) = f.instances {
        let elem_ty = effective_type(f.wire)?;
        let fname = RustNaming.field_name(&f.source.name);
        let mut positions = Vec::with_capacity(inst.count() as usize);
        for i in inst.indices() {
            positions.push(f.instance_setter_position(i)?);
        }
        let uses_bit = uses_bit_offset(f.wire);
        if let Some(layout) = StridedLayout::infer(&positions, uses_bit) {
            let last = positions.len() - 1;
            let (lets, byte_ref, bit_ref) =
                layout.local_bindings("index", positions.len(), uses_bit);
            let body = encode_expr(f.wire, &byte_ref, &bit_ref);
            let mut arm_body = String::new();
            for stmt in lets {
                arm_body.push_str(&format!("                {stmt}\n"));
            }
            arm_body.push_str(&format!("                {body}\n"));
            arm_body.push_str("                Ok(())\n");
            return Some(format!(
                "    pub fn set_{fname}(buf: &mut [u8; {size}], index: usize, value: {elem_ty}) -> Result<(), openxcvr_core::supplied::SpanError> {{\n        match index {{\n            0..={last} => {{\n{arm_body}            }}\n            _ => Err(openxcvr_core::supplied::SpanError::InvalidIndex(index as i64)),\n        }}\n    }}\n"
            ));
        }
        let mut arms = String::new();
        for (idx, pos) in positions.into_iter().enumerate() {
            let body = encode_at(f.wire, pos);
            arms.push_str(&format!("            {idx} => {{ {body} Ok(()) }}\n"));
        }
        return Some(format!(
            "    pub fn set_{fname}(buf: &mut [u8; {size}], index: usize, value: {elem_ty}) -> Result<(), openxcvr_core::supplied::SpanError> {{\n        match index {{\n{arms}            _ => Err(openxcvr_core::supplied::SpanError::InvalidIndex(index as i64)),\n        }}\n    }}\n"
        ));
    }

    None
}

// ─── simple scalar (no instances) ────────────────────────────────────────────

fn simple_field_parts(
    f: DecodedField<'_>,
    emit_rev: Option<crate::ir::version::Rev>,
) -> Option<(String, String, String)> {
    if f.source.variants.is_some() {
        return None;
    }
    let pos = f.scalar_position()?;
    // ascii/bytes need size_bytes to be emitted
    if matches!(f.wire.ty, FieldType::Ascii | FieldType::Bytes) && f.wire.size_bytes.is_none() {
        return None;
    }
    let eff_type = effective_type(f.wire)?;
    let fname = RustNaming.field_name(&f.source.name);
    let decode = decode_at(f.wire, pos, emit_rev);
    Some((fname, eff_type, decode))
}

// ─── instanced field (instances: + offset_expr | fixed offset) ───────────────

/// Expands an instanced field to (field_name, type_str, array_init_expr).
/// Uniform strided layouts emit `std::array::from_fn` with compact arithmetic;
/// short or non-uniform layouts emit an explicit array literal.
/// Returns None if we can't handle it (e.g., variants or missing offset info).
fn instanced_field_parts(
    f: DecodedField<'_>,
    emit_rev: Option<crate::ir::version::Rev>,
) -> Option<(String, String, String)> {
    let inst = f.instances?;
    // Variants on instanced fields are not handled yet.
    if f.source.variants.is_some() {
        return None;
    }
    let eff_type = effective_type(f.wire)?;
    let fname = RustNaming.field_name(&f.source.name);
    let count = inst.count() as usize;

    // Compute (offset, bit_offset) for each index value; subtract page base
    // so buf indices are page-relative (0-based within the page slice).
    let mut positions: Vec<Position> = Vec::with_capacity(count);
    for i in inst.indices() {
        positions.push(f.instance_position(i).ok()?);
    }

    let uses_bit = uses_bit_offset(f.wire);
    let array_init = if let Some(layout) = StridedLayout::infer(&positions, uses_bit) {
        let var = if layout.uses_index(uses_bit) {
            "i"
        } else {
            "_i"
        };
        let (lets, byte_ref, bit_ref) = layout.local_bindings(var, count, uses_bit);
        let expr = decode_expr(f.wire, &byte_ref, &bit_ref, emit_rev);
        if lets.is_empty() {
            format!("std::array::from_fn(|{var}| {expr})")
        } else {
            let body = lets.join(" ");
            format!("std::array::from_fn(|{var}| {{ {body} {expr} }})")
        }
    } else {
        let elements: Vec<String> = positions
            .into_iter()
            .map(|pos| decode_at(f.wire, pos, emit_rev))
            .collect();
        format!("[{}]", elements.join(", "))
    };
    let array_type = format!("[{eff_type}; {count}]");
    Some((fname, array_type, array_init))
}

// ─── emitter ─────────────────────────────────────────────────────────────────
/// Emit the flat, rev-agnostic union page: every field the schema declares,
/// with enum fields decoding through the unqualified `Enum::from(..)`
/// (`from_rev`'s `emit_rev` is `None`).
pub fn emit_page(schema: &PageSchema) -> String {
    emit_page_inner(schema, Some(crate::ir::version::Rev::V5_3), None)
}

// Only these CMIS windows have a delivered classification surface. Methods
// describe every byte, including unknown bits and restrictive read effects;
// emitting a table does not grant read or write permission.
pub(super) fn has_read_classifications(id: &str, rev: crate::ir::version::Rev) -> bool {
    use crate::ir::version::Rev;
    rev != Rev::V3_0
        && (matches!(
            id,
            "CmisLowerMemory"
                | "CmisPage00hAdministrative"
                | "CmisPage01hAdvertising"
                | "CmisPage02hThresholds"
                | "CmisPage0ChModuleManagement"
                | "CmisPage10hLaneControl"
                | "CmisPage11hLaneStatus"
                | "CmisPage12hTunableLaser"
                | "CmisPage13hDiagnosticsControl"
                | "CmisPage14hDiagnosticsResults"
                | "CmisPage1ChNormalizedApplicationDescriptors"
        ) || (id == "CmisPage9FhCdbMessage" && rev == Rev::V5_3))
}

pub(super) fn emit_page_for_revision(schema: &PageSchema, rev: crate::ir::version::Rev) -> String {
    emit_page_inner(
        schema,
        Some(rev),
        // A per-revision page always decodes its enum fields through
        // `Enum::from_rev(rev_byte, ..)` — including the specializations
        // that do not emit read_classifications.
        Some(rev),
    )
}

fn emit_page_inner(
    schema: &PageSchema,
    read_revision: Option<crate::ir::version::Rev>,
    emit_rev: Option<crate::ir::version::Rev>,
) -> String {
    let mut out = String::new();
    out.push_str("// Generated by openxcvr-codegen. DO NOT EDIT.\n");
    out.push_str(&format!("// Source: {}\n", schema.id));
    out.push('\n');
    // Enum types referenced in this page live in sibling modules under the
    // same parent (typically `generated/`). Wildcard import pulls them all in.
    out.push_str("use super::*;\n");
    out.push('\n');

    let struct_name = RustNaming.type_name(&schema.id);
    // Subtract the normalized base from all flat field offsets so buffer indices
    // are page-relative (0-based within the per-page .bin slice).
    let page = DecodedPage::new(schema);
    let page_base = page.base;
    // Buffer size = the declared page size, not a derived max-flat-offset.
    let size = schema.size_bytes.unwrap_or(128) as usize;

    // Classify fields into: simple scalar, instanced, or skipped.
    #[derive(Debug)]
    enum FieldClass {
        Simple(String, String, String),    // name, type, decode
        Instanced(String, String, String), // name, type[], array_init
        Skipped,
    }

    let classified: Vec<(_, FieldClass)> = page
        .value_fields()
        .map(|f| {
            let cls = if let Some(parts) = simple_field_parts(f, emit_rev) {
                FieldClass::Simple(parts.0, parts.1, parts.2)
            } else if let Some(parts) = instanced_field_parts(f, emit_rev) {
                FieldClass::Instanced(parts.0, parts.1, parts.2)
            } else {
                FieldClass::Skipped
            };
            (f, cls)
        })
        .collect();

    let emittable: Vec<_> = classified
        .iter()
        .filter(|(_, c)| !matches!(c, FieldClass::Skipped))
        .collect();
    let skipped: Vec<_> = classified
        .iter()
        .filter(|(f, c)| {
            matches!(c, FieldClass::Skipped) && {
                // Only report fields that had *something* to emit but were blocked
                f.byte.recorded.is_some() || f.byte.expression.is_some()
            }
        })
        .collect();

    // Struct
    // Shared schema-recorded caveats live once on the struct (not repeated
    // per field); they only make sense where field documentation follows.
    if !emittable.is_empty() {
        out.push_str(&super::field_docs::struct_doc_lines());
    }
    out.push_str("#[derive(Debug, Clone)]\n");
    out.push_str(&format!("pub struct {struct_name} {{\n"));
    for (f, cls) in &emittable {
        match cls {
            FieldClass::Simple(name, ty, _) | FieldClass::Instanced(name, ty, _) => {
                // Schema-recorded rustdoc, from the same resolved PageField
                // that produced the declaration — selected fields only, so
                // skipped/filtered fields never leave dangling docs.
                out.push_str(&super::field_docs::field_doc_lines(f.source));
                out.push_str(&format!("    pub {name}: {ty},\n"));
            }
            FieldClass::Skipped => {}
        }
    }
    out.push_str("}\n\n");

    // decode() constructor
    let buf_param = if emittable.is_empty() { "_buf" } else { "buf" };
    out.push_str(&format!("impl {struct_name} {{\n"));
    out.push_str(&format!(
        "    pub fn decode({buf_param}: &[u8; {size}]) -> Self {{\n"
    ));
    out.push_str("        Self {\n");
    for (_, cls) in &emittable {
        match cls {
            FieldClass::Simple(name, _, decode) => {
                out.push_str(&format!("            {name}: {decode},\n"));
            }
            FieldClass::Instanced(name, _, array_init) => {
                out.push_str(&format!("            {name}: {array_init},\n"));
            }
            FieldClass::Skipped => {}
        }
    }
    out.push_str("        }\n");
    out.push_str("    }\n");
    // Supplied-range accessors on the pages used by identity/layout discovery.
    // Offsets are absolute EEPROM-window offsets, never scratch-page indices.
    if matches!(
        schema.id.as_str(),
        "CmisPage00hAdministrative"
            | "CmisLowerMemory"
            | "Sff8636LowerMemory"
            | "Sff8636Page00hUpperAdministrative"
            | "page_a0h_base_memory"
    ) {
        for (f, cls) in &emittable {
            if matches!(
                schema.id.as_str(),
                "CmisPage00hAdministrative"
                    | "Sff8636Page00hUpperAdministrative"
                    | "page_a0h_base_memory"
            ) && !matches!(
                f.source.name.as_str(),
                "vendor_name"
                    | "vendor_pn"
                    | "vendor_rev"
                    | "vendor_sn"
                    | "vendor_oui"
                    | "date_code"
                    | "date_code_year"
                    | "date_code_month"
                    | "date_code_day_of_month"
                    | "date_code_day"
                    | "date_code_lot_code"
                    | "sff8024_identifier_copy"
                    | "options"
            ) {
                continue;
            }
            if matches!(schema.id.as_str(), "CmisLowerMemory" | "Sff8636LowerMemory")
                && !matches!(f.source.name.as_str(), "memory_model" | "flat_memory")
                && !(schema.id == "CmisLowerMemory" && f.source.name == "module_state")
            {
                continue;
            }
            if schema.id == "page_a0h_base_memory"
                && f.instances.is_some()
                && f.source.name != "options"
            {
                continue;
            }
            match cls {
                FieldClass::Simple(name, ty, _) => {
                    let pos = f.scalar_position().unwrap();
                    let offset = pos.flat_byte;
                    let len = f.wire.payload_bytes();
                    // Supplied-range accessors keep the flat union decode
                    // (`Enum::from(..)`, `emit_rev` = None): they are the
                    // identity/layout discovery surface, not a per-revision
                    // view, and stay byte-identical here.
                    let decode = decode_at(f.wire, pos.at_slice_start(), None);
                    out.push_str(&format!("\n    pub const {upper}_RANGE: (usize, usize) = ({offset}, {len});\n    pub fn decode_{name}_supplied(bytes: &[u8], offset: usize) -> Result<{ty}, openxcvr_core::supplied::SpanError> {{\n        let buf = openxcvr_core::supplied::field_bytes(bytes, offset, {offset}, {len})?;\n        Ok({decode})\n    }}\n", upper = name.to_uppercase()));
                }
                FieldClass::Instanced(name, _, _) => {
                    let inst = f.instances.unwrap();
                    let ty = effective_type(f.wire).unwrap();
                    let mut arms = String::new();
                    for index in inst.indices() {
                        if f.source.name == "options" && index != 2 {
                            continue;
                        }
                        let pos = f.instance_position(index).unwrap();
                        let offset = pos.flat_byte;
                        let len = f.wire.payload_bytes();
                        // Flat union decode, as above: `emit_rev` = None.
                        let decode = decode_at(f.wire, pos.at_slice_start(), None);
                        arms.push_str(&format!("            {index} => {{ let buf = openxcvr_core::supplied::field_bytes(bytes, offset, {offset}, {len})?; Ok({decode}) }},\n"));
                    }
                    out.push_str(&format!("\n    pub fn decode_{name}_supplied(bytes: &[u8], offset: usize, index: i64) -> Result<{ty}, openxcvr_core::supplied::SpanError> {{\n        match index {{\n{arms}            _ => Err(openxcvr_core::supplied::SpanError::InvalidIndex(index)),\n        }}\n    }}\n"));
                }
                FieldClass::Skipped => {}
            }
        }
    }
    if let Some(revision) = read_revision.filter(|&rev| has_read_classifications(&schema.id, rev)) {
        out.push_str(&emit_read_classifications(schema, revision));
    }
    // encode: per-field setters for writable fields (read-modify-write for
    // bit-fields), the exact inverse of decode (spec D1).
    for f in page.value_fields() {
        if let Some(setter) = emit_setter(f, size) {
            out.push('\n');
            out.push_str(&setter);
        }
    }

    // checksum recompute: emit recompute_checksums() for every page that has
    // ≥1 sum8 checksum field.
    let chksum_fields: Vec<_> = page
        .value_fields()
        .filter_map(|f| {
            let offset = f.byte.recorded?;
            let (flat_start, flat_end) = f.source.checksum_region()?;
            Some((offset, flat_start, flat_end))
        })
        .collect();
    if !chksum_fields.is_empty() {
        out.push('\n');
        out.push_str(&format!(
            "    pub fn recompute_checksums(buf: &mut [u8; {size}]) {{\n"
        ));
        for (flat_offset, flat_start, flat_end) in &chksum_fields {
            // flat → page-relative. Validate at GENERATION time: a
            // covers_range dipping below page_base would emit syntactically
            // invalid Rust (negative index); one past `size` would panic at
            // runtime. Schema errors must fail here with a clear message.
            let chk_idx = *flat_offset as i64 - page_base;
            let cov_start = *flat_start as i64 - page_base;
            let cov_end = *flat_end as i64 - page_base;
            assert!(
                chk_idx >= 0
                    && chk_idx < size as i64
                    && cov_start >= 0
                    && cov_start <= cov_end
                    && cov_end < size as i64,
                "{}: checksum at flat {flat_offset} covering flat [{flat_start},{flat_end}] \
                 out of bounds for page_base {page_base}, size {size}",
                schema.id
            );
            out.push_str(&format!(
                "        buf[{chk_idx}] = buf[{cov_start}..={cov_end}].iter().fold(0u8, |a, b| a.wrapping_add(*b));\n"
            ));
        }
        out.push_str("    }\n");
    }

    out.push_str("}\n");

    if !skipped.is_empty() {
        out.push('\n');
        out.push_str(&format!(
            "// {} field(s) skipped (variants/composite/variable-length):\n",
            skipped.len()
        ));
        for (f, _) in &skipped {
            out.push_str(&format!("//   {}\n", f.source.name));
        }
    }

    out
}

/// Emit a bounded footprint at the requested revision, never from
/// the flat union's unresolved permission metadata. Aggregate *covered* masks
/// first; OR-ing each field's uncovered mask would incorrectly leave sibling
/// constituents uncovered. Restrictive effects/unknown assertions are unioned:
/// no field's None can erase another field's restriction.
fn emit_read_classifications(schema: &PageSchema, revision: crate::ir::version::Rev) -> String {
    use crate::ir::pages::{ChangeSourceMetadata, ReadEffectMetadata};
    use crate::ir::version::{applicable_revs, resolve_field_for_rev, Rev};

    #[derive(Clone, Default, PartialEq, Eq)]
    struct Byte {
        covered: u8,
        readable: u8,
        unknown: u8,
        write_only: u8,
        effects: Vec<&'static str>,
        dynamic: bool,
    }
    let base = page_base(schema);
    let size = schema.size_bytes.unwrap_or(128) as usize;
    let mut table = vec![Byte::default(); size];
    for field in &schema.fields {
        if !applicable_revs(field, Rev::CMIS_ALL).contains(&revision) {
            continue;
        }
        let resolved = resolve_field_for_rev(field, revision);
        // Invalid/unresolvable addressing is a schema generation error, not
        // permission to silently drop a restrictive field from the table.
        let masks = resolved.read_effect_masks().unwrap_or_else(|error| {
            panic!("{}: cannot classify {}: {error}", schema.id, field.name)
        });
        for masks in masks {
            let index = i64::from(masks.offset) - base;
            assert!(
                index >= 0 && index < size as i64,
                "{}: classification offset {} outside page",
                schema.id,
                masks.offset
            );
            let byte = &mut table[index as usize];
            byte.covered |= masks.covered;
            byte.unknown |= masks.unknown;
            // Legacy readable flags may contradict the canonical permission.
            // Preserve the disagreement, never upgrade it to qualified None.
            if resolved
                .access
                .is_some_and(|access| access.is_readable() == Some(true))
                && resolved
                    .flags
                    .as_ref()
                    .is_some_and(|flags| flags.is_readable == Some(false))
            {
                byte.unknown |= masks.covered;
            }
            byte.write_only |= masks.write_only;
            byte.dynamic |= resolved.change_source() != Some(ChangeSourceMetadata::Static);
            for (effect, mask) in masks.known {
                if mask == 0 {
                    continue;
                }
                // A byte-scoped restrictive effect is physical-byte evidence,
                // including reserved constituents (e.g. CMIS 5.3 Table 8-3 COR).
                // None masks remain field-scoped, and explicit sibling unknown
                // or write-only assertions above are never erased by this union.
                byte.covered |= mask;
                byte.readable |= mask;
                let effect = match effect {
                    ReadEffectMetadata::None => "None",
                    ReadEffectMetadata::ClearOnRead => "ClearOnRead",
                    ReadEffectMetadata::AcknowledgeStartupInterrupt => {
                        "AcknowledgeStartupInterrupt"
                    }
                    ReadEffectMetadata::Unknown | ReadEffectMetadata::WriteOnly => {
                        unreachable!("known effect mask")
                    }
                };
                if !byte.effects.contains(&effect) {
                    byte.effects.push(effect);
                }
            }
        }
    }
    for byte in &mut table {
        // Deterministic set order, independent of source field ordering.
        byte.effects.sort_by_key(|effect| match *effect {
            "None" => 0,
            "ClearOnRead" => 1,
            _ => 2,
        });
    }
    let mut output = format!(
        "\n    /// CMIS {} per-byte classification, generated from access and read-effect metadata.\n    /// Indices are page-relative; missing/unknown assertions never qualify as None.\n    /// Unknown change-source metadata is conservatively dynamic (not cache-static).\n    pub fn read_classifications() -> [openxcvr_core::types::management::ByteClassification; {size}] {{\n        use openxcvr_core::types::management::{{ByteClassification, ChangeSource, ReadEffect}};\n        std::array::from_fn(|index| match index {{\n", revision.as_str()
    );
    let mut start = 0;
    while start < size {
        let mut end = start + 1;
        while end < size && table[end] == table[start] {
            end += 1;
        }
        let byte = &table[start];
        let effects = byte
            .effects
            .iter()
            .map(|effect| format!("ReadEffect::{effect}"))
            .collect::<Vec<_>>()
            .join(", ");
        let constructor = format!("ByteClassification::from_masks({:#04x}, {:#04x}, {:#04x}, {:#04x}, &[{}], ChangeSource::{})",
            byte.readable, byte.unknown, !byte.covered, byte.write_only,
            effects, if byte.dynamic { "Dynamic" } else { "Static" });
        // Compress only runs of three or more; each index still has one table entry.
        if end - start >= 3 {
            output.push_str(&format!(
                "            {start}..={} => {constructor},\n",
                end - 1
            ));
        } else {
            for index in start..end {
                output.push_str(&format!("            {index} => {constructor},\n"));
            }
        }
        start = end;
    }
    output.push_str("            _ => unreachable!(\"array index\"),\n        })\n    }\n");
    output
}

/// True when any field in `page` carries version metadata (`since`, `until`,
/// `changed_in`, `renamed_from`, or `aliased_to`) and the page therefore gets
/// per-revision specialisations.
pub fn is_versioned(page: &PageSchema) -> bool {
    page.is_versioned()
}

/// Emit one page. Every page gets the flat, rev-agnostic file in `out_dir/`
/// (the union of all fields, for consumers that are not rev-threaded). A
/// versioned page additionally gets one filtered file per revision of the
/// family domain its `spec.id` names (CMIS for spec-less union runs), under
/// `out_dir/v{rev}/`, produced by `per_rev::emit_page_per_rev`.
pub fn emit_page_dispatched(page: &PageSchema, out_dir: &Path) -> std::io::Result<()> {
    let family_revs =
        crate::ir::version::family_revs_for_spec(page.spec.as_ref().map(|s| s.id.as_str()));
    std::fs::create_dir_all(out_dir)?;
    std::fs::write(out_dir.join(format!("{}.rs", page.id)), emit_page(page))?;
    if !is_versioned(page) {
        return Ok(());
    }
    for rev in family_revs {
        let body = crate::emitters::rust::per_rev::emit_page_per_rev(page, *rev);
        let dir = out_dir.join(format!("v{}", rev.dirname()));
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(format!("{}.rs", page.id)), body)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::pages::PageField;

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

    fn schema(id: &str, page_address: &str, size_bytes: u32, fields: Vec<PageField>) -> PageSchema {
        PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".to_string(),
            kind: "page".to_string(),
            id: id.to_string(),
            title: id.to_string(),
            page_address: page_address.to_string(),
            checked_c: false,
            size_bytes: Some(size_bytes),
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
    fn cdb_read_qualification_is_since_53_and_comes_from_source() {
        use crate::ir::version::Rev;
        let source: PageSchema = serde_norway::from_str(include_str!(
            "../../../../../schemas/cmis/page-9fh-cdb-message.yaml"
        ))
        .unwrap();
        let qualified = emit_page_for_revision(&source, Rev::V5_3);
        assert!(qualified.contains("pub fn read_classifications()"));
        assert!(qualified.contains("0xff, 0x00, 0x00, 0x00, &[ReadEffect::None]"));
        // The 9Fh read-classification surface is a hand-qualified delivery:
        // the evidence is cited to the 05.3 PDF, so 5.4 stays outside the
        // emit gate (fail closed) even though the 5.3 `changed_in`
        // annotation resolves forward at the table level. Extending the
        // qualification to 5.4 requires re-verifying the read-effect
        // citations against the 05.4 PDF first.
        assert!(
            !emit_page_for_revision(&source, Rev::V5_4).contains("pub fn read_classifications()")
        );
        for revision in Rev::CMIS_ALL.iter().copied().filter(|r| *r < Rev::V5_3) {
            assert!(!emit_page_for_revision(&source, revision)
                .contains("pub fn read_classifications()"));
            // Even direct table generation must not infer earlier-revision
            // evidence from the 5.3-only changed_in annotation.
            assert!(!emit_read_classifications(&source, revision).contains("ReadEffect::None"));
        }
    }

    #[test]
    fn byte_scoped_cor_covers_reserved_bits_without_inventing_none() {
        let source: PageSchema = serde_norway::from_str("schema: openxcvr.page.v2\nkind: page\nid: CmisLowerMemory\ntitle: Synthetic\npage_address: lower\nsize_bytes: 128\nfields:\n  - { name: flag, offset: 8, type: bool, bit_offset: 6, access: ro_cor, read_effect_scope: byte }\n").unwrap();
        let output = emit_read_classifications(&source, crate::ir::version::Rev::V5_3);
        assert!(output.contains("8 => ByteClassification::from_masks(0xff, 0x00, 0x00, 0x00, &[ReadEffect::ClearOnRead], ChangeSource::Dynamic)"), "{output}");
        assert!(!output.contains("ReadEffect::None"));
    }

    #[test]
    fn lower_cdb_qualification_is_edition_bound() {
        use crate::ir::{
            pages::{ReadEffectMetadata, ReadEffectScope},
            version::{resolve_field_for_rev, Rev},
        };
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/cmis");
        let source =
            crate::parser::pages::load_page_schema(&root.join("lower-memory.yaml")).unwrap();
        let flag = source
            .fields
            .iter()
            .find(|f| f.name == "module_state_changed_flag")
            .unwrap();
        let status = source
            .fields
            .iter()
            .find(|f| f.name == "cdb_status_1")
            .unwrap();
        for &revision in Rev::CMIS_ALL {
            let resolved_flag = resolve_field_for_rev(flag, revision);
            if revision >= Rev::V5_3 {
                assert_eq!(
                    resolved_flag.metadata.read_effect,
                    Some(ReadEffectMetadata::ClearOnRead)
                );
                assert_eq!(
                    resolved_flag.metadata.read_effect_scope,
                    Some(ReadEffectScope::Byte)
                );
                let citation = format!("{:?}", resolved_flag.metadata.read_effect_provenance);
                for required in ["OIF-CMIS-05.3", "Table 8-3", "138", "146"] {
                    assert!(citation.contains(required), "{citation}");
                }
            } else {
                assert_eq!(resolved_flag.metadata.read_effect, None);
                assert_eq!(resolved_flag.metadata.read_effect_scope, None);
                assert_eq!(resolved_flag.metadata.read_effect_provenance, None);
            }
            let resolved_status = resolve_field_for_rev(status, revision);
            let (edition, page) = match revision {
                Rev::V5_0 => ("CMIS5p0_Third_Party_Spec", "115"),
                Rev::V5_1 => ("CMIS5p1_Third_Party_Spec", "131"),
                Rev::V5_2 => ("OIF-CMIS-05.2", "134"),
                Rev::V5_3 => ("OIF-CMIS-05.3", "151"),
                Rev::V5_4 => ("OIF-CMIS-05.4", "177"),
                _ => {
                    assert_eq!(resolved_status.metadata.read_effect, None);
                    assert_eq!(resolved_status.metadata.read_effect_provenance, None);
                    continue;
                }
            };
            assert_eq!(
                resolved_status.metadata.read_effect,
                Some(ReadEffectMetadata::None)
            );
            let citation = format!("{:?}", resolved_status.metadata.read_effect_provenance);
            assert!(
                citation.contains(edition) && citation.contains(page),
                "{citation}"
            );
        }
        let cdb = crate::parser::pages::load_page_schema(&root.join("page-9fh-cdb-message.yaml"))
            .unwrap();
        for &revision in Rev::CMIS_ALL {
            if revision < Rev::V5_3 {
                assert!(!emit_page_for_revision(&cdb, revision)
                    .contains("pub fn read_classifications()"));
                assert!(!emit_read_classifications(&cdb, revision).contains("ReadEffect::None"));
            }
        }
    }

    #[test]
    fn full_256_byte_page_spans_both_halves() {
        let out = emit_page(&schema(
            "Sff8472A0hMemory",
            "A0h",
            256,
            vec![field("lower_half", 0), field("upper_half", 200)],
        ));
        assert!(
            out.contains("pub fn decode(buf: &[u8; 256]) -> Self"),
            "{out}"
        );
        assert!(out.contains("lower_half: buf[0],"), "{out}");
        assert!(out.contains("upper_half: buf[200],"), "{out}");
    }

    #[test]
    fn upper_128_byte_page_at_a0h_address_uses_page_relative_base() {
        // Regression: CMIS pages can live at the A0h *address* while remaining
        // 128-byte upper pages (flat offsets 128..=255). The page base must be
        // derived from size_bytes, not hardcoded per address — otherwise a
        // field at flat 128 decodes from buf[128] in a 128-byte buffer.
        let out = emit_page(&schema(
            "CmisPageA0hCdbEplSegment1",
            "A0h",
            128,
            vec![field("epl_segment_1", 128)],
        ));
        assert!(
            out.contains("pub fn decode(buf: &[u8; 128]) -> Self"),
            "{out}"
        );
        assert!(out.contains("epl_segment_1: buf[0],"), "{out}");
        assert!(!out.contains("buf[128]"), "{out}");
    }

    #[test]
    fn strided_packed_bools_emit_compact_from_fn_and_range_setter() {
        use crate::ir::pages::{Access, InstancesDesc};
        let mut mask = field("high_alarm_tc_mask", 0);
        mask.offset = None;
        mask.offset_expr = Some("128 + (vdm_instance - 1) / 2".to_string());
        mask.bit_offset_expr = Some("((vdm_instance - 1) % 2) * 4 + 1".to_string());
        mask.ty = FieldType::Bool;
        mask.bit_width = Some(1);
        mask.size_bytes = None;
        mask.access = Some(Access::Rw);
        mask.instances = Some(InstancesDesc {
            index: "vdm_instance".to_string(),
            start: 1,
            end: 256,
        });
        let out = emit_page(&schema("CmisPage2DhVdmMasks", "2Dh", 128, vec![mask]));
        assert!(out.contains("std::array::from_fn(|i|"), "{out}");
        assert!(out.contains("let byte = i / 2;"), "{out}");
        assert!(out.contains("let bit = 1 + (i % 2) * 4;"), "{out}");
        assert!(out.contains("0..=255 =>"), "{out}");
        assert!(
            out.contains(
                "_ => Err(openxcvr_core::supplied::SpanError::InvalidIndex(index as i64))"
            ),
            "{out}"
        );
        assert!(
            out.lines().count() < 80,
            "expected compact strided page, got {} lines:\n{out}",
            out.lines().count()
        );
    }

    #[test]
    fn strided_descending_bits_and_multibyte_emit_compact_arithmetic() {
        use crate::ir::pages::{Access, InstancesDesc};
        let mut desc_bits = field("sff_flag", 0);
        desc_bits.offset = None;
        desc_bits.offset_expr = Some("128 + (param - 1) / 2".to_string());
        desc_bits.bit_offset_expr = Some("4 * (1 - ((param - 1) % 2)) + 3".to_string());
        desc_bits.ty = FieldType::Bool;
        desc_bits.bit_width = Some(1);
        desc_bits.size_bytes = None;
        desc_bits.access = Some(Access::Rw);
        desc_bits.instances = Some(InstancesDesc {
            index: "param".to_string(),
            start: 1,
            end: 24,
        });

        let mut words = field("sample_word", 0);
        words.offset = None;
        words.offset_expr = Some("152 + 2 * (param - 1)".to_string());
        words.ty = FieldType::U16Be;
        words.size_bytes = Some(2);
        words.access = Some(Access::Rw);
        words.instances = Some(InstancesDesc {
            index: "param".to_string(),
            start: 1,
            end: 8,
        });

        let out = emit_page(&schema("SffStrided", "20h", 128, vec![desc_bits, words]));
        assert!(out.contains("let bit = 7 - (i % 2) * 4;"), "{out}");
        assert!(out.contains("let bit = 7 - (index % 2) * 4;"), "{out}");
        assert!(out.contains("let byte = 24 + i * 2;"), "{out}");
        assert!(
            out.contains("u16::from_be_bytes([buf[byte], buf[byte + 1]])"),
            "{out}"
        );
        assert!(
            out.contains("buf[byte..byte + 2].copy_from_slice(&value.to_be_bytes());"),
            "{out}"
        );
    }
}
