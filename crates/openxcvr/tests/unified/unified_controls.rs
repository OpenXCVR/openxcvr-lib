//! Wire-level oracles: these fixtures and expected writes do not use the catalog.
use openxcvr::{
    core::transport::Transport, open_transport, xcvr::controls::*, ErrorKind, ModuleError,
    OpenOptions,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

type Address = (u8, u8, u8, u8);

#[derive(Default)]
struct Module {
    bytes: BTreeMap<Address, u8>,
    reads: Vec<Address>,
    lp_mode_asserted: bool,
}

impl Module {
    fn put(&mut self, address: u8, page: u8, bank: u8, offset: u8, data: &[u8]) {
        for (i, &byte) in data.iter().enumerate() {
            self.bytes
                .insert((address, page, bank, offset + i as u8), byte);
        }
    }

    fn apply(&mut self, plan: &ControlPlan) -> Vec<Vec<u8>> {
        for write in plan.writes() {
            assert_eq!(write.range.len, write.bytes.len());
            let r = write.range;
            self.put(r.slave_addr, r.page, r.bank, r.offset, &write.bytes);
            match (r.slave_addr, r.page, r.offset) {
                // CMIS software reset is a trigger, not an echoed value.
                (0x50, 0, 26) if write.bytes[0] & 0x08 != 0 => {
                    // MgmtInit restores LowPwrAllowRequestHW=1 and
                    // LowPwrRequestSW=0. The pin selects the steady state.
                    self.put(0x50, 0, 0, 26, &[0x40]);
                    let state = if self.lp_mode_asserted { 2 } else { 6 };
                    self.put(0x50, 0, 0, 3, &[state]);
                }
                // §4.4.3 restores byte 93 defaults; microQSFP Low Power
                // Mode (bit 1) defaults to 1 (§6.2.6 Table 6-10).
                (0x50, 0, 93) if write.bytes[0] & 0x80 != 0 => {
                    let micro = self.bytes.get(&(0x50, 0, 0, 0)) == Some(&0x17);
                    self.put(0x50, 0, 0, 93, &[if micro { 0x02 } else { 0 }]);
                }
                // Provision the staged lane bytes only after the Apply trigger.
                (0x50, 0x10, 143) => {
                    for lane in 0..8 {
                        if write.bytes[0] & (1 << lane) != 0 {
                            let staged = self.bytes[&(0x50, 0x10, r.bank, 145 + lane)];
                            self.put(0x50, 0x11, r.bank, 206 + lane, &[staged]);
                            let status = self
                                .bytes
                                .entry((0x50, 0x11, r.bank, 202 + lane / 2))
                                .or_default();
                            let shift = 4 * (lane % 2);
                            *status = (*status & !(0x0f << shift)) | (1 << shift);
                        }
                    }
                }
                _ => {}
            }
        }
        self.readback(plan)
    }

    fn readback(&self, plan: &ControlPlan) -> Vec<Vec<u8>> {
        plan.confirmations()
            .iter()
            .map(|c| {
                let r = c.range;
                (0..r.len)
                    .map(|i| self.bytes[&(r.slave_addr, r.page, r.bank, r.offset + i as u8)])
                    .collect()
            })
            .collect()
    }
}

struct ReadOnly(Rc<RefCell<Module>>);
impl Transport for ReadOnly {
    fn read(
        &mut self,
        address: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &mut [u8],
    ) -> Result<(), ModuleError> {
        let mut module = self.0.borrow_mut();
        for (i, byte) in data.iter_mut().enumerate() {
            let at = (address, page, bank, offset + i as u8);
            module.reads.push(at);
            *byte = *module
                .bytes
                .get(&at)
                .unwrap_or_else(|| panic!("unplanned or nonpassive read: {at:?}"));
        }
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("the handle must never call Transport::write")
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("the handle must not probe")
    }
}

fn handle(module: Module) -> (Rc<RefCell<Module>>, openxcvr::Xcvr) {
    let module = Rc::new(RefCell::new(module));
    let handle = open_transport(ReadOnly(Rc::clone(&module)), OpenOptions::default()).unwrap();
    module.borrow_mut().reads.clear();
    (module, handle)
}

fn assert_writes(plan: &ControlPlan, expected: &[(Address, &[u8])]) {
    let actual: Vec<_> = plan
        .writes()
        .iter()
        .map(|w| {
            let r = w.range;
            ((r.slave_addr, r.page, r.bank, r.offset), w.bytes.as_slice())
        })
        .collect();
    assert_eq!(actual, expected);
}

fn assert_confirmations(plan: &ControlPlan, expected: &[(Address, u8, u8)]) {
    let actual: Vec<_> = plan
        .confirmations()
        .iter()
        .map(|c| {
            let r = c.range;
            assert_eq!(r.len, 1);
            ((r.slave_addr, r.page, r.bank, r.offset), c.mask, c.expected)
        })
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn qsfp_lane_and_all_tx_disable() {
    let mut module = Module::default();
    module.put(0x50, 0, 0, 0, &[0x11, 0x0a]);
    module.put(0x50, 0, 0, 195, &[0x10]); // byte 195 bit 4 advertises Tx disable
    module.put(0x50, 0, 0, 86, &[0xa5]);
    let (module, mut handle) = handle(module);
    for (lanes, enabled, expected, mask, bits) in [
        (ControlLanes::Lane(2), true, 0xa7, 0x02, 0x02),
        (ControlLanes::All, false, 0xa0, 0x0f, 0x00),
    ] {
        let plan = handle.plan_tx_disable(lanes, enabled).unwrap();
        assert_writes(&plan, &[((0x50, 0, 0, 86), &[expected])]);
        assert_confirmations(&plan, &[((0x50, 0, 0, 86), mask, bits)]);
        assert!(!plan.check(&module.borrow().readback(&plan)));
        let readback = module.borrow_mut().apply(&plan);
        assert!(plan.check(&readback));
        assert!(!plan.check(&[]));
        assert!(!plan.check(&[vec![expected ^ 2]]));
        assert!(!plan.check(&[vec![expected, 0]]));
    }
}

#[test]
fn qsfp_reset_does_not_confirm_unchanged_defaults() {
    let mut module = Module::default();
    module.put(0x50, 0, 0, 0, &[0x11, 0x0a]);
    module.put(0x50, 0, 0, 93, &[0]);
    module.put(0x50, 0, 0, 221, &[1]); // software reset advertised
    let (_, mut handle) = handle(module);
    let error = handle.plan_reset().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(error.subject(), Some("software_reset_control"));
    assert!(error
        .message()
        .contains("cannot confirm reset: Power_override"));
    assert!(error.message().contains("plan_low_power"));
}

#[test]
fn qsfp_low_power_enables_override_from_power_on_default() {
    let mut module = Module::default();
    module.put(0x50, 0, 0, 0, &[0x11, 0x0a]);
    module.put(0x50, 0, 0, 93, &[0]);
    let (module, mut handle) = handle(module);
    let plan = handle.plan_low_power(true).unwrap();
    assert_writes(&plan, &[((0x50, 0, 0, 93), &[3])]);
    assert_confirmations(&plan, &[((0x50, 0, 0, 93), 0x03, 0x03)]);
    assert!(!plan.check(&module.borrow().readback(&plan)));
    assert!(!plan.check(&[vec![2]])); // Power_set alone does not confirm software control.
    assert!(plan.check(&module.borrow_mut().apply(&plan)));
    let plan = handle.plan_low_power(true).unwrap();
    assert!(!plan.check(&module.borrow().readback(&plan))); // already satisfied

    module.borrow_mut().put(0x50, 0, 0, 93, &[0x0f]);
    let plan = handle.plan_low_power(false).unwrap();
    assert_writes(&plan, &[((0x50, 0, 0, 93), &[0x0d])]);
    assert_confirmations(&plan, &[((0x50, 0, 0, 93), 0x03, 0x01)]);
    assert!(!plan.check(&module.borrow().readback(&plan)));
    assert!(plan.check(&module.borrow_mut().apply(&plan)));
}

#[test]
fn qsfp_reset_confirms_override_returns_to_default() {
    for revision in [0x09, 0x0a] {
        let mut module = Module::default();
        module.put(0x50, 0, 0, 0, &[0x11, revision]);
        module.put(0x50, 0, 0, 93, &[0x03]);
        module.put(0x50, 0, 0, 221, &[1]);
        let (module, mut handle) = handle(module);
        let plan = handle.plan_reset().unwrap();
        assert_writes(&plan, &[((0x50, 0, 0, 93), &[0x83])]);
        assert_confirmations(&plan, &[((0x50, 0, 0, 93), 0x81, 0x00)]);
        assert!(!plan.check(&module.borrow().readback(&plan)));
        assert!(!plan.check(&[vec![0x80]])); // restored override but trigger still set
        assert!(plan.check(&module.borrow_mut().apply(&plan)));
        assert_eq!(
            module.borrow().reads,
            // The identifier decides QSFP vs microQSFP byte 93 semantics.
            [
                (0x50, 0, 0, 1),
                (0x50, 0, 0, 221),
                (0x50, 0, 0, 0),
                (0x50, 0, 0, 93)
            ]
        );
    }
}

#[test]
fn microqsfp_low_power_only_changes_its_direct_control() {
    let mut module = Module::default();
    module.put(0x50, 0, 0, 0, &[0x17, 0x0a]);
    module.put(0x50, 0, 0, 93, &[2]); // microQSFP Low Power Mode defaults to 1
    let (module, mut handle) = handle(module);
    let plan = handle.plan_low_power(false).unwrap();
    assert_writes(&plan, &[((0x50, 0, 0, 93), &[0])]);
    assert_confirmations(&plan, &[((0x50, 0, 0, 93), 0x02, 0x00)]);
    assert!(!plan.check(&module.borrow().readback(&plan)));
    assert!(plan.check(&module.borrow_mut().apply(&plan)));
}

#[test]
fn microqsfp_reset_uses_low_power_mode_not_power_override() {
    for byte93 in [0x00, 0x01] {
        // Host released Low Power Mode; bit 0 is not microQSFP's host control.
        let mut module = Module::default();
        module.put(0x50, 0, 0, 0, &[0x17, 0x0a]);
        module.put(0x50, 0, 0, 93, &[byte93]);
        module.put(0x50, 0, 0, 221, &[1]);
        let (module, mut handle) = handle(module);
        let plan = handle.plan_reset().unwrap();
        assert_writes(&plan, &[((0x50, 0, 0, 93), &[0x80 | byte93])]);
        assert_confirmations(&plan, &[((0x50, 0, 0, 93), 0x82, 0x02)]);
        assert!(!plan.check(&module.borrow().readback(&plan)));
        assert!(!plan.check(&[vec![0x82]])); // trigger still set
        assert!(plan.check(&module.borrow_mut().apply(&plan)));
    }
    let mut module = Module::default();
    module.put(0x50, 0, 0, 0, &[0x17, 0x0a]);
    module.put(0x50, 0, 0, 93, &[0x02]); // Low Power Mode at its default
    module.put(0x50, 0, 0, 221, &[1]);
    let (module, mut handle) = handle(module);
    let error = handle.plan_reset().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.message().contains("microQSFP Low Power Mode"));
    assert!(error.message().contains("plan_low_power(false)"));
    // Power_override (bit 0) set does not stand in for released Low Power Mode.
    module.borrow_mut().put(0x50, 0, 0, 93, &[0x03]);
    let error = handle.plan_reset().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.message().contains("microQSFP Low Power Mode"));
    module.borrow_mut().put(0x50, 0, 0, 93, &[0x02]);
    // Releasing Low Power Mode first makes reset confirmable.
    let release = handle.plan_low_power(false).unwrap();
    assert!(release.check(&module.borrow_mut().apply(&release)));
    assert!(handle.plan_reset().is_ok());
}

