use std::{error::Error, fmt};

use openxcvr_core::{error::ModuleError, Rev};

use crate::{
    adapter::dpsm::{DpsmError, DpsmPlan},
    generated::Sff8024HostElectricalInterface,
    module::CmisTransport,
    operation::{drive, range, TransferResult, TransferStep, Walk},
};

// SCS0 layout: schemas/cmis/fields/page-10h-lane-control-part-02.yaml:33,82–130.
const STAGED_CONTROL_PAGE: u8 = 0x10;
/// SCS0::ApplyDPInitLane trigger (CMIS 5.3 § 8.9.3.1, Table 8-70).
const SCS0_APPLY_DP_INIT_OFFSET: u8 = 143;
/// SCS0::DPConfigLane<lane> staged AppSelCode/DataPathID registers, one byte
/// per in-bank lane starting at 145 (CMIS 5.3 § 8.9.3.2, Table 8-72).
const SCS0_DP_CONFIG_FIRST_OFFSET: u8 = 145;
const MAX_HOST_LANES: u8 = 8;

/// Why an application configuration failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum AppError {
    /// The transport read or write failed; the original `ModuleError` is
    /// preserved as the error source instead of being flattened to text.
    Transport(ModuleError),
    /// The AppSel code is not one of the advertised descriptors.
    AppCodeNotAdvertised(u8),
    /// The requested lane count exceeds the data path's host lanes.
    InvalidLaneRange {
        /// The data path that was configured.
        dp_id: u8,
        /// The lane count that exceeded it.
        lane_count: u8,
    },
    /// The data-path state machine failed; the original error is the source.
    DpsmFailed(DpsmError),
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(err) => write!(f, "application transport error: {err}"),
            Self::AppCodeNotAdvertised(app_sel_code) => {
                write!(f, "application code 0x{app_sel_code:02x} is not advertised")
            }
            Self::InvalidLaneRange { dp_id, lane_count } => write!(
                f,
                "data path at host lane {dp_id} with {lane_count} lanes exceeds the 8-lane bank"
            ),
            Self::DpsmFailed(err) => write!(f, "application DPSM activation failed: {err}"),
        }
    }
}

impl Error for AppError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            _ => None,
        }
    }
}

impl From<DpsmError> for AppError {
    fn from(err: DpsmError) -> Self {
        Self::DpsmFailed(err)
    }
}

impl From<ModuleError> for AppError {
    fn from(err: ModuleError) -> Self {
        Self::Transport(err)
    }
}

/// An application advertised by the module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Application {
    /// The AppSel code identifying this application: the 1-based sequence
    /// number of its Application Descriptor slot (CMIS 5.3 § 6.2.5.1 — the
    /// AppSel code is the descriptor number, NOT the SFF-8024 host-interface
    /// ID carried inside the descriptor).
    pub app_sel_code: u8,
    /// SFF-8024 host electrical interface code advertised in the descriptor.
    pub host_interface_code: u8,
    /// SFF-8024 media interface code advertised in the descriptor.
    pub media_interface_code: u8,
    /// Host lanes the application uses.
    pub host_lane_count: u8,
    /// Media lanes the application uses.
    pub media_lane_count: u8,
    /// Permitted first host lanes, as assignment bits.
    pub host_lane_assignment_options: u8,
}

type DescriptorFields<const N: usize> = ([Sff8024HostElectricalInterface; N], [u8; N], [u8; N]);
type DescriptorDecoder<const N: usize> = fn(&[u8; 128]) -> DescriptorFields<N>;

/// Append valid descriptors; return whether the list can continue on Page 01h.
fn append_slots<const N: usize>(
    apps: &mut Vec<Application>,
    first_slot: u8,
    bytes: &[u8],
    (host_ids, host_lanes, media_lanes): DescriptorFields<N>,
) -> bool {
    for (i, slot) in bytes.chunks_exact(4).enumerate() {
        let host_id = host_ids[i];
        if host_id == Sff8024HostElectricalInterface::EndOfList {
            return false;
        }
        if host_id != Sff8024HostElectricalInterface::Undefined {
            apps.push(Application {
                app_sel_code: first_slot + i as u8,
                host_interface_code: host_id.repr(),
                media_interface_code: slot[1],
                host_lane_count: host_lanes[i],
                media_lane_count: media_lanes[i],
                host_lane_assignment_options: slot[3],
            });
        }
    }
    true
}

