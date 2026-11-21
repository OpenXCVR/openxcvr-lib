//! Independent nominal wavelength witnesses; not tolerances or lane wavelengths.
use openxcvr::{
    core::rev::Family,
    xcvr::{open_bytes, Bytes, Concept, ErrorKind, OpenOptions, Value},
};
use std::path::Path;

fn page(stem: &str, suffix: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .join(format!("{stem}.{suffix}.bin")),
    )
    .unwrap()
}
fn check(pages: &[(&str, &[u8])], family: Family, major: u8, minor: u8, want: Option<f64>) {
    let mut h = open_bytes(Bytes::Pages(pages), OpenOptions::default()).unwrap();
    let rev = h.standard().decoded_revision;
    assert_eq!((rev.family, rev.major, rev.minor), (family, major, minor));
    let c = Concept::from_name("wavelength_nm").expect("missing unified concept wavelength_nm");
    match (want, h.get(c)) {
        (Some(want), Ok(read)) => match read.value {
            Value::Quantity(nm) => {
                assert!((nm - want).abs() < 1e-8, "expected {want} nm; got {nm}")
            }
            other => panic!("expected a wavelength quantity; got {other:?}"),
        },
        (None, Err(e)) if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::NotSupplied) => {}
        (want, got) => panic!("{family:?} {major}.{minor}: expected {want:?} nm, got {got:?}"),
    }
}
#[test]
fn cmis_reports_nominal_module_wavelength_not_channel_or_tolerance() {
    for (stem, major, minor, wire, nm) in [
        (
            "cmis/fboss-cmis-4-0-osfp-2x400g-dr4",
            4,
            0,
            [0x66, 0x6c],
            Some(1311.0),
        ),
        (
            "cmis/fboss-cmis-5-0-osfp-2x400g-fr4",
            5,
            0,
            [0x65, 0xa4],
            Some(1301.0),
        ),
        (
            "cmis/fboss-cmis-5-1-osfp-credo-800g-aec",
            5,
            1,
            [0, 0],
            None,
        ),
    ] {
        let (lower, p0, p1) = (
            page(stem, "lower"),
            page(stem, "page-00h"),
            page(stem, "page-01h"),
        );
        assert_eq!(&p1[10..12], wire.as_slice());
        check(
            &[("lower", &lower), ("page-00h", &p0), ("page-01h", &p1)],
            Family::Cmis,
            major,
            minor,
            nm,
        );
    }
}
#[test]
fn sfp_both_cable_flags_select_compliance_not_wavelength() {
    // SFF-8472 12.3/12.4/12.5a §8.1: both byte-8 bits 2 and 3 must be clear.
    for minor in [3, 4, 5] {
        for (flags, wire, nm) in [
            (0u8, 850u16, Some(850.0)),
            (4, 0x0100, None),
            (8, 0x0400, None),
        ] {
            let mut a0 = page(&format!("sff-8472/synthetic-sff8472-rev12-{minor}"), "a0h");
            a0[3..=10].fill(0);
            a0[2] = if flags == 0 { 7 } else { 0x21 };
            a0[6] = u8::from(flags == 0);
            a0[8] = flags;
            a0[60..62].copy_from_slice(&wire.to_be_bytes());
            a0[63] = a0[..63].iter().copied().fold(0, u8::wrapping_add);
            check(&[("a0h", &a0)], Family::Sff8472, 12, minor, nm);
        }
    }
}
#[test]
fn qsfp_copper_attenuation_is_not_a_wavelength() {
    // SFF-8636 2.11/2.12 §6.3.19. 0x4268 denotes 850 nm on a VCSEL;
    // the same two locations on copper are independent frequency-specific losses.
    for minor in [11, 12] {
        let stem = format!("sff-8636/synthetic-sff8636-rev2-{minor}");
        for (tech, wire, nm) in [
            (0u8, [0x42, 0x68], Some(850.0)),
            (10, [3, 7], None),
            (8, [0x42, 0x68], None),
        ] {
            let (lower, mut p0) = (page(&stem, "lower"), page(&stem, "page-00h"));
            p0[147 - 128] = (p0[147 - 128] & 0xf) | (tech << 4);
            p0[186 - 128..188 - 128].copy_from_slice(&wire);
            p0[191 - 128] = p0[..191 - 128].iter().copied().fold(0, u8::wrapping_add);
            check(
                &[("lower", &lower), ("page-00h", &p0)],
                Family::Sff8636,
                2,
                minor,
                nm,
            );
        }
    }
}

fn upper(stem: &str) -> Vec<u8> {
    // A missing Page 01h capture is 128 unimplemented bytes, never a value.
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .join(format!("{stem}.page-01h.bin")),
    )
    .unwrap_or_else(|_| vec![0; 128])
}

