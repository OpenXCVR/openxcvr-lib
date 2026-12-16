//! SFF-8636 rev-aware adapter.
//!
//! Two construction paths, one decode discipline:
//!
//! - [`Sff8636Module::open`] performs detect-once revision detection
//!   (Lower:1, Table 6-4 compliance code) and freezes a [`Ctx`]; every
//!   subsequent read decodes through the revision-specialised generated
//!   reader for that revision (`generated::v1_3` … `generated::v2_12`) —
//!   never the union, never an assumed latest revision. An unknown or
//!   legacy code fails closed with
//!   [`openxcvr_core::DetectError::UnsupportedRev`].
//! - [`Sff8636Module::new`] keeps the historical rev-agnostic union view
//!   for callers (fixture decode, captures with byte 1 = 0x00) that have
//!   not opted into detection.
//!
//! Write/control support (tx disable, tx/rx rate select) lives on the
//! module handle below and goes through the same transport — pure
//! read-modify-write of the schema-declared control bytes, no autonomous
//! state.

mod applications;
mod checksums;
mod control;
mod flags;
mod identity;
mod lanes;
mod lower;
mod monitoring;
mod state;
mod thresholds;

use std::cell::RefCell;

use openxcvr_core::{
    error::ModuleError,
    module::Module,
    transport::Transport,
    types::{Application, ChecksumStatus, LaneStatus, ModuleFlags, ModuleState, VendorInfo},
    DetectError,
};

pub use crate::ctx::Ctx;
use openxcvr_core::rev::Rev;
pub use thresholds::Sff8636ThresholdEvaluations;

/// SFF-8636 module surface over any [`Transport`]: the unified [`Module`]
/// vocabulary (vendor identity, monitoring, lanes, flags, checksums,
/// applications, state) translated down to the lower/upper paged byte
/// locations. Construct with [`Self::new`] (rev-agnostic) or [`Self::open`]
/// (detect-once, revision-specialised decoding).
pub struct Sff8636Module<T: Transport> {
    transport: RefCell<T>,
    /// Frozen detect-once revision context (None on the undetected union
    /// path — see the module docs).
    ctx: Option<Ctx>,
}

impl<T: Transport> Sff8636Module<T> {
    /// Rev-agnostic construction: decode through the union view of every
    /// generated field. Callers that can read Lower:1 should prefer
    /// [`Self::open`], which decodes through the module's actual revision.
    #[deprecated(note = "Use Sff8636Module::open for fail-closed revision detection.")]
    pub fn new(transport: T) -> Self {
        Self {
            transport: RefCell::new(transport),
            ctx: None,
        }
    }

    /// Detect-once construction: read Lower:1, map it through Table 6-4 and
    /// freeze the detected revision. Fails closed — never a latest-revision
    /// fallback — on transport errors and on unknown/legacy compliance
    /// codes.
    pub fn open(mut transport: T) -> Result<Self, DetectError> {
        let ctx = lower::detect(&mut transport)?;
        Ok(Self {
            transport: RefCell::new(transport),
            ctx: Some(ctx),
        })
    }

    /// The detected revision, when this handle was opened through
    /// [`Self::open`].
    pub fn detected_rev(&self) -> Option<Rev> {
        self.ctx.map(|c| c.detected_rev)
    }

    /// The frozen detect-once context.
    pub fn ctx(&self) -> Option<&Ctx> {
        self.ctx.as_ref()
    }

    fn read_lower(&self, spans: &[(u8, usize)]) -> Result<lower::LowerCommon, ModuleError> {
        lower::read_lower(&mut *self.transport.borrow_mut(), self.ctx, spans)
    }

    // ── control surface (tx disable / rate select) ───────────────────────

    /// Set the per-lane Tx Disable bits (Lower byte 86, bits 3-0; Table
    /// 6-9). Read-modify-write: only the selected lane's bit changes.
    pub fn set_tx_disable(&self, lane: u8, disable: bool) -> Result<(), ModuleError> {
        control::set_tx_disable(&mut *self.transport.borrow_mut(), lane, disable)
    }

