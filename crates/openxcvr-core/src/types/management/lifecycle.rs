//! Pure presence/lifecycle steps (, task 62 — bounded
//! slice).
//!
//! Debounce counters, reclassification budgets, the write-cycle guard and
//! probe cadence as pure reductions over supplied samples, history, time
//! and policy. No type here probes, sleeps, drains, mutates live counters
//! or claims electrical presence capability: the daemon owns the live
//! history, timers and detection, and re-supplies both on every call.
//!
//! The donor-derived policy numbers (kmod at ca8283e: present/absent
//! debounce 2/3, reclassification stable/poll-cycle/attempt 2/50/3, probe
//! interval up to 200 ms, write-cycle guard 50 ms) are carried as
//! [`PresencePolicy::DONOR`] constants with their provenance, not as new
//! standard timers; callers may supply their own. Everything else task 62
//! names — `lifecycle_step` fencing/retire effect ordering, asymmetric
//! non-CMIS→CMIS self-heal, MgmtInit-NACK-vs-removal distinction,
//! uncountable-sample freshness refusal — is owed by the defining task,
//! not invented here.

use super::{MonoDuration, MonoTime};
use crate::rev::Family;

/// One presence observation as the caller classified it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceSample {
    /// A countable observation that the module is present.
    Present,
    /// A countable observation that the module is absent.
    Absent,
    /// The probe answered but its result does not count (e.g. a bus the
    /// caller cannot arbitrate). Holds lifecycle state: counters do not
    /// move, and no verdict changes.
    Uncountable,
    /// No observation was taken this cycle. Same hold semantics as
    /// [`PresenceSample::Uncountable`].
    Unavailable,
}

/// The debounce counters one module's lifecycle history carries. The daemon
/// owns the live instance and re-supplies it on every call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PresenceHistory {
    /// Consecutive `Present` samples so far.
    pub present_streak: u32,
    /// Consecutive `Absent` samples so far.
    pub absent_streak: u32,
}

/// What one presence step concluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceVerdict {
    /// The module is present (the present debounce reached its threshold).
    Present,
    /// The module is absent (the absent debounce reached its threshold).
    Absent,
    /// No threshold was crossed this step.
    Unchanged,
}

/// Debounce thresholds, donor-derived by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresencePolicy {
    /// Consecutive `Present` samples required to conclude present.
    pub present_debounce: u32,
    /// Consecutive `Absent` samples required to conclude absent.
    pub absent_debounce: u32,
}

impl PresencePolicy {
    /// kmod donor policy: 2 consecutive present samples, 3 consecutive
    /// absent samples.
    pub const DONOR: PresencePolicy = PresencePolicy {
        present_debounce: 2,
        absent_debounce: 3,
    };
}

/// One pure presence-debounce step.
///
/// A `Present` sample grows the present streak and clears the absent
/// streak, and vice versa; `Uncountable`/`Unavailable` hold both (an
/// uncountable sample never validates or invalidates anything). The
/// verdict fires on the step that reaches a threshold and stays that
/// verdict on later samples of the same kind (a later opposite verdict
/// requires the opposite debounce again).
pub fn presence_step(
    history: PresenceHistory,
    sample: PresenceSample,
    policy: PresencePolicy,
) -> (PresenceHistory, PresenceVerdict) {
    match sample {
        PresenceSample::Present => {
            let present_streak = history.present_streak.saturating_add(1);
            let next = PresenceHistory {
                present_streak,
                absent_streak: 0,
            };
            let verdict = if present_streak >= policy.present_debounce {
                PresenceVerdict::Present
            } else {
                PresenceVerdict::Unchanged
            };
            (next, verdict)
        }
        PresenceSample::Absent => {
            let absent_streak = history.absent_streak.saturating_add(1);
            let next = PresenceHistory {
                present_streak: 0,
                absent_streak,
            };
            let verdict = if absent_streak >= policy.absent_debounce {
                PresenceVerdict::Absent
            } else {
                PresenceVerdict::Unchanged
            };
            (next, verdict)
        }
        PresenceSample::Uncountable | PresenceSample::Unavailable => {
            (history, PresenceVerdict::Unchanged)
        }
    }
}

