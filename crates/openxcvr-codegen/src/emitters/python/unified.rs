//! Vocabulary-derived Python result types and strict JSON conversions.
use anyhow::{bail, Context};
use heck::ToPascalCase;
use std::fmt::Write;

use crate::ir::unified::{ControlPlanCall, UnifiedConcept, UnifiedFile, UnifiedModel};

/// Emit dependency-free Python dataclasses, codes, and shape descriptors.
pub fn emit_unified(model: &UnifiedModel) -> anyhow::Result<Vec<UnifiedFile>> {
    let mut out = RUNTIME.to_owned();
    out.push_str("CONCEPT_CODES = {\n");
    for area in &model.areas {
        for concept in &area.concepts {
            codes(&mut out, concept, "")?;
        }
    }
    out.push_str("}\nAREA_CODES = {\n");
    for area in &model.vocabulary.areas {
        writeln!(
            out,
            "    {:?}: {},",
            area.name,
            area.code.context("area code missing")?
        )?;
    }
    out.push_str("}\n\n");
    for area in &model.areas {
        for concept in &area.concepts {
            if let Some(members) = &concept.members {
                class(
                    &mut out,
                    &concept.name.to_pascal_case(),
                    members,
                    None,
                    model,
                )?;
            }
        }
    }
    for area in model.vocabulary.areas.iter().filter(|area| !area.plan_only) {
        let concepts = model
            .areas
            .iter()
            .find(|doc| doc.area == area.name)
            .map_or(&[][..], |doc| doc.concepts.as_slice());
        class(
            &mut out,
            &area.name.to_pascal_case(),
            concepts,
            Some(&area.name),
            model,
        )?;
    }
    out.push_str("_CONCEPT_TYPES = {\n");
    for area in &model.areas {
        for concept in &area.concepts {
            writeln!(
                out,
                "    {:?}: {},",
                concept.name,
                descriptor(concept, false, model)?
            )?;
            if let Some(members) = &concept.members {
                for member in members {
                    let ty = descriptor(member, true, model)?;
                    let ty = if concept.cardinality.as_deref() == Some("lane") {
                        format!("(\"lanes\", {ty})")
                    } else {
                        ty
                    };
                    writeln!(
                        out,
                        "    {:?}: {},",
                        format!("{}.{}", concept.name, member.name),
                        ty
                    )?;
                }
            }
        }
    }
    out.push_str("}\nAREA_TYPES = {\n");
    for area in model.vocabulary.areas.iter().filter(|area| !area.plan_only) {
        writeln!(out, "    {:?}: {},", area.name, area.name.to_pascal_case())?;
    }
    out.push_str("}\nAREA_CALLS = {\n");
    for area in model.vocabulary.areas.iter().filter(|area| !area.plan_only) {
        writeln!(out, "    {:?}: {:?},", area.call, area.name)?;
    }
    out.push_str("}\n");
    out.push_str("\n\nclass ControlMethods:\n    __slots__ = ()\n");
    if model.control_plans().next().is_none() {
        out.push_str("    pass\n");
    }
    for (concept, call) in model.control_plans() {
        let (args, adapter, values) = match call {
            ControlPlanCall::TxDisable => {
                (", lane: int | None, on: bool", "_plan_lane", ", lane, on")
            }
            ControlPlanCall::LowPower => (", on: bool", "_plan_toggle", ", on"),
            ControlPlanCall::Reset => ("", "_plan_control", ", 0, False"),
        };
        writeln!(
            out,
            "\n    def {}(self{args}):\n        return self.{adapter}(CONCEPT_CODES[{:?}]{values})",
            call.method(),
            concept.name
        )?;
    }
    Ok(vec![UnifiedFile {
        path: "unified_types.py".into(),
        contents: out,
    }])
}

fn codes(out: &mut String, concept: &UnifiedConcept, prefix: &str) -> anyhow::Result<()> {
    let name = format!("{prefix}{}", concept.name);
    writeln!(
        out,
        "    {:?}: {},",
        name,
        concept.code.context("concept code missing")?
    )?;
    if let Some(members) = &concept.members {
        for member in members {
            codes(out, member, &format!("{name}."))?;
        }
    }
    Ok(())
}

