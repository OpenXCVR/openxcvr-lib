//! Supplied-byte and direct operations use identical acquisition and encoding.
use openxcvr::{
    core::{error::ModuleError, transport::Transport},
    xcvr::{self, json, Area, Concept, ErrorKind, OpenOptions, Step},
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
            (
                direct.begin_get(Concept::VendorName),
                json::concept(
                    Concept::VendorName,
                    standard,
                    &direct.get(Concept::VendorName).unwrap(),
                )
                .unwrap(),
            ),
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
