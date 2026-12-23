//! TX power, TX bias and RX power at every CMIS edition that defines them,
//! and the evidence that says which media lanes a CMIS 3.0 or 4.0 module has.
use openxcvr::{
    core::{error::ModuleError, transport::Transport},
    xcvr::{
        open_bytes, open_transport,
        pure::{Reason, Support},
        Bytes, Concept, Dbm, ErrorKind, Health, OpenOptions, Value, Xcvr,
    },
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

macro_rules! fixture {
    ($($name:literal),+) => {
        include_bytes!(concat!("../../../../tests/fixtures/cmis/", $($name),+)).as_slice()
    };
}

const EDITIONS: [(u8, &[u8]); 5] = [
    (0x30, fixture!("synthetic-cmis-3-0-qsfp-dd.lower.bin")),
    (0x40, fixture!("fboss-cmis-4-0-qsfpdd-400g-dr4.lower.bin")),
    (0x50, fixture!("fboss-cmis-5-0-osfp-2x400g-fr4.lower.bin")),
    (
        0x51,
        fixture!("fboss-cmis-5-1-osfp-2x400g-fr4-lite.lower.bin"),
    ),
    (0x52, fixture!("synthetic-cmis-5-2-qsfp-dd.lower.bin")),
];
const MONITORS: [Concept; 3] = [Concept::TxPowerDbm, Concept::TxBiasMa, Concept::RxPowerDbm];

/// Module image addressed as the standard prints it: 0-255 for Page 00h, and
/// 128-255 for each upper page.
#[derive(Clone)]
struct Image(BTreeMap<u8, Vec<u8>>);

impl Image {
    /// All three monitors advertised, average RX power, bias multiplier x2,
    /// one advertised application of one media lane that may start on lane 1
    /// or lane 4, and a mask that admits exactly those lanes.
    fn new(lower: &[u8]) -> Self {
        let mut pages: BTreeMap<_, _> = [0, 1, 2, 0x11]
            .into_iter()
            .map(|p| (p, vec![0; 256]))
            .collect();
        pages.get_mut(&0).unwrap()[..128].copy_from_slice(lower);
        let mut image = Self(pages);
        image.set(0, 2, &[0]);
        image.set(0, 86, &[0xff; 32]);
        image.app(1, 1, 0b0000_1001);
        image.set(0, 210, &[0xf6]);
        image.set(1, 151, &[0x10]);
        image.set(1, 160, &[0b0000_1111]);
        for (at, words) in [(176, 0), (184, 1), (192, 2)] {
            // High alarm, low alarm, high warning, low warning.
            image.words(2, at, &[9000 + words, 10, 8000, 20]);
        }
        image.words(0x11, 154, &[1000, 7777, 7777, 10000, 7777]);
        image.words(0x11, 170, &[1000, 7777, 7777, 500, 7777]);
        image.words(0x11, 186, &[100, 7777, 7777, 8500, 7777]);
        image
    }
    fn set(&mut self, page: u8, at: usize, bytes: &[u8]) {
        self.0.get_mut(&page).unwrap()[at..at + bytes.len()].copy_from_slice(bytes);
    }
    fn words(&mut self, page: u8, at: usize, words: &[u16]) {
        for (i, word) in words.iter().enumerate() {
            self.set(page, at + 2 * i, &word.to_be_bytes());
        }
    }
    /// Describe AppSel `n` and its media lane assignment options.
    fn app(&mut self, n: usize, media_lanes: u8, options: u8) {
        let descriptor = [0x11, 0x1c, 0x80 | media_lanes, 1];
        if n <= 8 {
            self.set(0, 86 + 4 * (n - 1), &descriptor);
        } else {
            self.set(1, 223 + 4 * (n - 9), &descriptor);
        }
        self.set(1, 175 + n, &[options]);
    }
    fn capture(&self) -> Xcvr {
        self.capture_with(128)
    }
    /// A capture whose Page 01h stops after `page1` bytes.
    fn capture_with(&self, page1: usize) -> Xcvr {
        open_bytes(
            Bytes::Pages(&[
                ("lower", &self.0[&0][..128]),
                ("page-00h", &self.0[&0][128..]),
                ("page-01h", &self.0[&1][128..128 + page1]),
                ("page-02h", &self.0[&2][128..]),
                ("page-11h", &self.0[&0x11][128..]),
            ]),
            OpenOptions::default(),
        )
        .unwrap()
    }
    fn live(&self) -> (Xcvr, Trace) {
        let trace = Trace::default();
        let handle =
            open_transport(Live(self.clone(), trace.clone()), OpenOptions::default()).unwrap();
        (handle, trace)
    }
}

type Trace = Rc<RefCell<Vec<(u8, usize, usize)>>>;
struct Live(Image, Trace);
impl Transport for Live {
    fn read(
        &mut self,
        address: u8,
        page: u8,
        bank: u8,
        offset: u8,
        out: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert_eq!((address, bank), (0x50, 0));
        let start = usize::from(offset);
        self.1.borrow_mut().push((page, start, out.len()));
        out.copy_from_slice(&self.0 .0[&page][start..start + out.len()]);
        Ok(())
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("a reading wrote to the module")
    }
}

fn close(got: f64, want: f64) -> bool {
    (got - want).abs() < 1e-9
}
fn lanes(value: Value) -> Vec<u16> {
    let Value::Lanes(lanes) = value else {
        panic!("not a lane list")
    };
    lanes.iter().map(|l| l.lane).collect()
}

fn check_values(handle: &mut Xcvr, context: &str) {
    let readings = handle
        .readings()
        .unwrap_or_else(|e| panic!("{context}: {e:?}"));
    let power = |lanes: Option<Vec<openxcvr::xcvr::Lane<Dbm>>>, want: [(u16, f64); 2]| {
        let lanes = lanes.unwrap_or_else(|| panic!("{context}: power missing"));
        assert_eq!(lanes.len(), 2, "{context}");
        for (got, (lane, dbm)) in lanes.iter().zip(want) {
            assert_eq!(got.lane, lane, "{context}");
            assert!(
                matches!(got.value, Dbm::Value(v) if close(v, dbm)),
                "{context}: {got:?}"
            );
        }
    };
    power(readings.tx_power_dbm, [(1, -10.0), (4, 0.0)]);
    power(
        readings.rx_power_dbm,
        [(1, -20.0), (4, 10.0 * 0.85f64.log10())],
    );
    let bias = readings
        .tx_bias_ma
        .unwrap_or_else(|| panic!("{context}: bias missing"));
    // 2 uA times the x2 multiplier.
    assert_eq!(
        bias.iter().map(|l| (l.lane, l.value)).collect::<Vec<_>>(),
        [(1, 4.0), (4, 2.0)],
        "{context}"
    );
}

fn check_health(health: Health, context: &str) {
    let tripped = |lanes: Vec<Option<&str>>, want: [Option<&str>; 2]| {
        assert_eq!(lanes, want, "{context}");
    };
    let tx = health.tx_power_dbm_health.unwrap();
    let bias = health.tx_bias_ma_health.unwrap();
    let rx = health.rx_power_dbm_health.unwrap();
    macro_rules! bounds {
        ($rows:expr) => {
            $rows
                .iter()
                .map(|l| l.value.tripped_bound.as_ref().map(|b| b.name.as_ref()))
                .collect()
        };
    }
    tripped(bounds!(tx), [None, Some("high_alarm")]);
    tripped(bounds!(bias), [None, None]);
    tripped(bounds!(rx), [None, Some("high_warning")]);
    // Threshold order and scale: words 9001, 10, 8000 and 20 at 4 uA.
    let b = &bias[0].value;
    for (got, want) in [
        (b.high_alarm, 36.004),
        (b.low_alarm, 0.04),
        (b.high_warning, 32.0),
        (b.low_warning, 0.08),
    ] {
        assert!(close(got.unwrap(), want), "{context}: {b:?}");
    }
}

#[test]
fn every_cmis_edition_reads_tx_power_tx_bias_and_rx_power_with_health() {
    for (code, lower) in EDITIONS {
        assert_eq!(lower[1], code);
        let image = Image::new(lower);
        let mut capture = image.capture();
        let context = format!("CMIS {code:#04x} capture");
        for concept in MONITORS
            .into_iter()
            .chain([Concept::TxBiasMaHealth, Concept::RxPowerDbmHealth])
        {
            assert_eq!(
                capture.supports(concept).unwrap(),
                Support::Supported,
                "{context}: {}",
                concept.name()
            );
        }
        check_values(&mut capture, &context);
        check_health(capture.health().unwrap(), &context);

        // A live module gives the same answer, one coherent transfer per word,
        // and without touching the latched flags at 11h:134-153.
        let context = format!("CMIS {code:#04x} live");
        let (mut live, trace) = image.live();
        check_values(&mut live, &context);
        check_health(live.health().unwrap(), &context);
        for (page, start, len) in trace.borrow().iter().copied() {
            if page == 0x11 {
                assert!(start >= 154 && len == 2, "{context}: 11h:{start}+{len}");
            }
        }
        for concept in MONITORS {
            let (mut live, _) = image.live();
            assert_eq!(lanes(live.get(concept).unwrap().value), [1, 4], "{context}");
        }
    }
}

#[test]
fn rx_power_measured_as_oma_is_not_reported_as_average_power() {
    for (_, lower) in EDITIONS {
        let mut image = Image::new(lower);
        image.set(1, 151, &[0]);
        let mut handle = image.capture();
        assert_eq!(
            handle.supports(Concept::RxPowerDbm).unwrap(),
            Support::Unsupported(Reason::NotAdvertised)
        );
        assert!(handle.readings().unwrap().rx_power_dbm.is_none());
    }
}

fn classic() -> impl Iterator<Item = Image> {
    EDITIONS[..2].iter().map(|(_, lower)| Image::new(lower))
}

#[test]
fn cmis_30_and_40_lanes_are_the_union_of_the_advertised_applications() {
    for base in classic() {
        // An all-clear mask cannot add lanes that no application uses.
        let mut image = base.clone();
        image.set(0, 210, &[0]);
        for monitor in MONITORS {
            assert_eq!(lanes(image.capture().get(monitor).unwrap().value), [1, 4]);
        }
        // A second application adds its lanes: two lanes from lane 5 or 7.
        image.app(2, 2, 0b0101_0000);
        let tx = Concept::TxPowerDbm;
        assert_eq!(
            lanes(image.capture().get(tx).unwrap().value),
            [1, 4, 5, 6, 7, 8]
        );
        // A set mask bit removes a lane.
        image.set(0, 210, &[0b0010_0001]);
        assert_eq!(lanes(image.capture().get(tx).unwrap().value), [4, 5, 7, 8]);
        let (mut live, trace) = image.live();
        assert_eq!(lanes(live.get(tx).unwrap().value), [4, 5, 7, 8]);
        assert!(
            trace.borrow().iter().all(|&(p, at, _)| p != 1 || at < 223),
            "the list ended before AppSel 9"
        );
    }
}

#[test]
fn cmis_30_and_40_lanes_include_applications_9_to_15() {
    for mut image in classic() {
        image.set(0, 210, &[0]);
        image.set(1, 223, &[0xff; 28]);
        for n in 1..=8 {
            image.app(n, 1, 1);
        }
        let tx = Concept::TxPowerDbm;
        assert_eq!(lanes(image.capture().get(tx).unwrap().value), [1]);
        image.app(9, 2, 0b0000_0100);
        assert_eq!(lanes(image.capture().get(tx).unwrap().value), [1, 3, 4]);
        for n in 10..=15 {
            image.app(n, 1, if n == 15 { 0x80 } else { 1 });
        }
        assert_eq!(lanes(image.capture().get(tx).unwrap().value), [1, 3, 4, 8]);
        assert_eq!(lanes(image.live().0.get(tx).unwrap().value), [1, 3, 4, 8]);
    }
}

#[test]
fn cmis_30_and_40_refuse_absent_reserved_or_contradictory_lane_evidence() {
    type Edit = fn(&mut Image);
    let cases: [(&str, Edit); 7] = [
        ("no advertised application", |i| i.set(0, 86, &[0xff])),
        ("defined by its interface ID", |i| i.app(1, 0, 1)),
        ("reserved media lane count 9", |i| i.app(1, 9, 1)),
        ("no media lane assignment option", |i| i.app(1, 1, 0)),
        ("beyond media lane 8", |i| i.app(1, 4, 0b0010_0001)),
        // One bad descriptor is not repaired by a good one.
        ("no media lane assignment option", |i| i.app(2, 1, 0)),
        ("no populated near-end media lanes", |i| {
            i.set(0, 210, &[0b0000_1001])
        }),
    ];
    for base in classic() {
        for (want, edit) in cases {
            let mut image = base.clone();
            edit(&mut image);
            for monitor in MONITORS {
                for mut handle in [image.capture(), image.live().0] {
                    let error = handle.get(monitor).unwrap_err();
                    assert_eq!(error.kind(), ErrorKind::NotSupplied, "{want}: {error:?}");
                    assert!(error.message().contains(want), "{want}: {error:?}");
                    assert_eq!(
                        handle.supports(monitor).unwrap(),
                        Support::Unsupported(Reason::NotSupplied),
                        "{want}"
                    );
                }
            }
        }
        // Page 01h captured only up to the monitor advertisements.
        let error = base.capture_with(48).get(Concept::TxPowerDbm).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotSupplied);
        assert!(
            error.message().contains("media lane assignment options"),
            "{error:?}"
        );
    }
}

