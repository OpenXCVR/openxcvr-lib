use super::*;
use openxcvr_core::Family;
use std::collections::VecDeque;

use openxcvr_core::transport::{Transport, I2C_ADDR_MODULE};

use crate::operation::tests::{assert_same_trace, Transfer};

// ── Generated-enum dedup + revision-aware planning ──

#[test]
fn dpsm_driver_and_plan_have_identical_trace() {
    assert_same_trace(
        || {
            let mut fake = MockTransport::new();
            fake.poll_sequence
                .extend([[0x70, 0, 0, 0], [0x40, 0, 0, 0]]);
            fake
        },
        |fake| Dpsm::activate_for_rev(fake, Rev::CMIS_3_0, 1, false, false, 2),
        Dpsm::plan_activate_for_rev(Rev::CMIS_3_0, 1, false, false, 2).unwrap(),
        DpsmPlan::action,
        DpsmPlan::step,
        (
            DpState::Activated,
            &[
                Transfer::write(0x10, 0, 143, &[0x02]),
                Transfer::read(0x11, 0, 128, &[0x70, 0, 0, 0]),
                Transfer::read(0x11, 0, 128, &[0x40, 0, 0, 0]),
            ],
        ),
    );
}

#[test]
fn dpsm_deactivate_matches_base_wire_trace() {
    assert_same_trace(
        || {
            let mut fake = MockTransport::new();
            fake.page_10h_control[0][128] = 0x81;
            fake.poll_sequence
                .extend([[0, 0x30, 0, 0], [0, 0x10, 0, 0]]);
            fake
        },
        // The legacy driver reports unit only once Deactivated is reached.
        |fake| Dpsm::deactivate(fake, 3, 2).map(|()| DpState::Deactivated),
        Dpsm::plan_deactivate_for_rev(Rev::CMIS_5_3, 3, 2).unwrap(),
        DpsmPlan::action,
        DpsmPlan::step,
        (
            DpState::Deactivated,
            &[
                Transfer::read(0x10, 0, 128, &[0x81]),
                Transfer::write(0x10, 0, 128, &[0x89]),
                Transfer::read(0x11, 0, 128, &[0, 0x30, 0, 0]),
                Transfer::read(0x11, 0, 128, &[0, 0x10, 0, 0]),
            ],
        ),
    );
}

#[test]
fn dpsm_terminal_wait_matches_base_wire_trace() {
    assert_same_trace(
        || {
            let mut fake = MockTransport::new();
            fake.poll_sequence
                .extend([[0, 0, 0x02, 0], [0, 0, 0x07, 0]]);
            fake
        },
        |fake| Dpsm::wait_for_terminal(fake, Rev::CMIS_5_3, 4, false, true, 2),
        Dpsm::plan_wait_for_terminal(Rev::CMIS_5_3, 4, false, true, 2).unwrap(),
        DpsmPlan::action,
        DpsmPlan::step,
        (
            DpState::Initialized,
            &[
                Transfer::read(0x11, 0, 128, &[0, 0, 0x02, 0]),
                Transfer::read(0x11, 0, 128, &[0, 0, 0x07, 0]),
            ],
        ),
    );
}

#[test]
fn dpstate_conversions_are_lossless_on_raw_values() {
    for raw in 0u8..=255 {
        let adapter = DpState::Unknown(raw);
        assert_eq!(
            DpState::from(CmisDataPathState::from(adapter)),
            adapter,
            "raw {raw} must round-trip losslessly"
        );
    }
    // Every named variant round-trips in both directions.
    let pairs = [
        (DpState::Deactivated, CmisDataPathState::DpDeactivated),
        (DpState::Init, CmisDataPathState::DpInit),
        (DpState::Deinit, CmisDataPathState::DpDeinit),
        (DpState::Activated, CmisDataPathState::DpActivated),
        (DpState::TxTurnOn, CmisDataPathState::DpTxTurnOn),
        (DpState::TxTurnOff, CmisDataPathState::DpTxTurnOff),
        (DpState::Initialized, CmisDataPathState::DpInitialized),
    ];
    for (adapter, generated) in pairs {
        assert_eq!(CmisDataPathState::from(adapter), generated);
        assert_eq!(DpState::from(generated), adapter);
    }
    // The schema-named reserved raw 0 is value-preserving both ways.
    assert_eq!(
        DpState::from(CmisDataPathState::Reserved0),
        DpState::Unknown(0)
    );
    assert_eq!(
        CmisDataPathState::from(DpState::Unknown(0)),
        CmisDataPathState::Reserved0
    );
}

#[test]
fn dpsm_plan_transition_follows_generated_edges() {
    // Deactivated -> Activated goes through the generated graph
    // (Deactivated -> Init -> Initialized -> TxTurnOn -> Activated).
    let plan =
        Dpsm::plan_transition_for_rev(Rev::CMIS_5_3, DpState::Deactivated, DpState::Activated)
            .expect("a path must exist at 5.3");
    assert!(!plan.is_empty());
    assert_eq!(plan[0].from, CmisDataPathState::DpDeactivated);
    assert_eq!(plan.last().unwrap().to, CmisDataPathState::DpActivated);
    // Consecutive edges connect.
    for pair in plan.windows(2) {
        assert_eq!(pair[0].to, pair[1].from);
    }
    // Already there: no transitions.
    let plan = Dpsm::plan_transition_for_rev(Rev::CMIS_5_3, DpState::Init, DpState::Init)
        .expect("current == target is the empty plan");
    assert!(plan.is_empty());
}

