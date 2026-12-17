//! Language-neutral lowered state-machine IR (`LoweredFsm`).
//!
//! Owns all semantic resolution and cross-validation between a
//! [`StateMachineSchema`] and its `openxcvr.enum.v2` state registry once for
//! every target backend (Rust, C, and any future emitter):
//!
//! - `state_enum` registry lookup and `enum_value` single-entry parity check
//! - machine-space detection (`has_unreported` for v2 `reported: false` states)
//! - duplicate state declaration check
//! - covered CMIS catalog revision resolution (`Rev::CMIS_ALL`)
//! - per-revision state, transition, terminal-exit, and timeout lowering with
//!   dangling-state and revision-window consistency checks
//! - `host_policy` constant extraction
//!
//! Strictly DAG-clean: depends only on `crate::ir::*`, never on `emitters`.

use std::collections::BTreeMap;

use crate::ir::enums::{EntryValue, EnumSchema};
use crate::ir::state_machines::{
    Guard, HostPolicyKey, RevRange, SideEffect, StateClass, StateEncoding, StateMachineFormat,
    StateMachineSchema, TerminalExit, TimeoutSource, Trigger,
};
use crate::ir::version::Rev;

/// A state machine fully validated and lowered across its covered revisions.
#[derive(Debug, Clone)]
pub struct LoweredFsm {
    pub id: String,
    pub format: StateMachineFormat,
    pub title: Option<String>,
    /// The `id` of the `openxcvr.enum.v2` registry carrying reported states.
    pub state_enum_id: String,
    /// True when at least one state is unreported (`reported: false`), so
    /// emitters must emit a machine-space enum covering all states.
    pub has_unreported: bool,
    /// All declared states in schema order; indices are stable state handles.
    pub states: Vec<LoweredState>,
    /// Recorded host-policy constants, in canonical order (`poll_cadence`, then
    /// `readiness_backstop`).
    pub host_policy: Vec<LoweredHostPolicyEntry>,
    /// Covered catalog revisions and their lowered tables, in catalog order.
    pub revisions: Vec<LoweredFsmRev>,
}

/// One declared state lowered against the state enum registry.
#[derive(Debug, Clone)]
pub struct LoweredState {
    pub index: usize,
    /// Schema state name (e.g. `ModuleReady`, `MgmtInit`).
    pub name: String,
    /// For reported states, the matching `openxcvr.enum.v2` entry's raw name;
    /// `None` for unreported states.
    pub registry_entry_name: Option<String>,
    /// For reported states, the register encoding value; `None` for unreported.
    pub reported_value: Option<u64>,
    pub class: Option<StateClass>,
    pub invariants: Vec<String>,
    pub revs: RevRange,
}

impl LoweredState {
    pub fn is_reported(&self) -> bool {
        self.reported_value.is_some()
    }
}

/// One lowered `host_policy` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredHostPolicyEntry {
    pub key: HostPolicyKey,
    pub key_name: &'static str,
    pub description: String,
    pub value_ms: u64,
}

/// Lowered behaviour table for one covered CMIS catalog revision.
#[derive(Debug, Clone)]
pub struct LoweredFsmRev {
    pub rev: Rev,
    pub major: u8,
    pub minor: u8,
    pub rev_byte_cmis: u8,
    /// Uppercase revision suffix (e.g. `"5_3"`).
    pub rev_suffix: String,
    /// Index into [`LoweredFsm::states`] for the initial state at this revision.
    pub initial_state: usize,
    /// Indices into [`LoweredFsm::states`] present in this revision, in schema order.
    pub states: Vec<usize>,
    /// Transitions present in this revision, in schema order.
    pub transitions: Vec<LoweredTransition>,
    /// Terminal exits whose state is present in this revision, in schema order.
    pub terminal_exits: Vec<LoweredTerminalExit>,
    /// Timeouts active in this revision, in `(state, timeout)` schema order.
    pub timeouts: Vec<LoweredTimeout>,
}

