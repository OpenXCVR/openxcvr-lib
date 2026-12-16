//! The pre-revision probe is a pure plan, independent of selector or revision.
use openxcvr::{
    core::{
        error::ModuleError,
        types::management::{Range, ReadEffect, ReadRequester},
    },
    unified::{dispatch_identifier_byte, plan_identifier_probe},
    SpecKind,
};

#[test]
fn probe_reads_only_lower_byte_zero_and_is_positively_passive() {
    let step = plan_identifier_probe();
    assert_eq!(
        step.physical_range,
        Range {
            address: 0x50,
            bank: 0,
            page: 0,
            offset: 0,
            len: 1,
        }
    );
    assert_eq!(step.requester, ReadRequester::PassiveInspection);
    assert!(step.declared_effects.is_empty());
    assert_eq!(step.classifications.len(), 1);
    let byte = &step.classifications[0];
    assert_eq!(byte.known_effects, [ReadEffect::None]);
    assert!(byte.is_qualified_none());
}

#[test]
fn probe_byte_dispatches_without_a_revision_and_refuses_unroutable_codes() {
    for (identifier, family) in [
        (0x03, SpecKind::Sff8472),
        (0x11, SpecKind::Sff8636),
        (0x18, SpecKind::Cmis),
        (0x20, SpecKind::Cmis),
    ] {
        assert_eq!(dispatch_identifier_byte(identifier).unwrap(), family);
    }
    for identifier in [0x00, 0x1a, 0x26, 0xff] {
        assert!(matches!(
            dispatch_identifier_byte(identifier),
            Err(ModuleError::UnknownIdentifier(code)) if code == identifier
        ));
    }
}
