//! Linux i2c-dev [`I2cBus`] for the keep-bound path. It joins the same
//! [`crate::paged::Memory`] path as HID. The node claims slave addresses
//! with plain `I2C_SLAVE`, never `I2C_SLAVE_FORCE`, so an address owned by
//! a kernel driver fails as `EBUSY` instead of being stolen. One `I2C_RDWR`
//! carries each write or repeated-start write/read pair.

use std::cell::RefCell;
use std::io;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use i2cdev::core::{I2CMessage, I2CTransfer};
use i2cdev::linux::{LinuxI2CDevice, LinuxI2CMessage};

use crate::bus::{Address7, I2cBus, Limits};
use crate::exclusive::DeviceLock;
use crate::{remaining, Error, ErrorKind, Result};

/// Maximum bank/page-change hold-off tBPC (CMIS 5.3 § 10.2.2,
/// Table 10-4). Use as `Timing::select_settle` with paged memory.
pub const PAGE_SELECT_HOLD: Duration = Duration::from_millis(10);

/// Conservative minimum bus-free time: CMIS 5.3 § B.2.7.3 Table B-4
/// tBUF and SFF-8636 Rev 2.12 § 5.4.2 Table 5-1 tBUF both specify 20 µs.
/// SFF-8472 Rev 12.5a § 4.1 delegates electrical/management timing to
/// SFF-8419 (formerly SFF-8431); its Table 8-7 states no tBUF value.
/// Use the largest stated minimum here, not generic I2C's 4.7 µs.
pub const TBUF_STANDARD: Duration = Duration::from_micros(20);

/// Write-cycle acknowledge polling budget used by the kernel module
/// (`XCVR_WRITE_CYCLE_TIMEOUT_MS`). `I2cDevBus` does not poll or retry writes.
pub const WRITE_CYCLE_TIMEOUT: Duration = Duration::from_millis(25);

/// Inter-probe spacing for that acknowledge poll, matching the kernel
/// module's `XCVR_WRITE_CYCLE_POLL_US`.
pub const WRITE_CYCLE_POLL: Duration = Duration::from_micros(200);

/// Sleep for [`PAGE_SELECT_HOLD`] after a caller-directed selector write.
/// Paged memory manages its own settle interval within the operation deadline.
pub fn page_select_hold() {
    std::thread::sleep(PAGE_SELECT_HOLD);
}

/// One i2c-dev adapter node under an advisory per-adapter-node lock, so a
/// second open of a held adapter reports `Busy`, never `Io`.
pub struct I2cDevBus {
    node: I2cDev,
    // Held for the lifetime of the node, like the HID per-path lock.
    _lock: DeviceLock,
}

impl I2cDevBus {
    /// Opens `path` (e.g. `/dev/i2c-1`) and takes its advisory lock.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let lock = DeviceLock::acquire(path.as_os_str())?;
        let node = I2cDev::open(path).map_err(|e| map(e, Phase::Open))?;
        Ok(Self { node, _lock: lock })
    }
}

/// Conservative plain-i2c transfer sizes: one register page per transfer keeps
/// every adapter honest (the module's own 128-byte window is the memory
/// layer's bound, not the bus's).
const LIMITS: Limits = Limits {
    write: 256,
    read: 256,
    prefix: 8,
};

impl I2cBus for I2cDevBus {
    fn limits(&self) -> Limits {
        LIMITS
    }

    fn write(&mut self, address: Address7, bytes: &[u8], deadline: Instant) -> Result<()> {
        write_via(&mut self.node, address, bytes, deadline)
    }

    fn write_read(
        &mut self,
        address: Address7,
        prefix: &[u8],
        out: &mut [u8],
        deadline: Instant,
    ) -> Result<()> {
        write_read_via(&mut self.node, address, prefix, out, deadline)
    }
}

/// The node operations the bus needs: implemented by the real i2c-dev node,
/// and by a fake in tests so the error and uncertainty paths below run
/// without hardware.
trait Node {
    fn claim(&mut self, address: Address7) -> io::Result<()>;
    fn transfer_write(&mut self, bytes: &[u8]) -> std::io::Result<()>;
    fn transfer_write_read(&mut self, prefix: &[u8], out: &mut [u8]) -> std::io::Result<()>;
}

/// Private raw node; only `I2cDevBus` opens it, under the advisory lock.
struct I2cDev {
    dev: LinuxI2CDevice,
    /// Last 7-bit address claimed. `None` until the first claim.
    claimed: Option<u8>,
}

impl I2cDev {
    /// Opens the adapter node at `path` (e.g. `/dev/i2c-1`). The kernel wants
    /// an address at open; `0x00` is a placeholder until the first claim.
    fn open(path: &Path) -> io::Result<Self> {
        let dev = LinuxI2CDevice::new(path, 0x00).map_err(io::Error::from)?;
        Ok(Self { dev, claimed: None })
    }
}