/// One lowered transition edge with validated state indices.
#[derive(Debug, Clone)]
pub struct LoweredTransition {
    pub id: String,
    pub from: usize,
    pub to: usize,
    pub trigger: Trigger,
    pub guards: Vec<Guard>,
    pub side_effects: Vec<SideEffect>,
}

/// One lowered terminal-exit record with a validated state index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoweredTerminalExit {
    pub state: usize,
    pub exit: TerminalExit,
}

/// One lowered state timeout with validated state and optional expiry indices.
#[derive(Debug, Clone)]
pub struct LoweredTimeout {
    pub state: usize,
    pub source: TimeoutSource,
    pub on_expiry: Option<usize>,
}

/// Validate and lower a [`StateMachineSchema`] against collected enum schemas
/// into a language-neutral [`LoweredFsm`].
pub fn lower_state_machine(
    schema: &StateMachineSchema,
    enum_schemas: &[EnumSchema],
) -> anyhow::Result<LoweredFsm> {
    let enum_id = schema.state_enum.as_ref().ok_or_else(|| {
        anyhow::anyhow!(
            "state machine {}: declares no state_enum; a machine must name the \
             openxcvr.enum.v2 registry carrying its reported states",
            schema.id
        )
    })?;
    let enum_schema = enum_schemas
        .iter()
        .find(|e| &e.id == enum_id)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "state machine {}: names state enum {enum_id}, which is not among \
                 the collected enum schemas",
                schema.id
            )
        })?;

    let has_unreported = schema
        .states
        .iter()
        .any(|s| matches!(s.encoding, StateEncoding::Unreported));

    let mut states = Vec::with_capacity(schema.states.len());
    let mut state_index_by_name = BTreeMap::<String, usize>::new();

    for (index, state) in schema.states.iter().enumerate() {
        let (registry_entry_name, reported_value) = match &state.encoding {
            StateEncoding::Reported { value, .. } => {
                let entry = enum_schema
                    .entries
                    .iter()
                    .find(|e| matches!(e.value, EntryValue::Single(v) if v == *value))
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "state machine {}: state {} reports enum_value {value:#x}, but enum \
                             registry {} has no single entry with that value",
                            schema.id,
                            state.name,
                            enum_schema.id
                        )
                    })?;
                (Some(entry.name.clone()), Some(*value))
            }
            StateEncoding::Unreported => (None, None),
        };

        if state_index_by_name
            .insert(state.name.clone(), index)
            .is_some()
        {
            anyhow::bail!(
                "state machine {}: duplicate state name {}",
                schema.id,
                state.name
            );
        }

        states.push(LoweredState {
            index,
            name: state.name.clone(),
            registry_entry_name,
            reported_value,
            class: state.class,
            invariants: state.invariants.clone(),
            revs: state.revs,
        });
    }

    let covered_revs: Vec<Rev> = schema.covered_revs().collect();
    anyhow::ensure!(
        !covered_revs.is_empty(),
        "state machine {}: covers no catalog revision",
        schema.id
    );

    let host_policy = lower_host_policy(schema);

    let mut revisions = Vec::with_capacity(covered_revs.len());
    for rev in covered_revs {
        let initial_state = resolve_state_in_rev(
            &schema.id,
            &states,
            &state_index_by_name,
            &schema.initial_state,
            rev,
            "initial state",
        )?;

        let rev_states: Vec<usize> = states
            .iter()
            .filter(|s| schema.revs.contains(rev) && s.revs.contains(rev))
            .map(|s| s.index)
            .collect();

        let mut transitions = Vec::new();
        for transition in schema.transitions_in(rev) {
            let from = resolve_declared_state(&schema.id, &state_index_by_name, &transition.from)?;
            let to = resolve_declared_state(&schema.id, &state_index_by_name, &transition.to)?;
            transitions.push(LoweredTransition {
                id: transition.label(),
                from,
                to,
                trigger: transition.trigger.clone(),
                guards: transition.guards.clone(),
                side_effects: transition.side_effects.clone(),
            });
        }

        let mut terminal_exits = Vec::new();
        for terminal in &schema.terminal_states {
            let state_idx = *state_index_by_name.get(&terminal.state).ok_or_else(|| {
                anyhow::anyhow!(
                    "state machine {}: terminal_states names state {} that the \
                     schema's states list does not declare",
                    schema.id,
                    terminal.state
                )
            })?;
            if !states[state_idx].revs.contains(rev) {
                continue;
            }
            terminal_exits.push(LoweredTerminalExit {
                state: state_idx,
                exit: terminal.exit,
            });
        }

        let mut timeouts = Vec::new();
        for &state_idx in &rev_states {
            let raw_state = &schema.states[state_idx];
            for timeout in &raw_state.timeouts {
                if !timeout.revs.contains(rev) {
                    continue;
                }
                let on_expiry = match &timeout.on_expiry {
                    None => None,
                    Some(dest) => Some(resolve_state_in_rev(
                        &schema.id,
                        &states,
                        &state_index_by_name,
                        dest,
                        rev,
                        &format!("timeout of state {}", raw_state.name),
                    )?),
                };
                timeouts.push(LoweredTimeout {
                    state: state_idx,
                    source: timeout.source.clone(),
                    on_expiry,
                });
            }
        }

        let (major, minor) = rev.parts();
        revisions.push(LoweredFsmRev {
            rev,
            major,
            minor,
            rev_byte_cmis: rev.major_byte_cmis(),
            rev_suffix: rev.dirname().to_uppercase(),
            initial_state,
            states: rev_states,
            transitions,
            terminal_exits,
            timeouts,
        });
    }

    Ok(LoweredFsm {
        id: schema.id.clone(),
        format: schema.format,
        title: schema.title.clone(),
        state_enum_id: enum_schema.id.clone(),
        has_unreported,
        states,
        host_policy,
        revisions,
    })
}

