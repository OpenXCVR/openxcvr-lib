//! Integration tests for [`openxcvr_transports::eeprom_file::EepromFile`].

use std::error::Error as _;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use openxcvr_core::error::ModuleError;
use openxcvr_core::transport::{
    Transport, I2C_ADDR_MODULE, I2C_ADDR_SFF8472_BASE, I2C_ADDR_SFF8472_DIAG,
};
use openxcvr_transports::classify;
use openxcvr_transports::eeprom_file::{
    EepromFile, EepromLayout, PAGED_EEPROM_LEN, SFP_EEPROM_LEN,
};
use openxcvr_transports::ErrorKind;

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn create(name: &str, bytes: &[u8]) -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "openxcvr-eeprom-test-{}-{}-{name}.bin",
            std::process::id(),
            id
        ));
        fs::write(&path, bytes).expect("write temp eeprom fixture");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn paged_fixture() -> Vec<u8> {
    let mut data = vec![0u8; PAGED_EEPROM_LEN as usize];
    for (idx, byte) in data[0..128].iter_mut().enumerate() {
        *byte = (idx as u8).wrapping_add(0x10);
    }
    for page in 0u16..=255 {
        let start = 128 + usize::from(page) * 128;
        for intra in 0..128 {
            data[start + intra] = (page as u8) ^ ((intra as u8).wrapping_mul(3));
        }
    }
    data
}

fn sfp_fixture() -> Vec<u8> {
    let mut data = vec![0u8; SFP_EEPROM_LEN as usize];
    for i in 0..256 {
        data[i] = (i as u8).wrapping_mul(5).wrapping_add(1);
        data[256 + i] = (i as u8).wrapping_mul(7).wrapping_add(0x80);
    }
    data
}

fn assert_transport_err(err: ModuleError, expected_kind: ErrorKind) {
    assert!(
        matches!(err, ModuleError::Io(_)),
        "expected ModuleError::Io, got {err:?}"
    );
    let inner = classify::transport_failure(&err)
        .unwrap_or_else(|| panic!("expected openxcvr_transports::Error in source chain: {err:?}"));
    assert_eq!(
        inner.kind, expected_kind,
        "unexpected transport ErrorKind: {inner}"
    );
    assert!(
        !inner.write_may_have_applied,
        "open/read error must not mark write_may_have_applied: {inner}"
    );
}

fn running_as_root() -> bool {
    let output = Command::new("id")
        .arg("-u")
        .output()
        .expect("id -u must run");
    String::from_utf8_lossy(&output.stdout).trim() == "0"
}

#[test]
fn paged_reads_lower_and_upper_pages_and_probes_without_writing() {
    let fixture = paged_fixture();
    let temp = TempFile::create("paged-read", &fixture);

    let mut transport = EepromFile::open(temp.path()).expect("open paged eeprom");
    assert_eq!(transport.layout(), EepromLayout::Paged);
    transport.probe().expect("probe must succeed");
    assert_eq!(
        fs::read(temp.path()).unwrap(),
        fixture,
        "open and probe must not modify the eeprom file"
    );

    let mut lower = [0u8; 128];
    transport
        .read(I2C_ADDR_MODULE, 0x00, 0, 0, &mut lower)
        .expect("read full lower memory");
    assert_eq!(&lower[..], &fixture[0..128]);
    transport
        .read(0xA0, 0, 0, 0, &mut lower)
        .expect("8-bit address alias");
    assert_eq!(&lower[..], &fixture[0..128]);

    let mut page_00 = [0u8; 16];
    transport
        .read(I2C_ADDR_MODULE, 0x00, 0, 128, &mut page_00)
        .expect("read upper page 00h");
    assert_eq!(&page_00[..], &fixture[128..144]);

    let mut page_01 = [0u8; 128];
    transport
        .read(I2C_ADDR_MODULE, 0x01, 0, 128, &mut page_01)
        .expect("read full upper page 01h");
    assert_eq!(&page_01[..], &fixture[256..384]);

    let mut page_11_tail = [0u8; 4];
    transport
        .read(I2C_ADDR_MODULE, 0x11, 0, 252, &mut page_11_tail)
        .expect("read tail of upper page 11h");
    let p11_start = 128 + 0x11 * 128 + (252 - 128);
    assert_eq!(&page_11_tail[..], &fixture[p11_start..p11_start + 4]);

    let mut page_ff = [0u8; 128];
    transport
        .read(I2C_ADDR_MODULE, 0xFF, 0, 128, &mut page_ff)
        .expect("read final upper page FFh");
    let pff_start = 128 + 0xFF * 128;
    assert_eq!(&page_ff[..], &fixture[pff_start..pff_start + 128]);
}

