//! Pure-Rust i2c-dev [`I2cBus`] for the keep-bound Linux path.
//!
//! Opens the adapter node through [`I2cDev`], the i2c-dev access layer shared
//! with `openxcvr_core`'s page-blind [`LinuxI2cTransport`], and joins the same
//! `I2cBus` → `paged::Memory` path HID uses. The address is claimed with plain
//! `I2C_SLAVE` per transfer — `I2C_SLAVE_FORCE` is never used, so an address
//! owned by a kernel driver at claim time fails as `EBUSY` instead of being
//! stolen. The claim is a check, not a reservation against later binding.
//! `I2C_RDWR` carries write and repeated-start write_read pairs on adapters
//! with raw I2C support. Otherwise the adapter must support SMBus I2C block
//! reads and writes, which use a one-byte register and up to 32 data bytes.
//!
//! [`LinuxI2cTransport`]: openxcvr_core::transports::LinuxI2cTransport

use std::cell::RefCell;
use std::fs::Metadata;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, RawFd};
use std::path::Path;
use std::rc::Rc;
use std::time::Instant;

use openxcvr_core::transports::linux_i2c::{I2cDev, SMBUS_I2C_BLOCK_MAX};

use crate::bus::{Address7, I2cBus, Limits};
use crate::exclusive::DeviceLock;
use crate::ofd_lock;
use crate::unix_errno::{self, Context as ErrnoContext};
use crate::{remaining, Error, ErrorKind, Result};

/// One i2c-dev adapter node under an advisory per-adapter-node lock, so a
/// second cooperating open in the same lock namespace reports `Busy`.
///
/// Field declaration order is a load-bearing drop-order invariant: `adapter`
/// MUST be declared before `_lock` so dropping `I2cDevBus` closes the adapter
/// descriptor (releasing its FD-bound OFD lock) before `_lock` releases the
/// advisory path lock.
pub struct I2cDevBus {
    adapter: Adapter<I2cDev>,
    // Held for the lifetime of the node, like the HID per-path lock.
    _lock: DeviceLock,
}

impl I2cDevBus {
    /// Opens `path` (e.g. `/dev/i2c-1`) under its advisory lock, following
    /// symlinks. Returns [`ErrorKind::Unsupported`] if neither transfer mode
    /// is available.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let lock = DeviceLock::acquire(path.as_os_str())?;
        let node = I2cDev::open(path).map_err(|e| map(e, Phase::Open))?;
        // The legacy I2cDev::open acquired the FD-bound lock before its
        // first ioctl. The verified path acquires it after fstat verification.
        Self::finish_locked_open(lock, node, adapter_functions)
    }

    /// Takes the advisory lock and opens `path` without following a final
    /// symlink. Calls `verify` with metadata from the opened descriptor before
    /// any bus ioctl. `verify` decides whether this is the expected adapter.
    /// On success, capabilities and transfers use that same descriptor.
    pub fn open_verified<F>(path: impl AsRef<Path>, verify: F) -> Result<Self>
    where
        F: FnOnce(&Metadata) -> Result<()>,
    {
        Self::open_verified_with(
            path.as_ref(),
            |path| I2cDev::open_nofollow(path),
            verify,
            adapter_functions,
        )
    }

    fn open_verified_with(
        path: &Path,
        open_node: impl FnOnce(&Path) -> io::Result<I2cDev>,
        verify: impl FnOnce(&Metadata) -> Result<()>,
        functions: impl FnOnce(&I2cDev) -> io::Result<libc::c_ulong>,
    ) -> Result<Self> {
        let lock = DeviceLock::acquire(path.as_os_str())?;
        let node = open_node(path).map_err(|e| map(e, Phase::Open))?;
        let metadata = node.metadata().map_err(|e| map(e, Phase::Open))?;
        verify(&metadata)?;
        Self::finish_open(lock, node, functions)
    }

    fn finish_open(
        lock: DeviceLock,
        node: I2cDev,
        functions: impl FnOnce(&I2cDev) -> io::Result<libc::c_ulong>,
    ) -> Result<Self> {
        // Bind an OFD lock directly to the retained adapter descriptor as well,
        // so cooperating callers holding an FD-bound OFD lock (even across
        // isolated /tmp namespaces) contend before any bus ioctl runs.
        // SAFETY: `node` owns the descriptor and outlives the borrowed view.
        let fd = unsafe { BorrowedFd::borrow_raw(node.as_raw_fd()) };
        ofd_lock::try_lock_fd(fd)?;
        Self::finish_locked_open(lock, node, functions)
    }

    fn finish_locked_open(
        lock: DeviceLock,
        node: I2cDev,
        functions: impl FnOnce(&I2cDev) -> io::Result<libc::c_ulong>,
    ) -> Result<Self> {
        let mode = TransferMode::for_functions(functions(&node).map_err(|e| map(e, Phase::Open))?)?;
        Ok(Self {
            adapter: Adapter { node, mode },
            _lock: lock,
        })
    }

    /// Returns `true` when called in the process that opened this bus.
    #[must_use]
    pub fn is_creator_process(&self) -> bool {
        self._lock.is_creator_process()
    }

    /// Returns metadata for the open adapter descriptor, not its original path.
    pub fn metadata(&self) -> io::Result<Metadata> {
        self.adapter.node.metadata()
    }
}

impl AsRawFd for I2cDevBus {
    fn as_raw_fd(&self) -> RawFd {
        self.adapter.node.as_raw_fd()
    }
}

