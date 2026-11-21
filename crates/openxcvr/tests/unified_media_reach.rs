//! SFF-8472 §6.6: identical A0h byte 19, different reported lengths.
//! The technology and multiplier witnesses come from the standard, not the decoder.
use openxcvr::{
    core::{
        rev::Family,
        types::management::{
            CacheEpoch, Freshness, ModuleGeneration, MonoTime, ObservationSource, ObservationStamp,
            Range, RangeObservation, RangeOutcome, ReadRequester, Snapshot,
        },
    },
    xcvr::{
        open_bytes,
        pure::{self, Reason, Request, Support},
        Bytes, Concept, ErrorKind, OpenOptions, Value, Xcvr,
    },
};
use std::path::Path;

#[derive(Clone, Copy)]
enum Technology {
    Optical,
    PassiveCable,
    AnotherOptical,
    ActiveCable,
    ActiveWithoutMaterial,
    ExtendedActiveCopper { selected: bool },
    ExtendedCopper { selected: bool },
    OpticalPlusBaseT { bit1: bool },
    BaseT { bit1: bool },
    BothCableFlagsPlusCx,
    ActiveOpticalCable,
    ActiveOpticalPlusPassive,
    BothCableFlags,
    Unknown,
    Contradictory,
}

fn sample(minor: u8, tech: Technology, byte19: u8) -> Xcvr {
    sample_lengths(minor, tech, [0, 0, 0, 0, 7], byte19)
}

fn sample_lengths(minor: u8, tech: Technology, lengths: [u8; 5], byte19: u8) -> Xcvr {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../tests/fixtures/sff-8472/synthetic-sff8472-rev12-{minor}.a0h.bin"
    ));
    let mut image = std::fs::read(file).unwrap();
    assert_eq!(
        image[94],
        match minor {
            3 => 0x08,
            4 => 0x09,
            5 => 0x0a,
            _ => unreachable!(),
        }
    );
    image[1] = 4; // SFP with two-wire interface ID
    image[3..=10].fill(0);
    if matches!(
        tech,
        Technology::Optical | Technology::Contradictory | Technology::OpticalPlusBaseT { .. }
    ) {
        image[2] = 7; // LC
        image[6] = 1; // 1000BASE-SX compliance vector, §5
        image[12] = 0x0d;
        image[60..=61].copy_from_slice(&850u16.to_be_bytes());
    }
    if matches!(tech, Technology::PassiveCable | Technology::Contradictory) {
        image[2] = 0x21; // copper pigtail
        image[8] = 4; // passive cable compliant with SFF-8431 Appendix E
        image[60..=61].copy_from_slice(&[1, 0]);
    }
    image[36] = 0;
    match tech {
        // §5 Table 5-3 / Table 5-6 (12.3/12.4/12.5a): 10GBASE-SR.
        Technology::AnotherOptical => {
            image[2] = 7;
            image[3] = 0x10;
            image[60..=61].copy_from_slice(&850u16.to_be_bytes());
        }
        Technology::ActiveCable | Technology::BothCableFlags => {
            image[2] = 0x21;
            image[8] = if matches!(tech, Technology::ActiveCable) {
                8
            } else {
                12
            };
            image[60..=61].copy_from_slice(&[4, 0]);
        }
        Technology::ActiveWithoutMaterial => {
            image[2] = 0x23;
            image[8] = 8; // Activity alone must not qualify copper.
        }
        Technology::ExtendedActiveCopper { selected } | Technology::ExtendedCopper { selected } => {
            image[2] = 0x23;
            image[10] = u8::from(selected) << 1;
            image[36] = if matches!(tech, Technology::ExtendedActiveCopper { .. }) {
                0x08
            } else {
                0x0b
            };
        }
        Technology::OpticalPlusBaseT { bit1 } | Technology::BaseT { bit1 } => {
            image[10] = u8::from(bit1) << 1;
            image[36] = 0x1c; // SFF-8024 Table 4-4: 10GBASE-T short reach
            if matches!(tech, Technology::BaseT { .. }) {
                image[2] = 0x22; // RJ45
            }
        }
        Technology::BothCableFlagsPlusCx => {
            image[2] = 0x21;
            image[8] = 0x0c; // both active and passive cable flags
            image[6] = 0x04; // 1000BASE-CX, not a tie-breaker for activity
        }
        Technology::ActiveOpticalCable | Technology::ActiveOpticalPlusPassive => {
            image[2] = 0x23; // no separable connector
            image[3] = 0x10; // optical *link* compliance
            image[10] = 2; // §5 Table 5-3 advertises the extended code
            image[36] = 0x01; // SFF-8024 Table 4-4 explicitly identifies AOC
            image[8] = if matches!(tech, Technology::ActiveOpticalCable) {
                8
            } else {
                4
            };
            image[60..=61].copy_from_slice(&[1, 0]);
        }
        _ => {}
    }
    image[14..19].copy_from_slice(&lengths);
    image[19] = byte19;
    image[63] = image[..63].iter().fold(0u8, |s, b| s.wrapping_add(*b));
    image[95] = image[64..95].iter().copied().fold(0, u8::wrapping_add);
    let handle = open_bytes(Bytes::Pages(&[("a0h", &image)]), OpenOptions::default()).unwrap();
    let st = handle.standard();
    assert_eq!(st.reported_revision, image[94]);
    assert_eq!(
        (
            st.decoded_revision.family,
            st.decoded_revision.major,
            st.decoded_revision.minor
        ),
        (Family::Sff8472, 12, minor)
    );
    handle
}

fn exact_metres(h: &mut Xcvr, field: &str) -> Option<f64> {
    let c = Concept::from_name(field).unwrap_or_else(|| panic!("missing unified concept {field}"));
    match h.get(c) {
        Ok(v) => match v.value {
            Value::Quantity(m) => Some(m),
            other => panic!("{field}: expected metres, got {other:?}"),
        },
        Err(e) if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::NotSupplied) => None,
        Err(e) => panic!("{field}: unexpected error {e:?}"),
    }
}

#[test]
fn optical_om3_uses_the_entire_byte() {
    for rev in [3, 4, 5] {
        let mut optic = sample(rev, Technology::Optical, 0x86);
        assert_eq!(
            exact_metres(&mut optic, "reach.om3"),
            Some(1340.0),
            "12.{rev} optical"
        );
        assert_eq!(exact_metres(&mut optic, "reach.cable_additional"), None);
    }
}

#[test]
fn additional_cable_length_uses_a_base_and_a_multiplier() {
    for rev in [4, 5] {
        for (byte, metres) in [(0x86, 60.0), (0x06, 0.6)] {
            let mut cable = sample(rev, Technology::PassiveCable, byte);
            let got = exact_metres(&mut cable, "reach.cable_additional").expect("cable length");
            assert!(
                (got - metres).abs() <= 1e-12,
                "12.{rev} cable {byte:#04x}: {got} != {metres}"
            );
            assert_eq!(exact_metres(&mut cable, "reach.om3"), None);
        }
    }
}

#[test]
fn absent_and_contradictory_evidence_never_become_exact_lengths() {
    for tech in [
        Technology::Unknown,
        Technology::Contradictory,
        Technology::PassiveCable,
    ] {
        let mut h = sample(3, tech, 0x86);
        for field in ["reach.om3", "reach.cable_additional"] {
            assert_eq!(exact_metres(&mut h, field), None);
        }
    }
    for rev in [4, 5] {
        for tech in [Technology::Unknown, Technology::Contradictory] {
            let mut h = sample(rev, tech, 0x86);
            for field in ["reach.om3", "reach.cable_additional"] {
                assert_eq!(exact_metres(&mut h, field), None);
            }
        }
    }
}

#[test]
fn byte19_optical_plus_base_t_uses_the_reported_editions_selector() {
    for rev in [4, 5, 3] {
        for bit1 in [false, true] {
            let mut h = sample(rev, Technology::OpticalPlusBaseT { bit1 }, 0x86);
            let media = h.media().unwrap();
            let reach = media.reach.as_ref();
            let context = format!("12.{rev} SX + 10GBASE-T SR, byte 10 bit 1 = {bit1}");
            assert_eq!(
                reach.and_then(|r| r.om3),
                (rev == 3 && !bit1).then_some(1340.0),
                "{context}: OM3"
            );
            assert_eq!(reach.and_then(|r| r.cable_additional), None, "{context}");
        }
    }
}

#[test]
fn byte19_extended_cr_has_additional_length_only_from_12_4() {
    for rev in [4, 5, 3] {
        for bit1 in [false, true] {
            let mut h = sample(rev, Technology::ExtendedCopper { selected: bit1 }, 0x86);
            let media = h.media().unwrap();
            let reach = media.reach.as_ref();
            let context = format!("12.{rev} 25GBASE-CR, byte 10 bit 1 = {bit1}");
            assert_eq!(
                reach.and_then(|r| r.cable_additional),
                (rev >= 4).then_some(60.0),
                "{context}: additional cable"
            );
            assert_eq!(reach.and_then(|r| r.om3), None, "{context}");
        }
    }
}