fn cmis() -> Module {
    let mut module = Module::default();
    module.put(0x50, 0, 0, 0, &[0x18, 0x53, 0, 6]); // paged, ModuleReady
    module.put(0x50, 0, 0, 26, &[0x68]); // hardware allowance, squelch config, unpredictable WO bit
    module.put(0x50, 1, 0, 142, &[1]); // two lane banks
    module.put(0x50, 1, 0, 155, &[2]); // OutputDisableTx supported
    module
}

#[test]
fn cmis_tx_disable_and_low_power_plan_in_every_edition() {
    for revision in [0x30, 0x40, 0x50, 0x51, 0x52, 0x53, 0x54] {
        let mut module = cmis();
        module.put(0x50, 0, 0, 1, &[revision]);
        module.put(0x50, 1, 0, 142, &[0]);
        module.put(0x50, 0x10, 0, 130, &[0x05]);
        // Byte 26 bit 7 is BankBroadcastEnable from 5.2, and reserved before.
        module.put(0x50, 0, 0, 26, &[if revision < 0x52 { 0xe8 } else { 0x68 }]);
        let (module, mut handle) = handle(module);
        for (lane, on, byte) in [(2, true, 0x07), (1, false, 0x06)] {
            let plan = handle
                .plan_tx_disable(ControlLanes::Lane(lane), on)
                .unwrap_or_else(|e| panic!("CMIS {revision:#04x}: {e}"));
            assert_writes(&plan, &[((0x50, 0x10, 0, 130), &[byte])]);
            assert!(plan.check(&module.borrow_mut().apply(&plan)));
        }
        handle
            .plan_low_power(true)
            .unwrap_or_else(|e| panic!("CMIS {revision:#04x}: {e}"));
    }
}

