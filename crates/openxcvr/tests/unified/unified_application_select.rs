use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    time::{Duration, Instant},
};

use openxcvr::xcvr::{
    apply_application_select, open_transport, plan_select_application,
    ApplicationSelectFailure as Failure, ApplicationSelectStepper, ErrorKind, OpenOptions,
    Standard, StepAction, StepFailure, StepOutcome,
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
const LANES: &[u16] = &[2, 3];
const MASK: u8 = 0b110;
const BUDGET: Duration = Duration::from_millis(60); // 50 ms DPInit + 10 ms DPTxTurnOn

const WRITE_TIME_4_0: Duration = Duration::from_millis(80);

struct Module {
    lower: [u8; 128],
    advertising: [u8; 256],
    control: [u8; 256],
    status: [u8; 256],
    staged_nad: [u8; 8],
    active_nad: [u8; 8],
    active_nad_override: Option<u8>,
    unreadable_nad: Option<u8>,
    reads: Vec<Range>,
    writes: Vec<(Range, Vec<u8>)>,
    application: u8,
    config_status: u8,
    config_polls_left: u8,
    keep_initial_config: bool,
    publish_active: bool,
    states: VecDeque<[u8; 2]>,
}

impl Module {
    fn new() -> Self {
        let mut module = Self {
            lower: [0; 128],
            advertising: [0; 256],
            control: [0; 256],
            status: [0; 256],
            staged_nad: [0; 8],
            active_nad: [0; 8],
            active_nad_override: None,
            unreadable_nad: None,
            reads: Vec::new(),
            writes: Vec::new(),
            application: 1,
            config_status: 0x11,
            config_polls_left: 0,
            keep_initial_config: false,
            publish_active: true,
            states: [[0x29, 0x92], [0x49, 0x92], [0x49, 0x97]].into(),
        };
        module.lower[..4].copy_from_slice(&[0x19, 0x53, 0x40, 0x06]); // paged, stepped, ready
        module.lower[85] = 3;
        module.lower[86..90].copy_from_slice(&[0x1a, 1, 0x22, MASK & 0x02]);
        module.lower[90] = 0xff;
        module.advertising[144] = 0xd3; // Deinit unbounded (not used), Init code 3
        module.advertising[168] = 0xe2; // TxOff unsupported (not used), TxOn code 2
        module.control[128] = 0x87; // unrelated Deinit bits must be preserved
        module.status[128..130].copy_from_slice(&[0x19, 0x91]); // selected lanes deactivated
        module
    }

    fn advertise_nad(&mut self) {
        self.advertising[175] = 2;
        self.advertising[162] = 0x40; // UnidirReconfigSupported advertises Page 19h.
        self.staged_nad[..4].copy_from_slice(&[1, 0xa1, 0xb1, 1]);
    }

    fn read(&mut self, range: Range) -> Vec<u8> {
        assert_eq!((range.address, range.bank), (0x50, 0));
        assert!(!(range.page == 0 && range.offset <= 8 && range.end() > 8));
        self.reads.push(range);
        if matches!(range.page, 0x18 | 0x19) {
            let (page, base) = if range.page == 0x18 {
                (&self.staged_nad, 128)
            } else {
                (&self.active_nad, 144)
            };
            let start = usize::from(range.offset - base);
            return page[start..start + usize::from(range.len)].to_vec();
        }
        let page = match range.page {
            0 => self.lower.as_slice(),
            1 => self.advertising.as_slice(),
            0x10 => self.control.as_slice(),
            0x11 => {
                if range.offset == 202
                    && self
                        .writes
                        .last()
                        .is_some_and(|(r, _)| (r.page, r.offset) == (0x10, 143))
                    && self.config_polls_left != 0
                {
                    self.config_polls_left -= 1;
                    if self.config_polls_left == 0 {
                        self.complete_apply();
                    }
                }
                if range.offset == 128 && self.control[128] & MASK == 0 {
                    if let Some(states) = self.states.pop_front() {
                        self.status[128..130].copy_from_slice(&states);
                    }
                }
                self.status.as_slice()
            }
            _ => panic!("unexpected read {range:?}"),
        };
        page[usize::from(range.offset)..range.end() as usize].to_vec()
    }

    fn write(&mut self, range: Range, bytes: &[u8]) {
        assert_eq!((range.address, range.bank), (0x50, 0));
        assert_eq!(usize::from(range.len), bytes.len());
        let setting = [self.application << 4 | 0x02; 2];
        match (range.page, range.offset) {
            (0x18, 129) => self.staged_nad[1..3].copy_from_slice(bytes),
            (0x10, 154) => self.control[154..range.end() as usize].copy_from_slice(bytes),
            (0x10, 146) => {
                assert_eq!(bytes, setting);
                self.control[146..148].copy_from_slice(bytes);
            }
            (0x10, 143) => {
                assert_eq!(bytes, [MASK]);
                assert_eq!(self.control[146..148], setting);
                if self.config_polls_left == 0 {
                    self.complete_apply();
                } else if !self.keep_initial_config {
                    self.status[202..204].copy_from_slice(&[0xc0, 0x0c]);
                }
            }
            (0x10, 128) => {
                assert_eq!(bytes, [0x81]);
                assert_eq!(&self.status[207..209], &setting);
                assert_eq!(self.status[202..204], self.reported_config());
                self.control[128] = bytes[0];
            }
            _ => panic!("unexpected write {range:?}"),
        }
        self.writes.push((range, bytes.into()));
    }

    fn reported_config(&self) -> [u8; 2] {
        [(self.config_status & 0x0f) << 4, self.config_status >> 4]
    }

    fn complete_apply(&mut self) {
        let reported = self.reported_config();
        self.status[202..204].copy_from_slice(&reported);
        if self.publish_active {
            self.status[207..209].copy_from_slice(&self.control[146..148]);
            for lane in 1..3 {
                self.active_nad[lane] = self.staged_nad[lane] & 0x0f;
            }
            if let Some(index) = self.active_nad_override {
                self.active_nad[2] = index;
            }
        }
    }
}

struct HandleSource(Rc<RefCell<Module>>);

impl Transport for HandleSource {
    fn read(
        &mut self,
        address: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        buf.copy_from_slice(&self.0.borrow_mut().read(Range {
            address,
            page,
            bank,
            offset,
            len: buf.len() as u16,
        }));
        Ok(())
    }

    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("handle must never execute a planned write");
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
}

fn plan() -> ApplicationSelectStepper {
    plan_select_application(STANDARD, 1, LANES).unwrap()
}

fn run(plan: &mut ApplicationSelectStepper, module: &mut Module) {
    run_within(plan, module, BUDGET);
}

/// Drive the plan to its end and give the bounds of its waits.
fn run_within(
    plan: &mut ApplicationSelectStepper,
    module: &mut Module,
    budget: Duration,
) -> Vec<(Duration, Duration)> {
    let mut waits = Vec::new();
    for _ in 0..100 {
        let (outcome, elapsed) = match plan.next_action() {
            StepAction::Read { range } => {
                let result = if module.unreadable_nad == Some(range.page) {
                    StepOutcome::Failed("NAD window unavailable".into())
                } else {
                    StepOutcome::Read(module.read(*range))
                };
                (result, Duration::ZERO)
            }
            StepAction::Write { range, bytes } => {
                module.write(*range, bytes);
                (StepOutcome::Written, Duration::ZERO)
            }
            StepAction::Wait { min, max } => {
                assert!(min < max && *max <= budget);
                waits.push((*min, *max));
                // On the good script there is time for multiple observations.
                (
                    StepOutcome::Waited,
                    (*max).min(Duration::from_millis(20)).max(*min),
                )
            }
            StepAction::Finished { .. } | StepAction::Failure { .. } => return waits,
            other => panic!("unexpected action {other:?}"),
        };
        plan.advance(outcome, elapsed);
    }
    panic!("plan did not terminate");
}

fn assert_failure(plan: &ApplicationSelectStepper, reason: StepFailure<Failure>) {
    assert_eq!(plan.next_action(), &StepAction::Failure { reason });
}

#[test]
fn handle_only_plans_and_caller_applies_and_waits_for_every_selected_lane() {
    let module = Rc::new(RefCell::new(Module::new()));
    let handle = open_transport(HandleSource(module.clone()), OpenOptions::default()).unwrap();
    let open_reads = module.borrow().reads.len();
    let mut plan = handle.plan_select_application(1, LANES).unwrap();
    assert_eq!(module.borrow().reads.len(), open_reads);
    let mut module = module.borrow_mut();
    run(&mut plan, &mut module);
    let StepAction::Finished { outcome } = plan.next_action() else {
        panic!("expected success, got {:?}", plan.next_action());
    };
    assert_eq!(
        (outcome.standard, outcome.application, outcome.lane_mask),
        (STANDARD, 1, MASK)
    );
    assert_eq!(module.writes.len(), 3);
    assert_eq!(
        module.reads[open_reads..]
            .iter()
            .map(footprint)
            .collect::<Vec<_>>(),
        [
            (0x00, 0, 1, 3),
            (0x00, 0, 26, 1),
            (0x00, 0, 85, 1),
            (0x00, 0, 86, 4),
            (0x01, 0, 144, 1),
            (0x01, 0, 168, 1),
            (0x01, 0, 161, 1),
            (0x01, 0, 175, 1),
            (0x10, 0, 128, 1),
            (0x11, 0, 128, 2),
            (0x11, 0, 202, 2),
            (0x11, 0, 206, 8),
            (0x10, 0, 146, 2),
            (0x11, 0, 207, 2),
            (0x11, 0, 202, 2),
            (0x11, 0, 207, 2),
            (0x11, 0, 202, 2),
            (0x11, 0, 128, 2),
            (0x11, 0, 128, 2),
            (0x11, 0, 128, 2),
        ]
    );
    assert!(
        module.states.is_empty(),
        "must not finish when only one lane is ready"
    );
    plan.advance(
        StepOutcome::Failed("already terminal".into()),
        Duration::MAX,
    );
    assert!(matches!(plan.next_action(), StepAction::Finished { .. }));
}

/// Lets the library carry out the plan itself, against the same scripted module.
struct Direct<'a>(&'a mut Module);

