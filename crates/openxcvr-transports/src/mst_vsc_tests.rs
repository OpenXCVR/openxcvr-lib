//! Tests over a fake ASIC that sits below the ioctl boundary and parses the same wire
//! frames the hardware does. Status codes, replies to unused ports, the semaphore latch
//! and the parameter block follow an SN5600 measured on 2026-12-22.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::*;
use crate::classify;

// These run on the real clock. The limits and `LATE` stay hundreds of milliseconds
// apart, so a busy test machine cannot reorder them.
const FAST: Timing = Timing {
    turn: Duration::from_millis(300),
    semaphore: Duration::from_millis(300),
    completion: Duration::from_millis(50),
    drain: Duration::from_millis(1_000),
    refusal: Duration::from_millis(300),
    pause: Duration::from_millis(100),
    poll: Duration::from_micros(200),
};
/// After `completion`, well before `drain` ends.
const LATE: Duration = Duration::from_millis(400);

/// How the mailbox behaves once a request is submitted.
#[derive(Clone, Copy, PartialEq)]
enum Engine {
    Immediate,
    /// Finishes this long after submission.
    Slow(Duration),
    /// Never finishes.
    Wedged,
    /// Finishes at the end of a look that itself takes longer than `completion`.
    Stalled,
    /// Accepts the request, then every config-space read fails.
    Unreadable,
}

struct Fake {
    abi: Abi,
    params: [u32; 12],
    device_id: u16,
    modules: u8,
    /// Line-card slots; zero on a fixed switch.
    slots: u8,
    /// Local port to (label, width, slot, module).
    ports: HashMap<u16, (u16, u8, u8, u8)>,
    /// Modules whose ports are out of use, as while the switch's software restarts.
    unused: std::ops::Range<u8>,
    /// (slot, module) to (oper_status, error_type).
    states: HashMap<(u8, u8), (u8, u8)>,
    /// Local port to the code and the words of its troubleshooting page.
    troubles: HashMap<u16, (u16, &'static [u8])>,
    /// (device, page, bank, offset) to byte. Lower memory uses page and bank zero.
    memory: HashMap<(u8, u8, u8, u8), u8>,
    mcia_status: u8,
    /// Report an empty cage to every `MCIA` request after this many.
    mcia_limit: usize,
    operation_status: u8,
    engine: Engine,

    /// Whether this process, or another one, holds the lock between OpenXCVR processes.
    locked: bool,
    locked_elsewhere: bool,
    /// Register requests executed.
    requests: usize,
    /// Refuse this many of every `refuse.1` requests, because the switch's driver is at the
    /// register. A refusal runs nothing and leaves other bytes in the reply.
    refuse: (usize, usize),
    /// Refuse every request for this register in the same way.
    in_use: Option<u16>,
    /// A module, and a port that the switch calls its first but that is another's.
    taken: Option<(u8, u16)>,
    /// This port gets a new label, width, slot and module once its label was read.
    moves: Option<(u16, (u16, u8, u8, u8))>,
    semaphore: u32,
    /// The last access to the ASIC, and how long ago it was when the host lock was dropped.
    accessed: Instant,
    quiet: Duration,
    /// Reads of the semaphore after which a foreign owner releases it.
    foreign_release: Option<usize>,
    /// The ticket that then takes its place.
    foreign_next: u32,
    /// Another OpenXCVR ticket at every look.
    changing: bool,
    /// Another owner's ticket that reaches the hardware just ahead of the next one.
    foreign_first: Option<u32>,
    /// The hardware ignores a clear.
    stuck: bool,
    /// Leave the request in the mailbox instead of a reply.
    no_reply: bool,
    /// What the driver returns for a request it does not know.
    unknown_errno: i32,
    control: u32,
    mailbox: [u8; 256],
    done_at: Option<Instant>,
    /// Looks at the mailbox after which a request already executing finishes.
    idle_after: Option<usize>,
    /// `MCIA` requests seen: (method, device, page, bank, offset, size).
    mcia: Vec<(u8, u8, u8, u8, u8, u8)>,
    released_while_busy: bool,
    /// Another owner's ticket was cleared.
    took_over: bool,
    /// The next register access of this kind fails once.
    fail_once: Option<Access>,
}

#[derive(Clone, Copy, PartialEq)]
enum Access {
    CheckClaim,
    Release,
}

#[derive(Clone)]
struct Shared(Rc<RefCell<Fake>>);

impl Shared {
    fn new() -> Self {
        let mut ports = HashMap::new();
        for port in 241..=248 {
            ports.insert(port, (1, 1, 0, 0));
        }
        ports.insert(245, (2, 8, 0, 1));
        for module in 2..64 {
            // 1 to 237, then 249 and 253.
            let first = 4 * u16::from(module);
            let port = if module < 62 { first - 7 } else { first + 1 };
            ports.insert(port, (u16::from(module) + 1, 8, 0, module));
        }
        ports.insert(257, (65, 1, 0, 64));
        let mut states: HashMap<_, _> = (0..65).map(|module| ((0, module), (2, 0))).collect();
        states.extend([((0, 0), (3, 7)), ((0, 1), (1, 0))]);
        let mut memory = HashMap::new();
        for offset in 0..=255u8 {
            memory.insert((0x50, 0, 0, offset), offset ^ 0x5a);
            memory.insert((0x51, 0, 0, offset), offset ^ 0xa5);
            memory.insert((0x50, 0x20, 1, offset), offset.wrapping_mul(3));
            memory.insert((0x50, 0x10, 0, offset), offset.wrapping_mul(5));
        }
        let mut params = [0; 12];
        params[PARAMS_VENDOR] = VENDOR_NVIDIA;
        Self(Rc::new(RefCell::new(Fake {
            abi: ABI_MFT,
            params,
            device_id: 0xcf80,
            modules: 65,
            slots: 0,
            ports,
            unused: 0..0,
            states,
            troubles: HashMap::new(),
            memory,
            mcia_status: 0,
            mcia_limit: usize::MAX,
            operation_status: 0,
            engine: Engine::Immediate,
            locked: false,
            locked_elsewhere: false,
            requests: 0,
            refuse: (0, 1),
            in_use: None,
            taken: None,
            moves: None,
            semaphore: 0,
            accessed: Instant::now(),
            quiet: Duration::ZERO,
            foreign_release: None,
            foreign_next: 0,
            changing: false,
            foreign_first: None,
            stuck: false,
            no_reply: false,
            unknown_errno: libc::EINVAL,
            control: 0,
            mailbox: [0; 256],
            done_at: None,
            idle_after: None,
            mcia: Vec::new(),
            released_while_busy: false,
            took_over: false,
            fail_once: None,
        })))
    }

    fn set(self, change: impl FnOnce(&mut Fake)) -> Self {
        change(&mut self.0.borrow_mut());
        self
    }

