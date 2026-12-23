//! Health plans, omissions and precedence at the public handle boundary.
use openxcvr::{
    core::{error::ModuleError, transport::Transport},
    xcvr::{
        open_bytes, open_transport, Bytes, Concept, ErrorKind, HealthVerdict, OpenOptions,
        TrippedBound,
    },
};
use std::{cell::RefCell, rc::Rc};

type Trace = Rc<RefCell<Vec<(u8, u8, usize, usize)>>>;
struct Pages {
    images: Vec<(u8, u8, Vec<u8>)>,
    trace: Trace,
}
impl Transport for Pages {
    fn read(
        &mut self,
        address: u8,
        page: u8,
        bank: u8,
        offset: u8,
        out: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert_eq!(bank, 0);
        let start = usize::from(offset);
        self.trace
            .borrow_mut()
            .push((address, page, start, out.len()));
        let data = self
            .images
            .iter()
            .find(|&&(a, p, _)| (a, p) == (address, page))
            .and_then(|(_, _, image)| image.get(start..start + out.len()))
            .ok_or_else(|| {
                ModuleError::Io(format!("unadvertised range {address:x}:{page:x}:{offset}").into())
            })?;
        out.copy_from_slice(data);
        Ok(())
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("Health wrote to the module")
    }
}
fn put(storage: &mut [u8], offset: usize, words: &[u16]) {
    for (dst, word) in storage[offset..offset + words.len() * 2]
        .chunks_exact_mut(2)
        .zip(words)
    {
        dst.copy_from_slice(&word.to_be_bytes());
    }
}
fn has_byte(start: usize, len: usize, first: usize, last: usize) -> bool {
    start <= last && start + len > first
}

#[test]
fn sfp_health_reads_only_advertisements_thresholds_and_live_samples() {
    let trace = Trace::default();
    let mut a0 = vec![0; 256];
    let mut a2 = vec![0; 256];
    a0[0] = 3;
    a0[92] = 0x60;
    a0[94] = 10;
    put(&mut a2, 0, &[100, 200, 125, 175]); // both alarms trip at raw 150
    put(&mut a2, 24, &[5000, 0, 4000, 500]);
    put(&mut a2, 32, &[5000, 100, 4000, 500]);
    put(&mut a2, 96, &[150, 33000, 100, 0, 1000]);
    a2[112..=117].fill(0xff); // latched flags intentionally disagree with live health
    let mut h = open_transport(
        Pages {
            images: vec![(0x50, 0, a0.clone()), (0xa0, 0, a0), (0xa2, 0, a2)],
            trace: trace.clone(),
        },
        OpenOptions::default(),
    )
    .unwrap();
    trace.borrow_mut().clear();
    assert!(
        h.capabilities()
            .unwrap()
            .iter()
            .find(|c| c.concept == Concept::TxPowerDbmHealth)
            .unwrap()
            .support
            == openxcvr::xcvr::pure::Support::Supported
    );
    assert!(
        h.supports(Concept::TemperatureCHealthHighAlarm).unwrap()
            == openxcvr::xcvr::pure::Support::Supported
    );
    assert!(
        trace.borrow().iter().all(|&(address, ..)| address != 0xa2),
        "capabilities/supports only read advertisements: {trace:?}"
    );
    trace.borrow_mut().clear();
    h.get(Concept::TxPowerDbmHealthLowAlarm).unwrap();
    assert_eq!(
        trace
            .borrow()
            .iter()
            .filter(|&&(address, ..)| address == 0xa2)
            .map(|&(_, _, offset, len)| (offset, len))
            .collect::<Vec<_>>(),
        [(26, 2), (102, 2)]
    );
    trace.borrow_mut().clear();
    let health = h.health().unwrap();
    let temp = health.temperature_c_health.unwrap();
    assert_eq!(temp.verdict.unwrap().value, Some(HealthVerdict::Alarm));
    assert_eq!(
        temp.tripped_bound.unwrap().value,
        Some(TrippedBound::HighAlarm)
    );
    let tx = &health.tx_power_dbm_health.unwrap()[0].value;
    assert_eq!(tx.low_alarm, Some(openxcvr::xcvr::Dbm::NoPower));
    assert_eq!(
        tx.tripped_bound.as_ref().unwrap().value,
        Some(TrippedBound::LowAlarm)
    );
    let rx = &health.rx_power_dbm_health.unwrap()[0].value;
    assert_eq!(rx.verdict.as_ref().unwrap().value, Some(HealthVerdict::Ok));
    assert!(rx.tripped_bound.is_none());
    assert!(
        trace
            .borrow()
            .iter()
            .filter(|&&(a, ..)| a == 0xa2)
            .all(
                |&(_, _, start, len)| (start + len <= 40 || (start >= 96 && start + len <= 106))
                    && !has_byte(start, len, 112, 117)
            ),
        "{trace:?}"
    );
}

