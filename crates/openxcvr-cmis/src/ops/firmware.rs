use std::{error::Error, fmt};

use openxcvr_core::{error::ModuleError, Rev};

use crate::{
    adapter::cdb::{
        Cdb, CdbCommand, CdbError, CdbOp, CdbPlan, CmisCdbFirmwareDownloadAbort,
        CmisCdbFirmwareDownloadAbortRequest, CmisCdbFirmwareDownloadComplete,
        CmisCdbFirmwareDownloadCompleteRequest, CmisCdbFirmwareDownloadStart,
        CmisCdbFirmwareDownloadStartRequest, CmisCdbFirmwareWriteBlockLpl,
        CmisCdbFirmwareWriteBlockLplRequest, FIRMWARE_START_FIXED_LPL_LEN, MAX_REQUEST_LPL_LEN,
    },
    module::CmisTransport,
    operation::{drive, TransferResult, TransferStep, Walk},
};

/// Why a firmware download failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum FirmwareError {
    /// The CDB firmware command failed; the original error is the source.
    Cdb(CdbError),
    /// The module does not advertise Abort Firmware Download.
    AbortUnsupported,
    /// The image to download is empty.
    ImageEmpty,
    /// The image size cannot be encoded in the Start request.
    ImageTooLarge,
    /// A download chunk exceeds the CDB LPL window.
    ChunkTooLarge,
    /// The header exceeds the image or the Start command request window.
    InvalidHeaderSize,
    /// The transport read or write failed; the original `ModuleError` is
    /// preserved as the error source instead of being flattened to text.
    Transport(ModuleError),
}

impl fmt::Display for FirmwareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cdb(err) => write!(f, "firmware CDB error: {err}"),
            Self::AbortUnsupported => write!(f, "firmware download abort is not advertised"),
            Self::ImageEmpty => write!(f, "firmware image is empty"),
            Self::ImageTooLarge => write!(f, "firmware image exceeds the 32-bit CDB size field"),
            Self::ChunkTooLarge => write!(f, "firmware chunk size is too large"),
            Self::InvalidHeaderSize => {
                write!(f, "firmware header exceeds image or CDB request limit")
            }
            Self::Transport(err) => write!(f, "firmware transport error: {err}"),
        }
    }
}

impl Error for FirmwareError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Cdb(err) => Some(err),
            Self::Transport(err) => Some(err),
            _ => None,
        }
    }
}

impl From<CdbError> for FirmwareError {
    fn from(err: CdbError) -> Self {
        Self::Cdb(err)
    }
}

/// What a firmware download accomplished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadOutcome {
    /// Number of chunks written.
    pub chunks_written: u32,
    /// Total image bytes written.
    pub total_bytes: u32,
}

const DEFAULT_CHUNK_SIZE: usize = 110;
const MAX_LPL_BLOCK_SIZE: usize = MAX_REQUEST_LPL_LEN - size_of::<u32>();
// Start has eight fixed LPL bytes (image_size + reserved 140..=143), leaving
// 112 bytes at 144..=255 per schemas/cmis/cdb-commands/0101-firmware-download-start.yaml.
const MAX_START_PAYLOAD_SIZE: usize = MAX_REQUEST_LPL_LEN - FIRMWARE_START_FIXED_LPL_LEN;

#[path = "firmware_managed.rs"]
mod managed;
pub use managed::{
    abort_managed_download, begin_managed_download, begin_managed_download_from_exchange,
    ManagedFirmwareCommand, ManagedFirmwareDownload, ManagedFirmwareError,
    ManagedFirmwareTransition,
};

fn start_request(image_size: u32, header: &[u8]) -> CmisCdbFirmwareDownloadStartRequest {
    CmisCdbFirmwareDownloadStartRequest {
        image_size,
        vendor_data: header.to_vec(),
        ..Default::default()
    }
}

fn lpl_request(block_address: u32, bytes: &[u8]) -> CmisCdbFirmwareWriteBlockLplRequest {
    CmisCdbFirmwareWriteBlockLplRequest {
        block_address,
        firmware_block: bytes.to_vec(),
    }
}

/// Abort an incomplete firmware download through an idle CDB mailbox.
/// `abort_cmd_supported` must come from this module's Firmware Management
/// Features (CMD 0041h, byte 137 bit 0). This is a separate operation from
/// [`download`], which returns the original failure without attempting abort.
pub fn abort_download<T: CmisTransport>(
    transport: &mut T,
    abort_cmd_supported: bool,
    max_polls: u32,
) -> Result<(), FirmwareError> {
    let request = abort_request(abort_cmd_supported)?;
    Cdb::send::<CmisCdbFirmwareDownloadAbort, _>(transport, &request, max_polls)?;
    Ok(())
}