#[test]
fn byte19_contradictory_cable_flags_with_cx_still_withhold_exact_length() {
    for rev in [4, 5] {
        let mut h = sample(rev, Technology::BothCableFlagsPlusCx, 0x86);
        assert_eq!(
            exact_metres(&mut h, "reach.cable_additional"),
            None,
            "12.{rev}: named additional reach with active + passive + 1000BASE-CX"
        );
        let reach = h.media().unwrap().reach;
        assert_eq!(
            reach.as_ref().and_then(|r| r.cable_additional),
            None,
            "12.{rev}: active + passive + 1000BASE-CX"
        );
        assert_eq!(reach.and_then(|r| r.om3), None);
    }
}

#[test]
fn byte19_base_t_alone_does_not_identify_a_cable_assembly() {
    for rev in [4, 5] {
        for bit1 in [false, true] {
            let mut h = sample(rev, Technology::BaseT { bit1 }, 0x86);
            let reach = h.media().unwrap().reach;
            assert_eq!(reach.as_ref().and_then(|r| r.cable_additional), None);
            assert_eq!(reach.and_then(|r| r.om3), None);
        }
    }
}

#[test]
fn revision_12_3_retains_the_raw_byte_19_slices() {
    // The low-level names predate the unified API. They answer a different
    // question from whether this edition specifies additional cable length.
    let mut cable = sample(3, Technology::PassiveCable, 0x86);
    for (name, code) in [("length_om3_multiplier", 2), ("length_om3_base", 6)] {
        let field = cable.field(name, None).unwrap();
        assert_eq!(field.raw, [0x86], "{name}");
        assert_eq!(field.value, openxcvr::xcvr::FieldData::Raw(code), "{name}");
    }
}

#[test]
fn neither_optical_sentinel_is_an_exact_om3_distance() {
    for rev in [3, 4, 5] {
        for byte in [0, 255] {
            let mut h = sample(rev, Technology::Optical, byte);
            assert_eq!(
                exact_metres(&mut h, "reach.om3"),
                None,
                "12.{rev} {byte:#04x}"
            );
        }
    }
}

#[test]
fn active_optical_cable_is_not_an_optical_pluggable() {
    for rev in [3, 4, 5] {
        let mut optic = sample(rev, Technology::AnotherOptical, 0x86);
        assert_eq!(exact_metres(&mut optic, "reach.om3"), Some(1340.0));
        assert_eq!(exact_metres(&mut optic, "reach.cable_additional"), None);
        for tech in [Technology::ActiveCable, Technology::ActiveOpticalCable] {
            let mut cable = sample(rev, tech, 0x86);
            assert_eq!(exact_metres(&mut cable, "reach.om3"), None);
            assert_eq!(
                exact_metres(&mut cable, "reach.cable_additional"),
                (rev >= 4).then_some(60.0)
            );
        }
        for tech in [
            Technology::ActiveOpticalPlusPassive,
            Technology::BothCableFlags,
        ] {
            let mut h = sample(rev, tech, 0x86);
            assert_eq!(exact_metres(&mut h, "reach.om3"), None);
            assert_eq!(exact_metres(&mut h, "reach.cable_additional"), None);
        }
    }
}

#[test]
fn cable_does_not_use_the_optical_sentinels_or_byte_18() {
    for rev in [4, 5] {
        for (byte, expected) in [(0, 0.0), (255, 6300.0)] {
            let mut cable = sample(rev, Technology::PassiveCable, byte);
            assert_eq!(
                exact_metres(&mut cable, "reach.cable_additional"),
                Some(expected)
            );
            let media = cable.media().unwrap();
            let reach = media.reach.unwrap();
            assert_eq!(reach.om3, None);
            assert_eq!(reach.cable_additional, Some(expected));
        }
    }
}

#[test]
fn dedicated_multimode_declarations_do_not_depend_on_medium() {
    for rev in [3, 4, 5] {
        for tech in [Technology::Unknown, Technology::PassiveCable] {
            let mut h = sample_lengths(rev, tech, [0, 0, 23, 8, 0], 0);
            assert_eq!(exact_metres(&mut h, "reach.om1"), Some(80.0));
            assert_eq!(exact_metres(&mut h, "reach.om2"), Some(230.0));
            for (om2, om1) in [(0, 255), (255, 0)] {
                let mut h = sample_lengths(rev, tech, [0, 0, om2, om1, 0], 0);
                assert_eq!(exact_metres(&mut h, "reach.om1"), None);
                assert_eq!(exact_metres(&mut h, "reach.om2"), None);
            }
        }
    }
}

#[test]
fn smf_declarations_agree_in_metres_or_have_no_exact_result() {
    for rev in [3, 4, 5] {
        for (km, hm, expected) in [
            (1, 0, Some(1000.0)),
            (0, 9, Some(900.0)),
            (1, 10, Some(1000.0)),
            (1, 9, None),
            (26, 255, Some(26000.0)),
            (25, 255, None),
            (255, 254, None),
            (255, 0, None),
            (0, 255, None),
            (255, 255, None),
            (0, 0, None),
        ] {
            let mut h = sample_lengths(rev, Technology::Optical, [km, hm, 0, 0, 0], 0);
            assert_eq!(
                exact_metres(&mut h, "reach.smf"),
                expected,
                "12.{rev}: [{km}, {hm}]"
            );
        }
        for tech in [
            Technology::PassiveCable,
            Technology::Unknown,
            Technology::Contradictory,
        ] {
            let mut h = sample_lengths(rev, tech, [1, 10, 0, 0, 0], 0);
            assert_eq!(
                exact_metres(&mut h, "reach.smf"),
                (rev == 3).then_some(1000.0)
            );
        }
    }
}

#[test]
fn byte18_claims_are_qualified_and_distinct_from_additional_length() {
    for rev in [3, 4, 5] {
        for (tech, selected, expected) in [
            (Technology::Optical, "reach.om4", 170.0),
            (Technology::PassiveCable, "reach.cable_supported", 17.0),
            (Technology::ActiveCable, "reach.cable_actual", 17.0),
            (Technology::ActiveWithoutMaterial, "", 0.0),
            (
                Technology::ExtendedActiveCopper { selected: true },
                "reach.cable_actual",
                17.0,
            ),
            (
                Technology::ExtendedCopper { selected: true },
                "reach.cable_supported",
                17.0,
            ),
            (
                Technology::ExtendedActiveCopper { selected: false },
                if rev == 3 { "" } else { "reach.cable_actual" },
                17.0,
            ),
            (
                Technology::ExtendedCopper { selected: false },
                if rev == 3 {
                    ""
                } else {
                    "reach.cable_supported"
                },
                17.0,
            ),
            (Technology::ActiveOpticalCable, "", 0.0),
            (Technology::ActiveOpticalPlusPassive, "", 0.0),
            (Technology::BothCableFlags, "", 0.0),
            (Technology::Contradictory, "", 0.0),
            (Technology::Unknown, "", 0.0),
        ] {
            for byte in [0, 17, 255] {
                let mut h = sample_lengths(rev, tech, [0, 0, 0, 0, byte], 0x86);
                for claim in ["reach.om4", "reach.cable_supported", "reach.cable_actual"] {
                    assert_eq!(
                        exact_metres(&mut h, claim),
                        (byte == 17 && claim == selected).then_some(expected),
                        "12.{rev}: {claim}, branch {selected}, {byte}"
                    );
                }
                if matches!(tech, Technology::PassiveCable | Technology::ActiveCable) && rev >= 4 {
                    assert_eq!(exact_metres(&mut h, "reach.cable_additional"), Some(60.0));
                }
            }
        }
    }
}

#[test]
fn qualified_declarations_keep_raw_byte_access() {
    let mut cable = sample_lengths(4, Technology::PassiveCable, [26, 255, 0, 0, 17], 0x86);
    assert_eq!(exact_metres(&mut cable, "reach.smf"), None);
    assert_eq!(
        exact_metres(&mut cable, "reach.cable_supported"),
        Some(17.0)
    );
    for (name, wire) in [
        ("length_smf_km", 26),
        ("length_smf_100m", 255),
        ("length_om4_or_copper_1m", 17),
    ] {
        assert_eq!(cable.field(name, None).unwrap().raw, [wire]);
    }
}

fn qsfp_parts(stem: &str) -> (Vec<u8>, Vec<u8>) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/sff-8636");
    (
        std::fs::read(root.join(format!("{stem}.lower.bin"))).unwrap(),
        std::fs::read(root.join(format!("{stem}.page-00h.bin"))).unwrap(),
    )
}

fn seal_base(page: &mut [u8]) {
    // CC_BASE is the sum of bytes 128..=190. The tests do not depend on it;
    // keeping it coherent avoids confusing a checksum failure with a reach.
    page[191 - 128] = page[..191 - 128].iter().copied().fold(0, u8::wrapping_add);
}

/// SFF-8636 Rev 2.11/2.12 §§6.3.9–6.3.12. `lengths` is bytes 143..=146.
fn qsfp(minor: u8, connector: u8, tech: u8, lengths: [u8; 4]) -> Xcvr {
    let stem = format!("synthetic-sff8636-rev2-{minor}");
    let (lower, mut page) = qsfp_parts(&stem);
    assert_eq!(
        lower[1],
        match minor {
            8 => 0x08,
            11 => 0x09,
            12 => 0x0a,
            _ => unreachable!(),
        }
    );
    page[130 - 128] = connector;
    page[147 - 128] = tech << 4;
    page[143 - 128..147 - 128].copy_from_slice(&lengths);
    seal_base(&mut page);
    let handle = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &page)]),
        OpenOptions::default(),
    )
    .unwrap();
    let standard = handle.standard();
    assert_eq!(standard.reported_revision, lower[1]);
    assert!(!standard.assumed);
    assert_eq!(
        (
            standard.decoded_revision.family,
            standard.decoded_revision.major,
            standard.decoded_revision.minor
        ),
        (Family::Sff8636, 2, minor)
    );
    handle
}

