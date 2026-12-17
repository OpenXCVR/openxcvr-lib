//! Canonical JSON (RFC 8785) encoding of unified results.
//!
//! Every expectation below comes from RFC 8785 (Appendix B number samples,
//! §3.2.2 primitive serialization, §3.2.3 sorting), from the open fixtures,
//! or from the typed `Identity`/`Value`/error surfaces — never from this
//! encoder's own behaviour. `serde_json` is a dev-dependency used only to
//! parse the core's bytes back; it is not treated as a canonical reference.
use openxcvr::{
    core::rev::{Family, Rev},
    xcvr::{
        json, open_bytes, open_path,
        pure::{Capability, Reason, Support},
        Area, Concept, Identity, OpenOptions, Standard, Value, XcvrError,
    },
};
use serde_json::{Map, Value as Json};
use std::path::{Path, PathBuf};

const CMIS: &str = "cmis/fboss-cmis-5-3-osfp-800g-zr";
const QSFP: &str = "sff-8636/finisar-ftlc9551repm-100g-sr4";
const SFP: &str = "sff-8472/finisar-ftlx8571d3bcl-mup0wb0";

fn fixture(stem: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(stem)
}

fn handle(stem: &str) -> openxcvr::xcvr::Xcvr {
    open_path(fixture(stem), OpenOptions::default()).unwrap()
}

fn cmis_standard() -> Standard {
    Standard {
        family: Family::Cmis,
        reported_revision: 68,
        decoded_revision: Rev::CMIS_5_3,
        assumed: false,
    }
}

// ─── structural checks against RFC 8785, independent of this encoder ────────

/// Verify with a byte-level RFC 8259 walk (not serde, not this encoder) that
/// the text has no inter-token whitespace, uses only the JCS string escapes,
/// and sorts every object's keys by UTF-16 code units at every level.
fn canonical_shape(text: &str, path: &str) {
    let (rest, _) = value_shape(text, path);
    assert_eq!(rest, "", "trailing text after top-level value in {path}");
}

fn value_shape<'t>(text: &'t str, path: &str) -> (&'t str, usize) {
    let first = text.as_bytes()[0];
    match first {
        b'{' => {
            let mut rest = &text[1..];
            if let Some(after) = rest.strip_prefix('}') {
                return (after, 2);
            }
            let mut keys: Vec<String> = Vec::new();
            loop {
                let (after_key, key) = string_shape(rest, path);
                keys.push(key);
                assert!(
                    keys.windows(2)
                        .all(|pair| utf16(&pair[0]) < utf16(&pair[1])),
                    "keys {keys:?} not sorted at {path}"
                );
                rest = after_key;
                assert!(rest.starts_with(':'), "expected ':' in {path}");
                let (after_value, _) = value_shape(&rest[1..], path);
                rest = after_value;
                if rest.starts_with(',') {
                    rest = &rest[1..];
                    continue;
                }
                assert!(rest.starts_with('}'), "expected '}}' in {path}");
                return (&rest[1..], text.len() - rest.len() + 1);
            }
        }
        b'[' => {
            let mut rest = &text[1..];
            if let Some(after) = rest.strip_prefix(']') {
                return (after, 2);
            }
            loop {
                let (after, _) = value_shape(rest, path);
                rest = after;
                if rest.starts_with(',') {
                    rest = &rest[1..];
                    continue;
                }
                assert!(rest.starts_with(']'), "expected ']' in {path}");
                return (&rest[1..], text.len() - rest.len() + 1);
            }
        }
        b'"' => {
            let (rest, _) = string_shape(text, path);
            (rest, text.len() - rest.len() + 1)
        }
        b't' => literal_shape(text, "true", path),
        b'f' => literal_shape(text, "false", path),
        b'n' => literal_shape(text, "null", path),
        _ => number_shape(text, path),
    }
}

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn literal_shape<'t>(text: &'t str, literal: &str, path: &str) -> (&'t str, usize) {
    let rest = text
        .strip_prefix(literal)
        .unwrap_or_else(|| panic!("expected {literal} in {path}"));
    (rest, text.len() - rest.len() + 1)
}