#[test]
fn dpsm_plan_transition_fails_closed_on_unsupported_rev() {
    let rev = Rev {
        family: openxcvr_core::Family::Cmis,
        major: 5,
        minor: 5,
    };
    assert!(matches!(
        Dpsm::plan_transition_for_rev(rev, DpState::Deactivated, DpState::Activated),
        Err(DpsmError::UnsupportedRevision(_))
    ));
    // Foreign families never borrow a CMIS table either.
    let sff = Rev {
        family: openxcvr_core::Family::Sff8636,
        major: 2,
        minor: 12,
    };
    assert!(matches!(
        Dpsm::plan_transition_for_rev(sff, DpState::Deactivated, DpState::Activated),
        Err(DpsmError::UnsupportedRevision(_))
    ));
}

#[test]
fn dpsm_plan_transition_is_revision_aware() {
    // TxTurnOn/Initialized exist since 4.0 in the schema, so a 3.0
    // table cannot reach them and the 3.0 graph is the four-state one.
    let unreachable =
        Dpsm::plan_transition_for_rev(Rev::CMIS_3_0, DpState::Deactivated, DpState::Initialized);
    assert!(
        matches!(unreachable, Err(DpsmError::UnreachableTransition { .. })),
        "3.0 has no Initialized state to reach: {unreachable:?}"
    );
    use CmisDataPathState::{
        DpActivated, DpDeactivated, DpDeinit, DpInit, DpInitialized, DpTxTurnOn,
    };

    let steps = |rev, from, to| {
        Dpsm::plan_transition_for_rev(rev, from, to)
            .expect("revision-specific path")
            .iter()
            .map(|edge| (edge.from, edge.to))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        steps(Rev::CMIS_3_0, DpState::Deactivated, DpState::Activated),
        [(DpDeactivated, DpInit), (DpInit, DpActivated)]
    );
    assert_eq!(
        steps(Rev::CMIS_3_0, DpState::Activated, DpState::Deactivated),
        [(DpActivated, DpDeinit), (DpDeinit, DpDeactivated)]
    );
    for &rev in Rev::known_for(openxcvr_core::Family::Cmis) {
        if rev < Rev::CMIS_4_0 {
            continue;
        }
        assert_eq!(
            steps(rev, DpState::Deactivated, DpState::Activated),
            [
                (DpDeactivated, DpInit),
                (DpInit, DpInitialized),
                (DpInitialized, DpTxTurnOn),
                (DpTxTurnOn, DpActivated)
            ]
        );
    }
}

struct MockTransport {
    page_11h_banks: [[u8; 256]; 2],
    page_10h_control: [[u8; 256]; 2],
    page_10h_writes: Vec<(u8, u8, Vec<u8>)>,
    poll_sequence: VecDeque<[u8; 4]>,
    state_reads: usize,
}

impl MockTransport {
    fn new() -> Self {
        Self {
            page_11h_banks: [[0u8; 256]; 2],
            page_10h_control: [[0u8; 256]; 2],
            page_10h_writes: Vec::new(),
            poll_sequence: VecDeque::new(),
            state_reads: 0,
        }
    }
}

impl Transport for MockTransport {
    fn read(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert_eq!(slave_addr, I2C_ADDR_MODULE);
        match (page, offset, buf.len()) {
            (DPSM_STATE_PAGE, DPSM_STATE_OFFSET, 4) => {
                self.state_reads += 1;
                if let Some(next) = self.poll_sequence.pop_front() {
                    buf.copy_from_slice(&next);
                } else {
                    let start = offset as usize;
                    buf.copy_from_slice(
                        &self.page_11h_banks[bank as usize][start..start + buf.len()],
                    );
                }
            }
            (DPSM_CONTROL_PAGE, DPSM_DEACTIVATE_OFFSET, 1) => {
                buf[0] = self.page_10h_control[bank as usize][offset as usize];
            }
            _ => panic!(
                "unexpected read page={page:#x} offset={offset} len={}",
                buf.len()
            ),
        }
        Ok(())
    }

