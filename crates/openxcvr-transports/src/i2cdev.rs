//! Pure-Rust i2c-dev [`I2cBus`] for the keep-bound Linux path.
//!
//! Opens the adapter node through [`I2cDev`], the i2c-dev access layer shared
//! with `openxcvr_core`'s page-blind [`LinuxI2cTransport`], and joins the same
//! `I2cBus` → `paged::Memory` path HID uses. The address is claimed with plain
//! `I2C_SLAVE` per transfer — `I2C_SLAVE_FORCE` is never used, so an address
//! owned by a kernel driver fails as `EBUSY` instead of being stolen — and
//! `I2C_RDWR` carries write and repeated-start write_read pairs on adapters
//! with raw I2C support. Otherwise the adapter must support SMBus I2C block
//! reads and writes, which use a one-byte register and up to 32 data bytes.
//!
//! [`LinuxI2cTransport`]: openxcvr_core::transports::LinuxI2cTransport

use std::cell::RefCell;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::rc::Rc;
use std::time::Instant;

use openxcvr_core::transports::linux_i2c::{I2cDev, SMBUS_I2C_BLOCK_MAX};

use crate::bus::{Address7, I2cBus, Limits};
use crate::exclusive::DeviceLock;
use crate::{remaining, Error, ErrorKind, Result};

/// One i2c-dev adapter node under an advisory per-adapter-node lock, so a
/// second cooperating open in the same lock namespace reports `Busy`.
pub struct I2cDevBus {
    adapter: Adapter<I2cDev>,
    // Held for the lifetime of the node, like the HID per-path lock.
    _lock: DeviceLock,
}

