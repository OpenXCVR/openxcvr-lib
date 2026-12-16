use std::{error::Error, fmt};

use openxcvr_core::{error::ModuleError, transport::I2C_ADDR_MODULE, Rev};

use crate::{
    adapter::npsm::{
        read_cmis_lane_state, validate_npsm_rev, NpState, Npsm, NpsmError, HOST_LANES_PER_BANK,
        MAX_NP_ID,
    },
    generated::{union::CmisPage16hNetworkPath, CmisNetworkPathConfigStatus, CmisNetworkPathState},
    module::CmisTransport,
};

const NP_PAGE: u8 = 0x16;
const SCS0_NP_CONFIG_OFFSET: u8 = 128;
const SCS0_APPLY_NP_INIT_OFFSET: u8 = 176;
const NP_CONFIG_STATUS_OFFSET: u8 = 178;

/// Why a network-path operation failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum NetworkPathError {
    /// The NPSM state machine failed; the original error is the source.
    Npsm(NpsmError),
    /// The network path ID is outside the supported range.
    InvalidNpId(u8),
    /// The lane mask selects no host lanes.
    EmptyLaneMask,
    /// The module does not support network-path provisioning.
    Unsupported,
    /// The transport read or write failed; the original `ModuleError` is
    /// preserved as the error source instead of being flattened to text.
    Transport(ModuleError),
    /// The module rejected the staged Network Path configuration command in
    /// `NPConfigStatusLane<lane>` (Page 16h:178–181).
    ConfigRejected {
        /// One-based host lane whose `NPConfigStatusLane` reported rejection.
        lane: u8,
        /// Decoded CMIS Network Path configuration status.
        status: CmisNetworkPathConfigStatus,
    },
}

impl From<NpsmError> for NetworkPathError {
    fn from(err: NpsmError) -> Self {
        match err {
            NpsmError::Unsupported => Self::Unsupported,
            other => Self::Npsm(other),
        }
    }
}

impl From<ModuleError> for NetworkPathError {
    fn from(err: ModuleError) -> Self {
        Self::Transport(err)
    }
}

impl fmt::Display for NetworkPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Npsm(err) => write!(f, "network path NPSM error: {err}"),
            Self::InvalidNpId(id) => write!(f, "invalid network path id {id}"),
            Self::EmptyLaneMask => {
                write!(f, "network path lane mask must select at least one lane")
            }
            Self::Unsupported => write!(f, "network path provisioning is unsupported"),
            Self::Transport(err) => write!(f, "network path transport error: {err}"),
            Self::ConfigRejected { lane, status } => write!(
                f,
                "network path configuration rejected on host lane {lane}: {}",
                status.name()
            ),
        }
    }
}

impl Error for NetworkPathError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Npsm(err) => Some(err),
            Self::Transport(err) => Some(err),
            _ => None,
        }
    }
}

/// The SCS0 NPID config for host lane `np_id + 1` (Page 16h byte `128 + np_id`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkPathConfig {
    /// The raw config byte to program.
    pub config_byte: u8,
}

/// One network path's current status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkPathStatus {
    /// The network path the status belongs to.
    pub np_id: u8,
    /// The path's current NPSM state.
    pub state: NpState,
}

/// Stage one raw configuration byte in bank 0, without applying or polling it.
/// Call [`activate`] separately; `_max_polls` is retained for compatibility.
#[deprecated(note = "Use provision_lanes with explicit revision, bank, and lane_mask.")]
pub fn provision<T: CmisTransport>(
    transport: &mut T,
    np_id: u8,
    config: &NetworkPathConfig,
    _max_polls: u32,
) -> Result<(), NetworkPathError> {
    if np_id >= MAX_NP_ID {
        return Err(NetworkPathError::InvalidNpId(np_id));
    }
    Npsm::check_supported(transport)?;
    transport.write(
        I2C_ADDR_MODULE,
        NP_PAGE,
        0,
        SCS0_NP_CONFIG_OFFSET + np_id,
        &[config.config_byte],
    )?;
    Ok(())
}