    fn write(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> Result<(), ModuleError> {
        assert_eq!(slave_addr, I2C_ADDR_MODULE);
        assert_eq!(page, DPSM_CONTROL_PAGE);
        self.page_10h_writes.push((bank, offset, data.to_vec()));
        Ok(())
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
}

impl CmisTransport for MockTransport {}

#[test]
fn test_current_state_nibbles() {
    let mut transport = MockTransport::new();
    transport.page_11h_banks[0][128] = 0x43;

    assert_eq!(
        Dpsm::current_state(&mut transport, 0).unwrap(),
        DpState::Deinit
    );
    assert_eq!(
        Dpsm::current_state(&mut transport, 1).unwrap(),
        DpState::Activated
    );
}

#[test]
fn test_wait_for_activated() {
    let mut transport = MockTransport::new();
    transport.poll_sequence.push_back([0x22, 0, 0, 0]);
    transport.poll_sequence.push_back([0x22, 0, 0, 0]);
    transport.poll_sequence.push_back([0x44, 0, 0, 0]);

    assert!(Dpsm::wait_for(&mut transport, 0, DpState::Activated, 3).is_ok());
}

#[test]
fn test_activate_writes_requested_lane_mask() {
    let mut transport = MockTransport::new();
    // dp 7 is in-bank lane 8 of bank 0: bit 7 of byte 143; its state
    // nibble is the high nibble of the 4th state byte (Page 11h:131).
    transport.poll_sequence.push_back([0, 0, 0, 0x70]);
    Dpsm::activate(&mut transport, 7, 1).unwrap();
    assert_eq!(transport.page_10h_writes, vec![(0, 143, vec![0x80])]);
}

#[test]
fn test_deactivate_preserves_other_lane_bits() {
    let mut transport = MockTransport::new();
    // dp 6 is in-bank lane 7 of bank 0: bit 6 of the DPDeinitLane byte;
    // a lane-1 deinit request already pending must survive the RMW.
    transport.page_10h_control[0][128] = 0x01;
    transport.poll_sequence.push_back([0, 0, 0, 0x01]);
    Dpsm::deactivate(&mut transport, 6, 1).unwrap();
    assert_eq!(transport.page_10h_writes, vec![(0, 128, vec![0x41])]);
}

#[test]
fn test_invalid_dp_id() {
    let mut transport = MockTransport::new();

    assert!(matches!(
        Dpsm::current_state(&mut transport, 8),
        Err(DpsmError::InvalidDpId(8))
    ));
    assert!(matches!(
        Dpsm::current_state(&mut transport, 9),
        Err(DpsmError::InvalidDpId(9))
    ));
    assert!(matches!(
        Dpsm::current_state(&mut transport, 255),
        Err(DpsmError::InvalidDpId(255))
    ));
    assert!(matches!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 8),
        Err(DpsmError::InvalidDpId(8))
    ));
    assert!(matches!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 9),
        Err(DpsmError::InvalidDpId(9))
    ));
    assert!(matches!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 255),
        Err(DpsmError::InvalidDpId(255))
    ));
    assert!(matches!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_4_0, 8),
        Err(DpsmError::InvalidDpId(8))
    ));
    assert!(matches!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_4_0, 9),
        Err(DpsmError::InvalidDpId(9))
    ));
    assert!(matches!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_4_0, 255),
        Err(DpsmError::InvalidDpId(255))
    ));
}

#[test]
fn test_timeout() {
    let mut transport = MockTransport::new();
    transport.poll_sequence.push_back([0x22, 0, 0, 0]);
    transport.poll_sequence.push_back([0x22, 0, 0, 0]);
    transport.poll_sequence.push_back([0x22, 0, 0, 0]);

    assert!(matches!(
        Dpsm::wait_for(&mut transport, 0, DpState::Activated, 3),
        Err(DpsmError::Timeout)
    ));
}

#[test]
fn test_read_raw_nibble() {
    let mut transport = MockTransport::new();
    transport.page_11h_banks[0][128] = 0x43;
    // dp0 = low nibble, dp1 = high nibble — raw, no DpState decode.
    assert_eq!(Dpsm::read_raw_nibble(&mut transport, 0).unwrap(), 0x3);
    assert_eq!(Dpsm::read_raw_nibble(&mut transport, 1).unwrap(), 0x4);
}

#[test]
fn test_project_v3_to_canonical() {
    // CMIS 3.0 encodings 1h..=4h are identical to CMIS 4.0+; there is no 3->4 remap.
    assert_eq!(project_v3_to_canonical(0x0), 0x0);
    assert_eq!(project_v3_to_canonical(0x1), 0x1);
    assert_eq!(project_v3_to_canonical(0x2), 0x2);
    assert_eq!(project_v3_to_canonical(0x3), 0x3);
    assert_eq!(project_v3_to_canonical(0x4), 0x4);
    assert_eq!(project_v3_to_canonical(0x5), 0x5);
}

#[test]
fn test_state_for_rev_v3_deinit_and_activated() {
    let mut transport = MockTransport::new();
    // CMIS 3.0 Table 66: raw 0x3 = DPDeinit; raw 0x4 = DPActivated.
    transport.page_11h_banks[0][128] = 0x43;
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 0).unwrap(),
        DpState::Deinit
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 1).unwrap(),
        DpState::Activated
    );
}

#[test]
fn test_exhaustive_nibbles_cmis_3_0() {
    // CMIS 3.0 Table 66: 0 reserved; 1 Deactivated; 2 Init; 3 Deinit; 4 Activated; 5-F reserved.
    for raw in 0x0..=0xFu8 {
        let state = DpState::from_nibble_for_rev(raw, Rev::CMIS_3_0);
        match raw {
            0x1 => assert_eq!(state, DpState::Deactivated),
            0x2 => assert_eq!(state, DpState::Init),
            0x3 => assert_eq!(state, DpState::Deinit),
            0x4 => assert_eq!(state, DpState::Activated),
            reserved => assert_eq!(state, DpState::Unknown(reserved)),
        }
        assert_eq!(state, DpState::from_nibble_v3(raw));
    }
}

#[test]
fn test_exhaustive_nibbles_cmis_4_0() {
    // CMIS 4.0 Table 8-58: 0 reserved; 1 Deactivated; 2 Init; 3 Deinit; 4 Activated;
    // 5 TxTurnOn; 6 TxTurnOff; 7 Initialized; 8-F reserved.
    for raw in 0x0..=0xFu8 {
        let state = DpState::from_nibble_for_rev(raw, Rev::CMIS_4_0);
        match raw {
            0x1 => assert_eq!(state, DpState::Deactivated),
            0x2 => assert_eq!(state, DpState::Init),
            0x3 => assert_eq!(state, DpState::Deinit),
            0x4 => assert_eq!(state, DpState::Activated),
            0x5 => assert_eq!(state, DpState::TxTurnOn),
            0x6 => assert_eq!(state, DpState::TxTurnOff),
            0x7 => assert_eq!(state, DpState::Initialized),
            reserved => assert_eq!(state, DpState::Unknown(reserved)),
        }
        assert_eq!(state, DpState::from_nibble(raw));
    }
}

