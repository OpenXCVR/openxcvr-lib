use crate::ir::decoded_page::{
    DecodedField, DecodedPage, Endian, LoweredWireKind, Position, WireShape,
};
use crate::ir::naming::{NamingPolicy, PhpNaming};
#[cfg(test)]
use crate::ir::pages::InstancesDesc;
use crate::ir::pages::PageSchema;

#[path = "page_decode.rs"]
mod page_decode;
use page_decode::{decode_scalar_php, php_type};

struct FieldEmit {
    name: String,
    ty: String,
    init: String,
}

fn emit_scalar_field(f: DecodedField<'_>) -> Option<FieldEmit> {
    let pos = f.scalar_read_position()?;
    let php = php_type(f.wire);
    let name = PhpNaming.field_name(&f.source.name);
    let init = decode_scalar_php(f.wire, pos);

    Some(FieldEmit {
        name,
        ty: php.to_string(),
        init,
    })
}

fn emit_instanced_field(f: DecodedField<'_>) -> Option<FieldEmit> {
    let positions = f.instance_read_positions()?;
    let elems: Vec<String> = positions
        .into_iter()
        .map(|pos| decode_scalar_php(f.wire, pos))
        .collect();

    Some(FieldEmit {
        name: PhpNaming.field_name(&f.source.name),
        ty: "array".to_string(),
        init: format!("[{}]", elems.join(", ")),
    })
}

/// Decimal-string u64 to exactly 8 bytes, no bcmath/gmp. Rejects a non-digit
/// string and any value above 18446744073709551615. `\A`/`\z` match the whole
/// subject; PCRE `$` also matches before a final newline, so `"5\n"` would
/// otherwise pass and the division loop would encode a different value.
fn encode_u64_php(o: usize, le: bool) -> String {
    let reverse = if le {
        "\n        $raw = strrev($raw);"
    } else {
        ""
    };
    format!(
        r#"if (!preg_match('/\A[0-9]+\z/', $value)) {{
        throw new \InvalidArgumentException('u64 must be a decimal digit string');
        }}
        $digits = ltrim($value, '0');
        if ($digits === '') {{ $digits = '0'; }}
        if (strlen($digits) > 20 || (strlen($digits) === 20 && strcmp($digits, '18446744073709551615') > 0)) {{
        throw new \InvalidArgumentException('u64 out of range: ' . $value);
        }}
        $be = array_fill(0, 8, 0);
        for ($i = 7; $i >= 0; $i--) {{
        $rem = 0;
        $next = '';
        $len = strlen($digits);
        for ($j = 0; $j < $len; $j++) {{
        $acc = $rem * 10 + (ord($digits[$j]) - 48);
        $q = intdiv($acc, 256);
        $rem = $acc % 256;
        if ($next !== '' || $q !== 0) {{ $next .= chr(48 + $q); }}
        }}
        $be[$i] = $rem;
        $digits = ($next === '') ? '0' : $next;
        }}
        if ($digits !== '0') {{
        throw new \InvalidArgumentException('u64 out of range: ' . $value);
        }}
        $raw = chr($be[0]) . chr($be[1]) . chr($be[2]) . chr($be[3]) . chr($be[4]) . chr($be[5]) . chr($be[6]) . chr($be[7]);{reverse}
        $buf = substr_replace($buf, $raw, {o}, 8);"#
    )
}

/// PHP encode statement — inverse of `decode_scalar_php` — mutating `$buf`
/// (passed by reference). Sub-byte fields use read-modify-write.
fn encode_scalar_php(f: WireShape<'_>, pos: Position) -> String {
    let op = f.lower_op(pos);
    let o = op.byte;
    let bo = op.bit;
    match op.kind {
        LoweredWireKind::Bool => format!(
            "$buf[{o}] = chr(((ord($buf[{o}]) & ~(1 << {bo})) | (((int) $value) << {bo})) & 0xFF);"
        ),
        LoweredWireKind::BitSlice { mask, .. } => format!(
            "$buf[{o}] = chr(((ord($buf[{o}]) & ~(0x{mask:X} << {bo})) | (($value & 0x{mask:X}) << {bo})) & 0xFF);"
        ),
        LoweredWireKind::Int { size: 1, .. }
        | LoweredWireKind::EnumRef { size: 1 }
        | LoweredWireKind::BitmapBytes { size: 1 } => format!("$buf[{o}] = chr($value & 0xFF);"),
        LoweredWireKind::Int {
            size: 2,
            endian: Endian::Big,
            ..
        }
        | LoweredWireKind::Raw16Be { .. }
        | LoweredWireKind::EnumRef { size: 2 }
        | LoweredWireKind::BitmapBytes { size: 2 } => {
            format!("$buf = substr_replace($buf, pack('n', $value & 0xFFFF), {o}, 2);")
        }
        LoweredWireKind::Int {
            size: 2,
            endian: Endian::Little,
            ..
        } => format!("$buf = substr_replace($buf, pack('v', $value & 0xFFFF), {o}, 2);"),
        LoweredWireKind::Int {
            size: 4,
            endian: Endian::Big,
            ..
        }
        | LoweredWireKind::BitmapBytes { size: 4 } => {
            format!("$buf = substr_replace($buf, pack('N', $value & 0xFFFFFFFF), {o}, 4);")
        }
        LoweredWireKind::Int {
            size: 8,
            endian: Endian::Little,
            ..
        } => encode_u64_php(o, true),
        LoweredWireKind::Int {
            size: 8,
            endian: Endian::Big,
            ..
        } => encode_u64_php(o, false),
        LoweredWireKind::BitmapBytes { size: 8 } => {
            format!("$buf = substr_replace($buf, pack('J', $value), {o}, 8);")
        }
        LoweredWireKind::BitmapBytes { size } => format!(
            "for ($i = 0; $i < {size}; $i++) {{ $buf[{o} + $i] = chr(($value >> (({size} - 1 - $i) * 8)) & 0xFF); }}"
        ),
        LoweredWireKind::Ascii { size } => format!(
            "$buf = substr_replace($buf, str_pad(substr($value, 0, {size}), {size}), {o}, {size});"
        ),
        LoweredWireKind::Bytes { size, .. } => format!(
            "$buf = substr_replace($buf, str_pad(substr($value, 0, {size}), {size}, \"\\0\"), {o}, {size});"
        ),
        _ => unreachable!("unexpected lowered wire kind: {:?}", op.kind),
    }
}