/// Read the Application Descriptors from Lower memory (slots 1–8) and,
/// on paged modules, the continuation on Page 01h (slots 9–15).
pub fn list_advertised<T: CmisTransport>(
    transport: &mut T,
    rev: Rev,
) -> Result<Vec<Application>, AppError> {
    drive(
        transport,
        AdvertisementPlan::new(rev)?,
        AdvertisementPlan::action,
        AdvertisementPlan::step,
    )
    .map(|(apps, _)| apps)
}

enum AdvertisementPhase {
    Layout,
    Lower { flat: bool },
    Upper(Vec<Application>),
}

struct AdvertisementPlan {
    decode_lower: DescriptorDecoder<8>,
    decode_upper: DescriptorDecoder<7>,
    phase: AdvertisementPhase,
}

impl AdvertisementPlan {
    fn new(rev: Rev) -> Result<Self, AppError> {
        use crate::generated::{v3_0, v4_0, v5_0, v5_1, v5_2, v5_3, v5_4};
        macro_rules! decode {
            ($m:ident, $page:ident) => {
                |buf| {
                    let p = $m::$page::decode(buf);
                    (
                        p.host_interface_id_app,
                        p.host_lane_count_app,
                        p.media_lane_count_app,
                    )
                }
            };
        }
        macro_rules! decoders {
            ($m:ident) => {
                (
                    decode!($m, CmisLowerMemory),
                    decode!($m, CmisPage01hAdvertising),
                )
            };
        }
        let (decode_lower, decode_upper): (DescriptorDecoder<8>, DescriptorDecoder<7>) = match rev {
            Rev::CMIS_3_0 => decoders!(v3_0),
            Rev::CMIS_4_0 => decoders!(v4_0),
            Rev::CMIS_5_0 => decoders!(v5_0),
            Rev::CMIS_5_1 => decoders!(v5_1),
            Rev::CMIS_5_2 => decoders!(v5_2),
            Rev::CMIS_5_3 => decoders!(v5_3),
            Rev::CMIS_5_4 => decoders!(v5_4),
            _ => return Err(ModuleError::Unsupported.into()),
        };

        Ok(Self {
            decode_lower,
            decode_upper,
            phase: AdvertisementPhase::Layout,
        })
    }

    fn action(&self) -> TransferStep<'_> {
        TransferStep::Read(match self.phase {
            AdvertisementPhase::Layout => range(0, 0, 2, 1),
            AdvertisementPhase::Lower { .. } => range(0, 0, 85, 33),
            AdvertisementPhase::Upper(_) => range(1, 0, 223, 28),
        })
    }

    fn step(
        mut self,
        result: Result<TransferResult<'_>, ModuleError>,
    ) -> Result<Walk<Self, (Vec<Application>, bool)>, AppError> {
        let bytes = self.action().accept(result)?;
        self.phase = match self.phase {
            AdvertisementPhase::Layout => AdvertisementPhase::Lower {
                flat: bytes[0] & 0x80 != 0,
            },
            AdvertisementPhase::Lower { flat } => {
                let mut lower = [0; 128];
                lower[85..118].copy_from_slice(bytes);
                let mut apps = Vec::new();
                let continued =
                    append_slots(&mut apps, 1, &lower[86..118], (self.decode_lower)(&lower));
                if flat || !continued {
                    return Ok(Walk::Complete((apps, flat)));
                }
                AdvertisementPhase::Upper(apps)
            }
            AdvertisementPhase::Upper(mut apps) => {
                let mut upper = [0; 128];
                upper[95..123].copy_from_slice(bytes);
                append_slots(&mut apps, 9, &upper[95..123], (self.decode_upper)(&upper));
                return Ok(Walk::Complete((apps, false)));
            }
        };
        Ok(Walk::Next(self))
    }
}

/// Whether an unused host lane can be provisioned without a preceding
/// deinitialization, an in-flight configuration command or explicit SI setup.
/// This is only the lane precondition for the CMIS 5.3 SCS0 ApplyDPInit
/// provision command (§6.3.2.1, §8.9.3.1). The caller still validates the
/// complete data path against the advertised descriptor.
pub fn can_provision_unused_lane(
    state: crate::generated::CmisDataPathState,
    deinit_held: bool,
    active_app_sel: u8,
    status: crate::generated::CmisConfigStatus,
    explicit_control: bool,
) -> bool {
    use crate::generated::{CmisConfigStatus, CmisDataPathState};
    state == CmisDataPathState::DpDeactivated
        && deinit_held
        && active_app_sel == 0
        && matches!(
            status,
            CmisConfigStatus::ConfigUndefined | CmisConfigStatus::ConfigSuccess
        )
        && !explicit_control
}

