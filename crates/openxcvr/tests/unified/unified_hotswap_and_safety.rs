use openxcvr::{
    core::{transport::Transport, types::management::*, Family},
    open_path, open_transport,
    xcvr::pure,
    Concept, ErrorKind, FieldData, ModuleError, OpenOptions, Page, ReadRequest, Value, Xcvr,
    XcvrError,
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};

const CMIS: &str = "cmis/fboss-cmis-4-0-qsfpdd-400g-dr4";
const SFF8636: &str = "sff-8636/synthetic-sff8636-rev2-12";
const CLEAR_FIELD: &str = "lower.module_state_changed_flag";
const UPPER_FIELD: &str = "output_disable_tx";

const fn cmis_read(page: u8, offset: u8, len: usize) -> ReadRequest {
    ReadRequest {
        slave_addr: 0x50,
        page,
        bank: 0,
        offset,
        len,
    }
}

const CMIS_HEADER: ReadRequest = cmis_read(0, 0, 2);

#[derive(Default)]
struct Image {
    pages: BTreeMap<(u8, u8), Vec<u8>>,
    reads: Vec<ReadRequest>,
    fail_at: Option<u8>,
    sfp_diagnostics: Vec<u8>,
}

impl Image {
    fn from_lower(bytes: Vec<u8>) -> Self {
        Self {
            pages: BTreeMap::from([((0, 0), bytes)]),
            ..Self::default()
        }
    }

    fn load(fixture: &str, pages: &[u8]) -> Self {
        let stem = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .join(fixture);
        let mut image = Self::default();
        image
            .pages
            .insert((0, 0), fs::read(stem.with_extension("lower.bin")).unwrap());
        for &page in pages {
            image.pages.insert(
                (page, 128),
                fs::read(stem.with_extension(format!("page-{page:02x}h.bin"))).unwrap(),
            );
        }
        image
    }

    fn cmis() -> Self {
        Self::load(
            CMIS,
            &[
                0, 1, 2, 0x10, 0x11, 0x13, 0x14, 0x20, 0x21, 0x24, 0x25, 0x2f,
            ],
        )
    }

    fn sff8636() -> Self {
        Self::load(SFF8636, &[0, 1, 2, 3])
    }
}

struct MutableTransport(Rc<RefCell<Image>>);

impl Transport for MutableTransport {
    fn read(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        let mut image = self.0.borrow_mut();
        image.reads.push(ReadRequest {
            slave_addr,
            page,
            bank,
            offset,
            len: buf.len(),
        });
        if image.fail_at == Some(offset) {
            return Err(ModuleError::Io("fixture transport failure".into()));
        }
        let base = if offset < 128 { 0 } else { 128 };
        let start = usize::from(offset - base);
        let data = if slave_addr == 0xa2 {
            let offset = usize::from(offset);
            image.sfp_diagnostics.get(offset..offset + buf.len())
        } else {
            image
                .pages
                .get(&(page, base))
                .and_then(|p| p.get(start..start + buf.len()))
        };
        buf.copy_from_slice(data.ok_or_else(|| ModuleError::Io("missing fixture bytes".into()))?);
        Ok(())
    }

    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("read query attempted a write")
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
}

fn open_image(image: Image) -> (Xcvr, Rc<RefCell<Image>>) {
    let image = Rc::new(RefCell::new(image));
    let handle =
        open_transport(MutableTransport(Rc::clone(&image)), OpenOptions::default()).unwrap();
    (handle, image)
}

type Query = fn(&mut Xcvr) -> Result<(), XcvrError>;
const REVISION_GATED_QUERIES: &[(&str, Query)] = &[
    ("verify_standard", |x| x.verify_standard()),
    ("identity", |x| x.identity().map(drop)),
    ("summary", |x| x.summary().map(drop)),
    ("readings", |x| x.readings().map(drop)),
    ("media", |x| x.media().map(drop)),
    ("health", |x| x.health().map(drop)),
];

