use crate::ir::decoded_page::{Endian, LoweredWireKind, Position, WireShape};

pub(super) fn php_type(f: WireShape<'_>) -> &'static str {
    match f.wire_kind(false) {
        LoweredWireKind::Bool => "bool",
        // PHP has no unsigned 64-bit integer and no core big-integer type.
        // A decimal string carries every value in [0, 2^64-1] exactly.
        LoweredWireKind::Int { size: 8, .. }
        | LoweredWireKind::Ascii { .. }
        | LoweredWireKind::Bytes { .. } => "string",
        LoweredWireKind::BitSlice { .. }
        | LoweredWireKind::Int { .. }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { .. }
        | LoweredWireKind::BitmapBytes { .. } => "int",
    }
}

pub(super) fn decode_scalar_php(f: WireShape<'_>, pos: Position) -> String {
    let op = f.lower_op(pos);
    let o = op.byte;
    let bit_offset = op.bit;

    match op.kind {
        LoweredWireKind::Bool => format!("(bool) ((ord($buf[{o}]) >> {bit_offset}) & 0x1)"),
        LoweredWireKind::BitSlice { mask, .. } => {
            if bit_offset == 0 {
                format!("ord($buf[{o}]) & 0x{mask:X}")
            } else {
                format!("(ord($buf[{o}]) >> {bit_offset}) & 0x{mask:X}")
            }
        }
        LoweredWireKind::Int {
            size: 1,
            signed: false,
            ..
        }
        | LoweredWireKind::EnumRef { size: 1 }
        | LoweredWireKind::BitmapBytes { size: 1 } => format!("ord($buf[{o}])"),
        LoweredWireKind::Int {
            size: 1,
            signed: true,
            ..
        } => format!("(ord($buf[{o}]) >= 128 ? ord($buf[{o}]) - 256 : ord($buf[{o}]))"),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { size: 2 }
        | LoweredWireKind::BitmapBytes { size: 2 } => {
            format!("unpack('n', substr($buf, {o}, 2))[1]")
        }
        LoweredWireKind::Int {
            size: 2,
            signed: true,
            endian: Endian::Big,
        } => format!(
            "($tmp{o} = unpack('n', substr($buf, {o}, 2))[1]) >= 32768 ? $tmp{o} - 65536 : $tmp{o}"
        ),
        LoweredWireKind::Int {
            size: 2,
            signed: false,
            endian: Endian::Little,
        } => format!("unpack('v', substr($buf, {o}, 2))[1]"),
        LoweredWireKind::Int {
            size: 4,
            signed: false,
            endian: Endian::Big,
        }
        | LoweredWireKind::BitmapBytes { size: 4 } => {
            format!("unpack('N', substr($buf, {o}, 4))[1]")
        }
        LoweredWireKind::Int {
            size: 4,
            signed: true,
            endian: Endian::Big,
        } => format!(
            "($tmp{o} = unpack('N', substr($buf, {o}, 4))[1]) >= 2147483648 ? $tmp{o} - 4294967296 : $tmp{o}"
        ),
        // On 64-bit PHP, unpack of a value >= 2^63 yields a negative int.
        // sprintf('%u') prints that bit pattern as an unsigned decimal string.
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Little,
        } => format!("sprintf('%u', unpack('P', substr($buf, {o}, 8))[1])"),
        LoweredWireKind::Int {
            size: 8,
            signed: false,
            endian: Endian::Big,
        } => format!("sprintf('%u', unpack('J', substr($buf, {o}, 8))[1])"),
        LoweredWireKind::BitmapBytes { size: 8 } => {
            format!("unpack('J', substr($buf, {o}, 8))[1]")
        }
        LoweredWireKind::BitmapBytes { size } => be_int_expr(o, size),
        LoweredWireKind::Ascii { size } => format!("rtrim(substr($buf, {o}, {size}), \" \")"),
        LoweredWireKind::Bytes { size, .. } => format!("substr($buf, {o}, {size})"),
        _ => unreachable!("unexpected lowered wire kind: {:?}", op.kind),
    }
}

fn be_int_expr(offset: usize, size: usize) -> String {
    let terms: Vec<String> = (0..size)
        .map(|i| {
            let shift = (size - i - 1) * 8;
            if shift == 0 {
                format!("ord($buf[{}])", offset + i)
            } else {
                format!("ord($buf[{}]) << {}", offset + i, shift)
            }
        })
        .collect();
    terms.join(" | ")
}
