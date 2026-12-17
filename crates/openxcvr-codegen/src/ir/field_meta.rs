//! Typed IR nodes for structured page and field metadata.
//!
//! Replaces untyped `serde_norway::Value` bags on [`PageSchema`] and
//! [`PageField`] so `parser`, `validator`, `lower`, `presence`,
//! `media_interface`, and `emitters` consume strongly typed structures instead
//! of re-parsing raw YAML values.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};

use crate::ir::enums::EnumEntry;
use crate::ir::pages::ReservedInstanceRange;
use crate::ir::schema_kinds::{parse_hex_h_u8, parse_u64_literal};

/// Format a YAML scalar to its canonical string representation, matching the
/// historical `emitters::markdown::scalar` formatting.
pub(crate) fn yaml_scalar_to_string(v: &serde_norway::Value) -> String {
    match v {
        serde_norway::Value::String(s) => s.clone(),
        serde_norway::Value::Bool(b) => b.to_string(),
        serde_norway::Value::Number(n) => n.to_string(),
        serde_norway::Value::Null => "null".to_string(),
        other => format!("{other:?}"),
    }
}

/// Banked-page declaration (`banking:` on `PageSchema`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BankingDesc {
    #[serde(default)]
    pub bank_select_field: Option<String>,
    #[serde(default)]
    pub per_bank_dimension: Option<String>,
    #[serde(default)]
    pub bank_count_field: Option<String>,
    #[serde(default)]
    pub dimension_size: Option<u32>,
}

/// SFF-8472 A2h upper-page selector (`page_select:` on `PageSchema`, e.g. `"00h"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageSelect {
    pub raw: String,
    pub byte: Option<u8>,
}

impl PageSelect {
    pub fn byte(&self) -> Option<u8> {
        self.byte
    }
}

impl<'de> Deserialize<'de> for PageSelect {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_norway::Value::deserialize(d)?;
        match value {
            serde_norway::Value::String(raw) => {
                let byte = parse_hex_h_u8(&raw).or_else(|| {
                    parse_u64_literal(&raw)
                        .ok()
                        .and_then(|v| u8::try_from(v).ok())
                });
                Ok(Self { raw, byte })
            }
            serde_norway::Value::Number(n) => {
                let raw = n.to_string();
                let byte = n.as_u64().and_then(|v| u8::try_from(v).ok());
                Ok(Self { raw, byte })
            }
            other => Err(serde::de::Error::custom(format!(
                "page_select must be a hex label like \"00h\" or integer, got {other:?}"
            ))),
        }
    }
}

/// Typed `encoding:` declaration on a field or variant case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldEncoding {
    Plain(String),
    Structured(Box<StructuredEncoding>),
}

/// Structured mapping form of `encoding:`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StructuredEncoding {
    pub kind: Option<String>,
    /// Only recorded when `unit:` is a YAML string (matches rustdoc/OpenAPI contract).
    pub unit_string: Option<String>,
    /// Recorded `unit:` formatted as scalar text (matches Markdown reference contract).
    pub unit_text: Option<String>,
    /// Recorded `lsb_units:` formatted as scalar text (supports both string and numeric literals).
    pub lsb_units: Option<String>,
    /// True only when `lsb_units:` was authored as a YAML string.
    pub lsb_units_is_string: bool,
    pub severity_order: Option<String>,
    pub algorithm: Option<String>,
    pub covers_range: Option<Vec<u64>>,
    pub formula: Option<String>,
    /// `Some(Ok(refs))` when `coefficients` is a sequence of strings; `Some(Err(msg))` if malformed.
    pub coefficients: Option<Result<Vec<String>, String>>,
    pub slope_field: Option<String>,
    pub offset_field: Option<String>,
}

impl FieldEncoding {
    pub fn kind(&self) -> Option<&str> {
        match self {
            Self::Plain(s) => Some(s.as_str()),
            Self::Structured(s) => s.kind.as_deref(),
        }
    }

    pub fn as_structured(&self) -> Option<&StructuredEncoding> {
        match self {
            Self::Structured(s) => Some(s.as_ref()),
            Self::Plain(_) => None,
        }
    }