#[test]
fn cmis_banked_tx_disable_and_low_power() {
    let mut module = cmis();
    module.put(0x50, 0x10, 0, 130, &[5]);
    module.put(0x50, 0x10, 1, 130, &[8]);
    let (module, mut handle) = handle(module);
    let plan = handle.plan_tx_disable(ControlLanes::Lane(9), true).unwrap();
    assert_writes(&plan, &[((0x50, 0x10, 1, 130), &[9])]);
    assert_confirmations(&plan, &[((0x50, 0x10, 1, 130), 0x01, 0x01)]);
    assert!(!plan.check(&module.borrow().readback(&plan)));
    assert!(plan.check(&module.borrow_mut().apply(&plan)));
    let plan = handle.plan_tx_disable(ControlLanes::All, true).unwrap();
    assert_writes(
        &plan,
        &[
            ((0x50, 0x10, 0, 130), &[255]),
            ((0x50, 0x10, 1, 130), &[255]),
        ],
    );
    assert_confirmations(
        &plan,
        &[
            ((0x50, 0x10, 0, 130), 0xff, 0xff),
            ((0x50, 0x10, 1, 130), 0xff, 0xff),
        ],
    );
    assert!(!plan.check(&module.borrow().readback(&plan)));
    assert!(plan.check(&module.borrow_mut().apply(&plan)));
    let plan = handle.plan_low_power(true).unwrap();
    assert_writes(&plan, &[((0x50, 0, 0, 26), &[0x70])]);
    assert_confirmations(&plan, &[((0x50, 0, 0, 26), 0x10, 0x10)]);
    assert!(!plan.check(&module.borrow().readback(&plan)));
    assert!(plan.check(&module.borrow_mut().apply(&plan)));
}

