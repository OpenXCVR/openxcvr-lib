//! Caller-directed witnesses. No live devices, clocks, or secret payload output.
use openxcvr::{
    core::{transport::Transport, types::management::ReadEffect, Rev},
    xcvr::{
        json, open_bytes, open_transport, Bytes, ErrorKind, FamilyModule, FieldData, OpenOptions,
        Page, PageSet, ReadRequest, Step, UnresolvedPage, UnresolvedReason, Xcvr, XcvrError,
    },
    ModuleError,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../../../tests/fixtures/", $name))
    };
}
const CMIS: &[(&str, &[u8])] = &[
    (
        "lower",
        fixture!("cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved.lower.bin"),
    ),
    (
        "page-00h",
        fixture!("cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved.page-00h.bin"),
    ),
    (
        "page-01h",
        fixture!("cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved.page-01h.bin"),
    ),
    (
        "page-02h",
        fixture!("cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved.page-02h.bin"),
    ),
    (
        "page-11h",
        fixture!("cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved.page-11h.bin"),
    ),
];
const QSFP_RECORDED: &[(&str, &[u8])] = &[
    (
        "lower",
        fixture!("sff-8636/finisar-ftl410qe3c-40g-sr4.lower.bin"),
    ),
    (
        "page-00h",
        fixture!("sff-8636/finisar-ftl410qe3c-40g-sr4.page-00h.bin"),
    ),
    (
        "page-01h",
        fixture!("sff-8636/finisar-ftl410qe3c-40g-sr4.page-01h.bin"),
    ),
    (
        "page-02h",
        fixture!("sff-8636/finisar-ftl410qe3c-40g-sr4.page-02h.bin"),
    ),
    (
        "page-03h",
        fixture!("sff-8636/finisar-ftl410qe3c-40g-sr4.page-03h.bin"),
    ),
];
const QSFP: &[(&str, &[u8])] = &[
    (
        "lower",
        fixture!("sff-8636/synthetic-sff8636-rev2-12.lower.bin"),
    ),
    (
        "page-00h",
        fixture!("sff-8636/synthetic-sff8636-rev2-12.page-00h.bin"),
    ),
    (
        "page-01h",
        fixture!("sff-8636/synthetic-sff8636-rev2-12.page-01h.bin"),
    ),
    (
        "page-02h",
        fixture!("sff-8636/synthetic-sff8636-rev2-12.page-02h.bin"),
    ),
    (
        "page-03h",
        fixture!("sff-8636/synthetic-sff8636-rev2-12.page-03h.bin"),
    ),
];
const SFP: &[(&str, &[u8])] = &[
    (
        "a0h",
        fixture!("sff-8472/finisar-ftlx8571d3bcl-mup0wb0.a0h.bin"),
    ),
    (
        "a2h",
        fixture!("sff-8472/finisar-ftlx8571d3bcl-mup0wb0.a2h.bin"),
    ),
];

fn capture(parts: &[(&str, &[u8])]) -> Xcvr {
    open_bytes(Bytes::Pages(parts), OpenOptions::default()).unwrap()
}

#[derive(Default)]
struct Recording {
    windows: BTreeMap<(u8, Page), Vec<u8>>,
    calls: Vec<ReadRequest>,
    fail_at: Option<u8>,
}

impl Recording {
    fn load(parts: &[(&str, &[u8])]) -> Self {
        let windows = parts
            .iter()
            .map(|&(label, bytes)| {
                let page = match label {
                    "lower" => Page::Lower,
                    "a0h" => Page::A0,
                    "a2h" => Page::A2,
                    l => Page::Upper(u8::from_str_radix(&l[5..7], 16).unwrap()),
                };
                ((0, page), bytes.to_vec())
            })
            .collect();
        Self {
            windows,
            ..Self::default()
        }
    }

    fn serve(&self, r: ReadRequest) -> Option<&[u8]> {
        let (p, origin) = match r.slave_addr {
            0xa0 => (Page::A0, 0),
            0xa2 => (Page::A2, 0),
            0x50 if self.windows.contains_key(&(0, Page::A0)) => (Page::A0, 0),
            0x50 if r.offset < 128 => (Page::Lower, 0),
            0x50 => (Page::Upper(r.page), 128),
            _ => return None,
        };
        let offset = usize::from(r.offset) - origin;
        self.windows.get(&(r.bank, p))?.get(offset..offset + r.len)
    }
}

#[derive(Clone)]
struct Script(Rc<RefCell<Recording>>);
impl Script {
    fn open(recording: Recording, options: OpenOptions) -> (Xcvr, Self) {
        let script = Self(Rc::new(RefCell::new(recording)));
        let xcvr = open_transport(script.clone(), options).unwrap();
        script.take_reads();
        (xcvr, script)
    }
    fn take_reads(&self) -> Vec<ReadRequest> {
        std::mem::take(&mut self.0.borrow_mut().calls)
    }
}
impl Transport for Script {
    fn read(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        let request = ReadRequest {
            slave_addr,
            page,
            bank,
            offset,
            len: buf.len(),
        };
        let mut script = self.0.borrow_mut();
        script.calls.push(request);
        if script.fail_at == Some(offset) {
            return Err(ModuleError::Io("synthetic transport sentinel".into()));
        }
        buf.copy_from_slice(
            script
                .serve(request)
                .ok_or_else(|| ModuleError::Io("unexpected synthetic read".into()))?,
        );
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("unexpected transport write")
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("unexpected transport probe")
    }
}

fn complete_sfp_a0() -> [u8; 256] {
    // The named recorded A0h file is only 128 bytes. Independently supply a
    // synthetic second window for the successful full-address test.
    let mut data = [0; 256];
    data[..128].copy_from_slice(SFP[0].1);
    for (i, b) in data[128..].iter_mut().enumerate() {
        *b = 255 - i as u8;
    }
    data
}

#[test]
fn passive_refuses_cmis_latches_before_prelude() {
    let (mut h, script) = Script::open(Recording::load(CMIS), OpenOptions::default());
    let e = h.field("module_state_changed_flag", None).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::StateChangingRead);
    assert!(e.message().contains("field_clearing(name, lane)"));
    assert_eq!(
        h.raw_page(0, Page::Lower).unwrap_err().kind(),
        ErrorKind::StateChangingRead
    );
    assert!(
        script.take_reads().is_empty(),
        "refusal must precede any read, including revision prelude"
    );
    let mut field = h.begin_field("module_state_changed_flag", None).unwrap();
    let mut page = h.begin_raw_page(0, Page::Lower).unwrap();
    for step in [&mut field, &mut page] {
        assert_eq!(step.next_read().unwrap(), None);
        assert_eq!(
            step.finish_json().unwrap().unwrap_err().kind(),
            ErrorKind::StateChangingRead
        );
    }
}

