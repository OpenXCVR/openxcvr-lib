use openxcvr_codegen::{parser::pages::parse_page_schema, validator::validate_pages};

const PAGE: &str = r#"
schema: openxcvr.page.v2
kind: page
id: InlineRename
title: Inline rename
page_address: lower
fields:
  - name: renamed_field
    offset: 0
    size_bytes: 1
    type: u8
    renamed_from:
      rev: "5.0"
      old_name: old_field
  - name: other_field
    offset: 1
    size_bytes: 1
    type: u8
"#;

fn assert_collision(yaml: &str, page: &str, old_name: &str) {
    let schema = parse_page_schema(yaml).expect("parseable fixture");
    let message = validate_pages(&[schema])
        .expect_err("rename must not shadow an active field on the same page")
        .to_string();
    assert!(message.contains(page), "{message}");
    assert!(message.contains("renamed_field"), "{message}");
    assert!(message.contains("renamed_from.old_name"), "{message}");
    assert!(message.contains(old_name), "{message}");
    assert!(
        message.contains("collides with a current field name"),
        "{message}"
    );
}

#[test]
fn rejects_inline_collision_with_a_later_field() {
    assert_collision(
        &PAGE.replace("name: other_field", "name: old_field"),
        "InlineRename",
        "old_field",
    );
}

#[test]
fn rejects_a_rename_from_its_own_current_name() {
    // A self-rename is a no-op at every revision; tools/validate-schemas.py
    // rejects it as a collision too.
    assert_collision(
        &PAGE.replace("old_name: old_field", "old_name: renamed_field"),
        "InlineRename",
        "renamed_field",
    );
}

#[test]
fn allows_an_old_name_on_another_page() {
    let first = parse_page_schema(PAGE).unwrap();
    let second = parse_page_schema(
        &PAGE
            .replace("InlineRename", "OtherPage")
            .replace("name: other_field", "name: old_field")
            .replace("old_name: old_field", "old_name: another_old_field"),
    )
    .unwrap();
    validate_pages(&[first, second]).expect("rename names are scoped to their own page");
}

#[test]
fn rejects_shared_bad_rename_fixture() {
    assert_collision(
        include_str!("../../../tests/schema-v2-validation/bad-rename/page.yaml"),
        "BadRename",
        "current_field",
    );
}
