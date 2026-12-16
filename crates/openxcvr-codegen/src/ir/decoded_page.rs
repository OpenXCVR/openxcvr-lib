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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::pages::Access;

    fn sample_field(ty: FieldType) -> PageField {
        PageField {
            name: "sample".into(),
            display_name: None,
            offset: Some(130),
            offset_expr: None,
            bit_offset: None,
            bit_offset_expr: None,
            bit_width: None,
            size_bytes: None,
            ty,
            enum_ref: None,
            composite_ref: None,
            encoding: None,
            unit: None,
            access: Some(Access::Rw),
            metadata: Default::default(),
            setter_eligible: None,
            explicit_access: None,
            field_category: None,
            tags: vec![],
            flags: None,
            description: None,
            instances: None,
            variants: None,
            present_when: None,
            content_switch: None,
            enum_inline: None,
            provenance: None,
            scope: None,
            behavior: None,
            constraints: None,
            default_value: None,
            template: None,
            supplement: None,
            since: None,
            until: None,
            changed_in: None,
            renamed_from: None,
            aliased_to: None,
            provides: None,
        }
    }

    #[test]
    fn coordinate_evaluate_uses_expression_or_recorded_fallback() {
        let expr_coord = Coordinate {
            recorded: Some(10),
            expression: Some("128 + lane * 2"),
        };
        assert_eq!(expr_coord.evaluate("lane", 3).unwrap(), Some(134));

        let empty_expr = Coordinate {
            recorded: Some(42),
            expression: Some(""),
        };
        assert_eq!(empty_expr.evaluate("lane", 0).unwrap(), Some(42));

        let none_coord = Coordinate {
            recorded: None,
            expression: None,
        };
        assert_eq!(none_coord.evaluate("lane", 0).unwrap(), None);
    }

    #[test]
    fn scalar_position_and_setter_position_respect_base_and_eligibility() {
        let mut rw = sample_field(FieldType::U8);
        let decoded = DecodedField::new(&rw, 128);
        let pos = decoded.scalar_position().expect("scalar position");
        assert_eq!(pos.flat_byte, 130);
        assert_eq!(pos.byte, 2);
        assert_eq!(pos.bit, None);
        assert!(decoded.scalar_setter_position().is_some());

        // Offset below page base has negative relative byte -> not setter-eligible.
        rw.offset = Some(100);
        let below = DecodedField::new(&rw, 128);
        assert_eq!(below.scalar_position().unwrap().byte, -28);
        assert!(below.scalar_setter_position().is_none());

        // Read-only field is not setter-eligible.
        rw.offset = Some(130);
        rw.access = Some(Access::Ro);
        let ro = DecodedField::new(&rw, 128);
        assert!(ro.scalar_position().is_some());
        assert!(ro.scalar_setter_position().is_none());

        // Expression-addressed or instanced fields return None from scalar_position.
        rw.offset_expr = Some("128 + i".into());
        assert!(DecodedField::new(&rw, 128).scalar_position().is_none());
    }

    #[test]
    fn instance_position_and_wire_shape_is_bit_slice() {
        // Whole-byte instanced field stays unsliced (bit = None).
        let mut whole = sample_field(FieldType::U16Be);
        whole.offset = None;
        whole.offset_expr = Some("154 + (lane - 1) * 2".into());
        whole.instances = Some(InstancesDesc {
            index: "lane".into(),
            start: 1,
            end: 8,
        });
        let whole_df = DecodedField::new(&whole, 128);
        let whole_pos = whole_df.instance_position(2).unwrap();
        assert_eq!(whole_pos.flat_byte, 156);
        assert_eq!(whole_pos.byte, 28);
        assert_eq!(whole_pos.bit, None);
        assert!(!whole_df.wire.is_bit_slice(whole_pos));

        // Sub-byte instanced field retains explicit bit shift (even when 0).
        let mut nibble = sample_field(FieldType::U4);
        nibble.offset = None;
        nibble.offset_expr = Some("130 + (lane - 1) / 2".into());
        nibble.bit_offset_expr = Some("((lane - 1) % 2) * 4".into());
        nibble.instances = Some(InstancesDesc {
            index: "lane".into(),
            start: 1,
            end: 4,
        });
        let nibble_df = DecodedField::new(&nibble, 128);
        let lane1 = nibble_df.instance_position(1).unwrap();
        assert_eq!(lane1.byte, 2);
        assert_eq!(lane1.bit, Some(0));
        assert!(nibble_df.wire.is_bit_slice(lane1));
        let lane2 = nibble_df.instance_position(2).unwrap();
        assert_eq!(lane2.byte, 2);
        assert_eq!(lane2.bit, Some(4));
        assert!(nibble_df.wire.is_bit_slice(lane2));

        // Explicit bit_width marks even bit=None positions as bit slices.
        let mut explicit_width = sample_field(FieldType::U8);
        explicit_width.bit_width = Some(3);
        let ew_df = DecodedField::new(&explicit_width, 128);
        let ew_pos = ew_df.scalar_position().unwrap();
        assert_eq!(ew_pos.bit, None);
        assert!(ew_df.wire.is_bit_slice(ew_pos));
    }
}