#[test]
fn a_second_lane_bank_needs_a_form_factor_with_more_than_eight_lanes() {
    for (edition, lower) in EDITIONS {
        let one_bank = Image::new(lower);
        // 01b is 16 lanes. 10b is 32, from CMIS 4.0.
        let banks: &[u8] = if edition == 0x30 { &[1] } else { &[1, 2] };
        for &banks in banks {
            // QSFP-DD and OSFP connectors carry eight host lanes, so the further
            // banks have no lane. OSFPs that advertise 16 lanes exist.
            for identifier in [0x18, 0x19] {
                let mut image = one_bank.clone();
                image.set(0, 0, &[identifier]);
                image.set(1, 142, &[banks]);
                for monitor in MONITORS {
                    let want = one_bank.capture().get(monitor).unwrap().value;
                    for mut handle in [image.capture(), image.live().0] {
                        assert_eq!(handle.get(monitor).unwrap().value, want);
                        assert_eq!(handle.supports(monitor).unwrap(), Support::Supported);
                    }
                }
            }
            // OSFP-XD has 16.
            let mut image = one_bank.clone();
            image.set(0, 0, &[0x21]);
            image.set(1, 142, &[banks]);
            for monitor in MONITORS {
                for mut handle in [image.capture(), image.live().0] {
                    let error = handle.get(monitor).unwrap_err();
                    assert_eq!(error.kind(), ErrorKind::Unsupported);
                    assert!(error.message().contains("multi-bank"), "{error:?}");
                }
            }
        }
        // 11b was reserved up to 5.3: it does not say how many banks there are.
        let mut image = one_bank.clone();
        image.set(1, 142, &[3]);
        let error = image.capture().get(Concept::TxPowerDbm).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert!(error.message().contains("reserved"), "{error:?}");
    }
}

