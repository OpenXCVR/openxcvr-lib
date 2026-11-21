//! Public witnesses for advertised supported near-end media lanes.
use openxcvr::{
    core::{error::ModuleError, rev::Rev, transport::Transport},
    xcvr::{
        open_bytes, open_transport,
        pure::{Reason, Support},
        Bytes, Concept, ErrorKind, OpenOptions, ReadRequest, Value, Xcvr,
    },
};
use std::{cell::RefCell, rc::Rc};

const LOWER: &[u8] =
    include_bytes!("../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.lower.bin");
const UPPER: &[u8] =
    include_bytes!("../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-00h.bin");
const ADVERTISING: &[u8] =
    include_bytes!("../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-01h.bin");

#[test]
fn captured_zr_advertises_one_supported_near_end_media_lane() {
    let mut module = open_bytes(
        Bytes::Pages(&[
            ("lower", LOWER),
            ("page-00h", UPPER),
            ("page-01h", ADVERTISING),
        ]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(module.standard().reported_revision, 0x53);
    assert_eq!(module.standard().decoded_revision, Rev::CMIS_5_3);
    assert!(!module.standard().assumed);
    assert_eq!(
        (
            LOWER[2] & 0x80,
            ADVERTISING[142 - 128] & 3,
            UPPER[210 - 128]
        ),
        (0, 0, 0xfe)
    );
    let media_count =
        Concept::from_name("media_lane_count").expect("missing unified media_lane_count concept");
    assert_eq!(module.get(media_count).unwrap().value, Value::Count(1));
    assert_eq!(module.media().unwrap().media_lane_count, Some(1));
    assert_eq!(module.media().unwrap().host_lane_count, None);
    assert_eq!(
        module
            .field("media_lane_unsupported_lane_1", None)
            .unwrap()
            .raw,
        [0xfe],
    );
}

const EDITIONS: [(u8, Rev); 7] = [
    (0x30, Rev::CMIS_3_0),
    (0x40, Rev::CMIS_4_0),
    (0x50, Rev::CMIS_5_0),
    (0x51, Rev::CMIS_5_1),
    (0x52, Rev::CMIS_5_2),
    (0x53, Rev::CMIS_5_3),
    (0x54, Rev::CMIS_5_4),
];

fn check_revision(h: &Xcvr, code: u8, rev: Rev) {
    assert_eq!(h.standard().reported_revision, code);
    assert_eq!(h.standard().decoded_revision, rev);
    assert!(!h.standard().assumed);
}

fn check_availability(h: &mut Xcvr, expected: Result<u64, Reason>) {
    use Concept::{HostLaneCount, MediaLaneCount};
    assert_eq!(
        h.supports(HostLaneCount).unwrap(),
        Support::Unsupported(Reason::FamilyHasNone)
    );
    assert_eq!(
        h.get(HostLaneCount).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    match expected {
        Ok(count) => {
            assert_eq!(h.supports(MediaLaneCount).unwrap(), Support::Supported);
            let named = h.get(MediaLaneCount).unwrap();
            assert_eq!(named.standard, h.standard());
            assert_eq!(named.value, Value::Count(count));
        }
        Err(reason) => {
            assert_eq!(
                h.supports(MediaLaneCount).unwrap(),
                Support::Unsupported(reason)
            );
            assert_eq!(
                h.get(MediaLaneCount).unwrap_err().kind(),
                if reason == Reason::NotSupplied {
                    ErrorKind::NotSupplied
                } else {
                    ErrorKind::Unsupported
                }
            );
        }
    }
    let media = h.media().unwrap();
    assert_eq!(media.host_lane_count, None);
    assert_eq!(media.media_lane_count, expected.ok());
    // The same ZR base image carries a connector, whether or not the count is available.
    assert!(media.connector.is_some());
}

#[test]
fn every_edition_distinguishes_flags_from_optional_or_incomplete_claims() {
    for (code, rev) in EDITIONS {
        let mut lower = LOWER.to_vec();
        lower[1] = code;
        let mut upper = UPPER.to_vec();
        let mut advertising = ADVERTISING.to_vec();
        for (mask, banks, expected) in [
            (0x00, 0b00, Ok(8)),
            (0xff, 0b00, Ok(0)),
            (0xf0, 0b00, Ok(4)),
            (0x00, 0b01, Err(Reason::NotAdvertised)),
            (0x00, 0b10, Err(Reason::NotAdvertised)),
            (0x00, 0b11, Err(Reason::NotAdvertised)),
        ] {
            upper[210 - 128] = mask;
            advertising[142 - 128] = 0xf0 | banks;
            advertising[174 - 128] = 0xe1;
            let mut h = open_bytes(
                Bytes::Pages(&[
                    ("lower", &lower),
                    ("page-00h", &upper),
                    ("page-01h", &advertising),
                ]),
                OpenOptions::default(),
            )
            .unwrap();
            check_revision(&h, code, rev);
            check_availability(
                &mut h,
                if rev.major < 5 {
                    Err(Reason::RevisionHasNone)
                } else {
                    expected
                },
            );
        }
    }
}

#[test]
fn missing_is_not_zero_and_flat_is_not_a_lane_extent() {
    let mut lower = LOWER.to_vec();
    lower[1] = 0x54;
    let mut p0 = UPPER.to_vec();
    let mut p1 = ADVERTISING.to_vec();
    for (flat, mask, banks, extra, expected) in [
        (false, Some(0xff), 0, None, Ok(0)),
        (false, None, 0, None, Err(Reason::NotSupplied)),
        (false, Some(0), 3, Some(0xe0), Ok(8)),
        (false, Some(0), 3, Some(0xe1), Err(Reason::NotAdvertised)),
        (false, Some(0), 3, None, Err(Reason::NotSupplied)),
        (true, Some(0), 0, Some(0), Err(Reason::NotAdvertised)),
    ] {
        lower[2] = (lower[2] & 0x7f) | (u8::from(flat) << 7);
        p1[142 - 128] = banks;
        p1[174 - 128] = extra.unwrap_or_default();
        p0[210 - 128] = mask.unwrap_or_default();
        let upper = if mask.is_some() {
            &p0[..]
        } else {
            &p0[..210 - 128]
        };
        let advertising = if extra.is_some() {
            &p1[..]
        } else {
            &p1[..174 - 128]
        };
        let mut h = open_bytes(
            Bytes::Pages(&[
                ("lower", &lower),
                ("page-00h", upper),
                ("page-01h", advertising),
            ]),
            OpenOptions::default(),
        )
        .unwrap();
        check_revision(&h, 0x54, Rev::CMIS_5_4);
        check_availability(&mut h, expected);
    }
    lower[2] &= 0x7f;
    let mut h = open_bytes(
        Bytes::Pages(&[("lower", &lower), ("page-00h", &p0)]),
        OpenOptions::default(),
    )
    .unwrap();
    check_revision(&h, 0x54, Rev::CMIS_5_4);
    check_availability(&mut h, Err(Reason::NotSupplied));
}

// Recording caller transport, like unified_underneath::Script. A successful
// named query can serve only the layout, qualifier(s), revision and payload.
#[derive(Clone)]
struct Recording {
    lower: Vec<u8>,
    advertising: Vec<u8>,
    reads: Rc<RefCell<Vec<ReadRequest>>>,
}

impl Transport for Recording {
    fn read(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        out: &mut [u8],
    ) -> Result<(), ModuleError> {
        self.reads.borrow_mut().push(ReadRequest {
            slave_addr,
            page,
            bank,
            offset,
            len: out.len(),
        });
        assert_eq!((slave_addr, bank), (0x50, 0));
        let start = usize::from(offset);
        let supplied = match (page, offset, out.len()) {
            (0, 0, 2) | (0, 1 | 2, 1) => &self.lower[start..start + out.len()],
            (0, 210, 1) => &UPPER[start - 128..=start - 128],
            (1, 142 | 174, 1) => self
                .advertising
                .get(start - 128..=start - 128)
                .ok_or_else(|| ModuleError::Io("advertisement not supplied".into()))?,
            _ => panic!(
                "unexpected read page={page}, offset={offset}, len={}",
                out.len()
            ),
        };
        out.copy_from_slice(supplied);
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("unexpected write")
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("unexpected probe")
    }
}

fn recording(code: u8, flat: bool, banks: u8, extra: u8) -> (Xcvr, Recording) {
    let mut transport = Recording {
        lower: LOWER.to_vec(),
        advertising: ADVERTISING.to_vec(),
        reads: Rc::default(),
    };
    transport.lower[1] = code;
    transport.lower[2] = (transport.lower[2] & 0x7f) | (u8::from(flat) << 7);
    transport.advertising[142 - 128] = banks;
    transport.advertising[174 - 128] = extra;
    let h = open_transport(transport.clone(), OpenOptions::default()).unwrap();
    assert_eq!(transport.take_reads(), [(0, 0)]);
    (h, transport)
}
impl Recording {
    fn take_reads(&self) -> Vec<(u8, u8)> {
        self.reads
            .take()
            .iter()
            .map(|r| (r.page, r.offset))
            .collect()
    }
}

#[test]
fn named_passive_acquisition_stops_at_qualification_and_support_never_touches_payload() {
    let c = Concept::MediaLaneCount;
    for (code, rev, flat, banks, extra, support, qualification_reads) in [
        (
            0x30,
            Rev::CMIS_3_0,
            false,
            0,
            0,
            Support::Unsupported(Reason::RevisionHasNone),
            &[][..],
        ),
        (
            0x40,
            Rev::CMIS_4_0,
            false,
            0,
            0,
            Support::Unsupported(Reason::RevisionHasNone),
            &[],
        ),
        (
            0x53,
            Rev::CMIS_5_3,
            false,
            0,
            0,
            Support::Supported,
            &[(0, 2), (0, 1), (1, 142)],
        ),
        (
            0x53,
            Rev::CMIS_5_3,
            false,
            1,
            0,
            Support::Unsupported(Reason::NotAdvertised),
            &[(0, 2), (0, 1), (1, 142)],
        ),
        (
            0x53,
            Rev::CMIS_5_3,
            false,
            3,
            0,
            Support::Unsupported(Reason::NotAdvertised),
            &[(0, 2), (0, 1), (1, 142)],
        ),
        (
            0x54,
            Rev::CMIS_5_4,
            false,
            0,
            1,
            Support::Supported,
            &[(0, 2), (0, 1), (1, 142)],
        ),
        (
            0x54,
            Rev::CMIS_5_4,
            false,
            3,
            0xe0,
            Support::Supported,
            &[(0, 2), (0, 1), (1, 142), (1, 174)],
        ),
        (
            0x54,
            Rev::CMIS_5_4,
            false,
            3,
            1,
            Support::Unsupported(Reason::NotAdvertised),
            &[(0, 2), (0, 1), (1, 142), (1, 174)],
        ),
        (
            0x54,
            Rev::CMIS_5_4,
            true,
            0,
            0,
            Support::Unsupported(Reason::NotAdvertised),
            &[(0, 2), (0, 1)],
        ),
    ] {
        let (mut h, trace) = recording(code, flat, banks, extra);
        check_revision(&h, code, rev);
        assert_eq!(h.supports(c).unwrap(), support);
        assert_eq!(trace.take_reads(), qualification_reads);
        let mut expected = qualification_reads.to_vec();
        if support == Support::Supported {
            assert_eq!(h.get(c).unwrap().value, Value::Count(1));
            expected.push((0, 210));
        } else {
            assert_eq!(h.get(c).unwrap_err().kind(), ErrorKind::Unsupported);
        }
        assert_eq!(trace.take_reads(), expected);
    }
}

#[test]
fn missing_prerequisite_stops_named_transfers_before_payload() {
    for (code, rev, banks, missing, wanted) in [
        (0x53, Rev::CMIS_5_3, 0, 142, &[(0, 2), (0, 1), (1, 142)][..]),
        (
            0x54,
            Rev::CMIS_5_4,
            3,
            174,
            &[(0, 2), (0, 1), (1, 142), (1, 174)][..],
        ),
    ] {
        let (_, mut trace) = recording(code, false, banks, 0);
        trace.advertising.truncate(missing - 128);
        let mut h = open_transport(trace.clone(), OpenOptions::default()).unwrap();
        check_revision(&h, code, rev);
        assert_eq!(trace.take_reads(), [(0, 0)]);
        assert_eq!(
            h.supports(Concept::MediaLaneCount).unwrap_err().kind(),
            ErrorKind::Transport
        );
        assert_eq!(trace.take_reads(), wanted);
        assert_eq!(
            h.get(Concept::MediaLaneCount).unwrap_err().kind(),
            ErrorKind::Transport
        );
        assert_eq!(trace.take_reads(), wanted);
    }
}

#[test]
fn incomplete_layout_metadata_refuses_passive_count_before_any_transfer() {
    for (code, rev) in EDITIONS[2..5].iter().copied() {
        let (mut h, trace) = recording(code, false, 0, 0);
        check_revision(&h, code, rev);
        for error in [
            h.get(Concept::MediaLaneCount).unwrap_err(),
            h.supports(Concept::MediaLaneCount).unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::Unsupported);
            assert!(error
                .message()
                .contains("lacks complete read-effect qualification"));
            assert!(error.message().contains("page 0x00, byte 2"));
        }
        assert!(trace.take_reads().is_empty());
    }
}
