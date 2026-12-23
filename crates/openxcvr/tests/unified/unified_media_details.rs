//! Power class, media technology, wavelength tolerance and CDR advertisement.
//!
//! Every expected value is written from the edition's own table, or comes from
//! the byte oracles in `support/independent.rs`; none is read from a binding.
use crate::independent::{self, MediaDetails};
use openxcvr::{
    core::rev::{Family, Rev},
    xcvr::{
        open_bytes, pure::Reason, pure::Support, Area, Bytes, Concept, ErrorKind, OpenOptions,
        Value,
    },
};

const CMIS: [Rev; 7] = [
    Rev::CMIS_3_0,
    Rev::CMIS_4_0,
    Rev::CMIS_5_0,
    Rev::CMIS_5_1,
    Rev::CMIS_5_2,
    Rev::CMIS_5_3,
    Rev::CMIS_5_4,
];
const NAMES: [&str; 7] = [
    "power_class",
    "media_technology",
    "wavelength_tolerance_nm",
    "tx_cdr_supported",
    "rx_cdr_supported",
    "tx_cdr_bypass_supported",
    "rx_cdr_bypass_supported",
];

/// A paged single-mode CMIS module at `rev`; only the bytes under test are set.
struct Cmis {
    lower: Vec<u8>,
    p00: Vec<u8>,
    p01: Vec<u8>,
}

impl Cmis {
    fn new(rev: Rev) -> Self {
        let (mut lower, mut p00) = (vec![0u8; 128], vec![0u8; 128]);
        (lower[0], lower[1], lower[85]) = (0x18, rev.major * 16 + rev.minor, 2);
        p00[0] = 0x18;
        Self {
            lower,
            p00,
            p01: vec![0; 128],
        }
    }
    fn open(&self) -> openxcvr::xcvr::Xcvr {
        open_bytes(
            Bytes::Pages(&[
                ("lower", &self.lower),
                ("page-00h", &self.p00),
                ("page-01h", &self.p01),
            ]),
            OpenOptions::default(),
        )
        .unwrap()
    }
    fn get(&self, name: &str) -> Option<Value> {
        value(&mut self.open(), name)
    }
    fn support(&self, name: &str) -> Support {
        self.open().supports(concept(name)).unwrap()
    }
}

fn concept(name: &str) -> Concept {
    Concept::from_name(name).unwrap_or_else(|| panic!("missing unified concept {name}"))
}

fn value(handle: &mut openxcvr::xcvr::Xcvr, name: &str) -> Option<Value> {
    match handle.get(concept(name)) {
        Ok(read) => Some(read.value),
        Err(e) if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::NotSupplied) => None,
        Err(e) => panic!("{name}: {e:?}"),
    }
}

fn technology(name: &'static str, unified: Option<&'static str>) -> Option<Value> {
    Some(Value::Enumeration {
        name: name.into(),
        unified,
    })
}

#[test]
fn new_concepts_follow_every_published_media_concept() {
    // Top-level media members in published order; codes are pinned in codegen.
    let media: Vec<_> = Concept::ALL
        .iter()
        .filter(|c| c.area() == Area::Media && !c.name().contains('.'))
        .map(|c| c.name())
        .collect();
    let mut want = vec![
        "connector",
        "reach",
        "max_power_w",
        "wavelength_nm",
        "media_type",
        "host_lane_count",
        "media_lane_count",
        "applications",
    ];
    want.extend(NAMES);
    assert_eq!(media, want);
}

#[test]
fn cmis_power_class_is_the_raw_code_plus_one_in_every_edition() {
    // 00h:200 bits 7:5, 000b..111b: Power class 1..8. Bits 4:0 are reserved.
    for rev in CMIS {
        let mut m = Cmis::new(rev);
        for raw in 0..8u8 {
            for reserved in [0, 0x1f] {
                m.p00[200 - 128] = raw << 5 | reserved;
                assert_eq!(
                    m.get("power_class"),
                    Some(Value::Count(u64::from(raw) + 1)),
                    "{rev:?} raw {raw}"
                );
            }
        }
        // Page 00h exists in flat memory too, for any media type.
        (m.lower[2], m.lower[85]) = (0x80, 3);
        assert_eq!(m.get("power_class"), Some(Value::Count(8)), "{rev:?} flat");
    }
}

