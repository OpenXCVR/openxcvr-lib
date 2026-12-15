//! Pure lifecycle parity with kmod 55004abc: recovery from a
//! matching SFF probe's identifier read failure, not a second insertion.
use openxcvr::core::{
    rev::Family,
    types::management::lifecycle::{
        reclassify_step, sff_retry_step, ReclassifyDecision, ReclassifyHistory, ReclassifyPolicy,
        SffRetryContext, SffRetryDecision, SffRetryEvent, SffRetryHistory, SffRetryProbeOutcome,
    },
};
use Family::{Sff8472, Sff8636};
use SffRetryDecision::{BindAndReportStatusChangeOnSuccess, Probe};
use SffRetryEvent::{DetectionFinished, PresenceSample, ProbeFinished, RemovedOrReplaced};
use SffRetryProbeOutcome::{Matched, ReadError, ReadableMismatch};

const READY: SffRetryContext<'static> = SffRetryContext {
    present: true,
    bound: false,
    probe_active: true,
    class_detect_fail: true,
    cdb_deferred: false,
    write_fenced: false,
    domain_busy: false,
    class_override: None,
};

fn arm(ident: u8, family: Family) -> SffRetryHistory {
    let (history, decision) = sff_retry_step(
        SffRetryHistory::default(),
        DetectionFinished {
            ident,
            bound: false,
            unclaimed_read_error: Some(family),
        },
    );
    assert_eq!(
        history,
        SffRetryHistory {
            retry_id: Some(ident),
            attempts: 0
        }
    );
    assert_eq!(decision, None);
    history
}

#[test]
fn sff_retry_recovers_inband_sfp_and_pin_detected_qsfp() {
    // Both the regular in-band ID and the existing OOB pin-path ID sample
    // feed the same step. No edge or additional poll is requested.
    for (ident, family, override_name) in [
        (0x03, Sff8472, None),
        (0x0d, Sff8636, Some("sff-8636")),
        (0x11, Sff8636, None),
    ] {
        let history = arm(ident, family);
        let context = SffRetryContext {
            class_override: override_name,
            ..READY
        };
        let (history, decision) = sff_retry_step(history, PresenceSample { ident, context });
        assert_eq!(decision, Some(Probe(family)));
        assert_eq!(history.attempts, 1);
        let (history, decision) = sff_retry_step(
            history,
            ProbeFinished {
                ident,
                outcome: Matched,
            },
        );
        assert_eq!(decision, Some(BindAndReportStatusChangeOnSuccess(family)));
        assert_eq!(
            history,
            SffRetryHistory {
                retry_id: None,
                attempts: 1
            }
        );
        // If the bind fails, the still-unbound port keeps CLASS_DETECT_FAIL;
        // the retry ID was already cleared and there is no probe to replay.
        assert_eq!(
            sff_retry_step(history, PresenceSample { ident, context }),
            (history, None)
        );
    }
}

#[test]
fn sff_retry_arms_only_for_unclaimed_matching_probe_read_error() {
    let empty = SffRetryHistory::default();
    for ident in 0..=u8::MAX {
        for family in [Sff8472, Sff8636, Family::Cmis] {
            let (history, decision) = sff_retry_step(
                empty,
                DetectionFinished {
                    ident,
                    bound: false,
                    unclaimed_read_error: Some(family),
                },
            );
            let expected = matches!((ident, family), (0x03, Sff8472) | (0x0d | 0x11, Sff8636));
            assert_eq!(
                history.retry_id,
                expected.then_some(ident),
                "{ident:#04x}, {family:?}"
            );
            assert_eq!(history.attempts, 0);
            assert_eq!(decision, None);
        }
    }
    for (bound, unclaimed_read_error) in [(true, Some(Sff8472)), (false, None)] {
        // Already bound, or no qualifying error (readable mismatch,
        // another class claimed it, or a probe succeeded but bind failed).
        assert_eq!(
            sff_retry_step(
                empty,
                DetectionFinished {
                    ident: 0x03,
                    bound,
                    unclaimed_read_error,
                }
            ),
            (empty, None)
        );
    }
}