    /// Recorded string `encoding.unit` (never inferred, never numeric).
    pub fn unit_string(&self) -> Option<&str> {
        self.as_structured()?.unit_string.as_deref()
    }

    /// Recorded `encoding.unit` or `encoding.lsb_units` text for Markdown tables.
    pub fn markdown_unit(&self) -> Option<&str> {
        let s = self.as_structured()?;
        s.unit_text.as_deref().or(s.lsb_units.as_deref())
    }

    /// Recorded `encoding.lsb_units` as display text (accepts numeric or string).
    pub fn lsb_units_display(&self) -> Option<&str> {
        self.as_structured()?.lsb_units.as_deref()
    }

    /// Recorded `encoding.lsb_units` when authored as a YAML string (for catalog scaling).
    pub fn lsb_units_str(&self) -> Option<&str> {
        let s = self.as_structured()?;
        s.lsb_units_is_string
            .then_some(s.lsb_units.as_deref())
            .flatten()
    }

    pub fn severity_order(&self) -> Option<&str> {
        self.as_structured()?.severity_order.as_deref()
    }

    pub(crate) fn from_yaml_value(value: &serde_norway::Value) -> Result<Self, String> {
        match value {
            serde_norway::Value::String(s) => Ok(Self::Plain(s.clone())),
            serde_norway::Value::Mapping(map) => {
                let kind = map.get("kind").map(yaml_scalar_to_string);
                let unit_string = map.get("unit").and_then(|v| v.as_str()).map(str::to_string);
                let unit_text = map.get("unit").map(yaml_scalar_to_string);
                let (lsb_units, lsb_units_is_string) = match map.get("lsb_units") {
                    Some(v) => (Some(yaml_scalar_to_string(v)), v.as_str().is_some()),
                    None => (None, false),
                };
                let severity_order = map.get("severity_order").map(yaml_scalar_to_string);
                let algorithm = map
                    .get("algorithm")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let covers_range = map
                    .get("covers_range")
                    .and_then(|v| v.as_sequence())
                    .and_then(|seq| {
                        seq.iter()
                            .map(|item| item.as_u64())
                            .collect::<Option<Vec<u64>>>()
                    });
                let formula = map
                    .get("formula")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let coefficients = map.get("coefficients").map(|v| {
                    let Some(seq) = v.as_sequence() else {
                        return Err("coefficients must be a sequence".to_string());
                    };
                    let mut refs = Vec::with_capacity(seq.len());
                    for item in seq {
                        let Some(s) = item.as_str() else {
                            return Err("coefficient must be a field reference".to_string());
                        };
                        refs.push(s.to_string());
                    }
                    Ok(refs)
                });
                let slope_field = map
                    .get("slope_field")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let offset_field = map
                    .get("offset_field")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                Ok(Self::Structured(Box::new(StructuredEncoding {
                    kind,
                    unit_string,
                    unit_text,
                    lsb_units,
                    lsb_units_is_string,
                    severity_order,
                    algorithm,
                    covers_range,
                    formula,
                    coefficients,
                    slope_field,
                    offset_field,
                })))
            }
            other => Err(format!(
                "encoding must be a string or mapping, got {other:?}"
            )),
        }
    }
}

impl<'de> Deserialize<'de> for FieldEncoding {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_norway::Value::deserialize(d)?;
        Self::from_yaml_value(&value).map_err(serde::de::Error::custom)
    }
}

/// One element of an `enum_inline:` sequence.
#[derive(Debug, Clone, PartialEq)]
pub enum InlineEnumEntry {
    Valid {
        entry: Box<EnumEntry>,
        /// Preserves authored non-u64 value text (e.g. `"0x00..0x78"` vs `"4..26"`)
        /// for lossless Markdown reference rendering.
        raw_value_text: Option<String>,
    },
    /// Preserves negative values so `validator::validate_inline_enums` can report
    /// them with the field/origin diagnostic alongside other violations.
    NegativeValue {
        name: Option<String>,
        value: i64,
        raw_value: String,
        description: Option<String>,
    },
    /// Malformed entry diagnostic deferred to `validator::validate_inline_enums`.
    Invalid(String),
}