#[test]
fn cmis_reset_confirms_restored_request_and_either_steady_state() {
    for lp_mode_asserted in [true, false] {
        let mut module = cmis();
        module.lp_mode_asserted = lp_mode_asserted;
        let starting_state = if lp_mode_asserted { 2 } else { 6 };
        let (module, mut handle) = handle(module);
        module.borrow_mut().put(0x50, 0, 0, 3, &[starting_state]);
        module.borrow_mut().put(0x50, 0, 0, 26, &[0x70]);
        let plan = handle.plan_reset().unwrap();
        assert_writes(&plan, &[((0x50, 0, 0, 26), &[0x78])]);
        assert_confirmations(
            &plan,
            &[
                ((0x50, 0, 0, 26), 0x10, 0x00),
                ((0x50, 0, 0, 3), 0x0a, 0x02),
            ],
        );
        assert!(!plan.check(&module.borrow().readback(&plan)));
        assert!(!plan.check(&[vec![0x70], vec![starting_state ^ 4]])); // state change alone
        assert!(!plan.check(&[vec![0x40], vec![4]])); // still in ModulePwrUp
        assert!(!plan.check(&[vec![0x40], vec![10]])); // ModuleFault
        let readback = module.borrow_mut().apply(&plan);
        assert_eq!(readback, [vec![0x40], vec![starting_state]]);
        assert!(plan.check(&readback));
    }
}