#[test]
fn captured_modules_report_every_advertised_lane_word() {
    macro_rules! module {
        ($stem:literal) => {
            (
                $stem,
                [
                    fixture!($stem, ".lower.bin"),
                    fixture!($stem, ".page-00h.bin"),
                    fixture!($stem, ".page-01h.bin"),
                    fixture!($stem, ".page-02h.bin"),
                    fixture!($stem, ".page-11h.bin"),
                ],
            )
        };
    }
    for (stem, [lower, p0, p1, p2, p11]) in [
        module!("fboss-cmis-4-0-qsfpdd-400g-dr4"),
        module!("fboss-cmis-4-0-qsfpdd-400g-lr4"),
        module!("fboss-cmis-4-0-qsfp112-200g-fr4"),
        module!("fboss-cmis-5-1-osfp-2x400g-fr4-lpo"),
        module!("fboss-cmis-5-1-osfp-2x400g-fr4-lite"),
        module!("fboss-cmis-5-1-osfp-2x800g-dr4"),
    ] {
        assert_eq!(p1[32] & 7, 7, "{stem} advertises all three monitors");
        assert_eq!(p1[23] & 0x10, 0x10, "{stem} measures average RX power");
        let mut handle = open_bytes(
            Bytes::Pages(&[
                ("lower", lower),
                ("page-00h", p0),
                ("page-01h", p1),
                ("page-02h", p2),
                ("page-11h", p11),
            ]),
            OpenOptions::default(),
        )
        .unwrap();
        let readings = handle.readings().unwrap();
        let word = |at: usize, lane: u16| {
            let at = at - 128 + 2 * usize::from(lane - 1);
            f64::from(u16::from_be_bytes([p11[at], p11[at + 1]]))
        };
        let tx = readings
            .tx_power_dbm
            .unwrap_or_else(|| panic!("{stem}: tx_power_dbm"));
        let bias = readings
            .tx_bias_ma
            .unwrap_or_else(|| panic!("{stem}: tx_bias_ma"));
        let rx = readings
            .rx_power_dbm
            .unwrap_or_else(|| panic!("{stem}: rx_power_dbm"));
        assert!(!tx.is_empty(), "{stem}");
        assert_eq!((tx.len(), rx.len()), (bias.len(), bias.len()), "{stem}");
        let scale = f64::from(1u8 << (p1[32] >> 3 & 3)) * 0.002;
        for ((tx, bias), rx) in tx.iter().zip(&bias).zip(&rx) {
            for (lane, at) in [(tx, 154), (rx, 186)] {
                match (lane.value, word(at, lane.lane)) {
                    (Dbm::NoPower, raw) => assert_eq!(raw, 0.0, "{stem}"),
                    (Dbm::Value(dbm), raw) => {
                        assert!(close(dbm, 10.0 * (raw / 10_000.0).log10()), "{stem}")
                    }
                }
            }
            assert!(close(bias.value, word(170, bias.lane) * scale), "{stem}");
        }
        let health = handle.health().unwrap();
        assert_eq!(health.tx_bias_ma_health.unwrap().len(), bias.len());
        assert_eq!(health.rx_power_dbm_health.unwrap().len(), rx.len());
    }
}

