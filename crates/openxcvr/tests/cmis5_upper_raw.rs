use openxcvr::{
    core::{
        types::management::{
            CacheEpoch, ChangeSource, ModuleGeneration, MonoTime, OperationId, Range, ReadEffect,
        },
        Rev,
    },
    programming::{
        plan_named_vendor_programming, plan_password_entry, plan_password_entry_for_revision,
        prepare_named_vendor_programming, ChecksumPolicy, FieldValue, VendorProgrammingOptions,
        VendorProgrammingScope,
    },
    raw::{
        classify_target, preflight, AddressModel, Purpose, RawRegion, RawRequest, RawTarget,
        RefusalReason, UnsupportedCell, WriteBytes,
    },
    raw_write::{plan_raw_write, RawWriteStep},
};

const EDITIONS: [(Rev, u8); 4] = [
    (Rev::CMIS_5_0, 0x50),
    (Rev::CMIS_5_1, 0x51),
    (Rev::CMIS_5_2, 0x52),
    (Rev::CMIS_5_4, 0x54),
];

fn target(bank: u8, page: u8, offset: u8) -> RawTarget {
    RawTarget {
        model: AddressModel::Cmis,
        range: Range {
            address: 0x50,
            bank,
            page,
            offset,
            len: 1,
        },
    }
}

fn describe(
    revision: Rev,
    target: RawTarget,
    payload: Option<WriteBytes<'_>>,
) -> Result<openxcvr::raw::RawDescription, openxcvr::raw::RawRefusal> {
    preflight(&RawRequest {
        revision,
        purpose: if payload.is_some() {
            Purpose::Write
        } else {
            Purpose::Read
        },
        regions: &[RawRegion {
            target,
            write_bytes: payload,
        }],
    })
}

#[test]
fn cmis5_raw_preserves_exact_qualified_upper_addresses_and_effects() {
    for (rev, _) in EDITIONS {
        for t in [
            target(0, 0, 129),
            target(0, 1, 128),
            target(0, 2, 128),
            target(3, 0x11, 128),
        ] {
            let desc = describe(rev, t, None).unwrap_or_else(|err| panic!("{rev:?} {t:?}: {err}"));
            assert_eq!(desc.read_intent().unwrap().exact_ranges, vec![t.range]);
        }
        let state = classify_target(rev, target(3, 0x11, 128)).unwrap();
        assert_eq!(
            state.bytes()[0].read.as_ref().unwrap().change_source,
            ChangeSource::Dynamic
        );
        let flag = target(3, 0x11, 135);
        let classified = classify_target(rev, flag).unwrap();
        assert!(classified.bytes()[0]
            .read
            .as_ref()
            .unwrap()
            .known_effects
            .contains(&ReadEffect::ClearOnRead));
        assert!(describe(rev, flag, None).is_err());
    }
}

#[test]
fn cmis5_running_firmware_catalog_qualifies_both_lower_bytes() {
    use openxcvr::catalog::{resolve, FieldQuery, LaneSelection};

    for (rev, _) in EDITIONS {
        for (pattern, offset) in [
            ("module_active_firmware_major_revision", 39),
            ("module_active_firmware_minor_revision", 40),
        ] {
            let fields = resolve(
                rev,
                &FieldQuery {
                    page: Some("CmisLowerMemory"),
                    pattern,
                    lane: LaneSelection::Unspecified,
                    bank: 0,
                },
            )
            .unwrap();
            let [field] = fields.as_slice() else {
                panic!("{rev:?} {pattern}")
            };
            assert_eq!(field.range(), target(0, 0, offset).range);
            assert_eq!(
                field.row.read_effects,
                &[ReadEffect::None],
                "{rev:?} {pattern}"
            );
            assert!(describe(rev, target(0, 0, offset), None).is_ok());
        }
    }
}

#[test]
fn cmis5_raw_refuses_invalid_banks_windows_and_passwords_without_coordinates() {
    for (rev, _) in EDITIONS {
        let mut crossing = target(0, 0, 127);
        crossing.range.len = 2;
        for (t, expected) in [
            (crossing, RefusalReason::WindowCrossing),
            (
                target(1, 0, 129),
                RefusalReason::Unsupported(UnsupportedCell::Bank),
            ),
            (
                target(1, 1, 128),
                RefusalReason::Unsupported(UnsupportedCell::Bank),
            ),
            (
                target(1, 2, 128),
                RefusalReason::Unsupported(UnsupportedCell::Bank),
            ),
            (
                target(if rev == Rev::CMIS_5_4 { 32 } else { 4 }, 0x11, 128),
                RefusalReason::Unsupported(UnsupportedCell::Bank),
            ),
            (
                target(0, 0xfe, 128),
                RefusalReason::Unsupported(UnsupportedCell::Page),
            ),
            (
                target(0, 0x9f, 128),
                RefusalReason::Unsupported(UnsupportedCell::Page),
            ),
            (target(0, 0, 123), RefusalReason::SecretOrWriteOnly),
        ] {
            let refusal = describe(rev, t, None).unwrap_err();
            assert_eq!(refusal.reason(), expected, "{rev:?} {t:?}");
            assert_eq!(refusal.audit().targets(), None);
        }
    }
}

