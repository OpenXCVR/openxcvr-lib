#![cfg(target_os = "linux")]

#[cfg(feature = "linux-i2c")]
use openxcvr::xcvr::open_i2c;
use openxcvr::xcvr::{open_eeprom, open_path, ErrorKind, OpenOptions};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "openxcvr-live-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn fixture(stem: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(stem)
}

// Independent kernel file construction: no EepromFile/Memory offset helpers.
// optoe_translate_offset: lower [0,128), upper N at 128 + N*128;
// SFP is A0h [0,256) followed by A2h [256,512).
fn kernel_image(stem: &Path, sfp: bool) -> Vec<u8> {
    if sfp {
        let mut bytes = vec![0; 512];
        // OOM captures supply only A0h 0..128; leave its unqueried
        // vendor-specific upper region zero in this synthetic kernel file.
        let a0 = fs::read(stem.with_extension("a0h.bin")).unwrap();
        bytes[..a0.len()].copy_from_slice(&a0);
        bytes[256..512].copy_from_slice(&fs::read(stem.with_extension("a2h.bin")).unwrap());
        bytes
    } else {
        let mut bytes = vec![0; 32896];
        bytes[..128].copy_from_slice(&fs::read(stem.with_extension("lower.bin")).unwrap());
        for n in 0..=255 {
            let page = stem.with_extension(format!("page-{n:02x}h.bin"));
            if page.is_file() {
                bytes[128 + n * 128..256 + n * 128].copy_from_slice(&fs::read(page).unwrap());
            }
        }
        bytes
    }
}

#[test]
fn kernel_eeprom_standard_and_identity_match_all_three_capture_families() {
    for (stem, sfp) in [
        ("cmis/fboss-cmis-4-0-osfp-2x400g-dr4", false),
        ("sff-8636/finisar-ftlc9551repm-100g-sr4", false),
        ("sff-8472/finisar-ftlx8571d3bcl-mup0wb0", true),
    ] {
        let stem = fixture(stem);
        let temp = Temp::new();
        let path = temp.0.join("eeprom");
        let image = kernel_image(&stem, sfp);
        fs::write(&path, &image).unwrap();
        let mut live = open_eeprom(&path, OpenOptions::default()).unwrap();
        let mut saved = open_path(&stem, OpenOptions::default()).unwrap();
        assert_eq!(live.standard(), saved.standard(), "{}", stem.display());
        assert_eq!(live.identity().unwrap(), saved.identity().unwrap());
        assert_eq!(
            fs::read(&path).unwrap(),
            image,
            "opening/identity wrote data"
        );
        if sfp {
            // Identity is A0h-only. Independently witness A2h placement too.
            use openxcvr::core::transport::Transport;
            let mut source = openxcvr_transports::eeprom_file::EepromFile::open(&path).unwrap();
            let mut diag = [0; 14];
            source.read(0x51, 0, 0, 96, &mut diag).unwrap();
            let a2 = fs::read(stem.with_extension("a2h.bin")).unwrap();
            assert_eq!(diag, a2[96..110]);
        }
    }
}

#[test]
fn live_eeprom_preserves_per_open_revision_opt_in() {
    let stem = fixture("cmis/fboss-cmis-4-0-osfp-2x400g-dr4");
    let mut image = kernel_image(&stem, false);
    image[1] = 0x5f;
    let temp = Temp::new();
    let path = temp.0.join("eeprom");
    fs::write(&path, &image).unwrap();
    let error = open_eeprom(&path, OpenOptions::default()).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::UnknownRevision);
    let options = OpenOptions::default().with_assume_nearest_revision(true);
    let mut live = open_eeprom(&path, options).unwrap();
    assert!(live.standard().assumed);
    assert!(live.identity().unwrap().standard.assumed);
}

#[cfg(feature = "linux-i2c")]
#[test]
fn missing_i2c_bus_number_and_device_path_are_transport_errors() {
    for path in ["/dev/i2c-4095", "/dev/openxcvr-no-such-i2c-device"] {
        let e = if path == "/dev/i2c-4095" {
            open_i2c(4095, OpenOptions::default())
        } else {
            open_i2c(path, OpenOptions::default())
        }
        .err()
        .expect("absent hardware");
        assert_eq!(e.kind(), ErrorKind::Transport, "{e}");
        assert!(e.message().contains(path), "{e}");
    }
}