    /// Set Tx Disable for all four lanes at once.
    pub fn set_tx_disable_all(&self, disable: [bool; 4]) -> Result<(), ModuleError> {
        control::set_tx_disable_all(&mut *self.transport.borrow_mut(), disable)
    }

    /// Set a lane's Tx Rate Select (Lower byte 88; Table 6-9). The value is
    /// the raw 2-bit code — see the schema's `Sff8636RateSelect` for the
    /// named codes.
    pub fn set_tx_rate_select_raw(&self, lane: u8, value: u8) -> Result<(), ModuleError> {
        control::set_rate_select_raw(
            &mut *self.transport.borrow_mut(),
            control::RateSelectTarget::Tx,
            lane,
            value,
        )
    }

    /// Set a lane's Rx Rate Select (Lower byte 87; Table 6-9).
    pub fn set_rx_rate_select_raw(&self, lane: u8, value: u8) -> Result<(), ModuleError> {
        control::set_rate_select_raw(
            &mut *self.transport.borrow_mut(),
            control::RateSelectTarget::Rx,
            lane,
            value,
        )
    }

    /// Evaluate the Lower-memory monitors (case temperature, supply
    /// voltage, per-lane RX power / TX bias / TX power) against the Upper
    /// Page 03h threshold sets (§ 6.6.1, Table 6-28) and return the pure
    /// decisions.
    ///
    /// Supply-bytes: `page03h` is the 128 bytes of Upper Page 03h (the
    /// window the module serves at offset 128 after the caller's own page
    /// select). This crate never writes the page-select byte (Lower:127)
    /// to fetch it. Only the Lower-memory monitor values are read; no
    /// clear-on-read interrupt flags are consumed. A module that does not
    /// implement Page 03h (or a monitor whose threshold set is all-zero)
    /// stays within bounds, never a spurious alarm.
    pub fn evaluate_thresholds(
        &self,
        page03h: &[u8; 128],
    ) -> Result<Sff8636ThresholdEvaluations, ModuleError> {
        let lower = self.read_lower(&[
            lower::TEMPERATURE,
            lower::SUPPLY_VOLTAGE,
            lower::CHANNEL_MONITORS,
        ])?;
        let thresholds = thresholds::decode_page03h(self.ctx, page03h)?;
        Ok(thresholds::evaluate(&lower, &thresholds))
    }
}

impl<T: Transport> Module for Sff8636Module<T> {
    fn vendor_info(&self) -> Result<VendorInfo, ModuleError> {
        identity::vendor_info(&mut *self.transport.borrow_mut(), self.ctx)
    }

    fn identifier(&self) -> Result<u8, ModuleError> {
        identity::identifier(&mut *self.transport.borrow_mut())
    }

    fn temperature_celsius(&self) -> Result<Option<f32>, ModuleError> {
        if !monitoring::supports_temperature(&mut *self.transport.borrow_mut(), self.ctx)? {
            return Ok(None);
        }
        Ok(monitoring::temperature_celsius(
            &self.read_lower(&[lower::TEMPERATURE])?,
        ))
    }

    fn supply_voltage_v(&self) -> Result<Option<f32>, ModuleError> {
        if !monitoring::supports_supply_voltage(&mut *self.transport.borrow_mut(), self.ctx)? {
            return Ok(None);
        }
        Ok(monitoring::supply_voltage_v(
            &self.read_lower(&[lower::SUPPLY_VOLTAGE])?,
        ))
    }

    fn lane_count(&self) -> Result<u8, ModuleError> {
        Ok(4)
    }

    fn lanes(&self) -> Result<Vec<LaneStatus>, ModuleError> {
        // Leave the alarm/warning latches alone and read the signal flags
        // last, so a monitor or control-byte read error won't clear them.
        lanes::lanes(&self.read_lower(&[
            lower::CHANNEL_MONITORS,
            lower::TX_DISABLE,
            lower::CHANNEL_SIGNAL_FLAGS,
        ])?)
    }