// Linux i2c-dev.h and i2c.h UAPI, respectively.
const I2C_FUNCS: u16 = 0x0705;
const I2C_FUNC_I2C: libc::c_ulong = 0x0000_0001;
const I2C_FUNC_SMBUS_I2C_BLOCK: libc::c_ulong = 0x0c00_0000;

fn adapter_functions(node: &I2cDev) -> std::io::Result<libc::c_ulong> {
    let mut functions: libc::c_ulong = 0;
    // SAFETY: node owns a live descriptor, and I2C_FUNCS writes one unsigned long.
    let rc = unsafe { libc::ioctl(node.as_raw_fd(), I2C_FUNCS.into(), &mut functions) };
    if rc == -1 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(functions)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransferMode {
    Raw,
    Smbus,
}

impl TransferMode {
    fn for_functions(functions: libc::c_ulong) -> Result<Self> {
        if functions & I2C_FUNC_I2C != 0 {
            Ok(Self::Raw)
        } else if functions & I2C_FUNC_SMBUS_I2C_BLOCK == I2C_FUNC_SMBUS_I2C_BLOCK {
            Ok(Self::Smbus)
        } else {
            Err(Error::new(
                ErrorKind::Unsupported,
                "i2c-dev adapter lacks raw I2C and SMBus I2C block read/write support",
            ))
        }
    }

    fn limits(self) -> Limits {
        match self {
            // Conservative plain-I2C limits; Memory imposes its own window bounds.
            Self::Raw => Limits {
                write: 256,
                read: 256,
                prefix: 8,
            },
            Self::Smbus => Limits {
                write: SMBUS_I2C_BLOCK_MAX + 1, // includes the register byte
                read: SMBUS_I2C_BLOCK_MAX,
                prefix: 1,
            },
        }
    }
}

impl I2cBus for I2cDevBus {
    fn limits(&self) -> Limits {
        self.adapter.limits()
    }

    fn write(&mut self, address: Address7, bytes: &[u8], deadline: Instant) -> Result<()> {
        self.adapter.write(address, bytes, deadline)
    }

    fn write_read(
        &mut self,
        address: Address7,
        prefix: &[u8],
        out: &mut [u8],
        deadline: Instant,
    ) -> Result<()> {
        self.adapter.write_read(address, prefix, out, deadline)
    }
}

struct Adapter<N> {
    node: N,
    mode: TransferMode,
}

impl<N: Node> I2cBus for Adapter<N> {
    fn limits(&self) -> Limits {
        self.mode.limits()
    }

    fn write(&mut self, address: Address7, bytes: &[u8], deadline: Instant) -> Result<()> {
        write_via(self.mode, &mut self.node, address, bytes, deadline)
    }

    fn write_read(
        &mut self,
        address: Address7,
        prefix: &[u8],
        out: &mut [u8],
        deadline: Instant,
    ) -> Result<()> {
        write_read_via(self.mode, &mut self.node, address, prefix, out, deadline)
    }
}

/// The node operations the bus needs: implemented by the real i2c-dev node,
/// and by a fake in tests so the error and uncertainty paths below run
/// without hardware.
trait Node {
    fn claim(&mut self, address: u8) -> std::io::Result<bool>;
    fn transfer_write(&mut self, bytes: &[u8]) -> std::io::Result<()>;
    fn transfer_write_read(&mut self, prefix: &[u8], out: &mut [u8]) -> std::io::Result<()>;
    fn smbus_write(&mut self, _register: u8, _data: &[u8]) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    fn smbus_read(&mut self, _register: u8, _out: &mut [u8]) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

impl Node for I2cDev {
    fn claim(&mut self, address: u8) -> std::io::Result<bool> {
        self.claim_uncached(address)
    }
    fn transfer_write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        I2cDev::transfer_write(self, bytes)
    }
    fn transfer_write_read(&mut self, prefix: &[u8], out: &mut [u8]) -> std::io::Result<()> {
        I2cDev::transfer_write_read(self, prefix, out)
    }
    fn smbus_write(&mut self, register: u8, data: &[u8]) -> std::io::Result<()> {
        self.smbus_write_i2c_block(register, data)
    }
    fn smbus_read(&mut self, register: u8, out: &mut [u8]) -> std::io::Result<()> {
        self.smbus_read_i2c_block(register, out)
    }
}

fn write_via(
    mode: TransferMode,
    node: &mut impl Node,
    address: Address7,
    bytes: &[u8],
    deadline: Instant,
) -> Result<()> {
    match mode {
        TransferMode::Raw => {
            transfer_write_via(node, address, deadline, |node| node.transfer_write(bytes))
        }
        TransferMode::Smbus => {
            let [register, data @ ..] = bytes else {
                return Err(invalid_block());
            };
            if data.is_empty() || data.len() > SMBUS_I2C_BLOCK_MAX {
                return Err(invalid_block());
            }
            transfer_write_via(node, address, deadline, |node| {
                node.smbus_write(*register, data)
            })
        }
    }
}

fn write_read_via(
    mode: TransferMode,
    node: &mut impl Node,
    address: Address7,
    prefix: &[u8],
    out: &mut [u8],
    deadline: Instant,
) -> Result<()> {
    match mode {
        TransferMode::Raw => transfer_read_via(node, address, deadline, |node| {
            node.transfer_write_read(prefix, out)
        }),
        TransferMode::Smbus => {
            let [register] = prefix else {
                return Err(invalid_block());
            };
            if out.is_empty() || out.len() > SMBUS_I2C_BLOCK_MAX {
                return Err(invalid_block());
            }
            transfer_read_via(node, address, deadline, |node| {
                node.smbus_read(*register, out)
            })
        }
    }
}

fn invalid_block() -> Error {
    Error::new(
        ErrorKind::Invalid,
        "SMBus I2C block requires one register byte and 1 to 32 data bytes",
    )
}

fn claim_before_transfer<N: Node>(
    node: &mut N,
    address: Address7,
    deadline: Instant,
) -> Result<()> {
    remaining(deadline)?;
    // Recheck the address even if the last transfer used it. A failed claim
    // sends nothing and never sets `write_may_have_applied`.
    node.claim(address.get())
        .map_err(|e| map(e, Phase::Claim))?;
    Ok(())
}

/// Submit a data-write transfer: any error after claim is at or past the write
/// boundary and is marked `.uncertain()`, so `Error::is_retryable()` stays false.
fn transfer_write_via<N: Node>(
    node: &mut N,
    address: Address7,
    deadline: Instant,
    transfer: impl FnOnce(&mut N) -> std::io::Result<()>,
) -> Result<()> {
    claim_before_transfer(node, address, deadline)?;
    transfer(node).map_err(|e| map(e, Phase::Transfer).uncertain())
}

/// Submit a read transfer (register-pointer prefix + read): a failed read did
/// not submit a data write, so `write_may_have_applied` stays `false` and
/// transient `Nack`/`Timeout`/`Busy` remain retryable via `Error::is_retryable()`
/// (matching `hid.rs`). Clear-on-read / acknowledge-on-read hazards stay in the
/// schema/catalog layer (see `classify::is_retryable`).
fn transfer_read_via<N: Node>(
    node: &mut N,
    address: Address7,
    deadline: Instant,
    transfer: impl FnOnce(&mut N) -> std::io::Result<()>,
) -> Result<()> {
    claim_before_transfer(node, address, deadline)?;
    transfer(node).map_err(|e| map(e, Phase::Transfer))
}

/// Where a failure happened: `Open`/`Claim` prove nothing was sent, and only a
/// `Transfer` error on a write transfer marks `.uncertain()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Open,
    Claim,
    Transfer,
}

