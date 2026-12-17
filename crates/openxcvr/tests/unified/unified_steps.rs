//! Direct and supplied-byte operations agree given the same evidence.
use openxcvr::{
    core::{error::ModuleError, rev::Rev, transport::Transport},
    xcvr::{
        self, json,
        pure::{Capability, Reason, Support},
        Area, Concept, ErrorKind, OpenOptions, ReadRequest, Step, Value,
    },
};
use std::{cell::RefCell, path::Path, rc::Rc};
const STEMS: [&str; 3] = [
    "sff-8472/finisar-ftlx8571d3bcl-mup0wb0",
    "sff-8636/finisar-ftlc9551repm-100g-sr4",
    "cmis/fboss-cmis-5-3-osfp-800g-zr",
];
fn fixture_part(stem: &str, label: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .join(format!("{stem}.{label}.bin")),
    )
    .unwrap()
}
fn image(stem: &str) -> Vec<u8> {
    if stem.starts_with("sff-8472") {
        fixture_part(stem, "a0h")
    } else {
        [fixture_part(stem, "lower"), fixture_part(stem, "page-00h")].concat()
    }
}
fn serve(s: &mut Step, bytes: &[u8]) {
    serve_pages(s, bytes, None, None);
}
fn serve_pages(s: &mut Step, bytes: &[u8], page01: Option<&[u8]>, page13: Option<&[u8]>) {
    while let Some(r) = s.next_read().unwrap() {
        assert_eq!(Some(r), s.next_read().unwrap());
        assert_eq!(r.bank, 0);
        let offset = usize::from(r.offset);
        let (page, start) = match r.page {
            0 => (bytes, offset),
            1 => (
                page01.expect("supplied page 01h"),
                offset.checked_sub(128).unwrap(),
            ),
            0x13 if matches!((r.offset, r.len), (129 | 130, 1)) => (
                page13.expect("supplied Page 13h diagnostics advertisement"),
                offset - 128,
            ),
            _ => panic!("unexpected page in {r:?}"),
        };
        s.supply(&page[start..start + r.len]).unwrap();
    }
}
#[test]
fn all_families_match_direct_and_steps_outlive_handle() {
    for stem in STEMS {
        let bytes = image(stem);
        let page01 = stem.starts_with("cmis/").then(|| {
            let mut page = fixture_part(stem, "page-01h");
            // This comparison supplies no VDM pages. Clear the VDM page
            // advertisement on both paths so they model the same extent.
            page[142 - 128] &= !0x40;
            page
        });
        let page13 = page01.as_ref().map(|_| fixture_part(stem, "page-13h"));
        let options = OpenOptions::default();
        // Give both paths the real Page 01h for wavelength and Page 13h for
        // diagnostics capability. Only the capture needs Page 14h extent.
        let mut direct = if let Some(page01) = &page01 {
            // The capture positively supplies all Health ranges. The step
            // needs only the matching advertisements, not these payloads.
            let page02 = fixture_part(stem, "page-02h");
            let page10 = fixture_part(stem, "page-10h");
            let page11 = fixture_part(stem, "page-11h");
            let page14 = fixture_part(stem, "page-14h");
            xcvr::open_bytes(
                xcvr::Bytes::Pages(&[
                    ("lower", &bytes[..128]),
                    ("page-00h", &bytes[128..]),
                    ("page-01h", page01),
                    ("page-02h", &page02),
                    ("page-10h", &page10),
                    ("page-11h", &page11),
                    ("page-13h", page13.as_ref().unwrap()),
                    ("page-14h", &page14),
                ]),
                options,
            )
            .unwrap()
        } else {
            xcvr::open_bytes(xcvr::Bytes::Flat(&bytes), options).unwrap()
        };
        let mut s = Step::open(options);
        serve_pages(&mut s, &bytes, page01.as_deref(), page13.as_deref());
        let mut stepped = s.finish_open().unwrap().unwrap();
        assert_eq!(stepped.standard(), direct.standard());
        assert_eq!(
            stepped.identity().unwrap_err().kind(),
            ErrorKind::InvalidRequest
        );
        let standard = direct.standard();
        let id = direct.identity().unwrap();
        let mut cases = vec![
            (
                stepped.begin_read_area(Area::Identity),
                json::area(Area::Identity, standard, &id.values()).unwrap(),
            ),
            (direct.begin_get(Concept::VendorName), {
                let result = direct.get(Concept::VendorName).unwrap();
                json::concept(result.concept, result.standard, &result.value).unwrap()
            }),
            (
                stepped.begin_capabilities(),
                json::capabilities(standard, &direct.capabilities().unwrap()).unwrap(),
            ),
            (
                stepped.begin_supports(Concept::VendorName),
                json::capabilities(
                    standard,
                    &[Capability {
                        standard,
                        concept: Concept::VendorName,
                        support: direct.supports(Concept::VendorName).unwrap(),
                    }],
                )
                .unwrap(),
            ),
        ];
        if page01.is_some() {
            let result = direct.get(Concept::WavelengthNm).unwrap();
            cases.push((
                stepped.begin_get(Concept::WavelengthNm),
                json::concept(result.concept, result.standard, &result.value).unwrap(),
            ));
        }
        drop(stepped);
        drop(direct);
        for (mut step, expected) in cases {
            serve_pages(&mut step, &bytes, page01.as_deref(), page13.as_deref());
            assert_eq!(step.finish_json().unwrap().unwrap(), expected, "{stem}");
        }
    }
}