/// Typed `enum_inline:` block on a [`PageField`], [`ChangedInEntry`], or [`VariantCase`].
#[derive(Debug, Clone, PartialEq)]
pub enum InlineEnumBlock {
    Entries(Vec<InlineEnumEntry>),
    NotASequence,
}

impl InlineEnumBlock {
    /// Iterator over valid [`EnumEntry`] items in this block.
    pub fn valid_entries(&self) -> impl Iterator<Item = &EnumEntry> {
        let slice = match self {
            Self::Entries(entries) => entries.as_slice(),
            Self::NotASequence => &[],
        };
        slice.iter().filter_map(|e| match e {
            InlineEnumEntry::Valid { entry, .. } => Some(entry.as_ref()),
            _ => None,
        })
    }

    /// Decode strictly for unified binding checks (rejects non-sequence, empty,
    /// negative, or invalid entries).
    pub fn decode_strict(&self) -> Result<Vec<EnumEntry>, String> {
        let Self::Entries(entries) = self else {
            return Err("enum_inline must be a sequence".to_string());
        };
        if entries.is_empty() {
            return Err("enum_inline sequence is empty".to_string());
        }
        let mut parsed = Vec::with_capacity(entries.len());
        for entry in entries {
            match entry {
                InlineEnumEntry::Valid { entry: e, .. } => parsed.push((**e).clone()),
                InlineEnumEntry::NegativeValue { value, .. } => {
                    return Err(format!(
                        "failed to parse enum_inline entry: negative value {value}"
                    ));
                }
                InlineEnumEntry::Invalid(err) => {
                    return Err(format!("failed to parse enum_inline entry: {err}"));
                }
            }
        }
        Ok(parsed)
    }

    pub(crate) fn from_yaml_value(value: &serde_norway::Value) -> Self {
        let Some(seq) = value.as_sequence() else {
            return Self::NotASequence;
        };
        let mut entries = Vec::with_capacity(seq.len());
        for entry_val in seq {
            if let Some(neg) = detect_negative_inline_value(entry_val) {
                let map = entry_val.as_mapping();
                let name = map
                    .and_then(|m| m.get("name"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let raw_value = map
                    .and_then(|m| m.get("value"))
                    .map(yaml_scalar_to_string)
                    .unwrap_or_else(|| neg.to_string());
                let description = map
                    .and_then(|m| m.get("description"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                entries.push(InlineEnumEntry::NegativeValue {
                    name,
                    value: neg,
                    raw_value,
                    description,
                });
                continue;
            }
            let raw_value_text = entry_val
                .as_mapping()
                .and_then(|m| m.get("value"))
                .and_then(|v| v.as_u64().is_none().then(|| yaml_scalar_to_string(v)));
            match serde_norway::from_value::<EnumEntry>(entry_val.clone()) {
                Ok(entry) => entries.push(InlineEnumEntry::Valid {
                    entry: Box::new(entry),
                    raw_value_text,
                }),
                Err(err) => entries.push(InlineEnumEntry::Invalid(err.to_string())),
            }
        }
        Self::Entries(entries)
    }
}

fn detect_negative_inline_value(entry_val: &serde_norway::Value) -> Option<i64> {
    let map = entry_val.as_mapping()?;
    let val = map.get("value")?;
    if let Some(i) = val.as_i64() {
        if i < 0 {
            return Some(i);
        }
    }
    if let Some(s) = val.as_str() {
        for part in s.split("..") {
            let trimmed = part.trim();
            if trimmed.starts_with('-') {
                if let Ok(i) = trimmed.parse::<i64>() {
                    if i < 0 {
                        return Some(i);
                    }
                }
            }
        }
    }
    None
}

impl<'de> Deserialize<'de> for InlineEnumBlock {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_norway::Value::deserialize(d)?;
        Ok(Self::from_yaml_value(&value))
    }
}

/// Declarative exemption metadata for inline enum blocks whose printed spec
/// table omits some wire codes (replaces hardcoded Rust allowlists).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartialInlineCoverage {
    pub partial: bool,
    pub codes: Vec<u64>,
    pub provenance: String,
}

/// A scalar code or flag used in variant `when` clauses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VariantScalar {
    Bool(bool),
    U64(u64),
    I64(i64),
    Str(String),
    Other(String),
}

impl VariantScalar {
    pub(crate) fn from_yaml_value(v: &serde_norway::Value) -> Self {
        if let Some(b) = v.as_bool() {
            Self::Bool(b)
        } else if let Some(u) = v.as_u64() {
            Self::U64(u)
        } else if let Some(i) = v.as_i64() {
            Self::I64(i)
        } else if let Some(s) = v.as_str() {
            Self::Str(s.to_string())
        } else if let Some(f) = v.as_f64() {
            if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
                Self::Str(format!("{}", f as i64))
            } else {
                Self::Str(format!("{f}"))
            }
        } else {
            Self::Other(format!("{v:?}"))
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::U64(n) => Some(*n),
            Self::I64(i) if *i >= 0 => Some(*i as u64),
            _ => None,
        }
    }