    fn asic(&self) -> Result<Asic<Shared>> {
        Asic::open(self.clone(), FAST)
    }

    fn module(&self) -> Module<Shared> {
        self.open(MstTarget::Cage(1)).unwrap()
    }

    fn open(&self, target: MstTarget) -> Result<Module<Shared>> {
        Module::open(self.asic()?, target, false)
    }

    fn semaphore(&self) -> u32 {
        self.0.borrow().semaphore
    }
}

impl MstIoctl for Shared {
    fn ioctl(&mut self, request: u32, arg: &mut [u32]) -> io::Result<()> {
        let mut fake = self.0.borrow_mut();
        let result = fake.ioctl(request, arg);
        fake.accessed = Instant::now();
        result
    }

    fn try_lock(&mut self) -> io::Result<bool> {
        let mut fake = self.0.borrow_mut();
        assert!(!fake.locked, "locked twice");
        assert!(signals_blocked(), "a stop signal here would keep the lock");
        fake.locked = !fake.locked_elsewhere;
        Ok(fake.locked)
    }

    fn unlock(&mut self) {
        let mut fake = self.0.borrow_mut();
        fake.locked = false;
        fake.quiet = fake.accessed.elapsed();
    }
}

impl Fake {
    fn ioctl(&mut self, request: u32, arg: &mut [u32]) -> io::Result<()> {
        assert_eq!((request >> 16 & 0x3fff) as usize, arg.len() * 4);
        let abi = self.abi;
        if request == abi.params {
            let words = arg.len();
            arg.copy_from_slice(&self.params[..words]);
        } else if request == abi.read4 {
            arg[2] = self.read4(arg[0], arg[1])?;
        } else if request == abi.write4 {
            self.write4(arg[0], arg[1], arg[2])?;
        } else if request == abi.read_buffer || request == abi.write_buffer {
            assert_eq!((arg[0], arg[1]), (AS_ICMD, MAILBOX));
            assert_ne!(self.semaphore, 0, "mailbox touched without the semaphore");
            assert!(TURN.try_lock().is_err(), "mailbox touched out of turn");
            assert!(self.locked, "mailbox touched without the host lock");
            assert_eq!(self.control & BUSY, 0, "mailbox touched while executing");
            let length = arg[2] as usize;
            assert!(length <= 256 && length % 4 == 0);
            for (word, bytes) in arg[3..]
                .iter_mut()
                .zip(self.mailbox[..length].chunks_mut(4))
            {
                // PCIe carries the word little-endian; the firmware's stream is that word
                // in big-endian order.
                if request == abi.write_buffer {
                    bytes.copy_from_slice(&word.to_be_bytes());
                } else {
                    *word = u32::from_be_bytes(bytes.try_into().unwrap());
                }
            }
        } else {
            return Err(io::Error::from_raw_os_error(self.unknown_errno));
        }
        Ok(())
    }

    fn read4(&mut self, space: u32, offset: u32) -> io::Result<u32> {
        match (space, offset) {
            (AS_ICMD, MAILBOX_SIZE) => Ok(256),
            (AS_ICMD, CONTROL) => {
                if self.engine == Engine::Unreadable && self.control & BUSY != 0 {
                    return Err(io::Error::from_raw_os_error(libc::EIO));
                }
                if self.engine == Engine::Stalled && self.control & BUSY != 0 {
                    std::thread::sleep(FAST.completion * 2);
                    let seen = self.control;
                    self.control &= !BUSY;
                    return Ok(seen);
                }
                if self.done_at.is_some_and(|at| Instant::now() >= at) {
                    self.done_at = None;
                    self.control &= !BUSY;
                }
                match &mut self.idle_after {
                    Some(0) => {
                        self.idle_after = None;
                        self.control &= !BUSY;
                    }
                    Some(left) => *left -= 1,
                    None => {}
                }
                Ok(self.control)
            }
            (AS_SEMAPHORE, 0) => {
                if self.semaphore != 0 && self.fails(Access::CheckClaim) {
                    return Err(io::Error::from_raw_os_error(libc::EIO));
                }
                if self.changing {
                    self.semaphore = OPENXCVR_TICKET | (self.semaphore + 1) & 0xffff;
                }
                match &mut self.foreign_release {
                    Some(0) => {
                        self.semaphore = std::mem::take(&mut self.foreign_next);
                        self.foreign_release = None;
                    }
                    Some(left) => *left -= 1,
                    None => {}
                }
                Ok(self.semaphore)
            }
            _ => panic!("read of unknown space {space:#x} offset {offset:#x}"),
        }
    }

    fn fails(&mut self, access: Access) -> bool {
        let fails = self.fail_once == Some(access);
        if fails {
            self.fail_once = None;
        }
        fails
    }

    fn write4(&mut self, space: u32, offset: u32, value: u32) -> io::Result<()> {
        match (space, offset) {
            (AS_SEMAPHORE, 0) if value == 0 && self.fails(Access::Release) => {
                return Err(io::Error::from_raw_os_error(libc::EIO));
            }
            (AS_SEMAPHORE, 0) if value == 0 && self.stuck => {}
            (AS_SEMAPHORE, 0) if value == 0 => {
                self.released_while_busy |= self.control & BUSY != 0;
                self.took_over |= self.semaphore != ticket();
                self.semaphore = 0;
            }
            // The hardware keeps the first ticket.
            (AS_SEMAPHORE, 0) if self.semaphore == 0 => {
                self.semaphore = self.foreign_first.take().unwrap_or(value);
            }
            // It would ignore this one, but asking again must wait for a free semaphore.
            (AS_SEMAPHORE, 0) => panic!("ticket written over another owner's"),
            (AS_ICMD, CONTROL) => {
                assert_ne!(self.semaphore, 0, "control written without the semaphore");
                self.control = value;
                if value & BUSY != 0 {
                    assert_eq!(value >> 16, ACCESS_REGISTER);
                    self.execute();
                    match self.engine {
                        Engine::Immediate => self.control &= !BUSY,
                        Engine::Slow(time) => self.done_at = Some(Instant::now() + time),
                        Engine::Wedged | Engine::Unreadable | Engine::Stalled => {}
                    }
                }
            }
            _ => panic!("write to unknown space {space:#x} offset {offset:#x}"),
        }
        Ok(())
    }

    fn execute(&mut self) {
        self.requests += 1;
        assert_eq!(get_u32(&self.mailbox, 0), 0x0804_0000);
        let operation = get_u32(&self.mailbox, 4);
        assert_eq!(operation & 0xff, 1);
        let method = (operation >> 8 & 0x7f) as u8;
        let words = (get_u32(&self.mailbox, 16) >> 16 & 0x7ff) as usize - 1;
        assert_eq!(get_u32(&self.mailbox, 16) >> 27, 3);
        let mut payload = self.mailbox[HEADER..HEADER + words * 4].to_vec();
        let register = (operation >> 16) as u16;
        let refused = self.requests % self.refuse.1 < self.refuse.0;
        let status = if refused || self.in_use == Some(register) {
            payload.fill(0xee);
            1
        } else {
            self.register(register, method, &mut payload)
        };
        self.mailbox[2] = status;
        if !self.no_reply {
            put_u32(&mut self.mailbox, 4, operation | 1 << 15);
        }
        self.mailbox[HEADER..HEADER + words * 4].copy_from_slice(&payload);
    }

