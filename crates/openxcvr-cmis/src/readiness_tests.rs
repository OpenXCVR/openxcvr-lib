use super::*;
use openxcvr_core::Family;

fn stamp(generation: ModuleGeneration, epoch: CacheEpoch, at: MonoTime) -> ObservationStamp {
    ObservationStamp {
        started_at: at,
        completed_at: at,
        generation,
        epoch,
        source: openxcvr_core::types::management::ObservationSource::Supplied,
        freshness: Freshness::Fresh,
        consumed_effects: vec![],
    }
}

fn begin(rev: Rev, at: MonoTime) -> Result<CmisReadinessState, CmisReadinessError> {
    readiness_begin(
        rev,
        ModuleGeneration(1),
        CacheEpoch(1),
        at,
        CmisReadinessPolicy::schema_default(),
    )
}

fn supplied<'a>(bytes: &'a [u8], at: MonoTime) -> CmisReadinessObservation<'a> {
    CmisReadinessObservation {
        stamp: stamp(ModuleGeneration(1), CacheEpoch(1), at),
        sample: CmisReadinessSample::Supplied { bytes, offset: 0 },
    }
}

/// Byte 3 carrying `field` in bits 3:1 with the interrupt bit clear.
fn byte3(field: u8) -> [u8; 4] {
    [0, 0, 0, field << 1]
}

#[test]
fn every_catalog_revision_is_admitted_and_decodes_its_own_states() {
    let now = MonoTime(1_000);
    for rev in [
        Rev::CMIS_3_0,
        Rev::CMIS_4_0,
        Rev::CMIS_5_0,
        Rev::CMIS_5_1,
        Rev::CMIS_5_2,
        Rev::CMIS_5_3,
        Rev::CMIS_5_4,
    ] {
        let state = begin(rev, now).expect("catalog revision is admitted");
        let bytes = byte3(3); // ModuleReady
        let (state, decision) = readiness_step(
            &state,
            Some(&supplied(&bytes, now)),
            now,
            CmisReadinessPolicy::schema_default(),
        )
        .expect("step succeeds");
        assert_eq!(
            decision,
            CmisReadinessDecision::Manageable {
                state: CmisModuleState::ModuleReady
            },
            "{rev:?}"
        );
        // Terminal decisions replay unchanged.
        let (state2, decision2) = readiness_step(
            &state,
            None,
            MonoTime(2_000),
            CmisReadinessPolicy::schema_default(),
        )
        .expect("step succeeds");
        assert_eq!(decision2, decision);
        assert_eq!(state2, state);
    }
}

#[test]
fn off_catalog_revisions_fail_closed_before_anything() {
    let rev = Rev {
        family: Family::Cmis,
        major: 5,
        minor: 5,
    };
    assert_eq!(
        begin(rev, MonoTime(1_000)).unwrap_err(),
        CmisReadinessError::UnsupportedRevision(rev)
    );
    let sff = Rev {
        family: Family::Sff8636,
        major: 2,
        minor: 12,
    };
    assert_eq!(
        begin(sff, MonoTime(1_000)).unwrap_err(),
        CmisReadinessError::UnsupportedRevision(sff)
    );
}

/// `readiness_step` revalidates the caller-restored state's revision at
/// every step — before the terminal replay — because the generated
/// `CmisModuleState::from_rev` does not bind the revision and would
/// otherwise decode a tampered 5.5 state's ModuleReady byte straight
/// to `Manageable` (review blocker 2).
#[test]
fn readiness_step_refuses_a_tampered_non_catalog_state() {
    let now = MonoTime(1_000);
    let tampered_rev = Rev {
        family: Family::Cmis,
        major: 5,
        minor: 5,
    };
    // Tampered mid-walk state: revision swapped after a valid begin.
    let mut tampered = begin(Rev::CMIS_5_3, now).expect("catalog revision");
    tampered.revision = tampered_rev;
    let ready_bytes = byte3(3); // ModuleReady
    assert_eq!(
        readiness_step(
            &tampered,
            Some(&supplied(&ready_bytes, now)),
            now,
            CmisReadinessPolicy::schema_default(),
        )
        .unwrap_err(),
        CmisReadinessError::UnsupportedRevision(tampered_rev)
    );
    // ...and before terminal replay: a latched terminal never launders
    // the tampered revision through.
    let mut replay = tampered;
    replay.terminal = Some(CmisReadinessDecision::Manageable {
        state: CmisModuleState::ModuleReady,
    });
    assert_eq!(
        readiness_step(
            &replay,
            None,
            MonoTime(2_000),
            CmisReadinessPolicy::schema_default(),
        )
        .unwrap_err(),
        CmisReadinessError::UnsupportedRevision(tampered_rev)
    );
}