    /// Parse as a `u8` byte discriminator code (accepts YAML int or decimal/`0x` string).
    pub fn parse_u8(&self) -> Result<u8, String> {
        match self {
            Self::I64(n) => {
                if (0..=255).contains(n) {
                    Ok(*n as u8)
                } else {
                    Err(format!("integer {n} outside 0..255"))
                }
            }
            Self::U64(n) => {
                if *n <= 255 {
                    Ok(*n as u8)
                } else {
                    Err(format!("integer {n} outside 0..255"))
                }
            }
            Self::Str(s) => {
                let n = parse_u64_literal(s)?;
                if n <= 255 {
                    Ok(n as u8)
                } else {
                    Err(format!("integer {n} outside 0..255"))
                }
            }
            _ => Err("not an integer or string".to_string()),
        }
    }

    /// Parse as a unified variant selector code (native bool -> 0/1; int or decimal string -> u64).
    pub fn parse_unified_code(&self) -> Result<u64, String> {
        match self {
            Self::Bool(flag) => Ok(u64::from(*flag)),
            Self::U64(n) => Ok(*n),
            Self::I64(n) => u64::try_from(*n).map_err(|_| {
                format!("variant case `when` is not an unsigned code or native boolean ({n:?})")
            }),
            Self::Str(s) => s.parse::<u64>().map_err(|_| {
                format!("variant case `when` is not an unsigned code or native boolean ({s:?})")
            }),
            Self::Other(s) => Err(format!(
                "variant case `when` is not an unsigned code or native boolean ({s:?})"
            )),
        }
    }

    pub fn display_scalar(&self) -> String {
        match self {
            Self::Bool(b) => b.to_string(),
            Self::U64(n) => n.to_string(),
            Self::I64(i) => i.to_string(),
            Self::Str(s) => s.clone(),
            Self::Other(s) => s.clone(),
        }
    }
}

/// Discriminator `when:` clause on a [`VariantCase`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VariantWhen {
    Value {
        value: VariantScalar,
        extra_keys: Vec<String>,
        has_non_string_key: bool,
    },
    Range {
        bounds: Vec<VariantScalar>,
        raw_debug: String,
    },
    Bare(VariantScalar),
    MappingMissingValue {
        extra_keys: Vec<String>,
        has_non_string_key: bool,
        raw_debug: String,
    },
}

/// One sequence item under `variants.cases`.
#[derive(Debug, Clone, PartialEq)]
pub struct VariantCase {
    pub non_mapping: bool,
    pub when: Option<VariantWhen>,
    pub enum_ref: Option<String>,
    pub enum_inline: Option<InlineEnumBlock>,
    pub ty: Option<String>,
    pub encoding: Option<FieldEncoding>,
    pub description: Option<String>,
    pub extra_keys: Vec<String>,
    pub has_non_string_key: bool,
}

/// Target of one entry in a mapping-style `variants.cases`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VariantMapTarget {
    EnumRef(String),
    Mapping {
        enum_ref: Option<String>,
        extra_keys: Vec<String>,
        has_non_string_key: bool,
    },
    Invalid,
}

