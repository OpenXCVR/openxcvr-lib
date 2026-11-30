//! Canonical JSON for externally driven procedure actions. Only serialization
//! lives here; admission, transitions, budgets and outcomes belong to the steppers.
use super::{encode, error_node, hex, invalid, object, standard_node, text, Node};
use crate::xcvr::{
    ApplicationSelectFailure, ApplicationSelectStepper, DiagnosticsStepper, FirmwareFailure,
    FirmwareUpdateStepper, StepAction, StepFailure, Value, XcvrError,
};
use openxcvr_core::types::management::Range;
use std::time::Duration;

fn range_node(range: &Range) -> Node {
    object([
        ("slave_addr", Node::Number(range.address.into())),
        ("page", Node::Number(range.page.into())),
        ("bank", Node::Number(range.bank.into())),
        ("offset", Node::Number(range.offset.into())),
        ("len", Node::Number(range.len.into())),
    ])
}

fn action<T, E>(
    action: &StepAction<T, E>,
    outcome_node: impl FnOnce(&T) -> Result<Node, XcvrError>,
    failure_node: impl FnOnce(&E) -> Node,
) -> Result<String, XcvrError> {
    let nanos = |duration: &Duration| {
        let value = u64::try_from(duration.as_nanos())
            .map_err(|_| invalid("Wait bound exceeds the procedure nanosecond range."))?;
        super::exact_u64(value, "Wait bound")
    };
    encode(match action {
        StepAction::Write { range, bytes } => object([
            ("kind", text("write")),
            ("range", range_node(range)),
            ("bytes", hex(bytes)),
        ]),
        StepAction::Read { range } => {
            object([("kind", text("read")), ("range", range_node(range))])
        }
        StepAction::Wait { min, max } => {
            let mut fields = vec![
                ("kind".into(), text("wait")),
                ("min_ns".into(), nanos(min)?),
            ];
            if *max != Duration::MAX {
                fields.push(("max_ns".into(), nanos(max)?));
            }
            Node::Object(fields)
        }
        StepAction::Finished { outcome } => object([
            ("kind", text("finished")),
            ("outcome", outcome_node(outcome)?),
        ]),
        StepAction::Failure { reason } => {
            let reason = match reason {
                StepFailure::ActionFailed(message) => object([
                    ("kind", text("action_failed")),
                    ("message", text(message.as_str())),
                ]),
                StepFailure::UnexpectedOutcome => object([("kind", text("unexpected_outcome"))]),
                StepFailure::ReadLength { expected, actual } => object([
                    ("kind", text("read_length")),
                    (
                        "expected",
                        super::exact_u64(*expected as u64, "Expected read length")?,
                    ),
                    (
                        "actual",
                        super::exact_u64(*actual as u64, "Actual read length")?,
                    ),
                ]),
                StepFailure::WaitOutOfBounds => object([("kind", text("wait_out_of_bounds"))]),
                StepFailure::Procedure(error) => failure_node(error),
            };
            object([("kind", text("failure")), ("reason", reason)])
        }
    })
}

fn named_failure(kind: &str, error: &impl std::fmt::Display, details: &[(&str, u16)]) -> Node {
    let mut fields = vec![
        ("kind".into(), text(kind)),
        ("message".into(), text(error.to_string())),
    ];
    fields.extend(
        details
            .iter()
            .map(|&(key, number)| (key.into(), Node::Number(number.into()))),
    );
    Node::Object(fields)
}