/// Stage and apply one network path's configuration in `bank` on CMIS 5.1–5.4.
/// Mask bit `n` selects zero-based host lane `n`. The caller supplies the
/// NPID and lane mask for the module's topology and serializes provisioning.
/// Polls the selected lanes up to `max_polls` times for Activated or Initialized.
pub fn provision_lanes<T: CmisTransport>(
    transport: &mut T,
    rev: Rev,
    bank: u8,
    np_id: u8,
    lane_mask: u8,
    max_polls: u32,
) -> Result<(), NetworkPathError> {
    let rev_byte = validate_npsm_rev(rev)?;
    if np_id >= HOST_LANES_PER_BANK {
        return Err(NetworkPathError::InvalidNpId(np_id));
    }
    if lane_mask == 0 {
        return Err(NetworkPathError::EmptyLaneMask);
    }
    Npsm::check_supported(transport)?;

    let lanes = (0..HOST_LANES_PER_BANK).filter(|lane| lane_mask & (1 << lane) != 0);
    let mut page = [0; 128];
    transport.read(
        I2C_ADDR_MODULE,
        NP_PAGE,
        bank,
        SCS0_NP_CONFIG_OFFSET,
        &mut page[..usize::from(HOST_LANES_PER_BANK)],
    )?;
    for lane in lanes.clone() {
        let index = usize::from(lane);
        CmisPage16hNetworkPath::set_scs0_npid_lane(&mut page, index, np_id)
            .and_then(|()| CmisPage16hNetworkPath::set_scs0_np_in_use_lane(&mut page, index, true))
            .map_err(|_| NpsmError::InvalidLane(lane))?;
        transport.write(
            I2C_ADDR_MODULE,
            NP_PAGE,
            bank,
            SCS0_NP_CONFIG_OFFSET + lane,
            &[page[index]],
        )?;
    }
    // This is a write-only trigger; do not read or replay other lane bits.
    transport.write(
        I2C_ADDR_MODULE,
        NP_PAGE,
        bank,
        SCS0_APPLY_NP_INIT_OFFSET,
        &[lane_mask],
    )?;

    for _ in 0..max_polls {
        let mut status_bytes = [0u8; 4];
        transport.read(
            I2C_ADDR_MODULE,
            NP_PAGE,
            bank,
            NP_CONFIG_STATUS_OFFSET,
            &mut status_bytes,
        )?;
        let mut config_ready = true;
        for lane in lanes.clone() {
            // `lanes` yields 0-based bank-local host lane indices (0..8);
            // NPConfigStatusLane<lane> (Page 16h:178-181) packs even lanes in
            // bits 3:0 and odd lanes in bits 7:4.
            let byte = status_bytes
                .get(usize::from(lane / 2))
                .copied()
                .ok_or(NpsmError::InvalidLane(lane))?;
            let raw = (byte >> ((lane % 2) * 4)) & 0x0f;
            let status = CmisNetworkPathConfigStatus::from_rev(rev_byte, raw);
            match status {
                CmisNetworkPathConfigStatus::ConfigSuccess => {}
                CmisNetworkPathConfigStatus::ConfigUndefined
                | CmisNetworkPathConfigStatus::ConfigInProgress => {
                    config_ready = false;
                }
                rejected => {
                    return Err(NetworkPathError::ConfigRejected {
                        lane: lane + 1,
                        status: rejected,
                    });
                }
            }
        }
        if !config_ready {
            continue;
        }
        let mut ready = true;
        for lane in lanes.clone() {
            let state = read_cmis_lane_state(transport, rev_byte, bank, lane)?;
            ready &= matches!(
                state,
                CmisNetworkPathState::NpActivated | CmisNetworkPathState::NpInitialized
            );
        }
        if ready {
            return Ok(());
        }
    }
    Err(NpsmError::Timeout.into())
}

/// Activate one network path and wait for it to report Activated.
pub fn activate<T: CmisTransport>(
    transport: &mut T,
    np_id: u8,
    max_polls: u32,
) -> Result<(), NetworkPathError> {
    Npsm::activate(transport, np_id, max_polls).map_err(NetworkPathError::from)
}

/// Deactivate one network path and wait for it to report Deactivated.
pub fn deactivate<T: CmisTransport>(
    transport: &mut T,
    np_id: u8,
    max_polls: u32,
) -> Result<(), NetworkPathError> {
    Npsm::deactivate(transport, np_id, max_polls).map_err(NetworkPathError::from)
}