/// `variants.cases` in either sequence or mapping form.
#[derive(Debug, Clone, PartialEq)]
pub enum VariantCases {
    Sequence(Vec<VariantCase>),
    Mapping(Vec<(VariantScalar, VariantMapTarget)>),
    Invalid,
}

/// `variants.discriminator`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantDiscriminator {
    pub non_mapping: bool,
    pub field: Option<String>,
    pub raw_scalar: String,
    pub extra_keys: Vec<String>,
    pub has_non_string_key: bool,
}

/// Structured `variants:` declaration on a [`PageField`].
#[derive(Debug, Clone, PartialEq)]
pub struct StructuredVariants {
    pub discriminator: Option<VariantDiscriminator>,
    pub cases: Option<VariantCases>,
    pub extra_keys: Vec<String>,
    pub has_non_string_key: bool,
}

/// Typed `variants:` block on a [`PageField`].
#[derive(Debug, Clone, PartialEq)]
pub enum FieldVariants {
    Structured(StructuredVariants),
    /// Non-mapping value (e.g. string or empty sequence in synthetic tests).
    Malformed(String),
}

impl FieldVariants {
    pub fn as_structured(&self) -> Option<&StructuredVariants> {
        match self {
            Self::Structured(s) => Some(s),
            Self::Malformed(_) => None,
        }
    }

    pub fn discriminator_field(&self) -> Option<&str> {
        self.as_structured()?
            .discriminator
            .as_ref()?
            .field
            .as_deref()
    }