/// Reclassification budget counters (donor 2/50/3): after a removal, a
/// module may be re-detected as the same supported kind when it shows
/// `stable_needed` stable checks, examined every `check_interval` poll
/// cycles, within `max_attempts` failed examinations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReclassifyPolicy {
    /// Consecutive stable examinations required to re-detect.
    pub stable_needed: u32,
    /// Poll cycles between two examinations.
    pub check_interval: u32,
    /// Failed examinations after which re-detection is refused.
    pub max_attempts: u32,
}

impl ReclassifyPolicy {
    /// Donor policy: 2 stable examinations, 50 poll cycles, 3 attempts.
    pub const DONOR: ReclassifyPolicy = ReclassifyPolicy {
        stable_needed: 2,
        check_interval: 50,
        max_attempts: 3,
    };
}

/// The reclassification counters one module's lifecycle history carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReclassifyHistory {
    /// Poll cycles counted since the last examination.
    pub cycles: u32,
    /// Consecutive stable examinations so far.
    pub stable: u32,
    /// Failed examinations so far (an examination whose observed state
    /// was not stable).
    pub attempts: u32,
}

/// What one reclassification step concluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReclassifyDecision {
    /// Not an examination cycle: counters advanced, nothing concluded.
    Continue,
    /// The stable threshold was reached: the module may be re-detected as
    /// this supported kind. Terminal for this round.
    Ready,
    /// The attempt budget is exhausted: re-detection as this kind is
    /// refused (the caller owes its re-detect/retire ordering).
    BudgetExhausted,
}

/// One pure reclassification step.
///
/// `observed_stable` is the caller's already-decoded answer to "is the
/// module stable as this kind right now" — the library never decodes it.
/// Every `check_interval`-th call is an examination: a stable observation
/// grows the stable streak, an unstable one consumes an attempt and resets
/// the streak. Reaching `stable_needed` returns [`ReclassifyDecision::Ready`]
/// (terminal); exceeding `max_attempts` returns
/// [`ReclassifyDecision::BudgetExhausted`].
pub fn reclassify_step(
    history: ReclassifyHistory,
    observed_stable: bool,
    policy: ReclassifyPolicy,
) -> (ReclassifyHistory, ReclassifyDecision) {
    let cycles = history.cycles.saturating_add(1);
    if cycles < policy.check_interval {
        return (
            ReclassifyHistory { cycles, ..history },
            ReclassifyDecision::Continue,
        );
    }
    // Examination cycle.
    if observed_stable {
        let stable = history.stable.saturating_add(1);
        let next = ReclassifyHistory {
            cycles: 0,
            stable,
            attempts: history.attempts,
        };
        if stable >= policy.stable_needed {
            (ReclassifyHistory::default(), ReclassifyDecision::Ready)
        } else {
            (next, ReclassifyDecision::Continue)
        }
    } else {
        let attempts = history.attempts.saturating_add(1);
        let next = ReclassifyHistory {
            cycles: 0,
            stable: 0,
            attempts,
        };
        if attempts > policy.max_attempts {
            (next, ReclassifyDecision::BudgetExhausted)
        } else {
            (next, ReclassifyDecision::Continue)
        }
    }
}

/// Caller-owned SFF identifier retry state for one insertion, separate from
/// [`ReclassifyHistory`] and from the regular presence poll budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SffRetryHistory {
    /// Byte zero from the failed detection; only this exact ID may retry.
    pub retry_id: Option<u8>,
    /// Matching SFF retries started this insertion (not the initial probe).
    pub attempts: u8,
}

impl SffRetryHistory {
    /// kmod `55004abc` per-insertion limit, matching [`ReclassifyPolicy::DONOR`].
    pub const MAX_ATTEMPTS: u8 = ReclassifyPolicy::DONOR.max_attempts as u8;
}

/// Eligibility for an SFF retry on the current regular presence sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SffRetryContext<'a> {
    /// The current insertion is present.
    pub present: bool,
    /// A class is already bound.
    pub bound: bool,
    /// Regular probing is active.
    pub probe_active: bool,
    /// The class-detect-failure status is active.
    pub class_detect_fail: bool,
    /// A live CDB operation defers optional reads.
    pub cdb_deferred: bool,
    /// A write fence prevents optional reads.
    pub write_fenced: bool,
    /// The module's domain is busy.
    pub domain_busy: bool,
    /// Configured plug-in name, if any. Only an exact match permits a retry.
    pub class_override: Option<&'a str>,
}