#[test]
fn missing_cmis_page_limits_capture_support_but_not_independent_step_support() {
    let bytes = image(STEMS[2]); // Lower memory and Page 00h only.
    let mut capture = xcvr::open_bytes(xcvr::Bytes::Flat(&bytes), OpenOptions::default()).unwrap();
    let standard = capture.standard();
    assert_eq!(standard.decoded_revision, Rev::CMIS_5_3);
    let concept = Concept::WavelengthNm;
    assert_eq!(
        capture.supports(concept).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );

    // The independent step has no capture extent. It decides from lower
    // memory only; probing Page 01h for its payload would violate support.
    let mut step = capture.begin_supports(concept);
    for offset in [2, 1, 85] {
        assert_eq!(
            step.next_read().unwrap(),
            Some(ReadRequest {
                slave_addr: 0x50,
                page: 0,
                bank: 0,
                offset,
                len: 1
            })
        );
        step.supply(&[bytes[usize::from(offset)]]).unwrap();
    }
    assert_eq!(step.next_read().unwrap(), None);
    assert_eq!(
        step.finish_json().unwrap().unwrap(),
        json::capabilities(
            standard,
            &[Capability {
                standard,
                concept,
                support: Support::Supported
            }]
        )
        .unwrap()
    );
}

#[test]
fn named_date_code_matches_capture_and_step() {
    let mut bytes = image(STEMS[2]);
    let strict = OpenOptions::default();
    for (assumed, reported, decoded) in [(false, 0x53, "5.3"), (true, 0x5f, "5.4")] {
        bytes[1] = reported;
        if assumed {
            assert_eq!(
                xcvr::open_bytes(xcvr::Bytes::Flat(&bytes), strict)
                    .err()
                    .unwrap()
                    .kind(),
                ErrorKind::UnknownRevision
            );
        }
        let expected = format!(
            r#"{{"concept":"date_code","standard":{{"assumed":{assumed},"decoded_revision":"{decoded}","family":"cmis","reported_revision":{reported}}},"value":{{"day":31,"month":3,"year":2025}}}}"#
        );
        let options = strict.with_assume_nearest_revision(assumed);
        let mut direct = xcvr::open_bytes(xcvr::Bytes::Flat(&bytes), options).unwrap();
        assert_eq!(
            direct.supports(Concept::DateCode).unwrap(),
            Support::Supported
        );

        let mut open = Step::open(options);
        serve(&mut open, &bytes);
        let mut step = open
            .finish_open()
            .unwrap()
            .unwrap()
            .begin_get(Concept::DateCode);
        // Only the revision gate and CMIS date bytes 182..190; no identity or latched reads.
        for (offset, len) in [(1, 1), (182, 8)] {
            assert_eq!(
                step.next_read().unwrap(),
                Some(ReadRequest {
                    slave_addr: 0x50,
                    page: 0,
                    bank: 0,
                    offset,
                    len
                })
            );
            step.supply(&bytes[offset as usize..offset as usize + len])
                .unwrap();
        }
        assert_eq!(step.next_read().unwrap(), None);
        assert_eq!(step.finish_json().unwrap().unwrap(), expected);

        let result = direct.get(Concept::DateCode).unwrap();
        assert_eq!(result.concept, Concept::DateCode);
        assert_eq!(result.standard, direct.standard());
        assert_eq!(
            json::concept(result.concept, result.standard, &result.value).unwrap(),
            expected
        );
    }
}

