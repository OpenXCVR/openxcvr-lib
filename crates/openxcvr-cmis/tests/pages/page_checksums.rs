use openxcvr_cmis::CmisModule;
use openxcvr_core::types::ChecksumEntry;

const PAGED_LOWER: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-4-0-qsfpdd-400g-dr4.lower.bin");
const PAGED_00H: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-4-0-qsfpdd-400g-dr4.page-00h.bin");
const PAGED_01H: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-4-0-qsfpdd-400g-dr4.page-01h.bin");
const PAGED_02H: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-4-0-qsfpdd-400g-dr4.page-02h.bin");
const FLAT_LOWER: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-4-0-qsfpdd-flatmem.lower.bin");
const FLAT_00H: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-4-0-qsfpdd-flatmem.page-00h.bin");

fn entry(value: Option<ChecksumEntry>) -> Option<(u8, u8, bool)> {
    value.map(|e| (e.stored, e.computed, e.valid))
}

#[test]
fn paged_checksums_compare_each_stored_byte_and_exclude_uncovered_bytes() {
    let mut image = [PAGED_LOWER, PAGED_00H, PAGED_01H, PAGED_02H].concat();
    image[223] ^= 0xff; // Page 00h custom bytes are outside the checksum.
    image[256] ^= 0xff; // Page 01h bytes 128–129 are outside the checksum.
    let m = CmisModule::from_bytes(&image).unwrap();
    let pages = m.page_checksums().unwrap();
    assert_eq!(entry(pages.page_00h), Some((57, 17, false)));
    assert_eq!(entry(pages.page_01h), Some((140, 140, true)));
    assert_eq!(entry(pages.page_02h), Some((144, 144, true)));
}

#[test]
fn flat_capture_needs_no_page_01h_or_02h_bytes() {
    let image = [FLAT_LOWER, FLAT_00H].concat();
    let m = CmisModule::from_bytes(&image).unwrap();
    let pages = m.page_checksums().unwrap();
    assert_eq!(entry(pages.page_00h), Some((130, 180, false)));
    assert!(pages.page_01h.is_none());
    assert!(pages.page_02h.is_none());
}
