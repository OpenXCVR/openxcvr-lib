//! Exact detection and page-selector read footprints, with no execution.

use crate::generated::catalog::CATALOG;
use openxcvr_core::{
    rev::Rev,
    selector::{SelectorLayout, SelectorRefusal},
    types::management::{ByteClassification, ChangeSource, Range, ReadRequester, ReadStep},
};

const fn window(offset: u8) -> Range {
    Range {
        address: 0x50,
        bank: 0,
        page: 0,
        offset,
        len: 1,
    }
}

/// After the common identifier routes to SFF-8636, read only Lower:1.
/// SFF-8636 Rev 2.11/2.12 §6.2.2 and Tables 6-2 to 6-4 define a read-only
/// compliance octet with no read-triggered action. Unknown compliance does
/// not admit a revision.
///
/// Do **not** widen this to byte 2: reading that byte can acknowledge startup
/// IntL (§6.2.2, Table 6-3 and accompanying text). If separately admitted by
/// the initialization owner, [`crate::readiness::planned_read`] supplies that
/// exact window for an established revision and declares its effect. The
/// resulting byte carries Flat_mem (bit 2) and Data_Not_Ready (bit 0).
pub const BOOTSTRAP_READ_WINDOWS: [Range; 1] = [window(1)];

/// The passive upper-page advertisement byte on confirmed Upper Page 00h.
/// SFF-8636 Rev 2.11/2.12 §6.1 and Table 6-22: bit 7 advertises Page 02h,
/// bit 6 advertises deprecated/reserved Page 01h, and bit 0 advertises Pages
/// 20h/21h. Page 03h instead follows Flat_mem (Table 6-3). Upper Page 00h
/// is read-only identification data (§6.3, Table 6-15).
pub const UPPER_PAGE_OPTIONS_READ_WINDOW: Range = window(195);

/// Bind the page-only selector core to the generated Lower:127 metadata for
/// Rev 2.11/2.12. Table 6-2 and §6.2.11 define byte 127 as read/write and its
/// value as the page actually mapped at 128–255; unsupported writes revert
/// to 00h (§6.1). Byte 126 is not a bank selector and is never touched.
///
/// This describes a paged layout only. The caller must establish paging and
/// target support, then obtain exact matching readback under continuous
/// exclusion at the current generation/epoch before any upper transfer.
pub fn sff8636_selector_layout(revision: Rev) -> Result<SelectorLayout, SelectorRefusal> {
    if !matches!(revision, Rev::SFF8636_2_11 | Rev::SFF8636_2_12) {
        return Err(SelectorRefusal::UnsupportedLayout);
    }
    let physical_range = window(127);
    let row = CATALOG
        .rows
        .iter()
        .find(|row| {
            row.name == "page_select"
                && row.address == physical_range.address
                && row.page == physical_range.page
                && row.offset == u16::from(physical_range.offset)
                && row.len == physical_range.len
                && row.bit_offset == 0
                && row.bit_width == 8
                && openxcvr_core::field_catalog::row_in_window(row, revision)
        })
        .ok_or(SelectorRefusal::UnqualifiedReadback)?;
    SelectorLayout::sff8636_page_only(ReadStep {
        physical_range,
        requester: ReadRequester::PassiveInspection,
        classifications: vec![ByteClassification::from_masks(
            0xff,
            0,
            0,
            0,
            row.read_effects,
            row.change_source.unwrap_or(ChangeSource::Dynamic),
        )],
        declared_effects: row.read_effects.to_vec(),
    })
}