/// JCS numbers: `-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?`.
fn number_shape<'t>(text: &'t str, path: &str) -> (&'t str, usize) {
    let mut rest = text.strip_prefix('-').unwrap_or(text);
    let int_len = rest
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(rest.len());
    assert!(int_len > 0, "empty integer part in {path}");
    let integer = &rest[..int_len];
    assert!(
        integer == "0" || !integer.starts_with('0'),
        "leading zero in {path}"
    );
    rest = &rest[int_len..];
    if let Some(after_point) = rest.strip_prefix('.') {
        let frac_len = after_point
            .find(|ch: char| !ch.is_ascii_digit())
            .unwrap_or(after_point.len());
        assert!(frac_len > 0, "empty fraction in {path}");
        rest = &after_point[frac_len..];
    }
    if let Some(after_e) = rest.strip_prefix(['e', 'E']) {
        let rest = after_e.strip_prefix(['+', '-']).unwrap_or(after_e);
        let exp_len = rest
            .find(|ch: char| !ch.is_ascii_digit())
            .unwrap_or(rest.len());
        assert!(exp_len > 0, "empty exponent in {path}");
        return (&rest[exp_len..], text.len() - rest.len() + exp_len + 1);
    }
    (rest, text.len() - rest.len() + 1)
}

/// JCS strings: only `"`, `\` and U+0000..U+001F are escaped, the five control
/// characters as \b \t \n \f \r, everything else as lowercase \u00xx; returns
/// the rest of the text and the decoded string.
fn string_shape<'t>(text: &'t str, path: &str) -> (&'t str, String) {
    assert!(text.starts_with('"'), "expected '\"' in {path}");
    let mut rest = &text[1..];
    let mut decoded = String::new();
    loop {
        let ch = rest
            .chars()
            .next()
            .unwrap_or_else(|| panic!("unterminated string in {path}"));
        rest = &rest[ch.len_utf8()..];
        match ch {
            '"' => return (rest, decoded),
            '\\' => {
                let esc = rest
                    .chars()
                    .next()
                    .unwrap_or_else(|| panic!("unterminated escape in {path}"));
                rest = &rest[esc.len_utf8()..];
                match esc {
                    '"' => decoded.push('"'),
                    '\\' => decoded.push('\\'),
                    'b' => decoded.push('\u{8}'),
                    'f' => decoded.push('\u{c}'),
                    'n' => decoded.push('\n'),
                    'r' => decoded.push('\r'),
                    't' => decoded.push('\t'),
                    'u' => {
                        let code = u32::from_str_radix(&rest[..4], 16)
                            .unwrap_or_else(|_| panic!("bad \\u escape in {path}"));
                        decoded.push(char::from_u32(code).expect("surrogate in \\u escape"));
                        rest = &rest[4..];
                    }
                    other => panic!("non-JCS escape \\{other} in {path}"),
                }
            }
            control if (control as u32) < 0x20 => {
                panic!("raw control character {control:?} in {path}")
            }
            other => decoded.push(other),
        }
    }
}

// ─── number and string vectors ───────────────────────────────────────────────