#[test]
fn sfp_uses_transport_a2_and_preserves_other_control_bits() {
    let mut module = Module::default();
    module.put(0x50, 0, 0, 0, &[3, 0]);
    module.put(0xa0, 0, 0, 92, &[0x40, 0x40, 0x0a]); // direct addressing, soft TX disable, Rev 12.5
    module.put(0xa2, 0, 0, 110, &[0x98]);
    let (module, mut handle) = handle(module);
    let plan = handle.plan_tx_disable(ControlLanes::All, true).unwrap();
    assert_writes(&plan, &[((0xa2, 0, 0, 110), &[0xd8])]);
    assert_confirmations(&plan, &[((0xa2, 0, 0, 110), 0x40, 0x40)]);
    assert!(!plan.check(&module.borrow().readback(&plan)));
    assert!(plan.check(&module.borrow_mut().apply(&plan)));
}

fn cmis_application() -> Module {
    let mut module = cmis();
    module.put(0x50, 0, 0, 86, &[1, 1, 0x22, 0x04]); // AppSel 1 starts on lane 3
    module.put(0x50, 0x10, 0, 128, &[0x0c]); // DPDeinit asserted for lanes 3 and 4
    module.put(0x50, 0x10, 0, 147, &[0, 0]);
    module.put(0x50, 0x11, 0, 129, &[0x11]); // both DPDeactivated
    module.put(0x50, 0x11, 0, 203, &[0]);
    module.put(0x50, 0x11, 0, 208, &[0, 0]);
    module
}

#[test]
fn application_stages_all_lanes_then_triggers_once_and_checks_active_selection() {
    let (module, mut handle) = handle(cmis_application());
    let plan = handle.plan_application_provision(1, &[3, 4]).unwrap();
    assert_writes(
        &plan,
        &[
            ((0x50, 0x10, 0, 147), &[0x14]),
            ((0x50, 0x10, 0, 148), &[0x14]),
            ((0x50, 0x10, 0, 143), &[0x0c]),
        ],
    );
    assert_confirmations(
        &plan,
        &[
            ((0x50, 0x11, 0, 208), 0xfe, 0x14),
            ((0x50, 0x11, 0, 203), 0xff, 0x11),
            ((0x50, 0x11, 0, 209), 0xfe, 0x14),
        ],
    );
    assert!(!plan.check(&module.borrow().readback(&plan)));
    let readback = module.borrow_mut().apply(&plan);
    assert!(plan.check(&readback));
    // AppSel is correct, but the lowest lane of the data path is not.
    assert!(!plan.check(&[vec![0x10], vec![0x11], vec![0x14]]));
    // Active selection alone cannot substitute for per-lane ConfigSuccess.
    assert!(!plan.check(&[vec![0x14], vec![0x01], vec![0x14]]));
    assert!(handle.plan_application_provision(1, &[2, 3]).is_err());
    // Already occupied lanes would need a different, stepped procedure.
    assert!(handle.plan_application_provision(1, &[3, 4]).is_err());
}