/// Emit a `set<Field>` static method for a writable scalar field.
fn emit_setter_php(f: DecodedField<'_>) -> Option<String> {
    if !f.setter_eligible || !f.has_known_byte_extent() {
        return None;
    }
    let php = php_type(f.wire);
    let method = PhpNaming.enum_variant(&f.source.name); // PascalCase

    // Scalar.
    if let Some(pos) = f.scalar_setter_position() {
        let body = encode_scalar_php(f.wire, pos);
        return Some(format!(
            "\n    public static function set{method}(string &$buf, {php} $value): void\n    {{\n        {body}\n    }}\n"
        ));
    }

    // Instanced: switch on $index.
    if let Some(positions) = f.instance_setter_positions() {
        let mut arms = String::new();
        for (n, pos) in positions.into_iter().enumerate() {
            arms.push_str(&format!(
                "            case {n}:\n                {}\n                break;\n",
                encode_scalar_php(f.wire, pos)
            ));
        }
        return Some(format!(
            "\n    public static function set{method}(string &$buf, int $index, {php} $value): void\n    {{\n        switch ($index) {{\n{arms}        }}\n    }}\n"
        ));
    }
    None
}

pub fn emit_page(schema: &PageSchema) -> String {
    let page = DecodedPage::new(schema);
    let type_name = PhpNaming.type_name(&schema.id);
    let min_size = page.min_size();

    let mut fields: Vec<FieldEmit> = Vec::new();

    for f in page.value_fields() {
        let emit = if f.instances.is_some() {
            emit_instanced_field(f)
        } else {
            emit_scalar_field(f)
        };
        if let Some(emit) = emit {
            fields.push(emit);
        } else {
            panic!("{}: cannot emit field {}", schema.id, f.source.name);
        }
    }

    // Build the decode() body assignments
    let decode_args: String = fields
        .iter()
        .map(|fe| format!("            {}: {},\n", fe.name, fe.init))
        .collect();

    // Build the __construct() parameters
    let construct_params: String = if fields.is_empty() {
        "        // no fields decoded at current scope\n".to_string()
    } else {
        fields
            .iter()
            .map(|fe| format!("        public readonly {} ${},\n", fe.ty, fe.name))
            .collect()
    };

    // encode: per-field setters for writable fields (RMW for bit-fields).
    let setters: String = page.value_fields().filter_map(emit_setter_php).collect();

    // checksum recompute: emit recomputeChecksums() for sum8 checksum fields.
    let checksums = page.checksum_plan();
    let recompute_checksums = if checksums.is_empty() {
        String::new()
    } else {
        let mut body = String::new();
        for entry in &checksums.entries {
            body.push_str(&format!(
                "        $sum = 0;\n        for ($i = {}; $i <= {}; $i++) {{ $sum = ($sum + ord($buf[$i])) & 0xFF; }}\n        $buf[{}] = chr($sum);\n",
                entry.start_idx, entry.end_idx, entry.target_idx
            ));
        }
        format!(
            "\n    public static function recomputeChecksums(string &$buf): void\n    {{\n{body}    }}\n",
        )
    };

    format!(
        concat!(
            "<?php\n",
            "// Generated by openxcvr-codegen. DO NOT EDIT.\n",
            "declare(strict_types=1);\n",
            "namespace Openxcvr\\Generated;\n",
            "\n",
            "readonly class {type_name}\n",
            "{{\n",
            "    public static function decode(string $buf): self\n",
            "    {{\n",
            "        if (strlen($buf) < {min_size}) {{\n",
            "            throw new \\InvalidArgumentException(\n",
            "                '{type_name}::decode requires {min_size} bytes, got ' . strlen($buf)\n",
            "            );\n",
            "        }}\n",
            "        return new self(\n",
            "{decode_args}",
            "        );\n",
            "    }}\n",
            "{setters}",
            "{recompute_checksums}",
            "\n",
            "    public function __construct(\n",
            "{construct_params}",
            "    ) {{}}\n",
            "}}\n",
        ),
        type_name = type_name,
        min_size = min_size,
        decode_args = decode_args,
        setters = setters,
        recompute_checksums = recompute_checksums,
        construct_params = construct_params,
    )
}

#[cfg(test)]
#[path = "pages_tests.rs"]
mod pages_tests;