#[test]
fn test_nonzero_mock_page_11h_state_for_rev() {
    let mut transport = MockTransport::new();
    // Page 11h:128..132 nonzero state register bytes:
    // Byte 128 (0x43): dp0 low nibble = 3 (Deinit), dp1 high nibble = 4 (Activated)
    // Byte 129 (0x15): dp2 low nibble = 5 (3.0: Unknown(5), 4.0: TxTurnOn), dp3 high nibble = 1 (Deactivated)
    // Byte 130 (0x76): dp4 low nibble = 6 (3.0: Unknown(6), 4.0: TxTurnOff), dp5 high nibble = 7 (3.0: Unknown(7), 4.0: Initialized)
    // Byte 131 (0xA2): dp6 low nibble = 2 (Init), dp7 high nibble = 0xA (Unknown(10) in both)
    transport.page_11h_banks[0][128] = 0x43;
    transport.page_11h_banks[0][129] = 0x15;
    transport.page_11h_banks[0][130] = 0x76;
    transport.page_11h_banks[0][131] = 0xA2;

    // In CMIS 3.0:
    // 3 maps to Deinit, 4 maps to Activated, 5 maps to Unknown(5).
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 0).unwrap(),
        DpState::Deinit
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 1).unwrap(),
        DpState::Activated
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 2).unwrap(),
        DpState::Unknown(5)
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 3).unwrap(),
        DpState::Deactivated
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 4).unwrap(),
        DpState::Unknown(6)
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 5).unwrap(),
        DpState::Unknown(7)
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 6).unwrap(),
        DpState::Init
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 7).unwrap(),
        DpState::Unknown(0xA)
    );

    // In CMIS 4.0:
    // 3 maps to Deinit, 4 maps to Activated, 5 maps to TxTurnOn.
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_4_0, 0).unwrap(),
        DpState::Deinit
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_4_0, 1).unwrap(),
        DpState::Activated
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_4_0, 2).unwrap(),
        DpState::TxTurnOn
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_4_0, 3).unwrap(),
        DpState::Deactivated
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_4_0, 4).unwrap(),
        DpState::TxTurnOff
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_4_0, 5).unwrap(),
        DpState::Initialized
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_4_0, 6).unwrap(),
        DpState::Init
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_4_0, 7).unwrap(),
        DpState::Unknown(0xA)
    );
}

#[test]
fn test_state_for_rev_v4_no_projection() {
    let mut transport = MockTransport::new();
    // 4.0 raw 0x3 = DPDeinit; 4.0+ takes the raw nibble with no projection.
    transport.page_11h_banks[0][128] = 0x03;
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_4_0, 0).unwrap(),
        DpState::Deinit
    );
}

#[test]
fn test_state_for_rev_direct_map_both_revs() {
    let mut transport = MockTransport::new();
    // raw 0x2 = Init in both encodings (no remap).
    transport.page_11h_banks[0][128] = 0x02;
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 0).unwrap(),
        DpState::Init
    );
    assert_eq!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_5_3, 0).unwrap(),
        DpState::Init
    );
}

/// The qualified conversion refuses every non-catalog revision context
/// without raw aliasing: a foreign family, an unpackable component
/// (major/minor > 15), and the 3.1/4.1/5.5 neighbors all preserve
/// `Unknown(raw)` — including out-of-nibble raw `0x10 → Unknown(16)` —
/// rather than borrowing the pre-4.0 or latest tables.
#[test]
fn qualified_state_rejects_invalid_context_without_raw_aliasing() {
    let invalid_contexts = [
        // Foreign families: the family discriminant sorts outside CMIS.
        Rev {
            family: Family::Sff8472,
            major: 3,
            minor: 0,
        },
        Rev {
            family: Family::Sff8636,
            major: 5,
            minor: 3,
        },
        Rev {
            family: Family::CCmis,
            major: 5,
            minor: 3,
        },
        Rev {
            family: Family::Elsfp,
            major: 4,
            minor: 0,
        },
        // CMIS family, but a component that cannot BCD-pack into a
        // MajorRevision byte.
        Rev {
            family: Family::Cmis,
            major: 19,
            minor: 0,
        },
        Rev {
            family: Family::Cmis,
            major: 3,
            minor: 16,
        },
        // CMIS family, packable, but outside the six catalog revisions.
        Rev {
            family: Family::Cmis,
            major: 3,
            minor: 1,
        },
        Rev {
            family: Family::Cmis,
            major: 4,
            minor: 1,
        },
        Rev {
            family: Family::Cmis,
            major: 5,
            minor: 5,
        },
    ];
    for rev in invalid_contexts {
        for raw in 0..=0x11u8 {
            assert_eq!(
                DpState::from_nibble_for_rev(raw, rev),
                DpState::Unknown(raw),
                "raw {raw:#04x} must stay Unknown(raw) at non-catalog context {rev:?} \
                 — no aliasing through the pre-4.0/latest tables, no masking"
            );
        }
    }
    // Explicitly: out-of-nibble raw 0x10 stays lossless Unknown(16).
    assert_eq!(
        DpState::from_nibble_for_rev(0x10, Rev::CMIS_3_0),
        DpState::Unknown(16)
    );
}

