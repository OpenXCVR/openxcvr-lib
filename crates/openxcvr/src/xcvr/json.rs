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

mod canonical;
mod control_plan;
#[doc(hidden)]
pub use control_plan::control_plan;
pub mod procedure;
use canonical::{encode, hex, invalid, object, standard_node, text, Node};

fn exact_u64(value: u64, label: &str) -> Result<Node, XcvrError> {
    let number = value as f64;
    if number as u128 != u128::from(value) {
        return Err(invalid(&format!(
            "{label} is not exactly representable as an IEEE-754 Number."
        )));
    }
    Ok(Node::Number(number))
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
    encode(error_node(error)).expect("error objects contain only valid UTF-8 strings")
}

fn error_node(error: &XcvrError) -> Node {
    let mut members = vec![
        ("kind".into(), text(error.kind().as_str())),
        ("message".into(), text(error.message())),
    ];
    if let Some(subject) = error.subject() {
        members.push(("subject".into(), text(subject)));
    }
    Node::Object(members)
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