/// `readiness_step` revalidates the per-call policy with the same
/// rules as `readiness_begin`: a zero poll interval would schedule
/// `PollAt { at: now }` and spin the caller (review advisory).
#[test]
fn readiness_step_rejects_an_invalid_per_call_policy() {
    let now = MonoTime(1_000);
    let state = begin(Rev::CMIS_5_3, now).expect("catalog revision");
    let mut zero_interval = CmisReadinessPolicy::schema_default();
    zero_interval.poll_interval = MonoDuration::ZERO;
    assert_eq!(
        readiness_step(&state, None, now, zero_interval).unwrap_err(),
        CmisReadinessError::InvalidPolicy
    );
    let mut inverted = CmisReadinessPolicy::schema_default();
    inverted.backstop = MonoDuration::from_nanos(1);
    assert_eq!(
        readiness_step(&state, None, now, inverted).unwrap_err(),
        CmisReadinessError::InvalidPolicy
    );
}

#[test]
fn transient_states_poll_and_extend_only_on_first_sight() {
    let now = MonoTime(1_000);
    let state = begin(Rev::CMIS_5_3, now).expect("catalog revision");
    // PwrUp observed: first sight extends by the advertised duration
    // (20 s advertised + 0 margin, later than the anchored 10 s
    // backstop, so the deadline moves).
    let bytes = byte3(2);
    let mut policy = CmisReadinessPolicy::schema_default();
    policy.advertised_pwr_up = Some(MonoDuration::from_millis(20_000));
    let (state, decision) =
        readiness_step(&state, Some(&supplied(&bytes, now)), now, policy).expect("step");
    assert_eq!(
        decision,
        CmisReadinessDecision::PollAt {
            at: MonoTime(1_000 + 50_000_000),
            deadline: MonoTime(1_000 + 20_000_000_000), // start + 20 s advertised extension
        }
    );
    assert_eq!(state.first_seen_pwr_up, Some(now));
    // A repeat observation never extends the anchor.
    let later = MonoTime(1_000 + 50_000_000);
    let (state, decision) =
        readiness_step(&state, Some(&supplied(&bytes, later)), later, policy).expect("step");
    assert_eq!(
        decision,
        CmisReadinessDecision::PollAt {
            at: MonoTime(1_000 + 100_000_000),
            deadline: MonoTime(1_000 + 20_000_000_000),
        }
    );
    assert_eq!(state.first_seen_pwr_up, Some(now));
    // Without an advertised duration, the anchored deadline stands: a
    // small advertised value never shortens it either.
    let plain = begin(Rev::CMIS_5_3, now).expect("catalog revision");
    let (plain, decision) = readiness_step(
        &plain,
        Some(&supplied(&bytes, now)),
        now,
        CmisReadinessPolicy::schema_default(),
    )
    .expect("step");
    assert_eq!(
        decision,
        CmisReadinessDecision::PollAt {
            at: MonoTime(1_000 + 50_000_000),
            deadline: MonoTime(1_000 + 10_000_000_000), // the anchored 10 s backstop, never shortened
        }
    );
    assert_eq!(plain.first_seen_pwr_up, Some(now));
}