fn expect_reach(
    handle: &mut Xcvr,
    om3: Option<f64>,
    om2: Option<f64>,
    om1: Option<f64>,
    om4: Option<f64>,
) {
    for (name, want) in [
        ("reach.om3", om3),
        ("reach.om2", om2),
        ("reach.om1", om1),
        ("reach.om4", om4),
    ] {
        assert_eq!(exact_metres(handle, name), want, "{name}");
    }
}

#[test]
fn qsfp_multimode_lengths_keep_distinct_scales() {
    // Unequal wire values: 3×2 m, 5×1 m, 7×1 m, 1×2 m. LC is 07h; 850 nm VCSEL is 0000b.
    for minor in [11, 12] {
        let mut h = qsfp(minor, 0x07, 0, [3, 5, 7, 1]);
        expect_reach(&mut h, Some(6.0), Some(5.0), Some(7.0), Some(2.0));
        // 255 is an exact length on 143–145. Only byte 146 defines it as a bound.
        let mut h = qsfp(minor, 0x07, 0, [255, 255, 255, 255]);
        expect_reach(&mut h, Some(510.0), Some(255.0), Some(255.0), None);
        let mut h = qsfp(minor, 0x07, 0, [0, 0, 0, 0]);
        expect_reach(&mut h, None, None, None, None);
        // MPO 1x12 is the other common separable optical connector.
        let mut h = qsfp(minor, 0x0c, 0, [4, 0, 0, 6]);
        expect_reach(&mut h, Some(8.0), None, None, Some(12.0));
        for (name, wire) in [
            ("length_om3_2m", 4),
            ("length_om2_1m", 0),
            ("length_om1_or_copper_attenuation_25p78ghz", 0),
            ("length_cable_or_om4", 6),
        ] {
            assert_eq!(h.field(name, None).unwrap().raw, [wire]);
        }
    }
}

#[test]
fn qsfp_reaches_start_at_revision_2_11() {
    let mut older = qsfp(8, 0x07, 0, [3, 5, 7, 1]);
    expect_reach(&mut older, None, None, None, None);
    let (lower, page) = qsfp_parts("finisar-ftlc9551repm-100g-sr4");
    assert_eq!(lower[1], 0x07);
    assert_eq!(page[130 - 128], 0x0c);
    assert_eq!(page[147 - 128] >> 4, 0);
    assert_eq!((page[143 - 128], page[146 - 128]), (35, 50));
    let mut h = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &page)]),
        OpenOptions::default(),
    )
    .unwrap();
    let standard = h.standard();
    assert_eq!(standard.reported_revision, 0x07);
    assert!(!standard.assumed);
    assert_eq!(standard.decoded_revision.minor, 5);
    expect_reach(&mut h, None, None, None, None);
}

#[test]
fn qsfp_overloaded_bytes_need_positive_optical_evidence() {
    for minor in [11, 12] {
        // §6.3.12: cable connector 23h is not a separable module, even with an 850 nm VCSEL.
        let mut cable = qsfp(minor, 0x23, 0, [3, 5, 7, 1]);
        expect_reach(&mut cable, None, None, None, None);
        // Table 6-20 copper, including the §6.3.11 attenuation codes and the other copper codes.
        for tech in [0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f] {
            let mut copper = qsfp(minor, 0x21, tech, [3, 5, 7, 9]);
            expect_reach(&mut copper, None, None, None, None);
            assert_eq!(
                copper
                    .field("length_om1_or_copper_attenuation_25p78ghz", None)
                    .unwrap()
                    .raw,
                [7]
            );
        }
        // Copper connector contradicting an 850 nm VCSEL is not an OM4 length.
        let mut pigtail = qsfp(minor, 0x21, 0, [0, 0, 0, 1]);
        expect_reach(&mut pigtail, None, None, None, None);
        // LC plus a non-VCSEL optical transmitter is OM1/2/3, not OM4.
        let mut dfb = qsfp(minor, 0x07, 0x04, [3, 5, 7, 1]);
        expect_reach(&mut dfb, Some(6.0), Some(5.0), Some(7.0), None);
        // Unknown connector, undefined technology, reserved and vendor-specific selectors.
        for (connector, tech) in [(0x00, 0), (0x07, 0x08), (0x0e, 0), (0x80, 0)] {
            let mut unknown = qsfp(minor, connector, tech, [3, 5, 7, 1]);
            expect_reach(&mut unknown, None, None, None, None);
        }
    }
}

#[test]
fn qsfp_support_does_not_read_the_length_bytes() {
    let stem = "synthetic-sff8636-rev2-12";
    let (lower, mut page) = qsfp_parts(stem);
    page[130 - 128] = 0x07;
    page[147 - 128] = 0;
    page[143 - 128..147 - 128].copy_from_slice(&[3, 5, 7, 1]);
    seal_base(&mut page);
    let mut image = lower.clone();
    image.extend_from_slice(&page);
    let handle = open_bytes(Bytes::Flat(&image), OpenOptions::default()).unwrap();
    for name in ["reach.om3", "reach.om2", "reach.om1", "reach.om4"] {
        let concept = Concept::from_name(name).unwrap();
        let mut step = handle.begin_supports(concept);
        while let Some(read) = step.next_read().unwrap() {
            let start = u16::from(read.offset);
            let end = start + u16::try_from(read.len).unwrap();
            assert!(
                (143..147).all(|byte| !(start..end).contains(&byte)),
                "{name} support read {read:?} includes a length byte"
            );
            step.supply(&image[usize::from(read.offset)..usize::from(read.offset) + read.len])
                .unwrap();
        }
        let verdict = step.finish_json().unwrap().unwrap();
        assert!(verdict.contains("\"supported\":true"), "{name}: {verdict}");
    }
}

#[test]
fn captured_assumed_2_12_modules_use_their_connector_and_technology_bytes() {
    // Compliance 00h assumes 2.12. The bytes, not the fixture name, choose the claim.
    let (lower, page) = qsfp_parts("finisar-ftl410qe3c-40g-sr4");
    assert_eq!(lower[1], 0);
    assert_eq!(page[130 - 128], 0x0c);
    assert_eq!(page[147 - 128] >> 4, 0);
    assert_eq!(
        (
            page[143 - 128],
            page[144 - 128],
            page[145 - 128],
            page[146 - 128]
        ),
        (50, 0, 0, 75)
    );
    let mut h = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &page)]),
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .unwrap();
    let standard = h.standard();
    assert_eq!(standard.reported_revision, 0);
    assert!(standard.assumed);
    assert_eq!(standard.decoded_revision.minor, 12);
    expect_reach(&mut h, Some(100.0), None, None, Some(150.0));

    let (lower, page) = qsfp_parts("synthetic-qsfp28-aoc-100g-sr4");
    assert_eq!(lower[1], 0);
    assert_eq!(page[130 - 128], 0x01); // SC, not cable assembly 23h
    assert_eq!(page[147 - 128] >> 4, 0);
    assert_eq!(page[146 - 128], 5);
    let mut h = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &page)]),
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .unwrap();
    assert!(h.standard().assumed);
    assert_eq!(h.standard().decoded_revision.minor, 12);
    expect_reach(&mut h, None, None, None, Some(10.0));
}

fn expect_qsfp_cable_and_om4(
    handle: &mut Xcvr,
    om4: Option<f64>,
    cable_actual: Option<f64>,
    context: &str,
) {
    assert!(
        !(om4.is_some() && cable_actual.is_some()),
        "{context}: dual interpretation is forbidden"
    );
    assert_eq!(
        exact_metres(handle, "reach.om4"),
        om4,
        "{context}: get(reach.om4)"
    );
    assert_eq!(
        exact_metres(handle, "reach.cable_actual"),
        cable_actual,
        "{context}: get(reach.cable_actual)"
    );
    let media = handle.media().unwrap();
    let reach = media.reach.as_ref();
    assert_eq!(reach.and_then(|r| r.om4), om4, "{context}: media.reach.om4");
    assert_eq!(
        reach.and_then(|r| r.cable_actual),
        cable_actual,
        "{context}: media.reach.cable_actual"
    );
}

#[test]
fn qsfp_cable_actual_uses_the_three_positive_pairings_at_one_metre() {
    for minor in [11, 12] {
        // Pairing 1: 23h (no separable connector) + known laser codes 0..=7, 9.
        for tech in [0x0, 0x1, 0x2, 0x3, 0x4, 0x5, 0x6, 0x7, 0x9] {
            let mut h = qsfp(minor, 0x23, tech, [0, 0, 7, 2]);
            expect_qsfp_cable_and_om4(
                &mut h,
                None,
                Some(2.0),
                &format!("2.{minor} conn=0x23 tech=0x{tech:x}"),
            );
            assert_eq!(exact_metres(&mut h, "reach.om1"), None);
            assert_eq!(exact_metres(&mut h, "reach.om2"), None);
            assert_eq!(exact_metres(&mut h, "reach.om3"), None);
        }
        // Pairing 2: 23h + known copper codes A..=F.
        // Pairing 3: 21h (copper pigtail) + known copper codes A..=F.
        for connector in [0x23, 0x21] {
            for tech in 0x0a..=0x0f {
                let mut h = qsfp(minor, connector, tech, [0, 0, 7, 2]);
                expect_qsfp_cable_and_om4(
                    &mut h,
                    None,
                    Some(2.0),
                    &format!("2.{minor} conn=0x{connector:02x} tech=0x{tech:x}"),
                );
                assert_eq!(exact_metres(&mut h, "reach.om1"), None);
                assert_eq!(exact_metres(&mut h, "reach.om2"), None);
                assert_eq!(exact_metres(&mut h, "reach.om3"), None);
            }
        }
        // Separable 850 nm VCSEL gives 4 m OM4 and never cable_actual.
        for connector in [0x07, 0x0c] {
            let mut h = qsfp(minor, connector, 0x0, [0, 0, 0, 2]);
            expect_qsfp_cable_and_om4(
                &mut h,
                Some(4.0),
                None,
                &format!("2.{minor} separable 850nm VCSEL conn=0x{connector:02x}"),
            );
        }
    }
}

