use openxcvr_core::{
    rev::{Family, Rev},
    selector::*,
    types::management::{
        ActuationOutcome, ByteClassification, CacheEpoch, ChangeSource, ModuleGeneration,
        OperationId, Range, RangeOutcome, ReadEffect, ReadFootprint, ReadRequester, ReadStep,
        Selection,
    },
};

fn target(bank: u8, page: u8) -> Selection {
    Selection {
        address: 0x50,
        bank,
        page,
    }
}
fn passive() -> ByteClassification {
    ByteClassification::from_masks(0xff, 0, 0, 0, &[ReadEffect::None], ChangeSource::Dynamic)
}
fn footprint(revision: Rev) -> ReadFootprint {
    ReadFootprint {
        revision,
        address: 0x50,
        lower: std::array::from_fn(|_| passive()),
        upper_page00: std::array::from_fn(|_| passive()),
    }
}
fn cmis(revision: Rev) -> SelectorLayout {
    SelectorLayout::cmis_banked(revision, &footprint(revision)).unwrap()
}
fn sff() -> SelectorLayout {
    SelectorLayout::sff8636_page_only(ReadStep {
        physical_range: Range {
            address: 0x50,
            bank: 0,
            page: 0,
            offset: 127,
            len: 1,
        },
        requester: ReadRequester::PassiveInspection,
        classifications: vec![passive()],
        declared_effects: vec![ReadEffect::None],
    })
    .unwrap()
}
fn fresh() -> SelectorState {
    SelectorState::new(ModuleGeneration(1), CacheEpoch(2))
}
fn start(
    state: &SelectorState,
    selection: Selection,
    layout: &SelectorLayout,
    id: u64,
) -> SelectorState {
    let plan = selector_plan(state, selection, layout, OperationId(id)).unwrap();
    selector_begin(state, &plan)
}
fn supply(state: &SelectorState, result: SelectorResult) -> SelectorOutcome {
    let stamp = state.pending().unwrap().stamp;
    selector_complete(state, &SelectorSuppliedResult { stamp, result })
}
fn read(state: &SelectorState, bytes: &[u8]) -> SelectorOutcome {
    supply(
        state,
        SelectorResult::Read(RangeOutcome::Bytes(bytes.to_vec())),
    )
}
fn verified(selection: Selection, layout: &SelectorLayout) -> SelectorState {
    let state = start(&fresh(), selection, layout, 1);
    let state = read(&state, &[selection.bank, selection.page]).state;
    let done = read(&state, &[selection.bank, selection.page]);
    assert_eq!(done.data_permission, DataPermission::Granted(selection));
    done.state
}
fn write(state: &SelectorState) -> (u8, u8) {
    match state.pending().unwrap().step {
        SelectorStep::Write { range, value } => (range.offset, value),
        other => panic!("expected write, got {other:?}"),
    }
}
fn denied(outcome: &SelectorOutcome) {
    assert_eq!(outcome.data_permission, DataPermission::Denied);
}

#[test]
fn unknown_bank_change_pairs_both_bytes_then_verifies_both_cmis_revisions() {
    for revision in [Rev::CMIS_4_0, Rev::CMIS_5_3] {
        let layout = cmis(revision);
        let plan = selector_plan(&fresh(), target(3, 0x11), &layout, OperationId(1)).unwrap();
        assert_eq!(plan.generation(), ModuleGeneration(1));
        assert_eq!(plan.epoch(), CacheEpoch(2));
        assert_eq!(plan.attempt(), OperationId(1));
        assert_eq!(plan.data_permission(), DataPermission::Denied);
        assert_eq!(plan.steps().len(), 1);
        assert_eq!(layout.revision(), Some(revision));
        let state = selector_begin(&fresh(), &plan);
        assert_eq!(
            state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
            SelectorKnowledge::Unknown
        );
        assert!(
            matches!(state.pending().unwrap().step, SelectorStep::Readback { purpose: ReadbackPurpose::Initial, ref read } if read.physical_range.offset == 126 && read.physical_range.len == 2)
        );
        let first = read(&state, &[2, 0x10]);
        denied(&first);
        let state = confirm_pair(&first.state, 3, 0x11);
        let done = read(&state, &[3, 0x11]);
        assert_eq!(
            done.data_permission,
            DataPermission::Granted(target(3, 0x11))
        );
        assert_eq!(
            done.state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
            SelectorKnowledge::Confirmed(target(3, 0x11))
        );
        assert!(done.state.pending().is_none());
    }
}

#[test]
fn initial_page_zero_match_skips_all_writes_but_not_verification() {
    let state = start(&fresh(), target(0, 0), &cmis(Rev::CMIS_4_0), 1);
    let learned = read(&state, &[0, 0]);
    denied(&learned);
    assert_eq!(
        learned.state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
        SelectorKnowledge::Unknown
    );
    assert!(matches!(
        learned.state.pending().unwrap().step,
        SelectorStep::Readback {
            purpose: ReadbackPurpose::Verification,
            ..
        }
    ));
    assert_eq!(
        read(&learned.state, &[0, 0]).data_permission,
        DataPermission::Granted(target(0, 0))
    );
}

