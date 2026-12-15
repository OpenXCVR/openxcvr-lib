//! State-changing status and the exact reads allowed by each public operation.
use openxcvr::{
    core::{error::ModuleError, transport::Transport},
    xcvr::{open_bytes, open_transport, Area, Bytes, Concept, ErrorKind, OpenOptions, Value, Xcvr},
};
use std::{cell::RefCell, rc::Rc};

type Read = (u8, u8, u8, usize, usize);
type Trace = Rc<RefCell<Vec<Read>>>;

struct Pages {
    trace: Trace,
    images: Vec<(u8, u8, u8, [u8; 256])>,
    fail_at: Option<(u8, u8, usize)>,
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
        let offset = usize::from(offset);
        self.trace
            .borrow_mut()
            .push((address, page, bank, offset, out.len()));
        if self.fail_at == Some((page, bank, offset)) {
            return Err(ModuleError::Io("test transport failure".into()));
        }
        let image = self
            .images
            .iter()
            .find(|(a, p, b, _)| (*a, *p, *b) == (address, page, bank))
            .unwrap_or_else(|| panic!("unexpected read: {address:#x}:{page:#x}:{bank}:{offset}"));
        out.copy_from_slice(&image.3[offset..offset + out.len()]);
        Ok(())
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("status operation attempted a write")
    }
}

fn qsfp(fail_at: Option<(u8, u8, usize)>) -> (Xcvr, Trace) {
    let trace = Trace::default();
    let mut bytes = [0; 256];
    bytes[..7].copy_from_slice(&[0x11, 0x0a, 0x02, 0xa5, 0x06, 0x69, 0x80]);
    bytes[86] = 5;
    bytes[93] = 3;
    bytes[194..196].copy_from_slice(&[0x30, 0x1a]);
    bytes[220] = 0x34;
    let h = open_transport(
        Pages {
            trace: trace.clone(),
            images: vec![(0x50, 0, 0, bytes)],
            fail_at,
        },
        OpenOptions::default(),
    )
    .unwrap();
    trace.borrow_mut().clear();
    (h, trace)
}

#[test]
fn qsfp_passive_operations_never_acknowledge_or_clear() {
    let (mut h, trace) = qsfp(None);
    let status = h.status().unwrap();
    assert_eq!(status.low_power, Some(true));
    assert_eq!(
        status
            .tx_disabled
            .unwrap()
            .into_iter()
            .map(|l| l.value)
            .collect::<Vec<_>>(),
        [true, false, true, false]
    );
    assert!(status.rx_los.is_none());
    assert!(status.tx_los.is_none());
    assert!(status.tx_fault.is_none());
    assert!(status.rx_cdr_lol.is_none());
    assert!(status.tx_cdr_lol.is_none());
    assert!(trace
        .borrow()
        .iter()
        .all(|&(_, p, _, start, len)| p != 0 || start >= 22 || start + len <= 2));
    assert!(trace
        .borrow()
        .iter()
        .all(|&(_, _, _, start, _)| start != 194));
    trace.borrow_mut().clear();

    let refusal = h.get(Concept::RxLos).unwrap_err();
    assert_eq!(refusal.kind(), ErrorKind::StateChangingRead);
    assert!(refusal.message().contains("latched_flags()"));
    let byte2 = h.field("flat_memory", None).unwrap_err();
    assert_eq!(byte2.kind(), ErrorKind::StateChangingRead);
    assert!(byte2.message().contains("field_clearing"));
    assert!(trace
        .borrow()
        .iter()
        .all(|&(_, p, _, start, len)| p != 0 || start >= 22 || start + len <= 2));
    assert_eq!(h.get(Concept::LowPower).unwrap().value, Value::Flag(true));
    assert!(
        matches!(h.get(Concept::TxDisabled).unwrap().value, Value::Lanes(lanes) if lanes.len() == 4)
    );
    assert!(trace
        .borrow()
        .iter()
        .all(|&(_, p, _, start, len)| p != 0 || start >= 22 || start + len <= 2));
    trace.borrow_mut().clear();
    let flags = h.latched_flags().unwrap();
    assert_eq!(flags.temperature_high_alarm_flag, Some(true));
    assert_eq!(
        flags
            .latched_rx_los
            .unwrap()
            .into_iter()
            .map(|l| l.value)
            .collect::<Vec<_>>(),
        [true, false, true, false]
    );
    assert_eq!(
        trace
            .borrow()
            .iter()
            .filter(|&&(_, _, _, start, _)| start < 22)
            .copied()
            .collect::<Vec<_>>(),
        [(0x50, 0, 0, 0, 2), (0x50, 0, 0, 3, 5), (0x50, 0, 0, 9, 6)]
    );

    // An all-latched SFF-8636 module (no passive low_power or tx_disabled)
    // refuses status() with state_changing_read naming latched_flags() and
    // never touches byte 2 or flag bytes 3-21.
    let trace_all_latched = Trace::default();
    let mut latched_only = [0; 256];
    latched_only[..7].copy_from_slice(&[0x11, 0x0a, 0x02, 0xa5, 0x06, 0x69, 0x80]);
    latched_only[195] = 0x80; // Page 02h only; no Tx disable option, no Power Override.
    let mut h = open_transport(
        Pages {
            trace: trace_all_latched.clone(),
            images: vec![(0x50, 0, 0, latched_only)],
            fail_at: None,
        },
        OpenOptions::default(),
    )
    .unwrap();
    trace_all_latched.borrow_mut().clear();
    let err = h.status().unwrap_err();
    assert_eq!(err.kind(), ErrorKind::StateChangingRead);
    assert!(err.message().contains("latched_flags()"));
    assert!(trace_all_latched
        .borrow()
        .iter()
        .all(|&(_, p, _, start, len)| p != 0 || start >= 22 || start + len <= 2));
}