fn map(error: std::io::Error, phase: Phase) -> Error {
    let detail = format!("i2c-dev {phase:?}: {error}");
    Error::new(kind_for(&error, phase), detail)
}

/// Classify an i2c-dev OS error via the crate's centralized Unix errno mapper:
/// `EBUSY` → `Busy`, `EACCES`/`EPERM`/`ELOOP` → `PermissionDenied`,
/// `ENODEV` (and `ENOENT` at open) → `Disconnected`, `ENXIO`/`EREMOTEIO` on a
/// transfer → `Nack`, `ETIMEDOUT` → `Timeout`, `ENOTTY`/`EOPNOTSUPP` →
/// `Unsupported`, short transfers → `ShortTransfer`, everything else → `Io`.
fn kind_for(error: &std::io::Error, phase: Phase) -> ErrorKind {
    let context = match phase {
        Phase::Open => ErrnoContext::Open,
        Phase::Claim => ErrnoContext::Claim,
        Phase::Transfer => ErrnoContext::Transfer,
    };
    unix_errno::map_error_kind(error, context)
}

/// One read [`SimulatedI2cDev`] served: the register offset written before
/// the read, and the length, at the 7-bit address used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimulatedRead {
    /// Seven-bit address the transfer was claimed at.
    pub address: u8,
    /// Register offset in the one-byte write prefix.
    pub offset: u8,
    /// Number of bytes copied out.
    pub len: usize,
}

/// Bytes submitted to [`I2cBus::write`] on a [`SimulatedI2cDev`], and the
/// reads that bus served, in order.
///
/// Test support. The log is shared with the bus, so it stays readable after
/// the bus moves into [`crate::paged::Memory`]. Production opens still use
/// [`I2cDevBus::open`].
#[derive(Clone, Debug, Default)]
pub struct SimulatedWriteLog {
    writes: Rc<RefCell<Vec<Vec<u8>>>>,
    reads: Rc<RefCell<Vec<SimulatedRead>>>,
}

impl SimulatedWriteLog {
    /// Each entry is one `write` packet, register pointer included.
    pub fn writes(&self) -> Vec<Vec<u8>> {
        self.writes.borrow().clone()
    }

    /// Each entry is one read the simulator served, in order.
    pub fn reads(&self) -> Vec<SimulatedRead> {
        self.reads.borrow().clone()
    }
}

/// In-memory module behind the same claim and transfer path as [`I2cDevBus`].
///
/// Test support only: this is not a device node and it does not change
/// [`I2cDevBus`]. `image` is the flat kernel map — lower memory at byte 0,
/// upper page `N` at `128 * (N + 1)`. A page or bank select write is applied
/// so a later read follows it; the image models bank 0 only, so upper-memory
/// reads while a nonzero bank is selected fail with an error. Every write is
/// still recorded as submitted.
pub struct SimulatedI2cDev {
    image: Vec<u8>,
    page: u8,
    bank: u8,
    log: SimulatedWriteLog,
}

impl SimulatedI2cDev {
    /// Build a simulated bus and the log of its writes.
    pub fn new(image: Vec<u8>) -> (Self, SimulatedWriteLog) {
        let log = SimulatedWriteLog::default();
        (
            Self {
                image,
                page: 0,
                bank: 0,
                log: log.clone(),
            },
            log,
        )
    }
}

