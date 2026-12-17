use super::*;
use openxcvr_core::fsm::FsmValue;
use openxcvr_core::Family;
use openxcvr_core::{error::ModuleError, transport::Transport};

struct MockTransport {
    lower: [u8; 128],
    poll_count: u32,
    advance_after: u32,
    initial_state: u8,
    target_state: u8,
}

impl MockTransport {
    fn new(initial_state: u8, advance_after: u32, target_state: u8) -> Self {
        let mut lower = [0u8; 128];
        lower[MODULE_STATE_OFFSET as usize] = initial_state;
        Self {
            lower,
            poll_count: 0,
            advance_after,
            initial_state,
            target_state,
        }
    }
}

impl Transport for MockTransport {
    fn read(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert_eq!(slave_addr, I2C_ADDR_MODULE);
        assert_eq!(bank, LOWER_BANK);

        if page != LOWER_PAGE {
            return Err(ModuleError::Io(
                format!("unexpected page 0x{page:02x}").into(),
            ));
        }

        if offset == MODULE_STATE_OFFSET {
            self.poll_count += 1;
            if self.poll_count > self.advance_after {
                self.lower[MODULE_STATE_OFFSET as usize] = self.target_state;
            }
        }

        let start = offset as usize;
        buf.copy_from_slice(&self.lower[start..start + buf.len()]);
        Ok(())
    }

