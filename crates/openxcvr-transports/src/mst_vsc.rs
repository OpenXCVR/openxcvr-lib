//! Linux transport to modules behind an NVIDIA Spectrum switch ASIC, over the
//! `/dev/mst/*_pciconf*` device of NVIDIA's `mst_pciconf` driver.
//!
//! The cages of a Spectrum switch are wired to the ASIC, not to a CPU i2c adapter.
//! The ASIC firmware accepts register requests through a mailbox in its PCIe
//! vendor-specific capability, and its `MCIA` register reads and writes module memory
//! by page, bank and offset. This module speaks that mailbox directly. It needs the
//! `mst` driver loaded and permission to open its device, and no NVIDIA library or tool.
//! It does not depend on the `sx_core` driver.
//!
//! `MCIA` has a bank number, but the firmware of the one switch tested, an SN5600, selects
//! bank 0 whatever the number, so there a module's other banks are refused. This module does
//! not select them itself: that firmware reads page 00h without selecting it, so for as
//! long as another page is left selected it takes that page's bytes for page 00h.
//!
//! # Shared ownership
//!
//! The ASIC firmware and the switch operating system keep managing every module while
//! this transport is open. One `MCIA` request (up to [`MCIA_MAX`] bytes, with its own
//! page and bank) is atomic; a longer transfer, or a sequence such as a CDB exchange, is
//! not. A transport opened for writing holds an advisory lock on its module, so two
//! OpenXCVR processes never interleave, but nothing outside OpenXCVR honours it.
//!
//! Firmware can also accept a write and then discard or override it, for example while it
//! holds a module in low power. A successful [`Transport::write`] means the write was
//! carried to the module, not that the value stayed: read it back.
//!
//! # The mailbox lock
//!
//! NVIDIA's tools share the mailbox through a hardware semaphore. The ASIC keeps the first
//! ticket written while the semaphore is free and ignores every other write until it is
//! cleared. This transport never clears another tool's ticket. It holds its own for one
//! request, with signals blocked on the calling thread so an interrupt cannot strand it, and
//! clears it only once the ASIC reports the mailbox idle. If the ASIC never does, the ticket
//! stays: releasing a mailbox that is still executing could corrupt the next owner's request.
//! A process with other threads should not exit while one of them is in a call here.
//!
//! No other tool can queue for the semaphore: each tries now and then, NVIDIA's up to 49 ms
//! apart, and gets in only if the mailbox is free at that moment. So OpenXCVR stays away
//! from it after every request, for half the time that the request held it but no more than
//! 20 ms.
//!
//! OpenXCVR processes first take turns on an `flock` of the device node. That keeps the
//! waiting ones from polling the ASIC, which slows the owner down, and the kernel drops the
//! lock however its owner ends. So the holder of the lock that finds an OpenXCVR ticket on
//! an idle mailbox, unchanged for the whole waiting time, knows that its owner was killed,
//! and clears it. That holds for processes that open the same device node; one that reaches
//! the ASIC through a node of its own, as a container might, does not take part.
//!
//! # Writes and errors
//!
//! Opening and probing write nothing to a module. Nothing that may have run is replayed.
//! The ASIC refuses a request while the switch's driver uses the same register; that one ran
//! nothing, and is made again for a few seconds. Page and bank
//! selection bytes are refused, because every request carries its own page and bank. A
//! page or bank that the module does not have is refused too: the module would use page
//! 00h or bank 0 instead, without an error.
//!
//! An error is marked [`crate::Error::write_may_have_applied`] unless the ASIC is known not
//! to have started the write. A failed longer write names how many leading bytes were
//! confirmed.

use std::fs::{self, File};
use std::io;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use openxcvr_core::error::{IoError, ModuleError};
use openxcvr_core::transport::{
    Transport, I2C_ADDR_MODULE, I2C_ADDR_SFF8472_BASE, I2C_ADDR_SFF8472_DIAG,
};

use crate::unix_errno::{map_error_kind, Context};
use crate::{Error, ErrorKind, Result};

#[cfg(test)]
#[path = "mst_vsc_tests.rs"]
mod tests;

/// Directory in which the `mst` driver creates its device nodes.
pub const MST_DIR: &str = "/dev/mst";

/// Most module bytes one `MCIA` request carries.
pub const MCIA_MAX: usize = 48;

/// SFF-8472 `A2h` in 7-bit form, as accepted by [`crate::eeprom_file`].
const I2C_ADDR_DIAG_7BIT: u8 = 0x51;

/// After a request OpenXCVR leaves the mailbox alone for the time that the request held it,
/// divided by this.
const HELD_PER_FREE: u32 = 2;
/// Marks a semaphore ticket as OpenXCVR's. NVIDIA's tools use the bare process ID.
const OPENXCVR_TICKET: u32 = 1 << 30;

const VENDOR_NVIDIA: u32 = 0x15b3;

/// `MGIR.hw_dev_id` of the switch ASICs whose registers this module knows. NICs, DPUs and
/// InfiniBand switches share the mailbox but not the cage model.
const CHIPS: &[(u16, &str)] = &[
    (0xcb84, "Spectrum"),
    (0xcf6c, "Spectrum-2"),
    (0xcf70, "Spectrum-3"),
    (0xcf80, "Spectrum-4"),
];

// Address spaces and offsets of the vendor-specific capability.
const AS_ICMD: u32 = 0x3;
const AS_SEMAPHORE: u32 = 0xa;
const CONTROL: u32 = 0;
const MAILBOX_SIZE: u32 = 0x1000;
const MAILBOX: u32 = 0x10_0000;
const BUSY: u32 = 1;
const ACCESS_REGISTER: u32 = 0x9001;

/// Bytes ahead of the register payload: a 16-byte operation TLV and a 4-byte register TLV.
const HEADER: usize = 20;
/// Bytes one buffer ioctl moves.
const BUFFER: usize = 256;