#[test]
fn rfc8785_number_vectors() {
    // (input, expected digits) from RFC 8785 Appendix B and §3.2.2 plus the
    // ECMAScript values the brief names.
    let vectors: &[(f64, &str)] = &[
        (0.0, "0"),
        (-0.0, "0"),
        (1.0, "1"),
        (-1.0, "-1"),
        (0.1, "0.1"),
        (1e21, "1e+21"),
        (1e20, "100000000000000000000"),
        (1e-6, "0.000001"),
        (1e-7, "1e-7"),
        (123456789012345680000.0, "123456789012345680000"),
        (5e-324, "5e-324"),
        (1.7976931348623157e308, "1.7976931348623157e+308"),
        (0.000001234, "0.000001234"),
        (1.5e-10, "1.5e-10"),
        (f64::from_bits(0x41b3de4355555555), "333333333.3333333"),
        (1e30, "1e+30"),
        (4.5, "4.5"),
        (2e-3, "0.002"),
        (1e-27, "1e-27"),
        (9007199254740992.0, "9007199254740992"),
        (-9007199254740992.0, "-9007199254740992"),
        (295147905179352830000.0, "295147905179352830000"),
        (9.999999999999997e22, "9.999999999999997e+22"),
        (1e23, "1e+23"),
        (1.0000000000000001e23, "1.0000000000000001e+23"),
        (999999999999999700000.0, "999999999999999700000"),
        (999999999999999900000.0, "999999999999999900000"),
        (9.999999999999997e-7, "9.999999999999997e-7"),
        (0.000001, "0.000001"),
        (333333333.3333332, "333333333.3333332"),
        (333333333.33333325, "333333333.33333325"),
        (333333333.3333334, "333333333.3333334"),
        (333333333.33333343, "333333333.33333343"),
        (-0.0000033333333333333333, "-0.0000033333333333333333"),
        (f64::from_bits(0x43143ff3c1cb0959), "1424953923781206.2"),
    ];
    for (input, expected) in vectors {
        let encoded = json::concept(
            Concept::SerialNumber,
            cmis_standard(),
            &Value::Quantity(*input),
        )
        .unwrap();
        assert_eq!(
            encoded,
            format!(
                "{{\"concept\":\"serial_number\",\"standard\":{{\"assumed\":false,\"decoded_revision\":\"5.3\",\"family\":\"cmis\",\"reported_revision\":68}},\"value\":{expected}}}"
            ),
            "vector {input}"
        );
        canonical_shape(&encoded, "number vector");
    }
}

#[test]
fn non_finite_numbers_are_invalid_data() {
    for input in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let error = json::concept(
            Concept::SerialNumber,
            cmis_standard(),
            &Value::Quantity(input),
        )
        .unwrap_err();
        assert_eq!(error.kind().as_str(), "invalid_data");
    }
}

#[test]
fn rfc8785_string_vectors() {
    // RFC 8785 §3.2.2: exactly \b \t \n \f \r short escapes, lowercase \u00xx
    // for the other control characters, `"` and `\` escaped, every other
    // code point (including `/` and non-ASCII) verbatim as UTF-8.
    let vectors: &[(String, &str)] = &[
        ("\"".into(), "\\\""),
        ("\\".into(), "\\\\"),
        ("\u{8}".into(), "\\b"),
        ("\t".into(), "\\t"),
        ("\n".into(), "\\n"),
        ("\u{c}".into(), "\\f"),
        ("\r".into(), "\\r"),
        (format!("{}", char::from_u32(0x0f).unwrap()), "\\u000f"),
        (format!("{}", char::from_u32(0x1f).unwrap()), "\\u001f"),
        ("\u{7f}".into(), "\u{7f}"), // DEL is not a control character in JCS
        (
            "€$\u{f}A'B\u{c4}\"\\\"/".into(),
            "€$\\u000fA'BÄ\\\"\\\\\\\"/",
        ),
        ("/".into(), "/"),
        ("😀".into(), "😀"),
    ];
    for (input, expected) in vectors {
        let encoded = json::concept(
            Concept::VendorName,
            cmis_standard(),
            &Value::Text(input.clone()),
        )
        .unwrap();
        assert_eq!(
            encoded,
            format!(
                "{{\"concept\":\"vendor_name\",\"standard\":{{\"assumed\":false,\"decoded_revision\":\"5.3\",\"family\":\"cmis\",\"reported_revision\":68}},\"value\":\"{expected}\"}}"
            ),
            "vector {input:?}"
        );
        canonical_shape(&encoded, "string vector");
        // The emitted bytes parse back to the same typed string.
        let parsed: Json = serde_json::from_str(&encoded).unwrap();
        assert_eq!(
            parsed["value"].as_str(),
            Some(input.as_str()),
            "vector {input:?}"
        );
    }
}

