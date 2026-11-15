//! `behavior.part_of` subdivides a row of the same page.
//!
//! A child may occupy bits inside its parent. The parent must apply wherever
//! the child does, the child's bits must lie inside the parent, and children
//! of one parent must not overlap. Every other overlap stays an error.

use openxcvr_codegen::parser::pages::load_page_schema;
use openxcvr_codegen::validator::validate_pages;

fn page(fields: &str) -> String {
    format!(
        "schema: openxcvr.page.v1\nkind: page\nid: A0hDateCode\ntitle: A0h date code\n\
         page_address: a0h\nsize_bytes: 256\nfields:\n{fields}"
    )
}

fn validate_page(fields: &str) -> anyhow::Result<()> {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("page.yaml");
    std::fs::write(&path, page(fields)).expect("write schema");
    let schema = load_page_schema(&path).unwrap_or_else(|err| panic!("parse: {err:#}"));
    validate_pages(std::slice::from_ref(&schema))
}

fn rejection(fields: &str) -> String {
    let err = validate_page(fields).expect_err("expected validation to fail");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("A0hDateCode"),
        "message must name the page: {msg}"
    );
    msg
}

fn row(body: &str) -> String {
    format!("- {{ {body} }}\n")
}

fn parent() -> String {
    row("name: date_code, offset: 84, size_bytes: 8, type: ascii, access: ro")
}

fn child(name: &str, offset: u32, size_bytes: u32, part_of: &str) -> String {
    row(&format!(
        "name: {name}, offset: {offset}, size_bytes: {size_bytes}, type: ascii, access: ro, behavior: {{ part_of: {part_of} }}"
    ))
}

fn four_children() -> String {
    format!(
        "{}{}{}{}{}",
        parent(),
        child("date_code_year", 84, 2, "date_code"),
        child("date_code_month", 86, 2, "date_code"),
        child("date_code_day", 88, 2, "date_code"),
        child("date_code_lot_code", 90, 2, "date_code"),
    )
}

#[test]
fn part_of_children_inside_an_ascii_parent_are_accepted() {
    validate_page(&four_children()).expect("four 2-byte children inside an 8-byte parent");
}

#[test]
fn overlap_without_part_of_is_still_rejected() {
    let msg = rejection(&format!(
        "{}{}",
        parent(),
        row("name: date_code_year, offset: 84, size_bytes: 2, type: ascii, access: ro"),
    ));
    assert!(msg.contains("date_code"), "{msg}");
    assert!(msg.contains("date_code_year"), "{msg}");
    assert!(msg.contains("overlap"), "{msg}");
}

#[test]
fn part_of_must_be_a_string() {
    let msg = rejection(&format!(
        "{}{}",
        parent(),
        row("name: date_code_year, offset: 84, size_bytes: 2, type: ascii, access: ro, behavior: { part_of: 1 }"),
    ));
    assert!(msg.contains("date_code_year"), "{msg}");
    assert!(msg.contains("part_of"), "{msg}");
    assert!(
        msg.contains("string"),
        "non-string part_of must say so: {msg}"
    );
}

#[test]
fn part_of_must_name_a_field_of_the_page() {
    let msg = rejection(&child("date_code_year", 84, 2, "missing"));
    assert!(msg.contains("date_code_year"), "{msg}");
    assert!(msg.contains("missing"), "{msg}");
}

#[test]
fn part_of_must_not_name_itself() {
    let msg = rejection(&row(
        "name: date_code, offset: 84, size_bytes: 8, type: ascii, access: ro, behavior: { part_of: date_code }",
    ));
    assert!(msg.contains("date_code"), "{msg}");
    assert!(msg.contains("itself"), "self part_of must say so: {msg}");
}

#[test]
fn parent_must_apply_wherever_the_child_does() {
    let msg = rejection(&format!(
        "{}{}",
        row("name: date_code, offset: 84, size_bytes: 8, type: ascii, access: ro, since: '5.0'"),
        child("date_code_year", 84, 2, "date_code"),
    ));
    assert!(msg.contains("date_code_year"), "{msg}");
    assert!(msg.contains("date_code"), "{msg}");
    assert!(msg.contains("absent"), "parent window must be named: {msg}");
    assert!(msg.contains("3.0"), "earliest child revision: {msg}");
}

#[test]
fn child_bits_must_lie_inside_the_parent() {
    let msg = rejection(&format!(
        "{}{}",
        parent(),
        child("date_code_lot_code", 92, 2, "date_code"),
    ));
    assert!(msg.contains("date_code_lot_code"), "{msg}");
    assert!(msg.contains("date_code"), "{msg}");
    assert!(
        msg.contains("outside"),
        "bits outside the parent must say so: {msg}"
    );
}

#[test]
fn rows_naming_each_other_cannot_hide_an_unrelated_overlap() {
    // a and b name each other, so neither is an ordinary row; c overlaps both.
    let fields = format!(
        "{}{}{}",
        child("a", 84, 2, "b"),
        child("b", 84, 2, "a"),
        row("name: c, offset: 84, size_bytes: 2, type: ascii, access: ro"),
    );
    let msg = rejection(&fields);
    assert!(msg.contains("is itself part of"), "{msg}");
}

#[test]
fn part_of_parent_must_not_itself_be_part_of_a_row() {
    let fields = format!(
        "{}{}{}",
        parent(),
        child("date_code_year", 84, 2, "date_code"),
        child("date_code_century", 84, 1, "date_code_year"),
    );
    let msg = rejection(&fields);
    assert!(
        msg.contains("date_code_century") && msg.contains("date_code_year is itself part of"),
        "{msg}"
    );
}

