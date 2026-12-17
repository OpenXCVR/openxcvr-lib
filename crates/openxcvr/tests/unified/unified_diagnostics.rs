use std::time::Duration;

use openxcvr::xcvr::{
    open_transport, plan_diagnostics, Concept, DiagnosticsStepper, ErrorKind, OpenOptions,
    Standard, StepAction, StepFailure, StepOutcome, Value,
};
use openxcvr_core::{
    error::ModuleError, transport::Transport, types::management::Range, Family, Rev,
};

const STANDARD: Standard = Standard {
    family: Family::Cmis,
    reported_revision: 0x53,
    decoded_revision: Rev::CMIS_5_3,
    assumed: false,
};
const SETTLE: Duration = Duration::from_millis(10);

fn range(page: u8, bank: u8, offset: u8, len: u16) -> Range {
    Range {
        address: 0x50,
        page,
        bank,
        offset,
        len,
    }
}

fn read(plan: &mut DiagnosticsStepper, expected: Range, bytes: &[u8]) {
    assert!(
        matches!(plan.next_action(), StepAction::Read { range } if *range == expected),
        "{:?}",
        plan.next_action()
    );
    plan.advance(StepOutcome::Read(bytes.into()), Duration::ZERO);
}

fn admit(plan: &mut DiagnosticsStepper, banks: u8, bank: u8, gated: bool, realtime: u8) {
    read(plan, range(0, 0, 1, 2), &[0x53, 0]);
    read(plan, range(1, 0, 142, 1), &[0x20 | banks]);
    while let StepAction::Read { range: r } = *plan.next_action() {
        assert_eq!(r, range(0x13, bank, r.offset, 1));
        plan.advance(
            StepOutcome::Read(vec![match r.offset {
                129 => {
                    if gated {
                        0x20
                    } else {
                        0
                    }
                }
                130 => realtime,
                other => panic!("unrequested diagnostic advertisement offset {other}"),
            }]),
            Duration::ZERO,
        );
    }
}

fn write(plan: &mut DiagnosticsStepper, bank: u8, selector: u8) {
    assert!(
        matches!(plan.next_action(), StepAction::Write { range: r, bytes }
        if *r == range(0x14, bank, 128, 1) && bytes == &[selector]),
        "expected selector {selector} in bank {bank}, got {:?}",
        plan.next_action()
    );
    plan.advance(StepOutcome::Written, Duration::ZERO);
    assert!(matches!(plan.next_action(), StepAction::Wait { min, max }
        if *min == SETTLE && *max == Duration::MAX));
}

#[test]
fn acquires_each_advertised_view_for_the_requested_lanes() {
    let mut plan = plan_diagnostics(STANDARD, &[1, 5]).unwrap();
    admit(&mut plan, 0, 0, true, 0x33);
    for selector in [1, 2, 3, 4, 5, 6, 0x11, 0x12, 0x13, 0x14, 0x15] {
        write(&mut plan, 0, selector);
        plan.advance(StepOutcome::Waited, SETTLE);
        read(&mut plan, range(0x14, 0, 128, 1), &[selector]);
        let mut bytes = [0; 64];
        match selector {
            1 | 0x11 => {
                // CMIS F16: mantissa 256, exponent 12 gives 256 × 10^-12.
                bytes[..2].copy_from_slice(&((12u16 << 11) | 256).to_be_bytes());
            }
            6 => {
                bytes[16..18].copy_from_slice(&0x12c0u16.to_le_bytes());
                bytes[48..50].copy_from_slice(&0x2000u16.to_le_bytes());
            }
            _ => {
                let errors = (1u64 << 60) + u64::from(selector);
                bytes[..8].copy_from_slice(&errors.to_le_bytes());
                let bits = if selector == 3 { 0x1040u64 } else { 0x1021 };
                bytes[8..16].copy_from_slice(&bits.to_le_bytes());
            }
        }
        // A single size-matched READ per requested scalar; no reserved bytes
        // or unrequested lanes, even when they share this selector view.
        let (offsets, len): (&[u8], u16) = match selector {
            1 | 0x11 => (&[192, 200, 208, 216], 2),
            6 => (&[208, 216, 240, 248], 2),
            _ => (&[192, 200], 8),
        };
        for &offset in offsets {
            let start = usize::from(offset - 192);
            read(
                &mut plan,
                range(0x14, 0, offset, len),
                &bytes[start..start + usize::from(len)],
            );
        }
    }
    let StepAction::Finished { outcome } = plan.next_action() else {
        panic!("{:?}", plan.next_action())
    };
    assert_eq!(outcome.standard, STANDARD);
    assert_eq!(outcome.measurements.len(), 28);
    assert!(outcome.measurements.iter().all(|r| matches!(r.lane, 1 | 5)));
    let sample = |concept, lane| {
        outcome
            .measurements
            .iter()
            .find(|r| r.concept == concept && r.lane == lane)
            .unwrap()
    };
    let Value::Quantity(ber) = sample(Concept::HostSideBer, 1).value else {
        panic!("BER not a ratio")
    };
    assert!((ber - 2.56e-10).abs() < 1e-22, "{ber}");
    assert_eq!(
        sample(Concept::HostSideSnrDb, 1).value,
        Value::Quantity(18.75)
    );
    assert_eq!(
        sample(Concept::MediaSideSnrDb, 1).value,
        Value::Quantity(32.0)
    );
    assert_eq!(
        sample(Concept::HostSideErrorCount, 5).value,
        Value::Count((1u64 << 60) + 3)
    );
    assert_eq!(
        sample(Concept::GatedMediaSideErrorCount, 5).value,
        Value::Count((1u64 << 60) + 0x15)
    );
    let bits = sample(Concept::HostSideBitCount, 1);
    assert_eq!(bits.value, Value::Count(0x1020));
    assert_eq!(bits.pattern_sync_lost, Some(true));
    let even_bits = sample(Concept::HostSideBitCount, 5);
    assert_eq!(even_bits.value, Value::Count(0x1040));
    assert_eq!(even_bits.pattern_sync_lost, Some(false));
}