    fn register(&mut self, register: u16, method: u8, p: &mut [u8]) -> u8 {
        let port = u16::from(p[1]) | u16::from(p[2] >> 4 & 3) << 8;
        match (register, p.len()) {
            (MGIR, 160) => {
                p[2..4].copy_from_slice(&self.device_id.to_be_bytes());
                p[0x30..0x3d].copy_from_slice(b"MT_0000000919");
                for (at, value) in [(0x46, 34u16), (0x4a, 2016), (0x4e, 1050)] {
                    p[at..at + 2].copy_from_slice(&value.to_be_bytes());
                }
            }
            (MGPIR, 160) => {
                p[6] = self.slots;
                p[7] = self.modules;
            }
            (PMTDB, 64) if self.taken.is_some_and(|(module, _)| p[1] == module) => {
                p[4..6].copy_from_slice(&self.taken.unwrap().1.to_be_bytes());
            }
            (PMTDB, 64) => {
                assert_eq!(p[2], 0x11, "one port of one lane");
                let at = (p[0] & 0xf, p[1]);
                let of_module = self.ports.iter().filter(|(_, p)| (p.2, p.3) == at);
                match of_module.map(|(port, _)| *port).min() {
                    Some(port) => p[4..6].copy_from_slice(&port.to_be_bytes()),
                    None => p[3] = 2,
                }
            }
            (PLLP, 24) => {
                match self.ports.get(&port) {
                    Some((.., module)) if self.unused.contains(module) => return 7,
                    Some((label, ..)) => p[2..4].copy_from_slice(&label.to_be_bytes()),
                    None => return 7,
                }
                if let Some((_, new)) = self.moves.take_if(|(moving, _)| *moving == port) {
                    self.ports.insert(port, new);
                }
            }
            (PMLP, 64) => match self.ports.get(&port) {
                Some((_, width, slot, module)) => {
                    p[3] = *width;
                    p[6] = *slot;
                    p[7] = *module;
                }
                None => return 7,
            },
            (PDDR, 128) => {
                assert_eq!((p[4], p[5], p[6], p[7]), (0, 0, 0, 1), "page");
                assert_eq!(get_u32(p, 8), 0, "the switch's own codes");
                let Some((code, words)) = self.troubles.get(&port) else {
                    return 4;
                };
                p[14..16].copy_from_slice(&code.to_be_bytes());
                p[20..20 + words.len()].copy_from_slice(words);
                if let Some((_, new)) = self.moves.take_if(|(moving, _)| *moving == port) {
                    self.ports.insert(port, new);
                }
            }
            (PMAOS, 16) => match self.states.get(&(p[0] & 0xf, p[1])) {
                Some((oper, error)) => {
                    p[3] = *oper;
                    p[6] = *error;
                }
                None => return 4,
            },
            (MCIA, 148) => return self.mcia(method, p),
            _ => return 4,
        }
        0
    }

    fn mcia(&mut self, method: u8, p: &mut [u8]) -> u8 {
        assert_eq!(
            (p[0], p[1], p[2]),
            (0, 0, 0),
            "lock, module and slot fields"
        );
        let (device, page, bank, offset, size) = (p[4], p[5], p[9], p[7], p[11]);
        self.mcia.push((method, device, page, bank, offset, size));
        if self.operation_status != 0 {
            return self.operation_status;
        }
        p[3] = if self.mcia.len() > self.mcia_limit {
            3
        } else {
            self.mcia_status
        };
        if p[3] == 0 {
            // Like real modules: a missing bank selects bank 0, a missing page page 00h.
            let has = |page, bank| self.memory.contains_key(&(device, page, bank, 255));
            let selected = match (has(page, bank), has(page, 0)) {
                (true, _) => (page, bank),
                (false, true) => (page, 0),
                (false, false) => (0, 0),
            };
            for i in 0..size {
                if (page, bank) != (0, 0) && offset < 128 {
                    assert_eq!((method, offset + i), (Method::Get as u8, 126 + i));
                    p[16 + usize::from(i)] = [selected.1, selected.0][usize::from(i)];
                    continue;
                }
                let key = (device, selected.0, selected.1, offset + i);
                let cell = self.memory.entry(key).or_default();
                if method == Method::Set as u8 {
                    *cell = p[16 + usize::from(i)];
                } else {
                    p[16 + usize::from(i)] = *cell;
                }
            }
        }
        0
    }
}

fn signals_blocked() -> bool {
    // SAFETY: a null new set only queries; the set is valid for writes and queries.
    unsafe {
        let mut set = std::mem::zeroed();
        libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), &mut set);
        libc::sigismember(&set, libc::SIGINT) == 1 && libc::sigismember(&set, libc::SIGTSTP) == 1
    }
}

/// The transport kind and whether the write may have reached the module.
fn failure<T: std::fmt::Debug>(result: std::result::Result<T, ModuleError>) -> (ErrorKind, bool) {
    let err = result.expect_err("operation must fail");
    let inner = classify::transport_failure(&err).expect("transport error in the source chain");
    (inner.kind, inner.write_may_have_applied)
}

fn kind<T>(result: Result<T>) -> ErrorKind {
    match result {
        Ok(_) => panic!("operation must fail"),
        Err(e) => {
            assert!(!e.write_may_have_applied);
            e.kind
        }
    }
}

#[test]
fn identifies_the_switch_through_either_driver_abi() {
    for (abi, errno) in [
        (ABI_MFT, libc::EINVAL),
        (ABI_MSTFLINT, libc::EINVAL),
        (ABI_MSTFLINT, libc::ENOTTY),
    ] {
        let fake = Shared::new().set(|f| {
            f.abi = abi;
            f.unknown_errno = errno;
        });
        let asic = fake.asic().unwrap();
        assert_eq!(asic.abi, abi);
        assert_eq!(
            (asic.chip, asic.firmware.as_str(), asic.psid.as_str()),
            ("Spectrum-4", "34.2016.1050", "MT_0000000919")
        );
    }
}

#[test]
fn refuses_other_vendors_drivers_and_asics() {
    let fake = Shared::new().set(|f| f.params[PARAMS_VENDOR] = 0x8086);
    assert_eq!(kind(fake.asic()), ErrorKind::Unsupported);

    let fake = Shared::new().set(|f| f.abi.params = 0);
    assert_eq!(kind(fake.asic()), ErrorKind::Unsupported);

    // A ConnectX-6 Dx NIC answers the same mailbox.
    let fake = Shared::new().set(|f| f.device_id = 0x101d);
    assert_eq!(kind(fake.asic()), ErrorKind::Unsupported);
}