#[test]
fn cmis_technology_follows_each_editions_own_code_list() {
    let base = [
        (0x00, "nm850_vcsel", "vcsel_850nm"),
        (0x01, "nm1310_vcsel", "vcsel_1310nm"),
        (0x02, "nm1550_vcsel", "vcsel_1550nm"),
        (0x03, "nm1310_fp_laser", "fp_1310nm"),
        (0x04, "nm1310_dfb_laser", "dfb_1310nm"),
        (0x05, "nm1550_dfb_laser", "dfb_1550nm"),
        (0x06, "nm1310_eml", "eml_1310nm"),
        (0x07, "nm1550_eml", "eml_1550nm"),
        (0x09, "nm1490_dfb_laser", "dfb_1490nm"),
        (0x0a, "passive_copper_unequalized", "copper_unequalized"),
        (0x0b, "passive_copper_equalized", "copper_passive_equalized"),
        (
            0x0c,
            "copper_near_far_limiting_active_equalizers",
            "copper_limiting_active_near_far",
        ),
        (
            0x0d,
            "copper_far_limiting_active_equalizers",
            "copper_limiting_active_far",
        ),
        (
            0x0e,
            "copper_near_limiting_active_equalizers",
            "copper_limiting_active_near",
        ),
    ];
    // CMIS 5.3 deprecates the code. Earlier editions do not.
    let linear_active = |rev| {
        let name = if rev >= Rev::CMIS_5_3 {
            "copper_linear_active_equalizers_deprecated"
        } else {
            "copper_linear_active_equalizers"
        };
        (0x0f, name, "copper_linear_active")
    };
    let tunable = [
        (0x10, "c_band_tunable_laser", "tunable_c_band"),
        (0x11, "l_band_tunable_laser", "tunable_l_band"),
    ];
    let linear = [
        (
            0x12,
            "copper_near_far_linear_active_equalizers",
            "copper_linear_active_near_far",
        ),
        (
            0x13,
            "copper_far_linear_active_equalizers",
            "copper_linear_active_far",
        ),
        (
            0x14,
            "copper_near_linear_active_equalizers",
            "copper_linear_active_near",
        ),
    ];
    for rev in CMIS {
        let mut m = Cmis::new(rev);
        let mut known = base.to_vec();
        known.push(linear_active(rev));
        if rev >= Rev::CMIS_5_0 {
            known.extend(tunable);
        }
        if rev >= Rev::CMIS_5_3 {
            known.extend(linear);
        }
        for code in 0..=u8::MAX {
            m.p00[212 - 128] = code;
            let got = m.get("media_technology");
            match known.iter().find(|(c, ..)| *c == code) {
                Some(&(_, name, unified)) => {
                    assert_eq!(got, technology(name, Some(unified)), "{rev:?} {code:#04x}");
                }
                None if code == 8 => assert_eq!(got, technology("others", None), "{rev:?}"),
                // A code this edition reserves is never read with a later list.
                None => match got {
                    Some(Value::Enumeration {
                        name,
                        unified: None,
                    }) if name.starts_with("reserved_") => {}
                    other => panic!("{rev:?} {code:#04x}: expected reserved, got {other:?}"),
                },
            }
        }
    }
}

#[test]
fn cmis_tolerance_is_paged_optical_and_nonzero() {
    // 01h:140-141, U16 in 0.005 nm. 251Ch and 002Fh are the standard's own
    // examples (3.0 §1.7.4.4, 4.0 §8.4.4): 47.5 nm and INT(0.236 nm * 200).
    for rev in CMIS {
        for (model, media, wire, want) in [
            (0, 1, 0x251cu16, Some(47.5)),
            (0, 2, 0x002f, Some(0.235)),
            (0, 2, 1300, Some(6.5)),
            (0, 2, 0xffff, Some(327.675)),
            (0, 2, 0, None),
            (0x80, 2, 1300, None),
            (0, 0, 1300, None),
            (0, 3, 1300, None),
            (0, 4, 1300, None),
            (0, 0x40, 1300, None),
        ] {
            let mut m = Cmis::new(rev);
            (m.lower[2], m.lower[85]) = (model, media);
            m.p01[140 - 128..142 - 128].copy_from_slice(&wire.to_be_bytes());
            let context = format!("{rev:?} model {model:#x} media {media} wire {wire:#06x}");
            match (m.get("wavelength_tolerance_nm"), want) {
                (Some(Value::Quantity(nm)), Some(want)) => {
                    assert!((nm - want).abs() < 1e-9, "{context}: {nm}")
                }
                (None, None) => {}
                (got, want) => panic!("{context}: expected {want:?}, got {got:?}"),
            }
        }
    }
}

