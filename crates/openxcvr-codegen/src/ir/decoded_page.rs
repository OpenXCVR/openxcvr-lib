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

    pub fn schema(self) -> &'a PageSchema {
        self.schema
    }

    /// Declared page size in bytes, defaulting to 128 when omitted.
    pub fn min_size(self) -> usize {
        self.schema.size_bytes.unwrap_or(128) as usize
    }

    /// Maximum valid page-relative byte span for checksum bounds checking.
    ///
    /// Transceiver EEPROM pages are at most 256 bytes (flat `0..256`);
    /// upper-only pages (`base == 128`) span at most 128 bytes when
    /// `size_bytes` is omitted.
    pub fn max_checksum_page_size(self) -> i64 {
        if let Some(declared_size) = self.schema.size_bytes {
            i64::from(declared_size)
        } else {
            (256 - self.base).max(0)
        }
    }

    /// Lower and bounds-check every `sum8` checksum field on this page once
    /// for all targets.
    ///
    /// Panics if any checksum target or covered range falls outside
    /// `0..max_checksum_page_size()` or if `start > end`.
    pub fn checksum_plan(self) -> ChecksumPlan {
        let mut entries = Vec::new();
        let mut required_len = self.min_size() as i64;
        let max_size = self.max_checksum_page_size();
        for f in self.schema.value_fields() {
            let Some(flat_offset) = f.offset else {
                continue;
            };
            let Some((flat_start, flat_end)) = f.checksum_region() else {
                continue;
            };
            let target_idx = i64::from(flat_offset) - self.base;
            let start_idx = i64::from(flat_start) - self.base;
            let end_idx = i64::from(flat_end) - self.base;
            assert!(
                target_idx >= 0
                    && target_idx < max_size
                    && start_idx >= 0
                    && start_idx <= end_idx
                    && end_idx < max_size,
                "{}: checksum at flat {flat_offset} covering flat [{flat_start},{flat_end}] \
                 out of bounds for page_base {}, max_size {max_size}",
                self.schema.id,
                self.base
            );
            required_len = required_len.max(target_idx + 1).max(end_idx + 1);
            entries.push(ChecksumEntry {
                target_idx: target_idx as usize,
                start_idx: start_idx as usize,
                end_idx: end_idx as usize,
            });
        }
        ChecksumPlan {
            entries,
            required_len: required_len as usize,
        }
    }

    /// Whether this page participates in the C supplied-range wire-reader
    /// surface used by identity and aggregate SFF/CMIS decoders.
    pub fn has_c_supplied_surface(self) -> bool {
        matches!(
            self.schema.id.as_str(),
            "CmisPage00hAdministrative"
                | "Sff8636Page00hUpperAdministrative"
                | "Sff8636LowerMemory"
                | "page_a0h_base_memory"
                | "page_a2h_diagnostics_base"
        )
    }

    /// Lower all C supplied-range wire readers for this page.
    pub fn c_supplied_readers(self) -> Vec<LoweredCSuppliedReader<'a>> {
        if !self.has_c_supplied_surface() {
            return Vec::new();
        }
        let mut readers = Vec::new();
        for f in self.value_fields() {
            let lowered = if f.instances.is_some() {
                f.lower_c_supplied_instanced()
            } else {
                f.lower_c_supplied_fixed()
            };
            if let Some(reader) = lowered {
                readers.push(reader);
            }
        }
        readers
    }

    /// Whether a field on this page gets a Rust `decode_<field>_supplied`
    /// identity/layout discovery accessor.
    pub fn is_rust_supplied_field(self, f: DecodedField<'_>) -> bool {
        let id = self.schema.id.as_str();
        if !matches!(
            id,
            "CmisPage00hAdministrative"
                | "CmisLowerMemory"
                | "Sff8636LowerMemory"
                | "Sff8636Page00hUpperAdministrative"
                | "page_a0h_base_memory"
        ) {
            return false;
        }
        if matches!(
            id,
            "CmisPage00hAdministrative"
                | "Sff8636Page00hUpperAdministrative"
                | "page_a0h_base_memory"
        ) && !matches!(
            f.source.name.as_str(),
            "vendor_name"
                | "vendor_pn"
                | "vendor_rev"
                | "vendor_sn"
                | "vendor_oui"
                | "date_code"
                | "date_code_year"
                | "date_code_month"
                | "date_code_day_of_month"
                | "date_code_day"
                | "date_code_lot_code"
                | "sff8024_identifier_copy"
                | "options"
        ) {
            return false;
        }
        if matches!(id, "CmisLowerMemory" | "Sff8636LowerMemory")
            && !matches!(f.source.name.as_str(), "memory_model" | "flat_memory")
            && !(id == "CmisLowerMemory" && f.source.name == "module_state")
        {
            return false;
        }
        if id == "page_a0h_base_memory" && f.instances.is_some() && f.source.name != "options" {
            return false;
        }
        true
    }

    pub fn value_fields(self) -> impl Iterator<Item = DecodedField<'a>> {
        self.schema
            .value_fields()
            .map(move |field| DecodedField::new(field, self.base))
    }
}