fn assert_cmis_swap(header: [u8; 2]) {
    let (mut handle, image) = open_image(Image::cmis());
    assert_eq!(handle.standard().reported_revision, 0x40);
    image.borrow_mut().pages.get_mut(&(0, 0)).unwrap()[..2].copy_from_slice(&header);
    for &(name, query) in REVISION_GATED_QUERIES {
        image.borrow_mut().reads.clear();
        let result = query(&mut handle);
        let image = image.borrow();
        let is_passive_lower = |r: &ReadRequest| {
            let end = usize::from(r.offset) + r.len;
            r.slave_addr == 0x50
                && r.page == 0
                && r.bank == 0
                && end <= 128
                // Neither CMIS (8..=13, 37..=38) nor SFF-8636 (3..=21) clearing ranges.
                && !(usize::from(r.offset) <= 21 && end > 3)
                && !(usize::from(r.offset) <= 38 && end > 37)
        };
        assert!(
            !image.reads.is_empty() && image.reads.iter().all(is_passive_lower),
            "{name} (result: {result:?}) must stop before upper-page or clearing reads after a swap: {:?}",
            image.reads
        );
        if name == "verify_standard" {
            assert!(
                image
                    .reads
                    .iter()
                    .all(|r| usize::from(r.offset) + r.len <= 2),
                "verify_standard must only read bytes 0..=1: {:?}",
                image.reads
            );
        }
        assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidData, "{name}");
    }
}

const HAZARDOUS_QUERIES: &[(&str, Query)] = &[
    ("latched_flags", |x| x.latched_flags().map(drop)),
    ("field_clearing", |x| {
        x.field_clearing(CLEAR_FIELD, None).map(drop)
    }),
    ("raw_page_clearing lower", |x| {
        x.raw_page_clearing(0, Page::Lower).map(drop)
    }),
    ("raw_page upper", |x| {
        x.raw_page(0, Page::Upper(1)).map(drop)
    }),
    ("raw_page upper 00h", |x| {
        x.raw_page(0, Page::Upper(0)).map(drop)
    }),
    ("raw_page_clearing upper 00h", |x| {
        x.raw_page_clearing(0, Page::Upper(0)).map(drop)
    }),
    ("field upper 00h", |x| {
        x.field("vendor_name", None).map(drop)
    }),
    ("raw_page_clearing upper", |x| {
        x.raw_page_clearing(0, Page::Upper(1)).map(drop)
    }),
    ("get upper", |x| x.get(Concept::TxDisabled).map(drop)),
    ("field upper", |x| x.field(UPPER_FIELD, Some(1)).map(drop)),
];

#[test]
fn live_cmis_hazardous_queries_stop_at_the_header_after_a_swap() {
    for header in [[0x18, 0x53], [0x11, 0x08], [0x11, 0x40]] {
        for &(name, query) in HAZARDOUS_QUERIES {
            let (mut handle, image) = open_image(hazardous_cmis_image());
            assert_eq!(handle.standard().reported_revision, 0x40);
            image.borrow_mut().pages.get_mut(&(0, 0)).unwrap()[..2].copy_from_slice(&header);
            image.borrow_mut().reads.clear();
            let result = query(&mut handle);
            assert_eq!(
                image.borrow().reads,
                [CMIS_HEADER],
                "{name} with {header:02x?}: {result:?}"
            );
            assert_eq!(
                result.unwrap_err().kind(),
                ErrorKind::InvalidData,
                "{name} with {header:02x?}"
            );
        }
    }
}

fn hazardous_cmis_image() -> Image {
    let mut image = Image::cmis();
    let lower = image.pages.get_mut(&(0, 0)).unwrap();
    lower[8] |= 1; // Module state changed.
    lower[9] |= 1; // Temperature high alarm.
    image.pages.get_mut(&(1, 128)).unwrap()[155 - 128] |= 2; // Tx disable supported.
    image.pages.get_mut(&(0x10, 128)).unwrap()[130 - 128] = 1; // Lane 1 disabled.
    image
}

