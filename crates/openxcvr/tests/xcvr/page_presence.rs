//! Page admission regressions: false advertisements never become page-00h data.
use openxcvr::xcvr::{self, pure, Concept, ErrorKind, OpenOptions};
use openxcvr::{
    catalog::{self, FieldEntry, FieldQuery, LaneSelection},
    observation::*,
};
use openxcvr_core::{
    error::ModuleError,
    field_catalog::{CompareOp, FieldPresence, PrerequisiteEquals},
    observation::{evaluate_presence, PresenceOutcome},
    transport::Transport,
    types::management::*,
    Rev,
};
use std::{cell::RefCell, rc::Rc};
fn view(parts: &[(u8, u8, u8, &[u8])]) -> Snapshot {
    Snapshot {
        validity_interval: (MonoTime(0), MonoTime(1)),
        generation: ModuleGeneration(1),
        epoch: CacheEpoch(1),
        ranges: parts
            .iter()
            .map(|&(page, bank, offset, data)| RangeObservation {
                range: Range {
                    address: 0x50,
                    page,
                    bank,
                    offset,
                    len: data.len() as u16,
                },
                outcome: RangeOutcome::Bytes(data.to_vec()),
                stamp: ObservationStamp {
                    generation: ModuleGeneration(1),
                    epoch: CacheEpoch(1),
                    started_at: MonoTime(0),
                    completed_at: MonoTime(1),
                    source: ObservationSource::Supplied,
                    freshness: Freshness::Fresh,
                    consumed_effects: vec![],
                },
                requester: ReadRequester::PassiveInspection,
            })
            .collect(),
    }
}
fn entry(rev: Rev, page: &str, bank: u8) -> FieldEntry<'static> {
    catalog::resolve(
        rev,
        &FieldQuery {
            pattern: "*",
            page: Some(page),
            bank,
            lane: LaneSelection::Unspecified,
        },
    )
    .unwrap()
    .into_iter()
    .find(|e| !e.row.read_effects.contains(&ReadEffect::WriteOnly))
    .unwrap()
}
fn outcome(e: &FieldEntry<'_>, v: &Snapshot) -> PresenceOutcome {
    evaluate_presence(e, v, v.generation, v.epoch)
}
#[test]
fn cdb_epl_thresholds_reserved_codes_and_instance_banks() {
    for rev in [Rev::CMIS_4_0, Rev::CMIS_5_3] {
        for index in 0..16 {
            let label = format!("{:02X}h", 0xa0 + index);
            let e = entry(rev, &label, 0);
            let threshold = match index {
                0 => 1,
                1 => 2,
                2 => 3,
                3 => 4,
                4..=7 => 5,
                8..=11 => 6,
                _ => 7,
            };
            for code in [threshold - 1, threshold, 7, 8] {
                let v = view(&[(1, 0, 163, &[0x40 | code])]);
                assert_eq!(
                    outcome(&e, &v),
                    if code >= threshold && code <= 7 {
                        PresenceOutcome::Advertised
                    } else {
                        PresenceOutcome::NotAdvertised
                    },
                    "{rev:?} {label} code {code}"
                );
            }
            assert_eq!(
                outcome(&e, &view(&[(1, 0, 163, &[0xc7])])),
                PresenceOutcome::NotAdvertised
            );
        }
        let e = entry(rev, "9Fh", 1);
        assert_eq!(
            outcome(&e, &view(&[(1, 0, 163, &[0x40])])),
            PresenceOutcome::NotAdvertised
        );
        assert_eq!(
            outcome(&e, &view(&[(1, 0, 163, &[0x80])])),
            PresenceOutcome::Advertised
        );
        assert_eq!(
            outcome(&e, &view(&[(1, 0, 163, &[0xc0])])),
            PresenceOutcome::NotAdvertised
        );
    }
}
#[test]
fn lane_banks_and_5p4_escape_are_revision_aware() {
    let e = entry(Rev::CMIS_5_3, "11h", 1);
    assert_eq!(
        outcome(&e, &view(&[(1, 0, 142, &[0])])),
        PresenceOutcome::NotAdvertised
    );
    assert_eq!(
        outcome(&e, &view(&[(1, 0, 142, &[1])])),
        PresenceOutcome::Advertised
    );
    assert_eq!(
        outcome(&e, &view(&[(1, 0, 142, &[3])])),
        PresenceOutcome::NotAdvertised
    );
    let e = entry(Rev::CMIS_5_4, "11h", 4);
    assert_eq!(
        outcome(&e, &view(&[(1, 0, 142, &[3]), (1, 0, 174, &[3])])),
        PresenceOutcome::NotAdvertised
    );
    assert_eq!(
        outcome(&e, &view(&[(1, 0, 142, &[3]), (1, 0, 174, &[4])])),
        PresenceOutcome::Advertised
    );
}
#[test]
fn vdm_recurses_before_reading_its_own_advertisement() {
    let e = entry(Rev::CMIS_5_3, "20h", 0);
    let v = view(&[]);
    let first = field_read_prerequisites(&[e], &v, v.generation, v.epoch).unwrap();
    assert_eq!(first.reads.len(), 1);
    assert_eq!(first.reads[0].range.page, 1);
    let p = first.reads[0].range;
    let v = view(&[(1, 0, p.offset, &[0])]);
    assert_eq!(outcome(&e, &v), PresenceOutcome::NotAdvertised);
    let v = view(&[(1, 0, p.offset, &[0xff])]);
    let second = field_read_prerequisites(&[e], &v, v.generation, v.epoch).unwrap();
    assert_eq!(second.reads.len(), 1);
    assert_eq!(second.reads[0].range.page, 0x2f);
    let p2 = second.reads[0].range;
    let v = view(&[(1, 0, p.offset, &[0xff]), (0x2f, 0, p2.offset, &[0])]);
    assert_eq!(outcome(&e, &v), PresenceOutcome::Advertised);
}
#[test]
fn capture_bytes_are_not_advertisement_and_missing_is_distinct() {
    let e = entry(Rev::CMIS_5_4, "0Ch", 0);
    let p = match outcome(&e, &view(&[])) {
        PresenceOutcome::Need(p) => p,
        other => panic!("{other:?}"),
    };
    let v = view(&[(0, 0, 1, &[0x54]), (0x0c, 0, e.offset as u8, &[0x5a])]);
    assert_eq!(
        observe_field(&e, &v, v.generation, v.epoch, &ObserveOptions::default()).state,
        ObservationState::NotSupplied
    );
    let v = view(&[
        (0, 0, 1, &[0x54]),
        (1, 0, p.offset, &[0]),
        (0x0c, 0, e.offset as u8, &[0x5a]),
    ]);
    let o = observe_field(&e, &v, v.generation, v.epoch, &ObserveOptions::default());
    assert_eq!(o.state, ObservationState::NotAdvertised);
    assert!(o.value.is_none());
    let v = view(&[(1, 0, p.offset, &[0xff])]);
    assert_eq!(outcome(&e, &v), PresenceOutcome::Advertised);
    let mut row = e.row.clone();
    row.presence = FieldPresence::Unsupported {
        expr: "ad || other",
    };
    let e = FieldEntry { row: &row, ..e };
    assert_eq!(outcome(&e, &v), PresenceOutcome::Unsupported("ad || other"));
}
#[test]
fn page_and_field_conditions_compose() {
    let e = entry(Rev::CMIS_5_4, "0Ch", 0);
    let p = match outcome(&e, &view(&[])) {
        PresenceOutcome::Need(p) => p,
        _ => panic!(),
    };
    let catalog = e.catalog.unwrap();
    let page = catalog
        .pages
        .iter()
        .find(|page| page.id == e.row.page_id && page.since.is_some_and(|r| r == Rev::CMIS_5_4))
        .unwrap();
    let FieldPresence::Equals(ad) = &page.presence else {
        panic!()
    };
    let mut ad = ad.clone();
    ad.field = "CmisLowerMemory.sff8024_identifier";
    ad.loc = openxcvr_core::field_catalog::FieldLoc {
        address: 0x50,
        page: 0,
        offset: 0,
        len: 1,
    };
    ad.kind = openxcvr_core::field_catalog::FieldKind::U8;
    ad.bit_offset = 0;
    ad.bit_width = 8;
    ad.expected = 0x18;
    let mut row = e.row.clone();
    row.presence = FieldPresence::Compare {
        prerequisite: ad,
        op: CompareOp::Eq,
    };
    let e = FieldEntry { row: &row, ..e };
    for (page_ad, field_ad, expected) in [
        (0, 0x18, PresenceOutcome::NotAdvertised),
        (0xff, 0, PresenceOutcome::NotAdvertised),
        (0xff, 0x18, PresenceOutcome::Advertised),
    ] {
        assert_eq!(
            outcome(
                &e,
                &view(&[(1, 0, p.offset, &[page_ad]), (0, 0, 0, &[field_ad])])
            ),
            expected
        );
    }
}
#[test]
fn known_flat_layout_never_plans_an_upper_page() {
    let e = entry(Rev::CMIS_5_4, "0Ch", 0);
    let v = view(&[(0, 0, 2, &[0x80])]);
    assert_eq!(outcome(&e, &v), PresenceOutcome::NotAdvertised);
    assert!(field_read_prerequisites(&[e], &v, v.generation, v.epoch)
        .unwrap()
        .reads
        .is_empty());
}
#[test]
fn page_reference_revision_boundary_is_unsupported_not_false() {
    let old = FieldEntry {
        rev: Rev::CMIS_5_3,
        ..entry(Rev::CMIS_5_4, "0Ch", 0)
    };
    assert!(
        matches!(outcome(&old,&view(&[])),PresenceOutcome::Unsupported(expr) if expr.contains("reference unavailable"))
    );
    let new = entry(Rev::CMIS_5_4, "0Ch", 0);
    assert!(matches!(
        outcome(&new, &view(&[])),
        PresenceOutcome::Need(_)
    ));
}
// Scripted QSFP selection fallback. CMIS has no current unified binding on
// a conditional page; the real conditional concept is SFF CLEI. CMIS field
// acquisition is covered independently by the identical shared planner above.
struct Module {
    advertised: bool,
    calls: Rc<RefCell<Vec<(u8, u8, u8)>>>,
    selected: u8,
}
impl Transport for Module {
    fn read(
        &mut self,
        _: u8,
        page: u8,
        _: u8,
        offset: u8,
        out: &mut [u8],
    ) -> Result<(), ModuleError> {
        if offset >= 128 && page != self.selected {
            self.calls.borrow_mut().push((1, page, 127));
            self.selected = if page == 2 && !self.advertised {
                0
            } else {
                page
            };
        }
        self.calls.borrow_mut().push((0, self.selected, offset));
        for (i, b) in out.iter_mut().enumerate() {
            let o = usize::from(offset) + i;
            *b = match (self.selected, o) {
                (_, 0) => 0x11,
                (_, 1) => 0x0a,
                (0, 195) => {
                    if self.advertised {
                        0x80
                    } else {
                        0
                    }
                }
                (0, 129) => 0x10,
                (2, 128..=137) => b'C',
                _ => b'S',
            };
        }
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("data write")
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
}
#[test]
fn live_fallback_concept_direct_steps_and_capabilities_agree() {
    for advertised in [false, true] {
        let calls = Rc::new(RefCell::new(vec![]));
        let mut h = xcvr::open_transport(
            Module {
                advertised,
                calls: calls.clone(),
                selected: 0,
            },
            OpenOptions::default(),
        )
        .unwrap();
        let support = h.supports(Concept::Clei).unwrap();
        assert_eq!(
            support,
            if advertised {
                pure::Support::Supported
            } else {
                pure::Support::Unsupported(pure::Reason::NotAdvertised)
            }
        );
        assert_eq!(
            h.capabilities()
                .unwrap()
                .iter()
                .find(|c| c.concept == Concept::Clei)
                .unwrap()
                .support,
            support
        );
        let got = h.get(Concept::Clei);
        if advertised {
            assert!(got.is_ok());
        } else {
            assert_eq!(got.unwrap_err().kind(), ErrorKind::Unsupported);
        }
        let mut step = h.begin_get(Concept::Clei);
        let mut module = Module {
            advertised,
            calls: calls.clone(),
            selected: 0,
        };
        while let Some(r) = step.next_read().unwrap() {
            let mut bytes = vec![0; r.len];
            module
                .read(r.slave_addr, r.page, r.bank, r.offset, &mut bytes)
                .unwrap();
            step.supply(&bytes).unwrap();
        }
        let got = step.finish_json().unwrap();
        assert_eq!(got.is_ok(), advertised);
        if !advertised {
            assert!(calls.borrow().iter().all(|&(_, page, _)| page != 2));
        } else {
            assert!(calls
                .borrow()
                .iter()
                .any(|&(kind, page, _)| kind == 0 && page == 2));
        }
    }
}

#[test]
fn live_cmis_field_fallback_never_selects_an_unadvertised_page() {
    for advertised in [false, true] {
        let e = catalog::resolve(
            Rev::CMIS_5_3,
            &FieldQuery {
                pattern: "power_saving_support",
                page: Some("2Fh"),
                bank: 0,
                lane: LaneSelection::Unspecified,
            },
        )
        .unwrap()[0];
        let c = e.catalog.unwrap();
        let ad = c
            .pages
            .iter()
            .find(|p| {
                p.id == e.row.page_id
                    && p.since.is_none_or(|r| r <= e.rev)
                    && p.until.is_none_or(|r| e.rev < r)
            })
            .unwrap();
        let FieldPresence::Equals(ad) = &ad.presence else {
            panic!()
        };
        let mut snapshot = view(&[(0, 0, 1, &[0x53])]);
        let mut requests = vec![];
        // Scripted page selection: an unsupported request reverts to 00h
        // and reads plausible nonzero sentinel data, exactly the hardware trap.
        let mut selected = 0;
        let mut transfer = |r: Range| {
            if r.page != selected {
                requests.push((1, r.page));
                selected = if r.page == 0x2f && !advertised {
                    0
                } else {
                    r.page
                };
            }
            requests.push((0, selected));
            let byte = if selected == 1 && u16::from(r.offset) == ad.loc.offset {
                if advertised {
                    1 << ad.bit_offset
                } else {
                    0
                }
            } else if selected == 0x2f {
                1 << e.bit_offset
            } else {
                0x5a
            };
            vec![byte; r.len as usize]
        };
        for _ in 0..8 {
            let p = field_read_prerequisites(&[e], &snapshot, snapshot.generation, snapshot.epoch)
                .unwrap();
            if p.reads.is_empty() {
                break;
            }
            for read in p.reads {
                let data = transfer(read.range);
                snapshot.ranges.extend(
                    view(&[(read.range.page, read.range.bank, read.range.offset, &data)]).ranges,
                );
            }
        }
        let remaining = field_read_remaining(
            openxcvr_core::Family::Cmis,
            e.rev,
            &[e],
            &snapshot,
            snapshot.generation,
            snapshot.epoch,
        )
        .unwrap();
        if advertised {
            assert!(remaining.refusals.is_empty());
        } else {
            assert_eq!(
                remaining.refusals.len(),
                1,
                "a false page advertisement must refuse data planning"
            );
            assert_eq!(
                remaining.refusals[0].reason,
                FieldAdmissionReason::NotAdvertised
            );
        }
        for read in remaining.reads {
            let data = transfer(read.range);
            snapshot.ranges.extend(
                view(&[(read.range.page, read.range.bank, read.range.offset, &data)]).ranges,
            );
        }
        let o = observe_field(
            &e,
            &snapshot,
            snapshot.generation,
            snapshot.epoch,
            &ObserveOptions::default(),
        );
        assert_eq!(
            o.state,
            if advertised {
                ObservationState::Valid
            } else {
                ObservationState::NotAdvertised
            }
        );
        if advertised {
            assert!(o.value.is_some());
            assert!(requests.contains(&(0, 0x2f)));
        } else {
            assert!(requests.iter().all(|&(_, page)| page != 0x2f));
        }
    }
}

#[test]
fn missing_bank_metadata_never_defaults_to_bank_zero() {
    let e = entry(Rev::CMIS_5_3, "11h", 0);
    let e = FieldEntry { catalog: None, ..e };
    assert_eq!(
        outcome(&e, &view(&[])),
        PresenceOutcome::Unsupported("banked page requires bank limits")
    );
}
#[test]
fn corrupt_runtime_page_cycle_is_depth_bounded() {
    let e = entry(Rev::CMIS_5_3, "20h", 0);
    let mut catalog = e.catalog.unwrap().clone();
    let mut pages = catalog.pages.to_vec();
    let p = pages
        .iter()
        .find(|p| {
            p.page == 0x2f
                && p.since.is_none_or(|r| r <= e.rev)
                && p.until.is_none_or(|r| e.rev < r)
        })
        .unwrap()
        .presence
        .clone();
    for page in pages.iter_mut().filter(|p| p.page == 1) {
        page.presence = p.clone();
    }
    catalog.pages = Box::leak(pages.into_boxed_slice());
    let e = FieldEntry {
        catalog: Some(&catalog),
        ..e
    };
    assert!(
        matches!(outcome(&e,&view(&[])),PresenceOutcome::Unsupported(expr) if expr.contains("depth exceeded"))
    );
}

#[test]
fn conjunction_retains_selector_evidence_and_planning() {
    let e = catalog::resolve(
        Rev::CMIS_5_1,
        &FieldQuery {
            pattern: "media_side_ber",
            page: Some("14h"),
            bank: 0,
            lane: LaneSelection::One(1),
        },
    )
    .unwrap()[0];
    let mut row = e.row.clone();
    row.presence = FieldPresence::All(Box::leak(
        vec![row.presence.clone(), FieldPresence::Unconditional].into_boxed_slice(),
    ));
    let e = FieldEntry { row: &row, ..e };
    let v = view(&[
        (0, 0, 1, &[0x51]),
        // Page 14h presence: DiagnosticPagesSupported (01h:142.5, CMIS 5.3
        // § 8.13) must be advertised for this fixture's synthetic All.
        (1, 0, 142, &[0x20]),
        (0x14, 0, 128, &[1]),
        (0x14, 0, 208, &[0, 0]),
    ]);
    let plan = field_read_remaining(
        openxcvr_core::Family::Cmis,
        e.rev,
        &[e],
        &v,
        v.generation,
        v.epoch,
    )
    .unwrap();
    assert!(plan.refusals.is_empty());
    assert_eq!(plan.acquisition_required.len(), 1);
    let o = observe_field(&e, &v, v.generation, v.epoch, &ObserveOptions::default());
    assert_eq!(o.state, ObservationState::NotSupplied);
    let evidence = [SelectorAcquisition {
        generation: v.generation,
        epoch: v.epoch,
        address: 0x50,
        bank: 0,
        page: 0x14,
        selector_offset: 128,
        selector_value: 1,
        data_range: Range {
            address: 0x50,
            bank: 0,
            page: 0x14,
            offset: 192,
            len: 64,
        },
    }];
    let o = observe_field_with(
        &e,
        &v,
        v.generation,
        v.epoch,
        &ObserveOptions::default(),
        &AcquisitionContext {
            acquisitions: &evidence,
        },
    );
    assert_eq!(o.state, ObservationState::Valid);
}

#[test]
fn bank_zero_lane_status_capture_needs_no_page01() {
    let e = catalog::resolve(
        Rev::CMIS_5_3,
        &FieldQuery {
            pattern: "dp_state_host_lane",
            page: Some("11h"),
            bank: 0,
            lane: LaneSelection::One(1),
        },
    )
    .unwrap()[0];
    let v = view(&[(0, 0, 1, &[0x53]), (0x11, 0, e.offset as u8, &[0x44])]);
    assert_eq!(outcome(&e, &v), PresenceOutcome::Advertised);
    let observed = observe_field(&e, &v, v.generation, v.epoch, &ObserveOptions::default());
    assert_eq!(observed.state, ObservationState::Valid, "{observed:?}");
    assert!(observed.value.is_some());
}

#[test]
fn reserved_bank_limit_keeps_bank_zero_readable_before_5p4() {
    for rev in [
        Rev::CMIS_3_0,
        Rev::CMIS_4_0,
        Rev::CMIS_5_0,
        Rev::CMIS_5_1,
        Rev::CMIS_5_2,
        Rev::CMIS_5_3,
    ] {
        let v = view(&[(1, 0, 142, &[3])]);
        assert_eq!(
            outcome(&entry(rev, "11h", 0), &v),
            PresenceOutcome::Advertised,
            "{rev:?}"
        );
        assert_eq!(
            outcome(&entry(rev, "11h", 1), &v),
            PresenceOutcome::NotAdvertised,
            "{rev:?}"
        );
    }
}

#[test]
fn bank_zero_lane_plans_do_not_read_banks_supported() {
    for rev in [
        Rev::CMIS_3_0,
        Rev::CMIS_4_0,
        Rev::CMIS_5_0,
        Rev::CMIS_5_1,
        Rev::CMIS_5_2,
        Rev::CMIS_5_3,
        Rev::CMIS_5_4,
    ] {
        for page in ["10h", "11h"] {
            let e = entry(rev, page, 0);
            let plan = field_read_plan(openxcvr_core::Family::Cmis, rev, &[e]).unwrap();
            assert!(
                plan.reads
                    .iter()
                    .all(|r| !(r.range.page == 1 && r.range.offset <= 142 && r.range.end() > 142)),
                "{rev:?} {page}: {plan:?}"
            );
            assert!(
                plan.reads.iter().any(|r| r.range.page == e.row.page),
                "{rev:?} {page}: {plan:?}"
            );
        }
    }
}

// ─── Three-valued junction semantics (grouping, &&, ||, unresolved) ──────

/// One synthetic operand position per distinct lower-memory byte, so the
/// four operand kinds compose independently of each other.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Operand {
    /// Supplied bytes carry the expected code.
    True,
    /// Supplied bytes carry a mismatching code.
    False,
    /// The prerequisite bytes are absent.
    Missing,
    /// Evidence the passive mechanism cannot obtain.
    Unresolved,
}

