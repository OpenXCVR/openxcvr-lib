use openxcvr::{
    core::{
        rev::Rev,
        types::management::{Range, ReadEffect},
    },
    unified::{dispatch_identifier_byte, SpecKind},
};
use openxcvr_sff8472::read_planning::BOOTSTRAP_READ_WINDOWS as SFF8472;
use openxcvr_sff8636::{read_planning::BOOTSTRAP_READ_WINDOWS as SFF8636, readiness};

fn lower(offset: u8, len: u16) -> Range {
    Range {
        address: 0x50,
        bank: 0,
        page: 0,
        offset,
        len,
    }
}

#[test]
fn sff8472_bootstrap_after_identifier_is_exact_a0h_only() {
    assert_eq!(dispatch_identifier_byte(0x03).unwrap(), SpecKind::Sff8472);
    assert_eq!(SFF8472, [lower(94, 1), lower(92, 2)]);
}

#[test]
fn sff8636_bootstrap_splits_passive_revision_from_startup_acknowledgment() {
    assert_eq!(dispatch_identifier_byte(0x11).unwrap(), SpecKind::Sff8636);
    assert_eq!(SFF8636, [lower(1, 1)]);
    for revision in [Rev::SFF8636_2_11, Rev::SFF8636_2_12] {
        let status = readiness::planned_read(revision).unwrap();
        assert_eq!((status.address, status.offset, status.len), (0x50, 2, 1));
        assert_eq!(
            status.read_effects,
            [ReadEffect::AcknowledgeStartupInterrupt]
        );
    }
}
