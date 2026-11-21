//! Combining operations through the public API.
//!
//! Every expected number below is computed by hand. Nothing here calls the
//! code under test to build an oracle.

use openxcvr::generated::unified::{Concept, EntryCode, EnumEntry, Factor, Operation, Role, Value};
use openxcvr::xcvr::compose::{combine, Operand};
use openxcvr::xcvr::{ErrorKind, XcvrError};

/// Errors name the caller's concept. Compose uses operand shapes, not the subject.
const SUBJECT: Concept = Concept::ReachCableAdditional;

fn entry(name: &'static str, factor: Option<Factor>) -> Operand {
    Operand::Entry(EnumEntry {
        name,
        code: EntryCode::Single(1),
        unified: None,
        factor,
    })
}

fn assert_error(result: Result<Value, XcvrError>, kind: ErrorKind) {
    let error = result.expect_err("expected an error");
    assert_eq!(error.kind(), kind);
    assert_eq!(error.subject(), Some(SUBJECT.name()));
}

fn assert_internal(result: Result<Value, XcvrError>) {
    assert_error(result, ErrorKind::InvalidRequest);
}

fn assert_invalid_data(result: Result<Value, XcvrError>) {
    assert_error(result, ErrorKind::InvalidData);
}

#[test]
fn scale_count_times_integer_factor() {
    // 12 * 10 = 120.
    let operands = [
        (Role::Value, Operand::Count(12)),
        (Role::Scale, entry("times_10m", Some(Factor::Integer(10)))),
    ];
    assert_eq!(
        combine(SUBJECT, Operation::Scale, &operands).unwrap(),
        Value::Count(120)
    );
}

#[test]
fn scale_quantity_times_integer_factor() {
    // 2.5 * 10 = 25. Both are dyadic, so the product is exact.
    let operands = [
        (Role::Value, Operand::Quantity(2.5)),
        (Role::Scale, entry("times_10m", Some(Factor::Integer(10)))),
    ];
    assert_eq!(
        combine(SUBJECT, Operation::Scale, &operands).unwrap(),
        Value::Quantity(25.0)
    );
}

#[test]
fn scale_quantity_times_bits_factor() {
    // 2.5 * 0.5 = 1.25. Both are dyadic, so the product is exact.
    let operands = [
        (Role::Value, Operand::Quantity(2.5)),
        (
            Role::Scale,
            entry("half", Some(Factor::Bits(0.5f64.to_bits()))),
        ),
    ];
    assert_eq!(
        combine(SUBJECT, Operation::Scale, &operands).unwrap(),
        Value::Quantity(1.25)
    );
}

#[test]
fn scale_accepts_roles_in_reverse_order() {
    // Same product as the count test, 12 * 10 = 120, with the scale role first.
    let operands = [
        (Role::Scale, entry("times_10m", Some(Factor::Integer(10)))),
        (Role::Value, Operand::Count(12)),
    ];
    assert_eq!(
        combine(SUBJECT, Operation::Scale, &operands).unwrap(),
        Value::Count(120)
    );
}

#[test]
fn scale_missing_role_is_internal() {
    let operands = [(Role::Value, Operand::Count(12))];
    assert_internal(combine(SUBJECT, Operation::Scale, &operands));
}

#[test]
fn scale_duplicate_role_is_internal() {
    // Same length as the operation's role list, so a length-only check would
    // miss the repeated value role.
    let operands = [
        (Role::Value, Operand::Count(12)),
        (Role::Value, Operand::Count(99)),
    ];
    assert_internal(combine(SUBJECT, Operation::Scale, &operands));
}

#[test]
fn scale_extra_role_is_internal() {
    // Every required role is present, plus a second value. Ignoring the surplus
    // would return 12 * 10 = 120.
    let operands = [
        (Role::Value, Operand::Count(12)),
        (Role::Scale, entry("times_10m", Some(Factor::Integer(10)))),
        (Role::Value, Operand::Count(99)),
    ];
    assert_internal(combine(SUBJECT, Operation::Scale, &operands));
}

#[test]
fn scale_entry_without_factor_is_invalid_data() {
    let operands = [
        (Role::Value, Operand::Count(12)),
        (Role::Scale, entry("times_10m", None)),
    ];
    assert_invalid_data(combine(SUBJECT, Operation::Scale, &operands));
}

#[test]
fn scale_count_overflow_is_invalid_data() {
    // u64::MAX * 2 does not fit in a u64.
    let operands = [
        (Role::Value, Operand::Count(u64::MAX)),
        (Role::Scale, entry("times_2", Some(Factor::Integer(2)))),
    ];
    assert_invalid_data(combine(SUBJECT, Operation::Scale, &operands));
}

#[test]
fn scale_negative_factor_on_count_is_invalid_data() {
    // 1 * -1 must be rejected. A signed cast of -1 is u64::MAX, and
    // 1 * u64::MAX would otherwise succeed.
    let operands = [
        (Role::Value, Operand::Count(1)),
        (Role::Scale, entry("minus_one", Some(Factor::Integer(-1)))),
    ];
    assert_invalid_data(combine(SUBJECT, Operation::Scale, &operands));
}

#[test]
fn scale_bits_factor_on_count_is_invalid_data() {
    let operands = [
        (Role::Value, Operand::Count(12)),
        (
            Role::Scale,
            entry("half", Some(Factor::Bits(0.5f64.to_bits()))),
        ),
    ];
    assert_invalid_data(combine(SUBJECT, Operation::Scale, &operands));
}

#[test]
fn scale_non_finite_quantity_is_invalid_data() {
    // f64::MAX * 2 overflows to +infinity.
    let operands = [
        (Role::Value, Operand::Quantity(f64::MAX)),
        (Role::Scale, entry("times_2", Some(Factor::Integer(2)))),
    ];
    assert_invalid_data(combine(SUBJECT, Operation::Scale, &operands));
}

#[test]
fn agree_bounded_uses_a_strict_bound_and_two_declarations() {
    use openxcvr::xcvr::compose::Declaration::{Above, Exact};
    let compose = |coarse, fine| {
        combine(
            SUBJECT,
            Operation::AgreeBounded,
            &[(Role::Fine, fine), (Role::Coarse, coarse)],
        )
    };
    let boundary = Operand::Declaration(Above(25400));
    assert_eq!(
        compose(Operand::Declaration(Exact(25401)), boundary).unwrap(),
        Value::Quantity(25401.0)
    );
    assert_error(
        compose(Operand::Declaration(Exact(25400)), boundary),
        ErrorKind::NotSupplied,
    );
    assert_internal(compose(Operand::Count(25401), boundary));
}