#[test]
fn cmis5_upper_write_requires_exact_selection_and_same_range_readback() {
    for (rev, _) in EDITIONS {
        for t in [
            target(0, 0, 129),
            target(0, 2, 128),
            target(if rev == Rev::CMIS_5_4 { 31 } else { 3 }, 0x11, 128),
        ] {
            let bytes = WriteBytes::new(&[0x79]);
            let description = describe(rev, t, Some(bytes)).unwrap();
            let plan = plan_raw_write(&description, &[bytes]).unwrap();
            assert_eq!(plan.required_selection, t.selection());
            let [RawWriteStep::ConfirmSelection { expected, read }, RawWriteStep::Write { range, .. }, RawWriteStep::VerifyRead { read: verify, .. }] =
                &plan.steps[..]
            else {
                panic!("unexpected plan")
            };
            assert_eq!(*expected, [t.range.bank, t.range.page]);
            assert_eq!(read.physical_range.offset, 126);
            assert_eq!(*range, t.range);
            assert_eq!(verify.physical_range, t.range);
            assert_eq!(
                Some(&verify.classifications[0]),
                description.targets()[0].bytes()[0].read.as_ref()
            );
        }
    }
}

#[test]
fn cmis5_password_entry_and_named_programming_bind_the_reported_revision() {
    for (rev, byte) in EDITIONS {
        let passwd = [1, 2, 3, 4];
        for entry in [
            plan_password_entry(rev.family, byte, Some(&passwd)),
            plan_password_entry_for_revision(rev, Some(&passwd)),
        ] {
            let entry = entry.unwrap();
            assert_eq!(entry.plan().revision(), rev);
            assert_eq!(
                entry.plan().write(),
                Range {
                    len: 4,
                    ..target(0, 0, 122).range
                }
            );
            assert_eq!(entry.secret().as_bytes(), passwd);
            assert!(!entry.plan().readback());
        }
        let plan = plan_named_vendor_programming(
            rev,
            Some(&passwd),
            &[0; 128],
            &[("vendor_name", FieldValue::Text("example         "))],
        );
        assert!(plan.is_ok(), "{rev:?}: {plan:?}");
        let scope = VendorProgrammingScope {
            operation: OperationId(1),
            generation: ModuleGeneration(1),
            epoch: CacheEpoch(2),
            exclusive: true,
            started_at: MonoTime(1),
            now: MonoTime(1),
        };
        let prepared = prepare_named_vendor_programming(
            rev,
            Some(&passwd),
            &[("vendor_name", FieldValue::Text("example         "))],
            VendorProgrammingOptions {
                checksum_policy: ChecksumPolicy::Preserve,
            },
        )
        .unwrap();
        let prelude = prepared
            .comparison_prelude(scope)
            .unwrap_or_else(|err| panic!("{rev:?}: {err}"));
        assert_eq!(prelude.revision(), rev);
        assert_eq!(prelude.reads()[2].physical_range.len, 95);
    }
    assert!(plan_password_entry_for_revision(Rev::CMIS_3_0, Some(&[1, 2, 3, 4])).is_err());
}

#[test]
fn cmis5_vector_confirmations_precede_each_selection_run() {
    let revision = Rev::CMIS_5_4;
    let a = target(0, 2, 128);
    let b = target(31, 0x11, 128);
    let bytes = WriteBytes::new(&[0x42]);
    let regions = [a, b].map(|target| RawRegion {
        target,
        write_bytes: Some(bytes),
    });
    let description = preflight(&RawRequest {
        revision,
        purpose: Purpose::Write,
        regions: &regions,
    })
    .unwrap();
    let plan = plan_raw_write(&description, &[bytes, bytes]).unwrap();
    assert_eq!(plan.required_selection, a.selection());
    assert_eq!(plan.steps.len(), 8);
    for (steps, target) in plan.steps.chunks_exact(2).zip([a, b, a, b]) {
        let [RawWriteStep::ConfirmSelection { expected, .. }, data] = steps else {
            panic!("data without selector confirmation")
        };
        assert_eq!(*expected, [target.range.bank, target.range.page]);
        let range = match data {
            RawWriteStep::Write { range, .. } => *range,
            RawWriteStep::VerifyRead { read, .. } => read.physical_range,
            _ => panic!("consecutive confirmations"),
        };
        assert_eq!(range, target.range);
    }
    for t in [target(31, 0x10, 130), target(0, 0, 118), target(0, 0, 125)] {
        let refusal = describe(revision, t, Some(bytes)).unwrap_err();
        assert_eq!(refusal.audit().targets(), None);
        assert_eq!(
            refusal.reason(),
            if t.range.page == 0x10 {
                RefusalReason::ControlOrCommand
            } else {
                RefusalReason::SecretOrWriteOnly
            }
        );
    }
}