/// 96-case semantic/display agreement across the six catalog revisions:
/// the qualified semantic conversion (`from_nibble_for_rev`) against
/// independent literal semantic expectations and the schema-owned
/// generated display projection (`CmisDataPathState::for_revision`).
/// Raw 0 is semantic `Unknown(0)` but displays `Reserved0`; named raws
/// 1..=7 agree only where that revision's table names them (3.0: 1-4;
/// 4.0+: 1-7); every other raw is `Unknown(raw)` with no display name.
#[test]
fn qualified_semantics_agree_with_generated_display_projection() {
    // Independent semantic expectations transcribed from the spec
    // tables (3.0 Table 66; 4.0+ Table 8-58/8-84).
    let semantic_v3_0: [Option<DpState>; 16] = [
        None,
        Some(DpState::Deactivated),
        Some(DpState::Init),
        Some(DpState::Deinit),
        Some(DpState::Activated),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    ];
    let semantic_v4_0_plus: [Option<DpState>; 16] = [
        None,
        Some(DpState::Deactivated),
        Some(DpState::Init),
        Some(DpState::Deinit),
        Some(DpState::Activated),
        Some(DpState::TxTurnOn),
        Some(DpState::TxTurnOff),
        Some(DpState::Initialized),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    ];
    // Canonical display strings for the named semantic variants —
    // literals, not derived from the enum under test.
    let display_of = |state: &DpState| -> &'static str {
        match state {
            DpState::Deactivated => "DpDeactivated",
            DpState::Init => "DpInit",
            DpState::Deinit => "DpDeinit",
            DpState::Activated => "DpActivated",
            DpState::TxTurnOn => "DpTxTurnOn",
            DpState::TxTurnOff => "DpTxTurnOff",
            DpState::Initialized => "DpInitialized",
            DpState::Unknown(_) => unreachable!("named expectation"),
        }
    };
    let catalog = [
        (Rev::CMIS_3_0, 0x30u8),
        (Rev::CMIS_4_0, 0x40),
        (Rev::CMIS_5_0, 0x50),
        (Rev::CMIS_5_1, 0x51),
        (Rev::CMIS_5_2, 0x52),
        (Rev::CMIS_5_3, 0x53),
    ];
    let mut cases = 0usize;
    for (rev, byte) in catalog {
        let project = crate::generated::CmisDataPathState::for_revision(byte)
            .unwrap_or_else(|| panic!("catalog byte {byte:#04x} must be bound"));
        let expected = if rev == Rev::CMIS_3_0 {
            &semantic_v3_0
        } else {
            &semantic_v4_0_plus
        };
        for raw in 0..=15u8 {
            let semantic = DpState::from_nibble_for_rev(raw, rev);
            match expected[raw as usize] {
                Some(named) => {
                    assert_eq!(semantic, named, "{rev:?} raw {raw:#04x} semantic");
                    assert_eq!(
                        project(raw),
                        Some(display_of(&named)),
                        "{rev:?} raw {raw:#04x} display must agree with the named semantic"
                    );
                }
                None => {
                    assert_eq!(
                        semantic,
                        DpState::Unknown(raw),
                        "{rev:?} raw {raw:#04x} must be Unknown(raw)"
                    );
                    if raw == 0 {
                        // Semantic Unknown(0) but display "Reserved0".
                        assert_eq!(project(raw), Some("Reserved0"));
                    } else {
                        assert_eq!(
                            project(raw),
                            None,
                            "{rev:?} raw {raw:#04x} must have no display name"
                        );
                    }
                }
            }
            cases += 1;
        }
    }
    assert_eq!(cases, 96, "six catalog revisions × sixteen raws");
}

/// Fail-closed contract on non-catalog revision contexts (review
/// blocker 3): `state_for_rev` refuses the 3.1/4.1/5.5 neighbors, a
/// foreign family and an unpackable component with
/// `UnsupportedRevision` BEFORE any transport I/O — zero Page 11h
/// reads, zero writes. The sibling `wait_for_terminal` gate and this
/// one share `validate_catalog_cmis_rev`, so they cannot disagree.
#[test]
fn state_for_rev_refuses_non_catalog_contexts_before_any_io() {
    let refused = [
        Rev {
            family: Family::Cmis,
            major: 3,
            minor: 1,
        },
        Rev {
            family: Family::Cmis,
            major: 4,
            minor: 1,
        },
        Rev {
            family: Family::Cmis,
            major: 5,
            minor: 5,
        },
        Rev {
            family: Family::Sff8472,
            major: 3,
            minor: 0,
        },
        Rev {
            family: Family::Cmis,
            major: 19,
            minor: 0,
        },
    ];
    for rev in refused {
        let mut transport = MockTransport::new();
        assert!(
            matches!(
                Dpsm::state_for_rev(&mut transport, rev, 0),
                Err(DpsmError::UnsupportedRevision(rejected)) if rejected == rev
            ),
            "{rev:?}"
        );
        assert_eq!(
            transport.state_reads, 0,
            "{rev:?}: no read before validation"
        );
        assert!(
            transport.page_10h_writes.is_empty(),
            "{rev:?}: state_for_rev never writes"
        );
    }
    // Invalid dp_id keeps its typed error on a catalog revision.
    let mut transport = MockTransport::new();
    assert!(matches!(
        Dpsm::state_for_rev(&mut transport, Rev::CMIS_3_0, 8),
        Err(DpsmError::InvalidDpId(8))
    ));
}

// ── revision-qualified, Tx-off-aware terminal waits (Issue #1 Ask 2) ─────

