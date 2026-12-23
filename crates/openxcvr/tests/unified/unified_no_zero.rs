//! Unsupported concepts never become invented values in standalone or summary JSON.
use crate::independent;

use independent::{family_name, fixtures, same_golden};
use openxcvr::{
    core::{error::ModuleError, rev::Family, transport::Transport},
    xcvr::{self, json, pure::Support, Area, ErrorKind, OpenOptions, Xcvr},
};
use serde_json::Value as Json;
use std::{cell::RefCell, collections::BTreeMap, fs, path::Path, rc::Rc};

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests"))
}

// List records (applications) and lane records (health) share the dotted
// concept paths of scalar records. Check each record, not the lane envelope.
fn has_member(node: &Json, path: &str) -> bool {
    if let Some(items) = node.as_array() {
        return items.iter().any(|item| {
            let record = if item.get("lane").is_some() {
                &item["value"]
            } else {
                item
            };
            has_member(record, path)
        });
    }
    if let Some((head, tail)) = path.split_once('.') {
        node.get(head).is_some_and(|child| has_member(child, tail))
    } else {
        node.get(path).is_some() // Includes explicit null, false, zero and empty strings.
    }
}

#[track_caller]
fn assert_golden(encoded: &str, golden: &str, label: &str) {
    if !same_golden(encoded, golden) {
        assert_eq!(encoded, golden, "{label}");
    }
}