#[test]
fn unrelated_row_overlapping_a_child_of_a_conditional_parent_is_rejected() {
    // A conditional parent is not an ordinary row, so the overlap with the
    // unrelated row c is caught only through the child.
    let conditional_parent = row(
        "name: date_code, offset: 84, size_bytes: 8, type: ascii, access: ro, \
         present_when: { field: date_code_present, equals: true }",
    );
    let flag = row("name: date_code_present, offset: 0, size_bytes: 1, type: u8, access: ro");
    let accepted = format!(
        "{flag}{conditional_parent}{}",
        child("date_code_year", 84, 2, "date_code")
    );
    validate_page(&accepted).unwrap_or_else(|err| panic!("no unrelated row: {err:#}"));
    let fields = format!(
        "{accepted}{}",
        row("name: c, offset: 85, size_bytes: 1, type: u8, access: ro")
    );
    let msg = rejection(&fields);
    assert!(
        msg.contains("date_code_year") && msg.contains(" c "),
        "{msg}"
    );
}

fn flag() -> String {
    row("name: present, offset: 0, size_bytes: 1, type: u8, access: ro")
}

fn conditional(body: &str) -> String {
    row(&format!(
        "{body}, present_when: {{ field: present, equals: true }}"
    ))
}

#[test]
fn children_of_different_conditional_parents_must_not_overlap() {
    // Neither parent is an ordinary row, so only the children can collide.
    let fields = format!(
        "{}{}{}{}{}",
        flag(),
        conditional("name: p, offset: 84, size_bytes: 8, type: ascii, access: ro"),
        conditional("name: q, offset: 84, size_bytes: 8, type: ascii, access: ro"),
        child("a", 84, 2, "p"),
        child("b", 84, 2, "q"),
    );
    // q is not a's parent, so it is the first row found overlapping a.
    let msg = rejection(&fields);
    assert!(msg.contains("fields q and a overlap"), "{msg}");
}

#[test]
fn child_overlapping_an_unrelated_exempt_row_is_rejected() {
    // z is conditional, so it may overlap the parent, but not the child.
    let accepted = format!("{}{}", flag(), four_children());
    validate_page(&accepted).unwrap_or_else(|err| panic!("no unrelated row: {err:#}"));
    let fields = format!(
        "{accepted}{}",
        conditional("name: z, offset: 91, size_bytes: 1, type: u8, access: ro")
    );
    let msg = rejection(&fields);
    assert!(
        msg.contains("fields date_code_lot_code and z overlap"),
        "{msg}"
    );
}

#[test]
fn conditional_child_overlapping_an_unrelated_row_is_rejected() {
    let fields = format!(
        "{}{}{}{}",
        flag(),
        conditional("name: date_code, offset: 84, size_bytes: 8, type: ascii, access: ro"),
        conditional(
            "name: date_code_year, offset: 84, size_bytes: 2, type: ascii, access: ro, \
             behavior: { part_of: date_code }"
        ),
        row("name: c, offset: 85, size_bytes: 1, type: u8, access: ro"),
    );
    let msg = rejection(&fields);
    assert!(msg.contains("fields date_code_year and c overlap"), "{msg}");
}

#[test]
fn declaration_order_does_not_matter() {
    // Children before their parent: accepted alone, and a sibling overlap is
    // still caught.
    let children_first = format!(
        "{}{}{}",
        child("date_code_year", 84, 2, "date_code"),
        child("date_code_month", 86, 2, "date_code"),
        parent(),
    );
    validate_page(&children_first).unwrap_or_else(|err| panic!("children declared first: {err:#}"));
    let fields = format!(
        "{children_first}{}",
        child("date_code_extra", 85, 2, "date_code")
    );
    let msg = rejection(&fields);
    assert!(
        msg.contains("date_code_extra") && msg.contains("overlap"),
        "{msg}"
    );
}

#[test]
fn children_on_disjoint_revisions_may_share_bits() {
    let fields = format!(
        "{}{}{}",
        parent(),
        row(
            "name: early, offset: 84, size_bytes: 2, type: ascii, access: ro, until: '5.0', \
             behavior: { part_of: date_code }"
        ),
        row(
            "name: late, offset: 84, size_bytes: 2, type: ascii, access: ro, since: '5.0', \
             behavior: { part_of: date_code }"
        ),
    );
    validate_page(&fields).unwrap_or_else(|err| panic!("disjoint revisions: {err:#}"));
}

#[test]
fn a_revision_that_changes_the_parent_is_checked_at_that_revision() {
    // changed_in merges behavior keys, so a revision can name a new parent.
    // From 5.0 the child subdivides `other`, so it overlaps date_code there.
    let fields = format!(
        "{}{}{}{}",
        flag(),
        parent(),
        conditional(
            "name: other, offset: 84, size_bytes: 2, type: ascii, access: ro, since: '5.0'"
        ),
        row(
            "name: date_code_year, offset: 84, size_bytes: 2, type: ascii, access: ro, \
             behavior: { part_of: date_code }, \
             changed_in: [ { rev: '5.0', behavior: { part_of: other } } ]"
        ),
    );
    let msg = rejection(&fields);
    assert!(
        msg.contains("fields date_code and date_code_year overlap") && msg.contains("5.0"),
        "{msg}"
    );
}

#[test]
fn children_of_one_parent_must_not_overlap() {
    let msg = rejection(&format!(
        "{}{}{}",
        parent(),
        child("date_code_year", 84, 4, "date_code"),
        child("date_code_month", 86, 4, "date_code"),
    ));
    assert!(msg.contains("date_code_year"), "{msg}");
    assert!(msg.contains("date_code_month"), "{msg}");
    assert!(msg.contains("overlap"), "{msg}");
}