impl Transport for Direct<'_> {
    fn read(
        &mut self,
        address: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        if self.0.unreadable_nad == Some(page) {
            return Err(ModuleError::Io("NAD window unavailable".into()));
        }
        buf.copy_from_slice(&self.0.read(Range {
            address,
            page,
            bank,
            offset,
            len: buf.len() as u16,
        }));
        Ok(())
    }

    fn write(
        &mut self,
        address: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> Result<(), ModuleError> {
        let len = data.len() as u16;
        self.0.write(
            Range {
                address,
                page,
                bank,
                offset,
                len,
            },
            data,
        );
        Ok(())
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
}

/// These transitions run on the real clock, so a slow machine must not exceed the
/// advertised budget: 5 s for each of Init and TxOn.
fn unhurried() -> Module {
    let mut module = Module::new();
    module.advertising[144] = 0xd7;
    module.advertising[168] = 0xe7;
    module
}

#[test]
fn the_library_carries_out_a_selection_when_asked() {
    let mut module = unhurried();
    let mut plan = plan();
    apply_application_select(&mut Direct(&mut module), &mut plan).unwrap();
    let StepAction::Finished { outcome } = plan.next_action() else {
        panic!("expected success, got {:?}", plan.next_action());
    };
    assert_eq!((outcome.application, outcome.lane_mask), (1, MASK));
    assert_eq!(module.writes.len(), 3);
    assert!(module.states.is_empty());

    let mut rejecting = unhurried();
    rejecting.config_status = 0x22;
    let error =
        apply_application_select(&mut Direct(&mut rejecting), &mut self::plan()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.message().contains("Lane 2"), "{error}");
    assert!(error.transport_detail().unwrap().write_may_have_applied);

    let mut failing = unhurried();
    failing.advertise_nad();
    failing.unreadable_nad = Some(0x19);
    let error = apply_application_select(&mut Direct(&mut failing), &mut self::plan()).unwrap_err();
    assert!(failing.writes.is_empty());
    assert_eq!(error.kind(), ErrorKind::Transport);
    assert_eq!(
        error.message(),
        "transport I/O error: NAD window unavailable"
    );
}

/// A module that does not answer while it finishes a write.
struct Busy<'a>(Direct<'a>, Option<Instant>);