/// Encode the current firmware-update action without advancing the procedure.
pub fn firmware_update(stepper: &FirmwareUpdateStepper) -> Result<String, XcvrError> {
    use FirmwareFailure::*;
    action(
        stepper.next_action(),
        |outcome| {
            Ok(object([
                ("standard", standard_node(outcome.standard)?),
                ("image_bytes", Node::Number(outcome.image_bytes.into())),
            ]))
        },
        |error| match *error {
            UnsupportedCdb => named_failure("unsupported_cdb", error, &[]),
            UnsupportedFirmware => named_failure("unsupported_firmware", error, &[]),
            InvalidImageHeader => named_failure("invalid_image_header", error, &[]),
            MailboxBusy => named_failure("mailbox_busy", error, &[]),
            Timeout { opcode } => named_failure("timeout", error, &[("opcode", opcode)]),
            CommandRejected { opcode, status } => named_failure(
                "command_rejected",
                error,
                &[("opcode", opcode), ("status", status.into())],
            ),
            InvalidReply { opcode } => named_failure("invalid_reply", error, &[("opcode", opcode)]),
            UnexpectedFirmwareState { opcode } => {
                named_failure("unexpected_firmware_state", error, &[("opcode", opcode)])
            }
        },
    )
}

/// Encode the current application-selection action without advancing the procedure.
pub fn select_application(stepper: &ApplicationSelectStepper) -> Result<String, XcvrError> {
    use ApplicationSelectFailure::*;
    action(
        stepper.next_action(),
        |outcome| {
            Ok(object([
                ("standard", standard_node(outcome.standard)?),
                ("application", Node::Number(outcome.application.into())),
                ("lane_mask", Node::Number(outcome.lane_mask.into())),
            ]))
        },
        |error| match *error {
            RevisionChanged => named_failure("revision_changed", error, &[]),
            FlatMemory => named_failure("flat_memory", error, &[]),
            ModuleNotReady => named_failure("module_not_ready", error, &[]),
            BankBroadcastEnabled => named_failure("bank_broadcast_enabled", error, &[]),
            ApplicationNotAdvertised => named_failure("application_not_advertised", error, &[]),
            InvalidLaneAssignment => named_failure("invalid_lane_assignment", error, &[]),
            TimingUnavailable => named_failure("timing_unavailable", error, &[]),
            LanesNotReady => named_failure("lanes_not_ready", error, &[]),
            NadBlockIndexUnavailable { page } => named_failure(
                "nad_block_index_unavailable",
                error,
                &[("page", page.into())],
            ),
            ActiveNadBlockIndexMismatch { lane, index } => named_failure(
                "active_nad_block_index_mismatch",
                error,
                &[("lane", lane.into()), ("index", index.into())],
            ),
            ConfigurationFailed { lane, status } => named_failure(
                "configuration_failed",
                error,
                &[("lane", lane.into()), ("status", status.into())],
            ),
            ConfigurationTimeout => named_failure("configuration_timeout", error, &[]),
            InvalidDataPathState { lane, state } => named_failure(
                "invalid_data_path_state",
                error,
                &[("lane", lane.into()), ("state", state.into())],
            ),
            DataPathTimeout => named_failure("data_path_timeout", error, &[]),
        },
    )
}

/// Encode the current diagnostics action without advancing the procedure.
/// Counts use decimal strings so every `u64` is preserved exactly in JSON.
pub fn diagnostics(stepper: &DiagnosticsStepper) -> Result<String, XcvrError> {
    action(
        stepper.next_action(),
        |outcome| {
            let measurements = outcome
                .measurements
                .iter()
                .map(|sample| {
                    let (kind, value) = match sample.value {
                        Value::Count(n) => ("count", text(n.to_string())),
                        Value::Quantity(n) => ("quantity", Node::Number(n)),
                        _ => return Err(invalid("Unexpected diagnostics value kind.")),
                    };
                    let mut fields = vec![
                        ("lane".into(), Node::Number(sample.lane.into())),
                        ("concept".into(), text(sample.concept.name())),
                        (kind.into(), value),
                    ];
                    if let Some(lost) = sample.pattern_sync_lost {
                        fields.push(("pattern_sync_lost".into(), Node::Bool(lost)));
                    }
                    Ok(Node::Object(fields))
                })
                .collect::<Result<_, XcvrError>>()?;
            Ok(object([
                ("standard", standard_node(outcome.standard)?),
                ("measurements", Node::Array(measurements)),
            ]))
        },
        error_node,
    )
}