fn abort_request(supported: bool) -> Result<CmisCdbFirmwareDownloadAbortRequest, FirmwareError> {
    if !supported {
        return Err(FirmwareError::AbortUnsupported);
    }
    Ok(CmisCdbFirmwareDownloadAbortRequest)
}

/// Plan the separate Abort Firmware Download command. The caller supplies
/// this module's 0041h Abort support fact and owns mailbox recovery/admission.
/// Requires a revision with the library's schema-defined 0041h support field.
pub fn plan_abort_download(
    rev: Rev,
    abort_cmd_supported: bool,
    max_polls: u32,
) -> Result<CdbPlan<CmisCdbFirmwareDownloadAbort, CmisCdbFirmwareDownloadAbortRequest>, FirmwareError>
{
    let request = abort_request(abort_cmd_supported)?;
    // 0102h has a legacy codec but no standalone command schema. Its support
    // witness is bit 0 in schemas/cmis/cdb-commands/0041-firmware-management-features.yaml:51.
    CdbOp::FirmwareManagementFeatures.check_rev(rev)?;
    Ok(Cdb::plan_checked::<CmisCdbFirmwareDownloadAbort, _>(
        request, rev, max_polls,
    )?)
}

/// Download firmware image to module via CDB commands.
/// Steps: CDB 0x0101 (Start) -> CDB 0x0103 per chunk -> CDB 0x0107 (Complete)
pub fn download<T: CmisTransport>(
    transport: &mut T,
    image: &[u8],
    chunk_size: Option<usize>,
    max_polls: u32,
) -> Result<DownloadOutcome, FirmwareError> {
    download_with_header(transport, image, 0, chunk_size, max_polls)
}

/// Download firmware, sending the first `start_payload_size` image bytes in
/// the Start command. Block addresses are relative to the remaining bytes.
/// The header must fit both the image and the Start request's 112-byte budget
/// for vendor data (120 LPL bytes minus eight fixed bytes).
pub fn download_with_header<T: CmisTransport>(
    transport: &mut T,
    image: &[u8],
    start_payload_size: usize,
    chunk_size: Option<usize>,
    max_polls: u32,
) -> Result<DownloadOutcome, FirmwareError> {
    let plan = DownloadPlan::prepare(image, start_payload_size, chunk_size, max_polls)?;
    drive(transport, plan, DownloadPlan::action, DownloadPlan::step)
}

enum DownloadCommand {
    Start(CdbPlan<CmisCdbFirmwareDownloadStart, CmisCdbFirmwareDownloadStartRequest>),
    Block(CdbPlan<CmisCdbFirmwareWriteBlockLpl, CmisCdbFirmwareWriteBlockLplRequest>),
    Complete(CdbPlan<CmisCdbFirmwareDownloadComplete, CmisCdbFirmwareDownloadCompleteRequest>),
}

impl DownloadCommand {
    fn action(&self) -> TransferStep<'_> {
        match self {
            Self::Start(plan) => plan.action(),
            Self::Block(plan) => plan.action(),
            Self::Complete(plan) => plan.action(),
        }
    }

    fn step(
        self,
        result: Result<TransferResult<'_>, ModuleError>,
    ) -> Result<Walk<Self, ()>, CdbError> {
        fn reduce<C: CdbCommand>(
            plan: CdbPlan<C, C::Request>,
            result: Result<TransferResult<'_>, ModuleError>,
            wrap: impl FnOnce(CdbPlan<C, C::Request>) -> DownloadCommand,
        ) -> Result<Walk<DownloadCommand, ()>, CdbError> {
            Ok(match plan.step(result)? {
                Walk::Next(next) => Walk::Next(wrap(next)),
                Walk::Complete(_) => Walk::Complete(()),
            })
        }
        match self {
            Self::Start(plan) => reduce(plan, result, Self::Start),
            Self::Block(plan) => reduce(plan, result, Self::Block),
            Self::Complete(plan) => reduce(plan, result, Self::Complete),
        }
    }
}

/// An LPL download walk borrowing the caller's image. Only one command is
/// staged at a time; the next is offered only after successful completion of
/// the current command. The owner must qualify firmware/image compatibility,
/// commands, and the backend, and hold mailbox exclusion across the walk.
pub struct DownloadPlan<'a> {
    blocks: &'a [u8],
    total_bytes: u32,
    chunk_size: usize,
    max_polls: u32,
    offset: usize,
    chunks_written: u32,
    command: DownloadCommand,
}