#[test]
fn qsfp_cable_actual_boundary_codes_and_om4_contrast() {
    for minor in [11, 12] {
        for (connector, tech) in [(0x23, 0x0), (0x23, 0x0a), (0x21, 0x0a)] {
            for (raw, want) in [
                (0, None),
                (1, None),
                (2, Some(2.0)),
                (254, Some(254.0)),
                (255, None),
            ] {
                let mut h = qsfp(minor, connector, tech, [0, 0, 0, raw]);
                expect_qsfp_cable_and_om4(
                    &mut h,
                    None,
                    want,
                    &format!("2.{minor} conn=0x{connector:02x} tech=0x{tech:x} b146={raw}"),
                );
            }
        }
        // Contrast: OM4 treats raw 1 as exact 2 m, whereas cable omits 1 (sub-metre round-up).
        for (raw, want) in [
            (0, None),
            (1, Some(2.0)),
            (2, Some(4.0)),
            (254, Some(508.0)),
            (255, None),
        ] {
            let mut h = qsfp(minor, 0x07, 0x0, [0, 0, 0, raw]);
            expect_qsfp_cable_and_om4(
                &mut h,
                want,
                None,
                &format!("2.{minor} OM4 contrast b146={raw}"),
            );
        }
    }
}

#[test]
fn qsfp_cable_actual_rejects_unrecognised_contradictory_and_separable_non_vcsel() {
    for minor in [11, 12] {
        // 21h copper pigtail contradicted by any optical laser code.
        for tech in [0x0, 0x1, 0x2, 0x3, 0x4, 0x5, 0x6, 0x7, 0x9] {
            let mut h = qsfp(minor, 0x21, tech, [0, 0, 0, 2]);
            expect_qsfp_cable_and_om4(
                &mut h,
                None,
                None,
                &format!("2.{minor} conn=0x21 optical tech=0x{tech:x}"),
            );
        }
        // Undefined technology 0x8 with 23h or 21h.
        for connector in [0x23, 0x21] {
            let mut h = qsfp(minor, connector, 0x08, [0, 0, 0, 2]);
            expect_qsfp_cable_and_om4(
                &mut h,
                None,
                None,
                &format!("2.{minor} conn=0x{connector:02x} tech=0x8"),
            );
        }
        // Separable optical connector with non-VCSEL optics, undefined, or copper.
        for tech in 0x01..=0x0f {
            let mut h = qsfp(minor, 0x07, tech, [0, 0, 0, 2]);
            expect_qsfp_cable_and_om4(
                &mut h,
                None,
                None,
                &format!("2.{minor} conn=0x07 tech=0x{tech:x}"),
            );
        }
        // Unknown, reserved, vendor-specific, or other non-cable connectors.
        for connector in [0x00, 0x02, 0x05, 0x0e, 0x20, 0x22, 0x29, 0x80, 0xff] {
            for tech in [0x0, 0x4, 0x8, 0xa] {
                let mut h = qsfp(minor, connector, tech, [0, 0, 0, 2]);
                expect_qsfp_cable_and_om4(
                    &mut h,
                    None,
                    None,
                    &format!("2.{minor} conn=0x{connector:02x} tech=0x{tech:x}"),
                );
            }
        }
    }
}

#[test]
fn qsfp_cable_actual_respects_revisions_raw_access_and_assumed_2_12() {
    // Older Rev 2.8 must not infer cable_actual, while raw access remains intact.
    for (connector, tech) in [(0x23, 0x0a), (0x21, 0x0a), (0x23, 0x00)] {
        let mut older = qsfp(8, connector, tech, [0, 0, 0, 2]);
        expect_qsfp_cable_and_om4(&mut older, None, None, "2.8");
        assert_eq!(older.field("length_cable_or_om4", None).unwrap().raw, [2]);
    }

    // Raw 07h (Rev 2.5) must not infer cable_actual even with cable selectors and length.
    let (lower, mut page) = qsfp_parts("finisar-ftlc9551repm-100g-sr4");
    assert_eq!(lower[1], 0x07);
    page[130 - 128] = 0x23;
    page[147 - 128] = 0xa0;
    page[146 - 128] = 2;
    seal_base(&mut page);
    let mut rev25 = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &page)]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(rev25.standard().reported_revision, 0x07);
    assert_eq!(rev25.standard().decoded_revision.minor, 5);
    expect_qsfp_cable_and_om4(&mut rev25, None, None, "raw 07h (2.5)");
    assert_eq!(rev25.field("length_cable_or_om4", None).unwrap().raw, [2]);

    // Raw access retained in 2.11/2.12 including omitted codes 0, 1, 255.
    for raw in [0, 1, 2, 254, 255] {
        let mut cable = qsfp(12, 0x23, 0x0a, [0, 0, 0, raw]);
        assert_eq!(cable.field("length_cable_or_om4", None).unwrap().raw, [raw]);
    }

    // Compliance 00h with opt-in assumes 2.12.
    let (lower, mut page) = qsfp_parts("synthetic-qsfp-dac-40g-passive-cu");
    assert_eq!(lower[1], 0x00);
    assert_eq!(page[130 - 128], 0x21);
    assert_eq!(page[147 - 128] >> 4, 0x0a);
    assert_eq!(page[146 - 128], 0);
    let mut dac = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &page)]),
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .unwrap();
    assert!(dac.standard().assumed);
    assert_eq!(dac.standard().decoded_revision.minor, 12);
    expect_qsfp_cable_and_om4(&mut dac, None, None, "assumed 2.12 DAC b146=0");

    page[146 - 128] = 2;
    seal_base(&mut page);
    let mut dac2 = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &page)]),
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .unwrap();
    expect_qsfp_cable_and_om4(&mut dac2, None, Some(2.0), "assumed 2.12 DAC b146=2");

    // Captured AOC fixture has separable SC connector (01h) + 850nm VCSEL, so OM4=10m only.
    let (lower, page) = qsfp_parts("synthetic-qsfp28-aoc-100g-sr4");
    let mut aoc = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &page)]),
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .unwrap();
    expect_qsfp_cable_and_om4(&mut aoc, Some(10.0), None, "assumed 2.12 AOC SC");
}

#[test]
fn qsfp_cable_actual_support_does_not_read_the_length_byte() {
    let concept = Concept::from_name("reach.cable_actual").unwrap();
    for (minor, connector, tech, expected_supported) in [
        (12, 0x23, 0x00, true),
        (12, 0x23, 0x0a, true),
        (12, 0x21, 0x0a, true),
        (12, 0x21, 0x00, false),
        (12, 0x07, 0x00, false),
        (12, 0x23, 0x08, false),
        (8, 0x23, 0x0a, false),
    ] {
        let stem = format!("synthetic-sff8636-rev2-{minor}");
        let (lower, mut page) = qsfp_parts(&stem);
        page[130 - 128] = connector;
        page[147 - 128] = tech << 4;
        page[143 - 128..147 - 128].copy_from_slice(&[3, 5, 7, 2]);
        seal_base(&mut page);
        let mut image = lower.clone();
        image.extend_from_slice(&page);
        let handle = open_bytes(Bytes::Flat(&image), OpenOptions::default()).unwrap();
        let mut step = handle.begin_supports(concept);
        while let Some(read) = step.next_read().unwrap() {
            let start = u16::from(read.offset);
            let end = start + u16::try_from(read.len).unwrap();
            assert!(
                (143..147).all(|byte| !(start..end).contains(&byte)),
                "2.{minor} conn=0x{connector:02x} tech=0x{tech:x} support read {read:?} includes a length byte"
            );
            step.supply(&image[usize::from(read.offset)..usize::from(read.offset) + read.len])
                .unwrap();
        }
        let verdict = step.finish_json().unwrap().unwrap();
        assert!(
            verdict.contains(&format!("\"supported\":{expected_supported}")),
            "2.{minor} conn=0x{connector:02x} tech=0x{tech:x}: {verdict}"
        );
    }
}

