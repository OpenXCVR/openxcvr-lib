//! Walk the plans without a transport, supplying only the expected results.
use openxcvr_cmis::{
    adapter::{cdb::*, dpsm::Dpsm},
    operation::{TransferResult::*, TransferStep, Walk::*},
    ops::{application, firmware},
    Rev,
};

fn read(step: TransferStep<'_>, page: u8, offset: u8, len: u16) {
    let TransferStep::Read(range) = step else {
        panic!("{step:?}")
    };
    assert_eq!(
        (
            range.address,
            range.bank,
            range.page,
            range.offset,
            range.len
        ),
        (0x50, 0, page, offset, len)
    );
}

fn write(step: TransferStep<'_>, page: u8, offset: u8, expected: &[u8]) {
    let TransferStep::Write { range, bytes } = step else {
        panic!("{step:?}")
    };
    assert_eq!(
        (
            range.address,
            range.bank,
            range.page,
            range.offset,
            usize::from(range.len)
        ),
        (0x50, 0, page, offset, expected.len())
    );
    assert_eq!(bytes, expected);
}

fn poll(step: TransferStep<'_>, page: u8, offset: u8, len: u16, remaining: u32) {
    let TransferStep::Poll {
        range,
        remaining: count,
    } = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(count, remaining);
    read(TransferStep::Read(range), page, offset, len);
}

#[test]
fn application_walk_stages_lanes_before_one_trigger() {
    let plan = application::plan_activate(Rev::CMIS_5_3, 1, 2, 2).unwrap();
    read(plan.action(), 0, 2, 1);
    let Next(plan) = plan.step(Ok(Read(&[0]))).unwrap() else {
        panic!()
    };
    read(plan.action(), 0, 85, 33);
    let mut descriptor = [0; 33];
    descriptor[1..6].copy_from_slice(&[0x06, 1, 0x22, 4, 0xff]);
    let Next(mut plan) = plan.step(Ok(Read(&descriptor))).unwrap() else {
        panic!()
    };
    for (lane, bit) in [(2, 1), (3, 0)] {
        read(plan.action(), 0x10, 145 + lane, 1);
        let Next(write_plan) = plan.step(Ok(Read(&[0xa0 | bit]))).unwrap() else {
            panic!()
        };
        write(write_plan.action(), 0x10, 145 + lane, &[0x14 | bit]);
        let Next(next) = write_plan.step(Ok(Written)).unwrap() else {
            panic!()
        };
        plan = next;
    }
    write(plan.action(), 0x10, 143, &[0x0c]);
    let Next(plan) = plan.step(Ok(Written)).unwrap() else {
        panic!()
    };
    poll(plan.action(), 0x11, 202, 4, 2);
    let Next(plan) = plan.step(Ok(Read(&[0, 0x11, 0, 0]))).unwrap() else {
        panic!()
    };
    poll(plan.action(), 0x11, 128, 4, 2);
    let Next(plan) = plan.step(Ok(Read(&[0, 0x22, 0, 0]))).unwrap() else {
        panic!()
    };
    poll(plan.action(), 0x11, 128, 4, 1);
    assert!(matches!(
        plan.step(Ok(Read(&[0, 0x77, 0, 0]))),
        Ok(Complete(()))
    ));
}

#[test]
fn dpsm_walk_uses_revision_and_poll_budget() {
    let plan = Dpsm::plan_activate_for_rev(Rev::CMIS_3_0, 7, true, false, 2).unwrap();
    write(plan.action(), 0x10, 143, &[0x80]);
    let Next(plan) = plan.step(Ok(Written)).unwrap() else {
        panic!()
    };
    poll(plan.action(), 0x11, 128, 4, 2);
    let Next(plan) = plan.step(Ok(Read(&[0, 0, 0, 0x70]))).unwrap() else {
        panic!()
    };
    poll(plan.action(), 0x11, 128, 4, 1);
    assert!(matches!(
        plan.step(Ok(Read(&[0, 0, 0, 0x40]))),
        Ok(Complete(openxcvr_cmis::adapter::DpState::Activated))
    ));
    assert!(Dpsm::plan_wait_for_terminal(Rev::CMIS_3_0, 0, false, false, 0).is_err());
}