/// Result of the matching SFF plug-in's retry probe, not its bind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SffRetryProbeOutcome {
    /// A transport/read error; keep the ID armed within the remaining budget.
    ReadError,
    /// The probe read a readable mismatch; disarm this retry.
    ReadableMismatch,
    /// The plug-in accepted the identifier; disarm before attempting bind.
    Matched,
}

/// A caller-supplied SFF retry lifecycle event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SffRetryEvent<'a> {
    /// Initial class detection completed.
    DetectionFinished {
        /// Byte zero latched by presence detection.
        ident: u8,
        /// The module is already bound.
        bound: bool,
        /// Family of the SFF plug-in whose probe failed with a read error,
        /// only if no class claimed the module. `None` for other outcomes,
        /// including a readable mismatch or a successful probe followed by
        /// a failed bind.
        unclaimed_read_error: Option<Family>,
    },
    /// Byte zero obtained on a regular in-band sample or within the existing
    /// out-of-band read budget. This event does not schedule sampling.
    PresenceSample {
        /// Identifier read on this sample.
        ident: u8,
        /// Current eligibility to run the matching probe.
        context: SffRetryContext<'a>,
    },
    /// The probe requested by this step finished for the current insertion.
    ProbeFinished {
        /// The ID on which the retry was authorized, not the probe's new read.
        ident: u8,
        /// The matching plug-in's result.
        outcome: SffRetryProbeOutcome,
    },
    /// Removal or replacement retired the insertion's retry state.
    RemovedOrReplaced,
}

/// An effect for the caller to execute; the library does not probe or bind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SffRetryDecision {
    /// Retry only the matching SFF plug-in's normal compatibility probe.
    Probe(Family),
    /// Try binding the matching SFF class. Only successful recovery reports
    /// a status change, never another INSERT. Bind failure does not re-arm.
    BindAndReportStatusChangeOnSuccess(Family),
}

/// Reduce the SFF identifier retry rules from kmod `55004abc`.
///
/// The caller supplies regular presence samples and serializes detection for
/// the current insertion. Apply the returned attempt count only when starting
/// the probe (after obtaining admission and finding the plug-in). Revalidate
/// insertion identity and bind eligibility before applying a completed probe;
/// stale results do not belong to the current insertion. Neither CMIS history
/// nor poll cadence/budget is part of this step.
pub fn sff_retry_step(
    mut history: SffRetryHistory,
    event: SffRetryEvent<'_>,
) -> (SffRetryHistory, Option<SffRetryDecision>) {
    use SffRetryEvent::*;

    let decision = match event {
        DetectionFinished {
            ident,
            bound,
            unclaimed_read_error,
        } => {
            history.retry_id = sff_retry_plugin(ident)
                .filter(|&(family, _)| !bound && unclaimed_read_error == Some(family))
                .map(|_| ident);
            None
        }
        PresenceSample { ident, context }
            if history.retry_id == Some(ident)
                && history.attempts < SffRetryHistory::MAX_ATTEMPTS
                && context.present
                && !context.bound
                && context.probe_active
                && context.class_detect_fail
                && !context.cdb_deferred
                && !context.write_fenced
                && !context.domain_busy =>
        {
            sff_retry_plugin(ident)
                .filter(|&(_, name)| context.class_override.is_none_or(|class| class == name))
                .map(|(family, _)| {
                    history.attempts += 1;
                    SffRetryDecision::Probe(family)
                })
        }
        ProbeFinished { ident, outcome }
            if history.retry_id == Some(ident) && history.attempts != 0 =>
        {
            match outcome {
                SffRetryProbeOutcome::ReadError => None,
                SffRetryProbeOutcome::ReadableMismatch => {
                    history.retry_id = None;
                    None
                }
                SffRetryProbeOutcome::Matched => {
                    history.retry_id = None;
                    sff_retry_plugin(ident).map(|(family, _)| {
                        SffRetryDecision::BindAndReportStatusChangeOnSuccess(family)
                    })
                }
            }
        }
        RemovedOrReplaced => return (SffRetryHistory::default(), None),
        _ => None,
    };
    (history, decision)
}

fn sff_retry_plugin(ident: u8) -> Option<(Family, &'static str)> {
    // This is the subset claimed by the retryable plug-ins at kmod
    // 55004abc, not general identifier routing. Assignments: SFF-8024
    // identifier-values.yaml:24,64,80 (SFP, QSFP+, QSFP28 respectively).
    match ident {
        0x03 => Some((Family::Sff8472, "sff-8472")),
        0x0d | 0x11 => Some((Family::Sff8636, "sff-8636")),
        _ => None,
    }
}