#[test]
fn confirmed_match_skips_write_but_requires_same_boundary_and_verification() {
    let layout = cmis(Rev::CMIS_5_3);
    let known = verified(target(2, 0x11), &layout);
    let state = start(&known, target(2, 0x11), &layout, 2);
    assert_eq!(
        state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
        SelectorKnowledge::Unknown
    );
    assert!(matches!(
        state.pending().unwrap().step,
        SelectorStep::Readback {
            purpose: ReadbackPurpose::Verification,
            ..
        }
    ));
    assert_eq!(
        read(&state, &[2, 0x11]).data_permission,
        DataPermission::Granted(target(2, 0x11))
    );
    for (generation, epoch) in [
        (ModuleGeneration(2), CacheEpoch(2)),
        (ModuleGeneration(1), CacheEpoch(3)),
    ] {
        assert_eq!(
            known.knowledge(generation, epoch),
            SelectorKnowledge::Unknown
        );
        let retired = known.at(generation, epoch);
        assert_eq!(
            retired.knowledge(generation, epoch),
            SelectorKnowledge::Unknown
        );
        let next = start(&retired, target(2, 0x11), &layout, 2);
        assert!(matches!(
            next.pending().unwrap().step,
            SelectorStep::Readback {
                purpose: ReadbackPurpose::Initial,
                ..
            }
        ));
    }
}

#[test]
fn same_page_bank_change_pairs_both_bytes() {
    for revision in [Rev::CMIS_4_0, Rev::CMIS_5_3] {
        let layout = cmis(revision);
        let known = verified(target(2, 0x10), &layout);
        let state = start(&known, target(3, 0x10), &layout, 2);
        let verifying = confirm_pair(&state, 3, 0x10);
        assert_eq!(
            read(&verifying, &[3, 0x10]).data_permission,
            DataPermission::Granted(target(3, 0x10))
        );
        let mismatch = read(&verifying, &[2, 0x10]);
        denied(&mismatch);
        assert!(mismatch.state.pending().is_none());
    }
}

// A pair is one pending effect; its confirmation allows only the final read.
fn confirm_pair(state: &SelectorState, bank: u8, page: u8) -> SelectorState {
    assert_eq!(state.remaining_steps().len(), 2);
    let pair = state.pending().unwrap();
    assert_eq!(pair.step, SelectorStep::WriteBankPage { bank, page });
    let next = supply(state, SelectorResult::Write(ActuationOutcome::Confirmed));
    denied(&next);
    let verify = next.state.pending().unwrap();
    assert_eq!(
        verify.stamp,
        SelectorStamp {
            step: pair.stamp.step + 1,
            ..pair.stamp
        }
    );
    assert!(matches!(
        verify.step,
        SelectorStep::Readback {
            purpose: ReadbackPurpose::Verification,
            ..
        }
    ));
    next.state
}

fn reselect_after_matching_initial_read(
    state: &SelectorState,
    layout: &SelectorLayout,
    id: u64,
) -> SelectorState {
    let state = start(state, target(3, 0x10), layout, id);
    assert!(matches!(
        state.pending().unwrap().step,
        SelectorStep::Readback {
            purpose: ReadbackPurpose::Initial,
            ..
        }
    ));
    let initial = read(&state, &[3, 0x10]);
    denied(&initial);
    confirm_pair(&initial.state, 3, 0x10)
}

#[test]
fn matching_readback_cannot_recover_a_failed_same_page_bank_change() {
    for result in [
        SelectorResult::Nack,
        SelectorResult::Write(ActuationOutcome::Failed {
            reason: "failed".into(),
        }),
        SelectorResult::Write(ActuationOutcome::Uncertain {
            reason: "uncertain".into(),
        }),
    ] {
        let layout = cmis(Rev::CMIS_5_3);
        let known = verified(target(2, 0x10), &layout);
        let state = start(&known, target(3, 0x10), &layout, 2);
        let stamp = state.pending().unwrap().stamp;
        let failure = supply(&state, result);
        denied(&failure);
        assert_eq!(
            failure.state.knowledge(state.generation(), state.epoch()),
            SelectorKnowledge::Poisoned
        );
        // The bank byte may have changed while the page byte never committed.
        let matching = selector_complete(
            &failure.state,
            &SelectorSuppliedResult {
                stamp: SelectorStamp {
                    step: stamp.step + 1,
                    ..stamp
                },
                result: SelectorResult::Read(RangeOutcome::Bytes(vec![3, 0x10])),
            },
        );
        denied(&matching);
        assert!(failure.state.pending().is_none());
        let late = selector_complete(
            &matching.state,
            &SelectorSuppliedResult {
                stamp,
                result: SelectorResult::Write(ActuationOutcome::Confirmed),
            },
        );
        denied(&late);
        assert!(late.state.pending().is_none());
        let verifying = reselect_after_matching_initial_read(&late.state, &layout, 3);
        let done = read(&verifying, &[3, 0x10]);
        assert_eq!(
            done.data_permission,
            DataPermission::Granted(target(3, 0x10))
        );
        let next = start(&done.state, target(3, 0x10), &layout, 4);
        assert_eq!(next.remaining_steps().len(), 1);
        assert_eq!(
            read(&next, &[3, 0x10]).data_permission,
            DataPermission::Granted(target(3, 0x10))
        );
    }
}

