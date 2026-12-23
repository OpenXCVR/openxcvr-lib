//! Public classic application-list witnesses. The legacy full-page API is not
//! used to produce either the tuples or the expected acquisition trace.
use openxcvr::{
    core::{
        error::{IoError, ModuleError},
        rev::Rev,
        transport::Transport,
    },
    xcvr::{
        json, open_bytes, open_transport,
        pure::{Reason, Support},
        Applications, Area, Bytes, Concept, ErrorKind, OpenOptions, ReadRequest, Value, Xcvr,
    },
};
use openxcvr_transports::{Error as TransportError, ErrorKind as TransportKind};
use std::{cell::RefCell, rc::Rc};

const LOWER: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-4-0-osfp-2x400g-dr4.lower.bin");
const LOWER_50: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-0-osfp-2x400g-fr4.lower.bin");
const PAGE_50: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-0-osfp-2x400g-fr4.page-01h.bin");
const LOWER_51: &[u8] =
    include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-1-osfp-2x800g-dr4.lower.bin");
const WITNESS: [[u64; 4]; 3] = [[0x50, 0x1c, 4, 4], [0x4c, 0x14, 1, 1], [0x52, 0x56, 8, 8]];
const APPS: Concept = Concept::Applications;

fn open(lower: &[u8], continuation: Option<&[u8]>) -> Xcvr {
    let mut parts = vec![("lower", lower)];
    if let Some(page) = continuation {
        parts.push(("page-01h", page));
    }
    open_bytes(Bytes::Pages(&parts), OpenOptions::default()).unwrap()
}

fn verify(handle: &mut Xcvr, edition: Rev, expected: &[[u64; 4]]) -> Vec<Applications> {
    let standard = handle.standard();
    assert_eq!(standard.decoded_revision, edition);
    assert_eq!(
        standard.reported_revision,
        edition.major << 4 | edition.minor
    );
    assert!(!standard.assumed);
    let result = handle
        .get(APPS)
        .expect("complete advertised records are supplied");
    assert_eq!(result.standard, standard);
    let Value::List(records) = &result.value else {
        panic!("expected a list of application records")
    };
    assert_eq!(records.len(), expected.len());
    for (index, (record, expected)) in records.iter().zip(expected).enumerate() {
        let Value::Record(members) = record else {
            panic!("slot {} is not a record", index + 1)
        };
        for (name, expected) in [
            "applications.host_interface_code",
            "applications.media_interface_code",
            "applications.host_lane_count",
            "applications.media_lane_count",
        ]
        .iter()
        .zip(expected)
        {
            let actual = members
                .iter()
                .find(|(key, _)| key.name() == *name)
                .map(|(_, value)| value);
            assert_eq!(
                actual,
                (name.ends_with("_code") || *expected != 0).then_some(&Value::Count(*expected)),
                "slot {} {name}",
                index + 1
            );
        }
    }
    let media = handle.media().unwrap();
    let named: serde_json::Value =
        serde_json::from_str(&json::concept(APPS, standard, &result.value).unwrap()).unwrap();
    let area: serde_json::Value =
        serde_json::from_str(&json::area(Area::Media, standard, &media.values()).unwrap()).unwrap();
    assert!(area["values"]["applications"].is_array());
    assert_eq!(area["values"]["applications"], named["value"]);
    media.applications.unwrap()
}

#[test]
fn reports_three_classic_applications_without_reading_past_the_terminator() {
    // CMIS 4.0 Tables 8-12/13: three occupied entries, followed by just
    // the host-ID terminator. No other byte of the fourth slot is present.
    assert_eq!(LOWER[1], 0x40);
    assert_eq!(
        [LOWER[86], LOWER[90], LOWER[94], LOWER[98]],
        [0x50, 0x4c, 0x52, 0xff]
    );
    assert_eq!(Concept::from_name("applications"), Some(APPS));
    let apps = verify(&mut open(&LOWER[..99], None), Rev::CMIS_4_0, &WITNESS);
    let first = &apps[0];
    assert_eq!(first.declaration_kind.as_deref(), Some("cmis_descriptor"));
    assert_eq!(
        first.host_interface_namespace.as_deref(),
        Some("Sff8024HostElectricalInterface")
    );
    assert_eq!(
        first.media_interface_namespace.as_deref(),
        Some("Sff8024SmfMediaInterface")
    );
    assert!(first.host_interface_name.is_some());
    assert!(first.media_interface_name.is_some());
}

#[test]
fn missing_terminator_and_ff_first_are_not_complete_lists() {
    let mut missing = open(&LOWER[..98], None);
    assert_eq!(
        missing.get(APPS).unwrap_err().kind(),
        ErrorKind::NotSupplied
    );
    assert_eq!(missing.media().unwrap().applications, None);
    let mut lower = LOWER[..87].to_vec();
    lower[86] = 0xff;
    let mut empty = open(&lower, None);
    let err = empty.get(APPS).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert!(err.message().contains("first slot must advertise"));
    assert_eq!(empty.media().unwrap().applications, None);
}