    fn write(
        &mut self,
        _slave_addr: u8,
        _page: u8,
        _bank: u8,
        _offset: u8,
        _data: &[u8],
    ) -> Result<(), ModuleError> {
        Ok(())
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
}

impl CmisTransport for MockTransport {}

#[test]
fn test_wait_for_module_ready_advances_on_poll() {
    // Byte 3 = PwrUp (2 << 1) then Ready (3 << 1) with interrupt-deasserted bit 0 set.
    let mut transport = MockTransport::new(0x04, 3, 0x07);

    let result = Msm::wait_for(&mut transport, ModuleState::Ready, 100);

    assert!(result.is_ok());
    assert_eq!(transport.poll_count, transport.advance_after + 1);
    assert_eq!(transport.initial_state, 0x04);
}

#[test]
fn test_assert_in_wrong_state() {
    // Byte 3 = LowPwr (1 << 1) with interrupt-deasserted bit 0 set.
    let mut transport = MockTransport::new(0x03, u32::MAX, 0x03);

    let result = Msm::assert_in(&mut transport, &[ModuleState::Ready]);

    match result {
        Err(MsmError::WrongState { required, actual }) => {
            assert_eq!(required, &[ModuleState::Ready][..]);
            assert_eq!(actual, ModuleState::LowPwr);
        }
        other => panic!("expected WrongState, got {other:?}"),
    }
}

#[test]
fn test_current_state_decodes_byte3_bits_3_to_1() {
    for state in 0u8..=7 {
        let expected = match state {
            1 => ModuleState::LowPwr,
            2 => ModuleState::PwrUp,
            3 => ModuleState::Ready,
            4 => ModuleState::PwrDn,
            5 => ModuleState::Fault,
            other => ModuleState::Unknown(other),
        };
        for int_deasserted in [0u8, 1] {
            for upper in [0x00u8, 0xF0] {
                let raw = upper | (state << 1) | int_deasserted;
                let mut transport = MockTransport::new(raw, u32::MAX, raw);

                let actual = Msm::current_state(&mut transport);

                assert_eq!(actual.unwrap(), expected, "byte 3 = 0x{raw:02x}");
            }
        }
    }
}

#[test]
fn test_current_state_real_module_low_power_bytes() {
    for raw in [0x03u8, 0x02] {
        let mut transport = MockTransport::new(raw, u32::MAX, raw);

        let actual = Msm::current_state(&mut transport);

        assert_eq!(actual.unwrap(), ModuleState::LowPwr, "byte 3 = 0x{raw:02x}");
    }
}

// ── Generated-enum dedup + revision-aware planning ──

#[test]
fn module_state_conversions_are_lossless_on_raw_values() {
    for raw in 0u8..=255 {
        let adapter = ModuleState::Unknown(raw);
        assert_eq!(
            ModuleState::from(CmisModuleState::from(adapter)),
            adapter,
            "raw {raw} must round-trip losslessly"
        );
    }
    let pairs = [
        (ModuleState::LowPwr, CmisModuleState::ModuleLowPwr),
        (ModuleState::PwrUp, CmisModuleState::ModulePwrUp),
        (ModuleState::Ready, CmisModuleState::ModuleReady),
        (ModuleState::PwrDn, CmisModuleState::ModulePwrDn),
        (ModuleState::Fault, CmisModuleState::ModuleFault),
    ];
    for (adapter, generated) in pairs {
        assert_eq!(CmisModuleState::from(adapter), generated);
        assert_eq!(ModuleState::from(generated), adapter);
    }
    assert_eq!(
        ModuleState::from(CmisModuleState::Reserved0),
        ModuleState::Unknown(0)
    );
    assert_eq!(
        CmisModuleState::from(ModuleState::Unknown(0)),
        CmisModuleState::Reserved0
    );
}

#[test]
fn from_register_for_rev_fails_closed_off_catalog() {
    // The five named encodings decode identically at every catalog rev.
    for field in [1u8, 2, 3, 4, 5] {
        let raw = field << 1;
        for rev in [Rev::CMIS_3_0, Rev::CMIS_4_0, Rev::CMIS_5_0, Rev::CMIS_5_4] {
            assert_eq!(
                ModuleState::from_register_for_rev(raw, rev),
                ModuleState::from_register(raw),
                "field {field} at {rev:?}"
            );
        }
    }
    // Off-catalog contexts never borrow a catalog decode: the raw state
    // field (bits 3:1) is preserved losslessly in Unknown.
    let rev = Rev {
        family: Family::Cmis,
        major: 5,
        minor: 5,
    };
    assert_eq!(
        ModuleState::from_register_for_rev(0x07, rev),
        ModuleState::Unknown(3)
    );
    let sff = Rev {
        family: Family::Sff8636,
        major: 2,
        minor: 12,
    };
    assert_eq!(
        ModuleState::from_register_for_rev(0x07, sff),
        ModuleState::Unknown(3)
    );
}

#[test]
fn msm_plan_transition_follows_generated_edges() {
    // LowPwr -> Ready must route through PwrUp in the generated graph.
    let plan = Msm::plan_transition_for_rev(Rev::CMIS_5_3, ModuleState::LowPwr, ModuleState::Ready)
        .expect("a path must exist at 5.3");
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0].from, CmisModuleStateSpace::ModuleLowPwr);
    assert_eq!(plan[0].to, CmisModuleStateSpace::ModulePwrUp);
    assert_eq!(plan[1].from, CmisModuleStateSpace::ModulePwrUp);
    assert_eq!(plan[1].to, CmisModuleStateSpace::ModuleReady);
    // Guards and side effects ride along as data.
    assert!(!plan[0].guards.is_empty());
    assert!(plan[0]
        .side_effects
        .iter()
        .any(|e| matches!(e, openxcvr_core::fsm::FsmSideEffect::StartTimer { .. })));
    // The terminal exit of ModuleFault is recorded in the table.
    let table = Msm::fsm_for_rev(Rev::CMIS_5_3).expect("catalog rev");
    assert_eq!(
        table.terminal_exit(CmisModuleStateSpace::ModuleFault),
        Some(openxcvr_core::fsm::FsmTerminalExit::ManagementReset)
    );
    // The machine space models the unreported reset phases and the
    // reported register values both ways, fail closed for the rest.
    assert_eq!(
        CmisModuleStateSpace::Reset.reported(),
        None,
        "Reset is not reported in the state register"
    );
    assert_eq!(
        CmisModuleStateSpace::MgmtInit.reported(),
        None,
        "MgmtInit is not reported in the state register"
    );
    assert_eq!(
        CmisModuleStateSpace::ModuleLowPwr.reported(),
        Some(CmisModuleState::ModuleLowPwr)
    );
    assert_eq!(
        CmisModuleStateSpace::from_reported(CmisModuleState::ModuleReady),
        Some(CmisModuleStateSpace::ModuleReady)
    );
    assert_eq!(
        CmisModuleStateSpace::from_reported(CmisModuleState::Unknown(6)),
        None,
        "a reserved encoding never borrows a machine state"
    );
    // The reset path exists through the unreported states: Fault is
    // recovered through Resetting/Reset/MgmtInit back to ModuleLowPwr.
    let reset_plan =
        Msm::plan_transition_for_rev(Rev::CMIS_5_3, ModuleState::Fault, ModuleState::LowPwr)
            .expect("the reset path must exist at 5.3");
    assert_eq!(reset_plan.len(), 4);
    assert_eq!(reset_plan[0].to, CmisModuleStateSpace::Resetting);
    assert_eq!(reset_plan[1].to, CmisModuleStateSpace::Reset);
    assert_eq!(reset_plan[2].to, CmisModuleStateSpace::MgmtInit);
    assert_eq!(reset_plan[3].to, CmisModuleStateSpace::ModuleLowPwr);
    // The schema's host policy values are emitted beside the tables.
    assert_eq!(cmis_module_state_machine::HOST_POLICY_POLL_CADENCE_MS, 50);
    assert_eq!(
        cmis_module_state_machine::HOST_POLICY_READINESS_BACKSTOP_MS,
        10_000
    );
}