const MGIR: u16 = 0x9020;
const MGPIR: u16 = 0x9100;
const PLLP: u16 = 0x504a;
const PMLP: u16 = 0x5002;
const PMTDB: u16 = 0x501a;
const PMAOS: u16 = 0x5012;
const PDDR: u16 = 0x5031;
const MCIA: u16 = 0x9014;
/// Operation status of a request that was refused because its register is in use.
const IN_USE: u8 = 1;
/// Operation status of a request about a local port that is not in use.
const BAD_PARAMETER: u8 = 7;
/// How often such a request is made at least before giving up.
const ATTEMPTS: u32 = 16;

/// One module position on the switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MstTarget {
    /// The number printed on the faceplate, from one, as the ASIC's port map gives it.
    Cage(u16),
    /// The ASIC's own numbering, from zero. `slot` is nonzero only on modular switches.
    Module {
        /// Line card slot.
        slot: u8,
        /// Module index within the slot.
        module: u8,
    },
}

/// What the ASIC reports about one cage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MstCage {
    /// The number printed on the faceplate, or zero while the switch gives it none: when the
    /// cage is disabled, when the one next to it is split eight ways and takes its ports, and
    /// for some seconds when the switch's software restarts.
    pub cage: u16,
    /// Line card slot; zero on fixed switches.
    pub slot: u8,
    /// Module index within the slot, from zero.
    pub module: u8,
    /// `PMAOS.oper_status`: 0 initializing, 1 plugged and enabled, 2 unplugged,
    /// 3 plugged with an error.
    pub oper_status: u8,
    /// `PMAOS.error_type`, meaningful when `oper_status` is 3.
    pub error_type: u8,
    /// The switch's own words for the error, for example `Shorted cable`. Some firmware
    /// tells different errors apart only here. The switch keeps them with the port, so there
    /// are none for a cage without a number or for a port that is down by command. There are
    /// also none when reading them failed.
    pub error_text: Option<String>,
}

impl MstCage {
    /// A module is plugged in. A module the firmware reports an error for, such as one
    /// over the cage's power budget, is present: its memory is usually still readable.
    #[must_use]
    pub fn present(&self) -> bool {
        self.oper_status != UNPLUGGED
    }
}

const INITIALIZING: u8 = 0;
const UNPLUGGED: u8 = 2;
const FAULTED: u8 = 3;

/// One switch ASIC and its cages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MstSwitch {
    /// The device node used.
    pub device: PathBuf,
    /// ASIC family, for example `Spectrum-4`.
    pub chip: &'static str,
    /// Firmware version as `major.minor.subminor`.
    pub firmware: String,
    /// Board identifier (PSID).
    pub psid: String,
    /// Every cage, in faceplate order. Those without a number come last.
    pub cages: Vec<MstCage>,
}

impl MstSwitch {
    /// Read the ASIC identity, its cage map and each cage's state. `device` may be omitted
    /// when the host has exactly one switch device. No module memory is accessed.
    pub fn read(device: Option<&Path>) -> Result<Self> {
        let device = node_path(device, Path::new(MST_DIR))?;
        Asic::open(Node::open(&device)?, TIMING)?.describe(device)
    }
}

/// Caller-directed transport to one module. See the module documentation for what it does
/// and does not exclude.
#[derive(Debug)]
pub struct MstModule(Module<Node>);

impl MstModule {
    /// Open a module for reads and writes. Fails with [`ErrorKind::Busy`] while another
    /// OpenXCVR process has it open for writing, and with [`ErrorKind::Disconnected`] when
    /// the cage does not exist or is empty. While the switch gives some cages no number, a
    /// number that is then uncertain is [`ErrorKind::Busy`] too, not absent.
    pub fn open(device: Option<&Path>, target: MstTarget) -> Result<Self> {
        Self::open_as(device, target, false)
    }

    /// Open a module like [`Self::open`], refusing every write and taking no lock.
    pub fn open_read_only(device: Option<&Path>, target: MstTarget) -> Result<Self> {
        Self::open_as(device, target, true)
    }

    fn open_as(device: Option<&Path>, target: MstTarget, read_only: bool) -> Result<Self> {
        let device = node_path(device, Path::new(MST_DIR))?;
        let asic = Asic::open(Node::open(&device)?, TIMING)?;
        let module = Module::open(asic, target, read_only)?;
        if !read_only {
            module.asic.io.lock_module(module.slot, module.module)?;
        }
        Ok(Self(module))
    }
}

impl Transport for MstModule {
    fn read(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> std::result::Result<(), ModuleError> {
        self.0.read(slave_addr, page, bank, offset, buf)
    }

    fn write(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> std::result::Result<(), ModuleError> {
        self.0.write(slave_addr, page, bank, offset, data)
    }

    /// One `MCIA` request carries the write.
    fn keeps_short_writes_whole(&self) -> bool {
        true
    }

    fn probe(&mut self) -> std::result::Result<(), ModuleError> {
        self.0.probe()
    }
}

/// The driver boundary. Every argument in both driver ABIs is an array of host-endian
/// 32-bit words.
trait MstIoctl {
    fn ioctl(&mut self, request: u32, arg: &mut [u32]) -> io::Result<()>;

    /// Take the device's turn between OpenXCVR processes. False while another has it.
    fn try_lock(&mut self) -> io::Result<bool>;

    fn unlock(&mut self);
}

#[derive(Debug)]
struct Node(File);

impl Node {
    fn open(path: &Path) -> Result<Self> {
        let fail = |e: io::Error| {
            Error::new(
                map_error_kind(&e, Context::Open),
                format!("opening {}: {e}", path.display()),
            )
        };
        let file = File::options()
            .read(true)
            .write(true)
            .open(path)
            .map_err(fail)?;
        if !file.metadata().map_err(fail)?.file_type().is_char_device() {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("{} is not a character device", path.display()),
            ));
        }
        Ok(Self(file))
    }