#[test]
fn sff8636_never_discovers_paging_by_acknowledging_startup() {
    let trace = Trace::default();
    let mut lower = vec![0; 256];
    lower[0] = 0x11;
    lower[1] = 10;
    lower[220] = 0x3c;
    let mut handle = open_transport(
        Pages {
            images: vec![(0x50, 0, lower)],
            trace: trace.clone(),
        },
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(handle.health().unwrap_err().kind(), ErrorKind::Unsupported);
    assert_eq!(
        handle
            .get(Concept::TemperatureCHealthHighAlarm)
            .unwrap_err()
            .kind(),
        ErrorKind::Unsupported
    );
    assert!(matches!(
        handle.supports(Concept::TemperatureCHealth).unwrap(),
        openxcvr::xcvr::pure::Support::Unsupported(_)
    ));
    handle.capabilities().unwrap();
    assert!(
        trace
            .borrow()
            .iter()
            .all(|&(_, page, start, len)| page == 0 && !has_byte(start, len, 2, 21)),
        "{trace:?}"
    );
}

#[test]
fn missing_or_flat_threshold_pages_and_bad_sfp_admission_are_unsupported() {
    use openxcvr::xcvr::pure::{Reason, Support};
    let cases = [
        (0x18, 0x53, 0x80, "page-02h", 0x80),
        (0x11, 0x09, 4, "page-03h", 4),
    ];
    let upper = [0xff; 128];
    for (id, rev, flat, threshold, flat_flag) in cases {
        let mut lower = [0; 128];
        lower[..3].copy_from_slice(&[id, rev, flat]);
        let mut handle = open_bytes(
            Bytes::Pages(&[("lower", &lower), ("page-00h", &upper), (threshold, &upper)]),
            OpenOptions::default(),
        )
        .unwrap();
        assert_eq!(
            handle.supports(Concept::TemperatureCHealth).unwrap(),
            Support::Unsupported(Reason::NotAdvertised)
        );
        assert_eq!(handle.health().unwrap_err().kind(), ErrorKind::Unsupported);
        lower[2] &= !flat_flag;
        let mut pages = vec![("lower", lower.as_slice()), ("page-00h", upper.as_slice())];
        if id == 0x18 {
            pages.push(("page-01h", &upper));
        }
        let mut handle = open_bytes(Bytes::Pages(&pages), OpenOptions::default()).unwrap();
        assert_eq!(
            handle.supports(Concept::TemperatureCHealth).unwrap(),
            Support::Unsupported(Reason::NotSupplied)
        );
        assert_eq!(
            handle
                .get(Concept::TemperatureCHealthHighAlarm)
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );
    }
    let mut a0 = [0; 128];
    let a2 = [0; 128];
    a0[0] = 3;
    a0[94] = 10;
    for flags in [0x20, 0x40, 0x70, 0x64, 0x54] {
        a0[92] = flags;
        let mut handle = open_bytes(
            Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
            OpenOptions::default(),
        )
        .unwrap();
        assert_eq!(handle.health().unwrap_err().kind(), ErrorKind::Unsupported);
    }
}

#[test]
fn cmis_live_health_excludes_latched_flags_and_54_na_samples() {
    let trace = Trace::default();
    let mut lower = vec![0; 256];
    let mut page1 = vec![0; 256];
    let mut page2 = vec![0; 256];
    let mut page11 = vec![0; 256];
    lower[0] = 0x19;
    lower[1] = 0x54;
    lower[210] = 0xfe; // lane 1 only
    lower[8..14].fill(0xff);
    page11[134..154].fill(0xff);
    // 5.4 lower temp raw 8000 and lane RX raw 1 are pseudo-NA without
    // the capability evidence for NA disabled. TX has a valid sample.
    page1[151] = 0x10;
    page1[159] = 3;
    page1[160] = 6;
    put(&mut lower, 14, &[0x8000, 33000]);
    put(&mut page11, 154, &[4000]);
    put(&mut page11, 186, &[1]);
    put(&mut page2, 128, &[5000, 100, 4000, 500]);
    put(&mut page2, 136, &[55000, 10000, 50000, 20000]);
    put(&mut page2, 176, &[5000, 100, 4000, 500]);
    put(&mut page2, 192, &[5000, 100, 4000, 500]);
    let mut h = open_transport(
        Pages {
            images: vec![
                (0x50, 0, lower),
                (0x50, 1, page1),
                (0x50, 2, page2),
                (0x50, 0x11, page11),
            ],
            trace: trace.clone(),
        },
        OpenOptions::default(),
    )
    .unwrap();
    h.capabilities().unwrap();
    h.supports(Concept::TxPowerDbmHealth).unwrap();
    assert!(trace
        .borrow()
        .iter()
        .all(|&(_, page, _, _)| page != 2 && page != 0x11));
    h.get(Concept::TxPowerDbmHealth).unwrap();
    let result = h.health().unwrap();
    assert!(result.temperature_c_health.is_none() && result.rx_power_dbm_health.is_none());
    assert_eq!(
        result.tx_power_dbm_health.unwrap()[0]
            .value
            .tripped_bound
            .as_ref()
            .unwrap()
            .value,
        Some(TrippedBound::HighWarning)
    );
    assert!(
        trace
            .borrow()
            .iter()
            .all(|&(_, page, start, len)| match page {
                0 => !has_byte(start, len, 8, 13),
                0x11 => !has_byte(start, len, 134, 153),
                _ => true,
            }),
        "{trace:?}"
    );
}

#[test]
fn sff8472_health_matches_family_external_threshold_fixture() {
    use openxcvr::core::{
        types::management::{
            CacheEpoch, Freshness, ModuleGeneration, MonoTime, ObservationSource, ObservationStamp,
            Range, RangeObservation, RangeOutcome, ReadRequester, Snapshot,
        },
        Family, Rev,
    };
    use openxcvr::xcvr::{pure::health, Standard};

    // The same bytes are exercised by the Rust, Python, Go and TypeScript family facades.
    let a0h = include_bytes!(
        "../../../../tests/fixtures/sff-8472-thresholds/external-calibration.a0h.bin"
    );
    let a2h = include_bytes!(
        "../../../../tests/fixtures/sff-8472-thresholds/external-calibration.a2h.bin"
    );
    let stamp = ObservationStamp {
        generation: ModuleGeneration(1),
        epoch: CacheEpoch(1),
        started_at: MonoTime(0),
        completed_at: MonoTime(1),
        source: ObservationSource::Supplied,
        freshness: Freshness::Fresh,
        consumed_effects: vec![],
    };
    let view = Snapshot {
        generation: stamp.generation,
        epoch: stamp.epoch,
        validity_interval: (stamp.started_at, stamp.completed_at),
        ranges: [(0x50, a0h), (0x51, a2h)]
            .into_iter()
            .map(|(address, bytes)| RangeObservation {
                range: Range {
                    address,
                    bank: 0,
                    page: 0,
                    offset: 0,
                    len: bytes.len() as u16,
                },
                outcome: RangeOutcome::Bytes(bytes.to_vec()),
                stamp: stamp.clone(),
                requester: ReadRequester::PassiveInspection,
            })
            .collect(),
    };
    let result = health(
        Standard {
            family: Family::Sff8472,
            reported_revision: a0h[94],
            decoded_revision: Rev::SFF8472_12_5,
            assumed: false,
        },
        &view,
    )
    .unwrap();

    let temp = result.temperature_c_health.unwrap();
    let voltage = result.supply_voltage_v_health.unwrap();
    let bias = &result.tx_bias_ma_health.unwrap()[0].value;
    let tx = &result.tx_power_dbm_health.unwrap()[0].value;
    let rx = &result.rx_power_dbm_health.unwrap()[0].value;
    for (verdict, tripped, want_verdict, want_bound) in [
        (
            &temp.verdict,
            &temp.tripped_bound,
            HealthVerdict::Warning,
            Some(TrippedBound::HighWarning),
        ),
        (
            &voltage.verdict,
            &voltage.tripped_bound,
            HealthVerdict::Ok,
            None,
        ),
        (
            &bias.verdict,
            &bias.tripped_bound,
            HealthVerdict::Alarm,
            Some(TrippedBound::HighAlarm),
        ),
        (
            &tx.verdict,
            &tx.tripped_bound,
            HealthVerdict::Alarm,
            Some(TrippedBound::LowAlarm),
        ),
        (
            &rx.verdict,
            &rx.tripped_bound,
            HealthVerdict::Warning,
            Some(TrippedBound::LowWarning),
        ),
    ] {
        assert_eq!(verdict.as_ref().unwrap().value, Some(want_verdict));
        assert_eq!(tripped.as_ref().and_then(|bound| bound.value), want_bound);
    }
    // A zero word in a non-zero set is still a bound, including its offset.
    assert_eq!(voltage.low_alarm, Some(0.05));
}

#[test]
fn cmis_quantity_with_all_four_thresholds_zero_has_no_verdict() {
    // An 800ZR with its laser off: bias 0 mA, bias thresholds 0/0/0/0, and
    // the module's own bias flags clear.
    macro_rules! page {
        ($part:literal) => {
            include_bytes!(concat!(
                "../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.",
                $part,
                ".bin"
            ))
            .as_slice()
        };
    }
    let thresholds = page!("page-02h");
    assert_eq!(thresholds[56..64], [0; 8]);
    let open = |page2: &[u8]| {
        open_bytes(
            Bytes::Pages(&[
                ("lower", page!("lower")),
                ("page-00h", page!("page-00h")),
                ("page-01h", page!("page-01h")),
                ("page-02h", page2),
                ("page-11h", page!("page-11h")),
            ]),
            OpenOptions::default(),
        )
        .unwrap()
    };
    let mut handle = open(thresholds);
    let health = handle.health().unwrap();
    let bias = &health.tx_bias_ma_health.unwrap()[0].value;
    assert!(bias.verdict.is_none() && bias.tripped_bound.is_none());
    assert_eq!(
        (
            bias.high_alarm,
            bias.low_alarm,
            bias.high_warning,
            bias.low_warning
        ),
        (Some(0.0), Some(0.0), Some(0.0), Some(0.0))
    );
    assert!(health.temperature_c_health.unwrap().verdict.is_some());
    assert!(health.rx_power_dbm_health.unwrap()[0]
        .value
        .verdict
        .is_some());
    for member in [
        Concept::TxBiasMaHealthVerdict,
        Concept::TxBiasMaHealthTrippedBound,
    ] {
        assert_eq!(
            handle.get(member).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
    }
    handle.get(Concept::TxBiasMaHealthHighAlarm).unwrap();

    // A module quantity follows the same rule, and one programmed bound is
    // enough to restore the inclusive comparison against all four.
    let mut page2 = thresholds.to_vec();
    page2[0..8].fill(0);
    page2[63] = 1; // bias low warning
    let health = open(&page2).health().unwrap();
    assert!(health.temperature_c_health.unwrap().verdict.is_none());
    assert_eq!(
        health.tx_bias_ma_health.unwrap()[0]
            .value
            .verdict
            .as_ref()
            .unwrap()
            .value,
        Some(HealthVerdict::Alarm)
    );
}

#[test]
fn sff_quantity_with_all_four_threshold_words_zero_has_no_verdict() {
    let mut lower = [0; 128];
    let mut upper = [0; 128];
    let mut page3 = [0; 128];
    lower[..2].copy_from_slice(&[0x11, 0x0a]);
    upper[92] = 0x3c;
    put(&mut page3, 0, &[5000, 100, 4000, 500]);
    let health = open_bytes(
        Bytes::Pages(&[
            ("lower", &lower),
            ("page-00h", &upper),
            ("page-03h", &page3),
        ]),
        OpenOptions::default(),
    )
    .unwrap()
    .health()
    .unwrap();
    assert!(health.temperature_c_health.unwrap().verdict.is_some());
    let voltage = health.supply_voltage_v_health.unwrap();
    assert!(voltage.verdict.is_none() && voltage.tripped_bound.is_none());
    for lane in health.rx_power_dbm_health.unwrap() {
        assert!(lane.value.verdict.is_none() && lane.value.tripped_bound.is_none());
    }

    // External calibration has an offset, so an unset word is not a zero
    // quantity. The stored words decide, not the calibrated bounds.
    let mut a0 = [0; 128];
    let mut a2 = [0; 128];
    a0[0] = 3;
    a0[92] = 0x50;
    a0[94] = 10;
    put(&mut a2, 0, &[5000, 100, 4000, 500]);
    put(&mut a2, 76, &[0x0100, 250, 0x0100, 0, 0x0100, 0, 0x0100, 0]);
    put(&mut a2, 96, &[1000, 33000, 100, 0, 0]);
    let health = open_bytes(
        Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
        OpenOptions::default(),
    )
    .unwrap()
    .health()
    .unwrap();
    assert!(health.temperature_c_health.unwrap().verdict.is_some());
    let bias = &health.tx_bias_ma_health.unwrap()[0].value;
    assert!(bias.high_alarm.unwrap() > 0.0);
    assert!(bias.verdict.is_none() && bias.tripped_bound.is_none());
}