/// The write-cycle guard window (donor 50 ms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteCyclePolicy {
    /// How long after a completed write the module is treated as still in
    /// its write cycle, during which a new write must wait.
    pub guard: MonoDuration,
}

impl WriteCyclePolicy {
    /// Donor policy: 50 ms after a completed write.
    pub const DONOR: WriteCyclePolicy = WriteCyclePolicy {
        guard: MonoDuration(50_000_000),
    };
}

/// Whether `now` still falls inside the write-cycle guard of the write
/// that completed at `last_write_completed`. Pure time comparison; the
/// caller owns the clock and the recorded completion time. A `now` before
/// the completion is a caller error reported as in-cycle (fail closed).
pub fn in_write_cycle(
    last_write_completed: MonoTime,
    now: MonoTime,
    policy: WriteCyclePolicy,
) -> bool {
    now.0.saturating_sub(last_write_completed.0) < policy.guard.0
}

/// The probe cadence (donor up to 200 ms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbePolicy {
    /// Minimum time between two presence probes.
    pub interval: MonoDuration,
}

impl ProbePolicy {
    /// Donor policy: at most 200 ms between probes.
    pub const DONOR: ProbePolicy = ProbePolicy {
        interval: MonoDuration(200_000_000),
    };
}

/// Whether a new presence probe is due: the time since the last probe has
/// reached the policy interval. Pure comparison; the caller owns the
/// schedule.
pub fn probe_due(since_last_probe: MonoDuration, policy: ProbePolicy) -> bool {
    since_last_probe.0 >= policy.interval.0
}

/// Upper bound on the geometric-backoff shift applied to an absent cage's
/// probe interval (`base << 16` dwarfs any practical absent cap).
pub const PROBE_BACKOFF_SHIFT_MAX: u32 = 16;

/// Policy for adaptive present-cage and absent-cage presence-probe cadence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeCadencePolicy {
    /// Operator base interval between probes.
    pub base: MonoDuration,
    /// Hard detection-latency ceiling for a present or transitional cage.
    pub ceiling: MonoDuration,
    /// Maximum interval for an absent cage's geometric backoff; zero disables backoff.
    pub absent_cap: MonoDuration,
}

/// Compute the next presence-probe delay from supplied cadence facts.
///
/// Pure function with no clocks or I/O:
/// - Absent cage (`consecutive_absent > 0`): geometric backoff
///   `base << min(consecutive_absent, PROBE_BACKOFF_SHIFT_MAX)` capped at
///   `absent_cap` and floored at `base` (so `absent_cap == 0` disables backoff
///   and returns `base`).
/// - Present or transitional cage (`consecutive_absent == 0`): `ceiling` when
///   `busy`, `base` when idle, bounded below by `base` and above by `ceiling`
///   so the hard detection-latency ceiling wins even if `base > ceiling`.
pub fn probe_next_interval(
    policy: ProbeCadencePolicy,
    consecutive_absent: u32,
    busy: bool,
) -> MonoDuration {
    let base = policy.base.0;
    if consecutive_absent > 0 {
        let shift = consecutive_absent.min(PROBE_BACKOFF_SHIFT_MAX);
        let grown = u128::from(base) << shift;
        let capped = grown.min(u128::from(policy.absent_cap.0)) as u64;
        return MonoDuration(capped.max(base));
    }
    let iv = if busy { policy.ceiling.0 } else { base };
    MonoDuration(iv.max(base).min(policy.ceiling.0))
}

/// Shared implementation details for the SFF readiness reducers. The
/// adapters own their public states, errors, and register interpretations.
#[doc(hidden)]
pub mod sff_readiness {
    use super::super::{
        generation_valid, CacheEpoch, Freshness, ModuleGeneration, ObservationStamp,
    };
    use super::{MonoDuration, MonoTime};
    use crate::rev::{Family, Rev};

    pub enum Refusal {
        UnsupportedRevision(Rev),
        InvalidPolicy,
        TimeOverflow,
        ReversedTime,
        StaleObservation,
    }

    pub fn validate_revision(revision: Rev, family: Family) -> Result<(), Refusal> {
        if !Rev::known_for(family).contains(&revision) {
            return Err(Refusal::UnsupportedRevision(revision));
        }
        Ok(())
    }

