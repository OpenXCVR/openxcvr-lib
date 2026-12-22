//! Integration tests for [`openxcvr_transports::sx_core::SxCoreEeprom`] over a
//! temporary directory shaped like the driver's sysfs tree.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use openxcvr_core::error::ModuleError;
use openxcvr_core::transport::Transport;
use openxcvr_transports::sx_core::SxCoreEeprom;
use openxcvr_transports::{classify, ErrorKind};

const PAGE0: &str = "eeprom/pages/0/i2c-0x50/data";
const A2H: &str = "eeprom/pages/0/i2c-0x51/data";

/// A fake `module<N>` directory. Every byte is distinct per file and offset.
struct Tree(PathBuf);

impl Tree {
    fn new() -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("openxcvr-sx-core-{}-{id}", std::process::id()));
        for dir in ["0/i2c-0x50", "0/i2c-0x51"] {
            fs::create_dir_all(root.join("eeprom/pages").join(dir)).unwrap();
        }
        let tree = Self(root);
        tree.put(PAGE0, &pattern(0, 256));
        tree.put(A2H, &pattern(0xA2, 256));
        for page in 1..=255u8 {
            fs::create_dir_all(tree.0.join(format!("eeprom/pages/{page}"))).unwrap();
            tree.put(&page_file(page), &pattern(page, 128));
        }
        tree.put("present", b"1\n");
        tree
    }

    fn put(&self, name: &str, bytes: &[u8]) {
        fs::write(self.0.join(name), bytes).unwrap();
    }

    fn get(&self, name: &str) -> Vec<u8> {
        fs::read(self.0.join(name)).unwrap()
    }

    fn open(&self) -> SxCoreEeprom {
        SxCoreEeprom::open_dir(&self.0).unwrap()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn page_file(page: u8) -> String {
    format!("eeprom/pages/{page}/data")
}

fn pattern(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| seed.wrapping_mul(31).wrapping_add(i as u8))
        .collect()
}

/// The transport kind and whether the write may have reached the module.
fn failure(result: Result<(), ModuleError>) -> (ErrorKind, bool) {
    let err = result.expect_err("operation must fail");
    let inner = classify::transport_failure(&err).expect("transport error in the source chain");
    (inner.kind, inner.write_may_have_applied)
}

#[test]
fn reads_map_each_window_to_its_own_file() {
    let tree = Tree::new();
    let mut sx = tree.open();
    sx.probe().unwrap();

    for (slave, page, offset, len, file, at) in [
        (0x50, 0u8, 0u8, 128usize, PAGE0.to_owned(), 0usize),
        (0x50, 0, 128, 128, PAGE0.to_owned(), 128),
        (0xA0, 0, 100, 60, PAGE0.to_owned(), 100),
        (0x50, 0x01, 128, 128, page_file(1), 0),
        (0x50, 0x11, 154, 2, page_file(17), 26),
        (0x50, 0xFF, 255, 1, page_file(255), 127),
        (0xA2, 0, 96, 64, A2H.to_owned(), 96),
        (0x51, 0, 255, 1, A2H.to_owned(), 255),
    ] {
        let mut out = vec![0; len];
        sx.read(slave, page, 0, offset, &mut out).unwrap();
        assert_eq!(
            out,
            tree.get(&file)[at..at + len],
            "0x{slave:02x} {page} {offset}"
        );
    }
}

#[test]
fn accesses_outside_a_window_are_refused_before_io() {
    let tree = Tree::new();
    let mut sx = tree.open();
    for (slave, page, bank, offset, len, kind) in [
        (0x50, 0, 0, 100, 29, ErrorKind::Invalid),
        (0x50, 0, 0, 200, 57, ErrorKind::Invalid),
        (0x50, 1, 0, 200, 57, ErrorKind::Invalid),
        (0xA2, 0, 0, 200, 57, ErrorKind::Invalid),
        (0x50, 1, 0, 5, 1, ErrorKind::Unsupported),
        (0x50, 0x11, 1, 128, 1, ErrorKind::Unsupported),
        (0xA2, 1, 0, 128, 1, ErrorKind::Unsupported),
        (0x52, 0, 0, 0, 1, ErrorKind::Unsupported),
    ] {
        let context = format!("0x{slave:02x} page {page} bank {bank} offset {offset} len {len}");
        let mut out = vec![0; len];
        assert_eq!(
            failure(sx.read(slave, page, bank, offset, &mut out)),
            (kind, false),
            "read {context}"
        );
        assert_eq!(
            failure(sx.write(slave, page, bank, offset, &out)),
            (kind, false),
            "write {context}"
        );
    }
}

#[test]
fn a_write_changes_only_the_addressed_bytes() {
    let tree = Tree::new();
    let mut sx = tree.open();
    let mut expected = tree.get(&page_file(0x14));
    expected[0..2].copy_from_slice(&[0x01, 0x02]);

    sx.write(0x50, 0x14, 0, 128, &[0x01, 0x02]).unwrap();

    assert_eq!(tree.get(&page_file(0x14)), expected);
    let mut back = [0; 2];
    sx.read(0x50, 0x14, 0, 128, &mut back).unwrap();
    assert_eq!(back, [0x01, 0x02]);
}