#[test]
fn clearing_cmis_returns_original_byte_and_never_reads_neighboring_latches() {
    let (mut h, script) = Script::open(Recording::load(CMIS), OpenOptions::default());
    let flag = h.field_clearing("module_state_changed_flag", None).unwrap();
    assert!(flag.raw == [CMIS[0].1[8]]);
    assert!(flag.value == FieldData::Raw(u64::from(CMIS[0].1[8] & 1)));
    assert_eq!(
        script
            .take_reads()
            .iter()
            .map(|r| (r.offset, r.len))
            .collect::<Vec<_>>(),
        [(0, 2), (8, 1)]
    );
    let lower = h.raw_page_clearing(0, Page::Lower).unwrap();
    assert!(lower.bytes == CMIS[0].1);
    assert_eq!(lower.offset, 0);
    assert_eq!(lower.effects, [ReadEffect::ClearOnRead]);
    assert_eq!(
        script
            .take_reads()
            .iter()
            .map(|r| (r.offset, r.len))
            .collect::<Vec<_>>(),
        [(0, 2), (2, 126)]
    );
    let masks: BTreeMap<_, _> = lower
        .write_only
        .iter()
        .map(|w| (w.offset, w.mask))
        .collect();
    assert_eq!(masks.get(&26), Some(&0x08));
    assert!((118..=125).all(|offset| masks.get(&offset) == Some(&0xff)));
}

#[test]
fn mixed_write_only_byte_preserves_readable_bits() {
    let (mut h, script) = Script::open(Recording::load(CMIS), OpenOptions::default());
    let field = h.field("low_pwr_request_sw", None).unwrap();
    assert!(field.value == FieldData::Raw(u64::from((CMIS[0].1[26] >> 4) & 1)));
    assert!(field.raw == [CMIS[0].1[26]]);
    assert_eq!(
        script.take_reads().last().map(|r| (r.offset, r.len)),
        Some((26, 1))
    );
    assert_eq!(
        h.field_clearing("software_reset", None).unwrap_err().kind(),
        ErrorKind::InvalidRequest
    );
    assert!(script.take_reads().is_empty());
}

#[test]
fn clearing_consents_to_sff8636_startup_acknowledgment() {
    let (mut h, script) = Script::open(Recording::load(QSFP), OpenOptions::default());
    assert_eq!(
        h.field("interrupt_deasserted", None).unwrap_err().kind(),
        ErrorKind::StateChangingRead
    );
    assert_eq!(
        h.raw_page(0, Page::Lower).unwrap_err().kind(),
        ErrorKind::StateChangingRead
    );
    assert!(script.take_reads().is_empty());
    let f = h.field_clearing("interrupt_deasserted", None).unwrap();
    assert!(f.raw == [QSFP[0].1[2]]);
    assert_eq!(
        script.take_reads().last().map(|r| (r.offset, r.len)),
        Some((2, 1))
    );
    let p = h.raw_page_clearing(0, Page::Lower).unwrap();
    assert!(p.bytes == QSFP[0].1);
    assert!(p.effects.contains(&ReadEffect::AcknowledgeStartupInterrupt));
    assert!(p.effects.contains(&ReadEffect::ClearOnRead));
}