fn cages(fake: &Shared) -> Vec<MstCage> {
    let switch = fake.asic().unwrap().describe("/dev/mst/x".into()).unwrap();
    switch.cages
}

#[test]
fn describes_every_cage_with_its_state() {
    let fake = Shared::new();
    let cages = cages(&fake);
    let numbers: Vec<_> = cages.iter().map(|c| c.cage).collect();
    assert_eq!(numbers, (1..=65).collect::<Vec<_>>());
    let of = |at: usize| {
        let c = &cages[at];
        (c.slot, c.module, c.oper_status, c.error_type, c.present())
    };
    assert_eq!(of(0), (0, 0, 3, 7, true));
    assert_eq!(of(1), (0, 1, 1, 0, true));
    assert_eq!(of(64), (0, 64, 2, 0, false));
    assert!(fake.0.borrow().mcia.is_empty());
}

#[test]
fn tells_the_error_of_a_module_in_the_words_of_the_switch() {
    // What an SN5600 has there: old bytes follow the end of the text.
    const SHORTED: &[u8] = b"Shorted cable\0\0\0erved\0";
    let text = |set: &dyn Fn(&mut Fake)| {
        let fake = Shared::new().set(|f| {
            f.states.insert((0, 0), (3, 0));
            f.troubles.insert(241, (1031, SHORTED));
            // The switch has words for a healthy module and an empty cage too.
            f.troubles.insert(245, (57, b"signal not detected"));
            f.troubles.insert(1, (1024, b"Cable is unplugged"));
            set(f);
        });
        let cages = cages(&fake);
        assert!(cages.iter().skip(1).all(|c| c.error_text.is_none()));
        (cages[0].cage, cages[0].error_text.clone())
    };
    assert_eq!(text(&|_| ()), (1, Some("Shorted cable".into())));
    let full = [b'x'; 108];
    let full: &'static [u8] = Box::leak(Box::new(full));
    let whole = text(&|f| {
        f.troubles.insert(241, (1031, full));
    });
    assert_eq!(whole.1.map(|t| t.len()), Some(108));

    // The port is down by command, the cage is said to be empty, or there is no text.
    for (code, words) in [
        (1, &b"Closed by command"[..]),
        (1024, b"Cable is unplugged"),
        (1031, b""),
    ] {
        let none = text(&|f| {
            f.troubles.insert(241, (code, words));
        });
        assert_eq!(none, (1, None), "{code}");
    }
    // This firmware does not have the register.
    assert_eq!(
        text(&|f| {
            f.troubles.remove(&241);
        }),
        (1, None)
    );
    // Something else keeps the register. The list does without the text.
    assert_eq!(text(&|f| f.in_use = Some(PDDR)), (1, None));
    // The port went to the next cage, and its text with it.
    let fake = Shared::new().set(|f| {
        f.troubles.insert(241, (1031, SHORTED));
        f.moves = Some((241, (2, 1, 0, 1)));
    });
    let mut asic = fake.asic().unwrap();
    assert_eq!(asic.error_text(0, 0).unwrap(), None);
}

#[test]
fn a_failed_transfer_gives_the_error_that_the_switch_reports_for_the_module() {
    let failed = |method: Method, state| {
        let fake = Shared::new().set(|f| {
            f.states.insert((0, 0), state);
            f.troubles.insert(241, (1031, b"Shorted cable"));
            f.mcia_status = 9;
        });
        let mut module = fake.module();
        let at = Address {
            device: 0x50,
            page: 0,
            bank: 0,
            offset: 30,
        };
        module.mcia(method, at, &mut [0]).unwrap_err()
    };
    for method in [Method::Get, Method::Set] {
        let error = failed(method, (3, 0));
        assert_eq!(error.kind, ErrorKind::Nack);
        assert_eq!(error.write_may_have_applied, method == Method::Set);
        assert_eq!(
            error.detail,
            "the module's I2C bus failed (MCIA status 9); the switch says: Shorted cable"
        );
        let error = failed(method, (1, 0));
        assert_eq!(error.detail, "the module's I2C bus failed (MCIA status 9)");
    }
}

#[test]
fn a_cage_whose_number_the_switch_withholds_is_not_called_absent() {
    let fake = Shared::new().set(|f| f.unused = 0..3);
    // Cages 1 to 3 exist, and cage 99 might be one of them.
    for cage in [1, 3, 99] {
        let error = fake.open(MstTarget::Cage(cage)).err().unwrap();
        assert_eq!(error.kind, ErrorKind::Busy);
        assert!(error.detail.contains("3 of its 65 modules"), "{error:?}");
    }
    assert_eq!(kind(fake.open(MstTarget::Cage(5))), ErrorKind::Disconnected); // empty
    assert!(fake.open(MstTarget::Module { slot: 0, module: 1 }).is_ok());
    let cages = cages(&fake);
    assert_eq!((cages.len(), cages[0].cage), (65, 4));
    let last: Vec<_> = cages[62..].iter().map(|c| (c.cage, c.module)).collect();
    assert_eq!(last, [(0, 0), (0, 1), (0, 2)]);
}

#[test]
fn a_cage_whose_ports_its_neighbour_took_has_no_number() {
    // Cage 1 split eight ways, with the port that the switch still calls module 1's first.
    let fake = Shared::new().set(|f| {
        f.ports.insert(245, (1, 1, 0, 0));
        f.taken = Some((1, 245));
    });
    assert_eq!(fake.module().module, 0);
    assert_eq!(kind(fake.open(MstTarget::Cage(2))), ErrorKind::Busy);
    let cages = cages(&fake);
    assert_eq!((cages[0].cage, cages[1].cage), (1, 3));
    assert_eq!((cages[64].cage, cages[64].module), (0, 1));
}

#[test]
fn a_port_that_changes_hands_during_the_lookup_names_no_cage() {
    // Cage 7 gives a port back to cage 8 right after its number was read, while its own first
    // port has no number.
    let start = || {
        Shared::new().set(|f| {
            f.ports.retain(|_, p| p.3 != 6);
            f.ports.insert(299, (0, 8, 0, 6));
            f.ports.insert(300, (7, 1, 0, 6));
            f.taken = Some((7, 300));
            f.moves = Some((300, (8, 8, 0, 7)));
        })
    };
    assert_eq!(kind(start().open(MstTarget::Cage(7))), ErrorKind::Busy);
    let cages = cages(&start());
    let of_cage_8 = cages.iter().find(|c| c.module == 7).unwrap();
    assert_eq!(of_cage_8.cage, 0);

    // Afterwards the port names its new owner.
    let fake = start();
    kind(fake.open(MstTarget::Cage(7)));
    assert!(fake.0.borrow().moves.is_none());
    fake.0.borrow_mut().states.insert((0, 7), (1, 0));
    assert_eq!(fake.open(MstTarget::Cage(8)).unwrap().module, 7);
}

