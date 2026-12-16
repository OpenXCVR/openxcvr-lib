use std::collections::VecDeque;

use openxcvr_cmis::{
    adapter::npsm::{NpState, Npsm, NpsmError},
    generated::CmisNetworkPathState,
    module::CmisTransport,
    ops::{
        attestation::{self, AttestationError},
        network_path::{self, NetworkPathError},
    },
};
use openxcvr_core::{
    error::ModuleError,
    transport::{Transport, I2C_ADDR_MODULE},
    Rev,
};

#[derive(Default)]
struct AttestationMailbox {
    replies: VecDeque<Vec<u8>>,
    requests: Vec<(u16, Vec<u8>)>,
    staged: Option<Vec<u8>>,
    reply: Vec<u8>,
}

impl AttestationMailbox {
    fn with_replies(replies: impl IntoIterator<Item = Vec<u8>>) -> Self {
        Self {
            replies: replies.into_iter().collect(),
            ..Default::default()
        }
    }
}

impl Transport for AttestationMailbox {
    fn read(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert_eq!((slave, bank), (I2C_ADDR_MODULE, 0));
        match (page, offset) {
            (0, 37) => buf[0] = 1,
            (0x9f, 134) => {
                let checksum = !self.reply.iter().copied().fold(0u8, u8::wrapping_add);
                buf.copy_from_slice(&[self.reply.len() as u8, checksum]);
            }
            (0x9f, 136) => buf.copy_from_slice(&self.reply),
            _ => panic!("unexpected read at {page:#x}:{offset}"),
        }
        Ok(())
    }

    fn write(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> Result<(), ModuleError> {
        assert_eq!((slave, page, bank), (I2C_ADDR_MODULE, 0x9f, 0));
        match offset {
            // Header and LPL are staged before the triggering CMDID write.
            130 => assert!(self.staged.replace(data.to_vec()).is_none()),
            128 => {
                assert_eq!(data.len(), 2, "CMDID write must not carry staged bytes");
                let staged = self.staged.take().expect("CMDID written before staging");
                self.requests
                    .push((u16::from_be_bytes([data[0], data[1]]), staged[6..].to_vec()));
                self.reply = self.replies.pop_front().expect("unexpected command");
            }
            _ => panic!("unexpected write at 0x9f:{offset}"),
        }
        Ok(())
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("unexpected probe");
    }
}

impl CmisTransport for AttestationMailbox {}

#[test]
fn digest_rejection_stops_challenge_before_signature_request() {
    let mut module = AttestationMailbox::with_replies([vec![0x01, 0x02]]);
    assert!(matches!(
        attestation::challenge(&mut module, &[0; 32], 1),
        Err(AttestationError::CommandRejected { status: 0x0102 })
    ));
    assert_eq!(module.requests.len(), 1);
}

#[test]
fn certificate_checks_status_and_index_before_accepting_even_an_empty_segment() {
    for bad_segment in [vec![0, 1, 1], vec![0, 0, 0]] {
        let mut module = AttestationMailbox::with_replies([vec![0, 0, 0, 0x30], bad_segment]);
        assert!(matches!(
            attestation::get_device_id_cert(&mut module, 1),
            Err(AttestationError::CommandRejected { status: 1 })
                | Err(AttestationError::SegmentMismatch {
                    expected: 1,
                    actual: 0
                })
        ));
        assert_eq!(module.requests[1].1, [0, 1]);
    }

    let mut module =
        AttestationMailbox::with_replies([vec![0, 0, 0, 0x30], vec![0, 0, 1, 0x82], vec![0, 0, 2]]);
    assert_eq!(
        attestation::get_device_id_cert(&mut module, 1).unwrap(),
        [0x30, 0x82]
    );
}

#[test]
fn signature_checks_status_echo_and_exact_length() {
    for (status, index) in [(1, 0), (0, 1)] {
        let mut reply = vec![0, status, index];
        reply.extend([0x5c; 64]);
        let mut module = AttestationMailbox::with_replies([reply]);
        assert!(matches!(
            attestation::get_signature(&mut module, 1),
            Err(AttestationError::CommandRejected { status: 1 })
                | Err(AttestationError::SegmentMismatch {
                    expected: 0,
                    actual: 1
                })
        ));
    }
    for len in [0, 1, 63, 65, 117] {
        let mut reply = vec![0; 3];
        reply.extend(vec![0x5c; len]);
        let mut module = AttestationMailbox::with_replies([reply]);
        assert!(matches!(
            attestation::get_signature(&mut module, 1),
            Err(AttestationError::InvalidSignatureLength)
        ));
    }
    let mut reply = vec![0; 3];
    reply.extend([0x5c; 64]);
    let mut module = AttestationMailbox::with_replies([reply]);
    assert_eq!(
        attestation::get_signature(&mut module, 1).unwrap(),
        [0x5c; 64]
    );
}

struct NoIo;

impl Transport for NoIo {
    fn read(&mut self, _: u8, _: u8, _: u8, _: u8, _: &mut [u8]) -> Result<(), ModuleError> {
        panic!("unsupported revision performed a read");
    }

    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("unsupported revision performed a write");
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("unsupported revision performed a probe");
    }
}

impl CmisTransport for NoIo {}

#[test]
fn pre_5_1_npsm_revisions_are_refused_before_io() {
    for rev in [Rev::CMIS_3_0, Rev::CMIS_4_0, Rev::CMIS_5_0] {
        assert!(matches!(
            Npsm::current_state_for_rev(&mut NoIo, rev, 0),
            Err(NpsmError::UnsupportedRevision(found)) if found == rev
        ));
        for polls in [0, 1] {
            assert!(matches!(
                Npsm::wait_for_state_for_rev(&mut NoIo, rev, 0, NpState::Activated, polls),
                Err(NpsmError::UnsupportedRevision(found)) if found == rev
            ));
        }
    }
}