#[test]
fn captured_modules_with_contradictory_lane_evidence_stay_refused() {
    for (lower, p0, p1, p11, want) in [
        // CMIS 5.0 requires the mask, and this module masks every lane.
        (
            fixture!("fboss-cmis-5-0-osfp-2x400g-fr4.lower.bin"),
            fixture!("fboss-cmis-5-0-osfp-2x400g-fr4.page-00h.bin"),
            fixture!("fboss-cmis-5-0-osfp-2x400g-fr4.page-01h.bin"),
            fixture!("fboss-cmis-5-0-osfp-2x400g-fr4.page-11h.bin"),
            "no populated near-end media lanes",
        ),
        // CMIS 4.0 requires lane options for each application; the sixth
        // one that this module advertises has none.
        (
            fixture!("fboss-cmis-4-0-qsfpdd-400g-fr4-multiport.lower.bin"),
            fixture!("fboss-cmis-4-0-qsfpdd-400g-fr4-multiport.page-00h.bin"),
            fixture!("fboss-cmis-4-0-qsfpdd-400g-fr4-multiport.page-01h.bin"),
            fixture!("fboss-cmis-4-0-qsfpdd-400g-fr4-multiport.page-11h.bin"),
            "application 6 has no media lane assignment option",
        ),
        // The third application needs eight lanes but may begin on lane 5.
        (
            fixture!("fboss-cmis-4-0-osfp-2x400g-dr4.lower.bin"),
            fixture!("fboss-cmis-4-0-osfp-2x400g-dr4.page-00h.bin"),
            fixture!("fboss-cmis-4-0-osfp-2x400g-dr4.page-01h.bin"),
            fixture!("fboss-cmis-4-0-osfp-2x400g-dr4.page-11h.bin"),
            "application 3 would extend beyond media lane 8",
        ),
    ] {
        let mut handle = open_bytes(
            Bytes::Pages(&[
                ("lower", lower),
                ("page-00h", p0),
                ("page-01h", p1),
                ("page-11h", p11),
            ]),
            OpenOptions::default(),
        )
        .unwrap();
        for monitor in MONITORS {
            let error = handle.get(monitor).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::NotSupplied);
            assert!(error.message().contains(want), "{error:?}");
        }
    }
}