#[test]
fn application_refuses_undefined_host_interface() {
    let mut module = cmis_application();
    module.put(0x50, 0, 0, 86, &[0]); // nonzero lane count/assignment don't make this a valid slot
    let (module, mut handle) = handle(module);
    let error = handle.plan_application_provision(1, &[3, 4]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.message().contains("undefined HostInterfaceID"));
    assert!(!module
        .borrow()
        .reads
        .iter()
        .any(|&(_, _, _, offset)| offset == 3));
}

#[test]
fn pure_planner_requests_passive_bytes_and_matches_the_handle() {
    use openxcvr::core::types::management::*;
    use openxcvr::xcvr::pure;
    let (module, mut handle) = handle(cmis());
    let standard = handle.standard();
    let mut view = Snapshot {
        validity_interval: (MonoTime(0), MonoTime(0)),
        generation: ModuleGeneration(2),
        epoch: CacheEpoch(4),
        ranges: Vec::new(),
    };
    assert_eq!(
        pure::plan_low_power(standard, &view, true)
            .unwrap_err()
            .kind(),
        openxcvr::ErrorKind::NotSupplied
    );
    let request = ControlRequest::LowPower(true);
    let mut footprint = Vec::new();
    loop {
        let next = pure::control_read_plan(standard, request, &view).unwrap();
        if next.reads.is_empty() {
            break;
        }
        for read in next.reads {
            let r = read.range;
            assert_eq!(r.len, 1);
            let at = (r.address, r.page, r.bank, r.offset);
            footprint.push(at);
            let byte = module.borrow().bytes[&at];
            view.ranges.push(RangeObservation {
                range: r,
                outcome: RangeOutcome::Bytes(vec![byte]),
                stamp: ObservationStamp {
                    generation: view.generation,
                    epoch: view.epoch,
                    started_at: MonoTime(0),
                    completed_at: MonoTime(0),
                    source: ObservationSource::Supplied,
                    freshness: Freshness::Fresh,
                    consumed_effects: Vec::new(),
                },
                requester: ReadRequester::PassiveInspection,
            });
        }
    }
    assert_eq!(
        footprint,
        [(0x50, 0, 0, 1), (0x50, 0, 0, 2), (0x50, 0, 0, 26)]
    );
    let plan = pure::plan_low_power(standard, &view, true).unwrap();
    assert_confirmations(&plan, &[((0x50, 0, 0, 26), 0x10, 0x10)]);
    assert!(module.borrow().reads.is_empty());
    assert_eq!(plan, handle.plan_low_power(true).unwrap());
    assert_eq!(module.borrow().reads, footprint);
}

#[test]
fn refuses_assumed_and_changed_revisions() {
    let mut module = cmis();
    module.put(0x50, 0, 0, 1, &[0x5f]);
    let module = Rc::new(RefCell::new(module));
    let options = OpenOptions::default().with_assume_nearest_revision(true);
    let mut xcvr = open_transport(ReadOnly(Rc::clone(&module)), options).unwrap();
    assert!(xcvr.standard().assumed);
    module.borrow_mut().reads.clear();
    let error = xcvr.plan_low_power(true).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.message().contains("assumed revision"));
    assert!(module.borrow().reads.is_empty());

    let (module, mut xcvr) = handle(cmis());
    module.borrow_mut().put(0x50, 0, 0, 1, &[0x52]);
    let error = xcvr.plan_low_power(true).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.message().contains("no longer matches"));
    assert_eq!(module.borrow().reads, [(0x50, 0, 0, 1)]);
}

#[test]
fn refuses_unadvertised_controls_before_reading_control_bytes() {
    let mut module = cmis();
    module.put(0x50, 1, 0, 155, &[0]);
    let (module, mut xcvr) = handle(module);
    let error = xcvr
        .plan_tx_disable(ControlLanes::Lane(1), true)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.message().contains("does not advertise"));
    assert!(module
        .borrow()
        .reads
        .iter()
        .all(|&(_, page, _, _)| page != 0x10));

    let mut module = Module::default();
    module.put(0x50, 0, 0, 0, &[0x11, 0x0a]);
    module.put(0x50, 0, 0, 221, &[2]); // TC readiness, not software reset
    let (module, mut xcvr) = handle(module);
    let error = xcvr.plan_reset().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.message().contains("does not advertise"));
    assert_eq!(module.borrow().reads, [(0x50, 0, 0, 1), (0x50, 0, 0, 221)]);
}