const OPAQUE: &str = "evidence this passive mechanism cannot obtain";

fn operand_presence(position: usize, operand: Operand) -> FieldPresence {
    if operand == Operand::Unresolved {
        return FieldPresence::PassiveUnknown { reason: OPAQUE };
    }
    FieldPresence::Equals(PrerequisiteEquals {
        field: "CmisLowerMemory.sff8024_identifier",
        loc: openxcvr_core::field_catalog::FieldLoc {
            address: 0x50,
            page: 0,
            offset: u16::from([0u8, 20, 21][position]),
            len: 1,
        },
        banked: false,
        kind: openxcvr_core::field_catalog::FieldKind::U8,
        bit_offset: 0,
        bit_width: 8,
        expected: if operand == Operand::False {
            0x18
        } else {
            0x11
        },
        content_switch: None,
    })
}

fn operand_view(ops: &[Operand]) -> Snapshot {
    // Byte 1 (the CMIS revision byte) is always supplied; an operand's own
    // prerequisite byte is supplied exactly when it needs evidence.
    let offsets = [0u8, 20, 21];
    let mut parts: Vec<(u8, u8, u8, Vec<u8>)> = vec![(0, 0, 1, vec![0x53])];
    for (position, operand) in ops.iter().enumerate() {
        if matches!(operand, Operand::True | Operand::False) {
            parts.push((0, 0, offsets[position], vec![0x11]));
        }
    }
    let parts: Vec<(u8, u8, u8, &[u8])> = parts
        .iter()
        .map(|(page, bank, offset, data)| (*page, *bank, *offset, data.as_slice()))
        .collect();
    view(&parts)
}

