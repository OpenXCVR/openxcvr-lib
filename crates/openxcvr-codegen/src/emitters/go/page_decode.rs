use crate::ir::decoded_page::{Endian, LoweredWireKind, Position, WireShape};

pub(super) fn go_type(kind: LoweredWireKind) -> &'static str {
    match kind {
        LoweredWireKind::Bool => "bool",
        LoweredWireKind::Int {
            size: 4,
            signed: false,
            ..
        } => "uint32",
        LoweredWireKind::Int { size: 8, .. } => "uint64",
        LoweredWireKind::BitmapBytes { size } if size >= 4 => "uint64",
        LoweredWireKind::BitSlice { .. }
        | LoweredWireKind::Int { .. }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { .. }
        | LoweredWireKind::BitmapBytes { .. } => "int",
        LoweredWireKind::Ascii { .. } => "string",
        LoweredWireKind::Bytes { .. } => "[]byte",
    }
}

pub(super) fn needs_binary(kind: LoweredWireKind, emits_setter: bool) -> bool {
    matches!(
        kind,
        LoweredWireKind::Int {
            size: 2 | 4 | 8,
            ..
        } | LoweredWireKind::Raw16Be { .. }
            | LoweredWireKind::EnumRef { size: 2 }
            | LoweredWireKind::BitmapBytes { size: 2 | 4 }
    ) || (matches!(kind, LoweredWireKind::BitmapBytes { size: 8 }) && emits_setter)
}

pub(super) fn decode_scalar_go(f: WireShape<'_>, pos: Position) -> String {
    let op = f.lower_op(pos);
    let o = op.byte;
    let bit_offset = op.bit;

    match op.kind {
        LoweredWireKind::Bool => format!("(buf[{o}]>>{bit_offset})&0x1 != 0"),
        LoweredWireKind::BitSlice { mask, .. } => {
            if bit_offset == 0 {
                format!("int(buf[{o}] & 0x{mask:X})")
            } else {
                format!("int((buf[{o}] >> {bit_offset}) & 0x{mask:X})")
            }
        }
        LoweredWireKind::Int {
            size: 1,
            signed: false,
            ..
        }
        | LoweredWireKind::EnumRef { size: 1 }
        | LoweredWireKind::BitmapBytes { size: 1 } => format!("int(buf[{o}])"),
        LoweredWireKind::Int {
            size: 1,
            signed: true,
            ..
        } => format!("int(int8(buf[{o}]))"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { size: 2 }
        | LoweredWireKind::BitmapBytes { size: 2 } => {
            format!("int(binary.BigEndian.Uint16(buf[{o}:{}]))", o + 2)
        }
        LoweredWireKind::Int {
            size: 2,
            signed: true,
            endian: Endian::Big,
        } => format!("int(int16(binary.BigEndian.Uint16(buf[{o}:{}])))", o + 2),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Little,
        } => format!("int(binary.LittleEndian.Uint16(buf[{o}:{}]))", o + 2),
        LoweredWireKind::Int {
            size: 4,
            signed: false,
            endian: Endian::Big,
        } => format!("binary.BigEndian.Uint32(buf[{o}:{}])", o + 4),
        LoweredWireKind::Int {
            size: 4,
            signed: true,
            endian: Endian::Big,
        } => format!("int(int32(binary.BigEndian.Uint32(buf[{o}:{}])))", o + 4),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Little,
        } => format!("binary.LittleEndian.Uint64(buf[{o}:{}])", o + 8),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Big,
        } => format!("binary.BigEndian.Uint64(buf[{o}:{}])", o + 8),
        LoweredWireKind::BitmapBytes { size: 4 } => {
            format!("uint64(binary.BigEndian.Uint32(buf[{o}:{}]))", o + 4)
        }
        LoweredWireKind::BitmapBytes { size } => be_int_expr(o, size, go_type(op.kind)),
        LoweredWireKind::Ascii { size } => {
            let end = o + size;
            format!("strings.TrimRight(string(buf[{o}:{end}]), \" \")")
        }
        LoweredWireKind::Bytes { size, .. } => {
            let end = o + size;
            format!("append([]byte(nil), buf[{o}:{end}]...)")
        }
        _ => unreachable!("unexpected lowered wire kind: {:?}", op.kind),
    }
}

fn be_int_expr(offset: usize, size: usize, ty: &str) -> String {
    let terms: Vec<String> = (0..size)
        .map(|i| {
            let shift = (size - i - 1) * 8;
            if shift == 0 {
                format!("{ty}(buf[{}])", offset + i)
            } else {
                format!("{ty}(buf[{}])<<{}", offset + i, shift)
            }
        })
        .collect();
    terms.join(" | ")
}