struct NetworkPathModule {
    bank: u8,
    stage: [u8; 8],
    states: [u8; 4],
    state_reads: Vec<u8>,
    writes: Vec<(u8, u8)>,
}

impl Transport for NetworkPathModule {
    fn read(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert_eq!(slave, I2C_ADDR_MODULE);
        match (page, bank, offset) {
            (1, 0, 142) => buf.copy_from_slice(&[0x80]),
            (0x16, bank, 128..=135) if bank == self.bank => {
                let start = usize::from(offset - 128);
                buf.copy_from_slice(&self.stage[start..start + buf.len()]);
            }
            (0x16, bank, 178..=181) if bank == self.bank => {
                buf.fill(0x11); // ConfigSuccess on every lane
            }
            (0x16, bank, 200..=203) if bank == self.bank => {
                let start = usize::from(offset - 200);
                buf.copy_from_slice(&self.states[start..start + buf.len()]);
                self.state_reads.push(offset);
            }
            _ => panic!("unexpected read at {page:#x}:{offset} in bank {bank}"),
        }
        Ok(())
    }

    fn write(
        &mut self,
        slave: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> Result<(), ModuleError> {
        assert_eq!(
            (slave, page, bank, data.len()),
            (I2C_ADDR_MODULE, 0x16, self.bank, 1)
        );
        self.writes.push((offset, data[0]));
        if let 128..=135 = offset {
            self.stage[usize::from(offset - 128)] = data[0];
        } else {
            assert_eq!(offset, 176);
        }
        Ok(())
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("unexpected probe");
    }
}

impl CmisTransport for NetworkPathModule {}

#[test]
fn qualified_provision_stages_only_masked_lanes_and_waits_for_all() {
    let mut module = NetworkPathModule {
        bank: 2,
        stage: [0xa0, 0xb0, 0xc0, 0xd0, 0xee, 0xfe, 0x9e, 0x8e],
        states: [0, 0, 0x74, 0x54],
        state_reads: Vec::new(),
        writes: Vec::new(),
    };
    assert!(matches!(
        network_path::provision_lanes(&mut module, Rev::CMIS_5_3, 2, 2, 0xf0, 2),
        Err(NetworkPathError::Npsm(NpsmError::Timeout))
    ));
    assert_eq!(
        module.writes,
        [
            (132, 0xe5),
            (133, 0xf5),
            (134, 0x95),
            (135, 0x85),
            (176, 0xf0)
        ]
    );
    assert_eq!(module.stage[..4], [0xa0, 0xb0, 0xc0, 0xd0]);
    assert_eq!(module.state_reads, [202, 202, 203, 203, 202, 202, 203, 203]);

    module.states[3] = 0x74;
    module.state_reads.clear();
    network_path::provision_lanes(&mut module, Rev::CMIS_5_3, 2, 2, 0xf0, 1).unwrap();
    assert_eq!(module.state_reads, [202, 202, 203, 203]);
}

#[test]
fn lane_qualified_operations_reject_invalid_contexts_before_io() {
    for rev in [Rev::CMIS_3_0, Rev::CMIS_4_0, Rev::CMIS_5_0] {
        assert!(matches!(
            network_path::provision_lanes(&mut NoIo, rev, 0, 0, 1, 1),
            Err(NetworkPathError::Npsm(NpsmError::UnsupportedRevision(found))) if found == rev
        ));
        assert!(matches!(
            Npsm::current_cmis_state_for_rev(&mut NoIo, rev, 0, 0),
            Err(NpsmError::UnsupportedRevision(found)) if found == rev
        ));
    }
    assert!(network_path::provision_lanes(&mut NoIo, Rev::CMIS_5_3, 0, 8, 1, 1).is_err());
    assert!(network_path::provision_lanes(&mut NoIo, Rev::CMIS_5_3, 0, 0, 0, 1).is_err());
    assert!(Npsm::current_cmis_state_for_rev(&mut NoIo, Rev::CMIS_5_3, 0, 8).is_err());
}

#[test]
fn qualified_lane_state_preserves_generated_names() {
    let mut module = NetworkPathModule {
        bank: 1,
        stage: [0; 8],
        states: [0, 0, 0x65, 0x07],
        state_reads: Vec::new(),
        writes: Vec::new(),
    };
    for rev in [Rev::CMIS_5_1, Rev::CMIS_5_2, Rev::CMIS_5_3, Rev::CMIS_5_4] {
        for (lane, state) in [
            (4, CmisNetworkPathState::NpTxTurnOn),
            (5, CmisNetworkPathState::NpTxTurnOff),
            (6, CmisNetworkPathState::NpInitialized),
        ] {
            assert_eq!(
                Npsm::current_cmis_state_for_rev(&mut module, rev, 1, lane).unwrap(),
                state
            );
        }
    }
}

#[test]
#[allow(deprecated)]
fn legacy_provision_writes_indexed_staged_config_and_checks_the_id() {
    let mut module = NetworkPathModule {
        bank: 0,
        stage: [0; 8],
        states: [0; 4],
        state_reads: Vec::new(),
        writes: Vec::new(),
    };
    let config = network_path::NetworkPathConfig { config_byte: 5 };
    network_path::provision(&mut module, 2, &config, 1).unwrap();
    assert_eq!(module.writes, [(130, 5)]);
    assert!(matches!(
        network_path::provision(&mut NoIo, 8, &config, 1),
        Err(network_path::NetworkPathError::InvalidNpId(8))
    ));
}
