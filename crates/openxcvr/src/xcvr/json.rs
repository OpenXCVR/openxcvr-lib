//! Canonical JSON for unified results, per RFC 8785 (JCS).
//!
//! This hand-written encoder adds no runtime dependency (`serde_json` remains
//! dev-only). It walks generated `Area`, `Concept` and `Value` data and the
//! generated area `values()` inverse of `from_values`; it knows no concept fields.
//! This serves INTENT.md's Purpose and Top invariant: vocabulary-derived results
//! stay the single source of truth, with byte-reproducible cross-language parity.
//!
//! Objects sort raw keys by UTF-16 code units (the vocabulary's keys are ASCII),
//! without whitespace. Strings escape only quote, backslash and U+0000..U+001F,
//! using the five short control escapes and otherwise lowercase `\u00xx`;
//! other Unicode is emitted unchanged as UTF-8. Numbers use ECMAScript's shortest
//! round-trip, nearest/ties-even digits, fixed notation in [1e-6, 1e21), explicit
//! `+` on positive exponents, and `0` for either zero. Non-finite numbers return
//! `invalid_data`. Counts must be exactly representable as an IEEE-754 Number;
//! otherwise encoding fails rather than silently changing an integer fact.
//!
//! Number conversion reuses Rust's precision-controlled scientific formatter
//! (correctly rounded, ties-even) at the shortest round-trip digit count, then
//! applies ECMAScript notation. The default shortest formatter supplies the digit
//! count and the asymmetric-boundary fallback, not the tie choice: its tie choice
//! differs from ECMAScript (RFC 8785 Appendix B, note 4).
//! Family names follow `SPEC_FAMILIES` in the Rust catalog emitter
//! (`crates/openxcvr-codegen/src/emitters/rust/catalog.rs`); revision text uses
//! `Rev`'s Display. An error has no standard, as specified by the error shape.
//!
//! For an area result, pass its generated walk, e.g.
//! `json::area(Area::Identity, identity.standard, &identity.values())`.
use super::{
    pure::Capability, pure::Support, summary::check_standard, Area, Concept, ErrorKind, Standard,
    Summary, Value, XcvrError,
};
use crate::generated::unified::Dbm;
use openxcvr_core::Family;
use std::fmt::Write;

#[derive(Debug)]
enum Node {
    Null,
    Bool(bool),
    Number(f64),

    Text(String),
    Array(Vec<Node>),
    Object(Vec<(String, Node)>),
}

fn object<const N: usize>(members: [(&str, Node); N]) -> Node {
    Node::Object(members.into_iter().map(|(k, v)| (k.into(), v)).collect())
}
fn text(value: impl Into<String>) -> Node {
    Node::Text(value.into())
}
fn invalid(message: &str) -> XcvrError {
    XcvrError::new(ErrorKind::InvalidData, None, message)
}

fn standard_node(value: Standard) -> Result<Node, XcvrError> {
    let family = match value.family {
        Family::Cmis => "cmis",
        Family::Sff8636 => "sff-8636",
        Family::Sff8472 => "sff-8472",
        _ => return Err(invalid("No unified JSON family name for this standard.")),
    };
    Ok(object([
        ("family", text(family)),
        (
            "reported_revision",
            Node::Number(value.reported_revision.into()),
        ),
        ("decoded_revision", text(value.decoded_revision.as_str())),
        ("assumed", Node::Bool(value.assumed)),
    ]))
}

fn exact_u64(value: u64, label: &str) -> Result<Node, XcvrError> {
    let number = value as f64;
    if number as u128 != u128::from(value) {
        return Err(invalid(&format!(
            "{label} is not exactly representable as an IEEE-754 Number."
        )));
    }
    Ok(Node::Number(number))
}

fn hex(bytes: &[u8]) -> Node {
    const DIGITS: &[u8] = b"0123456789abcdef";
    let mut value = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        value.push(DIGITS[usize::from(b >> 4)] as char);
        value.push(DIGITS[usize::from(b & 15)] as char);
    }
    text(value)
}

fn effects(effects: &[openxcvr_core::types::management::ReadEffect]) -> Node {
    Node::Array(
        effects
            .iter()
            .map(|&effect| text(super::underneath::effect_name(effect)))
            .collect(),
    )
}