impl Busy<'_> {
    fn ready(&self) -> Result<(), ModuleError> {
        match self.1 {
            Some(until) if Instant::now() < until => Err(ModuleError::Io("no acknowledge".into())),
            _ => Ok(()),
        }
    }
}

impl Transport for Busy<'_> {
    fn read(&mut self, a: u8, p: u8, b: u8, o: u8, buf: &mut [u8]) -> Result<(), ModuleError> {
        self.ready()?;
        self.0.read(a, p, b, o, buf)
    }

    fn write(&mut self, a: u8, p: u8, b: u8, o: u8, data: &[u8]) -> Result<(), ModuleError> {
        self.ready()?;
        self.0.write(a, p, b, o, data)?;
        self.1 = Some(Instant::now() + Duration::from_millis(9));
        Ok(())
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        self.ready()
    }
}

#[test]
fn the_library_waits_for_a_module_that_is_busy_with_a_write() {
    let mut module = unhurried();
    let mut plan = plan();
    apply_application_select(&mut Busy(Direct(&mut module), None), &mut plan).unwrap();
    assert!(matches!(plan.next_action(), StepAction::Finished { .. }));
}

fn footprint(range: &Range) -> (u8, u8, u8, u16) {
    (range.page, range.bank, range.offset, range.len)
}

