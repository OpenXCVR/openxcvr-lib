use std::time::Duration;

use openxcvr::xcvr::{
    open_transport, plan_firmware_update, ErrorKind, FirmwareFailure, FirmwareUpdateOutcome,
    FirmwareUpdateStepper, OpenOptions, Standard, StepAction, StepFailure, StepOutcome,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scenario {
    None,
    Flat,
    NoCdb,
    Foreground,
    BusyMailbox,
    NoLpl,
    HeaderTooLong,
    HeaderLargerThanImage,
    NoCopy,
    IncoherentBanks,
    WrongBankAfterReset,
    RevisionChanged,
    NotCommitted,
    WriteFailed,
    WrongOutcome,
    ShortRead,
    EarlyWait,
    LateWait,
    BusyUntilTimeout,
    BusyWithOneNanosecondLeft,
    RejectStart,
    BadStatus,
    StaleHeader,
    BadChecksum,
    NonzeroEmptyChecksum,
    LongFeatures,
    ShortFirmwareInfo,
    LongFirmwareInfo,
}

#[derive(Debug)]
struct Command {
    opcode: u16,
    payload: Vec<u8>,
    reply: Vec<u8>,
}

fn command(opcode: u16, payload: &[u8], reply: &[u8]) -> Command {
    Command {
        opcode,
        payload: payload.to_vec(),
        reply: reply.to_vec(),
    }
}

fn info(status: u8) -> [u8; 110] {
    let mut reply = [0; 110];
    reply[..2].copy_from_slice(&[status, 0b011]);
    reply[2] = 1; // A is the original image.
    reply[38] = 2; // B is the target image.
    reply
}

type Action = StepAction<FirmwareUpdateOutcome, FirmwareFailure>;

fn range(page: u8, offset: u8, len: usize) -> Range {
    Range {
        address: 0x50,
        bank: 0,
        page,
        offset,
        len: len.try_into().unwrap(),
    }
}

fn checksum(bytes: &[u8]) -> u8 {
    255 - (bytes.iter().map(|&byte| u32::from(byte)).sum::<u32>() % 256) as u8
}

struct Script<'a> {
    stepper: &'a mut FirmwareUpdateStepper,
    scenario: Scenario,
}