/// Every owned byte on its own, and a span that only clips each range's edge.
#[test]
fn firmware_owned_bytes_are_refused() {
    let tree = Tree::new();
    // The driver's report of software control does not lift the refusal.
    tree.put("control", b"1\n");
    let mut sx = tree.open();
    let files = [
        PAGE0.to_owned(),
        A2H.to_owned(),
        page_file(3),
        page_file(16),
    ];
    let before = files.each_ref().map(|file| tree.get(file));

    for (slave, page, first, last) in [
        (0x50, 0u8, 26u8, 26u8),
        (0xA0, 0, 26, 26),
        (0x50, 0, 31, 36),
        (0x50, 0, 86, 88),
        (0x50, 0, 93, 93),
        (0x50, 0, 98, 106),
        (0x50, 0x03, 230, 251),
        (0x50, 0x10, 128, 255),
        (0xA2, 0, 110, 110),
        (0x51, 0, 110, 110),
        (0xA2, 0, 114, 115),
        (0xA2, 0, 118, 118),
        (0x51, 0, 118, 118),
    ] {
        for offset in first..=last {
            assert_eq!(
                failure(sx.write(slave, page, 0, offset, &[0])),
                (ErrorKind::PermissionDenied, false),
                "0x{slave:02x} page {page} byte {offset}"
            );
        }
        if first != 128 {
            assert_eq!(
                failure(sx.write(slave, page, 0, first - 1, &[0, 0])),
                (ErrorKind::PermissionDenied, false),
                "span clipping page {page} byte {first}"
            );
        }
    }
    assert_eq!(
        before,
        files.each_ref().map(|file| tree.get(file)),
        "a refused write must not reach any file"
    );
}

#[test]
fn neighbours_of_owned_bytes_stay_writable() {
    let tree = Tree::new();
    let mut sx = tree.open();
    for (slave, page, offset) in [
        (0x50, 0, 25),
        (0x50, 0, 27),
        (0x50, 0, 30),
        (0x50, 0, 37),
        (0x50, 0, 125),
        (0x50, 0x03, 229),
        (0x50, 0x03, 252),
        (0x50, 0x11, 128),
        (0x50, 0x12, 200),
        (0x50, 0x9F, 128),
        (0xA2, 0, 109),
        (0xA2, 0, 119),
        // Owned at 50h only.
        (0xA2, 0, 26),
        (0xA2, 0, 126),
    ] {
        sx.write(slave, page, 0, offset, &[0x5A])
            .unwrap_or_else(|e| panic!("0x{slave:02x} page {page} byte {offset}: {e}"));
    }
}

#[test]
fn page_selection_is_refused() {
    let tree = Tree::new();
    let mut sx = tree.open();
    for (slave, offset, len) in [
        (0x50, 126, 1),
        (0x50, 127, 1),
        (0x50, 120, 8),
        (0xA0, 120, 20),
        (0xA2, 127, 1),
        (0x51, 127, 1),
        // The SFF-8636 password entry field, withheld because it includes 126.
        (0x50, 123, 4),
    ] {
        assert_eq!(
            failure(sx.write(slave, 0, 0, offset, &vec![0; len])),
            (ErrorKind::PermissionDenied, false),
            "0x{slave:02x} byte {offset} len {len}"
        );
    }
}

#[test]
fn a_read_only_open_refuses_every_write() {
    let tree = Tree::new();
    let mut sx = SxCoreEeprom::open_dir_read_only(&tree.0).unwrap();
    assert_eq!(
        failure(sx.write(0x50, 0x14, 0, 128, &[1])),
        (ErrorKind::PermissionDenied, false)
    );
    assert_eq!(tree.get(&page_file(0x14)), pattern(0x14, 128));
}

#[test]
fn an_empty_cage_is_told_apart_from_a_failed_read() {
    let tree = Tree::new();
    // A truncated file stands in for the driver's EIO: both fail the transfer.
    tree.put(PAGE0, &[]);
    let mut sx = tree.open();
    assert_eq!(failure(sx.probe()), (ErrorKind::ShortTransfer, false));

    tree.put("present", b"0\n");
    assert_eq!(failure(sx.probe()), (ErrorKind::Disconnected, false));
}

/// `/dev/full` fails the write itself, as the driver's `EIO` does, after the open.
#[test]
fn a_failed_write_stays_uncertain_and_names_an_empty_cage() {
    let tree = Tree::new();
    let page = tree.0.join(page_file(0x14));
    fs::remove_file(&page).unwrap();
    std::os::unix::fs::symlink("/dev/full", &page).unwrap();
    let mut sx = tree.open();
    let mut write = || failure(sx.write(0x50, 0x14, 0, 128, &[1]));
    assert_eq!(write(), (ErrorKind::Io, true));

    tree.put("present", b"0\n");
    assert_eq!(write(), (ErrorKind::Disconnected, true));
}

#[test]
fn a_missing_module_tree_is_disconnected() {
    let err = SxCoreEeprom::open_dir(Path::new("/nonexistent/module7")).unwrap_err();
    let inner = classify::transport_failure(&err).unwrap();
    assert_eq!(inner.kind, ErrorKind::Disconnected);
}