#[test]
fn reports_cannot_skip_the_selector_write_or_settling_wait() {
    for stop in 0..6 {
        let mut plan = plan_diagnostics(STANDARD, &[1]).unwrap();
        admit(&mut plan, 0, 0, false, 1);
        if stop != 0 && stop != 5 {
            write(&mut plan, 0, 1);
        }
        if stop == 3 || stop == 4 {
            plan.advance(StepOutcome::Waited, SETTLE);
        }
        if stop == 4 {
            read(&mut plan, range(0x14, 0, 128, 1), &[1]);
        }
        match stop {
            0 | 1 => plan.advance(StepOutcome::Read(vec![0; 64]), SETTLE),
            2 => plan.advance(StepOutcome::Waited, SETTLE - Duration::from_nanos(1)),
            3 => plan.advance(StepOutcome::Read(vec![0]), Duration::ZERO),
            4 => plan.advance(StepOutcome::Read(vec![0; 1]), Duration::ZERO),
            _ => plan.advance(StepOutcome::Failed("write failed".into()), Duration::ZERO),
        }
        let StepAction::Failure { reason } = plan.next_action() else {
            panic!("case {stop}: {:?}", plan.next_action())
        };
        match stop {
            0 | 1 => assert_eq!(reason, &StepFailure::UnexpectedOutcome),
            2 => assert_eq!(reason, &StepFailure::WaitOutOfBounds),
            3 => assert!(
                matches!(reason, StepFailure::Procedure(e) if e.kind() == ErrorKind::InvalidData)
            ),
            4 => assert_eq!(
                reason,
                &StepFailure::ReadLength {
                    expected: 2,
                    actual: 1
                }
            ),
            _ => assert_eq!(reason, &StepFailure::ActionFailed("write failed".into())),
        }
        plan.advance(StepOutcome::Read(vec![0; 64]), SETTLE);
        assert!(matches!(plan.next_action(), StepAction::Failure { .. }));
    }
}

#[test]
fn qualification_and_advertisement_fail_before_selecting_the_window() {
    for (byte, rev, assumed) in [
        (0x30, Rev::CMIS_3_0, false),
        (0x40, Rev::CMIS_4_0, false),
        (0x59, Rev::CMIS_5_4, true),
    ] {
        let standard = Standard {
            reported_revision: byte,
            decoded_revision: rev,
            assumed,
            ..STANDARD
        };
        assert_eq!(
            plan_diagnostics(standard, &[1]).err().unwrap().kind(),
            ErrorKind::Unsupported
        );
    }
    for lanes in [&[][..], &[0], &[1, 1], &[257]] {
        assert_eq!(
            plan_diagnostics(STANDARD, lanes).err().unwrap().kind(),
            ErrorKind::InvalidRequest
        );
    }
    for (lanes, lower, advertisement) in [
        (&[1][..], [0x53, 0x80], None),
        (&[1], [0x53, 0], Some(0)),
        (&[9], [0x53, 0], Some(0x20)),
    ] {
        let mut plan = plan_diagnostics(STANDARD, lanes).unwrap();
        read(&mut plan, range(0, 0, 1, 2), &lower);
        if let Some(advertisement) = advertisement {
            read(&mut plan, range(1, 0, 142, 1), &[advertisement]);
        }
        assert!(
            matches!(plan.next_action(), StepAction::Failure { reason: StepFailure::Procedure(e) }
            if e.kind() == ErrorKind::Unsupported)
        );
    }
    let mut plan = plan_diagnostics(STANDARD, &[1]).unwrap();
    admit(&mut plan, 0, 0, false, 0);
    assert!(
        matches!(plan.next_action(), StepAction::Failure { reason: StepFailure::Procedure(e) }
        if e.kind() == ErrorKind::Unsupported)
    );
}