#[test]
fn key_order_is_utf16_sorted() {
    // Unsorted input: the encoder must sort members at every level, and the
    // record member nests under the record name from the concept's own name.
    let encoded = json::area(
        Area::Identity,
        cmis_standard(),
        &[
            (Concept::VendorName, Value::Text("a".into())),
            (Concept::SerialNumber, Value::Text("b".into())),
            (
                Concept::FormFactor,
                Value::Enumeration {
                    name: "x".into(),
                    unified: Some("osfp"),
                },
            ),
            (Concept::DateCodeYear, Value::Count(2025)),
        ],
    )
    .unwrap();
    assert_eq!(
        encoded,
        "{\"area\":\"identity\",\"standard\":{\"assumed\":false,\"decoded_revision\":\"5.3\",\"family\":\"cmis\",\"reported_revision\":68},\"values\":{\"date_code\":{\"year\":2025},\"form_factor\":{\"name\":\"x\",\"unified\":\"osfp\"},\"serial_number\":\"b\",\"vendor_name\":\"a\"}}"
    );
    canonical_shape(&encoded, "key order");
    // A duplicate leaf would make an ambiguous object: refused, not encoded.
    let duplicate = json::area(
        Area::Identity,
        cmis_standard(),
        &[
            (Concept::VendorName, Value::Text("a".into())),
            (Concept::VendorName, Value::Text("b".into())),
        ],
    )
    .unwrap_err();
    assert_eq!(duplicate.kind().as_str(), "invalid_data");
}

// ─── identity results from real fixtures ─────────────────────────────────────

fn identity_json(stem: &str) -> (String, Json, Standard) {
    let mut handle = handle(stem);
    let standard = handle.standard();
    let identity = handle.identity().unwrap();
    let text = json::area(Area::Identity, standard, &identity.values()).unwrap();
    let parsed: Json = serde_json::from_str(&text).expect("identity JSON parses");
    (text, parsed, standard)
}

/// The member at the dotted path of `concept`, when present.
fn member(values: &Json, concept: Concept) -> Option<&Json> {
    let mut node = values;
    for segment in concept.name().split('.') {
        node = node.get(segment)?;
    }
    Some(node)
}

fn expect_text(members: &Map<String, Json>, concept: Concept, typed: Option<&String>, stem: &str) {
    match typed {
        Some(value) => assert_eq!(
            members
                .get(&member_path(concept))
                .expect("present member must be encoded")
                .as_str(),
            Some(value.as_str()),
            "{concept:?} in {stem}"
        ),
        None => assert!(
            !members.contains_key(&member_path(concept)),
            "absent {concept:?} must be omitted in {stem}"
        ),
    }
}

fn member_path(concept: Concept) -> String {
    concept
        .name()
        .split('.')
        .next_back()
        .expect("non-empty concept name")
        .to_string()
}