#[test]
fn pair_debt_survives_abandonment_and_same_generation_epoch_but_not_new_generation() {
    let layout = cmis(Rev::CMIS_5_3);
    let known = verified(target(2, 0x10), &layout);
    let plan = selector_plan(&known, target(3, 0x10), &layout, OperationId(2)).unwrap();
    let pending = selector_begin(&known, &plan);
    let stamp = pending.pending().unwrap().stamp;
    let invalidated = selector_invalidate(&pending, SelectorInvalidation::Explicit, OperationId(3));
    let failed = supply(&pending, SelectorResult::Nack).state;
    for retired in [
        invalidated,
        selector_begin(&pending, &plan),
        pending.at(ModuleGeneration(1), CacheEpoch(3)),
        failed.at(ModuleGeneration(1), CacheEpoch(3)),
    ] {
        assert!(retired.pending().is_none());
        let late = selector_complete(
            &retired,
            &SelectorSuppliedResult {
                stamp,
                result: SelectorResult::Write(ActuationOutcome::Confirmed),
            },
        );
        denied(&late);
        assert!(late.state.pending().is_none());
        let verifying = reselect_after_matching_initial_read(&late.state, &layout, 4);
        assert_eq!(
            read(&verifying, &[3, 0x10]).data_permission,
            DataPermission::Granted(target(3, 0x10))
        );
    }
    for old in [pending, failed] {
        let replacement = old.at(ModuleGeneration(2), CacheEpoch(2));
        assert!(replacement.pending().is_none());
        let next = start(&replacement, target(3, 0x10), &layout, 3);
        let initial = read(&next, &[3, 0x10]);
        denied(&initial);
        assert_eq!(initial.state.remaining_steps().len(), 1);
        assert_eq!(
            read(&initial.state, &[3, 0x10]).data_permission,
            DataPermission::Granted(target(3, 0x10))
        );
    }
}

#[test]
fn cmis_page_only_uses_a_single_byte_and_return_to_bank_zero_uses_a_pair() {
    let layout = cmis(Rev::CMIS_5_3);
    let known = verified(target(2, 0x10), &layout);
    let state = start(&known, target(2, 0x11), &layout, 2);
    assert_eq!(write(&state), (127, 0x11));
    let after = supply(&state, SelectorResult::Write(ActuationOutcome::Confirmed));
    denied(&after);
    assert_eq!(
        read(&after.state, &[2, 0x11]).data_permission,
        DataPermission::Granted(target(2, 0x11))
    );
    let state = start(&fresh(), target(0, 1), &layout, 1);
    let initial = read(&state, &[7, 0x11]);
    denied(&initial);
    let verifying = confirm_pair(&initial.state, 0, 1);
    assert_eq!(
        read(&verifying, &[0, 1]).data_permission,
        DataPermission::Granted(target(0, 1))
    );
}

#[test]
fn sff_page_only_never_reads_or_writes_bank_126() {
    for page in 0..=u8::MAX {
        let layout = sff();
        let state = start(&fresh(), target(0, page), &layout, 1);
        assert!(
            matches!(state.pending().unwrap().step, SelectorStep::Readback { ref read, .. } if read.physical_range.offset == 127 && read.physical_range.len == 1)
        );
        let state = read(&state, &[page.wrapping_add(1)]).state;
        assert_eq!(write(&state), (127, page));
        let state = supply(&state, SelectorResult::Write(ActuationOutcome::Confirmed)).state;
        assert!(
            matches!(state.pending().unwrap().step, SelectorStep::Readback { ref read, .. } if read.physical_range.offset == 127 && read.physical_range.len == 1)
        );
        assert_eq!(
            read(&state, &[page]).data_permission,
            DataPermission::Granted(target(0, page))
        );
    }
    assert_eq!(
        selector_plan(&fresh(), target(1, 0x11), &sff(), OperationId(1)),
        Err(SelectorRefusal::InvalidSelection)
    );
}