#[test]
fn cmis_cdr_bypass_has_no_value_without_its_own_cdr() {
    // 01h:161 (Tx) and 01h:162 (Rx): bit 0 CDR supported, bit 1 bypass. The
    // bypass bit is defined only "if a CDR is supported".
    for rev in CMIS {
        for tx in 0..4u8 {
            for rx in 0..4u8 {
                let mut m = Cmis::new(rev);
                // The other bits of both bytes never leak into the result.
                (m.p01[161 - 128], m.p01[162 - 128]) = (tx | 0xfc, rx | 0xfc);
                for (side, bits) in [("tx", tx), ("rx", rx)] {
                    let context = format!("{rev:?} {side} {bits:02b}");
                    let cdr = bits & 1 != 0;
                    let bypass = format!("{side}_cdr_bypass_supported");
                    assert_eq!(
                        m.get(&format!("{side}_cdr_supported")),
                        Some(Value::Flag(cdr)),
                        "{context}"
                    );
                    assert_eq!(
                        m.get(&bypass),
                        cdr.then_some(Value::Flag(bits & 2 != 0)),
                        "{context}"
                    );
                    assert_eq!(
                        m.support(&bypass),
                        if cdr {
                            Support::Supported
                        } else {
                            Support::Unsupported(Reason::NotAdvertised)
                        },
                        "{context}"
                    );
                }
            }
        }
    }
}

#[test]
fn absence_carries_its_true_reason() {
    use Reason::*;
    let paged = &NAMES[2..];
    // Flat memory has no Page 01h: its bytes are not advertised, even if supplied.
    let mut flat = Cmis::new(Rev::CMIS_5_2);
    flat.lower[2] = 0x80;
    flat.p01.fill(0xff);
    for name in paged {
        assert_eq!(
            flat.support(name),
            Support::Unsupported(NotAdvertised),
            "{name}"
        );
        assert_eq!(flat.get(name), None, "{name}");
    }
    for name in &NAMES[..2] {
        assert_eq!(flat.support(name), Support::Supported, "{name}");
    }
    // Paged copper: no wavelength tolerance, but the CDR bits still hold.
    let mut copper = Cmis::new(Rev::CMIS_5_2);
    copper.lower[85] = 3;
    copper.p01[140 - 128..142 - 128].fill(1);
    assert_eq!(
        copper.support("wavelength_tolerance_nm"),
        Support::Unsupported(NotAdvertised)
    );
    assert_eq!(copper.support("tx_cdr_supported"), Support::Supported);
    // Paged memory without the Page 01h bytes is missing data, not absence.
    let m = Cmis::new(Rev::CMIS_5_2);
    let mut handle = open_bytes(
        Bytes::Pages(&[("lower", &m.lower), ("page-00h", &m.p00)]),
        OpenOptions::default(),
    )
    .unwrap();
    for name in paged {
        assert_eq!(
            handle.supports(concept(name)).unwrap(),
            Support::Unsupported(NotSupplied),
            "{name}"
        );
    }
}

fn qsfp(minor: u8) -> (Vec<u8>, Vec<u8>) {
    let (mut lower, mut upper) = (vec![0u8; 128], vec![0u8; 128]);
    // SFF-8636 Table 6-4 compliance codes: 09h is 2.11 and 0Ah is 2.12.
    (lower[0], lower[1], upper[0]) = (0x11, if minor == 11 { 9 } else { 10 }, 0x11);
    (lower, upper)
}

#[test]
fn qsfp_binds_cdr_technology_and_tolerance_in_the_verified_editions() {
    use Reason::*;
    // SFF-8636 2.11/2.12 Table 6-16 (byte 129), Table 6-20 (147 bits 7:4), §6.3.20.
    let table = [
        ("nm850_vcsel", "vcsel_850nm", true),
        ("nm1310_vcsel", "vcsel_1310nm", true),
        ("nm1550_vcsel", "vcsel_1550nm", true),
        ("nm1310_fp", "fp_1310nm", true),
        ("nm1310_dfb", "dfb_1310nm", true),
        ("nm1550_dfb", "dfb_1550nm", true),
        ("nm1310_eml", "eml_1310nm", true),
        ("nm1550_eml", "eml_1550nm", true),
        ("", "", false),
        ("nm1490_dfb", "dfb_1490nm", true),
        ("copper_unequalized", "copper_unequalized", false),
        (
            "copper_passive_equalized",
            "copper_passive_equalized",
            false,
        ),
        (
            "copper_near_far_limiting_active_equalizers",
            "copper_limiting_active_near_far",
            false,
        ),
        (
            "copper_far_limiting_active_equalizers",
            "copper_limiting_active_far",
            false,
        ),
        (
            "copper_near_limiting_active_equalizers",
            "copper_limiting_active_near",
            false,
        ),
        (
            "copper_linear_active_equalizers",
            "copper_linear_active",
            false,
        ),
    ];
    for minor in [11, 12] {
        for (code, &(name, unified, optical)) in table.iter().enumerate() {
            let (lower, mut upper) = qsfp(minor);
            upper[147 - 128] = (code as u8) << 4 | 0x0f;
            upper[188 - 128..190 - 128].copy_from_slice(&0x251cu16.to_be_bytes());
            // Tx CDR present, Rx CDR absent.
            upper[129 - 128] = 0b1000;
            let mut h = open_bytes(
                Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
                OpenOptions::default(),
            )
            .unwrap();
            let context = format!("2.{minor} technology {code:#x}");
            assert_eq!(
                value(&mut h, "media_technology"),
                if name.is_empty() {
                    None // "Other / Undefined" states no technology.
                } else {
                    technology(name, Some(unified))
                },
                "{context}"
            );
            match value(&mut h, "wavelength_tolerance_nm") {
                Some(Value::Quantity(nm)) if optical => assert!((nm - 47.5).abs() < 1e-9),
                None if !optical => {}
                other => panic!("{context}: {other:?}"),
            }
            assert_eq!(value(&mut h, "tx_cdr_supported"), Some(Value::Flag(true)));
            assert_eq!(value(&mut h, "rx_cdr_supported"), Some(Value::Flag(false)));
            // Not bound for this family; see the media area notes in the schema.
            for name in [
                "power_class",
                "tx_cdr_bypass_supported",
                "rx_cdr_bypass_supported",
            ] {
                assert_eq!(
                    h.supports(concept(name)).unwrap(),
                    Support::Unsupported(FamilyHasNone),
                    "{context} {name}"
                );
            }
        }
    }
    // An edition without a cached document is not read with a later table.
    let (mut lower, upper) = qsfp(12);
    lower[1] = 8; // SFF-8636 Table 6-4: 2.8 to 2.10
    let mut h = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &upper)]),
        OpenOptions::default(),
    )
    .unwrap();
    for name in [
        "media_technology",
        "wavelength_tolerance_nm",
        "tx_cdr_supported",
    ] {
        assert_eq!(
            h.supports(concept(name)).unwrap(),
            Support::Unsupported(RevisionHasNone),
            "{name}"
        );
    }
}