/// Activate the application identified by `app_sel_code` (1–15) on the data
/// path whose first host lane is `dp_id` (0-based). Requires paged memory.
///
/// Stages SCS0 DPConfigLane (AppSelCode in bits 7-4, DataPathID in bits 3-1,
/// ExplicitControl preserved) for every host lane of the data path, then
/// triggers SCS0::ApplyDPInitLane with the full lane mask — CMIS requires the
/// Apply trigger to hit all lanes of a data path simultaneously (CMIS 5.3
/// § 6.3.2.1) — then polls the revision-qualified DPSM for DPActivated or,
/// for revisions with that state, DPInitialized.
pub fn activate<T: CmisTransport>(
    transport: &mut T,
    rev: Rev,
    app_sel_code: u8,
    dp_id: u8,
    max_polls: u32,
) -> Result<(), AppError> {
    let plan = plan_activate(rev, app_sel_code, dp_id, max_polls)?;
    drive(
        transport,
        plan,
        ApplicationPlan::action,
        ApplicationPlan::step,
    )
}

enum Phase {
    Advertising(AdvertisementPlan),
    ReadConfig(u8),
    WriteConfig { lane: u8, config: u8 },
    Apply(u8),
    Wait(DpsmPlan),
}

/// One APP_SELECT walk, from advertising reads through SCS0 and DPSM polls.
/// This is the [`activate`] protocol, not permission to change an occupied
/// data path. The owner must establish lane/operation admission before writing.
pub struct ApplicationPlan {
    rev: Rev,
    app_sel_code: u8,
    dp_id: u8,
    max_polls: u32,
    lane_count: u8,
    phase: Phase,
}

/// Plan the same APP_SELECT transfers as [`activate`]. The descriptor and
/// lane range are validated before any staging write is offered.
pub fn plan_activate(
    rev: Rev,
    app_sel_code: u8,
    dp_id: u8,
    max_polls: u32,
) -> Result<ApplicationPlan, AppError> {
    Ok(ApplicationPlan {
        rev,
        app_sel_code,
        dp_id,
        max_polls,
        lane_count: 0,
        phase: Phase::Advertising(AdvertisementPlan::new(rev)?),
    })
}