#[test]
fn nonzero_positive_tuples_at_each_reported_edition() {
    let mut v3 =
        *include_bytes!("../../../../tests/fixtures/cmis/synthetic-cmis-3-0-qsfp-dd.lower.bin");
    assert_eq!(v3[1], 0x30);
    // CMIS 3.0 Tables 25/26 and Appendix C 78/80: 400GAUI-8 / 400GBASE-DR4,
    // followed by 100GAUI-2 / 100GBASE-DR; explicit independent lane nibbles.
    v3[85..95].copy_from_slice(&[2, 0x11, 0x1c, 0x84, 1, 0x0d, 0x14, 0x21, 0x55, 0xff]);
    let apps = verify(
        &mut open(&v3[..95], None),
        Rev::CMIS_3_0,
        &[[0x11, 0x1c, 8, 4], [0x0d, 0x14, 2, 1]],
    );
    assert_eq!(
        apps[0].host_interface_namespace.as_deref(),
        Some("cmis_3_0_table_78")
    );
    assert_eq!(
        apps[0].media_interface_namespace.as_deref(),
        Some("cmis_3_0_table_80")
    );
    assert_eq!(apps[0].host_interface_name, None); // no later SFF-8024 names
    verify(&mut open(&LOWER[..99], None), Rev::CMIS_4_0, &WITNESS);
    verify(
        &mut open(LOWER_50, Some(&PAGE_50[..100])),
        Rev::CMIS_5_0,
        &[
            [0x50, 0x1d, 4, 4],
            [0x0f, 0x18, 4, 4],
            [0x4c, 0x15, 1, 1],
            [0x42, 0x10, 4, 4],
            [0x4e, 0xc0, 2, 2],
            [0x52, 0x00, 8, 8],
            [0x4f, 0x1d, 4, 4],
            [0x4b, 0x15, 1, 1],
            [0x51, 0x00, 8, 8],
        ],
    );
    verify(
        &mut open(&LOWER_51[..107], None),
        Rev::CMIS_5_1,
        &[
            [0x82, 0x77, 4, 4],
            [0x81, 0x75, 2, 2],
            [0x80, 0x73, 1, 1],
            [0x50, 0x1c, 4, 4],
            [0x4c, 0x14, 1, 1],
        ],
    );
    let mut v52 =
        *include_bytes!("../../../../tests/fixtures/cmis/synthetic-cmis-5-2-qsfp-dd.lower.bin");
    assert_eq!(v52[1], 0x52);
    // Table 8-20: a SMF declaration and a custom host ID; media width
    // zero in the latter is an implicit declaration, not a zero lane count.
    v52[85..95].copy_from_slice(&[2, 0x11, 0x1c, 0x84, 1, 0xc9, 0xf9, 0x20, 0x55, 0xff]);
    let apps = verify(
        &mut open(&v52[..95], None),
        Rev::CMIS_5_2,
        &[[0x11, 0x1c, 8, 4], [0xc9, 0xf9, 2, 0]],
    );
    assert_eq!(apps[1].host_interface_name, None);
    assert_eq!(apps[1].media_interface_name, None);
    assert_eq!(apps[1].media_lane_count, None);
}

#[test]
fn full_lower_requires_layout_and_the_advertised_continuation() {
    let mut lower = LOWER_50.to_vec();
    let no_page = open(&lower, None).get(APPS).unwrap_err();
    assert_eq!(no_page.kind(), ErrorKind::NotSupplied);
    assert_eq!(
        open(&lower, Some(&PAGE_50[..98]))
            .get(APPS)
            .unwrap_err()
            .kind(),
        ErrorKind::NotSupplied
    );
    assert!(open(&lower, None).media().unwrap().applications.is_none());
    lower[2] |= 0x80; // Explicitly flat: Page 01h is not part of this layout.
    let mut flat = open(&lower, Some(PAGE_50));
    assert_eq!(flat.media().unwrap().applications.unwrap().len(), 8);

    // Fill both layout sections with nonzero, valid tuples. The last slot's
    // count byte is sufficient: the assignment and every later byte are absent.
    lower[2] &= 0x7f;
    let mut next = PAGE_50[..122].to_vec();
    for slot in 0..7 {
        let at = 95 + 4 * slot;
        next[at..at + 3].copy_from_slice(&[0x0d, 0x14, 0x21]);
    }
    let complete = open(&lower, Some(&next))
        .media()
        .unwrap()
        .applications
        .unwrap();
    assert_eq!(complete.len(), 15);
    assert_eq!(
        (
            complete[14].host_interface_code,
            complete[14].media_lane_count
        ),
        (Some(0x0d), Some(1))
    );
    assert_eq!(
        open(&lower, Some(&next[..121]))
            .get(APPS)
            .unwrap_err()
            .kind(),
        ErrorKind::NotSupplied
    );
}

#[derive(Clone)]
struct Recording {
    lower: Vec<u8>,
    page01: Option<&'static [u8]>,
    reads: Rc<RefCell<Vec<(u8, u8, usize)>>>,
}

impl Transport for Recording {
    fn read(
        &mut self,
        addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        out: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert_eq!((addr, bank), (0x50, 0));
        self.reads.borrow_mut().push((page, offset, out.len()));
        let (part, start) = match (page, self.page01) {
            (0, _) => (self.lower.as_slice(), usize::from(offset)),
            (1, Some(upper)) => (upper, usize::from(offset) - 128),
            _ => panic!("unexpected Page {page:02x}h acquisition"),
        };
        let part = part
            .get(start..start + out.len())
            .ok_or_else(|| ModuleError::Io("test does not supply this read".into()))?;
        out.copy_from_slice(part);
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("unexpected write")
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("unexpected probe")
    }
}

fn transport(lower: &[u8]) -> (Xcvr, Recording) {
    transport_with_page01(lower, None)
}

fn transport_with_page01(lower: &[u8], page01: Option<&'static [u8]>) -> (Xcvr, Recording) {
    let source = Recording {
        lower: lower.to_vec(),
        page01,
        reads: Rc::default(),
    };
    let handle = open_transport(source.clone(), OpenOptions::default()).unwrap();
    assert_eq!(source.reads.take(), [(0, 0, 2)]);
    (handle, source)
}

const TRACE: &[(u8, u8, usize)] = &[
    (0, 1, 1),
    (0, 86, 1),
    (0, 85, 1),
    (0, 87, 2),
    (0, 90, 1),
    (0, 91, 2),
    (0, 94, 1),
    (0, 95, 2),
    (0, 98, 1),
];

#[test]
fn recording_transport_reads_one_host_first_and_never_pulls_capability_payload() {
    let (mut handle, io) = transport(&LOWER[..99]);
    assert_eq!(handle.supports(APPS).unwrap(), Support::Supported);
    assert_eq!(io.reads.take(), [(0, 1, 1)]);
    assert_eq!(
        handle.get(APPS).unwrap(),
        open(&LOWER[..99], None).get(APPS).unwrap()
    );
    assert_eq!(io.reads.take(), TRACE);

    let (mut handle, io) = transport(&LOWER[..91]); // slot 2 has host ID, not payload
    assert_eq!(handle.get(APPS).unwrap_err().kind(), ErrorKind::Transport);
    assert_eq!(io.reads.take(), TRACE[..6]);
    let mut short = open(&LOWER[..86], None);
    assert_eq!(
        short.supports(APPS).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );
}

