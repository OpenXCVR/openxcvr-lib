//! Linux positional-I/O transport over a kernel `eeprom` sysfs file.
//!
//! Both `/sys/class/xcvr/xcvr<N>/eeprom` (the OpenXCVR kernel module) and the legacy
//! `optoe` file `/sys/bus/i2c/devices/<bus>-0050/eeprom` expose the module
//! EEPROM as one flat binary map of bank 0 only.
//!
//! The kernel module's sysfs ABI, `Documentation/ABI/testing/sysfs-driver-xcvr` (the
//! `/sys/class/xcvr/xcvr<N>/eeprom` entry) says that file is byte- and
//! size-identical to the optoe `eeprom` — 32896 bytes for paged QSFP/CMIS,
//! 512 bytes for SFP — and that both are served by the same read/write core.
//! Offsets below 256 are the A0h lower page and upper page 0; offsets at or
//! above 256 are further upper pages. An unimplemented upper page is absent:
//! a read that starts on one returns `ENODATA`, and a read that reaches one
//! mid-request stops as a short read.
//! `Documentation/xcvr/arch/internals/optoe-compat.rst` is the shim that
//! fronts those same EEPROM bytes on the legacy optoe path; it does not
//! restate the numeric map. The map both surfaces implement is
//! `optoe_translate_offset()` in `core/optoe_compat.c`:
//!
//! - **Paged QSFP/CMIS (32896 bytes, `(1 + 256) * 128`):** file offsets
//!   `0..128` are the page-independent lower half. An offset `>= 128` selects
//!   upper page `(off >> 7) - 1` at in-page address `128 + (off & 0x7f)`, so
//!   upper page `N` (`0x00..=0xFF`) of bank 0 occupies
//!   `128 + N * 128 .. 256 + N * 128` (page `00h` is `128..256`).
//! - **SFP (512 bytes):** `A0h` bytes `0..256` live at file offsets `0..256`.
//!   Offsets `> 255` are the A2h space (i2c `0x51`, transport slave `0xA2`)
//!   shifted down by 256, so `A2h` page 0 bytes `0..256` live at `256..512`.
//!   The file stops at 512; the architected two-address size of 33152 is not
//!   exposed.
//!
//! [`EepromFile`] implements [`openxcvr_core::transport::Transport`] over an
//! opened `eeprom` file using [`BufTransport`]-compatible offset semantics
//! (`0..128` addresses lower memory with canonical `page = 0`; `128..256`
//! addresses the selected upper page for paged modules; SFP uses `page = 0`
//! and selects `A0h`/`A2h` by slave address). It is a pure caller-directed
//! mechanism: nothing is written on `open` or `probe` (`probe` reads one byte
//! at file offset `0`), reads use [`FileExt::read_exact_at`], and a `write`
//! the caller invokes submits exactly one [`FileExt::write_at`]. The remainder
//! of a short write is never resubmitted: the kernel ABI confirms only the
//! returned leading count, and the bytes past it may already have reached the
//! module, so the caller re-reads them before deciding to write again.
//!
//! # Error mapping
//!
//! All failures return [`ModuleError::Io`] carrying an [`IoError`]:
//!
//! - OS and short-read failures from opening, `metadata`, or `read_exact_at`
//!   preserve the original [`std::io::Error`] in the `Error::source` chain
//!   (including `ENODATA` for an absent upper page and
//!   [`std::io::ErrorKind::UnexpectedEof`] for a short read).
//! - A failed or short `write` wraps [`crate::Error`] marked
//!   [`crate::Error::write_may_have_applied`] (the crate's write-boundary
//!   contract), with the OS error text in its detail; a short count is
//!   [`crate::ErrorKind::ShortTransfer`] naming the confirmed byte count.
//! - [`EepromFile::open_read_only`] refuses writes before submission, with
//!   [`crate::ErrorKind::PermissionDenied`] and no write uncertainty.
//! - Layout, bank, page, slave-address, and range-overflow rejections wrap
//!   [`crate::Error`] ([`crate::ErrorKind::Invalid`] or
//!   [`crate::ErrorKind::Unsupported`]) in the `Error::source` chain.
//!
//! [`BufTransport`]: openxcvr_core::transport::BufTransport

use std::fs::{File, OpenOptions};
use std::io::ErrorKind as IoErrorKind;
use std::os::unix::fs::FileExt;
use std::path::Path;

use openxcvr_core::error::{IoError, ModuleError};
use openxcvr_core::transport::{
    Transport, I2C_ADDR_MODULE, I2C_ADDR_SFF8472_BASE, I2C_ADDR_SFF8472_DIAG,
};

