use std::cell::RefCell;

use openxcvr_core::{
    error::{IoError, ModuleError},
    module::Module,
    rev::Rev,
    transport::{Transport, I2C_ADDR_MODULE},
    types::{ChecksumEntry, ChecksumStatus, LaneFlags, LaneStatus, ModuleFlags, VendorInfo},
};

use crate::adapter::{Cdb, CdbCommand};
use crate::ctx::Ctx;
use crate::error::CmisError;
// Lower memory, Page 00h (Administrative), Page 11h (Lane Status) and the
// Page 01h (Advertising) bias factor are VERSIONED surfaces: the flat
// union types mix fields across CMIS 3.0..5.3 with no type-level say in
// which is real for the module in hand. `read_lower`, `read_page_00h`,
// `read_page_11h_lanes`, `read_page_11h_flags` and `tx_bias_multiplier` never
// decode the flat union types (or raw byte shifts); instead they select the
// revision-specialised generated reader for the frozen `ctx.detected_rev`
// and project only the fields this module consumes — see
// [`LowerCommon`]/`project_lower!`, [`Page00Common`]/`project_page_00!`,
// [`Page11LaneFields`]/`project_page_11_lanes!`,
// [`Page11FlagFields`]/`project_page_11_flags!`, and
// `project_page_01_bias!` below.
// Physical 128-byte upper-page acquisition qualification remains separate
// from this decoder type dispatch: dispatch decides WHICH generated reader
// decodes a page, not how the page's bytes are acquired — non-identity
// Page00 fields and legacy 128-byte upper-read acquisition collateral
// (bytes 223..255) remain uncertified/open.

/// Private common projection of the Lower-memory page: the ten raw fields
/// this module's public accessors consume, projected from the
/// revision-specialised generated reader
/// (`generated::v{rev}::CmisLowerMemory`) selected by the frozen detect-once
/// `ctx.detected_rev`. The field names and Rust types are identical across
/// all six admitted revision readers — implementation/type compatibility,
/// NOT a claim of identical protocol semantics across revisions.
#[derive(Debug)]
struct LowerCommon {
    sff8024_identifier: crate::generated::Sff8024Identifier,
    cmis_revision: u8,
    memory_model: bool,
    temp_mon_value: i16,
    vcc_mon_voltage: u16,
    interrupt_deasserted: bool,
    temp_mon_high_alarm_flag: bool,
    temp_mon_low_alarm_flag: bool,
    vcc_mon_high_alarm_flag: bool,
    vcc_mon_low_alarm_flag: bool,
}

/// Project the ten Lower-memory fields this module actually consumes from
/// a revision-specialised generated `CmisLowerMemory` page. `$page` names
/// the concrete generated type (e.g. `generated::v4_0::CmisLowerMemory`);
/// field access stays compiler-checked against that type — no offsets,
/// masks, scaling or semantic remaps are duplicated here. The `cfg(test)`
/// statement records the actually decoded page's compiler-derived type at
/// this real boundary for the dispatch tests; release builds carry no
/// witness.
macro_rules! project_lower {
    ($buf:expr, $page:path) => {{
        let page = <$page>::decode($buf);
        #[cfg(test)]
        record_decoded_lower_type(std::any::type_name_of_val(&page));
        LowerCommon {
            sff8024_identifier: page.sff8024_identifier,
            cmis_revision: page.cmis_revision,
            memory_model: page.memory_model,
            temp_mon_value: page.temp_mon_value,
            vcc_mon_voltage: page.vcc_mon_voltage,
            interrupt_deasserted: page.interrupt_deasserted,
            temp_mon_high_alarm_flag: page.temp_mon_high_alarm_flag,
            temp_mon_low_alarm_flag: page.temp_mon_low_alarm_flag,
            vcc_mon_high_alarm_flag: page.vcc_mon_high_alarm_flag,
            vcc_mon_low_alarm_flag: page.vcc_mon_low_alarm_flag,
        }
    }};
}

/// Private common projection of Page 00h (Administrative): the nine raw
/// identity fields consumed by [`Module::vendor_info`], projected from the
/// revision-specialised generated reader
/// (`generated::v{rev}::CmisPage00hAdministrative`) selected by the frozen
/// detect-once `ctx.detected_rev`. The field names and Rust types are
/// identical across all six admitted revision readers. Non-identity Page00
/// fields and legacy 128-byte upper-read acquisition collateral
/// (bytes 223..255) remain uncertified/open; `read_lower`, `read_page_11h`
/// and `tx_bias_multiplier` dispatch the per-revision readers the same way
/// (see the module docs above).
#[derive(Debug)]
struct Page00Common {
    vendor_name: [u8; 16],
    vendor_oui: [u8; 3],
    vendor_pn: [u8; 16],
    vendor_rev: [u8; 2],
    vendor_sn: [u8; 16],
    date_code_year: [u8; 2],
    date_code_month: [u8; 2],
    date_code_day_of_month: [u8; 2],
    date_code_lot_code: [u8; 2],
}