#[test]
fn nack_and_transient_errors_are_transient_faults_and_reserved_are_typed() {
    let now = MonoTime(1_000);
    let state = begin(Rev::CMIS_5_3, now).expect("catalog revision");
    // A startup NACK polls on, never renews the anchor, never reads as
    // a module fault.
    let nack = CmisReadinessObservation {
        stamp: stamp(ModuleGeneration(1), CacheEpoch(1), now),
        sample: CmisReadinessSample::StartupNack,
    };
    let (state, decision) = readiness_step(
        &state,
        Some(&nack),
        now,
        CmisReadinessPolicy::schema_default(),
    )
    .expect("step");
    assert!(matches!(decision, CmisReadinessDecision::PollAt { .. }));
    assert_eq!(state.deadline, MonoTime(1_000 + 10_000_000_000));
    // ModuleFault is a typed fault.
    let fault_bytes = byte3(5);
    let fault = supplied(&fault_bytes, now);
    let (_, decision) = readiness_step(
        &state,
        Some(&fault),
        now,
        CmisReadinessPolicy::schema_default(),
    )
    .expect("step");
    assert_eq!(
        decision,
        CmisReadinessDecision::Fault {
            state: CmisModuleState::ModuleFault
        }
    );
    // A reserved encoding is a typed failure, never a borrowed state.
    let state = begin(Rev::CMIS_5_3, now).expect("catalog revision");
    let reserved_bytes = byte3(6);
    let reserved = supplied(&reserved_bytes, now);
    let (_, decision) = readiness_step(
        &state,
        Some(&reserved),
        now,
        CmisReadinessPolicy::schema_default(),
    )
    .expect("step");
    assert_eq!(decision, CmisReadinessDecision::Reserved { raw: 6 });
    // Bridge loss is terminal.
    let state = begin(Rev::CMIS_5_3, now).expect("catalog revision");
    let lost = CmisReadinessObservation {
        stamp: stamp(ModuleGeneration(1), CacheEpoch(1), now),
        sample: CmisReadinessSample::BridgeLost,
    };
    let (_, decision) = readiness_step(
        &state,
        Some(&lost),
        now,
        CmisReadinessPolicy::schema_default(),
    )
    .expect("step");
    assert_eq!(decision, CmisReadinessDecision::BridgeLost);
}

#[test]
fn expiry_is_typed_and_late_observations_never_rescue_it() {
    let now = MonoTime(1_000);
    let state = begin(Rev::CMIS_5_3, now).expect("catalog revision");
    // Step at the deadline: out of time.
    let (state, decision) = readiness_step(
        &state,
        None,
        MonoTime(1_000 + 10_000_000_000),
        CmisReadinessPolicy::schema_default(),
    )
    .expect("step");
    assert_eq!(decision, CmisReadinessDecision::Timeout { last: None });
    // A late manageable observation cannot rescue the expired walk.
    let ready_bytes = byte3(3);
    let ready = supplied(&ready_bytes, MonoTime(1_000 + 10_000_000_001));
    let (_, decision) = readiness_step(
        &state,
        Some(&ready),
        MonoTime(1_000 + 10_000_000_002),
        CmisReadinessPolicy::schema_default(),
    )
    .expect("step");
    assert_eq!(decision, CmisReadinessDecision::Timeout { last: None });
}

#[test]
fn stale_observations_are_refused_without_changing_state() {
    let now = MonoTime(1_000);
    let state = begin(Rev::CMIS_5_3, now).expect("catalog revision");
    // Wrong generation.
    let wrong_bytes = byte3(3);
    let mut wrong = supplied(&wrong_bytes, now);
    wrong.stamp.generation = ModuleGeneration(2);
    let err = readiness_step(
        &state,
        Some(&wrong),
        now,
        CmisReadinessPolicy::schema_default(),
    )
    .unwrap_err();
    assert_eq!(err, CmisReadinessError::StaleObservation);
    // Non-fresh.
    let stale_bytes = byte3(3);
    let mut stale = supplied(&stale_bytes, now);
    stale.stamp.freshness = Freshness::Historical;
    assert_eq!(
        readiness_step(
            &state,
            Some(&stale),
            now,
            CmisReadinessPolicy::schema_default()
        )
        .unwrap_err(),
        CmisReadinessError::StaleObservation
    );
    // Postdates now.
    let future_bytes = byte3(3);
    let mut future = supplied(&future_bytes, MonoTime(2_000));
    future.stamp.started_at = MonoTime(2_000);
    future.stamp.completed_at = MonoTime(2_000);
    assert_eq!(
        readiness_step(
            &state,
            Some(&future),
            now,
            CmisReadinessPolicy::schema_default()
        )
        .unwrap_err(),
        CmisReadinessError::StaleObservation
    );
    // A span that does not cover byte 3 is a typed span error.
    let short = CmisReadinessObservation {
        stamp: stamp(ModuleGeneration(1), CacheEpoch(1), now),
        sample: CmisReadinessSample::Supplied {
            bytes: &[0u8; 2],
            offset: 0,
        },
    };
    assert!(matches!(
        readiness_step(
            &state,
            Some(&short),
            now,
            CmisReadinessPolicy::schema_default()
        ),
        Err(CmisReadinessError::Span(_))
    ));
    // Reversed time refuses.
    assert_eq!(
        readiness_step(
            &state,
            None,
            MonoTime(1),
            CmisReadinessPolicy::schema_default()
        )
        .unwrap_err(),
        CmisReadinessError::ReversedTime
    );
    // Zero-cadence and inverted policies are invalid.
    let mut bad = CmisReadinessPolicy::schema_default();
    bad.poll_interval = MonoDuration::ZERO;
    assert_eq!(
        readiness_begin(Rev::CMIS_5_3, ModuleGeneration(1), CacheEpoch(1), now, bad).unwrap_err(),
        CmisReadinessError::InvalidPolicy
    );
    let mut inverted = CmisReadinessPolicy::schema_default();
    inverted.backstop = MonoDuration::from_nanos(1);
    assert_eq!(
        readiness_begin(
            Rev::CMIS_5_3,
            ModuleGeneration(1),
            CacheEpoch(1),
            now,
            inverted
        )
        .unwrap_err(),
        CmisReadinessError::InvalidPolicy
    );
}