    /// Keep other writing OpenXCVR processes off one module until this node is closed.
    fn lock_module(&self, slot: u8, module: u8) -> Result<()> {
        let byte = u32::from(slot) << 8 | u32::from(module);
        crate::ofd_lock::try_lock_fd_byte(self.0.as_fd(), byte).map_err(|e| match e.kind {
            ErrorKind::Busy => Error::new(
                ErrorKind::Busy,
                "another OpenXCVR process is changing or querying this module; try again",
            ),
            _ => e,
        })
    }
}

impl MstIoctl for Node {
    fn ioctl(&mut self, request: u32, arg: &mut [u32]) -> io::Result<()> {
        // SAFETY: the descriptor is owned. Every request in `Abi` transfers exactly the
        // initialized, writable words its caller passes, and none stores the pointer.
        if unsafe { libc::ioctl(self.0.as_raw_fd(), request as _, arg.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn try_lock(&mut self) -> io::Result<bool> {
        // SAFETY: the descriptor is owned.
        if unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(true);
        }
        match io::Error::last_os_error() {
            e if e.kind() == io::ErrorKind::WouldBlock => Ok(false),
            e if e.kind() == io::ErrorKind::Interrupted => Ok(false),
            e => Err(e),
        }
    }

    fn unlock(&mut self) {
        // SAFETY: the descriptor is owned. Unlocking a held lock cannot fail.
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// The two incompatible ioctl numberings of the same driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Abi {
    params: u32,
    params_words: usize,
    read4: u32,
    write4: u32,
    read_buffer: u32,
    write_buffer: u32,
}

/// The driver NVIDIA ships with MFT and on its switches.
const ABI_MFT: Abi = Abi {
    params: 0x8030_d206,
    params_words: 12,
    read4: 0x800c_d207,
    write4: 0x400c_d208,
    read_buffer: 0x810c_d204,
    write_buffer: 0x410c_d205,
};

/// The driver in the open-source `mstflint` tree.
const ABI_MSTFLINT: Abi = Abi {
    params: 0x8028_d001,
    params_words: 10,
    read4: 0x800c_d101,
    write4: 0x400c_d102,
    read_buffer: 0x810c_d203,
    write_buffer: 0x410c_d204,
};

/// Position of the PCI vendor ID in both parameter blocks.
const PARAMS_VENDOR: usize = 6;

#[derive(Debug, Clone, Copy)]
struct Timing {
    /// How long to wait for a turn while other OpenXCVR processes use the mailbox. Longer
    /// than one of them may hold it, which is `completion` and `drain`.
    turn: Duration,
    /// How long to wait for another owner to release the mailbox.
    semaphore: Duration,
    /// How long one request may take.
    completion: Duration,
    /// How long to wait, after a request overran, for the mailbox to become releasable.
    drain: Duration,
    /// How long at least to ask again for a register that something else is using.
    refusal: Duration,
    /// How long at most to leave the mailbox alone after a request.
    pause: Duration,
    poll: Duration,
}

const TIMING: Timing = Timing {
    turn: Duration::from_secs(10),
    semaphore: Duration::from_secs(1),
    completion: Duration::from_secs(2),
    drain: Duration::from_secs(3),
    refusal: Duration::from_secs(5),
    pause: Duration::from_millis(20),
    poll: Duration::from_micros(50),
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Get = 1,
    Set = 2,
}

/// A line-card slot, zero on a fixed switch, and a module in it.
type Position = (u8, u8);

/// One ASIC, reached through its register mailbox.
#[derive(Debug)]
struct Asic<I> {
    io: I,
    abi: Abi,
    timing: Timing,
    /// Largest request the mailbox accepts.
    capacity: usize,
    chip: &'static str,
    firmware: String,
    psid: String,
}

impl<I: MstIoctl> Asic<I> {
    /// Identify the driver ABI, then the ASIC. Anything but a known Spectrum is refused.
    fn open(mut io: I, timing: Timing) -> Result<Self> {
        let abi = detect_abi(&mut io)?;
        let mut asic = Self {
            io,
            abi,
            timing,
            capacity: BUFFER,
            chip: "",
            firmware: String::new(),
            psid: String::new(),
        };
        let capacity = asic.read4(AS_ICMD, MAILBOX_SIZE)? as usize;
        asic.capacity = capacity.min(BUFFER);

        let mut mgir = [0u8; 160];
        asic.get(MGIR, &mut mgir)?;
        let field = |at: usize| u16::from_be_bytes([mgir[at], mgir[at + 1]]);
        let id = field(0x02);
        let Some((_, chip)) = CHIPS.iter().find(|(known, _)| *known == id) else {
            return Err(Error::new(
                ErrorKind::Unsupported,
                format!("device ID 0x{id:04x} is not a supported Spectrum switch ASIC"),
            ));
        };
        asic.chip = chip;
        asic.firmware = format!("{}.{}.{}", field(0x46), field(0x4a), field(0x4e));
        asic.psid = mgir[0x30..0x40]
            .iter()
            .take_while(|b| b.is_ascii_graphic())
            .map(|b| char::from(*b))
            .collect();
        Ok(asic)
    }

    fn ioctl(&mut self, what: &str, request: u32, arg: &mut [u32]) -> Result<()> {
        self.io.ioctl(request, arg).map_err(|e| {
            Error::new(
                map_error_kind(&e, Context::Claim),
                format!("{what} through the mst driver: {e}"),
            )
        })
    }

    fn read4(&mut self, space: u32, offset: u32) -> Result<u32> {
        let mut arg = [space, offset, 0];
        self.ioctl("reading ASIC config space", self.abi.read4, &mut arg)?;
        Ok(arg[2])
    }

    fn write4(&mut self, space: u32, offset: u32, value: u32) -> Result<()> {
        let mut arg = [space, offset, value];
        self.ioctl("writing ASIC config space", self.abi.write4, &mut arg)
    }

    /// Move the mailbox contents. The driver takes host words and puts them on PCIe in
    /// little-endian order, while the firmware reads the mailbox as a big-endian stream.
    fn mailbox(&mut self, request: u32, frame: &mut [u8]) -> Result<()> {
        let mut arg = [0u32; 3 + BUFFER / 4];
        arg[0] = AS_ICMD;
        arg[1] = MAILBOX;
        arg[2] = frame.len() as u32;
        for (word, bytes) in arg[3..].iter_mut().zip(frame.chunks_exact(4)) {
            *word = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        self.ioctl("moving the ASIC mailbox", request, &mut arg)?;
        for (word, bytes) in arg[3..].iter().zip(frame.chunks_exact_mut(4)) {
            bytes.copy_from_slice(&word.to_be_bytes());
        }
        Ok(())
    }

    /// Run one register request and return its operation status, zero for success. On
    /// success `payload` holds the reply. A failure of a `Set` is marked uncertain from the
    /// moment execution was requested.
    ///
    /// The ASIC refuses a register that is in use, by the switch's own driver for example,
    /// and runs nothing. Such a request is made again, so that status is never returned.
    fn access(&mut self, register: u16, method: Method, payload: &mut [u8]) -> Result<u8> {
        let start = Instant::now();
        let mut pause = self.timing.poll;
        let mut attempts = 0;
        loop {
            attempts += 1;
            // Among many waiting processes, a few turns can take all of the time.
            let late = attempts >= ATTEMPTS && start.elapsed() >= self.timing.refusal;
            match self.request(register, method, payload)? {
                IN_USE if late => {
                    return Err(Error::new(
                        ErrorKind::Busy,
                        format!(
                            "the switch or another tool keeps register 0x{register:04x} in use"
                        ),
                    ))
                }
                // The mailbox is free meanwhile, and the other user gets to finish.
                IN_USE => thread::sleep(pause),
                status => return Ok(status),
            }
            pause = (pause * 2).min(self.timing.poll * 100);
        }
    }

    /// Make one register request, once. `payload` changes only on success.
    fn request(&mut self, register: u16, method: Method, payload: &mut [u8]) -> Result<u8> {
        let mut buffer = [0u8; BUFFER];
        let length = HEADER + payload.len();
        if length > self.capacity {
            return Err(Error::new(
                ErrorKind::Unsupported,
                format!(
                    "register 0x{register:04x} needs a {length}-byte mailbox; the ASIC offers {}",
                    self.capacity
                ),
            ));
        }
        let frame = &mut buffer[..length];
        let operation = u32::from(register) << 16 | (method as u32) << 8 | 1;
        put_u32(frame, 0, 1 << 27 | 4 << 16);
        put_u32(frame, 4, operation);
        put_u32(frame, 16, 3 << 27 | (payload.len() as u32 / 4 + 1) << 16);
        frame[HEADER..].copy_from_slice(payload);

        let abi = self.abi;
        let held = Held::acquire(self)?;
        let control = held.asic.read4(AS_ICMD, CONTROL)?;
        if control & BUSY != 0 {
            return Err(Error::new(
                ErrorKind::Busy,
                "the ASIC mailbox is executing a request that no owner is waiting for",
            ));
        }
        let control = control & 0xfffc | ACCESS_REGISTER << 16;
        held.asic.write4(AS_ICMD, CONTROL, control)?;
        held.asic.mailbox(abi.write_buffer, frame)?;

        let submitted = |e: Error| match method {
            Method::Get => e,
            Method::Set => e.uncertain(),
        };
        held.asic
            .write4(AS_ICMD, CONTROL, control | BUSY)
            .map_err(submitted)?;
        let control = held.asic.wait_idle().map_err(submitted)?;
        let status = control >> 8 & 0xff;
        if status != 0 {
            return Err(submitted(Error::new(
                ErrorKind::Io,
                format!("the ASIC failed register 0x{register:04x}: mailbox status {status}"),
            )));
        }
        held.asic
            .mailbox(abi.read_buffer, frame)
            .map_err(submitted)?;
        drop(held);

        // The reply repeats the operation word with the response bit set.
        if get_u32(frame, 4) != operation | 1 << 15 {
            return Err(submitted(Error::new(
                ErrorKind::Protocol,
                format!("the ASIC mailbox holds no reply to register 0x{register:04x}"),
            )));
        }
        let status = frame[2] & 0x7f;
        if status == 0 {
            payload.copy_from_slice(&frame[HEADER..]);
        }
        Ok(status)
    }

    fn wait_idle(&mut self) -> Result<u32> {
        let start = Instant::now();
        loop {
            // Taken before the look, so that a stall of this process is not the ASIC's.
            let late = start.elapsed() >= self.timing.completion;
            let control = self.read4(AS_ICMD, CONTROL)?;
            if control & BUSY == 0 {
                return Ok(control);
            }
            if late {
                return Err(Error::new(
                    ErrorKind::Timeout,
                    "the ASIC did not complete the register request in time",
                ));
            }
            thread::sleep(self.timing.poll);
        }
    }

    fn get(&mut self, register: u16, payload: &mut [u8]) -> Result<()> {
        match self.access(register, Method::Get, payload)? {
            0 => Ok(()),
            status => Err(operation_error(register, status)),
        }
    }

    /// The faceplate number of a module's cage. The ASIC always names a first port for a
    /// module, but that port has a number only while it is in use, and it can belong to the
    /// cage next to it, when that is split eight ways.
    fn cage_number(&mut self, slot: u8, module: u8) -> Result<Option<u16>> {
        Ok(self.cage_port(slot, module)?.map(|(number, _)| number))
    }

    /// The faceplate number of a module's cage, and the port that has it.
    fn cage_port(&mut self, slot: u8, module: u8) -> Result<Option<(u16, u16)>> {
        let mut pmtdb = [0u8; 64];
        // One port of one lane, which modules of every size have.
        put_u32(
            &mut pmtdb,
            0,
            u32::from(slot & 0xf) << 24 | u32::from(module) << 16 | 1 << 12 | 1 << 8,
        );
        self.get(PMTDB, &mut pmtdb)?;
        let port = (get_u32(&pmtdb, 4) >> 16 & 0x3ff) as u16;
        if pmtdb[3] & 0xf != 0 || port == 0 {
            return Ok(None);
        }
        let Some(number) = self.port_number(port)? else {
            return Ok(None);
        };
        let mut pmlp = [0u8; 64];
        if !self.port_register(PMLP, port, &mut pmlp)? {
            return Ok(None);
        }
        let lane = get_u32(&pmlp, 4);
        let its_own = pmlp[3] != 0 && ((lane >> 8 & 0xf) as u8, lane as u8) == (slot, module);
        // A port can go from one cage to the next between two requests. The number belongs to
        // the owner just read only if the port still has it.
        if !its_own || self.port_number(port)? != Some(number) {
            return Ok(None);
        }
        Ok(Some((number, port)))
    }

    /// The switch's own words for the error of a module that it reports one for.
    fn error_text(&mut self, slot: u8, module: u8) -> Result<Option<String>> {
        let Some(owner) = self.cage_port(slot, module)? else {
            return Ok(None);
        };
        // The troubleshooting page, by the switch's own codes. The register is longer, but
        // would then not fit the mailbox.
        let mut pddr = [0u8; 128];
        put_u32(&mut pddr, 0, port_word(owner.1));
        pddr[7] = 1;
        let known = self.access(PDDR, Method::Get, &mut pddr)? == 0;
        // Codes up to 1024 are about the link, or say that the cage is empty.
        if !known || get_u32(&pddr, 0x0c) & 0xffff <= 1024 {
            return Ok(None);
        }
        let text: String = pddr[0x14..]
            .iter()
            .take_while(|b| (b' '..=b'~').contains(*b))
            .map(|b| char::from(*b))
            .collect();
        // The port may have gone to another cage meanwhile.
        let its_own = self.cage_port(slot, module)? == Some(owner);
        Ok((its_own && !text.is_empty()).then_some(text))
    }

    /// The faceplate number of a local port, if it has one.
    fn port_number(&mut self, port: u16) -> Result<Option<u16>> {
        let mut pllp = [0u8; 24];
        let used = self.port_register(PLLP, port, &mut pllp)?;
        let number = (get_u32(&pllp, 0) & 0x3ff) as u16;
        Ok((used && number != 0).then_some(number))
    }

    /// Read a register of a local port. False: the port is not in use.
    fn port_register(&mut self, register: u16, port: u16, payload: &mut [u8]) -> Result<bool> {
        put_u32(payload, 0, port_word(port));
        match self.access(register, Method::Get, payload)? {
            0 => Ok(true),
            BAD_PARAMETER => Ok(false),
            status => Err(operation_error(register, status)),
        }
    }

    /// Every module position, with the number of its cage if the switch gives one.
    fn cages(&mut self) -> Result<Vec<(Option<u16>, Position)>> {
        let mut cages = Vec::new();
        for slot in 0..=self.module_counts(0)?.1 {
            for module in 0..self.module_counts(slot)?.0 {
                cages.push((self.cage_number(slot, module)?, (slot, module)));
            }
        }
        Ok(cages)
    }

    /// The module position of one cage.
    fn find_cage(&mut self, cage: u16) -> Result<Position> {
        let (modules, slots) = self.module_counts(0)?;
        // Fixed switches number each cage once, mostly in the order of the modules. Line
        // cards can repeat a number, which only a look at all of them shows.
        if let Some(module) = cage.checked_sub(1).and_then(|m| u8::try_from(m).ok()) {
            if slots == 0 && module < modules && self.cage_number(0, module)? == Some(cage) {
                return Ok((0, module));
            }
        }
        let cages = self.cages()?;
        let found: Vec<_> = cages.iter().filter(|c| c.0 == Some(cage)).collect();
        let unnumbered = cages.iter().filter(|c| c.0.is_none()).count();
        match found[..] {
            [(_, position)] if slots == 0 || unnumbered == 0 => Ok(*position),
            [] if unnumbered == 0 => Err(Error::new(
                ErrorKind::Disconnected,
                format!("this switch has no cage {cage}"),
            )),
            [] | [_] => Err(Error::new(
                ErrorKind::Busy,
                format!(
                    "cage {cage} is uncertain: the switch gives {unnumbered} of its {} modules no \
                     number, as when their ports are disabled or its software restarts",
                    cages.len()
                ),
            )),
            _ => Err(Error::new(
                ErrorKind::Protocol,
                format!("more than one cage of this switch has the number {cage}"),
            )),
        }
    }

    /// The modules in a slot, and the line-card slots of the switch.
    fn module_counts(&mut self, slot: u8) -> Result<(u8, u8)> {
        let mut mgpir = [0u8; 160];
        put_u32(&mut mgpir, 0, u32::from(slot) << 28);
        self.get(MGPIR, &mut mgpir)?;
        Ok((mgpir[7], mgpir[6]))
    }

    fn cage_state(&mut self, slot: u8, module: u8) -> Result<(u8, u8)> {
        let mut pmaos = [0u8; 16];
        put_u32(
            &mut pmaos,
            0,
            u32::from(slot & 0xf) << 24 | u32::from(module) << 16,
        );
        self.get(PMAOS, &mut pmaos)?;
        Ok((pmaos[3] & 0xf, pmaos[6] & 0x1f))
    }

    fn describe(mut self, device: PathBuf) -> Result<MstSwitch> {
        let mut cages = Vec::new();
        for (number, (slot, module)) in self.cages()? {
            let (oper_status, error_type) = self.cage_state(slot, module)?;
            let error_text = if oper_status == FAULTED {
                // Not finding out why is no reason to withhold the list.
                self.error_text(slot, module).ok().flatten()
            } else {
                None
            };
            cages.push(MstCage {
                cage: number.unwrap_or(0),
                slot,
                module,
                oper_status,
                error_type,
                error_text,
            });
        }
        cages.sort_by_key(|c| (c.cage == 0, c.cage, c.slot, c.module));
        Ok(MstSwitch {
            device,
            chip: self.chip,
            firmware: self.firmware,
            psid: self.psid,
            cages,
        })
    }
}

/// Handles in this process share one ticket, which the hardware cannot tell apart, so they
/// take turns here first.
static TURN: Mutex<()> = Mutex::new(());

fn ticket() -> u32 {
    OPENXCVR_TICKET | std::process::id()
}

/// Ownership of the mailbox for one request.
struct Held<'a, I: MstIoctl> {
    asic: &'a mut Asic<I>,
    /// Present while this process has the turn between OpenXCVR processes, so that nothing
    /// ends or stops it there.
    signals: Option<SignalsBlocked>,
    /// Whether the ASIC may hold the ticket.
    claimed: bool,
    /// When this process got the ticket.
    since: Option<Instant>,
    _turn: MutexGuard<'static, ()>,
}

impl<'a, I: MstIoctl> Held<'a, I> {
    fn acquire(asic: &'a mut Asic<I>) -> Result<Self> {
        let mut held = Self {
            asic,
            signals: None,
            claimed: false,
            since: None,
            _turn: TURN.lock().unwrap_or_else(PoisonError::into_inner),
        };
        held.take_turn()?;
        held.claim()?;
        Ok(held)
    }

    fn take_turn(&mut self) -> Result<()> {
        let start = Instant::now();
        loop {
            let late = start.elapsed() >= self.asic.timing.turn;
            let signals = SignalsBlocked::new();
            if self.asic.io.try_lock().map_err(|e| {
                Error::new(
                    map_error_kind(&e, Context::Claim),
                    format!("locking the mst device: {e}"),
                )
            })? {
                self.signals = Some(signals);
                return Ok(());
            }
            drop(signals);
            if late {
                return Err(Error::new(
                    ErrorKind::Busy,
                    "another OpenXCVR process is using the ASIC mailbox",
                ));
            }
            thread::sleep(self.asic.timing.poll);
        }
    }

    fn claim(&mut self) -> Result<()> {
        let mut seen = 0;
        let mut since = Instant::now();
        let start = since;
        let mut cleared = false;
        loop {
            let now = Instant::now();
            let mut owner = self.asic.read4(AS_SEMAPHORE, 0)?;
            if owner == 0 {
                self.claimed = true;
                self.asic.write4(AS_SEMAPHORE, 0, ticket())?;
                owner = self.asic.read4(AS_SEMAPHORE, 0)?;
                if owner == ticket() {
                    self.since = Some(Instant::now());
                    return Ok(());
                }
                self.claimed = false;
            }
            if owner != seen {
                (seen, since) = (owner, now);
            }
            // A live OpenXCVR owner would have the turn that this process has.
            let ours = owner & OPENXCVR_TICKET != 0;
            let limit = self.asic.timing.semaphore;
            if ours
                && !cleared
                && now - since >= limit
                && self.asic.read4(AS_ICMD, CONTROL)? & BUSY == 0
                && self.asic.read4(AS_SEMAPHORE, 0)? == owner
            {
                self.asic.write4(AS_SEMAPHORE, 0, 0)?;
                cleared = true;
            } else if now - start < if ours { limit * 2 } else { limit } {
                thread::sleep(self.asic.timing.poll);
            } else {
                return Err(Error::new(
                    ErrorKind::Busy,
                    format!(
                        "another process holds the ASIC mailbox (semaphore ticket 0x{owner:08x})"
                    ),
                ));
            }
        }
    }

    /// Whether the ticket is gone. The mailbox must be idle before it can go.
    fn release(&mut self) -> Result<bool> {
        if self.asic.read4(AS_SEMAPHORE, 0)? != ticket() {
            return Ok(true);
        }
        if self.asic.read4(AS_ICMD, CONTROL)? & BUSY != 0 {
            return Ok(false);
        }
        self.asic.write4(AS_SEMAPHORE, 0, 0)?;
        Ok(true)
    }
}

impl<I: MstIoctl> Drop for Held<'_, I> {
    fn drop(&mut self) {
        let start = Instant::now();
        let mut free = !self.claimed;
        while !free {
            free = matches!(self.release(), Ok(true));
            if start.elapsed() >= self.asic.timing.drain {
                break;
            }
            if !free {
                thread::sleep(self.asic.timing.poll);
            }
        }
        if self.signals.is_some() {
            // Before the next OpenXCVR process gets its turn, or it would fill the pause.
            if let (true, Some(since)) = (free, self.since) {
                let pause = since.elapsed() / HELD_PER_FREE;
                thread::sleep(pause.min(self.asic.timing.pause));
            }
            self.asic.io.unlock();
        }
    }
}

/// Blocks signals on this thread, so one cannot end or stop the process while it holds the
/// mailbox.
struct SignalsBlocked(libc::sigset_t);

impl SignalsBlocked {
    fn new() -> Self {
        // SAFETY: both sets are valid for writes; an all-zero sigset_t is a valid value.
        unsafe {
            let mut all = std::mem::zeroed();
            let mut previous = std::mem::zeroed();
            libc::sigfillset(&mut all);
            libc::pthread_sigmask(libc::SIG_BLOCK, &all, &mut previous);
            Self(previous)
        }
    }
}

impl Drop for SignalsBlocked {
    fn drop(&mut self) {
        // SAFETY: the set was filled by pthread_sigmask on this thread; the guard never
        // leaves the call that made it.
        unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &self.0, std::ptr::null_mut()) };
    }
}