#[test]
fn all_fixture_goldens_omit_every_unsupported_concept_and_summary_matches_standalone() {
    for family in [Family::Cmis, Family::Sff8636, Family::Sff8472] {
        for fixture in fixtures(family) {
            let stem = fixture.stem.file_name().unwrap().to_str().unwrap();
            let golden_path = |name| {
                root()
                    .join("golden/unified")
                    .join(family_name(family))
                    .join(format!("{stem}.{name}.json"))
            };
            let read = |name| {
                fs::read_to_string(golden_path(name))
                    .unwrap_or_else(|e| panic!("{stem}.{name}: {e}"))
            };
            let opts = OpenOptions::default();
            let mut h = match xcvr::open_path(&fixture.stem, opts) {
                Ok(h) => h,
                Err(e) => {
                    assert_eq!(e.kind(), ErrorKind::UnknownRevision, "{stem}");
                    if family == Family::Cmis || fixture.revision_byte() != 0 {
                        assert_eq!(read("open-error"), json::error(&e), "{stem}");
                        assert!(!golden_path("summary").exists(), "{stem}");
                        continue;
                    }
                    xcvr::open_path(&fixture.stem, opts.with_assume_nearest_revision(true)).unwrap()
                }
            };
            let caps = h.capabilities().unwrap_or_else(|e| panic!("{stem}: {e:?}"));
            macro_rules! standalone {
                ($area:ident, $call:ident) => {{
                    let area = Area::$area;
                    let result = h.$call();
                    let golden = read(area.name());
                    let encoded = match &result {
                        Ok(v) => json::area(area, v.standard, &v.values()).unwrap(),
                        Err(e) => json::error(e),
                    };
                    assert_golden(&encoded, &golden, &format!("{stem}.{}", area.name()));
                    (area, result.err().map(|e| e.kind()), golden)
                }};
            }
            let areas = [
                standalone!(Identity, identity),
                standalone!(Media, media),
                standalone!(Readings, readings),
                standalone!(Health, health),
                standalone!(Status, status),
                standalone!(LatchedFlags, latched_flags),
            ];
            let summary = h.summary();
            let summary_text = read("summary");
            let encoded = match &summary {
                Ok(v) => json::summary(v).unwrap(),
                Err(e) => json::error(e),
            };
            assert_golden(&encoded, &summary_text, &format!("{stem}.summary"));
            let summary_node: Json = serde_json::from_str(&summary_text).unwrap();
            for (area, error, text) in areas {
                let node: Json = serde_json::from_str(&text).unwrap();
                let child = summary_node.get(area.name());
                for cap in &caps {
                    if cap.concept.area() == area && matches!(cap.support, Support::Unsupported(_))
                    {
                        let key = cap.concept.name();
                        assert!(
                            !has_member(&node["values"], key),
                            "{stem}.{}: unsupported {key} is present",
                            area.name()
                        );
                        assert!(
                            !child.is_some_and(|v| has_member(&v["values"], key)),
                            "{stem}.summary.{}: unsupported {key} is present",
                            area.name()
                        );
                    }
                }
                if area == Area::LatchedFlags {
                    assert!(child.is_none(), "{stem}.summary includes latched flags");
                } else if summary.is_ok() {
                    if let Some(child) = child {
                        assert_eq!(error, None, "{stem}.{}", area.name());
                        assert_eq!(child, &node, "{stem}.{}", area.name());
                        // Canonical JSON has no separator whitespace. Compare the exact
                        // embedded object with the standalone golden, not re-encoded JSON.
                        assert!(
                            summary_text.contains(&format!("\"{}\":{text}", area.name())),
                            "{stem}.{} differs byte-for-byte",
                            area.name()
                        );
                    } else {
                        assert_eq!(
                            error,
                            Some(ErrorKind::Unsupported),
                            "{stem}.{} was omitted",
                            area.name()
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn passive_copper_reports_no_readings_or_health_not_zero() {
    for stem in [
        "sff-8472/synthetic-dac-sfp10g-passive-cu",
        "sff-8636/synthetic-qsfp-dac-40g-passive-cu",
    ] {
        let path = root().join("fixtures").join(stem);
        let opts = OpenOptions::default();
        let mut h = xcvr::open_path(&path, opts)
            .or_else(|e| {
                assert_eq!(e.kind(), ErrorKind::UnknownRevision, "{stem}");
                xcvr::open_path(&path, opts.with_assume_nearest_revision(true))
            })
            .unwrap();
        assert_eq!(
            h.readings().unwrap_err().kind(),
            ErrorKind::Unsupported,
            "{stem}"
        );
        assert_eq!(
            h.health().unwrap_err().kind(),
            ErrorKind::Unsupported,
            "{stem}"
        );
        let summary = h.summary().unwrap();
        assert!(
            summary.identity.is_some() && summary.media.is_some(),
            "{stem}"
        );
        assert!(
            summary.readings.is_none() && summary.health.is_none(),
            "{stem}"
        );
    }
}

type Counts = Rc<RefCell<BTreeMap<(u8, u8), usize>>>;

struct Counting {
    pages: BTreeMap<u8, Vec<u8>>,
    counts: Counts,
}
impl Transport for Counting {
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
        for byte in start..start + out.len() {
            *self
                .counts
                .borrow_mut()
                .entry((page, byte as u8))
                .or_default() += 1;
        }
        let page = self
            .pages
            .get(&page)
            .ok_or_else(|| ModuleError::Io(format!("unexpected page {page:#x}").into()))?;
        out.copy_from_slice(&page[start..start + out.len()]);
        Ok(())
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("summary attempted a write")
    }
}

fn live(pages: BTreeMap<u8, Vec<u8>>) -> (Xcvr, Counts) {
    let counts = Counts::default();
    let h = xcvr::open_transport(
        Counting {
            pages,
            counts: counts.clone(),
        },
        OpenOptions::default(),
    )
    .unwrap();
    counts.borrow_mut().clear();
    (h, counts)
}

#[test]
fn live_cmis_53_summary_reuses_monitor_samples_and_never_reads_latched_bytes() {
    let stem = root().join("fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr");
    let mut lower = fs::read(stem.with_extension("lower.bin")).unwrap();
    lower.extend(fs::read(stem.with_extension("page-00h.bin")).unwrap());
    let mut pages = BTreeMap::from([(0, lower)]);
    for page in [1, 2, 0x10, 0x11] {
        let mut data = vec![0; 128];
        data.extend(fs::read(stem.with_extension(format!("page-{page:02x}h.bin"))).unwrap());
        pages.insert(page, data);
    }
    // Advertise TxFault and set its latched lane flag without changing the
    // passive status or monitor payload.
    pages.get_mut(&1).unwrap()[157] |= 1;
    pages.get_mut(&1).unwrap()[175] = 1;
    let mut nad = vec![0; 256];
    nad[128..137].copy_from_slice(&[0x11, 0x1c, 0x84, 0, 0, 0, 0x12, 0, 0xff]);
    pages.insert(0x1c, nad);
    pages.get_mut(&0x11).unwrap()[135] |= 1;
    let (mut h, counts) = live(pages);
    let summary = h.summary().unwrap();
    assert!(summary.identity.is_some() && summary.media.is_some());
    let readings = summary.readings.unwrap();
    let health = summary.health.unwrap();
    assert!(readings.temperature_c.is_some() && health.temperature_c_health.is_some());
    assert!(readings.rx_power_dbm.is_some() && health.rx_power_dbm_health.is_some());
    let status = summary.status.unwrap();
    assert!(
        status.module_state.is_some()
            && status.tx_disabled.is_some()
            && status.data_path_state.is_some()
    );
    assert!(
        status.rx_los.is_none()
            && status.tx_los.is_none()
            && status.tx_fault.is_none()
            && status.rx_cdr_lol.is_none()
            && status.tx_cdr_lol.is_none()
    );
    let counts = counts.borrow();
    for ((page, byte), count) in counts.iter() {
        assert_eq!(*count, 1, "page {page:#x}, byte {byte} read repeatedly");
        assert!(
            !matches!(
                (*page, *byte),
                (0, 8..=11) | (1, 157..=158) | (0x11, 135..=148)
            ),
            "read forbidden page {page:#x}, byte {byte}"
        );
    }
    for (page, offsets) in [
        (0, 14..=17),
        (0x11, 154..=155),
        (0x11, 170..=171),
        (0x11, 186..=187),
    ] {
        for byte in offsets {
            assert_eq!(
                counts.get(&(page, byte)),
                Some(&1),
                "page {page:#x}, byte {byte}"
            );
        }
    }
}

#[test]
fn live_sff8636_summary_never_acknowledges_or_clears() {
    for mixed in [true, false] {
        let mut bytes = vec![0; 256];
        bytes[..4].copy_from_slice(&[0x11, 0x0a, 2, 1]); // 2.12; startup ack and Rx LOS.
        if mixed {
            bytes[86] = 5;
            bytes[93] = 3; // power override and low-power selection
            bytes[195] = 0x10; // TxDisable supported.
        }
        let (mut h, counts) = live(BTreeMap::from([(0, bytes)]));
        if mixed {
            let status = h.summary().unwrap().status.unwrap();
            assert_eq!(status.low_power, Some(true));
            assert!(status.tx_disabled.is_some() && status.rx_los.is_none());
        } else {
            let error = h.summary().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::StateChangingRead);
            assert!(error.message().contains("latched_flags()"));
        }
        assert!(counts
            .borrow()
            .keys()
            .all(|&(page, byte)| page != 0 || !(2..=21).contains(&byte)));
    }
}

#[test]
fn live_cmis_52_summary_reads_qualified_status_without_consuming_flags() {
    let mut bytes = vec![0; 256];
    bytes[..4].copy_from_slice(&[0x18, 0x52, 0x80, 0x06]); // Flat memory.
    let (mut h, counts) = live(BTreeMap::from([(0, bytes)]));
    h.summary().unwrap();
    assert!(counts.borrow().contains_key(&(0, 3)));
    assert!(!counts.borrow().contains_key(&(0, 8)));
}

#[test]
fn summary_propagates_reserved_data_path_state() {
    let mut h = xcvr::open_path(
        root().join("fixtures/cmis/synthetic-cmis-3-0-qsfp-dd-dp-reserved"),
        OpenOptions::default(),
    )
    .unwrap();
    let error = h.summary().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert_eq!(error.subject(), Some("data_path_state"));
    assert!(error.message().contains("0x5"));
}

#[test]
fn application_member_support_describes_the_record_without_reading_slots() {
    use openxcvr::xcvr::{pure::Reason, Concept};
    let mut h = xcvr::open_path(
        root().join("fixtures/cmis/fboss-cmis-4-0-osfp-2x400g-dr4"),
        OpenOptions::default(),
    )
    .unwrap();
    let host = Concept::ApplicationsHostInterfaceCode;
    assert_eq!(h.supports(host).unwrap(), Support::Supported);
    assert_eq!(
        h.supports(Concept::ApplicationsComplianceCode).unwrap(),
        Support::Unsupported(Reason::FamilyHasNone)
    );
    assert_eq!(
        h.supports(Concept::ApplicationsApplicationNumber).unwrap(),
        Support::Unsupported(Reason::RevisionHasNone)
    );
    let mut step = h.begin_supports(host);
    let read = step.next_read().unwrap().unwrap();
    assert_eq!((read.page, read.offset, read.len), (0, 1, 1));
    step.supply(&[0x40]).unwrap();
    assert!(step.next_read().unwrap().is_none());
    let answer = step.finish_json().unwrap().unwrap();
    let node: Json = serde_json::from_str(&answer).unwrap();
    assert_eq!(node["capabilities"][0]["supported"], true);
}

/// A capture is decoded whatever was read; a live module is only read where a
/// read is known to be harmless. Both must report the same module.
#[test]
fn live_cmis_modules_report_what_their_captures_report() {
    let mut compared = Vec::new();
    for fixture in fixtures(Family::Cmis) {
        let stem = fixture.stem.file_name().unwrap().to_str().unwrap();
        let Ok(captured) = xcvr::open_path(&fixture.stem, OpenOptions::default())
            .and_then(|mut module| module.summary())
        else {
            continue;
        };
        let mut pages = BTreeMap::new();
        let lower = fs::read(fixture.stem.with_extension("lower.bin")).unwrap();
        for page in 0..=255u8 {
            let path = fixture.stem.with_extension(format!("page-{page:02x}h.bin"));
            if let Ok(upper) = fs::read(path) {
                pages.insert(page, [lower.clone(), upper].concat());
            }
        }
        let summary = match live(pages).0.summary() {
            Ok(summary) => summary,
            // The capture lacks a page that the module says it has.
            Err(error) if error.kind() == ErrorKind::Transport => continue,
            Err(error) => panic!("{stem}: {error:?}"),
        };
        assert_eq!(
            json::summary(&summary).unwrap(),
            json::summary(&captured).unwrap(),
            "{stem}"
        );
        compared.push(captured.standard.decoded_revision);
    }
    compared.sort();
    compared.dedup();
    assert!(compared.len() >= 6, "{compared:?}");
}