/// The three-valued oracle the evaluator must agree with: `&&` is false if
/// any operand is false, true if all are true, otherwise unknown; `||` is
/// true if any operand is true, false if all are false, otherwise unknown.
/// Unknown carries why: the next missing prerequisite, if any, and every
/// unobtainable-evidence reason.
fn junction_oracle(ops: &[Operand], any: bool) -> PresenceOutcome {
    let decisive = |operand: Operand| {
        if any {
            operand == Operand::True
        } else {
            operand == Operand::False
        }
    };
    if ops.iter().any(|operand| decisive(*operand)) {
        return if any {
            PresenceOutcome::Advertised
        } else {
            PresenceOutcome::NotAdvertised
        };
    }
    let satisfied = |operand: Operand| {
        if any {
            operand == Operand::False
        } else {
            operand == Operand::True
        }
    };
    if ops.iter().all(|operand| satisfied(*operand)) {
        return if any {
            PresenceOutcome::NotAdvertised
        } else {
            PresenceOutcome::Advertised
        };
    }
    let missing = ops
        .iter()
        .position(|operand| *operand == Operand::Missing)
        .map(|position| Range {
            address: 0x50,
            bank: 0,
            page: 0,
            offset: [0u8, 20, 21][position],
            len: 1,
        });
    let reasons: Vec<&'static str> = if ops.contains(&Operand::Unresolved) {
        vec![OPAQUE]
    } else {
        Vec::new()
    };
    match (missing, reasons.as_slice()) {
        (Some(range), []) => PresenceOutcome::Need(range),
        (None, [reason]) => PresenceOutcome::Unsupported(reason),
        _ => PresenceOutcome::Unknown { missing, reasons },
    }
}

