use super::*;
use crate::{
    core::transport::{BufTransport, Transport},
    xcvr::{json, open_transport, Concept, FieldData, FieldLocation, Page, ReadRequest},
    ModuleError,
};
use openxcvr_core::Rev;
use std::{
    cell::{Cell, RefCell},
    fs,
    os::unix::fs::symlink,
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};

const ID: u8 = 0x19; // OSFP
const REV: u8 = 0x40; // CMIS 4.0
const STAMP: Stamp = (0x1234_5678_9abc_def0, 0x9876_5432_10fe_dcba, 0x1234_abcd);
const NUMBER: (u32, u32) = (10, 127);
const PORT: u32 = 27;
const OPTIONS: OpenOptions = OpenOptions {
    assume_nearest_revision: false,
    acknowledge_startup_interrupt: false,
};

fn image() -> Vec<u8> {
    let mut image = vec![0; 32896];
    let stem = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/cmis/fboss-cmis-4-0-osfp-2x400g-dr4"
    );
    image[..128].copy_from_slice(&fs::read(format!("{stem}.lower.bin")).unwrap());
    image[128..256].copy_from_slice(&fs::read(format!("{stem}.page-00h.bin")).unwrap());
    assert_eq!(&image[..2], &[ID, REV]);
    image
}

struct Sysfs(PathBuf);
impl Sysfs {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Self(std::env::temp_dir().join(format!(
            "openxcvr-qualified-kmod-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )));
        fs::create_dir(&root.0).unwrap();
        fs::create_dir_all(root.0.join("class/xcvr")).unwrap();
        fs::create_dir_all(root.port().join("xcvr27")).unwrap();
        fs::write(root.port().join("xcvr27/dev"), b"10:127\n").unwrap();
        symlink(root.port(), root.class_port()).unwrap();
        root
    }
    fn port(&self) -> PathBuf {
        self.0.join("port-object")
    }
    fn class_port(&self) -> PathBuf {
        self.0.join("class/xcvr/xcvr27")
    }
    fn eeprom(&self) -> PathBuf {
        self.port().join("eeprom")
    }
    fn open(&self, device: impl FnOnce(&Path) -> io::Result<RevisionDevice>) -> Xcvr {
        open_at(&self.0, PORT, OPTIONS, device).unwrap()
    }
    fn device(
        &self,
        number: (u32, u32),
        script: impl FnMut(&mut RevisionIoctl) -> io::Result<()> + 'static,
    ) -> impl FnOnce(&Path) -> io::Result<RevisionDevice> {
        // Script the device open/fstat and ioctl, not sysfs routing, EEPROM
        // acquisition, the planner, or decoding. Opening a host device is
        // deliberately not part of these tests.
        let node = self.port().join("xcvr27/dev");
        move |path| {
            assert_eq!(path, Path::new("/dev/xcvr27"));
            let file = File::open(node)?;
            let fd = file.as_raw_fd();
            let mut script = script;
            Ok(RevisionDevice {
                file,
                number,
                script: Some(Box::new(move |file, cmd, arg| {
                    assert_eq!(file.as_raw_fd(), fd);
                    assert_eq!(cmd as u32, 0xc020_5813);
                    script(arg)
                })),
            })
        }
    }
}
impl Drop for Sysfs {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn read_arg(stamp: Stamp) -> RevisionIoctl {
    RevisionIoctl {
        binding_epoch: stamp.0,
        serial_generation: stamp.1,
        presence_generation: stamp.2,
        op: READ,
        ..Default::default()
    }
}
fn query_reply(arg: &mut RevisionIoctl, stamp: Stamp) {
    assert_eq!(*arg, RevisionIoctl::default());
    (
        arg.binding_epoch,
        arg.serial_generation,
        arg.presence_generation,
    ) = stamp;
}

// Direct assertions that an underneath call never drives the EEPROM route
// after the real EEPROM constructor has completed.
struct NoEepromIo;
impl Transport for NoEepromIo {
    fn read(&mut self, _: u8, _: u8, _: u8, _: u8, _: &mut [u8]) -> Result<(), ModuleError> {
        panic!("unexpected EEPROM fallback")
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("unexpected write")
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("unexpected probe")
    }
}
fn forbid_eeprom_io(handle: &mut Xcvr) {
    assert!(matches!(
        handle.source,
        Some(super::super::handle::Source::Device(_))
    ));
    handle.source = Some(super::super::handle::Source::Device(Box::new(NoEepromIo)));
}

#[test]
fn one_named_read_uses_the_same_fd_and_the_shared_plan_and_decoder() {
    let fs = Sysfs::new();
    let image = image();
    let trace = Rc::new(RefCell::new(Vec::new()));
    let eeprom = fs.eeprom();
    let class = fs.class_port();
    let replacement = fs.0.join("replacement");
    std::fs::create_dir(&replacement).unwrap();
    let mut changed_image = image.clone();
    changed_image[1] = 0x53;
    std::fs::write(replacement.join("eeprom"), &changed_image).unwrap();
    let mut xcvr = fs.open(fs.device(NUMBER, {
        let bytes = image.clone();
        let trace = Rc::clone(&trace);
        move |arg| {
            let mut trace = trace.borrow_mut();
            trace.push(arg.op);
            match trace.as_slice() {
                [QUERY] => {
                    // The original eeprom appears only at the first query. A
                    // later lookup through the class name would open a different port.
                    std::fs::write(&eeprom, &bytes).unwrap();
                    std::fs::remove_file(&class).unwrap();
                    symlink(&replacement, &class).unwrap();
                    query_reply(arg, STAMP);
                }
                [QUERY, QUERY] => {
                    // The EEPROM open-time reads must already have happened.
                    std::fs::write(&eeprom, &[] as &[u8]).unwrap();
                    query_reply(arg, STAMP);
                }
                [QUERY, QUERY, READ] => {
                    assert_eq!(*arg, read_arg(STAMP));
                    arg.revision = REV;
                }
                _ => panic!("unexpected ioctl request: {arg:?}"),
            }
            Ok(())
        }
    }));
    assert_eq!(*trace.borrow(), [QUERY, QUERY]);
    assert_eq!(xcvr.standard().decoded_revision, Rev::CMIS_4_0);
    assert_eq!(xcvr.standard().reported_revision, REV);
    assert!(!xcvr.standard().assumed);
    forbid_eeprom_io(&mut xcvr);
    let e = ErrorKind::InvalidRequest;
    assert_eq!(xcvr.field("temp_mon_value", None).unwrap_err().kind(), e);
    assert_eq!(xcvr.field("cmis_revision", Some(1)).unwrap_err().kind(), e);
    assert_eq!(
        xcvr.field_clearing("cmis_revision", None)
            .unwrap_err()
            .kind(),
        e
    );
    assert_eq!(xcvr.raw_page(0, Page::Lower).unwrap_err().kind(), e);
    assert_eq!(
        xcvr.raw_page_clearing(0, Page::Lower).unwrap_err().kind(),
        e
    );
    assert_eq!(xcvr.family_pages().unwrap_err().kind(), e);
    assert_eq!(xcvr.family_pages_clearing().unwrap_err().kind(), e);
    assert_eq!(xcvr.family().err().unwrap().kind(), e);
    assert_eq!(*trace.borrow(), [QUERY, QUERY]);

    let reading = xcvr.field("cmis_revision", None).unwrap();
    assert_eq!(*trace.borrow(), [QUERY, QUERY, READ]);
    assert_eq!(reading.value, FieldData::Raw(64));
    assert_eq!(reading.raw, [REV]);
    assert_eq!(reading.standard, xcvr.standard());
    assert_eq!(reading.name, "cmis_revision");
    assert_eq!(reading.lane, None);
    assert_eq!(reading.unit, None);
    assert_eq!(
        reading.location,
        FieldLocation {
            page_id: "CmisLowerMemory",
            page: Page::Lower,
            bank: 0,
            offset: 1,
            len: 1,
            bit_offset: 0,
            bit_width: 8,
        }
    );
    let mut caller = open_transport(BufTransport::from_slice(&image), OPTIONS).unwrap();
    assert_eq!(reading, caller.field("cmis_revision", None).unwrap());
    let mut step = xcvr.begin_field("cmis_revision", None).unwrap();
    assert_eq!(
        step.next_read().unwrap(),
        Some(ReadRequest {
            slave_addr: 0x50,
            page: 0,
            bank: 0,
            offset: 1,
            len: 1,
        })
    );
    step.supply(&[REV]).unwrap();
    assert_eq!(step.next_read().unwrap(), None);
    assert_eq!(
        step.finish_json().unwrap().unwrap(),
        json::field(&reading).unwrap()
    );
}

#[test]
fn unavailable_or_inconsistent_companion_preserves_legacy_queries() {
    let fs = Sysfs::new();
    fs::write(fs.eeprom(), image()).unwrap();
    let mut plain_eeprom = open::open_eeprom(fs.eeprom(), OPTIONS).unwrap();
    let expected = plain_eeprom.identity().unwrap();
    forbid_eeprom_io(&mut plain_eeprom);
    assert_eq!(
        plain_eeprom
            .field("cmis_revision", None)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidRequest
    );
    let legacy = |mut h: Xcvr| {
        assert!(h.kmod_revision.is_none());
        assert_eq!(h.identity().unwrap(), expected);
        h.get(Concept::VendorName).unwrap();
        h.supports(Concept::VendorName).unwrap();
        h.capabilities().unwrap();
        forbid_eeprom_io(&mut h);
        assert_eq!(
            h.field("cmis_revision", None).unwrap_err().kind(),
            ErrorKind::InvalidRequest
        );
    };
    for errno in [libc::ENOENT, libc::EACCES] {
        legacy(fs.open(|_| Err(io::Error::from_raw_os_error(errno))));
    }
    legacy(fs.open(|_| RevisionDevice::open(&fs.eeprom()))); // not a char device
    legacy(fs.open(fs.device((10, 128), |_| {
        panic!("wrong misc minor must not reach ioctl")
    })));
    for errno in [libc::ENOTTY, libc::EOPNOTSUPP] {
        let queries = Rc::new(Cell::new(0));
        legacy(fs.open(fs.device(NUMBER, {
            let queries = Rc::clone(&queries);
            move |arg| {
                assert_eq!(*arg, RevisionIoctl::default());
                queries.set(queries.get() + 1);
                Err(io::Error::from_raw_os_error(errno))
            }
        })));
        assert_eq!(queries.get(), 1, "no retry of an unavailable query");
    }
    legacy(fs.open(fs.device(NUMBER, |arg| {
        query_reply(arg, STAMP);
        arg.reserved[1] = 1;
        Ok(())
    })));
    for second in [
        (STAMP.0 ^ 1, STAMP.1, STAMP.2),
        (STAMP.0, STAMP.1 ^ 1, STAMP.2),
        (STAMP.0, STAMP.1, STAMP.2 ^ 1),
    ] {
        let mut replies = [STAMP, second].into_iter();
        legacy(fs.open(fs.device(NUMBER, move |arg| {
            query_reply(arg, replies.next().expect("no refresh or retry"));
            Ok(())
        })));
    }
    // A matching number found through an alias is not a child of this port.
    let child = fs.port().join("xcvr27");
    let external = fs.0.join("other-port-child");
    std::fs::rename(&child, &external).unwrap();
    symlink(&external, &child).unwrap();
    legacy(fs.open(fs.device(NUMBER, |_| {
        panic!("aliased misc child must not reach ioctl")
    })));

    let err = open_at(&fs.0, 28, OPTIONS, |_| panic!("missing port"))
        .err()
        .unwrap();
    assert_eq!(err.kind(), ErrorKind::Transport);
    assert!(err.message().contains("port 28"));
    assert_eq!(
        err.subject(),
        fs.0.join("class/xcvr/xcvr28/eeprom").to_str()
    );
}

#[test]
fn assumed_revision_does_not_arm_even_with_a_successful_first_query() {
    let fs = Sysfs::new();
    let mut image = image();
    image[1] = 0x5f;
    fs::write(fs.eeprom(), image).unwrap();
    let mut first = true;
    let mut handle = open_at(
        &fs.0,
        PORT,
        OPTIONS.with_assume_nearest_revision(true),
        fs.device(NUMBER, move |arg| {
            assert!(
                std::mem::take(&mut first),
                "no second query for an assumed revision"
            );
            query_reply(arg, STAMP);
            Ok(())
        }),
    )
    .unwrap();
    assert!(handle.standard().assumed);
    assert!(handle.kmod_revision.is_none());
    assert_eq!(
        handle.field("cmis_revision", None).unwrap_err().kind(),
        ErrorKind::InvalidRequest
    );
}

#[test]
fn stale_denied_or_inconsistent_read_discards_and_disarms_without_fallback() {
    let fs = Sysfs::new();
    fs::write(fs.eeprom(), image()).unwrap();
    for (kind, reply) in [
        (ErrorKind::Transport, Some(libc::ESTALE)),
        (ErrorKind::Transport, Some(libc::ENODEV)),
        (ErrorKind::InvalidRequest, Some(libc::EACCES)),
        (ErrorKind::Transport, None), // changed serial generation on success
        (ErrorKind::InvalidData, None), // byte differs from opened standard
    ] {
        let mut count = 0;
        let mut handle = fs.open(fs.device(NUMBER, move |arg| {
            count += 1;
            match count {
                1 | 2 => query_reply(arg, STAMP),
                3 => {
                    assert_eq!(*arg, read_arg(STAMP));
                    arg.revision = REV;
                    if let Some(errno) = reply {
                        return Err(io::Error::from_raw_os_error(errno));
                    }
                    if kind == ErrorKind::InvalidData {
                        arg.revision = 0x53;
                    } else {
                        arg.serial_generation ^= 1;
                    }
                }
                _ => panic!("no retry, refresh, or replacement read"),
            }
            Ok(())
        }));
        assert!(handle.kmod_revision.is_some());
        forbid_eeprom_io(&mut handle);
        assert_eq!(
            handle.field("cmis_revision", None).unwrap_err().kind(),
            kind
        );
        assert!(handle.kmod_revision.is_none());
        assert_eq!(
            handle.field("cmis_revision", None).unwrap_err().kind(),
            ErrorKind::InvalidRequest
        );
    }
}

#[test]
fn zero_stamp_is_valid_and_hardware_fault_is_not_policy_denial() {
    let fs = Sysfs::new();
    fs::write(fs.eeprom(), image()).unwrap();
    let mut count = 0;
    let mut handle = fs.open(fs.device(NUMBER, move |arg| {
        count += 1;
        match count {
            1 | 2 => query_reply(arg, (0, 0, 0)),
            3 => {
                assert_eq!(*arg, read_arg((0, 0, 0)));
                return Err(io::Error::from_raw_os_error(libc::EIO));
            }
            4 => {
                assert_eq!(*arg, read_arg((0, 0, 0)));
                arg.revision = REV;
            }
            _ => panic!("unexpected ioctl"),
        }
        Ok(())
    }));
    forbid_eeprom_io(&mut handle);
    assert_eq!(
        handle.field("cmis_revision", None).unwrap_err().kind(),
        ErrorKind::Transport
    );
    // A separate caller-issued operation, not an automatic retry of the fault.
    assert_eq!(
        handle.field("cmis_revision", None).unwrap().value,
        FieldData::Raw(64)
    );
}
