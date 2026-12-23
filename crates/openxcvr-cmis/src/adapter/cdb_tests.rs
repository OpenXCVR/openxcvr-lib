use super::*;
use openxcvr_core::transport::Transport;
use openxcvr_core::transport::I2C_ADDR_MODULE;
use openxcvr_core::Family;

use crate::operation::tests::{assert_same_trace, Transfer};

struct MockTransport {
    lower: [u8; 128],
    page_9f: [u8; 256],
    write_log: Vec<(u8, u8, u8, u8, Vec<u8>)>,
    read_call_count: u32,
    pending_reply: Vec<u8>,
    reply_checksum_override: Option<u8>,
    pending_epl_header: Option<[u8; 2]>,
    page_a0: [u8; 128],
}

impl MockTransport {
    fn new() -> Self {
        let mut lower = [0u8; 128];
        lower[37] = 0x01;
        Self {
            lower,
            page_9f: [0u8; 256],
            write_log: Vec::new(),
            read_call_count: 0,
            pending_reply: Vec::new(),
            reply_checksum_override: None,
            pending_epl_header: None,
            page_a0: [0; 128],
        }
    }

    fn set_cdb_status(&mut self, status: u8) {
        self.lower[37] = status;
    }

    /// Arm a module reply to be published when the next CMDID write
    /// lands: RPLLength at 9Fh:134, RPLChkCode at 9Fh:135 (one's
    /// complement of the payload sum, per CMIS 5.3 Table 8-179), payload
    /// in the LPL area from 9Fh:136.
    fn stage_reply(&mut self, lpl: &[u8]) {
        self.pending_reply = lpl.to_vec();
    }
}

impl Transport for MockTransport {
    fn read(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert_eq!(slave_addr, I2C_ADDR_MODULE);
        assert_eq!(bank, 0);
        if page == LOWER_PAGE && offset == CDB_STATUS_OFFSET {
            self.read_call_count += 1;
            let status = match (self.lower[37], self.read_call_count) {
                (0x81, 1) => 0,
                (0x81, 3..) => 0x01,
                (status, _) => status,
            };
            buf[0] = status;
            return Ok(());
        }

        let start = offset as usize;
        if page == LOWER_PAGE {
            buf.copy_from_slice(&self.lower[start..start + buf.len()]);
        } else if page == CDB_PAGE {
            buf.copy_from_slice(&self.page_9f[start..start + buf.len()]);
        } else if page == 0xa0 {
            buf.copy_from_slice(&self.page_a0[start - 128..start - 128 + buf.len()]);
        } else {
            return Err(ModuleError::Io(
                format!("unexpected page 0x{page:02x}").into(),
            ));
        }
        Ok(())
    }