#[test]
fn junction_truth_tables_over_true_false_missing_unresolved() {
    let base = entry(Rev::CMIS_5_3, "11h", 0);
    let kinds = [
        Operand::True,
        Operand::False,
        Operand::Missing,
        Operand::Unresolved,
    ];
    for a in kinds {
        for b in kinds {
            for any in [false, true] {
                let ops = [a, b];
                let parts: Vec<FieldPresence> = ops
                    .iter()
                    .enumerate()
                    .map(|(position, operand)| operand_presence(position, *operand))
                    .collect();
                let mut row = base.row.clone();
                row.presence = if any {
                    FieldPresence::Any(Box::leak(parts.into_boxed_slice()))
                } else {
                    FieldPresence::All(Box::leak(parts.into_boxed_slice()))
                };
                let e = FieldEntry { row: &row, ..base };
                let got = outcome(&e, &operand_view(&ops));
                assert_eq!(
                    got,
                    junction_oracle(&ops, any),
                    "{a:?} {b:?} {}",
                    if any { "||" } else { "&&" }
                );
                // Mixed missing plus unresolved: unknown carrying both why.
                if ops.contains(&Operand::Missing) && ops.contains(&Operand::Unresolved) {
                    assert!(matches!(got, PresenceOutcome::Unknown { .. }));
                }
            }
        }
    }
}