#[test]
fn recorded_qsfp_unspecified_revision_requires_explicit_assumption() {
    assert_eq!(QSFP_RECORDED[0].1[1], 0);
    let err = open_bytes(Bytes::Pages(QSFP_RECORDED), OpenOptions::default())
        .err()
        .unwrap();
    assert_eq!(err.kind(), ErrorKind::UnknownRevision);
    let mut h = open_bytes(
        Bytes::Pages(QSFP_RECORDED),
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .unwrap();
    let flag = h.field_clearing("interrupt_deasserted", None).unwrap();
    assert!(flag.standard.assumed);
    assert!(flag.raw == [QSFP_RECORDED[0].1[2]]);
    let p = h.raw_page_clearing(0, Page::Lower).unwrap();
    assert!(p.bytes == QSFP_RECORDED[0].1);
}

#[test]
fn field_and_raw_page_map_the_same_bytes_across_families() {
    let a0 = complete_sfp_a0();
    let cmis_4: &[(&str, &[u8])] = &[
        (
            "lower",
            fixture!("cmis/fboss-cmis-4-0-qsfpdd-400g-dr4.lower.bin"),
        ),
        (
            "page-00h",
            fixture!("cmis/fboss-cmis-4-0-qsfpdd-400g-dr4.page-00h.bin"),
        ),
    ];
    for (parts, page, independent) in [
        (cmis_4, Page::Upper(0), cmis_4[1].1),
        (QSFP, Page::Upper(0), QSFP[1].1),
    ] {
        let (mut h, script) = Script::open(Recording::load(parts), OpenOptions::default());
        let field = h.field("vendor_name", None).unwrap();
        script.take_reads();
        let raw = h.raw_page(0, page).unwrap();
        assert_eq!(field.location.page, page);
        assert_eq!(field.standard, raw.standard);
        let i = usize::from(field.location.offset - raw.offset);
        assert!(raw.bytes == independent);
        let expected = &independent[i..i + usize::from(field.location.len)];
        assert!(field.raw == expected);
        let text = String::from_utf8_lossy(expected)
            .trim_end_matches([' ', '\0'])
            .to_owned();
        assert!(field.value == FieldData::Text(text));
    }

    // SFF-8472 passive fields in A0h 0..128 still read cleanly, while full
    // Page::A0 (vendor-specific 128..255) and Page::A2 (byte 111) declare
    // Unknown read effects and are refused without bus I/O.
    let (mut h, script) = Script::open(
        Recording::load(&[("a0h", a0.as_slice()), SFP[1]]),
        OpenOptions::default(),
    );
    let field = h.field("vendor_name", None).unwrap();
    assert_eq!(field.location.page, Page::A0);
    let i = usize::from(field.location.offset);
    let expected = &a0[i..i + usize::from(field.location.len)];
    assert!(field.raw == expected);
    script.take_reads();
    for (page, clearing) in [
        (Page::A0, false),
        (Page::A0, true),
        (Page::A2, false),
        (Page::A2, true),
    ] {
        let err = if clearing {
            h.raw_page_clearing(0, page).unwrap_err()
        } else {
            h.raw_page(0, page).unwrap_err()
        };
        assert_eq!(err.kind(), ErrorKind::StateChangingRead);
        assert!(script.take_reads().is_empty());
    }
}

#[test]
fn short_capture_is_not_padded_or_silently_omitted() {
    // A short passive upper page must fail NotSupplied rather than being
    // padded or silently omitted, while fields inside the present prefix decode.
    let short_qsfp = &QSFP[1].1[..64]; // Upper 00h stops before byte 192; vendor_name is 148..164.
    let mut h = capture(&[QSFP[0], ("page-00h", short_qsfp)]);
    assert!(h.field("vendor_name", None).is_ok());
    let e = h.raw_page(0, Page::Upper(0)).unwrap_err();
    assert_eq!(
        (e.kind(), e.subject()),
        (ErrorKind::NotSupplied, Some("page-00h"))
    );
    assert_eq!(h.family_pages().unwrap_err().kind(), ErrorKind::NotSupplied);
    assert_eq!(
        h.family_pages_clearing().unwrap_err().kind(),
        ErrorKind::NotSupplied
    );

    // SFF-8472 full pages declare Unknown read effects (A0h:128-255, A2h:111)
    // and are left out before length checks; fields in the present prefix still work.
    let mut h = capture(SFP);
    assert!(h.field("vendor_name", None).is_ok());
    assert_eq!(
        h.raw_page(0, Page::A0).unwrap_err().kind(),
        ErrorKind::StateChangingRead
    );
    let ps = h.family_pages().unwrap();
    assert!(ps.pages.is_empty());
    assert_eq!(ps.left_out.len(), 2);
    let ps_c = h.family_pages_clearing().unwrap();
    assert!(ps_c.pages.is_empty());
    assert_eq!(ps_c.left_out.len(), 2);

    // A present but short advertisement is not opaque schema metadata.
    let short = &CMIS[2].1[..34]; // 5.3 Page 01h stops before byte 162.
    let mut h = capture(&[CMIS[0], ("page-01h", short), ("page-19h", &[0; 128])]);
    let e = h.family_pages().unwrap_err();
    assert_eq!(
        (e.kind(), e.subject()),
        (ErrorKind::NotSupplied, Some("page-19h"))
    );
}

#[test]
fn banks_are_from_catalog_advertisements_not_from_the_transport_succeeding() {
    let mut recording = Recording::load(CMIS);
    let advertisement = &mut recording.windows.get_mut(&(0, Page::Upper(1))).unwrap()[142 - 128];
    *advertisement = (*advertisement & !3) | 1; // 5.3 code 01b: banks 0 and 1.
    recording
        .windows
        .insert((1, Page::Upper(0x11)), vec![0; 128]);
    let (mut h, script) = Script::open(recording, OpenOptions::default());
    let f = h.field("optical_power_tx", Some(9)).unwrap();
    assert_eq!(
        (f.lane, f.location.bank, f.location.offset),
        (Some(9), 1, 154)
    );
    let reads = script.take_reads();
    assert_eq!(
        reads.last().map(|r| (r.bank, r.page, r.offset, r.len)),
        Some((1, 0x11, 154, 2))
    );
    assert_eq!(
        h.field("optical_power_tx", Some(17)).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    assert!(script.take_reads().iter().all(|r| r.page != 0x11));
    assert_eq!(
        h.raw_page_clearing(2, Page::Upper(0x11))
            .unwrap_err()
            .kind(),
        ErrorKind::Unsupported
    );
    assert!(script.take_reads().iter().all(|r| r.page != 0x11));
}

#[test]
fn native_family_wraps_caller_transport_without_writes_or_cmis_reads() {
    for parts in [CMIS, QSFP, SFP] {
        let (mut h, script) = Script::open(Recording::load(parts), OpenOptions::default());
        let standard = h.standard();
        let family = h.family().unwrap();
        assert_eq!(family.standard, standard);
        let (detected, expected) = match family.module {
            FamilyModule::Cmis(m) => (m.detected_rev(), vec![]),
            FamilyModule::Sff8636(m) => (m.detected_rev().unwrap(), vec![(0x50, 0, 2)]),
            FamilyModule::Sff8472(m) => (m.detected_rev().unwrap(), vec![(0xa0, 94, 1)]),
        };
        assert_eq!(detected, standard.decoded_revision);
        assert_eq!(
            script
                .take_reads()
                .iter()
                .map(|r| (r.slave_addr, r.offset, r.len))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            capture(parts).family().err().unwrap().kind(),
            ErrorKind::InvalidRequest
        );
    }
    let mut recording = Recording::load(CMIS);
    recording.windows.get_mut(&(0, Page::Lower)).unwrap()[1] = 0x5f;
    let (mut h, script) = Script::open(
        recording,
        OpenOptions::default().with_assume_nearest_revision(true),
    );
    assert!(h.standard().assumed);
    assert_eq!(h.family().err().unwrap().kind(), ErrorKind::UnknownRevision);
    assert!(script.take_reads().is_empty());
    assert!(
        h.field("low_pwr_request_sw", None)
            .unwrap()
            .standard
            .assumed
    );
}

fn assert_partition(h: &Xcvr, set: &PageSet) {
    let keys = [
        set.pages
            .iter()
            .map(|w| (w.bank, w.page))
            .collect::<Vec<_>>(),
        set.left_out.iter().map(|w| (w.bank, w.page)).collect(),
        set.absent.clone(),
        set.unresolved.iter().map(|w| (w.bank, w.page)).collect(),
    ];
    for bucket in &keys {
        assert!(
            bucket.windows(2).all(|w| w[0] < w[1]),
            "unsorted or repeated: {bucket:?}"
        );
    }
    let mut all: Vec<_> = keys.into_iter().flatten().collect();
    all.sort_unstable();
    assert_eq!(all, h.catalog_pages());
}

fn assert_clearing_delta(passive: &PageSet, clearing: &PageSet) {
    assert_eq!(passive.absent, clearing.absent);
    assert_eq!(passive.unresolved, clearing.unresolved);
    let mut expected: Vec<_> = passive.pages.iter().map(|p| (p.bank, p.page)).collect();
    for p in &passive.left_out {
        if p.effects.iter().all(|effect| {
            matches!(
                effect,
                ReadEffect::ClearOnRead | ReadEffect::AcknowledgeStartupInterrupt
            )
        }) {
            assert_eq!(p.use_instead, Some("family_pages_clearing()"));
            expected.push((p.bank, p.page));
        } else {
            assert_eq!(p.use_instead, None);
            assert!(clearing.left_out.contains(p));
        }
    }
    expected.sort_unstable();
    assert_eq!(
        clearing
            .pages
            .iter()
            .map(|p| (p.bank, p.page))
            .collect::<Vec<_>>(),
        expected
    );
    assert!(clearing
        .left_out
        .iter()
        .all(|p| p.use_instead.is_none() && passive.left_out.contains(p)));
}

fn covers(r: &ReadRequest, offset: u8) -> bool {
    r.offset <= offset && usize::from(offset - r.offset) < r.len
}

#[test]
fn captured_family_pages_only_return_complete_catalog_windows() {
    let a0 = complete_sfp_a0();
    for parts in [CMIS, QSFP, &[("a0h", &a0), SFP[1]]] {
        let mut h = capture(parts);
        let passive = h.family_pages().unwrap();
        let clearing = h.family_pages_clearing().unwrap();
        assert_partition(&h, &passive);
        assert_partition(&h, &clearing);
        assert_clearing_delta(&passive, &clearing);
        assert!(passive.unresolved.is_empty());
        assert!(json::page_set(&passive)
            .unwrap()
            .ends_with(",\"unresolved\":[]}"));
        if parts[0].0 == "lower" {
            assert!(passive.left_out.iter().any(|p| {
                p.page == Page::Lower && p.use_instead == Some("family_pages_clearing()")
            }));
            assert!(clearing.pages.iter().any(|p| p.page == Page::Lower));
            assert!(!clearing.absent.is_empty());
        }
        for p in passive.pages.iter().chain(&clearing.pages) {
            assert!(
                p.bytes
                    == parts
                        .iter()
                        .find(|(label, _)| *label == p.page.label())
                        .unwrap()
                        .1
            );
            assert_eq!(p.standard, h.standard());
        }
        for &(bank, page) in &clearing.absent {
            assert!(!clearing
                .pages
                .iter()
                .any(|p| (p.bank, p.page) == (bank, page)));
        }
    }
}

fn finish(step: Step, data: &Recording) -> Result<String, XcvrError> {
    finish_recording(step, data, &mut Vec::new())
}

fn finish_recording(
    mut step: Step,
    data: &Recording,
    reads: &mut Vec<ReadRequest>,
) -> Result<String, XcvrError> {
    while let Some(r) = step.next_read().unwrap() {
        assert_eq!(step.next_read().unwrap(), Some(r));
        reads.push(r);
        step.supply(data.serve(r).expect("fixture supplies planned range"))
            .unwrap();
    }
    step.finish_json().unwrap()
}

#[test]
fn all_six_steps_match_direct_canonical_json_over_supplied_bytes() {
    let mut h = capture(CMIS);
    let data = Recording::load(CMIS);
    let expected = json::field(&h.field("vendor_name", None).unwrap()).unwrap();
    assert!(finish(h.begin_field("vendor_name", None).unwrap(), &data).unwrap() == expected);
    let expected =
        json::field(&h.field_clearing("module_state_changed_flag", None).unwrap()).unwrap();
    assert!(
        finish(
            h.begin_field_clearing("module_state_changed_flag", None)
                .unwrap(),
            &data
        )
        .unwrap()
            == expected
    );
    let expected = json::raw_page(&h.raw_page(0, Page::Upper(1)).unwrap()).unwrap();
    assert!(finish(h.begin_raw_page(0, Page::Upper(1)).unwrap(), &data).unwrap() == expected);
    let expected = json::raw_page(&h.raw_page_clearing(0, Page::Lower).unwrap()).unwrap();
    assert!(finish(h.begin_raw_page_clearing(0, Page::Lower).unwrap(), &data).unwrap() == expected);
    let expected = json::page_set(&h.family_pages().unwrap()).unwrap();
    assert!(finish(h.begin_family_pages(), &data).unwrap() == expected);
    let expected = json::page_set(&h.family_pages_clearing().unwrap()).unwrap();
    assert!(finish(h.begin_family_pages_clearing(), &data).unwrap() == expected);
}

#[test]
fn invalid_requests_and_missing_pages_are_distinguished() {
    let mut cmis = capture(CMIS);
    for (name, lane) in [
        ("not_a_field", None),
        ("page_checksum", None),
        ("vendor_*", None),
        ("optical_power_tx", None),
        ("vendor_name", Some(1)),
        ("optical_power_tx", Some(0)),
    ] {
        assert_eq!(
            cmis.field(name, lane).unwrap_err().kind(),
            ErrorKind::InvalidRequest,
            "{name}"
        );
    }
    let e = cmis.field("abnormal_fw_indication_flag", None).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Unsupported);
    assert!(cmis.field("00h.vendor_name", None).is_ok());
    assert_eq!(
        cmis.raw_page(0, Page::A0).unwrap_err().kind(),
        ErrorKind::InvalidRequest
    );
    assert_eq!(
        cmis.raw_page(1, Page::Upper(0)).unwrap_err().kind(),
        ErrorKind::InvalidRequest
    );
    let e = cmis.raw_page(0, Page::Upper(0x0c)).unwrap_err();
    assert_eq!(
        (e.kind(), e.subject()),
        (ErrorKind::NotSupplied, Some("page-0ch"))
    );
    let mut h = capture(SFP);
    assert_eq!(
        h.raw_page(0, Page::Upper(1)).unwrap_err().kind(),
        ErrorKind::InvalidRequest
    );
    assert_eq!(
        h.field("page_a2h_01h_user_eeprom.user_eeprom", None)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidRequest
    );
    assert_eq!(
        h.field("rx_power", Some(100)).unwrap_err().kind(),
        ErrorKind::InvalidRequest
    );
}

#[test]
fn clearing_error_names_possible_effect_only_after_attempting_the_read() {
    let (mut h, script) = Script::open(Recording::load(CMIS), OpenOptions::default());
    script.0.borrow_mut().fail_at = Some(0);
    let e = h
        .field_clearing("module_state_changed_flag", None)
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Transport);
    assert!(!e.message().contains("may have caused"));
    script.0.borrow_mut().fail_at = Some(8);
    let e = h
        .field_clearing("module_state_changed_flag", None)
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Transport);
    assert!(e.message().contains("may have caused: clear_on_read"));
    assert!(!e.message().contains("synthetic transport sentinel"));
    let mut step = h
        .begin_field_clearing("module_state_changed_flag", None)
        .unwrap();
    assert_eq!(step.next_read().unwrap().unwrap().offset, 1);
    step.supply(&[0x53]).unwrap();
    assert_eq!(step.next_read().unwrap().unwrap().offset, 8);
    step.supply_failure(Some("synthetic caller sentinel"))
        .unwrap();
    let e = step.finish_json().unwrap().unwrap_err();
    assert!(e.message().contains("may have caused: clear_on_read"));
    assert!(!e.message().contains("synthetic caller sentinel"));
}