/// One validated page-relative `sum8` checksum operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChecksumEntry {
    pub target_idx: usize,
    pub start_idx: usize,
    pub end_idx: usize,
}

impl ChecksumEntry {
    /// Exclusive upper bound (`end_idx + 1`) for half-open slices (`buf[start..end_excl]`).
    pub fn end_excl(self) -> usize {
        self.end_idx + 1
    }
}

/// Validated checksum recomputation plan for a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChecksumPlan {
    pub entries: Vec<ChecksumEntry>,
    /// Minimum buffer length required to safely execute all checksum entries.
    pub required_len: usize,
}

impl ChecksumPlan {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endian {
    Big,
    Little,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitmapLayout {
    BitSlice { width: u32, mask: u64 },
    WholeBytes { size: usize },
}

/// Language-neutral wire-level access kind derived once from [`WireShape`] and
/// bit-slice addressing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoweredWireKind {
    Bool,
    /// Sub-byte unsigned slice (`U2..U7` or bit-sliced `Bitmap`): `(byte >> bit) & mask`.
    BitSlice {
        width: u32,
        mask: u64,
        is_bitmap: bool,
    },
    /// Whole-byte integer (`1`, `2`, `4`, or `8` bytes).
    Int {
        size: usize,
        signed: bool,
        endian: Endian,
    },
    /// Raw 16-bit big-endian wire word (`F16Be` or `X16Be`).
    Raw16Be {
        is_f16: bool,
    },
    /// `FieldType::EnumRef` with wire width 1 or 2 bytes (2-byte BE for 16-bit enums).
    EnumRef {
        size: usize,
    },
    /// Whole-byte big-endian `Bitmap` of `size` bytes (`size >= 1`).
    BitmapBytes {
        size: usize,
    },
    /// Fixed-length space-trimmed ASCII string of `size` bytes.
    Ascii {
        size: usize,
    },
    /// Fixed-length raw byte array (`Bytes` or `Composite`) of `size` bytes.
    Bytes {
        size: usize,
        is_composite: bool,
    },
}

/// Canonical wire read/write operation at a concrete page-relative position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoweredFieldOp {
    pub kind: LoweredWireKind,
    pub byte: usize,
    pub bit: u32,
}

/// Wire primitive lowered for a C supplied-range reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CSuppliedKind {
    Ascii(usize),
    Bytes(usize),
    U16Be,
    I16Be,
    U16Le,
    BigEndian {
        size: usize,
        signed: bool,
    },
    BitmapByte,
    BitmapBitSlice {
        shift: u32,
        width: u32,
        mask: u32,
    },
    /// Instanced sub-byte bitmap: `(flat_byte, shift)` per slot in instance order.
    InstancedBitmapBits {
        width: u32,
        mask: u32,
        slots: Vec<(u32, u32)>,
    },
}

/// One lowered C supplied-range wire reader descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredCSuppliedReader<'a> {
    pub field_name: &'a str,
    pub flat_offset: u32,
    pub span_len: usize,
    pub kind: CSuppliedKind,
}

/// Uniform strided layout inferred from resolved instanced element positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StridedLayout {
    pub base_byte: usize,
    pub byte_stride: usize,
    pub per_byte: usize,
    pub base_bit: u8,
    pub bit_stride: i8,
}