#[test]
fn decisive_operands_decide_in_both_orders_without_waiting() {
    let base = entry(Rev::CMIS_5_3, "11h", 0);
    let mut row = base.row.clone();
    let operands = [
        operand_presence(0, Operand::Missing),
        operand_presence(1, Operand::True),
    ];
    // ||: a true operand decides even when a missing sibling comes first —
    // no prerequisite is staged, no wait for the sibling's bytes.
    row.presence = FieldPresence::Any(Box::leak(Vec::from(operands.clone()).into_boxed_slice()));
    let e = FieldEntry { row: &row, ..base };
    assert_eq!(
        outcome(&e, &operand_view(&[Operand::Missing, Operand::True])),
        PresenceOutcome::Advertised
    );
    // Reversed operand order: same decision.
    let operands = [
        operand_presence(0, Operand::True),
        operand_presence(1, Operand::Missing),
    ];
    let mut row = base.row.clone();
    row.presence = FieldPresence::Any(Box::leak(Vec::from(operands).into_boxed_slice()));
    let e = FieldEntry { row: &row, ..base };
    assert_eq!(
        outcome(&e, &operand_view(&[Operand::True, Operand::Missing])),
        PresenceOutcome::Advertised
    );
    // &&: a false operand decides before its missing sibling.
    let operands = [
        operand_presence(0, Operand::Missing),
        operand_presence(1, Operand::False),
    ];
    let mut row = base.row.clone();
    row.presence = FieldPresence::All(Box::leak(Vec::from(operands).into_boxed_slice()));
    let e = FieldEntry { row: &row, ..base };
    assert_eq!(
        outcome(&e, &operand_view(&[Operand::Missing, Operand::False])),
        PresenceOutcome::NotAdvertised
    );
    let operands = [
        operand_presence(0, Operand::False),
        operand_presence(1, Operand::Missing),
    ];
    let mut row = base.row.clone();
    row.presence = FieldPresence::All(Box::leak(Vec::from(operands).into_boxed_slice()));
    let e = FieldEntry { row: &row, ..base };
    assert_eq!(
        outcome(&e, &operand_view(&[Operand::False, Operand::Missing])),
        PresenceOutcome::NotAdvertised
    );
}

#[test]
fn unknown_presence_outward_status_keeps_the_reason() {
    let base = entry(Rev::CMIS_5_3, "11h", 0);
    let observe = |ops: &[Operand], any: bool| {
        let parts: Vec<FieldPresence> = ops
            .iter()
            .enumerate()
            .map(|(position, operand)| operand_presence(position, *operand))
            .collect();
        let mut row = base.row.clone();
        row.presence = if any {
            FieldPresence::Any(Box::leak(parts.into_boxed_slice()))
        } else {
            FieldPresence::All(Box::leak(parts.into_boxed_slice()))
        };
        let e = FieldEntry { row: &row, ..base };
        observe_field(
            &e,
            &operand_view(ops),
            ModuleGeneration(1),
            CacheEpoch(1),
            &ObserveOptions::default(),
        )
    };
    // && true+missing: any undetermined operand missing → not supplied.
    let o = observe(&[Operand::True, Operand::Missing], false);
    assert_eq!(o.state, ObservationState::NotSupplied);
    assert_eq!(o.note, None);
    assert!(o.presence_reasons.is_empty());
    // && true+unresolved: no missing operand → unsupported, reason kept.
    let o = observe(&[Operand::True, Operand::Unresolved], false);
    assert_eq!(o.state, ObservationState::UnsupportedField);
    assert_eq!(o.note, Some(OPAQUE));
    assert_eq!(o.presence_reasons, vec![OPAQUE]);
    // || missing+unresolved: not supplied (a missing undetermined operand),
    // and the opaque reason is kept in either case.
    let o = observe(&[Operand::Missing, Operand::Unresolved], true);
    assert_eq!(o.state, ObservationState::NotSupplied);
    assert_eq!(o.note, Some(OPAQUE));
    assert_eq!(o.presence_reasons, vec![OPAQUE]);
    // || false+unresolved: unsupported with the reason.
    let o = observe(&[Operand::False, Operand::Unresolved], true);
    assert_eq!(o.state, ObservationState::UnsupportedField);
    assert_eq!(o.note, Some(OPAQUE));
    assert_eq!(o.presence_reasons, vec![OPAQUE]);
}

// ─── Page 18h: passive alternative, VCS branch, unknown-with-reason ─────

/// An unconditional, non-write-only row on a page, for presence tests.
fn plain_entry(rev: Rev, page: &str) -> FieldEntry<'static> {
    catalog::resolve(
        rev,
        &FieldQuery {
            pattern: "*",
            page: Some(page),
            bank: 0,
            lane: LaneSelection::Unspecified,
        },
    )
    .unwrap()
    .into_iter()
    .find(|e| {
        !e.row.read_effects.contains(&ReadEffect::WriteOnly)
            && matches!(e.row.presence, FieldPresence::Unconditional)
    })
    .unwrap()
}

const VCS_REASON: &str = "VCS overflow use is reported by CDB 4000h-40FFh VCS definitions";

#[test]
fn page18h_passive_alternative_decides_and_vcs_branch_stays_unknown() {
    let e = plain_entry(Rev::CMIS_5_3, "18h");
    // The passive alternative (page 1Ch supported: NADBanksSupported > 0,
    // 01h:175) decides without the VCS operand — even with VCS clear.
    assert_eq!(
        outcome(&e, &view(&[(1, 0, 175, &[0x01])])),
        PresenceOutcome::Advertised
    );
    assert_eq!(
        outcome(&e, &view(&[(1, 0, 175, &[0x01]), (1, 0, 162, &[0x00])])),
        PresenceOutcome::Advertised
    );
    // Alternative false and VCS false: every operand false → not
    // advertised (the VCS-support conjunct is decisive inside the group).
    assert_eq!(
        outcome(&e, &view(&[(1, 0, 175, &[0x00]), (1, 0, 162, &[0x00])])),
        PresenceOutcome::NotAdvertised
    );
    // Alternative false and VCS supported: the result is unknown with the
    // opaque reason — outward unsupported, the reason kept, never
    // advertised, never false.
    assert_eq!(
        outcome(&e, &view(&[(1, 0, 175, &[0x00]), (1, 0, 162, &[0x80])])),
        PresenceOutcome::Unsupported(VCS_REASON)
    );
}

#[test]
fn page18h_staged_planning_stages_only_what_can_change_the_result() {
    let e = plain_entry(Rev::CMIS_5_3, "18h");
    let generation = ModuleGeneration(1);
    let epoch = CacheEpoch(1);
    // Round 1: the alternative's prerequisite (01h:175) is staged first;
    // the VCS operand (01h:162) is not staged while the alternative can
    // still decide the result.
    let round1 = field_read_prerequisites(&[e], &view(&[]), generation, epoch).unwrap();
    assert_eq!(round1.reads.len(), 1);
    assert_eq!(
        (round1.reads[0].range.page, round1.reads[0].range.offset),
        (1, 175)
    );
    // Round 2: alternative supplied false → the VCS operand can still
    // change the result (a VCS-support module may use the overflow pages),
    // so its byte is staged next.
    let snapshot = view(&[(1, 0, 175, &[0x00])]);
    let round2 = field_read_prerequisites(&[e], &snapshot, generation, epoch).unwrap();
    assert_eq!(round2.reads.len(), 1);
    assert_eq!(
        (round2.reads[0].range.page, round2.reads[0].range.offset),
        (1, 162)
    );
    // Round 3: VCS supported → the result is unknown with the opaque
    // reason; nothing more is staged, and never the page-18h bytes.
    let snapshot = view(&[
        (0, 0, 1, &[0x53]),
        (1, 0, 175, &[0x00]),
        (1, 0, 162, &[0x80]),
    ]);
    let round3 = field_read_prerequisites(&[e], &snapshot, generation, epoch).unwrap();
    assert!(round3.reads.is_empty(), "{:?}", round3.reads);
    // The remaining round refuses the entry with the opaque reason; no
    // data bytes are planned.
    let remaining = field_read_remaining(
        openxcvr_core::Family::Cmis,
        e.rev,
        &[e],
        &snapshot,
        generation,
        epoch,
    )
    .unwrap();
    assert_eq!(remaining.reads.len(), 0, "{:?}", remaining.reads);
    assert_eq!(remaining.refusals.len(), 1);
    assert_eq!(
        remaining.refusals[0].reason,
        FieldAdmissionReason::UnsupportedPresence { expr: VCS_REASON }
    );
}

