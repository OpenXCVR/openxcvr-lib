//! Linux GPIO character-device v2 ABI from the kernel's `include/uapi/linux/gpio.h`.
//!
//! The `align(8)` layouts mirror `__aligned_u64` even on 32-bit targets
//! that naturally align `u64` to 4 bytes. No kernel calls are made here.

use std::mem::{align_of, offset_of, size_of};

/// Size of an ABI name or consumer-label field (`GPIO_MAX_NAME_SIZE`).
pub const NAME_SIZE: usize = 32;
/// Maximum lines in a request (`GPIO_V2_LINES_MAX`).
pub const LINES_MAX: usize = 64;
/// Maximum attributes in a line configuration (`GPIO_V2_LINE_NUM_ATTRS_MAX`).
pub const ATTRS_MAX: usize = 10;

/// Line is in use and not available to request (line information only).
pub const FLAG_USED: u64 = 1 << 0;
/// The logical active state is physical low.
pub const FLAG_ACTIVE_LOW: u64 = 1 << 1;
/// Input direction.
pub const FLAG_INPUT: u64 = 1 << 2;
/// Output direction.
pub const FLAG_OUTPUT: u64 = 1 << 3;
/// Detect inactive-to-active edges.
pub const FLAG_EDGE_RISING: u64 = 1 << 4;
/// Detect active-to-inactive edges.
pub const FLAG_EDGE_FALLING: u64 = 1 << 5;
/// Open-drain output drive.
pub const FLAG_OPEN_DRAIN: u64 = 1 << 6;
/// Open-source output drive.
pub const FLAG_OPEN_SOURCE: u64 = 1 << 7;
/// Pull-up bias.
pub const FLAG_BIAS_PULL_UP: u64 = 1 << 8;
/// Pull-down bias.
pub const FLAG_BIAS_PULL_DOWN: u64 = 1 << 9;
/// Disable bias.
pub const FLAG_BIAS_DISABLED: u64 = 1 << 10;
/// Use `CLOCK_REALTIME` for event timestamps instead of `CLOCK_MONOTONIC`.
pub const FLAG_EVENT_CLOCK_REALTIME: u64 = 1 << 11;
/// Use the hardware timestamping engine for event timestamps.
pub const FLAG_EVENT_CLOCK_HTE: u64 = 1 << 12;

/// Attribute holds an override for the default line flags.
pub const ATTR_FLAGS: u32 = 1;
/// Attribute holds initial logical output values by request index.
pub const ATTR_OUTPUT_VALUES: u32 = 2;
/// Attribute holds a debounce period in microseconds.
pub const ATTR_DEBOUNCE: u32 = 3;

/// Event ID for an inactive-to-active transition.
pub const EVENT_RISING_EDGE: u32 = 1;
/// Event ID for an active-to-inactive transition.
pub const EVENT_FALLING_EDGE: u32 = 2;

/// `struct gpiochip_info`.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct ChipInfo {
    /// NUL-terminated kernel name, as bytes.
    pub name: [u8; NAME_SIZE],
    /// NUL-terminated functional label, as bytes (may be empty).
    pub label: [u8; NAME_SIZE],
    /// Number of GPIO lines on the chip.
    pub lines: u32,
}

/// `struct gpio_v2_line_values`.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C, align(8))]
pub struct LineValues {
    /// Logical values (1 active, 0 inactive) by index in the request offsets.
    pub bits: u64,
    /// Which indices in `bits` to get or set.
    pub mask: u64,
}

/// `struct gpio_v2_line_attribute`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C, align(8))]
pub struct LineAttribute {
    /// Known identifiers are [`ATTR_FLAGS`], [`ATTR_OUTPUT_VALUES`] and [`ATTR_DEBOUNCE`].
    pub id: u32,
    /// Reserved; zero on input.
    pub padding: u32,
    /// ABI union storage. Flags and output values occupy all 64 bits. For
    /// debounce, the native-endian `u32` occupies the first four bytes of
    /// `value.to_ne_bytes()`; the other four bytes must be zero on input.
    pub value: u64,
}

/// `struct gpio_v2_line_config_attribute`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C, align(8))]
pub struct LineConfigAttribute {
    /// The attribute to apply.
    pub attr: LineAttribute,
    /// Which indices in the request offsets the attribute applies to.
    pub mask: u64,
}

/// `struct gpio_v2_line_config`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C, align(8))]
pub struct LineConfig {
    /// Default line flags applied unless overridden by a flags attribute.
    pub flags: u64,
    /// Number of valid entries at the start of `attrs`.
    pub num_attrs: u32,
    /// Reserved; zero on input.
    pub padding: [u32; 5],
    /// Per-line attributes. The first attribute of each kind for a line wins.
    pub attrs: [LineConfigAttribute; ATTRS_MAX],
}

/// `struct gpio_v2_line_request`. This raw layout does not own its `fd`.
#[repr(C, align(8))]
pub struct RawLineRequest {
    /// Requested chip-relative offsets in bitmap index order.
    pub offsets: [u32; LINES_MAX],
    /// NUL-terminated consumer label, as bytes.
    pub consumer: [u8; NAME_SIZE],
    /// Configuration to apply on acquisition.
    pub config: LineConfig,
    /// Number of valid entries at the start of `offsets`.
    pub num_lines: u32,
    /// Suggested event buffer capacity; zero uses the kernel default.
    pub event_buffer_size: u32,
    /// Reserved; zero on input.
    pub padding: [u32; 5],
    /// Output: new anonymous descriptor on ioctl success.
    pub fd: i32,
}