impl Node for SimulatedI2cDev {
    fn claim(&mut self, address: u8) -> std::io::Result<bool> {
        if address > 0x7f {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not a seven-bit address",
            ));
        }
        Ok(true)
    }

    fn transfer_write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.log.writes.borrow_mut().push(bytes.to_vec());
        match bytes {
            [126, bank, page] => {
                self.bank = *bank;
                self.page = *page;
            }
            [126, bank] => self.bank = *bank,
            [127, page] => self.page = *page,
            _ => {}
        }
        Ok(())
    }

    fn transfer_write_read(&mut self, prefix: &[u8], out: &mut [u8]) -> std::io::Result<()> {
        let &[offset] = prefix else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "simulated bus expects a one-byte pointer",
            ));
        };
        let touches_upper = offset >= 128 || usize::from(offset) + out.len() > 128;
        if touches_upper && self.bank != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "simulated image models bank 0 only",
            ));
        }
        let start = if offset < 128 {
            usize::from(offset)
        } else {
            usize::from(offset) + usize::from(self.page) * 128
        };
        let end = start + out.len();
        if end > self.image.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "simulated image is short",
            ));
        }
        out.copy_from_slice(&self.image[start..end]);
        Ok(())
    }
}

impl I2cBus for SimulatedI2cDev {
    fn limits(&self) -> Limits {
        TransferMode::Raw.limits()
    }

    fn write(&mut self, address: Address7, bytes: &[u8], deadline: Instant) -> Result<()> {
        write_via(TransferMode::Raw, self, address, bytes, deadline)
    }

