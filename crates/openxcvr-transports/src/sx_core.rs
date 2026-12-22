//! Linux positional-I/O transport over the NVIDIA `sx_core` per-page EEPROM files.
//!
//! On NVIDIA Spectrum switches the transceiver cages are wired to the switch ASIC,
//! not to a CPU i2c adapter, so neither i2c-dev nor optoe can reach a module. The
//! `sx_core` driver relays module memory through the ASIC and exposes one sysfs
//! file per page under `/sys/module/sx_core/asic0/module<N>/`:
//!
//! - `eeprom/pages/0/i2c-0x50/data`: 256 bytes, lower memory then upper page 00h
//!   (`A0h` on an SFP);
//! - `eeprom/pages/0/i2c-0x51/data`: 256 bytes, the SFP `A2h` space;
//! - `eeprom/pages/<P>/data`: 128 bytes, upper page `P` (decimal) for `P >= 1`.
//!
//! `<N>` counts cages from zero. The tree exists for empty cages too, where every
//! access fails with `EIO` and the `present` attribute reads `0`. The driver selects
//! pages itself and offers bank 0 only through these files.
//!
//! # Shared ownership and refused writes
//!
//! By default the switch firmware also manages every module: it powers it up,
//! selects applications and masks interrupts. A host write to the bytes it uses
//! could be overwritten or could disturb the port. [`SxCoreEeprom`] therefore
//! refuses, before anything is sent, a write that touches a range NVIDIA's own
//! SONiC platform code (`limited_eeprom` in `sonic_platform/sfp.py`) treats as
//! firmware-owned. NVIDIA lifts that limit on hosts configured for software module
//! control. This transport does not: a separate check of who is in control could
//! be stale by the time the write is submitted.
//!
//! Page and bank selection bytes are refused too: the driver selects the page for
//! each file, and a caller addresses pages through [`Transport`].
//!
//! Both rules go by address alone, without reading the module family first, so the
//! CMIS and SFF-8636 sets are enforced together. That also withholds bytes 230-251
//! of the CMIS user EEPROM (page 03h) and, because byte 126 is the CMIS bank
//! selection, the SFF-8636 password entry field at bytes 123-126.
//!
//! This refusal does not make other writes exclusive. The firmware and other host
//! processes can still access the module between any two calls.
//!
//! # Writes and errors
//!
//! Like [`crate::eeprom_file`], this is a caller-directed mechanism: opening and
//! probing write nothing, one [`Transport::write`] submits exactly one positional
//! write, and nothing is replayed. Failures use the same mapping, so
//! [`crate::classify`] treats them like every other backend. A refused write is
//! [`crate::ErrorKind::PermissionDenied`] with no write uncertainty; a failed or
//! short one is marked [`crate::Error::write_may_have_applied`]. A failed read, or
//! a write the driver rejects, is [`crate::ErrorKind::Disconnected`] while the cage
//! reports no module; a short write stays [`crate::ErrorKind::ShortTransfer`].

use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use openxcvr_core::error::{IoError, ModuleError};
use openxcvr_core::transport::{
    Transport, I2C_ADDR_MODULE, I2C_ADDR_SFF8472_BASE, I2C_ADDR_SFF8472_DIAG,
};

use crate::eeprom_file::{finish_write, os_error, transport_error};
use crate::unix_errno::Context as ErrnoContext;

/// Directory holding the `module<N>` trees of the first switch ASIC.
pub const SX_CORE_ROOT: &str = "/sys/module/sx_core/asic0";

/// SFF-8472 `A2h` in 7-bit form, as accepted by [`crate::eeprom_file`].
const I2C_ADDR_DIAG_7BIT: u8 = 0x51;

/// The CMIS bank and page selection bytes. SFF-8636 and SFF-8472 select with 127
/// only; byte 126 is refused at `50h` whatever the family.
const SELECTION: (u8, u8) = (126, 127);