#[test]
fn named_date_code_keeps_only_complete_members_of_a_short_capture() {
    let bytes = image(STEMS[2]);
    // Keep only the first byte of the two-byte day, and no lot bytes.
    let mut direct =
        xcvr::open_bytes(xcvr::Bytes::Flat(&bytes[..187]), OpenOptions::default()).unwrap();
    assert_eq!(
        direct.supports(Concept::DateCode).unwrap(),
        Support::Supported
    );
    assert_eq!(
        direct.get(Concept::DateCode).unwrap().value,
        Value::Record(vec![
            (Concept::DateCodeYear, Value::Count(2025)),
            (Concept::DateCodeMonth, Value::Count(3)),
        ])
    );

    let mut no_date =
        xcvr::open_bytes(xcvr::Bytes::Flat(&bytes[..182]), OpenOptions::default()).unwrap();
    let error = no_date.get(Concept::DateCode).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotSupplied);
    assert_eq!(error.subject(), Some("date_code"));
}

#[derive(Clone, Default)]
struct AdvertisementOnly(Rc<RefCell<Vec<(u8, usize)>>>);
impl AdvertisementOnly {
    fn assert_reads(&self, expected: &[(u8, usize)]) {
        let mut reads = self.0.take();
        reads.sort_unstable();
        assert_eq!(reads, expected);
    }
}
impl Transport for AdvertisementOnly {
    fn read(
        &mut self,
        address: u8,
        page: u8,
        bank: u8,
        offset: u8,
        out: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert_eq!((address, page, bank), (0x50, 0, 0));
        out.copy_from_slice(match (offset, out.len()) {
            (0, 2) => &[0x11, 0x0a], // SFF-8636 2.12
            (1, 1) => &[0x0a],
            (93, 1) => &[0x01], // Power Override qualifies the software low-power selection
            (129, 1) => &[0x10], // CLEI present
            (130, 1) => &[0x00], // Unknown connector: reach admission, not a length byte
            (147, 1) => &[0x00], // Optical device technology, not the wavelength payload
            (194, 1) => &[0x00], // CDR advertisements (gated on witnessed revision_compliance)
            (195, 1) => &[0x80], // Page 02h and control advertisements
            (220, 1) => &[0x04], // TX power advertised; never serve a sample word
            (221, 1) => &[0x01], // SW Reset advertised; no reset trigger read
            _ => panic!("unexpected read at {offset}, length {}", out.len()),
        });
        self.0.borrow_mut().push((offset, out.len()));
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("unexpected write")
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("unexpected probe")
    }
}
fn serve_advertisements(step: &mut Step, transport: &mut AdvertisementOnly) {
    while let Some(r) = step.next_read().unwrap() {
        let mut data = vec![0; r.len];
        transport
            .read(r.slave_addr, r.page, r.bank, r.offset, &mut data)
            .unwrap();
        step.supply(&data).unwrap();
    }
}
#[test]
fn caller_transports_and_steps_use_advertisements_without_probing_data() {
    const CLEI: &[(u8, usize)] = &[(1, 1), (129, 1), (195, 1)];
    const ALL: &[(u8, usize)] = &[
        (1, 1),
        (93, 1),
        (129, 1),
        (130, 1),
        (147, 1),
        (194, 1),
        (195, 1),
        (220, 1),
        (221, 1),
    ];
    let options = OpenOptions::default();
    let mut transport = AdvertisementOnly::default();
    let mut direct = xcvr::open_transport(transport.clone(), options).unwrap();
    transport.assert_reads(&[(0, 2)]);
    assert_eq!(direct.standard().decoded_revision, Rev::SFF8636_2_12);
    assert_eq!(direct.supports(Concept::Clei).unwrap(), Support::Supported);
    transport.assert_reads(CLEI);
    let bulk = direct.capabilities().unwrap();
    transport.assert_reads(ALL);
    let tx = bulk
        .iter()
        .find(|c| c.concept == Concept::TxPowerDbm)
        .unwrap();
    assert_eq!(tx.support, Support::Supported);
    let clei = *bulk.iter().find(|c| c.concept == Concept::Clei).unwrap();
    assert_eq!(clei.support, Support::Supported);
    let wavelength = bulk
        .iter()
        .find(|c| c.concept == Concept::WavelengthNm)
        .unwrap();
    assert_eq!(wavelength.support, Support::Supported);

    let mut open_step = Step::open(options);
    serve_advertisements(&mut open_step, &mut transport);
    transport.assert_reads(&[(0, 2)]);
    let stepped = open_step.finish_open().unwrap().unwrap();
    // An independent step takes reads from its supplier, not the original
    // handle. The original capture's missing page 02h is not evidence here.
    let capture =
        xcvr::open_bytes(xcvr::Bytes::Pages(&[("lower", &[0x11, 0x0a])]), options).unwrap();
    for handle in [stepped, capture] {
        let mut single = handle.begin_supports(Concept::Clei);
        serve_advertisements(&mut single, &mut transport);
        transport.assert_reads(CLEI);
        assert_eq!(
            single.finish_json().unwrap().unwrap(),
            json::capabilities(direct.standard(), &[clei]).unwrap()
        );
        let mut all = handle.begin_capabilities();
        serve_advertisements(&mut all, &mut transport);
        transport.assert_reads(ALL);
        assert_eq!(
            all.finish_json().unwrap().unwrap(),
            json::capabilities(direct.standard(), &bulk).unwrap()
        );
    }
}