#[test]
fn unsupported_revisions_layouts_and_unqualified_readbacks_are_refused() {
    for revision in [
        Rev::CMIS_3_0,
        Rev {
            family: Family::Sff8472,
            major: 1,
            minor: 0,
        },
    ] {
        assert_eq!(
            SelectorLayout::cmis_banked(revision, &footprint(revision)),
            Err(SelectorRefusal::UnsupportedLayout)
        );
    }
    assert_eq!(
        SelectorLayout::cmis_banked(Rev::CMIS_4_0, &footprint(Rev::CMIS_5_3)),
        Err(SelectorRefusal::UnqualifiedReadback)
    );
    let mut bad = footprint(Rev::CMIS_4_0);
    bad.lower[126].known_effects.clear();
    assert_eq!(
        SelectorLayout::cmis_banked(Rev::CMIS_4_0, &bad),
        Err(SelectorRefusal::UnqualifiedReadback)
    );
    bad.lower[126] = passive();
    bad.lower[127].unknown_mask = 1;
    assert_eq!(
        SelectorLayout::cmis_banked(Rev::CMIS_4_0, &bad),
        Err(SelectorRefusal::UnqualifiedReadback)
    );
    for selection in [
        target(1, 1),
        Selection {
            address: 0x51,
            ..target(0, 1)
        },
    ] {
        assert_eq!(
            selector_plan(&fresh(), selection, &cmis(Rev::CMIS_4_0), OperationId(1)),
            Err(SelectorRefusal::InvalidSelection)
        );
    }
}

#[test]
fn write_nack_failed_and_uncertain_poison_immediately_and_need_matching_recovery() {
    for result in [
        SelectorResult::Nack,
        SelectorResult::Write(ActuationOutcome::Failed {
            reason: "failed".into(),
        }),
        SelectorResult::Write(ActuationOutcome::Uncertain {
            reason: "uncertain".into(),
        }),
    ] {
        let layout = cmis(Rev::CMIS_4_0);
        let known = verified(target(0, 0), &layout);
        let state = start(&known, target(0, 0x11), &layout, 2);
        assert_eq!(write(&state), (127, 0x11));
        let outcome = supply(&state, result);
        denied(&outcome);
        assert_eq!(
            outcome.state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
            SelectorKnowledge::Poisoned
        );
        assert!(matches!(
            outcome.state.pending().unwrap().step,
            SelectorStep::Readback {
                purpose: ReadbackPurpose::Verification,
                ..
            }
        ));
        assert_eq!(
            read(&outcome.state, &[0, 0x11]).data_permission,
            DataPermission::Granted(target(0, 0x11))
        );
        let mismatch = read(&outcome.state, &[0, 0]);
        denied(&mismatch);
        assert_eq!(
            mismatch.state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
            SelectorKnowledge::Poisoned
        );
    }
}

#[test]
fn failed_nacked_uncertain_absent_short_and_mismatched_readbacks_deny() {
    let results = vec![
        SelectorResult::Nack,
        SelectorResult::Read(RangeOutcome::Absent),
        SelectorResult::Read(RangeOutcome::Failed {
            reason: "failed".into(),
        }),
        SelectorResult::Read(RangeOutcome::Uncertain {
            reason: "uncertain".into(),
        }),
        SelectorResult::Read(RangeOutcome::Bytes(vec![0])),
        SelectorResult::Read(RangeOutcome::Bytes(vec![0, 1, 2])),
    ];
    for verification in [false, true] {
        for result in results.clone() {
            let mut state = start(&fresh(), target(0, 1), &cmis(Rev::CMIS_5_3), 1);
            if verification {
                state = read(&state, &[0, 1]).state;
            }
            let outcome = supply(&state, result);
            denied(&outcome);
            assert_eq!(
                outcome.state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
                SelectorKnowledge::Poisoned
            );
            assert!(outcome.state.pending().is_none());
        }
    }
    let state = start(&fresh(), target(0, 1), &cmis(Rev::CMIS_5_3), 1);
    let state = read(&state, &[0, 1]).state;
    let mismatch = read(&state, &[0, 2]);
    denied(&mismatch);
    assert_eq!(
        mismatch.state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
        SelectorKnowledge::Poisoned
    );
}

#[test]
fn stale_identity_generation_epoch_and_step_never_resurrect_knowledge() {
    let layout = cmis(Rev::CMIS_4_0);
    let state = start(&fresh(), target(0, 1), &layout, 1);
    let state = read(&state, &[0, 1]).state;
    let stamp = state.pending().unwrap().stamp;
    for stale in [
        SelectorStamp {
            attempt: OperationId(0),
            ..stamp
        },
        SelectorStamp {
            generation: ModuleGeneration(0),
            ..stamp
        },
        SelectorStamp {
            epoch: CacheEpoch(0),
            ..stamp
        },
        SelectorStamp { step: 0, ..stamp },
    ] {
        let outcome = selector_complete(
            &state,
            &SelectorSuppliedResult {
                stamp: stale,
                result: SelectorResult::Read(RangeOutcome::Bytes(vec![0, 1])),
            },
        );
        denied(&outcome);
        assert_eq!(
            outcome.state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
            SelectorKnowledge::Poisoned
        );
        let late = selector_complete(
            &outcome.state,
            &SelectorSuppliedResult {
                stamp,
                result: SelectorResult::Read(RangeOutcome::Bytes(vec![0, 1])),
            },
        );
        denied(&late);
        assert_eq!(
            late.state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
            SelectorKnowledge::Poisoned
        );
    }
    for retired in [
        state.at(ModuleGeneration(2), CacheEpoch(2)),
        state.at(ModuleGeneration(1), CacheEpoch(3)),
    ] {
        let outcome = selector_complete(
            &retired,
            &SelectorSuppliedResult {
                stamp,
                result: SelectorResult::Read(RangeOutcome::Bytes(vec![0, 1])),
            },
        );
        denied(&outcome);
        assert!(outcome.state.pending().is_none());
    }
}