#[test]
fn clearing_uncertainty_only_after_attempt_and_named_step_matches() {
    let (mut h, _) = qsfp(Some((0, 0, 9)));
    let failure = h.latched_flags().unwrap_err();
    assert_eq!(failure.kind(), ErrorKind::Transport);
    assert!(failure.message().contains("may have caused: clear_on_read"));
    assert!(!failure.message().contains("acknowledge_on_read"));
    let (mut h, _) = qsfp(Some((0, 0, 194)));
    assert!(!h
        .latched_flags()
        .unwrap_err()
        .message()
        .contains("may have caused"));

    let (mut h, _) = qsfp(None);
    let mut unnamed = h.begin_read_area(Area::LatchedFlags);
    assert!(unnamed.next_read().unwrap().is_none());
    assert_eq!(
        unnamed.finish_json().unwrap().unwrap_err().kind(),
        ErrorKind::StateChangingRead
    );
    let mut named = h.begin_latched_flags();
    let mut transport = [0; 256];
    transport[1] = 0x0a;
    transport[3..7].copy_from_slice(&[0xa5, 6, 0x69, 0x80]);
    transport[194..196].copy_from_slice(&[0x30, 0x1a]);
    transport[220] = 0x34;
    while let Some(read) = named.next_read().unwrap() {
        let start = usize::from(read.offset);
        assert!(
            start > 2 || start + read.len <= 2,
            "flag step must never acknowledge startup"
        );
        named.supply(&transport[start..start + read.len]).unwrap();
    }
    let flags = h.latched_flags().unwrap();
    assert_eq!(
        named.finish_json().unwrap().unwrap(),
        openxcvr::xcvr::json::area(Area::LatchedFlags, flags.standard, &flags.values()).unwrap()
    );
}

#[test]
fn cmis_mixed_status_returns_passive_fields_and_skips_latched_flags() {
    let trace = Trace::default();
    let mut lower = [0; 256];
    lower[..4].copy_from_slice(&[0x18, 0x53, 0, 6]);
    lower[26] = 0x10;
    let mut ads = [0; 256];
    ads[142] = 1; // BanksSupported: banks 0 and 1.
    ads[155] = 2;
    ads[157] = 1; // Tx failure is advertised.
    let mut page10 = [0; 256];
    page10[130] = 2;
    let mut page11 = [0; 256];
    page11[128..132].fill(0x44);
    page11[135] = 1;
    let mut h = open_transport(
        Pages {
            trace: trace.clone(),
            fail_at: None,
            images: vec![
                (0x50, 0, 0, lower),
                (0x50, 1, 0, ads),
                (0x50, 0x10, 0, page10),
                (0x50, 0x10, 1, page10),
                (0x50, 0x11, 0, page11),
                (0x50, 0x11, 1, page11),
            ],
        },
        OpenOptions::default(),
    )
    .unwrap();
    trace.borrow_mut().clear();
    let status = h.status().unwrap();
    assert_eq!(status.low_power, Some(true));
    assert_eq!(status.module_state.as_ref().unwrap().name, "module_ready");
    assert_eq!(status.tx_disabled.as_ref().unwrap().len(), 16);
    assert_eq!(status.data_path_state.as_ref().unwrap().len(), 16);
    assert!(status.tx_fault.is_none());
    assert!(status.rx_los.is_none());
    assert!(status.tx_los.is_none());
    assert!(status.rx_cdr_lol.is_none());
    assert!(status.tx_cdr_lol.is_none());
    // status() must never touch latched flag advertisements (01h:157-158) or
    // latched flag bytes (11h:135-148).
    assert!(trace.borrow().iter().all(|&(_, p, _, start, len)| {
        let latched_ad = p == 1 && start < 159 && start + len > 157;
        let latched_flag = p == 0x11 && start + len > 132;
        !(latched_ad || latched_flag)
    }));
    trace.borrow_mut().clear();
    let refusal = h.get(Concept::TxFault).unwrap_err();
    assert_eq!(refusal.kind(), ErrorKind::StateChangingRead);
    assert!(refusal.message().contains("latched_flags()"));
    assert!(trace.borrow().iter().all(|&(_, p, _, _, _)| p != 0x11));
    trace.borrow_mut().clear();
    let lanes = h.get(Concept::DataPathState).unwrap().value;
    assert!(matches!(lanes, Value::Lanes(lanes) if lanes.iter().map(|l| l.lane).eq(1..=16)));
    assert_eq!(
        trace
            .borrow()
            .iter()
            .filter(|&&(_, p, _, _, _)| p == 0x11)
            .copied()
            .collect::<Vec<_>>(),
        [(0x50, 0x11, 0, 128, 4), (0x50, 0x11, 1, 128, 4)]
    );
    let flags = h.latched_flags().unwrap();
    assert_eq!(
        flags
            .latched_tx_fault
            .unwrap()
            .iter()
            .filter(|l| l.value)
            .map(|l| l.lane)
            .collect::<Vec<_>>(),
        [1, 9]
    );
}