impl Script<'_> {
    fn report(&mut self, expected: Action, outcome: StepOutcome, elapsed: Duration) {
        assert_eq!(self.stepper.next_action(), &expected, "{:?}", self.scenario);
        self.stepper.advance(outcome, elapsed);
    }

    fn read(&mut self, page: u8, offset: u8, bytes: &[u8]) {
        self.report(
            Action::Read {
                range: range(page, offset, bytes.len()),
            },
            StepOutcome::Read(bytes.to_vec()),
            Duration::ZERO,
        );
    }

    fn write_result(&mut self, offset: u8, bytes: &[u8], outcome: StepOutcome) {
        self.report(
            Action::Write {
                range: range(0x9f, offset, bytes.len()),
                bytes: bytes.to_vec(),
            },
            outcome,
            Duration::ZERO,
        );
    }

    fn write(&mut self, offset: u8, bytes: &[u8]) {
        self.write_result(offset, bytes, StepOutcome::Written);
    }

    fn wait(&mut self, min: Duration, max: Duration, elapsed: Duration) {
        assert!(max > min);
        self.report(Action::Wait { min, max }, StepOutcome::Waited, elapsed);
    }

    /// Assert an entire command exchange, or its exact prefix before the scripted fault.
    fn exchange(&mut self, cmd: &Command, zero_durations: bool) -> bool {
        let ms = Duration::from_millis;
        let us = Duration::from_micros;
        let ns = Duration::from_nanos;
        let opcode = cmd.opcode;
        let id = opcode.to_be_bytes();
        let mut stage = vec![0, 0, cmd.payload.len() as u8];
        stage.push(checksum(&[id.as_slice(), &stage, &cmd.payload].concat()));
        // Table 8-179 permits writing a sentinel to the reply header. These
        // two bytes are not part of the command checksum.
        stage.extend([0xff, 0xff]);
        stage.extend(&cmd.payload);
        for (i, chunk) in stage.chunks(8).enumerate() {
            let outcome = match self.scenario {
                Scenario::WriteFailed => {
                    StepOutcome::Failed("transport I/O error: scripted write failure".into())
                }
                Scenario::WrongOutcome => StepOutcome::Waited,
                _ => StepOutcome::Written,
            };
            self.write_result(130 + 8 * i as u8, chunk, outcome);
            if matches!(
                self.scenario,
                Scenario::WriteFailed | Scenario::WrongOutcome
            ) {
                return false;
            }
        }
        self.write(128, &id);

        let zero_duration = zero_durations && matches!(opcode, 0x0101 | 0x0103 | 0x0107);
        let max = ms(match opcode {
            _ if zero_duration => 81,
            0x0101 => 280,
            0x0103 => 180,
            0x0107 => 380,
            0x0109 => 2080,
            _ => 5040,
        });
        let elapsed = match (self.scenario, opcode) {
            (Scenario::EarlyWait, _) => Duration::ZERO,
            (Scenario::LateWait, _) => ms(5041),
            (Scenario::BusyUntilTimeout, 0x0101) => ms(279),
            (Scenario::BusyWithOneNanosecondLeft, 0x0101) => ms(280) - ns(1),
            _ if zero_duration => ms(80) + ns(1),
            _ => ms(80),
        };
        self.wait(ms(80), max, elapsed);
        if matches!(self.scenario, Scenario::EarlyWait | Scenario::LateWait) {
            return false;
        }

        if opcode == 0x0101 || zero_duration {
            self.read(0, 37, &[0x83]);
            match self.scenario {
                Scenario::BusyUntilTimeout => {
                    self.wait(us(500), ms(1), us(750));
                    self.read(0, 37, &[0x83]);
                    self.wait(us(125), us(250), us(250));
                    self.read(0, 37, &[0x83]);
                    return false;
                }
                Scenario::BusyWithOneNanosecondLeft => return false,
                _ if zero_duration => self.wait(ns(499_999), ns(999_999), us(750)),
                _ => self.wait(ms(1), ms(200), ms(1)),
            }
        }
        match self.scenario {
            Scenario::RejectStart if opcode == 0x0101 => {
                self.read(0, 37, &[0x42]);
                return false;
            }
            Scenario::BadStatus => {
                self.read(0, 37, &[0]);
                return false;
            }
            _ => self.read(0, 37, &[1]),
        }

        let mut header = [
            cmd.reply.len() as u8,
            if cmd.reply.is_empty() {
                0
            } else {
                checksum(&cmd.reply)
            },
        ];
        match self.scenario {
            Scenario::StaleHeader => header = [0xff, 0xff],
            Scenario::BadChecksum => header[1] ^= 1,
            Scenario::NonzeroEmptyChecksum if opcode == 0x0101 => header[1] = 0xff,
            _ => {}
        }
        self.read(0x9f, 134, &header);
        if self.scenario == Scenario::StaleHeader
            || (self.scenario == Scenario::LongFeatures && opcode == 0x0041)
            || (matches!(
                self.scenario,
                Scenario::ShortFirmwareInfo | Scenario::LongFirmwareInfo
            ) && opcode == 0x0100)
            || (self.scenario == Scenario::NonzeroEmptyChecksum && opcode == 0x0101)
        {
            return false;
        }
        for (i, chunk) in cmd.reply.chunks(8).enumerate() {
            self.read(0x9f, 136 + 8 * i as u8, chunk);
        }
        if opcode == 0x0109 {
            self.wait(ms(6000), Duration::MAX, ms(6000));
            self.read(
                0,
                1,
                &[if self.scenario == Scenario::RevisionChanged {
                    0x54
                } else {
                    0x53
                }],
            );
            if self.scenario == Scenario::RevisionChanged {
                return false;
            }
            self.read(0, 2, &[0]);
            self.read(1, 163, &[0x60]);
            self.read(0, 37, &[0]);
        }
        true
    }
}

