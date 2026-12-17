//! Cross-family media class witnesses. Expectations are from published tables,
//! not generated enum mappings or the support matrix.
use openxcvr::{
    core::rev::Family,
    xcvr::{open_bytes, Bytes, Concept, ErrorKind, OpenOptions, Value, Xcvr},
};
use std::path::Path;

fn file(stem: &str, label: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../tests/fixtures/{stem}.{label}.bin")),
    )
    .unwrap()
}
fn open(pages: &[(&str, &[u8])], family: Family, major: u8, minor: u8) -> Xcvr {
    let handle = open_bytes(Bytes::Pages(pages), OpenOptions::default()).unwrap();
    let rev = handle.standard().decoded_revision;
    assert_eq!((rev.family, rev.major, rev.minor), (family, major, minor));
    handle
}
fn advertised(mut handle: Xcvr) -> Option<(String, Option<&'static str>)> {
    let concept = Concept::from_name("media_type").expect("missing unified concept media_type");
    match handle.get(concept) {
        Ok(value) => match value.value {
            Value::Enumeration { name, unified } => Some((name, unified)),
            other => panic!("media_type must be an enumeration, got {other:?}"),
        },
        Err(e) if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::NotSupplied) => None,
        Err(e) => panic!("unexpected media_type error: {e:?}"),
    }
}
fn kind(handle: Xcvr) -> Option<&'static str> {
    advertised(handle)
        .expect("a supplied family code has a name")
        .1
}
#[test]
fn cmis_reports_cable_class_without_inventing_activity_or_material() {
    // CMIS 5.2 Table 8-17, 5.3 Table 8-20. 03h includes linear-active from
    // 5.3; a common answer cannot promise passive. 5.3 Annex C's AOC uses 04h.
    for (stem, minor) in [
        ("cmis/synthetic-cmis-5-2-qsfp-dd", 2),
        ("cmis/fboss-cmis-5-3-osfp-800g-zr", 3),
    ] {
        let (mut lo, hi) = (file(stem, "lower"), file(stem, "page-00h"));
        for (code, class) in [
            (1, Some("optical_mmf")),
            (2, Some("optical_smf")),
            (3, Some("copper")),
            (4, Some("active_cable")),
            (5, Some("base_t")),
            (0x40, None),
        ] {
            lo[85] = code;
            assert_eq!(
                kind(open(
                    &[("lower", &lo), ("page-00h", &hi)],
                    Family::Cmis,
                    5,
                    minor
                )),
                class,
                "CMIS 5.{minor} 85={code:#04x}"
            );
        }
    }
}
#[test]
fn qsfp_laser_does_not_report_a_fibre_mode() {
    // SFF-8636 2.11 and 2.12 Table 6-20, independent transmitter codes.
    for minor in [11, 12] {
        let stem = format!("sff-8636/synthetic-sff8636-rev2-{minor}");
        let (lo, mut hi) = (file(&stem, "lower"), file(&stem, "page-00h"));
        for (code, class) in [
            (0, Some("optical")),
            (9, Some("optical")),
            (8, None),
            (10, Some("copper")),
            (15, Some("copper")),
        ] {
            hi[147 - 128] = (code << 4) | (hi[147 - 128] & 15);
            hi[191 - 128] = hi[..191 - 128].iter().copied().fold(0, u8::wrapping_add);
            assert_eq!(
                kind(open(
                    &[("lower", &lo), ("page-00h", &hi)],
                    Family::Sff8636,
                    2,
                    minor
                )),
                class,
                "SFF-8636 2.{minor} technology={code:x}"
            );
        }
    }
}
#[test]
fn zero_fc_mask_does_not_erase_positive_non_fc_advertisement() {
    // SFF-8472 12.3/12.4/12.5a Table 5-3: byte 4 bit 7 is ESCON MMF.
    for minor in [3, 4, 5] {
        let mut a0 = file(&format!("sff-8472/synthetic-sff8472-rev12-{minor}"), "a0h");
        a0[3..=10].fill(0);
        a0[4] = 0x80;
        a0[36] = 0;
        a0[63] = a0[..63].iter().copied().fold(0, u8::wrapping_add);
        assert_eq!(
            kind(open(&[("a0h", &a0)], Family::Sff8472, 12, minor)),
            Some("optical_mmf")
        );
    }
}
#[test]
fn sfp_fc_multimode_advertisement_is_not_an_ordered_choice_of_bits() {
    // SFF-8472 12.5a Table 5-6 100-M5-SN-I and 100-M6-SN-I example:
    // two advertised fibre diameters, one medium. A mixed copper/optical mask
    // is not evidence of one class. A connector alone is not evidence either.
    let mut image = file("sff-8472/synthetic-sff8472-rev12-5", "a0h");
    for (compliance, family_name, class) in [
        (
            [0, 0, 0, 0, 0x20, 0x40, 0x0c, 1],
            Some("multimode_50um|multimode_62_5um"),
            Some("optical_mmf"),
        ),
        (
            [0, 0, 0, 0, 0x20, 0x50, 0x05, 1],
            Some("single_mode|multimode_50um"),
            Some("optical"),
        ),
        (
            [0, 0, 0, 0, 0x21, 0x10, 0x11, 1],
            Some("single_mode|video_coax"),
            None,
        ),
        ([0; 8], None, None),
    ] {
        image[2] = 7;
        image[3..=10].copy_from_slice(&compliance);
        image[36] = 0;
        image[63] = image[..63].iter().copied().fold(0, u8::wrapping_add);
        assert_eq!(
            advertised(open(&[("a0h", &image)], Family::Sff8472, 12, 5)),
            family_name.map(|name| (name.to_owned(), class)),
            "SFF-8472 12.5a FC media mask={:#04x}",
            image[9]
        );
    }
}