/// Encode one named field; its wire bytes use lowercase hexadecimal.
pub fn field(field: &super::FieldReading) -> Result<String, XcvrError> {
    use super::FieldData;
    let location = &field.location;
    let (kind, value) = match &field.value {
        FieldData::Scaled(v) => ("scaled", Node::Number(*v)),
        FieldData::Raw(v) => ("raw", exact_u64(*v, "Raw field code")?),
        FieldData::Text(v) => ("text", text(v)),
        FieldData::Bytes(v) => ("bytes", hex(v)),
    };
    encode(object([
        ("standard", standard_node(field.standard)?),
        ("name", text(field.name)),
        (
            "lane",
            field
                .lane
                .map_or(Node::Null, |lane| Node::Number(lane.into())),
        ),
        ("value", object([("kind", text(kind)), ("value", value)])),
        ("unit", field.unit.map_or(Node::Null, text)),
        (
            "location",
            object([
                ("page_id", text(location.page_id)),
                ("page", text(location.page.label())),
                ("bank", Node::Number(location.bank.into())),
                ("offset", Node::Number(location.offset.into())),
                ("len", Node::Number(location.len.into())),
                ("bit_offset", Node::Number(location.bit_offset.into())),
                ("bit_width", Node::Number(location.bit_width.into())),
            ]),
        ),
        ("raw", hex(&field.raw)),
    ]))
}