/// Expected file length in bytes for a paged QSFP/CMIS kernel `eeprom` file:
/// 128 bytes of lower memory plus 256 upper pages of 128 bytes each.
pub const PAGED_EEPROM_LEN: u64 = 128 + 256 * 128;

/// Expected file length in bytes for an SFP (SFF-8472) kernel `eeprom` file:
/// 256 bytes of `A0h` followed by 256 bytes of `A2h`.
pub const SFP_EEPROM_LEN: u64 = 512;

/// Flat-file EEPROM layout determined from the file length at open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EepromLayout {
    /// 32,896-byte paged QSFP/CMIS map (`I2C_ADDR_MODULE` / `0x50`, bank 0).
    Paged,
    /// 512-byte SFP map (`I2C_ADDR_SFF8472_BASE` / `0xA0` and
    /// `I2C_ADDR_SFF8472_DIAG` / `0xA2`, also accepting 7-bit aliases
    /// `0x50` / `0x51`, page 0, bank 0).
    Sfp,
}

/// Caller-directed Linux transport over a kernel `eeprom` file
/// (`/sys/class/xcvr/xcvr<N>/eeprom` or optoe
/// `/sys/bus/i2c/devices/<bus>-0050/eeprom`).
#[derive(Debug)]
pub struct EepromFile {
    file: File,
    layout: EepromLayout,
    read_only: bool,
}

