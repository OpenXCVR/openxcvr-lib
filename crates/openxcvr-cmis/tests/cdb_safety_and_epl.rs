use openxcvr_cmis::{
    adapter::cdb::{
        Cdb, CdbCommand, CdbError, CdbOp, CmisCdbAbortProcessing, CmisCdbAbortProcessingRequest,
        CmisCdbFirmwareDownloadComplete, CmisCdbFirmwareDownloadCompleteRequest,
        CmisCdbFirmwareDownloadStart, CmisCdbFirmwareDownloadStartRequest,
        CmisCdbFirmwareWriteBlockLpl, CmisCdbFirmwareWriteBlockLplRequest, CmisCdbPmModuleEpl,
        CmisCdbPmModuleEplRequest, CmisCdbPmModuleEplResponse, CmisCdbSetDigestToSignLpl,
        CmisCdbSetDigestToSignLplRequest,
    },
    module::CmisTransport,
    ops::firmware::{self, FirmwareError},
};
use openxcvr_core::{
    error::ModuleError,
    transport::{Transport, I2C_ADDR_MODULE},
};

struct Mailbox {
    before: u8,
    completion: u8,
    header: [u8; 2],
    epl: Vec<u8>,
    lpl: Vec<u8>,
    /// Complete command frames (CMDID + staged header and LPL), recorded
    /// when the trigger-last CMDID write arrives.
    frames: Vec<Vec<u8>>,
    staged: Option<Vec<u8>>,
    reads: Vec<(u8, u8, usize)>,
}

impl Default for Mailbox {
    fn default() -> Self {
        Self {
            before: 0,
            completion: 1,
            header: [0; 2],
            epl: Vec::new(),
            lpl: Vec::new(),
            frames: Vec::new(),
            staged: None,
            reads: Vec::new(),
        }
    }
}

impl Transport for Mailbox {
    fn read(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert_eq!((slave, bank), (I2C_ADDR_MODULE, 0));
        self.reads.push((page, offset, buf.len()));
        match (page, offset, buf.len()) {
            (0, 37, 1) => {
                buf[0] = if self.frames.is_empty() {
                    self.before
                } else {
                    self.completion
                };
            }
            (0x9f, 134, 2) => buf.copy_from_slice(&self.header),
            (0x9f, 136, _) => buf.copy_from_slice(&self.lpl),
            (0xa0..=0xaf, 128, 128) => {
                let start = usize::from(page - 0xa0) * 128;
                buf.copy_from_slice(&self.epl[start..start + 128]);
            }
            _ => panic!("unexpected read at {page:#x}:{offset}"),
        }
        Ok(())
    }

    fn write(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> Result<(), ModuleError> {
        assert_eq!((slave, page, bank), (I2C_ADDR_MODULE, 0x9f, 0));
        match offset {
            // The request header and LPL are staged before CMDID.
            130 => assert!(self.staged.replace(data.to_vec()).is_none()),
            // Writing CMDID last triggers execution.
            128 => {
                assert_eq!(data.len(), 2, "CMDID write must not carry staged bytes");
                let staged = self.staged.take().expect("CMDID written before staging");
                self.frames.push([data, &staged].concat());
            }
            _ => panic!("unexpected write at 0x9f:{offset}"),
        }
        Ok(())
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("unexpected probe");
    }
}

impl CmisTransport for Mailbox {}

#[test]
fn busy_mailbox_is_not_written() {
    let mut module = Mailbox {
        before: 0x83,
        ..Default::default()
    };
    assert!(matches!(
        Cdb::send::<CmisCdbFirmwareDownloadComplete, _>(
            &mut module,
            &CmisCdbFirmwareDownloadCompleteRequest,
            1,
        ),
        Err(CdbError::Busy)
    ));
    assert!(module.frames.is_empty());
    assert_eq!(module.reads, [(0, 37, 1)]);
}

#[test]
fn only_success_status_allows_reply_read() {
    for completion in [0, 1, 2, 3, 0x3f, 0x40, 0x7f] {
        let mut module = Mailbox {
            completion,
            ..Default::default()
        };
        let result = Cdb::send::<CmisCdbFirmwareDownloadComplete, _>(
            &mut module,
            &CmisCdbFirmwareDownloadCompleteRequest,
            1,
        );
        assert_eq!(module.frames.len(), 1);
        if completion == 1 {
            assert!(result.is_ok());
            assert_eq!(module.reads, [(0, 37, 1), (0, 37, 1), (0x9f, 134, 2)]);
        } else {
            assert!(matches!(result, Err(CdbError::Failed { status }) if status == completion));
            assert_eq!(module.reads, [(0, 37, 1), (0, 37, 1)]);
        }
    }
}

fn assert_oversized<C: CdbCommand>(request: &C::Request) {
    let mut module = Mailbox {
        before: 0x83,
        ..Default::default()
    };
    assert!(matches!(
        Cdb::send::<C, _>(&mut module, request, 1),
        Err(CdbError::LplTooLong)
    ));
    assert!(module.reads.is_empty() && module.frames.is_empty());
}

#[test]
fn oversized_request_fields_are_rejected_before_any_io() {
    assert_oversized::<CmisCdbFirmwareDownloadStart>(&CmisCdbFirmwareDownloadStartRequest {
        vendor_data: vec![0x11; 113],
        ..Default::default()
    });
    assert_oversized::<CmisCdbFirmwareWriteBlockLpl>(&CmisCdbFirmwareWriteBlockLplRequest {
        firmware_block: vec![0x22; 117],
        ..Default::default()
    });
    assert_oversized::<CmisCdbSetDigestToSignLpl>(&CmisCdbSetDigestToSignLplRequest {
        digest_data: vec![0x33; 121],
    });
}

#[test]
fn full_120_byte_request_is_sent_unchanged() {
    let block: Vec<u8> = (0..116).collect();
    let mut module = Mailbox::default();
    Cdb::send::<CmisCdbFirmwareWriteBlockLpl, _>(
        &mut module,
        &CmisCdbFirmwareWriteBlockLplRequest {
            block_address: 0x1234,
            firmware_block: block.clone(),
        },
        1,
    )
    .unwrap();
    let frame = &module.frames[0];
    assert_eq!(frame.len(), 128);
    assert_eq!(frame[4], 120);
    assert_eq!(&frame[8..12], &[0, 0, 0x12, 0x34]);
    assert_eq!(&frame[12..], block);
}

#[test]
fn pm_epl_checksum_covers_only_selected_records() {
    let mut module = Mailbox {
        header: [0xf0, !21u8],
        epl: vec![0xde; 128],
        ..Default::default()
    };
    module.epl[..6].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
    let request = CmisCdbPmModuleEplRequest {
        observables: vec![1],
        ..Default::default()
    };
    Cdb::send::<CmisCdbPmModuleEpl, _>(&mut module, &request, 1).unwrap();
    assert_eq!(module.reads.last(), Some(&(0xa0, 128, 128)));

    module.epl[0] ^= 1;
    assert!(matches!(
        Cdb::send::<CmisCdbPmModuleEpl, _>(&mut module, &request, 1),
        Err(CdbError::ChecksumMismatch)
    ));
}

struct EplProbe;

impl CdbCommand for EplProbe {
    type Request = ();
    type Response = Vec<u8>;
    const CMD_ID: u16 = 0x0211;

