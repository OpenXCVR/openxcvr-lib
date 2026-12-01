//! Language-neutral lowering of page fields, after template and (where
//! requested by the caller) revision resolution. No destination types,
//! formatting, or language support rules belong in this module.

use std::ops::RangeInclusive;

use crate::expr::compute;
use crate::ir::pages::{page_base, FieldType, InstancesDesc, PageField, PageSchema};

#[derive(Debug, Clone, Copy)]
pub struct DecodedPage<'a> {
    schema: &'a PageSchema,
    pub base: i64,
}

impl<'a> DecodedPage<'a> {
    pub fn new(schema: &'a PageSchema) -> Self {
        Self {
            schema,
            base: page_base(schema),
        }
    }

    pub fn value_fields(self) -> impl Iterator<Item = DecodedField<'a>> {
        self.schema
            .value_fields()
            .map(move |field| DecodedField::new(field, self.base))
    }
}

/// Recorded coordinates are kept alongside the effective positions: a
/// reference table cites flat coordinates or the original expression, while
/// a byte-buffer decoder uses the page-relative position.
#[derive(Debug, Clone, Copy)]
pub struct Coordinate<'a> {
    pub recorded: Option<u32>,
    pub expression: Option<&'a str>,
}

impl Coordinate<'_> {
    fn evaluate(self, index: &str, value: i64) -> Result<Option<i64>, String> {
        match self.expression.filter(|expr| !expr.is_empty()) {
            Some(expr) => compute(expr, index, value).map(Some),
            None => Ok(self.recorded.map(i64::from)),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct InstanceLoop<'a> {
    pub index: &'a str,
    pub start: i64,
    pub end: i64,
}

impl<'a> From<&'a InstancesDesc> for InstanceLoop<'a> {
    fn from(instances: &'a InstancesDesc) -> Self {
        Self {
            index: &instances.index,
            start: instances.start,
            end: instances.end,
        }
    }
}

impl InstanceLoop<'_> {
    pub fn indices(self) -> RangeInclusive<i64> {
        self.start..=self.end
    }

    pub fn count(self) -> i64 {
        if self.end < self.start {
            return 0;
        }
        self.end.saturating_sub(self.start).saturating_add(1)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Position {
    pub flat_byte: i64,
    pub byte: i64,
    pub bit: Option<i64>,
}

impl Position {
    pub fn bit_offset(self) -> i64 {
        self.bit.unwrap_or(0)
    }

    /// A supplied-range reader has already sliced the input at this position.
    pub fn at_slice_start(self) -> Self {
        Self { byte: 0, ..self }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WireShape<'a> {
    pub ty: &'a FieldType,
    pub size_bytes: Option<u32>,
    pub enum_ref: Option<&'a str>,
    pub declared_bit_width: Option<u32>,
    pub bit_width: u32,
    /// Nominal bit width for a value extracted from one byte. Whole-byte
    /// types default to eight; this is not the size of a multi-byte payload.
    pub nominal_packed_bits: u32,
}

impl WireShape<'_> {
    pub(crate) fn new(source: &PageField) -> WireShape<'_> {
        WireShape {
            ty: &source.ty,
            size_bytes: source.size_bytes,
            enum_ref: source.enum_ref.as_deref(),
            declared_bit_width: source.bit_width,
            bit_width: source.effective_bit_width(),
            nominal_packed_bits: source.ty.intrinsic_sub_byte_bits().unwrap_or(8),
        }
    }

    pub fn packed_bits(self) -> u32 {
        self.declared_bit_width.unwrap_or(self.nominal_packed_bits)
    }

    pub fn payload_bytes(self) -> u32 {
        match self.ty {
            FieldType::Bool
            | FieldType::U2
            | FieldType::U3
            | FieldType::U4
            | FieldType::U5
            | FieldType::U6
            | FieldType::U7
            | FieldType::U8
            | FieldType::I8 => 1,
            FieldType::U16Be
            | FieldType::I16Be
            | FieldType::U16Le
            | FieldType::F16Be
            | FieldType::X16Be => 2,
            FieldType::U32Be | FieldType::I32Be => 4,
            FieldType::U64Le | FieldType::U64Be => 8,
            _ => self.size_bytes.unwrap_or(1),
        }
    }

    pub fn is_bit_slice(self, position: Position) -> bool {
        position.bit.is_some() || self.declared_bit_width.is_some()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DecodedField<'a> {
    pub source: &'a PageField,
    pub wire: WireShape<'a>,
    pub byte: Coordinate<'a>,
    pub bit: Coordinate<'a>,
    pub instances: Option<InstanceLoop<'a>>,
    pub setter_eligible: bool,
    base: i64,
}

impl<'a> DecodedField<'a> {
    pub fn new(source: &'a PageField, base: i64) -> Self {
        Self {
            source,
            wire: WireShape::new(source),
            byte: Coordinate {
                recorded: source.offset,
                expression: source.offset_expr.as_deref(),
            },
            bit: Coordinate {
                recorded: source.bit_offset,
                expression: source.bit_offset_expr.as_deref(),
            },
            instances: source.instances.as_ref().map(InstanceLoop::from),
            setter_eligible: source.emits_value() && source.emits_setter(),
            base,
        }
    }

    pub fn scalar_position(self) -> Option<Position> {
        if self.instances.is_some() || self.byte.expression.is_some() {
            return None;
        }
        let flat = i64::from(self.byte.recorded?);
        Some(self.position(flat, self.bit.recorded.map(i64::from)))
    }

    pub fn instance_position(self, index: i64) -> Result<Position, String> {
        let index_name = self.instances.map_or("", |instances| instances.index);
        let flat = self
            .byte
            .evaluate(index_name, index)?
            .ok_or("missing offset")?;
        let bit = self.bit.evaluate(index_name, index)?;
        // Instanced bit slices retain an explicit shift even when the
        // effective shift is zero. Whole-value instances stay unsliced.
        let bit = if self.wire.nominal_packed_bits < 8
            || self.wire.declared_bit_width.is_some()
            || self.bit.expression.is_some()
        {
            Some(bit.unwrap_or(0))
        } else {
            bit
        };
        Ok(self.position(flat, bit))
    }

    pub fn scalar_setter_position(self) -> Option<Position> {
        self.scalar_position()
            .filter(|p| self.setter_eligible && p.byte >= 0)
    }

    pub fn instance_setter_position(self, index: i64) -> Option<Position> {
        if !self.setter_eligible || !self.instances?.indices().contains(&index) {
            return None;
        }
        self.instance_position(index)
            .ok()
            .filter(|p| p.byte >= 0 && p.bit_offset() >= 0)
    }

    fn position(self, flat_byte: i64, bit: Option<i64>) -> Position {
        Position {
            flat_byte,
            byte: flat_byte - self.base,
            bit,
        }
    }
}