#[test]
fn identity_json_of_all_three_families() {
    for stem in [CMIS, QSFP, SFP] {
        let mut handle = handle(stem);
        let standard = handle.standard();
        let identity = handle.identity().unwrap();

        // The generated walk is the inverse of from_values for this fixture.
        let values = identity.values();
        let rebuilt = Identity::from_values(standard, values.clone()).unwrap();
        assert_eq!(rebuilt, identity, "from_values(values()) in {stem}");

        let (text, parsed, standard) = identity_json(stem);
        canonical_shape(&text, stem);
        // No whitespace outside strings, scanned with a backslash-aware walker
        // over the raw text (canonical_shape proves the same structurally).
        assert!(!whitespace_outside_strings(&text), "raw text in {stem}");
        check_member_whitespace(&parsed, stem);

        let members = parsed["values"].as_object().expect("values object");
        let present: Vec<Concept> = values.iter().map(|(concept, _)| *concept).collect();
        // Every leaf concept of the area is present exactly when the typed
        // result has it, and absent members never appear (let alone as null).
        for concept in Area::Identity.concepts() {
            let expected = if concept.members().is_empty() {
                present.contains(concept)
            } else {
                // A record is present exactly when one of its members is.
                concept
                    .members()
                    .iter()
                    .any(|member| present.contains(member))
            };
            let node = member(&parsed["values"], *concept);
            assert_eq!(node.is_some(), expected, "{concept:?} presence in {stem}");
            if node.is_some() {
                assert_ne!(
                    node,
                    Some(&Json::Null),
                    "{concept:?} never encodes as null in {stem}"
                );
            }
        }

        // Every present member equals the typed Identity field.
        expect_text(
            members,
            Concept::VendorName,
            identity.vendor_name.as_ref(),
            stem,
        );
        expect_text(
            members,
            Concept::VendorOui,
            identity.vendor_oui.as_ref(),
            stem,
        );
        expect_text(
            members,
            Concept::PartNumber,
            identity.part_number.as_ref(),
            stem,
        );
        expect_text(
            members,
            Concept::HardwareRevision,
            identity.hardware_revision.as_ref(),
            stem,
        );
        expect_text(
            members,
            Concept::SerialNumber,
            identity.serial_number.as_ref(),
            stem,
        );
        expect_text(members, Concept::Clei, identity.clei.as_ref(), stem);
        if let Some(factor) = &identity.form_factor {
            let node = member(&parsed["values"], Concept::FormFactor).unwrap();
            assert_eq!(
                node["name"].as_str(),
                Some(factor.name.as_str()),
                "form_factor in {stem}"
            );
            assert_eq!(
                node["unified"].as_str(),
                factor.value.map(|value| value.name()),
                "form_factor unified in {stem}"
            );
        }
        if let Some(date) = &identity.date_code {
            let node = member(&parsed["values"], Concept::DateCode)
                .expect("the date_code record nests its members under its name");
            let date_object = node.as_object().unwrap();
            for (concept, count) in [
                (Concept::DateCodeYear, date.year),
                (Concept::DateCodeMonth, date.month),
                (Concept::DateCodeDay, date.day),
            ] {
                match count {
                    Some(count) => assert_eq!(
                        member(&parsed["values"], concept).unwrap(),
                        &Json::from(count),
                        "{concept:?} in {stem}"
                    ),
                    None => assert!(
                        !date_object.contains_key(&member_path(concept)),
                        "absent {concept:?} must be omitted in {stem}"
                    ),
                }
            }
            match &date.lot {
                Some(lot) => assert_eq!(
                    member(&parsed["values"], Concept::DateCodeLot)
                        .unwrap()
                        .as_str(),
                    Some(lot.as_str()),
                    "date_code.lot in {stem}"
                ),
                None => assert!(
                    !date_object.contains_key("lot"),
                    "absent date_code.lot must be omitted in {stem}"
                ),
            }
        }

        // The standard object matches handle.standard() exactly.
        let family = match standard.family {
            Family::Cmis => "cmis",
            Family::Sff8636 => "sff-8636",
            Family::Sff8472 => "sff-8472",
            other => panic!("unexpected family {other:?} in {stem}"),
        };
        assert_eq!(parsed["area"].as_str(), Some(Area::Identity.name()));
        assert_eq!(parsed["standard"]["family"].as_str(), Some(family));
        assert_eq!(
            parsed["standard"]["reported_revision"],
            Json::from(standard.reported_revision)
        );
        assert_eq!(
            parsed["standard"]["decoded_revision"].as_str(),
            Some(standard.decoded_revision.as_str().as_str())
        );
        assert_eq!(parsed["standard"]["assumed"], Json::Bool(standard.assumed));

        // Determinism: a second open of the same fixture encodes the same bytes.
        let (text_again, _, _) = identity_json(stem);
        assert_eq!(text, text_again, "second open must byte-match in {stem}");
    }
}

/// Scan the raw text, skipping JCS-escaped string contents (including \" and \\).
fn whitespace_outside_strings(text: &str) -> bool {
    let mut in_string = false;
    let mut escaped = false;
    text.chars().any(|ch| {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            false
        } else if ch == '"' {
            in_string = true;
            false
        } else {
            ch.is_whitespace()
        }
    })
}