#[test]
fn supplied_steps_share_the_trace_and_stop_before_fetching_past_gaps() {
    let handle = open(&LOWER[..2], None);
    let mut step = handle.begin_get(APPS);
    for &(page, offset, len) in TRACE {
        let expected = ReadRequest {
            slave_addr: 0x50,
            page,
            bank: 0,
            offset,
            len,
        };
        assert_eq!(step.next_read().unwrap(), Some(expected));
        let at = usize::from(offset);
        step.supply(&LOWER[at..at + len]).unwrap();
    }
    assert!(step.next_read().unwrap().is_none());
    let value = open(&LOWER[..99], None).get(APPS).unwrap();
    assert_eq!(
        step.finish_json().unwrap().unwrap(),
        json::concept(APPS, value.standard, &value.value).unwrap()
    );

    let mut support = handle.begin_supports(APPS);
    let read = support.next_read().unwrap().unwrap();
    assert_eq!((read.page, read.offset, read.len), (0, 1, 1));
    support.supply(&[0x40]).unwrap();
    assert!(support.next_read().unwrap().is_none());
    assert!(support
        .finish_json()
        .unwrap()
        .unwrap()
        .contains("\"supported\":true"));

    let mut gap = handle.begin_get(APPS);
    for &(page, offset, len) in &TRACE[..5] {
        let read = gap.next_read().unwrap().unwrap();
        assert_eq!((read.page, read.offset, read.len), (page, offset, len));
        let at = usize::from(offset);
        gap.supply(&LOWER[at..at + len]).unwrap();
    }
    assert_eq!(gap.next_read().unwrap().unwrap().offset, 91);
    gap.supply_failure(Some("gap in slot two")).unwrap();
    assert!(gap.next_read().unwrap().is_none());
    assert_eq!(
        gap.finish_json().unwrap().unwrap_err().kind(),
        ErrorKind::Transport
    );
}