fn raw_page_node(page: &super::RawPage) -> Result<Node, XcvrError> {
    Ok(object([
        ("standard", standard_node(page.standard)?),
        ("bank", Node::Number(page.bank.into())),
        ("page", text(page.page.label())),
        ("offset", Node::Number(page.offset.into())),
        ("bytes", hex(&page.bytes)),
        (
            "write_only",
            Node::Array(
                page.write_only
                    .iter()
                    .map(|bits| {
                        object([
                            ("offset", Node::Number(bits.offset.into())),
                            ("mask", Node::Number(bits.mask.into())),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("effects", effects(&page.effects)),
    ]))
}

/// Encode one complete window as canonical JSON; bytes are lowercase hex.
pub fn raw_page(page: &super::RawPage) -> Result<String, XcvrError> {
    encode(raw_page_node(page)?)
}

/// Encode complete and deliberately omitted windows as canonical JSON.
pub fn page_set(set: &super::PageSet) -> Result<String, XcvrError> {
    encode(object([
        ("standard", standard_node(set.standard)?),
        (
            "pages",
            Node::Array(
                set.pages
                    .iter()
                    .map(raw_page_node)
                    .collect::<Result<_, _>>()?,
            ),
        ),
        (
            "left_out",
            Node::Array(
                set.left_out
                    .iter()
                    .map(|window| {
                        object([
                            ("bank", Node::Number(window.bank.into())),
                            ("page", text(window.page.label())),
                            ("effects", effects(&window.effects)),
                            (
                                "use_instead",
                                window
                                    .use_instead
                                    .map_or(Node::Null, |_| text("family_clearing()")),
                            ),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "absent",
            Node::Array(
                set.absent
                    .iter()
                    .map(|(bank, page)| {
                        object([
                            ("bank", Node::Number((*bank).into())),
                            ("page", text(page.label())),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "unresolved",
            Node::Array(
                set.unresolved
                    .iter()
                    .map(|window| {
                        object([
                            ("bank", Node::Number(window.bank.into())),
                            ("page", text(window.page.label())),
                            ("reason", text(window.reason.as_str())),
                        ])
                    })
                    .collect(),
            ),
        ),
    ]))
}

/// Encode the same canonical standard object used inside every result.
pub fn standard(provenance: Standard) -> Result<String, XcvrError> {
    encode(standard_node(provenance)?)
}

/// Encode an area result using its generated `values()` walk. Absent leaves are
/// omitted; dotted concept names become nested records. Rejects duplicate leaves
/// or concepts outside the supplied area rather than emitting ambiguous objects.
pub fn area(
    area: Area,
    provenance: Standard,
    values: &[(Concept, Value)],
) -> Result<String, XcvrError> {
    encode(area_node(area, provenance, values)?)
}

fn area_node(
    area: Area,
    provenance: Standard,
    values: &[(Concept, Value)],
) -> Result<Node, XcvrError> {
    let mut members = Node::Object(Vec::new());
    for (concept, value) in values {
        if concept.area() != area {
            return Err(invalid("Concept does not belong to the result area."));
        }
        insert(&mut members, concept.name(), node(*concept, value)?)?;
    }
    Ok(object([
        ("area", text(area.name())),
        ("standard", standard_node(provenance)?),
        ("values", members),
    ]))
}

/// Encode a summary with complete standalone objects for each present area.
pub fn summary(summary: &Summary) -> Result<String, XcvrError> {
    let mut members = vec![("standard".into(), standard_node(summary.standard)?)];
    macro_rules! child {
        ($member:ident, $area:ident) => {
            if let Some(value) = &summary.$member {
                let area = Area::$area;
                check_standard(summary.standard, value.standard, area)?;
                members.push((
                    area.name().into(),
                    area_node(area, value.standard, &value.values())?,
                ));
            }
        };
    }
    child!(identity, Identity);
    child!(media, Media);
    child!(readings, Readings);
    child!(health, Health);
    child!(status, Status);
    encode(Node::Object(members))
}

fn insert(target: &mut Node, path: &str, value: Node) -> Result<(), XcvrError> {
    let Node::Object(members) = target else {
        return Err(invalid("Conflicting record and leaf concept paths."));
    };
    if let Some((head, tail)) = path.split_once('.') {
        let index = match members.iter().position(|(key, _)| key == head) {
            Some(index) => index,
            None => {
                members.push((head.into(), Node::Object(Vec::new())));
                members.len() - 1
            }
        };
        insert(&mut members[index].1, tail, value)
    } else if members.iter().any(|(key, _)| key == path) {
        Err(invalid("Duplicate concept in result object."))
    } else {
        members.push((path.into(), value));
        Ok(())
    }
}

/// Encode one `get` result with its concept and standard.
pub fn concept(concept: Concept, provenance: Standard, value: &Value) -> Result<String, XcvrError> {
    encode(object([
        ("concept", text(concept.name())),
        ("standard", standard_node(provenance)?),
        ("value", node(concept, value)?),
    ]))
}

/// Encode capability decisions in vocabulary order, with one common standard.
/// Mixed-standard or duplicate decisions are invalid data.
pub fn capabilities(provenance: Standard, decisions: &[Capability]) -> Result<String, XcvrError> {
    let mut decisions = decisions.to_vec();
    decisions.sort_by_key(|decision| decision.concept);
    if decisions
        .windows(2)
        .any(|pair| pair[0].concept == pair[1].concept)
        || decisions
            .iter()
            .any(|decision| decision.standard != provenance)
    {
        return Err(invalid(
            "Capabilities must be unique and share one standard.",
        ));
    }
    let values = decisions
        .iter()
        .map(|decision| match decision.support {
            Support::Supported => object([
                ("concept", text(decision.concept.name())),
                ("supported", Node::Bool(true)),
            ]),
            Support::Unsupported(reason) => object([
                ("concept", text(decision.concept.name())),
                ("supported", Node::Bool(false)),
                ("reason", text(reason.as_str())),
            ]),
        })
        .collect();
    encode(object([
        ("capabilities", Node::Array(values)),
        ("standard", standard_node(provenance)?),
    ]))
}

/// Encode the stable error shape. This has no numeric data and cannot fail.
pub fn error(error: &XcvrError) -> String {
    let mut members = vec![
        ("kind".into(), text(error.kind().as_str())),
        ("message".into(), text(error.message())),
    ];
    if let Some(subject) = error.subject() {
        members.push(("subject".into(), text(subject)));
    }
    encode(Node::Object(members)).expect("error objects contain only valid UTF-8 strings")
}

fn node(concept: Concept, value: &Value) -> Result<Node, XcvrError> {
    Ok(match value {
        Value::Text(value) => text(value.clone()),
        Value::Count(value) => exact_u64(*value, "Count")?,
        Value::Flag(value) => Node::Bool(*value),
        Value::Quantity(value) => Node::Number(*value),
        Value::Dbm(Dbm::Value(value)) => object([("dbm", Node::Number(*value))]),
        Value::Dbm(Dbm::NoPower) => object([("no_power", Node::Bool(true))]),
        Value::Enumeration { name, unified } => object([
            ("name", text(name.clone())),
            ("unified", unified.map(text).unwrap_or(Node::Null)),
        ]),
        Value::Record(values) => {
            let mut members = Node::Object(Vec::new());
            for (member, value) in values {
                let name = member.name().split_once('.').map(|(_, name)| name);
                let name = name
                    .filter(|_| member.record() == Some(concept))
                    .ok_or_else(|| invalid("Concept does not belong to the result record."))?;
                insert(&mut members, name, node(*member, value)?)?;
            }
            members
        }
        Value::List(values) => Node::Array(
            values
                .iter()
                .map(|value| node(concept, value))
                .collect::<Result<_, _>>()?,
        ),
        Value::Lanes(lanes) => {
            let mut lanes = lanes.iter().collect::<Vec<_>>();
            lanes.sort_by_key(|lane| lane.lane);
            Node::Array(
                lanes
                    .into_iter()
                    .map(|lane| {
                        Ok(object([
                            ("lane", Node::Number(lane.lane.into())),
                            ("value", node(concept, &lane.value)?),
                        ]))
                    })
                    .collect::<Result<_, XcvrError>>()?,
            )
        }
    })
}

fn encode(value: Node) -> Result<String, XcvrError> {
    let mut output = String::new();
    write_node(value, &mut output)?;
    Ok(output)
}
fn write_node(value: Node, output: &mut String) -> Result<(), XcvrError> {
    match value {
        Node::Null => output.push_str("null"),
        Node::Bool(value) => output.push_str(if value { "true" } else { "false" }),
        Node::Number(value) => output.push_str(&number(value)?),

        Node::Text(value) => string(&value, output),
        Node::Array(values) => {
            output.push('[');
            for (index, value) in values.into_iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                write_node(value, output)?;
            }
            output.push(']');
        }
        Node::Object(mut members) => {
            members.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            output.push('{');
            for (index, (key, value)) in members.into_iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                string(&key, output);
                output.push(':');
                write_node(value, output)?;
            }
            output.push('}');
        }
    }
    Ok(())
}
fn string(value: &str, output: &mut String) {
    output.push('"');
    for ch in value.chars() {
        match ch {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\u{8}' => output.push_str("\\b"),
            '\u{c}' => output.push_str("\\f"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\0'..='\u{1f}' => {
                write!(output, "\\u{:04x}", ch as u32).unwrap();
            }
            _ => output.push(ch),
        }
    }
    output.push('"');
}

fn number(value: f64) -> Result<String, XcvrError> {
    if !value.is_finite() {
        return Err(invalid(
            "Non-finite numbers cannot be encoded as canonical JSON.",
        ));
    }
    if value == 0.0 {
        return Ok("0".into());
    }
    let magnitude = value.abs();
    // Rust supplies the minimal round-trip digit count but resolves midpoint
    // ties differently. Re-round at that precision to obtain ECMAScript's even
    // choice. At powers of two the round-trip interval is asymmetric: the nearest
    // decimal can fall outside the narrow side while its neighbor round-trips.
    // In that case the original shortest representation is the only valid one.
    let shortest = format!("{magnitude:e}");
    let mantissa = shortest.split_once('e').unwrap().0;
    let precision = mantissa
        .bytes()
        .filter(|byte| byte.is_ascii_digit())
        .count()
        - 1;
    let rounded = format!("{magnitude:.precision$e}");
    let scientific = if rounded.parse::<f64>() == Ok(magnitude) {
        rounded
    } else {
        shortest
    };
    let (mantissa, exponent) = scientific.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    let digits = mantissa.replace('.', "");
    let digits = digits.trim_end_matches('0');
    let mut output = if value.is_sign_negative() {
        "-".into()
    } else {
        String::new()
    };
    if !(-6..21).contains(&exponent) {
        output.push_str(&digits[..1]);
        if digits.len() > 1 {
            output.push('.');
            output.push_str(&digits[1..]);
        }
        write!(output, "e{exponent:+}").unwrap();
    } else {
        let point = exponent + 1;
        if point <= 0 {
            output.push_str("0.");
            output.extend(std::iter::repeat_n('0', (-point) as usize));
            output.push_str(digits);
        } else if point as usize >= digits.len() {
            output.push_str(digits);
            output.extend(std::iter::repeat_n('0', point as usize - digits.len()));
        } else {
            let point = point as usize;
            output.push_str(&digits[..point]);
            output.push('.');
            output.push_str(&digits[point..]);
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn utf16_key_order() {
        let result = encode(object([("\u{fb33}", text("last")), ("😀", text("first"))])).unwrap();
        assert_eq!(result, "{\"😀\":\"first\",\"דּ\":\"last\"}");
    }
    #[test]
    fn errors_with_and_without_subject() {
        assert_eq!(
            error(&invalid("bad\ninput")),
            "{\"kind\":\"invalid_data\",\"message\":\"bad\\ninput\"}"
        );
        let e = XcvrError::new(ErrorKind::Unsupported, Some("a\"b".into()), "No support.");
        assert_eq!(
            error(&e),
            "{\"kind\":\"unsupported\",\"message\":\"No support.\",\"subject\":\"a\\\"b\"}"
        );
    }
}
