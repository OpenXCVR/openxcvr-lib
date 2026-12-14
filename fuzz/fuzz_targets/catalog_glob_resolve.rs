//! Fuzz catalog resolution with UTF-8 names, globs, and revision/lane selectors.
#![no_main]

use libfuzzer_sys::fuzz_target;
use openxcvr::catalog::family_catalog;
use openxcvr_core::{
    field_catalog::{resolve, FieldQuery, LaneSelection},
    Family, Rev,
};

const CATALOG_FAMILIES: [Family; 3] = [Family::Cmis, Family::Sff8636, Family::Sff8472];
const REVISION_FAMILIES: [Family; 5] = [
    Family::Cmis,
    Family::Sff8636,
    Family::Sff8472,
    Family::CCmis,
    Family::Elsfp,
];

fuzz_target!(|data: &[u8]| {
    let &[family, revision, major, minor, lane, lo, hi, bank, ref pattern @ ..] = data else {
        return;
    };
    let catalog = family_catalog(CATALOG_FAMILIES[usize::from(family) % CATALOG_FAMILIES.len()])
        .expect("cataloged family");
    let rev = if revision & 1 == 0 {
        // Keep supported revisions easy to reach so the matcher runs often.
        catalog.supported_revs[usize::from(revision >> 1) % catalog.supported_revs.len()]
    } else {
        Rev {
            family: REVISION_FAMILIES[usize::from(revision >> 1) % REVISION_FAMILIES.len()],
            major,
            minor,
        }
    };
    let index = u16::from_le_bytes([lo, hi]);
    let lane = match lane % 4 {
        0 => LaneSelection::Unspecified,
        1 => LaneSelection::All,
        2 => LaneSelection::One(index),
        _ => LaneSelection::UpTo(index),
    };
    let pattern = String::from_utf8_lossy(pattern);
    let _ = resolve(
        catalog,
        rev,
        &FieldQuery {
            pattern: &pattern,
            lane,
            page: None,
            bank,
        },
    );
});