#[test]
fn msm_plan_transition_fails_closed() {
    let rev = Rev {
        family: Family::Cmis,
        major: 4,
        minor: 1,
    };
    assert!(matches!(
        Msm::plan_transition_for_rev(rev, ModuleState::LowPwr, ModuleState::Ready),
        Err(MsmError::UnsupportedRevision(_))
    ));
    // A raw reserved state is not a node of the generated graph.
    assert!(matches!(
        Msm::plan_transition_for_rev(Rev::CMIS_5_3, ModuleState::Unknown(6), ModuleState::Ready),
        Err(MsmError::UnreachableTransition { .. })
    ));
}

// ── step_transition: trigger → planned effects as data ──────────────

/// Guard facts over the lower-memory booleans the MSM edges test.
struct StepCtx {
    allow_hw: Option<bool>,
    request_sw: Option<bool>,
}

impl openxcvr_core::fsm::GuardContext for StepCtx {
    fn field(&self, path: &str) -> Option<openxcvr_core::fsm::FsmValue<'_>> {
        match path {
            "lower_memory.low_pwr_allow_request_hw" => {
                self.allow_hw.map(openxcvr_core::fsm::FsmValue::Bool)
            }
            "lower_memory.low_pwr_request_sw" => {
                self.request_sw.map(openxcvr_core::fsm::FsmValue::Bool)
            }
            _ => None,
        }
    }
}

fn step(
    current: CmisModuleStateSpace,
    event: openxcvr_core::fsm::FsmEvent<'_>,
    ctx: &StepCtx,
) -> Result<StepTransition, MsmError> {
    Msm::step_transition_for_rev(Rev::CMIS_5_3, current, event, ctx)
}

#[test]
fn step_transition_plans_the_matched_edge_as_data() {
    // Host clears LowPwrRequestSW with the hardware allow bit cleared:
    // LowPwr -> PwrUp, with a module-owned state change plus the PwrUp
    // timer and log event. The legacy plan must omit the state change.
    let ctx = StepCtx {
        allow_hw: Some(false),
        request_sw: None,
    };
    let outcome = step(
        CmisModuleStateSpace::ModuleLowPwr,
        FsmEvent::RegisterWrite {
            register: "lower_memory.low_pwr_request_sw",
            value: Some(FsmValue::Int(0)),
        },
        &ctx,
    )
    .expect("the sw power-up edge must match");
    let StepTransition::Advance {
        to: CmisModuleStateSpace::ModulePwrUp,
        effects,
    } = outcome
    else {
        panic!("expected an advance to ModulePwrUp, got {outcome:?}");
    };
    assert!(!effects
        .iter()
        .any(|effect| matches!(effect, PlannedEffect::RegisterWrite(_))));
    assert!(effects.contains(&PlannedEffect::StartTimer {
        timer: "ModulePwrUpMaxDuration",
        duration: openxcvr_core::fsm::FsmTimerDuration::AdvertisedField(
            "page_01h_advertising.max_duration_module_pwr_up"
        )
    }));
    assert!(effects.contains(&PlannedEffect::LogEvent {
        event_id: "msm_power_up_started"
    }));
    assert_eq!(effects.len(), 2);
}

