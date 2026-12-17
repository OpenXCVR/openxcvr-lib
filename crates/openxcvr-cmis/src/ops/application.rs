use std::{error::Error, fmt};

use openxcvr_core::{error::ModuleError, Rev};

use crate::{
    adapter::dpsm::{DpState, DpsmError},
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
const LANE_STATUS_PAGE: u8 = 0x11;
/// DPStateHostLane<1..8> packed nibbles (CMIS 5.3 § 8.10.2, Table 8-85).
const DP_STATE_OFFSET: u8 = 128;
/// ConfigStatusLane<1..8> packed nibbles (CMIS 5.3 § 8.10.5, Table 8-90).
const CONFIG_STATUS_OFFSET: u8 = 202;
const MAX_HOST_LANES: u8 = 8;
// Page 01h MediaLaneAssignmentOptionsApp<app>, CMIS 5.3 §8.4.14
// (schemas/cmis/fields/page-01h-advertising-part-10.yaml).
const MEDIA_ASSIGNMENT_PAGE: u8 = 1;
const MEDIA_ASSIGNMENT_FIRST_OFFSET: u8 = 176;

/// Why an application configuration failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum AppError {
    /// The transport read or write failed; the original `ModuleError` is
    /// preserved as the error source instead of being flattened to text.
    Transport(ModuleError),
    /// The AppSel code is not one of the advertised descriptors.
    AppCodeNotAdvertised(u8),
    /// First host lane outside the one-based API range 1–8.
    InvalidFirstHostLane(u8),
    /// The descriptor does not advertise this first host lane (one-based).
    HostStartNotAdvertised {
        /// Requested AppSel code.
        app_sel_code: u8,
        /// Requested one-based first lane.
        first_host_lane: u8,
    },
    /// The host span does not fit the module's reported lane count.
    InsufficientHostLanes {
        /// Last host lane the application would need (one-based).
        last_host_lane: u8,
        /// Number of host lanes reported for this bank.
        available: u8,
    },
    /// No rank-paired media start, or the media span does not fit.
    InvalidMediaPlacement {
        /// Advertised media lane count for this application.
        lane_count: u8,
        /// Rank-paired one-based first media lane, if advertised.
        first_media_lane: Option<u8>,
        /// Number of media lanes reported for this bank.
        available: u8,
    },
    /// A reserved data path ID or its host/media lanes overlap the request.
    DataPathConflict {
        /// The conflicting data path's one-based first host lane.
        first_host_lane: u8,
    },
    /// The requested lane count is zero or the host span exceeds the bank.
    InvalidLaneRange {
        /// The data path that was configured.
        dp_id: u8,
        /// The lane count that exceeded it.
        lane_count: u8,
    },
    /// The data-path state machine failed; the original error is the source.
    DpsmFailed(DpsmError),
    /// The module rejected the staged Data Path configuration command in
    /// `ConfigStatusLane<lane>` (Page 11h:202–205).
    ConfigRejected {
        /// One-based host lane whose `ConfigStatusLane` reported rejection.
        lane: u8,
        /// Raw 4-bit CMIS `ConfigStatus` code (e.g. `0x02`..`0x0b`, `0x0d`..`0x0f`).
        status: u8,
    },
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
                "invalid host span at bank index {dp_id} with {lane_count} lanes"
            ),
            Self::InvalidFirstHostLane(lane) => write!(f, "first host lane {lane} is outside 1–8"),
            Self::HostStartNotAdvertised { app_sel_code, first_host_lane } => write!(
                f, "application {app_sel_code} does not advertise host lane {first_host_lane}"
            ),
            Self::InsufficientHostLanes { last_host_lane, available } => write!(
                f, "application needs host lane {last_host_lane}, but only {available} are available"
            ),
            Self::InvalidMediaPlacement { lane_count, first_media_lane, available } => write!(
                f, "invalid placement of {lane_count} media lanes from {first_media_lane:?} with {available} available"
            ),
            Self::DataPathConflict { first_host_lane } => write!(
                f, "application overlaps the reservation at host lane {first_host_lane}"
            ),
            Self::DpsmFailed(err) => write!(f, "application DPSM activation failed: {err}"),
            Self::ConfigRejected { lane, status } => write!(
                f,
                "application configuration rejected on host lane {lane} (ConfigStatus 0x{status:x})"
            ),
        }
    }
}

impl Error for AppError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            Self::DpsmFailed(err) => Some(err),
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
        // Unlike kmod's bind-time slot table, stop at the End of List
        // marker (CMIS 5.3 §8.2.13, Table 8-23; §8.4.15, Table 8-59).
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
    MediaAssignment { app: Application, host_mask: u8 },
    ReadConfig(u8),
    WriteConfig { lane: u8, config: u8 },
    Apply(u8),
    WaitConfigStatus { remaining: u32 },
    WaitDpState { remaining: u32 },
}