fn base(concept: &UnifiedConcept) -> anyhow::Result<String> {
    Ok(match concept.kind.as_str() {
        "text" => "str".into(),
        "count" => "int".into(),
        "flag" => "bool".into(),
        "quantity" if concept.unit.as_deref() == Some("dBm") => "Dbm".into(),
        "quantity" => "float".into(),
        "enumeration" => "Enumerated".into(),
        "record" => concept.name.to_pascal_case(),
        other => bail!("unknown Python unified kind {other}"),
    })
}
fn annotation(concept: &UnifiedConcept, member: bool) -> anyhow::Result<String> {
    let mut ty = base(concept)?;
    if concept.list.unwrap_or(false) {
        ty = format!("tuple[{ty}, ...]");
    }
    if !member && concept.cardinality.as_deref() == Some("lane") {
        ty = format!("tuple[Lane[{ty}], ...]");
    }
    Ok(ty)
}
fn descriptor(
    concept: &UnifiedConcept,
    member: bool,
    model: &UnifiedModel,
) -> anyhow::Result<String> {
    let mut ty = base(concept)?;
    if concept.kind == "enumeration" {
        let enumeration = model
            .vocabulary
            .enumerations
            .iter()
            .find(|e| Some(e.name.as_str()) == concept.enumeration.as_deref())
            .context("enumeration missing")?;
        let values = enumeration
            .values
            .iter()
            .map(|v| format!("{:?},", v.name))
            .collect::<Vec<_>>()
            .join(" ");
        ty = format!("(\"enumeration\", ({values}))");
    }
    if concept.list.unwrap_or(false) {
        ty = format!("(\"list\", {ty})");
    }
    if !member && concept.cardinality.as_deref() == Some("lane") {
        ty = format!("(\"lanes\", {ty})");
    }
    Ok(ty)
}
fn class(
    out: &mut String,
    name: &str,
    concepts: &[UnifiedConcept],
    area: Option<&str>,
    model: &UnifiedModel,
) -> anyhow::Result<()> {
    writeln!(
        out,
        "@dataclass(frozen=True, slots=True)\nclass {name}({}):",
        if area.is_some() { "_Area" } else { "_Record" }
    )?;
    if let Some(area) = area {
        writeln!(out, "    _area = {area:?}\n    standard: Standard")?;
    }
    for concept in concepts {
        writeln!(
            out,
            "    {}: {} | None = None",
            concept.name,
            annotation(concept, area.is_none())?
        )?;
    }
    if concepts.is_empty() && area.is_none() {
        out.push_str("    pass\n");
    }
    writeln!(out, "\n{name}._fields = {{")?;
    for concept in concepts {
        writeln!(
            out,
            "    {:?}: {},",
            concept.name,
            descriptor(concept, area.is_none(), model)?
        )?;
    }
    out.push_str("}\n\n");
    Ok(())
}

const RUNTIME: &str = r###"# Generated by openxcvr-codegen from the unified vocabulary. DO NOT EDIT.
from __future__ import annotations

from dataclasses import dataclass, fields
import json
import math
from typing import ClassVar, Generic, TypeVar


def _object(obj, required, optional=()):
    if type(obj) is not dict or not set(required) <= obj.keys() or obj.keys() - set(required) - set(optional):
        raise ValueError("Unknown or missing JSON member")
    return obj


def _node(obj):
    # Top-level entry only: unified JSON text is parsed with the binary64
    # integer rule; a nested member is never re-parsed from a string.
    if type(obj) is str:
        return json.loads(obj, parse_int=_wire_integer)
    return obj


def _wire_integer(token):
    # RFC 8785 numbers are binary64: the wire integer 1152921504606847000
    # denotes 2**60. Recover the exact value and refuse any literal that is
    # not the canonical spelling of its own value; 9007199254740993 is never
    # silently rounded.
    value = float(token)
    if _integer_spelling(value) != token:
        raise ValueError("Non-canonical integer in unified JSON")
    return int(value)