#[test]
fn invalidation_fences_inflight_and_not_yet_begun_plans_for_every_reason() {
    let layout = cmis(Rev::CMIS_5_3);
    let known = verified(target(0, 1), &layout);
    let old_plan = selector_plan(&known, target(0, 1), &layout, OperationId(2)).unwrap();
    for reason in [
        SelectorInvalidation::DataTransferFailed,
        SelectorInvalidation::SelectorWrite,
        SelectorInvalidation::Control26Write,
        SelectorInvalidation::CdbCommand,
        SelectorInvalidation::Reset,
        SelectorInvalidation::PowerTransition,
        SelectorInvalidation::PowerUncertain,
        SelectorInvalidation::ProfileUncertain,
        SelectorInvalidation::OwnershipUncertain,
        SelectorInvalidation::Explicit,
    ] {
        let active = selector_begin(&known, &old_plan);
        let old = active.pending().unwrap().stamp;
        let retired = selector_invalidate(&active, reason, OperationId(3));
        assert_eq!(
            retired.knowledge(ModuleGeneration(1), CacheEpoch(2)),
            SelectorKnowledge::Poisoned
        );
        assert!(retired.pending().is_none());
        denied(&selector_complete(
            &retired,
            &SelectorSuppliedResult {
                stamp: old,
                result: SelectorResult::Read(RangeOutcome::Bytes(vec![0, 1])),
            },
        ));
        let invalid = selector_invalidate(&known, reason, OperationId(3));
        assert!(selector_begin(&invalid, &old_plan).pending().is_none());
        let recovering = start(&invalid, target(0, 1), &layout, 4);
        assert!(matches!(
            recovering.pending().unwrap().step,
            SelectorStep::Readback {
                purpose: ReadbackPurpose::Initial,
                ..
            }
        ));
    }
}

#[test]
fn attempt_ids_are_not_reusable_and_busy_planning_is_refused() {
    let layout = cmis(Rev::CMIS_4_0);
    let known = verified(target(0, 1), &layout);
    assert_eq!(
        selector_plan(&known, target(0, 1), &layout, OperationId(1)),
        Err(SelectorRefusal::RetiredAttempt)
    );
    let plan = selector_plan(&known, target(0, 1), &layout, OperationId(2)).unwrap();
    let state = selector_begin(&known, &plan);
    assert_eq!(
        selector_plan(&state, target(0, 1), &layout, OperationId(3)),
        Err(SelectorRefusal::Busy)
    );
    assert!(selector_begin(&state, &plan).pending().is_none());
    let done = read(&state, &[0, 1]);
    assert!(selector_begin(&done.state, &plan).pending().is_none());
}

#[test]
fn wrong_result_kind_and_duplicate_completion_poison() {
    let layout = cmis(Rev::CMIS_4_0);
    let state = start(&fresh(), target(0, 1), &layout, 1);
    let wrong = supply(&state, SelectorResult::Write(ActuationOutcome::Confirmed));
    denied(&wrong);
    assert_eq!(
        wrong.state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
        SelectorKnowledge::Poisoned
    );
    let state = read(&state, &[0, 1]).state;
    let stamp = state.pending().unwrap().stamp;
    let done = read(&state, &[0, 1]);
    let duplicate = selector_complete(
        &done.state,
        &SelectorSuppliedResult {
            stamp,
            result: SelectorResult::Read(RangeOutcome::Bytes(vec![0, 1])),
        },
    );
    denied(&duplicate);
    assert_eq!(
        duplicate
            .state
            .knowledge(ModuleGeneration(1), CacheEpoch(2)),
        SelectorKnowledge::Poisoned
    );
}