#[test]
fn live_cmis_hazardous_queries_read_only_the_header_and_remaining_plan() {
    let (mut handle, image) = open_image(hazardous_cmis_image());
    image.borrow_mut().reads.clear();
    let assert_trace = |remaining: &[ReadRequest]| {
        let actual = std::mem::take(&mut image.borrow_mut().reads);
        assert_eq!(actual, [&[CMIS_HEADER], remaining].concat());
    };

    let flags = handle.latched_flags().unwrap();
    assert_eq!(flags.temperature_high_alarm_flag, Some(true));
    assert_trace(&[
        cmis_read(0, 2, 1),
        cmis_read(1, 157, 4),
        cmis_read(1, 142, 1),
        cmis_read(0, 9, 2),
        cmis_read(0x11, 135, 3),
        cmis_read(0x11, 139, 14),
    ]);

    let flag = handle.field_clearing(CLEAR_FIELD, None).unwrap();
    assert_eq!(flag.value, FieldData::Raw(1));
    assert_trace(&[cmis_read(0, 8, 1)]);

    let lower = handle.raw_page_clearing(0, Page::Lower).unwrap();
    assert_eq!(lower.bytes, image.borrow().pages[&(0, 0)]);
    assert_trace(&[cmis_read(0, 2, 126)]);

    for upper in [Xcvr::raw_page, Xcvr::raw_page_clearing] {
        let page = upper(&mut handle, 0, Page::Upper(1)).unwrap();
        assert_eq!(page.bytes, image.borrow().pages[&(1, 128)]);
        assert_trace(&[cmis_read(0, 2, 1), cmis_read(1, 128, 128)]);
    }

    let named = handle.get(Concept::TxDisabled).unwrap();
    let Value::Lanes(lanes) = named.value else {
        panic!("expected per-lane disable flags");
    };
    assert_eq!(lanes.len(), 8);
    for lane in lanes {
        assert_eq!(lane.value, Value::Flag(lane.lane == 1));
    }
    assert_trace(&[
        cmis_read(0, 2, 1),
        cmis_read(1, 155, 1),
        cmis_read(1, 142, 1),
        cmis_read(0x10, 130, 1),
    ]);

    let field = handle.field(UPPER_FIELD, Some(1)).unwrap();
    assert_eq!(field.value, FieldData::Raw(1));
    assert_trace(&[cmis_read(0, 2, 1), cmis_read(0x10, 130, 1)]);

    for upper in [Xcvr::raw_page, Xcvr::raw_page_clearing] {
        let page = upper(&mut handle, 0, Page::Upper(0)).unwrap();
        assert_eq!(page.bytes, image.borrow().pages[&(0, 128)]);
        assert_trace(&[cmis_read(0, 128, 128)]);
    }

    let vendor = handle.field("vendor_name", None).unwrap();
    assert_eq!(vendor.raw, image.borrow().pages[&(0, 128)][1..17]);
    assert_trace(&[cmis_read(0, 129, 16)]);
}

#[test]
fn live_sff8636_hazardous_queries_stop_at_the_header_after_a_swap() {
    const QUERIES: &[(&str, Query)] = &[
        ("latched_flags", |x| x.latched_flags().map(drop)),
        ("raw_page upper 00h", |x| {
            x.raw_page(0, Page::Upper(0)).map(drop)
        }),
        ("raw_page_clearing upper 00h", |x| {
            x.raw_page_clearing(0, Page::Upper(0)).map(drop)
        }),
        ("field upper 00h", |x| {
            x.field("vendor_name", None).map(drop)
        }),
    ];
    let layout = cmis_read(0, 2, 1);
    // A revision change, a CMIS identifier keeping byte 1, and CMIS 4.0.
    for header in [[0x0d, 0x08], [0x18, 0x0a], [0x18, 0x40]] {
        for &(name, query) in QUERIES {
            let (mut handle, image) = open_image(Image::sff8636());
            assert_eq!(handle.standard().family, Family::Sff8636);
            image.borrow_mut().pages.get_mut(&(0, 0)).unwrap()[..2].copy_from_slice(&header);
            image.borrow_mut().reads.clear();
            let result = query(&mut handle);
            let reads = image.borrow().reads.clone();
            // Only passive layout evidence may precede the header check.
            assert_eq!(
                reads.last(),
                Some(&CMIS_HEADER),
                "{name} with {header:02x?}: {reads:?} {result:?}"
            );
            assert!(
                reads[..reads.len() - 1].iter().all(|r| *r == layout),
                "{name} with {header:02x?}: {reads:?}"
            );
            assert_eq!(
                result.unwrap_err().kind(),
                ErrorKind::InvalidData,
                "{name} with {header:02x?}"
            );
        }
        // Without an established layout an upper page past 00h is refused
        // statically, so it reads nothing at all.
        let (mut handle, image) = open_image(Image::sff8636());
        image.borrow_mut().pages.get_mut(&(0, 0)).unwrap()[..2].copy_from_slice(&header);
        image.borrow_mut().reads.clear();
        let result = handle.raw_page(0, Page::Upper(3));
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Unsupported);
        assert!(image.borrow().reads.is_empty());
    }
}

#[test]
fn verify_standard_and_identity_preserve_step_io_discipline() {
    let (mut handle, image) = open_image(Image::cmis());
    let probe = ReadRequest {
        slave_addr: 0x50,
        page: 0,
        bank: 0,
        offset: 0,
        len: 2,
    };
    assert_eq!(image.borrow().reads, [probe]);
    image.borrow_mut().reads.clear();
    assert!(handle.verify_standard().is_ok());
    assert_eq!(image.borrow().reads, [probe]);

    image.borrow_mut().reads.clear();
    assert!(handle.identity().is_ok());
    let image = image.borrow();
    assert_eq!(
        image.reads.first(),
        Some(&ReadRequest {
            slave_addr: 0x50,
            page: 0,
            bank: 0,
            offset: 1,
            len: 1,
        })
    );
    assert!(image.reads[1..].iter().any(|r| r.offset >= 128));
}