/// CMIS 4.0, Tx disabled: `DPInitialized` (raw 0x7) is a steady state
/// while `DPDeactivateS` stays TRUE (4.0 § 6.3.2.4), so the first poll
/// that reports 0x7 settles the wait — one 4-byte Page 11h read, no
/// writes.
#[test]
fn wait_for_terminal_4_0_tx_disabled_accepts_initialized_first_poll() {
    let mut transport = MockTransport::new();
    // dp0 = low nibble of byte 128 = 0x7 (Initialized).
    transport.poll_sequence.push_back([0x77, 0, 0, 0]);
    assert_eq!(
        Dpsm::wait_for_terminal(&mut transport, Rev::CMIS_4_0, 0, true, false, 3).unwrap(),
        DpState::Initialized
    );
    assert_eq!(
        transport.state_reads, 1,
        "Tx-off Initialized settles on the first poll"
    );
    assert!(
        transport.page_10h_writes.is_empty(),
        "wait_for_terminal never writes"
    );
}

/// CMIS 4.0, Tx enabled: 0x7 is a transient on the way to
/// `DPActivated`, so the wait must poll past two Initialized reports
/// and settle only on 0x4 — the exact symptom the old
/// `activate`-waits-for-Initialized loop cannot express for Tx-on.
#[test]
fn wait_for_terminal_4_0_tx_enabled_polls_past_initialized_to_activated() {
    let mut transport = MockTransport::new();
    transport.poll_sequence.push_back([0x77, 0, 0, 0]);
    transport.poll_sequence.push_back([0x77, 0, 0, 0]);
    transport.poll_sequence.push_back([0x44, 0, 0, 0]);
    assert_eq!(
        Dpsm::wait_for_terminal(&mut transport, Rev::CMIS_4_0, 0, false, false, 5).unwrap(),
        DpState::Activated
    );
    assert_eq!(
        transport.state_reads, 3,
        "Tx-on must keep polling while the DP reports Initialized"
    );
    assert!(transport.page_10h_writes.is_empty());
}

/// CMIS 3.0, Tx disabled: the 3.0 machine (Figure 9 / Table 8) has no
/// Tx-off parking state — raw 0x7 is reserved (`Unknown(7)`) and never
/// terminal, so the wait polls through it to 0x4 (`Activated`), the
/// sole steady terminal state in 3.0.
#[test]
fn wait_for_terminal_3_0_tx_disabled_still_requires_activated() {
    let mut transport = MockTransport::new();
    transport.poll_sequence.push_back([0x77, 0, 0, 0]);
    transport.poll_sequence.push_back([0x44, 0, 0, 0]);
    assert_eq!(
        Dpsm::wait_for_terminal(&mut transport, Rev::CMIS_3_0, 0, true, false, 4).unwrap(),
        DpState::Activated
    );
    assert_eq!(transport.state_reads, 2);
    assert!(transport.page_10h_writes.is_empty());
}

/// CMIS 5.3, Tx enabled, `DPInitPendingLane` set (Page 11h:235, since
/// 5.0): the deferred-provisioning operational acceptance policy
/// (kmod `cmis_dpsm.h` parity) accepts `DPInitialized` here — the 5.x
/// equations themselves would cycle the Data Path, not park it.
#[test]
fn wait_for_terminal_5_3_dp_init_pending_accepts_initialized() {
    let mut transport = MockTransport::new();
    transport.poll_sequence.push_back([0x77, 0, 0, 0]);
    assert_eq!(
        Dpsm::wait_for_terminal(&mut transport, Rev::CMIS_5_3, 0, false, true, 3).unwrap(),
        DpState::Initialized
    );
    assert_eq!(transport.state_reads, 1);
    assert!(transport.page_10h_writes.is_empty());
}

/// CMIS 5.3, Tx disabled, pending clear: the plain Tx-off leg.
#[test]
fn wait_for_terminal_5_3_tx_disabled_parks_initialized() {
    let mut transport = MockTransport::new();
    transport.poll_sequence.push_back([0x77, 0, 0, 0]);
    assert_eq!(
        Dpsm::wait_for_terminal(&mut transport, Rev::CMIS_5_3, 0, true, false, 3).unwrap(),
        DpState::Initialized
    );
}

/// CMIS 5.3, Tx enabled, pending clear: the plain Tx-on progression —
/// `DPInitialized` is transient there, so the wait must poll past it
/// and settle only on `DPActivated` (the state the 5.3 activation
/// sequence actually reaches with Tx on).
#[test]
fn wait_for_terminal_5_3_tx_enabled_requires_activated() {
    let mut transport = MockTransport::new();
    transport.poll_sequence.push_back([0x77, 0, 0, 0]);
    transport.poll_sequence.push_back([0x44, 0, 0, 0]);
    assert_eq!(
        Dpsm::wait_for_terminal(&mut transport, Rev::CMIS_5_3, 0, false, false, 4).unwrap(),
        DpState::Activated
    );
    assert_eq!(
        transport.state_reads, 2,
        "Tx-on keeps polling while the DP reports Initialized"
    );
    assert!(transport.page_10h_writes.is_empty());
}

/// Timeout and I/O contract: exactly one 4-byte Page 11h read per poll,
/// never a write, `Err(Timeout)` when no poll lands a terminal state.
#[test]
fn wait_for_terminal_times_out_one_read_per_poll_no_writes() {
    let mut transport = MockTransport::new();
    // dp0 = 0x2 (Init): transient at every revision, never terminal.
    transport.poll_sequence.push_back([0x22, 0, 0, 0]);
    transport.poll_sequence.push_back([0x22, 0, 0, 0]);
    assert!(matches!(
        Dpsm::wait_for_terminal(&mut transport, Rev::CMIS_5_3, 0, true, true, 2),
        Err(DpsmError::Timeout)
    ));
    assert_eq!(transport.state_reads, 2);
    assert!(transport.page_10h_writes.is_empty());
}