    fn encode_lpl(_: &()) -> Vec<u8> {
        Vec::new()
    }

    fn decode_reply(_: u8, _: &[u8]) -> Result<Vec<u8>, CdbError> {
        panic!("EPL was incorrectly dispatched to the LPL decoder");
    }

    fn decode_epl_reply(status: u8, epl: &[u8]) -> Result<Vec<u8>, CdbError> {
        assert_eq!(status, 1);
        Ok(epl.to_vec())
    }
}

#[test]
fn epl_header_reads_all_indicated_pages_in_order() {
    for pages in [1, 2, 16] {
        let epl: Vec<u8> = (0..pages * 128)
            .map(|i| (i / 128 + i % 128) as u8)
            .collect();
        let checksum = !epl.iter().copied().fold(0, u8::wrapping_add);
        let mut module = Mailbox {
            header: [0xef + pages as u8, checksum],
            epl: epl.clone(),
            ..Default::default()
        };
        assert_eq!(Cdb::send::<EplProbe, _>(&mut module, &(), 1).unwrap(), epl);
        let expected: Vec<_> = (0xa0..0xa0 + pages as u8)
            .map(|page| (page, 128, 128))
            .collect();
        assert_eq!(module.reads[3..], expected);
    }
}

#[test]
fn pm_epl_can_return_records_without_changing_the_legacy_response_type() {
    let mut module = Mailbox {
        header: [0xf0, !(16 * 7)],
        epl: [vec![7; 16], vec![0xaa; 112]].concat(),
        ..Default::default()
    };
    let request = CmisCdbPmModuleEplRequest {
        record_type: true,
        observables: vec![0b10001],
        ..Default::default()
    };
    assert_eq!(
        CmisCdbPmModuleEpl::read_records(&mut module, &request, 1).unwrap(),
        [7; 16]
    );
    let _: CmisCdbPmModuleEplResponse = CmisCdbPmModuleEplResponse;
}

#[test]
fn firmware_abort_requires_capability_and_an_idle_mailbox() {
    let mut module = Mailbox::default();
    assert!(matches!(
        firmware::abort_download(&mut module, false, 1),
        Err(FirmwareError::AbortUnsupported)
    ));
    assert!(module.reads.is_empty() && module.frames.is_empty());

    module.before = 0x83;
    assert!(matches!(
        firmware::abort_download(&mut module, true, 1),
        Err(FirmwareError::Cdb(CdbError::Busy))
    ));
    assert!(module.frames.is_empty());

    module.before = 0;
    firmware::abort_download(&mut module, true, 1).unwrap();
    assert_eq!(module.frames, [[1, 2, 0, 0, 0, 0xfc, 0, 0]]);
    Cdb::send::<CmisCdbAbortProcessing, _>(&mut module, &CmisCdbAbortProcessingRequest, 1).unwrap();
    assert_eq!(module.frames[1], [0, 4, 0, 0, 0, 0xfb, 0, 0]);
    assert_eq!(CdbOp::ALL.len(), 33);
}

#[test]
fn download_preserves_original_error_without_sending_abort() {
    let mut module = Mailbox {
        completion: 0x42,
        ..Default::default()
    };
    assert!(matches!(
        firmware::download(&mut module, &[0xaa], None, 1),
        Err(FirmwareError::Cdb(CdbError::Failed { status: 0x42 }))
    ));
    assert_eq!(module.frames.len(), 1);
    assert_eq!(module.frames[0][..2], [1, 1]);
}