#[test]
fn short_and_long_supplies_are_retryable_and_finishes_are_once_only() {
    let mut s = Step::open(OpenOptions::default());
    assert_eq!(
        s.finish_open().err().unwrap().kind(),
        ErrorKind::InvalidRequest
    );
    assert_eq!(s.supply(&[]).unwrap_err().kind(), ErrorKind::InvalidRequest);
    let r = s.next_read().unwrap().unwrap();
    for n in [r.len - 1, r.len + 1] {
        assert_eq!(
            s.supply(&vec![0; n]).unwrap_err().kind(),
            ErrorKind::InvalidRequest
        );
        assert_eq!(s.next_read().unwrap(), Some(r));
    }
    s.supply_failure(Some("sentinel")).unwrap();
    assert!(s.next_read().unwrap().is_none());
    assert_eq!(
        s.finish_json().unwrap_err().kind(),
        ErrorKind::InvalidRequest
    );
    assert_eq!(
        s.supply(&[0, 0]).unwrap_err().kind(),
        ErrorKind::InvalidRequest
    );
    assert_eq!(
        s.finish_open().unwrap().err().unwrap().kind(),
        ErrorKind::Transport
    );
    assert_eq!(
        s.finish_open().err().unwrap().kind(),
        ErrorKind::InvalidRequest
    );
    assert_eq!(s.next_read().unwrap_err().kind(), ErrorKind::InvalidRequest);
}
struct Fail;
impl Transport for Fail {
    fn read(&mut self, _: u8, _: u8, _: u8, _: u8, _: &mut [u8]) -> Result<(), ModuleError> {
        Err(ModuleError::Io("sentinel".into()))
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        unreachable!()
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        unreachable!()
    }
}
#[test]
fn supplied_failure_is_the_transport_paths_error() {
    let direct = xcvr::open_transport(Fail, OpenOptions::default())
        .err()
        .unwrap();
    let mut s = Step::open(OpenOptions::default());
    s.next_read().unwrap();
    let message = ModuleError::Io("sentinel".into()).to_string();
    s.supply_failure(Some(&message)).unwrap();
    assert_eq!(s.finish_open().unwrap().err().unwrap(), direct);
}

#[derive(Clone)]
struct ReachTransport {
    bytes: Vec<u8>,
    reads: Rc<RefCell<Vec<(u8, usize)>>>,
}

impl Transport for ReachTransport {
    fn read(
        &mut self,
        address: u8,
        page: u8,
        bank: u8,
        offset: u8,
        out: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert!([0x50, 0xa0].contains(&address));
        assert_eq!((page, bank), (0, 0));
        self.reads.borrow_mut().push((offset, out.len()));
        let start = usize::from(offset);
        out.copy_from_slice(&self.bytes[start..start + out.len()]);
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("not a passive read")
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("unexpected probe")
    }
}

