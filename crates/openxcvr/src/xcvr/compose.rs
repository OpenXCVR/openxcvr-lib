//! Combining operations for composite concepts.
//!
//! The vocabulary's closed set is implemented once, here, for every family.
//! [`combine`] matches on [`Operation`] and on nothing else: there is no family
//! branch. A new vocabulary operation is a new match arm with its own test.
//!
//! Operand roles must be exactly [`Operation::roles`], each once, in any order.
//! Anything else is a binding-table defect, reported as
//! [`ErrorKind::InvalidRequest`] with the concept as subject (the kind set has
//! no separate internal variant; this is the same non-data failure `pure` uses).
//! A factor the selected enumeration entry cannot support is module data:
//! [`ErrorKind::InvalidData`], again with the concept as subject.

use super::{ErrorKind, XcvrError};
use crate::generated::unified::{Concept, EnumEntry, Factor, Operation, Role, Value};

/// One decoded operand of a combining operation.
///
/// A value operand is a [`Count`](Self::Count) or a [`Quantity`](Self::Quantity)
/// already expressed in the concept's unit. A scale operand is the resolved
/// [`Entry`](Self::Entry).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Operand {
    /// An exact integer count.
    Count(u64),
    /// A quantity already expressed in the concept's unit.
    Quantity(f64),
    /// The resolved enumeration entry of a scale operand.
    Entry(EnumEntry),
}

/// Combine `operands` with `operation` for `subject`.
///
/// `operands` must carry each of `operation.roles()` once, in any order.
/// The result kind follows the value operand: a count stays a count and a
/// quantity stays a quantity.
///
/// # Errors
///
/// Returns [`ErrorKind::InvalidRequest`] when the roles are not exactly the
/// operation's roles, or when an operand's shape does not fit its role. Both
/// are binding-table defects, not module data. Returns [`ErrorKind::InvalidData`]
/// when the module's scale entry has no usable factor, when a count would
/// overflow or leave the exact integers, or when a quantity product is not
/// finite. The subject is `subject`'s name.
pub fn combine(
    subject: Concept,
    operation: Operation,
    operands: &[(Role, Operand)],
) -> Result<Value, XcvrError> {
    check_roles(subject, operation, operands)?;
    // Exhaustive on purpose: a new `Operation` variant must be implemented
    // here before this crate compiles. No wildcard.
    match operation {
        Operation::Scale => scale(subject, operands),
    }
}

fn check_roles(
    subject: Concept,
    operation: Operation,
    operands: &[(Role, Operand)],
) -> Result<(), XcvrError> {
    let expected = operation.roles();
    for role in expected {
        let found = operands
            .iter()
            .filter(|(candidate, _)| candidate == role)
            .count();
        if found != 1 {
            return Err(internal(
                subject,
                format!(
                    "binding table does not match operation {}: role {} must be given once, not {found} times",
                    operation.name(),
                    role.name()
                ),
            ));
        }
    }
    if operands.len() != expected.len() {
        return Err(internal(
            subject,
            format!(
                "binding table does not match operation {}: expected {} operands, found {}",
                operation.name(),
                expected.len(),
                operands.len()
            ),
        ));
    }
    Ok(())
}

fn scale(subject: Concept, operands: &[(Role, Operand)]) -> Result<Value, XcvrError> {
    let value = required(subject, operands, Role::Value)?;
    let scale = required(subject, operands, Role::Scale)?;
    let entry = match scale {
        Operand::Entry(entry) => entry,
        Operand::Count(_) | Operand::Quantity(_) => {
            return Err(internal(
                subject,
                "scale operand is not an enumeration entry",
            ));
        }
    };
    let Some(factor) = entry.factor else {
        return Err(invalid_data(
            subject,
            format!("enumeration entry {} declares no factor", entry.name),
        ));
    };
    match value {
        Operand::Count(count) => scale_count(subject, *count, factor, entry.name),
        Operand::Quantity(quantity) => scale_quantity(subject, *quantity, factor, entry.name),
        Operand::Entry(value_entry) => Err(internal(
            subject,
            format!(
                "value operand is enumeration entry {}, not a number",
                value_entry.name
            ),
        )),
    }
}

fn scale_count(
    subject: Concept,
    count: u64,
    factor: Factor,
    entry: &str,
) -> Result<Value, XcvrError> {
    let Factor::Integer(factor) = factor else {
        // `Factor::Bits` is a non-integral encoding. A count stays exact, so
        // the bits are not reinterpreted even when they happen to be a whole
        // number.
        return Err(invalid_data(
            subject,
            format!("enumeration entry {entry} has a non-integral factor for a count"),
        ));
    };
    let Ok(multiplier) = u64::try_from(factor) else {
        return Err(invalid_data(
            subject,
            format!("enumeration entry {entry} has negative factor {factor}"),
        ));
    };
    count
        .checked_mul(multiplier)
        .map(Value::Count)
        .ok_or_else(|| {
            invalid_data(
                subject,
                format!("count {count} times factor {multiplier} overflows"),
            )
        })
}

fn scale_quantity(
    subject: Concept,
    quantity: f64,
    factor: Factor,
    entry: &str,
) -> Result<Value, XcvrError> {
    let multiplier = match factor {
        Factor::Integer(factor) => factor as f64,
        Factor::Bits(bits) => f64::from_bits(bits),
    };
    let product = quantity * multiplier;
    if !product.is_finite() {
        return Err(invalid_data(
            subject,
            format!("enumeration entry {entry} produced a non-finite quantity"),
        ));
    }
    Ok(Value::Quantity(product))
}

fn required(
    subject: Concept,
    operands: &[(Role, Operand)],
    role: Role,
) -> Result<&Operand, XcvrError> {
    operands
        .iter()
        .find(|(candidate, _)| *candidate == role)
        .map(|(_, operand)| operand)
        .ok_or_else(|| internal(subject, format!("role {} is absent", role.name())))
}

fn invalid_data(subject: Concept, detail: impl std::fmt::Display) -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidData,
        Some(subject.name().into()),
        format!("Invalid data for {}: {detail}.", subject.name()),
    )
}

fn internal(subject: Concept, detail: impl std::fmt::Display) -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidRequest,
        Some(subject.name().into()),
        format!("Internal error for {}: {detail}.", subject.name()),
    )
}