#[test]
fn every_knowledge_state_loses_authority_at_either_boundary() {
    let layout = cmis(Rev::CMIS_4_0);
    let known = verified(target(0, 1), &layout);
    let poisoned = selector_invalidate(&known, SelectorInvalidation::Explicit, OperationId(2));
    for state in [fresh(), known, poisoned] {
        for (generation, epoch) in [
            (ModuleGeneration(2), CacheEpoch(2)),
            (ModuleGeneration(1), CacheEpoch(3)),
        ] {
            assert_eq!(
                state.knowledge(generation, epoch),
                SelectorKnowledge::Unknown
            );
            let retired = state.at(generation, epoch);
            assert_eq!(retired.generation(), generation);
            assert_eq!(retired.epoch(), epoch);
            assert_eq!(
                retired.knowledge(generation, epoch),
                SelectorKnowledge::Unknown
            );
            assert!(retired.pending().is_none());
        }
    }
    let plan = selector_plan(&fresh(), target(0, 1), &layout, OperationId(1)).unwrap();
    let changed = fresh().at(ModuleGeneration(2), CacheEpoch(2));
    let rejected = selector_begin(&changed, &plan);
    assert_eq!(
        rejected.knowledge(ModuleGeneration(2), CacheEpoch(2)),
        SelectorKnowledge::Poisoned
    );
    assert!(rejected.pending().is_none());
}

#[test]
fn sff_confirmation_skips_writes_and_malformed_or_effectful_footprints_refuse() {
    let layout = sff();
    assert_eq!(layout.revision(), None);
    let state = start(&fresh(), target(0, 1), &layout, 1);
    let state = read(&state, &[1]).state;
    let known = read(&state, &[1]).state;
    let plan = selector_plan(&known, target(0, 1), &layout, OperationId(2)).unwrap();
    assert_eq!(plan.steps().len(), 1);
    let state = selector_begin(&known, &plan);
    assert_eq!(
        read(&state, &[1]).data_permission,
        DataPermission::Granted(target(0, 1))
    );
    let SelectorStep::Readback {
        read: qualified, ..
    } = plan.steps()[0].clone()
    else {
        panic!("read");
    };
    let mut variants = vec![];
    let mut wrong = qualified.clone();
    wrong.physical_range.offset = 126;
    variants.push(wrong);
    let mut wrong = qualified.clone();
    wrong.classifications.clear();
    variants.push(wrong);
    let mut wrong = qualified.clone();
    wrong.declared_effects.clear();
    variants.push(wrong);
    let mut wrong = qualified.clone();
    wrong.declared_effects.push(ReadEffect::ClearOnRead);
    variants.push(wrong);
    for field in 0..5 {
        let mut wrong = qualified.clone();
        match field {
            0 => wrong.classifications[0].readable_mask = 0xfe,
            1 => wrong.classifications[0].unknown_mask = 1,
            2 => wrong.classifications[0].uncovered_mask = 1,
            3 => wrong.classifications[0].write_only_mask = 1,
            _ => wrong.classifications[0].known_effects = vec![ReadEffect::Unknown],
        }
        variants.push(wrong);
    }
    for wrong in variants {
        assert_eq!(
            SelectorLayout::sff8636_page_only(wrong),
            Err(SelectorRefusal::UnqualifiedReadback)
        );
    }
}

#[test]
fn wrong_kind_or_duplicate_initial_result_retires_pair_without_clearing_debt() {
    let layout = cmis(Rev::CMIS_5_3);
    let state = start(&fresh(), target(3, 0x10), &layout, 1);
    let initial_stamp = state.pending().unwrap().stamp;
    let state = read(&state, &[2, 0x10]).state;
    for outcome in [
        read(&state, &[3, 0x10]),
        selector_complete(
            &state,
            &SelectorSuppliedResult {
                stamp: initial_stamp,
                result: SelectorResult::Read(RangeOutcome::Bytes(vec![2, 0x10])),
            },
        ),
    ] {
        denied(&outcome);
        assert_eq!(
            outcome.state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
            SelectorKnowledge::Poisoned
        );
        assert!(outcome.state.pending().is_none());
        // A different layout cannot verify away an unresolved CMIS pair.
        assert_eq!(
            selector_plan(&outcome.state, target(0, 0x10), &sff(), OperationId(2)),
            Err(SelectorRefusal::UnsupportedLayout)
        );
        let verifying = reselect_after_matching_initial_read(&outcome.state, &layout, 2);
        let done = read(&verifying, &[3, 0x10]);
        assert_eq!(
            done.data_permission,
            DataPermission::Granted(target(3, 0x10))
        );
    }
    let confirmed = SelectorSuppliedResult {
        stamp: state.pending().unwrap().stamp,
        result: SelectorResult::Write(ActuationOutcome::Confirmed),
    };
    let verifying = selector_complete(&state, &confirmed);
    denied(&verifying);
    let duplicate = selector_complete(&verifying.state, &confirmed);
    denied(&duplicate);
    assert!(duplicate.state.pending().is_none());
}

fn uncertain() -> SelectorResult {
    SelectorResult::Write(ActuationOutcome::Uncertain {
        reason: "submitted".into(),
    })
}

fn pending_verification(state: &SelectorState) -> bool {
    matches!(
        state.pending().map(|pending| pending.step),
        Some(SelectorStep::Readback {
            purpose: ReadbackPurpose::Verification,
            ..
        })
    )
}