    /// Acknowledge the startup interrupt by reading Lower byte 2 (for
    /// `data_not_ready` and `interrupt_asserted`), and consume only the
    /// clear-on-read module (bytes 6–7) and channel-monitor (bytes 9–14)
    /// alarm/warning latches that [`ModuleFlags`] returns.
    ///
    /// Unused clear-on-read per-lane signal latches (bytes 3–5, owned by
    /// [`Self::lanes`]), byte 8, bytes 15–21, and bytes 22–127 are not read.
    fn flags(&self) -> Result<ModuleFlags, ModuleError> {
        Ok(flags::module_flags(&self.read_lower(&[
            (2, 1),
            (6, 2),
            (9, 6),
        ])?))
    }

    fn checksums(&self) -> Result<ChecksumStatus, ModuleError> {
        checksums::checksums(&mut *self.transport.borrow_mut())
    }

    fn applications(&self) -> Result<Vec<Application>, ModuleError> {
        Ok(vec![applications::applications(
            &mut *self.transport.borrow_mut(),
            self.ctx,
        )?])
    }

    /// Acknowledge the startup interrupt by reading Lower byte 2, and
    /// consume the clear-on-read module alarm latches at bytes 6–7.
    /// Per-lane latches are not read.
    fn module_state(&self) -> Result<ModuleState, ModuleError> {
        Ok(state::module_state(&self.read_lower(&[(2, 1), (6, 2)])?))
    }

    fn detected_rev(&self) -> Option<Rev> {
        Sff8636Module::detected_rev(self)
    }
}