#[test]
fn cmis_reset_from_fault_needs_no_low_power_request() {
    for lp_mode_asserted in [true, false] {
        let mut module = cmis();
        module.lp_mode_asserted = lp_mode_asserted;
        module.put(0x50, 0, 0, 3, &[0x0a]); // ModuleFault
        module.put(0x50, 0, 0, 26, &[0x60]); // LowPwrRequestSW already 0
        let (module, mut handle) = handle(module);
        let plan = handle.plan_reset().unwrap();
        assert_writes(&plan, &[((0x50, 0, 0, 26), &[0x68])]);
        assert_confirmations(
            &plan,
            &[
                ((0x50, 0, 0, 26), 0x10, 0x00),
                ((0x50, 0, 0, 3), 0x0a, 0x02),
            ],
        );
        assert!(!plan.check(&module.borrow().readback(&plan))); // still faulted
        let readback = module.borrow_mut().apply(&plan);
        assert_eq!(readback[1], vec![if lp_mode_asserted { 2 } else { 6 }]);
        assert!(plan.check(&readback));
    }
}

#[test]
fn cmis_reset_requires_nondefault_evidence_and_a_resettable_state() {
    let (module, mut xcvr) = handle(cmis());
    let error = xcvr.plan_reset().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error
        .message()
        .contains("cannot confirm reset: LowPwrRequestSW"));
    assert!(error.message().contains("plan_low_power(true)"));
    // Transient states can reach a steady state without reset, so they still
    // need LowPwrRequestSW evidence (only ModuleFault is left only by reset).
    for transient in [4, 8] {
        module.borrow_mut().put(0x50, 0, 0, 3, &[transient]);
        if let Err(error) = xcvr.plan_reset() {
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            // Refused by the evidence rule, not as an unresettable state.
            assert!(
                error
                    .message()
                    .contains("cannot confirm reset: LowPwrRequestSW"),
                "state {transient:#04x}: {}",
                error.message()
            );
        } else {
            panic!("state {transient:#04x} with LowPwrRequestSW=0 must not plan a reset");
        }
    }
    module.borrow_mut().put(0x50, 0, 0, 3, &[6]);

    module.borrow_mut().put(0x50, 0, 0, 26, &[0x50]);
    module.borrow_mut().put(0x50, 0, 0, 3, &[0]); // reserved, no recognized state
    let error = xcvr.plan_reset().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.message().contains("state is not recognized"));
}

#[test]
fn cmis52_reset_reads_qualified_state_and_broadcast_still_blocks_banked_controls() {
    let mut module = cmis();
    module.put(0x50, 0, 0, 1, &[0x52]);
    module.put(0x50, 0, 0, 26, &[0x70]); // Non-default LowPwrRequestSW.
    let (module, mut xcvr) = handle(module);
    let plan = xcvr.plan_reset().unwrap();
    assert_writes(&plan, &[((0x50, 0, 0, 26), &[0x78])]);
    assert!(module.borrow().reads.contains(&(0x50, 0, 0, 3)));
    assert!(!module.borrow().reads.contains(&(0x50, 0, 0, 8)));

    let mut module = cmis();
    module.put(0x50, 0, 0, 26, &[0x80]); // BankBroadcastEnable
    let (module, mut xcvr) = handle(module);
    assert_eq!(
        xcvr.plan_tx_disable(ControlLanes::Lane(9), true)
            .unwrap_err()
            .kind(),
        openxcvr::ErrorKind::Unsupported
    );
    assert!(!module
        .borrow()
        .reads
        .iter()
        .any(|&(_, page, _, _)| page == 0x10));
}