    pub fn validate_policy(interval: MonoDuration, span: MonoDuration) -> Result<(), Refusal> {
        if interval.0 == 0 || interval > span {
            return Err(Refusal::InvalidPolicy);
        }
        Ok(())
    }

    pub fn deadline(started_at: MonoTime, span: MonoDuration) -> Result<MonoTime, Refusal> {
        started_at
            .checked_add(span)
            .map_err(|_| Refusal::TimeOverflow)
    }

    // The validity anchor is caller-owned; no live state is kept here.
    pub struct Window {
        pub generation: ModuleGeneration,
        pub epoch: CacheEpoch,
        pub started_at: MonoTime,
        pub deadline: MonoTime,
    }

    pub enum ObservationGate {
        Observe,
        BridgeLost,
        Expired,
    }

    impl Window {
        // A terminal decision replays without resolving a read or looking at
        // newly supplied observations, but still rejects reversed time.
        pub fn replay<D>(&self, now: MonoTime, terminal: Option<D>) -> Result<Option<D>, Refusal> {
            now.checked_duration_since(self.started_at)
                .map_err(|_| Refusal::ReversedTime)?;
            Ok(terminal)
        }

        pub fn gate_observation(
            &self,
            now: MonoTime,
            stamp: Option<&ObservationStamp>,
            bridge_lost: bool,
        ) -> Result<ObservationGate, Refusal> {
            if let Some(stamp) = stamp {
                stamp
                    .completed_at
                    .checked_duration_since(stamp.started_at)
                    .map_err(|_| Refusal::ReversedTime)?;
                if !generation_valid(stamp.generation, stamp.epoch, self.generation, self.epoch)
                    || stamp.freshness != Freshness::Fresh
                    || stamp.started_at < self.started_at
                    || stamp.completed_at > now
                {
                    return Err(Refusal::StaleObservation);
                }
            }
            // A valid bridge-loss report takes precedence over expiry.
            Ok(if bridge_lost {
                ObservationGate::BridgeLost
            } else if now > self.deadline {
                ObservationGate::Expired
            } else {
                ObservationGate::Observe
            })
        }