#[test]
fn sfp_states_none_of_the_details() {
    let mut a0 = vec![0u8; 128];
    (a0[0], a0[94]) = (3, 8);
    let mut h = open_bytes(Bytes::Pages(&[("a0h", &a0)]), OpenOptions::default()).unwrap();
    for name in NAMES {
        assert_eq!(
            h.supports(concept(name)).unwrap(),
            Support::Unsupported(Reason::FamilyHasNone),
            "{name}"
        );
    }
}

#[test]
fn captured_modules_match_the_independent_byte_oracle_in_every_edition() {
    let read = |h: &mut openxcvr::xcvr::Xcvr| MediaDetails {
        power_class: match value(h, "power_class") {
            Some(Value::Count(n)) => Some(n),
            None => None,
            other => panic!("{other:?}"),
        },
        technology: match value(h, "media_technology") {
            Some(Value::Enumeration { unified, .. }) => unified,
            None => None,
            other => panic!("{other:?}"),
        },
        tolerance_nm: match value(h, "wavelength_tolerance_nm") {
            Some(Value::Quantity(nm)) => Some((nm * 1000.0).round() as u64),
            None => None,
            other => panic!("{other:?}"),
        },
        cdr: [
            "tx_cdr_supported",
            "tx_cdr_bypass_supported",
            "rx_cdr_supported",
            "rx_cdr_bypass_supported",
        ]
        .map(|name| match value(h, name) {
            Some(Value::Flag(on)) => Some(on),
            None => None,
            other => panic!("{other:?}"),
        }),
    };
    let mut seen = 0;
    for fixture in independent::fixtures(Family::Cmis) {
        let image = fixture.connector_image();
        let page = independent::read_optional(&fixture.part("page-01h"));
        for rev in CMIS {
            let mut lower = image[..128].to_vec();
            lower[1] = rev.major * 16 + rev.minor;
            let mut pages = vec![("lower", &lower[..]), ("page-00h", &image[128..])];
            if let Some(page) = &page {
                pages.push(("page-01h", page));
            }
            let mut h = open_bytes(Bytes::Pages(&pages), OpenOptions::default()).unwrap();
            assert_eq!(h.standard().decoded_revision, rev);
            assert_eq!(
                read(&mut h),
                independent::cmis_media_details(&lower, &image[128..], page.as_deref(), rev),
                "{} {rev:?}",
                fixture.stem.display()
            );
            seen += 1;
        }
    }
    for fixture in independent::fixtures(Family::Sff8636) {
        let mut image = fixture.connector_image();
        for (code, rev) in [(9, Rev::SFF8636_2_11), (10, Rev::SFF8636_2_12)] {
            image[1] = code;
            let mut h = open_bytes(
                Bytes::Pages(&[("lower", &image[..128]), ("page-00h", &image[128..])]),
                OpenOptions::default(),
            )
            .unwrap();
            assert_eq!(
                read(&mut h),
                independent::sff8636_media_details(&image[128..], rev),
                "{} {rev:?}",
                fixture.stem.display()
            );
            seen += 1;
        }
    }
    assert!(seen > 100, "only {seen} witnesses");
}