/// `struct gpio_v2_line_info`.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C, align(8))]
pub struct LineInfo {
    /// NUL-terminated line name, as bytes (may be empty).
    pub name: [u8; NAME_SIZE],
    /// NUL-terminated consumer label, as bytes (may be empty even when used).
    pub consumer: [u8; NAME_SIZE],
    /// Chip-relative offset (also the ioctl input).
    pub offset: u32,
    /// Number of valid entries at the start of `attrs`.
    pub num_attrs: u32,
    /// Current kernel line flags; a snapshot, not a reservation.
    pub flags: u64,
    /// Current per-line attributes.
    pub attrs: [LineAttribute; ATTRS_MAX],
    /// Reserved.
    pub padding: [u32; 4],
}

/// `struct gpio_v2_line_event`.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C, align(8))]
pub struct LineEvent {
    /// Estimated edge timestamp in ns; monotonic unless configured otherwise.
    pub timestamp_ns: u64,
    /// Event identifier (e.g. [`EVENT_RISING_EDGE`] or [`EVENT_FALLING_EDGE`]).
    pub id: u32,
    /// Chip-relative offset, not a request bitmap index.
    pub offset: u32,
    /// Sequence number across events for this request.
    pub seqno: u32,
    /// Sequence number across events for this line.
    pub line_seqno: u32,
    /// Reserved.
    pub padding: [u32; 6],
}

macro_rules! assert_layout {
    ($ty:ty, $size:literal, $align:literal, $($field:ident: $offset:literal),+ $(,)?) => {
        const _: () = {
            assert!(size_of::<$ty>() == $size);
            assert!(align_of::<$ty>() == $align);
            $(assert!(offset_of!($ty, $field) == $offset);)+
        };
    };
}

assert_layout!(ChipInfo, 68, 4, name: 0, label: 32, lines: 64);
assert_layout!(LineValues, 16, 8, bits: 0, mask: 8);
assert_layout!(LineAttribute, 16, 8, id: 0, padding: 4, value: 8);
assert_layout!(LineConfigAttribute, 24, 8, attr: 0, mask: 16);
assert_layout!(LineConfig, 272, 8, flags: 0, num_attrs: 8, padding: 12, attrs: 32);
assert_layout!(RawLineRequest, 592, 8, offsets: 0, consumer: 256, config: 288,
    num_lines: 560, event_buffer_size: 564, padding: 568, fd: 588);
assert_layout!(LineInfo, 256, 8, name: 0, consumer: 32, offset: 64, num_attrs: 68,
    flags: 72, attrs: 80, padding: 240);
assert_layout!(LineEvent, 48, 8, timestamp_ns: 0, id: 8, offset: 12, seqno: 16,
    line_seqno: 20, padding: 24);

// asm-generic/ioctl.h uses 14 size bits and READ=2, WRITE=1. The ioctl.h
// headers for MIPS, PowerPC and SPARC use 13 size bits and READ=2, WRITE=4
// (SPARC overlaps the size and NONE bits, which does not affect these ioctls).
const LEGACY_IOC: bool = cfg!(any(
    target_arch = "mips",
    target_arch = "mips32r6",
    target_arch = "mips64",
    target_arch = "mips64r6",
    target_arch = "powerpc",
    target_arch = "powerpc64",
    target_arch = "sparc",
    target_arch = "sparc64",
));

const fn ioctl<T>(number: u32, write: bool) -> u32 {
    let (dir_shift, write_bit) = if LEGACY_IOC { (29, 4) } else { (30, 1) };
    let dir = if write { 2 | write_bit } else { 2 };
    (dir << dir_shift) | ((size_of::<T>() as u32) << 16) | (0xb4 << 8) | number
}

/// `_IOR(0xB4, 0x01, struct gpiochip_info)` on a gpiochip descriptor.
pub const GPIO_GET_CHIPINFO_IOCTL: u32 = ioctl::<ChipInfo>(0x01, false);
/// `_IOWR(0xB4, 0x05, struct gpio_v2_line_info)` on a gpiochip descriptor.
pub const GPIO_V2_GET_LINEINFO_IOCTL: u32 = ioctl::<LineInfo>(0x05, true);
/// `_IOWR(0xB4, 0x07, struct gpio_v2_line_request)` on a gpiochip descriptor.
pub const GPIO_V2_GET_LINE_IOCTL: u32 = ioctl::<RawLineRequest>(0x07, true);
/// `_IOWR(0xB4, 0x0E, struct gpio_v2_line_values)` on a request descriptor.
pub const GPIO_V2_LINE_GET_VALUES_IOCTL: u32 = ioctl::<LineValues>(0x0e, true);
/// `_IOWR(0xB4, 0x0F, struct gpio_v2_line_values)` on a request descriptor.
pub const GPIO_V2_LINE_SET_VALUES_IOCTL: u32 = ioctl::<LineValues>(0x0f, true);

// linux/gpio.h's five ioctl macros expanded with the two ioctl.h encodings.
const _: () = {
    let chipinfo = if LEGACY_IOC { 0x4044_b401 } else { 0x8044_b401 };
    assert!(GPIO_GET_CHIPINFO_IOCTL == chipinfo);
    assert!(GPIO_V2_GET_LINEINFO_IOCTL == 0xc100_b405);
    assert!(GPIO_V2_GET_LINE_IOCTL == 0xc250_b407);
    assert!(GPIO_V2_LINE_GET_VALUES_IOCTL == 0xc010_b40e);
    assert!(GPIO_V2_LINE_SET_VALUES_IOCTL == 0xc010_b40f);
};