fn lower_host_policy(schema: &StateMachineSchema) -> Vec<LoweredHostPolicyEntry> {
    let Some(policy) = &schema.host_policy else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    if let Some(cadence) = &policy.poll_cadence {
        entries.push(LoweredHostPolicyEntry {
            key: HostPolicyKey::PollCadence,
            key_name: "poll_cadence",
            description: cadence
                .description
                .clone()
                .unwrap_or_else(|| "host poll cadence".to_string()),
            value_ms: cadence.value_ms,
        });
    }
    if let Some(backstop) = &policy.readiness_backstop {
        entries.push(LoweredHostPolicyEntry {
            key: HostPolicyKey::ReadinessBackstop,
            key_name: "readiness_backstop",
            description: backstop
                .description
                .clone()
                .unwrap_or_else(|| "host readiness backstop".to_string()),
            value_ms: backstop.value_ms,
        });
    }
    entries
}

fn resolve_declared_state(
    machine: &str,
    index: &BTreeMap<String, usize>,
    state_name: &str,
) -> anyhow::Result<usize> {
    index.get(state_name).copied().ok_or_else(|| {
        anyhow::anyhow!(
            "state machine {machine}: references state {state_name} that the \
             schema's states list does not declare"
        )
    })
}

fn resolve_state_in_rev(
    machine: &str,
    states: &[LoweredState],
    index: &BTreeMap<String, usize>,
    state_name: &str,
    rev: Rev,
    what: &str,
) -> anyhow::Result<usize> {
    let idx = *index.get(state_name).ok_or_else(|| {
        anyhow::anyhow!(
            "state machine {machine}: {what} names state {state_name} that the \
             schema's states list does not declare"
        )
    })?;
    if !states[idx].revs.contains(rev) {
        anyhow::bail!(
            "state machine {machine}: {what} names state {state_name}, which is not \
             present in revision {} — the schema's revision windows are inconsistent",
            rev.as_str()
        );
    }
    Ok(idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::enums::EnumEntry;
    use crate::ir::pages::SpecRef;
    use crate::ir::state_machines::{StateTimeout, TimerDuration};
    use crate::parser::state_machines::parse_state_machine_schema;

    fn test_enum() -> EnumSchema {
        let entry = |name: &str, value: u64| EnumEntry {
            name: name.to_string(),
            value: EntryValue::Single(value),
            description: None,
            aliases: vec![],
            tags: vec![],
            signaling: None,
            reach: None,
            bit_rate_gbps: None,
            vendor_specific: None,
            since: None,
            until: None,
            changed_in: None,
            renamed_from: None,
            aliased_to: None,
            provenance: None,
            unified: None,
            factor: None,
        };
        EnumSchema {
            schema: "openxcvr.enum.v2".into(),
            kind: "enum".into(),
            id: "TestState".into(),
            title: "T".into(),
            entry_includes: vec![],
            entries: vec![entry("off", 0x1), entry("on", 0x2)],
            spec: Some(SpecRef {
                id: "cmis".to_string(),
                revision: Some("5.3".to_string()),
                errata: vec![],
                source: None,
                parity_deferred: None,
            }),
            provenance: None,
            description: None,
        }
    }

    const MACHINE: &str = "schema: openxcvr.state_machine.v2\n\
        kind: state_machine\n\
        id: TestMachine\n\
        state_enum: TestState\n\
        initial_state: Hidden\n\
        states:\n\
        \x20 - { name: Hidden, class: transient, reported: false, is_initial: true }\n\
        \x20 - { name: Off, enum_value: 0x1, class: stable }\n\
        \x20 - { name: On, enum_value: 0x2, class: terminal, is_terminal: true }\n\
        terminal_states:\n\
        \x20 - { state: On, exit: software_recovery }\n\
        host_policy:\n\
        \x20 poll_cadence:\n\
        \x20   value_ms: 50\n\
        \x20   provenance: { repo: kernel-module, file: power.c, lines: [79] }\n\
        transitions:\n\
        \x20 - id: hidden_to_off\n\
        \x20   from: Hidden\n\
        \x20   to: Off\n\
        \x20   trigger: { kind: internal }\n";

    #[test]
    fn lowers_unreported_states_revisions_and_host_policy() {
        let schema = parse_state_machine_schema(MACHINE).unwrap();
        let lowered = lower_state_machine(&schema, &[test_enum()]).unwrap();
        assert!(lowered.has_unreported);
        assert_eq!(lowered.state_enum_id, "TestState");
        assert_eq!(lowered.states.len(), 3);
        assert!(!lowered.states[0].is_reported());
        assert_eq!(
            lowered.states[1].registry_entry_name.as_deref(),
            Some("off")
        );
        assert_eq!(lowered.states[1].reported_value, Some(0x1));
        assert_eq!(lowered.host_policy.len(), 1);
        assert_eq!(lowered.host_policy[0].key_name, "poll_cadence");
        assert_eq!(lowered.host_policy[0].value_ms, 50);
        assert_eq!(lowered.revisions.len(), Rev::CMIS_ALL.len());
        assert_eq!(lowered.revisions[0].initial_state, 0);
        assert_eq!(lowered.revisions[0].transitions[0].from, 0);
        assert_eq!(lowered.revisions[0].transitions[0].to, 1);
        assert_eq!(lowered.revisions[0].terminal_exits[0].state, 2);
    }

    #[test]
    fn rejects_inconsistent_timeout_expiry_window() {
        let mut schema = parse_state_machine_schema(MACHINE).unwrap();
        schema.states[2].revs = RevRange {
            since: Some(Rev::V5_0),
            until: None,
        };
        schema.states[1].timeouts = vec![StateTimeout {
            source: TimeoutSource::Standard {
                timer: "tTest".into(),
                duration: TimerDuration::FixedMs(100),
            },
            on_expiry: Some("On".into()),
            revs: RevRange::ALL,
            provenance: None,
        }];
        let err = lower_state_machine(&schema, &[test_enum()]).unwrap_err();
        assert!(err
            .to_string()
            .contains("revision windows are inconsistent"));
    }
}