#[test]
fn checked_step_preserves_read_only_state_as_observation() {
    let ctx = StepCtx {
        allow_hw: Some(false),
        request_sw: None,
    };
    let outcome = Msm::step_checked(
        Rev::CMIS_5_3,
        CmisModuleStateSpace::ModuleLowPwr,
        FsmEvent::RegisterWrite {
            register: "lower_memory.low_pwr_request_sw",
            value: Some(FsmValue::Int(0)),
        },
        &ctx,
    )
    .unwrap();
    let CheckedStepTransition::Advance {
        to: CmisModuleStateSpace::ModulePwrUp,
        effects,
    } = outcome
    else {
        panic!("expected power-up edge, got {outcome:?}");
    };
    assert!(effects.contains(&PlannedMsmEffect::ObservedStateChange {
        target: "lower_memory.module_state",
        address: I2C_ADDR_MODULE,
        page: 0,
        bank: 0,
        offset: MODULE_STATE_OFFSET,
        mask: 0x0e,
        value: 0x04,
    }));
    assert!(!effects
        .iter()
        .any(|e| matches!(e, PlannedMsmEffect::HostRegisterWrite(_))));
    assert_eq!(effects.len(), 3);
}

#[test]
fn step_transition_plans_the_mgmt_init_exit() {
    // The MgmtInit exit edge to ModuleLowPwr: its recorded state-change
    // effect resolves to the byte-3 observed ModuleLowPwr value (1).
    // The edge is selected from the table directly because several
    // internal edges leave MgmtInit and `FsmEvent::Internal` alone
    // cannot discriminate their recorded conditions — the caller
    // disambiguates with the facts it observed, which is exactly the
    // fail-closed `evaluate` contract.
    let table = Msm::fsm_for_rev(Rev::CMIS_5_3).expect("catalog rev");
    let edge = table
        .transitions
        .iter()
        .find(|t| t.id == "mgmt_init_to_module_low_pwr")
        .expect("the mgmt-init exit edge is schema-recorded");
    let effects = edge
        .side_effects
        .iter()
        .map(|effect| resolve_effect_checked(Rev::CMIS_5_3, effect))
        .collect::<Result<Vec<_>, _>>()
        .expect("the recorded effects resolve at 5.3");
    assert_eq!(edge.to, CmisModuleStateSpace::ModuleLowPwr);
    assert!(effects.contains(&PlannedMsmEffect::ObservedStateChange {
        target: "lower_memory.module_state",
        address: I2C_ADDR_MODULE,
        page: 0,
        bank: 0,
        offset: MODULE_STATE_OFFSET,
        mask: 0x0E,
        value: 0x02,
    }));
}

#[test]
fn step_transition_no_match_stays_put() {
    // Unsatisfied guard: fail closed, nothing planned.
    let ctx = StepCtx {
        allow_hw: Some(true),
        request_sw: None,
    };
    assert_eq!(
        step(
            CmisModuleStateSpace::ModuleLowPwr,
            FsmEvent::RegisterWrite {
                register: "lower_memory.low_pwr_request_sw",
                value: Some(FsmValue::Int(0)),
            },
            &ctx,
        )
        .unwrap(),
        StepTransition::NoMatch
    );
    // Unsupplied guard fact: fail closed the same way.
    assert_eq!(
        step(
            CmisModuleStateSpace::ModuleLowPwr,
            FsmEvent::RegisterWrite {
                register: "lower_memory.low_pwr_request_sw",
                value: Some(FsmValue::Int(0)),
            },
            &StepCtx {
                allow_hw: None,
                request_sw: None,
            },
        )
        .unwrap(),
        StepTransition::NoMatch
    );
    // A different register never fires the edge.
    assert_eq!(
        step(
            CmisModuleStateSpace::ModuleLowPwr,
            FsmEvent::RegisterWrite {
                register: "lower_memory.other",
                value: Some(FsmValue::Int(0)),
            },
            &StepCtx {
                allow_hw: Some(false),
                request_sw: None,
            },
        )
        .unwrap(),
        StepTransition::NoMatch
    );
    // Asserting LowPwrRequestSW = 1 must NOT match the value: 0 power-up edge.
    assert_eq!(
        step(
            CmisModuleStateSpace::ModuleLowPwr,
            FsmEvent::RegisterWrite {
                register: "lower_memory.low_pwr_request_sw",
                value: Some(FsmValue::Int(1)),
            },
            &StepCtx {
                allow_hw: Some(false),
                request_sw: None,
            },
        )
        .unwrap(),
        StepTransition::NoMatch
    );
}

#[test]
fn step_transition_fails_closed_off_catalog() {
    let rev = Rev {
        family: Family::Cmis,
        major: 5,
        minor: 5,
    };
    let err = Msm::step_transition_for_rev(
        rev,
        CmisModuleStateSpace::ModuleLowPwr,
        FsmEvent::Internal,
        &StepCtx {
            allow_hw: None,
            request_sw: None,
        },
    )
    .unwrap_err();
    assert!(
        matches!(err, MsmError::UnsupportedRevision(r) if r == rev),
        "{err}"
    );
}