#[test]
fn nad_block_zero_is_staged_and_confirmed_for_selected_lanes() {
    let mut module = Module::new();
    module.advertise_nad();
    // Ignore the reserved high nibble on active readback.
    module.active_nad_override = Some(0xf0);
    let mut plan = plan();
    run(&mut plan, &mut module);
    assert_eq!(module.staged_nad[..4], [1, 0xa0, 0xb0, 1]);
    let apply = module
        .writes
        .iter()
        .position(|(r, _)| footprint(r) == (0x10, 0, 143, 1))
        .unwrap();
    assert!(module.writes[..apply]
        .iter()
        .any(|(r, bytes)| footprint(r) == (0x18, 0, 129, 2) && bytes == &[0xa0, 0xb0]));
    assert_eq!(module.active_nad[1..3], [0, 0xf0]);
    assert_eq!(
        module
            .reads
            .iter()
            .filter(|r| matches!(r.page, 0x18 | 0x19))
            .map(footprint)
            .collect::<Vec<_>>(),
        [(0x19, 0, 145, 2), (0x18, 0, 129, 2), (0x19, 0, 145, 2)]
    );
    assert!(matches!(plan.next_action(), StepAction::Finished { .. }));
}

#[test]
fn mismatching_active_nad_block_index_does_not_release_deinit() {
    let mut module = Module::new();
    module.advertise_nad();
    module.active_nad_override = Some(1);
    let mut plan = plan();
    run(&mut plan, &mut module);
    assert_failure(
        &plan,
        StepFailure::Procedure(Failure::ActiveNadBlockIndexMismatch { lane: 3, index: 1 }),
    );
    assert_eq!(module.control[128] & MASK, MASK);
}

#[test]
fn unadvertised_or_unreadable_nad_windows_fail_before_writing() {
    for unavailable in [None, Some(0x18), Some(0x19)] {
        let mut module = Module::new();
        module.advertise_nad();
        if unavailable.is_none() {
            module.advertising[162] = 0x80; // VCS alone does not advertise Page 19h overflow.
        }
        module.unreadable_nad = unavailable;
        let mut plan = plan();
        run(&mut plan, &mut module);
        assert_failure(
            &plan,
            StepFailure::Procedure(Failure::NadBlockIndexUnavailable {
                page: unavailable.unwrap_or(0x19),
            }),
        );
        assert!(module.writes.is_empty());
        if unavailable.is_none() {
            assert!(!module.reads.iter().any(|r| matches!(r.page, 0x18 | 0x19)));
        }
    }
}

#[test]
fn tx_input_eq_recall_is_cleared_only_when_advertised_and_only_for_selected_lanes() {
    for (advertisement, expected) in [(0, 0x69), (0x20, 0x41), (0x40, 0x41), (0x60, 0x69)] {
        let mut module = Module::new();
        module.advertising[161] = advertisement;
        module.control[154..156].copy_from_slice(&[0x69, 0xff]);
        let mut plan = plan();
        run(&mut plan, &mut module);
        assert!(matches!(plan.next_action(), StepAction::Finished { .. }));
        assert_eq!(module.control[154..156], [expected, 0xff]);
        let recall = module.writes.iter().position(|(r, _)| r.offset == 154);
        let apply = module
            .writes
            .iter()
            .position(|(r, _)| r.offset == 143)
            .unwrap();
        if expected == 0x69 {
            assert_eq!(recall, None);
            assert!(!module
                .reads
                .iter()
                .any(|r| r.page == 0x10 && r.offset == 154));
        } else {
            assert!(recall.unwrap() < apply);
            assert!(module
                .reads
                .iter()
                .any(|r| footprint(r) == (0x10, 0, 154, 1)));
        }
    }
}

