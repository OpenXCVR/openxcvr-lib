//! Produce canonical action sequences from Rust, without any FFI wrapper. The
//! page image and its write reactions are test inputs, separate from the goldens.
use openxcvr::{
    core::{types::management::Range, Family, Rev},
    xcvr::{
        json::procedure, plan_diagnostics, plan_firmware_update, plan_select_application, Standard,
        StepAction, StepOutcome,
    },
};
use std::{collections::VecDeque, time::Duration};

const STANDARD: Standard = Standard {
    family: Family::Cmis,
    reported_revision: 0x53,
    decoded_revision: Rev::CMIS_5_3,
    assumed: false,
};

#[derive(PartialEq, Eq)]
struct Change(usize, Vec<u8>);
struct Reaction {
    trigger: Change,
    sets: Vec<Change>,
}
struct Module {
    pages: Vec<u8>,
    reactions: VecDeque<Reaction>,
}

impl Module {
    fn new(script: &str) -> Self {
        let mut module = Self {
            pages: vec![0; 256 * 256],
            reactions: VecDeque::new(),
        };
        for line in script.lines() {
            let fields = line.split_whitespace().collect::<Vec<_>>();
            let [op, page, offset, hex] = fields[..] else {
                panic!("invalid script line {line}");
            };
            let (page, offset) = (
                page.parse::<usize>().unwrap(),
                offset.parse::<usize>().unwrap(),
            );
            assert!(
                page < 256 && offset < 256 && hex.len() % 2 == 0 && hex.len() / 2 <= 256 - offset
            );
            let bytes = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            let change = Change(page * 256 + offset, bytes);
            match op {
                "on" => module.reactions.push_back(Reaction {
                    trigger: change,
                    sets: Vec::new(),
                }),
                "set" => {
                    if let Some(reaction) = module.reactions.back_mut() {
                        reaction.sets.push(change);
                    } else {
                        module.store(&change);
                    }
                }
                _ => panic!("invalid script operation {op}"),
            }
        }
        module
    }

    fn store(&mut self, change: &Change) {
        let Change(at, bytes) = change;
        self.pages[*at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn write(&mut self, at: usize, bytes: Vec<u8>) {
        let change = Change(at, bytes);
        self.store(&change);
        if self.reactions.front().is_some_and(|r| r.trigger == change) {
            for set in self.reactions.pop_front().unwrap().sets {
                self.store(&set);
            }
        }
    }

    fn respond<T, E>(
        &mut self,
        procedure: &str,
        suffix: &str,
        action: &StepAction<T, E>,
    ) -> Option<(StepOutcome, Duration)> {
        fn address(r: &Range) -> usize {
            assert_eq!((r.address, r.bank), (0x50, 0));
            assert!(usize::from(r.offset) + usize::from(r.len) <= 256);
            usize::from(r.page) * 256 + usize::from(r.offset)
        }
        Some(match action {
            StepAction::Read { range } => {
                let at = address(range);
                (
                    StepOutcome::Read(self.pages[at..at + usize::from(range.len)].into()),
                    Duration::ZERO,
                )
            }
            StepAction::Write { range, bytes } => {
                let at = address(range);
                assert_eq!(usize::from(range.len), bytes.len());
                if suffix == "transport" {
                    return Some((
                        StepOutcome::Failed("scripted \0I/O fault".into()),
                        Duration::ZERO,
                    ));
                }
                self.write(at, bytes.clone());
                if suffix == "failure" && procedure == "application" && at == 16 * 256 + 143 {
                    self.pages[17 * 256 + 202] = 0x20;
                }
                (StepOutcome::Written, Duration::ZERO)
            }
            StepAction::Wait { min, .. } => {
                if procedure == "firmware" && *min == Duration::from_secs(6) {
                    self.pages[37] = 0; // CDB status clears during reboot.
                }
                let elapsed = if suffix == "failure" && procedure == "diagnostics" {
                    *min - Duration::from_nanos(1)
                } else {
                    *min
                };
                (StepOutcome::Waited, elapsed)
            }
            StepAction::Finished { .. } | StepAction::Failure { .. } => return None,
            _ => panic!("unexpected procedure action"),
        })
    }
}

pub(super) fn sequences() -> Vec<(String, String)> {
    let mut result = Vec::new();
    for (name, script, failure) in [
        (
            "firmware",
            include_str!("../../../../tests/fixtures/unified-steppers/firmware.script"),
            "mailbox_busy",
        ),
        (
            "application",
            include_str!("../../../../tests/fixtures/unified-steppers/application.script"),
            "configuration_failed",
        ),
        (
            "diagnostics",
            include_str!("../../../../tests/fixtures/unified-steppers/diagnostics.script"),
            "wait_out_of_bounds",
        ),
    ] {
        let scenarios = [
            ("success", ""),
            ("failure", failure),
            ("transport", "action_failed"),
        ];
        for (suffix, reason) in &scenarios[..if name == "diagnostics" { 3 } else { 2 }] {
            let mut module = Module::new(script);
            if *suffix == "failure" && name == "firmware" {
                module.pages[37] = 0x81;
            }
            let mut actions = Vec::new();
            macro_rules! run {
                ($step:expr, $encode:path) => {{
                    let mut step = $step.unwrap();
                    for _ in 0..200 {
                        actions.push($encode(&step).unwrap());
                        let Some((outcome, elapsed)) =
                            module.respond(name, suffix, step.next_action())
                        else {
                            break;
                        };
                        step.advance(outcome, elapsed);
                    }
                }};
            }
            match name {
                "firmware" => run!(
                    plan_firmware_update(STANDARD, &(0..16).collect::<Vec<_>>()),
                    procedure::firmware_update
                ),
                "application" => run!(
                    plan_select_application(STANDARD, 1, &[2, 3]),
                    procedure::select_application
                ),
                _ => run!(plan_diagnostics(STANDARD, &[1]), procedure::diagnostics),
            }
            let terminal = actions.last().unwrap();
            if !reason.is_empty() {
                assert!(
                    terminal.starts_with("{\"kind\":\"failure\",")
                        && terminal.contains(&format!("\"kind\":\"{reason}\"")),
                    "{name}: {terminal}"
                );
            } else {
                assert!(
                    terminal.starts_with("{\"kind\":\"finished\",") && module.reactions.is_empty(),
                    "{name}: {terminal}"
                );
            }
            result.push((
                format!("stepper.{name}.{suffix}.json"),
                format!("[{}]", actions.join(",")),
            ));
        }
    }
    result
}