/// Plan Start, zero or more Write Block LPL commands, then Complete. The
/// poll limit applies separately to each command. The first
/// `start_payload_size` bytes go in Start; block addresses are relative to
/// the remainder. No implicit abort, run, commit or retry is scheduled.
pub fn plan_download(
    rev: Rev,
    image: &[u8],
    start_payload_size: usize,
    chunk_size: Option<usize>,
    max_polls: u32,
) -> Result<DownloadPlan<'_>, FirmwareError> {
    for op in [
        CdbOp::FirmwareDownloadStart,
        CdbOp::FirmwareWriteBlockLpl,
        CdbOp::FirmwareDownloadComplete,
    ] {
        op.check_rev(rev)?;
    }
    u32::try_from(image.len()).map_err(|_| FirmwareError::ImageTooLarge)?;
    DownloadPlan::prepare(image, start_payload_size, chunk_size, max_polls)
}

impl<'a> DownloadPlan<'a> {
    fn prepare(
        image: &'a [u8],
        start_payload_size: usize,
        chunk_size: Option<usize>,
        max_polls: u32,
    ) -> Result<Self, FirmwareError> {
        if start_payload_size > image.len() || start_payload_size > MAX_START_PAYLOAD_SIZE {
            return Err(FirmwareError::InvalidHeaderSize);
        }
        if image.is_empty() {
            return Err(FirmwareError::ImageEmpty);
        }
        let chunk_size = chunk_size
            .unwrap_or(DEFAULT_CHUNK_SIZE)
            .min(MAX_LPL_BLOCK_SIZE);
        if chunk_size == 0 {
            return Err(FirmwareError::ChunkTooLarge);
        }
        let total_bytes = image.len() as u32;
        let (header, blocks) = image.split_at(start_payload_size);
        let command = DownloadCommand::Start(CdbPlan::prepare(
            start_request(total_bytes, header),
            max_polls,
        )?);
        Ok(Self {
            blocks,
            total_bytes,
            chunk_size,
            max_polls,
            offset: 0,
            chunks_written: 0,
            command,
        })
    }