impl StridedLayout {
    /// Minimum array length to emit a strided loop/arithmetic expression
    /// instead of an unrolled literal or per-index match.
    pub const MIN_COUNT: usize = 4;

    pub fn infer(positions: &[Position], uses_bit: bool) -> Option<Self> {
        let count = positions.len();
        if count < Self::MIN_COUNT {
            return None;
        }
        if positions
            .iter()
            .any(|p| p.byte < 0 || (uses_bit && !(0..8).contains(&p.bit_offset())))
        {
            return None;
        }
        let base_byte = positions[0].byte as usize;
        let base_bit = if uses_bit {
            positions[0].bit_offset() as u8
        } else {
            0
        };

        // Case 1: linear byte stride with constant bit offset (or whole-byte type).
        let byte_diff = positions[1].byte - positions[0].byte;
        if byte_diff >= 0 {
            let byte_stride = byte_diff as usize;
            let linear_ok = positions.iter().enumerate().all(|(k, p)| {
                p.byte as usize == base_byte + k * byte_stride
                    && (!uses_bit || p.bit_offset() as u8 == base_bit)
            });
            if linear_ok {
                return Some(Self {
                    base_byte,
                    byte_stride,
                    per_byte: 1,
                    base_bit,
                    bit_stride: 0,
                });
            }
        }

        // Case 2: sub-byte packed elements (ascending or descending bit stride).
        if uses_bit && positions[1].byte == positions[0].byte {
            let per_byte = positions
                .iter()
                .take_while(|p| p.byte == positions[0].byte)
                .count();
            if per_byte < 2 {
                return None;
            }
            let bit_diff = positions[1].bit_offset() - positions[0].bit_offset();
            if bit_diff == 0 || !(-7..=7).contains(&bit_diff) {
                return None;
            }
            let bit_stride = bit_diff as i8;
            let byte_stride = if per_byte < count {
                let d = positions[per_byte].byte - positions[0].byte;
                if d < 0 {
                    return None;
                }
                d as usize
            } else {
                0
            };
            let packed_ok = positions.iter().enumerate().all(|(k, p)| {
                let expected_byte = base_byte + (k / per_byte) * byte_stride;
                let expected_bit =
                    i64::from(base_bit) + ((k % per_byte) as i64) * i64::from(bit_stride);
                p.byte as usize == expected_byte
                    && p.bit_offset() == expected_bit
                    && (0..8).contains(&expected_bit)
            });
            if packed_ok {
                return Some(Self {
                    base_byte,
                    byte_stride,
                    per_byte,
                    base_bit,
                    bit_stride,
                });
            }
        }

        None
    }

    pub fn uses_index(self, uses_bit: bool) -> bool {
        self.byte_stride != 0 || (uses_bit && self.bit_stride != 0)
    }
}