/// One module position on an identified ASIC.
#[derive(Debug)]
struct Module<I> {
    asic: Asic<I>,
    slot: u8,
    module: u8,
    read_only: bool,
}

impl<I: MstIoctl> Module<I> {
    fn open(mut asic: Asic<I>, target: MstTarget, read_only: bool) -> Result<Self> {
        let absent = |message: String| Error::new(ErrorKind::Disconnected, message);
        let (slot, module) = match target {
            MstTarget::Module { slot, module } => (slot, module),
            MstTarget::Cage(cage) => asic.find_cage(cage)?,
        };
        if slot > 0xf {
            return Err(absent(format!("this switch has no slot {slot}")));
        }
        let modules = asic.module_counts(slot)?.0;
        if module >= modules {
            return Err(absent(format!(
                "slot {slot} of this switch has {modules} modules, so no module {module}"
            )));
        }
        if asic.cage_state(slot, module)?.0 == UNPLUGGED {
            return Err(absent("the cage is empty".into()));
        }
        Ok(Self {
            asic,
            slot,
            module,
            read_only,
        })
    }

    /// One `MCIA` request for at most [`MCIA_MAX`] bytes.
    fn mcia(&mut self, method: Method, at: Address, data: &mut [u8]) -> Result<()> {
        let mut mcia = [0u8; 148];
        put_u32(
            &mut mcia,
            0,
            u32::from(self.module) << 16 | u32::from(self.slot) << 12,
        );
        mcia[4..8].copy_from_slice(&[at.device, at.page, 0, at.offset]);
        mcia[9] = at.bank;
        mcia[11] = data.len() as u8;
        let bytes = 16..16 + data.len();
        if method == Method::Set {
            mcia[bytes.clone()].copy_from_slice(data);
        }
        let status = self.asic.access(MCIA, method, &mut mcia)?;
        if status != 0 {
            let error = operation_error(MCIA, status);
            // Statuses up to 8 reject the request; the rest are failures while running it.
            return Err(if method == Method::Set && status > 8 {
                error.uncertain()
            } else {
                error
            });
        }
        if mcia[3] == 0 {
            if method == Method::Get {
                data.copy_from_slice(&mcia[bytes]);
            }
            return Ok(());
        }
        let state = self.asic.cage_state(self.slot, self.module).map(|s| s.0);
        let (kind, started, reason) = match mcia[3] {
            1 => (ErrorKind::Nack, true, "the module did not respond"),
            2 => (
                ErrorKind::Unsupported,
                false,
                "the switch does not support this module type",
            ),
            // Also the answer for a module that the switch is still initializing, which takes
            // minutes for some.
            3 => match state {
                Ok(UNPLUGGED) => (ErrorKind::Disconnected, false, "the cage is empty"),
                Ok(INITIALIZING) => (
                    ErrorKind::Busy,
                    false,
                    "the switch is still initializing this module; it can take minutes after \
                     the switch starts or the module is reset",
                ),
                _ => (
                    ErrorKind::Io,
                    false,
                    "the switch does not reach this module",
                ),
            },
            9 => (ErrorKind::Nack, true, "the module's I2C bus failed"),
            16 => (
                ErrorKind::PermissionDenied,
                false,
                "the switch has this module disabled",
            ),
            _ => (ErrorKind::Io, true, "the switch reported an unknown status"),
        };
        let mut error = Error::new(kind, format!("{reason} (MCIA status {})", mcia[3]));
        // The switch may know why. Not finding out does not change what happened.
        if let Ok(FAULTED) = state {
            if let Ok(Some(text)) = self.asic.error_text(self.slot, self.module) {
                error.detail.push_str(&format!("; the switch says: {text}"));
            }
        }
        Err(if method == Method::Set && started {
            error.uncertain()
        } else {
            error
        })
    }

