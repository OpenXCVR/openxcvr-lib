//! Per-lane signal flags for SFF-8472: the Adaptive Input EQ Fail Flag
//! (A2h:118.4, Table 10-1) and the revision window it carries
//! (`since: "12.5"`), decoded through the revision-specialised generated
//! readers.

use openxcvr_core::{error::ModuleError, module::Module, rev::Rev, transport::Transport};
use openxcvr_sff8472::adapter::Sff8472Module;

/// Two-page in-memory transport (A0h base, A2h diagnostics).
struct Pages {
    a0h: [u8; 256],
    a2h: [u8; 256],
}

impl Pages {
    /// A0h byte 94 carries the compliance revision (Table 8-8): 0x0A is
    /// rev 12.5, 0x01 is rev 9.3. Byte 92 bit 5 declares internal
    /// calibration, which the lanes() monitors require.
    fn with_compliance(compliance: u8, a2h: [u8; 256]) -> Self {
        let mut a0h = [0u8; 256];
        a0h[0] = 0x03; // SFP/SFP+/SFP28 identifier
        a0h[92] = 0x60; // directly addressable and internally calibrated
        a0h[94] = compliance;
        Self { a0h, a2h }
    }
}

impl Transport for Pages {
    fn read(
        &mut self,
        address: u8,
        _page: u8,
        _bank: u8,
        offset: u8,
        out: &mut [u8],
    ) -> Result<(), ModuleError> {
        let src: &[u8] = match address {
            0xA0 => &self.a0h[offset as usize..],
            0xA2 if usize::from(offset) + out.len() <= 128 => &self.a2h[offset as usize..128],
            0xA2 => panic!("base diagnostics must not read the upper window"),
            _ => return Err(ModuleError::Io("bad address".into())),
        };
        out.copy_from_slice(&src[..out.len()]);
        Ok(())
    }
    fn write(
        &mut self,
        _address: u8,
        _page: u8,
        _bank: u8,
        _offset: u8,
        _data: &[u8],
    ) -> Result<(), ModuleError> {
        Err(ModuleError::Io("immutable test pages".into()))
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
}

#[test]
fn lanes_carry_adaptive_input_eq_fail_flag_at_12_5() {
    let mut a2h = [0u8; 256];
    a2h[118] = 0b0001_0000; // bit 4: Adaptive Input EQ Fail Flag
    let module = Sff8472Module::open(Pages::with_compliance(0x0A, a2h)).expect("rev 12.5 opens");
    let lanes = module.lanes().expect("lanes");
    assert_eq!(lanes.len(), 1, "single channel");
    assert_eq!(lanes[0].tx_adaptive_eq_fault, Some(true));

    // Bit clear reads Some(false) at 12.5 — the monitor exists.
    a2h[118] = 0;
    let module = Sff8472Module::open(Pages::with_compliance(0x0A, a2h)).unwrap();
    assert_eq!(module.lanes().unwrap()[0].tx_adaptive_eq_fault, Some(false));
}

#[test]
#[allow(deprecated)]
fn pre_12_5_revisions_do_not_borrow_the_adaptive_eq_flag() {
    // Same bit pattern at rev 9.3 (A0h:94 = 0x01): the flag bit is not
    // modeled there, so it reads `None` — never a borrowed 12.5 meaning.
    let mut a2h = [0u8; 256];
    a2h[118] = 0b0001_0000;
    let module = Sff8472Module::open(Pages::with_compliance(0x01, a2h)).expect("rev 9.3 opens");
    let lanes = module.lanes().expect("lanes");
    assert_eq!(lanes[0].tx_adaptive_eq_fault, None);

    // The undetected union path decodes the union of revisions.
    let module = Sff8472Module::new(Pages::with_compliance(0x01, a2h));
    assert_eq!(
        module.lanes().unwrap()[0].tx_adaptive_eq_fault,
        Some(true),
        "union view decodes the union of revisions"
    );
}

#[test]
fn lanes_report_no_tx_los_or_cdr_lol() {
    // SFF-8472 defines no Tx LOS and no CDR LOL flags (they arrived with
    // the SFF-8636/8079 parallel-module maps), so the unified vocabulary
    // reports them as not-defined, whatever the bytes hold.
    let mut a2h = [0u8; 256];
    a2h[3] = 0xFF; // threshold bytes, irrelevant to signal flags
    a2h[110] = 0xFF; // every byte-110 state bit set
    let module = Sff8472Module::open(Pages::with_compliance(0x0A, a2h)).unwrap();
    let lane = &module.lanes().unwrap()[0];
    assert_eq!(lane.tx_los, None);
    assert_eq!(lane.tx_cdr_lol, None);
    assert_eq!(lane.rx_cdr_lol, None);
    // The byte-110 mirrors the spec does define still decode.
    assert_eq!(lane.rx_los, Some(true));
    assert_eq!(lane.tx_fault, Some(true));
}

// Raw expectations below come from Rev 12.4 Tables 8-3, 8-5, 8-8,
// 9-16 and 9-17, not from the generated bool-array indices.
fn rev_12_4_module(a2h: [u8; 256], ddi: bool, options: [u8; 2]) -> Sff8472Module<Pages> {
    let mut pages = Pages::with_compliance(0x09, a2h);
    pages.a0h[64..66].copy_from_slice(&options);
    pages.a0h[92] = if ddi { 0x60 } else { 0x20 };
    let module = Sff8472Module::open(pages).expect("rev 12.4 opens");
    assert_eq!(module.detected_rev(), Some(Rev::SFF8472_12_4));
    module
}

#[test]
fn module_state_uses_live_byte_110_even_without_option_flags() {
    for (status_byte, ddi, expected) in [
        (0x04, true, "fault"), // Tx fault, with neither LOS nor disable
        (0x02, true, "fault"), // Rx LOS alone
        (0x80, true, "tx_disabled"),
        (0x87, true, "fault,tx_disabled"),
        (0x40, true, "operational"), // soft disable select, not the pin mirror
        (0x00, false, "no_ddi"),
        (0x87, false, "no_ddi"), // A2h is not read when DDI is absent
    ] {
        let mut a2h = [0; 256];
        a2h[110] = status_byte;
        let state = rev_12_4_module(a2h, ddi, [0, 0]).module_state().unwrap();
        assert_eq!(state.status, expected, "A2h:110={status_byte:#04x}");
        assert_eq!(state.data_not_ready, ddi.then_some(status_byte == 0x87));
        assert_eq!(state.interrupt_asserted, None);
    }
}

#[test]
fn module_state_returns_no_ddi_without_touching_a2h() {
    struct NoA2h {
        a0h: [u8; 256],
    }
    impl Transport for NoA2h {
        fn read(
            &mut self,
            addr: u8,
            _page: u8,
            _bank: u8,
            offset: u8,
            buf: &mut [u8],
        ) -> Result<(), ModuleError> {
            if addr == 0xA2 {
                return Err(ModuleError::Io("NACK on 0xA2 (no DDM)".into()));
            }
            let start = offset as usize;
            buf.copy_from_slice(&self.a0h[start..start + buf.len()]);
            Ok(())
        }
        fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
            Err(ModuleError::Unsupported)
        }
        fn probe(&mut self) -> Result<(), ModuleError> {
            Ok(())
        }
    }
    let mut a0h = [0u8; 256];
    a0h[0] = 0x03; // SFP
    a0h[92] = 0x00; // digital_diagnostics_implemented = false
    a0h[94] = 0x09; // SFF-8472 Rev 12.4
    let module = Sff8472Module::open(NoA2h { a0h }).expect("opens without A2h");
    let state = module.module_state().expect("no_ddi without touching A2h");
    assert_eq!(state.status, "no_ddi");
    assert_eq!(state.data_not_ready, None);
}