/// Inclusive byte ranges, as `(page, first, last)`, that the switch firmware owns
/// at address `50h`.
const FIRMWARE_OWNED: &[(u8, u8, u8)] = &[
    // CMIS: module global controls, then the module-level flag masks.
    (0x00, 26, 26),
    (0x00, 31, 36),
    // CMIS page 10h: every lane and data path control.
    (0x10, 128, 255),
    // SFF-8636: Tx disable and rate select, power control, CDR control, masks.
    (0x00, 86, 88),
    (0x00, 93, 93),
    (0x00, 98, 106),
    // SFF-8636 page 03h: equalizer, emphasis, amplitude and lane controls and masks.
    (0x03, 230, 251),
];

/// As [`FIRMWARE_OWNED`], for the SFF-8472 `A2h` space: status/control, the flag
/// masks and extended control.
const FIRMWARE_OWNED_A2H: &[(u8, u8, u8)] = &[(0x00, 110, 110), (0x00, 114, 115), (0x00, 118, 118)];

const EMPTY_CAGE: &str = "the driver reports no module in this cage";

/// Caller-directed Linux transport over one cage's `sx_core` EEPROM files.
#[derive(Debug)]
pub struct SxCoreEeprom {
    module_dir: PathBuf,
    read_only: bool,
}

/// One page file and the position inside it.
struct Target {
    path: PathBuf,
    offset: u64,
    a2h: bool,
}

impl SxCoreEeprom {
    /// Open cage `module` (counted from zero) of the first ASIC for reads and
    /// writes. Writes still need permission on the driver's files. Nothing is read
    /// from or written to the module.
    pub fn open(module: u16) -> Result<Self, ModuleError> {
        Self::open_dir(module_dir(module))
    }

    /// Open cage `module` like [`Self::open`], refusing every write.
    pub fn open_read_only(module: u16) -> Result<Self, ModuleError> {
        Self::open_dir_read_only(module_dir(module))
    }

    /// Open an explicit `module<N>` directory, for a second ASIC or a test tree.
    pub fn open_dir(module_dir: impl Into<PathBuf>) -> Result<Self, ModuleError> {
        let module_dir = module_dir.into();
        let page0 = module_dir.join("eeprom/pages/0/i2c-0x50/data");
        fs::metadata(&page0).map_err(|err| {
            os_error(
                format!("opening sx_core module file {}: {err}", page0.display()),
                &err,
                ErrnoContext::Open,
            )
        })?;
        Ok(Self {
            module_dir,
            read_only: false,
        })
    }

    /// Open an explicit `module<N>` directory, refusing every write.
    pub fn open_dir_read_only(module_dir: impl Into<PathBuf>) -> Result<Self, ModuleError> {
        let mut transport = Self::open_dir(module_dir)?;
        transport.read_only = true;
        Ok(transport)
    }

    /// True only when the driver reports an empty cage.
    fn cage_is_empty(&self) -> bool {
        fs::read_to_string(self.module_dir.join("present")).is_ok_and(|text| text.trim() == "0")
    }

    fn target(
        &self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        len: usize,
    ) -> Result<Target, ModuleError> {
        if bank != 0 {
            return Err(unsupported(format!(
                "nonzero bank {bank} is unsupported; the sx_core page files cover bank 0 only"
            )));
        }
        let a2h = matches!(slave_addr, I2C_ADDR_SFF8472_DIAG | I2C_ADDR_DIAG_7BIT);
        if !a2h && !matches!(slave_addr, I2C_ADDR_MODULE | I2C_ADDR_SFF8472_BASE) {
            return Err(unsupported(format!(
                "unknown slave address 0x{slave_addr:02x} for sx_core page files"
            )));
        }
        // SFF-8472 addresses A0h and A2h as flat 256-byte spaces; paged modules
        // treat lower memory and the upper page as separate windows.
        let flat = a2h || slave_addr == I2C_ADDR_SFF8472_BASE;
        let (file, file_offset) = match (page, offset) {
            (0, _) if a2h => ("0/i2c-0x51/data".to_owned(), offset),
            (_, _) if a2h => {
                return Err(unsupported(format!(
                    "page 0x{page:02x} at slave address 0x{slave_addr:02x} is not exposed by sx_core"
                )));
            }
            (0, _) => ("0/i2c-0x50/data".to_owned(), offset),
            (_, 128..=255) => (format!("{page}/data"), offset - 128),
            (_, 0..=127) => {
                return Err(unsupported(format!(
                    "lower-memory offset {offset} requires page 0x00, got page 0x{page:02x}"
                )));
            }
        };
        let window_end = if offset < 128 && !flat { 128 } else { 256 };
        if usize::from(offset) + len > window_end {
            return Err(transport_error(
                crate::ErrorKind::Invalid,
                format!(
                    "eeprom access crosses byte {window_end}: page=0x{page:02x} offset={offset} len={len}"
                ),
            ));
        }
        Ok(Target {
            path: self.module_dir.join("eeprom/pages").join(file),
            offset: u64::from(file_offset),
            a2h,
        })
    }