#[test]
fn qsfp_smf_is_one_qualified_km_declaration() {
    // SFF-8636 2.11/2.12 §6.3.8 and Table 6-15; INF-8074i Rev 1.0,
    // Length (9 µm)-km: 255 means greater than 254 km, not exactly 255 km.
    for minor in [11, 12] {
        let stem = format!("synthetic-sff8636-rev2-{minor}");
        let (lower, mut page) = qsfp_parts(&stem);
        assert_eq!(lower[1], if minor == 11 { 0x09 } else { 0x0a });
        for (connector, transmitter, wire, expected) in [
            (0x07, 0x4, 2, Some(2_000.0)),
            (0x07, 0x4, 73, Some(73_000.0)),
            (0x07, 0x4, 254, Some(254_000.0)),
            (0x07, 0x4, 0, None),
            (0x07, 0x4, 1, None),
            (0x07, 0x4, 255, None),
            (0x23, 0x4, 73, None),
            (0x07, 0xa, 73, None),
        ] {
            page[130 - 128] = connector;
            page[142 - 128] = wire;
            page[147 - 128] = transmitter << 4;
            seal_base(&mut page);
            let mut h = open_bytes(
                Bytes::Pages(&[("lower", &lower), ("page-00h", &page)]),
                OpenOptions::default(),
            )
            .unwrap();
            let context = format!(
                "2.{minor} connector={connector:#x} transmitter={transmitter:#x} byte142={wire}"
            );
            assert_eq!(exact_metres(&mut h, "reach.smf"), expected, "{context}");
            assert_eq!(
                h.media().unwrap().reach.and_then(|reach| reach.smf),
                expected,
                "{context}: media"
            );
            assert_eq!(h.field("length_smf_km", None).unwrap().raw, [wire]);
        }
    }
}

#[test]
fn qsfp_smf_is_unchanged_before_revision_2_11() {
    for (connector, transmitter) in [(0x07, 0x4), (0x23, 0x4), (0x07, 0xa)] {
        let (lower, mut page) = qsfp_parts("synthetic-sff8636-rev2-8");
        page[130 - 128] = connector;
        page[142 - 128] = 2;
        page[147 - 128] = transmitter << 4;
        seal_base(&mut page);
        let mut older = open_bytes(
            Bytes::Pages(&[("lower", &lower), ("page-00h", &page)]),
            OpenOptions::default(),
        )
        .unwrap();
        assert_eq!(older.standard().decoded_revision.minor, 8);
        assert_eq!(exact_metres(&mut older, "reach.smf"), None);
        assert_eq!(older.field("length_smf_km", None).unwrap().raw, [2]);
    }
    let (lower, mut page) = qsfp_parts("finisar-ftlc9551repm-100g-sr4");
    assert_eq!(lower[1], 0x07);
    page[130 - 128] = 0x07;
    page[142 - 128] = 73;
    page[147 - 128] = 0x40;
    seal_base(&mut page);
    let mut rev25 = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &page)]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(rev25.standard().decoded_revision.minor, 5);
    assert_eq!(exact_metres(&mut rev25, "reach.smf"), None);
    assert_eq!(rev25.field("length_smf_km", None).unwrap().raw, [73]);
}

#[test]
fn qsfp_smf_support_does_not_read_byte_142_and_get_does_when_admitted() {
    let concept = Concept::from_name("reach.smf").unwrap();
    for (minor, connector, tech, supported, acquires) in [
        (12, 0x07, 0x04, true, true),
        (11, 0x0c, 0x00, true, true),
        (12, 0x23, 0x04, false, false),
        (12, 0x07, 0x0a, false, false),
        (8, 0x07, 0x04, false, false),
    ] {
        let stem = format!("synthetic-sff8636-rev2-{minor}");
        let (lower, mut page) = qsfp_parts(&stem);
        page[130 - 128] = connector;
        page[142 - 128] = 2;
        page[147 - 128] = tech << 4;
        seal_base(&mut page);
        let mut image = lower.clone();
        image.extend_from_slice(&page);
        let handle = open_bytes(Bytes::Flat(&image), OpenOptions::default()).unwrap();
        let context = format!("2.{minor} conn={connector:#x} tech={tech:#x}");
        let mut support = handle.begin_supports(concept);
        while let Some(read) = support.next_read().unwrap() {
            let start = u16::from(read.offset);
            let end = start + u16::try_from(read.len).unwrap();
            assert!(
                (start..end).all(|byte| byte != 142),
                "{context}: support read {read:?} includes byte 142"
            );
            support
                .supply(&image[usize::from(read.offset)..usize::from(read.offset) + read.len])
                .unwrap();
        }
        let verdict = support.finish_json().unwrap().unwrap();
        assert!(
            verdict.contains(&format!("\"supported\":{supported}")),
            "{context}: {verdict}"
        );
        let mut get = handle.begin_get(concept);
        let mut saw_length = false;
        loop {
            match get.next_read() {
                Ok(Some(read)) => {
                    let start = u16::from(read.offset);
                    let end = start + u16::try_from(read.len).unwrap();
                    if (start..end).contains(&142) {
                        saw_length = true;
                    }
                    get.supply(
                        &image[usize::from(read.offset)..usize::from(read.offset) + read.len],
                    )
                    .unwrap();
                }
                Ok(None) => break,
                Err(error) => {
                    assert!(
                        !acquires,
                        "{context}: get failed before the length byte: {error}"
                    );
                    assert_eq!(error.kind(), ErrorKind::Unsupported, "{context}: {error}");
                    break;
                }
            }
        }
        assert_eq!(saw_length, acquires, "{context}: get planned byte 142");
    }
}

#[test]
fn assumed_2_12_lc_laser_reports_byte_142_in_metres() {
    // The bytes, not the fixture name, select the claim.
    let (lower, page) = qsfp_parts("synthetic-qsfp28-bidi-100g-cwdm4");
    assert_eq!(lower[1], 0x00);
    assert_eq!(page[130 - 128], 0x07);
    assert_eq!(page[142 - 128], 2);
    assert_eq!(page[147 - 128] >> 4, 0x4);
    let mut h = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &page)]),
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .unwrap();
    assert!(h.standard().assumed);
    assert_eq!(h.standard().decoded_revision.minor, 12);
    assert_eq!(exact_metres(&mut h, "reach.smf"), Some(2_000.0));
}

// CMIS 3.0 Table 31; 4.0 Table 8-19; 5.0/5.1 Table 8-28;
// 5.2 Table 8-29; 5.3 Table 8-32; 5.4 Table 8-33.
fn cmis_assembly_fixture(stem: &str) -> (Vec<u8>, Vec<u8>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/cmis");
    let part = |page: &str| std::fs::read(dir.join(format!("{stem}.{page}.bin"))).unwrap();
    (part("lower"), part("page-00h"))
}

fn cmis_length_from_pages(lower: &[u8], upper: &[u8], revision: (u8, u8)) -> Option<f64> {
    let mut h = open_bytes(
        Bytes::Pages(&[("lower", lower), ("page-00h", upper)]),
        OpenOptions::default(),
    )
    .unwrap();
    let rev = h.standard().decoded_revision;
    assert_eq!(
        (rev.family, rev.major, rev.minor),
        (Family::Cmis, revision.0, revision.1)
    );
    let named = exact_metres(&mut h, "reach.cable_actual");
    assert_eq!(h.media().unwrap().reach.and_then(|r| r.cable_actual), named);
    named
}