    fn write(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> Result<(), ModuleError> {
        self.write_log
            .push((slave_addr, page, bank, offset, data.to_vec()));
        let start = offset as usize;
        if page == CDB_PAGE {
            self.page_9f[start..start + data.len()].copy_from_slice(data);
            if offset == CDB_CMD_OFFSET {
                // The trigger publishes the reply header and any LPL body.
                if let Some(header) = self.pending_epl_header.take() {
                    self.page_9f[134..136].copy_from_slice(&header);
                } else if !self.pending_reply.is_empty() {
                    let reply = std::mem::take(&mut self.pending_reply);
                    self.page_9f[134] = reply.len() as u8;
                    self.page_9f[135] = self
                        .reply_checksum_override
                        .take()
                        .unwrap_or_else(|| cdb_chkcode(&[], &reply));
                    self.page_9f[136..136 + reply.len()].copy_from_slice(&reply);
                }
            }
            Ok(())
        } else {
            Err(ModuleError::Io(
                format!("unexpected write page 0x{page:02x}").into(),
            ))
        }
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
}

impl CmisTransport for MockTransport {}

#[test]
fn cdb_driver_and_plan_have_identical_trace() {
    let request = CmisCdbRmonStatisticsRequest {
        clear_on_read: true,
        monitor_location: false,
        data_path_id: 1,
    };
    assert_same_trace(
        || {
            let mut fake = MockTransport::new();
            fake.set_cdb_status(0x81);
            fake.stage_reply(&[0xab; 120]);
            fake
        },
        |fake| Cdb::send_checked::<CmisCdbRmonStatistics, _>(fake, &request, Rev::CMIS_5_3, 2),
        Cdb::plan_checked::<CmisCdbRmonStatistics, _>(&request, Rev::CMIS_5_3, 2).unwrap(),
        CdbPlan::action,
        CdbPlan::step,
        (
            CmisCdbRmonStatisticsResponse {
                rmon_u48_counters: vec![0xab; 72],
                rmon_u32_counters: vec![0xab; 48],
            },
            &[
                Transfer::read(0, 0, 37, &[0]),
                Transfer::write(0x9f, 0, 130, &[0, 0, 2, 0x5a, 0, 0, 0x80, 1]),
                Transfer::write(0x9f, 0, 128, &[0x02, 0x20]),
                Transfer::read(0, 0, 37, &[0x81]),
                Transfer::read(0, 0, 37, &[0x01]),
                Transfer::read(0x9f, 0, 134, &[120, 0xd7]),
                Transfer::read(0x9f, 0, 136, &[0xab; 120]),
            ],
        ),
    );
}

#[test]
fn cdb_epl_matches_base_wire_trace() {
    let request = CmisCdbPmModuleEplRequest {
        observables: vec![1],
        ..Default::default()
    };
    let mut page = [0xde; 128];
    // One six-byte PM record; checksum excludes the padding read with it.
    page[..6].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
    assert_same_trace(
        || {
            let mut fake = MockTransport::new();
            fake.set_cdb_status(0x81);
            fake.pending_epl_header = Some([0xf0, 0xea]);
            fake.page_a0 = page;
            fake
        },
        |fake| Cdb::send_checked::<CmisCdbPmModuleEpl, _>(fake, &request, Rev::CMIS_5_3, 2),
        Cdb::plan_checked::<CmisCdbPmModuleEpl, _>(&request, Rev::CMIS_5_3, 2).unwrap(),
        CdbPlan::action,
        CdbPlan::step,
        (
            CmisCdbPmModuleEplResponse,
            &[
                Transfer::read(0, 0, 37, &[0]),
                Transfer::write(0x9f, 0, 130, &[0, 0, 5, 0xe6, 0, 0, 0, 1, 0, 0, 0]),
                Transfer::write(0x9f, 0, 128, &[0x02, 0x11]),
                Transfer::read(0, 0, 37, &[0x81]),
                Transfer::read(0, 0, 37, &[0x01]),
                Transfer::read(0x9f, 0, 134, &[0xf0, 0xea]),
                Transfer::read(0xa0, 0, 128, &page),
            ],
        ),
    );
}

#[test]
fn raw_exchange_has_the_typed_trace_and_returns_the_reply_bytes() {
    let transfers = |plan: CdbRawPlan, fake: &mut MockTransport| {
        crate::operation::drive(fake, plan, CdbRawPlan::action, CdbRawPlan::step)
    };
    let reply: Vec<u8> = (0..36).collect();
    let mut typed = MockTransport::new();
    typed.stage_reply(&reply);
    Cdb::send::<CmisCdbModuleFeatures, _>(&mut typed, &CmisCdbModuleFeaturesRequest, 1).unwrap();
    let mut raw = MockTransport::new();
    raw.stage_reply(&reply);
    let plan = CdbRawPlan::new(0x0040, &[], Rev::CMIS_5_3, 1).unwrap();
    assert_eq!(transfers(plan, &mut raw).unwrap(), reply);
    assert_eq!(raw.write_log, typed.write_log);

    // A vendor opcode with a payload; its empty reply is legitimate.
    let mut vendor = MockTransport::new();
    let plan = CdbRawPlan::new(0x8001, &[7, 9], Rev::CMIS_5_3, 1).unwrap();
    assert_eq!(transfers(plan, &mut vendor).unwrap(), []);
    assert_eq!(
        vendor.write_log[0].4,
        [0, 0, 2, !(0x80 + 1 + 2 + 7 + 9), 0, 0, 7, 9]
    );

    let mut extended = MockTransport::new();
    extended.pending_epl_header = Some([0xf0, cdb_chkcode(&[], &[1; 128])]);
    extended.page_a0 = [1; 128];
    let plan = CdbRawPlan::new(0x0211, &[], Rev::CMIS_5_3, 1).unwrap();
    assert_eq!(transfers(plan, &mut extended).unwrap(), [1; 128]);

    for (status, stage) in [(0x42, vec![]), (0x01, vec![1])] {
        let mut fake = MockTransport::new();
        fake.set_cdb_status(status);
        fake.stage_reply(&stage);
        fake.reply_checksum_override = Some(0);
        let plan = CdbRawPlan::new(0x0040, &[], Rev::CMIS_5_3, 1).unwrap();
        assert!(matches!(
            (status, transfers(plan, &mut fake)),
            (0x42, Err(CdbError::Failed { status: 0x42 }))
                | (0x01, Err(CdbError::ChecksumMismatch))
        ));
    }
}

#[test]
fn raw_exchange_refuses_what_the_revision_does_not_define() {
    assert!(matches!(
        CdbRawPlan::new(0x0100, &[], Rev::CMIS_3_0, 1),
        Err(CdbError::UnsupportedInRev { .. })
    ));
    assert!(matches!(
        CdbRawPlan::new(0x8001, &[], Rev::SFF8636_2_0, 1),
        Err(CdbError::UnsupportedRevision { .. })
    ));
    assert!(matches!(
        CdbRawPlan::new(0x8001, &[0; 121], Rev::CMIS_5_3, 1),
        Err(CdbError::LplTooLong)
    ));
}

#[test]
fn test_module_features_success() {
    let mut transport = MockTransport::new();
    transport.stage_reply(&[0u8; 36]);
    let response =
        Cdb::send::<CmisCdbModuleFeatures, _>(&mut transport, &CmisCdbModuleFeaturesRequest, 1);
    assert!(response.is_ok());
}

#[test]
fn test_send_writes_correct_frame() {
    let mut transport = MockTransport::new();
    let request = CmisCdbDataMonitoringControlsRequest {
        clear_all_statistics: true,
        ..Default::default()
    };
    Cdb::send::<CmisCdbDataMonitoringControls, _>(&mut transport, &request, 1).unwrap();

    assert_eq!(
        transport.write_log,
        vec![
            (0x50, 0x9F, 0, 130, vec![0, 0, 4, 0x78, 0, 0, 0, 0, 1, 0]),
            (0x50, 0x9F, 0, 128, vec![0x02, 0x80]),
        ]
    );
}

#[test]
fn test_busy_then_success() {
    let mut transport = MockTransport::new();
    transport.set_cdb_status(0x81);
    transport.stage_reply(&[0u8; 36]);
    let response =
        Cdb::send::<CmisCdbModuleFeatures, _>(&mut transport, &CmisCdbModuleFeaturesRequest, 2);
    assert!(response.is_ok());
    assert_eq!(transport.read_call_count, 3);
}

#[test]
fn test_timeout() {
    let mut transport = MockTransport::new();
    transport.set_cdb_status(0x81);
    let response =
        Cdb::send::<CmisCdbModuleFeatures, _>(&mut transport, &CmisCdbModuleFeaturesRequest, 1);
    assert!(matches!(response, Err(CdbError::Timeout)));
}

#[test]
fn test_failed_status() {
    let mut transport = MockTransport::new();
    transport.set_cdb_status(0x42);
    let response =
        Cdb::send::<CmisCdbModuleFeatures, _>(&mut transport, &CmisCdbModuleFeaturesRequest, 1);
    assert!(matches!(response, Err(CdbError::Failed { status: 0x42 })));
}

#[test]
fn test_firmware_download_sequence() {
    let mut transport = MockTransport::new();
    Cdb::send::<CmisCdbFirmwareDownloadStart, _>(
        &mut transport,
        &CmisCdbFirmwareDownloadStartRequest {
            image_size: 1024,
            ..Default::default()
        },
        1,
    )
    .unwrap();
    assert_eq!(transport.write_log[0].3, 130);
    assert_eq!(transport.write_log[1].3, 128);
    assert_eq!(transport.write_log[1].4, [0x01, 0x01]);

    Cdb::send::<CmisCdbFirmwareWriteBlockLpl, _>(
        &mut transport,
        &CmisCdbFirmwareWriteBlockLplRequest {
            block_address: 0,
            firmware_block: vec![0xA5; 16],
        },
        1,
    )
    .unwrap();
    assert_eq!(transport.write_log[2].3, 130);
    assert_eq!(transport.write_log[3].3, 128);
    assert_eq!(transport.write_log[3].4, [0x01, 0x03]);

    Cdb::send::<CmisCdbFirmwareDownloadComplete, _>(
        &mut transport,
        &CmisCdbFirmwareDownloadCompleteRequest,
        1,
    )
    .unwrap();
    assert_eq!(transport.write_log[4].3, 130);
    assert_eq!(transport.write_log[5].3, 128);
    assert_eq!(transport.write_log[5].4, [0x01, 0x07]);
}

#[test]
fn test_send_checked_blocks_unsupported_rev() {
    let mut transport = MockTransport::new();
    // RmonStatistics (0x0220) was introduced in CMIS 5.3; a 4.0 module must
    // be refused before any frame reaches the transport.
    let err = Cdb::send_checked::<CmisCdbRmonStatistics, _>(
        &mut transport,
        &CmisCdbRmonStatisticsRequest::default(),
        Rev::CMIS_4_0,
        1,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        CdbError::UnsupportedInRev {
            op: CdbOp::RmonStatistics,
            since: Rev::CMIS_5_3,
            detected: Rev::CMIS_4_0,
        }
    ));
    assert!(transport.write_log.is_empty());
}

#[test]
fn test_send_checked_allows_supported_rev() {
    let mut transport = MockTransport::new();
    // ModuleFeatures (0x0040) dates to 4.0; a 5.3 module proceeds and the
    // frame is written.
    transport.stage_reply(&[0u8; 36]);
    Cdb::send_checked::<CmisCdbModuleFeatures, _>(
        &mut transport,
        &CmisCdbModuleFeaturesRequest,
        Rev::CMIS_5_3,
        1,
    )
    .unwrap();
    assert_eq!(transport.write_log.len(), 2);
}

/// Non-catalog revision contexts are refused by `check_rev` itself:
/// the future 5.5, the unadmitted 3.1/4.1 intermediates, and foreign
/// families. The per-op since/until windows keep their meaning inside
/// the catalog (4.0 predates RMON's 5.3; 5.4 removed 0281h).
#[test]
fn test_check_rev_refuses_non_catalog_revisions() {
    let non_catalog = [
        Rev {
            family: Family::Cmis,
            major: 5,
            minor: 5,
        },
        Rev {
            family: Family::Cmis,
            major: 3,
            minor: 1,
        },
        Rev {
            family: Family::Cmis,
            major: 4,
            minor: 1,
        },
        Rev {
            family: Family::Sff8472,
            major: 12,
            minor: 5,
        },
        Rev {
            family: Family::Sff8636,
            major: 2,
            minor: 12,
        },
        Rev {
            family: Family::CCmis,
            major: 1,
            minor: 4,
        },
        Rev {
            family: Family::Elsfp,
            major: 1,
            minor: 0,
        },
    ];
    for rev in non_catalog {
        assert!(
            matches!(
                CdbOp::ModuleFeatures.check_rev(rev),
                Err(CdbError::UnsupportedRevision { detected }) if detected == rev
            ),
            "{rev:?}"
        );
        // Even the 5.4-introduced command refuses 5.5: "newer than
        // since" is not admission without catalog membership.
        assert!(
            matches!(
                CdbOp::GetModuleTime.check_rev(rev),
                Err(CdbError::UnsupportedRevision { detected }) if detected == rev
            ),
            "{rev:?}"
        );
    }
    // The windows still apply inside the catalog, both directions.
    assert!(matches!(
        CdbOp::RmonStatistics.check_rev(Rev::CMIS_4_0),
        Err(CdbError::UnsupportedInRev { .. })
    ));
    assert!(CdbOp::RmonStatistics.check_rev(Rev::CMIS_5_3).is_ok());
    assert!(matches!(
        CdbOp::DataMonitoringAdvertisements.check_rev(Rev::CMIS_5_4),
        Err(CdbError::RemovedInRev { .. })
    ));
}

/// The old open-ended admission bug, pinned shut: `available_until` is
/// `None` for ModuleFeatures (0x0040, since 4.0), so CMIS 4.1 and 5.5
/// used to pass `check_rev` by ordering and the frame reached the
/// transport. The runtime catalog gate refuses them — and the foreign
/// families that sort past every CMIS `since` — before any I/O: zero
/// writes, zero reads.
#[test]
fn test_send_checked_refuses_non_catalog_revisions_without_io() {
    let non_catalog = [
        Rev {
            family: Family::Cmis,
            major: 5,
            minor: 5,
        },
        Rev {
            family: Family::Cmis,
            major: 4,
            minor: 1,
        },
        Rev {
            family: Family::Cmis,
            major: 3,
            minor: 1,
        },
        Rev {
            family: Family::Sff8472,
            major: 12,
            minor: 5,
        },
        Rev {
            family: Family::CCmis,
            major: 1,
            minor: 4,
        },
    ];
    for rev in non_catalog {
        let mut transport = MockTransport::new();
        let err = Cdb::send_checked::<CmisCdbModuleFeatures, _>(
            &mut transport,
            &CmisCdbModuleFeaturesRequest,
            rev,
            1,
        )
        .unwrap_err();
        assert!(
            matches!(err, CdbError::UnsupportedRevision { detected } if detected == rev),
            "{rev:?}: got {err:?}"
        );
        assert!(
            transport.write_log.is_empty(),
            "{rev:?}: no frame may reach the transport"
        );
        assert_eq!(
            transport.read_call_count, 0,
            "{rev:?}: no status poll may precede the refusal"
        );
    }
}

/// An opcode with no `CdbOp` mapping is sent unchecked on a catalog
/// revision, but a non-catalog revision context still never reaches
/// the wire: the gate validates the revision itself, not only the
/// opcode's place on the timeline.
struct UnmappedProbe;
#[derive(Debug, Default)]
struct UnmappedProbeRequest;
#[derive(Debug)]
struct UnmappedProbeResponse;
impl CdbCommand for UnmappedProbe {
    type Request = UnmappedProbeRequest;
    type Response = UnmappedProbeResponse;
    // Not a `CdbOp` opcode: `from_opcode` yields None.
    const CMD_ID: u16 = 0x7F7F;
    fn encode_lpl(_req: &Self::Request) -> Vec<u8> {
        Vec::new()
    }
    fn decode_reply(_status: u8, _lpl: &[u8]) -> Result<Self::Response, CdbError> {
        Ok(UnmappedProbeResponse)
    }
}

#[test]
fn test_send_checked_refuses_unmapped_opcode_on_non_catalog_rev() {
    let mut transport = MockTransport::new();
    let err = Cdb::send_checked::<UnmappedProbe, _>(
        &mut transport,
        &UnmappedProbeRequest,
        Rev {
            family: Family::Cmis,
            major: 5,
            minor: 5,
        },
        1,
    )
    .unwrap_err();
    assert!(matches!(err, CdbError::UnsupportedRevision { .. }));
    assert!(transport.write_log.is_empty());
    assert_eq!(transport.read_call_count, 0);
}

#[test]
fn test_reply_fields_decode_from_reply_bytes() {
    let mut transport = MockTransport::new();
    let mut lpl = [0u8; 36];
    lpl[0] = 0xA5; // cdb_flags
    lpl[170 - 136] = 0x12;
    lpl[171 - 136] = 0x34; // max_completion_time
    transport.stage_reply(&lpl);

    let response =
        Cdb::send::<CmisCdbModuleFeatures, _>(&mut transport, &CmisCdbModuleFeaturesRequest, 1)
            .unwrap();
    assert_eq!(response.cdb_flags, vec![0xA5]);
    assert_eq!(response.max_completion_time, 0x1234);
}

#[test]
fn test_truncated_reply_rejected() {
    let mut transport = MockTransport::new();
    // ModuleFeatures defines a 36-byte reply; a module reporting only 10
    // must be rejected, not zero-padded into a plausible-looking response.
    transport.stage_reply(&[0u8; 10]);
    let response =
        Cdb::send::<CmisCdbModuleFeatures, _>(&mut transport, &CmisCdbModuleFeaturesRequest, 1);
    assert!(matches!(
        response,
        Err(CdbError::TruncatedReply {
            expected: 36,
            actual: 10
        })
    ));
}

#[test]
fn empty_reply_checksum_and_overwide_request_are_rejected() {
    assert!(matches!(
        validate_reply_checksum(&[], 0xff),
        Err(CdbError::ChecksumMismatch)
    ));
    assert!(validate_reply_checksum(&[], 0).is_ok());
    assert!(std::panic::catch_unwind(|| cdb_request_parameters(0x0041, &[0; 256], 0)).is_err());
}

#[test]
fn test_reply_checksum_mismatch_rejected() {
    let mut transport = MockTransport::new();
    transport.stage_reply(&[0x5Au8; 36]);
    transport.reply_checksum_override = Some(0x00);
    let response =
        Cdb::send::<CmisCdbModuleFeatures, _>(&mut transport, &CmisCdbModuleFeaturesRequest, 1);
    assert!(matches!(response, Err(CdbError::ChecksumMismatch)));
}

#[test]
fn test_reply_checksum_of_zero_is_verified_when_body_present() {
    let mut transport = MockTransport::new();
    // A payload summing to 0xFF mod 256 has a legitimate RPLChkCode of 0.
    let mut lpl = [0u8; 36];
    lpl[0] = 0xFF;
    transport.stage_reply(&lpl);
    let response =
        Cdb::send::<CmisCdbModuleFeatures, _>(&mut transport, &CmisCdbModuleFeaturesRequest, 1);
    assert!(response.is_ok());
}
#[test]
fn features_0041_checksum_covers_declared_18_bytes_only() {
    // Table 8-179 p.283: one's complement of bytes 136..153,
    // not the reply header or undefined tail starting at byte 154.
    let mut page = [0u8; 128];
    for (i, b) in page[8..26].iter_mut().enumerate() {
        *b = (i as u8) * 13;
    }
    let checksum = !page[8..26].iter().fold(0u8, |s, b| s.wrapping_add(*b));
    assert!(validate_reply_checksum(&page[8..26], checksum).is_ok());
    page[26] ^= 0xff;
    assert!(validate_reply_checksum(&page[8..26], checksum).is_ok());
    for i in 8..26 {
        page[i] ^= 1;
        assert!(matches!(
            validate_reply_checksum(&page[8..26], checksum),
            Err(CdbError::ChecksumMismatch)
        ));
        page[i] ^= 1;
    }
}

#[test]
fn digest_signature_request_is_one_segment_index_byte() {
    // CMIS 5.3 §9.12.6, Table 9-56: one request LPL byte at 9Fh:136.
    let lpl = CmisCdbGetDigestSignatureLpl::encode_lpl(&CmisCdbGetDigestSignatureLplRequest {
        segment_index: 2,
    });
    assert_eq!(lpl, [2]);
}

#[test]
fn test_send_accepts_full_120_byte_lpl_and_rejects_121() {
    struct RawLplCmd;
    impl CdbCommand for RawLplCmd {
        type Request = Vec<u8>;
        type Response = ();
        const CMD_ID: u16 = 0x0402;
        fn encode_lpl(req: &Self::Request) -> Vec<u8> {
            req.clone()
        }
        fn decode_reply(_status: u8, _lpl: &[u8]) -> Result<Self::Response, CdbError> {
            Ok(())
        }
    }

    let mut transport = MockTransport::new();
    let ok_payload = vec![0x5Au8; 120];
    Cdb::send::<RawLplCmd, _>(&mut transport, &ok_payload, 1).unwrap();
    assert_eq!(transport.write_log.len(), 2);
    assert_eq!(transport.write_log[0].3, 130);
    assert_eq!(transport.write_log[0].4.len(), 6 + 120);
    assert_eq!(transport.write_log[0].4[2], 120);
    assert_eq!(transport.write_log[1].3, 128);

    let mut transport = MockTransport::new();
    let oversized = vec![0x5Au8; 121];
    assert!(matches!(
        Cdb::send::<RawLplCmd, _>(&mut transport, &oversized, 1),
        Err(CdbError::LplTooLong)
    ));
    assert!(transport.write_log.is_empty());
}

#[test]
fn canonical_cdb_status_classification_and_error_codes() {
    assert!(is_cdb_busy(0x80));
    assert!(is_cdb_busy(0x83));
    assert!(is_cdb_busy(0xC1)); // bit 7 dominates bit 6
    assert!(!is_cdb_busy(0x01));
    assert!(!is_cdb_busy(0x42));

    assert_eq!(
        classify_cdb_status(0x83),
        CdbStatusClass::Busy {
            raw: 0x83,
            status: CmisCdbStatus::BusyExecutingCommand,
        }
    );
    assert_eq!(classify_cdb_status(0x01), CdbStatusClass::Success);
    assert_eq!(
        classify_cdb_status(0x42),
        CdbStatusClass::Failed {
            raw: 0x42,
            result_code: 0x02,
            status: CmisCdbStatus::ParameterRangeError,
        }
    );
    assert_eq!(
        classify_cdb_status(0x03),
        CdbStatusClass::OtherCompleted {
            raw: 0x03,
            status: CmisCdbStatus::AbortedByAbortCommand,
        }
    );

    let failed = CdbError::Failed { status: 0x45 };
    assert_eq!(failed.code(), CdbErrorCode::CommandFailed);
    assert_eq!(failed.code().as_str(), "cdb_command_failed");
    assert_eq!(failed.cdb_status(), Some(CmisCdbStatus::CdbChkCodeError));
    assert_eq!(CdbError::Busy.code(), CdbErrorCode::Busy);
    assert_eq!(CdbError::Busy.cdb_status(), None);
    assert_eq!(CdbError::Timeout.code(), CdbErrorCode::Timeout);
    assert_eq!(
        CdbError::ChecksumMismatch.code(),
        CdbErrorCode::ChecksumMismatch
    );

    // Request parameters & reply checksum verification (Table 8-178 & 8-179).
    assert!(cdb_verify_reply_checksum(&[], 0));
    assert!(!cdb_verify_reply_checksum(&[], 0xff));
    let payload = [0x11u8, 0x22, 0x33];
    let chk = cdb_chkcode(&[], &payload);
    assert!(cdb_verify_reply_checksum(&payload, chk));
    assert!(!cdb_verify_reply_checksum(&payload, chk ^ 1));
    let params = cdb_request_parameters(0x0041, &[], 0);
    assert_eq!(params[..3], [0, 0, 0]);
    assert_eq!(params[3], cdb_chkcode(&[0x00, 0x41, 0, 0, 0], &[]));
}

#[test]
fn poll_zero_budget_and_busy_fail_closed_without_underflow() {
    // max_polls == 0 must time out cleanly without underflow.
    let mut transport = MockTransport::new();
    transport.set_cdb_status(0x01);
    let result =
        Cdb::send::<CmisCdbAbortProcessing, _>(&mut transport, &CmisCdbAbortProcessingRequest, 0);
    assert!(matches!(result, Err(CdbError::Timeout)));

    // Direct step in Poll with remaining == 0 and Busy status must saturate
    // to 0 and return Timeout instead of underflowing to u32::MAX.
    let mut plan =
        CdbPlan::<CmisCdbAbortProcessing, _>::prepare(&CmisCdbAbortProcessingRequest, 0).unwrap();
    plan.exchange.phase = ExchangePhase::Poll;
    let step_result = plan.step(Ok(TransferResult::Read(&[0x83])));
    assert!(matches!(step_result, Err(CdbError::Timeout)));
}

#[test]
fn generated_cdb_catalog_and_codecs_are_complete_and_wire_accurate() {
    use crate::generated::cdb::{
        command_meta, firmware_management_features, mailbox, temperature_histogram, COMMANDS,
    };

    assert_eq!(CdbOp::ALL.len(), 33);
    assert_eq!(COMMANDS.len(), 33);
    for pair in COMMANDS.windows(2) {
        assert!(
            pair[0].cmd_id < pair[1].cmd_id,
            "COMMANDS must be strictly sorted by cmd_id"
        );
    }
    for op in CdbOp::ALL {
        let meta = op.meta();
        assert_eq!(meta.op, op);
        assert_eq!(meta.cmd_id, op.opcode());
        assert_eq!(meta.id, op.name());
        assert_eq!(meta.title, op.title());
        assert_eq!(meta.available_since, op.available_since());
        assert_eq!(meta.available_until, op.available_until());
        assert_eq!(command_meta(op.opcode()), Some(meta));
        assert_eq!(CdbOp::from_opcode(op.opcode()), Some(op));
    }
    assert_eq!(command_meta(0xFFFF), None);

    // Mailbox constants match CMIS Page 9Fh / Lower Memory / Page A0h schemas.
    assert_eq!(mailbox::LOWER_PAGE, 0x00);
    assert_eq!(mailbox::CDB_STATUS_1_OFFSET, 37);
    assert_eq!(mailbox::PAGE, 0x9F);
    assert_eq!(mailbox::CMDID_OFFSET, 128);
    assert_eq!(mailbox::PARAMS_OFFSET, 130);
    assert_eq!(mailbox::REPLY_HEADER_OFFSET, 134);
    assert_eq!(mailbox::LPL_OFFSET, 136);
    assert_eq!(mailbox::LPL_MAX_LEN, 120);
    assert_eq!(mailbox::EPL_FIRST_PAGE, 0xA0);
    assert_eq!(mailbox::EPL_PAGE_LEN, 128);

    // RunFirmwareLoad (0109h) request encodes [reserved=0, mode, delay_hi, delay_lo].
    let run_lpl = CmisCdbRunFirmwareLoad::encode_lpl(&CmisCdbRunFirmwareLoadRequest {
        load_to_run_and_impact: 0x01,
        delay_to_reset: 4000,
        ..Default::default()
    });
    assert_eq!(run_lpl, [0x00, 0x01, 0x0F, 0xA0]);

    // Generated typed decode_lpl for 0041h matches the 18-byte layout.
    let mut raw_0041 = [0u8; 18];
    raw_0041[1] = 0x81; // ImageReadback | AbortCmd
    raw_0041[2] = 0x10; // start_cmd_payload_size = 16
    raw_0041[3] = 0x80; // erased_byte = 0x80
    raw_0041[4] = 0x1F; // read_write_length_ext
    raw_0041[5] = 0x01; // write_mechanism = LPL
    raw_0041[6] = 0x10; // read_mechanism = EPL
    raw_0041[7] = 0x01; // hitless_restart
    raw_0041[8] = 0x00;
    raw_0041[9] = 0x20; // max_duration_start = 32
    let decoded =
        firmware_management_features::CmisCdbFirmwareManagementFeaturesResponse::decode_lpl(
            &raw_0041,
        );
    assert_eq!(decoded.capabilities, vec![0x81]);
    assert_eq!(decoded.start_cmd_payload_size, 16);
    assert_eq!(decoded.erased_byte, 0x80);
    assert_eq!(decoded.read_write_length_ext, 0x1F);
    assert_eq!(decoded.write_mechanism, 0x01);
    assert_eq!(decoded.read_mechanism, 0x10);
    assert_eq!(decoded.hitless_restart, 0x01);
    assert_eq!(decoded.max_duration_start, 32);

    // Repeated u32be projection for 0282h TemperatureHistogram.
    let mut bins_raw = [0u8; 44];
    bins_raw[0..4].copy_from_slice(&1u32.to_be_bytes());
    bins_raw[40..44].copy_from_slice(&99u32.to_be_bytes());
    let bins = temperature_histogram::TenDegreeTemperatureBins::decode(&bins_raw).unwrap();
    assert_eq!(bins.ten_deg_bin_below_m5, 1);
    assert_eq!(bins.ten_deg_bin_above_85, 99);
    assert!(temperature_histogram::TenDegreeTemperatureBins::decode(&bins_raw[..43]).is_none());
}