fn check_member_whitespace(value: &Json, path: &str) {
    match value {
        Json::Object(map) => {
            for (key, member) in map {
                assert!(
                    !key.chars().any(char::is_whitespace),
                    "key {key:?} carries whitespace in {path}"
                );
                check_member_whitespace(member, path);
            }
        }
        Json::Array(items) => items
            .iter()
            .for_each(|item| check_member_whitespace(item, path)),
        _ => {}
    }
}

// ─── single concept, capabilities and errors ─────────────────────────────────

#[test]
fn concept_get_json() {
    let mut handle = handle(CMIS);
    let result = handle.get(Concept::VendorName).unwrap();
    assert_eq!(result.concept, Concept::VendorName);
    assert_eq!(result.standard, handle.standard());
    let encoded = json::concept(result.concept, result.standard, &result.value).unwrap();
    canonical_shape(&encoded, "concept");
    let parsed: Json = serde_json::from_str(&encoded).unwrap();
    assert_eq!(parsed["concept"].as_str(), Some("vendor_name"));
    assert_eq!(parsed["standard"]["family"].as_str(), Some("cmis"));
    match result.value {
        Value::Text(text) => assert_eq!(parsed["value"].as_str(), Some(text.as_str())),
        other => panic!("expected a text value, got {other:?}"),
    }
}

#[test]
fn capabilities_json() {
    let mut handle = handle(SFP);
    let standard = handle.standard();
    let decisions = handle.capabilities().unwrap();
    assert!(!decisions.is_empty());
    // The array keeps vocabulary order (Concept::ALL): arrays do not sort
    // under JCS, only object keys do.
    let positions: Vec<usize> = decisions
        .iter()
        .map(|d| {
            Concept::ALL
                .iter()
                .position(|c| *c == d.concept)
                .expect("concept in vocabulary")
        })
        .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "capabilities arrive in vocabulary order, got {positions:?}"
    );
    let encoded = json::capabilities(standard, &decisions).unwrap();
    canonical_shape(&encoded, "capabilities");
    let parsed: Json = serde_json::from_str(&encoded).unwrap();
    assert_eq!(parsed["standard"]["family"].as_str(), Some("sff-8472"));
    let entries = parsed["capabilities"].as_array().unwrap();
    assert_eq!(entries.len(), decisions.len());
    for (decision, entry) in decisions.iter().zip(entries) {
        assert_eq!(entry["concept"].as_str(), Some(decision.concept.name()));
        match decision.support {
            Support::Supported => {
                assert_eq!(entry["supported"], Json::Bool(true));
                assert!(entry.get("reason").is_none());
            }
            Support::Unsupported(reason) => {
                assert_eq!(entry["supported"], Json::Bool(false));
                assert_eq!(entry["reason"].as_str(), Some(reason.as_str()));
            }
        }
    }
    // The fixture exercises both states, so both shapes are covered.
    assert!(decisions
        .iter()
        .any(|d| matches!(d.support, Support::Supported)));
    assert!(decisions
        .iter()
        .any(|d| matches!(d.support, Support::Unsupported(_))));
    // Duplicated or mixed-standard decision lists are invalid data.
    let duplicated = json::capabilities(
        standard,
        &[
            Capability {
                standard,
                concept: Concept::VendorName,
                support: Support::Supported,
            },
            Capability {
                standard,
                concept: Concept::VendorName,
                support: Support::Unsupported(Reason::NotAdvertised),
            },
        ],
    )
    .unwrap_err();
    assert_eq!(duplicated.kind().as_str(), "invalid_data");
}

#[test]
fn error_json() {
    // A malformed member must surface as invalid data, not be omitted.
    let stem = fixture(CMIS);
    let lower = std::fs::read(stem.with_extension("lower.bin")).unwrap();
    let mut upper = std::fs::read(stem.with_extension("page-00h.bin")).unwrap();
    upper[182 - 128] = b'X';
    let mut handle = open_bytes(
        openxcvr::xcvr::Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
        OpenOptions::default(),
    )
    .unwrap();
    let error = handle.get(Concept::DateCode).unwrap_err();
    assert_eq!(error.kind().as_str(), "invalid_data");
    assert_eq!(error.subject(), Some("date_code.year"));
    assert_error_shape(&error);
    // A real subject-free error: an open refused for an unknown revision.
    let error = unknown_revision_open();
    assert_eq!(error.kind().as_str(), "unknown_revision");
    assert_error_shape(&error);
}