#[test]
fn named_revision_boundaries_do_not_inherit_later_fields() {
    for (reported, expected) in [
        (0x52, Rev::CMIS_5_2),
        (0x53, Rev::CMIS_5_3),
        (0x54, Rev::CMIS_5_4),
    ] {
        let mut lower = [0; 128];
        lower[0] = 0x18;
        lower[1] = reported;
        let mut h = capture(&[("lower", &lower)]);
        // The current catalog marks module_state_changed_flag CoR even in
        // 5.2, so never assume the older module is safe to read passively.
        assert_eq!(
            h.field("module_state_changed_flag", None)
                .unwrap_err()
                .kind(),
            ErrorKind::StateChangingRead
        );
        let f = h.field_clearing("module_state_changed_flag", None).unwrap();
        assert_eq!(
            (f.standard.reported_revision, f.standard.decoded_revision),
            (reported, expected)
        );
        assert_eq!(
            h.field("abnormal_fw_indication_flag", None)
                .unwrap_err()
                .kind(),
            if reported == 0x54 {
                ErrorKind::StateChangingRead
            } else {
                ErrorKind::Unsupported
            }
        );
    }
}

#[test]
fn live_shaped_page_set_never_selects_an_unadvertised_window() {
    let mut recording = Recording::load(CMIS);
    recording.windows.get_mut(&(0, Page::Lower)).unwrap()[2] |= 0x80; // 5.3 FlatMem
    let (mut h, script) = Script::open(recording, OpenOptions::default());
    let passive = h.family_pages().unwrap();
    assert_eq!(
        passive.pages.iter().map(|p| p.page).collect::<Vec<_>>(),
        [Page::Upper(0)]
    );
    assert!(passive.absent.contains(&(0, Page::Upper(1))));
    assert!(passive.unresolved.is_empty());
    assert_eq!(
        script
            .take_reads()
            .iter()
            .map(|r| (r.page, r.offset, r.len))
            .collect::<Vec<_>>(),
        [(0, 2, 1), (0, 0, 2), (0, 128, 128)]
    );
    let clearing = h.family_pages_clearing().unwrap();
    assert_eq!(
        clearing.pages.iter().map(|p| p.page).collect::<Vec<_>>(),
        [Page::Lower, Page::Upper(0)]
    );
    assert_partition(&h, &passive);
    assert_partition(&h, &clearing);
    assert_clearing_delta(&passive, &clearing);
    assert!(json::page_set(&passive)
        .unwrap()
        .ends_with(",\"unresolved\":[]}"));
    let reads = script.take_reads();
    assert_eq!(reads[0].offset, 2); // Passive layout before the clearing window.
    assert!(reads.iter().all(|r| r.page == 0));
    assert!(reads[1..].iter().any(|r| covers(r, 8)));
    let e = h.raw_page(0, Page::Upper(1)).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Unsupported);
    assert!(script.take_reads().iter().all(|r| r.page == 0));
}

