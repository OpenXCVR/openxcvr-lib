//! Supplied-byte and direct operations use identical acquisition and encoding.
use openxcvr::{
    core::{error::ModuleError, transport::Transport},
    xcvr::{
        self, json, pure::Support, Area, Concept, ErrorKind, OpenOptions, ReadRequest, Step, Value,
    },
};
use std::path::Path;
const STEMS: [&str; 3] = [
    "sff-8472/finisar-ftlx8571d3bcl-mup0wb0",
    "sff-8636/finisar-ftlc9551repm-100g-sr4",
    "cmis/fboss-cmis-5-3-osfp-800g-zr",
];
fn image(stem: &str) -> Vec<u8> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(stem);
    if stem.starts_with("sff-8472") {
        std::fs::read(p.with_extension("a0h.bin")).unwrap()
    } else {
        [
            std::fs::read(p.with_extension("lower.bin")).unwrap(),
            std::fs::read(p.with_extension("page-00h.bin")).unwrap(),
        ]
        .concat()
    }
}
fn serve(s: &mut Step, bytes: &[u8]) {
    while let Some(r) = s.next_read().unwrap() {
        assert_eq!(Some(r), s.next_read().unwrap());
        assert_eq!(r.page, 0);
        assert_eq!(r.bank, 0);
        s.supply(&bytes[r.offset as usize..r.offset as usize + r.len])
            .unwrap();
    }
}
#[test]
fn all_families_match_direct_and_steps_outlive_handle() {
    for stem in STEMS {
        let bytes = image(stem);
        let mut direct =
            xcvr::open_bytes(xcvr::Bytes::Flat(&bytes), OpenOptions::default()).unwrap();
        let mut s = Step::open(OpenOptions::default());
        serve(&mut s, &bytes);
        let mut stepped = s.finish_open().unwrap().unwrap();
        assert_eq!(stepped.standard(), direct.standard());
        assert_eq!(
            stepped.identity().unwrap_err().kind(),
            ErrorKind::InvalidRequest
        );
        let standard = direct.standard();
        let id = direct.identity().unwrap();
        let cases = [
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
                    &[xcvr::pure::Capability {
                        standard,
                        concept: Concept::VendorName,
                        support: direct.supports(Concept::VendorName).unwrap(),
                    }],
                )
                .unwrap(),
            ),
        ];
        drop(stepped);
        drop(direct);
        for (mut step, expected) in cases {
            serve(&mut step, &bytes);
            assert_eq!(step.finish_json().unwrap().unwrap(), expected);
        }
    }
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

struct AdvertisementOnly;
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
            (129, 1) => &[0x10], // CLEI present
            (195, 1) => &[0x80], // Page 02h present
            _ => panic!("unexpected read at {offset}, length {}", out.len()),
        });
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("unexpected write")
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("unexpected probe")
    }
}
fn serve_advertisements(step: &mut Step) {
    while let Some(r) = step.next_read().unwrap() {
        let mut data = vec![0; r.len];
        AdvertisementOnly
            .read(r.slave_addr, r.page, r.bank, r.offset, &mut data)
            .unwrap();
        step.supply(&data).unwrap();
    }
}
#[test]
fn caller_transports_and_steps_use_advertisements_without_probing_data() {
    let options = OpenOptions::default();
    let mut direct = xcvr::open_transport(AdvertisementOnly, options).unwrap();
    assert_eq!(direct.supports(Concept::Clei).unwrap(), Support::Supported);
    let bulk = direct.capabilities().unwrap();
    let clei = *bulk.iter().find(|c| c.concept == Concept::Clei).unwrap();
    assert_eq!(clei.support, Support::Supported);

    let mut open_step = Step::open(options);
    serve_advertisements(&mut open_step);
    let stepped = open_step.finish_open().unwrap().unwrap();
    // An independent step takes reads from its supplier, not the original
    // handle. The original capture's missing page 02h is not evidence here.
    let capture =
        xcvr::open_bytes(xcvr::Bytes::Pages(&[("lower", &[0x11, 0x0a])]), options).unwrap();
    for handle in [stepped, capture] {
        let mut single = handle.begin_supports(Concept::Clei);
        serve_advertisements(&mut single);
        assert_eq!(
            single.finish_json().unwrap().unwrap(),
            json::capabilities(direct.standard(), &[clei]).unwrap()
        );
        let mut all = handle.begin_capabilities();
        serve_advertisements(&mut all);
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