/// The encoded error carries the stable kind, the exact message, and the
/// subject exactly when the typed error has one.
fn assert_error_shape(error: &XcvrError) {
    let encoded = json::error(error);
    canonical_shape(&encoded, "error");
    let parsed: Json = serde_json::from_str(&encoded).unwrap();
    assert_eq!(parsed["kind"].as_str(), Some(error.kind().as_str()));
    assert_eq!(parsed["message"].as_str(), Some(error.message()));
    match error.subject() {
        Some(subject) => assert_eq!(parsed["subject"].as_str(), Some(subject)),
        None => assert!(
            parsed.get("subject").is_none(),
            "subject omitted when absent"
        ),
    }
}

/// The QSFP fixture with an unrecognized compliance byte at offset 1.
fn unknown_revision_open() -> XcvrError {
    let stem = fixture(QSFP);
    let mut lower = std::fs::read(stem.with_extension("lower.bin")).unwrap();
    lower[1] = 0xff;
    let image = dense_image(QSFP, lower);
    open_bytes(openxcvr::xcvr::Bytes::Flat(&image), OpenOptions::default())
        .err()
        .expect("unknown revision refuses the open")
}

/// Lower memory plus 128-byte upper pages, laid out as Bytes::Flat expects.
fn dense_image(stem: &str, lower: Vec<u8>) -> Vec<u8> {
    let stem = fixture(stem);
    let name = stem.file_name().unwrap().to_str().unwrap();
    let mut parts: Vec<(String, Vec<u8>)> = Vec::new();
    for entry in std::fs::read_dir(stem.parent().unwrap()).unwrap() {
        let path = entry.unwrap().path();
        let filename = path.file_name().unwrap().to_str().unwrap();
        if let Some(label) = filename
            .strip_prefix(&format!("{name}."))
            .and_then(|s| s.strip_suffix(".bin"))
        {
            parts.push((label.into(), std::fs::read(&path).unwrap()));
        }
    }
    let mut image = lower;
    image.resize(128, 0);
    for (label, data) in parts.iter().filter(|(label, _)| label.starts_with("page-")) {
        let page = usize::from_str_radix(&label[5..7], 16).unwrap();
        let start = 128 + page * 128;
        image.resize(image.len().max(start + data.len()), 0);
        image[start..start + data.len()].copy_from_slice(data);
    }
    image
}

#[test]
fn standard_object_matches_area_provenance() {
    for stem in [CMIS, QSFP, SFP] {
        let (text, parsed, standard) = identity_json(stem);
        let encoded = json::standard(standard).unwrap();
        canonical_shape(&encoded, stem);
        assert_eq!(
            serde_json::from_str::<Json>(&encoded).unwrap(),
            parsed["standard"]
        );
        assert!(text.contains(&format!("\"standard\":{encoded}")));
    }
}

#[test]
fn summary_children_use_the_standalone_shape_and_must_share_provenance() {
    let mut handle = handle(SFP);
    let mut summary = handle.summary().unwrap();
    let text = json::summary(&summary).unwrap();
    canonical_shape(&text, "summary");
    let node: Json = serde_json::from_str(&text).unwrap();
    let identity = handle.identity().unwrap();
    let standalone = json::area(Area::Identity, identity.standard, &identity.values()).unwrap();
    assert_eq!(
        node["identity"],
        serde_json::from_str::<Json>(&standalone).unwrap()
    );
    summary.identity.as_mut().unwrap().standard.assumed = !summary.standard.assumed;
    let error = json::summary(&summary).unwrap_err();
    assert_eq!(error.kind(), openxcvr::xcvr::ErrorKind::InvalidData);
    assert_eq!(error.subject(), Some("identity"));
}