#[test]
fn a_number_on_two_line_cards_names_neither() {
    let fake = Shared::new().set(|f| {
        f.slots = 1;
        for module in 0..65 {
            let number = if module == 0 { 1 } else { 100 + module };
            f.ports.insert(300 + module, (number, 8, 1, module as u8));
        }
        f.states.extend((0..65).map(|module| ((1, module), (2, 0))));
    });
    assert_eq!(kind(fake.open(MstTarget::Cage(1))), ErrorKind::Protocol);
    assert!(fake.open(MstTarget::Cage(2)).is_ok());
    let first: Vec<_> = cages(&fake)[..2].iter().map(|c| (c.cage, c.slot)).collect();
    assert_eq!(first, [(1, 0), (1, 1)]);

    // Nor does it name one while the other has no number.
    fake.0.borrow_mut().ports.insert(300, (0, 8, 1, 0));
    assert_eq!(kind(fake.open(MstTarget::Cage(1))), ErrorKind::Busy);
}

#[test]
fn opening_a_cage_needs_few_requests() {
    let fake = Shared::new();
    fake.module();
    let requests = fake.0.borrow().requests;
    assert!(requests <= 8, "{requests} requests to open one cage");

    // A cage whose number does not follow from its module is still found.
    let fake = Shared::new().set(|f| {
        f.ports.insert(245, (70, 8, 0, 1));
    });
    let module = fake.open(MstTarget::Cage(70)).unwrap();
    assert_eq!((module.slot, module.module), (0, 1));
}

#[test]
fn out_of_range_and_empty_positions_are_absent() {
    let fake = Shared::new();
    for target in [
        MstTarget::Cage(0),
        MstTarget::Cage(66),
        MstTarget::Cage(1000),
        MstTarget::Cage(65), // unplugged
        MstTarget::Module {
            slot: 0,
            module: 65,
        },
        MstTarget::Module {
            slot: 16,
            module: 0,
        },
    ] {
        assert_eq!(
            kind(fake.open(target)),
            ErrorKind::Disconnected,
            "{target:?}"
        );
    }
    assert!(fake.0.borrow().mcia.is_empty());
    assert!(fake.open(MstTarget::Module { slot: 0, module: 1 }).is_ok());
}

#[test]
fn reads_a_banked_page_in_atomic_chunks() {
    let fake = Shared::new();
    let mut page = [0; 128];
    fake.module().read(0x50, 0x20, 1, 128, &mut page).unwrap();
    let expected: Vec<u8> = (128..=255u8).map(|o| o.wrapping_mul(3)).collect();
    assert_eq!(page[..], expected[..]);
    assert_eq!(
        fake.0.borrow().mcia,
        [
            (1, 0x50, 0x20, 1, 126, 2),
            (1, 0x50, 0x20, 1, 128, 48),
            (1, 0x50, 0x20, 1, 176, 48),
            (1, 0x50, 0x20, 1, 224, 32),
        ]
    );
    assert_eq!(fake.semaphore(), 0);
}

#[test]
fn addresses_sfp_spaces_as_flat_windows() {
    let fake = Shared::new();
    let mut module = fake.module();
    let mut base = [0; 256];
    module.read(0xa0, 0, 0, 0, &mut base).unwrap();
    assert!((0..=255u8).all(|o| base[usize::from(o)] == o ^ 0x5a));
    let mut diag = [0; 2];
    for address in [0xa2, 0x51] {
        module.read(address, 0, 0, 96, &mut diag).unwrap();
        assert_eq!(diag, [96 ^ 0xa5, 97 ^ 0xa5]);
    }
    // No request straddles the page boundary.
    assert!(fake
        .0
        .borrow()
        .mcia
        .iter()
        .all(|m| m.4 >= 128 || m.4 + m.5 <= 128));
}

#[test]
fn rejects_addresses_the_module_does_not_have() {
    let fake = Shared::new();
    let mut module = fake.module();
    let mut read = |slave, page, offset, len: usize| {
        failure(module.read(slave, page, 0, offset, &mut vec![0; len]))
    };
    assert_eq!(read(0x48, 0, 0, 1), (ErrorKind::Unsupported, false));
    assert_eq!(read(0x50, 1, 0, 1), (ErrorKind::Unsupported, false));
    assert_eq!(read(0x50, 0, 120, 9), (ErrorKind::Invalid, false));
    assert_eq!(read(0x50, 1, 250, 7), (ErrorKind::Invalid, false));
    assert!(fake.0.borrow().mcia.is_empty());
}

/// Such a module answers with page 00h or bank 0 and no error. A read would name bytes that
/// are not there, and a write would change another page or bank and then read back as correct.
#[test]
fn a_page_or_bank_the_module_lacks_is_neither_read_nor_written() {
    for (page, bank, says) in [
        (0x7f, 0, "does not have page 0x7f; it selected page 0x00"),
        (0x7f, 1, "does not have page 0x7f; it selected page 0x00"),
        (0x10, 1, "page 0x10 bank 1 cannot be selected"),
        (0, 1, "page 0x00 bank 1 cannot be selected"),
    ] {
        let fake = Shared::new();
        let before = fake.0.borrow().memory.clone();
        let mut module = fake.module();
        let mut data = [0xee; 4];
        let read = module.read(0x50, page, bank, 128, &mut data).unwrap_err();
        let inner = classify::transport_failure(&read).unwrap();
        assert_eq!(inner.kind, ErrorKind::Unsupported);
        assert!(inner.detail.contains(says), "{}", inner.detail);
        assert_eq!(data, [0xee; 4]);
        assert_eq!(
            failure(module.write(0x50, page, bank, 130, &[1])),
            (ErrorKind::Unsupported, false)
        );
        assert_eq!(fake.0.borrow().memory, before);
    }
    // An SFP's A2h address has pages but no banks: its byte 126 means something else.
    let fake = Shared::new().set(|f| {
        for offset in 128..=255 {
            f.memory.insert((0x51, 2, 0, offset), 9);
        }
    });
    let mut data = [0; 1];
    fake.module().read(0xa2, 2, 0, 200, &mut data).unwrap();
    assert_eq!(data, [9]);
    let before = fake.0.borrow().mcia.len();
    for (address, page) in [(0xa2, 2), (0x51, 0), (0xa0, 0)] {
        assert_eq!(
            failure(fake.module().read(address, page, 1, 200, &mut data)),
            (ErrorKind::Unsupported, false)
        );
    }
    assert_eq!(fake.0.borrow().mcia.len(), before);
    assert_eq!(
        failure(fake.module().read(0xa2, 3, 0, 200, &mut data)),
        (ErrorKind::Unsupported, false)
    );
}