#[test]
fn low_power_is_manageable_at_every_catalog_revision() {
    let now = MonoTime(1_000);
    let bytes = byte3(1);
    for rev in [Rev::CMIS_3_0, Rev::CMIS_4_0, Rev::CMIS_5_4] {
        let state = begin(rev, now).expect("catalog revision");
        let (_, decision) = readiness_step(
            &state,
            Some(&supplied(&bytes, now)),
            now,
            CmisReadinessPolicy::schema_default(),
        )
        .expect("step");
        assert_eq!(
            decision,
            CmisReadinessDecision::Manageable {
                state: CmisModuleState::ModuleLowPwr
            },
            "{rev:?}"
        );
    }
    // The window offset is honoured: byte 3 anywhere in the span.
    // The supplied window starts at page offset 1, so byte 3 lives at
    // window index 2 (field_offset - supplied_offset).
    let window = [0x00, 0x00, 0x04, 0x00, 0x00, 0x00]; // PwrUp<<1
    let observation = CmisReadinessObservation {
        stamp: stamp(ModuleGeneration(1), CacheEpoch(1), now),
        sample: CmisReadinessSample::Supplied {
            bytes: &window,
            offset: 1,
        },
    };
    let state = begin(Rev::CMIS_5_3, now).expect("catalog revision");
    let (state, decision) = readiness_step(
        &state,
        Some(&observation),
        now,
        CmisReadinessPolicy::schema_default(),
    )
    .expect("step");
    assert!(matches!(decision, CmisReadinessDecision::PollAt { .. }));
    assert_eq!(state.last_state, Some(CmisModuleState::ModulePwrUp));
}

#[test]
fn schema_default_uses_nanoseconds_for_poll_and_backstop() {
    let policy = CmisReadinessPolicy::schema_default();
    assert_eq!(
        policy.poll_interval.as_nanos(),
        cmis_module_state_machine::HOST_POLICY_POLL_CADENCE_MS * 1_000_000
    );
    assert_eq!(
        policy.backstop.as_nanos(),
        cmis_module_state_machine::HOST_POLICY_READINESS_BACKSTOP_MS * 1_000_000
    );
}

#[test]
fn deadline_timeout_records_observed_transient_and_bridge_loss_beats_deadline() {
    let start = MonoTime(1_000);
    let policy = CmisReadinessPolicy::schema_default();
    let state = begin(Rev::CMIS_5_3, start).expect("catalog revision");
    let deadline = state.deadline;
    // Transient observed right at deadline: Timeout carries that observed transient.
    let pwr_up = byte3(2);
    let (timed_out, decision) =
        readiness_step(&state, Some(&supplied(&pwr_up, deadline)), deadline, policy).expect("step");
    assert_eq!(
        decision,
        CmisReadinessDecision::Timeout {
            last: Some(CmisModuleState::ModulePwrUp)
        }
    );
    assert_eq!(timed_out.last_state, Some(CmisModuleState::ModulePwrUp));
    // Bridge loss arriving after the deadline still reports BridgeLost.
    let after = MonoTime(deadline.0 + 1);
    let lost = CmisReadinessObservation {
        stamp: stamp(ModuleGeneration(1), CacheEpoch(1), after),
        sample: CmisReadinessSample::BridgeLost,
    };
    let (_, decision) = readiness_step(&state, Some(&lost), after, policy).expect("step");
    assert_eq!(decision, CmisReadinessDecision::BridgeLost);
}