impl EepromFile {
    /// Open a kernel `eeprom` file at `path` and infer its flat layout from its
    /// file length (`32896` for paged QSFP/CMIS, `512` for SFP).
    ///
    /// Opens read-write when permitted so [`Transport::write`] is available to
    /// privileged callers, and falls back to read-only if opening for write is
    /// denied by file permissions (e.g. unprivileged access to a `0644` sysfs
    /// `eeprom` node). Nothing is written on open.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ModuleError> {
        let path = path.as_ref();
        let (file, read_only) = match OpenOptions::new().read(true).write(true).open(path) {
            Ok(file) => (file, false),
            Err(err) if err.kind() == IoErrorKind::PermissionDenied => (
                File::open(path).map_err(|read_err| {
                    os_error(
                        format!("opening eeprom file {}: {read_err}", path.display()),
                        read_err,
                    )
                })?,
                true,
            ),
            Err(err) => {
                return Err(os_error(
                    format!("opening eeprom file {}: {err}", path.display()),
                    err,
                ));
            }
        };
        if read_only {
            Self::from_file_read_only(file)
        } else {
            Self::from_file(file)
        }
    }

    /// Open a kernel `eeprom` file strictly read-only, even when writable.
    /// Infers the flat layout as in [`Self::open`]. Writes are refused before
    /// reaching the file.
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self, ModuleError> {
        let path = path.as_ref();
        let file = File::open(path).map_err(|err| {
            os_error(
                format!("opening eeprom file {}: {err}", path.display()),
                err,
            )
        })?;
        Self::from_file_read_only(file)
    }

    /// Wrap an already-opened read-only `eeprom` [`File`] and infer its flat
    /// layout from its length (`32896` for paged QSFP/CMIS, `512` for SFP).
    /// Writes are refused before reaching the file.
    pub fn from_file_read_only(file: File) -> Result<Self, ModuleError> {
        let mut transport = Self::from_file(file)?;
        transport.read_only = true;
        Ok(transport)
    }

    /// Wrap an already-opened `eeprom` [`File`] and infer its flat layout from
    /// its length (`32896` for paged QSFP/CMIS, `512` for SFP). Nothing is
    /// written.
    pub fn from_file(file: File) -> Result<Self, ModuleError> {
        let metadata = file
            .metadata()
            .map_err(|err| os_error(format!("reading eeprom file metadata: {err}"), err))?;
        let layout = match metadata.len() {
            PAGED_EEPROM_LEN => EepromLayout::Paged,
            SFP_EEPROM_LEN => EepromLayout::Sfp,
            other => {
                return Err(transport_error(
                    crate::ErrorKind::Invalid,
                    format!(
                        "unexpected eeprom file length {other} bytes (expected {PAGED_EEPROM_LEN} for paged QSFP/CMIS or {SFP_EEPROM_LEN} for SFP)"
                    ),
                ));
            }
        };
        Ok(Self {
            file,
            layout,
            read_only: false,
        })
    }

    /// The flat layout detected when this file was opened.
    #[must_use]
    pub fn layout(&self) -> EepromLayout {
        self.layout
    }

    /// Release and return the underlying [`File`].
    #[must_use]
    pub fn into_inner(self) -> File {
        self.file
    }

    fn map_offset(
        &self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        len: usize,
    ) -> Result<u64, ModuleError> {
        if bank != 0 {
            return Err(transport_error(
                crate::ErrorKind::Unsupported,
                format!("nonzero bank {bank} is unsupported; flat eeprom map covers bank 0 only"),
            ));
        }
        match self.layout {
            EepromLayout::Paged => {
                if slave_addr != I2C_ADDR_MODULE {
                    return Err(transport_error(
                        crate::ErrorKind::Unsupported,
                        format!(
                            "unknown slave address 0x{slave_addr:02x} for paged eeprom layout (expected 0x{I2C_ADDR_MODULE:02x})"
                        ),
                    ));
                }
                match (page, offset) {
                    (0x00, 0..=127) => {
                        let remaining = 128 - usize::from(offset);
                        if len > remaining {
                            return Err(transport_error(
                                crate::ErrorKind::Invalid,
                                format!(
                                    "eeprom access crosses end of lower memory (128 bytes): page=0x00 offset={offset} len={len}"
                                ),
                            ));
                        }
                        Ok(u64::from(offset))
                    }
                    (page, 128..=255) => {
                        let remaining = 256 - usize::from(offset);
                        if len > remaining {
                            return Err(transport_error(
                                crate::ErrorKind::Invalid,
                                format!(
                                    "eeprom access crosses end of 256-byte view: page=0x{page:02x} offset={offset} len={len}"
                                ),
                            ));
                        }
                        Ok(128 + u64::from(page) * 128 + u64::from(offset - 128))
                    }
                    (_, 0..=127) => Err(transport_error(
                        crate::ErrorKind::Unsupported,
                        format!(
                            "lower-memory offset {offset} requires page 0x00, got page 0x{page:02x}"
                        ),
                    )),
                }
            }
            EepromLayout::Sfp => {
                if page != 0 {
                    return Err(transport_error(
                        crate::ErrorKind::Unsupported,
                        format!("page 0x{page:02x} is outside SFP eeprom layout (page 0x00 only)"),
                    ));
                }
                let base = match slave_addr {
                    I2C_ADDR_SFF8472_BASE | 0x50 => 0u64,
                    I2C_ADDR_SFF8472_DIAG | 0x51 => 256u64,
                    _ => {
                        return Err(transport_error(
                            crate::ErrorKind::Unsupported,
                            format!(
                                "unknown slave address 0x{slave_addr:02x} for SFP eeprom layout (expected 0x{I2C_ADDR_SFF8472_BASE:02x} or 0x{I2C_ADDR_SFF8472_DIAG:02x})"
                            ),
                        ));
                    }
                };
                let remaining = 256 - usize::from(offset);
                if len > remaining {
                    return Err(transport_error(
                        crate::ErrorKind::Invalid,
                        format!(
                            "eeprom access crosses end of 256-byte view: slave_addr=0x{slave_addr:02x} offset={offset} len={len}"
                        ),
                    ));
                }
                Ok(base + u64::from(offset))
            }
        }
    }
}

impl Transport for EepromFile {
    fn read(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        let file_offset = self.map_offset(slave_addr, page, bank, offset, buf.len())?;
        self.file.read_exact_at(buf, file_offset).map_err(|err| {
            os_error(
                format!(
                    "eeprom read at file offset {file_offset} (len {}) failed: {err}",
                    buf.len()
                ),
                err,
            )
        })
    }

