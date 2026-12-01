#![cfg(all(target_os = "linux", feature = "linux-i2c"))]

use openxcvr_core::error::ModuleError;
use openxcvr_core::transport::{ReadOnlyTransport, Transport, I2C_ADDR_MODULE};
use openxcvr_transports::bus::Address7;
use openxcvr_transports::i2cdev::{
    page_select_hold, I2cDevBus, SimulatedI2cDev, SimulatedRead, PAGE_SELECT_HOLD, TBUF_STANDARD,
    WRITE_CYCLE_POLL, WRITE_CYCLE_TIMEOUT,
};
use openxcvr_transports::paged::{Layout, Memory, Timing};
use openxcvr_transports::{Error, ErrorKind};
use std::error::Error as _;
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn timing() -> Timing {
    Timing {
        write_block: 1,
        write_settle: Duration::ZERO,
        select_settle: Duration::ZERO,
        timeout: Duration::from_secs(1),
    }
}

#[test]
fn read_only_sff8472_probes_and_routes_legacy_addresses() {
    let (bus, log) = SimulatedI2cDev::new(vec![0x03, 0xa5]);
    let memory = Memory::new(
        bus,
        Layout::Sff8472 {
            paged_diagnostics: false,
        },
        timing(),
    )
    .unwrap();
    let mut transport = ReadOnlyTransport::new(memory);

    transport.probe().unwrap();
    for (address, raw) in [(0xa0, 0x50), (0xa2, 0x51)] {
        assert!(
            Address7::new(address).is_err(),
            "the bus only takes 7-bit addresses"
        );
        let mut data = [0];
        transport.read(address, 0, 0, 1, &mut data).unwrap();
        assert_eq!(data, [0xa5]);
        assert_eq!(log.reads().last().unwrap().address, raw);
    }
    assert_eq!(log.reads().len(), 3);
    assert_eq!(
        log.reads()[0],
        SimulatedRead {
            address: 0x50,
            offset: 0,
            len: 1
        }
    );
    assert!(log.writes().is_empty());
}

#[test]
fn read_only_refuses_payload_writes_but_allows_selectors_for_reads() {
    let mut image = vec![0; 128 * 3];
    image[256] = 0xa5;
    let (bus, log) = SimulatedI2cDev::new(image);
    let memory = Memory::new(bus, Layout::Cmis { flat: false }, timing()).unwrap();
    let mut transport = ReadOnlyTransport::new(memory);

    let error = transport
        .write(I2C_ADDR_MODULE, 1, 0, 128, &[0x5a])
        .unwrap_err();
    assert!(matches!(error, ModuleError::Io(e) if e.message().contains("read-only")));
    assert!(
        log.writes().is_empty(),
        "not even a selector write was sent"
    );
    assert!(log.reads().is_empty());

    let mut upper = [0];
    for _ in 0..2 {
        transport
            .read(I2C_ADDR_MODULE, 1, 0, 128, &mut upper)
            .unwrap();
        assert_eq!(upper, [0xa5]);
    }
    assert_eq!(log.writes(), vec![vec![126, 0, 1]]);
}

#[test]
fn read_only_read_and_probe_keep_the_typed_cause() {
    let (bus, log) = SimulatedI2cDev::new(Vec::new());
    let memory = Memory::new(bus, Layout::Cmis { flat: true }, timing()).unwrap();
    let mut transport = ReadOnlyTransport::new(memory);
    let mut out = [0xa5];

    for failure in [
        transport.read(I2C_ADDR_MODULE, 0, 0, 0, &mut out),
        transport.probe(),
    ] {
        let Err(ModuleError::Io(io)) = failure else {
            panic!("expected a ModuleError::Io, got {failure:?}");
        };
        let cause = io
            .source()
            .and_then(|source| source.downcast_ref::<Error>())
            .unwrap();
        assert_eq!(cause.kind, ErrorKind::ShortTransfer);
        assert!(
            cause.write_may_have_applied,
            "the pointer was already submitted"
        );
    }
    assert_eq!(out, [0xa5]);
    assert!(log.writes().is_empty());
}

#[test]
fn linux_timing_constants_and_selector_hold() {
    // CMIS 5.3 § 10.2.2 Table 10-4 tBPC; § B.2.7.3 Table B-4 tBUF.
    assert_eq!(PAGE_SELECT_HOLD, Duration::from_millis(10));
    assert_eq!(TBUF_STANDARD, Duration::from_micros(20));
    // The write-cycle polling constants match the kernel module's policy.
    assert_eq!(WRITE_CYCLE_TIMEOUT, Duration::from_millis(25));
    assert_eq!(WRITE_CYCLE_POLL, Duration::from_micros(200));
    let start = Instant::now();
    page_select_hold();
    assert!(start.elapsed() >= PAGE_SELECT_HOLD);
}

// Linux i2c-stub has SMBus callbacks only, not the raw I2C_RDWR capability
// this bus needs. Exercise open/lock/reopen, not a transfer, on this fixture.
#[test]
#[ignore = "requires LINUX_I2C_BUS=/dev/i2c-N for an accessible Linux i2c-stub adapter"]
fn verified_stub_node_opens_and_holds_its_advisory_lock() {
    let path = PathBuf::from(
        std::env::var_os("LINUX_I2C_BUS").expect("set LINUX_I2C_BUS to an i2c-stub node"),
    );
    let minor = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("i2c-"))
        .and_then(|n| n.parse::<u32>().ok())
        .expect("expected /dev/i2c-N");
    assert_eq!(path, PathBuf::from(format!("/dev/i2c-{minor}")));
    let sysfs = PathBuf::from(format!("/sys/class/i2c-dev/i2c-{minor}"));
    assert_eq!(
        fs::read_to_string(sysfs.join("name")).unwrap().trim(),
        "SMBus stub driver"
    );
    let node = fs::metadata(&path).unwrap();
    assert!(
        node.file_type().is_char_device(),
        "expected an i2c-dev character device"
    );
    let dev = node.rdev() as libc::dev_t;
    assert_eq!(
        fs::read_to_string(sysfs.join("dev")).unwrap().trim(),
        format!("{}:{}", libc::major(dev), libc::minor(dev))
    );

    let bus = I2cDevBus::open(&path).expect("open the verified stub node");
    let error = I2cDevBus::open(&path).err().expect("second open must fail");
    assert_eq!(error.kind, ErrorKind::Busy);
    assert!(!error.write_may_have_applied);
    drop(bus);
    I2cDevBus::open(&path).expect("dropping the bus releases the lock");
}