#[test]
fn sff_retry_readable_mismatch_disarms_but_different_presence_id_does_not() {
    let ident = 0x11;
    let history = arm(ident, Sff8636);
    assert_eq!(
        sff_retry_step(
            history,
            PresenceSample {
                ident: 0x0d,
                context: READY
            }
        ),
        (history, None)
    );
    let (history, decision) = sff_retry_step(
        history,
        PresenceSample {
            ident,
            context: READY,
        },
    );
    assert_eq!(decision, Some(Probe(Sff8636)));
    let (history, decision) = sff_retry_step(
        history,
        ProbeFinished {
            ident,
            outcome: ReadableMismatch,
        },
    );
    assert_eq!(
        history,
        SffRetryHistory {
            retry_id: None,
            attempts: 1
        }
    );
    assert_eq!(decision, None);
    assert_eq!(
        sff_retry_step(
            history,
            PresenceSample {
                ident,
                context: READY
            }
        ),
        (history, None)
    );
}

#[test]
fn sff_retry_presence_gates_do_not_spend_attempts() {
    let ident = 0x03;
    let history = arm(ident, Sff8472);
    for context in [
        SffRetryContext {
            cdb_deferred: true,
            ..READY
        },
        SffRetryContext {
            write_fenced: true,
            ..READY
        },
        SffRetryContext {
            domain_busy: true,
            ..READY
        },
        SffRetryContext {
            present: false,
            ..READY
        },
        SffRetryContext {
            bound: true,
            ..READY
        },
        SffRetryContext {
            probe_active: false,
            ..READY
        },
        SffRetryContext {
            class_detect_fail: false,
            ..READY
        },
        SffRetryContext {
            class_override: Some("sff-8636"),
            ..READY
        },
        SffRetryContext {
            class_override: Some("custom"),
            ..READY
        },
    ] {
        assert_eq!(
            sff_retry_step(history, PresenceSample { ident, context }),
            (history, None),
            "{context:?}"
        );
    }
    let (history, decision) = sff_retry_step(
        history,
        PresenceSample {
            ident,
            context: READY,
        },
    );
    assert_eq!(decision, Some(Probe(Sff8472)));
    assert_eq!(history.attempts, 1);
}

#[test]
fn sff_retry_exhausts_three_attempts_independently_of_cmis_and_resets_on_replacement() {
    let policy = ReclassifyPolicy::DONOR;
    let mut cmis = ReclassifyHistory::default();
    for _ in 0..policy.check_interval * policy.max_attempts {
        cmis = reclassify_step(cmis, false, policy).0;
    }
    assert_eq!(cmis.attempts, policy.max_attempts);
    assert_eq!(SffRetryHistory::MAX_ATTEMPTS, 3);
    assert_eq!(
        u32::from(SffRetryHistory::MAX_ATTEMPTS),
        policy.max_attempts
    );

    let ident = 0x0d;
    let mut history = arm(ident, Sff8636);
    let sample = PresenceSample {
        ident,
        context: READY,
    };
    for attempt in 1..=3 {
        let (next, decision) = sff_retry_step(history, sample);
        assert_eq!(decision, Some(Probe(Sff8636)));
        let (next, decision) = sff_retry_step(
            next,
            ProbeFinished {
                ident,
                outcome: ReadError,
            },
        );
        assert_eq!(decision, None);
        assert_eq!(
            next,
            SffRetryHistory {
                retry_id: Some(ident),
                attempts: attempt
            }
        );
        history = next;
    }
    assert_eq!(sff_retry_step(history, sample), (history, None));
    let mut cmis_decision = ReclassifyDecision::Continue;
    for _ in 0..policy.check_interval * policy.stable_needed {
        (cmis, cmis_decision) = reclassify_step(cmis, true, policy);
    }
    assert_eq!(cmis_decision, ReclassifyDecision::Ready);

    let (reset, decision) = sff_retry_step(history, RemovedOrReplaced);
    assert_eq!((reset, decision), (SffRetryHistory::default(), None));
    assert_eq!(sff_retry_step(reset, sample), (reset, None));
    let (armed, _) = sff_retry_step(
        reset,
        DetectionFinished {
            ident,
            bound: false,
            unclaimed_read_error: Some(Sff8636),
        },
    );
    assert_eq!(sff_retry_step(armed, sample).1, Some(Probe(Sff8636)));
}