#[test]
fn page_01_descriptor_requires_a_complete_list_prefix_and_apply_completion() {
    for terminated in [true, false] {
        let mut module = Module::new();
        module.application = 9;
        module.config_polls_left = 2;
        let descriptor: [u8; 4] = module.lower[86..90].try_into().unwrap();
        if !terminated {
            for slot in module.lower[90..118].chunks_exact_mut(4) {
                slot.copy_from_slice(&descriptor);
            }
        }
        module.advertising[223..227].copy_from_slice(&descriptor);
        let mut plan = plan_select_application(STANDARD, 9, LANES).unwrap();
        run(&mut plan, &mut module);
        if terminated {
            assert_failure(
                &plan,
                StepFailure::Procedure(Failure::ApplicationNotAdvertised),
            );
            assert!(module.writes.is_empty());
            assert!(!module.reads.iter().any(|r| r.page == 1));
        } else {
            assert!(
                matches!(plan.next_action(), StepAction::Finished { outcome } if outcome.application == 9)
            );
            assert_eq!(module.writes.len(), 3);
            assert_eq!(
                module
                    .reads
                    .iter()
                    .filter(|r| r.page == 0x11 && r.offset == 202)
                    .count(),
                4
            );
        }
    }
}

#[test]
fn unqualified_revisions_and_bad_requests_are_refused_at_plan_creation() {
    for standard in [
        Standard {
            reported_revision: 0x55,
            assumed: true,
            ..STANDARD
        },
        Standard {
            reported_revision: 0x54,
            decoded_revision: Rev::CMIS_5_4,
            ..STANDARD
        },
        Standard {
            reported_revision: 0x30,
            decoded_revision: Rev::CMIS_3_0,
            ..STANDARD
        },
        Standard {
            reported_revision: 0x41,
            decoded_revision: Rev::CMIS_4_0,
            ..STANDARD
        },
        Standard {
            family: Family::Sff8636,
            ..STANDARD
        },
    ] {
        assert_eq!(
            plan_select_application(standard, 1, LANES)
                .err()
                .unwrap()
                .kind(),
            ErrorKind::Unsupported
        );
    }
    for (app, lanes) in [
        (0, LANES),
        (16, LANES),
        (1, &[][..]),
        (1, &[0]),
        (1, &[8, 9]),
        (1, &[2, 4]),
        (1, &[2, 2]),
    ] {
        assert_eq!(
            plan_select_application(STANDARD, app, lanes)
                .err()
                .unwrap()
                .kind(),
            ErrorKind::InvalidRequest
        );
    }
}

#[test]
fn preflight_failures_never_offer_a_write() {
    type Fault = fn(&mut Module);
    let cases: &[(Fault, Failure)] = &[
        (|m| m.lower[1] = 0x52, Failure::RevisionChanged),
        (|m| m.lower[2] = 0x80, Failure::FlatMemory),
        (|m| m.lower[3] = 2, Failure::ModuleNotReady),
        (|m| m.lower[26] = 0x80, Failure::BankBroadcastEnabled),
        (|m| m.lower[86] = 0xff, Failure::ApplicationNotAdvertised),
        (|m| m.lower[89] = 1, Failure::InvalidLaneAssignment),
        (|m| m.lower[88] = 0x12, Failure::InvalidLaneAssignment),
        (|m| m.advertising[144] = 0xdd, Failure::TimingUnavailable),
        (|m| m.advertising[168] = 0xff, Failure::TimingUnavailable),
        (|m| m.control[128] &= !MASK, Failure::LanesNotReady),
        (|m| m.status[129] = 0x94, Failure::LanesNotReady),
        (|m| m.status[202] = 0xc0, Failure::LanesNotReady),
        // Lane 3 belongs to a data path that starts at lane 1, and lane 4 to one at lane 2.
        (|m| m.status[208] = 0x10, Failure::LanesNotReady),
        (|m| m.status[207..210].fill(0x12), Failure::LanesNotReady),
        (|m| m.control[147] = 0x11, Failure::LanesNotReady),
    ];
    for (edit, reason) in cases {
        let mut module = Module::new();
        edit(&mut module);
        let mut plan = plan();
        run(&mut plan, &mut module);
        assert_failure(&plan, StepFailure::Procedure(*reason));
        assert!(module.writes.is_empty());
    }
}

