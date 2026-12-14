use openxcvr::unified::{detect, Detected, SpecKind};
use openxcvr_core::Rev;
use openxcvr_sff8472::mmap::Sff8472MmapTransport;
use std::path::Path;

#[test]
fn detect_sfp_through_the_supplied_capture_transport() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/sff-8472");
    let mut transport = Sff8472MmapTransport::from_files(
        fixtures.join("synthetic-sfp28-25g-sr.a0h.bin"),
        fixtures.join("synthetic-sfp28-25g-sr.a2h.bin"),
    )
    .unwrap();
    // The capture contains identifier 0x03 and compliance byte 0x04 (SFF-8472 10.4).
    assert_eq!(
        detect(&mut transport).unwrap(),
        Detected {
            kind: SpecKind::Sff8472,
            rev: Rev::SFF8472_10_4,
        }
    );
}
