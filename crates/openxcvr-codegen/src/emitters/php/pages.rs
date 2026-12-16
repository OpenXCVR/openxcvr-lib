use crate::ir::decoded_page::{DecodedField, DecodedPage, InstanceLoop, Position, WireShape};
use crate::ir::naming::{NamingPolicy, PhpNaming};
#[cfg(test)]
use crate::ir::pages::InstancesDesc;
use crate::ir::pages::{FieldType, PageSchema};

#[path = "page_decode.rs"]
mod page_decode;
use page_decode::{decode_scalar_php, php_type};

struct FieldEmit {
    name: String,
    ty: String,
    init: String,
}

fn emit_scalar_field(f: DecodedField<'_>) -> Option<FieldEmit> {
    // Skip fields without static offset or with instancing / variants
    let pos = f.scalar_position()?;
    // Raw byte-like and text fields need a known extent.
    if matches!(
        f.wire.ty,
        FieldType::Ascii | FieldType::Bytes | FieldType::Composite
    ) && f.wire.size_bytes.is_none()
    {
        return None;
    }

    let php = php_type(f.wire)?;
    if pos.byte < 0 {
        return None;
    }

    let name = PhpNaming.field_name(&f.source.name);
    let init = decode_scalar_php(f.wire, pos);

    Some(FieldEmit {
        name,
        ty: php.to_string(),
        init,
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
    php_type(f.wire)?;

    let count = inst.count() as usize;
    let mut elems: Vec<String> = Vec::with_capacity(count);
    for i in inst.indices() {
        let pos = f.instance_position(i).ok()?;
        if pos.byte < 0 || pos.bit_offset() < 0 {
            return None;
        }
        elems.push(decode_scalar_php(f.wire, pos));
    }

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
    let o = pos.byte as usize;
    let bo = pos.bit_offset();
    match f.ty {
        FieldType::Bool => format!(
            "$buf[{o}] = chr(((ord($buf[{o}]) & ~(1 << {bo})) | (((int) $value) << {bo})) & 0xFF);"
        ),
        FieldType::U2
        | FieldType::U3
        | FieldType::U4
        | FieldType::U5
        | FieldType::U6
        | FieldType::U7 => {
            let mask = (1u32 << f.packed_bits()) - 1;
            format!(
                "$buf[{o}] = chr(((ord($buf[{o}]) & ~(0x{mask:X} << {bo})) | (($value & 0x{mask:X}) << {bo})) & 0xFF);"
            )
        }
        FieldType::U8 | FieldType::I8 => {
            format!("$buf[{o}] = chr($value & 0xFF);")
        }
        // Two-byte enum_ref values encode big-endian at the field width —
        // the exact inverse of decode_scalar_php's enum branch.
        FieldType::EnumRef if f.size_bytes == Some(2) => {
            format!("$buf = substr_replace($buf, pack('n', $value & 0xFFFF), {o}, 2);")
        }
        FieldType::EnumRef => {
            format!("$buf[{o}] = chr($value & 0xFF);")
        }
        FieldType::U16Be => {
            format!("$buf = substr_replace($buf, pack('n', $value & 0xFFFF), {o}, 2);")
        }
        FieldType::I16Be => {
            format!("$buf = substr_replace($buf, pack('n', $value & 0xFFFF), {o}, 2);")
        }
        FieldType::U16Le => {
            format!("$buf = substr_replace($buf, pack('v', $value & 0xFFFF), {o}, 2);")
        }
        FieldType::U32Be => {
            format!("$buf = substr_replace($buf, pack('N', $value & 0xFFFFFFFF), {o}, 4);")
        }
        FieldType::I32Be => {
            format!("$buf = substr_replace($buf, pack('N', $value & 0xFFFFFFFF), {o}, 4);")
        }
        FieldType::U64Le => encode_u64_php(o, true),
        FieldType::U64Be => encode_u64_php(o, false),
        FieldType::F16Be | FieldType::X16Be => {
            format!("$buf = substr_replace($buf, pack('n', $value & 0xFFFF), {o}, 2);")
        }
        FieldType::Bitmap => {
            if f.is_bit_slice(pos) {
                let mask = (1u64 << f.packed_bits()) - 1;
                format!(
                    "$buf[{o}] = chr(((ord($buf[{o}]) & ~(0x{mask:X} << {bo})) | (($value & 0x{mask:X}) << {bo})) & 0xFF);"
                )
            } else {
                match f.size_bytes.unwrap_or(1) {
                    1 => format!("$buf[{o}] = chr($value & 0xFF);"),
                    2 => {
                        format!("$buf = substr_replace($buf, pack('n', $value & 0xFFFF), {o}, 2);")
                    }
                    4 => format!(
                        "$buf = substr_replace($buf, pack('N', $value & 0xFFFFFFFF), {o}, 4);"
                    ),
                    8 => format!("$buf = substr_replace($buf, pack('J', $value), {o}, 8);"),
                    n => format!("for ($i = 0; $i < {n}; $i++) {{ $buf[{o} + $i] = chr(($value >> (({n} - 1 - $i) * 8)) & 0xFF); }}"),
                }
            }
        }
        FieldType::Ascii => {
            let n = f.size_bytes.unwrap_or(1) as usize;
            format!("$buf = substr_replace($buf, str_pad(substr($value, 0, {n}), {n}), {o}, {n});")
        }
        FieldType::Bytes | FieldType::Composite => {
            let n = f.size_bytes.unwrap_or(1) as usize;
            format!("$buf = substr_replace($buf, str_pad(substr($value, 0, {n}), {n}, \"\\0\"), {o}, {n});")
        }
    }
}

/// Emit a `set<Field>` static method for a writable scalar field. Instanced PHP
/// setters are deferred (follow-up).
fn emit_setter_php(f: DecodedField<'_>) -> Option<String> {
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
    let php = php_type(f.wire)?;
    let method = PhpNaming.enum_variant(&f.source.name); // PascalCase

    // Scalar.
    if let Some(pos) = f.scalar_setter_position() {
        let body = encode_scalar_php(f.wire, pos);
        return Some(format!(
            "\n    public static function set{method}(string &$buf, {php} $value): void\n    {{\n        {body}\n    }}\n"
        ));
    }

    // Instanced: switch on $index.
    if let Some(inst) = f.instances {
        let mut arms = String::new();
        for (n, i) in inst.indices().enumerate() {
            let pos = f.instance_setter_position(i)?;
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
    let base = page.base;
    let type_name = PhpNaming.type_name(&schema.id);
    let min_size = schema.size_bytes.unwrap_or(128);

    let mut fields: Vec<FieldEmit> = Vec::new();

    for f in page.value_fields() {
        let emit = if let Some(inst) = f.instances {
            emit_instanced_field(f, inst)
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
    let chksum_fields: Vec<_> = schema
        .value_fields()
        .filter_map(|f| {
            let offset = f.offset?;
            let (flat_start, flat_end) = f.checksum_region()?;
            Some((offset, flat_start, flat_end))
        })
        .collect();

    let recompute_checksums = if chksum_fields.is_empty() {
        String::new()
    } else {
        let size = schema.size_bytes.unwrap_or(128) as i64;
        let mut body = String::new();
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
            body.push_str(&format!(
                "        $sum = 0;\n        for ($i = {cov_start}; $i <= {cov_end}; $i++) {{ $sum = ($sum + ord($buf[$i])) & 0xFF; }}\n        $buf[{chk_idx}] = chr($sum);\n",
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