// The page-01h exception: an uncertain pair may only reach exact verification.
fn uncertain_page01_pair(state: &SelectorState) -> SelectorState {
    assert_eq!(state.remaining_steps().len(), 2);
    let pair = state.pending().unwrap();
    assert_eq!(pair.step, SelectorStep::WriteBankPage { bank: 0, page: 1 });
    let next = supply(state, uncertain());
    denied(&next);
    assert_eq!(
        next.state
            .knowledge(next.state.generation(), next.state.epoch()),
        SelectorKnowledge::Poisoned
    );
    assert!(pending_verification(&next.state));
    assert_eq!(
        next.state.pending().unwrap().stamp,
        SelectorStamp {
            step: pair.stamp.step + 1,
            ..pair.stamp
        }
    );
    next.state
}

fn pair_pending(state: &SelectorState, bank: u8, page: u8) {
    assert_eq!(
        state.pending().unwrap().step,
        SelectorStep::WriteBankPage { bank, page }
    );
}

#[test]
fn unbanked_page01_pair_recovery_is_qualified_for_known_cmis_5_x() {
    for cap in Rev::CMIS_CAPABILITIES
        .iter()
        .filter(|cap| cap.rev.major == 5)
    {
        let layout = cmis(cap.rev);
        let state = start(&fresh(), target(0, 1), &layout, 1);
        let initial = read(&state, &[2, 1]);
        let verifying = uncertain_page01_pair(&initial.state);
        assert_eq!(
            read(&verifying, &[0, 1]).data_permission,
            DataPermission::Granted(target(0, 1))
        );
    }
}

#[test]
fn uncertain_bank_zero_page01_pair_reaches_exact_verification_on_cmis_5_3() {
    let layout = cmis(Rev::CMIS_5_3);
    // Real USB reports Uncertain for every submitted write: [2,1] -> [0,1].
    let state = start(&fresh(), target(0, 1), &layout, 1);
    let initial = read(&state, &[2, 1]);
    denied(&initial);
    let verifying = uncertain_page01_pair(&initial.state);
    for wrong in [
        SelectorResult::Read(RangeOutcome::Bytes(vec![2, 1])),
        SelectorResult::Read(RangeOutcome::Bytes(vec![1, 1])),
        SelectorResult::Read(RangeOutcome::Bytes(vec![0, 2])),
        SelectorResult::Read(RangeOutcome::Bytes(vec![1])),
        SelectorResult::Read(RangeOutcome::Bytes(vec![0, 1, 0])),
        SelectorResult::Read(RangeOutcome::Absent),
        SelectorResult::Read(RangeOutcome::Uncertain {
            reason: "uncertain".into(),
        }),
        SelectorResult::Write(ActuationOutcome::Confirmed),
        SelectorResult::Nack,
    ] {
        let mismatch = supply(&verifying, wrong);
        denied(&mismatch);
        assert_eq!(
            mismatch.state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
            SelectorKnowledge::Poisoned
        );
        assert!(mismatch.state.pending().is_none());
        // No retry: the debt remains for a banked target after a mismatch.
        let next = start(&mismatch.state, target(0, 0x10), &layout, 2);
        pair_pending(&read(&next, &[0, 0x10]).state, 0, 0x10);
    }
    let done = read(&verifying, &[0, 1]);
    assert_eq!(done.data_permission, DataPermission::Granted(target(0, 1)));
    assert_eq!(
        done.state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
        SelectorKnowledge::Confirmed(target(0, 1))
    );
    assert!(done.state.pending().is_none());

    // The confirmed planning path reaches the same exception.
    let known = verified(target(2, 0x10), &layout);
    let state = start(&known, target(0, 1), &layout, 2);
    let verifying = uncertain_page01_pair(&state);
    assert_eq!(
        read(&verifying, &[0, 1]).data_permission,
        DataPermission::Granted(target(0, 1))
    );
}