#[test]
fn live_cmis_revision_swap_stops_before_upper_page_or_clearing_reads() {
    assert_cmis_swap([0x18, 0x53]);
}

#[test]
fn live_cmis_to_qsfp28_swap_stops_before_upper_page_or_clearing_reads() {
    assert_cmis_swap([0x11, 0x08]);
}

#[test]
fn clearing_uncertainty_distinguishes_passive_verify_from_clearing_read() {
    let (mut handle, image) = open_image(Image::cmis());
    image.borrow_mut().fail_at = Some(0);
    let verify_err = handle.verify_standard().unwrap_err();
    assert_eq!(verify_err.kind(), ErrorKind::Transport, "{verify_err}");
    assert!(!verify_err
        .message()
        .contains("may have caused: clear_on_read"));

    let prelude_err = handle.field_clearing(CLEAR_FIELD, None).unwrap_err();
    assert_eq!(prelude_err.kind(), ErrorKind::Transport, "{prelude_err}");
    assert!(!prelude_err.message().contains("may have caused"));

    image.borrow_mut().fail_at = Some(8);
    let clear_err = handle.field_clearing(CLEAR_FIELD, None).unwrap_err();
    assert_eq!(clear_err.kind(), ErrorKind::Transport, "{clear_err}");
    assert!(clear_err
        .message()
        .contains("may have caused: clear_on_read"));
    assert!(!clear_err.message().contains("fixture transport failure"));
}

#[test]
fn live_sfp_uses_a0h_compliance_byte_not_byte_one() {
    let mut bytes = vec![0; 128];
    bytes[0] = 0x03;
    bytes[94] = 0x0a;
    let (mut handle, image) = open_image(Image::from_lower(bytes));
    assert_eq!(handle.standard().family, Family::Sff8472);
    image.borrow_mut().pages.get_mut(&(0, 0)).unwrap()[1] = 0xff;
    assert!(handle.verify_standard().is_ok());
    assert!(handle.identity().is_ok());

    image.borrow_mut().pages.get_mut(&(0, 0)).unwrap()[94] = 0x09;
    image.borrow_mut().reads.clear();
    assert_eq!(
        handle.verify_standard().unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    let probe = ReadRequest {
        slave_addr: 0xa0,
        page: 0,
        bank: 0,
        offset: 0,
        len: 1,
    };
    assert_eq!(
        image.borrow().reads,
        [
            probe,
            ReadRequest {
                offset: 94,
                ..probe
            }
        ]
    );
    image.borrow_mut().reads.clear();
    assert_eq!(
        handle.identity().unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        image.borrow().reads,
        [ReadRequest {
            offset: 94,
            ..probe
        }]
    );

    let mut image_mut = image.borrow_mut();
    image_mut.pages.get_mut(&(0, 0)).unwrap()[0] = 0x11;
    image_mut.reads.clear();
    drop(image_mut);
    assert_eq!(
        handle.verify_standard().unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(image.borrow().reads, [probe]);
}

#[test]
fn live_sfp_unqualified_a2_field_checks_a0h_compliance_before_any_a2h_transfer() {
    let mut bytes = vec![0; 128];
    bytes[0] = 0x03;
    bytes[92] = 0x40; // Diagnostics implemented.
    bytes[94] = 0x0a;
    let (mut handle, image) = open_image(Image {
        sfp_diagnostics: vec![0x5a; 256],
        ..Image::from_lower(bytes)
    });
    assert_eq!(handle.standard().family, Family::Sff8472);
    let identifier = ReadRequest {
        slave_addr: 0xa0,
        ..cmis_read(0, 0, 1)
    };
    let header = [
        identifier,
        ReadRequest {
            offset: 94,
            ..identifier
        },
    ];

    let query = |handle: &mut Xcvr| handle.field_clearing("power_level_operation_state", None);
    image.borrow_mut().reads.clear();
    assert_eq!(query(&mut handle).unwrap().value, FieldData::Raw(1));
    assert_eq!(
        image.borrow().reads,
        [
            header[0],
            header[1],
            ReadRequest {
                slave_addr: 0xa2,
                offset: 118,
                ..identifier
            }
        ]
    );

    image.borrow_mut().pages.get_mut(&(0, 0)).unwrap()[94] = 0x09;
    image.borrow_mut().reads.clear();
    let result = query(&mut handle);
    assert_eq!(image.borrow().reads, header);
    assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidData);

    image.borrow_mut().pages.get_mut(&(0, 0)).unwrap()[0] = 0x11;
    image.borrow_mut().reads.clear();
    let result = query(&mut handle);
    assert_eq!(image.borrow().reads, [identifier]);
    assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidData);
}

