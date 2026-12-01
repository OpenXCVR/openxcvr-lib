use std::{
    error::Error,
    fs, io,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use openxcvr_cmis::{
    adapter::NpState, generated::CmisNetworkPathState, CmisMmapTransport, CmisModule, Rev,
};
use openxcvr_core::{
    error::ModuleError,
    module::Module,
    transport::{Transport, I2C_ADDR_MODULE},
};

fn assert_npsm_round_trip(state: CmisNetworkPathState, raw: u8) {
    let narrowed = NpState::from(state);
    assert_eq!(narrowed, NpState::Unknown(raw));
    let widened = CmisNetworkPathState::from(narrowed);
    assert_eq!(widened.repr(), raw);
    assert_eq!(widened, state);
}

#[test]
fn npsm_round_trip_reserved_zero() {
    assert_npsm_round_trip(CmisNetworkPathState::Reserved0, 0);
}

#[test]
fn npsm_round_trip_tx_turn_on() {
    assert_npsm_round_trip(CmisNetworkPathState::NpTxTurnOn, 5);
}

#[test]
fn npsm_round_trip_tx_turn_off() {
    assert_npsm_round_trip(CmisNetworkPathState::NpTxTurnOff, 6);
}

#[test]
fn npsm_round_trip_initialized() {
    assert_npsm_round_trip(CmisNetworkPathState::NpInitialized, 7);
}

#[test]
fn npsm_round_trip_unmatched_unknown() {
    assert_npsm_round_trip(CmisNetworkPathState::Unknown(15), 15);
}

#[test]
fn module_projects_the_frozen_revision_across_all_generated_readers() {
    // Synthetic paged image: Lower followed by Upper Pages 00h through 11h.
    let mut image = [0; 128 + 0x12 * 128];
    image[0] = 0x18; // QSFP-DD
    image[9] = 0x21; // temperature high alarm and supply low alarm
    image[14..16].copy_from_slice(&(-512i16).to_be_bytes());
    image[16..18].copy_from_slice(&30_000u16.to_be_bytes());
    let page_00h = 128;
    image[page_00h + 1..page_00h + 17].copy_from_slice(b"SYNTHETIC       ");
    image[page_00h + 17..page_00h + 20].copy_from_slice(&[1, 2, 3]);
    image[page_00h + 20..page_00h + 24].copy_from_slice(b"TEST");
    image[page_00h + 54..page_00h + 62].copy_from_slice(b"261201A1");
    let page_01h = 2 * 128;
    let page_11h = 0x12 * 128;
    image[page_11h..page_11h + 2].copy_from_slice(&[0x65, 0x07]);
    image[page_11h + 7] = 0b0000_0001; // lane 1 Tx failure
    image[page_11h + 11] = 0b0000_0001; // lane 1 Tx power high alarm
    image[page_11h + 18] = 0b0000_0010; // lane 2 Tx bias low warning
    image[page_11h + 19] = 0b0000_0010; // lane 2 Rx LOS
    image[page_11h + 24] = 0b0000_0100; // lane 3 Rx power low warning
    image[page_11h + 26..page_11h + 28].copy_from_slice(&12_500u16.to_be_bytes());
    image[page_11h + 42..page_11h + 44].copy_from_slice(&500u16.to_be_bytes());
    image[page_11h + 58..page_11h + 60].copy_from_slice(&25_000u16.to_be_bytes());

    for (byte, rev) in [
        (0x30, Rev::CMIS_3_0),
        (0x40, Rev::CMIS_4_0),
        (0x50, Rev::CMIS_5_0),
        (0x51, Rev::CMIS_5_1),
        (0x52, Rev::CMIS_5_2),
        (0x53, Rev::CMIS_5_3),
        (0x54, Rev::CMIS_5_4),
    ] {
        image[1] = byte;
        let module = CmisModule::from_bytes(&image).unwrap();
        assert_eq!(module.detected_rev(), rev);
        assert_eq!(module.cmis_revision().unwrap(), byte);
        assert_eq!(module.identifier().unwrap(), 0x18);
        assert_eq!(module.temperature_celsius().unwrap(), Some(-2.0));
        assert_eq!(module.supply_voltage_v().unwrap(), Some(3.0));
        let vendor = module.vendor_info().unwrap();
        assert_eq!(vendor.name, "SYNTHETIC");
        assert_eq!(vendor.oui, [1, 2, 3]);
        assert_eq!(vendor.part_number, "TEST");
        assert_eq!(vendor.date_code, "261201A1");
        assert_eq!(vendor.identifier, None);
        assert_eq!(vendor.spec_rev, None);

        let flags = module.flags().unwrap();
        assert_eq!(flags.interrupt_asserted, Some(true));
        assert!(flags.temp_high_alarm);
        assert!(!flags.temp_low_alarm);
        assert!(!flags.supply_high_alarm);
        assert!(flags.supply_low_alarm);
        assert_eq!(flags.lanes.len(), 8);
        for (i, lane) in flags.lanes.iter().enumerate() {
            assert_eq!(lane.tx_power_high_alarm, i == 0);
            assert_eq!(lane.tx_bias_low_warning, i == 1);
            assert_eq!(lane.rx_power_low_warning, i == 2);
        }
        assert_eq!(module.lane_count().unwrap(), 8);

        // CMIS 3.0 reserves the three data-path states named since 4.0.
        let mut expected = ["Reserved0"; 8];
        expected[..3].copy_from_slice(&if rev == Rev::CMIS_3_0 {
            ["Unknown5", "Unknown6", "Unknown7"]
        } else {
            ["DpTxTurnOn", "DpTxTurnOff", "DpInitialized"]
        });
        for (code, bias_ma) in [(0, Some(1.0)), (1, Some(2.0)), (2, Some(4.0)), (3, None)] {
            image[page_01h + 32] = code << 3;
            let lanes = CmisModule::from_bytes(&image).unwrap().lanes().unwrap();
            assert_eq!(lanes.len(), 8);
            for (i, lane) in lanes.iter().enumerate() {
                assert_eq!(lane.index, (i + 1) as u8);
                assert_eq!(
                    lane.dp_state.as_deref(),
                    Some(expected[i]),
                    "{rev:?}, lane {}",
                    lane.index
                );
                assert_eq!(lane.tx_fault, Some(i == 0));
                assert_eq!(lane.rx_los, Some(i == 1));
            }
            assert_eq!(lanes[0].tx_power_mw, Some(1.25));
            assert_eq!(lanes[0].rx_power_mw, Some(2.5));
            assert_eq!(lanes[0].tx_bias_ma, bias_ma, "{rev:?}, bias code {code}");
        }
    }
}

struct CaptureDir(PathBuf);

impl CaptureDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("openxcvr-cmis-capture-{}-{id}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create {dir:?}: {e}"),
            }
        }
    }

    fn capture(&self) -> ([PathBuf; 7], [[u8; 128]; 7]) {
        let paths = std::array::from_fn(|i| self.0.join(format!("capture-{i}.bin")));
        let mut pages = std::array::from_fn(|i| [i as u8; 128]);
        pages[0][..2].copy_from_slice(&[0x18, 0x54]); // QSFP-DD, CMIS 5.4
        for (path, bytes) in paths.iter().zip(&pages) {
            fs::write(path, bytes).unwrap();
        }
        (paths, pages)
    }
}