impl ApplicationPlan {
    /// The exact next transfer. Polling has no implicit delay.
    pub fn action(&self) -> TransferStep<'_> {
        match &self.phase {
            Phase::Advertising(plan) => plan.action(),
            Phase::ReadConfig(lane) => TransferStep::Read(range(
                STAGED_CONTROL_PAGE,
                0,
                SCS0_DP_CONFIG_FIRST_OFFSET + lane,
                1,
            )),
            Phase::WriteConfig { lane, config } => TransferStep::write(
                STAGED_CONTROL_PAGE,
                0,
                SCS0_DP_CONFIG_FIRST_OFFSET + lane,
                std::slice::from_ref(config),
            ),
            Phase::Apply(mask) => TransferStep::write(
                STAGED_CONTROL_PAGE,
                0,
                SCS0_APPLY_DP_INIT_OFFSET,
                std::slice::from_ref(mask),
            ),
            Phase::Wait(plan) => plan.action(),
        }
    }

    /// Reduce the corresponding transfer outcome. No further effects are
    /// offered on a transfer failure, bad receipt, refusal or timeout.
    pub fn step(
        mut self,
        result: Result<TransferResult<'_>, ModuleError>,
    ) -> Result<Walk<Self, ()>, AppError> {
        self.phase = match self.phase {
            Phase::Advertising(plan) => match plan.step(result)? {
                Walk::Next(next) => Phase::Advertising(next),
                Walk::Complete((apps, flat)) => {
                    if flat {
                        return Err(ModuleError::Unsupported.into());
                    }
                    let app = apps
                        .into_iter()
                        .find(|app| app.app_sel_code == self.app_sel_code)
                        .ok_or(AppError::AppCodeNotAdvertised(self.app_sel_code))?;
                    let lane_count = app.host_lane_count;
                    let dp_id = self.dp_id;
                    if lane_count == 0
                        || dp_id >= MAX_HOST_LANES
                        || lane_count > MAX_HOST_LANES - dp_id
                    {
                        return Err(AppError::InvalidLaneRange { dp_id, lane_count });
                    }
                    self.lane_count = lane_count;
                    Phase::ReadConfig(dp_id)
                }
            },
            Phase::ReadConfig(lane) => {
                let old = self.action().accept(result)?[0];
                Phase::WriteConfig {
                    lane,
                    config: (old & 0x01) | (self.app_sel_code << 4) | (self.dp_id << 1),
                }
            }
            Phase::WriteConfig { lane, .. } => {
                self.action().accept(result)?;
                if lane + 1 < self.dp_id + self.lane_count {
                    Phase::ReadConfig(lane + 1)
                } else {
                    Phase::Apply((((1u16 << self.lane_count) - 1) << self.dp_id) as u8)
                }
            }
            Phase::Apply(_) => {
                self.action().accept(result)?;
                if self.max_polls == 0 {
                    return Err(DpsmError::Timeout.into());
                }
                Phase::Wait(DpsmPlan::application_wait(
                    self.rev,
                    self.dp_id,
                    self.max_polls,
                )?)
            }
            Phase::Wait(plan) => match plan.step(result)? {
                Walk::Next(next) => Phase::Wait(next),
                Walk::Complete(_) => return Ok(Walk::Complete(())),
            },
        };
        Ok(Walk::Next(self))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openxcvr_core::{
        error::ModuleError,
        transport::{Transport, I2C_ADDR_MODULE},
    };

    use crate::operation::tests::{assert_same_trace, Transfer};

    const PAGE_01H: u8 = 0x01;
    const PAGE_10H: u8 = 0x10;
    const PAGE_11H: u8 = 0x11;

    struct MockTransport {
        lower: [u8; 128],
        reads: Vec<(u8, u8, usize)>,
        page_01h: [u8; 128],
        page_10h: [u8; 256],
        page_10h_writes: Vec<(u8, u8, Vec<u8>)>,
        page_11h_state: [u8; 4],
        first_poll: Option<[u8; 4]>,
    }

    impl Default for MockTransport {
        fn default() -> Self {
            Self {
                lower: [0u8; 128],
                reads: Vec::new(),
                page_01h: [0u8; 128],
                page_10h: [0u8; 256],
                page_10h_writes: Vec::new(),
                page_11h_state: [0u8; 4],
                first_poll: None,
            }
        }
    }

    impl MockTransport {
        fn with_application(host_interface_code: u8) -> Self {
            let mut transport = Self::default();
            // CMIS 5.3 § 8.2.13: descriptor slot 1 at Lower byte 86.
            transport.lower[86..90].copy_from_slice(&[
                host_interface_code, // host_interface_id (SFF-8024 code)
                0x01,                // media_interface_code
                0x44,                // host_lane_count=4 | media_lane_count=4
                0x01,                // host_lane_assignment_options
            ]);
            transport
        }

        fn with_second_application(mut self, host_interface_code: u8) -> Self {
            // Descriptor slot 9 at Page 01h byte 223 = buf[95].
            self.page_01h[95..99].copy_from_slice(&[
                host_interface_code,
                0x01,
                0x22, // host_lane_count=2 | media_lane_count=2
                0x03,
            ]);
            self
        }

        fn with_initialized_dpsm(mut self) -> Self {
            self.page_11h_state[0] = 0x07;
            self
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
            self.reads.push((page, offset, buf.len()));
            match (page, bank, offset, buf.len()) {
                (0, 0, 2, 1) => buf[0] = self.lower[2],
                (0, 0, 85, 33) => buf.copy_from_slice(&self.lower[85..118]),
                (PAGE_01H, 0, 223, 28) => buf.copy_from_slice(&self.page_01h[95..123]),
                (PAGE_10H, 0, offset, 1) => buf[0] = self.page_10h[offset as usize],
                (PAGE_11H, 0, 128, 4) => {
                    buf.copy_from_slice(&self.first_poll.take().unwrap_or(self.page_11h_state));
                }
                _ => panic!(
                    "unexpected read page=0x{page:02x} bank={bank} offset={offset} len={}",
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
            assert_eq!(page, PAGE_10H);
            self.page_10h[offset as usize..offset as usize + data.len()].copy_from_slice(data);
            self.page_10h_writes.push((bank, offset, data.to_vec()));
            Ok(())
        }

        fn probe(&mut self) -> Result<(), ModuleError> {
            Ok(())
        }
    }

    impl CmisTransport for MockTransport {}

    #[test]
    fn application_driver_and_plan_have_identical_trace() {
        let mut lower = [0; 33];
        lower[1..5].copy_from_slice(&[0x1a, 0x01, 0x44, 0x01]);
        let mut upper = [0; 28];
        upper[..4].copy_from_slice(&[0x06, 0x01, 0x22, 0x03]);
        assert_same_trace(
            || {
                let mut fake = MockTransport::with_application(0x1a)
                    .with_second_application(0x06)
                    .with_initialized_dpsm();
                fake.page_10h[145] = 0xa1;
                fake.page_10h[146] = 0xfe;
                fake.first_poll = Some([0x02, 0, 0, 0]);
                fake
            },
            |fake| activate(fake, Rev::CMIS_5_3, 9, 0, 2),
            plan_activate(Rev::CMIS_5_3, 9, 0, 2).unwrap(),
            ApplicationPlan::action,
            ApplicationPlan::step,
            (
                (),
                &[
                    Transfer::read(0, 0, 2, &[0]),
                    Transfer::read(0, 0, 85, &lower),
                    Transfer::read(1, 0, 223, &upper),
                    Transfer::read(0x10, 0, 145, &[0xa1]),
                    Transfer::write(0x10, 0, 145, &[0x91]),
                    Transfer::read(0x10, 0, 146, &[0xfe]),
                    Transfer::write(0x10, 0, 146, &[0x90]),
                    Transfer::write(0x10, 0, 143, &[0x03]),
                    Transfer::read(0x11, 0, 128, &[0x02, 0, 0, 0]),
                    Transfer::read(0x11, 0, 128, &[0x07, 0, 0, 0]),
                ],
            ),
        );
    }

    #[test]
    fn test_list_advertised() {
        let mut transport = MockTransport::with_application(0x1A);

        assert_eq!(
            list_advertised(&mut transport, Rev::CMIS_5_3).unwrap(),
            vec![Application {
                // AppSelCode is the 1-based descriptor slot number, not the
                // 0x1A SFF-8024 host-interface ID inside the descriptor.
                app_sel_code: 1,
                host_interface_code: 0x1A,
                media_interface_code: 0x01,
                host_lane_count: 4,
                media_lane_count: 4,
                host_lane_assignment_options: 0x01,
            }]
        );
    }

    /// Both descriptor ranges decode through every admitted revision.
    #[test]
    fn test_list_advertised_all_revs() {
        let expected = vec![Application {
            app_sel_code: 1,
            host_interface_code: 0x1A,
            media_interface_code: 0x01,
            host_lane_count: 4,
            media_lane_count: 4,
            host_lane_assignment_options: 0x01,
        }];
        for rev in [
            Rev::CMIS_3_0,
            Rev::CMIS_4_0,
            Rev::CMIS_5_0,
            Rev::CMIS_5_1,
            Rev::CMIS_5_2,
            Rev::CMIS_5_3,
            Rev::CMIS_5_4,
        ] {
            let mut transport = MockTransport::with_application(0x1A).with_second_application(0x21);
            let mut both = expected.clone();
            both.push(Application {
                app_sel_code: 9,
                host_interface_code: 0x21,
                media_interface_code: 1,
                host_lane_count: 2,
                media_lane_count: 2,
                host_lane_assignment_options: 3,
            });
            assert_eq!(
                list_advertised(&mut transport, rev).unwrap(),
                both,
                "rev {rev:?} dispatch diverged"
            );
        }
    }

    #[test]
    fn advertised_slots_keep_their_numbers_across_both_pages() {
        let mut t = MockTransport::with_application(0x1a).with_second_application(0x21);
        t.lower[114..118].copy_from_slice(&[0x1b, 2, 0x11, 0x80]);
        t.page_01h[119..123].copy_from_slice(&[0x22, 3, 0x22, 0x40]);
        let slots = |apps: Vec<Application>| {
            apps.into_iter()
                .map(|app| app.app_sel_code)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            slots(list_advertised(&mut t, Rev::CMIS_5_4).unwrap()),
            [1, 8, 9, 15]
        );
        assert_eq!(t.reads, [(0, 2, 1), (0, 85, 33), (1, 223, 28)]);
        t.lower[2] = 0x80;
        t.reads.clear();
        assert_eq!(
            slots(list_advertised(&mut t, Rev::CMIS_5_4).unwrap()),
            [1, 8]
        );
        assert_eq!(t.reads, [(0, 2, 1), (0, 85, 33)]);
    }

    #[test]
    fn end_of_list_in_lower_memory_prevents_a_continuation_read() {
        let mut t = MockTransport::with_application(0x1a).with_second_application(0x21);
        t.lower[90] = 0xff;
        let apps = list_advertised(&mut t, Rev::CMIS_5_3).unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(t.reads, [(0, 2, 1), (0, 85, 33)]);
    }

    #[test]
    fn list_advertised_refuses_unknown_revisions_before_io() {
        let mut t = MockTransport::default();
        assert!(list_advertised(&mut t, Rev::parse_cmis("5.5").unwrap()).is_err());
        assert!(t.reads.is_empty());
    }

    #[test]
    fn activate_accepts_tx_enabled_terminal_state() {
        for rev in [Rev::CMIS_3_0, Rev::CMIS_5_4] {
            let mut t = MockTransport::with_application(0x1a);
            t.page_11h_state[0] = 0x04; // DPActivated
            activate(&mut t, rev, 1, 0, 1).unwrap();
            assert_eq!(t.page_10h_writes.last(), Some(&(0, 143, vec![0x0f])));
        }
    }

    #[test]
    fn activate_refuses_banked_control_on_flat_memory() {
        let mut t = MockTransport::with_application(0x1a);
        t.lower[2] = 0x80;
        assert!(matches!(
            activate(&mut t, Rev::CMIS_5_3, 1, 0, 1),
            Err(AppError::Transport(ModuleError::Unsupported))
        ));
        assert!(t.page_10h_writes.is_empty());
        assert_eq!(t.reads, [(0, 2, 1), (0, 85, 33)]);
    }

    #[test]
    fn activate_does_not_treat_reserved_cmis_3_0_state_as_initialized() {
        let mut t = MockTransport::with_application(0x1a).with_initialized_dpsm();
        assert!(matches!(
            activate(&mut t, Rev::CMIS_3_0, 1, 0, 1),
            Err(AppError::DpsmFailed(DpsmError::Timeout))
        ));
    }

    #[test]
    fn test_activate_found() {
        let mut transport = MockTransport::with_application(0x1A).with_initialized_dpsm();

        assert!(activate(&mut transport, Rev::CMIS_5_3, 1, 0, 100).is_ok());

        // Slot 1 (AppSelCode 0x1) staged on lanes 0-3 at 145-148 with
        // DataPathID 0, then ApplyDPInit triggered for all four lanes at once.
        assert_eq!(
            transport.page_10h_writes,
            vec![
                (0, 145, vec![0x10]),
                (0, 146, vec![0x10]),
                (0, 147, vec![0x10]),
                (0, 148, vec![0x10]),
                (0, 143, vec![0x0F]),
            ]
        );
    }

    #[test]
    fn test_activate_stages_slot_code_and_data_path_id_per_lane() {
        let mut transport = MockTransport::with_application(0x1A)
            .with_second_application(0x21)
            .with_initialized_dpsm();
        // dp 2 initialized: nibble 2 = low nibble of byte 131 (buf[1]).
        transport.page_11h_state[1] = 0x07;

        assert!(activate(&mut transport, Rev::CMIS_5_3, 9, 2, 100).is_ok());

        // AppSelCode 0x9 (slot) | DataPathID 0x2 (first lane, 0-based).
        assert_eq!(
            transport.page_10h_writes,
            vec![
                (0, 147, vec![0x94]),
                (0, 148, vec![0x94]),
                (0, 143, vec![0x0C]),
            ]
        );
    }

    #[test]
    fn test_activate_rejects_lane_range_beyond_bank() {
        let mut transport = MockTransport::with_application(0x1A).with_initialized_dpsm();

        assert!(matches!(
            activate(&mut transport, Rev::CMIS_5_3, 1, 6, 100),
            Err(AppError::InvalidLaneRange {
                dp_id: 6,
                lane_count: 4
            })
        ));
        assert!(transport.page_10h_writes.is_empty());
    }

    #[test]
    fn test_activate_not_found() {
        let mut transport = MockTransport::with_application(0x1A).with_initialized_dpsm();

        assert!(matches!(
            activate(&mut transport, Rev::CMIS_5_3, 0xFF, 0, 100),
            Err(AppError::AppCodeNotAdvertised(0xFF))
        ));
    }
}