#[test]
fn cmis_worked_examples_and_every_paged_optical_edition() {
    // CMIS 5.0–5.4 §8.4.3: 0x77DD = 1534.25 nm; a multi-wavelength module may
    // report its range centre: INT(1302.36 nm x 20) = 0x65BF, which reads
    // 1302.35 nm; the wire word, not the prose, is the value.
    // CMIS 3.0 §1.7.4.3 / 4.0 §8.4.3: 0x6626 = 1307.5 nm.
    let zr = "cmis/fboss-cmis-5-3-osfp-800g-zr";
    let (lower, p0, mut p1) = (
        page(zr, "lower"),
        page(zr, "page-00h"),
        page(zr, "page-01h"),
    );
    assert_eq!(&p1[10..12], &[0x78, 0xea]); // 30954: captured 1547.7 nm
    check(
        &[("lower", &lower), ("page-00h", &p0), ("page-01h", &p1)],
        Family::Cmis,
        5,
        3,
        Some(1547.7),
    );
    for (wire, nm) in [
        ([0x77, 0xdd], Some(1534.25)),
        ([0x65, 0xbf], Some(1302.35)), // 26047
        ([0x66, 0x26], Some(1307.5)),
        ([0x00, 0x00], None),
    ] {
        p1[10..12].copy_from_slice(&wire);
        check(
            &[("lower", &lower), ("page-00h", &p0), ("page-01h", &p1)],
            Family::Cmis,
            5,
            3,
            nm,
        );
    }
    for (stem, minor) in [
        ("cmis/synthetic-cmis-3-0-qsfp-dd", 0),
        ("cmis/synthetic-cmis-5-2-qsfp-dd", 2),
        ("cmis/synthetic-cmis-5-4-qsfp-dd-vdm", 4),
    ] {
        let (major, mut lower, p0, mut p1) = (
            if minor == 0 { 3 } else { 5 },
            page(stem, "lower"),
            page(stem, "page-00h"),
            upper(stem),
        );
        assert_eq!(
            (lower[1], lower[2] & 0x80, lower[85]),
            (major * 16 + minor, 0, 0)
        );
        p1[10..12].copy_from_slice(&[0x66, 0x26]);
        // Media type undefined: the same bytes are not an optical reading.
        check(
            &[("lower", &lower), ("page-00h", &p0), ("page-01h", &p1)],
            Family::Cmis,
            major,
            minor,
            None,
        );
        lower[85] = 2;
        check(
            &[("lower", &lower), ("page-00h", &p0), ("page-01h", &p1)],
            Family::Cmis,
            major,
            minor,
            Some(1307.5),
        );
    }
}

#[test]
fn cmis_flat_memory_never_borrows_a_page_01h_value() {
    // CMIS 4.0 Table 8-2 byte 2 bit 7: flat memory implements Page 00h only.
    let stem = "cmis/fboss-cmis-4-0-qsfpdd-flatmem";
    let (mut lower, p0) = (page(stem, "lower"), page(stem, "page-00h"));
    assert_eq!(lower[2] & 0x80, 0x80);
    let mut p1 = vec![0u8; 128];
    p1[10..12].copy_from_slice(&[0x77, 0xdd]);
    for media_type in [3, 2] {
        lower[85] = media_type;
        check(
            &[("lower", &lower), ("page-00h", &p0), ("page-01h", &p1)],
            Family::Cmis,
            4,
            0,
            None,
        );
    }
}

#[test]
fn qsfp_only_named_optical_technologies_and_a_nonzero_word_report() {
    // SFF-8636 2.11/2.12 Table 6-20: 9 is 1490 nm DFB; F is copper.
    for minor in [11, 12] {
        let stem = format!("sff-8636/synthetic-sff8636-rev2-{minor}");
        for (tech, wire, nm) in [
            (9u8, [0x74, 0x68], Some(1490.0)),
            (15, [0x74, 0x68], None),
            (0, [0, 0], None),
        ] {
            let (lower, mut p0) = (page(&stem, "lower"), page(&stem, "page-00h"));
            p0[147 - 128] = (p0[147 - 128] & 0xf) | (tech << 4);
            p0[186 - 128..188 - 128].copy_from_slice(&wire);
            p0[191 - 128] = p0[..191 - 128].iter().copied().fold(0, u8::wrapping_add);
            check(
                &[("lower", &lower), ("page-00h", &p0)],
                Family::Sff8636,
                2,
                minor,
                nm,
            );
        }
    }
}

#[test]
fn sfp_both_flags_together_and_earlier_editions_stay_absent() {
    for minor in [3, 4, 5] {
        let mut a0 = page(&format!("sff-8472/synthetic-sff8472-rev12-{minor}"), "a0h");
        a0[3..=10].fill(0);
        a0[8] = 12; // passive and active cable bits together
        a0[60..62].copy_from_slice(&0x0300u16.to_be_bytes());
        a0[63] = a0[..63].iter().copied().fold(0, u8::wrapping_add);
        check(&[("a0h", &a0)], Family::Sff8472, 12, minor, None);
    }
    // The rule is bound from Rev 12.3; an earlier edition never borrows it.
    for (code, major, minor) in [(0x03, 10, 2), (0x05, 11, 0), (0x07, 11, 4)] {
        let mut a0 = page("sff-8472/synthetic-sff8472-rev12-5", "a0h");
        a0[94] = code;
        a0[3..=10].fill(0);
        a0[60..62].copy_from_slice(&850u16.to_be_bytes());
        a0[63] = a0[..63].iter().copied().fold(0, u8::wrapping_add);
        check(&[("a0h", &a0)], Family::Sff8472, major, minor, None);
    }
    for (code, major, minor) in [(0x03, 1, 3), (0x08, 2, 8)] {
        let stem = "sff-8636/synthetic-sff8636-rev2-11";
        let (mut lower, mut p0) = (page(stem, "lower"), page(stem, "page-00h"));
        lower[1] = code;
        p0[186 - 128..188 - 128].copy_from_slice(&0x4268u16.to_be_bytes());
        p0[191 - 128] = p0[..191 - 128].iter().copied().fold(0, u8::wrapping_add);
        check(
            &[("lower", &lower), ("page-00h", &p0)],
            Family::Sff8636,
            major,
            minor,
            None,
        );
    }
}