#[test]
fn writes_exactly_the_bytes_given() {
    let fake = Shared::new();
    let mut module = fake.module();
    module.write(0x50, 0, 0, 26, &[0x40]).unwrap();
    module.write(0x50, 0x20, 1, 254, &[1, 2]).unwrap();
    let mut around = [0; 3];
    module.read(0x50, 0, 0, 25, &mut around).unwrap();
    assert_eq!(around, [25 ^ 0x5a, 0x40, 27 ^ 0x5a]);
    let fake = fake.0.borrow();
    assert_eq!(fake.mcia[0], (2, 0x50, 0, 0, 26, 1));
    assert_eq!(fake.mcia[1], (1, 0x50, 0x20, 1, 126, 2));
    assert_eq!(fake.mcia[2], (2, 0x50, 0x20, 1, 254, 2));
    assert_eq!(fake.mcia.len(), 4);
    assert_eq!(fake.memory[&(0x50, 0x20, 1, 253)], 253u8.wrapping_mul(3));
}

#[test]
fn refuses_page_selection_and_read_only_writes_before_any_request() {
    let fake = Shared::new();
    let mut module = fake.module();
    let denied = (ErrorKind::PermissionDenied, false);
    assert_eq!(failure(module.write(0x50, 0, 0, 126, &[0])), denied);
    assert_eq!(failure(module.write(0x50, 0, 0, 127, &[0])), denied);
    assert_eq!(failure(module.write(0x50, 0, 0, 122, &[0; 5])), denied);
    assert_eq!(failure(module.write(0xa2, 0, 0, 127, &[0])), denied);
    module.read_only = true;
    assert_eq!(failure(module.write(0x50, 0, 0, 26, &[0])), denied);
    assert!(fake.0.borrow().mcia.is_empty());

    module.read_only = false;
    module.write(0x50, 0, 0, 122, &[0; 4]).unwrap();
    module.write(0xa2, 0, 0, 126, &[0]).unwrap();
}

#[test]
fn module_statuses_name_the_condition_and_whether_a_write_may_have_landed() {
    for (status, kind, uncertain) in [
        (1, ErrorKind::Nack, true),
        (2, ErrorKind::Unsupported, false),
        (3, ErrorKind::Io, false),
        (9, ErrorKind::Nack, true),
        (16, ErrorKind::PermissionDenied, false),
        (77, ErrorKind::Io, true),
    ] {
        let fake = Shared::new().set(|f| f.mcia_status = status);
        let mut module = fake.module();
        assert_eq!(
            failure(module.write(0x50, 0, 0, 26, &[0])),
            (kind, uncertain)
        );
        assert_eq!(failure(module.probe()), (kind, false));
        assert_eq!(fake.semaphore(), 0);
    }
}

#[test]
fn only_an_unplugged_cage_is_called_empty() {
    // For minutes after a start or a reset the switch answers for a module that it is still
    // initializing as if the cage were empty.
    for (state, kind, says) in [
        ((2, 0), ErrorKind::Disconnected, "the cage is empty"),
        ((0, 0), ErrorKind::Busy, "still initializing"),
        ((1, 0), ErrorKind::Io, "does not reach"),
        ((3, 7), ErrorKind::Io, "does not reach"),
        ((5, 0), ErrorKind::Io, "does not reach"),
    ] {
        let fake = Shared::new();
        let mut module = fake.module();
        fake.clone().set(|f| {
            f.states.insert((0, 0), state);
            f.mcia_status = 3;
        });
        for result in [
            module.read(0x50, 0, 0, 0, &mut [0]),
            module.write(0x50, 0, 0, 26, &[0]),
        ] {
            let error = result.unwrap_err();
            let inner = classify::transport_failure(&error).unwrap();
            assert_eq!((inner.kind, inner.write_may_have_applied), (kind, false));
            assert!(inner.detail.contains(says), "{}", inner.detail);
        }
    }

    // A question about the state that fails does not take the place of the first answer: as
    // `Unsupported` it would pass for a bank that the module does not have.
    let fake = Shared::new();
    let mut module = fake.module();
    fake.clone().set(|f| {
        f.states.remove(&(0, 0));
        f.mcia_status = 3;
    });
    let result = module.read(0x50, 0, 0, 0, &mut [0]);
    assert_eq!(failure(result), (ErrorKind::Io, false));
}

#[test]
fn rejected_operations_did_not_write_but_internal_failures_may_have() {
    for (status, kind, uncertain) in [
        (1, ErrorKind::Busy, false),
        (7, ErrorKind::Io, false),
        (0x70, ErrorKind::Io, true),
    ] {
        let fake = Shared::new().set(|f| f.operation_status = status);
        let result = fake.module().write(0x50, 0, 0, 26, &[0]);
        assert_eq!(failure(result), (kind, uncertain));
    }
}

#[test]
fn a_register_that_the_switch_is_using_is_asked_again() {
    // Refusals can meet any request, the ones that find the cage among them.
    let fake = Shared::new();
    let cages = fake.asic().unwrap().describe(PathBuf::new()).unwrap().cages;
    let fake = fake.set(|f| f.refuse = (3, 4));
    let asic = fake.asic().unwrap();
    assert_eq!(asic.describe(PathBuf::new()).unwrap().cages, cages);
    let mut module = fake.module();
    let mut seen = [0; 100];
    module.read(0x50, 0, 0, 0, &mut seen).unwrap();
    let expected: Vec<u8> = (0..100)
        .map(|i| {
            fake.0
                .borrow()
                .memory
                .get(&(0x50, 0, 0, i))
                .copied()
                .unwrap_or(0)
        })
        .collect();
    assert_eq!(seen[..], expected);

    // A refused write did not run, so it is sent again, and runs once.
    fake.0.borrow_mut().mcia.clear();
    module.write(0x50, 0, 0, 26, &[0x5a]).unwrap();
    assert_eq!(fake.0.borrow().mcia, [(2, 0x50, 0, 0, 26, 1)]);
    assert_eq!(fake.0.borrow().memory[&(0x50, 0, 0, 26)], 0x5a);
}

#[test]
fn slow_turns_do_not_use_up_the_attempts() {
    // As when many processes wait for the mailbox: few attempts fit into the time limit.
    let fake = Shared::new();
    let mut module = fake.module();
    fake.0.borrow_mut().engine = Engine::Slow(FAST.completion / 2);
    fake.0.borrow_mut().requests = 0;
    fake.0.borrow_mut().refuse = (15, 1_000);
    module.read(0x50, 0, 0, 0, &mut [0]).unwrap();
}