    /// Refuse a write that needs no I/O to know it must not be sent.
    fn admit_write(&self, a2h: bool, page: u8, offset: u8, len: usize) -> Result<(), ModuleError> {
        if self.read_only {
            return Err(denied("sx_core module was opened read-only".into()));
        }
        if len == 0 {
            return Ok(());
        }
        let first = usize::from(offset);
        let last = first + len - 1;
        let touches = |lo: u8, hi: u8| first <= usize::from(hi) && last >= usize::from(lo);

        if page == 0 && touches(if a2h { 127 } else { SELECTION.0 }, SELECTION.1) {
            return Err(denied(format!(
                "write to bytes {first}-{last} touches page selection, which the sx_core driver \
                 performs; address the page directly instead"
            )));
        }
        let owned = if a2h {
            FIRMWARE_OWNED_A2H
        } else {
            FIRMWARE_OWNED
        };
        match owned.iter().find(|r| r.0 == page && touches(r.1, r.2)) {
            Some((_, lo, hi)) => Err(denied(format!(
                "write to page 0x{page:02x} bytes {first}-{last} refused: the switch firmware \
                 owns bytes {lo}-{hi}"
            ))),
            None => Ok(()),
        }
    }
}

impl Transport for SxCoreEeprom {
    fn read(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        let target = self.target(slave_addr, page, bank, offset, buf.len())?;
        let place = target.place();
        let file = File::open(&target.path).map_err(|err| {
            os_error(
                format!("opening {place} for reading: {err}"),
                &err,
                ErrnoContext::Open,
            )
        })?;
        file.read_exact_at(buf, target.offset).map_err(|err| {
            let message = format!("eeprom read at {place} (len {}) failed: {err}", buf.len());
            if self.cage_is_empty() {
                return transport_error(
                    crate::ErrorKind::Disconnected,
                    format!("{message}; {EMPTY_CAGE}"),
                );
            }
            os_error(message, &err, ErrnoContext::Transfer)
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
        let target = self.target(slave_addr, page, bank, offset, data.len())?;
        self.admit_write(target.a2h, page, offset, data.len())?;
        let place = target.place();
        let file = OpenOptions::new()
            .write(true)
            .open(&target.path)
            .map_err(|err| {
                os_error(
                    format!("opening {place} for writing: {err}"),
                    &err,
                    ErrnoContext::Open,
                )
            })?;
        // Exactly one positional write: the remainder of a short write is never resubmitted.
        let outcome = file.write_at(data, target.offset);
        if let Err(err) = &outcome {
            if self.cage_is_empty() {
                let message = format!("eeprom write at {place} failed: {err}; {EMPTY_CAGE}");
                let inner = crate::Error::new(crate::ErrorKind::Disconnected, message.clone());
                let inner = inner.uncertain();
                return Err(ModuleError::Io(IoError::with_source(message, inner)));
            }
        }
        finish_write(outcome, data.len(), place)
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        self.read(I2C_ADDR_MODULE, 0, 0, 0, &mut [0u8; 1])
    }
}

impl Target {
    fn place(&self) -> String {
        format!("{} of {}", self.offset, self.path.display())
    }
}

fn module_dir(module: u16) -> PathBuf {
    Path::new(SX_CORE_ROOT).join(format!("module{module}"))
}

fn unsupported(message: String) -> ModuleError {
    transport_error(crate::ErrorKind::Unsupported, message)
}

fn denied(message: String) -> ModuleError {
    transport_error(crate::ErrorKind::PermissionDenied, message)
}