/// Host and media lanes occupied by one data path in bank 0. Masks use bit
/// 0 for lane 1. The caller supplies both in-flight reservations and other
/// configured paths (CMIS 5.3 §6.2.2 requires independent paths not to share
/// lanes; kmod's dispatch check alone tests only its busy reservations).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OccupiedDataPath {
    /// The one-based first host lane, also the kmod-facing data path ID.
    pub first_host_lane: u8,
    /// Host lanes held by this reservation.
    pub host_mask: u8,
    /// Media lanes held by this reservation.
    pub media_mask: u8,
}

struct PlacementFacts {
    host_lanes: u8,
    media_lanes: u8,
    occupied: Vec<OccupiedDataPath>,
}

/// One APP_SELECT walk, from advertising reads through SCS0 and DPSM polls.
/// The owner retains power/lifecycle admission, exclusive custody of the
/// supplied observations/reservations, and live configuration authority.
pub struct ApplicationPlan {
    rev: Rev,
    app_sel_code: u8,
    dp_id: u8,
    max_polls: u32,
    lane_count: u8,
    placement: Option<PlacementFacts>,
    phase: Phase,
}

/// Legacy zero-based [`activate`] plan: checks the advertised host start
/// and bank bounds. This signature cannot check actual lane counts, media
/// placement or reservations. Use [`plan_activate_at`] for managed admission.
pub fn plan_activate(
    rev: Rev,
    app_sel_code: u8,
    dp_id: u8,
    max_polls: u32,
) -> Result<ApplicationPlan, AppError> {
    new_activation(rev, app_sel_code, dp_id, max_polls, None)
}

/// Plan explicit bank-0 APP_SELECT with kmod placement checks. `first_host_lane`
/// is one-based (1–8), as in `XCVR_IOC_CMIS_APP_SELECT`. The CMIS register's
/// DataPathID is zero-based (CMIS 5.3 §8.9.3.2, Table 8-71).
///
/// Supply the real host/media lane counts and all occupied data paths
/// for the same bank and generation, including in-flight reservations. The owner
/// keeps these facts valid until execution ends; this plan does not reserve or
/// deconfigure lanes.
pub fn plan_activate_at(
    rev: Rev,
    app_sel_code: u8,
    first_host_lane: u8,
    max_polls: u32,
    host_lanes: u8,
    media_lanes: u8,
    occupied: &[OccupiedDataPath],
) -> Result<ApplicationPlan, AppError> {
    if !(1..=15).contains(&app_sel_code) {
        return Err(AppError::AppCodeNotAdvertised(app_sel_code));
    }
    if !(1..=MAX_HOST_LANES).contains(&first_host_lane) {
        return Err(AppError::InvalidFirstHostLane(first_host_lane));
    }
    new_activation(
        rev,
        app_sel_code,
        first_host_lane - 1,
        max_polls,
        Some(PlacementFacts {
            host_lanes,
            media_lanes,
            occupied: occupied.to_vec(),
        }),
    )
}

fn new_activation(
    rev: Rev,
    app_sel_code: u8,
    dp_id: u8,
    max_polls: u32,
    placement: Option<PlacementFacts>,
) -> Result<ApplicationPlan, AppError> {
    Ok(ApplicationPlan {
        rev,
        app_sel_code,
        dp_id,
        max_polls,
        lane_count: 0,
        placement,
        phase: Phase::Advertising(AdvertisementPlan::new(rev)?),
    })
}