    /// The exact next transfer of the current command.
    pub fn action(&self) -> TransferStep<'_> {
        self.command.action()
    }

    /// Consume the current transfer result. A failed command ends the walk
    /// immediately and leaves any recovery (including abort) to the caller.
    pub fn step(
        mut self,
        result: Result<TransferResult<'_>, ModuleError>,
    ) -> Result<Walk<Self, DownloadOutcome>, FirmwareError> {
        let is_block = matches!(self.command, DownloadCommand::Block(_));
        let is_complete = matches!(self.command, DownloadCommand::Complete(_));
        self.command = match self.command.step(result)? {
            Walk::Next(next) => next,
            Walk::Complete(()) if is_complete => {
                return Ok(Walk::Complete(DownloadOutcome {
                    chunks_written: self.chunks_written,
                    total_bytes: self.total_bytes,
                }))
            }
            Walk::Complete(()) => {
                if is_block {
                    self.offset += self.chunk_size.min(self.blocks.len() - self.offset);
                    self.chunks_written += 1;
                }
                if self.offset == self.blocks.len() {
                    DownloadCommand::Complete(CdbPlan::prepare(
                        CmisCdbFirmwareDownloadCompleteRequest,
                        self.max_polls,
                    )?)
                } else {
                    let remaining = &self.blocks[self.offset..];
                    let chunk = &remaining[..self.chunk_size.min(remaining.len())];
                    DownloadCommand::Block(CdbPlan::prepare(
                        CmisCdbFirmwareWriteBlockLplRequest {
                            block_address: self.offset as u32,
                            firmware_block: chunk.to_vec(),
                        },
                        self.max_polls,
                    )?)
                }
            }
        };
        Ok(Walk::Next(self))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openxcvr_core::{
        error::ModuleError,
        transport::{Transport, I2C_ADDR_MODULE},
    };

    use crate::{
        adapter::cdb::CmisCdbFirmwareDownloadAbortResponse,
        operation::tests::{assert_same_trace, Transfer},
    };

    const LOWER_PAGE: u8 = 0x00;
    const CDB_PAGE: u8 = 0x9F;
    const CDB_STATUS_OFFSET: u8 = 37;
    const CDB_REPLY_LENGTH_OFFSET: u8 = 134;

    struct MockTransport {
        lower: [u8; 128],
        page_9f: [u8; 256],
        staged: Option<Vec<u8>>,
        commands: Vec<(u16, Vec<u8>)>,
    }

    impl MockTransport {
        fn new() -> Self {
            let mut lower = [0u8; 128];
            lower[CDB_STATUS_OFFSET as usize] = 0x01;
            Self {
                lower,
                page_9f: [0u8; 256],
                staged: None,
                commands: Vec::new(),
            }
        }

        fn written_commands(&self) -> Vec<u16> {
            self.commands.iter().map(|(cmd, _)| *cmd).collect()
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

            match (page, offset, buf.len()) {
                (LOWER_PAGE, CDB_STATUS_OFFSET, 1) => {
                    buf[0] = self.lower[CDB_STATUS_OFFSET as usize];
                    Ok(())
                }
                (CDB_PAGE, CDB_REPLY_LENGTH_OFFSET, 2) => {
                    buf.copy_from_slice(
                        &self.page_9f[CDB_REPLY_LENGTH_OFFSET as usize
                            ..CDB_REPLY_LENGTH_OFFSET as usize + 2],
                    );
                    Ok(())
                }
                (CDB_PAGE, _, _) => {
                    let start = offset as usize;
                    buf.copy_from_slice(&self.page_9f[start..start + buf.len()]);
                    Ok(())
                }
                _ => Err(ModuleError::Io(
                    format!(
                        "unexpected read page=0x{page:02x} offset={offset} len={}",
                        buf.len()
                    )
                    .into(),
                )),
            }
        }

        fn write(
            &mut self,
            slave_addr: u8,
            page: u8,
            bank: u8,
            offset: u8,
            data: &[u8],
        ) -> Result<(), ModuleError> {
            assert_eq!(slave_addr, I2C_ADDR_MODULE);
            assert_eq!((page, bank), (CDB_PAGE, 0));
            match offset {
                130 => {
                    assert_eq!(data.len(), 6 + usize::from(data[2]));
                    assert!(self.staged.replace(data[6..].to_vec()).is_none());
                }
                128 => {
                    let lpl = self
                        .staged
                        .take()
                        .expect("bytes 130 onward must precede CMDID");
                    let cmd = u16::from_be_bytes(data.try_into().unwrap());
                    self.commands.push((cmd, lpl));
                }
                _ => panic!("unexpected CDB write offset {offset}"),
            }
            let start = offset as usize;
            self.page_9f[start..start + data.len()].copy_from_slice(data);
            Ok(())
        }

        fn probe(&mut self) -> Result<(), ModuleError> {
            Ok(())
        }
    }

    impl CmisTransport for MockTransport {}

    #[test]
    fn firmware_driver_and_plan_have_identical_trace() {
        let image = [1, 2, 3, 4, 5, 6, 7];
        assert_same_trace(
            MockTransport::new,
            |fake| download_with_header(fake, &image, 2, Some(3), 1),
            plan_download(Rev::CMIS_5_3, &image, 2, Some(3), 1).unwrap(),
            DownloadPlan::action,
            DownloadPlan::step,
            (
                DownloadOutcome {
                    chunks_written: 2,
                    total_bytes: 7,
                },
                &[
                    // Start: image size 7 and the two-byte vendor header.
                    Transfer::read(0, 0, 37, &[0x01]),
                    Transfer::write(
                        0x9f,
                        0,
                        130,
                        &[0, 0, 10, 0xe9, 0, 0, 0, 0, 0, 7, 0, 0, 0, 0, 1, 2],
                    ),
                    Transfer::write(0x9f, 0, 128, &[0x01, 0x01]),
                    Transfer::read(0, 0, 37, &[0x01]),
                    Transfer::read(0x9f, 0, 134, &[0, 0]),
                    // Write Block LPL: block address 0, then 3 (relative to the body).
                    Transfer::read(0, 0, 37, &[0x01]),
                    Transfer::write(0x9f, 0, 130, &[0, 0, 7, 0xe8, 0, 0, 0, 0, 0, 0, 3, 4, 5]),
                    Transfer::write(0x9f, 0, 128, &[0x01, 0x03]),
                    Transfer::read(0, 0, 37, &[0x01]),
                    Transfer::read(0x9f, 0, 134, &[0, 0]),
                    Transfer::read(0, 0, 37, &[0x01]),
                    Transfer::write(0x9f, 0, 130, &[0, 0, 6, 0xe5, 0, 0, 0, 0, 0, 3, 6, 7]),
                    Transfer::write(0x9f, 0, 128, &[0x01, 0x03]),
                    Transfer::read(0, 0, 37, &[0x01]),
                    Transfer::read(0x9f, 0, 134, &[0, 0]),
                    // Complete: no request payload or reply body.
                    Transfer::read(0, 0, 37, &[0x01]),
                    Transfer::write(0x9f, 0, 130, &[0, 0, 0, 0xf7, 0, 0]),
                    Transfer::write(0x9f, 0, 128, &[0x01, 0x07]),
                    Transfer::read(0, 0, 37, &[0x01]),
                    Transfer::read(0x9f, 0, 134, &[0, 0]),
                ],
            ),
        );
    }

    #[test]
    fn firmware_abort_matches_base_wire_trace() {
        assert_same_trace(
            MockTransport::new,
            |fake| abort_download(fake, true, 1).map(|()| CmisCdbFirmwareDownloadAbortResponse),
            plan_abort_download(Rev::CMIS_5_3, true, 1).unwrap(),
            CdbPlan::action,
            CdbPlan::step,
            (
                CmisCdbFirmwareDownloadAbortResponse,
                &[
                    Transfer::read(0, 0, 37, &[0x01]),
                    Transfer::write(0x9f, 0, 130, &[0, 0, 0, 0xfc, 0, 0]),
                    Transfer::write(0x9f, 0, 128, &[0x01, 0x02]),
                    Transfer::read(0, 0, 37, &[0x01]),
                    Transfer::read(0x9f, 0, 134, &[0, 0]),
                ],
            ),
        );
    }

    #[test]
    fn test_download_empty_image() {
        let mut transport = MockTransport::new();

        assert!(matches!(
            download(&mut transport, &[], Some(128), 1),
            Err(FirmwareError::ImageEmpty)
        ));
    }

    #[test]
    fn test_download_sequence() {
        let mut transport = MockTransport::new();
        let image = vec![0u8; 256];

        let outcome = download(&mut transport, &image, Some(128), 1).unwrap();

        assert_eq!(
            outcome,
            DownloadOutcome {
                chunks_written: 3,
                total_bytes: 256,
            }
        );
        assert_eq!(
            transport.written_commands(),
            vec![0x0101, 0x0103, 0x0103, 0x0103, 0x0107]
        );
    }

    #[test]
    fn test_download_with_header_uses_block_offsets_relative_to_body() {
        let mut transport = MockTransport::new();
        let image = [1, 2, 3, 4, 5, 6, 7];
        let outcome = download_with_header(&mut transport, &image, 2, Some(3), 1).unwrap();
        assert_eq!(
            outcome,
            DownloadOutcome {
                chunks_written: 2,
                total_bytes: 7
            }
        );
        assert_eq!(
            transport.commands,
            vec![
                (0x0101, vec![0, 0, 0, 7, 0, 0, 0, 0, 1, 2]),
                (0x0103, vec![0, 0, 0, 0, 3, 4, 5]),
                (0x0103, vec![0, 0, 0, 3, 6, 7]),
                (0x0107, vec![]),
            ]
        );
    }

    #[test]
    fn test_download_with_header_can_send_entire_image_in_start() {
        let mut transport = MockTransport::new();
        let image = [0xA5; 112];
        let outcome = download_with_header(&mut transport, &image, image.len(), None, 1).unwrap();
        assert_eq!(
            outcome,
            DownloadOutcome {
                chunks_written: 0,
                total_bytes: 112
            }
        );
        assert_eq!(transport.written_commands(), [0x0101, 0x0107]);
        let start = &transport.commands[0].1;
        assert_eq!(start.len(), 120);
        assert_eq!(&start[..8], &[0, 0, 0, 112, 0, 0, 0, 0]);
        assert_eq!(&start[8..], &image);
    }

    #[test]
    fn test_download_with_header_rejects_header_larger_than_image_or_request() {
        for (image_len, header_len) in [(3, 4), (116, 113), (120, 114)] {
            let mut transport = MockTransport::new();
            assert!(matches!(
                download_with_header(&mut transport, &vec![0; image_len], header_len, None, 1),
                Err(FirmwareError::InvalidHeaderSize)
            ));
            assert!(transport.commands.is_empty());
            assert!(transport.staged.is_none());
        }
    }

    #[test]
    fn test_download_accepts_116_byte_chunks() {
        let mut transport = MockTransport::new();
        let image = [0xA5; 116];
        let outcome = download(&mut transport, &image, Some(116), 1).unwrap();
        assert_eq!(
            outcome,
            DownloadOutcome {
                chunks_written: 1,
                total_bytes: 116
            }
        );
        assert_eq!(transport.written_commands(), [0x0101, 0x0103, 0x0107]);
        let block = &transport.commands[1].1;
        assert_eq!(block.len(), 120);
        assert_eq!(&block[..4], &[0, 0, 0, 0]);
        assert_eq!(&block[4..], &image);
    }
}