#[test]
fn assumed_revisions_do_not_publish_an_application_list() {
    let mut unknown = LOWER[..99].to_vec();
    unknown[1] = 0x41;
    let mut assumed = open_bytes(
        Bytes::Pages(&[("lower", &unknown)]),
        OpenOptions::default().with_assume_nearest_revision(true),
    )
    .unwrap();
    assert!(assumed.standard().assumed);
    assert_eq!(assumed.standard().decoded_revision, Rev::CMIS_4_0);
    assert_eq!(
        assumed.get(APPS).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    assert!(assumed.media().unwrap().applications.is_none());
}

#[test]
fn cmis_30_application_list_is_read_live() {
    let mut lower =
        *include_bytes!("../../../../tests/fixtures/cmis/synthetic-cmis-3-0-qsfp-dd.lower.bin");
    lower[85..95].copy_from_slice(&[2, 0x11, 0x1c, 0x84, 1, 0x0d, 0x14, 0x21, 0x55, 0xff]);
    let (mut live, _) = transport(&lower);
    let mut capture = open(&lower[..95], None);
    assert_eq!(
        live.get(APPS).unwrap().value,
        capture.get(APPS).unwrap().value
    );
}

#[test]
fn live_applications_continue_on_page_01h() {
    for revision in [0x40, 0x50] {
        let mut lower = LOWER_50.to_vec();
        lower[1] = revision;
        let (mut handle, io) = transport_with_page01(&lower, Some(PAGE_50));
        let list = handle.get(APPS).unwrap();
        assert_eq!(list, open(&lower, Some(PAGE_50)).get(APPS).unwrap());
        assert!(io.reads.take().contains(&(1, 223, 1)), "{revision:#x}");
    }
}

mod normalized {
    use super::*;
    use openxcvr::{
        core::types::management::*,
        xcvr::pure::{self, Request},
    };

    fn lower(rev: u8, flat: bool) -> Vec<u8> {
        let mut lower = vec![0; 128];
        lower[..3].copy_from_slice(&[0x19, rev, if flat { 0x80 } else { 0 }]);
        lower[85..91].copy_from_slice(&[2, 0x11, 0x1c, 0x84, 0x31, 0xff]);
        lower
    }

    fn capture(lower: &[u8], count_page: Option<&[u8]>, nad: Option<&[u8]>) -> Xcvr {
        let mut parts = vec![("lower", lower)];
        parts.extend(count_page.map(|b| ("page-01h", b)));
        parts.extend(nad.map(|b| ("page-1ch", b)));
        open_bytes(Bytes::Pages(&parts), OpenOptions::default()).unwrap()
    }

    fn count_page(count: u8) -> [u8; 48] {
        let mut page = [0; 48];
        page[47] = count;
        page
    }

    fn record(list: &Value, index: usize, member: &str) -> Option<Value> {
        let Value::List(list) = list else {
            panic!("expected applications list")
        };
        let Value::Record(record) = &list[index] else {
            panic!("expected application record")
        };
        record
            .iter()
            .find(|(c, _)| c.name().strip_prefix("applications.") == Some(member))
            .map(|(_, value)| value.clone())
    }

    fn observed(view: &mut Snapshot, page: u8, bank: u8, offset: u8, bytes: &[u8]) {
        view.ranges.push(RangeObservation {
            range: Range {
                address: 0x50,
                page,
                bank,
                offset,
                len: bytes.len() as u16,
            },
            outcome: RangeOutcome::Bytes(bytes.to_vec()),
            stamp: ObservationStamp {
                generation: view.generation,
                epoch: view.epoch,
                started_at: MonoTime(0),
                completed_at: MonoTime(0),
                source: ObservationSource::Supplied,
                freshness: Freshness::Fresh,
                consumed_effects: vec![],
            },
            requester: ReadRequester::PassiveInspection,
        });
    }

    fn supplied(rev: u8, count: u8) -> (openxcvr::xcvr::Standard, Snapshot) {
        let lower = lower(rev, false);
        let mut view = Snapshot {
            validity_interval: (MonoTime(0), MonoTime(0)),
            generation: ModuleGeneration(0),
            epoch: CacheEpoch(0),
            ranges: vec![],
        };
        observed(&mut view, 0, 0, 0, &lower[..3]);
        observed(&mut view, 0, 0, 85, &[2]); // selector only, not the classic list
        observed(&mut view, 1, 0, 175, &[count]);
        (open(&lower[..3], None).standard(), view)
    }

    #[test]
    fn same_count_byte_has_different_extent_in_exact_53h_and_54h() {
        // 10h has zero low-nibble banks in 5.3 (Table 8-57), but 16 banks
        // in 5.4 (Table 8-59). BEh in the paged 5.4 basic record hides its UID.
        let old = lower(0x53, false);
        let mut new = lower(0x54, false);
        new[86..88].fill(0xbe);
        let count = count_page(0x10);
        let nad = [0x0d, 0x14, 0x21, 0, 0, 0, 0x12, 0, 0xff];
        verify(
            &mut capture(&old[..91], Some(&count), Some(&nad)),
            Rev::CMIS_5_3,
            &[[0x11, 0x1c, 8, 4]],
        );
        let decoded = capture(&new[..91], Some(&count), Some(&nad))
            .get(APPS)
            .unwrap();
        assert_eq!(
            record(&decoded.value, 0, "host_interface_code"),
            Some(Value::Count(0x0d))
        );
        assert_eq!(
            record(&decoded.value, 0, "host_interface_group"),
            Some(Value::Count(1))
        );
        assert_eq!(
            record(&decoded.value, 0, "media_interface_group"),
            Some(Value::Count(2))
        );
        assert_eq!(record(&decoded.value, 0, "host_interface_name"), None);
        assert_eq!(record(&decoded.value, 0, "media_interface_name"), None);
        assert_eq!(
            capture(&new[..91], Some(&count), None)
                .get(APPS)
                .unwrap_err()
                .kind(),
            ErrorKind::NotSupplied
        );
    }

    #[test]
    fn identical_nad_bytes_have_no_group_in_53h_and_groups_in_54h() {
        let bytes = [0x11, 0x1c, 0x84, 0, 0, 0, 0x12, 0, 0xff];
        for (rev, gids) in [(0x53, [None, None]), (0x54, [Some(1), Some(2)])] {
            let (standard, mut view) = supplied(rev, 1);
            // Byte 7 and unused assignment bytes aren't needed; supply just
            // the answers, with FF at AN2 and no bytes following it.
            observed(&mut view, 0x1c, 0, 128, &bytes[..3]);
            if rev == 0x54 {
                observed(&mut view, 0x1c, 0, 134, &bytes[6..7]);
            }
            observed(&mut view, 0x1c, 0, 136, &bytes[8..]);
            let value = pure::get(standard, APPS, &view).unwrap();
            assert_eq!(
                pure::read_plan(standard, Request::Concept(APPS), &view)
                    .unwrap()
                    .reads,
                vec![]
            );
            for ((group, name), gid) in [
                ("host_interface_group", "host_interface_name"),
                ("media_interface_group", "media_interface_name"),
            ]
            .into_iter()
            .zip(gids)
            {
                assert_eq!(record(&value, 0, group), gid.map(Value::Count));
                assert_eq!(record(&value, 0, name).is_some(), gid.is_none());
            }
            assert_eq!(
                record(&value, 0, "application_number"),
                Some(Value::Count(1))
            );
            if rev == 0x53 {
                observed(&mut view, 0x1c, 0, 134, &bytes[6..7]);
                assert_eq!(value, pure::get(standard, APPS, &view).unwrap());
            }
        }
    }

    #[test]
    fn basic_zero_count_flat_gid_and_missing_or_truncated_optional_pages() {
        let zero = count_page(0);
        for rev in [0x53, 0x54] {
            let lower = lower(rev, false);
            let positive = count_page(2);
            for page in [
                Some(zero.as_slice()),
                Some(&zero[..47]),
                None,
                Some(&positive),
            ] {
                let app = capture(&lower[..91], page, None).get(APPS).unwrap().value;
                assert_eq!(
                    record(&app, 0, "host_interface_code"),
                    Some(Value::Count(0x11))
                );
                assert_eq!(
                    record(&app, 0, "host_interface_group"),
                    (rev == 0x54).then_some(Value::Count(0))
                );
            }
            assert_eq!(
                capture(&lower[..90], None, None)
                    .get(APPS)
                    .unwrap_err()
                    .kind(),
                ErrorKind::NotSupplied
            );
        }
        let mut escaped = lower(0x54, false);
        escaped[87] = 0xbe; // media-only normalized escape
        assert_eq!(
            capture(&escaped[..91], Some(&zero), None)
                .get(APPS)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            capture(&escaped[..91], None, None)
                .get(APPS)
                .unwrap_err()
                .kind(),
            ErrorKind::NotSupplied
        );
        let nad_without_gid = [0x11, 0x1c, 0x84, 0, 0, 0];
        assert_eq!(
            capture(&escaped[..91], Some(&count_page(1)), Some(&nad_without_gid))
                .get(APPS)
                .unwrap_err()
                .kind(),
            ErrorKind::NotSupplied
        );
        let flat = lower(0x54, true);
        let app = capture(&flat[..91], Some(&count_page(255)), Some(&[0xff]))
            .get(APPS)
            .unwrap()
            .value;
        assert_eq!(
            record(&app, 0, "host_interface_group"),
            Some(Value::Count(3))
        );
        assert_eq!(
            record(&app, 0, "media_interface_group"),
            Some(Value::Count(0))
        );
        assert_eq!(record(&app, 0, "host_interface_name"), None);
        assert_eq!(
            capture(&flat[..89], None, None)
                .get(APPS)
                .unwrap_err()
                .kind(),
            ErrorKind::NotSupplied
        );

        let zr =
            include_bytes!("../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.lower.bin");
        let zr_page = include_bytes!(
            "../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr.page-01h.bin"
        );
        assert_eq!((zr[1], zr_page[47] & 15), (0x53, 5));
        let mut handle = capture(zr, Some(zr_page), None);
        assert_eq!(handle.get(APPS).unwrap_err().kind(), ErrorKind::NotSupplied);
        assert!(handle.media().unwrap().applications.is_none());
    }

    #[derive(Clone)]
    struct PagedRecording {
        lower: Vec<u8>,
        count: [u8; 48],
        banks: Vec<Vec<u8>>,
        /// How a bank that is not in `banks` fails.
        beyond: TransportKind,
        reads: Rc<RefCell<Vec<ReadRequest>>>,
    }

    impl PagedRecording {
        fn new(rev: u8, count: u8, banks: Vec<Vec<u8>>) -> Self {
            Self {
                lower: lower(rev, false),
                count: count_page(count),
                banks,
                beyond: TransportKind::Io,
                reads: Rc::default(),
            }
        }
        fn answer(&self, r: ReadRequest) -> Option<&[u8]> {
            let (bytes, offset) = match (r.page, r.bank, r.offset) {
                (0, 0, at @ 0..=127) => (self.lower.as_slice(), at),
                (1, 0, at @ 128..=255) => (self.count.as_slice(), at - 128),
                (0x1c, bank, at @ 128..=255) => {
                    (self.banks.get(usize::from(bank))?.as_slice(), at - 128)
                }
                _ => panic!("unexpected read {r:?}"),
            };
            let start = usize::from(offset);
            bytes.get(start..start + r.len)
        }
        fn open(&self) -> Xcvr {
            let handle = open_transport(self.clone(), OpenOptions::default()).unwrap();
            assert_eq!(self.reads.take(), [read(0, 0, 0, 2)]);
            handle
        }
    }

    impl Transport for PagedRecording {
        fn read(
            &mut self,
            slave_addr: u8,
            page: u8,
            bank: u8,
            offset: u8,
            out: &mut [u8],
        ) -> Result<(), ModuleError> {
            assert_eq!(slave_addr, 0x50);
            let read = read(page, bank, offset, out.len());
            self.reads.borrow_mut().push(read);
            let src = self.answer(read).ok_or_else(|| {
                let error = TransportError::new(self.beyond, "unsupplied range");
                ModuleError::Io(IoError::with_source("unsupplied range", error))
            })?;
            out.copy_from_slice(src);
            Ok(())
        }
        fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
            panic!("unexpected write")
        }
        fn probe(&mut self) -> Result<(), ModuleError> {
            panic!("unexpected probe")
        }
    }

    fn read(page: u8, bank: u8, offset: u8, len: usize) -> ReadRequest {
        ReadRequest {
            slave_addr: 0x50,
            page,
            bank,
            offset,
            len,
        }
    }

    #[test]
    fn later_transport_and_steps_read_only_admitted_members_before_ff() {
        let basic = PagedRecording::new(0x53, 0x10, vec![]);
        let mut handle = basic.open();
        assert_eq!(handle.supports(APPS).unwrap(), Support::Supported);
        assert_eq!(basic.reads.take(), [read(0, 0, 1, 1)]);
        assert!(handle.get(APPS).is_ok());
        assert_eq!(
            basic.reads.take(),
            [
                read(0, 0, 1, 1),
                read(0, 0, 2, 1),
                read(1, 0, 175, 1),
                read(0, 0, 86, 1),
                read(0, 0, 85, 1),
                read(0, 0, 87, 2),
                read(0, 0, 90, 1),
            ]
        );

        let bank = vec![0x11, 0x1c, 0x84, 0, 0, 0, 0x12, 0, 0xff];
        for rev in [0x53, 0x54] {
            let source =
                PagedRecording::new(rev, if rev == 0x53 { 1 } else { 0x10 }, vec![bank.clone()]);
            let mut handle = source.open();
            let mut trace = vec![
                read(0, 0, 1, 1),
                read(0, 0, 2, 1),
                read(1, 0, 175, 1),
                read(0x1c, 0, 128, 1),
                read(0, 0, 85, 1),
                read(0x1c, 0, 129, 2),
            ];
            if rev == 0x54 {
                trace.push(read(0x1c, 0, 134, 1));
            }
            trace.push(read(0x1c, 0, 136, 1));
            let direct = handle.get(APPS).unwrap();
            assert_eq!(source.reads.take(), trace);
            let mut step = handle.begin_get(APPS);
            for r in trace {
                assert_eq!(step.next_read().unwrap(), Some(r));
                step.supply(source.answer(r).unwrap()).unwrap();
            }
            assert_eq!(step.next_read().unwrap(), None);
            assert_eq!(
                step.finish_json().unwrap().unwrap(),
                json::concept(APPS, direct.standard, &direct.value).unwrap()
            );
        }

        let (mut handle, io) = transport(&lower(0x54, true)[..91]);
        assert!(handle.get(APPS).is_ok());
        assert_eq!(
            io.reads.take(),
            [
                (0, 1, 1),
                (0, 2, 1),
                (0, 86, 1),
                (0, 85, 1),
                (0, 87, 3),
                (0, 90, 1)
            ]
        );

        let gap = PagedRecording::new(0x54, 2, vec![bank_with_slots(0).to_vec()]);
        let mut handle = gap.open();
        assert_eq!(handle.get(APPS).unwrap_err().kind(), ErrorKind::Transport);
        assert_eq!(gap.reads.take().last(), Some(&read(0x1c, 1, 128, 1)));
    }

    /// Some switches reach bank 0 only. Then the list has a gap, as in a capture: it is
    /// missing as a whole, with the reason, and the rest of the area is still there.
    #[test]
    fn a_bank_out_of_reach_leaves_out_the_list_and_nothing_else() {
        let mut source = PagedRecording::new(0x53, 4, vec![bank_with_slots(0).to_vec()]);
        source.beyond = TransportKind::Unsupported;
        let mut handle = source.open();
        let error = handle.get(APPS).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotSupplied);
        assert!(
            error.to_string().contains("goes on after application 15"),
            "{error}"
        );
        assert_eq!(source.reads.take().last(), Some(&read(0x1c, 1, 128, 1)));

        // Any other failure of that bank, and a bank 0 out of reach, are failures.
        source.beyond = TransportKind::Nack;
        assert_eq!(
            source.open().get(APPS).unwrap_err().kind(),
            ErrorKind::Transport
        );
        source.reads.take();
        source.beyond = TransportKind::Unsupported;
        source.banks.clear();
        assert_eq!(
            source.open().get(APPS).unwrap_err().kind(),
            ErrorKind::Transport
        );
    }

    fn bank_with_slots(group: u8) -> [u8; 119] {
        let mut page = [0; 119];
        for slot in 0..15 {
            let at = 8 * slot;
            page[at..at + 3].copy_from_slice(&[0x11, 0x1c, 0x84]);
            page[at + 6] = group;
        }
        page
    }

    #[test]
    fn ordered_second_bank_and_physical_bound_without_terminator() {
        let first = bank_with_slots(0);
        for rev in [0x53, 0x54] {
            let (standard, mut view) = supplied(rev, 1);
            let end = if rev == 0x53 { 115 } else { 119 };
            observed(&mut view, 0x1c, 0, 128, &first[..end]);
            let Value::List(records) = pure::get(standard, APPS, &view).unwrap() else {
                panic!("list")
            };
            assert_eq!(records.len(), 15);
        }
        let (standard, mut view) = supplied(0x54, 2);
        observed(&mut view, 0x1c, 0, 128, &first);
        assert_eq!(
            pure::get(standard, APPS, &view).unwrap_err().kind(),
            ErrorKind::NotSupplied
        );
        observed(&mut view, 0x1c, 1, 128, &[0]);
        view.ranges.last_mut().unwrap().outcome = RangeOutcome::Failed {
            reason: "bank I/O".into(),
        };
        assert_eq!(
            pure::get(standard, APPS, &view).unwrap_err().kind(),
            ErrorKind::Transport
        );
        view.ranges.pop();
        observed(
            &mut view,
            0x1c,
            1,
            128,
            &[0x0d, 0x14, 0x21, 0, 0, 0, 0x40, 0, 0xff],
        );
        let list = pure::get(standard, APPS, &view).unwrap();
        assert_eq!(
            record(&list, 14, "application_number"),
            Some(Value::Count(15))
        );
        assert_eq!(
            record(&list, 15, "application_number"),
            Some(Value::Count(16))
        );
        assert_eq!(
            record(&list, 15, "host_interface_code"),
            Some(Value::Count(0x0d))
        );
        assert!(matches!(list, Value::List(records) if records.len() == 16));
    }

    #[test]
    fn ffh_advertises_fifteen_banks_at_53h_not_255() {
        let (standard, mut view) = supplied(0x53, 0xff);
        for bank in 0..15 {
            observed(&mut view, 0x1c, bank, 128, &bank_with_slots(0xf1)[..115]);
        }
        let value = pure::get(standard, APPS, &view).unwrap();
        assert_eq!(
            record(&value, 224, "application_number"),
            Some(Value::Count(225))
        );
        assert_eq!(record(&value, 224, "host_interface_group"), None);
        assert!(matches!(value, Value::List(v) if v.len() == 225));
    }

    #[test]
    fn full_54h_extent_uses_wide_an_and_bank_254() {
        let (standard, mut view) = supplied(0x54, 0xff);
        // One immutable public snapshot query, not 3825 queries over prefixes.
        for b in 0..255 {
            observed(
                &mut view,
                0x1c,
                b,
                128,
                &bank_with_slots(if b == 254 { 0xf0 } else { 0 }),
            );
        }
        let list = pure::get(standard, APPS, &view).unwrap();
        for i in [0, 254, 255, 256, 3810, 3824] {
            assert_eq!(
                record(&list, i, "application_number"),
                Some(Value::Count(i as u64 + 1))
            );
        }
        assert_eq!(
            record(&list, 3824, "host_interface_group"),
            Some(Value::Count(15))
        );
        assert!(matches!(list, Value::List(records) if records.len() == 3825));
    }

    #[test]
    fn recording_54h_crosses_the_round_guard_and_reaches_the_last_bank() {
        let mut banks = vec![bank_with_slots(0).to_vec(); 255];
        banks[254][118] = 0xf1;
        let source = PagedRecording::new(0x54, 0xff, banks);
        let list = source.open().get(APPS).unwrap().value;
        let reads = source.reads.take();
        assert_eq!(reads.len(), 4 + 3825 * 3);
        assert_eq!(reads.last(), Some(&read(0x1c, 254, 246, 1)));
        assert_eq!(
            record(&list, 3824, "application_number"),
            Some(Value::Count(3825))
        );
        assert_eq!(
            record(&list, 3824, "host_interface_group"),
            Some(Value::Count(15))
        );
        assert!(matches!(list, Value::List(records) if records.len() == 3825));
    }

    #[test]
    fn malformed_occupied_record_and_ff_first_are_not_empty_lists() {
        let (standard, mut view) = supplied(0x54, 1);
        observed(&mut view, 0x1c, 0, 128, &[0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(
            pure::get(standard, APPS, &view).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        view.ranges.pop();
        observed(&mut view, 0x1c, 0, 128, &[0xff]);
        assert_eq!(
            pure::get(standard, APPS, &view).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}

mod sff {
    use super::*;
    use serde_json::{json, Value as Json};

    fn sfp(revision: u8) -> [u8; 96] {
        let mut a0 = [0; 96];
        a0[0] = 3;
        a0[94] = revision;
        a0
    }

    fn qsfp(revision: u8) -> [u8; 256] {
        let mut bytes = [0; 256];
        bytes[0] = 0x11;
        bytes[1] = revision;
        bytes[2] = 4; // flat memory
        bytes[128] = bytes[0];
        bytes
    }

    fn applications(handle: &mut Xcvr) -> Json {
        let named = handle.get(APPS).unwrap();
        let full: Json =
            serde_json::from_str(&json::concept(APPS, named.standard, &named.value).unwrap())
                .unwrap();
        let area: Json = serde_json::from_str(
            &json::area(
                Area::Media,
                named.standard,
                &handle.media().unwrap().values(),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(full["value"], area["values"]["applications"]);
        full["value"].clone()
    }

    #[test]
    fn sfp_12_4_wire_bits_and_absent_cmis_members() {
        let mut a0 = sfp(0x09);
        a0[3] = 0x90; // Table 5-3: 10GBASE-ER and 10GBASE-SR.
        a0[6] = 0x08; // Table 5-3: 1000BASE-T, not the legacy MSB-first index.
        a0[92] = 0x50; // external calibration excludes the A2h secondary code.
        let mut handle = open_bytes(Bytes::Flat(&a0), OpenOptions::default()).unwrap();
        assert_eq!(handle.standard().decoded_revision, Rev::SFF8472_12_4);
        let expected = [
            (3, 7, "10GBASE-ER"),
            (3, 4, "10GBASE-SR"),
            (6, 3, "1000BASE-T"),
        ];
        let actual = applications(&mut handle);
        let records = actual.as_array().unwrap();
        assert_eq!(records.len(), expected.len());
        for (record, (byte, bit, name)) in records.iter().zip(expected) {
            assert_eq!(
                record,
                &json!({
                    "declaration_kind": "sff_compliance",
                    "compliance_namespace": "sff_8472_table_5_3",
                    "compliance_byte": byte,
                    "compliance_bit": bit,
                    "compliance_name": name,
                })
            );
        }
    }

    #[test]
    fn qsfp_2_11_either_selector_requires_the_same_extension() {
        for (ethernet, fibre_channel) in [(0x80, 0), (0, 0x02), (0x80, 0x02)] {
            let mut bytes = qsfp(0x09);
            bytes[131] = ethernet;
            bytes[138] = fibre_channel;
            bytes[192] = 0xfe; // Table 4-4: reserved, retain the active raw code.
            let mut missing =
                open_bytes(Bytes::Flat(&bytes[..192]), OpenOptions::default()).unwrap();
            assert_eq!(missing.standard().decoded_revision, Rev::SFF8636_2_11);
            assert_eq!(
                missing.get(APPS).unwrap_err().kind(),
                ErrorKind::NotSupplied
            );
            assert!(missing.media().unwrap().applications.is_none());
            let mut complete = open_bytes(Bytes::Flat(&bytes), OpenOptions::default()).unwrap();
            assert_eq!(
                applications(&mut complete),
                json!([{
                    "declaration_kind": "sff_compliance",
                    "compliance_namespace": "sff_8024_table_4_4",
                    "compliance_code": 0xfe
                }])
            );
            let (mut live, io) = transport(&bytes);
            let named = live.get(APPS).unwrap();
            let mut steps = live.begin_get(APPS);
            let mut trace = Vec::new();
            while let Some(read) = steps.next_read().unwrap() {
                assert_eq!((read.slave_addr, read.page, read.bank), (0x50, 0, 0));
                trace.push((read.page, read.offset, read.len));
                let offset = usize::from(read.offset);
                steps.supply(&bytes[offset..offset + read.len]).unwrap();
            }
            assert_eq!(trace, [(0, 116, 1), (0, 131, 4), (0, 138, 1), (0, 192, 1)]);
            assert_eq!(trace, io.reads.take());
            assert_eq!(named, complete.get(APPS).unwrap());
            assert_eq!(
                steps.finish_json().unwrap().unwrap(),
                json::concept(APPS, named.standard, &named.value).unwrap()
            );
        }
    }

    fn sfp_pair(a0: &[u8], a2: &[u8]) -> Xcvr {
        open_bytes(
            Bytes::Pages(&[("a0h", a0), ("a2h", a2)]),
            OpenOptions::default(),
        )
        .unwrap()
    }

    #[test]
    fn sfp_revisions_admit_only_their_own_extension_and_qualified_bits() {
        let mut a0 = sfp(0x05);
        let mut a2 = [0; 96];
        a0[4] = 0x0c; // Tables 3.5/3.5a: OC-48 long reach, variant LR-2.
        a0[7] = 0xdf; // FC link-length and transmitter attributes are not interfaces.
        a0[8] = 0x04; // Table 3.6b / 8-1 passive cable selector, not a declaration.
        a0[9] = 0xff; // FC media attributes must not manufacture combinations.
        a0[10] = 0x0a; // both unallocated in 11.0; 12.3+ speed and extension.
        a0[36] = 2;
        a0[60] = 2;
        a0[62] = 1;
        a2[67] = 0xfe;
        let mut old = sfp_pair(&a0, &a2);
        assert_eq!(old.standard().decoded_revision, Rev::SFF8472_11_0);
        let old = applications(&mut old);
        assert_eq!(
            old,
            json!([
                {"declaration_kind": "sff_compliance", "compliance_namespace": "sff_8472_table_3_5",
                 "compliance_byte": 4, "compliance_bit": 2, "compliance_name": "SONET OC-48 LR-2"},
                {"declaration_kind": "sff_compliance", "compliance_namespace": "sff_8472_table_3_6b",
                 "compliance_byte": 60, "compliance_bit": 1, "compliance_name": "FC-PI-4 Appendix H"},
            ])
        );
        for (report, rev, n) in [(0x08, Rev::SFF8472_12_3, 4), (0x0a, Rev::SFF8472_12_5, 6)] {
            a0[94] = report;
            let mut x = sfp_pair(&a0, &a2);
            assert_eq!(x.standard().decoded_revision, rev);
            let result = applications(&mut x);
            assert_eq!(result.as_array().unwrap().len(), n);
            assert_eq!(result[0]["compliance_namespace"], "sff_8472_table_5_3");
            assert_eq!(result[1]["compliance_name"], "3200 MBytes/s");
            assert_eq!(
                result[n - if n == 6 { 3 } else { 2 }]["compliance_namespace"],
                "sff_8472_table_8_1"
            );
            assert_eq!(
                result[n - if n == 6 { 2 } else { 1 }],
                json!({
                    "declaration_kind": "sff_compliance", "compliance_namespace": "sff_8024_table_4_4",
                    "compliance_code": 2, "compliance_name": "100GBASE-SR4 or 25GBASE-SR"
                })
            );
            if n == 6 {
                assert_eq!(result[2]["compliance_byte"], 62);
                assert_eq!(result[2]["compliance_name"], "64 GFC");
                assert_eq!(result[5]["compliance_code"], 0xfe);
                assert!(result[5].get("compliance_name").is_none());
            }
        }
    }

    #[test]
    fn absent_active_secondary_is_not_an_empty_or_partial_list() {
        let mut a0 = sfp(0x09);
        a0[3] = 0x10;
        assert_eq!(
            sfp_pair(&a0, &[0; 67]).get(APPS).unwrap_err().kind(),
            ErrorKind::NotSupplied
        );
        a0[92] = 0x10;
        assert_eq!(
            applications(&mut sfp_pair(&a0, &[0; 67]))
                .as_array()
                .unwrap()
                .len(),
            1
        );

        let mut bytes = qsfp(0x0a);
        bytes[131] = 0x04;
        bytes[116] = 2; // independent, even though both primary selectors are clear.
        let mut x = open_bytes(Bytes::Flat(&bytes[..139]), OpenOptions::default()).unwrap();
        assert_eq!(x.standard().decoded_revision, Rev::SFF8636_2_12);
        let actual = applications(&mut x);
        assert_eq!(
            actual,
            json!([
                {"declaration_kind": "sff_compliance", "compliance_namespace": "sff_8636_table_6_17",
                 "compliance_byte": 131, "compliance_bit": 2, "compliance_name": "40GBASE-SR4"},
                {"declaration_kind": "sff_compliance", "compliance_namespace": "sff_8024_table_4_4",
                 "compliance_code": 2, "compliance_name": "100GBASE-SR4 or 25GBASE-SR"},
            ])
        );
        assert_eq!(
            open_bytes(Bytes::Flat(&bytes[..138]), OpenOptions::default())
                .unwrap()
                .get(APPS)
                .unwrap_err()
                .kind(),
            ErrorKind::NotSupplied
        );
    }

    #[test]
    fn historical_fixture_bytes_do_not_inherit_later_tables() {
        let a0 = include_bytes!(
            "../../../../tests/fixtures/sff-8472/finisar-ftlx8571d3bcl-mup0wb0.a0h.bin"
        );
        assert_eq!(a0[94], 3);
        assert_eq!(&a0[3..11], &[0x10, 0, 0, 0, 0, 0, 0, 0]);
        let mut sfp = open_bytes(Bytes::Flat(a0), OpenOptions::default()).unwrap();
        assert_eq!(sfp.standard().decoded_revision, Rev::SFF8472_10_2);
        let lower = include_bytes!(
            "../../../../tests/fixtures/sff-8636/finisar-ftlc9551repm-100g-sr4.lower.bin"
        );
        let upper = include_bytes!(
            "../../../../tests/fixtures/sff-8636/finisar-ftlc9551repm-100g-sr4.page-00h.bin"
        );
        assert_eq!((lower[1], upper[3], upper[64]), (0x07, 0x80, 0x02));
        let mut qsfp = open_bytes(
            Bytes::Pages(&[("lower", lower), ("page-00h", upper)]),
            OpenOptions::default(),
        )
        .unwrap();
        // The library's representative revision is not positive identification
        // of 2.5 rather than 2.6/2.7. No extension names from the later table.
        assert_eq!(qsfp.standard().reported_revision, 0x07);
        for x in [&mut sfp, &mut qsfp] {
            assert_eq!(
                x.supports(APPS).unwrap(),
                Support::Unsupported(Reason::RevisionHasNone)
            );
            assert_eq!(x.get(APPS).unwrap_err().kind(), ErrorKind::Unsupported);
            assert!(x.media().unwrap().applications.is_none());
            let mut step = x.begin_get(APPS);
            assert!(step.next_read().unwrap().is_none());
            assert_eq!(
                step.finish_json().unwrap().unwrap_err().kind(),
                ErrorKind::Unsupported
            );
        }
    }

    #[derive(Clone)]
    struct SfpTransport {
        a0: [u8; 96],
        a2: [u8; 96],
        reads: Rc<RefCell<Vec<ReadRequest>>>,
        fail_secondary: bool,
    }

    impl SfpTransport {
        fn bytes(&self, read: ReadRequest) -> &[u8] {
            assert_eq!((read.page, read.bank), (0, 0));
            let source = match read.slave_addr {
                0x50 | 0xa0 => &self.a0,
                0xa2 => &self.a2,
                _ => panic!("unexpected read {read:?}"),
            };
            let from = usize::from(read.offset);
            &source[from..from + read.len]
        }
    }

    impl Transport for SfpTransport {
        fn read(
            &mut self,
            slave_addr: u8,
            page: u8,
            bank: u8,
            offset: u8,
            out: &mut [u8],
        ) -> Result<(), ModuleError> {
            let request = ReadRequest {
                slave_addr,
                page,
                bank,
                offset,
                len: out.len(),
            };
            self.reads.borrow_mut().push(request);
            if self.fail_secondary && (slave_addr, offset) == (0xa2, 67) {
                return Err(ModuleError::Io(
                    "secondary fixture transport failure".into(),
                ));
            }
            out.copy_from_slice(self.bytes(request));
            Ok(())
        }
        fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
            panic!("no application acquisition writes")
        }
        fn probe(&mut self) -> Result<(), ModuleError> {
            panic!("no application acquisition probes")
        }
    }

    #[test]
    fn sfp_transport_and_steps_request_only_qualified_bytes_and_propagate_failure() {
        let mut a0 = sfp(0x09);
        a0[10] = 2; // select byte 62, not byte 36.
        a0[62] = 1;
        let mut fixture = SfpTransport {
            a0,
            a2: [0; 96],
            reads: Rc::default(),
            fail_secondary: false,
        };
        fixture.a2[67] = 2;
        let mut transport = open_transport(fixture.clone(), OpenOptions::default()).unwrap();
        fixture.reads.borrow_mut().clear();
        let direct = transport.get(APPS).unwrap();
        let mut byte_step = transport.begin_get(APPS);
        let mut trace = Vec::new();
        while let Some(read) = byte_step.next_read().unwrap() {
            trace.push(read);
            byte_step.supply(fixture.bytes(read)).unwrap();
        }
        assert_eq!(trace, *fixture.reads.borrow());
        let bytes = trace
            .iter()
            .flat_map(|r| (0..r.len).map(|i| (r.slave_addr, r.offset + i as u8)))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            bytes,
            [
                (0xa0, 3),
                (0xa0, 4),
                (0xa0, 5),
                (0xa0, 6),
                (0xa0, 8),
                (0xa0, 10),
                (0xa0, 36),
                (0xa0, 62),
                (0xa0, 92),
                (0xa2, 67)
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(
            byte_step.finish_json().unwrap().unwrap(),
            json::concept(APPS, direct.standard, &direct.value).unwrap()
        );
        assert_eq!(
            direct.value,
            sfp_pair(&fixture.a0, &fixture.a2).get(APPS).unwrap().value
        );

        fixture.fail_secondary = true;
        let mut failed = open_transport(fixture.clone(), OpenOptions::default()).unwrap();
        let error = failed.get(APPS).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Transport);
        assert!(error
            .message()
            .contains("secondary fixture transport failure"));
        let mut failed_step = failed.begin_get(APPS);
        while let Some(read) = failed_step.next_read().unwrap() {
            if (read.slave_addr, read.offset) == (0xa2, 67) {
                failed_step
                    .supply_failure(Some("secondary supplied-step failure"))
                    .unwrap();
            } else {
                failed_step.supply(fixture.bytes(read)).unwrap();
            }
        }
        assert_eq!(
            failed_step.finish_json().unwrap().unwrap_err().kind(),
            ErrorKind::Transport
        );

        fixture.a0[92] = 4; // §8.9: A2h requires a write-based address change.
        let mut indirect = open_transport(fixture.clone(), OpenOptions::default()).unwrap();
        fixture.reads.borrow_mut().clear();
        assert_eq!(
            indirect.get(APPS).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert!(fixture.reads.borrow().iter().all(|r| r.slave_addr == 0xa0));
        // Pre-existing captured bytes need no state change to interpret.
        assert_eq!(
            sfp_pair(&fixture.a0, &fixture.a2).get(APPS).unwrap().value,
            direct.value
        );
    }
}