#[test]
fn page01_grant_keeps_pair_debt_for_every_other_target_until_a_confirmed_pair() {
    let layout = cmis(Rev::CMIS_5_3);
    let state = start(&fresh(), target(0, 1), &layout, 1);
    let state = uncertain_page01_pair(&read(&state, &[2, 1]).state);
    let granted = read(&state, &[0, 1]).state;

    // Repeated page 01h with matching bytes verifies without a rewrite and
    // keeps the debt, on both planning paths.
    let again = start(&granted, target(0, 1), &layout, 2);
    assert_eq!(again.remaining_steps().len(), 1);
    assert!(pending_verification(&again));
    let granted = read(&again, &[0, 1]);
    assert_eq!(
        granted.data_permission,
        DataPermission::Granted(target(0, 1))
    );
    let granted = granted.state;
    let later = start(
        &granted.at(ModuleGeneration(1), CacheEpoch(3)),
        target(0, 1),
        &layout,
        3,
    );
    let initial = read(&later, &[0, 1]);
    denied(&initial);
    assert_eq!(initial.state.remaining_steps().len(), 1);
    assert_eq!(
        read(&initial.state, &[0, 1]).data_permission,
        DataPermission::Granted(target(0, 1))
    );
    // A page-01h selection with a differing page byte still writes a pair.
    let differing = start(
        &granted.at(ModuleGeneration(1), CacheEpoch(3)),
        target(0, 1),
        &layout,
        3,
    );
    let initial = read(&differing, &[0, 2]);
    assert_eq!(
        read(&uncertain_page01_pair(&initial.state), &[0, 1]).data_permission,
        DataPermission::Granted(target(0, 1))
    );

    // Any other target needs a fresh pair, from Confirmed, after an epoch
    // change, and after invalidation.
    for other in [target(0, 0x10), target(0, 0x9f), target(0, 2), target(0, 0)] {
        let from_confirmed = start(&granted, other, &layout, 4);
        assert_eq!(from_confirmed.remaining_steps().len(), 2);
        pair_pending(&from_confirmed, other.bank, other.page);
        for retired in [
            granted.at(ModuleGeneration(1), CacheEpoch(3)),
            selector_invalidate(&granted, SelectorInvalidation::Explicit, OperationId(4)),
        ] {
            let next = start(&retired, other, &layout, 5);
            let initial = read(&next, &[other.bank, other.page]);
            denied(&initial);
            pair_pending(&initial.state, other.bank, other.page);
            assert_eq!(supply(&initial.state, uncertain()).state.pending(), None);
        }
    }
    // A new module generation drops the debt.
    let replaced = start(
        &granted.at(ModuleGeneration(2), CacheEpoch(2)),
        target(0, 0x10),
        &layout,
        4,
    );
    let initial = read(&replaced, &[0, 0x10]);
    assert_eq!(initial.state.remaining_steps().len(), 1);

    // A genuinely confirmed pair clears the debt; normal confirmation follows.
    let state = start(&granted, target(0, 0x10), &layout, 4);
    let verifying = confirm_pair(&state, 0, 0x10);
    let banked = read(&verifying, &[0, 0x10]);
    assert_eq!(
        banked.data_permission,
        DataPermission::Granted(target(0, 0x10))
    );
    let state = start(&banked.state, target(0, 0x11), &layout, 5);
    assert_eq!(write(&state), (127, 0x11));
    let after = supply(&state, SelectorResult::Write(ActuationOutcome::Confirmed));
    let normal = read(&after.state, &[0, 0x11]);
    assert_eq!(
        normal.data_permission,
        DataPermission::Granted(target(0, 0x11))
    );
    let state = start(
        &normal.state.at(ModuleGeneration(1), CacheEpoch(3)),
        target(0, 0x10),
        &layout,
        6,
    );
    assert_eq!(read(&state, &[0, 0x10]).state.remaining_steps().len(), 1);
}

#[test]
fn every_other_unconfirmed_pair_still_retires_without_retry() {
    let page01_failures = [
        (Rev::CMIS_5_3, SelectorResult::Nack),
        (
            Rev::CMIS_5_3,
            SelectorResult::Write(ActuationOutcome::Failed {
                reason: "failed".into(),
            }),
        ),
        (Rev::CMIS_4_0, uncertain()),
        (Rev::CMIS_4_0, SelectorResult::Nack),
    ];
    let mut cases: Vec<_> = page01_failures
        .into_iter()
        .map(|(revision, result)| (revision, [2, 1], target(0, 1), result))
        .collect();
    for (current, selection) in [
        ([2, 0x9f], target(0, 0x9f)),
        ([2, 0x10], target(0, 0x9f)),
        ([2, 0x10], target(0, 0x10)),
        ([2, 0x11], target(0, 0x10)),
        ([2, 0x10], target(3, 0x10)),
        ([2, 0x9f], target(3, 0x9f)),
        ([2, 0x10], target(0, 0)),
        ([2, 0x10], target(0, 2)),
    ] {
        cases.push((Rev::CMIS_5_3, current, selection, uncertain()));
    }
    for (revision, current, selection, result) in cases {
        let layout = cmis(revision);
        let state = start(&fresh(), selection, &layout, 1);
        let state = read(&state, &current).state;
        pair_pending(&state, selection.bank, selection.page);
        let stamp = state.pending().unwrap().stamp;
        let retired = supply(&state, result);
        denied(&retired);
        assert_eq!(
            retired.state.knowledge(ModuleGeneration(1), CacheEpoch(2)),
            SelectorKnowledge::Poisoned
        );
        assert!(retired.state.pending().is_none());
        let matching = selector_complete(
            &retired.state,
            &SelectorSuppliedResult {
                stamp: SelectorStamp {
                    step: stamp.step + 1,
                    ..stamp
                },
                result: SelectorResult::Read(RangeOutcome::Bytes(vec![
                    selection.bank,
                    selection.page,
                ])),
            },
        );
        denied(&matching);
        assert!(matching.state.pending().is_none());
    }
}