// cfg(test) observers for the dispatch tests: record the compiler-derived
// type name of the page value actually decoded on the real read paths, so
// tests compare compiler-derived types rather than hand-written labels.
// Compiled out of release builds entirely.
#[cfg(test)]
thread_local! {
    static DECODED_LOWER_TYPES: RefCell<Vec<&'static str>> =
        const { RefCell::new(Vec::new()) };
    static DECODED_PAGE00_TYPES: RefCell<Vec<&'static str>> =
        const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(super) fn record_decoded_lower_type(ty: &'static str) {
    DECODED_LOWER_TYPES.with(|log| log.borrow_mut().push(ty));
}

#[cfg(test)]
pub(super) fn take_decoded_lower_types() -> Vec<&'static str> {
    DECODED_LOWER_TYPES.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

#[cfg(test)]
pub(super) fn record_decoded_page00_type(ty: &'static str) {
    DECODED_PAGE00_TYPES.with(|log| log.borrow_mut().push(ty));
}

#[cfg(test)]
pub(super) fn take_decoded_page00_types() -> Vec<&'static str> {
    DECODED_PAGE00_TYPES.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;
    use openxcvr_core::transport::Transport;

    /// Flat 256-byte transport: bytes 0..128 Lower page, 128..256 Upper
    /// Page 00h — same layout as `openxcvr_core::transport::BufTransport`,
    /// kept local so the control-surface tests stay in one place.
    struct TestTransport {
        buf: [u8; 256],
        reads: Vec<(u8, u8, u8, u8, usize)>,
        fail_at: Option<u8>,
    }

    impl TestTransport {
        fn with_lower(lower: [u8; 128]) -> Self {
            let mut buf = [0u8; 256];
            buf[..128].copy_from_slice(&lower);
            Self {
                buf,
                reads: Vec::new(),
                fail_at: None,
            }
        }
    }

    impl Transport for TestTransport {
        fn read(
            &mut self,
            address: u8,
            page: u8,
            bank: u8,
            offset: u8,
            out: &mut [u8],
        ) -> Result<(), ModuleError> {
            self.reads.push((address, page, bank, offset, out.len()));
            if self.fail_at == Some(offset) {
                return Err(ModuleError::Io("monitor read failed".into()));
            }
            let start = match (page, offset) {
                (0x00, 0..=255) => offset as usize,
                _ => return Err(ModuleError::Io("unsupported page".into())),
            };
            let end = start + out.len();
            if end > self.buf.len() {
                return Err(ModuleError::Io("short read".into()));
            }
            out.copy_from_slice(&self.buf[start..end]);
            Ok(())
        }
        fn write(
            &mut self,
            _a: u8,
            page: u8,
            _b: u8,
            offset: u8,
            data: &[u8],
        ) -> Result<(), ModuleError> {
            if page != 0x00 {
                return Err(ModuleError::Io("unsupported page".into()));
            }
            let start = offset as usize;
            let end = start + data.len();
            if end > 128 {
                return Err(ModuleError::Io("write outside lower region".into()));
            }
            self.buf[start..end].copy_from_slice(data);
            Ok(())
        }
        fn probe(&mut self) -> Result<(), ModuleError> {
            Ok(())
        }
    }

    /// Every admitted revision decodes through its OWN generated reader on
    /// the real `read_lower` path: the compiler-derived type of the decoded
    /// page is `generated::v{rev}`, never the union and never a
    /// latest-revision fallback. The union path (`new`) decodes the union.
    #[test]
    #[allow(deprecated)]
    fn per_revision_reads_dispatch_to_the_matching_compiled_reader() {
        for (byte, label) in [
            (0x03u8, "v1_3"),
            (0x04, "v1_4"),
            (0x05, "v1_5"),
            (0x06, "v2_0"),
            (0x07, "v2_5"),
            (0x08, "v2_8"),
            (0x09, "v2_11"),
            (0x0A, "v2_12"),
        ] {
            let mut lower = [0u8; 128];
            lower[1] = byte;
            let module = Sff8636Module::open(TestTransport::with_lower(lower))
                .unwrap_or_else(|e| panic!("byte {byte:#04x}: {e:?}"));
            module.lanes().expect("lanes");
            let types = take_decoded_lower_types();
            assert!(
                types
                    .iter()
                    .any(|t| t.contains(&format!("generated::{label}::"))),
                "byte {byte:#04x} must decode through generated::{label}, got {types:?}"
            );
        }

        // Undetected union path decodes the union view.
        let mut lower = [0u8; 128];
        lower[1] = 0x09;
        let module = Sff8636Module::new(TestTransport::with_lower(lower));
        module.lanes().expect("lanes");
        let types = take_decoded_lower_types();
        // The union re-export aliases the flat backing module, whose
        // compiler-derived name is the union view's own type.
        assert!(
            types
                .iter()
                .any(|t| t.contains("generated::sff8636_lower_memory::")),
            "new() decodes the union view, got {types:?}"
        );
    }

    #[test]
    fn module_state_reads_only_startup_status_and_module_alarm_latches() {
        let mut lower = [0; 128];
        lower[1] = 0x0a;
        lower[2] = 0x02;
        lower[6] = 0x40; // low temperature alarm
        lower[7] = 0x40; // low voltage alarm
        let module = Sff8636Module::open(TestTransport::with_lower(lower)).unwrap();
        module.transport.borrow_mut().reads.clear();
        let state = module.module_state().unwrap();
        assert_eq!(
            module.transport.borrow().reads,
            [(0x50, 0, 0, 2, 1), (0x50, 0, 0, 6, 2)]
        );
        assert!(state.temp_alarm && state.vcc_alarm);
        assert!(!state.temp_warning && !state.vcc_warning);
    }

    #[test]
    fn flags_reads_only_status_and_alarm_flag_spans_without_clearing_lane_signal_latches() {
        let mut lower = [0u8; 128];
        lower[1] = 0x0a;
        lower[2] = 0x02; // data_not_ready = false, IntL deasserted -> interrupt_asserted = false
        lower[3] = 0xff; // per-lane LOS latches (owned by lanes(), must not be read)
        lower[4] = 0xff; // per-lane EQ/Tx fault latches (must not be read)
        lower[5] = 0xff; // per-lane CDR LOL latches (must not be read)
        lower[6] = 0x80; // temp high alarm
        lower[7] = 0x40; // vcc low alarm
        lower[9] = 0x08; // lane 2 rx_power high alarm (bit 3)
        lower[11] = 0x80; // lane 1 tx_bias high alarm (bit 7)
        lower[13] = 0x40; // lane 1 tx_power low alarm (bit 6)
        lower[15..22].fill(0xff); // unused reserved latch bytes (must not be read)

        let module = Sff8636Module::open(TestTransport::with_lower(lower)).unwrap();
        module.transport.borrow_mut().reads.clear();

        let flags = module.flags().unwrap();
        assert_eq!(
            module.transport.borrow().reads,
            [(0x50, 0, 0, 2, 1), (0x50, 0, 0, 6, 2), (0x50, 0, 0, 9, 6),]
        );
        // Verify none of the unused CoR or unconsumed lower bytes were touched.
        for &(_, _, _, offset, len) in &module.transport.borrow().reads {
            let end = usize::from(offset) + len;
            for forbidden in (0usize..=1)
                .chain(3..=5)
                .chain(std::iter::once(8))
                .chain(15..=127)
            {
                assert!(
                    !(usize::from(offset)..end).contains(&forbidden),
                    "flags() must not read Lower:{forbidden} (got span {offset}..{end})"
                );
            }
        }
        assert_eq!(flags.data_not_ready, Some(false));
        assert_eq!(flags.interrupt_asserted, Some(false));
        assert!(flags.temp_high_alarm);
        assert!(!flags.temp_low_alarm);
        assert!(!flags.supply_high_alarm);
        assert!(flags.supply_low_alarm);
        assert_eq!(flags.lanes.len(), 4);
        assert!(flags.lanes[1].rx_power_high_alarm);
        assert!(!flags.lanes[0].rx_power_high_alarm);
        assert!(flags.lanes[0].tx_bias_high_alarm);
        assert!(flags.lanes[0].tx_power_low_alarm);
    }

    #[test]
    fn checksums_reads_upper_page_00h_in_one_contiguous_transfer() {
        let mut lower = [0u8; 128];
        lower[1] = 0x0a;
        let mut t = TestTransport::with_lower(lower);
        for (i, byte) in t.buf[128..191].iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(3).wrapping_add(1);
        }
        let expected_base: u8 = t.buf[128..191]
            .iter()
            .fold(0u8, |acc, &b| acc.wrapping_add(b));
        t.buf[191] = expected_base;
        for (i, byte) in t.buf[192..223].iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(5).wrapping_add(7);
        }
        let expected_ext: u8 = t.buf[192..223]
            .iter()
            .fold(0u8, |acc, &b| acc.wrapping_add(b));
        // Deliberately store an invalid CC_EXT to prove mismatch detection.
        t.buf[223] = expected_ext.wrapping_add(1);

        let module = Sff8636Module::open(t).unwrap();
        module.transport.borrow_mut().reads.clear();

        let status = module.checksums().unwrap();
        assert_eq!(
            module.transport.borrow().reads,
            [(0x50, 0, 0, 128, 96)],
            "checksums() must perform one 96-byte read (128..224), not 128 single-byte reads"
        );
        let cc_base = status.cc_base.expect("cc_base present");
        assert_eq!(cc_base.stored, expected_base);
        assert_eq!(cc_base.computed, expected_base);
        assert!(cc_base.valid);

        let cc_ext = status.cc_ext.expect("cc_ext present");
        assert_eq!(cc_ext.stored, expected_ext.wrapping_add(1));
        assert_eq!(cc_ext.computed, expected_ext);
        assert!(!cc_ext.valid);
        assert!(status.cc_dmi.is_none());
    }

    #[test]
    fn monitor_capabilities_are_checked_only_at_revisions_2_11_and_2_12() {
        use openxcvr_core::transport::I2C_ADDR_MODULE;
        for (rev, capabilities, temp, vcc) in [
            (0x09, 0x20, Some(0.0), None),
            (0x0a, 0x10, None, Some(0.0)),
            (0x07, 0x0c, Some(0.0), Some(0.0)),
            (0x08, 0x0c, Some(0.0), Some(0.0)),
        ] {
            let mut lower = [0; 128];
            lower[1] = rev;
            let mut t = TestTransport::with_lower(lower);
            t.buf[220] = capabilities;
            let module = Sff8636Module::open(t).unwrap();
            module.transport.borrow_mut().reads.clear();
            assert_eq!(module.temperature_celsius().unwrap(), temp);
            assert_eq!(module.supply_voltage_v().unwrap(), vcc);
            let mut expected = Vec::new();
            for (sample, offset) in [(temp, 22), (vcc, 26)] {
                if rev >= 0x09 {
                    expected.push((I2C_ADDR_MODULE, 0, 0, 220, 1));
                }
                if sample.is_some() {
                    expected.push((I2C_ADDR_MODULE, 0, 0, offset, 2));
                }
            }
            assert_eq!(module.transport.borrow().reads, expected);
        }
    }

    #[test]
    #[allow(deprecated)]
    fn scalar_monitors_use_two_byte_reads_without_consuming_flags() {
        for (compliance, reader) in [
            (0x0A, "generated::v2_12::"),
            (0x03, "generated::v1_3::"),
            (0x00, "generated::sff8636_lower_memory::"),
        ] {
            let mut lower = [0u8; 128];
            lower[1] = compliance;
            lower[3..22].fill(0xff); // latched interrupt flags, not monitor data
            lower[22..24].copy_from_slice(&(-320i16).to_be_bytes());
            lower[26..28].copy_from_slice(&33_000u16.to_be_bytes());
            let mut transport = TestTransport::with_lower(lower);
            transport.buf[220] = 0x30;
            let mut expected = Vec::new();
            let module = if compliance == 0 {
                Sff8636Module::new(transport)
            } else {
                expected.push((0x50, 0, 0, 0, 2)); // detect once
                Sff8636Module::open(transport).unwrap()
            };

            assert_eq!(module.temperature_celsius().unwrap(), Some(-1.25));
            let supply = module
                .supply_voltage_v()
                .unwrap()
                .expect("voltage available");
            assert!((supply - 3.3).abs() < 0.00001);
            for offset in [22, 26] {
                if compliance == 0x0a {
                    expected.push((0x50, 0, 0, 220, 1));
                }
                expected.push((0x50, 0, 0, offset, 2));
            }
            assert_eq!(module.transport.borrow().reads, expected);
            let types = take_decoded_lower_types();
            assert_eq!(types.len(), 2);
            assert!(types.iter().all(|ty| ty.contains(reader)), "{types:?}");
        }
    }

    #[test]
    fn scalar_monitor_propagates_transport_failure() {
        let mut lower = [0u8; 128];
        lower[1] = 0x0A;
        let mut transport = TestTransport::with_lower(lower);
        transport.buf[220] = 0x20;
        transport.fail_at = Some(22);
        let module = Sff8636Module::open(transport).unwrap();
        assert!(matches!(
            module.temperature_celsius(),
            Err(ModuleError::Io(err)) if err.to_string() == "monitor read failed"
        ));
    }

    #[test]
    fn threshold_evaluation_does_not_read_latches() {
        let mut lower = [0u8; 128];
        lower[1] = 0x0A;
        let module = Sff8636Module::open(TestTransport::with_lower(lower)).unwrap();
        module.evaluate_thresholds(&[0; 128]).unwrap();
        assert_eq!(
            module.transport.borrow().reads,
            [
                (0x50, 0, 0, 0, 2),
                (0x50, 0, 0, 22, 2),
                (0x50, 0, 0, 26, 2),
                (0x50, 0, 0, 34, 24),
            ]
        );
    }

    #[test]
    fn lanes_read_signal_flags_but_not_monitor_alarm_latches() {
        let mut lower = [0u8; 128];
        lower[1] = 0x0A;
        lower[3] = 0x11; // lane 1 Tx LOS and Rx LOS
        lower[4] = 0x11; // lane 1 adaptive EQ fault and Tx fault
        lower[5] = 0x11; // lane 1 Tx and Rx CDR LOL
        lower[86] = 0x01; // lane 1 Tx disable
        let module = Sff8636Module::open(TestTransport::with_lower(lower)).unwrap();
        let lane = &module.lanes().unwrap()[0];
        assert_eq!(lane.rx_los, Some(true));
        assert_eq!(lane.tx_los, Some(true));
        assert_eq!(lane.tx_adaptive_eq_fault, Some(true));
        assert_eq!(lane.tx_fault, Some(true));
        assert_eq!(lane.tx_cdr_lol, Some(true));
        assert_eq!(lane.rx_cdr_lol, Some(true));
        assert_eq!(lane.tx_disable, Some(true));
        assert_eq!(
            module.transport.borrow().reads,
            [
                (0x50, 0, 0, 0, 2),
                (0x50, 0, 0, 34, 24),
                (0x50, 0, 0, 86, 1),
                (0x50, 0, 0, 3, 3),
            ]
        );
    }

    /// Page 00h identity reads dispatch per detected revision too.
    #[test]
    fn page00_reads_dispatch_per_revision() {
        for (byte, label) in [(0x03u8, "v1_3"), (0x09, "v2_11"), (0x0A, "v2_12")] {
            let mut lower = [0u8; 128];
            lower[1] = byte;
            let module = Sff8636Module::open(TestTransport::with_lower(lower)).expect("opens");
            module.vendor_info().expect("vendor_info");
            let types = take_decoded_page00_types();
            assert!(
                types
                    .iter()
                    .any(|t| t.contains(&format!("generated::{label}::"))),
                "byte {byte:#04x} page00 must decode through generated::{label}, got {types:?}"
            );
        }
    }

    #[test]
    fn set_tx_disable_all_preserves_upper_nibble_of_byte_86() {
        let mut lower = [0u8; 128];
        lower[1] = 0x0A;
        lower[86] = 0xA5;
        let module = Sff8636Module::open(TestTransport::with_lower(lower)).unwrap();
        module
            .set_tx_disable_all([false, true, false, true])
            .unwrap();
        assert_eq!(module.transport.borrow().buf[86], 0xAA);
    }

    #[test]
    fn set_tx_disable_all_propagates_write_error_after_successful_read() {
        struct FailWriteTransport {
            inner: TestTransport,
        }
        impl Transport for FailWriteTransport {
            fn read(
                &mut self,
                slave_addr: u8,
                page: u8,
                bank: u8,
                offset: u8,
                buf: &mut [u8],
            ) -> Result<(), ModuleError> {
                self.inner.read(slave_addr, page, bank, offset, buf)
            }
            fn write(
                &mut self,
                _slave_addr: u8,
                _page: u8,
                _bank: u8,
                _offset: u8,
                _data: &[u8],
            ) -> Result<(), ModuleError> {
                Err(ModuleError::Io("simulated write failure".into()))
            }
            fn probe(&mut self) -> Result<(), ModuleError> {
                self.inner.probe()
            }
        }
        let mut lower = [0u8; 128];
        lower[1] = 0x0A;
        lower[86] = 0xA5;
        let module = Sff8636Module::open(FailWriteTransport {
            inner: TestTransport::with_lower(lower),
        })
        .unwrap();
        let err = module
            .set_tx_disable_all([true, false, false, false])
            .unwrap_err();
        assert!(
            matches!(err, ModuleError::Io(ref io) if io.to_string().contains("simulated write failure")),
            "expected propagated write error, got {err:?}"
        );
    }
}
