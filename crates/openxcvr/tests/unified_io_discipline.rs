//! Counting-transport checks for unified handle I/O.
//!
//! Forbidden bytes are derived from the generated catalog: every revision-window
//! row whose `read_effects` include clear-on-read or acknowledge-on-read, across
//! the row's own span and each instance span. Offsets are not a hand list.
//! CMIS lower-memory byte 8 and SFF-8636 lower-memory byte 2 are asserted
//! as members of that derived set.

use openxcvr::{
    catalog::family_catalog,
    core::{
        error::ModuleError,
        field_catalog::row_in_window,
        rev::Family,
        transport::Transport,
        types::management::{CacheEpoch, ModuleGeneration, MonoTime, Range, ReadEffect, Snapshot},
    },
    open_transport,
    xcvr::pure::{read_plan, Request},
    Area, Concept, ErrorKind, OpenOptions, Page, ReadRequest, Standard, Step, Xcvr,
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    rc::Rc,
};

const FIXTURES: &[&str] = &[
    "cmis/fboss-cmis-4-0-osfp-2x400g-dr4",
    "cmis/fboss-cmis-5-3-osfp-800g-zr",
    "sff-8636/synthetic-sff8636-rev2-12",
    "sff-8472/synthetic-sff8472-rev12-5",
];

/// Schema name of the CMIS lower-memory byte 8 flag. The byte itself is not
/// assumed: the derived catalog set must contain it.
const CMIS_BYTE8_FLAG: &str = "lower.module_state_changed_flag";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ByteId {
    address: u8,
    page: u8,
    offset: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BusRead {
    slave: u8,
    page: u8,
    bank: u8,
    offset: u8,
    len: usize,
}

impl BusRead {
    fn from_request(req: ReadRequest) -> Self {
        Self {
            slave: req.slave_addr,
            page: req.page,
            bank: req.bank,
            offset: req.offset,
            len: req.len,
        }
    }

    fn from_range(range: Range, family: Family) -> Self {
        Self {
            slave: if family == Family::Sff8472 {
                range.address << 1
            } else {
                range.address
            },
            page: range.page,
            bank: range.bank,
            offset: range.offset,
            len: usize::from(range.len),
        }
    }
}

#[derive(Default)]
struct Derived {
    clear_on_read: BTreeSet<ByteId>,
    acknowledge: BTreeSet<ByteId>,
    unknown: BTreeSet<ByteId>,
}

impl Derived {
    fn from_catalog(standard: Standard) -> Self {
        let catalog = family_catalog(standard.family).expect("family catalog");
        let mut derived = Self::default();
        for row in catalog
            .rows
            .iter()
            .filter(|row| row_in_window(row, standard.decoded_revision))
        {
            let mut starts = vec![row.offset];
            if let Some(dim) = &row.instances {
                starts.extend(dim.offsets.iter().copied());
            }
            for start in starts {
                let end = u32::from(start) + u32::from(row.len);
                for offset in u32::from(start)..end {
                    if offset > u32::from(u8::MAX) {
                        continue;
                    }
                    let id = ByteId {
                        address: row.address,
                        page: row.page,
                        offset: offset as u8,
                    };
                    if row.read_effects.contains(&ReadEffect::ClearOnRead) {
                        derived.clear_on_read.insert(id);
                    }
                    if row
                        .read_effects
                        .contains(&ReadEffect::AcknowledgeStartupInterrupt)
                    {
                        derived.acknowledge.insert(id);
                    }
                    if row.read_effects.contains(&ReadEffect::Unknown) {
                        derived.unknown.insert(id);
                    }
                }
            }
        }
        derived
    }

    fn state_changing(&self, id: ByteId) -> bool {
        self.clear_on_read.contains(&id) || self.acknowledge.contains(&id)
    }
}

fn each_byte(reads: &[BusRead], mut visit: impl FnMut(ByteId)) {
    for read in reads {
        let address = match read.slave {
            0xa0 => 0x50,
            0xa2 => 0x51,
            other => other,
        };
        for index in 0..read.len {
            let offset = u16::from(read.offset) + u16::try_from(index).unwrap();
            assert!(offset <= 255, "read leaves the window: {read:?}");
            visit(ByteId {
                address,
                page: read.page,
                offset: offset as u8,
            });
        }
    }
}

fn assert_no_state_changing(reads: &[BusRead], derived: &Derived, what: &str) {
    each_byte(reads, |id| {
        assert!(
            !derived.state_changing(id),
            "{what} read state-changing {id:?} from {reads:?}"
        );
    });
}

fn assert_no_state_changing_unknown(reads: &[BusRead], derived: &Derived, what: &str) {
    each_byte(reads, |id| {
        assert!(
            derived.clear_on_read.contains(&id) || !derived.unknown.contains(&id),
            "{what} read {id:?}, which is neither a clear-on-read byte nor passive"
        );
    });
}

fn reads_clear_on_read(reads: &[BusRead], derived: &Derived) -> bool {
    let mut hit = false;
    each_byte(reads, |id| hit |= derived.clear_on_read.contains(&id));
    hit
}

fn assert_no_handle_write(trace: &Trace) {
    assert!(
        trace.writes.is_empty(),
        "handle called transport.write: {:?}",
        trace.writes
    );
}

#[derive(Clone, Default)]
struct Image {
    bytes: BTreeMap<(u8, u8, u8), u8>,
    /// Kernel flat map: lower memory at 0, upper page N at `128 * (N + 1)`.
    flat: Vec<u8>,
}

impl Image {
    fn load(stem: &str) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .join(stem);
        let name = path.file_name().unwrap().to_str().unwrap();
        let mut image = Self {
            bytes: BTreeMap::new(),
            flat: vec![0; 128 * 257],
        };
        for entry in fs::read_dir(path.parent().unwrap()).unwrap() {
            let file = entry.unwrap().path();
            let filename = file.file_name().unwrap().to_str().unwrap();
            let Some(label) = filename
                .strip_prefix(&format!("{name}."))
                .and_then(|rest| rest.strip_suffix(".bin"))
            else {
                continue;
            };
            let data = fs::read(&file).unwrap();
            match label {
                "lower" => {
                    image.place(0x50, 0, 0, &data);
                    image.flat[..data.len().min(128)].copy_from_slice(&data[..data.len().min(128)]);
                }
                "a0h" => {
                    // Open probes slave 0x50 before the family is known;
                    // later SFF-8472 reads use the 8-bit A0h address.
                    image.place(0x50, 0, 0, &data);
                    image.place(0xa0, 0, 0, &data);
                }
                "a2h" => image.place(0xa2, 0, 0, &data),
                other if other.len() == 8 && other.starts_with("page-") && other.ends_with('h') => {
                    let page = u8::from_str_radix(&other[5..7], 16).unwrap();
                    image.place(0x50, page, 128, &data);
                    let start = 128 + usize::from(page) * 128;
                    let n = data.len().min(128);
                    image.flat[start..start + n].copy_from_slice(&data[..n]);
                }
                _ => {}
            }
        }
        assert!(!image.bytes.is_empty(), "{stem} has no fixture bytes");
        image
    }

    fn place(&mut self, slave: u8, page: u8, base: u8, data: &[u8]) {
        for (index, byte) in data.iter().enumerate() {
            let offset = u16::from(base) + u16::try_from(index).unwrap();
            if offset <= 255 {
                self.bytes.insert((slave, page, offset as u8), *byte);
            }
        }
    }

    fn get(&self, read: BusRead) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(read.len);
        for index in 0..read.len {
            let offset = u16::from(read.offset) + u16::try_from(index).unwrap();
            if offset > 255 {
                return None;
            }
            out.push(*self.bytes.get(&(read.slave, read.page, offset as u8))?);
        }
        Some(out)
    }
}