#[test]
fn cmis_historical_entry_names_do_not_change_raw_enum() {
    use openxcvr_cmis::generated::CmisMediaType;

    // CMIS 5.2 Table 8-17 and 5.3 Table 8-20, respectively.
    for (stem, minor, name) in [
        (
            "cmis/synthetic-cmis-5-2-qsfp-dd",
            2,
            "passive_copper_cables",
        ),
        (
            "cmis/fboss-cmis-5-3-osfp-800g-zr",
            3,
            "passive_and_linear_active_copper_cables",
        ),
    ] {
        let (mut lo, hi) = (file(stem, "lower"), file(stem, "page-00h"));
        lo[85] = 3;
        assert_eq!(
            advertised(open(
                &[("lower", &lo), ("page-00h", &hi)],
                Family::Cmis,
                5,
                minor
            )),
            Some((name.into(), Some("copper"))),
        );
    }
    assert_eq!(
        CmisMediaType::from(3),
        CmisMediaType::PassiveAndLinearActiveCopperCables
    );
}

#[test]
fn unavailable_technology_is_not_a_supplied_unmapped_family_code() {
    // SFF-8636 2.12 Table 6-20, byte 147 high nibble.
    let stem = "sff-8636/synthetic-sff8636-rev2-12";
    let (lo, mut hi) = (file(stem, "lower"), file(stem, "page-00h"));
    let mut truncated = open(
        &[("lower", &lo), ("page-00h", &hi[..19])],
        Family::Sff8636,
        2,
        12,
    );
    assert_eq!(
        truncated.get(Concept::MediaType).unwrap_err().kind(),
        ErrorKind::NotSupplied
    );
    hi[19] = 0x80;
    hi[63] = hi[..63].iter().copied().fold(0, u8::wrapping_add);
    assert_eq!(
        advertised(open(
            &[("lower", &lo), ("page-00h", &hi)],
            Family::Sff8636,
            2,
            12
        )),
        Some(("other_or_undefined".into(), None)),
    );
}

#[test]
fn sfp_reconciles_cable_and_interface_claims_at_the_decoded_edition() {
    for minor in [3, 4, 5] {
        let mut a0 = file(&format!("sff-8472/synthetic-sff8472-rev12-{minor}"), "a0h");
        // Table 5-3 in 12.3/12.4/12.5a; byte 36 refers to SFF-8024
        // Table 4-4. Only 12.3 uses byte 10 bit 1 for byte 36.
        for (cable, selector, ext, expected) in [
            (
                0,
                0,
                0x1c,
                (minor != 3).then_some(("base_10g_t_short_reach", Some("base_t"))),
            ),
            (0, 2, 0x1c, Some(("base_10g_t_short_reach", Some("base_t")))),
            (8, 0, 0, Some(("active_cable", Some("active_cable")))),
            (4, 0, 0, Some(("passive_cable", Some("copper")))),
            (
                8,
                2,
                1,
                Some(("active_cable|aoc_100g_ber_5e_5", Some("optical"))),
            ),
            (4, 2, 1, Some(("passive_cable|aoc_100g_ber_5e_5", None))),
        ] {
            a0[3..=10].fill(0);
            a0[8] = cable;
            a0[10] = selector;
            a0[36] = ext;
            a0[63] = a0[..63].iter().copied().fold(0, u8::wrapping_add);
            assert_eq!(
                advertised(open(&[("a0h", &a0)], Family::Sff8472, 12, minor)),
                expected.map(|(name, class)| (name.into(), class)),
                "SFF-8472 12.{minor}: byte 8={cable:02x}, byte 10={selector:02x}, byte 36={ext:02x}"
            );
        }
    }
}