#[test]
fn page18h_capture_bytes_are_not_evidence_and_advertised_route_decodes() {
    let e = plain_entry(Rev::CMIS_5_3, "18h");
    let generation = ModuleGeneration(1);
    let epoch = CacheEpoch(1);
    // A capture holding page-18h bytes is not advertisement evidence:
    // with the result unknown, the bytes never decode.
    let v = view(&[
        (0, 0, 1, &[0x53]),
        (1, 0, 175, &[0x00]),
        (1, 0, 162, &[0x80]),
        (0x18, 0, e.offset as u8, &[0x5a; 8]),
    ]);
    let o = observe_field(&e, &v, generation, epoch, &ObserveOptions::default());
    assert_eq!(o.state, ObservationState::UnsupportedField);
    assert_eq!(o.note, Some(VCS_REASON));
    assert_eq!(o.presence_reasons, vec![VCS_REASON]);
    assert!(o.value.is_none());
    // Not advertised: same bytes, no value either way.
    let v = view(&[
        (0, 0, 1, &[0x53]),
        (1, 0, 175, &[0x00]),
        (1, 0, 162, &[0x00]),
        (0x18, 0, e.offset as u8, &[0x5a; 8]),
    ]);
    let o = observe_field(&e, &v, generation, epoch, &ObserveOptions::default());
    assert_eq!(o.state, ObservationState::NotAdvertised);
    assert!(o.value.is_none());
    // Advertised through the passive alternative: the page is read and
    // decoded (direct route).
    let v = view(&[
        (0, 0, 1, &[0x53]),
        (1, 0, 175, &[0x01]),
        (0x18, 0, e.offset as u8, &[0x5a; 8]),
    ]);
    let o = observe_field(&e, &v, generation, epoch, &ObserveOptions::default());
    assert_eq!(o.state, ObservationState::Valid);
    assert!(o.value.is_some());
}

/// A scripted CMIS module that reverts an unsupported page select to page
/// 00h and returns plausible sentinel bytes — the hardware trap this
/// feature exists for. Returns the (kind, page) requests it saw: kind 1 is
/// a page select, kind 0 a read at the selected page.
fn reverting_module_reads(
    entry: &FieldEntry<'_>,
    advertise: bool,
    ad_offset: u8,
    ad_bit: u8,
) -> (Vec<(u8, u8)>, Vec<FieldObservation>) {
    let generation = ModuleGeneration(1);
    let epoch = CacheEpoch(1);
    let mut snapshot = view(&[(0, 0, 1, &[0x53])]);
    let mut requests = Vec::new();
    let mut selected = 0u8;
    let mut transfer = |range: Range, requests: &mut Vec<(u8, u8)>| {
        if range.page != selected {
            requests.push((1, range.page));
            selected = if range.page == entry.row.page && !advertise {
                0
            } else {
                range.page
            };
        }
        requests.push((0, selected));
        let byte = if selected == 1 && u16::from(range.offset) == u16::from(ad_offset) {
            if advertise {
                1 << ad_bit
            } else {
                0
            }
        } else if selected == entry.row.page {
            0x5a
        } else {
            0x00
        };
        vec![byte; range.len as usize]
    };
    for _ in 0..8 {
        let plan =
            field_read_prerequisites(std::slice::from_ref(entry), &snapshot, generation, epoch)
                .unwrap();
        if plan.reads.is_empty() {
            break;
        }
        for read in plan.reads {
            let data = transfer(read.range, &mut requests);
            snapshot
                .ranges
                .extend(view(&[(read.range.page, 0, read.range.offset, &data)]).ranges);
        }
    }
    let remaining = field_read_remaining(
        openxcvr_core::Family::Cmis,
        entry.rev,
        std::slice::from_ref(entry),
        &snapshot,
        generation,
        epoch,
    )
    .unwrap();
    let mut observations = Vec::new();
    for read in remaining.reads {
        let data = transfer(read.range, &mut requests);
        snapshot
            .ranges
            .extend(view(&[(read.range.page, 0, read.range.offset, &data)]).ranges);
        observations.push(observe_field(
            entry,
            &snapshot,
            generation,
            epoch,
            &ObserveOptions::default(),
        ));
    }
    (requests, observations)
}

#[test]
fn reverting_module_13h_is_never_selected_unless_advertised() {
    // CMIS 5.3 § 8.12: "The module advertises support of Pages 13h and 14h
    // jointly in Bit 01h:142.5."
    let e = plain_entry(Rev::CMIS_5_3, "13h");
    // Advertisement false: no page-13h select is ever issued, no data is
    // planned, and the sentinel bytes a reverting module would return are
    // never decoded.
    let (requests, observations) = reverting_module_reads(&e, false, 142, 5);
    assert!(
        requests.iter().all(|&(_, page)| page != 0x13),
        "{requests:?}"
    );
    assert!(observations.is_empty(), "{observations:?}");
    let snapshot = view(&[(0, 0, 1, &[0x53]), (1, 0, 142, &[0x00])]);
    let o = observe_field(
        &e,
        &snapshot,
        ModuleGeneration(1),
        CacheEpoch(1),
        &ObserveOptions::default(),
    );
    assert_eq!(o.state, ObservationState::NotAdvertised);
    assert!(o.value.is_none());
    // Advertisement true: the page is selected and read (stepped route).
    let (requests, observations) = reverting_module_reads(&e, true, 142, 5);
    assert!(
        requests.contains(&(1, 0x13)) && requests.contains(&(0, 0x13)),
        "{requests:?}"
    );
    assert!(!observations.is_empty());
    assert!(
        observations
            .iter()
            .all(|o| o.state == ObservationState::Valid),
        "{observations:?}"
    );
}

#[test]
fn reverting_module_15h_is_never_selected_unless_advertised() {
    // CMIS 5.3 § 8.14: "The module advertises support of Page 15h in Bit
    // 01h:145.3."
    let e = plain_entry(Rev::CMIS_5_3, "15h");
    let (requests, observations) = reverting_module_reads(&e, false, 145, 3);
    assert!(
        requests.iter().all(|&(_, page)| page != 0x15),
        "{requests:?}"
    );
    assert!(observations.is_empty(), "{observations:?}");
    let (requests, observations) = reverting_module_reads(&e, true, 145, 3);
    assert!(
        requests.contains(&(1, 0x15)) && requests.contains(&(0, 0x15)),
        "{requests:?}"
    );
    assert!(!observations.is_empty());
    assert!(
        observations
            .iter()
            .all(|o| o.state == ObservationState::Valid),
        "{observations:?}"
    );
}