#[test]
fn unresolved_sff_layout_is_not_probed_or_misreported_as_absent() {
    let (mut h, script) = Script::open(Recording::load(QSFP), OpenOptions::default());
    let e = h.raw_page_clearing(0, Page::Upper(3)).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Unsupported);
    assert!(e.message().contains("presence is unknown"));
    assert!(script.take_reads().is_empty());
}

#[test]
fn live_paged_cmis_53_returns_proven_windows() {
    use UnresolvedReason::*;
    let mut recording = Recording::load(CMIS);
    assert_eq!(recording.windows[&(0, Page::Lower)][1], 0x53);
    assert_eq!(recording.windows[&(0, Page::Lower)][2] & 0x80, 0);
    // Mandatory for paged CMIS, but not in the named recording.
    recording
        .windows
        .insert((0, Page::Upper(0x10)), vec![0; 128]);
    let adv = recording.windows.get_mut(&(0, Page::Upper(1))).unwrap();
    // Script only the mandatory windows and VCS. The original recording
    // advertises additional windows for which it has no bytes.
    adv.fill(0);
    adv[162 - 128] = 0x80;
    let (mut h, script) = Script::open(recording, OpenOptions::default());
    assert_eq!(h.standard().decoded_revision, Rev::CMIS_5_3);
    let passive = h.family_pages().unwrap();
    let mut expected = [0x0c, 0x0d]
        .into_iter()
        .map(|page| UnresolvedPage {
            bank: 0,
            page: Page::Upper(page),
            reason: AdvertisementUndefinedAtRevision,
        })
        .collect::<Vec<_>>();
    for bank in 0..=3 {
        for page in [0x18, 0x19, 0x60, 0x61, 0x62, 0x6d] {
            let reason = if page <= 0x19 {
                NoPassiveAdvertisement
            } else {
                AdvertisementUndefinedAtRevision
            };
            expected.push(UnresolvedPage {
                bank,
                page: Page::Upper(page),
                reason,
            });
        }
    }
    expected.sort_by_key(|w| (w.bank, w.page));
    assert_eq!(passive.unresolved, expected);
    assert_eq!(
        passive.pages.iter().map(|p| p.page).collect::<Vec<_>>(),
        [
            Page::Upper(0),
            Page::Upper(1),
            Page::Upper(2),
            Page::Upper(0x10)
        ]
    );
    let passive_reads = script.take_reads();
    let clearing = h.family_pages_clearing().unwrap();
    let clearing_reads = script.take_reads();
    assert_partition(&h, &passive);
    assert_partition(&h, &clearing);
    assert_clearing_delta(&passive, &clearing);
    for r in passive_reads.iter().chain(&clearing_reads) {
        assert!(expected
            .iter()
            .all(|w| (r.bank, Page::Upper(r.page)) != (w.bank, w.page)));
    }
    assert!(passive_reads
        .iter()
        .all(|r| r.offset >= 128 || !covers(r, 8)));
    assert!(clearing_reads.starts_with(&passive_reads));
    assert!(clearing_reads[passive_reads.len()..]
        .iter()
        .any(|r| r.offset < 128 && covers(r, 8)));
    let data = script.0.borrow();
    for (set, step) in [
        (&passive, h.begin_family_pages()),
        (&clearing, h.begin_family_pages_clearing()),
    ] {
        for p in &set.pages {
            assert!(p.bytes == data.windows[&(p.bank, p.page)]);
        }
        let json = json::page_set(set).unwrap();
        let unresolved_json = expected
            .iter()
            .map(|w| {
                let token = if w.reason == AdvertisementUndefinedAtRevision {
                    "advertisement_undefined_at_revision"
                } else {
                    "no_passive_advertisement"
                };
                format!(
                    r#"{{"bank":{},"page":"{}","reason":"{}"}}"#,
                    w.bank,
                    w.page.label(),
                    token
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        assert!(json.ends_with(&format!(r#","unresolved":[{unresolved_json}]}}"#)));
        assert!(finish(step, &data).unwrap() == json);
    }
    drop(data);
    for (bank, page) in [(0, Page::Upper(0x0c)), (3, Page::Upper(0x19))] {
        for clearing in [false, true] {
            let result = if clearing {
                h.raw_page_clearing(bank, page)
            } else {
                h.raw_page(bank, page)
            };
            assert_eq!(result.unwrap_err().kind(), ErrorKind::Unsupported);
            assert!(script
                .take_reads()
                .iter()
                .all(|r| Page::Upper(r.page) != page));
        }
    }
}

const PAM4_FIELD: &str = "page-20h.parameter_type";

fn sff8636_212_advertisements(pam4: bool) -> Recording {
    let mut recording = Recording::load(QSFP);
    assert_eq!(recording.windows[&(0, Page::Lower)][1], 0x0a);
    recording.windows.get_mut(&(0, Page::Lower)).unwrap()[2] |= 4;
    // Page 02h is advertised in both cases. Provide real responses for both
    // PAM4 pages so an unsafe selection is observable even if it succeeds.
    recording.windows.get_mut(&(0, Page::Upper(0))).unwrap()[195 - 128] = 0x80 | u8::from(pam4);
    for page in [0x20, 0x21] {
        recording
            .windows
            .insert((0, Page::Upper(page)), vec![0; 128]);
    }
    recording
}

const fn qsfp_read(page: u8, offset: u8, len: usize) -> ReadRequest {
    ReadRequest {
        slave_addr: 0x50,
        bank: 0,
        page,
        offset,
        len,
    }
}

#[test]
fn sff8636_unknown_layout_refuses_named_field() {
    for pam4 in [true, false] {
        let (mut h, script) =
            Script::open(sff8636_212_advertisements(pam4), OpenOptions::default());
        assert_eq!(h.standard().decoded_revision, Rev::SFF8636_2_12);
        for clearing in [false, true] {
            let (result, step) = if clearing {
                (
                    h.field_clearing(PAM4_FIELD, Some(1))
                        .map(|v| json::field(&v).unwrap()),
                    h.begin_field_clearing(PAM4_FIELD, Some(1)).unwrap(),
                )
            } else {
                (
                    h.field(PAM4_FIELD, Some(1))
                        .map(|v| json::field(&v).unwrap()),
                    h.begin_field(PAM4_FIELD, Some(1)).unwrap(),
                )
            };
            assert_sff8636_layout_refusal(&script, pam4, result, step);
        }
    }
}

#[test]
fn sff8636_unknown_layout_refuses_raw_page() {
    for pam4 in [true, false] {
        let (mut h, script) =
            Script::open(sff8636_212_advertisements(pam4), OpenOptions::default());
        let page = Page::Upper(0x21);
        for clearing in [false, true] {
            let (result, step) = if clearing {
                (
                    h.raw_page_clearing(0, page),
                    h.begin_raw_page_clearing(0, page),
                )
            } else {
                (h.raw_page(0, page), h.begin_raw_page(0, page))
            };
            assert_sff8636_layout_refusal(
                &script,
                pam4,
                result.map(|v| json::raw_page(&v).unwrap()),
                step.unwrap(),
            );
        }
    }
}

fn assert_sff8636_layout_refusal(
    script: &Script,
    pam4: bool,
    result: Result<String, XcvrError>,
    step: Step,
) {
    let direct_reads = script.take_reads();
    let mut step_reads = Vec::new();
    let supplied = finish_recording(step, &script.0.borrow(), &mut step_reads);
    let expected = [qsfp_read(0, 195, 1)];
    assert_eq!(step_reads, expected, "PAM4 advertised={pam4}");
    // The advertisement probe is upper memory, so a live handle checks the
    // header first; supplied steps carry no header transfer.
    assert_eq!(
        direct_reads,
        [qsfp_read(0, 0, 2), expected[0]],
        "PAM4 advertised={pam4}"
    );
    let error = result.unwrap_err();
    assert_eq!(supplied.unwrap_err(), error);
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.message().contains(if pam4 {
        "memory layout was not established"
    } else {
        "not advertised"
    }));
}

#[test]
fn sff8636_unknown_layout_page_sets_only_select_base_windows() {
    use UnresolvedReason::*;
    for pam4 in [true, false] {
        let (mut h, script) =
            Script::open(sff8636_212_advertisements(pam4), OpenOptions::default());
        let passive = h.family_pages().unwrap();
        let passive_reads = script.take_reads();
        let clearing = h.family_pages_clearing().unwrap();
        let clearing_reads = script.take_reads();
        for (set, direct_reads, step, allow_clearing) in [
            (&passive, passive_reads, h.begin_family_pages(), false),
            (
                &clearing,
                clearing_reads,
                h.begin_family_pages_clearing(),
                true,
            ),
        ] {
            let mut expected_reads = vec![
                qsfp_read(0, 195, 1),
                qsfp_read(0, 128, 67),
                qsfp_read(0, 196, 60),
            ];
            if allow_clearing {
                // Consent names the lower payload, not an extra layout probe.
                expected_reads.push(qsfp_read(0, 0, 128));
            }
            let mut step_reads = Vec::new();
            let supplied = finish_recording(step, &script.0.borrow(), &mut step_reads).unwrap();
            assert_eq!(step_reads, expected_reads);
            // Upper 00h is upper memory: a live handle checks the header
            // first, and a clearing lower window skips the answered bytes.
            expected_reads.insert(0, qsfp_read(0, 0, 2));
            if allow_clearing {
                expected_reads.pop();
                expected_reads.push(qsfp_read(0, 2, 126));
            }
            assert_eq!(
                direct_reads, expected_reads,
                "PAM4 advertised={pam4}, clearing={allow_clearing}"
            );
            assert_eq!(supplied, json::page_set(set).unwrap());
            let expected_pages = if allow_clearing {
                vec![Page::Lower, Page::Upper(0)]
            } else {
                vec![Page::Upper(0)]
            };
            assert_eq!(
                set.pages.iter().map(|p| p.page).collect::<Vec<_>>(),
                expected_pages
            );
            let pam4_pages = [(0, Page::Upper(0x20)), (0, Page::Upper(0x21))];
            let mut unresolved: Vec<_> = [2, 3]
                .into_iter()
                .map(|page| (0, Page::Upper(page)))
                .chain(pam4_pages.into_iter().filter(|_| pam4))
                .map(|(bank, page)| UnresolvedPage {
                    bank,
                    page,
                    reason: LayoutUnestablished,
                })
                .collect();
            unresolved.push(UnresolvedPage {
                bank: 0,
                page: Page::Upper(0x22),
                reason: NoPassiveAdvertisement,
            });
            assert_eq!(set.unresolved, unresolved);
            assert_eq!(
                set.absent.as_slice(),
                if pam4 { &[] } else { &pam4_pages[..] }
            );
            assert_partition(&h, set);
        }
        assert_clearing_delta(&passive, &clearing);
    }
}

#[test]
fn sff8636_capture_extent_still_scopes_advertised_pages() {
    let data = sff8636_212_advertisements(true);
    let mut h = capture(&[
        ("lower", &data.windows[&(0, Page::Lower)]),
        ("page-00h", &data.windows[&(0, Page::Upper(0))]),
        ("page-21h", &data.windows[&(0, Page::Upper(0x21))]),
    ]);
    let captured = Page::Upper(0x21);
    let omitted = Page::Upper(0x20);
    let set = h.family_pages_clearing().unwrap();
    assert!(set.pages.iter().any(|p| p.page == captured));
    assert!(set.absent.contains(&(0, omitted)));
    assert!(set.unresolved.is_empty());
    assert!(
        finish(h.begin_family_pages_clearing(), &data).unwrap() == json::page_set(&set).unwrap()
    );

    let mut reads = Vec::new();
    let raw = h.raw_page(0, captured).unwrap();
    let supplied =
        finish_recording(h.begin_raw_page(0, captured).unwrap(), &data, &mut reads).unwrap();
    assert_eq!(reads, [qsfp_read(0, 195, 1), qsfp_read(0x21, 128, 128)]);
    assert!(supplied == json::raw_page(&raw).unwrap());
    let mut omitted_step = h.begin_raw_page_clearing(0, omitted).unwrap();
    assert_eq!(omitted_step.next_read().unwrap(), None);
    assert_eq!(
        omitted_step.finish_json().unwrap().unwrap_err(),
        h.raw_page_clearing(0, omitted).unwrap_err()
    );
}

#[test]
fn unresolved_does_not_hide_failed_passive_or_clearing_transfers() {
    let passive = Recording::load(QSFP);
    let (mut h, script) = Script::open(Recording::load(QSFP), OpenOptions::default());
    // The passive header (byte 0) comes first because the advertisement
    // (byte 195) and payload (128) are upper memory. Only a failure on the
    // remaining lower memory (starting at byte 2) could have consumed either
    // effect.
    for offset in [195, 128, 0, 2] {
        script.0.borrow_mut().fail_at = Some(offset);
        let e = h.family_pages_clearing().unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Transport);
        let reads = script.take_reads();
        let failed = *reads.last().unwrap();
        assert_eq!(failed.offset, offset);
        assert!(reads[..reads.len() - 1].iter().all(|r| !covers(r, 2)));
        let effects = "may have caused: clear_on_read, acknowledge_on_read";
        if offset == 2 {
            assert!(e.message().contains(effects));
        } else {
            assert!(!e.message().contains("may have caused"));
        }

        if offset == 0 {
            // Supplied steps never have a separate header transfer to fail.
            assert_eq!(failed, qsfp_read(0, 0, 2));
            continue;
        }
        let mut step = h.begin_family_pages_clearing();
        assert_eq!(reads[0], qsfp_read(0, 0, 2));
        let passive_prefix = &reads[1..reads.len() - 1];
        for &r in passive_prefix {
            assert_eq!(step.next_read().unwrap(), Some(r));
            step.supply(passive.serve(r).unwrap()).unwrap();
        }
        let step_failed = if offset == 2 {
            qsfp_read(0, 0, 128)
        } else {
            failed
        };
        assert_eq!(step.next_read().unwrap(), Some(step_failed));
        assert_eq!(
            step.supply(&vec![0; step_failed.len - 1])
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidRequest
        );
        assert_eq!(step.next_read().unwrap(), Some(step_failed));
        step.supply_failure(Some("synthetic sentinel")).unwrap();
        assert_eq!(step.next_read().unwrap(), None);
        let step_error = step.finish_json().unwrap().unwrap_err();
        if offset == 2 {
            assert_eq!(step_error.kind(), ErrorKind::Transport);
            assert!(step_error.message().contains(effects));
        } else {
            assert_eq!(step_error, e);
        }
    }
}

const CMIS_52_LOWER: &[u8] = fixture!("cmis/synthetic-cmis-5-2-qsfp-dd.lower.bin");

#[test]
fn cmis_52_undefined_operand_wins_over_passive_unknown() {
    assert_eq!(CMIS_52_LOWER[1], 0x52);
    // A capture establishes extent; it does not prove either VCS operand.
    let zero = [0; 128];
    let mut h = capture(&[
        ("lower", CMIS_52_LOWER),
        ("page-01h", &zero),
        ("page-19h", &zero),
    ]);
    let passive = h.family_pages().unwrap();
    let clearing = h.family_pages_clearing().unwrap();
    assert_eq!(
        passive.unresolved,
        [UnresolvedPage {
            bank: 0,
            page: Page::Upper(0x19),
            reason: UnresolvedReason::AdvertisementUndefinedAtRevision,
        }]
    );
    assert_partition(&h, &passive);
    assert_partition(&h, &clearing);
    assert_clearing_delta(&passive, &clearing);
    assert_eq!(
        h.raw_page_clearing(0, Page::Upper(0x19))
            .unwrap_err()
            .kind(),
        ErrorKind::Unsupported
    );
}

#[test]
fn unknown_effects_are_not_consented_to_or_used_as_prerequisites() {
    // Byte 8's known latch does not waive Unknown on the unqualified 5.4
    // auxiliary monitor, even for whole-window reads with effect consent.
    let mut lower = CMIS_52_LOWER.to_vec();
    lower[1] = 0x54;
    let (mut h, script) = Script::open(
        Recording::load(&[("lower", &lower)]),
        OpenOptions::default(),
    );
    for e in [
        h.raw_page_clearing(0, Page::Lower).unwrap_err(),
        h.field_clearing("aux2_mon_value", None).unwrap_err(),
    ] {
        assert_eq!(e.kind(), ErrorKind::StateChangingRead);
        assert!(e.message().contains("unknown read effect"));
        assert!(!e.message().contains("instead"));
    }
    assert!(script.take_reads().is_empty());
    let mut h = capture(&[("lower", &lower)]);
    let passive = h.family_pages().unwrap();
    let clearing = h.family_pages_clearing().unwrap();
    assert_clearing_delta(&passive, &clearing);
    assert_eq!(clearing.left_out.len(), 1);
    assert_eq!(
        clearing.left_out[0].effects,
        [ReadEffect::ClearOnRead, ReadEffect::Unknown]
    );
    assert!(json::page_set(&clearing).unwrap().contains(
        r#""left_out":[{"bank":0,"effects":["clear_on_read","unknown"],"page":"lower","use_instead":null}]"#));
}

#[test]
fn cmis_revision_decodes_packed_nibble_wire_code_on_transport_and_stepper() {
    // CMIS 4.0 OSFP (0x19) reporting 0x40 -> raw code 64, preserved wire byte [0x40].
    let mut osfp_cmis40 = vec![0u8; 128];
    osfp_cmis40[0] = 0x19;
    osfp_cmis40[1] = 0x40;
    let cmis40_recording = Recording {
        windows: BTreeMap::from([((0, Page::Lower), osfp_cmis40)]),
        ..Recording::default()
    };
    let (mut h40, script40) = Script::open(cmis40_recording, OpenOptions::default());
    assert_eq!(
        (
            h40.standard().reported_revision,
            h40.standard().decoded_revision,
            h40.standard().assumed,
        ),
        (0x40, Rev::CMIS_4_0, false)
    );
    let reading40 = h40.field("cmis_revision", None).unwrap();
    assert_eq!(
        script40
            .take_reads()
            .iter()
            .map(|r| (r.slave_addr, r.page, r.bank, r.offset, r.len))
            .collect::<Vec<_>>(),
        [(0x50, 0, 0, 1, 1)]
    );
    assert_eq!(reading40.standard, h40.standard());
    assert_eq!(reading40.name, "cmis_revision");
    assert_eq!(reading40.lane, None);
    assert_eq!(reading40.value, FieldData::Raw(64));
    assert_eq!(reading40.unit, None);
    assert_eq!(reading40.raw, vec![0x40]);
    assert_eq!(
        reading40.location,
        openxcvr::xcvr::FieldLocation {
            page_id: "CmisLowerMemory",
            page: Page::Lower,
            bank: 0,
            offset: 1,
            len: 1,
            bit_offset: 0,
            bit_width: 8,
        }
    );
    let expected40_json = json::field(&reading40).unwrap();
    assert!(expected40_json.contains(r#""value":{"kind":"raw","value":64}"#));
    assert!(expected40_json.contains(r#""raw":"40""#));
    let mut step40_reads = Vec::new();
    let step40_json = finish_recording(
        h40.begin_field("cmis_revision", None).unwrap(),
        &script40.0.borrow(),
        &mut step40_reads,
    )
    .unwrap();
    assert_eq!(step40_json, expected40_json);
    assert_eq!(
        step40_reads
            .iter()
            .map(|r| (r.slave_addr, r.page, r.bank, r.offset, r.len))
            .collect::<Vec<_>>(),
        [(0x50, 0, 0, 1, 1)]
    );

    // Independently meaningful nibble example: CMIS 5.3 OSFP fixture reporting 0x53 -> 83.
    let (mut h53, script53) = Script::open(Recording::load(CMIS), OpenOptions::default());
    assert_eq!(CMIS[0].1[0], 0x19);
    assert_eq!(CMIS[0].1[1], 0x53);
    assert_eq!(
        (
            h53.standard().reported_revision,
            h53.standard().decoded_revision,
            h53.standard().assumed,
        ),
        (0x53, Rev::CMIS_5_3, false)
    );
    let reading53 = h53.field("cmis_revision", None).unwrap();
    assert_eq!(
        script53
            .take_reads()
            .iter()
            .map(|r| (r.slave_addr, r.page, r.bank, r.offset, r.len))
            .collect::<Vec<_>>(),
        [(0x50, 0, 0, 1, 1)]
    );
    assert_eq!(reading53.standard, h53.standard());
    assert_eq!(reading53.name, "cmis_revision");
    assert_eq!(reading53.lane, None);
    assert_eq!(reading53.value, FieldData::Raw(83));
    assert_eq!(reading53.unit, None);
    assert_eq!(reading53.raw, vec![0x53]);
    assert_eq!(reading53.location, reading40.location);
    let expected53_json = json::field(&reading53).unwrap();
    assert!(expected53_json.contains(r#""value":{"kind":"raw","value":83}"#));
    assert!(expected53_json.contains(r#""raw":"53""#));
    let mut step53_reads = Vec::new();
    let step53_json = finish_recording(
        h53.begin_field("cmis_revision", None).unwrap(),
        &script53.0.borrow(),
        &mut step53_reads,
    )
    .unwrap();
    assert_eq!(step53_json, expected53_json);
    assert_eq!(
        step53_reads
            .iter()
            .map(|r| (r.slave_addr, r.page, r.bank, r.offset, r.len))
            .collect::<Vec<_>>(),
        [(0x50, 0, 0, 1, 1)]
    );
}