fn earlier(revision: Rev) -> (Standard, Module) {
    let mut module = Module::new();
    module.lower[1] = revision.major << 4 | revision.minor;
    let standard = Standard {
        reported_revision: module.lower[1],
        decoded_revision: revision,
        ..STANDARD
    };
    (standard, module)
}

#[test]
fn earlier_revisions_select_without_the_fields_that_came_later() {
    for (revision, broadcast) in [
        (Rev::CMIS_4_0, false),
        (Rev::CMIS_5_0, false),
        (Rev::CMIS_5_1, false),
        (Rev::CMIS_5_2, true),
    ] {
        let (standard, mut module) = earlier(revision);
        // Reserved bits in these revisions, which must not be taken for the later fields.
        module.lower[26] = if broadcast { 0 } else { 0x80 };
        module.advertising[175] = 0x0f;
        let mut plan = plan_select_application(standard, 1, LANES).unwrap();
        run_within(&mut plan, &mut module, WRITE_TIME_4_0 + BUDGET);
        assert!(
            matches!(plan.next_action(), StepAction::Finished { outcome } if outcome.standard == standard),
            "{revision:?}: {:?}",
            plan.next_action()
        );
        let read = |page, offset| {
            let at =
                |r: &Range| r.page == page && u32::from(r.offset) <= offset && offset < r.end();
            module.reads.iter().any(at)
        };
        assert_eq!(read(0, 26), broadcast, "{revision:?}");
        assert!(!read(1, 175), "{revision:?}");
        assert!(module.reads.iter().all(|r| r.page < 0x18), "{revision:?}");
    }
}

#[test]
fn leftovers_of_unused_lanes_do_not_block_selection() {
    // Real modules: DPInitPending set by the Apply that left the lanes unused, and
    // ExplicitControl staged together with AppSel 0.
    let mut module = Module::new();
    module.status[235] = 0xff;
    module.control[146..148].copy_from_slice(&[0x01, 0x01]);
    let mut plan = plan();
    run(&mut plan, &mut module);
    assert!(matches!(plan.next_action(), StepAction::Finished { .. }));
}

#[test]
fn cmis_4_0_waits_longer_before_it_believes_a_rejection() {
    let (standard, mut module) = earlier(Rev::CMIS_4_0);
    module.status[202..204].copy_from_slice(&[0x30, 0x03]);
    module.config_polls_left = 2;
    module.keep_initial_config = true;
    let mut plan = plan_select_application(standard, 1, LANES).unwrap();
    let waits = run_within(&mut plan, &mut module, WRITE_TIME_4_0 + BUDGET);
    let init = Duration::from_millis(50);
    assert_eq!(waits[0], (WRITE_TIME_4_0, WRITE_TIME_4_0 + init));
    assert!(matches!(plan.next_action(), StepAction::Finished { .. }));
}

#[test]
fn whole_deactivated_data_paths_can_be_replaced() {
    // One module in a switch refuses AppSel 0, so its lanes are never unused.
    // The same application, and two data paths of one lane each.
    for old in [[0x12, 0x12], [0x22, 0x24]] {
        let mut module = Module::new();
        module.lower[90..94].copy_from_slice(&[0x1b, 1, 0x11, 0xff]);
        module.lower[94] = 0xff;
        module.status[206] = 0x20; // a neighbour of its own
        module.status[207..209].copy_from_slice(&old);
        let mut plan = plan();
        run(&mut plan, &mut module);
        assert!(matches!(plan.next_action(), StepAction::Finished { .. }));
    }
}

#[test]
fn only_cmis_4_0_may_leave_out_the_configuration_status() {
    for (revision, accepted) in [(Rev::CMIS_4_0, true), (Rev::CMIS_5_0, false)] {
        for publish_active in [true, false] {
            let (standard, mut module) = earlier(revision);
            module.status[202..204].fill(0);
            module.config_status = 0;
            module.publish_active = publish_active;
            let mut plan = plan_select_application(standard, 1, LANES).unwrap();
            run_within(&mut plan, &mut module, WRITE_TIME_4_0 + BUDGET);
            let released = module.writes.iter().any(|(r, _)| r.offset == 128);
            assert_eq!(released, accepted && publish_active, "{revision:?}");
            if released {
                assert!(matches!(plan.next_action(), StepAction::Finished { .. }));
            } else {
                assert!(matches!(
                    plan.next_action(),
                    StepAction::Failure {
                        reason: StepFailure::Procedure(Failure::ConfigurationTimeout)
                    }
                ));
            }
        }
    }
}

