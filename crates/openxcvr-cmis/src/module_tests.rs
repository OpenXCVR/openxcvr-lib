use super::*;
use crate::ctx::Ctx;
use openxcvr_core::{DetectError, Rev};
use std::rc::Rc;

#[test]
fn with_ctx_performs_no_transport_calls() {
    struct NoIo;
    impl Transport for NoIo {
        fn read(&mut self, _: u8, _: u8, _: u8, _: u8, _: &mut [u8]) -> Result<(), ModuleError> {
            panic!("unexpected read")
        }
        fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
            panic!("unexpected write")
        }
        fn probe(&mut self) -> Result<(), ModuleError> {
            panic!("unexpected probe")
        }
    }
    impl CmisTransport for NoIo {}
    assert_eq!(
        CmisModule::with_ctx(
            NoIo,
            Ctx {
                detected_rev: Rev::CMIS_5_3
            }
        )
        .detected_rev(),
        Rev::CMIS_5_3
    );
}

/// One representative named Lower-memory fixture per admitted CMIS
/// revision — the same corpus tests/dispatch_by_rev.rs pins the
/// revision byte on. Synthetic fixtures are corpus parity evidence,
/// NOT live-optic qualification; type/name parity is not physical
/// semantics qualification.
const REV_FIXTURES: [(&str, Rev); 7] = [
    ("synthetic-cmis-3-0-qsfp-dd", Rev::CMIS_3_0),
    ("fboss-cmis-4-0-qsfpdd-400g-dr4", Rev::CMIS_4_0),
    ("fboss-cmis-5-0-osfp-2x400g-fr4", Rev::CMIS_5_0),
    ("fboss-cmis-5-1-osfp-2x800g-dr4", Rev::CMIS_5_1),
    ("synthetic-cmis-5-2-qsfp-dd", Rev::CMIS_5_2),
    ("fboss-cmis-5-3-osfp-800g-zr", Rev::CMIS_5_3),
    ("synthetic-cmis-5-4-qsfp-dd-vdm", Rev::CMIS_5_4),
];

pub(crate) fn fixture_lower(stem: &str) -> [u8; 128] {
    let path = format!("../../tests/fixtures/cmis/{stem}.lower.bin");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("could not read {path}: {e}"));
    bytes
        .try_into()
        .unwrap_or_else(|v: Vec<u8>| panic!("{path}: expected 128 bytes, got {}", v.len()))
}