fn snapshot(offset: u8, bytes: &[u8]) -> Snapshot {
    Snapshot {
        generation: ModuleGeneration(0),
        epoch: CacheEpoch(0),
        validity_interval: (MonoTime(0), MonoTime(0)),
        ranges: vec![RangeObservation {
            range: Range {
                address: 0x50,
                bank: 0,
                page: 0,
                offset,
                len: bytes.len() as u16,
            },
            outcome: RangeOutcome::Bytes(bytes.to_vec()),
            stamp: ObservationStamp {
                generation: ModuleGeneration(0),
                epoch: CacheEpoch(0),
                started_at: MonoTime(0),
                completed_at: MonoTime(0),
                source: ObservationSource::Supplied,
                freshness: Freshness::Fresh,
                consumed_effects: Vec::new(),
            },
            requester: ReadRequester::PassiveInspection,
        }],
    }
}

#[test]
fn pure_decoders_reject_independently_supplied_contradicting_bytes() {
    let standard = pure::standard(&snapshot(0, &[0x18, 0x40]), OpenOptions::default()).unwrap();
    for view in [
        snapshot(0, &[0x11]),
        snapshot(0, &[0xff]),
        snapshot(1, &[0x53]),
    ] {
        assert_eq!(
            pure::identity(standard, &view).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            pure::status(standard, &view).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            pure::readings(standard, &view).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            pure::health(standard, &view).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            pure::vdm(standard, &view).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            pure::firmware(standard, &view).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            pure::latched_flags(standard, &view).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "openxcvr-safety-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn open_path_refuses_dev_zero() {
    let error = open_path("/dev/zero", OpenOptions::default())
        .err()
        .unwrap();
    assert_eq!(error.kind(), ErrorKind::Transport, "{error}");
    assert!(error.message().contains("regular capture file"), "{error}");
}

#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
#[test]
fn open_path_refuses_a_fifo_without_a_writer() {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let temp = Temp::new();
    let path = temp.0.join("capture.bin");
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    // The C string lives through mkfifo, which only creates the named pipe.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let error = open_path(&path, OpenOptions::default()).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::Transport, "{error}");
    assert!(error.message().contains("regular capture file"), "{error}");
}

#[test]
fn open_path_refuses_oversize_dense_and_labelled_captures() {
    use std::io::Write;

    let temp = Temp::new();
    for name in ["capture.bin", "capture.lower.bin"] {
        let path = temp.0.join(name);
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(&[0x18, 0x40]).unwrap();
        file.set_len(2 * 1024 * 1024 + 1).unwrap();
        let error = open_path(&path, OpenOptions::default()).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidRequest, "{error}");
        assert!(error.message().contains("too large"), "{error}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn open_eeprom_keeps_a_read_only_descriptor_even_on_a_writable_file() {
    use openxcvr::open_eeprom;
    use std::os::unix::fs::{FileExt, PermissionsExt};

    let temp = Temp::new();
    let path = temp.0.join("eeprom");
    let mut bytes = vec![0; 32896];
    bytes[..2].copy_from_slice(&[0x18, 0x40]);
    fs::write(&path, &bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(fs::OpenOptions::new().write(true).open(&path).is_ok());
    let mut handle = open_eeprom(&path, OpenOptions::default()).unwrap();
    assert_eq!(handle.standard().reported_revision, 0x40);
    assert!(handle.identity().is_ok());

    // Inspect the live descriptor rather than inferring access from permissions
    // or unchanged contents, neither of which proves a read-only open.
    let path = path.canonicalize().unwrap();
    let flags: Vec<_> = fs::read_dir("/proc/self/fd")
        .unwrap()
        .flatten()
        .filter_map(|entry| {
            (fs::read_link(entry.path()).ok()? == path).then(|| {
                let info =
                    fs::read_to_string(Path::new("/proc/self/fdinfo").join(entry.file_name()))
                        .unwrap();
                u32::from_str_radix(
                    info.lines()
                        .find_map(|line| line.strip_prefix("flags:\t"))
                        .unwrap(),
                    8,
                )
                .unwrap()
            })
        })
        .collect();
    assert_eq!(flags.len(), 1, "expected the handle's EEPROM descriptor");
    assert_eq!(flags[0] & 0o3, 0, "descriptor is not open read-only");

    // A library-opened device handle must also recheck the current header.
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .write_all_at(&[0x53], 1)
        .unwrap();
    assert_eq!(
        handle.identity().unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn step_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<openxcvr::Step>();
}