#[test]
fn a_register_that_stays_in_use_is_busy_and_not_an_unused_port() {
    let fake = Shared::new();
    let mut module = fake.module();
    let mut asic = fake.asic().unwrap();
    fake.0.borrow_mut().in_use = Some(PLLP);
    let start = Instant::now();
    assert_eq!(kind(asic.cage_number(0, 0)), ErrorKind::Busy);
    fake.0.borrow_mut().refuse = (1, 1);
    assert!(start.elapsed() >= FAST.refusal);
    let result = module.write(0x50, 0, 0, 26, &[0]);
    assert_eq!(failure(result), (ErrorKind::Busy, false));
    assert_eq!(fake.semaphore(), 0);
}

#[test]
fn a_partly_written_transfer_is_uncertain_and_says_how_far_it_got() {
    let fake = Shared::new().set(|f| f.mcia_limit = 2);
    let err = fake
        .module()
        .write(0x50, 0x20, 1, 128, &[7; 100])
        .unwrap_err();
    let inner = classify::transport_failure(&err).unwrap();
    assert!(inner.write_may_have_applied && !inner.is_retryable());
    assert!(inner.detail.contains("first 48 of 100"), "{}", inner.detail);
    assert_eq!(fake.0.borrow().mcia.len(), 3, "no chunk is replayed");

    // The failed page check came before the write, so nothing was written.
    let fake = Shared::new().set(|f| f.mcia_limit = 0);
    let result = fake.module().write(0x50, 0x20, 1, 128, &[7; 100]);
    assert_eq!(failure(result), (ErrorKind::Io, false));
}

#[test]
fn a_failed_read_leaves_the_buffer_alone() {
    let fake = Shared::new().set(|f| f.mcia_limit = 2);
    let mut page = [0xee; 128];
    assert!(fake.module().read(0x50, 0x20, 1, 128, &mut page).is_err());
    assert_eq!(page, [0xee; 128]);
}

#[test]
fn waits_for_another_owner_and_never_clears_its_ticket() {
    let fake = Shared::new();
    let mut module = fake.module();
    fake.clone().set(|f| {
        f.semaphore = 0x1234;
        f.foreign_release = Some(5);
    });
    module.probe().unwrap();
    assert_eq!(fake.semaphore(), 0);

    fake.clone().set(|f| f.semaphore = 0x1234);
    let err = module.write(0x50, 0, 0, 26, &[0]).unwrap_err();
    assert!(!signals_blocked());
    assert_eq!(
        classify::transport_failure(&err).unwrap().kind,
        ErrorKind::Busy
    );
    assert!(classify::is_retryable(&err));
    assert!(err.to_string().contains("0x00001234"), "{err}");
    assert_eq!(fake.semaphore(), 0x1234);
}

#[test]
fn leaves_the_mailbox_alone_after_a_request_for_tools_that_only_try_now_and_then() {
    let fake = Shared::new();
    let mut module = fake.module();
    let held = FAST.completion / 2;
    fake.0.borrow_mut().engine = Engine::Slow(held);
    let start = Instant::now();
    module.read(0x50, 0, 0, 0, &mut [0]).unwrap();
    let quiet = fake.0.borrow().quiet;
    assert_eq!(fake.semaphore(), 0);
    assert!(quiet >= held / HELD_PER_FREE, "{quiet:?} after {held:?}");
    assert!(start.elapsed() >= held + quiet);

    // Not for as long after a request that overran.
    fake.0.borrow_mut().engine = Engine::Slow(LATE);
    module.read(0x50, 0, 0, 0, &mut [0]).unwrap_err();
    let quiet = fake.0.borrow().quiet;
    assert_eq!(fake.semaphore(), 0);
    assert!(
        (FAST.pause..LATE / HELD_PER_FREE).contains(&quiet),
        "{quiet:?}"
    );

    // And not while the mailbox is still locked, when nobody else could use it.
    fake.0.borrow_mut().engine = Engine::Wedged;
    module.read(0x50, 0, 0, 0, &mut [0]).unwrap_err();
    let quiet = fake.0.borrow().quiet;
    assert_ne!(fake.semaphore(), 0);
    assert!(quiet < FAST.pause, "{quiet:?}");
}

#[test]
fn waits_for_other_openxcvr_processes_before_touching_the_asic() {
    let fake = Shared::new();
    let mut module = fake.module();
    let before = fake.0.borrow().requests;
    fake.clone().set(|f| f.locked_elsewhere = true);
    assert_eq!(
        failure(module.write(0x50, 0, 0, 26, &[0])),
        (ErrorKind::Busy, false)
    );
    assert_eq!(fake.0.borrow().requests, before);
    assert_eq!(fake.semaphore(), 0);

    fake.clone().set(|f| f.locked_elsewhere = false);
    module.probe().unwrap();
    assert!(!fake.0.borrow().locked);
}

#[test]
fn a_ticket_left_by_a_killed_openxcvr_process_is_cleared() {
    let dead = OPENXCVR_TICKET | 0x1234;
    let fake = Shared::new();
    let mut module = fake.module();
    fake.clone().set(|f| f.semaphore = dead);
    module.probe().unwrap();
    assert_eq!(fake.semaphore(), 0);

    // Killed after submitting: the request finishes, then the mailbox is free.
    fake.clone().set(|f| {
        f.semaphore = dead;
        f.control |= BUSY;
        f.idle_after = Some(0);
    });
    module.probe().unwrap();
    assert_eq!(fake.semaphore(), 0);
    assert!(!fake.0.borrow().released_while_busy);

    // Its owner died only after this process had begun to wait for another tool.
    fake.clone().set(|f| {
        f.semaphore = 0x1234;
        f.foreign_release = Some(20);
        f.foreign_next = dead;
    });
    module.probe().unwrap();
    assert_eq!(fake.semaphore(), 0);

    // One that cannot be cleared is reported, not cleared for ever.
    fake.clone().set(|f| {
        f.semaphore = dead;
        f.stuck = true;
    });
    assert_eq!(failure(module.probe()), (ErrorKind::Busy, false));
    fake.clone().set(|f| f.stuck = false);

    // While its request is still executing, the ticket stays.
    fake.clone().set(|f| {
        f.semaphore = dead;
        f.control |= BUSY;
    });
    assert_eq!(failure(module.probe()), (ErrorKind::Busy, false));
    assert_eq!(fake.semaphore(), dead);
}

#[test]
fn a_live_ticket_is_not_taken_for_a_dead_one() {
    // An OpenXCVR ticket that goes away by itself is waited for, not cleared.
    let fake = Shared::new();
    let mut module = fake.module();
    fake.clone().set(|f| {
        f.semaphore = OPENXCVR_TICKET | 0x1234;
        f.foreign_release = Some(5);
    });
    module.probe().unwrap();
    assert!(!fake.0.borrow().took_over);

    // Nor are owners that keep changing, and waiting for them ends.
    fake.clone().set(|f| f.changing = true);
    assert_eq!(failure(module.probe()), (ErrorKind::Busy, false));
    assert!(!fake.0.borrow().took_over);
}