impl Drop for CaptureDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn mmap_typed_loader_reads_all_seven_files_and_refuses_writes() {
    let dir = CaptureDir::new();
    let ([lower, p00, p01, p02, p03, p04, p05], pages) = dir.capture();
    let mut transport =
        CmisMmapTransport::try_from_files(lower, &p00, p01, p02, p03, p04, p05).unwrap();
    for ((page, offset), expected) in [
        (0, 0),
        (0, 128),
        (1, 128),
        (2, 128),
        (3, 128),
        (4, 128),
        (5, 128),
    ]
    .into_iter()
    .zip(&pages)
    {
        let mut bytes = [0; 128];
        transport
            .read(I2C_ADDR_MODULE, page, 0, offset, &mut bytes)
            .unwrap();
        assert_eq!(&bytes, expected, "page {page:02x}, offset {offset}");
    }

    let err = transport
        .write(I2C_ADDR_MODULE, 0, 0, 128, &[0xff])
        .unwrap_err();
    assert!(matches!(err, ModuleError::Io(io) if io.message() == "mmap transport is read-only"));
    let mut byte = [0; 1];
    transport
        .read(I2C_ADDR_MODULE, 0, 0, 128, &mut byte)
        .unwrap();
    assert_eq!(byte[0], pages[1][0]);
    assert_eq!(fs::read(&p00).unwrap(), pages[1]);
    assert_eq!(
        CmisModule::new(transport).unwrap().detected_rev(),
        Rev::CMIS_5_4
    );
}

fn assert_capture_error(paths: &[PathBuf; 7], kind: io::ErrorKind) -> io::Error {
    let [lower, p00, p01, p02, p03, p04, p05] = paths;
    let legacy: io::Error = CmisMmapTransport::from_files(lower, p00, p01, p02, p03, p04, p05)
        .err()
        .expect("legacy loader should reject the capture");
    let typed: ModuleError = CmisMmapTransport::try_from_files(lower, p00, p01, p02, p03, p04, p05)
        .err()
        .expect("typed loader should reject the capture");
    assert!(matches!(typed, ModuleError::Io(_)));
    let cause = typed
        .source()
        .and_then(Error::source)
        .and_then(|e| e.downcast_ref::<io::Error>())
        .expect("ModuleError::Io must preserve the original std::io::Error");
    assert_eq!(legacy.kind(), kind);
    assert_eq!(cause.kind(), kind);
    assert_eq!(cause.raw_os_error(), legacy.raw_os_error());
    assert_eq!(cause.to_string(), legacy.to_string());
    legacy
}

#[test]
fn mmap_typed_loader_preserves_missing_file_source() {
    let dir = CaptureDir::new();
    let (paths, _) = dir.capture();
    fs::remove_file(&paths[6]).unwrap();
    let legacy = assert_capture_error(&paths, io::ErrorKind::NotFound);
    assert!(legacy.raw_os_error().is_some());
}

#[test]
fn mmap_typed_loader_preserves_wrong_size_source() {
    let dir = CaptureDir::new();
    let (paths, _) = dir.capture();
    for len in [127, 129] {
        fs::write(&paths[6], vec![0; len]).unwrap();
        let legacy = assert_capture_error(&paths, io::ErrorKind::InvalidData);
        assert_eq!(
            legacy.to_string(),
            format!("{}: expected 128 bytes, got {len}", paths[6].display())
        );
    }
}