fn mask_for_bits(width: u32) -> u64 {
    if width >= 64 {
        u64::MAX
    } else {
        (1u64 << width) - 1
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
        self.ty.payload_bytes(self.size_bytes)
    }

    pub fn is_bit_slice(self, position: Position) -> bool {
        position.bit.is_some() || self.declared_bit_width.is_some()
    }

    /// Wire byte width for `FieldType::EnumRef`: 2 bytes big-endian for
    /// 16-bit enum fields (e.g. SFF-8636/8472 Format ID), else 1 byte.
    pub fn enum_wire_bytes(self) -> usize {
        if self.size_bytes == Some(2) {
            2
        } else {
            1
        }
    }

    /// Whether variable-extent payload types (`Ascii`, `Bytes`, `Composite`)
    /// have an explicit `size_bytes`. Non-payload types always return `true`.
    pub fn has_known_byte_extent(self) -> bool {
        !matches!(
            self.ty,
            FieldType::Ascii | FieldType::Bytes | FieldType::Composite
        ) || self.size_bytes.is_some()
    }

    /// Stricter C-array extent check: `Ascii` and `Bytes` must have a non-zero
    /// `size_bytes`.
    pub fn has_nonzero_byte_extent(self) -> bool {
        !matches!(self.ty, FieldType::Ascii | FieldType::Bytes)
            || self.size_bytes.is_some_and(|n| n > 0)
    }

    /// Lower a `Bitmap` field's layout into either a sub-byte bit slice or a
    /// whole-byte big-endian extent.
    pub fn bitmap_layout(self, is_bit_slice: bool) -> BitmapLayout {
        if is_bit_slice {
            let width = self.packed_bits();
            BitmapLayout::BitSlice {
                width,
                mask: mask_for_bits(width),
            }
        } else {
            BitmapLayout::WholeBytes {
                size: self.size_bytes.unwrap_or(1) as usize,
            }
        }
    }

    /// Lower this wire shape into a canonical [`LoweredWireKind`].
    pub fn wire_kind(self, is_bit_slice: bool) -> LoweredWireKind {
        match self.ty {
            FieldType::Bool => LoweredWireKind::Bool,
            FieldType::U2
            | FieldType::U3
            | FieldType::U4
            | FieldType::U5
            | FieldType::U6
            | FieldType::U7 => {
                let width = self.packed_bits();
                LoweredWireKind::BitSlice {
                    width,
                    mask: mask_for_bits(width),
                    is_bitmap: false,
                }
            }
            FieldType::U8 => LoweredWireKind::Int {
                size: 1,
                signed: false,
                endian: Endian::Big,
            },
            FieldType::I8 => LoweredWireKind::Int {
                size: 1,
                signed: true,
                endian: Endian::Big,
            },
            FieldType::U16Be => LoweredWireKind::Int {
                size: 2,
                signed: false,
                endian: Endian::Big,
            },
            FieldType::I16Be => LoweredWireKind::Int {
                size: 2,
                signed: true,
                endian: Endian::Big,
            },
            FieldType::U16Le => LoweredWireKind::Int {
                size: 2,
                signed: false,
                endian: Endian::Little,
            },
            FieldType::U32Be => LoweredWireKind::Int {
                size: 4,
                signed: false,
                endian: Endian::Big,
            },
            FieldType::I32Be => LoweredWireKind::Int {
                size: 4,
                signed: true,
                endian: Endian::Big,
            },
            FieldType::U64Le => LoweredWireKind::Int {
                size: 8,
                signed: false,
                endian: Endian::Little,
            },
            FieldType::U64Be => LoweredWireKind::Int {
                size: 8,
                signed: false,
                endian: Endian::Big,
            },
            FieldType::F16Be => LoweredWireKind::Raw16Be { is_f16: true },
            FieldType::X16Be => LoweredWireKind::Raw16Be { is_f16: false },
            FieldType::EnumRef => LoweredWireKind::EnumRef {
                size: self.enum_wire_bytes(),
            },
            FieldType::Bitmap => match self.bitmap_layout(is_bit_slice) {
                BitmapLayout::BitSlice { width, mask } => LoweredWireKind::BitSlice {
                    width,
                    mask,
                    is_bitmap: true,
                },
                BitmapLayout::WholeBytes { size } => LoweredWireKind::BitmapBytes { size },
            },
            FieldType::Ascii => LoweredWireKind::Ascii {
                size: self.size_bytes.unwrap_or(1) as usize,
            },
            FieldType::Bytes => LoweredWireKind::Bytes {
                size: self.size_bytes.unwrap_or(1) as usize,
                is_composite: false,
            },
            FieldType::Composite => LoweredWireKind::Bytes {
                size: self.size_bytes.unwrap_or(1) as usize,
                is_composite: true,
            },
        }
    }

    /// Lower a concrete resolved [`Position`] into a canonical [`LoweredFieldOp`].
    pub fn lower_op(self, position: Position) -> LoweredFieldOp {
        LoweredFieldOp {
            kind: self.wire_kind(self.is_bit_slice(position)),
            byte: position.byte as usize,
            bit: position.bit_offset() as u32,
        }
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

    pub fn has_known_byte_extent(self) -> bool {
        self.wire.has_known_byte_extent()
    }

    pub fn has_nonzero_byte_extent(self) -> bool {
        self.wire.has_nonzero_byte_extent()
    }

    /// True if any bit offset or explicit bit width is declared on this field.
    pub fn has_bit_addressing(self) -> bool {
        self.bit.recorded.is_some()
            || self.bit.expression.is_some()
            || self.wire.declared_bit_width.is_some()
    }

    /// True if this field is a `Bytes` field carrying bit addressing (rejected
    /// by C byte-array emission).
    pub fn is_bit_addressed_bytes(self) -> bool {
        matches!(self.wire.ty, FieldType::Bytes) && self.has_bit_addressing()
    }

    /// Lowered wire kind for field-level type/import classification (before
    /// per-instance position resolution).
    pub fn field_wire_kind(self) -> LoweredWireKind {
        self.wire.wire_kind(self.has_bit_addressing())
    }

    /// Resolve a non-negative scalar read position for a field with known byte extent.
    pub fn scalar_read_position(self) -> Option<Position> {
        if !self.has_known_byte_extent() {
            return None;
        }
        self.scalar_position().filter(|p| p.byte >= 0)
    }

    /// Resolve all non-negative read positions for an instanced field with known byte extent.
    pub fn instance_read_positions(self) -> Option<Vec<Position>> {
        if !self.has_known_byte_extent() {
            return None;
        }
        let inst = self.instances?;
        let mut positions = Vec::with_capacity(inst.count() as usize);
        for i in inst.indices() {
            let pos = self.instance_position(i).ok()?;
            if pos.byte < 0 || pos.bit_offset() < 0 {
                return None;
            }
            positions.push(pos);
        }
        Some(positions)
    }

    /// Resolve all writable positions for an instanced setter with known byte extent.
    pub fn instance_setter_positions(self) -> Option<Vec<Position>> {
        if !self.setter_eligible || !self.has_known_byte_extent() {
            return None;
        }
        let inst = self.instances?;
        let mut positions = Vec::with_capacity(inst.count() as usize);
        for i in inst.indices() {
            positions.push(self.instance_setter_position(i)?);
        }
        Some(positions)
    }

    /// Check that a byte extent of `size` bytes at `pos` fits within `0..=page_size`.
    pub fn fits_in_page(pos: Position, size: usize, page_size: i64) -> bool {
        if pos.byte < 0 || page_size < 0 {
            return false;
        }
        (pos.byte as usize)
            .checked_add(size)
            .is_some_and(|end| end <= page_size as usize)
    }

    /// Lower a fixed-offset scalar/bitmap field for C supplied-range readers.
    pub fn lower_c_supplied_fixed(self) -> Option<LoweredCSuppliedReader<'a>> {
        let pos = self.scalar_position()?;
        let flat_offset = u32::try_from(pos.flat_byte).ok()?;
        let (kind, span_len) = match &self.wire.ty {
            FieldType::Ascii if self.source.variants.is_none() => {
                let size = self.wire.size_bytes? as usize;
                (CSuppliedKind::Ascii(size), size)
            }
            FieldType::Bytes if self.source.variants.is_none() => {
                let size = self.wire.size_bytes? as usize;
                (CSuppliedKind::Bytes(size), size)
            }
            FieldType::U16Be if self.wire.size_bytes == Some(2) && pos.bit.is_none() => {
                (CSuppliedKind::U16Be, 2)
            }
            FieldType::I16Be if self.wire.size_bytes == Some(2) && pos.bit.is_none() => {
                (CSuppliedKind::I16Be, 2)
            }
            FieldType::U16Le if self.wire.size_bytes == Some(2) && pos.bit.is_none() => {
                (CSuppliedKind::U16Le, 2)
            }
            FieldType::U32Be | FieldType::I32Be
                if self.wire.size_bytes == Some(4) && pos.bit.is_none() =>
            {
                (
                    CSuppliedKind::BigEndian {
                        size: 4,
                        signed: *self.wire.ty == FieldType::I32Be,
                    },
                    4,
                )
            }
            FieldType::Bitmap => match (
                self.wire.size_bytes,
                pos.bit.and_then(|b| u32::try_from(b).ok()),
                self.wire.declared_bit_width,
            ) {
                (Some(1), None, _) => (CSuppliedKind::BitmapByte, 1),
                (Some(size @ 2..=8), None, _) => (
                    CSuppliedKind::BigEndian {
                        size: size as usize,
                        signed: false,
                    },
                    size as usize,
                ),
                (None | Some(1), Some(shift), Some(width @ 1..=7)) if shift <= 8 - width => (
                    CSuppliedKind::BitmapBitSlice {
                        shift,
                        width,
                        mask: (1u32 << width) - 1,
                    },
                    1,
                ),
                _ => return None,
            },
            _ => return None,
        };
        Some(LoweredCSuppliedReader {
            field_name: &self.source.name,
            flat_offset,
            span_len,
            kind,
        })
    }

    /// Lower an instanced sub-byte `Bitmap` field for C supplied-range readers.
    pub fn lower_c_supplied_instanced(self) -> Option<LoweredCSuppliedReader<'a>> {
        let inst = self.instances?;
        let width = self.wire.declared_bit_width?;
        if !matches!(self.wire.ty, FieldType::Bitmap)
            || width == 0
            || width >= 8
            || self.source.variants.is_some()
            || self.byte.expression.is_none()
        {
            return None;
        }
        let mut slots = Vec::with_capacity(inst.count() as usize);
        for idx in inst.indices() {
            let pos = self.instance_position(idx).ok()?;
            let flat = u32::try_from(pos.flat_byte).ok()?;
            let shift = u32::try_from(pos.bit_offset()).ok()?;
            slots.push((flat, shift));
        }
        let lowest = slots.iter().map(|&(flat, _)| flat).min()?;
        let highest = slots.iter().map(|&(flat, _)| flat).max()?;
        let span_len = (highest - lowest + 1) as usize;
        Some(LoweredCSuppliedReader {
            field_name: &self.source.name,
            flat_offset: lowest,
            span_len,
            kind: CSuppliedKind::InstancedBitmapBits {
                width,
                mask: (1u32 << width) - 1,
                slots,
            },
        })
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
            enum_inline_coverage: None,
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

    #[test]
    fn checksum_plan_validates_bounds_and_caps_unspecified_size() {
        use crate::ir::pages::PageSchema;

        let mut chk = sample_field(FieldType::U8);
        chk.name = "cc_ext".into();
        chk.offset = Some(255);
        chk.encoding = Some(
            serde_norway::from_str("kind: checksum\nalgorithm: sum8\ncovers_range: [128, 254]\n")
                .unwrap(),
        );
        let schema = PageSchema {
            spec: None,
            provenance: None,
            schema: "openxcvr.page.v1".into(),
            kind: "page".into(),
            id: "TestPage".into(),
            title: "Test".into(),
            page_address: "lower".into(),
            checked_c: false,
            size_bytes: None,
            field_includes: vec![],
            fields: vec![chk],
            present_when: None,
            banking: None,
            bank_limits: None,
            page_select: None,
            page_select_field: None,
            source_path: None,
        };
        let plan = DecodedPage::new(&schema).checksum_plan();
        assert_eq!(plan.required_len, 256);
        assert_eq!(
            plan.entries,
            vec![ChecksumEntry {
                target_idx: 255,
                start_idx: 128,
                end_idx: 254,
            }]
        );
    }

    #[test]
    fn wire_kind_and_bitmap_layout_lower_consistently() {
        let mut enum2 = sample_field(FieldType::EnumRef);
        enum2.size_bytes = Some(2);
        assert_eq!(
            DecodedField::new(&enum2, 128).field_wire_kind(),
            LoweredWireKind::EnumRef { size: 2 }
        );

        let mut bm_bytes = sample_field(FieldType::Bitmap);
        bm_bytes.size_bytes = Some(4);
        assert_eq!(
            DecodedField::new(&bm_bytes, 128).field_wire_kind(),
            LoweredWireKind::BitmapBytes { size: 4 }
        );

        let mut bm_bits = sample_field(FieldType::Bitmap);
        bm_bits.bit_offset = Some(4);
        bm_bits.bit_width = Some(4);
        assert_eq!(
            DecodedField::new(&bm_bits, 128).field_wire_kind(),
            LoweredWireKind::BitSlice {
                width: 4,
                mask: 0xF,
                is_bitmap: true,
            }
        );
    }
}