#[test]
fn an_application_that_was_active_before_needs_a_configuration_status() {
    // A 4.0 module that rejects Apply without a status leaves the same active set as one
    // that accepts it, but the old signal settings with it.
    for (status, accepted) in [(0x00, false), (0x11, true)] {
        let (standard, mut module) = earlier(Rev::CMIS_4_0);
        module.status[207..209].fill(0x12);
        module.status[202..204].fill(0);
        module.config_status = status;
        module.publish_active = accepted;
        let mut plan = plan_select_application(standard, 1, LANES).unwrap();
        run_within(&mut plan, &mut module, WRITE_TIME_4_0 + BUDGET);
        let released = module.writes.iter().any(|(r, _)| r.offset == 128);
        assert_eq!(released, accepted);
        if accepted {
            assert!(matches!(plan.next_action(), StepAction::Finished { .. }));
        } else {
            assert_failure(&plan, StepFailure::Procedure(Failure::ConfigurationTimeout));
        }
    }
}

#[test]
fn apply_rejection_and_unconfirmed_configuration_do_not_release_deinit() {
    for (status, publish, reason) in [
        (
            0x31,
            false,
            Failure::ConfigurationFailed { lane: 3, status: 3 },
        ),
        (
            0x1f,
            false,
            Failure::ConfigurationFailed {
                lane: 2,
                status: 15,
            },
        ),
        (0xcc, false, Failure::ConfigurationTimeout),
        (0x11, false, Failure::ConfigurationTimeout),
    ] {
        let mut module = Module::new();
        module.config_status = status;
        module.publish_active = publish;
        let mut plan = plan();
        run(&mut plan, &mut module);
        assert_failure(&plan, StepFailure::Procedure(reason));
        assert_eq!(module.writes.len(), 2);
        assert_eq!(module.control[128] & MASK, MASK);
    }
}

#[test]
fn prior_rejection_does_not_block_apply_or_count_as_its_result() {
    for read_elapsed in [Duration::ZERO, Duration::from_millis(10)] {
        let mut module = Module::new();
        module.status[202..204].copy_from_slice(&[0x30, 0x03]);
        module.config_polls_left = 2;
        module.keep_initial_config = true;
        let mut plan = plan();
        loop {
            match plan.next_action() {
                StepAction::Read { range } => {
                    let after_apply =
                        module.writes.len() == 2 && range.page == 0x11 && range.offset == 202;
                    plan.advance(
                        StepOutcome::Read(module.read(*range)),
                        if after_apply {
                            read_elapsed
                        } else {
                            Duration::ZERO
                        },
                    );
                    if after_apply {
                        break;
                    }
                }
                StepAction::Write { range, bytes } => {
                    module.write(*range, bytes);
                    plan.advance(StepOutcome::Written, Duration::ZERO);
                }
                other => panic!("expected first ConfigStatus read after Apply, got {other:?}"),
            }
        }
        // Even if the early read took 10 ms to return, its rejection may be stale.
        let StepAction::Wait { min, max } = plan.next_action() else {
            panic!("expected ConfigWait, got {:?}", plan.next_action());
        };
        assert_eq!(*min, Duration::from_millis(10) - read_elapsed);
        assert!(min < max);
        run(&mut plan, &mut module);
        assert!(matches!(plan.next_action(), StepAction::Finished { .. }));
    }
}

#[test]
fn observed_config_in_progress_qualifies_terminal_result_before_twrite() {
    let mut module = Module::new();
    module.config_polls_left = 2;
    module.config_status = 0x33;
    module.publish_active = false;
    let mut plan = plan();
    for _ in 0..32 {
        let outcome = match plan.next_action() {
            StepAction::Read { range } => StepOutcome::Read(module.read(*range)),
            StepAction::Write { range, bytes } => {
                module.write(*range, bytes);
                StepOutcome::Written
            }
            StepAction::Wait { min, max } => {
                assert!(min < max);
                assert!(min.is_zero());
                StepOutcome::Waited
            }
            StepAction::Failure { .. } => break,
            other => panic!("expected post-Apply rejection, got {other:?}"),
        };
        plan.advance(outcome, Duration::ZERO);
    }
    assert_failure(
        &plan,
        StepFailure::Procedure(Failure::ConfigurationFailed { lane: 2, status: 3 }),
    );
    assert_eq!(module.control[128] & MASK, MASK);
}

