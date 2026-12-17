//! Exact-edition witnesses for the advertised maximum, not live power draw.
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
fn watts(pages: &[(&str, &[u8])], family: Family, rev: (u8, u8)) -> Result<f64, ErrorKind> {
    let mut h = open_bytes(Bytes::Pages(pages), OpenOptions::default()).unwrap();
    let r = h.standard().decoded_revision;
    assert_eq!((r.family, r.major, r.minor), (family, rev.0, rev.1));
    let result = h
        .get(Concept::MaxPowerW)
        .map(|v| match v.value {
            Value::Quantity(w) => w,
            x => panic!("expected watts, got {x:?}"),
        })
        .map_err(|e| e.kind());
    assert_eq!(h.media().unwrap().max_power_w, result.ok());
    result
}
#[test]
fn cmis4_captured_maximum_is_seventeen_watts() {
    // CMIS 4.0 Table 8-18, byte 201: multiples of 0.25 W (rounded up on the module).
    let stem = "cmis/fboss-cmis-4-0-osfp-2x400g-dr4";
    let (l, u) = (page(stem, "lower"), page(stem, "page-00h"));
    assert_eq!((l[1], u[201 - 128]), (0x40, 68));
    assert_eq!(
        watts(&[("lower", &l), ("page-00h", &u)], Family::Cmis, (4, 0)),
        Ok(17.0)
    );
}
#[test]
fn qsfp_zero_is_unspecified_but_nonclass8_may_report() {
    // SFF-8636 2.11/2.12 §6.2.9 allow a non-class-8 module to report and reserve 00h for no report.
    for minor in [11, 12] {
        let stem = format!("sff-8636/synthetic-sff8636-rev2-{minor}");
        let (mut l, mut u) = (page(&stem, "lower"), page(&stem, "page-00h"));
        u[129 - 128] = 0; // Power class 1 (not 8); byte 107 is still meaningful when supplied.
        u[191 - 128] = u[..191 - 128].iter().fold(0u8, |s, b| s.wrapping_add(*b));
        for (wire, expected) in [
            (0, Err(ErrorKind::NotSupplied)),
            (15, Ok(1.5)),
            (255, Ok(25.5)),
        ] {
            l[107] = wire;
            assert_eq!(
                watts(
                    &[("lower", &l), ("page-00h", &u)],
                    Family::Sff8636,
                    (2, minor)
                ),
                expected
            );
            let mut h = open_bytes(
                Bytes::Pages(&[("lower", &l), ("page-00h", &u)]),
                OpenOptions::default(),
            )
            .unwrap();
            assert_eq!(h.field("max_power_consumption", None).unwrap().raw, [wire]);
        }
    }
}

#[test]
fn earlier_qsfp_does_not_interpret_byte_107() {
    let stem = "sff-8636/synthetic-sff8636-rev2-8";
    let (mut l, u) = (page(stem, "lower"), page(stem, "page-00h"));
    l[107] = 15;
    assert_eq!(
        watts(&[("lower", &l), ("page-00h", &u)], Family::Sff8636, (2, 8)),
        Err(ErrorKind::Unsupported)
    );
}

#[test]
fn sfp_a2_66_is_not_always_a_power_register() {
    // SFF-8472 12.3 Table 9-6 (Rx power polynomial); 12.4/12.5a §9.6 Table 9-11 (enhanced features).
    use ErrorKind::{NotSupplied, Unsupported};
    for (minor, level4, external, supply_a2, expected) in [
        (3, true, true, true, Err(Unsupported)),
        (3, true, false, true, Err(Unsupported)),
        (4, true, true, true, Err(Unsupported)),
        (5, true, true, true, Err(Unsupported)),
        (4, false, false, true, Err(Unsupported)),
        (5, false, false, true, Err(Unsupported)),
        (4, true, false, false, Err(NotSupplied)),
        (5, true, false, false, Err(NotSupplied)),
        (4, true, false, true, Ok(3.5)),
        (5, true, false, true, Ok(3.5)),
    ] {
        let stem = format!("sff-8472/synthetic-sff8472-rev12-{minor}");
        let (mut a0, mut a2) = (page(&stem, "a0h"), page(&stem, "a2h"));
        // Offer the same byte 64 in 12.3 to ensure it cannot opt in to 12.4 semantics.
        a0[64] = (a0[64] & !0x62) | if level4 { 0x62 } else { 0x22 };
        a0[92] = (a0[92] & !0x70) | if external { 0x50 } else { 0x60 };
        a0[95] = a0[64..95].iter().fold(0u8, |s, b| s.wrapping_add(*b));
        a2[66] = 35;
        a2[95] = a2[..95].iter().fold(0u8, |s, b| s.wrapping_add(*b));
        let mut pages = vec![("a0h", a0.as_slice())];
        if supply_a2 {
            pages.push(("a2h", a2.as_slice()));
        }
        assert_eq!(
            watts(&pages, Family::Sff8472, (12, minor)),
            expected,
            "12.{minor}, level4={level4}, external={external}, supply_a2={supply_a2}"
        );
    }
}
