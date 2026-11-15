//! Synthetic supplied spans for the SFF-8636 and SFF-8472 date-code sub-rows.
//! Expected bytes and ranges are the cited tables, not values read from the
//! decoders under test. Offsets are absolute EEPROM-window addresses.

use openxcvr_sff8472::generated::union::PageA0hBaseMemory as Sff8472A0h;
use openxcvr_sff8636::generated::union::Sff8636Page00hUpperAdministrative as Sff8636Page00h;

/// Synthetic YYMMDDLL witness: year 26, month 11, day 15, lot 07.
const DATE_CODE: [u8; 8] = *b"26111507";

fn assert_date_parts(year: [u8; 2], month: [u8; 2], day: [u8; 2], lot: [u8; 2]) {
    assert_eq!(year, *b"26");
    assert_eq!(month, *b"11");
    assert_eq!(day, *b"15");
    assert_eq!(lot, *b"07");
}

/// SFF-8636 Rev 2.11 §6.3.26 Table 6-23, Page 00h bytes 212-219.
#[test]
fn sff8636_date_code_ranges_match_table_6_23() {
    assert_eq!(Sff8636Page00h::DATE_CODE_YEAR_RANGE, (212, 2));
    assert_eq!(Sff8636Page00h::DATE_CODE_MONTH_RANGE, (214, 2));
    assert_eq!(Sff8636Page00h::DATE_CODE_DAY_RANGE, (216, 2));
    assert_eq!(Sff8636Page00h::DATE_CODE_LOT_CODE_RANGE, (218, 2));
}

/// The eight date-code bytes alone, supplied at their absolute offset.
#[test]
fn sff8636_decodes_date_code_from_the_eight_byte_span() {
    // Table 6-23: 212-213 year, 214-215 month, 216-217 day, 218-219 lot.
    let offset = 212;
    assert_date_parts(
        Sff8636Page00h::decode_date_code_year_supplied(&DATE_CODE, offset).unwrap(),
        Sff8636Page00h::decode_date_code_month_supplied(&DATE_CODE, offset).unwrap(),
        Sff8636Page00h::decode_date_code_day_supplied(&DATE_CODE, offset).unwrap(),
        Sff8636Page00h::decode_date_code_lot_code_supplied(&DATE_CODE, offset).unwrap(),
    );
}

/// Same witness inside a whole Upper Page 00h span supplied at the page base.
#[test]
fn sff8636_decodes_date_code_from_the_whole_page_span() {
    // §6.2: page select 00h maps Upper Page 00h onto bytes 128-255.
    const PAGE_BASE: usize = 128;
    let mut page = [0u8; 128];
    page[212 - PAGE_BASE..220 - PAGE_BASE].copy_from_slice(&DATE_CODE);
    assert_date_parts(
        Sff8636Page00h::decode_date_code_year_supplied(&page, PAGE_BASE).unwrap(),
        Sff8636Page00h::decode_date_code_month_supplied(&page, PAGE_BASE).unwrap(),
        Sff8636Page00h::decode_date_code_day_supplied(&page, PAGE_BASE).unwrap(),
        Sff8636Page00h::decode_date_code_lot_code_supplied(&page, PAGE_BASE).unwrap(),
    );
}

/// A span that stops before byte 216 does not contain the day.
#[test]
fn sff8636_refuses_a_span_ending_before_the_day() {
    // Table 6-23 day is bytes 216-217; four bytes at 212 end at 216.
    let year_and_month = &DATE_CODE[..4];
    assert!(Sff8636Page00h::decode_date_code_day_supplied(year_and_month, 212).is_err());
}

/// SFF-8472 Rev 12.5a §8.7 Table 8-4, A0h bytes 84-91.
#[test]
fn sff8472_date_code_ranges_match_table_8_4() {
    // §8.7: the date code is an 8-byte field at A0h 84-91.
    assert_eq!(Sff8472A0h::DATE_CODE_RANGE, (84, 8));
    assert_eq!(Sff8472A0h::DATE_CODE_YEAR_RANGE, (84, 2));
    assert_eq!(Sff8472A0h::DATE_CODE_MONTH_RANGE, (86, 2));
    assert_eq!(Sff8472A0h::DATE_CODE_DAY_RANGE, (88, 2));
    assert_eq!(Sff8472A0h::DATE_CODE_LOT_CODE_RANGE, (90, 2));
}

/// The eight date-code bytes alone, supplied at their absolute offset.
#[test]
fn sff8472_decodes_date_code_from_the_eight_byte_span() {
    // Table 8-4: 84-85 year, 86-87 month, 88-89 day, 90-91 lot.
    let offset = 84;
    assert_date_parts(
        Sff8472A0h::decode_date_code_year_supplied(&DATE_CODE, offset).unwrap(),
        Sff8472A0h::decode_date_code_month_supplied(&DATE_CODE, offset).unwrap(),
        Sff8472A0h::decode_date_code_day_supplied(&DATE_CODE, offset).unwrap(),
        Sff8472A0h::decode_date_code_lot_code_supplied(&DATE_CODE, offset).unwrap(),
    );
}

/// Same witness inside a whole A0h span supplied at the page base.
#[test]
fn sff8472_decodes_date_code_from_the_whole_page_span() {
    // Rev 12.5a: A0h is the 256-byte memory map at 2-wire address 1010000x.
    const PAGE_BASE: usize = 0;
    let mut page = [0u8; 256];
    page[84..92].copy_from_slice(&DATE_CODE);
    assert_date_parts(
        Sff8472A0h::decode_date_code_year_supplied(&page, PAGE_BASE).unwrap(),
        Sff8472A0h::decode_date_code_month_supplied(&page, PAGE_BASE).unwrap(),
        Sff8472A0h::decode_date_code_day_supplied(&page, PAGE_BASE).unwrap(),
        Sff8472A0h::decode_date_code_lot_code_supplied(&page, PAGE_BASE).unwrap(),
    );
}

/// A span that stops before byte 88 does not contain the day.
#[test]
fn sff8472_refuses_a_span_ending_before_the_day() {
    // Table 8-4 day is bytes 88-89; four bytes at 84 end at 88.
    let year_and_month = &DATE_CODE[..4];
    assert!(Sff8472A0h::decode_date_code_day_supplied(year_and_month, 84).is_err());
}