#[test]
fn handle_does_no_io_and_bank_and_side_advertisement_are_respected() {
    struct OpenOnly;
    impl Transport for OpenOnly {
        fn read(
            &mut self,
            a: u8,
            p: u8,
            b: u8,
            offset: u8,
            bytes: &mut [u8],
        ) -> Result<(), ModuleError> {
            assert_eq!((a, p, b), (0x50, 0, 0));
            let start = usize::from(offset);
            bytes.copy_from_slice(&[0x18, 0x53][start..start + bytes.len()]);
            Ok(())
        }
        fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
            panic!("handle wrote")
        }
        fn probe(&mut self) -> Result<(), ModuleError> {
            panic!("handle probed")
        }
    }
    let mut handle = open_transport(OpenOnly, OpenOptions::default()).unwrap();
    assert_eq!(
        handle.get(Concept::HostSideSnrDb).err().unwrap().kind(),
        ErrorKind::InvalidRequest
    );
    let mut plan = handle.plan_diagnostics(&[9]).unwrap();
    assert_eq!(plan.standard(), STANDARD);
    admit(&mut plan, 1, 1, false, 0x10);
    write(&mut plan, 1, 6);
    plan.advance(StepOutcome::Waited, SETTLE * 2);
    read(&mut plan, range(0x14, 1, 128, 1), &[6]);
    read(&mut plan, range(0x14, 1, 208, 2), &0x1100u16.to_le_bytes());
    let StepAction::Finished { outcome } = plan.next_action() else {
        panic!("{:?}", plan.next_action())
    };
    assert_eq!(outcome.measurements.len(), 1);
    let sample = &outcome.measurements[0];
    assert_eq!(
        (sample.concept, sample.lane, &sample.value),
        (Concept::HostSideSnrDb, 9, &Value::Quantity(17.0))
    );
}

#[test]
fn each_view_requires_its_own_write_and_wait_reports() {
    for report_second_write in [false, true] {
        let mut plan = plan_diagnostics(STANDARD, &[9]).unwrap();
        admit(&mut plan, 1, 1, false, 0x11);
        write(&mut plan, 1, 1);
        plan.advance(StepOutcome::Waited, SETTLE);
        read(&mut plan, range(0x14, 1, 128, 1), &[1]);
        read(&mut plan, range(0x14, 1, 192, 2), &[0; 2]);
        read(&mut plan, range(0x14, 1, 208, 2), &[0; 2]);
        assert!(
            matches!(plan.next_action(), StepAction::Write { range: r, bytes }
            if *r == range(0x14, 1, 128, 1) && bytes == &[6])
        );
        if report_second_write {
            write(&mut plan, 1, 6);
        }
        plan.advance(StepOutcome::Read(vec![0; 2]), SETTLE);
        assert!(matches!(
            plan.next_action(),
            StepAction::Failure {
                reason: StepFailure::UnexpectedOutcome
            }
        ));
    }
}

#[test]
fn capabilities_read_only_layout_header_and_advertisements() {
    struct Advertisement {
        flat: bool,
        phase: usize,
    }
    impl Transport for Advertisement {
        fn read(
            &mut self,
            a: u8,
            p: u8,
            b: u8,
            offset: u8,
            out: &mut [u8],
        ) -> Result<(), ModuleError> {
            assert_eq!((a, b), (0x50, 0));
            match self.phase {
                0 => {
                    assert_eq!((p, offset, out.len()), (0, 0, 2));
                    out.copy_from_slice(&[0x18, 0x53]);
                }
                1 => {
                    assert_eq!((p, offset, out.len()), (0, 2, 1));
                    out[0] = if self.flat { 0x80 } else { 0 };
                }
                2 if !self.flat => {
                    assert_eq!((p, offset, out.len()), (0, 0, 2));
                    out.copy_from_slice(&[0x18, 0x53]);
                }
                3 if !self.flat => {
                    assert_eq!((p, offset, out.len()), (1, 142, 1));
                    // Advertising VDM must not trigger its separate Page 2Fh
                    // read while checking one diagnostics concept.
                    out[0] = 0x60;
                }
                4 if !self.flat => {
                    assert_eq!((p, offset, out.len()), (0x13, 130, 1));
                    out[0] = 0x10;
                }
                _ => panic!("unexpected diagnostics capability read"),
            }
            self.phase += 1;
            Ok(())
        }
        fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
            panic!("handle wrote")
        }
        fn probe(&mut self) -> Result<(), ModuleError> {
            panic!("handle probed")
        }
    }
    use openxcvr::xcvr::pure::{Reason, Support};
    for (flat, concept, expect) in [
        (
            true,
            Concept::HostSideSnrDb,
            Support::Unsupported(Reason::NotAdvertised),
        ),
        (false, Concept::HostSideSnrDb, Support::Supported),
        (
            false,
            Concept::MediaSideSnrDb,
            Support::Unsupported(Reason::NotAdvertised),
        ),
    ] {
        let mut handle =
            open_transport(Advertisement { flat, phase: 0 }, OpenOptions::default()).unwrap();
        assert_eq!(handle.supports(concept).unwrap(), expect);
    }
}