    /// Refuse a page or bank that does not get selected. The module would use page 00h or
    /// bank 0 instead and answer without an error, so a read would pass off other bytes
    /// and a write would change them. The selection bytes say what is selected.
    fn check_selection(&mut self, at: Address) -> Result<()> {
        if (at.page, at.bank) == (0, 0) {
            return Ok(());
        }
        let mut selected = [0; 2];
        self.mcia(Method::Get, Address { offset: 126, ..at }, &mut selected)?;
        let [bank, page] = selected;
        // Only a CMIS module has banks, so byte 126 counts only when one was asked for.
        if page == at.page && (at.bank == 0 || bank == at.bank) {
            return Ok(());
        }
        // The firmware passes on every page number, but not always the bank number.
        let detail = if page == at.page {
            format!("page 0x{page:02x} bank {} cannot be selected on this switch or module; it gives bank {bank}", at.bank)
        } else {
            format!(
                "the module does not have page 0x{:02x}; it selected page 0x{page:02x}",
                at.page
            )
        };
        Err(Error::new(ErrorKind::Unsupported, detail))
    }

    fn transfer(&mut self, method: Method, mut at: Address, data: &mut [u8]) -> Result<()> {
        self.check_selection(at)?;
        let total = data.len();
        let mut done = 0;
        while done < total {
            // Lower memory and the upper page are separate windows on the module.
            let window = if at.offset < 128 { 128 } else { 256 };
            let length = (total - done)
                .min(MCIA_MAX)
                .min(window - usize::from(at.offset));
            self.mcia(method, at, &mut data[done..done + length])
                .map_err(|mut e| {
                    if method == Method::Set && done > 0 {
                        e.detail
                            .push_str(&format!("; the first {done} of {total} bytes were written"));
                        return e.uncertain();
                    }
                    e
                })?;
            done += length;
            at.offset = at.offset.wrapping_add(length as u8);
        }
        Ok(())
    }
}