fn drive(stepper: &mut FirmwareUpdateStepper, scenario: Scenario, zero_durations: bool) {
    let mut script = Script { stepper, scenario };
    if scenario == Scenario::ShortRead {
        script.report(
            Action::Read {
                range: range(0, 2, 1),
            },
            StepOutcome::Read(vec![]),
            Duration::ZERO,
        );
        return;
    }
    script.read(0, 2, &[if scenario == Scenario::Flat { 0x80 } else { 0 }]);
    if scenario == Scenario::Flat {
        return;
    }
    script.read(
        1,
        163,
        &[match scenario {
            Scenario::NoCdb => 0,
            Scenario::Foreground => 0x40,
            _ => 0x60,
        }],
    );
    if matches!(scenario, Scenario::NoCdb | Scenario::Foreground) {
        return;
    }
    script.read(
        0,
        37,
        &[if scenario == Scenario::BusyMailbox {
            0x81
        } else {
            0
        }],
    );
    if scenario == Scenario::BusyMailbox {
        return;
    }

    let mut features = vec![0; 18];
    features[1] = 0x0a; // Advertise Copy; duration units are 10 ms.
    features[2] = 2; // Vendor header in 0101h, not in 0103h.
    features[5] = 1; // LPL.
    if !zero_durations {
        features[9] = 20; // Start.
        features[13] = 10; // Write.
        features[15] = 30; // Complete.
    }
    match scenario {
        Scenario::NoLpl => features[5] = 0x10,
        Scenario::NoCopy => features[1] &= !2,
        Scenario::HeaderTooLong => features[2] = 113,
        Scenario::HeaderLargerThanImage => features[2] = 3,
        Scenario::LongFeatures => features.push(0),
        _ => {}
    }
    let mut before = info(if scenario == Scenario::IncoherentBanks {
        0x13
    } else {
        0x43
    })
    .to_vec();
    match scenario {
        Scenario::ShortFirmwareInfo => before.truncate(74),
        Scenario::LongFirmwareInfo => before.push(0),
        _ => {}
    }
    let running = if scenario == Scenario::WrongBankAfterReset {
        0x03
    } else {
        0x12
    };
    let committed = if scenario == Scenario::NotCommitted {
        0x12
    } else {
        0x30
    };
    let commands = [
        command(0x0041, &[], &features),
        command(0x0100, &[], &before),
        command(0x0101, &[0, 0, 0, 127, 0, 0, 0, 0, 0, 1], &[]),
        // 120 bytes of LPL minus four for the address: two blocks relative to the header end.
        command(0x0103, &[vec![0; 4], (2..118).collect()].concat(), &[]),
        command(
            0x0103,
            &[vec![0, 0, 0, 116], (118..127).collect()].concat(),
            &[],
        ),
        command(0x0107, &[], &[]),
        command(0x0109, &[0, 0, 0x0f, 0xa0], &[]),
        command(0x0100, &[], &info(running)),
        command(0x010a, &[], &[]),
        command(0x0100, &[], &info(committed)),
    ];
    for (index, cmd) in commands.iter().enumerate() {
        if !script.exchange(cmd, zero_durations) {
            break;
        }
        if matches!(
            (index, scenario),
            (
                0,
                Scenario::NoLpl
                    | Scenario::HeaderTooLong
                    | Scenario::HeaderLargerThanImage
                    | Scenario::BadChecksum
            ) | (1, Scenario::IncoherentBanks)
                | (7, Scenario::WrongBankAfterReset)
        ) {
            break;
        }
    }
}

#[test]
fn downloads_runs_and_checks_the_commit_using_only_caller_exchanges() {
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
            let header = [0x18, 0x53];
            let start = usize::from(offset);
            bytes.copy_from_slice(&header[start..start + bytes.len()]);
            Ok(())
        }
        fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
            panic!("The handle must never write")
        }
        fn probe(&mut self) -> Result<(), ModuleError> {
            panic!("The handle must never probe")
        }
    }
    let handle = open_transport(OpenOnly, OpenOptions::default()).unwrap();
    let mut stepper = handle
        .plan_firmware_update(&(0..127).collect::<Vec<_>>())
        .unwrap();
    assert_eq!(stepper.standard(), STANDARD);
    drive(&mut stepper, Scenario::None, false);
    assert!(
        matches!(stepper.next_action(), StepAction::Finished { outcome }
        if outcome.standard == STANDARD && outcome.image_bytes == 127)
    );
    stepper.advance(StepOutcome::Written, Duration::ZERO);
    assert!(matches!(stepper.next_action(), StepAction::Finished { .. }));
}

#[test]
fn refuses_unknown_wire_protocol_or_empty_image_before_issuing_any_action() {
    for standard in [
        Standard {
            assumed: true,
            reported_revision: 0x55,
            ..STANDARD
        },
        Standard {
            decoded_revision: Rev::CMIS_5_4,
            reported_revision: 0x54,
            ..STANDARD
        },
        Standard {
            family: Family::Sff8472,
            ..STANDARD
        },
    ] {
        assert_eq!(
            plan_firmware_update(standard, &[1]).err().unwrap().kind(),
            ErrorKind::Unsupported
        );
    }
    assert_eq!(
        plan_firmware_update(STANDARD, &[]).err().unwrap().kind(),
        ErrorKind::InvalidRequest
    );
}

