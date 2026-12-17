// SPDX-License-Identifier: MIT
use openxcvr_core::{access::*, types::management::ReadEffect};

const READ: &[&str] = &[
    "list_modules",
    "get_status",
    "get_identity",
    "get_capabilities",
    "wait_manageable",
    "subscribe_events",
    "get_operation",
    "get_monitoring_status",
    "get_audit",
];
const OPERATE: &[&str] = &[
    "observe_basic",
    "observe_fields",
    "observe_applications",
    "read_raw",
    "read_raw_vec",
    "set_power",
    "set_lowpower_hold",
    "request_low_power",
    "release_low_power",
    "reset",
    "select_application",
    "run_cdb",
    "cancel_operation",
];
const ADMIN: &[&str] = &["declare_boundary", "set_monitoring_policy"];
const WRITE: &[&str] = &[
    "program_fields",
    "password_entry",
    "write_raw",
    "write_memory",
];
const INSUFFICIENT: AccessDecisionV2 = AccessDecisionV2::Refuse(AccessRefusal::FactsInsufficient);
const NOT_ALLOWED: AccessDecisionV2 = AccessDecisionV2::Refuse(AccessRefusal::PrincipalNotAllowed);

// Cross all eight allow-list combinations, both principal states, and four
// independent write-group sets (including unrelated membership).
fn peers() -> impl Iterator<Item = (AccessFactsV2, u8, bool)> {
    (0u8..8).flat_map(|listed| {
        [false, true].into_iter().flat_map(move |resolved| {
            [
                &[][..],
                &["other"][..],
                &["vendor_programming"][..],
                &["other", "vendor_programming"][..],
            ]
            .into_iter()
            .map(move |groups| {
                (
                    AccessFactsV2 {
                        principal: resolved.then(|| AccessPrincipal {
                            user: "bench".into(),
                            group: "bench".into(),
                        }),
                        read_allowed: listed & 1 != 0,
                        operate_allowed: listed & 2 != 0,
                        admin_allowed: listed & 4 != 0,
                        write_groups: groups.iter().map(|&group| group.into()).collect(),
                    },
                    // The highest listed level determines all lower levels.
                    [0, 1, 2, 2, 3, 3, 3, 3][usize::from(listed)],
                    groups.contains(&"vendor_programming"),
                )
            })
        })
    })
}

#[test]
fn v2_fixed_operation_matrix() {
    let unrelated_plan = AccessPlanFacts {
        cache_only: true,
        passive_transfer: true,
        exact_raw: true,
        clear_on_read: true,
    };
    for (facts, level, vendor_member) in peers() {
        for (names, required, grant) in [
            (READ, 1, AccessDecisionV2::ReadOnly),
            (
                OPERATE,
                2,
                AccessDecisionV2::Operate {
                    exact_raw: false,
                    clear_on_read: false,
                },
            ),
            (ADMIN, 3, AccessDecisionV2::Admin),
            (
                WRITE,
                2,
                AccessDecisionV2::Write {
                    group: "vendor_programming",
                    read_effect: ReadEffect::Unknown,
                },
            ),
        ] {
            let expected = if facts.principal.is_none() {
                INSUFFICIENT
            } else if level < required {
                NOT_ALLOWED
            } else if matches!(grant, AccessDecisionV2::Write { .. }) && !vendor_member {
                AccessDecisionV2::Refuse(AccessRefusal::WriteGroupNotAllowed)
            } else {
                grant
            };
            for operation in names {
                for plan in [None, Some(&unrelated_plan)] {
                    assert_eq!(
                        evaluate_access_v2(&facts, operation, plan),
                        expected,
                        "{operation}, {facts:?}, {plan:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn v2_observe_plan_matrix() {
    for (facts, level, _) in peers() {
        assert_eq!(evaluate_access_v2(&facts, "observe", None), INSUFFICIENT);
        for flags in 0..16 {
            let plan = AccessPlanFacts {
                cache_only: flags & 1 != 0,
                passive_transfer: flags & 2 != 0,
                exact_raw: flags & 4 != 0,
                clear_on_read: flags & 8 != 0,
            };
            let expected = match (facts.principal.is_some(), level, flags) {
                (false, _, _) => INSUFFICIENT,
                (true, 1.., 1) => AccessDecisionV2::ReadOnly,
                (true, 2.., _) => AccessDecisionV2::Operate {
                    exact_raw: plan.exact_raw,
                    clear_on_read: plan.clear_on_read,
                },
                _ => NOT_ALLOWED,
            };
            assert_eq!(
                evaluate_access_v2(&facts, "observe", Some(&plan)),
                expected,
                "{facts:?}, {plan:?}"
            );
        }
    }
}

#[test]
fn v2_unknown_names_are_refused_before_peer_facts() {
    for (facts, _, _) in peers() {
        for operation in ["", "hello", "Observe", "subscribe_events ", "write"] {
            assert_eq!(
                evaluate_access_v2(&facts, operation, None),
                AccessDecisionV2::Refuse(AccessRefusal::OperationNotDelivered),
                "{operation:?}, {facts:?}"
            );
        }
    }
}

#[test]
fn v1_delivered_inventory_and_grants_are_unchanged() {
    let all: [&str; 9] = delivered::ALL;
    assert_eq!(
        all,
        [
            "list_modules",
            "get_status",
            "get_identity",
            "get_capabilities",
            "observe",
            "get_operation",
            "get_audit",
            "write_memory",
            "program_fields",
        ]
    );
    let facts = AccessFacts {
        uid: 1000,
        gid: 1000,
        principal: Some(AccessPrincipal {
            user: "bench".into(),
            group: "bench".into(),
        }),
        read_allowed: true,
        write_groups: vec!["vendor_programming".into()],
    };
    assert_eq!(evaluate_access(&facts, "observe"), AccessDecision::ReadOnly);
    for operation in READ.iter().chain(OPERATE).chain(ADMIN).chain(WRITE) {
        let expected = match *operation {
            "subscribe_events" => AccessDecision::ReadOnly,
            "program_fields" | "password_entry" | "write_memory" => AccessDecision::Write {
                group: "vendor_programming",
                read_effect: ReadEffect::Unknown,
            },
            name if all.contains(&name) => AccessDecision::ReadOnly,
            _ => AccessDecision::Refuse(AccessRefusal::OperationNotDelivered),
        };
        assert_eq!(evaluate_access(&facts, operation), expected, "{operation}");
    }
}