    fn write_read(
        &mut self,
        address: Address7,
        prefix: &[u8],
        out: &mut [u8],
        deadline: Instant,
    ) -> Result<()> {
        write_read_via(TransferMode::Raw, self, address, prefix, out, deadline)?;
        // `transfer_write_read` rejects any other prefix, so a served read
        // has a one-byte register pointer. Failures are not served.
        if let &[offset] = prefix {
            self.log.reads.borrow_mut().push(SimulatedRead {
                address: address.get(),
                offset,
                len: out.len(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{symlink, MetadataExt};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn err(errno: i32) -> io::Error {
        io::Error::from_raw_os_error(errno)
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            loop {
                let path = std::env::temp_dir().join(format!(
                    "openxcvr-verified-i2c-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed),
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("create i2c-dev fixture: {error}"),
                }
            }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn identity(meta: &Metadata) -> (u64, u64, u64) {
        (meta.dev(), meta.ino(), meta.rdev())
    }

    #[test]
    fn verified_open_refuses_symlink_but_both_opens_respect_its_target_lock() {
        let _guard = crate::test_guard();
        let dir = TestDir::new();
        let path = dir.0.join("node");
        let alias = dir.0.join("alias");
        fs::write(&path, []).unwrap();
        symlink(&path, &alias).unwrap();

        let held = DeviceLock::acquire(path.as_os_str()).unwrap();
        let do_verified = || I2cDevBus::open_verified(&alias, |_| panic!("verify on symlink"));
        for result in [I2cDevBus::open(&alias), do_verified()] {
            let error = result.err().unwrap();
            assert_eq!(error.kind, ErrorKind::Busy);
            assert!(!error.write_may_have_applied);
        }
        drop(held);

        let error = do_verified().err().unwrap();
        assert_eq!(error.kind, ErrorKind::PermissionDenied);
        assert!(error.detail.ends_with(&err(libc::ELOOP).to_string()));
        assert!(!error.write_may_have_applied);
        drop(DeviceLock::acquire(path.as_os_str()).expect("released after ELOOP"));

        let error = I2cDevBus::open(&alias).err().unwrap();
        assert_eq!(error.kind, ErrorKind::Unsupported);
        assert!(error.detail.ends_with(&err(libc::ENOTTY).to_string()));
        DeviceLock::acquire(path.as_os_str()).expect("released after legacy open failure");
    }

    #[test]
    fn verified_open_checks_retained_fd_after_path_swap_and_can_refuse_before_ioctls() {
        let _guard = crate::test_guard();
        let dir = TestDir::new();
        let path = dir.0.join("node");
        let saved = dir.0.join("original");
        fs::write(&path, []).unwrap();
        let expected = identity(&fs::metadata(&path).unwrap());

        for accept in [false, true] {
            let mut opened_fd = None;
            let result = I2cDevBus::open_verified_with(
                &path,
                |path| {
                    let node = I2cDev::open_nofollow(path)?;
                    opened_fd = Some(node.as_raw_fd());
                    // Replace the path before metadata is collected, keeping the
                    // original linked so the fixture also works on virtiofs.
                    fs::rename(path, &saved)?;
                    fs::write(path, [])?;
                    Ok(node)
                },
                |meta| {
                    assert_eq!(identity(meta), expected);
                    assert_ne!(identity(&fs::metadata(&path).unwrap()), expected);
                    assert_eq!(
                        DeviceLock::acquire(path.as_os_str()).unwrap_err().kind,
                        ErrorKind::Busy,
                    );
                    if accept {
                        Ok(())
                    } else {
                        Err(Error::new(ErrorKind::Invalid, "verification refused"))
                    }
                },
                |node| {
                    assert!(accept, "queried I2C_FUNCS after verification refused");
                    assert_eq!(identity(&node.metadata().unwrap()), expected);
                    Ok(I2C_FUNC_I2C)
                },
            );
            if accept {
                let bus = result.unwrap();
                assert_eq!(Some(bus.as_raw_fd()), opened_fd);
                assert_eq!(identity(&bus.metadata().unwrap()), expected);
                assert_eq!(
                    DeviceLock::acquire(path.as_os_str()).unwrap_err().kind,
                    ErrorKind::Busy
                );
                drop(bus);
            } else {
                let error = result.err().unwrap();
                assert_eq!(error.kind, ErrorKind::Invalid);
                assert_eq!(error.detail, "verification refused");
                assert!(!error.write_may_have_applied);
            }
            DeviceLock::acquire(path.as_os_str()).expect("released after verifier refusal or drop");
            fs::rename(&saved, &path).unwrap();
        }
    }

    #[test]
    fn verified_open_releases_lock_on_missing_node_and_capability_failures() {
        let _guard = crate::test_guard();
        let dir = TestDir::new();
        let path = dir.0.join("node");
        let error = I2cDevBus::open_verified(&path, |_| panic!("verify on absent node"))
            .err()
            .unwrap();
        assert_eq!(error.kind, ErrorKind::Disconnected);
        drop(DeviceLock::acquire(path.as_os_str()).expect("released after missing node"));

        // The real I2C_FUNCS on a regular file fails, but only after verify succeeds.
        fs::write(&path, []).unwrap();
        let mut verified = false;
        let error = I2cDevBus::open_verified(&path, |_| {
            verified = true;
            Ok(())
        })
        .err()
        .unwrap();
        assert!(verified);
        assert_eq!(error.kind, ErrorKind::Unsupported);
        assert!(error.detail.ends_with(&err(libc::ENOTTY).to_string()));
        assert!(!error.write_may_have_applied);
        drop(DeviceLock::acquire(path.as_os_str()).expect("released after I2C_FUNCS failure"));

        let error = I2cDevBus::open_verified_with(
            &path,
            |path| I2cDev::open_nofollow(path),
            |_| Ok(()),
            |_| Ok(0),
        )
        .err()
        .unwrap();
        assert_eq!(error.kind, ErrorKind::Unsupported);
        DeviceLock::acquire(path.as_os_str()).expect("released after unsupported capability mask");
    }

    #[test]
    fn finish_open_contends_with_fd_bound_ofd_lock_before_ioctls() {
        use std::os::fd::AsFd;

        let _guard = crate::test_guard();
        let dir = TestDir::new();
        let path = dir.0.join("node");
        fs::write(&path, []).unwrap();

        let other = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let fd_guard = ofd_lock::FdLockGuard::acquire(other.as_fd()).expect("external OFD lock");

        let error = I2cDevBus::open_verified_with(
            &path,
            |path| I2cDev::open_nofollow(path),
            |_| Ok(()),
            |_| panic!("I2C_FUNCS must not run while FD-bound OFD lock is held"),
        )
        .err()
        .unwrap();
        assert_eq!(error.kind, ErrorKind::Busy);
        assert!(!error.write_may_have_applied);

        drop(fd_guard);
        let bus = I2cDevBus::open_verified_with(
            &path,
            |path| I2cDev::open_nofollow(path),
            |_| Ok(()),
            |_| Ok(I2C_FUNC_I2C),
        )
        .expect("succeeds once FD-bound OFD lock drops");
        assert!(bus.is_creator_process());
        // While bus is open, an external FD-bound OFD lock on the same inode contends.
        assert_eq!(
            ofd_lock::try_lock_fd(other.as_fd()).unwrap_err().kind,
            ErrorKind::Busy
        );
        drop(bus);
        ofd_lock::try_lock_fd(other.as_fd()).expect("FD-bound OFD lock released when bus drops");
        ofd_lock::unlock_fd(other.as_fd()).unwrap();
    }

    #[test]
    fn adapter_prefers_raw_i2c_and_requires_both_i2c_block_directions() {
        use TransferMode::{Raw, Smbus};
        assert_eq!(TransferMode::for_functions(0x0000_0001).unwrap(), Raw);
        assert_eq!(TransferMode::for_functions(0x0c00_0001).unwrap(), Raw);
        assert_eq!(TransferMode::for_functions(0x0c00_0000).unwrap(), Smbus);
        for funcs in [0, 0x0400_0000, 0x0800_0000, 0x0300_0000] {
            let error = TransferMode::for_functions(funcs).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Unsupported);
            assert!(!error.write_may_have_applied);
        }
    }

    #[derive(Default)]
    struct BlockNode {
        claims: Vec<u8>,
        writes: Vec<(u8, Vec<u8>)>,
        reads: Vec<(u8, usize)>,
        write_errno: Option<i32>,
    }

    impl Node for BlockNode {
        fn claim(&mut self, address: u8) -> std::io::Result<bool> {
            self.claims.push(address);
            Ok(true)
        }
        fn transfer_write(&mut self, _: &[u8]) -> std::io::Result<()> {
            panic!("raw I2C write on an SMBus-only adapter")
        }
        fn transfer_write_read(&mut self, _: &[u8], _: &mut [u8]) -> std::io::Result<()> {
            panic!("raw I2C read on an SMBus-only adapter")
        }
        fn smbus_write(&mut self, register: u8, payload: &[u8]) -> std::io::Result<()> {
            assert!((1..=32).contains(&payload.len()));
            self.writes.push((register, payload.to_vec()));
            self.write_errno.map_or(Ok(()), |errno| Err(err(errno)))
        }
        fn smbus_read(&mut self, register: u8, out: &mut [u8]) -> std::io::Result<()> {
            assert!((1..=32).contains(&out.len()));
            self.reads.push((register, out.len()));
            out.fill(register);
            Ok(())
        }
    }

    fn block_adapter() -> Adapter<BlockNode> {
        Adapter {
            node: BlockNode::default(),
            mode: TransferMode::for_functions(0x0c00_0000).unwrap(),
        }
    }

    #[test]
    fn smbus_chunks_memory_and_writes_both_cmis_selectors_in_one_block() {
        use crate::paged::{Layout, Memory, Timing};
        use std::time::Duration;

        let mut memory = Memory::new(
            block_adapter(),
            Layout::Cmis { flat: false },
            Timing {
                write_block: 128,
                write_settle: Duration::ZERO,
                select_settle: Duration::ZERO,
                timeout: Duration::from_secs(1),
            },
        )
        .unwrap();
        let mut out = [0; 65];
        memory.read_memory(0x50, 0x11, 2, 128, &mut out).unwrap();
        assert_eq!(&out[..32], &[128; 32]);
        assert_eq!(&out[32..64], &[160; 32]);
        assert_eq!(out[64], 192);
        memory
            .write_memory(0x50, 0x11, 2, 128, &[0x5a; 65])
            .unwrap();

        let node = memory.into_inner().node;
        assert_eq!(node.claims, vec![0x50; 7]);
        assert_eq!(node.reads, vec![(128, 32), (160, 32), (192, 1)]);
        assert_eq!(
            node.writes,
            vec![
                (126, vec![2, 0x11]),
                (128, vec![0x5a; 32]),
                (160, vec![0x5a; 32]),
                (192, vec![0x5a]),
            ]
        );
    }

    #[test]
    fn smbus_rejects_malformed_packets_before_claim() {
        let mut adapter = block_adapter();
        for bytes in [&[][..], &[0][..], &[0; 34][..]] {
            let error = adapter.write(addr(), bytes, deadline()).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Invalid);
            assert!(!error.write_may_have_applied);
        }
        for (prefix, len) in [
            (&[][..], 1),
            (&[0, 1][..], 1),
            (&[0][..], 0),
            (&[0][..], 33),
        ] {
            let error = adapter
                .write_read(addr(), prefix, &mut [0; 33][..len], deadline())
                .unwrap_err();
            assert_eq!(error.kind, ErrorKind::Invalid);
            assert!(!error.write_may_have_applied);
        }
        assert!(adapter.node.claims.is_empty());
        assert!(adapter.node.writes.is_empty());
        assert!(adapter.node.reads.is_empty());
    }

    #[test]
    fn failed_smbus_write_is_uncertain_and_never_replayed() {
        let mut adapter = block_adapter();
        adapter.node.write_errno = Some(libc::EREMOTEIO);
        let error = adapter
            .write(addr(), &[126, 2, 0x11], deadline())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Nack);
        assert!(error.write_may_have_applied);
        assert_eq!(adapter.node.writes, vec![(126, vec![2, 0x11])]);
    }

    #[test]
    fn errno_table_is_pinned() {
        assert_eq!(
            kind_for(&err(libc::EBUSY), Phase::Transfer),
            ErrorKind::Busy
        );
        assert_eq!(
            kind_for(&err(libc::EACCES), Phase::Open),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            kind_for(&err(libc::EPERM), Phase::Claim),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            kind_for(&err(libc::ENODEV), Phase::Transfer),
            ErrorKind::Disconnected
        );
        assert_eq!(
            kind_for(&err(libc::ENXIO), Phase::Transfer),
            ErrorKind::Nack
        );
        assert_eq!(
            kind_for(&err(libc::EREMOTEIO), Phase::Transfer),
            ErrorKind::Nack
        );
        assert_eq!(
            kind_for(&err(libc::ETIMEDOUT), Phase::Transfer),
            ErrorKind::Timeout
        );
        assert_eq!(
            kind_for(&err(libc::ELOOP), Phase::Open),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            kind_for(&err(libc::ENOTTY), Phase::Open),
            ErrorKind::Unsupported
        );
        assert_eq!(
            kind_for(&err(libc::EOPNOTSUPP), Phase::Transfer),
            ErrorKind::Unsupported
        );
        assert_eq!(kind_for(&err(libc::EIO), Phase::Transfer), ErrorKind::Io);
    }

    #[test]
    fn enxio_off_the_transfer_and_enoent_elsewhere_stay_io() {
        // ENXIO/EREMOTEIO are NACK only on a transfer; elsewhere the table
        // sends them to Io.
        assert_eq!(kind_for(&err(libc::ENXIO), Phase::Claim), ErrorKind::Io);
        assert_eq!(kind_for(&err(libc::EREMOTEIO), Phase::Claim), ErrorKind::Io);
        assert_eq!(kind_for(&err(libc::ENOENT), Phase::Claim), ErrorKind::Io);
    }

    #[test]
    fn absent_adapter_node_at_open_is_disconnected() {
        assert_eq!(
            kind_for(&err(libc::ENOENT), Phase::Open),
            ErrorKind::Disconnected
        );
    }

    #[test]
    fn short_transfer_is_its_own_kind() {
        let error = std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "short");
        assert_eq!(kind_for(&error, Phase::Transfer), ErrorKind::ShortTransfer);
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Call {
        Claim(u8),
        Write,
        WriteRead,
    }

    /// A node that fails where the test says, recording what it was asked.
    #[derive(Default)]
    struct FakeNode {
        claim_errno: Option<i32>,
        transfer_error: Option<std::io::Error>,
        calls: Vec<Call>,
        claimed: Option<u8>,
    }

    impl Node for FakeNode {
        fn claim(&mut self, address: u8) -> std::io::Result<bool> {
            self.calls.push(Call::Claim(address));
            let changed = self.claimed.take() != Some(address);
            match self.claim_errno {
                Some(errno) => Err(err(errno)),
                None => {
                    self.claimed = Some(address);
                    Ok(changed)
                }
            }
        }
        fn transfer_write(&mut self, _bytes: &[u8]) -> std::io::Result<()> {
            self.calls.push(Call::Write);
            self.transfer_error.take().map_or(Ok(()), Err)
        }
        fn transfer_write_read(&mut self, _prefix: &[u8], out: &mut [u8]) -> std::io::Result<()> {
            self.calls.push(Call::WriteRead);
            match self.transfer_error.take() {
                Some(e) => Err(e),
                None => {
                    out.fill(0xa5);
                    Ok(())
                }
            }
        }
        fn smbus_write(&mut self, _register: u8, data: &[u8]) -> io::Result<()> {
            self.transfer_write(data)
        }
        fn smbus_read(&mut self, register: u8, out: &mut [u8]) -> io::Result<()> {
            self.transfer_write_read(&[register], out)
        }
    }

    fn deadline() -> Instant {
        Instant::now() + std::time::Duration::from_secs(1)
    }

    fn addr() -> Address7 {
        Address7::new(0x50).unwrap()
    }

    #[test]
    fn consecutive_same_address_transfers_recheck_claim_and_refuse_a_newly_busy_address() {
        for mode in [TransferMode::Raw, TransferMode::Smbus] {
            for (is_read, call) in [(false, Call::Write), (true, Call::WriteRead)] {
                let mut bus = Adapter {
                    node: FakeNode::default(),
                    mode,
                };
                let mut out = [0];
                let transfer = |bus: &mut Adapter<FakeNode>, out: &mut [u8]| {
                    if is_read {
                        bus.write_read(addr(), &[0], out, deadline())
                    } else {
                        bus.write(addr(), &[0, 0xa5], deadline())
                    }
                };
                transfer(&mut bus, &mut out).unwrap();
                transfer(&mut bus, &mut out).unwrap();
                assert_eq!(
                    bus.node.calls,
                    [Call::Claim(0x50), call, Call::Claim(0x50), call]
                );
                bus.node.calls.clear();
                bus.node.claim_errno = Some(libc::EBUSY);
                out.fill(0);
                let error = transfer(&mut bus, &mut out).unwrap_err();
                assert_eq!(error.kind, ErrorKind::Busy);
                assert!(!error.write_may_have_applied);
                assert_eq!(bus.node.calls, [Call::Claim(0x50)]);
                assert_eq!(out, [0]);
            }
        }
    }

    #[test]
    fn claim_failure_sends_nothing_and_is_not_uncertain() {
        for (errno, kind) in [
            (libc::EBUSY, ErrorKind::Busy),
            (libc::EACCES, ErrorKind::PermissionDenied),
            (libc::ENODEV, ErrorKind::Disconnected),
        ] {
            let mut node = FakeNode {
                claim_errno: Some(errno),
                ..FakeNode::default()
            };
            let e = write_via(
                TransferMode::Raw,
                &mut node,
                addr(),
                &[0x7f, 0x00],
                deadline(),
            )
            .unwrap_err();
            assert_eq!(e.kind, kind);
            assert!(
                !e.write_may_have_applied,
                "claim failed before any transfer"
            );
            assert_eq!(node.calls, [Call::Claim(0x50)]);
            let mut out = [0u8; 2];
            let e = write_read_via(
                TransferMode::Raw,
                &mut node,
                addr(),
                &[0x00],
                &mut out,
                deadline(),
            )
            .unwrap_err();
            assert_eq!(e.kind, kind);
            assert!(!e.write_may_have_applied);
            assert_eq!(node.calls, [Call::Claim(0x50), Call::Claim(0x50)]);
        }
    }

    #[test]
    fn write_transfer_failure_is_uncertain_while_read_transfer_failure_is_certain() {
        let cases = [
            (err(libc::ENXIO), ErrorKind::Nack, true),
            (err(libc::EREMOTEIO), ErrorKind::Nack, true),
            (err(libc::ETIMEDOUT), ErrorKind::Timeout, true),
            (err(libc::EBUSY), ErrorKind::Busy, true),
            (err(libc::EIO), ErrorKind::Io, false),
            (
                std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "1 of 2"),
                ErrorKind::ShortTransfer,
                false,
            ),
        ];
        for (error, kind, read_retryable) in cases {
            let copy = std::io::Error::new(error.kind(), error.to_string());
            let raw = error.raw_os_error();
            let mut node = FakeNode {
                transfer_error: Some(error),
                ..FakeNode::default()
            };
            let e = write_via(
                TransferMode::Raw,
                &mut node,
                addr(),
                &[0x7f, 0x00],
                deadline(),
            )
            .unwrap_err();
            assert_eq!(e.kind, kind, "write {e}");
            assert!(
                e.write_may_have_applied,
                "a submitted write may have applied"
            );
            assert!(!e.is_retryable(), "a write failure is never retryable: {e}");
            assert_eq!(node.calls, [Call::Claim(0x50), Call::Write]);

            let again = match raw {
                Some(errno) => err(errno),
                None => copy,
            };
            let mut node = FakeNode {
                transfer_error: Some(again),
                ..FakeNode::default()
            };
            let mut out = [0x11u8; 2];
            let e = write_read_via(
                TransferMode::Raw,
                &mut node,
                addr(),
                &[0x00],
                &mut out,
                deadline(),
            )
            .unwrap_err();
            assert_eq!(e.kind, kind, "write_read {e}");
            assert!(
                !e.write_may_have_applied,
                "a read-only write_read must not mark write_may_have_applied"
            );
            assert_eq!(
                e.is_retryable(),
                read_retryable,
                "read retryability mismatch for {e}"
            );
        }
    }

    #[test]
    fn smbus_read_transient_errors_are_retryable_while_smbus_write_errors_are_uncertain() {
        for (errno, expected) in [
            (libc::ENXIO, ErrorKind::Nack),
            (libc::EREMOTEIO, ErrorKind::Nack),
            (libc::ETIMEDOUT, ErrorKind::Timeout),
            (libc::EBUSY, ErrorKind::Busy),
        ] {
            let mut read_node = FakeNode {
                transfer_error: Some(err(errno)),
                ..FakeNode::default()
            };
            let mut out = [0u8; 2];
            let read_err = write_read_via(
                TransferMode::Smbus,
                &mut read_node,
                addr(),
                &[0x00],
                &mut out,
                deadline(),
            )
            .unwrap_err();
            assert_eq!(read_err.kind, expected);
            assert!(!read_err.write_may_have_applied);
            assert!(
                read_err.is_retryable(),
                "SMBus read {expected:?} must be retryable"
            );

            let mut write_node = FakeNode {
                transfer_error: Some(err(errno)),
                ..FakeNode::default()
            };
            let write_err = write_via(
                TransferMode::Smbus,
                &mut write_node,
                addr(),
                &[0x00, 0xaa],
                deadline(),
            )
            .unwrap_err();
            assert_eq!(write_err.kind, expected);
            assert!(write_err.write_may_have_applied);
            assert!(
                !write_err.is_retryable(),
                "SMBus write {expected:?} must never be retryable"
            );
        }
    }

    #[test]
    fn expired_deadline_sends_nothing() {
        let mut node = FakeNode::default();
        let past = Instant::now() - std::time::Duration::from_millis(1);
        let e = write_via(TransferMode::Raw, &mut node, addr(), &[0x00], past).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Timeout);
        assert!(!e.write_may_have_applied);
        assert!(node.calls.is_empty());
        let mut out = [0x11u8; 2];
        let e = write_read_via(
            TransferMode::Raw,
            &mut node,
            addr(),
            &[0x00],
            &mut out,
            past,
        )
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Timeout);
        assert!(!e.write_may_have_applied);
        assert!(node.calls.is_empty());
        assert_eq!(out, [0x11; 2], "nothing was read");
    }

    #[test]
    fn successful_write_read_claims_then_transfers_once() {
        let mut node = FakeNode::default();
        let mut out = [0u8; 3];
        write_read_via(
            TransferMode::Raw,
            &mut node,
            addr(),
            &[0x00],
            &mut out,
            deadline(),
        )
        .unwrap();
        assert_eq!(out, [0xa5; 3]);
        assert_eq!(node.calls, [Call::Claim(0x50), Call::WriteRead]);
    }

    #[test]
    fn simulated_bus_records_a_selector_and_reads_that_page() {
        use crate::bus::I2cBus;
        let mut image = vec![0u8; 128 * 3];
        image[0] = 0x19;
        image[128] = 0x10;
        image[256] = 0x21;
        let (mut bus, log) = SimulatedI2cDev::new(image);
        let mut id = [0u8; 1];
        bus.write_read(addr(), &[0], &mut id, deadline()).unwrap();
        assert_eq!(id, [0x19]);
        assert!(log.writes().is_empty(), "a read is not a write");
        bus.write(addr(), &[126, 0, 1], deadline()).unwrap();
        let mut upper = [0u8; 1];
        bus.write_read(addr(), &[128], &mut upper, deadline())
            .unwrap();
        assert_eq!(upper, [0x21]);
        bus.write(addr(), &[127, 0], deadline()).unwrap();
        bus.write_read(addr(), &[128], &mut upper, deadline())
            .unwrap();
        assert_eq!(upper, [0x10]);
        assert_eq!(log.writes(), vec![vec![126, 0, 1], vec![127, 0]]);
        assert_eq!(
            log.reads(),
            vec![
                SimulatedRead {
                    address: 0x50,
                    offset: 0,
                    len: 1,
                },
                SimulatedRead {
                    address: 0x50,
                    offset: 128,
                    len: 1,
                },
                SimulatedRead {
                    address: 0x50,
                    offset: 128,
                    len: 1,
                },
            ]
        );
    }

    #[test]
    fn simulated_bus_records_bank_and_rejects_reads_at_nonzero_bank() {
        use crate::bus::I2cBus;
        let mut image = vec![0u8; 128 * 3];
        image[256] = 0x21;
        let (mut bus, log) = SimulatedI2cDev::new(image);

        bus.write(addr(), &[126, 1, 1], deadline()).unwrap();
        let mut upper = [0xa5u8; 1];
        let err = bus
            .write_read(addr(), &[128], &mut upper, deadline())
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Io);
        assert!(err.detail.contains("bank 0 only"), "{}", err.detail);
        assert_eq!(
            upper,
            [0xa5],
            "failed read must leave caller buffer untouched"
        );
        assert!(
            log.reads().is_empty(),
            "failed nonzero-bank read must not be logged"
        );

        // Returning to bank 0 restores reads from the bank-0 image.
        bus.write(addr(), &[126, 0, 1], deadline()).unwrap();
        bus.write_read(addr(), &[128], &mut upper, deadline())
            .unwrap();
        assert_eq!(upper, [0x21]);
        assert_eq!(log.writes(), vec![vec![126, 1, 1], vec![126, 0, 1]]);
        assert_eq!(
            log.reads(),
            vec![SimulatedRead {
                address: 0x50,
                offset: 128,
                len: 1,
            }]
        );
    }
}