#[test]
fn config_wait_uses_twrite_plus_dpinit_not_the_data_path_budget() {
    let mut module = Module::new();
    module.advertising[168] = 0xe4; // 100 ms TxOn: state budget is 150 ms, not 60 ms.
    module.config_status = 0xcc;
    module.publish_active = false;
    let mut plan = plan();
    let mut waits = 0;
    for _ in 0..32 {
        let (outcome, elapsed) = match plan.next_action() {
            StepAction::Read { range } => (StepOutcome::Read(module.read(*range)), Duration::ZERO),
            StepAction::Write { range, bytes } => {
                module.write(*range, bytes);
                (StepOutcome::Written, Duration::ZERO)
            }
            StepAction::Wait { min, max } => {
                assert!(min < max);
                assert_eq!(*max, Duration::from_millis(60)); // 10 ms tWRITE + 50 ms DPInit
                waits += 1;
                (StepOutcome::Waited, *max)
            }
            StepAction::Failure { .. } => break,
            other => panic!("expected ConfigurationTimeout, got {other:?}"),
        };
        plan.advance(outcome, elapsed);
    }
    assert_eq!(waits, 1);
    assert_failure(&plan, StepFailure::Procedure(Failure::ConfigurationTimeout));
    assert_eq!(module.writes.len(), 2);
    assert_eq!(module.control[128] & MASK, MASK);
}

#[test]
fn reserved_state_and_data_path_timeout_are_distinct() {
    for (first, reason) in [
        (0x99, Failure::InvalidDataPathState { lane: 2, state: 9 }),
        (0x29, Failure::DataPathTimeout),
    ] {
        let mut module = Module::new();
        module.states = [[first, 0x92]].into();
        let mut plan = plan();
        run(&mut plan, &mut module);
        assert_failure(&plan, StepFailure::Procedure(reason));
        assert_eq!(module.writes.len(), 3);
        plan.advance(StepOutcome::Written, Duration::ZERO);
        assert_failure(&plan, StepFailure::Procedure(reason));
    }
}

#[test]
fn action_reports_must_match_the_outstanding_action() {
    for (report, reason) in [
        (
            StepOutcome::Failed("read failed".into()),
            StepFailure::ActionFailed("read failed".into()),
        ),
        (StepOutcome::Written, StepFailure::UnexpectedOutcome),
        (
            StepOutcome::Read(vec![0x53]),
            StepFailure::ReadLength {
                expected: 3,
                actual: 1,
            },
        ),
    ] {
        let mut plan = plan();
        plan.advance(report, Duration::ZERO);
        assert_failure(&plan, reason);
    }
}

#[test]
fn wait_and_read_elapsed_time_enforce_the_deadline() {
    for late_read in [false, true] {
        let mut module = Module::new();
        let mut plan = plan();
        loop {
            match plan.next_action() {
                StepAction::Read { range } => {
                    plan.advance(StepOutcome::Read(module.read(*range)), Duration::ZERO);
                }
                StepAction::Write { range, bytes } => {
                    module.write(*range, bytes);
                    plan.advance(StepOutcome::Written, Duration::from_secs(1));
                }
                StepAction::Wait { min, max } => {
                    assert!(min < max);
                    if module.writes.len() == 2 {
                        plan.advance(StepOutcome::Waited, *min);
                    } else {
                        assert_eq!(*max, BUDGET);
                        break;
                    }
                }
                other => panic!("expected wait after initial transient state; got {other:?}"),
            }
        }
        if late_read {
            plan.advance(StepOutcome::Waited, BUDGET);
            // Even a successful state report cannot establish success after the deadline.
            plan.advance(StepOutcome::Read(vec![0x49, 0x97]), Duration::from_nanos(1));
            assert_failure(&plan, StepFailure::Procedure(Failure::DataPathTimeout));
        } else {
            plan.advance(StepOutcome::Waited, BUDGET + Duration::from_nanos(1));
            assert_failure(&plan, StepFailure::WaitOutOfBounds);
        }
    }
}