        // An observation at the deadline can still be Ready, but it cannot
        // schedule another poll. A late observation is never decoded above.
        pub fn next_poll(
            &self,
            now: MonoTime,
            interval: MonoDuration,
        ) -> Result<Option<MonoTime>, Refusal> {
            if now >= self.deadline {
                return Ok(None);
            }
            Ok(Some(deadline(now, interval)?.min(self.deadline)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presence_debounces_at_donor_thresholds() {
        let policy = PresencePolicy::DONOR;
        let (h1, v1) = presence_step(PresenceHistory::default(), PresenceSample::Present, policy);
        assert_eq!(v1, PresenceVerdict::Unchanged);
        let (h2, v2) = presence_step(h1, PresenceSample::Present, policy);
        assert_eq!(v2, PresenceVerdict::Present);
        // A later Present sample stays Present.
        let (_, v3) = presence_step(h2, PresenceSample::Present, policy);
        assert_eq!(v3, PresenceVerdict::Present);
        // One Absent sample clears the streak: two more needed for Absent.
        let (h4, _) = presence_step(h2, PresenceSample::Absent, policy);
        let (h5, v5) = presence_step(h4, PresenceSample::Absent, policy);
        assert_eq!(v5, PresenceVerdict::Unchanged);
        let (_, v6) = presence_step(h5, PresenceSample::Absent, policy);
        assert_eq!(v6, PresenceVerdict::Absent);
    }

    #[test]
    fn uncountable_and_unavailable_samples_hold_state() {
        for sample in [PresenceSample::Uncountable, PresenceSample::Unavailable] {
            let history = PresenceHistory {
                present_streak: 1,
                absent_streak: 2,
            };
            let (next, verdict) = presence_step(history, sample, PresencePolicy::DONOR);
            assert_eq!(next, history, "{sample:?} must not move counters");
            assert_eq!(verdict, PresenceVerdict::Unchanged);
        }
    }

    #[test]
    fn reclassify_needs_two_stable_examinations_every_50_cycles() {
        let policy = ReclassifyPolicy::DONOR;
        let mut history = ReclassifyHistory::default();
        let mut readies = 0;
        for cycle in 0..100 {
            let (next, decision) = reclassify_step(history, true, policy);
            // Examinations happen exactly on multiples of 50.
            let is_exam = (cycle + 1) % 50 == 0;
            assert_eq!(next.cycles, if is_exam { 0 } else { (cycle + 1) % 50 });
            if matches!(decision, ReclassifyDecision::Ready) {
                readies += 1;
            }
            history = next;
        }
        // Two examinations happen (cycle 50 and cycle 100), both stable:
        // Ready fires on the second (stable streak 2) and resets history.
        assert_eq!(readies, 1);
        assert_eq!(history, ReclassifyHistory::default());
    }

    #[test]
    fn reclassify_exhausts_its_attempt_budget() {
        let policy = ReclassifyPolicy::DONOR;
        let mut history = ReclassifyHistory::default();
        let mut exhausted = 0;
        for _ in 0..200 {
            let (next, decision) = reclassify_step(history, false, policy);
            if matches!(decision, ReclassifyDecision::BudgetExhausted) {
                exhausted += 1;
            }
            history = next;
        }
        // Four examinations in 200 cycles; the fourth consumes the last
        // attempt (4 > 3) and every later one stays refused.
        assert_eq!(exhausted, 1);
        assert_eq!(history.attempts, 4);
        assert_eq!(history.stable, 0);
    }

    #[test]
    fn an_unstable_examination_resets_the_stable_streak() {
        let policy = ReclassifyPolicy::DONOR;
        let mut history = ReclassifyHistory::default();
        for _ in 0..50 {
            let (next, _) = reclassify_step(history, true, policy);
            history = next;
        }
        assert_eq!(history.stable, 1);
        for _ in 0..50 {
            let (next, _) = reclassify_step(history, false, policy);
            history = next;
        }
        assert_eq!(history.stable, 0);
        assert_eq!(history.attempts, 1);
    }

    #[test]
    fn write_cycle_guard_covers_50ms() {
        let completed = MonoTime(1_000_000);
        assert!(in_write_cycle(
            completed,
            MonoTime(1_000_000),
            WriteCyclePolicy::DONOR
        ));
        assert!(in_write_cycle(
            completed,
            MonoTime(1_000_000 + 49_999_999),
            WriteCyclePolicy::DONOR
        ));
        assert!(!in_write_cycle(
            completed,
            MonoTime(1_000_000 + 50_000_000),
            WriteCyclePolicy::DONOR
        ));
        // Reversed supplied times fail closed as in-cycle.
        assert!(in_write_cycle(
            completed,
            MonoTime(999_999),
            WriteCyclePolicy::DONOR
        ));
    }

    #[test]
    fn probe_is_due_at_the_policy_interval() {
        assert!(!probe_due(MonoDuration(199_999_999), ProbePolicy::DONOR));
        assert!(probe_due(MonoDuration(200_000_000), ProbePolicy::DONOR));
        assert!(probe_due(MonoDuration(1_000_000_000), ProbePolicy::DONOR));
    }

    #[test]
    fn probe_next_interval_matches_present_cadence_and_absent_backoff() {
        let ms = |n: u64| MonoDuration(n * 1_000_000);
        let policy = ProbeCadencePolicy {
            base: ms(100),
            ceiling: ms(200),
            absent_cap: ms(500),
        };
        assert_eq!(probe_next_interval(policy, 0, false), ms(100));
        assert_eq!(probe_next_interval(policy, 0, true), ms(200));
        assert_eq!(probe_next_interval(policy, 1, false), ms(200));
        assert_eq!(probe_next_interval(policy, 2, false), ms(400));
        assert_eq!(probe_next_interval(policy, 3, false), ms(500));
        assert_eq!(probe_next_interval(policy, u32::MAX, true), ms(500));

        // Zero absent_cap disables backoff and collapses to base.
        let disabled = ProbeCadencePolicy {
            absent_cap: MonoDuration(0),
            ..policy
        };
        assert_eq!(probe_next_interval(disabled, 4, false), ms(100));

        // Ceiling wins even when base exceeds ceiling on a present cage.
        let clamped = ProbeCadencePolicy {
            base: ms(300),
            ceiling: ms(200),
            absent_cap: ms(800),
        };
        assert_eq!(probe_next_interval(clamped, 0, false), ms(200));
        assert_eq!(probe_next_interval(clamped, 0, true), ms(200));
    }
}