def _integer_spelling(value):
    # ECMAScript fixed notation of an integer-valued binary64 below 1e21,
    # from the shortest round-trip digits, or None when there is none.
    if not math.isfinite(value) or value != int(value) or abs(value) >= 1e21:
        return None
    if value == 0:
        return "0"
    mantissa, _, exponent = repr(abs(value)).lower().partition("e")
    before, _, after = mantissa.partition(".")
    digits = (before + after).lstrip("0")
    point = len(before) + (int(exponent) if exponent else 0) - (len(before + after) - len(digits))
    digits = digits.rstrip("0") or "0"
    if point < len(digits):
        return None
    return ("-" if value < 0 else "") + digits + "0" * (point - len(digits))


def _scalar(obj, kind):
    if kind is float:
        if type(obj) not in (int, float):
            raise ValueError("Expected a quantity")
        try:
            value = float(obj)
        except (OverflowError, ValueError) as error:
            raise ValueError("Invalid quantity") from error
        if not math.isfinite(value):
            raise ValueError("Non-finite quantity")
        return value
    if type(obj) is not kind or (kind is int and obj < 0):
        raise ValueError(f"Expected {kind.__name__}")
    if kind is int and obj > 2 ** 53:
        # A plainly parsed integer keeps its literal value. Above 2**53 that
        # literal may not be a binary64 integer; refuse it rather than keep a
        # value the canonical encoding can never round-trip. An exact binary64
        # integer must also fit in an unsigned 64-bit count, matching Rust
        # Value::Count and Go uint64: 2**64 is the first integer with none.
        try:
            exact = float(obj)
        except OverflowError as error:
            raise ValueError("Integer is not exactly representable as binary64") from error
        if exact != obj:
            raise ValueError("Integer is not exactly representable as binary64")
        if exact >= 2 ** 64:
            raise ValueError("Integer exceeds unsigned 64-bit range")
    return obj


@dataclass(frozen=True, slots=True)
class Standard:
    family: str
    reported_revision: int
    decoded_revision: str
    assumed: bool

    @classmethod
    def from_json(cls, obj):
        return cls.from_value(_node(obj))

    @classmethod
    def from_value(cls, obj):
        _object(obj, ("family", "reported_revision", "decoded_revision", "assumed"))
        return cls(_scalar(obj["family"], str), _scalar(obj["reported_revision"], int),
                   _scalar(obj["decoded_revision"], str), _scalar(obj["assumed"], bool))

    def to_json(self):
        return {field.name: getattr(self, field.name) for field in fields(self)}


@dataclass(frozen=True, slots=True)
class Dbm:
    dbm: float | None
    no_power: bool

    @classmethod
    def from_json(cls, obj):
        return cls.from_value(_node(obj))

    @classmethod
    def from_value(cls, obj):
        if type(obj) is dict and set(obj) == {"no_power"} and obj["no_power"] is True:
            return cls(None, True)
        _object(obj, ("dbm",))
        return cls(_scalar(obj["dbm"], float), False)

    def to_json(self):
        return {"no_power": True} if self.no_power else {"dbm": self.dbm}


@dataclass(frozen=True, slots=True)
class Enumerated:
    name: str
    unified: str | None

    @classmethod
    def from_json(cls, obj):
        return cls.from_value(_node(obj))

    @classmethod
    def from_value(cls, obj):
        _object(obj, ("name", "unified"))
        return cls(_scalar(obj["name"], str),
                   None if obj["unified"] is None else _scalar(obj["unified"], str))

    def to_json(self):
        return {"name": self.name, "unified": self.unified}


T = TypeVar("T")


@dataclass(frozen=True, slots=True)
class Lane(Generic[T]):
    lane: int
    value: T

    @classmethod
    def from_json(cls, obj, value_type):
        return cls.from_value(_node(obj), value_type)

    @classmethod
    def from_value(cls, obj, value_type):
        _object(obj, ("lane", "value"))
        return cls(_scalar(obj["lane"], int), _decode(obj["value"], value_type))

    def to_json(self):
        return {"lane": self.lane, "value": _encode(self.value)}