impl Node for I2cDev {
    /// Claims the 7-bit `address` with `I2C_SLAVE`, skipping the ioctl when
    /// it is already claimed. Nothing reaches the bus.
    fn claim(&mut self, address: Address7) -> io::Result<()> {
        let address = address.get();
        if self.claimed == Some(address) {
            return Ok(());
        }
        self.claimed = None;
        self.dev
            .set_slave_address(u16::from(address))
            .map_err(io::Error::from)?;
        self.claimed = Some(address);
        Ok(())
    }

    /// One `I2C_RDWR` write message to the claimed address. A transfer the
    /// kernel reports as incomplete is `UnexpectedEof`.
    fn transfer_write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut messages = [LinuxI2CMessage::write(bytes)];
        let done = self.dev.transfer(&mut messages).map_err(io::Error::from)?;
        complete(done, 1)
    }

    /// A write of `prefix` followed by a repeated-start read into `out`, as
    /// one `I2C_RDWR` call with no STOP between them.
    fn transfer_write_read(&mut self, prefix: &[u8], out: &mut [u8]) -> io::Result<()> {
        let mut messages = [LinuxI2CMessage::write(prefix), LinuxI2CMessage::read(out)];
        let done = self.dev.transfer(&mut messages).map_err(io::Error::from)?;
        complete(done, 2)
    }
}

fn complete(done: u32, expected: u32) -> io::Result<()> {
    if done == expected {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!("i2c-dev I2C_RDWR completed {done} of {expected} messages"),
        ))
    }
}

fn write_via(
    node: &mut impl Node,
    address: Address7,
    bytes: &[u8],
    deadline: Instant,
) -> Result<()> {
    remaining(deadline)?;
    // Claim fails before anything is sent; the transfer below is at/after
    // a write boundary, so its failures are marked uncertain.
    node.claim(address).map_err(|e| map(e, Phase::Claim))?;
    node.transfer_write(bytes)
        .map_err(|e| map(e, Phase::Transfer).uncertain())
}

fn write_read_via(
    node: &mut impl Node,
    address: Address7,
    prefix: &[u8],
    out: &mut [u8],
    deadline: Instant,
) -> Result<()> {
    remaining(deadline)?;
    node.claim(address).map_err(|e| map(e, Phase::Claim))?;
    // The prefix is written to the device, so a failure after submission
    // may have applied it.
    node.transfer_write_read(prefix, out)
        .map_err(|e| map(e, Phase::Transfer).uncertain())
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
    fn claim(&mut self, _address: Address7) -> io::Result<()> {
        Ok(())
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
        Limits {
            write: 256,
            read: 256,
            prefix: 8,
        }
    }

    fn write(&mut self, address: Address7, bytes: &[u8], deadline: Instant) -> Result<()> {
        write_via(self, address, bytes, deadline)
    }

    fn write_read(
        &mut self,
        address: Address7,
        prefix: &[u8],
        out: &mut [u8],
        deadline: Instant,
    ) -> Result<()> {
        write_read_via(self, address, prefix, out, deadline)?;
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
    fn short_raw_transfer_is_its_own_kind() {
        for expected in [1, 2] {
            assert!(complete(expected, expected).is_ok());
            for done in 0..expected {
                let error = complete(done, expected).unwrap_err();
                assert_eq!(kind_for(&error, Phase::Transfer), ErrorKind::ShortTransfer);
            }
        }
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
        fn claim(&mut self, address: Address7) -> io::Result<()> {
            self.claims.push(address.get());
            match self.claim_errno {
                Some(errno) => Err(err(errno)),
                None => Ok(()),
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
            let e = write_via(&mut node, addr(), &[0x7f, 0x00], deadline()).unwrap_err();
            assert_eq!(e.kind, kind);
            assert!(
                !e.write_may_have_applied,
                "claim failed before any transfer"
            );
            assert_eq!(node.transfers, 0);
            let mut out = [0u8; 2];
            let e = write_read_via(&mut node, addr(), &[0x00], &mut out, deadline()).unwrap_err();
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
            let e = write_via(&mut node, addr(), &[0x7f, 0x00], deadline()).unwrap_err();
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
            let e = write_read_via(&mut node, addr(), &[0x00], &mut out, deadline()).unwrap_err();
            assert_eq!(e.kind, kind, "write_read {e}");
            assert!(e.write_may_have_applied, "the prefix was submitted");
        }
    }

    #[test]
    fn expired_deadline_sends_nothing() {
        let mut node = FakeNode::default();
        let past = Instant::now() - std::time::Duration::from_millis(1);
        let e = write_via(&mut node, addr(), &[0x00], past).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Timeout);
        assert!(!e.write_may_have_applied);
        assert_eq!((node.claims.len(), node.transfers), (0, 0));
        let mut out = [0x11u8; 2];
        let e = write_read_via(&mut node, addr(), &[0x00], &mut out, past).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Timeout);
        assert!(!e.write_may_have_applied);
        assert_eq!((node.claims.len(), node.transfers), (0, 0));
        assert_eq!(out, [0x11; 2], "nothing was read");
    }

    #[test]
    fn successful_write_read_claims_then_transfers_once() {
        let mut node = FakeNode::default();
        let mut out = [0u8; 3];
        write_read_via(&mut node, addr(), &[0x00], &mut out, deadline()).unwrap();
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