impl ApplicationPlan {
    /// The exact next transfer. Polling has no implicit delay.
    pub fn action(&self) -> TransferStep<'_> {
        match &self.phase {
            Phase::Advertising(plan) => plan.action(),
            Phase::MediaAssignment { .. } => TransferStep::Read(range(
                MEDIA_ASSIGNMENT_PAGE,
                0,
                MEDIA_ASSIGNMENT_FIRST_OFFSET + self.app_sel_code - 1,
                1,
            )),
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
            Phase::WaitConfigStatus { remaining } => TransferStep::Poll {
                range: range(LANE_STATUS_PAGE, 0, CONFIG_STATUS_OFFSET, 4),
                remaining: *remaining,
            },
            Phase::WaitDpState { remaining } => TransferStep::Poll {
                range: range(LANE_STATUS_PAGE, 0, DP_STATE_OFFSET, 4),
                remaining: *remaining,
            },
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
                    if dp_id >= MAX_HOST_LANES {
                        return Err(AppError::InvalidLaneRange { dp_id, lane_count });
                    }
                    if app.host_lane_assignment_options & (1 << dp_id) == 0 {
                        return Err(AppError::HostStartNotAdvertised {
                            app_sel_code: self.app_sel_code,
                            first_host_lane: dp_id + 1,
                        });
                    }
                    let last_host_lane = dp_id + lane_count;
                    if lane_count == 0 || last_host_lane > MAX_HOST_LANES {
                        return Err(AppError::InvalidLaneRange { dp_id, lane_count });
                    }
                    self.lane_count = lane_count;
                    if let Some(facts) = &self.placement {
                        if last_host_lane > facts.host_lanes {
                            return Err(AppError::InsufficientHostLanes {
                                last_host_lane,
                                available: facts.host_lanes,
                            });
                        }
                        Phase::MediaAssignment {
                            app,
                            host_mask: lane_mask(dp_id, lane_count),
                        }
                    } else {
                        Phase::ReadConfig(dp_id)
                    }
                }
            },
            Phase::MediaAssignment { ref app, host_mask } => {
                let media_options = self.action().accept(result)?[0];
                let facts = self.placement.as_ref().expect("checked placement");
                // CMIS 5.3 Table 8-58: pair successive advertised host and
                // media starting positions by rank, not by lane number.
                let rank = (app.host_lane_assignment_options & ((1 << self.dp_id) - 1)).count_ones()
                    as usize;
                let media_start = (0..8)
                    .filter(|bit| media_options & (1 << bit) != 0)
                    .nth(rank);
                let media_count = app.media_lane_count;
                let start = media_start
                    .filter(|&start| {
                        media_count != 0
                            && start + media_count <= MAX_HOST_LANES.min(facts.media_lanes)
                    })
                    .ok_or(AppError::InvalidMediaPlacement {
                        lane_count: media_count,
                        first_media_lane: media_start.map(|start| start + 1),
                        available: facts.media_lanes,
                    })?;
                let media_mask = lane_mask(start, media_count);
                if let Some(other) = facts.occupied.iter().find(|other| {
                    other.first_host_lane == self.dp_id + 1
                        || (other.host_mask & host_mask) != 0
                        || (other.media_mask & media_mask) != 0
                }) {
                    return Err(AppError::DataPathConflict {
                        first_host_lane: other.first_host_lane,
                    });
                }
                Phase::ReadConfig(self.dp_id)
            }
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
                    Phase::Apply(lane_mask(self.dp_id, self.lane_count))
                }
            }
            Phase::Apply(_) => {
                self.action().accept(result)?;
                if self.max_polls == 0 {
                    return Err(DpsmError::Timeout.into());
                }
                Phase::WaitConfigStatus {
                    remaining: self.max_polls,
                }
            }
            Phase::WaitConfigStatus { mut remaining } => {
                let bytes = self.action().accept(result)?;
                let mut all_succeeded = true;
                // `self.dp_id` and `self.dp_id + self.lane_count` are validated
                // 0-based bank-local host lane indices (0..8, bank 0) in
                // `Phase::Advertising`; ConfigStatusLane<lane> (Page 11h:202-205)
                // packs lane (2k) in low nibble and lane (2k+1) in high nibble.
                for lane in self.dp_id..self.dp_id + self.lane_count {
                    let raw = lane_nibble(bytes, lane)?;
                    match raw {
                        0x01 => {}                            // ConfigSuccess
                        0x00 | 0x0c => all_succeeded = false, // ConfigUndefined / ConfigInProgress
                        status => {
                            return Err(AppError::ConfigRejected {
                                lane: lane + 1,
                                status,
                            });
                        }
                    }
                }
                if all_succeeded {
                    Phase::WaitDpState {
                        remaining: self.max_polls,
                    }
                } else {
                    remaining -= 1;
                    if remaining == 0 {
                        return Err(DpsmError::Timeout.into());
                    }
                    Phase::WaitConfigStatus { remaining }
                }
            }
            Phase::WaitDpState { mut remaining } => {
                let bytes = self.action().accept(result)?;
                let mut all_ready = true;
                for lane in self.dp_id..self.dp_id + self.lane_count {
                    let raw = lane_nibble(bytes, lane)?;
                    let state = DpState::from_nibble_for_rev(raw, self.rev);
                    all_ready &= matches!(state, DpState::Activated | DpState::Initialized);
                }
                if all_ready {
                    return Ok(Walk::Complete(()));
                }
                remaining -= 1;
                if remaining == 0 {
                    return Err(DpsmError::Timeout.into());
                }
                Phase::WaitDpState { remaining }
            }
        };
        Ok(Walk::Next(self))
    }
}

/// Extract the 4-bit nibble for a 0-based bank-local host lane (`0..8`) from a
/// 4-byte CMIS packed lane register (`ConfigStatusLane` or `DPStateHostLane`).
fn lane_nibble(bytes: &[u8], lane: u8) -> Result<u8, AppError> {
    let byte = bytes
        .get(usize::from(lane / 2))
        .copied()
        .ok_or(AppError::InvalidLaneRange {
            dp_id: lane,
            lane_count: 1,
        })?;
    Ok((byte >> ((lane % 2) * 4)) & 0x0f)
}

fn lane_mask(start: u8, count: u8) -> u8 {
    (((1u16 << count) - 1) << start) as u8
}

#[cfg(test)]
#[path = "application_tests.rs"]
mod tests;