fn cmis_editions() -> [(&'static str, (u8, u8)); 7] {
    [
        ("synthetic-cmis-3-0-qsfp-dd", (3, 0)),
        ("fboss-cmis-4-0-osfp-2x400g-dr4", (4, 0)),
        ("fboss-cmis-5-0-osfp-2x400g-fr4", (5, 0)),
        ("fboss-cmis-5-1-osfp-credo-800g-aec", (5, 1)),
        ("synthetic-cmis-5-2-qsfp-dd", (5, 2)),
        ("fboss-cmis-5-3-osfp-800g-zr", (5, 3)),
        ("synthetic-cmis-5-4-qsfp-dd-vdm", (5, 4)),
    ]
}

fn seal_cmis(upper: &mut [u8]) {
    upper[222 - 128] = upper[..222 - 128]
        .iter()
        .copied()
        .fold(0u8, u8::wrapping_add);
}

#[test]
fn cmis_5_1_captured_aec_reports_one_and_a_half_metres() {
    let (l, u) = cmis_assembly_fixture("fboss-cmis-5-1-osfp-credo-800g-aec");
    assert_eq!((l[85], u[211 - 128] & 31, u[202 - 128]), (4, 2, 0x0f));
    assert_eq!(cmis_length_from_pages(&l, &u, (5, 1)), Some(1.5));
}

#[test]
fn cmis_assembly_bound_is_the_whole_byte_and_zero_is_edition_local() {
    for (stem, revision) in cmis_editions() {
        let (mut l, mut u) = cmis_assembly_fixture(stem);
        l[85] = 3;
        u[211 - 128] = 2; // defined eight-lane far end in each edition
        for (raw, want) in [
            (0x3f, Some(6.3)),
            (0x7f, Some(63.0)),
            (0xbf, Some(630.0)),
            (0xfe, Some(6200.0)),
            (0xff, None),
            (0x00, (revision.0 < 5).then_some(0.0)),
            (0xc0, (revision.0 < 5).then_some(0.0)),
        ] {
            u[202 - 128] = raw;
            seal_cmis(&mut u);
            let got = cmis_length_from_pages(&l, &u, revision);
            match (got, want) {
                (Some(m), Some(expected)) if (m - expected).abs() < 1e-12 => (),
                (None, None) => (),
                _ => panic!(
                    "CMIS {revision:?}, byte 202 {raw:02x}: expected {want:?} m, got {got:?}"
                ),
            }
        }
    }
}

#[test]
fn cmis_assembly_admission_is_edition_specific_and_not_the_high_bits() {
    for (stem, revision) in cmis_editions() {
        let (mut lower, mut upper) = cmis_assembly_fixture(stem);
        let admit = |lower: &mut [u8], upper: &mut [u8], media: u8, lane: u8, raw: u8| {
            lower[85] = media;
            upper[211 - 128] = lane;
            upper[202 - 128] = raw;
            seal_cmis(upper);
            cmis_length_from_pages(lower, upper, revision)
        };
        let near = |got: Option<f64>, want: Option<f64>, detail: &str| match (got, want) {
            (Some(got), Some(want)) if (got - want).abs() < 1e-12 => {}
            (None, None) => {}
            _ => panic!("{revision:?} {detail}: expected {want:?}, got {got:?}"),
        };
        // Code 26 is a defined lane group in every edition. Code 27 is reserved
        // through 5.2 and a 16-lane far end from 5.3. Code 31 is custom or reserved.
        near(
            admit(&mut lower, &mut upper, 4, 26, 0x3f),
            Some(6.3),
            "code 26",
        );
        let code_27 = if revision >= (5, 3) { Some(6.3) } else { None };
        near(
            admit(&mut lower, &mut upper, 4, 27, 0x3f),
            code_27,
            "code 27",
        );
        near(admit(&mut lower, &mut upper, 4, 31, 0x3f), None, "code 31");
        // Bits 7:5 do not select the lane code. 0xE2 is reserved high bits plus code 2.
        near(
            admit(&mut lower, &mut upper, 3, 0xe2, 0x7f),
            Some(63.0),
            "high bits",
        );
        for media in [0x01, 0x02] {
            near(
                admit(&mut lower, &mut upper, media, 2, 0x3f),
                None,
                &format!("media {media:#x}"),
            );
        }
        for media in [0x03, 0x04] {
            near(
                admit(&mut lower, &mut upper, media, 0, 0x3f),
                None,
                &format!("media {media:#x} far end 0"),
            );
        }
    }
}

fn flat_image(lower: &[u8], upper: &[u8]) -> Vec<u8> {
    let mut image = lower.to_vec();
    image.extend_from_slice(upper);
    image
}

fn drive_until_done(step: &mut openxcvr::xcvr::Step, image: &[u8], forbidden: Option<u8>) -> bool {
    let mut saw = false;
    while let Some(read) = step.next_read().unwrap() {
        let start = u16::from(read.offset);
        let end = start + u16::try_from(read.len).unwrap();
        if let Some(byte) = forbidden {
            assert!(
                !(start..end).contains(&u16::from(byte)),
                "read {read:?} intersects byte {byte}"
            );
        }
        if (start..end).contains(&202) {
            saw = true;
        }
        step.supply(&image[usize::from(read.offset)..usize::from(read.offset) + read.len])
            .unwrap();
    }
    saw
}

#[test]
fn cmis_assembly_support_ignores_byte_202_and_get_reads_it_only_when_admitted() {
    let concept = Concept::from_name("reach.cable_actual").unwrap();
    for (stem, revision) in cmis_editions() {
        let (mut lower, mut upper) = cmis_assembly_fixture(stem);
        for (media, lane, raw, supported) in [
            (0x04, 2, 0xfe, true),
            (0x03, 2, 0xff, true),
            (0x04, 0, 0xfe, false),
            (0x02, 2, 0xfe, false),
            (0x04, 31, 0xfe, false),
        ] {
            lower[85] = media;
            upper[211 - 128] = lane;
            upper[202 - 128] = raw;
            seal_cmis(&mut upper);
            let image = flat_image(&lower, &upper);
            let handle = open_bytes(Bytes::Flat(&image), OpenOptions::default()).unwrap();
            let context = format!("{revision:?} media {media:#x} lane {lane} raw {raw:#x}");
            let mut support = handle.begin_supports(concept);
            assert!(
                !drive_until_done(&mut support, &image, Some(202)),
                "{context}: support touched 202"
            );
            let verdict = support.finish_json().unwrap().unwrap();
            assert!(
                verdict.contains(&format!("\"supported\":{supported}")),
                "{context}: {verdict}"
            );
            let mut get = handle.begin_get(concept);
            let mut saw = false;
            loop {
                match get.next_read() {
                    Ok(Some(read)) => {
                        let start = u16::from(read.offset);
                        let end = start + u16::try_from(read.len).unwrap();
                        if (start..end).contains(&202) {
                            saw = true;
                        }
                        get.supply(
                            &image[usize::from(read.offset)..usize::from(read.offset) + read.len],
                        )
                        .unwrap();
                    }
                    Ok(None) => break,
                    Err(error) => {
                        assert!(!supported, "{context}: {error}");
                        assert_eq!(error.kind(), ErrorKind::Unsupported, "{context}");
                        break;
                    }
                }
            }
            assert_eq!(saw, supported, "{context}: get planned byte 202");
            match (supported, raw) {
                (true, 0xfe) => assert_eq!(
                    handle_get(&image, concept).unwrap(),
                    Value::Quantity(6200.0),
                    "{context}"
                ),
                (true, 0xff) => {
                    assert_eq!(
                        handle_get(&image, concept).unwrap_err(),
                        ErrorKind::NotSupplied
                    );
                    let mut opened =
                        open_bytes(Bytes::Flat(&image), OpenOptions::default()).unwrap();
                    assert_eq!(opened.field("base_length", None).unwrap().raw, [0xff]);
                }
                (true, _) => unreachable!("{context}"),
                (false, _) => assert_eq!(
                    handle_get(&image, concept).unwrap_err(),
                    ErrorKind::Unsupported
                ),
            }
        }
    }
}

fn handle_get(image: &[u8], concept: Concept) -> Result<Value, ErrorKind> {
    let mut handle = open_bytes(Bytes::Flat(image), OpenOptions::default()).unwrap();
    match handle.get(concept) {
        Ok(named) => Ok(named.value),
        Err(error) => Err(error.kind()),
    }
}

fn cmis_view(parts: &[(u8, &[u8])]) -> Snapshot {
    let mut view = Snapshot {
        validity_interval: (MonoTime(0), MonoTime(1)),
        generation: ModuleGeneration(1),
        epoch: CacheEpoch(2),
        ranges: vec![],
    };
    for &(offset, bytes) in parts {
        view.ranges.push(RangeObservation {
            range: Range {
                address: 0x50,
                bank: 0,
                page: 0,
                offset,
                len: bytes.len() as u16,
            },
            outcome: RangeOutcome::Bytes(bytes.to_vec()),
            stamp: ObservationStamp {
                generation: view.generation,
                epoch: view.epoch,
                started_at: MonoTime(0),
                completed_at: MonoTime(1),
                source: ObservationSource::Supplied,
                freshness: Freshness::Fresh,
                consumed_effects: vec![],
            },
            requester: ReadRequester::PassiveInspection,
        });
    }
    view
}

fn plan_covers(plan: &pure::ReadPlan, byte: u8) -> bool {
    plan.reads.iter().any(|read| {
        let start = read.range.offset;
        let end = start.saturating_add(u8::try_from(read.range.len).unwrap_or(u8::MAX));
        (start..end).contains(&byte)
    })
}

#[test]
fn cmis_missing_qualifier_and_missing_length_stay_distinct() {
    let concept = Concept::from_name("reach.cable_actual").unwrap();
    let request = Request::Concept(concept);
    let standard =
        pure::standard(&cmis_view(&[(0, &[0x18, 0x51])]), OpenOptions::default()).unwrap();
    assert_eq!(
        (
            standard.decoded_revision.family,
            standard.decoded_revision.major,
            standard.decoded_revision.minor
        ),
        (Family::Cmis, 5, 1)
    );
    let revision_only = cmis_view(&[(0, &[0x18, 0x51])]);
    for plan in [
        pure::capability_plan(standard, Some(request), &revision_only).unwrap(),
        pure::read_plan(standard, request, &revision_only).unwrap(),
    ] {
        assert!(!plan_covers(&plan, 202), "{plan:?}");
        assert!(
            plan_covers(&plan, 85) || plan_covers(&plan, 211),
            "{plan:?}"
        );
    }
    assert_eq!(
        pure::supports(standard, concept, &revision_only).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );
    let wrong_media = cmis_view(&[(0, &[0x18, 0x51]), (85, &[0x02]), (211, &[2])]);
    assert!(pure::capability_plan(standard, Some(request), &wrong_media)
        .unwrap()
        .reads
        .is_empty());
    assert!(pure::read_plan(standard, request, &wrong_media)
        .unwrap()
        .reads
        .is_empty());
    assert_eq!(
        pure::supports(standard, concept, &wrong_media).unwrap(),
        Support::Unsupported(Reason::NotAdvertised)
    );
    assert_eq!(
        pure::get(standard, concept, &wrong_media)
            .unwrap_err()
            .kind(),
        ErrorKind::Unsupported
    );
    let mut qualified = cmis_view(&[(0, &[0x18, 0x51]), (85, &[0x04]), (211, &[2])]);
    assert!(pure::capability_plan(standard, Some(request), &qualified)
        .unwrap()
        .reads
        .is_empty());
    let planned = pure::read_plan(standard, request, &qualified).unwrap();
    assert!(plan_covers(&planned, 202), "{planned:?}");
    assert_eq!(
        pure::supports(standard, concept, &qualified).unwrap(),
        Support::Supported
    );
    assert_eq!(
        pure::get(standard, concept, &qualified).unwrap_err().kind(),
        ErrorKind::NotSupplied
    );
    qualified.ranges.push(RangeObservation {
        range: Range {
            address: 0x50,
            bank: 0,
            page: 0,
            offset: 202,
            len: 1,
        },
        outcome: RangeOutcome::Absent,
        stamp: ObservationStamp {
            generation: qualified.generation,
            epoch: qualified.epoch,
            started_at: MonoTime(0),
            completed_at: MonoTime(1),
            source: ObservationSource::Supplied,
            freshness: Freshness::Fresh,
            consumed_effects: vec![],
        },
        requester: ReadRequester::PassiveInspection,
    });
    assert_eq!(
        pure::supports(standard, concept, &qualified).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );
    for raw in [0xfe, 0xff] {
        let present = cmis_view(&[
            (0, &[0x18, 0x51]),
            (85, &[0x04]),
            (202, &[raw]),
            (211, &[2]),
        ]);
        assert_eq!(
            pure::supports(standard, concept, &present).unwrap(),
            Support::Supported,
            "byte {raw:#x}"
        );
        let capability = pure::capability_plan(standard, Some(request), &present).unwrap();
        assert!(
            !plan_covers(&capability, 202),
            "byte {raw:#x} support plan touched 202: {capability:?}"
        );
        match raw {
            0xfe => assert_eq!(
                pure::get(standard, concept, &present).unwrap(),
                Value::Quantity(6200.0)
            ),
            0xff => assert_eq!(
                pure::get(standard, concept, &present).unwrap_err().kind(),
                ErrorKind::NotSupplied
            ),
            _ => unreachable!(),
        }
    }
}

// CMIS 3.0 Table 39; 4.0 Table 8-27; 5.0/5.1 Table 8-38; 5.2 Table 8-39;
// 5.3 Table 8-44; 5.4 Table 8-45. Expected metres are the table factors,
// not a call into the decoder. Unlike legacy QSFP, OMn=255 is exact.
fn cmis_optical_pages(stem: &str) -> [Vec<u8>; 3] {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/cmis");
    ["lower", "page-00h", "page-01h"]
        .map(|page| std::fs::read(dir.join(format!("{stem}.{page}.bin"))).unwrap())
}

fn seal_cmis_page01(page: &mut [u8]) {
    page[255 - 128] = page[130 - 128..255 - 128]
        .iter()
        .copied()
        .fold(0u8, u8::wrapping_add);
}

fn cmis_optical_member(pages: &[Vec<u8>; 3], revision: (u8, u8), field: &str) -> Option<f64> {
    let mut handle = open_bytes(
        Bytes::Pages(&[
            ("lower", &pages[0]),
            ("page-00h", &pages[1]),
            ("page-01h", &pages[2]),
        ]),
        OpenOptions::default(),
    )
    .unwrap();
    let decoded = handle.standard().decoded_revision;
    assert_eq!(
        (decoded.family, decoded.major, decoded.minor),
        (Family::Cmis, revision.0, revision.1)
    );
    let named = exact_metres(&mut handle, field);
    let typed = handle.media().unwrap().reach.and_then(|reach| match field {
        "reach.smf" => reach.smf,
        "reach.om2" => reach.om2,
        "reach.om3" => reach.om3,
        "reach.om4" => reach.om4,
        "reach.om5" => reach.om5,
        other => panic!("untyped field {other}"),
    });
    assert_eq!(typed, named, "{field}");
    named
}

#[test]
fn cmis_smf_reaches_from_public_optical_captures() {
    for (stem, revision, connector, primary, extension, metres) in [
        (
            "fboss-cmis-4-0-osfp-2x400g-dr4",
            (4, 0),
            0x27,
            0x05,
            0,
            500.0,
        ),
        (
            "fboss-cmis-5-0-osfp-2x400g-fr4",
            (5, 0),
            0x07,
            0x43,
            0,
            3000.0,
        ),
        (
            "fboss-cmis-5-3-osfp-800g-zr",
            (5, 3),
            0x07,
            0xca,
            0xc0,
            5_000_000.0,
        ),
    ] {
        let pages = cmis_optical_pages(stem);
        assert_eq!(
            (
                pages[0][85],
                pages[1][203 - 128],
                pages[2][132 - 128],
                pages[2][137 - 128]
            ),
            (2, connector, primary, extension)
        );
        assert_eq!(
            cmis_optical_member(&pages, revision, "reach.smf"),
            Some(metres),
            "{stem}"
        );
    }
}

#[test]
fn cmis_multimode_maximum_octet_is_exact_not_a_sentinel() {
    let mut pages = cmis_optical_pages("fboss-cmis-5-3-osfp-800g-zr");
    pages[0][85] = 1;
    pages[2][133 - 128..=136 - 128].fill(255);
    seal_cmis_page01(&mut pages[2]);
    for (field, want) in [
        ("reach.om2", 255.0),
        ("reach.om3", 510.0),
        ("reach.om4", 510.0),
        ("reach.om5", 510.0),
    ] {
        assert_eq!(
            cmis_optical_member(&pages, (5, 3), field),
            Some(want),
            "{field}"
        );
    }
}

fn cmis_qualify(pages: &mut [Vec<u8>; 3], media: u8, connector: u8, flat: bool) {
    pages[0][2] = if flat {
        pages[0][2] | 0x80
    } else {
        pages[0][2] & !0x80
    };
    pages[0][85] = media;
    pages[1][203 - 128] = connector;
    seal_cmis(&mut pages[1]);
}

#[test]
fn cmis_length_factors_follow_each_edition_and_reject_reserved_selectors() {
    for (stem, revision) in cmis_editions() {
        let mut pages = cmis_optical_pages(stem);
        cmis_qualify(&mut pages, 2, 0x07, false);
        let expect = |primary: u8, extension: u8, pages: &mut [Vec<u8>; 3]| {
            pages[2][132 - 128] = primary;
            pages[2][137 - 128] = extension;
            seal_cmis_page01(&mut pages[2]);
            cmis_optical_member(pages, revision, "reach.smf")
        };
        assert_eq!(
            expect(0x05, 0, &mut pages),
            Some(500.0),
            "{revision:?} 100 m"
        );
        assert_eq!(
            expect(0x43, 0, &mut pages),
            Some(3000.0),
            "{revision:?} 1 km"
        );
        let selector_10 = if revision >= (5, 0) {
            Some(30_000.0)
        } else {
            None
        };
        assert_eq!(
            expect(0x83, 0, &mut pages),
            selector_10,
            "{revision:?} 10 km"
        );
        for (extension, factor) in [
            (0x00, 50_000),
            (0x40, 100_000),
            (0x80, 200_000),
            (0xc0, 500_000),
        ] {
            let want = (revision >= (5, 3)).then_some(f64::from(4 * factor));
            assert_eq!(
                expect(0xc4, extension, &mut pages),
                want,
                "{revision:?} extension {extension:#x}"
            );
        }
        assert_eq!(
            expect(0xc0, 0xc0, &mut pages),
            None,
            "{revision:?} zero base"
        );
        assert_eq!(expect(0x00, 0, &mut pages), None, "{revision:?} zero");
    }
}

#[test]
fn cmis_multimode_lengths_are_exact_only_for_paged_mmf() {
    for (stem, revision) in cmis_editions() {
        let mut pages = cmis_optical_pages(stem);
        cmis_qualify(&mut pages, 1, 0x07, false);
        pages[2][133 - 128..=136 - 128].fill(1);
        seal_cmis_page01(&mut pages[2]);
        assert_eq!(
            cmis_optical_member(&pages, revision, "reach.om5"),
            Some(2.0)
        );
        assert_eq!(
            cmis_optical_member(&pages, revision, "reach.om4"),
            Some(2.0)
        );
        assert_eq!(
            cmis_optical_member(&pages, revision, "reach.om3"),
            Some(2.0)
        );
        assert_eq!(
            cmis_optical_member(&pages, revision, "reach.om2"),
            Some(1.0)
        );
        pages[2][136 - 128] = 0;
        seal_cmis_page01(&mut pages[2]);
        assert_eq!(cmis_optical_member(&pages, revision, "reach.om2"), None);
        cmis_qualify(&mut pages, 2, 0x07, false);
        pages[2][136 - 128] = 255;
        seal_cmis_page01(&mut pages[2]);
        assert_eq!(cmis_optical_member(&pages, revision, "reach.om2"), None);
    }
}

#[test]
fn cmis_optical_reach_rejects_pigtail_unknown_and_nonmatching_media() {
    let mut pages = cmis_optical_pages("fboss-cmis-5-3-osfp-800g-zr");
    pages[2][132 - 128] = 0x05;
    pages[2][133 - 128..=136 - 128].fill(9);
    seal_cmis_page01(&mut pages[2]);
    for connector in [0x00, 0x0b, 0x23, 0x21] {
        cmis_qualify(&mut pages, 2, connector, false);
        assert_eq!(
            cmis_optical_member(&pages, (5, 3), "reach.smf"),
            None,
            "connector {connector:#x}"
        );
    }
    cmis_qualify(&mut pages, 1, 0x07, false);
    assert_eq!(cmis_optical_member(&pages, (5, 3), "reach.smf"), None);
    cmis_qualify(&mut pages, 4, 0x07, false);
    assert_eq!(cmis_optical_member(&pages, (5, 3), "reach.om5"), None);
    cmis_qualify(&mut pages, 2, 0x07, true);
    assert_eq!(cmis_optical_member(&pages, (5, 3), "reach.smf"), None);
}

fn cmis_part(page: u8, offset: u8, bytes: &[u8]) -> (u8, u8, Vec<u8>) {
    (page, offset, bytes.to_vec())
}

fn cmis_optical_view(parts: &[(u8, u8, Vec<u8>)]) -> Snapshot {
    let mut view = cmis_view(&[]);
    for (page, offset, bytes) in parts {
        view.ranges.push(RangeObservation {
            range: Range {
                address: 0x50,
                bank: 0,
                page: *page,
                offset: *offset,
                len: bytes.len() as u16,
            },
            outcome: RangeOutcome::Bytes(bytes.clone()),
            stamp: view
                .ranges
                .first()
                .map(|item| item.stamp.clone())
                .unwrap_or(ObservationStamp {
                    generation: view.generation,
                    epoch: view.epoch,
                    started_at: MonoTime(0),
                    completed_at: MonoTime(1),
                    source: ObservationSource::Supplied,
                    freshness: Freshness::Fresh,
                    consumed_effects: vec![],
                }),
            requester: ReadRequester::PassiveInspection,
        });
    }
    view
}

fn cmis_stamp(view: &Snapshot) -> ObservationStamp {
    ObservationStamp {
        generation: view.generation,
        epoch: view.epoch,
        started_at: MonoTime(0),
        completed_at: MonoTime(1),
        source: ObservationSource::Supplied,
        freshness: Freshness::Fresh,
        consumed_effects: vec![],
    }
}

fn covered_bytes(plan: &pure::ReadPlan) -> Vec<(u8, u8)> {
    let mut bytes = Vec::new();
    for read in &plan.reads {
        for offset in u32::from(read.range.offset)..read.range.end() {
            bytes.push((read.range.page, offset as u8));
        }
    }
    bytes
}

fn assert_no_length_payload(plan: &pure::ReadPlan, context: &str) {
    let bytes = covered_bytes(plan);
    assert!(
        bytes.iter().all(|&(page, offset)| {
            !((page == 0 && offset == 202) || (page == 1 && (132..=137).contains(&offset)))
        }),
        "{context}: {bytes:?}"
    );
}

fn cmis_at(revision: u8) -> (openxcvr::xcvr::Standard, Snapshot) {
    let head = cmis_part(0, 0, &[0x18, revision, 0x00]);
    let view = cmis_optical_view(&[head]);
    let standard = pure::standard(&view, OpenOptions::default()).unwrap();
    (standard, view)
}

#[test]
fn cmis_optical_capability_stops_before_length_bytes() {
    let concept = Concept::from_name("reach.smf").unwrap();
    let request = Request::Concept(concept);
    for revision in [0x30, 0x40, 0x50, 0x51, 0x52, 0x53, 0x54] {
        let (standard, revision_only) = cmis_at(revision);
        let capability = pure::capability_plan(standard, Some(request), &revision_only).unwrap();
        assert_no_length_payload(&capability, "revision only");
        let qualified = cmis_optical_view(&[
            cmis_part(0, 0, &[0x18, revision, 0x00]),
            cmis_part(0, 85, &[0x02]),
            cmis_part(0, 203, &[0x07]),
        ]);
        let capability = pure::capability_plan(standard, Some(request), &qualified).unwrap();
        assert!(capability.reads.is_empty(), "{revision:#x} {capability:?}");
        assert_eq!(
            pure::supports(standard, concept, &qualified).unwrap(),
            Support::Supported
        );
        let lengths = cmis_optical_view(&[
            cmis_part(0, 0, &[0x18, revision]),
            cmis_part(1, 132, &[0x05, 0, 0, 0, 0, 0xc0]),
        ]);
        assert_eq!(
            pure::supports(standard, concept, &lengths).unwrap(),
            Support::Unsupported(Reason::NotSupplied)
        );
    }
}

#[test]
fn cmis_named_smf_reads_132_then_137_only_for_a_nonzero_extension() {
    let concept = Concept::from_name("reach.smf").unwrap();
    let request = Request::Concept(concept);
    for (revision, extended) in [
        (0x30, false),
        (0x40, false),
        (0x50, false),
        (0x51, false),
        (0x52, false),
        (0x53, true),
        (0x54, true),
    ] {
        let (standard, _) = cmis_at(revision);
        let qualified = cmis_optical_view(&[
            cmis_part(0, 0, &[0x18, revision, 0x00]),
            cmis_part(0, 85, &[0x02]),
            cmis_part(0, 203, &[0x07]),
        ]);
        let primary = pure::read_plan(standard, request, &qualified).unwrap();
        assert_eq!(
            covered_bytes(&primary),
            vec![(1, 132)],
            "{revision:#x} first data round {primary:?}"
        );
        let mut with_primary = qualified.clone();
        with_primary.ranges.push(RangeObservation {
            range: Range {
                address: 0x50,
                bank: 0,
                page: 1,
                offset: 132,
                len: 1,
            },
            outcome: RangeOutcome::Bytes(vec![0xc4]),
            stamp: cmis_stamp(&with_primary),
            requester: ReadRequester::PassiveInspection,
        });
        // Byte 137 is already supplied and must still not be acquired before 5.3.
        with_primary.ranges.push(RangeObservation {
            range: Range {
                address: 0x50,
                bank: 0,
                page: 1,
                offset: 137,
                len: 1,
            },
            outcome: RangeOutcome::Bytes(vec![0xc0]),
            stamp: cmis_stamp(&with_primary),
            requester: ReadRequester::PassiveInspection,
        });
        let later = pure::read_plan(standard, request, &with_primary).unwrap();
        assert!(
            later.reads.is_empty(),
            "{revision:#x} supplied extension was reread: {later:?}"
        );
        if extended {
            assert_eq!(
                pure::get(standard, concept, &with_primary).unwrap(),
                Value::Quantity(2_000_000.0)
            );
        } else {
            assert_eq!(
                pure::get(standard, concept, &with_primary)
                    .unwrap_err()
                    .kind(),
                ErrorKind::NotSupplied
            );
        }
        let mut missing_extension = qualified.clone();
        missing_extension.ranges.push(RangeObservation {
            range: Range {
                address: 0x50,
                bank: 0,
                page: 1,
                offset: 132,
                len: 1,
            },
            outcome: RangeOutcome::Bytes(vec![0xc4]),
            stamp: cmis_stamp(&missing_extension),
            requester: ReadRequester::PassiveInspection,
        });
        let later = pure::read_plan(standard, request, &missing_extension).unwrap();
        if extended {
            assert_eq!(
                covered_bytes(&later),
                vec![(1, 137)],
                "{revision:#x} {later:?}"
            );
            assert_eq!(
                pure::supports(standard, concept, &missing_extension).unwrap(),
                Support::Supported
            );
        } else {
            assert!(
                later.reads.is_empty(),
                "{revision:#x} fetched 137: {later:?}"
            );
        }
        let mut zero = missing_extension.clone();
        zero.ranges.iter_mut().for_each(|item| {
            if item.range.page == 1 && item.range.offset == 132 {
                item.outcome = RangeOutcome::Bytes(vec![0xc0]);
            }
        });
        let zero_plan = pure::read_plan(standard, request, &zero).unwrap();
        assert!(
            !covered_bytes(&zero_plan).contains(&(1, 137)),
            "{revision:#x} zero base asked for 137: {zero_plan:?}"
        );
        if extended {
            let mut unavailable = missing_extension.clone();
            unavailable.ranges.push(RangeObservation {
                range: Range {
                    address: 0x50,
                    bank: 0,
                    page: 1,
                    offset: 137,
                    len: 1,
                },
                outcome: RangeOutcome::Absent,
                stamp: cmis_stamp(&unavailable),
                requester: ReadRequester::PassiveInspection,
            });
            let stopped = pure::read_plan(standard, request, &unavailable).unwrap();
            assert!(
                stopped.reads.is_empty(),
                "{revision:#x} retried 137: {stopped:?}"
            );
            assert_eq!(
                pure::supports(standard, concept, &unavailable).unwrap(),
                Support::Supported
            );
            assert_eq!(
                pure::get(standard, concept, &unavailable)
                    .unwrap_err()
                    .kind(),
                ErrorKind::NotSupplied
            );
        }
    }
}

#[test]
fn cmis_aggregate_multimode_lengths_share_one_round() {
    let record = Concept::from_name("reach").unwrap();
    let (standard, _) = cmis_at(0x53);
    let qualified = cmis_optical_view(&[
        cmis_part(0, 0, &[0x18, 0x53, 0x00]),
        cmis_part(0, 85, &[0x01]),
        cmis_part(0, 203, &[0x0c]),
    ]);
    let plan = pure::read_plan(standard, Request::Concept(record), &qualified).unwrap();
    assert_eq!(
        covered_bytes(&plan),
        vec![(1, 133), (1, 134), (1, 135), (1, 136)]
    );
    assert_eq!(plan.reads.len(), 1, "{plan:?}");
    let om2 = Concept::from_name("reach.om2").unwrap();
    let only = pure::read_plan(standard, Request::Concept(om2), &qualified).unwrap();
    assert_eq!(covered_bytes(&only), vec![(1, 136)], "{only:?}");
}