impl<I: MstIoctl> Transport for Module<I> {
    fn read(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> std::result::Result<(), ModuleError> {
        let at = address(slave_addr, page, bank, offset, buf.len()).map_err(module_error)?;
        // Leave the caller's buffer alone unless the whole read succeeds.
        let mut data = vec![0; buf.len()];
        self.transfer(Method::Get, at, &mut data)
            .map_err(module_error)?;
        buf.copy_from_slice(&data);
        Ok(())
    }

    fn write(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> std::result::Result<(), ModuleError> {
        let denied =
            |message: String| module_error(Error::new(ErrorKind::PermissionDenied, message));
        let at = address(slave_addr, page, bank, offset, data.len()).map_err(module_error)?;
        if self.read_only {
            return Err(denied("the module was opened read-only".into()));
        }
        // SFF-8472 A2h selects with byte 127 only. Byte 126 is the CMIS bank selection.
        let first_select = if at.device == I2C_ADDR_DIAG_7BIT {
            127
        } else {
            126
        };
        let end = usize::from(offset) + data.len();
        if page == 0 && offset < 128 && end > first_select {
            return Err(denied(format!(
                "write to bytes {offset}-{} touches page selection; address the page directly",
                end - 1
            )));
        }
        self.transfer(Method::Set, at, &mut data.to_vec())
            .map_err(module_error)
    }

    fn probe(&mut self) -> std::result::Result<(), ModuleError> {
        self.read(I2C_ADDR_MODULE, 0, 0, 0, &mut [0u8; 1])
    }
}

/// Module memory coordinates as `MCIA` takes them.
#[derive(Debug, Clone, Copy)]
struct Address {
    device: u8,
    page: u8,
    bank: u8,
    offset: u8,
}

fn address(slave_addr: u8, page: u8, bank: u8, offset: u8, len: usize) -> Result<Address> {
    // SFF-8472 addresses A0h and A2h as flat 256-byte spaces; on paged modules an access
    // may not run from lower memory into the upper page.
    let (device, flat) = match slave_addr {
        I2C_ADDR_MODULE => (I2C_ADDR_MODULE, false),
        I2C_ADDR_SFF8472_BASE => (I2C_ADDR_MODULE, true),
        I2C_ADDR_SFF8472_DIAG | I2C_ADDR_DIAG_7BIT => (I2C_ADDR_DIAG_7BIT, true),
        _ => {
            return Err(Error::new(
                ErrorKind::Unsupported,
                format!("unknown module address 0x{slave_addr:02x}"),
            ))
        }
    };
    if flat && bank != 0 {
        return Err(Error::new(
            ErrorKind::Unsupported,
            format!("module address 0x{slave_addr:02x} has no banks, got bank {bank}"),
        ));
    }
    if offset < 128 && page != 0 {
        return Err(Error::new(
            ErrorKind::Unsupported,
            format!("lower-memory offset {offset} requires page 0x00, got page 0x{page:02x}"),
        ));
    }
    let end = if offset < 128 && !flat { 128 } else { 256 };
    if usize::from(offset) + len > end {
        return Err(Error::new(
            ErrorKind::Invalid,
            format!("access crosses byte {end}: page 0x{page:02x} offset {offset} length {len}"),
        ));
    }
    Ok(Address {
        device,
        page,
        bank,
        offset,
    })
}

/// The device to use: the one named, or the only switch device in `dir`.
fn node_path(device: Option<&Path>, dir: &Path) -> Result<PathBuf> {
    let name = |path: &Path| {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    if let Some(device) = device {
        // The `pci_cr` nodes map ASIC registers directly, past the firmware's checks.
        if name(device).contains("_pci_cr") {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                format!(
                    "{} gives raw register access; use the matching pciconf device",
                    device.display()
                ),
            ));
        }
        if device.parent() != Some(dir) || !name(device).contains("_pciconf") {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "{} is not a {}/*_pciconf* device",
                    device.display(),
                    dir.display()
                ),
            ));
        }
        return Ok(device.into());
    }
    let none = || {
        Error::new(
            ErrorKind::Disconnected,
            format!(
                "no {}/*_pciconf* device; is the mst driver loaded?",
                dir.display()
            ),
        )
    };
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(none()),
        entries => entries.and_then(|list| list.collect::<io::Result<Vec<_>>>()),
    }
    .map_err(|e| {
        Error::new(
            map_error_kind(&e, Context::Open),
            format!("listing {}: {e}", dir.display()),
        )
    })?;
    let mut found: Vec<PathBuf> = entries
        .iter()
        .map(fs::DirEntry::path)
        .filter(|path| name(path).contains("_pciconf"))
        .collect();
    found.sort();
    match found.len() {
        0 => Err(none()),
        1 => Ok(found.remove(0)),
        _ => {
            let list: Vec<_> = found.iter().map(|p| p.display().to_string()).collect();
            Err(Error::new(
                ErrorKind::Invalid,
                format!("more than one mst device; name one of {}", list.join(", ")),
            ))
        }
    }
}