#[test]
fn sfp_reads_a0h_and_a2h_and_probes_without_writing() {
    let fixture = sfp_fixture();
    let temp = TempFile::create("sfp-read", &fixture);

    let mut transport = EepromFile::open(temp.path()).expect("open sfp eeprom");
    assert_eq!(transport.layout(), EepromLayout::Sfp);
    transport.probe().expect("probe must succeed");
    assert_eq!(
        fs::read(temp.path()).unwrap(),
        fixture,
        "open and probe must not modify the eeprom file"
    );

    let mut a0_full = [0u8; 256];
    transport
        .read(I2C_ADDR_SFF8472_BASE, 0, 0, 0, &mut a0_full)
        .expect("read full A0h");
    assert_eq!(&a0_full[..], &fixture[0..256]);

    let mut a2_slice = [0u8; 16];
    transport
        .read(I2C_ADDR_SFF8472_DIAG, 0, 0, 96, &mut a2_slice)
        .expect("read A2h DOM slice");
    assert_eq!(&a2_slice[..], &fixture[256 + 96..256 + 112]);

    let mut a2_end = [0u8; 1];
    transport
        .read(I2C_ADDR_SFF8472_DIAG, 0, 0, 255, &mut a2_end)
        .expect("read last byte of A2h");
    assert_eq!(a2_end[0], fixture[511]);
}

#[test]
fn writes_land_at_exact_flat_file_offsets() {
    let mut expected_paged = paged_fixture();
    let paged_temp = TempFile::create("paged-write", &expected_paged);
    let mut paged = EepromFile::open(paged_temp.path()).expect("open paged eeprom");

    paged
        .write(I2C_ADDR_MODULE, 0x00, 0, 12, &[0xCA, 0xFE])
        .expect("write lower memory");
    expected_paged[12..14].copy_from_slice(&[0xCA, 0xFE]);

    paged
        .write(I2C_ADDR_MODULE, 0x11, 0, 130, &[0xDE, 0xAD, 0xBE, 0xEF])
        .expect("write upper page 11h");
    let upper_off = 128 + 0x11 * 128 + 2;
    expected_paged[upper_off..upper_off + 4].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);

    assert_eq!(fs::read(paged_temp.path()).unwrap(), expected_paged);

    let mut expected_sfp = sfp_fixture();
    let sfp_temp = TempFile::create("sfp-write", &expected_sfp);
    let mut sfp = EepromFile::open(sfp_temp.path()).expect("open sfp eeprom");

    sfp.write(I2C_ADDR_SFF8472_BASE, 0, 0, 200, &[0x11, 0x22])
        .expect("write SFP A0h");
    expected_sfp[200..202].copy_from_slice(&[0x11, 0x22]);

    sfp.write(I2C_ADDR_SFF8472_DIAG, 0, 0, 110, &[0x33, 0x44, 0x55])
        .expect("write SFP A2h");
    expected_sfp[256 + 110..256 + 113].copy_from_slice(&[0x33, 0x44, 0x55]);

    assert_eq!(fs::read(sfp_temp.path()).unwrap(), expected_sfp);
}

#[test]
fn rejects_unexpected_file_lengths_naming_both_expected_sizes() {
    for bad_len in [0usize, 256, 511, 513, 32_895, 32_897] {
        let temp = TempFile::create(&format!("bad-len-{bad_len}"), &vec![0u8; bad_len]);
        let err = EepromFile::open(temp.path()).unwrap_err();
        assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");
        let msg = err.to_string();
        assert!(
            msg.contains("32896") && msg.contains("512"),
            "error must name both expected sizes (32896 and 512), got: {msg}"
        );
    }
}

#[test]
fn paged_layout_accepts_legacy_a0_address_alias() {
    let paged_data = paged_fixture();
    let temp = TempFile::create("paged-a0-alias", &paged_data);
    let mut paged = EepromFile::open(temp.path()).unwrap();
    let mut buf = [0u8; 4];
    paged
        .read(I2C_ADDR_SFF8472_BASE, 0, 0, 0, &mut buf)
        .unwrap();
    assert_eq!(buf, paged_data[..4]);
    paged
        .write(I2C_ADDR_SFF8472_BASE, 0, 0, 0, &[0x55])
        .unwrap();
    paged.read(I2C_ADDR_MODULE, 0, 0, 0, &mut buf).unwrap();
    assert_eq!(buf, [0x55, paged_data[1], paged_data[2], paged_data[3]]);
}