#[test]
fn page19h_condition_spans_revisions_without_silent_false() {
    // Page 19h's advertisement field (01h:162.6, since CMIS 5.2) does not
    // exist at 5.0/5.1: there the page is unsupported with the
    // reference-unavailable expression, never silently false. From 5.2 the
    // condition classifies and evaluates on supplied bytes.
    let e = plain_entry(Rev::CMIS_5_3, "19h");
    let catalog = e.catalog.unwrap();
    for (rev, reference_exists) in [
        (Rev::CMIS_5_0, false),
        (Rev::CMIS_5_1, false),
        (Rev::CMIS_5_2, true),
    ] {
        let page = catalog
            .pages
            .iter()
            .find(|p| {
                p.page == 0x19
                    && p.since.is_none_or(|r| r <= rev)
                    && p.until.is_none_or(|r| rev < r)
            })
            .unwrap();
        let FieldPresence::Any(operands) = &page.presence else {
            panic!("{rev:?}: {:?}", page.presence);
        };
        if reference_exists {
            // From 5.2 the first operand (01h:162.6) classifies and the
            // condition evaluates on supplied bytes.
            assert!(
                matches!(
                    operands[0],
                    FieldPresence::Equals(_) | FieldPresence::Compare { .. }
                ),
                "{rev:?}: {:?}",
                page.presence
            );
        } else {
            // Before 5.2 the advertisement byte does not exist: the
            // operand is visibly unevaluable, never silently false.
            assert!(
                matches!(&operands[0], FieldPresence::Unsupported { expr }
                    if expr.contains(&format!("reference unavailable at {}", rev.as_str()))),
                "{rev:?}: {:?}",
                page.presence
            );
        }
    }
}