    pub fn sequence_cases(&self) -> Option<&[VariantCase]> {
        match self.as_structured()?.cases.as_ref()? {
            VariantCases::Sequence(cases) => Some(cases.as_slice()),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for FieldVariants {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_norway::Value::deserialize(d)?;
        let Some(map) = value.as_mapping() else {
            return Ok(Self::Malformed(format!("{value:?}")));
        };
        let mut extra_keys = Vec::new();
        let mut has_non_string_key = false;
        for (k, _) in map {
            match k.as_str() {
                Some("discriminator" | "cases") => {}
                Some(other) => extra_keys.push(other.to_string()),
                None => has_non_string_key = true,
            }
        }
        let discriminator = map.get("discriminator").map(|d_val| {
            let raw_scalar = yaml_scalar_to_string(d_val);
            let Some(dm) = d_val.as_mapping() else {
                return VariantDiscriminator {
                    non_mapping: true,
                    field: None,
                    raw_scalar,
                    extra_keys: Vec::new(),
                    has_non_string_key: false,
                };
            };
            let mut d_extra = Vec::new();
            let mut d_non_str = false;
            for (k, _) in dm {
                match k.as_str() {
                    Some("field") => {}
                    Some(other) => d_extra.push(other.to_string()),
                    None => d_non_str = true,
                }
            }
            let field = dm.get("field").and_then(|v| v.as_str()).map(str::to_string);
            VariantDiscriminator {
                non_mapping: false,
                field,
                raw_scalar,
                extra_keys: d_extra,
                has_non_string_key: d_non_str,
            }
        });
        let cases = map.get("cases").map(|c_val| {
            if let Some(seq) = c_val.as_sequence() {
                let mut out = Vec::with_capacity(seq.len());
                for item in seq {
                    let Some(im) = item.as_mapping() else {
                        out.push(VariantCase {
                            non_mapping: true,
                            when: None,
                            enum_ref: None,
                            enum_inline: None,
                            ty: None,
                            encoding: None,
                            description: None,
                            extra_keys: Vec::new(),
                            has_non_string_key: false,
                        });
                        continue;
                    };
                    let mut c_extra = Vec::new();
                    let mut c_non_str = false;
                    for (k, _) in im {
                        match k.as_str() {
                            Some(
                                "when" | "enum_ref" | "enum_inline" | "type" | "encoding"
                                | "description",
                            ) => {}
                            Some(other) => c_extra.push(other.to_string()),
                            None => c_non_str = true,
                        }
                    }
                    let when = im.get("when").map(|w_val| {
                        if let Some(wm) = w_val.as_mapping() {
                            let mut w_extra = Vec::new();
                            let mut w_non_str = false;
                            for (k, _) in wm {
                                match k.as_str() {
                                    Some("value") => {}
                                    Some(other) => w_extra.push(other.to_string()),
                                    None => w_non_str = true,
                                }
                            }
                            if let Some(v) = wm.get("value") {
                                VariantWhen::Value {
                                    value: VariantScalar::from_yaml_value(v),
                                    extra_keys: w_extra,
                                    has_non_string_key: w_non_str,
                                }
                            } else if let Some(range) =
                                wm.get("range").and_then(|r| r.as_sequence())
                            {
                                VariantWhen::Range {
                                    bounds: range
                                        .iter()
                                        .map(VariantScalar::from_yaml_value)
                                        .collect(),
                                    raw_debug: format!("{w_val:?}"),
                                }
                            } else {
                                VariantWhen::MappingMissingValue {
                                    extra_keys: w_extra,
                                    has_non_string_key: w_non_str,
                                    raw_debug: format!("{w_val:?}"),
                                }
                            }
                        } else {
                            VariantWhen::Bare(VariantScalar::from_yaml_value(w_val))
                        }
                    });
                    let enum_ref = im
                        .get("enum_ref")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    let enum_inline = im.get("enum_inline").map(InlineEnumBlock::from_yaml_value);
                    let ty = im.get("type").map(yaml_scalar_to_string);
                    let encoding = im
                        .get("encoding")
                        .and_then(|v| FieldEncoding::from_yaml_value(v).ok());
                    let description = im.get("description").map(yaml_scalar_to_string);
                    out.push(VariantCase {
                        non_mapping: false,
                        when,
                        enum_ref,
                        enum_inline,
                        ty,
                        encoding,
                        description,
                        extra_keys: c_extra,
                        has_non_string_key: c_non_str,
                    });
                }
                VariantCases::Sequence(out)
            } else if let Some(cm) = c_val.as_mapping() {
                let mut out = Vec::with_capacity(cm.len());
                for (k, v) in cm {
                    let key = VariantScalar::from_yaml_value(k);
                    let target = if let Some(s) = v.as_str() {
                        VariantMapTarget::EnumRef(s.to_string())
                    } else if let Some(tm) = v.as_mapping() {
                        let mut t_extra = Vec::new();
                        let mut t_non_str = false;
                        for (mk, _) in tm {
                            match mk.as_str() {
                                Some("enum_ref") => {}
                                Some(other) => t_extra.push(other.to_string()),
                                None => t_non_str = true,
                            }
                        }
                        VariantMapTarget::Mapping {
                            enum_ref: tm
                                .get("enum_ref")
                                .and_then(|e| e.as_str())
                                .map(str::to_string),
                            extra_keys: t_extra,
                            has_non_string_key: t_non_str,
                        }
                    } else {
                        VariantMapTarget::Invalid
                    };
                    out.push((key, target));
                }
                VariantCases::Mapping(out)
            } else {
                VariantCases::Invalid
            }
        });
        Ok(Self::Structured(StructuredVariants {
            discriminator,
            cases,
            extra_keys,
            has_non_string_key,
        }))
    }
}

/// Typed `behavior.part_of` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BehaviorPartOf {
    Field(String),
    NonString,
}

/// Typed `behavior:` block on a [`PageField`], [`ChangedInEntry`], or template.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FieldBehavior {
    pub part_of: Option<BehaviorPartOf>,
    pub reserved_instances: Option<Result<ReservedInstanceRange, String>>,
    /// True if the retired `latching` key was written in `behavior:`.
    pub has_latching: bool,
    /// Remaining documentary behavior keys (including explicit `null` overrides).
    pub extra: BTreeMap<String, serde_norway::Value>,
    /// Preserves non-mapping replacement semantics if a synthetic schema writes a scalar.
    pub non_mapping: bool,
}