#[test]
fn extended_cdb_poll_refuses_failed_status_before_reply() {
    let plan = Cdb::plan_checked::<CmisCdbRmonStatistics, _>(
        CmisCdbRmonStatisticsRequest::default(),
        Rev::CMIS_5_3,
        2,
    )
    .unwrap();
    read(plan.action(), 0, 37, 1);
    let Next(plan) = plan.step(Ok(Read(&[1]))).unwrap() else {
        panic!()
    };
    let TransferStep::Write { range, bytes } = plan.action() else {
        panic!()
    };
    assert_eq!((range.page, range.offset), (0x9f, 130));
    assert_eq!(
        bytes[3],
        ![0x02u8, 0x20]
            .into_iter()
            .chain(
                bytes
                    .iter()
                    .copied()
                    .enumerate()
                    .filter_map(|(i, v)| (i != 3).then_some(v))
            )
            .fold(0u8, u8::wrapping_add)
    );
    let Next(plan) = plan.step(Ok(Written)).unwrap() else {
        panic!()
    };
    write(plan.action(), 0x9f, 128, &[0x02, 0x20]);
    let Next(plan) = plan.step(Ok(Written)).unwrap() else {
        panic!()
    };
    poll(plan.action(), 0, 37, 1, 2);
    let Next(plan) = plan.step(Ok(Read(&[0x80]))).unwrap() else {
        panic!()
    };
    poll(plan.action(), 0, 37, 1, 1);
    assert!(matches!(
        plan.step(Ok(Read(&[0x42]))),
        Err(CdbError::Failed { status: 0x42 })
    ));
}

#[test]
fn firmware_walk_does_not_offer_block_after_failed_start() {
    let plan = firmware::plan_download(Rev::CMIS_5_3, &[1, 2], 1, Some(1), 1).unwrap();
    read(plan.action(), 0, 37, 1);
    let Next(plan) = plan.step(Ok(Read(&[0]))).unwrap() else {
        panic!()
    };
    let Next(plan) = plan.step(Ok(Written)).unwrap() else {
        panic!()
    };
    write(plan.action(), 0x9f, 128, &[1, 1]);
    let Next(plan) = plan.step(Ok(Written)).unwrap() else {
        panic!()
    };
    assert!(matches!(
        plan.step(Ok(Read(&[0x42]))),
        Err(firmware::FirmwareError::Cdb(CdbError::Failed {
            status: 0x42
        }))
    ));
}

#[test]
fn firmware_plans_reject_every_non_catalog_or_non_cmis_revision() {
    use openxcvr_core::Family;

    let catalog = Rev::known_for(Family::Cmis);
    // Rev has public u8 components, including values that do not fit into a
    // packed MajorRevision byte. Test all pairs for each family, not just
    // the catalog's neighboring versions or the known foreign revisions.
    for family in [
        Family::Cmis,
        Family::Sff8472,
        Family::Sff8636,
        Family::CCmis,
        Family::Elsfp,
    ] {
        for major in 0..=u8::MAX {
            for minor in 0..=u8::MAX {
                let rev = Rev {
                    family,
                    major,
                    minor,
                };
                if catalog.contains(&rev) {
                    continue;
                }
                assert!(
                    matches!(
                        firmware::plan_download(rev, &[1], 0, Some(1), 1),
                        Err(firmware::FirmwareError::Cdb(CdbError::UnsupportedRevision { detected }))
                            if detected == rev
                    ),
                    "download plan did not reject {rev:?} as an unsupported revision"
                );
                assert!(
                    matches!(
                        firmware::plan_abort_download(rev, true, 1),
                        Err(firmware::FirmwareError::Cdb(CdbError::UnsupportedRevision { detected }))
                            if detected == rev
                    ),
                    "abort plan did not reject {rev:?} as an unsupported revision"
                );
            }
        }
    }
}

#[test]
fn dpsm_deinit_walk_preserves_lanes_and_bounds_polling() {
    use openxcvr_cmis::adapter::DpsmError;
    let plan = Dpsm::plan_deactivate_for_rev(Rev::CMIS_5_3, 6, 1).unwrap();
    read(plan.action(), 0x10, 128, 1);
    let Next(plan) = plan.step(Ok(Read(&[1]))).unwrap() else {
        panic!()
    };
    write(plan.action(), 0x10, 128, &[0x41]);
    let Next(plan) = plan.step(Ok(Written)).unwrap() else {
        panic!()
    };
    poll(plan.action(), 0x11, 128, 4, 1);
    assert!(matches!(
        plan.step(Ok(Read(&[0, 0, 0, 3]))),
        Err(DpsmError::Timeout)
    ));
}

#[test]
fn app_rejects_short_reads_and_flat_modules_before_writes() {
    use openxcvr_core::error::ModuleError;
    let make = || application::plan_activate(Rev::CMIS_5_3, 1, 0, 1).unwrap();
    assert!(matches!(
        make().step(Ok(Read(&[]))),
        Err(application::AppError::Transport(ModuleError::Decode(_)))
    ));
    assert!(matches!(
        make().step(Ok(Written)),
        Err(application::AppError::Transport(ModuleError::Decode(_)))
    ));
    let Next(plan) = make().step(Ok(Read(&[0x80]))).unwrap() else {
        panic!()
    };
    read(plan.action(), 0, 85, 33);
    assert!(matches!(
        plan.step(Ok(Read(&[0; 33]))),
        Err(application::AppError::Transport(ModuleError::Unsupported))
    ));
}