#[test]
fn rejects_nonzero_bank_bad_page_bad_slave_and_view_overflows() {
    let paged_data = paged_fixture();
    let paged_temp = TempFile::create("paged-err", &paged_data);
    let mut paged = EepromFile::open(paged_temp.path()).unwrap();

    let mut buf = [0u8; 4];

    // Nonzero bank.
    let err = paged
        .read(I2C_ADDR_MODULE, 0x10, 1, 128, &mut buf)
        .unwrap_err();
    assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");

    // Neither spelling of the A2 diagnostic address is valid for paged memory.
    for addr in [I2C_ADDR_SFF8472_DIAG, 0x51] {
        let err = paged.read(addr, 0x00, 0, 0, &mut buf).unwrap_err();
        assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");
        let err = paged.write(addr, 0x00, 0, 0, &[1]).unwrap_err();
        assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");
    }

    // Nonzero page with lower-memory offset.
    let err = paged
        .read(I2C_ADDR_MODULE, 0x01, 0, 127, &mut [0u8; 1])
        .unwrap_err();
    assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");

    // Crossing end of lower memory (128 bytes) or 256-byte upper-page view.
    let err = paged
        .read(I2C_ADDR_MODULE, 0x00, 0, 127, &mut [0u8; 2])
        .unwrap_err();
    assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");
    let err = paged
        .write(I2C_ADDR_MODULE, 0x00, 0, 127, &[0u8; 2])
        .unwrap_err();
    assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");

    let err = paged
        .read(I2C_ADDR_MODULE, 0x01, 0, 255, &mut [0u8; 2])
        .unwrap_err();
    assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");
    let err = paged
        .write(I2C_ADDR_MODULE, 0x01, 0, 255, &[0u8; 2])
        .unwrap_err();
    assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");

    // SFP errors.
    let sfp_data = sfp_fixture();
    let sfp_temp = TempFile::create("sfp-err", &sfp_data);
    let mut sfp = EepromFile::open(sfp_temp.path()).unwrap();

    // Nonzero bank.
    let err = sfp
        .read(I2C_ADDR_SFF8472_BASE, 0, 1, 0, &mut buf)
        .unwrap_err();
    assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");

    // Page outside SFP layout.
    let err = sfp
        .read(I2C_ADDR_SFF8472_BASE, 1, 0, 128, &mut buf)
        .unwrap_err();
    assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");
    let err = sfp
        .write(I2C_ADDR_SFF8472_DIAG, 1, 0, 128, &[1])
        .unwrap_err();
    assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");

    // Unknown slave address for SFP layout (0x50 is now an A0h alias).
    let err = sfp.read(0x52, 0, 0, 0, &mut buf).unwrap_err();
    assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");

    // Crossing end of 256-byte view on A0h and A2h.
    let err = sfp
        .read(I2C_ADDR_SFF8472_BASE, 0, 0, 255, &mut [0u8; 2])
        .unwrap_err();
    assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");
    let err = sfp
        .write(I2C_ADDR_SFF8472_DIAG, 0, 0, 250, &[0u8; 7])
        .unwrap_err();
    assert!(matches!(err, ModuleError::Io(_)), "got {err:?}");

    // Rejected writes must not have altered either file.
    assert_eq!(fs::read(paged_temp.path()).unwrap(), paged_data);
    assert_eq!(fs::read(sfp_temp.path()).unwrap(), sfp_data);
}

#[test]
fn short_read_and_missing_file_classify_through_transport_error() {
    let missing = std::env::temp_dir().join(format!(
        "openxcvr-eeprom-nonexistent-{}.bin",
        std::process::id()
    ));
    let _ = fs::remove_file(&missing);
    let open_err = EepromFile::open(&missing).unwrap_err();
    assert_transport_err(open_err, ErrorKind::Disconnected);

    if !running_as_root() {
        let denied = TempFile::create("denied-ro", &sfp_fixture());
        fs::set_permissions(denied.path(), fs::Permissions::from_mode(0o000)).unwrap();
        let perm_err = EepromFile::open_read_only(denied.path()).unwrap_err();
        assert_transport_err(perm_err, ErrorKind::PermissionDenied);
    }

    // Truncate after open to force a short read via read_exact_at.
    let paged_temp = TempFile::create("paged-short-read", &paged_fixture());
    let mut paged = EepromFile::open(paged_temp.path()).unwrap();
    let truncator = OpenOptions::new()
        .write(true)
        .open(paged_temp.path())
        .unwrap();
    truncator.set_len(300).unwrap();

    let mut buf = [0u8; 16];
    let short_err = paged
        .read(I2C_ADDR_MODULE, 0x02, 0, 128, &mut buf)
        .unwrap_err();
    assert_transport_err(short_err, ErrorKind::ShortTransfer);

    // Truncate to 0 so probe() also observes ShortTransfer.
    truncator.set_len(0).unwrap();
    let probe_err = paged.probe().unwrap_err();
    assert_transport_err(probe_err, ErrorKind::ShortTransfer);
}