impl FieldBehavior {
    /// Merge `later` keys onto `self`, matching `inherit_behavior` semantics:
    /// omitted keys are inherited; explicit keys (including explicit `null`) override.
    pub fn inherit(&mut self, later: &Self) {
        if self.non_mapping || later.non_mapping {
            *self = later.clone();
            return;
        }
        if later.part_of.is_some() {
            self.part_of.clone_from(&later.part_of);
        } else if later
            .extra
            .get("part_of")
            .is_some_and(serde_norway::Value::is_null)
        {
            self.part_of = None;
        }
        if later.reserved_instances.is_some() {
            self.reserved_instances
                .clone_from(&later.reserved_instances);
        }
        if later.has_latching {
            self.has_latching = true;
        } else if later
            .extra
            .get("latching")
            .is_some_and(serde_norway::Value::is_null)
        {
            self.has_latching = false;
        }
        for (k, v) in &later.extra {
            self.extra.insert(k.clone(), v.clone());
        }
    }

    pub fn get_extra(&self, key: &str) -> Option<&serde_norway::Value> {
        self.extra.get(key)
    }
}

impl<'de> Deserialize<'de> for FieldBehavior {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_norway::Value::deserialize(d)?;
        let Some(map) = value.as_mapping() else {
            return Ok(Self {
                non_mapping: true,
                ..Default::default()
            });
        };
        let mut out = Self::default();
        for (k, v) in map {
            let key = yaml_scalar_to_string(k);
            match key.as_str() {
                "part_of" => {
                    if v.is_null() {
                        out.extra.insert(key, v.clone());
                    } else if let Some(s) = v.as_str() {
                        out.part_of = Some(BehaviorPartOf::Field(s.to_string()));
                    } else {
                        out.part_of = Some(BehaviorPartOf::NonString);
                    }
                }
                "reserved_instances" => {
                    out.reserved_instances = Some(
                        serde_norway::from_value::<ReservedInstanceRange>(v.clone())
                            .map_err(|e| format!("invalid behavior.reserved_instances: {e}")),
                    );
                }
                "latching" => {
                    if v.is_null() {
                        out.extra.insert(key, v.clone());
                    } else {
                        out.has_latching = true;
                    }
                }
                _ => {
                    out.extra.insert(key, v.clone());
                }
            }
        }
        Ok(out)
    }
}

/// Literal value in `{ field: ..., equals: <literal> }` `present_when` mappings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConditionLiteral {
    Bool(bool),
    U64(u64),
    Str(String),
    Invalid(String),
}

impl ConditionLiteral {
    pub(crate) fn from_yaml_value(v: &serde_norway::Value) -> Self {
        match v {
            serde_norway::Value::Bool(b) => Self::Bool(*b),
            serde_norway::Value::Number(n) => match n.as_u64() {
                Some(u) => Self::U64(u),
                None => Self::Invalid(format!("{v:?}")),
            },
            serde_norway::Value::String(s) => Self::Str(s.clone()),
            other => Self::Invalid(format!("{other:?}")),
        }
    }

    pub fn parse_u64(&self) -> Option<u64> {
        match self {
            Self::Bool(true) => Some(1),
            Self::Bool(false) => Some(0),
            Self::U64(n) => Some(*n),
            Self::Str(text) => parse_condition_literal_str(text.trim()),
            Self::Invalid(_) => None,
        }
    }

    pub fn raw_debug(&self) -> String {
        match self {
            Self::Bool(b) => format!("Bool({b})"),
            Self::U64(n) => format!("Number({n})"),
            Self::Str(s) => format!("String({s:?})"),
            Self::Invalid(s) => s.clone(),
        }
    }
}

/// Parse a condition string literal: `true`, `false`, decimal, or `0x`-hex.
pub fn parse_condition_literal_str(text: &str) -> Option<u64> {
    match text {
        "true" => Some(1),
        "false" => Some(0),
        _ => parse_u64_literal(text).ok(),
    }
}

/// Typed `present_when` / `when` condition on pages, fields, and unified bindings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresentWhen {
    Expr(String),
    MapEquals {
        field: String,
        equals: ConditionLiteral,
        /// Ordered `(key, scalar_text)` pairs for lossless Markdown rendering.
        rendered_pairs: Vec<(String, String)>,
    },
    /// Sequence of conjunct conditions (used in `provides.present_when` and `evidence.when`).
    All(Vec<PresentWhen>),
    /// Map with a `field` key but unsupported shape/keys.
    MapUnsupported {
        rendered_pairs: Vec<(String, String)>,
        raw_debug: String,
    },
    /// Malformed condition (including explicit YAML `null` or map missing `field`).
    Malformed {
        reason: String,
        raw_debug: String,
    },
}