#[test]
fn failures_stop_the_script_at_the_first_uncertain_exchange() {
    use FirmwareFailure as F;
    use StepFailure as S;
    let cases = [
        (Scenario::Flat, S::Procedure(F::UnsupportedCdb)),
        (Scenario::NoCdb, S::Procedure(F::UnsupportedCdb)),
        (Scenario::Foreground, S::Procedure(F::UnsupportedCdb)),
        (Scenario::BusyMailbox, S::Procedure(F::MailboxBusy)),
        (Scenario::NoLpl, S::Procedure(F::UnsupportedFirmware)),
        (Scenario::HeaderTooLong, S::Procedure(F::InvalidImageHeader)),
        (
            Scenario::HeaderLargerThanImage,
            S::Procedure(F::InvalidImageHeader),
        ),
        (
            Scenario::IncoherentBanks,
            S::Procedure(F::UnexpectedFirmwareState { opcode: 0x0100 }),
        ),
        (
            Scenario::RevisionChanged,
            S::Procedure(F::UnexpectedFirmwareState { opcode: 0x0109 }),
        ),
        (
            Scenario::WrongBankAfterReset,
            S::Procedure(F::UnexpectedFirmwareState { opcode: 0x0109 }),
        ),
        (
            Scenario::NotCommitted,
            S::Procedure(F::UnexpectedFirmwareState { opcode: 0x010a }),
        ),
        (
            Scenario::WriteFailed,
            S::ActionFailed("transport I/O error: scripted write failure".into()),
        ),
        (Scenario::WrongOutcome, S::UnexpectedOutcome),
        (
            Scenario::ShortRead,
            S::ReadLength {
                expected: 1,
                actual: 0,
            },
        ),
        (Scenario::EarlyWait, S::WaitOutOfBounds),
        (Scenario::LateWait, S::WaitOutOfBounds),
        (
            Scenario::RejectStart,
            S::Procedure(F::CommandRejected {
                opcode: 0x0101,
                status: 0x42,
            }),
        ),
        (
            Scenario::BadStatus,
            S::Procedure(F::InvalidReply { opcode: 0x0041 }),
        ),
        (
            Scenario::StaleHeader,
            S::Procedure(F::InvalidReply { opcode: 0x0041 }),
        ),
        (
            Scenario::BadChecksum,
            S::Procedure(F::InvalidReply { opcode: 0x0041 }),
        ),
        (
            Scenario::NonzeroEmptyChecksum,
            S::Procedure(F::InvalidReply { opcode: 0x0101 }),
        ),
        (
            Scenario::LongFeatures,
            S::Procedure(F::InvalidReply { opcode: 0x0041 }),
        ),
        (
            Scenario::ShortFirmwareInfo,
            S::Procedure(F::InvalidReply { opcode: 0x0100 }),
        ),
        (
            Scenario::LongFirmwareInfo,
            S::Procedure(F::InvalidReply { opcode: 0x0100 }),
        ),
    ];
    for (scenario, expected) in cases {
        let image_size = if scenario == Scenario::HeaderLargerThanImage {
            2
        } else {
            127
        };
        let mut stepper =
            plan_firmware_update(STANDARD, &(0..image_size).collect::<Vec<_>>()).unwrap();
        drive(&mut stepper, scenario, false);
        assert_eq!(
            stepper.next_action(),
            &StepAction::Failure { reason: expected },
            "{scenario:?}"
        );
        stepper.advance(StepOutcome::Written, Duration::ZERO);
        assert!(matches!(stepper.next_action(), StepAction::Failure { .. }));
    }
}

#[test]
fn lpl_download_does_not_require_optional_copy_command() {
    assert_update_finishes(Scenario::NoCopy, false);
}

#[test]
fn zero_advertised_duration_allows_capture_overshoot_and_busy_poll() {
    assert_update_finishes(Scenario::None, true);
}

fn assert_update_finishes(scenario: Scenario, zero_durations: bool) {
    let mut stepper = plan_firmware_update(STANDARD, &(0..127).collect::<Vec<_>>()).unwrap();
    drive(&mut stepper, scenario, zero_durations);
    assert_eq!(
        stepper.next_action(),
        &Action::Finished {
            outcome: FirmwareUpdateOutcome {
                standard: STANDARD,
                image_bytes: 127
            }
        }
    );
}

#[test]
fn busy_polls_keep_a_nonzero_wait_window_until_timeout() {
    assert_start_timeout(Scenario::BusyUntilTimeout);
}

#[test]
fn times_out_when_no_positive_wait_window_can_fit() {
    assert_start_timeout(Scenario::BusyWithOneNanosecondLeft);
}

fn assert_start_timeout(scenario: Scenario) {
    let mut stepper = plan_firmware_update(STANDARD, &(0..127).collect::<Vec<_>>()).unwrap();
    drive(&mut stepper, scenario, false);
    assert_eq!(
        stepper.next_action(),
        &Action::Failure {
            reason: StepFailure::Procedure(FirmwareFailure::Timeout { opcode: 0x0101 })
        }
    );
}