    fn write(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> Result<(), ModuleError> {
        if self.read_only {
            return Err(transport_error(
                crate::ErrorKind::PermissionDenied,
                "eeprom file was opened read-only".into(),
            ));
        }
        let file_offset = self.map_offset(slave_addr, page, bank, offset, data.len())?;
        // Exactly one positional write: the remainder of a short write is never resubmitted.
        finish_write(
            self.file.write_at(data, file_offset),
            data.len(),
            file_offset,
        )
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        let slave_addr = match self.layout {
            EepromLayout::Paged => I2C_ADDR_MODULE,
            EepromLayout::Sfp => I2C_ADDR_SFF8472_BASE,
        };
        self.read(slave_addr, 0, 0, 0, &mut [0u8; 1])
    }
}

fn os_error(message: String, err: std::io::Error) -> ModuleError {
    ModuleError::Io(IoError::with_source(message, err))
}

/// Classify the outcome of the single write `write` submits. Everything here is at the
/// write boundary, so every failure is marked [`crate::Error::uncertain`]: per the kernel
/// ABI (sysfs-driver-xcvr, the `eeprom` entry) a short count confirms only the leading
/// bytes, the bytes past it may already have reached the module, and the caller re-reads
/// them before deciding whether to write again.
fn finish_write(
    outcome: std::io::Result<usize>,
    len: usize,
    file_offset: u64,
) -> Result<(), ModuleError> {
    let error = match outcome {
        Ok(written) if written == len => return Ok(()),
        Ok(written) => crate::Error::new(
            crate::ErrorKind::ShortTransfer,
            format!(
                "eeprom write at file offset {file_offset}: {written} of {len} bytes confirmed; \
                 bytes past the confirmed count may have reached the module"
            ),
        ),
        Err(err) => crate::Error::new(
            write_error_kind(&err),
            format!("eeprom write at file offset {file_offset} (len {len}) failed: {err}"),
        ),
    }
    .uncertain();
    let message = error.detail.clone();
    Err(ModuleError::Io(IoError::with_source(message, error)))
}

/// The OS error classes a caller can act on, from `std` alone (this module takes no
/// `libc`): the rest is `Io`, with the OS text and errno kept in the detail.
fn write_error_kind(err: &std::io::Error) -> crate::ErrorKind {
    match err.kind() {
        IoErrorKind::PermissionDenied => crate::ErrorKind::PermissionDenied,
        IoErrorKind::TimedOut => crate::ErrorKind::Timeout,
        IoErrorKind::WriteZero | IoErrorKind::UnexpectedEof => crate::ErrorKind::ShortTransfer,
        _ => crate::ErrorKind::Io,
    }
}

fn transport_error(kind: crate::ErrorKind, message: String) -> ModuleError {
    let inner = crate::Error::new(kind, message.clone());
    ModuleError::Io(IoError::with_source(message, inner))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;

    #[test]
    fn os_error_preserves_raw_errno_in_source_chain() {
        const LINUX_ENODATA: i32 = 61;
        let err = os_error(
            "absent upper page".into(),
            std::io::Error::from_raw_os_error(LINUX_ENODATA),
        );
        let io = err
            .source()
            .and_then(|s| s.source())
            .and_then(|s| s.downcast_ref::<std::io::Error>())
            .expect("std::io::Error must remain reachable via Error::source");
        assert_eq!(io.raw_os_error(), Some(LINUX_ENODATA));
    }

    fn transport_error_of(err: &ModuleError) -> &crate::Error {
        err.source()
            .and_then(|s| s.source())
            .and_then(|s| s.downcast_ref::<crate::Error>())
            .expect("the crate transport Error must be reachable via Error::source")
    }

    #[test]
    fn a_complete_write_is_ok() {
        assert!(finish_write(Ok(4), 4, 130).is_ok());
    }

    #[test]
    fn a_short_write_is_an_uncertain_short_transfer_never_a_retry() {
        // sysfs-driver-xcvr eeprom: only the returned leading count is confirmed and the
        // bytes past it may already have reached the module.
        for confirmed in [0, 1, 3] {
            let err = finish_write(Ok(confirmed), 4, 130).expect_err("a short write must fail");
            let inner = transport_error_of(&err);
            assert_eq!(inner.kind, crate::ErrorKind::ShortTransfer);
            assert!(
                inner.write_may_have_applied,
                "short write of {confirmed} must be uncertain"
            );
            assert!(
                inner.detail.contains(&format!("{confirmed} of 4")),
                "{}",
                inner.detail
            );
        }
    }

    #[test]
    fn an_os_error_at_the_write_boundary_is_uncertain_and_keeps_its_text() {
        let cases = [
            (
                std::io::ErrorKind::PermissionDenied,
                crate::ErrorKind::PermissionDenied,
            ),
            (std::io::ErrorKind::TimedOut, crate::ErrorKind::Timeout),
            (
                std::io::ErrorKind::WriteZero,
                crate::ErrorKind::ShortTransfer,
            ),
            (std::io::ErrorKind::Other, crate::ErrorKind::Io),
        ];
        for (io_kind, expected) in cases {
            let err = finish_write(Err(std::io::Error::new(io_kind, "module said no")), 4, 130)
                .expect_err("an OS error must fail");
            let inner = transport_error_of(&err);
            assert_eq!(inner.kind, expected, "{io_kind:?}");
            assert!(
                inner.write_may_have_applied,
                "{io_kind:?} must be uncertain"
            );
            assert!(inner.detail.contains("module said no"), "{}", inner.detail);
        }
    }
}