#[test]
fn sfp_reach_capture_transport_and_step_share_admission() {
    let strict = OpenOptions::default();
    for (revision, copper, extended) in [
        (8, 0, 0),
        (9, 0, 0),
        (10, 4, 0),
        (10, 8, 0),
        (10, 0, 0x01),
        (0, 4, 0),
    ] {
        let mut bytes = image(STEMS[0]);
        bytes[94] = revision;
        bytes[2] = if copper == 0 { 7 } else { 0x21 };
        bytes[3..11].fill(0);
        bytes[6] = u8::from(copper == 0);
        bytes[8] = copper;
        bytes[14..20].copy_from_slice(&[1, 10, 8, 9, 17, 0x86]);
        bytes[36] = extended;
        // This witness supplies A0h only. External calibration excludes
        // the secondary A2h application octet on 12.4/12.5a (Table 9-11).
        bytes[92] = 0x50;
        bytes[63] = bytes[..63].iter().copied().fold(0, u8::wrapping_add);
        bytes[95] = bytes[64..95].iter().copied().fold(0, u8::wrapping_add);
        if revision == 0 {
            assert_eq!(
                xcvr::open_bytes(xcvr::Bytes::Flat(&bytes), strict)
                    .err()
                    .unwrap()
                    .kind(),
                ErrorKind::UnknownRevision
            );
        }
        let options = strict.with_assume_nearest_revision(revision == 0);
        let mut direct = xcvr::open_bytes(xcvr::Bytes::Flat(&bytes), options).unwrap();
        let reads = Rc::new(RefCell::new(Vec::new()));
        let mut live = xcvr::open_transport(
            ReachTransport {
                bytes: bytes.clone(),
                reads: reads.clone(),
            },
            options,
        )
        .unwrap();
        let standard = direct.standard();
        assert_eq!(live.standard(), standard);
        assert_eq!(standard.assumed, revision == 0);
        assert_eq!(standard.reported_revision, revision);
        for (concept, expected) in [
            (
                Concept::ReachSmf,
                (copper == 0 && extended == 0).then_some(1000.0),
            ),
            (
                Concept::ReachOm4,
                (copper == 0 && extended == 0).then_some(170.0),
            ),
            (Concept::ReachCableSupported, (copper == 4).then_some(17.0)),
            (Concept::ReachCableActual, (copper == 8).then_some(17.0)),
        ] {
            reads.borrow_mut().clear();
            let expected_support = if expected.is_some() {
                Support::Supported
            } else {
                Support::Unsupported(Reason::NotAdvertised)
            };
            assert_eq!(direct.supports(concept).unwrap(), expected_support);
            assert_eq!(live.supports(concept).unwrap(), expected_support);
            let no_length =
                |(start, len): (u8, usize)| start >= 19 || usize::from(start) + len <= 14;
            assert!(reads.borrow().iter().copied().all(no_length));
            let mut support_step = direct.begin_supports(concept);
            while let Some(r) = support_step.next_read().unwrap() {
                assert!(no_length((r.offset, r.len)), "capability read {r:?}");
                let start = usize::from(r.offset);
                support_step.supply(&bytes[start..start + r.len]).unwrap();
            }
            let cap = Capability {
                standard,
                concept,
                support: expected_support,
            };
            assert_eq!(
                support_step.finish_json().unwrap().unwrap(),
                json::capabilities(standard, &[cap]).unwrap()
            );

            reads.borrow_mut().clear();
            let captured = direct.get(concept);
            let transported = live.get(concept);
            let mut step = direct.begin_get(concept);
            serve(&mut step, &bytes);
            if let Some(metres) = expected {
                let captured = captured.unwrap();
                assert_eq!(captured.value, Value::Quantity(metres));
                assert_eq!(transported.unwrap().value, captured.value);
                assert_eq!(
                    step.finish_json().unwrap().unwrap(),
                    json::concept(concept, standard, &captured.value).unwrap()
                );
                let payload: Vec<_> = reads
                    .borrow()
                    .iter()
                    .copied()
                    .filter(|r| !no_length(*r))
                    .collect();
                assert_eq!(
                    payload,
                    if concept == Concept::ReachSmf {
                        [(14, 2)]
                    } else {
                        [(18, 1)]
                    }
                );
            } else {
                assert_eq!(captured.unwrap_err().kind(), ErrorKind::Unsupported);
                assert_eq!(transported.unwrap_err().kind(), ErrorKind::Unsupported);
                assert_eq!(
                    step.finish_json().unwrap().unwrap_err().kind(),
                    ErrorKind::Unsupported
                );
                assert!(reads.borrow().iter().copied().all(no_length));
            }
        }
        let got = direct.media().unwrap();
        let expected = json::area(Area::Media, standard, &got.values()).unwrap();
        assert_eq!(
            json::area(Area::Media, standard, &live.media().unwrap().values()).unwrap(),
            expected
        );
        let mut step = direct.begin_read_area(Area::Media);
        serve(&mut step, &bytes);
        assert_eq!(step.finish_json().unwrap().unwrap(), expected);
    }
}

