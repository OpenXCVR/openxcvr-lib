//! Private canonical encoder shared with the unified C carrier and plan goldens.
use super::{ErrorKind, Family, Standard, XcvrError};
use std::fmt::Write;

#[derive(Debug)]
pub(super) enum Node {
    Null,
    Bool(bool),
    Number(f64),

    Text(String),
    Array(Vec<Node>),
    Object(Vec<(String, Node)>),
}

pub(super) fn object<const N: usize>(members: [(&str, Node); N]) -> Node {
    Node::Object(members.into_iter().map(|(k, v)| (k.into(), v)).collect())
}
pub(super) fn text(value: impl Into<String>) -> Node {
    Node::Text(value.into())
}
pub(super) fn invalid(message: &str) -> XcvrError {
    XcvrError::new(ErrorKind::InvalidData, None, message)
}

pub(super) fn standard_node(value: Standard) -> Result<Node, XcvrError> {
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

pub(super) fn hex(bytes: &[u8]) -> Node {
    const DIGITS: &[u8] = b"0123456789abcdef";
    let mut value = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        value.push(DIGITS[usize::from(b >> 4)] as char);
        value.push(DIGITS[usize::from(b & 15)] as char);
    }
    text(value)
}

pub(super) fn encode(value: Node) -> Result<String, XcvrError> {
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