/// Validation precedes I/O: an unsupported revision or an invalid dp_id
/// performs zero transport reads and zero writes — even with
/// `max_polls > 0` — so a bad context can never half-succeed on the
/// wire.
#[test]
fn wait_for_terminal_validates_before_any_io() {
    let mut transport = MockTransport::new();
    let unsupported = Rev {
        family: Family::Cmis,
        major: 3,
        minor: 1,
    };
    assert!(matches!(
        Dpsm::wait_for_terminal(&mut transport, unsupported, 0, false, false, 5),
        Err(DpsmError::UnsupportedRevision(_))
    ));
    assert!(matches!(
        Dpsm::wait_for_terminal(
            &mut transport,
            Rev {
                family: Family::Sff8472,
                major: 3,
                minor: 0,
            },
            0,
            false,
            false,
            5
        ),
        Err(DpsmError::UnsupportedRevision(_))
    ));
    assert!(matches!(
        Dpsm::wait_for_terminal(&mut transport, Rev::CMIS_3_0, 8, false, false, 0),
        Err(DpsmError::InvalidDpId(8))
    ));
    assert_eq!(transport.state_reads, 0, "no read before validation");
    assert!(
        transport.page_10h_writes.is_empty(),
        "no write before validation"
    );
}

/// `activate_for_rev` writes the same SCS0 ApplyDPInit lane mask as the
/// legacy `activate` (Page 10h bank 0, byte 143, one lane bit), then
/// waits under the revision-qualified predicate: 4.0 with Tx disabled
/// settles on Initialized.
#[test]
fn activate_for_rev_writes_lane_mask_then_waits_qualified() {
    let mut transport = MockTransport::new();
    // dp 7 is in-bank lane 8 of bank 0: bit 7 of byte 143; its state
    // nibble is the high nibble of the 4th state byte (Page 11h:131).
    transport.poll_sequence.push_back([0, 0, 0, 0x70]);
    assert_eq!(
        Dpsm::activate_for_rev(&mut transport, Rev::CMIS_4_0, 7, true, false, 1).unwrap(),
        DpState::Initialized
    );
    assert_eq!(transport.page_10h_writes, vec![(0, 143, vec![0x80])]);
}

/// `activate_for_rev` at 3.0 with Tx disabled still requires
/// `Activated`: the write happens, then the qualified wait polls past
/// the reserved 0x7 to 0x4.
#[test]
fn activate_for_rev_3_0_tx_disabled_waits_for_activated() {
    let mut transport = MockTransport::new();
    // dp0 = low nibble of byte 128: first poll 0x7 (reserved at 3.0,
    // `Unknown(7)`, never terminal), second poll 0x4 (Activated).
    transport.poll_sequence.push_back([0x07, 0, 0, 0]);
    transport.poll_sequence.push_back([0x04, 0, 0, 0]);
    assert_eq!(
        Dpsm::activate_for_rev(&mut transport, Rev::CMIS_3_0, 0, true, false, 3).unwrap(),
        DpState::Activated
    );
    assert_eq!(transport.page_10h_writes, vec![(0, 143, vec![0x01])]);
}

/// `activate_for_rev` at 3.0 with Tx enabled settles on `Activated`
/// too: 3.0 has no Tx parking state, so Tx configuration never changes
/// the expected terminal. The write is the same lane mask.
#[test]
fn activate_for_rev_3_0_tx_enabled_settles_activated() {
    let mut transport = MockTransport::new();
    // First poll 0x7 — reserved at 3.0 (`Unknown(7)`, never terminal) —
    // then 0x4 (Activated).
    transport.poll_sequence.push_back([0x07, 0, 0, 0]);
    transport.poll_sequence.push_back([0x04, 0, 0, 0]);
    assert_eq!(
        Dpsm::activate_for_rev(&mut transport, Rev::CMIS_3_0, 0, false, false, 3).unwrap(),
        DpState::Activated
    );
    assert_eq!(transport.page_10h_writes, vec![(0, 143, vec![0x01])]);
}

/// `activate_for_rev` at 4.0 with Tx enabled: the write happens, then
/// the qualified wait polls past the transient `DPInitialized` report
/// and settles on `DPActivated` — the state the legacy
/// activate-waits-for-Initialized loop can never reach with Tx on.
#[test]
fn activate_for_rev_4_0_tx_enabled_settles_activated() {
    let mut transport = MockTransport::new();
    transport.poll_sequence.push_back([0x77, 0, 0, 0]);
    transport.poll_sequence.push_back([0x44, 0, 0, 0]);
    assert_eq!(
        Dpsm::activate_for_rev(&mut transport, Rev::CMIS_4_0, 0, false, false, 4).unwrap(),
        DpState::Activated
    );
    assert_eq!(transport.page_10h_writes, vec![(0, 143, vec![0x01])]);
}

/// `activate_for_rev` at 5.3, Tx disabled: the write happens, then the
/// qualified wait accepts `DPInitialized` on the first poll (the Tx-off
/// leg — normative at 5.3 § 6.3.3.6).
#[test]
fn activate_for_rev_5_3_tx_disabled_settles_initialized() {
    let mut transport = MockTransport::new();
    transport.poll_sequence.push_back([0x77, 0, 0, 0]);
    assert_eq!(
        Dpsm::activate_for_rev(&mut transport, Rev::CMIS_5_3, 0, true, false, 3).unwrap(),
        DpState::Initialized
    );
    assert_eq!(transport.page_10h_writes, vec![(0, 143, vec![0x01])]);
}