class _Record:
    __slots__ = ()
    _fields: ClassVar[dict]

    @classmethod
    def from_json(cls, obj):
        return cls.from_value(_node(obj))

    @classmethod
    def from_value(cls, obj):
        _object(obj, (), cls._fields)
        return cls(**{name: _decode(value, cls._fields[name]) for name, value in obj.items()})

    def to_json(self):
        return {name: _encode(getattr(self, name)) for name in self._fields
                if getattr(self, name) is not None}


class _Area(_Record):
    __slots__ = ()
    _area: ClassVar[str]

    @classmethod
    def from_json(cls, obj):
        return cls.from_value(_node(obj))

    @classmethod
    def from_value(cls, obj):
        _object(obj, ("area", "standard", "values"))
        if obj["area"] != cls._area:
            raise ValueError("Unexpected result area")
        values = _object(obj["values"], (), cls._fields)
        return cls(standard=Standard.from_value(obj["standard"]),
                   **{name: _decode(value, cls._fields[name]) for name, value in values.items()})

    def to_json(self):
        return {"area": self._area, "standard": self.standard.to_json(),
                "values": _Record.to_json(self)}


def _decode(obj, spec):
    if isinstance(spec, tuple):
        kind, inner = spec
        if kind == "enumeration":
            value = Enumerated.from_value(obj)
            if value.unified is not None and value.unified not in inner:
                raise ValueError("Unknown unified enumeration member")
            return value
        if type(obj) is not list:
            raise ValueError("Expected an array")
        if kind == "lanes":
            return tuple(Lane.from_value(value, inner) for value in obj)
        return tuple(_decode(value, inner) for value in obj)
    if spec in (str, int, bool, float):
        return _scalar(obj, spec)
    return spec.from_value(obj)


def _encode(value):
    if isinstance(value, tuple):
        return [_encode(item) for item in value]
    if hasattr(value, "to_json"):
        return value.to_json()
    return value


@dataclass(frozen=True, slots=True)
class Capability:
    concept: str
    supported: bool
    reason: str | None = None

    @classmethod
    def from_json(cls, obj):
        return cls.from_value(_node(obj))

    @classmethod
    def from_value(cls, obj):
        _object(obj, ("concept", "supported"), ("reason",))
        concept = _scalar(obj["concept"], str)
        if concept not in CONCEPT_CODES:
            raise ValueError("Unknown concept")
        supported = _scalar(obj["supported"], bool)
        if supported:
            if "reason" in obj:
                raise ValueError("Supported capability has a reason")
            return cls(concept, True)
        if "reason" not in obj:
            raise ValueError("Unsupported capability needs a reason")
        return cls(concept, False, _scalar(obj["reason"], str))

    def to_json(self):
        obj = {"concept": self.concept, "supported": self.supported}
        if self.reason is not None:
            obj["reason"] = self.reason
        return obj


@dataclass(frozen=True, slots=True)
class Capabilities:
    capabilities: tuple[Capability, ...]
    standard: Standard

    @classmethod
    def from_json(cls, obj):
        return cls.from_value(_node(obj))

    @classmethod
    def from_value(cls, obj):
        _object(obj, ("capabilities", "standard"))
        return cls(_decode(obj["capabilities"], ("list", Capability)), Standard.from_value(obj["standard"]))

    def to_json(self):
        return {"capabilities": _encode(self.capabilities), "standard": self.standard.to_json()}


@dataclass(frozen=True, slots=True)
class Value:
    concept: str
    standard: Standard
    value: object

    @classmethod
    def from_json(cls, obj):
        return cls.from_value(_node(obj))

    @classmethod
    def from_value(cls, obj):
        _object(obj, ("concept", "standard", "value"))
        concept = _scalar(obj["concept"], str)
        if concept not in _CONCEPT_TYPES:
            raise ValueError("Unknown concept")
        return cls(concept, Standard.from_value(obj["standard"]), _decode(obj["value"], _CONCEPT_TYPES[concept]))

    def to_json(self):
        return {"concept": self.concept, "standard": self.standard.to_json(), "value": _encode(self.value)}


"###;