#[test]
fn explicit_read_only_open_never_grants_write_access() {
    use openxcvr_transports::{Error, ErrorKind};
    use std::os::unix::fs::FileExt;

    let fixture = sfp_fixture();
    let temp = TempFile::create("sfp-explicit-ro", &fixture);
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(OpenOptions::new()
        .read(true)
        .write(true)
        .open(temp.path())
        .is_ok());

    let mut transport = EepromFile::open_read_only(temp.path()).unwrap();
    let mut byte = [0];
    transport
        .read(I2C_ADDR_SFF8472_BASE, 0, 0, 5, &mut byte)
        .unwrap();
    assert_eq!(byte, [fixture[5]]);
    let error = transport
        .write(I2C_ADDR_SFF8472_BASE, 0, 0, 5, &[0x99])
        .unwrap_err();
    let inner = error
        .source()
        .and_then(|s| s.source())
        .and_then(|s| s.downcast_ref::<Error>())
        .unwrap();
    assert_eq!(inner.kind, ErrorKind::PermissionDenied);
    assert!(inner.detail.contains("read-only"));
    assert!(!inner.write_may_have_applied);

    // The descriptor itself must deny writes, not just the transport method.
    assert_eq!(
        transport
            .into_inner()
            .write_at(&[0x99], 5)
            .unwrap_err()
            .raw_os_error(),
        Some(9)
    ); // EBADF
    assert_eq!(fs::read(temp.path()).unwrap(), fixture);
}

#[test]
fn read_only_file_allows_probe_and_read_but_fails_write_with_os_error() {
    if running_as_root() {
        return;
    }
    let fixture = sfp_fixture();
    let temp = TempFile::create("sfp-ro", &fixture);
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o444)).unwrap();

    let mut transport = EepromFile::open(temp.path()).expect("open read-only eeprom");
    transport.probe().expect("probe on read-only eeprom");

    let mut byte = [0u8; 1];
    transport
        .read(I2C_ADDR_SFF8472_DIAG, 0, 0, 5, &mut byte)
        .expect("read on read-only eeprom");
    assert_eq!(byte[0], fixture[256 + 5]);

    let write_err = transport
        .write(I2C_ADDR_SFF8472_BASE, 0, 0, 0, &[0x99])
        .unwrap_err();
    assert!(matches!(write_err, ModuleError::Io(_)), "got {write_err:?}");
    // Read-only fallback refuses writes before reaching the fd: certain PermissionDenied.
    let inner = write_err
        .source()
        .and_then(|s| s.source())
        .and_then(|s| s.downcast_ref::<openxcvr_transports::Error>())
        .expect("write error must carry the crate transport Error");
    assert_eq!(inner.kind, openxcvr_transports::ErrorKind::PermissionDenied);
    assert!(!inner.write_may_have_applied, "got {inner:?}");
    assert!(
        inner.detail.contains("read-only"),
        "expected read-only refusal, got {inner:?}"
    );
}

#[test]
fn sfp_seven_bit_aliases_match_both_legacy_addresses() {
    let data = sfp_fixture();
    let temp = TempFile::create("sfp-aliases", &data);
    let mut source = EepromFile::open(temp.path()).unwrap();
    for (legacy, seven) in [(0xa0, 0x50), (0xa2, 0x51)] {
        let mut a = [0; 256];
        let mut b = [0; 256];
        source.read(legacy, 0, 0, 0, &mut a).unwrap();
        source.read(seven, 0, 0, 0, &mut b).unwrap();
        assert_eq!(a, b);
    }
    for address in 0..=255 {
        if [0xa0, 0xa2, 0x50, 0x51].contains(&address) {
            continue;
        }
        let e = source.read(address, 0, 0, 0, &mut [0]).unwrap_err();
        assert!(e.to_string().contains("unknown slave address"), "{e}");
    }
}