#[test]
fn health_steps_match_direct_and_never_request_latched_bytes() {
    let stem = STEMS[2];
    let bytes = image(stem);
    let p1 = fixture_part(stem, "page-01h");
    let p2 = fixture_part(stem, "page-02h");
    let p11 = fixture_part(stem, "page-11h");
    let mut direct = xcvr::open_bytes(
        xcvr::Bytes::Pages(&[
            ("lower", &bytes[..128]),
            ("page-00h", &bytes[128..]),
            ("page-01h", &p1),
            ("page-02h", &p2),
            ("page-11h", &p11),
        ]),
        OpenOptions::default(),
    )
    .unwrap();
    let h = direct.health().unwrap();
    let concept = Concept::RxPowerDbmHealthHighAlarm;
    let named = direct.get(concept).unwrap();
    for (mut step, want) in [
        (
            direct.begin_read_area(Area::Health),
            json::area(Area::Health, h.standard, &h.values()).unwrap(),
        ),
        (
            direct.begin_get(concept),
            json::concept(concept, named.standard, &named.value).unwrap(),
        ),
    ] {
        while let Some(r) = step.next_read().unwrap() {
            assert_eq!(r.bank, 0);
            let start = usize::from(r.offset);
            let end = start + r.len;
            let bytes = match r.page {
                0 => {
                    assert!(end <= 8 || start >= 14, "{r:?}");
                    &bytes[start..end]
                }
                1 => &p1[start - 128..end - 128],
                2 => &p2[start - 128..end - 128],
                0x11 => {
                    assert!(end <= 134 || start >= 154, "{r:?}");
                    &p11[start - 128..end - 128]
                }
                _ => panic!("unexpected Health read {r:?}"),
            };
            step.supply(bytes).unwrap();
        }
        assert_eq!(step.finish_json().unwrap().unwrap(), want);
    }
}

#[test]
fn summary_step_matches_direct_and_never_requests_sff8636_latched_bytes() {
    for mixed in [true, false] {
        let mut bytes = image("sff-8636/synthetic-sff8636-rev2-12");
        bytes[129] &= !0x10; // Do not advertise the absent Page 02h CLEI.
        if mixed {
            bytes[86] = 5;
            bytes[93] = 3;
            bytes[195] |= 0x10;
        }
        let mut direct =
            xcvr::open_bytes(xcvr::Bytes::Flat(&bytes), OpenOptions::default()).unwrap();
        let expected = direct.summary().and_then(|v| json::summary(&v));
        let mut step = direct.begin_summary();
        drop(direct); // An operation owns its observations, not the handle.
        let mut seen = [false; 256];
        while let Some(read) = step.next_read().unwrap() {
            assert_eq!(Some(read), step.next_read().unwrap());
            assert_eq!((read.slave_addr, read.page, read.bank), (0x50, 0, 0));
            let start = usize::from(read.offset);
            let end = start + read.len;
            assert!(end <= 2 || start >= 22, "{read:?}");
            for byte in &mut seen[start..end] {
                assert!(!*byte, "repeat in {read:?}");
                *byte = true;
            }
            step.supply(&bytes[start..end]).unwrap();
        }
        let actual = step.finish_json().unwrap();
        if mixed {
            assert_eq!(actual.unwrap(), expected.unwrap());
        } else {
            let error = actual.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::StateChangingRead);
            assert_eq!(json::error(&error), json::error(&expected.unwrap_err()));
        }
    }
}
