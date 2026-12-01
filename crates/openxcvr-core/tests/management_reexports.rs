//! `openxcvr_core::management` and `openxcvr_core::types::management` name the
//! same decision types and routines.

use std::any::TypeId;

use openxcvr_core::management::{self, cache, lifecycle, operations, scheduling, thermal};
use openxcvr_core::types::management::{
    self as coordinates, cache as types_cache, lifecycle as types_lifecycle,
    operations as types_operations, scheduling as types_scheduling, thermal as types_thermal,
};

fn assert_same_type<T: 'static, U: 'static>() {
    assert_eq!(TypeId::of::<T>(), TypeId::of::<U>());
}

#[test]
fn decision_type_ids_match_across_import_paths() {
    assert_same_type::<scheduling::RequestMeta, types_scheduling::RequestMeta>();
    assert_same_type::<scheduling::ScheduleDecision, types_scheduling::ScheduleDecision>();
    assert_same_type::<operations::RetryPolicy, types_operations::RetryPolicy>();
    assert_same_type::<operations::RetryDecision, types_operations::RetryDecision>();
    assert_same_type::<operations::WriteRequest, types_operations::WriteRequest>();
    assert_same_type::<cache::CacheKey, types_cache::CacheKey>();
    assert_same_type::<cache::CacheLine, types_cache::CacheLine>();
    assert_same_type::<cache::CacheLookup<'_>, types_cache::CacheLookup<'_>>();
    assert_same_type::<lifecycle::PresenceSample, types_lifecycle::PresenceSample>();
    assert_same_type::<lifecycle::PresenceHistory, types_lifecycle::PresenceHistory>();
    assert_same_type::<lifecycle::ProbePolicy, types_lifecycle::ProbePolicy>();
    assert_same_type::<thermal::Flag, types_thermal::Flag>();
    assert_same_type::<thermal::Observations, types_thermal::Observations>();
    assert_same_type::<thermal::ThermalVerdict, types_thermal::ThermalVerdict>();
    assert_same_type::<scheduling::CdbTxnState, types_scheduling::CdbTxnState>();
}

#[test]
fn values_cross_the_two_paths() {
    let request = scheduling::RequestMeta {
        operation: coordinates::OperationId(7),
        sequence: coordinates::EventSequence(1),
        generation: coordinates::ModuleGeneration(3),
        epoch: coordinates::CacheEpoch(9),
        target: None,
        deadline: None,
    };
    let request: types_scheduling::RequestMeta = request;
    let knowledge = types_scheduling::SelectorKnowledge {
        generation: request.generation,
        epoch: request.epoch,
        selection: None,
    };
    let previous = scheduling::SchedulerState::default();
    let now = coordinates::MonoTime(1_000);
    let policy = types_scheduling::SchedulingPolicy::default();
    assert_eq!(
        scheduling::choose_next(&[request], &previous, &knowledge, now, &policy),
        types_scheduling::choose_next(&[request], &previous, &knowledge, now, &policy),
    );

    let admitted: types_scheduling::CdbTxnState = scheduling::CdbTxnState::Admitted;
    assert_eq!(
        scheduling::cdb_finish_once(admitted),
        types_scheduling::cdb_finish_once(admitted),
    );

    let policy = operations::RetryPolicy;
    let outcome = coordinates::ActuationOutcome::Confirmed;
    assert_eq!(
        operations::retry_decide(outcome.clone(), 0, now, policy),
        types_operations::retry_decide(outcome, 1, now, types_operations::RetryPolicy),
    );

    let key = types_cache::CacheKey {
        address: 0x50,
        bank: 0,
        page: 0x11,
        half: 0,
    };
    let key: cache::CacheKey = key;
    let line = cache::CacheLine {
        key,
        valid_from: 0,
        valid_len: 128,
        epoch: coordinates::CacheEpoch(9),
        pinned: false,
    };
    let wanted = coordinates::Range {
        address: key.address,
        bank: key.bank,
        page: key.page,
        offset: 0,
        len: 16,
    };
    let lines = [line];
    assert_eq!(
        cache::cache_lookup(&lines, key, &wanted, line.epoch),
        types_cache::cache_lookup(&lines, key, &wanted, line.epoch),
    );

    let history = types_lifecycle::PresenceHistory::default();
    let sample = lifecycle::PresenceSample::Present;
    let presence_policy = types_lifecycle::PresencePolicy::DONOR;
    assert_eq!(
        lifecycle::presence_step(history, sample, presence_policy),
        types_lifecycle::presence_step(history, sample, lifecycle::PresencePolicy::DONOR),
    );
    assert_eq!(
        lifecycle::probe_due(
            coordinates::MonoDuration(200_000_000),
            lifecycle::ProbePolicy::DONOR
        ),
        types_lifecycle::probe_due(
            coordinates::MonoDuration(200_000_000),
            types_lifecycle::ProbePolicy::DONOR,
        ),
    );

    let observations = types_thermal::Observations {
        high_alarm_flag: thermal::Flag::Supplied(true),
        latched: false,
        temperature: Some(60.0),
        thresholds: Some(thermal::Thresholds {
            alarm: 70.0,
            warning: 65.0,
        }),
    };
    assert_eq!(
        thermal::evaluate(&observations),
        types_thermal::evaluate(&observations),
    );

    // Root re-exports are the same items as the submodule paths.
    let rooted: management::RequestMeta = request;
    let _: scheduling::RequestMeta = rooted;
    let flat_policy: management::RetryPolicy = management::RetryPolicy;
    let _: operations::RetryPolicy = flat_policy;
}