impl I2cDevBus {
    /// Opens `path` (e.g. `/dev/i2c-1`) and takes its advisory lock.
    /// Returns [`ErrorKind::Unsupported`] if neither transfer mode is available.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let lock = DeviceLock::acquire(path.as_os_str())?;
        let node = I2cDev::open(path).map_err(|e| map(e, Phase::Open))?;
        let mode = TransferMode::for_functions(
            adapter_functions(&node).map_err(|e| map(e, Phase::Open))?,
        )?;
        Ok(Self {
            adapter: Adapter { node, mode },
            _lock: lock,
        })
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
        I2cDev::claim(self, address)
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
            transfer_via(node, address, deadline, |node| node.transfer_write(bytes))
        }
        TransferMode::Smbus => {
            let [register, data @ ..] = bytes else {
                return Err(invalid_block());
            };
            if data.is_empty() || data.len() > SMBUS_I2C_BLOCK_MAX {
                return Err(invalid_block());
            }
            transfer_via(node, address, deadline, |node| {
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
        TransferMode::Raw => transfer_via(node, address, deadline, |node| {
            node.transfer_write_read(prefix, out)
        }),
        TransferMode::Smbus => {
            let [register] = prefix else {
                return Err(invalid_block());
            };
            if out.is_empty() || out.len() > SMBUS_I2C_BLOCK_MAX {
                return Err(invalid_block());
            }
            transfer_via(node, address, deadline, |node| {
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

fn transfer_via<N: Node>(
    node: &mut N,
    address: Address7,
    deadline: Instant,
    transfer: impl FnOnce(&mut N) -> std::io::Result<()>,
) -> Result<()> {
    remaining(deadline)?;
    // Claim fails before anything is sent. Both kinds of transfer write
    // bytes (at least the pointer), so errors after submission are uncertain.
    node.claim(address.get())
        .map_err(|e| map(e, Phase::Claim))?;
    transfer(node).map_err(|e| map(e, Phase::Transfer).uncertain())
}

/// Where a failure happened: `Open`/`Claim` prove nothing was sent, only
/// `Transfer` is at or after a write boundary.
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

/// The i2c-dev errno mapping from the design:
/// `EBUSY` → `Busy`, `EACCES`/`EPERM` → `PermissionDenied`, `ENODEV` →
/// `Disconnected`, `ENXIO`/`EREMOTEIO` on a transfer → `Nack`, `ETIMEDOUT` →
/// `Timeout`, everything else → `Io`. Two named additions: an absent adapter
/// node (`ENOENT` at open) is `Disconnected`, and a short `I2C_RDWR` is
/// `ShortTransfer` — an actionable condition is never a generic I/O error.
fn kind_for(error: &std::io::Error, phase: Phase) -> ErrorKind {
    if error.kind() == std::io::ErrorKind::UnexpectedEof {
        return ErrorKind::ShortTransfer;
    }
    match error.raw_os_error() {
        // libc constants, not literals: errno numbers differ across Linux
        // architectures (ETIMEDOUT is 110 on x86-64 but 145 on mips).
        Some(libc::EBUSY) => ErrorKind::Busy,
        Some(libc::EACCES) | Some(libc::EPERM) => ErrorKind::PermissionDenied,
        Some(libc::ENODEV) => ErrorKind::Disconnected,
        Some(libc::ENOENT) if phase == Phase::Open => ErrorKind::Disconnected,
        Some(libc::ENXIO) | Some(libc::EREMOTEIO) if phase == Phase::Transfer => ErrorKind::Nack,
        Some(libc::ETIMEDOUT) => ErrorKind::Timeout,
        _ => ErrorKind::Io,
    }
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

    fn err(errno: i32) -> std::io::Error {
        std::io::Error::from_raw_os_error(errno)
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

    /// A node that fails where the test says, recording what it was asked.
    #[derive(Default)]
    struct FakeNode {
        claim_errno: Option<i32>,
        transfer_error: Option<std::io::Error>,
        claims: Vec<u8>,
        transfers: usize,
    }

    impl Node for FakeNode {
        fn claim(&mut self, address: u8) -> std::io::Result<bool> {
            self.claims.push(address);
            match self.claim_errno {
                Some(errno) => Err(err(errno)),
                None => Ok(true),
            }
        }
        fn transfer_write(&mut self, _bytes: &[u8]) -> std::io::Result<()> {
            self.transfers += 1;
            self.transfer_error.take().map_or(Ok(()), Err)
        }
        fn transfer_write_read(&mut self, _prefix: &[u8], out: &mut [u8]) -> std::io::Result<()> {
            self.transfers += 1;
            match self.transfer_error.take() {
                Some(e) => Err(e),
                None => {
                    out.fill(0xa5);
                    Ok(())
                }
            }
        }
    }

    fn deadline() -> Instant {
        Instant::now() + std::time::Duration::from_secs(1)
    }

    fn addr() -> Address7 {
        Address7::new(0x50).unwrap()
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
            assert_eq!(node.transfers, 0);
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
            assert_eq!(node.transfers, 0);
        }
    }

    #[test]
    fn transfer_failure_is_uncertain_and_mapped() {
        let cases = [
            (err(libc::ENXIO), ErrorKind::Nack),
            (err(libc::EREMOTEIO), ErrorKind::Nack),
            (err(libc::ETIMEDOUT), ErrorKind::Timeout),
            (err(libc::EBUSY), ErrorKind::Busy),
            (err(libc::EIO), ErrorKind::Io),
            (
                std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "1 of 2"),
                ErrorKind::ShortTransfer,
            ),
        ];
        for (error, kind) in cases {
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
            assert_eq!((node.claims.as_slice(), node.transfers), (&[0x50][..], 1));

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
            assert!(e.write_may_have_applied, "the prefix was submitted");
        }
    }

    #[test]
    fn expired_deadline_sends_nothing() {
        let mut node = FakeNode::default();
        let past = Instant::now() - std::time::Duration::from_millis(1);
        let e = write_via(TransferMode::Raw, &mut node, addr(), &[0x00], past).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Timeout);
        assert!(!e.write_may_have_applied);
        assert_eq!((node.claims.len(), node.transfers), (0, 0));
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
        assert_eq!((node.claims.len(), node.transfers), (0, 0));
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
        assert_eq!((node.claims.as_slice(), node.transfers), (&[0x50][..], 1));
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