#[derive(Default)]
struct Trace {
    reads: Vec<BusRead>,
    writes: Vec<BusRead>,
}

type TraceHandle = Rc<RefCell<Trace>>;

struct Counting {
    image: Image,
    trace: TraceHandle,
}

impl Transport for Counting {
    fn read(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        let read = BusRead {
            slave,
            page,
            bank,
            offset,
            len: buf.len(),
        };
        self.trace.borrow_mut().reads.push(read);
        match self.image.get(read) {
            Some(bytes) => {
                buf.copy_from_slice(&bytes);
                Ok(())
            }
            None => Err(ModuleError::Io("missing fixture bytes".into())),
        }
    }

    fn write(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> Result<(), ModuleError> {
        self.trace.borrow_mut().writes.push(BusRead {
            slave,
            page,
            bank,
            offset,
            len: data.len(),
        });
        Err(ModuleError::Io("counting transport refuses writes".into()))
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
}

fn open_fixture(stem: &str) -> (Xcvr, Image, TraceHandle) {
    let image = Image::load(stem);
    let trace = TraceHandle::default();
    let handle = open_transport(
        Counting {
            image: image.clone(),
            trace: Rc::clone(&trace),
        },
        OpenOptions::default(),
    )
    .unwrap_or_else(|error| panic!("{stem} open: {error}"));
    assert_no_handle_write(&trace.borrow());
    trace.borrow_mut().reads.clear();
    (handle, image, trace)
}

fn planned_reads(mut step: Step, image: &Image) -> Vec<BusRead> {
    let mut planned = Vec::new();
    while let Some(req) = step.next_read().expect("planner") {
        let read = BusRead::from_request(req);
        planned.push(read);
        match image.get(read) {
            Some(bytes) => step
                .supply(&bytes)
                .unwrap_or_else(|error| panic!("supply {read:?}: {error}")),
            None => {
                step.supply_failure(Some("missing fixture bytes"))
                    .expect("record failure");
                break;
            }
        }
    }
    planned
}

fn recorded(trace: &TraceHandle, handle: &mut Xcvr, call: impl FnOnce(&mut Xcvr)) -> Vec<BusRead> {
    trace.borrow_mut().reads.clear();
    call(handle);
    let trace = trace.borrow();
    assert_no_handle_write(&trace);
    trace.reads.clone()
}

fn empty_view() -> Snapshot {
    Snapshot {
        validity_interval: (MonoTime(0), MonoTime(0)),
        generation: ModuleGeneration(0),
        epoch: CacheEpoch(0),
        ranges: Vec::new(),
    }
}

const fn lower(offset: u8, len: usize) -> BusRead {
    BusRead {
        slave: 0x50,
        page: 0,
        bank: 0,
        offset,
        len,
    }
}

const fn a0(offset: u8, len: usize) -> BusRead {
    BusRead {
        slave: 0xa0,
        ..lower(offset, len)
    }
}

fn live_page_set_plan(mut planned: Vec<BusRead>, family: Family, clearing: bool) -> Vec<BusRead> {
    match family {
        Family::Cmis => {
            assert_eq!(planned[0], lower(2, 1)); // Layout before the first paged transfer.
            assert_ne!(planned[1].page, 0);
            planned.insert(1, lower(0, 2));
        }
        Family::Sff8636 if clearing => {
            // Without established layout only the base windows are admitted.
            // Upper 00h is upper memory, so the header check comes first.
            assert_eq!(planned.pop(), Some(lower(0, 128)));
            planned.insert(0, lower(0, 2));
            planned.push(lower(2, 126));
        }
        Family::Sff8636 => planned.insert(0, lower(0, 2)),
        Family::Sff8472 => {
            // SFF-8472 A0h:128-255 (vendor-specific) and A2h:111 declare
            // Unknown read effects, so neither full page is admitted for
            // passive or clearing family_pages reads.
            assert!(planned.is_empty());
            return Vec::new();
        }
        _ => unreachable!(),
    }
    planned
}

fn assert_matches_plan(actual: &[BusRead], planned: &[BusRead], what: &str) {
    assert_eq!(actual, planned, "{what}");
}

fn assert_pure_prefix(standard: Standard, concept: Concept, planned: &[BusRead]) {
    match read_plan(standard, Request::Concept(concept), &empty_view()) {
        Ok(plan) => {
            let first: Vec<_> = plan
                .reads
                .iter()
                .map(|read| BusRead::from_range(read.range, standard.family))
                .collect();
            assert!(
                planned.len() >= first.len() && planned[..first.len()] == first[..],
                "{} pure plan {first:?} is not a prefix of handle plan {planned:?}",
                concept.name()
            );
            if first.is_empty() {
                assert!(
                    planned.is_empty(),
                    "{} pure plan is empty but the handle planned {planned:?}",
                    concept.name()
                );
            }
        }
        Err(error) => assert!(
            planned.is_empty(),
            "{} pure layer refused ({error}) but the handle planned {planned:?}",
            concept.name()
        ),
    }
}

fn touches(reads: &[BusRead], id: ByteId) -> bool {
    let mut found = false;
    each_byte(reads, |byte| found |= byte == id);
    found
}

#[test]
fn concept_reads_stay_inside_the_planned_ranges() {
    for stem in FIXTURES {
        let (mut handle, image, trace) = open_fixture(stem);
        let derived = Derived::from_catalog(handle.standard());
        assert!(
            !derived.clear_on_read.is_empty() || !derived.acknowledge.is_empty(),
            "{stem} catalog derived no state-changing bytes"
        );
        if handle.standard().family == Family::Cmis {
            let byte8 = ByteId {
                address: 0x50,
                page: 0,
                offset: 8,
            };
            assert!(
                derived.clear_on_read.contains(&byte8),
                "{stem} derived clear-on-read set does not contain CMIS lower byte 8"
            );
        }
        if handle.standard().family == Family::Sff8636 {
            assert!(
                derived.acknowledge.contains(&sff8636_startup_byte()),
                "{stem} derived acknowledge set does not contain SFF-8636 lower byte 2"
            );
        }
        for area in Area::ALL {
            for concept in area.concepts() {
                let what = format!("{stem} {} {}", area.name(), concept.name());
                let mut planned = planned_reads(handle.begin_get(*concept), &image);
                assert_pure_prefix(handle.standard(), *concept, &planned);
                let actual = recorded(&trace, &mut handle, |handle| {
                    let _ = handle.get(*concept);
                });
                // These fixture concepts do not stage a revision read. The
                // ordinary plan is unchanged for the supplied-step caller.
                match (handle.standard().family, *concept) {
                    (
                        Family::Cmis,
                        Concept::LowPower
                        | Concept::RxLos
                        | Concept::TxLos
                        | Concept::TxFault
                        | Concept::RxCdrLol
                        | Concept::TxCdrLol
                        | Concept::TxDisabled
                        | Concept::DataPathState,
                    ) => planned.insert(0, lower(0, 2)),
                    (Family::Cmis, Concept::VdmObservables) => {
                        assert_eq!(planned[0], lower(2, 1));
                        planned.insert(1, lower(0, 2));
                    }
                    (Family::Sff8472, Concept::RxLos | Concept::TxFault | Concept::TxDisabled) => {
                        planned.splice(..0, [a0(0, 1), a0(94, 1)]);
                    }
                    _ => {}
                }
                assert_matches_plan(&actual, &planned, &what);
                assert_no_state_changing(&actual, &derived, &what);
            }
        }
    }
}

#[test]
fn passive_calls_do_not_read_state_changing_bytes() {
    for stem in FIXTURES {
        let (mut handle, image, trace) = open_fixture(stem);
        let derived = Derived::from_catalog(handle.standard());
        let standard = handle.standard();
        for area in [
            Area::Identity,
            Area::Media,
            Area::Readings,
            Area::Health,
            Area::Status,
        ] {
            let planned = planned_reads(handle.begin_read_area(area), &image);
            let actual = recorded(&trace, &mut handle, |handle| match area {
                Area::Identity => {
                    let _ = handle.identity();
                }
                Area::Media => {
                    let _ = handle.media();
                }
                Area::Readings => {
                    let _ = handle.readings();
                }
                Area::Health => {
                    let _ = handle.health();
                }
                Area::Status => {
                    let _ = handle.status();
                }
                _ => unreachable!(),
            });
            let what = format!("{stem} {}", area.name());
            assert_matches_plan(&actual, &planned, &what);
            assert_no_state_changing(&actual, &derived, &what);
        }
        let planned = planned_reads(handle.begin_summary(), &image);
        let actual = recorded(&trace, &mut handle, |handle| {
            let _ = handle.summary();
        });
        assert_matches_plan(&actual, &planned, &format!("{stem} summary"));
        assert_no_state_changing(&actual, &derived, &format!("{stem} summary"));

        let mut planned = planned_reads(
            handle
                .begin_field("vendor_name", None)
                .unwrap_or_else(|error| panic!("{stem} begin vendor_name: {error}")),
            &image,
        );
        let actual = recorded(&trace, &mut handle, |handle| {
            handle
                .field("vendor_name", None)
                .unwrap_or_else(|error| panic!("{stem} vendor_name: {error}"));
        });
        if standard.family == Family::Sff8472 {
            assert_eq!(planned, [a0(94, 1), a0(20, 16)]);
            planned.insert(0, a0(0, 1));
        } else {
            // Upper 00h is upper memory: the live header check replaces the
            // supplied plan's revision read.
            assert_eq!(planned[0], lower(1, 1));
            planned[0] = lower(0, 2);
        }
        assert_matches_plan(&actual, &planned, &format!("{stem} field vendor_name"));
        assert_no_state_changing(&actual, &derived, &format!("{stem} field vendor_name"));

        let actual = recorded(&trace, &mut handle, |handle| {
            let _ = handle.family();
        });
        assert_no_state_changing(&actual, &derived, &format!("{stem} family"));

        let planned = planned_reads(handle.begin_family_pages(), &image);
        let actual = recorded(&trace, &mut handle, |handle| {
            let _ = handle.family_pages();
        });
        let planned = live_page_set_plan(planned, standard.family, false);
        assert_matches_plan(&actual, &planned, &format!("{stem} family_pages"));
        assert_no_state_changing(&actual, &derived, &format!("{stem} family_pages"));

        if standard.family == Family::Sff8636 {
            let byte2 = sff8636_startup_byte();
            assert!(
                derived.acknowledge.contains(&byte2),
                "{stem} derived acknowledge set does not contain SFF-8636 lower byte 2"
            );
            // Upper page 00h is a non-clearing window; lower memory holds the
            // startup-acknowledgment byte and clear-on-read flags, tested below.
            let actual = recorded(&trace, &mut handle, |handle| {
                let _ = handle.raw_page(0, Page::Upper(0));
            });
            assert!(
                !touches(&actual, byte2),
                "{stem} raw_page(upper 0) read lower byte 2: {actual:?}"
            );
            assert_no_state_changing(&actual, &derived, &format!("{stem} raw_page upper 0"));

            let planned = planned_reads(
                handle
                    .begin_raw_page(0, Page::Lower)
                    .unwrap_or_else(|error| panic!("{stem} begin raw_page lower: {error}")),
                &image,
            );
            let actual = recorded(&trace, &mut handle, |handle| {
                let error = handle
                    .raw_page(0, Page::Lower)
                    .expect_err("passive raw_page of SFF-8636 lower memory");
                assert_eq!(
                    error.kind(),
                    ErrorKind::StateChangingRead,
                    "{}",
                    error.message()
                );
            });
            assert_matches_plan(&actual, &planned, &format!("{stem} raw_page lower"));
            assert!(
                planned.is_empty() && actual.is_empty(),
                "{stem} passive raw_page(lower) planned or read lower memory: planned={planned:?}, actual={actual:?}"
            );
            assert!(
                !touches(&actual, byte2),
                "{stem} raw_page(lower) read lower byte 2: {actual:?}"
            );
            assert_no_state_changing(&actual, &derived, &format!("{stem} raw_page lower"));
            each_byte(&actual, |id| {
                assert!(
                    !derived.unknown.contains(&id),
                    "{stem} raw_page(lower) read unknown-effect {id:?}"
                );
            });
        }

        if standard.family == Family::Cmis {
            let byte8 = ByteId {
                address: 0x50,
                page: 0,
                offset: 8,
            };
            assert!(derived.clear_on_read.contains(&byte8));
            let actual = recorded(&trace, &mut handle, |handle| {
                let error = handle
                    .field(CMIS_BYTE8_FLAG, None)
                    .expect_err("passive field read of the byte 8 flag");
                assert_eq!(
                    error.kind(),
                    ErrorKind::StateChangingRead,
                    "{}",
                    error.message()
                );
            });
            assert!(
                !touches(&actual, byte8),
                "{stem} field({CMIS_BYTE8_FLAG}) read lower byte 8: {actual:?}"
            );
            assert_no_state_changing(&actual, &derived, &format!("{stem} field byte 8"));

            let actual = recorded(&trace, &mut handle, |handle| {
                let error = handle
                    .raw_page(0, Page::Lower)
                    .expect_err("passive raw_page of CMIS lower memory");
                assert_eq!(
                    error.kind(),
                    ErrorKind::StateChangingRead,
                    "{}",
                    error.message()
                );
            });
            assert!(
                !touches(&actual, byte8),
                "{stem} raw_page(lower) read lower byte 8: {actual:?}"
            );
            assert_no_state_changing(&actual, &derived, &format!("{stem} raw_page lower"));
        }
    }
}

#[test]
fn clearing_calls_read_state_changing_bytes_and_passive_bytes_only() {
    for stem in FIXTURES {
        let (mut handle, image, trace) = open_fixture(stem);
        let derived = Derived::from_catalog(handle.standard());
        let standard = handle.standard();

        let mut planned = planned_reads(handle.begin_latched_flags(), &image);
        let mut outcome = None;
        let actual = recorded(&trace, &mut handle, |handle| {
            outcome = Some(handle.latched_flags());
        });
        match standard.family {
            Family::Cmis => planned.insert(0, lower(0, 2)),
            Family::Sff8636 => {
                assert_eq!(planned[0], lower(1, 1));
                planned[0] = lower(0, 2);
            }
            Family::Sff8472 => assert!(planned.is_empty()),
            _ => unreachable!(),
        }
        assert_matches_plan(&actual, &planned, &format!("{stem} latched_flags"));
        assert_no_state_changing_unknown(&actual, &derived, &format!("{stem} latched_flags"));
        each_byte(&actual, |id| {
            assert!(
                !derived.acknowledge.contains(&id),
                "{stem} latched_flags read an acknowledge-on-read byte {id:?}"
            );
        });
        match outcome.unwrap() {
            Ok(_) => assert!(
                reads_clear_on_read(&actual, &derived),
                "{stem} latched_flags did not read a clear-on-read byte: {actual:?}"
            ),
            Err(error) if error.kind() == ErrorKind::Unsupported => {
                assert_no_state_changing(&actual, &derived, &format!("{stem} latched_flags"));
            }
            Err(error) => panic!("{stem} latched_flags: {error}"),
        }

        if standard.family == Family::Cmis {
            let byte8 = ByteId {
                address: 0x50,
                page: 0,
                offset: 8,
            };
            let planned = planned_reads(
                handle
                    .begin_field_clearing(CMIS_BYTE8_FLAG, None)
                    .unwrap_or_else(|error| panic!("{stem} begin field_clearing: {error}")),
                &image,
            );
            let actual = recorded(&trace, &mut handle, |handle| {
                handle
                    .field_clearing(CMIS_BYTE8_FLAG, None)
                    .unwrap_or_else(|error| panic!("{stem} field_clearing byte 8: {error}"));
            });
            assert_eq!(planned, [lower(1, 1), lower(8, 1)]);
            assert_matches_plan(
                &actual,
                &[lower(0, 2), lower(8, 1)],
                &format!("{stem} field_clearing byte 8"),
            );
            assert!(
                touches(&actual, byte8),
                "{stem} field_clearing did not read CMIS lower byte 8: {actual:?}"
            );
            each_byte(&actual, |id| {
                let target = id == byte8;
                let passive = !derived.state_changing(id) && !derived.unknown.contains(&id);
                assert!(
                    target || passive,
                    "{stem} field_clearing read {id:?}, outside the byte 8 flag and passive prerequisites"
                );
            });

            let planned = planned_reads(
                handle
                    .begin_raw_page_clearing(0, Page::Lower)
                    .unwrap_or_else(|error| panic!("{stem} begin raw_page_clearing: {error}")),
                &image,
            );
            let actual = recorded(&trace, &mut handle, |handle| {
                handle
                    .raw_page_clearing(0, Page::Lower)
                    .unwrap_or_else(|error| panic!("{stem} raw_page_clearing lower: {error}"));
            });
            assert_eq!(planned, [lower(0, 128)]);
            assert_matches_plan(
                &actual,
                &[lower(0, 2), lower(2, 126)],
                &format!("{stem} raw_page_clearing lower"),
            );
            assert!(
                touches(&actual, byte8),
                "{stem} raw_page_clearing(lower) did not read byte 8: {actual:?}"
            );
            each_byte(&actual, |id| {
                assert!(
                    derived.state_changing(id) || !derived.unknown.contains(&id),
                    "{stem} raw_page_clearing read unknown-effect {id:?}"
                );
            });
        }

        if standard.family == Family::Sff8636 {
            let byte2 = sff8636_startup_byte();
            let planned = planned_reads(
                handle
                    .begin_raw_page_clearing(0, Page::Lower)
                    .unwrap_or_else(|error| {
                        panic!("{stem} begin raw_page_clearing lower: {error}")
                    }),
                &image,
            );
            let actual = recorded(&trace, &mut handle, |handle| {
                handle
                    .raw_page_clearing(0, Page::Lower)
                    .unwrap_or_else(|error| panic!("{stem} raw_page_clearing lower: {error}"));
            });
            // `recorded` already asserts `assert_no_handle_write(&trace)` on the counting transport.
            assert_eq!(planned, [lower(0, 128)]);
            assert_matches_plan(
                &actual,
                &[lower(0, 2), lower(2, 126)],
                &format!("{stem} raw_page_clearing lower"),
            );
            assert!(
                touches(&actual, byte2),
                "{stem} raw_page_clearing(lower) did not read byte 2: {actual:?}"
            );
            assert!(
                reads_clear_on_read(&actual, &derived),
                "{stem} raw_page_clearing(lower) did not read clear-on-read bytes: {actual:?}"
            );
            each_byte(&actual, |id| {
                assert!(
                    !derived.unknown.contains(&id),
                    "{stem} raw_page_clearing read unknown-effect {id:?}"
                );
            });
        }

        let planned = planned_reads(handle.begin_family_pages_clearing(), &image);
        let actual = recorded(&trace, &mut handle, |handle| {
            let _ = handle.family_pages_clearing();
        });
        let planned = live_page_set_plan(planned, standard.family, true);
        assert_matches_plan(&actual, &planned, &format!("{stem} family_pages_clearing"));
        // Spec section 6: _clearing consents to clear-on-read and acknowledge-on-read, never unknown effects.
        each_byte(&actual, |id| {
            assert!(
                derived.state_changing(id) || !derived.unknown.contains(&id),
                "{stem} family_pages_clearing read unknown-effect {id:?}"
            );
        });
    }
}

#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
#[test]
fn i2cdev_simulated_bus_writes_only_page_selects() {
    use openxcvr::{dispatch_identifier, live::discover_layout_with_options, SpecKind};
    use openxcvr_transports::{
        bus::I2cBus,
        i2cdev::SimulatedI2cDev,
        paged::{Memory, Timing},
    };
    use std::time::{Duration, Instant};

    struct Paged<B> {
        memory: Memory<B>,
        writes: TraceHandle,
    }
    impl<B: I2cBus> Transport for Paged<B> {
        fn read(
            &mut self,
            slave: u8,
            page: u8,
            bank: u8,
            offset: u8,
            out: &mut [u8],
        ) -> Result<(), ModuleError> {
            self.memory
                .read_memory(slave, page, bank, offset, out)
                .map_err(|error| ModuleError::Io(error.to_string().into()))
        }
        fn write(
            &mut self,
            slave: u8,
            page: u8,
            bank: u8,
            offset: u8,
            data: &[u8],
        ) -> Result<(), ModuleError> {
            self.writes.borrow_mut().writes.push(BusRead {
                slave,
                page,
                bank,
                offset,
                len: data.len(),
            });
            Err(ModuleError::Io(
                "i2c handle transport refuses writes".into(),
            ))
        }
        fn probe(&mut self) -> Result<(), ModuleError> {
            Ok(())
        }
    }

    let timing = Timing {
        write_block: 1,
        write_settle: Duration::from_micros(1),
        select_settle: Duration::from_micros(1),
        timeout: Duration::from_secs(1),
    };
    for stem in &FIXTURES[..3] {
        let image = Image::load(stem);
        let (mut sim, bus_log) = SimulatedI2cDev::new(image.flat.clone());
        let kind = dispatch_identifier(image.flat[0], image.flat[1])
            .unwrap_or_else(|error| panic!("{stem} identifier: {error}"));
        let open_options = if kind == SpecKind::Sff8636 {
            OpenOptions::default().with_acknowledge_startup_interrupt(true)
        } else {
            OpenOptions::default()
        };
        let discovered =
            discover_layout_with_options(&mut sim, Instant::now() + timing.timeout, open_options)
                .unwrap_or_else(|error| panic!("{stem} layout: {error}"));
        assert_eq!(discovered.ack_read_issued, kind == SpecKind::Sff8636);
        let layout = discovered.layout;
        assert!(
            bus_log.writes().is_empty(),
            "{stem} layout discovery wrote {:?}",
            bus_log.writes()
        );
        let transport_writes = TraceHandle::default();
        let memory = Memory::new(sim, layout, timing).unwrap();
        let mut handle = open_transport(
            Paged {
                memory,
                writes: Rc::clone(&transport_writes),
            },
            open_options,
        )
        .unwrap_or_else(|error| panic!("{stem} i2c open: {error}"));
        assert!(transport_writes.borrow().writes.is_empty());
        let reads_after_open = bus_log.reads().len();
        let _ = handle.identity();
        let _ = handle.media();
        let _ = handle.readings();
        let _ = handle.health();
        let _ = handle.status();
        let _ = handle.summary();
        let _ = handle.get(Concept::VendorName);
        let _ = handle.latched_flags();
        let _ = handle.field("vendor_name", None);
        if handle.standard().family == Family::Cmis {
            let _ = handle.field(CMIS_BYTE8_FLAG, None);
            let _ = handle.field_clearing(CMIS_BYTE8_FLAG, None);
        }
        let _ = handle.family_pages();
        let before_raw_lower = bus_log.reads().len();
        let raw_lower_err = match handle.raw_page(0, Page::Lower) {
            Ok(page) => panic!("{stem} passive raw_page(Lower) unexpectedly succeeded: {page:?}"),
            Err(error) => error,
        };
        assert_eq!(
            raw_lower_err.kind(),
            ErrorKind::StateChangingRead,
            "{stem} raw_page(Lower): {raw_lower_err}"
        );
        assert_eq!(
            bus_log.reads().len(),
            before_raw_lower,
            "{stem} refused raw_page(Lower) issued bus reads"
        );
        if handle.standard().family == Family::Sff8636 {
            let post_open_reads = &bus_log.reads()[reads_after_open..];
            assert!(
                post_open_reads.iter().all(|read| !(read.address == 0x50
                    && read.offset < 128
                    && (usize::from(read.offset)..usize::from(read.offset) + read.len)
                        .contains(&2))),
                "{stem} read SFF-8636 lower byte 2 after open: {post_open_reads:?}"
            );
        }
        // Same contract as the counting-transport branch, observed on the bus:
        // the clearing read covers exactly its planned lower-memory bytes,
        // includes SFF-8636 byte 2, and reads no unknown-effect byte.
        let derived = Derived::from_catalog(handle.standard());
        let planned = planned_reads(
            handle
                .begin_raw_page_clearing(0, Page::Lower)
                .unwrap_or_else(|error| panic!("{stem} begin raw_page_clearing(Lower): {error}")),
            &image,
        );
        let mut planned_bytes = BTreeSet::new();
        each_byte(&planned, |id| {
            assert!(
                id.offset < 128,
                "{stem} lower plan left lower memory: {id:?}"
            );
            planned_bytes.insert((id.address, id.offset));
        });
        let before_clearing = bus_log.reads().len();
        handle
            .raw_page_clearing(0, Page::Lower)
            .unwrap_or_else(|error| panic!("{stem} raw_page_clearing(Lower): {error}"));
        let clearing_reads = bus_log.reads()[before_clearing..].to_vec();
        let mut read_bytes = BTreeSet::new();
        for read in &clearing_reads {
            let end = usize::from(read.offset) + read.len;
            assert!(
                end <= 128,
                "{stem} raw_page_clearing(Lower) read outside lower memory: {read:?}"
            );
            for offset in usize::from(read.offset)..end {
                read_bytes.insert((read.address, offset as u8));
            }
        }
        assert!(
            !planned_bytes.is_empty(),
            "{stem} raw_page_clearing(Lower) planned nothing"
        );
        assert_eq!(
            read_bytes, planned_bytes,
            "{stem} raw_page_clearing(Lower) bus reads {clearing_reads:?} differ from its plan {planned:?}"
        );
        if handle.standard().family == Family::Sff8636 {
            assert!(
                read_bytes.contains(&(0x50, 2)),
                "{stem} raw_page_clearing(Lower) did not read SFF-8636 byte 2: {clearing_reads:?}"
            );
        }
        for id in &derived.unknown {
            assert!(
                id.offset >= 128 || !read_bytes.contains(&(id.address, id.offset)),
                "{stem} raw_page_clearing(Lower) read unknown-effect {id:?}"
            );
        }
        let _ = handle.family_pages_clearing();
        assert!(
            transport_writes.borrow().writes.is_empty(),
            "{stem} handle called transport.write"
        );
        let writes = bus_log.writes();
        assert!(
            !writes.is_empty(),
            "{stem} upper-page handle calls published no selector"
        );
        for packet in &writes {
            if handle.standard().family == Family::Cmis {
                assert!(
                    matches!(packet.as_slice(), [126, _, _] | [127, _]),
                    "{stem} CMIS write {packet:?} is not a bank/page ([126, bank, page]) or page ([127, page]) select"
                );
            } else {
                assert!(
                    matches!(packet.as_slice(), [127, _]),
                    "{stem} SFF-8636 write {packet:?} is not a page select at byte 127"
                );
            }
        }
    }
}

fn sff8636_startup_byte() -> ByteId {
    ByteId {
        address: 0x50,
        page: 0,
        offset: 2,
    }
}

#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
mod open_sequences {
    use super::{sff8636_startup_byte, Image};
    use openxcvr::{core::Rev, live::discover_layout_with_options, ErrorKind, OpenOptions};
    use openxcvr_transports::{
        i2cdev::{SimulatedI2cDev, SimulatedRead},
        paged::Layout,
    };
    use std::time::{Duration, Instant};

    /// Compliance codes `Rev::from_compliance_byte_sff8636` admits, checked
    /// against `Rev::known_for` and the SFF-8636 readiness planner. Not a
    /// hand list.
    fn admitted_sff8636_codes() -> Vec<(u8, Rev)> {
        let known = Rev::known_for(openxcvr::core::Family::Sff8636);
        let mut codes = Vec::new();
        for code in 0u8..=255 {
            let Some(rev) = Rev::from_compliance_byte_sff8636(code) else {
                continue;
            };
            assert!(
                known.contains(&rev),
                "compliance {code:#04x} decodes to {rev:?}, outside known_for"
            );
            codes.push((code, rev));
        }
        assert_eq!(
            codes.len(),
            known.len(),
            "compliance map and known_for disagree: {codes:?} vs {known:?}"
        );
        for rev in known {
            assert!(
                codes.iter().any(|(_, mapped)| mapped == rev),
                "{rev:?} has no compliance code"
            );
            openxcvr_sff8636::readiness::planned_read(*rev).unwrap_or_else(|error| {
                panic!("readiness planner does not admit {rev:?}: {error}")
            });
        }
        codes
    }

    fn sff8636_image(compliance: u8) -> Vec<u8> {
        let mut image = Image::load("sff-8636/synthetic-sff8636-rev2-12").flat;
        image[1] = compliance;
        // Ready (bit 0 clear) and paged (bit 2 clear). Not a compliance code.
        image[2] = 0;
        image
    }

    fn discover(
        image: Vec<u8>,
        options: OpenOptions,
    ) -> (
        Result<openxcvr::live::Discovered, openxcvr::live::DiscoveryError>,
        Vec<SimulatedRead>,
    ) {
        let (mut sim, log) = SimulatedI2cDev::new(image);
        let result = discover_layout_with_options(
            &mut sim,
            Instant::now() + Duration::from_secs(1),
            options,
        );
        (result, log.reads())
    }

    fn covers_lower(read: &SimulatedRead, byte: u8) -> bool {
        read.address == 0x50
            && read.offset < 128
            && (usize::from(read.offset)..usize::from(read.offset) + read.len)
                .contains(&usize::from(byte))
    }

    fn assert_identifier_probe(reads: &[SimulatedRead]) {
        assert!(
            reads
                .iter()
                .any(|read| read.address == 0x50 && read.offset == 0 && read.len == 2),
            "missing lower-memory identifier probe: {reads:?}"
        );
    }

    // `DiscoveryError::cause` and `DiscoveryCause` are `pub(crate)` and
    // `DiscoveryError` exposes no public `kind()` or downcastable `XcvrError`
    // source, so external integration tests fall back to its Debug form.
    fn assert_discovery_kind(error: &openxcvr::live::DiscoveryError, kind: ErrorKind) {
        let needle = format!("kind: {kind:?}");
        assert!(
            format!("{error:?}").contains(&needle),
            "expected {needle} in {error:?}"
        );
    }

    #[test]
    fn sff8636_open_reads_startup_byte_only_when_acknowledgment_is_enabled() {
        let strict = OpenOptions::default();
        let acknowledge = strict.with_acknowledge_startup_interrupt(true);
        let byte2 = sff8636_startup_byte();
        assert_eq!(byte2.offset, 2);
        for (code, rev) in admitted_sff8636_codes() {
            let (result, reads) = discover(sff8636_image(code), strict);
            let error = result.expect_err("SFF-8636 open without acknowledgment");
            assert_discovery_kind(&error, ErrorKind::StateChangingRead);
            assert!(
                error.to_string().contains("acknowledge_startup_interrupt"),
                "{code:#04x}: {error}"
            );
            assert!(!error.ack_read_issued, "{code:#04x}");
            assert_identifier_probe(&reads);
            assert!(
                reads.iter().all(|read| !covers_lower(read, byte2.offset)),
                "{code:#04x} read lower byte 2 without acknowledgment: {reads:?}"
            );

            let (result, reads) = discover(sff8636_image(code), acknowledge);
            let discovered =
                result.unwrap_or_else(|error| panic!("{code:#04x} acknowledged open: {error:?}"));
            assert!(discovered.ack_read_issued, "{code:#04x}");
            assert_eq!(discovered.standard.decoded_revision, rev);
            assert!(matches!(discovered.layout, Layout::Sff8636 { flat: false }));
            assert_identifier_probe(&reads);
            let covering: Vec<_> = reads
                .iter()
                .copied()
                .filter(|read| covers_lower(read, byte2.offset))
                .collect();
            assert_eq!(
                covering,
                vec![SimulatedRead {
                    address: 0x50,
                    offset: 2,
                    len: 1,
                }],
                "{code:#04x} byte-2 reads: {reads:?}"
            );
            for byte in 3u8..=21 {
                assert!(
                    reads.iter().all(|read| !covers_lower(read, byte)),
                    "{code:#04x} read lower byte {byte}: {reads:?}"
                );
            }
        }
    }

    #[test]
    fn cmis_3_0_open_reads_byte_2_once_without_acknowledgment() {
        let mut image = vec![0u8; 128];
        image[0] = 0x18;
        image[1] = 0x30;
        let (result, reads) = discover(image, OpenOptions::default());
        let discovered = result.expect("CMIS 3.0 open");
        assert!(!discovered.ack_read_issued);
        assert!(matches!(discovered.layout, Layout::Cmis { flat: false }));
        assert_identifier_probe(&reads);
        let covering: Vec<_> = reads
            .iter()
            .copied()
            .filter(|read| covers_lower(read, 2))
            .collect();
        assert_eq!(
            covering,
            vec![SimulatedRead {
                address: 0x50,
                offset: 2,
                len: 1,
            }],
            "CMIS 3.0 byte-2 reads: {reads:?}"
        );
    }

    #[test]
    fn unknown_sff8636_compliance_is_refused_before_the_startup_byte() {
        let unknown = (0u8..=255)
            .find(|code| Rev::from_compliance_byte_sff8636(*code).is_none())
            .expect("an unassigned SFF-8636 compliance code");
        let options = OpenOptions::default().with_acknowledge_startup_interrupt(true);
        assert!(!options.assume_nearest_revision);
        let (result, reads) = discover(sff8636_image(unknown), options);
        let error = result.expect_err("unknown compliance must be refused");
        assert_discovery_kind(&error, ErrorKind::UnknownRevision);
        assert!(
            error.to_string().contains("assume_nearest_revision"),
            "{error}"
        );
        assert!(!error.ack_read_issued);
        assert_identifier_probe(&reads);
        assert!(
            reads.iter().all(|read| !covers_lower(read, 2)),
            "unknown compliance {unknown:#04x} read lower byte 2: {reads:?}"
        );
    }
}