impl PresentWhen {
    pub fn from_yaml_value(value: &serde_norway::Value) -> Self {
        match value {
            serde_norway::Value::String(text) => Self::Expr(text.clone()),
            serde_norway::Value::Sequence(items) => {
                Self::All(items.iter().map(Self::from_yaml_value).collect())
            }
            serde_norway::Value::Mapping(map) => {
                let rendered_pairs: Vec<(String, String)> = map
                    .iter()
                    .map(|(k, v)| (yaml_scalar_to_string(k), yaml_scalar_to_string(v)))
                    .collect();
                let keys: Vec<String> = map
                    .keys()
                    .map(|key| match key {
                        serde_norway::Value::String(text) => text.clone(),
                        other => format!("{other:?}"),
                    })
                    .collect();
                let has_field = keys.iter().any(|k| k == "field");
                let has_equals = keys.iter().any(|k| k == "equals");
                if has_field && has_equals && keys.len() == 2 {
                    let field = map
                        .get("field")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let equals = map
                        .get("equals")
                        .map(ConditionLiteral::from_yaml_value)
                        .unwrap_or_else(|| ConditionLiteral::Invalid("Null".to_string()));
                    Self::MapEquals {
                        field,
                        equals,
                        rendered_pairs,
                    }
                } else if has_field {
                    Self::MapUnsupported {
                        rendered_pairs,
                        raw_debug: format!("{value:?}"),
                    }
                } else {
                    Self::Malformed {
                        reason: format!("present_when mapping without a field key: {value:?}"),
                        raw_debug: format!("{value:?}"),
                    }
                }
            }
            other => Self::Malformed {
                reason: format!(
                    "present_when is neither a mapping nor a string (including explicit null): {other:?}"
                ),
                raw_debug: format!("{other:?}"),
            },
        }
    }

    /// Render for `EmittedPresence::Unsupported { expr }`.
    pub fn render_verbatim(&self) -> String {
        match self {
            Self::Expr(text) => text.clone(),
            Self::MapUnsupported { raw_debug, .. } => raw_debug.clone(),
            Self::Malformed { raw_debug, .. } => raw_debug.clone(),
            other => format!("{other:?}"),
        }
    }

    /// Render for Markdown documentation tables (`emitters::markdown::pages`).
    pub fn render_markdown(&self) -> String {
        match self {
            Self::Expr(s) => s.clone(),
            Self::MapEquals { rendered_pairs, .. }
            | Self::MapUnsupported { rendered_pairs, .. }
                if !rendered_pairs.is_empty() =>
            {
                rendered_pairs
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
            Self::Malformed { raw_debug, .. } | Self::MapUnsupported { raw_debug, .. } => {
                raw_debug.clone()
            }
            other => format!("{other:?}"),
        }
    }
}

impl<'de> Deserialize<'de> for PresentWhen {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_norway::Value::deserialize(d)?;
        Ok(Self::from_yaml_value(&value))
    }
}

/// Presence-preserving deserializer for `Option<PresentWhen>`: explicit YAML `null`
/// becomes `Some(PresentWhen::Malformed { .. })` instead of collapsing to `None`.
pub(crate) fn deserialize_present_when<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<PresentWhen>, D::Error> {
    PresentWhen::deserialize(d).map(Some)
}

/// Typed `constraints:` block on a [`PageField`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldConstraints {
    #[serde(default)]
    pub min: Option<i64>,
    #[serde(default)]
    pub max: Option<i64>,
}

/// Typed `default:` value on a [`PageField`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum FieldDefault {
    Bool(bool),
    Int(i64),
    Str(String),
}

/// Typed `supplement:` reference on a [`PageField`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum FieldSupplement {
    Plain(String),
    Reference {
        spec: String,
        #[serde(default, rename = "ref")]
        ref_id: Option<String>,
    },
}