/// Read one network path's current state.
pub fn status<T: CmisTransport>(
    transport: &mut T,
    np_id: u8,
    max_polls: u32,
) -> Result<NetworkPathStatus, NetworkPathError> {
    let _ = max_polls;

    Npsm::current_state(transport, np_id)
        .map(|state| NetworkPathStatus { np_id, state })
        .map_err(NetworkPathError::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openxcvr_core::{
        error::ModuleError,
        transport::{Transport, I2C_ADDR_MODULE},
    };

    struct MockTransport {
        page_01h: [u8; 256],
        page_16h: [u8; 256],
    }

    impl Default for MockTransport {
        fn default() -> Self {
            Self {
                page_01h: [0u8; 256],
                page_16h: [0u8; 256],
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
            assert_eq!(bank, 0);

            let start = offset as usize;
            match page {
                0x01 => buf.copy_from_slice(&self.page_01h[start..start + buf.len()]),
                0x16 => buf.copy_from_slice(&self.page_16h[start..start + buf.len()]),
                _ => panic!("unexpected read page=0x{page:02x} offset={offset}"),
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
            assert_eq!(bank, 0);
            assert_eq!(page, 0x16);

            let start = offset as usize;
            self.page_16h[start..start + data.len()].copy_from_slice(data);
            Ok(())
        }

        fn probe(&mut self) -> Result<(), ModuleError> {
            Ok(())
        }
    }

    impl crate::module::CmisTransport for MockTransport {}

    #[test]
    #[allow(deprecated)]
    fn test_provision_unsupported() {
        let mut mock = MockTransport::default();
        let config = NetworkPathConfig { config_byte: 0x80 };

        assert!(matches!(
            provision(&mut mock, 0, &config, 10),
            Err(NetworkPathError::Unsupported)
        ));
    }

    #[test]
    #[allow(deprecated)]
    fn test_provision_stages_only_the_scs0_lane_byte() {
        for np_id in 0..8 {
            let mut mock = MockTransport::default();
            mock.page_01h[142] = 0x80;
            let config = NetworkPathConfig { config_byte: 0xA5 };
            provision(&mut mock, np_id, &config, 1).unwrap();

            let mut expected = [0; 256];
            expected[128 + usize::from(np_id)] = config.config_byte;
            assert_eq!(mock.page_16h, expected);
        }
    }

    #[test]
    #[allow(deprecated)]
    fn test_provision_rejects_invalid_np_id() {
        let mut mock = MockTransport::default();
        let config = NetworkPathConfig { config_byte: 0xA5 };
        for np_id in [8, u8::MAX] {
            assert!(matches!(
                provision(&mut mock, np_id, &config, 1),
                Err(NetworkPathError::InvalidNpId(id)) if id == np_id
            ));
        }
        assert_eq!(mock.page_16h, [0; 256]);
    }

    #[test]
    fn test_activate_delegates_to_npsm() {
        let mut mock = MockTransport::default();
        mock.page_01h[142] = 0x80;
        mock.page_16h[200] = 0x44;

        assert!(activate(&mut mock, 0, 10).is_ok());
    }

    #[test]
    fn test_status_returns_state() {
        let mut mock = MockTransport::default();
        mock.page_01h[142] = 0x80;
        mock.page_16h[200] = 0x21;

        assert_eq!(
            status(&mut mock, 0, 10).unwrap(),
            NetworkPathStatus {
                np_id: 0,
                state: NpState::Deactivated,
            }
        );
    }

    #[test]
    fn provision_lanes_rejects_failed_config_status_even_when_already_active() {
        let mut mock = MockTransport::default();
        mock.page_01h[142] = 0x80;
        mock.page_16h[200] = 0x44; // lanes 0-1 already NpActivated
        mock.page_16h[178] = 0x16; // lane 0 ConfigRejectedLanesInUse (0x6), lane 1 ConfigSuccess
        let res = provision_lanes(&mut mock, Rev::CMIS_5_3, 0, 0, 0x03, 2);
        assert!(
            matches!(
                res,
                Err(NetworkPathError::ConfigRejected {
                    lane: 1,
                    status: CmisNetworkPathConfigStatus::ConfigRejectedLanesInUse
                })
            ),
            "rejected NPConfigStatusLane must fail even if lanes are already active, got {res:?}"
        );
    }

    #[test]
    fn provision_lanes_checks_nonzero_high_lane_nibbles() {
        // Select 0-based lanes 5 and 7 (mask 0b1010_0000): byte 180 high nibble
        // and byte 181 high nibble. Unselected lanes carry rejected status 0x6.
        let mut mock = MockTransport::default();
        mock.page_01h[142] = 0x80;
        mock.page_16h[178..182].copy_from_slice(&[0x66, 0x66, 0x16, 0x16]);
        mock.page_16h[200..204].copy_from_slice(&[0x11, 0x11, 0x41, 0x41]);
        provision_lanes(&mut mock, Rev::CMIS_5_3, 0, 5, 0b1010_0000, 2)
            .expect("selected high lanes 5 and 7 succeed");

        // Now reject 0-based lane 7 (1-based lane 8, byte 181 high nibble).
        mock.page_16h[181] = 0x61;
        let res = provision_lanes(&mut mock, Rev::CMIS_5_3, 0, 5, 0b1010_0000, 2);
        assert!(
            matches!(
                res,
                Err(NetworkPathError::ConfigRejected {
                    lane: 8,
                    status: CmisNetworkPathConfigStatus::ConfigRejectedLanesInUse
                })
            ),
            "expected ConfigRejected on 1-based lane 8, got {res:?}"
        );
    }
}