#[test]
fn module_state_does_not_turn_capabilities_into_live_status() {
    for options in [
        [0x00, 0x1a], // Tx disable, Tx fault, normal Rx LOS advertised
        [0x16, 0x1a], // also exercise unrelated A0h:64 bits
    ] {
        let state = rev_12_4_module([0; 256], true, options)
            .module_state()
            .unwrap();
        assert_eq!(state.status, "operational", "A0h options={options:02x?}");
    }
}

#[test]
fn module_state_aggregates_both_temp_and_vcc_alarm_directions() {
    for (mask, expected) in [
        (0x80, [true, false, false, false]), // temp high
        (0x40, [false, true, false, false]), // temp low
        (0x20, [false, false, true, false]), // voltage high
        (0x10, [false, false, false, true]), // voltage low
    ] {
        let mut a2h = [0; 256];
        a2h[112] = mask;
        let module = rev_12_4_module(a2h, true, [0, 0]);
        let flags = module.flags().unwrap();
        assert_eq!(
            [
                flags.temp_high_alarm,
                flags.temp_low_alarm,
                flags.supply_high_alarm,
                flags.supply_low_alarm
            ],
            expected,
            "flags() at A2h:112={mask:#04x}"
        );
        let [th, tl, vh, vl] = expected;
        let state = module.module_state().unwrap();
        assert_eq!(
            (state.temp_alarm, state.vcc_alarm),
            (th || tl, vh || vl),
            "A2h:112={mask:#04x}"
        );
        assert!(!state.temp_warning && !state.vcc_warning);
    }
}

#[test]
fn module_state_aggregates_both_temp_and_vcc_warning_directions() {
    for (mask, expected) in [
        (0x80, (true, false)),
        (0x40, (true, false)),
        (0x20, (false, true)),
        (0x10, (false, true)),
    ] {
        let mut a2h = [0; 256];
        a2h[116] = mask;
        let state = rev_12_4_module(a2h, true, [0, 0]).module_state().unwrap();
        assert_eq!(
            (state.temp_warning, state.vcc_warning),
            expected,
            "A2h:116={mask:#04x}"
        );
        assert!(!state.temp_alarm && !state.vcc_alarm);
    }
}

#[test]
fn module_state_does_not_report_bias_flags_as_module_alarms_or_warnings() {
    let mut a2h = [0; 256];
    a2h[112] = 0x0c; // bias high and low alarm
    a2h[116] = 0x0c; // bias high and low warning
    let module = rev_12_4_module(a2h, true, [0, 0]);
    let flags = module.flags().unwrap();
    assert!(flags.lanes[0].tx_bias_high_alarm && flags.lanes[0].tx_bias_low_alarm);
    assert!(flags.lanes[0].tx_bias_high_warning && flags.lanes[0].tx_bias_low_warning);
    let state = module.module_state().unwrap();
    assert!(!state.temp_alarm && !state.temp_warning);
    assert_eq!((state.vcc_alarm, state.vcc_warning), (false, false));
}
