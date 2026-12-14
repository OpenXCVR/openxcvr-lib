use std::{error::Error, fmt};

use openxcvr_core::error::ModuleError;

use crate::{
    adapter::cdb::{
        Cdb, CdbError, CmisCdbFirmwareDownloadAbort, CmisCdbFirmwareDownloadAbortRequest,
        CmisCdbFirmwareDownloadComplete, CmisCdbFirmwareDownloadCompleteRequest,
        CmisCdbFirmwareDownloadStart, CmisCdbFirmwareDownloadStartRequest,
        CmisCdbFirmwareWriteBlockLpl, CmisCdbFirmwareWriteBlockLplRequest,
        FIRMWARE_START_FIXED_LPL_LEN, MAX_REQUEST_LPL_LEN,
    },
    module::CmisTransport,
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

/// Abort an incomplete firmware download through an idle CDB mailbox.
/// `abort_cmd_supported` must come from this module's Firmware Management
/// Features (CMD 0041h, byte 137 bit 0). This is a separate operation from
/// [`download`], which returns the original failure without attempting abort.
pub fn abort_download<T: CmisTransport>(
    transport: &mut T,
    abort_cmd_supported: bool,
    max_polls: u32,
) -> Result<(), FirmwareError> {
    if !abort_cmd_supported {
        return Err(FirmwareError::AbortUnsupported);
    }
    Cdb::send::<CmisCdbFirmwareDownloadAbort, _>(
        transport,
        &CmisCdbFirmwareDownloadAbortRequest,
        max_polls,
    )?;
    Ok(())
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
    if start_payload_size > image.len() || start_payload_size > MAX_START_PAYLOAD_SIZE {
        return Err(FirmwareError::InvalidHeaderSize);
    }
    if image.is_empty() {
        return Err(FirmwareError::ImageEmpty);
    }

    let chunk_sz = chunk_size
        .unwrap_or(DEFAULT_CHUNK_SIZE)
        .min(MAX_LPL_BLOCK_SIZE);
    if chunk_sz == 0 {
        return Err(FirmwareError::ChunkTooLarge);
    }

    Cdb::send::<CmisCdbFirmwareDownloadStart, _>(
        transport,
        &CmisCdbFirmwareDownloadStartRequest {
            image_size: image.len() as u32,
            vendor_data: image[..start_payload_size].to_vec(),
            ..Default::default()
        },
        max_polls,
    )?;

    let mut chunks_written = 0;
    for (index, chunk) in image[start_payload_size..].chunks(chunk_sz).enumerate() {
        Cdb::send::<CmisCdbFirmwareWriteBlockLpl, _>(
            transport,
            &CmisCdbFirmwareWriteBlockLplRequest {
                block_address: (index * chunk_sz) as u32,
                firmware_block: chunk.to_vec(),
            },
            max_polls,
        )?;
        chunks_written += 1;
    }

    Cdb::send::<CmisCdbFirmwareDownloadComplete, _>(
        transport,
        &CmisCdbFirmwareDownloadCompleteRequest,
        max_polls,
    )?;

    Ok(DownloadOutcome {
        chunks_written,
        total_bytes: image.len() as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use openxcvr_core::{
        error::ModuleError,
        transport::{Transport, I2C_ADDR_MODULE},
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