/// `activate_for_rev` at 5.3 with `DPInitPendingLane` set: the
/// deferred-provisioning operational acceptance policy (kmod
/// `cmis_dpsm.h` parity) accepts `DPInitialized` on the first poll.
#[test]
fn activate_for_rev_5_3_dp_init_pending_settles_initialized() {
    let mut transport = MockTransport::new();
    transport.poll_sequence.push_back([0x77, 0, 0, 0]);
    assert_eq!(
        Dpsm::activate_for_rev(&mut transport, Rev::CMIS_5_3, 0, false, true, 3).unwrap(),
        DpState::Initialized
    );
    assert_eq!(transport.page_10h_writes, vec![(0, 143, vec![0x01])]);
}

/// `activate_for_rev` at 5.3 with Tx enabled and pending clear: the
/// full Tx-on activation — polls past the transient `DPInitialized`
/// to `DPActivated`.
#[test]
fn activate_for_rev_5_3_tx_enabled_settles_activated() {
    let mut transport = MockTransport::new();
    transport.poll_sequence.push_back([0x77, 0, 0, 0]);
    transport.poll_sequence.push_back([0x44, 0, 0, 0]);
    assert_eq!(
        Dpsm::activate_for_rev(&mut transport, Rev::CMIS_5_3, 0, false, false, 4).unwrap(),
        DpState::Activated
    );
    assert_eq!(transport.page_10h_writes, vec![(0, 143, vec![0x01])]);
}

/// `activate_for_rev` validation precedes the Page 10h write: an
/// unsupported revision (5.5 neighbor) leaves the transport untouched.
#[test]
fn activate_for_rev_validates_before_any_io() {
    let mut transport = MockTransport::new();
    assert!(matches!(
        Dpsm::activate_for_rev(
            &mut transport,
            Rev {
                family: Family::Cmis,
                major: 5,
                minor: 5,
            },
            0,
            false,
            false,
            3
        ),
        Err(DpsmError::UnsupportedRevision(_))
    ));
    assert!(matches!(
        Dpsm::activate_for_rev(
            &mut transport,
            Rev {
                family: Family::CCmis,
                major: 1,
                minor: 4,
            },
            0,
            false,
            false,
            3
        ),
        Err(DpsmError::UnsupportedRevision(_))
    ));
    assert!(matches!(
        Dpsm::activate_for_rev(&mut transport, Rev::CMIS_4_0, 8, false, false, 0),
        Err(DpsmError::InvalidDpId(8))
    ));
    assert_eq!(transport.state_reads, 0);
    assert!(transport.page_10h_writes.is_empty());
}

/// All five non-catalog revision contexts — the CMIS 3.1/4.1/5.5
/// neighbors, a foreign family (SFF-8472 3.0), and C-CMIS 1.4 — are
/// rejected by BOTH transport entry points with zero I/O: no Page 11h
/// read, no Page 10h write. Exercised with `max_polls == 0` as well as
/// `max_polls > 0`, so the zero-poll wait can never fall through to
/// `Timeout` (or a zero-poll activate to a bare write) instead of the
/// fail-closed rejection.
#[test]
fn non_catalog_revisions_reject_both_transport_entry_points_with_zero_io() {
    let non_catalog = [
        Rev {
            family: Family::Cmis,
            major: 3,
            minor: 1,
        },
        Rev {
            family: Family::Cmis,
            major: 4,
            minor: 1,
        },
        Rev {
            family: Family::Cmis,
            major: 5,
            minor: 5,
        },
        Rev {
            family: Family::Sff8472,
            major: 3,
            minor: 0,
        },
        Rev {
            family: Family::CCmis,
            major: 1,
            minor: 4,
        },
    ];
    for rev in non_catalog {
        for max_polls in [0, 5] {
            let mut transport = MockTransport::new();
            assert!(
                matches!(
                    Dpsm::wait_for_terminal(&mut transport, rev, 0, false, false, max_polls),
                    Err(DpsmError::UnsupportedRevision(_))
                ),
                "wait_for_terminal {rev:?} max_polls={max_polls}"
            );
            assert_eq!(
                transport.state_reads, 0,
                "wait_for_terminal {rev:?} max_polls={max_polls}: no read before validation"
            );
            assert!(
                transport.page_10h_writes.is_empty(),
                "wait_for_terminal {rev:?} max_polls={max_polls}: no write"
            );

            let mut transport = MockTransport::new();
            assert!(
                matches!(
                    Dpsm::activate_for_rev(&mut transport, rev, 0, false, false, max_polls),
                    Err(DpsmError::UnsupportedRevision(_))
                ),
                "activate_for_rev {rev:?} max_polls={max_polls}"
            );
            assert_eq!(
                transport.state_reads, 0,
                "activate_for_rev {rev:?} max_polls={max_polls}: no read before validation"
            );
            assert!(
                transport.page_10h_writes.is_empty(),
                "activate_for_rev {rev:?} max_polls={max_polls}: no write before validation"
            );
        }
    }
}

/// The new error variant renders the revision it rejected.
#[test]
fn unsupported_revision_display_names_the_revision() {
    let rev = Rev {
        family: Family::Cmis,
        major: 3,
        minor: 1,
    };
    assert_eq!(
        DpsmError::UnsupportedRevision(rev).to_string(),
        format!("unsupported DPSM CMIS revision {rev:?}")
    );
}