// SFF-8472 Rev 12.5a Tables 8-3/8-5: support is not current selection.
fn sfp_entry(name: &str, page: &str) -> FieldEntry<'static> {
    catalog::resolve(
        Rev::SFF8472_12_5,
        &FieldQuery {
            pattern: name,
            page: Some(page),
            bank: 0,
            lane: LaneSelection::Unspecified,
        },
    )
    .unwrap()[0]
}
fn sfp_view(a0: &[u8], page: u8, offset: u8, bytes: &[u8]) -> Snapshot {
    let mut v = view(&[(0, 0, 0, a0)]);
    let mut a2 = view(&[(page, 0, offset, bytes)]);
    a2.ranges[0].range.address = 0x51;
    v.ranges.extend(a2.ranges);
    v
}
struct SfpModule {
    paging: bool,
    options65: u8,
    rpm: bool,
    selected: u8,
    selects: Vec<u8>,
}
impl Transport for SfpModule {
    fn read(
        &mut self,
        address: u8,
        page: u8,
        _: u8,
        offset: u8,
        out: &mut [u8],
    ) -> Result<(), ModuleError> {
        if address == 0xa2 && offset >= 128 && self.selected != page {
            self.selects.push(page);
            self.selected = if self.paging { page } else { 0 };
        }
        for (i, b) in out.iter_mut().enumerate() {
            let o = usize::from(offset) + i;
            *b = if address == 0xa0 {
                match o {
                    0 => 3,
                    64 => u8::from(self.paging) << 4,
                    65 => self.options65,
                    92 => u8::from(self.rpm) << 1,
                    94 => 0x0a,
                    _ => 0,
                }
            } else {
                match o {
                    127 => self.selected,
                    131 if self.selected == 2 => 0x25,
                    _ => 0x5a,
                }
            };
        }
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("no active discovery")
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
}
fn sfp_run(e: &FieldEntry<'_>, module: &mut SfpModule) -> (Snapshot, FieldRemainingPlan) {
    let mut v = view(&[]);
    // Run exactly the prelude/prerequisite/remaining planner requests against
    // a live scripted transport. It would return plausible page00 data if
    // an unsupported upper-page select slipped through.
    let prelude = field_read_prelude(openxcvr_core::Family::Sff8472, e.rev, &[*e]).unwrap();
    let transfer = |r: Range, v: &mut Snapshot, module: &mut SfpModule| {
        let mut bytes = vec![0; r.len as usize];
        module
            .read(
                if r.address == 0x51 { 0xa2 } else { 0xa0 },
                r.page,
                r.bank,
                r.offset,
                &mut bytes,
            )
            .unwrap();
        let mut part = view(&[(r.page, r.bank, r.offset, &bytes)]);
        part.ranges[0].range.address = r.address;
        v.ranges.extend(part.ranges);
    };
    for r in prelude.reads {
        transfer(r.range, &mut v, module);
    }
    for _ in 0..8 {
        let next = field_read_prerequisites(&[*e], &v, v.generation, v.epoch).unwrap();
        if next.reads.is_empty() {
            break;
        }
        for r in next.reads {
            transfer(r.range, &mut v, module);
        }
    }
    let plan = field_read_remaining(
        openxcvr_core::Family::Sff8472,
        e.rev,
        &[*e],
        &v,
        v.generation,
        v.epoch,
    )
    .unwrap();
    for r in &plan.reads {
        transfer(r.range, &mut v, module);
    }
    (v, plan)
}
#[test]
fn sfp_page02_support_is_independent_of_initial_page_select_live_and_capture() {
    let e = sfp_entry("rdt_auto_mode", "page_a2h_02h_tunability_rdt_rpm");
    for (paging, options65, rpm, initial, advertised) in [
        (true, 0x40, false, 0, true),   // tunable with normal power-up selection
        (true, 0x80, false, 0, true),   // RDT alone suffices
        (true, 0, true, 0, true),       // RPM's independent advertisement suffices
        (false, 0x40, false, 2, false), // matching selector is not support
        (true, 0, false, 2, false),
    ] {
        let mut module = SfpModule {
            paging,
            options65,
            rpm,
            selected: initial,
            selects: vec![],
        };
        let (v, plan) = sfp_run(&e, &mut module);
        let observed = observe_field(&e, &v, v.generation, v.epoch, &ObserveOptions::default());
        assert_eq!(
            observed.state,
            if advertised {
                ObservationState::Valid
            } else {
                ObservationState::NotAdvertised
            },
            "{observed:?}"
        );
        assert_eq!(plan.refusals.is_empty(), advertised);
        if advertised {
            assert!(module.selects.contains(&2));
            assert_eq!(
                observed.value,
                Some(openxcvr_core::observation::FieldValue::Raw(0))
            );
        } else {
            assert!(!module.selects.contains(&2));
        }
        if advertised {
            let tuning = sfp_entry(
                "sff8690_channel_tuning_controls",
                "page_a2h_02h_tunability_rdt_rpm",
            );
            let (data, plan) = sfp_run(&tuning, &mut module);
            assert!(plan.refusals.is_empty());
            let bytes = supplied_bytes(&data, tuning.range(), data.generation, data.epoch).unwrap();
            let mut window = [0; 256];
            window[144..172].copy_from_slice(&bytes);
            let decoded =
                openxcvr_sff8472::generated::v12_5::PageA2h02hTunabilityRdtRpm::decode(&window);
            assert_eq!(decoded.sff8690_channel_tuning_controls, [0x5a; 28]);
        }
        let mut a0 = vec![0; 96];
        a0[64] = u8::from(paging) << 4;
        a0[65] = options65;
        a0[92] = u8::from(rpm) << 1;
        a0[94] = 0x0a;
        let capture = sfp_view(&a0, 2, 130, &[0x5a]);
        assert_eq!(
            observe_field(
                &e,
                &capture,
                capture.generation,
                capture.epoch,
                &ObserveOptions::default()
            )
            .state,
            observed.state
        );
    }
    // RPM didn't have passive A0h92.1 evidence before 12.5. Its absence
    // is unknown, never a false RPM advertisement; true RDT still wins OR.
    let old = catalog::resolve(
        Rev::SFF8472_12_4,
        &FieldQuery {
            pattern: "rdt_value",
            page: Some("page_a2h_02h_tunability_rdt_rpm"),
            bank: 0,
            lane: LaneSelection::Unspecified,
        },
    )
    .unwrap()[0];
    for (ad,expected) in [(0x80,PresenceOutcome::Advertised),(0,PresenceOutcome::Unsupported("page_a0h_base_memory.remote_performance_monitoring_supported (reference unavailable at 12.4)"))] {
        let mut a0=vec![0;96]; a0[64]=0x10; a0[65]=ad; a0[94]=9;
        assert_eq!(outcome(&old,&sfp_view(&a0,2,131,&[1])),expected);
    }
}
#[test]
fn sfp_page01_needs_paging_and_page03_needs_active_discovery() {
    let p1 = sfp_entry("user_eeprom", "page_a2h_01h_user_eeprom");
    let p3 = sfp_entry("format_id", "page_a2h_03h_high_accuracy_timing");
    for paging in [false, true] {
        for additional in [false, true] {
            let mut a0 = vec![0; 96];
            a0[64] = u8::from(paging) << 4;
            a0[65] = u8::from(additional);
            a0[94] = 0x0a;
            let v = sfp_view(&a0, 3, 128, &[0xca, 0x1b]);
            assert_eq!(
                outcome(&p1, &v),
                if paging {
                    PresenceOutcome::Advertised
                } else {
                    PresenceOutcome::NotAdvertised
                }
            );
            let observed =
                observe_field(&p3, &v, v.generation, v.epoch, &ObserveOptions::default());
            assert_eq!(
                observed.state,
                if paging && additional {
                    ObservationState::UnsupportedField
                } else {
                    ObservationState::NotAdvertised
                }
            );
            if paging && additional {
                assert!(observed
                    .presence_reasons
                    .iter()
                    .any(|r| r.contains("additional pages are discovered by writing Page Select")));
            }
            let mut module = SfpModule {
                paging,
                options65: u8::from(additional),
                rpm: false,
                selected: 0,
                selects: vec![],
            };
            let (_, plan) = sfp_run(&p3, &mut module);
            assert_eq!(plan.refusals.len(), 1);
            assert!(!module.selects.contains(&3));
            let (_, plan) = sfp_run(&p1, &mut module);
            assert_eq!(plan.refusals.is_empty(), paging);
            assert_eq!(module.selects.contains(&1), paging);
        }
    }
    assert!(catalog::resolve(
        Rev::SFF8472_12_4,
        &FieldQuery {
            pattern: "*",
            page: Some("page_a2h_03h_high_accuracy_timing"),
            bank: 0,
            lane: LaneSelection::Unspecified
        }
    )
    .is_err());
}
#[test]
fn sfp_ddm_false_preserves_user_eeprom_and_independently_advertised_status() {
    let ee = sfp_entry("user_eeprom", "page_a2h_00h_user_eeprom");
    let temp = sfp_entry("temperature", "page_a2h_diagnostics_base");
    let status = sfp_entry("tx_fault_state", "page_a2h_diagnostics_base");
    for own in [false, true] {
        let mut a0 = vec![0; 96];
        a0[93] = u8::from(own) << 5;
        a0[94] = 0x0a; // DDM clear
        let mut data = [0x5a; 256];
        data[110] = 4;
        let v = sfp_view(&a0, 0, 0, &data);
        assert_eq!(outcome(&ee, &v), PresenceOutcome::Advertised);
        let plan = field_read_remaining(
            openxcvr_core::Family::Sff8472,
            ee.rev,
            &[ee],
            &v,
            v.generation,
            v.epoch,
        )
        .unwrap();
        assert!(plan.refusals.is_empty());
        assert!(plan.reads.iter().any(|r| r.range == ee.range()));
        let decoded =
            openxcvr_sff8472::generated::page_a2h_00h_user_eeprom::PageA2h00hUserEeprom::decode(
                &data,
            );
        assert_eq!(decoded.user_eeprom, [0x5a; 120]);
        assert_eq!(
            observe_field(&temp, &v, v.generation, v.epoch, &ObserveOptions::default()).state,
            ObservationState::NotAdvertised
        );
        assert_eq!(
            observe_field(
                &status,
                &v,
                v.generation,
                v.epoch,
                &ObserveOptions::default()
            )
            .state,
            if own {
                ObservationState::Valid
            } else {
                ObservationState::NotAdvertised
            }
        );
        assert_eq!(
            outcome(
                &sfp_entry(
                    "enhanced_controls_advertisement",
                    "page_a2h_diagnostics_base"
                ),
                &v
            ),
            PresenceOutcome::Advertised
        );
    }
}
#[test]
fn bank_code_10b_is_reserved_at_cmis30_but_advertised_from40() {
    for (rev, byte, advertised) in [(Rev::CMIS_3_0, 0x30, false), (Rev::CMIS_4_0, 0x40, true)] {
        for bank in 0..=3 {
            let e = entry(rev, "11h", bank);
            let v = view(&[(0, 0, 1, &[byte]), (1, 0, 142, &[2])]);
            assert_eq!(
                outcome(&e, &v),
                if bank == 0 || advertised {
                    PresenceOutcome::Advertised
                } else {
                    PresenceOutcome::NotAdvertised
                }
            );
            let prerequisites = field_read_prerequisites(&[e], &v, v.generation, v.epoch).unwrap();
            assert!(prerequisites.reads.is_empty());
            let plan = field_read_remaining(
                openxcvr_core::Family::Cmis,
                rev,
                &[e],
                &v,
                v.generation,
                v.epoch,
            )
            .unwrap();
            if bank > 0 && !advertised {
                assert!(plan.reads.iter().all(|r| r.range.bank == 0)); // no bank-select request
                assert_eq!(plan.refusals[0].reason, FieldAdmissionReason::NotAdvertised);
            } else {
                assert!(plan.refusals.is_empty());
                assert!(plan
                    .reads
                    .iter()
                    .any(|r| r.range.bank == bank && r.range.page == 0x11));
            }
        }
    }
}