#[test]
fn scalar_footprints_do_not_depend_on_full_page_read_support() {
    for (revision, full_page_read) in [
        (Rev::CMIS_5_0, None),
        (Rev::CMIS_5_1, None),
        (Rev::CMIS_5_2, None),
        (Rev::CMIS_5_3, Some(1)),
        (Rev::CMIS_5_3, Some(2)),
        (Rev::CMIS_5_4, Some(1)),
        (Rev::CMIS_5_4, Some(2)),
    ] {
        let extended = revision == Rev::CMIS_5_4;
        let bank = if extended { 31 } else { 0 };
        let lane = u16::from(bank) * 8 + 8;
        let standard = Standard {
            reported_revision: 0x50 | revision.minor,
            decoded_revision: revision,
            ..STANDARD
        };
        let mut plan = plan_diagnostics(standard, &[lane]).unwrap();
        read(
            &mut plan,
            range(0, 0, 1, 2),
            &[standard.reported_revision, 0],
        );
        let mut advertisement = [0; 128];
        advertisement[142 - 128] = if extended { 0x23 } else { 0x20 };
        advertisement[174 - 128] = 31;
        advertisement[251 - 128] = full_page_read.unwrap_or(0);
        // No probe of byte 251: neither advertised support nor its absence
        // changes the per-register coherency guarantee.
        read(&mut plan, range(1, 0, 142, 1), &advertisement[14..15]);
        if extended {
            read(&mut plan, range(1, 0, 174, 1), &advertisement[46..47]);
        }
        read(&mut plan, range(0x13, bank, 130, 1), &[0x12]);
        read(&mut plan, range(0x13, bank, 129, 1), &[0]);
        write(&mut plan, bank, 3);
        plan.advance(StepOutcome::Waited, SETTLE);
        read(&mut plan, range(0x14, bank, 128, 1), &[3]);
        read(&mut plan, range(0x14, bank, 240, 8), &20u64.to_le_bytes());
        read(&mut plan, range(0x14, bank, 248, 8), &200u64.to_le_bytes());
        write(&mut plan, bank, 5);
        plan.advance(StepOutcome::Waited, SETTLE);
        read(&mut plan, range(0x14, bank, 128, 1), &[5]);
        read(&mut plan, range(0x14, bank, 240, 8), &22u64.to_le_bytes());
        read(&mut plan, range(0x14, bank, 248, 8), &220u64.to_le_bytes());
        write(&mut plan, bank, 6);
        plan.advance(StepOutcome::Waited, SETTLE);
        read(&mut plan, range(0x14, bank, 128, 1), &[6]);
        read(
            &mut plan,
            range(0x14, bank, 222, 2),
            &0x0560u16.to_le_bytes(),
        );
        let StepAction::Finished { outcome } = plan.next_action() else {
            panic!("{:?}", plan.next_action())
        };
        assert_eq!(outcome.standard, standard);
        assert_eq!(outcome.measurements.len(), 5);
        assert!(outcome
            .measurements
            .iter()
            .all(|sample| sample.lane == lane));
        for (concept, value) in [
            (Concept::HostSideErrorCount, Value::Count(20)),
            (Concept::HostSideBitCount, Value::Count(200)),
            (Concept::MediaSideErrorCount, Value::Count(22)),
            (Concept::MediaSideBitCount, Value::Count(220)),
            (Concept::HostSideSnrDb, Value::Quantity(5.375)),
        ] {
            assert!(outcome
                .measurements
                .iter()
                .any(|s| s.concept == concept && s.value == value));
        }
    }
}

#[test]
fn changed_revision_is_rejected_before_any_advertisement_or_selector_write() {
    let mut plan = plan_diagnostics(STANDARD, &[1]).unwrap();
    read(&mut plan, range(0, 0, 1, 2), &[0x54, 0]);
    assert!(matches!(plan.next_action(),
        StepAction::Failure { reason: StepFailure::Procedure(e) }
            if e.kind() == ErrorKind::InvalidData && e.to_string().contains("revision changed")
    ));
}