fn detect_abi(io: &mut impl MstIoctl) -> Result<Abi> {
    for abi in [ABI_MFT, ABI_MSTFLINT] {
        let mut params = [0u32; 12];
        match io.ioctl(abi.params, &mut params[..abi.params_words]) {
            Ok(()) if params[PARAMS_VENDOR] == VENDOR_NVIDIA => return Ok(abi),
            Ok(()) => {
                return Err(Error::new(
                    ErrorKind::Unsupported,
                    format!("PCI vendor 0x{:04x} is not NVIDIA", params[PARAMS_VENDOR]),
                ))
            }
            // Drivers reject a request number they do not know with either of these.
            Err(e) if matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOTTY)) => {}
            Err(e) => {
                return Err(Error::new(
                    map_error_kind(&e, Context::Claim),
                    format!("identifying the mst driver: {e}"),
                ))
            }
        }
    }
    Err(Error::new(
        ErrorKind::Unsupported,
        "the device answers neither known mst driver interface",
    ))
}

/// A local port number as the first word of the port registers takes it.
fn port_word(port: u16) -> u32 {
    (u32::from(port) & 0xff) << 16 | (u32::from(port) >> 8 & 3) << 12
}

fn operation_error(register: u16, status: u8) -> Error {
    let kind = match status {
        2..=6 => ErrorKind::Unsupported,
        _ => ErrorKind::Io,
    };
    Error::new(
        kind,
        format!("the ASIC rejected register 0x{register:04x}: status {status}"),
    )
}

fn module_error(error: Error) -> ModuleError {
    ModuleError::Io(IoError::with_source(error.detail.clone(), error))
}

fn get_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
}