/// Recorded Transport operation: (op, page, offset, length), shared so
/// the log survives the transport being consumed by `CmisModule::new`.
type OpLog = Rc<RefCell<Vec<(&'static str, u8, u8, usize)>>>;

/// Deterministic supplied transport: a fixed 256-byte image (Lower + one
/// upper page) with every Transport read/write recorded. Reads past the
/// image are served as zeroes so upper-page consumers stay deterministic.
struct CountingTransport {
    image: [u8; 256],
    monitor_support: u8,
    log: OpLog,
}

impl CountingTransport {
    fn new(lower: [u8; 128]) -> (Self, OpLog) {
        let mut image = [0u8; 256];
        image[..128].copy_from_slice(&lower);
        let log = Rc::new(RefCell::new(Vec::new()));
        (
            Self {
                image,
                monitor_support: 0x03,
                log: Rc::clone(&log),
            },
            log,
        )
    }
}

impl Transport for CountingTransport {
    fn read(
        &mut self,
        _slave_addr: u8,
        page: u8,
        _bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        self.log
            .borrow_mut()
            .push(("read", page, offset, buf.len()));
        if (page, offset, buf.len()) == (1, 159, 1) {
            buf[0] = self.monitor_support;
            return Ok(());
        }
        let start = if offset < 128 {
            offset as usize
        } else {
            128 + page as usize * 128 + (offset as usize - 128)
        };
        for (i, b) in buf.iter_mut().enumerate() {
            *b = self.image.get(start + i).copied().unwrap_or(0);
        }
        Ok(())
    }

    fn write(
        &mut self,
        _slave_addr: u8,
        page: u8,
        _bank: u8,
        offset: u8,
        data: &[u8],
    ) -> Result<(), ModuleError> {
        self.log
            .borrow_mut()
            .push(("write", page, offset, data.len()));
        Ok(())
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
}
impl CmisTransport for CountingTransport {}

#[derive(Debug, PartialEq, Eq, Clone)]
enum SpyOp {
    Read {
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        len: usize,
    },
    Write {
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        len: usize,
    },
    Probe,
}

type SpyLog = Rc<RefCell<Vec<SpyOp>>>;

/// Test-only dedicated spy wrapping CountingTransport to record full
/// transport tuples (slave_addr, page, bank, offset, len) and writes/probes
/// without disturbing existing CountingTransport/Lower test assertions.
struct Page00SpyTransport {
    inner: CountingTransport,
    spy_log: SpyLog,
    shared_image: Rc<RefCell<[u8; 256]>>,
    fault_on_page00: bool,
}

impl Page00SpyTransport {
    fn new(lower: [u8; 128]) -> (Self, OpLog, SpyLog, Rc<RefCell<[u8; 256]>>) {
        let mut image = [0u8; 256];
        image[..128].copy_from_slice(&lower);
        Self::from_256(image)
    }

    fn from_256(image: [u8; 256]) -> (Self, OpLog, SpyLog, Rc<RefCell<[u8; 256]>>) {
        let shared_image = Rc::new(RefCell::new(image));
        let log = Rc::new(RefCell::new(Vec::new()));
        let inner = CountingTransport {
            monitor_support: 0x03,
            image,
            log: Rc::clone(&log),
        };
        let spy_log = Rc::new(RefCell::new(Vec::new()));
        (
            Self {
                inner,
                spy_log: Rc::clone(&spy_log),
                shared_image: Rc::clone(&shared_image),
                fault_on_page00: false,
            },
            log,
            spy_log,
            shared_image,
        )
    }
}

impl Transport for Page00SpyTransport {
    fn read(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        self.spy_log.borrow_mut().push(SpyOp::Read {
            slave_addr,
            page,
            bank,
            offset,
            len: buf.len(),
        });
        if self.fault_on_page00 && page == 0x00 && offset == 128 {
            return Err(ModuleError::Io("injected page 00h failure".into()));
        }
        self.inner.image = *self.shared_image.borrow();
        self.inner.read(slave_addr, page, bank, offset, buf)
    }

    fn write(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> Result<(), ModuleError> {
        self.spy_log.borrow_mut().push(SpyOp::Write {
            slave_addr,
            page,
            bank,
            offset,
            len: data.len(),
        });
        self.inner.write(slave_addr, page, bank, offset, data)
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        self.spy_log.borrow_mut().push(SpyOp::Probe);
        self.inner.probe()
    }
}
impl CmisTransport for Page00SpyTransport {}

fn synthetic_page00_identity_bytes() -> [u8; 128] {
    let mut buf = [0u8; 128];
    // buf[1..17]: vendor_name = "PETABIT-SCALE   " (16 bytes, ASCII space padded)
    buf[1..17].copy_from_slice(b"PETABIT-SCALE   ");
    // buf[17..20]: vendor_oui = [0x00, 0x1A, 0x2B]
    buf[17..20].copy_from_slice(&[0x00, 0x1A, 0x2B]);
    // buf[20..36]: vendor_pn = "PS-400G-DR4\0\0\0\0\0" (16 bytes, NUL padded)
    buf[20..36].copy_from_slice(b"PS-400G-DR4\0\0\0\0\0");
    // buf[36..38]: vendor_rev = "A1"
    buf[36..38].copy_from_slice(b"A1");
    // buf[38..54]: vendor_sn = "SN1234567890ABCD"
    buf[38..54].copy_from_slice(b"SN1234567890ABCD");
    // buf[54..56]: date_code_year = "26"
    buf[54..56].copy_from_slice(b"26");
    // buf[56..58]: date_code_month = "04"
    buf[56..58].copy_from_slice(b"04");
    // buf[58..60]: date_code_day_of_month = "15"
    buf[58..60].copy_from_slice(b"15");
    // buf[60..62]: date_code_lot_code = "L1"
    buf[60..62].copy_from_slice(b"L1");
    buf
}

fn counted_module(lower: [u8; 128]) -> (CmisModule<CountingTransport>, OpLog) {
    let (t, log) = CountingTransport::new(lower);
    let m = CmisModule::new(t).expect("CMIS detect");
    (m, log)
}

fn module_from_fixture(stem: &str) -> CmisModule<CountingTransport> {
    let (m, _log) = counted_module(fixture_lower(stem));
    m
}

/// The ten Lower fields this module consumes, compared field-by-field
/// against the corresponding ACTUAL generated revision reader decoding
/// the same bytes. Compiles against the union view (pre-dispatch) and the
/// common projection (post-dispatch) alike — the field names and types
/// are identical in both.
macro_rules! assert_common_fields {
    ($lower:expr, $direct:expr) => {{
        let (l, d) = ($lower, $direct);
        assert_eq!(
            l.sff8024_identifier, d.sff8024_identifier,
            "sff8024_identifier"
        );
        assert_eq!(l.cmis_revision, d.cmis_revision, "cmis_revision");
        assert_eq!(l.memory_model, d.memory_model, "memory_model");
        assert_eq!(
            l.interrupt_deasserted, d.interrupt_deasserted,
            "interrupt_deasserted"
        );
        assert_eq!(
            l.temp_mon_high_alarm_flag, d.temp_mon_high_alarm_flag,
            "temp_mon_high_alarm_flag"
        );
        assert_eq!(
            l.temp_mon_low_alarm_flag, d.temp_mon_low_alarm_flag,
            "temp_mon_low_alarm_flag"
        );
        assert_eq!(
            l.vcc_mon_high_alarm_flag, d.vcc_mon_high_alarm_flag,
            "vcc_mon_high_alarm_flag"
        );
        assert_eq!(
            l.vcc_mon_low_alarm_flag, d.vcc_mon_low_alarm_flag,
            "vcc_mon_low_alarm_flag"
        );
        assert_eq!(l.temp_mon_value, d.temp_mon_value, "temp_mon_value");
        assert_eq!(l.vcc_mon_voltage, d.vcc_mon_voltage, "vcc_mon_voltage");
    }};
}

/// Public single-read outputs against the corresponding generated
/// revision reader's values, conversion arithmetic unchanged.
macro_rules! assert_public_matches_reader {
    ($m:expr, $direct:expr, $stem:expr) => {{
        let d = $direct;
        assert_eq!(
            $m.identifier().unwrap(),
            d.sff8024_identifier.repr(),
            "{}: identifier",
            $stem
        );
        assert_eq!(
            $m.cmis_revision().unwrap(),
            d.cmis_revision,
            "{}: cmis_revision",
            $stem
        );
        assert_eq!(
            $m.temperature_celsius().unwrap(),
            match (d.cmis_revision, d.temp_mon_value) {
                (0x54, -32768) => None,
                (_, raw) => Some(raw as f32 / 256.0),
            },
            "{}: temperature_celsius",
            $stem
        );
        assert_eq!(
            $m.supply_voltage_v().unwrap(),
            match (d.cmis_revision, d.vcc_mon_voltage) {
                (0x54, 0) => None,
                (_, raw) => Some(raw as f32 * 0.0001),
            },
            "{}: supply_voltage_v",
            $stem
        );
    }};
}

/// Dispatch oracle: the type recorded at the real `read_lower` boundary
/// must be the frozen revision's generated reader type, on BOTH sides
/// compiler-derived (`type_name_of_val` of the actually decoded page vs
/// `type_name` of the concrete generated type). Not a rev label, not a
/// hand-written string.
#[test]
fn read_lower_dispatches_the_revision_specialised_generated_decoder() {
    for (stem, rev) in REV_FIXTURES {
        let m = module_from_fixture(stem);
        assert_eq!(m.detected_rev(), rev, "{stem}: frozen rev from Lower:1");
        let _ = take_decoded_lower_types(); // isolate this read's record
        m.read_lower(&[(0, 128)])
            .unwrap_or_else(|e| panic!("{stem}: read_lower: {e:?}"));
        let recorded = take_decoded_lower_types();
        assert_eq!(
            recorded.len(),
            1,
            "{stem}: exactly one Lower decode per read_lower, got {recorded:?}"
        );
        let expected = match rev {
            Rev::CMIS_3_0 => std::any::type_name::<crate::generated::v3_0::CmisLowerMemory>(),
            Rev::CMIS_4_0 => std::any::type_name::<crate::generated::v4_0::CmisLowerMemory>(),
            Rev::CMIS_5_0 => std::any::type_name::<crate::generated::v5_0::CmisLowerMemory>(),
            Rev::CMIS_5_1 => std::any::type_name::<crate::generated::v5_1::CmisLowerMemory>(),
            Rev::CMIS_5_2 => std::any::type_name::<crate::generated::v5_2::CmisLowerMemory>(),
            Rev::CMIS_5_3 => std::any::type_name::<crate::generated::v5_3::CmisLowerMemory>(),
            Rev::CMIS_5_4 => std::any::type_name::<crate::generated::v5_4::CmisLowerMemory>(),
            other => panic!("{stem}: unexpected rev {other:?}"),
        };
        assert_eq!(
            recorded[0], expected,
            "{stem}: read_lower selected the wrong generated decoder"
        );
    }
}

/// Defensive inner boundary: a ctx frozen to a rev with no generated
/// reader (here 5.5, a not-yet-specified revision whose rev byte is
/// 0x55) is refused BEFORE the data read — zero Transport I/O. The
/// public constructor remains the unknown-revision gate; this covers a
/// hand-built foreign ctx reaching the private boundary anyway.
#[test]
fn read_lower_refuses_an_unadmitted_frozen_rev_before_the_data_read() {
    let (t, log) = CountingTransport::new([0u8; 128]);
    let m = CmisModule {
        transport: RefCell::new(t),
        ctx: Ctx {
            detected_rev: Rev::parse_cmis("5.5").expect("parse 5.5"),
        },
    };
    match m.read_lower(&[(0, 128)]) {
        Err(ModuleError::Unsupported) => {}
        other => panic!("expected Err(ModuleError::Unsupported), got {other:?}"),
    }
    assert!(
        log.borrow().is_empty(),
        "decoder refusal must precede the data read; Transport saw {:?}",
        log.borrow()
    );
}

/// Unknown rev byte 0x55 (CMIS 5.5): construction performs exactly the
/// required detection read (Lower byte 1) and refuses with no
/// later reads and no writes. Not "before any I/O" — the detection read
/// happens.
#[test]
fn construction_with_rev_byte_55h_stops_after_the_detection_read() {
    let mut lower = [0u8; 128];
    lower[0] = 0x18;
    lower[1] = 0x55;
    let (t, log) = CountingTransport::new(lower);
    match CmisModule::new(t) {
        Err(DetectError::UnsupportedRev {
            detected_byte: 0x55,
            ..
        }) => {}
        Err(other) => panic!("expected UnsupportedRev(0x55), got {other:?}"),
        Ok(_) => panic!("expected UnsupportedRev(0x55), but construction succeeded"),
    }
    assert_eq!(
        *log.borrow(),
        vec![("read", 0x00, 1, 1)],
        "exactly the detection read; nothing after the refusal"
    );
}

/// Field-for-field agreement between `read_lower`'s ten consumed fields
/// and the corresponding revision's ACTUAL generated reader decoding the
/// same fixture bytes.
#[test]
fn read_lower_common_fields_match_the_revision_generated_reader() {
    for (stem, rev) in REV_FIXTURES {
        let bytes = fixture_lower(stem);
        let m = module_from_fixture(stem);
        let lower = m
            .read_lower(&[(0, 128)])
            .unwrap_or_else(|e| panic!("{stem}: read_lower: {e:?}"));
        match rev {
            Rev::CMIS_3_0 => assert_common_fields!(
                lower,
                crate::generated::v3_0::CmisLowerMemory::decode(&bytes)
            ),
            Rev::CMIS_4_0 => assert_common_fields!(
                lower,
                crate::generated::v4_0::CmisLowerMemory::decode(&bytes)
            ),
            Rev::CMIS_5_0 => assert_common_fields!(
                lower,
                crate::generated::v5_0::CmisLowerMemory::decode(&bytes)
            ),
            Rev::CMIS_5_1 => assert_common_fields!(
                lower,
                crate::generated::v5_1::CmisLowerMemory::decode(&bytes)
            ),
            Rev::CMIS_5_2 => assert_common_fields!(
                lower,
                crate::generated::v5_2::CmisLowerMemory::decode(&bytes)
            ),
            Rev::CMIS_5_3 => assert_common_fields!(
                lower,
                crate::generated::v5_3::CmisLowerMemory::decode(&bytes)
            ),
            Rev::CMIS_5_4 => assert_common_fields!(
                lower,
                crate::generated::v5_4::CmisLowerMemory::decode(&bytes)
            ),
            other => panic!("{stem}: unexpected rev {other:?}"),
        }
    }
}

/// Public single-read outputs equal the matching revision reader's
/// values (conversion arithmetic unchanged), with the one-read footprint
/// asserted in the same pass.
#[test]
fn lower_public_outputs_match_the_revision_generated_reader() {
    for (stem, rev) in REV_FIXTURES {
        let bytes = fixture_lower(stem);
        let (m, log) = counted_module(bytes);
        log.borrow_mut().clear(); // drop the constructor's detection read
        match rev {
            Rev::CMIS_3_0 => assert_public_matches_reader!(
                m,
                crate::generated::v3_0::CmisLowerMemory::decode(&bytes),
                stem
            ),
            Rev::CMIS_4_0 => assert_public_matches_reader!(
                m,
                crate::generated::v4_0::CmisLowerMemory::decode(&bytes),
                stem
            ),
            Rev::CMIS_5_0 => assert_public_matches_reader!(
                m,
                crate::generated::v5_0::CmisLowerMemory::decode(&bytes),
                stem
            ),
            Rev::CMIS_5_1 => assert_public_matches_reader!(
                m,
                crate::generated::v5_1::CmisLowerMemory::decode(&bytes),
                stem
            ),
            Rev::CMIS_5_2 => assert_public_matches_reader!(
                m,
                crate::generated::v5_2::CmisLowerMemory::decode(&bytes),
                stem
            ),
            Rev::CMIS_5_3 => assert_public_matches_reader!(
                m,
                crate::generated::v5_3::CmisLowerMemory::decode(&bytes),
                stem
            ),
            Rev::CMIS_5_4 => assert_public_matches_reader!(
                m,
                crate::generated::v5_4::CmisLowerMemory::decode(&bytes),
                stem
            ),
            other => panic!("{stem}: unexpected rev {other:?}"),
        }
        assert_eq!(
            *log.borrow(),
            [
                ("read", 0, 0, 1),
                ("read", 0, 1, 1),
                ("read", 0, 2, 1),
                ("read", 1, 159, 1),
                ("read", 0, 14, 2),
                ("read", 0, 2, 1),
                ("read", 1, 159, 1),
                ("read", 0, 16, 2),
            ],
            "{stem}: only the required fields are read"
        );
    }
}

#[test]
fn lower_monitor_missing_codes_are_specific_to_cmis54() {
    for (stem, rev) in REV_FIXTURES {
        let mut lower = fixture_lower(stem);
        lower[14..18].copy_from_slice(&[0x80, 0, 0, 0]);
        let (m, log) = counted_module(lower);
        log.borrow_mut().clear();
        let expected = if rev == Rev::CMIS_5_4 {
            (None, None)
        } else {
            (Some(-128.0), Some(0.0))
        };
        assert_eq!(
            (
                m.temperature_celsius().unwrap(),
                m.supply_voltage_v().unwrap()
            ),
            expected,
            "{stem}"
        );
        assert_eq!(
            *log.borrow(),
            [
                ("read", 0, 2, 1),
                ("read", 1, 159, 1),
                ("read", 0, 14, 2),
                ("read", 0, 2, 1),
                ("read", 1, 159, 1),
                ("read", 0, 16, 2)
            ]
        );
    }
}

#[test]
fn cmis54_lower_monitors_omit_only_their_own_missing_code() {
    let mut lower = fixture_lower("synthetic-cmis-5-4-qsfp-dd-vdm");
    lower[14..18].copy_from_slice(&[0x80, 0, 0, 1]);
    let (m, _) = counted_module(lower);
    assert_eq!(m.temperature_celsius().unwrap(), None);
    assert_eq!(m.supply_voltage_v().unwrap(), Some(0.0001));

    lower[14..18].copy_from_slice(&[0x80, 1, 0, 0]);
    let (m, _) = counted_module(lower);
    assert_eq!(m.temperature_celsius().unwrap(), Some(-32767.0 / 256.0));
    assert_eq!(m.supply_voltage_v().unwrap(), None);
}

#[test]
fn opening_and_passive_reads_do_not_consume_lower_latches() {
    let mut lower = fixture_lower("fboss-cmis-4-0-qsfpdd-400g-dr4");
    lower[8..14].fill(0xff);
    lower[14..18].copy_from_slice(&[0x19, 0, 0x80, 0xe8]);
    let (mut t, log) = CountingTransport::new(lower);
    t.image[210] = 0xf0; // four unsupported media lanes
    let m = CmisModule::new(t).unwrap();
    assert_eq!(m.temperature_celsius().unwrap(), Some(25.0));
    assert!((m.supply_voltage_v().unwrap().unwrap() - 3.3).abs() < 0.00001);
    assert_eq!(m.lane_count().unwrap(), 4);
    assert_eq!(
        *log.borrow(),
        [
            ("read", 0, 1, 1),
            ("read", 0, 2, 1),
            ("read", 1, 159, 1),
            ("read", 0, 14, 2),
            ("read", 0, 2, 1),
            ("read", 1, 159, 1),
            ("read", 0, 16, 2),
            ("read", 0, 2, 1),
            ("read", 0, 210, 1),
        ]
    );
}

#[test]
fn flat_memory_has_no_module_monitor_samples() {
    let mut lower = [0; 128];
    lower[1] = 0x53;
    lower[2] = 0x80;
    lower[14..18].fill(0xff);
    let (m, log) = counted_module(lower);
    assert_eq!(m.temperature_celsius().unwrap(), None);
    assert_eq!(m.supply_voltage_v().unwrap(), None);
    assert_eq!(
        *log.borrow(),
        [("read", 0, 1, 1), ("read", 0, 2, 1), ("read", 0, 2, 1)]
    );
}

#[test]
fn paged_monitors_honor_independent_support_bits() {
    let mut lower = [0; 128];
    lower[1] = 0x53;
    lower[14..18].copy_from_slice(&[0x19, 0, 0x80, 0xe8]);
    let (mut t, log) = CountingTransport::new(lower);
    t.monitor_support = 0x02; // Vcc only
    let m = CmisModule::new(t).unwrap();
    assert_eq!(m.temperature_celsius().unwrap(), None);
    assert!((m.supply_voltage_v().unwrap().unwrap() - 3.3).abs() < 0.00001);
    assert!(!log.borrow().contains(&("read", 0, 14, 2)));
}

/// CMIS 4.0: byte 2 bit 6 is reserved in 4.0 (`stepped_config_only`
/// exists only since 5.0), so toggling it must preserve every public
/// value. PRESERVATION coverage — expected to pass on the pre-dispatch
/// baseline too; it is not a newly fixed public-output bug.
#[test]
fn cmis_4_0_reserved_byte2_bit6_toggling_preserves_public_values() {
    let base = fixture_lower("fboss-cmis-4-0-qsfpdd-400g-dr4");
    let mut toggled = base;
    toggled[2] ^= 0x40;

    let (m0, _l0) = counted_module(base);
    let (m1, _l1) = counted_module(toggled);
    assert_eq!(
        m0.identifier().unwrap(),
        m1.identifier().unwrap(),
        "identifier"
    );
    assert_eq!(
        m0.cmis_revision().unwrap(),
        m1.cmis_revision().unwrap(),
        "cmis_revision"
    );
    assert_eq!(
        m0.temperature_celsius().unwrap(),
        m1.temperature_celsius().unwrap(),
        "temperature_celsius"
    );
    assert_eq!(
        m0.supply_voltage_v().unwrap(),
        m1.supply_voltage_v().unwrap(),
        "supply_voltage_v"
    );
    assert_eq!(
        m0.lane_count().unwrap(),
        m1.lane_count().unwrap(),
        "lane_count"
    );
    // Both transports zero the upper pages, so per-lane flags agree
    // trivially; assert the lower-derived module flags explicitly.
    let f0 = m0.flags().unwrap();
    let f1 = m1.flags().unwrap();
    assert_eq!(f0.data_not_ready, f1.data_not_ready);
    assert_eq!(f0.interrupt_asserted, f1.interrupt_asserted);
    assert_eq!(f0.temp_high_alarm, f1.temp_high_alarm);
    assert_eq!(f0.temp_low_alarm, f1.temp_low_alarm);
    assert_eq!(f0.supply_high_alarm, f1.supply_high_alarm);
    assert_eq!(f0.supply_low_alarm, f1.supply_low_alarm);
}

/// CMIS 3.0 Table 66 reserves raw DP-state nibbles 0h and 5h..Fh; only
/// 1h Deactivated, 2h Init, 3h Deinit, 4h Activated are named. On a
/// module whose frozen detected rev is CMIS 3.0, the public per-lane
/// `dp_state` label must therefore render raw 5/6/7 with the
/// version-neutral `Unknown<n>` fallback — the same reserved-state
/// interpretation the revision-qualified public adapter
/// `DpState::from_nibble_for_rev` yields for pre-4.0 modules (it
/// returns semantic `DpState` variants, NOT strings) — NOT with the
/// CMIS 4.0+ names (DPTxTurnOn/DPTxTurnOff/DPInitialized) that the
/// unversioned generated Page 11h enum ascribes to those nibbles.
///
/// Matrix: every raw nibble 0..=15 × all 8 lanes against a literal
/// want-table (Table 66 names for 1..4, the established `Reserved0`
/// display for 0, and the `Unknown<n>` fallback for 5..15). Catches:
/// `lanes()` rendering a 3.0 module's reserved nibbles 5h/6h/7h with
/// latest-revision generated names instead of the `Unknown<n>`
/// fallback (or `lanes()`/detect-once no longer succeeding at all).
///
/// Input provenance: Lower 128 bytes are the synthetic CMIS 3.0 fixture
/// (header `18 30 00 00`: byte 1 = 0x30, byte 2 bit 7 = 0 → paged
/// memory), served through the real `BufTransport` constructor path; the
/// first four Page 11h bytes carry each raw state duplicated across
/// both nibbles (`raw | raw << 4`), so all 8 lanes hold that state
/// without assuming a nibble order. Page 01h and all other bytes are
/// zeros — a deterministic test input, not a claim about a physical
/// module. Expected values are hand-derived literals (Table 66 + the
/// existing `Unknown<n>` public fallback), never a helper under test.
#[test]
fn cmis_3_0_lanes_render_reserved_dp_states_as_unknown_fallback() {
    // want[raw] = expected public dp_state label for that raw nibble on
    // CMIS 3.0: 0h reserved display, 1h-4h Table 66 names, 5h-Fh
    // reserved → Unknown<n> fallback. Hand-derived literals.
    let want = [
        "Reserved0",
        "DpDeactivated",
        "DpInit",
        "DpDeinit",
        "DpActivated",
        "Unknown5",
        "Unknown6",
        "Unknown7",
        "Unknown8",
        "Unknown9",
        "Unknown10",
        "Unknown11",
        "Unknown12",
        "Unknown13",
        "Unknown14",
        "Unknown15",
    ];
    // Collect across all 16 raw states x 8 lanes so the single final
    // assertion observes EVERY wrong rendering, not just the first
    // failing lane.
    let mut mismatches = Vec::new();
    for raw in 0u8..=15 {
        // Both nibbles of the four Page 11h state bytes carry `raw`
        // (no nibble-order assumption).
        let state_bytes = raw | (raw << 4);
        // Lower (128) + Upper pages 00h..11h in BufTransport's flat
        // layout: page 0xNN lives at 128 + NN*128, so 2432 bytes cover
        // the Lower read, Page 11h (dp-state bytes) and Page 01h (bias
        // multiplier — zeros → ×1) that `lanes()` reads.
        let mut image = vec![0u8; 128 + 0x12 * 128];
        image[..128].copy_from_slice(&fixture_lower("synthetic-cmis-3-0-qsfp-dd"));
        let page_11h = 128 + 0x11 * 128;
        image[page_11h..page_11h + 4].fill(state_bytes);

        let m = CmisModule::from_bytes(&image).expect("CMIS 3.0 detect");
        assert_eq!(
            m.detected_rev(),
            Rev::CMIS_3_0,
            "constructor must freeze the detect-once rev from Lower:1 = 0x30"
        );
        let lanes = m.lanes().unwrap_or_else(|e| panic!("lanes(): {e:?}"));
        assert_eq!(lanes.len(), 8, "Page 11h reports a full 8-lane block");
        let expected = want[raw as usize];
        for (i, lane) in lanes.iter().enumerate() {
            let actual = lane.dp_state.as_deref();
            if actual != Some(expected) {
                mismatches.push(format!(
                    "raw {raw:#04x} lane {}: actual {actual:?}, expected {expected:?} \
                     (per the CMIS 3.0 Table 66 want-matrix for this raw nibble)",
                    i + 1,
                ));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} dp_state mismatch(es) across raw 0..=15 x 8 lanes:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

/// Preservation matrix for CMIS 4.0+ modules: `from_nibble_for_rev`
/// selects the CMIS 4.0 Table 8-58 interpretation for every frozen rev
/// ≥ 4.0, so the public per-lane `dp_state` labels must stay exactly
/// the unversioned generated Page 11h enum's current names for ALL
/// 16 raw nibbles × 8 lanes — literal `Reserved0` for 0h, the
/// Table 8-58 names for 1h..7h (including DPTxTurnOn/DPTxTurnOff/
/// DPInitialized for raw 5/6/7) and `Unknown<n>` for 8h..Fh. The
/// pre-4.0 reserved-nibble fix must not disturb any of these labels.
///
/// Uses the existing `REV_FIXTURES` rev case list (4.0/5.0/5.1/5.2/5.3
/// lower fixtures, the 3.0 row is covered by the matrix test above)
/// with the real `BufTransport`/`from_bytes` constructor path and the
/// same both-nibble-duplicated Page 11h state bytes; Page 01h and the
/// rest of the image are zeros. Those upper pages are synthetic
/// compatibility inputs on top of the checked-in lower headers — not
/// new protocol or hardware qualification. Expectations are
/// hand-derived literals, never computed via `Dpsm` or generated name
/// helpers under test.
#[test]
fn cmis_4_0_on_lanes_preserve_current_dp_state_names() {
    // want[raw] = current public dp_state label for that raw nibble on
    // any module frozen at rev >= 4.0 (generated Page 11h enum names).
    let want = [
        "Reserved0",
        "DpDeactivated",
        "DpInit",
        "DpDeinit",
        "DpActivated",
        "DpTxTurnOn",
        "DpTxTurnOff",
        "DpInitialized",
        "Unknown8",
        "Unknown9",
        "Unknown10",
        "Unknown11",
        "Unknown12",
        "Unknown13",
        "Unknown14",
        "Unknown15",
    ];
    let mut mismatches = Vec::new();
    for (stem, rev) in REV_FIXTURES {
        if rev < Rev::CMIS_4_0 {
            continue; // pre-4.0 want-matrix covered by the test above
        }
        for raw in 0u8..=15 {
            // Both nibbles of the four Page 11h state bytes carry `raw`
            // (no nibble-order assumption); flat layout as above.
            let state_bytes = raw | (raw << 4);
            let mut image = vec![0u8; 128 + 0x12 * 128];
            image[..128].copy_from_slice(&fixture_lower(stem));
            let page_11h = 128 + 0x11 * 128;
            image[page_11h..page_11h + 4].fill(state_bytes);

            let m = CmisModule::from_bytes(&image)
                .unwrap_or_else(|e| panic!("{stem}: CMIS detect: {e:?}"));
            assert_eq!(
                m.detected_rev(),
                rev,
                "{stem}: constructor must freeze the detect-once rev from Lower:1"
            );
            let lanes = m
                .lanes()
                .unwrap_or_else(|e| panic!("{stem}: lanes(): {e:?}"));
            assert_eq!(
                lanes.len(),
                8,
                "{stem}: Page 11h reports a full 8-lane block"
            );
            let expected = want[raw as usize];
            for (i, lane) in lanes.iter().enumerate() {
                let actual = lane.dp_state.as_deref();
                if actual != Some(expected) {
                    mismatches.push(format!(
                        "{stem} (rev {rev:?}) raw {raw:#04x} lane {}: actual \
                         {actual:?}, expected {expected:?} (current rev >= 4.0 label \
                         must be preserved)",
                        i + 1,
                    ));
                }
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} dp_state mismatch(es) across revs 4.0/5.0/5.1/5.2/5.3 x raw 0..=15 \
         x 8 lanes:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

/// Dispatch oracle: the type recorded at the real `read_page_00h` boundary
/// on the public `vendor_info()` path must be the frozen revision's
/// generated reader type across all 6 admitted revisions, compiler-derived
/// on BOTH sides (`type_name_of_val` of the actually decoded page vs
/// `type_name` of the concrete generated type).
#[test]
fn vendor_info_dispatches_the_revision_specialised_generated_decoder() {
    for (stem, rev) in REV_FIXTURES {
        let m = module_from_fixture(stem);
        assert_eq!(m.detected_rev(), rev, "{stem}: frozen rev from Lower:1");
        let _ = take_decoded_page00_types(); // isolate this read's record
        m.vendor_info()
            .unwrap_or_else(|e| panic!("{stem}: vendor_info: {e:?}"));
        let recorded = take_decoded_page00_types();
        assert_eq!(
            recorded.len(),
            1,
            "{stem}: exactly one Page 00h decode per vendor_info, got {recorded:?}"
        );
        let expected = match rev {
            Rev::CMIS_3_0 => {
                std::any::type_name::<crate::generated::v3_0::CmisPage00hAdministrative>()
            }
            Rev::CMIS_4_0 => {
                std::any::type_name::<crate::generated::v4_0::CmisPage00hAdministrative>()
            }
            Rev::CMIS_5_0 => {
                std::any::type_name::<crate::generated::v5_0::CmisPage00hAdministrative>()
            }
            Rev::CMIS_5_1 => {
                std::any::type_name::<crate::generated::v5_1::CmisPage00hAdministrative>()
            }
            Rev::CMIS_5_2 => {
                std::any::type_name::<crate::generated::v5_2::CmisPage00hAdministrative>()
            }
            Rev::CMIS_5_3 => {
                std::any::type_name::<crate::generated::v5_3::CmisPage00hAdministrative>()
            }
            Rev::CMIS_5_4 => {
                std::any::type_name::<crate::generated::v5_4::CmisPage00hAdministrative>()
            }
            other => panic!("{stem}: unexpected rev {other:?}"),
        };
        assert_eq!(
            recorded[0], expected,
            "{stem}: read_page_00h selected the wrong generated decoder"
        );
    }
}

/// Defensive inner boundary: an unadmitted frozen context (CMIS 5.4, 3.1,
/// 4.1, or non-CMIS family) is refused BEFORE any Transport read and before
/// any decode — zero Transport operations and zero observer recordings.
#[test]
fn vendor_info_refuses_an_unadmitted_frozen_rev_before_the_data_read() {
    let foreign_cases = [
        Rev::parse_cmis("5.5").expect("parse 5.5"),
        Rev::parse_cmis("3.1").expect("parse 3.1"),
        Rev::parse_cmis("4.1").expect("parse 4.1"),
        Rev {
            family: openxcvr_core::rev::Family::Sff8472,
            major: 1,
            minor: 0,
        },
    ];
    for rev in foreign_cases {
        let (t, op_log, spy_log, _shared_img) = Page00SpyTransport::new([0u8; 128]);
        let m = CmisModule {
            transport: RefCell::new(t),
            ctx: Ctx { detected_rev: rev },
        };
        let _ = take_decoded_page00_types();
        match m.vendor_info() {
            Err(ModuleError::Unsupported) => {}
            other => panic!("{rev:?}: expected Err(ModuleError::Unsupported), got {other:?}"),
        }
        assert!(
            spy_log.borrow().is_empty(),
            "{rev:?}: decoder refusal must precede any Transport I/O; spy saw {:?}",
            spy_log.borrow()
        );
        assert!(
            op_log.borrow().is_empty(),
            "{rev:?}: decoder refusal must precede any Transport I/O; op_log saw {:?}",
            op_log.borrow()
        );
        assert!(
            take_decoded_page00_types().is_empty(),
            "{rev:?}: refused revision must not decode"
        );
    }
}

/// Preservation control: independent literal non-zero 9-field identity
/// payload decoded across all 6 admitted revisions preserves exact
/// VendorInfo fields: name, oui, part_number, rev, serial_number,
/// 4-piece concatenated date_code, identifier = None, and ASCII trimming
/// of spaces and NULs.
#[test]
fn vendor_info_preserves_non_zero_identity_fields_and_trimming() {
    let page00 = synthetic_page00_identity_bytes();
    for (stem, rev) in REV_FIXTURES {
        let mut image = [0u8; 256];
        image[..128].copy_from_slice(&fixture_lower(stem));
        image[128..256].copy_from_slice(&page00);

        let (t, _oplog, _spylog, _shared_img) = Page00SpyTransport::from_256(image);
        let m = CmisModule::new(t).expect("CMIS detect");
        assert_eq!(m.detected_rev(), rev);

        let info = m.vendor_info().expect("vendor_info");
        assert_eq!(info.name, "PETABIT-SCALE", "{stem}: name");
        assert_eq!(info.oui, [0x00, 0x1A, 0x2B], "{stem}: oui");
        assert_eq!(info.part_number, "PS-400G-DR4", "{stem}: part_number");
        assert_eq!(info.rev, "A1", "{stem}: rev");
        assert_eq!(
            info.serial_number, "SN1234567890ABCD",
            "{stem}: serial_number"
        );
        assert_eq!(info.date_code, "260415L1", "{stem}: date_code");
        assert_eq!(info.identifier, None, "{stem}: identifier must be None");
        assert_eq!(info.spec_rev, Some(rev), "{stem}: detected revision");
    }
}

/// Post-construction mutation of Lower:1 in fake transport verifies:
/// 1. `vendor_info()` dispatches on frozen `ctx.detected_rev` (matches
///    original type, not mutated byte).
/// 2. Zero Lower re-reads or re-detections.
/// 3. Dedicated full-tuple spy verifies exact (slave_addr 0x50, page 0x00,
///    bank 0, offset 128, len 128), zero writes, zero probes.
#[test]
fn vendor_info_frozen_rev_survives_lower_mutation_with_exact_full_tuple_read() {
    for (stem, rev) in REV_FIXTURES {
        let mut image = [0u8; 256];
        image[..128].copy_from_slice(&fixture_lower(stem));
        image[128..256].copy_from_slice(&synthetic_page00_identity_bytes());

        let (t, op_log, spy_log, shared_img) = Page00SpyTransport::from_256(image);
        // Construction performs the detect-once Lower read
        let m = CmisModule::new(t).expect("CMIS detect");
        assert_eq!(m.detected_rev(), rev);

        // Mutate Lower byte 1 to 0x54 (a different rev than any fixture)
        // in the underlying transport memory
        shared_img.borrow_mut()[1] = 0x54;

        op_log.borrow_mut().clear();
        spy_log.borrow_mut().clear();
        let _ = take_decoded_page00_types();

        let info = m.vendor_info().expect("vendor_info");
        assert_eq!(info.name, "PETABIT-SCALE");

        // Type recorded matches the original frozen rev, never the mutated rev
        let recorded = take_decoded_page00_types();
        assert_eq!(recorded.len(), 1);
        let expected = match rev {
            Rev::CMIS_3_0 => {
                std::any::type_name::<crate::generated::v3_0::CmisPage00hAdministrative>()
            }
            Rev::CMIS_4_0 => {
                std::any::type_name::<crate::generated::v4_0::CmisPage00hAdministrative>()
            }
            Rev::CMIS_5_0 => {
                std::any::type_name::<crate::generated::v5_0::CmisPage00hAdministrative>()
            }
            Rev::CMIS_5_1 => {
                std::any::type_name::<crate::generated::v5_1::CmisPage00hAdministrative>()
            }
            Rev::CMIS_5_2 => {
                std::any::type_name::<crate::generated::v5_2::CmisPage00hAdministrative>()
            }
            Rev::CMIS_5_3 => {
                std::any::type_name::<crate::generated::v5_3::CmisPage00hAdministrative>()
            }
            Rev::CMIS_5_4 => {
                std::any::type_name::<crate::generated::v5_4::CmisPage00hAdministrative>()
            }
            other => panic!("{stem}: unexpected rev {other:?}"),
        };
        assert_eq!(recorded[0], expected);

        // Full-tuple spy assertions:
        // Exactly one read: slave 0x50, page 0x00, bank 0, offset 128, len 128
        assert_eq!(
            *spy_log.borrow(),
            vec![SpyOp::Read {
                slave_addr: I2C_ADDR_MODULE,
                page: 0x00,
                bank: 0,
                offset: 128,
                len: 128,
            }],
            "{stem}: exact full tuple on Page 00 read; no writes or probes"
        );
        // OpLog assertion:
        assert_eq!(
            *op_log.borrow(),
            vec![("read", 0x00, 128, 128)],
            "{stem}: OpLog exactly matches one Page 00 read"
        );
    }
}

/// Fault injection test: Transport failure during Page 00h read propagates
/// unchanged, performs exactly one read attempt, and does not invoke
/// the decoder or record to the observer.
#[test]
fn vendor_info_propagates_page00_transport_error_without_decoding() {
    let (mut t, _oplog, spy_log, _shared_img) =
        Page00SpyTransport::new(fixture_lower("synthetic-cmis-3-0-qsfp-dd"));
    t.fault_on_page00 = true;
    let m = CmisModule::new(t).expect("CMIS detect");

    spy_log.borrow_mut().clear();
    let _ = take_decoded_page00_types();

    match m.vendor_info() {
        Err(ModuleError::Io(io)) => assert!(io.message().contains("page 00h failure"), "{io}"),
        other => panic!("expected propagated Io error, got {other:?}"),
    }

    assert_eq!(
        *spy_log.borrow(),
        vec![SpyOp::Read {
            slave_addr: I2C_ADDR_MODULE,
            page: 0x00,
            bank: 0,
            offset: 128,
            len: 128,
        }],
        "exactly one attempt on Page 00h before propagating error"
    );
    assert!(
        take_decoded_page00_types().is_empty(),
        "must not invoke decoder when Transport read fails"
    );
}

/// Dispatch oracle: the types recorded at the real `read_page_11h` and
/// `tx_bias_multiplier` boundaries on the public `lanes()` and `flags()`
/// paths must be the frozen revision's generated reader types across
/// all 6 admitted revisions, compiler-derived on BOTH sides
/// (`type_name_of_val` of the actually decoded page vs `type_name` of
/// the concrete generated type). `lanes()` dispatches BOTH the Page 11h
/// and the Page 01h (bias) readers; `flags()` dispatches the Page 11h
/// reader. Also pins the one reserved-nibble semantic the
/// revision-specialised decoders own on the same pass: a raw 0x7
/// DP-state nibble on lane 1 renders `Unknown7` at 3.0 (Table 66
/// reserves 5h-Fh) and `DpInitialized` at 4.0..5.3 (Table 8-58).
#[test]
fn lanes_and_flags_dispatch_the_revision_specialised_generated_decoders() {
    for (stem, rev) in REV_FIXTURES {
        // Lower + Upper pages 00h..11h in BufTransport's flat layout;
        // Page 11h byte 128 carries raw nibble 0x7 on lane 1 (low
        // nibble) and lane 2 (high nibble); Page 01h and the rest are
        // zeros (bias multiplier ×1). Synthetic compatibility input on
        // top of the checked-in lower headers, not hardware
        // qualification.
        let mut image = vec![0u8; 128 + 0x12 * 128];
        image[..128].copy_from_slice(&fixture_lower(stem));
        let page_11h = 128 + 0x11 * 128;
        image[page_11h] = 0x77;
        let m =
            CmisModule::from_bytes(&image).unwrap_or_else(|e| panic!("{stem}: CMIS detect: {e:?}"));
        assert_eq!(m.detected_rev(), rev, "{stem}: frozen rev from Lower:1");

        let _ = take_decoded_page11_types(); // isolate this call's records
        let _ = take_decoded_page01_types();
        let lanes = m
            .lanes()
            .unwrap_or_else(|e| panic!("{stem}: lanes(): {e:?}"));

        let (expected_p11, expected_p01) = match rev {
            Rev::CMIS_3_0 => (
                std::any::type_name::<crate::generated::v3_0::CmisPage11hLaneStatus>(),
                std::any::type_name::<crate::generated::v3_0::CmisPage01hAdvertising>(),
            ),
            Rev::CMIS_4_0 => (
                std::any::type_name::<crate::generated::v4_0::CmisPage11hLaneStatus>(),
                std::any::type_name::<crate::generated::v4_0::CmisPage01hAdvertising>(),
            ),
            Rev::CMIS_5_0 => (
                std::any::type_name::<crate::generated::v5_0::CmisPage11hLaneStatus>(),
                std::any::type_name::<crate::generated::v5_0::CmisPage01hAdvertising>(),
            ),
            Rev::CMIS_5_1 => (
                std::any::type_name::<crate::generated::v5_1::CmisPage11hLaneStatus>(),
                std::any::type_name::<crate::generated::v5_1::CmisPage01hAdvertising>(),
            ),
            Rev::CMIS_5_2 => (
                std::any::type_name::<crate::generated::v5_2::CmisPage11hLaneStatus>(),
                std::any::type_name::<crate::generated::v5_2::CmisPage01hAdvertising>(),
            ),
            Rev::CMIS_5_3 => (
                std::any::type_name::<crate::generated::v5_3::CmisPage11hLaneStatus>(),
                std::any::type_name::<crate::generated::v5_3::CmisPage01hAdvertising>(),
            ),
            Rev::CMIS_5_4 => (
                std::any::type_name::<crate::generated::v5_4::CmisPage11hLaneStatus>(),
                std::any::type_name::<crate::generated::v5_4::CmisPage01hAdvertising>(),
            ),
            other => panic!("{stem}: unexpected rev {other:?}"),
        };
        assert_eq!(
            take_decoded_page11_types(),
            vec![expected_p11],
            "{stem}: read_page_11h selected the wrong generated decoder"
        );
        assert_eq!(
            take_decoded_page01_types(),
            vec![expected_p01],
            "{stem}: tx_bias_multiplier selected the wrong generated decoder"
        );
        let expected_dp_state = if rev == Rev::CMIS_3_0 {
            "Unknown7"
        } else {
            "DpInitialized"
        };
        assert_eq!(
            lanes[0].dp_state.as_deref(),
            Some(expected_dp_state),
            "{stem}: lane 1 dp_state for raw 0x7 must follow the frozen rev's table"
        );

        // flags() dispatches the same revision-specialised Page 11h
        // reader on its own path.
        let _ = take_decoded_page11_types();
        m.flags()
            .unwrap_or_else(|e| panic!("{stem}: flags(): {e:?}"));
        assert_eq!(
            take_decoded_page11_types(),
            vec![expected_p11],
            "{stem}: flags()'s read_page_11h selected the wrong generated decoder"
        );
    }
}

/// Per-lane signal flags surface through `lanes()` from the same
/// generated Page 11h flag decoders `flags()` reads: latched Tx LOS
/// (byte 136.0-7), Tx CDR LOL (137), Tx Adaptive Input EQ Fail (138),
/// host lanes, and Rx CDR LOL (148), media lanes (§ 8.10.3 Tables
/// 8-87/8-88). One bit per flag byte picks a distinct lane so a
/// cross-wired projection cannot pass.
#[test]
fn lanes_surface_the_page11h_signal_flags_per_lane() {
    let mut image = vec![0u8; 128 + 0x12 * 128];
    image[..128].copy_from_slice(&fixture_lower("synthetic-cmis-3-0-qsfp-dd"));
    let p11 = 128 + 0x11 * 128;
    image[p11 + 8] = 0b0000_0001; // Tx LOS, host lane 1
    image[p11 + 9] = 0b0000_0010; // Tx CDR LOL, host lane 2
    image[p11 + 10] = 0b0000_0100; // Tx adaptive EQ fail, host lane 3
    image[p11 + 20] = 0b0000_1000; // Rx CDR LOL, media lane 4
    let m = CmisModule::from_bytes(&image).expect("CMIS 3.0 detect");
    let lanes = m.lanes().expect("lanes");
    assert_eq!(lanes.len(), 8);
    assert_eq!(lanes[0].tx_los, Some(true));
    assert_eq!(lanes[1].tx_cdr_lol, Some(true));
    assert_eq!(lanes[2].tx_adaptive_eq_fault, Some(true));
    assert_eq!(lanes[3].rx_cdr_lol, Some(true));
    // Every other lane decodes the clear bit, not `None` — the flags
    // exist at every admitted revision, so absence would be a dropped
    // projection, not an unimplemented monitor.
    for (i, lane) in lanes.iter().enumerate() {
        assert_eq!(lane.tx_los, Some(i == 0), "lane {} tx_los", i + 1);
        assert_eq!(lane.tx_cdr_lol, Some(i == 1), "lane {} tx_cdr_lol", i + 1);
        assert_eq!(
            lane.tx_adaptive_eq_fault,
            Some(i == 2),
            "lane {} tx_adaptive_eq_fault",
            i + 1
        );
        assert_eq!(lane.rx_cdr_lol, Some(i == 3), "lane {} rx_cdr_lol", i + 1);
    }
}

/// Defensive inner boundary: an unadmitted frozen context (CMIS 5.4,
/// 3.1, 4.1, or non-CMIS family) is refused BEFORE any Transport read
/// and before any decode — on the private `read_page_11h` and
/// `tx_bias_multiplier` boundaries directly, and on the public
/// `lanes()`/`flags()` paths (which refuse at their first
/// revision-dispatched read) — zero Transport operations and zero
/// observer recordings.
#[test]
fn lanes_and_flags_refuse_an_unadmitted_frozen_rev_before_the_data_read() {
    let foreign_cases = [
        Rev::parse_cmis("5.5").expect("parse 5.5"),
        Rev::parse_cmis("3.1").expect("parse 3.1"),
        Rev::parse_cmis("4.1").expect("parse 4.1"),
        Rev {
            family: openxcvr_core::rev::Family::Sff8472,
            major: 1,
            minor: 0,
        },
    ];
    for rev in foreign_cases {
        let (t, op_log, spy_log, _shared_img) = Page00SpyTransport::new([0u8; 128]);
        let m = CmisModule {
            transport: RefCell::new(t),
            ctx: Ctx { detected_rev: rev },
        };
        let _ = take_decoded_page11_types();
        let _ = take_decoded_page01_types();
        // Private boundaries refuse directly.
        for (label, call) in [
            (
                "read_page_11h_lanes",
                m.read_page_11h_lanes().map(|_: Page11LaneFields| ()),
            ),
            (
                "read_page_11h_flags",
                m.read_page_11h_flags().map(|_: Page11FlagFields| ()),
            ),
            (
                "tx_bias_multiplier",
                m.tx_bias_multiplier().map(|_: Option<f32>| ()),
            ),
            ("lanes", m.lanes().map(|_: Vec<_>| ())),
            ("flags", m.flags().map(|_: ModuleFlags| ())),
        ] {
            match call {
                Err(ModuleError::Unsupported) => {}
                other => panic!(
                    "{rev:?}: {label}: expected Err(ModuleError::Unsupported), got {other:?}"
                ),
            }
        }
        assert!(
            spy_log.borrow().is_empty(),
            "{rev:?}: decoder refusal must precede any Transport I/O; spy saw {:?}",
            spy_log.borrow()
        );
        assert!(
            op_log.borrow().is_empty(),
            "{rev:?}: decoder refusal must precede any Transport I/O; op_log saw {:?}",
            op_log.borrow()
        );
        assert!(
            take_decoded_page11_types().is_empty(),
            "{rev:?}: refused revision must not decode Page 11h"
        );
        assert!(
            take_decoded_page01_types().is_empty(),
            "{rev:?}: refused revision must not decode Page 01h"
        );
    }
}