/// Project the nine Page 00h identity fields this module actually consumes
/// from a revision-specialised generated `CmisPage00hAdministrative` page.
/// `$page` names the concrete generated type (e.g.
/// `generated::v4_0::CmisPage00hAdministrative`); field access stays
/// compiler-checked against that type — no offsets, masks, or semantic
/// remaps are duplicated here. The `cfg(test)` statement records the
/// actually decoded page's compiler-derived type at this real boundary for
/// the dispatch tests; release builds carry no witness.
macro_rules! project_page_00 {
    ($buf:expr, $page:path) => {{
        let page = <$page>::decode($buf);
        #[cfg(test)]
        record_decoded_page00_type(std::any::type_name_of_val(&page));
        Page00Common {
            vendor_name: page.vendor_name,
            vendor_oui: page.vendor_oui,
            vendor_pn: page.vendor_pn,
            vendor_rev: page.vendor_rev,
            vendor_sn: page.vendor_sn,
            date_code_year: page.date_code_year,
            date_code_month: page.date_code_month,
            date_code_day_of_month: page.date_code_day_of_month,
            date_code_lot_code: page.date_code_lot_code,
        }
    }};
}

// cfg(test) observer for the Lower dispatch tests: records the
// compiler-derived type name of the ACTUAL Lower page value decoded on the
// real `read_lower` path, so tests compare compiler-derived types rather
// than hand-written labels. Compiled out of release builds entirely.
#[cfg(test)]
thread_local! {
    static DECODED_LOWER_TYPES: RefCell<Vec<&'static str>> =
        const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn record_decoded_lower_type(ty: &'static str) {
    DECODED_LOWER_TYPES.with(|log| log.borrow_mut().push(ty));
}

#[cfg(test)]
fn take_decoded_lower_types() -> Vec<&'static str> {
    DECODED_LOWER_TYPES.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

// cfg(test) observer for the Page 00h dispatch tests: records the
// compiler-derived type name of the ACTUAL Page 00h value decoded on the
// real `read_page_00h` path, so tests compare compiler-derived types rather
// than hand-written labels. Compiled out of release builds entirely.
#[cfg(test)]
thread_local! {
    static DECODED_PAGE00_TYPES: RefCell<Vec<&'static str>> =
        const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn record_decoded_page00_type(ty: &'static str) {
    DECODED_PAGE00_TYPES.with(|log| log.borrow_mut().push(ty));
}

#[cfg(test)]
fn take_decoded_page00_types() -> Vec<&'static str> {
    DECODED_PAGE00_TYPES.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

/// Per-lane status, fault/LOS/LOL flag, and monitor fields consumed by
/// [`Module::lanes`] (10 fields), projected strictly from Page 11h spans
/// `[(128, 4), (135, 4), (147, 2), (154, 48)]` of the revision-specialised
/// generated reader (`generated::v{rev}::CmisPage11hLaneStatus`).
///
/// Spans `(128, 4)` (data-path state) and `(154, 48)` (Tx/Rx optical power and
/// laser bias monitors) are non-CoR; `(135, 4)` (Tx failure/LOS/LOL/EQ flags)
/// and `(147, 2)` (Rx LOS/LOL flags at bytes `147..=148`) are CoR flags
/// explicitly returned in [`LaneStatus`]. The separate alarm/warning CoR flag
/// spans `[(139, 8), (149, 4)]` (bytes `139..=146` and `149..=152`, owned by
/// [`Module::flags`]) and bytes `134`/`153` are skipped so `lanes()` never
/// clears alarm flags. Keeping lane fields separate from [`Page11FlagFields`]
/// ensures `lanes()` cannot access unread alarm-flag bytes at compile time.
#[derive(Debug, PartialEq, Eq)]
struct Page11LaneFields {
    dp_state_host_lane: [crate::generated::CmisDataPathState; 8],
    los_flag_tx: [bool; 8],
    cdr_lol_flag_tx: [bool; 8],
    adaptive_input_eq_fail_flag_tx: [bool; 8],
    cdr_lol_flag_rx: [bool; 8],
    optical_power_tx: [u16; 8],
    optical_power_rx: [u16; 8],
    laser_bias_tx: [u16; 8],
    failure_flag_tx: [bool; 8],
    los_flag_rx: [bool; 8],
}

/// Per-lane alarm/warning flag fields consumed by [`Module::flags`], projected
/// strictly from the Page 11h flag spans `[(139, 8), (149, 4)]` of the
/// revision-specialised generated reader. Keeping flag fields separate from
/// [`Page11LaneFields`] ensures `flags()` cannot access unread lane-status or
/// monitor bytes at compile time.
#[derive(Debug, PartialEq, Eq)]
struct Page11FlagFields {
    optical_power_high_alarm_flag_tx: [bool; 8],
    optical_power_low_alarm_flag_tx: [bool; 8],
    optical_power_high_warning_flag_tx: [bool; 8],
    optical_power_low_warning_flag_tx: [bool; 8],
    optical_power_high_alarm_flag_rx: [bool; 8],
    optical_power_low_alarm_flag_rx: [bool; 8],
    optical_power_high_warning_flag_rx: [bool; 8],
    optical_power_low_warning_flag_rx: [bool; 8],
    laser_bias_high_alarm_flag_tx: [bool; 8],
    laser_bias_low_alarm_flag_tx: [bool; 8],
    laser_bias_high_warning_flag_tx: [bool; 8],
    laser_bias_low_warning_flag_tx: [bool; 8],
}

const PAGE11_LANE_SPANS: &[(u8, usize)] = &[(128, 4), (135, 4), (147, 2), (154, 48)];
const PAGE11_FLAG_SPANS: &[(u8, usize)] = &[(139, 8), (149, 4)];

/// Project only the ten Page 11h fields [`Module::lanes`] consumes from a
/// revision-specialised generated `CmisPage11hLaneStatus` page.
macro_rules! project_page_11_lanes {
    ($buf:expr, $page:path) => {{
        let page = <$page>::decode($buf);
        #[cfg(test)]
        record_decoded_page11_type(std::any::type_name_of_val(&page));
        Page11LaneFields {
            dp_state_host_lane: page.dp_state_host_lane,
            los_flag_tx: page.los_flag_tx,
            cdr_lol_flag_tx: page.cdr_lol_flag_tx,
            adaptive_input_eq_fail_flag_tx: page.adaptive_input_eq_fail_flag_tx,
            cdr_lol_flag_rx: page.cdr_lol_flag_rx,
            optical_power_tx: page.optical_power_tx,
            optical_power_rx: page.optical_power_rx,
            laser_bias_tx: page.laser_bias_tx,
            failure_flag_tx: page.failure_flag_tx,
            los_flag_rx: page.los_flag_rx,
        }
    }};
}

/// Project only the twelve Page 11h alarm/warning fields [`Module::flags`]
/// consumes from a revision-specialised generated `CmisPage11hLaneStatus` page.
macro_rules! project_page_11_flags {
    ($buf:expr, $page:path) => {{
        let page = <$page>::decode($buf);
        #[cfg(test)]
        record_decoded_page11_type(std::any::type_name_of_val(&page));
        Page11FlagFields {
            optical_power_high_alarm_flag_tx: page.optical_power_high_alarm_flag_tx,
            optical_power_low_alarm_flag_tx: page.optical_power_low_alarm_flag_tx,
            optical_power_high_warning_flag_tx: page.optical_power_high_warning_flag_tx,
            optical_power_low_warning_flag_tx: page.optical_power_low_warning_flag_tx,
            optical_power_high_alarm_flag_rx: page.optical_power_high_alarm_flag_rx,
            optical_power_low_alarm_flag_rx: page.optical_power_low_alarm_flag_rx,
            optical_power_high_warning_flag_rx: page.optical_power_high_warning_flag_rx,
            optical_power_low_warning_flag_rx: page.optical_power_low_warning_flag_rx,
            laser_bias_high_alarm_flag_tx: page.laser_bias_high_alarm_flag_tx,
            laser_bias_low_alarm_flag_tx: page.laser_bias_low_alarm_flag_tx,
            laser_bias_high_warning_flag_tx: page.laser_bias_high_warning_flag_tx,
            laser_bias_low_warning_flag_tx: page.laser_bias_low_warning_flag_tx,
        }
    }};
}

macro_rules! cmis_rev_page_decoder {
    ($rev:expr, $page:ident, $project:ident, $out:ty) => {{
        use Rev as R;
        let decode: fn(&[u8; 128]) -> $out = match $rev {
            R::CMIS_3_0 => |buf| $project!(buf, crate::generated::v3_0::$page),
            R::CMIS_4_0 => |buf| $project!(buf, crate::generated::v4_0::$page),
            R::CMIS_5_0 => |buf| $project!(buf, crate::generated::v5_0::$page),
            R::CMIS_5_1 => |buf| $project!(buf, crate::generated::v5_1::$page),
            R::CMIS_5_2 => |buf| $project!(buf, crate::generated::v5_2::$page),
            R::CMIS_5_3 => |buf| $project!(buf, crate::generated::v5_3::$page),
            R::CMIS_5_4 => |buf| $project!(buf, crate::generated::v5_4::$page),
            _ => return Err(ModuleError::Unsupported),
        };
        Ok::<fn(&[u8; 128]) -> $out, ModuleError>(decode)
    }};
}

fn page11_lane_decoder(rev: Rev) -> Result<fn(&[u8; 128]) -> Page11LaneFields, ModuleError> {
    cmis_rev_page_decoder!(
        rev,
        CmisPage11hLaneStatus,
        project_page_11_lanes,
        Page11LaneFields
    )
}

fn page11_flag_decoder(rev: Rev) -> Result<fn(&[u8; 128]) -> Page11FlagFields, ModuleError> {
    cmis_rev_page_decoder!(
        rev,
        CmisPage11hLaneStatus,
        project_page_11_flags,
        Page11FlagFields
    )
}

/// Project the single Page 01h (Advertising) field this module consumes —
/// `tx_bias_current_scaling_factor` — from a revision-specialised
/// generated `CmisPage01hAdvertising` page, so the schema-owned field
/// replaces the hand-rolled `(buf[160 - 128] >> 3) & 0x03` byte shift.
/// `$page` names the concrete generated type (e.g.
/// `generated::v4_0::CmisPage01hAdvertising`); field access stays
/// compiler-checked against that type. The `cfg(test)` statement records
/// the actually decoded page's compiler-derived type at this real boundary
/// for the dispatch tests; release builds carry no witness.
macro_rules! project_page_01_bias {
    ($buf:expr, $page:path) => {{
        let page = <$page>::decode($buf);
        #[cfg(test)]
        record_decoded_page01_type(std::any::type_name_of_val(&page));
        page.tx_bias_current_scaling_factor
    }};
}

// cfg(test) observer for the Page 11h dispatch tests: records the
// compiler-derived type name of the ACTUAL Page 11h value decoded on the
// real `read_page_11h` path, so tests compare compiler-derived types rather
// than hand-written labels. Compiled out of release builds entirely.
#[cfg(test)]
thread_local! {
    static DECODED_PAGE11_TYPES: RefCell<Vec<&'static str>> =
        const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn record_decoded_page11_type(ty: &'static str) {
    DECODED_PAGE11_TYPES.with(|log| log.borrow_mut().push(ty));
}

#[cfg(test)]
fn take_decoded_page11_types() -> Vec<&'static str> {
    DECODED_PAGE11_TYPES.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

// cfg(test) observer for the Page 01h dispatch tests: records the
// compiler-derived type name of the ACTUAL Page 01h value decoded on the
// real `tx_bias_multiplier` path, so tests compare compiler-derived types
// rather than hand-written labels. Compiled out of release builds entirely.
#[cfg(test)]
thread_local! {
    static DECODED_PAGE01_TYPES: RefCell<Vec<&'static str>> =
        const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn record_decoded_page01_type(ty: &'static str) {
    DECODED_PAGE01_TYPES.with(|log| log.borrow_mut().push(ty));
}

#[cfg(test)]
fn take_decoded_page01_types() -> Vec<&'static str> {
    DECODED_PAGE01_TYPES.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

/// Marker trait for transports usable by [`CmisModule`].
pub trait CmisTransport: Transport {}

// Orphan rules forbid `impl CmisTransport for BufTransport` inside
// openxcvr-core (neither the marker trait nor the type would be local to
// that crate), so the single-line marker impl lives here next to the trait.
impl CmisTransport for openxcvr_core::transport::BufTransport {}

/// Checksum comparisons for the CMIS unbanked pages.
#[derive(Debug, Clone, Default)]
pub struct CmisPageChecksums {
    /// Administrative Page 00h, present on both flat and paged modules.
    pub page_00h: Option<ChecksumEntry>,
    /// Advertising Page 01h; absent on flat-memory modules.
    pub page_01h: Option<ChecksumEntry>,
    /// Thresholds Page 02h; absent on flat-memory modules.
    pub page_02h: Option<ChecksumEntry>,
}

/// A revision-frozen CMIS module handle over any [`CmisTransport`].
pub struct CmisModule<T: CmisTransport> {
    transport: RefCell<T>,
    ctx: Ctx,
}

impl<T: CmisTransport> CmisModule<T> {
    /// Build a module handle, reading only the revision byte (Lower:1) and
    /// freezing it for the lifetime of the handle. This does not read any
    /// clear-on-read flags.
    pub fn new(mut transport: T) -> Result<Self, openxcvr_core::DetectError> {
        let mut header = [0u8; 2];
        transport.read(I2C_ADDR_MODULE, 0, 0, 1, &mut header[1..])?;
        let ctx = Ctx::from_lower_memory(&header)?;
        Ok(Self::with_ctx(transport, ctx))
    }

    /// Borrow or own a transport with a caller-established CMIS revision.
    /// This constructor performs no I/O; callers must establish the context
    /// against the same module and must not substitute an assumed revision.
    pub fn with_ctx(transport: T, ctx: Ctx) -> Self {
        Self {
            transport: RefCell::new(transport),
            ctx,
        }
    }

    /// The CMIS revision detected once at construction (Lower:1).
    pub fn detected_rev(&self) -> openxcvr_core::Rev {
        self.ctx.detected_rev
    }

    /// The frozen detect-once context.
    pub fn ctx(&self) -> &Ctx {
        &self.ctx
    }

    /// Send a typed CDB command, gated by the module's detected revision.
    /// Wraps [`Cdb::send_checked`] with the frozen `detected_rev`, so a command
    /// newer than the module is refused with
    /// [`CmisError::Cdb`]`(`[`crate::CdbError::UnsupportedInRev`]`)` before any
    /// I/O. The private `transport` field keeps this wrapper in `module.rs`.
    pub fn cdb_send<C>(
        &self,
        request: &C::Request,
        max_polls: u32,
    ) -> Result<C::Response, CmisError>
    where
        C: CdbCommand,
    {
        Ok(Cdb::send_checked::<C, T>(
            &mut *self.transport.borrow_mut(),
            request,
            self.ctx.detected_rev,
            max_polls,
        )?)
    }

    /// Decode the requested Lower spans with the frozen revision's generated
    /// decoder. Only fields contained in the supplied spans may be used.
    fn read_lower(&self, spans: &[(u8, usize)]) -> Result<LowerCommon, ModuleError> {
        // Resolve the revision's decoder before any I/O. Each arm is a
        // non-capturing closure over that revision's generated reader,
        // coerced to a fn pointer; no latest-revision fallback exists.
        let decode: fn(&[u8; 128]) -> LowerCommon = cmis_rev_page_decoder!(
            self.ctx.detected_rev,
            CmisLowerMemory,
            project_lower,
            LowerCommon
        )?;
        let mut buf = [0u8; 128];
        let mut transport = self.transport.borrow_mut();
        for &(offset, len) in spans {
            let start = usize::from(offset);
            transport.read(I2C_ADDR_MODULE, 0, 0, offset, &mut buf[start..start + len])?;
        }
        Ok(decode(&buf))
    }

    /// Private read of the 128-byte upper Page 00h (Administrative),
    /// decoded by the revision-specialised generated reader for the frozen
    /// `ctx.detected_rev` and projected onto the nine identity fields
    /// consumed by [`Module::vendor_info`].
    ///
    /// The decoder is resolved — or refused — BEFORE the data read, so an
    /// unadmitted context never touches the Transport; the constructor's
    /// detect-once gate remains the public unknown-revision boundary.
    /// Acquisition footprint is unchanged: exactly one 128-byte upper read
    /// (slave address 0x50, page 0x00, bank 0, offset 128, len 128) per call.
    /// Non-identity Page00 fields and legacy 128-byte upper-read acquisition
    /// collateral (bytes 223..255) remain uncertified/open.
    fn read_page_00h(&self) -> Result<Page00Common, ModuleError> {
        // Resolve the revision's decoder before any I/O. Each arm is a
        // non-capturing closure over that revision's generated reader,
        // coerced to a fn pointer; no latest-revision fallback exists.
        let decode: fn(&[u8; 128]) -> Page00Common = cmis_rev_page_decoder!(
            self.ctx.detected_rev,
            CmisPage00hAdministrative,
            project_page_00,
            Page00Common
        )?;
        let mut buf = [0u8; 128];
        self.transport
            .borrow_mut()
            .read(I2C_ADDR_MODULE, 0x00, 0, 128, &mut buf)?;
        Ok(decode(&buf))
    }

    /// Banked Page 11h (bank 0) — per-lane monitors, flags, and Data-Path
    /// state (CMIS 5.3 § 8.10, Table 8-89). Only meaningful on paged
    /// modules; flat-memory modules don't expose it. Page 11h is a
    /// versioned page (`dp_init_pending_lane`, the 11h:132-133/153
    /// output-status registers and bytes 235-239 gained `since: "5.0"`),
    /// so [`read_page_11h_lanes`] and [`read_page_11h_flags`] select the
    /// revision-specialised generated reader
    /// (`generated::v{rev}::CmisPage11hLaneStatus`) for the frozen
    /// `ctx.detected_rev` and project only the ten lane fields into
    /// [`Page11LaneFields`] or the twelve alarm/warning flag fields into
    /// [`Page11FlagFields`] — never the rev-agnostic union view.
    ///
    fn read_page_11h_spans(&self, spans: &[(u8, usize)]) -> Result<[u8; 128], ModuleError> {
        let mut buf = [0u8; 128];
        let mut transport = self.transport.borrow_mut();
        for &(offset, len) in spans {
            let start = usize::from(offset - 128);
            transport.read(
                I2C_ADDR_MODULE,
                0x11,
                0,
                offset,
                &mut buf[start..start + len],
            )?;
        }
        Ok(buf)
    }

    /// The decoder is resolved — or refused — BEFORE the data read, so an
    /// unadmitted context never touches the Transport; the constructor's
    /// detect-once gate remains the public unknown-revision boundary.
    /// Reads only [`PAGE11_LANE_SPANS`] and projects only the fields covered
    /// by those spans (see poison-byte invariance test across all 7 revisions).
    fn read_page_11h_lanes(&self) -> Result<Page11LaneFields, ModuleError> {
        let decode = page11_lane_decoder(self.ctx.detected_rev)?;
        let buf = self.read_page_11h_spans(PAGE11_LANE_SPANS)?;
        Ok(decode(&buf))
    }

    /// Reads only [`PAGE11_FLAG_SPANS`] and projects only the alarm/warning
    /// flag fields covered by those spans.
    fn read_page_11h_flags(&self) -> Result<Page11FlagFields, ModuleError> {
        let decode = page11_flag_decoder(self.ctx.detected_rev)?;
        let buf = self.read_page_11h_spans(PAGE11_FLAG_SPANS)?;
        Ok(decode(&buf))
    }

    /// TxBiasCurrentScalingFactor multiplier from Page 01h:160 bits 4-3
    /// (CMIS 5.3 Table 8-52): 00b→×1, 01b→×2, 10b→×4, 11b reserved. Applied
    /// to the LaserBiasTx LSB (2 µA) so reported bias is in mA. Page 01h
    /// is decoded by the revision-specialised generated reader
    /// (`generated::v{rev}::CmisPage01hAdvertising`) for the frozen
    /// `ctx.detected_rev`, so the schema-owned
    /// `tx_bias_current_scaling_factor` field replaces the hand-rolled
    /// byte shift. The reserved 0b11 code leaves the multiplier undefined,
    /// so it returns `None` (the caller renders `tx_bias_ma: null` and keeps
    /// the rest of the lane block) rather than failing the whole per-lane
    /// decode.
    ///
    /// The decoder is resolved — or refused — BEFORE the data read, so an
    /// unadmitted context never touches the Transport; the constructor's
    /// detect-once gate remains the public unknown-revision boundary.
    /// Acquisition footprint is unchanged: exactly one 128-byte upper read
    /// (page 0x01, bank 0, offset 128, len 128) per call. Physical
    /// 128-byte upper-page acquisition qualification remains separate from
    /// this decoder type dispatch.
    fn tx_bias_multiplier(&self) -> Result<Option<f32>, ModuleError> {
        // Resolve the revision's decoder before any I/O. Each arm is a
        // non-capturing closure over that revision's generated reader,
        // coerced to a fn pointer; no latest-revision fallback exists.
        let decode_factor: fn(&[u8; 128]) -> u8 = cmis_rev_page_decoder!(
            self.ctx.detected_rev,
            CmisPage01hAdvertising,
            project_page_01_bias,
            u8
        )?;
        let mut buf = [0u8; 128];
        self.transport
            .borrow_mut()
            .read(I2C_ADDR_MODULE, 0x01, 0, 128, &mut buf)?;
        Ok(match decode_factor(&buf) {
            0 => Some(1.0),
            1 => Some(2.0),
            2 => Some(4.0),
            _ => None,
        })
    }

    fn is_flat_memory(&self) -> Result<bool, ModuleError> {
        Ok(self.read_lower(&[(2, 1)])?.memory_model)
    }

    fn monitor_supported(&self, mask: u8) -> Result<bool, ModuleError> {
        if self.is_flat_memory()? {
            return Ok(false);
        }
        // CMIS module monitor advertisement (Page 01h byte 159).
        let mut support = [0];
        self.transport
            .borrow_mut()
            .read(I2C_ADDR_MODULE, 1, 0, 159, &mut support)?;
        Ok(support[0] & mask != 0)
    }

    /// Compare the stored and recomputed checksums for the CMIS unbanked
    /// pages. Flat-memory modules only expose Page 00h. A failed read is
    /// reported as an error, not as a missing checksum.
    pub fn page_checksums(&self) -> Result<CmisPageChecksums, ModuleError> {
        use crate::generated::union::{CmisPage00hAdministrative, CmisPage01hAdvertising};
        use crate::generated::CmisPage02hThresholds;

        let flat = self.is_flat_memory()?;
        let mut transport = self.transport.borrow_mut();
        let mut compare = |page, offset: usize, recompute: fn(&mut [u8; 128])| {
            let mut buf = [0; 128];
            transport.read(I2C_ADDR_MODULE, page, 0, 128, &mut buf[..=offset])?;
            let stored = buf[offset];
            recompute(&mut buf);
            let computed = buf[offset];
            Ok::<_, ModuleError>(Some(ChecksumEntry {
                stored,
                computed,
                valid: stored == computed,
            }))
        };
        let page_00h = compare(0, 222 - 128, CmisPage00hAdministrative::recompute_checksums)?;
        let (page_01h, page_02h) = if flat {
            (None, None)
        } else {
            (
                compare(1, 255 - 128, CmisPage01hAdvertising::recompute_checksums)?,
                compare(2, 255 - 128, CmisPage02hThresholds::recompute_checksums)?,
            )
        };
        Ok(CmisPageChecksums {
            page_00h,
            page_01h,
            page_02h,
        })
    }

    /// CMIS revision compliance byte (lower memory offset 1).
    /// High nibble = major version, low nibble = minor (e.g. 0x52 = CMIS 5.2).
    pub fn cmis_revision(&self) -> Result<u8, ModuleError> {
        Ok(self.read_lower(&[(1, 1)])?.cmis_revision)
    }
}

/// Buffer-backed convenience constructor for callers that already have a
/// complete EEPROM dump in memory (unit tests, offline fixture decode).
/// sysfs/HIL callers continue using `new` with their own transport.
impl CmisModule<openxcvr_core::transport::BufTransport> {
    /// Build a module handle over an EEPROM image. Opening only needs the
    /// revision byte; later calls need the bytes for the requested fields.
    pub fn from_bytes(buf: &[u8]) -> Result<Self, openxcvr_core::DetectError> {
        Self::new(openxcvr_core::transport::BufTransport::from_slice(buf))
    }
}

impl<T: CmisTransport> Module for CmisModule<T> {
    fn vendor_info(&self) -> Result<VendorInfo, ModuleError> {
        let p = self.read_page_00h()?;
        let mut date_bytes = [0u8; 8];
        date_bytes[0..2].copy_from_slice(&p.date_code_year);
        date_bytes[2..4].copy_from_slice(&p.date_code_month);
        date_bytes[4..6].copy_from_slice(&p.date_code_day_of_month);
        date_bytes[6..8].copy_from_slice(&p.date_code_lot_code);
        Ok(VendorInfo {
            name: ascii_trim(&p.vendor_name),
            oui: p.vendor_oui,
            part_number: ascii_trim(&p.vendor_pn),
            rev: ascii_trim(&p.vendor_rev),
            serial_number: ascii_trim(&p.vendor_sn),
            date_code: ascii_trim(&date_bytes),
            // Byte 0 is not part of this read; see VendorInfo::identifier.
            identifier: None,
            spec_rev: Some(self.detected_rev()),
        })
    }

    fn identifier(&self) -> Result<u8, ModuleError> {
        Ok(self.read_lower(&[(0, 1)])?.sff8024_identifier.repr())
    }

    fn temperature_celsius(&self) -> Result<Option<f32>, ModuleError> {
        if !self.monitor_supported(0x01)? {
            return Ok(None);
        }
        let raw = self.read_lower(&[(14, 2)])?.temp_mon_value;
        // CMIS 5.4 Table 7-8 reserves the minimum signed sample for unavailable data.
        if self
            .detected_rev()
            .cmis_capabilities()
            .is_some_and(|cap| cap.dom_sentinel_unknowns)
            && raw == i16::MIN
        {
            return Ok(None);
        }
        Ok(Some(raw as f32 / 256.0))
    }

    fn supply_voltage_v(&self) -> Result<Option<f32>, ModuleError> {
        if !self.monitor_supported(0x02)? {
            return Ok(None);
        }
        let raw = self.read_lower(&[(16, 2)])?.vcc_mon_voltage;
        // The same table assigns zero to unavailable Vcc, not to temperature.
        if self
            .detected_rev()
            .cmis_capabilities()
            .is_some_and(|cap| cap.dom_sentinel_unknowns)
            && raw == 0
        {
            return Ok(None);
        }
        Ok(Some(raw as f32 * 0.0001))
    }

    /// Number of implemented near-end media lanes on a paged module.
    /// [`Self::lanes`] still returns all eight Page 11h status slots.
    fn lane_count(&self) -> Result<u8, ModuleError> {
        if self.is_flat_memory()? {
            return Err(ModuleError::Unsupported);
        }
        let mut unsupported = [0u8];
        self.transport
            .borrow_mut()
            .read(I2C_ADDR_MODULE, 0, 0, 210, &mut unsupported)?;
        Ok(8 - unsupported[0].count_ones() as u8)
    }

    fn lanes(&self) -> Result<Vec<LaneStatus>, ModuleError> {
        if self.is_flat_memory()? {
            // Flat-memory: no banked Page 11h, so no per-lane status.
            return Err(ModuleError::Unsupported);
        }
        // Read only the Page 11h spans whose fields `lanes()` actually returns:
        // DP state (128..132), Tx signal flags (135..139), Rx signal flags
        // (147..149), and lane monitors (154..202). Avoids touching unreturned
        // clear-on-read bytes 134, 139..147, and 149..153.
        let p11 = self.read_page_11h_lanes()?;
        let mult = self.tx_bias_multiplier()?;
        // Bind the schema-owned DPSM name projection ONCE from the frozen
        // detect-once context, before iteration: `read_lower` above already
        // refused any unadmitted frozen rev, so a valid frozen context must
        // bind the generated factory — refusal here is unreachable, never a
        // permissive fallback. Packing is the single local operation on the
        // frozen rev's components (MajorRevision byte, Lower:1).
        let rev = self.detected_rev();
        let rev_byte = (rev.major << 4) | rev.minor;
        let project =
            crate::generated::CmisDataPathState::for_revision(rev_byte).unwrap_or_else(|| {
                unreachable!(
                    "frozen rev {rev:?} (byte {rev_byte:#04x}) must bind the \
                     schema-owned DPSM projection; read_lower refuses unadmitted \
                     contexts before this point"
                )
            });
        let lanes = (0..8)
            .map(|i| LaneStatus {
                index: (i + 1) as u8,
                // OpticalPower{Tx,Rx} LSB = 0.1 µW → mW (linear, NOT f16be);
                // LaserBiasTx LSB = 2 µA × multiplier → mA. CMIS 5.3 § 8.10.4.
                rx_power_mw: Some(round_to(p11.optical_power_rx[i] as f32 * 0.0001, 4)),
                tx_power_mw: Some(round_to(p11.optical_power_tx[i] as f32 * 0.0001, 4)),
                tx_bias_ma: mult.map(|m| round_to(p11.laser_bias_tx[i] as f32 * 0.002 * m, 3)),
                // Per-lane latched clear-on-read status flags (§ 8.10.3):
                // rx_los ← LOSFlagRx<lane> (Table 8-88), tx_fault ←
                // FailureFlagTx<lane> (Table 8-87). Both exist in every
                // admitted revision's generated reader, so they always
                // surface — never None on a paged module.
                rx_los: Some(p11.los_flag_rx[i]),
                // CMIS Page 11h has no TxDisable status bit (it is a
                // control bit on Page 10h), so tx_disable stays None.
                tx_disable: None,
                tx_fault: Some(p11.failure_flag_tx[i]),
                // Public dp_state label: the schema-owned projection bound
                // above is the single name authority for the frozen revision
                // — its literal string for named raws (including raw 0's
                // "Reserved0" display), and the existing `Unknown<n>`
                // formatting for unnamed raws (reserved ranges; pre-4.0
                // 5h-7h per CMIS 3.0 Table 66).
                dp_state: Some(match project(p11.dp_state_host_lane[i].repr()) {
                    Some(name) => name.to_string(),
                    None => crate::generated::CmisDataPathState::Unknown(
                        p11.dp_state_host_lane[i].repr(),
                    )
                    .name(),
                }),
                // Per-lane signal flags, the same Page 11h bytes `flags()`
                // already reads through the alarm/warning trees: latched
                // Tx LOS / Tx CDR LOL / Tx Adaptive Input EQ Fail, host
                // lane i (§ 8.10.3 Table 8-87), and latched Rx CDR LOL,
                // media lane i (§ 8.10.3 Table 8-88). Every generated
                // revision reader (v3_0…v5_4) decodes them, so every
                // admitted frozen revision surfaces them — same-index
                // host/media lanes, the existing `flags()` convention.
                tx_los: Some(p11.los_flag_tx[i]),
                tx_cdr_lol: Some(p11.cdr_lol_flag_tx[i]),
                rx_cdr_lol: Some(p11.cdr_lol_flag_rx[i]),
                tx_adaptive_eq_fault: Some(p11.adaptive_input_eq_fail_flag_tx[i]),
            })
            .collect();
        Ok(lanes)
    }

    fn flags(&self) -> Result<ModuleFlags, ModuleError> {
        if self.is_flat_memory()? {
            // Flat-memory: the per-lane flag tree lives on Page 11h, which is
            // absent. Keep `flags` null at the JSON layer (parity contract).
            return Err(ModuleError::Unsupported);
        }
        let lower = self.read_lower(&[(3, 1), (9, 1)])?;
        // Read only the Page 11h alarm/warning latch bytes `flags()` returns:
        // Tx power/bias flags (139..147) and Rx power flags (149..153).
        let p11 = self.read_page_11h_flags()?;
        // Remap CMIS source flags to the contract's per-lane keys: tx_power ←
        // OpticalPower*Tx, tx_bias ← LaserBias*Tx, rx_power ← OpticalPower*Rx
        // (LaserBias is Tx-only, so there are no rx_bias flags). Per.
        let lanes = (0..8)
            .map(|i| LaneFlags {
                tx_power_high_alarm: p11.optical_power_high_alarm_flag_tx[i],
                tx_power_low_alarm: p11.optical_power_low_alarm_flag_tx[i],
                tx_power_high_warning: p11.optical_power_high_warning_flag_tx[i],
                tx_power_low_warning: p11.optical_power_low_warning_flag_tx[i],
                tx_bias_high_alarm: p11.laser_bias_high_alarm_flag_tx[i],
                tx_bias_low_alarm: p11.laser_bias_low_alarm_flag_tx[i],
                tx_bias_high_warning: p11.laser_bias_high_warning_flag_tx[i],
                tx_bias_low_warning: p11.laser_bias_low_warning_flag_tx[i],
                rx_power_high_alarm: p11.optical_power_high_alarm_flag_rx[i],
                rx_power_low_alarm: p11.optical_power_low_alarm_flag_rx[i],
                rx_power_high_warning: p11.optical_power_high_warning_flag_rx[i],
                rx_power_low_warning: p11.optical_power_low_warning_flag_rx[i],
            })
            .collect();
        Ok(ModuleFlags {
            data_not_ready: None,
            interrupt_asserted: Some(!lower.interrupt_deasserted),
            temp_high_alarm: lower.temp_mon_high_alarm_flag,
            temp_low_alarm: lower.temp_mon_low_alarm_flag,
            supply_high_alarm: lower.vcc_mon_high_alarm_flag,
            supply_low_alarm: lower.vcc_mon_low_alarm_flag,
            lanes,
        })
    }

    fn checksums(&self) -> Result<ChecksumStatus, ModuleError> {
        // CMIS page checksums are exposed separately by `page_checksums`.
        Ok(ChecksumStatus::default())
    }

    fn detected_rev(&self) -> Option<Rev> {
        Some(CmisModule::detected_rev(self))
    }
}

/// Round `x` to `places` decimal digits (matches the reference decoder's
/// `round(x, places)` and the C/Go aggregators, so the cross-binding JSON
/// agrees on the same decimal precision).
fn round_to(x: f32, places: u32) -> f32 {
    let factor = 10f32.powi(places as i32);
    (x * factor).round() / factor
}

fn ascii_trim(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .rposition(|&b| b != b' ' && b != 0x00)
        .map(|i| i + 1)
        .unwrap_or(0);
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

impl CmisModule<crate::CmisMmapTransport> {
    /// Attach the bank-0 lane/status capture to an offline module.
    pub fn with_page_11h(self, path: impl AsRef<std::path::Path>) -> Result<Self, ModuleError> {
        let transport = self
            .transport
            .into_inner()
            .with_page_11h(path)
            .map_err(|e| ModuleError::Io(IoError::with_source(e.to_string(), e)))?;
        Self::new(transport).map_err(ModuleError::from)
    }
}

#[cfg(test)]
#[path = "module_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "module_fault_injection_tests.rs"]
mod fault_injection_tests;