#[test]
fn unresolvable_effects_refuse_the_whole_step() {
    // Synthetic recorded effects the resolver must refuse, each for a
    // typed reason — never a partial plan.
    let unresolved = |effect: &FsmSideEffect| {
        let err = resolve_effect(Rev::CMIS_5_3, effect).unwrap_err();
        assert!(matches!(err, MsmError::UnresolvedEffect { .. }), "{err}");
    };
    // A target outside lower memory.
    unresolved(&FsmSideEffect::StateChange {
        target: "page_10h_lane_control.dp_applied_lane",
        operation: FsmStateChangeOp::Assign,
        value: Some(FsmScalar::Bool(true)),
    });
    // A lower-memory field the catalog does not carry.
    unresolved(&FsmSideEffect::StateChange {
        target: "lower_memory.no_such_field",
        operation: FsmStateChangeOp::Assign,
        value: Some(FsmScalar::Bool(true)),
    });
    // A symbolic value that is not a state of this machine.
    unresolved(&FsmSideEffect::StateChange {
        target: "lower_memory.module_state",
        operation: FsmStateChangeOp::Assign,
        value: Some(FsmScalar::Symbol("NotAState")),
    });
    // An unreported state cannot be written into the state register.
    unresolved(&FsmSideEffect::StateChange {
        target: "lower_memory.module_state",
        operation: FsmStateChangeOp::Assign,
        value: Some(FsmScalar::Symbol("MgmtInit")),
    });
    // Assign without a value.
    unresolved(&FsmSideEffect::StateChange {
        target: "lower_memory.module_state",
        operation: FsmStateChangeOp::Assign,
        value: None,
    });
    // An integer wider than the 3-bit field.
    unresolved(&FsmSideEffect::StateChange {
        target: "lower_memory.module_state",
        operation: FsmStateChangeOp::Assign,
        value: Some(FsmScalar::Int(9)),
    });
    // Set/clear on the multi-bit state field.
    unresolved(&FsmSideEffect::StateChange {
        target: "lower_memory.module_state",
        operation: FsmStateChangeOp::Set,
        value: None,
    });
    // A resolvable bool set on the byte-26 field plans a masked write.
    let planned = resolve_effect(
        Rev::CMIS_5_3,
        &FsmSideEffect::StateChange {
            target: "lower_memory.low_pwr_request_sw",
            operation: FsmStateChangeOp::Set,
            value: None,
        },
    )
    .expect("byte 26 bit 4 is a 1-bit lower-memory field");
    assert_eq!(
        planned,
        Some(PlannedEffect::RegisterWrite(PlannedRegisterWrite {
            address: I2C_ADDR_MODULE,
            page: 0,
            bank: 0,
            offset: 26,
            mask: 0x10,
            value: 0x10,
        }))
    );
}

#[test]
fn msm_current_state_for_rev_fails_closed_before_io() {
    let rev = Rev {
        family: Family::Cmis,
        major: 5,
        minor: 5,
    };
    // A transport that fails the test if touched: the rev gate must
    // refuse before any read.
    struct Untouched;
    impl Transport for Untouched {
        fn read(
            &mut self,
            _a: u8,
            _p: u8,
            _b: u8,
            _o: u8,
            _buf: &mut [u8],
        ) -> Result<(), ModuleError> {
            panic!("unsupported revision must be refused before any I/O");
        }
        fn write(&mut self, _a: u8, _p: u8, _b: u8, _o: u8, _d: &[u8]) -> Result<(), ModuleError> {
            panic!("no write may happen");
        }
        fn probe(&mut self) -> Result<(), ModuleError> {
            Ok(())
        }
    }
    impl CmisTransport for Untouched {}
    assert!(matches!(
        Msm::current_state_for_rev(&mut Untouched, rev),
        Err(MsmError::UnsupportedRevision(_))
    ));
}

#[test]
fn test_timeout() {
    // Byte 3 = PwrUp (2 << 1).
    let mut transport = MockTransport::new(0x04, u32::MAX, 0x04);

    let result = Msm::wait_for(&mut transport, ModuleState::Ready, 5);

    assert!(matches!(result, Err(MsmError::Timeout)));
    assert_eq!(transport.poll_count, 5);
}