#[test]
fn sfp_pin_status_is_passive_and_unknown_vendor_flags_are_not_read() {
    let trace = Trace::default();
    let mut a0 = [0; 256];
    a0[0] = 3;
    a0[93] = 0xf0; // Advertises both pin status and optional alarm/warning flags.
    a0[94] = 10;
    let mut a2 = [0; 256];
    a2[110] = 0x82;
    a2[112..118].fill(0xff);
    let mut h = open_transport(
        Pages {
            trace: trace.clone(),
            fail_at: None,
            images: vec![(0x50, 0, 0, a0), (0xa0, 0, 0, a0), (0xa2, 0, 0, a2)],
        },
        OpenOptions::default(),
    )
    .unwrap();
    trace.borrow_mut().clear();
    let status = h.status().unwrap();
    assert!(status.rx_los.unwrap()[0].value);
    assert!(!status.tx_fault.unwrap()[0].value);
    assert!(status.tx_disabled.unwrap()[0].value);
    assert_eq!(
        h.latched_flags().unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    assert_eq!(
        trace
            .borrow()
            .iter()
            .filter(|&&(a, _, _, _, _)| a == 0xa2)
            .copied()
            .collect::<Vec<_>>(),
        [(0xa2, 0, 0, 110, 1)]
    );
    a0[92] = 4;
    let mut capture = open_bytes(
        Bytes::Pages(&[("a0h", &a0), ("a2h", &a2)]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(capture.status().unwrap_err().kind(), ErrorKind::Unsupported);
}

#[test]
fn assumed_sff8636_edition_does_not_admit_unverified_status_or_flags() {
    let trace = Trace::default();
    let mut bytes = [0; 256];
    bytes[..7].copy_from_slice(&[0x11, 0x00, 0x02, 0xa5, 0x06, 0x69, 0x80]);
    bytes[86] = 5;
    bytes[93] = 3;
    bytes[194..196].copy_from_slice(&[0x30, 0x1a]);
    bytes[220] = 0x34;
    let mut h = open_transport(
        Pages {
            trace: trace.clone(),
            images: vec![(0x50, 0, 0, bytes)],
            fail_at: None,
        },
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .unwrap();
    assert!(h.standard().assumed);
    trace.borrow_mut().clear();
    assert_eq!(h.status().unwrap_err().kind(), ErrorKind::Unsupported);
    let passive_status_reads = std::mem::take(&mut *trace.borrow_mut());
    assert_eq!(
        h.latched_flags().unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    // The prelude confirms the reported revision; it does not qualify
    // latched flags whose bindings need a supported revision.
    assert_eq!(
        std::mem::take(&mut *trace.borrow_mut()),
        [(0x50, 0, 0, 0, 2)]
    );
    assert_eq!(
        h.get(Concept::LowPower).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    assert_eq!(
        h.get(Concept::TxDisabled).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    assert!(trace
        .borrow()
        .iter()
        .chain(&passive_status_reads)
        .all(|&(_, _, _, start, len)| start == 1 && len == 1));
}

#[test]
fn live_cmis_52_allows_qualified_status_and_prerequisites() {
    let trace = Trace::default();
    let mut lower = [0; 256];
    lower[..4].copy_from_slice(&[0x18, 0x52, 0x00, 0x06]);
    lower[26] = 0x10;
    let mut h = open_transport(
        Pages {
            trace: trace.clone(),
            images: vec![
                (0x50, 0, 0, lower),
                (0x50, 1, 0, [0; 256]),
                (0x50, 0x11, 0, [0; 256]),
            ],
            fail_at: None,
        },
        OpenOptions::default(),
    )
    .unwrap();
    trace.borrow_mut().clear();
    h.get(Concept::ModuleState).unwrap();
    h.status().unwrap();
    assert!(trace
        .borrow()
        .iter()
        .any(|&(_, _, page, start, len)| { page == 0 && (start..start + len).contains(&3) }));
    assert_eq!(h.get(Concept::LowPower).unwrap().value, Value::Flag(true));
    assert!(trace
        .borrow()
        .iter()
        .all(|&(_, _, page, start, len)| { page != 0 || !(start..start + len).contains(&8) }));
}