#[test]
fn losing_the_race_for_the_mailbox_waits_instead_of_using_it() {
    let fake = Shared::new();
    let mut module = fake.module();
    fake.clone().set(|f| f.foreign_first = Some(0x1234));
    assert_eq!(
        failure(module.write(0x50, 0, 0, 26, &[0])),
        (ErrorKind::Busy, false)
    );
    assert!(fake.0.borrow().mcia.is_empty());
    assert_eq!(fake.semaphore(), 0x1234);
}

#[test]
fn a_mailbox_without_our_reply_is_a_protocol_error() {
    let fake = Shared::new();
    let mut module = fake.module();
    fake.clone().set(|f| f.no_reply = true);
    assert_eq!(failure(module.probe()), (ErrorKind::Protocol, false));
    assert_eq!(
        failure(module.write(0x50, 0, 0, 26, &[0])),
        (ErrorKind::Protocol, true)
    );
}

#[test]
fn a_late_completion_releases_the_mailbox_but_leaves_the_write_uncertain() {
    let fake = Shared::new();
    let mut module = fake.module();
    fake.clone().set(|f| f.engine = Engine::Slow(LATE));
    assert_eq!(
        failure(module.write(0x50, 0, 0, 26, &[0])),
        (ErrorKind::Timeout, true)
    );
    assert_eq!(fake.semaphore(), 0);
    assert!(!fake.0.borrow().released_while_busy);
    assert_eq!(failure(module.probe()), (ErrorKind::Timeout, false));

    fake.clone().set(|f| f.engine = Engine::Immediate);
    module.probe().unwrap();
}

#[test]
fn a_stall_of_this_process_is_not_a_timeout_of_the_asic() {
    let fake = Shared::new();
    let mut module = fake.module();
    fake.clone().set(|f| f.engine = Engine::Stalled);
    module.write(0x50, 0, 0, 26, &[0]).unwrap();
}

#[test]
fn a_mailbox_that_cannot_be_shown_idle_stays_locked() {
    for (engine, kind) in [
        (Engine::Wedged, ErrorKind::Timeout),
        (Engine::Unreadable, ErrorKind::Io),
    ] {
        let fake = Shared::new();
        let mut module = fake.module();
        fake.clone().set(|f| f.engine = engine);
        assert_eq!(failure(module.write(0x50, 0, 0, 26, &[0])), (kind, true));
        assert_eq!(fake.semaphore(), ticket());
        assert!(!fake.0.borrow().released_while_busy);
    }
}

#[test]
fn a_mailbox_already_executing_is_left_alone_until_idle() {
    let fake = Shared::new();
    let mut module = fake.module();
    fake.clone().set(|f| {
        f.control |= BUSY;
        f.idle_after = Some(5);
    });
    // Nothing was submitted, so a refused write is certain not to have happened.
    assert_eq!(
        failure(module.write(0x50, 0, 0, 26, &[0])),
        (ErrorKind::Busy, false)
    );
    assert!(fake.0.borrow().mcia.is_empty());
    assert_eq!(fake.semaphore(), 0);
    assert!(!fake.0.borrow().released_while_busy);
    module.probe().unwrap();
}

#[test]
fn signals_are_blocked_only_while_the_mailbox_is_held() {
    let fake = Shared::new();
    let mut asic = fake.asic().unwrap();
    assert!(!signals_blocked());
    let held = Held::acquire(&mut asic).unwrap();
    assert!(signals_blocked());
    drop(held);
    assert!(!signals_blocked());
}

#[test]
fn one_failed_register_access_does_not_strand_the_ticket() {
    for (access, succeeds) in [(Access::CheckClaim, false), (Access::Release, true)] {
        let fake = Shared::new();
        let mut module = fake.module();
        fake.clone().set(|f| f.fail_once = Some(access));
        assert_eq!(module.write(0x50, 0, 0, 26, &[0]).is_ok(), succeeds);
        assert!(fake.0.borrow().fail_once.is_none());
        assert_eq!(fake.semaphore(), 0);
        module.probe().unwrap();
    }
}

#[test]
fn chooses_the_device_only_when_there_is_one() {
    let dir = std::env::temp_dir().join(format!("openxcvr-mst-{}", std::process::id()));
    let auto = || node_path(None, &dir);
    assert_eq!(kind(auto()), ErrorKind::Disconnected);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("mt53120_pci_cr0"), b"").unwrap();
    assert_eq!(kind(auto()), ErrorKind::Disconnected);
    let only = dir.join("mt53120_pciconf0");
    fs::write(&only, b"").unwrap();
    assert_eq!(auto().unwrap(), only);
    fs::write(dir.join("mt4125_pciconf1"), b"").unwrap();
    let several = auto().unwrap_err();
    assert_eq!(several.kind, ErrorKind::Invalid);
    assert!(several.detail.contains("mt4125_pciconf1, "), "{several}");

    let named = |name: &str| node_path(Some(&dir.join(name)), &dir);
    assert_eq!(named("mt53120_pciconf0").unwrap(), only);
    assert_eq!(kind(named("mt53120_pci_cr0")), ErrorKind::PermissionDenied);
    assert_eq!(kind(named("null")), ErrorKind::Invalid);
    let elsewhere = node_path(Some(Path::new("/tmp/mt53120_pciconf0")), &dir);
    assert_eq!(kind(elsewhere), ErrorKind::Invalid);
    // The right name on something that is not a device goes no further.
    assert_eq!(kind(Node::open(&only)), ErrorKind::Invalid);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_host_lock_excludes_other_opens_and_ends_with_its_owner() {
    let path = std::env::temp_dir().join(format!("openxcvr-mst-host-{}", std::process::id()));
    fs::write(&path, b"").unwrap();
    let open = || Node(File::options().read(true).write(true).open(&path).unwrap());
    let (mut first, mut second) = (open(), open());
    assert!(first.try_lock().unwrap());
    assert!(!second.try_lock().unwrap());
    first.unlock();
    assert!(second.try_lock().unwrap());
    assert!(!first.try_lock().unwrap());
    drop(second);
    assert!(first.try_lock().unwrap());
    fs::remove_file(&path).unwrap();
}

#[test]
fn module_locks_exclude_the_same_module_only() {
    let _guard = crate::test_guard();
    let path = std::env::temp_dir().join(format!("openxcvr-mst-lock-{}", std::process::id()));
    fs::write(&path, b"").unwrap();
    let open = || Node(File::options().read(true).write(true).open(&path).unwrap());
    let (first, second) = (open(), open());
    first.lock_module(0, 1).unwrap();
    let busy = second.lock_module(0, 1).unwrap_err();
    assert_eq!(busy.kind, ErrorKind::Busy);
    assert!(busy.detail.contains("another OpenXCVR process"), "{busy}");
    second.lock_module(1, 1).unwrap();
    second.lock_module(0, 2).unwrap();
    drop(first);
    second.lock_module(0, 1).unwrap();
    fs::remove_file(&path).unwrap();
}
