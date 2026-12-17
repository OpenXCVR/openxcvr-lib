//! Externally executed application selection for exactly reported CMIS 5.3.

use super::{ErrorKind, Standard, StepAction, StepFailure, StepOutcome, Xcvr, XcvrError};
use crate::engine::underneath_effects;
use openxcvr_cmis::{
    adapter::dpsm::DpState,
    application_records::{application_records_from_ranges, ApplicationRange},
    generated::{catalog::CATALOG, CmisConfigStatus, CmisModuleState},
};
use openxcvr_core::{
    field_catalog::{self, FieldEntry, FieldQuery, LaneSelection},
    transport::I2C_ADDR_MODULE,
    types::management::Range,
    Family, Rev,
};
use std::{sync::OnceLock, time::Duration};

const fn range(page: u8, offset: u8, len: u16) -> Range {
    Range {
        address: I2C_ADDR_MODULE,
        page,
        bank: 0,
        offset,
        len,
    }
}

const T_WRITE: Duration = Duration::from_millis(10); // Table 10-4.

/// Schema-derived CMIS 5.3 register coordinates resolved from the generated
/// [`CATALOG`] (Tables 8-5, 8-6, 8-13, 8-20, 8-47, 8-56, 8-60, 8-70, 8-72,
/// 8-83, 8-90, 8-92, 8-96, 8-156 and 8-161). Only bank 0 is admitted.
struct AppSelectLayout {
    header: Range,
    broadcast: Range,
    media_type: Range,
    init_time: Range,
    tx_on_time: Range,
    eq_recall_advertisement: Range,
    unidir_advertisement: Range,
    nad_advertisement: Range,
    scs_nad_page: u8,
    scs_nad_offset: u8,
    acs_nad_page: u8,
    acs_nad_offset: u8,
    scs_page: u8,
    scs_config_offset: u8,
    scs_recall_offset: u8,
    acs_page: u8,
    dp_state_offset: u8,
    config_status_offset: u8,
    active_config_offset: u8,
    hold: Range,
    apply: Range,
    pending: Range,
    descriptors: [Range; 15],
}

fn catalog_entry(page: &str, name: &str, lane: LaneSelection) -> FieldEntry<'static> {
    let entries = field_catalog::resolve(
        &CATALOG,
        Rev::CMIS_5_3,
        &FieldQuery {
            pattern: name,
            page: Some(page),
            lane,
            bank: 0,
        },
    )
    .unwrap_or_else(|err| panic!("CMIS 5.3 catalog missing {page}::{name}: {err}"));
    assert_eq!(
        entries.len(),
        1,
        "CMIS 5.3 catalog query {page}::{name} expected 1 entry, got {}",
        entries.len()
    );
    entries[0]
}

fn span(start: Range, end: Range) -> Range {
    assert_eq!(
        (start.address, start.page, start.bank),
        (end.address, end.page, end.bank),
        "span endpoints must lie on the same page"
    );
    let len = end
        .end()
        .checked_sub(u32::from(start.offset))
        .expect("span end precedes start");
    Range {
        len: len as u16,
        ..start
    }
}

fn layout() -> &'static AppSelectLayout {
    static LAYOUT: OnceLock<AppSelectLayout> = OnceLock::new();
    LAYOUT.get_or_init(|| {
        let cmis_rev = catalog_entry(
            "CmisLowerMemory",
            "cmis_revision",
            LaneSelection::Unspecified,
        );
        let mod_state = catalog_entry(
            "CmisLowerMemory",
            "module_state",
            LaneSelection::Unspecified,
        );
        let scs_nad = catalog_entry(
            "CmisPage18hControlSetExtension",
            "scs0_nad_block_index",
            LaneSelection::One(1),
        );
        let acs_nad = catalog_entry(
            "CmisPage19hStatusExtension",
            "acs_nad_block_index",
            LaneSelection::One(1),
        );
        let scs_config = catalog_entry(
            "CmisPage10hLaneControl",
            "scs0_app_sel_code_lane",
            LaneSelection::One(1),
        );
        let scs_recall = catalog_entry(
            "CmisPage10hLaneControl",
            "scs0_adaptive_input_eq_recall_tx",
            LaneSelection::One(1),
        );
        let dp_state = catalog_entry(
            "CmisPage11hLaneStatus",
            "dp_state_host_lane",
            LaneSelection::One(1),
        );
        let config_status = catalog_entry(
            "CmisPage11hLaneStatus",
            "config_status_lane",
            LaneSelection::One(1),
        );
        let active_config = catalog_entry(
            "CmisPage11hLaneStatus",
            "app_sel_code_lane",
            LaneSelection::One(1),
        );
        let descriptors = std::array::from_fn(|idx| {
            let (page, slot) = if idx < 8 {
                ("CmisLowerMemory", (idx + 1) as u16)
            } else {
                ("CmisPage01hAdvertising", (idx - 7) as u16)
            };
            let first = catalog_entry(page, "host_interface_id_app", LaneSelection::One(slot));
            let last = catalog_entry(
                page,
                "host_lane_assignment_options_app",
                LaneSelection::One(slot),
            );
            span(first.range(), last.range())
        });
        AppSelectLayout {
            header: span(cmis_rev.range(), mod_state.range()),
            broadcast: catalog_entry(
                "CmisLowerMemory",
                "bank_broadcast_enable",
                LaneSelection::Unspecified,
            )
            .range(),
            media_type: catalog_entry("CmisLowerMemory", "media_type", LaneSelection::Unspecified)
                .range(),
            init_time: catalog_entry(
                "CmisPage01hAdvertising",
                "max_duration_dp_init",
                LaneSelection::Unspecified,
            )
            .range(),
            tx_on_time: catalog_entry(
                "CmisPage01hAdvertising",
                "max_duration_dp_tx_turn_on",
                LaneSelection::Unspecified,
            )
            .range(),
            eq_recall_advertisement: catalog_entry(
                "CmisPage01hAdvertising",
                "tx_input_eq_recall_buffers_supported",
                LaneSelection::Unspecified,
            )
            .range(),
            unidir_advertisement: catalog_entry(
                "CmisPage01hAdvertising",
                "unidir_reconfig_supported",
                LaneSelection::Unspecified,
            )
            .range(),
            nad_advertisement: catalog_entry(
                "CmisPage01hAdvertising",
                "nad_banks_supported",
                LaneSelection::Unspecified,
            )
            .range(),
            scs_nad_page: scs_nad.row.page,
            scs_nad_offset: scs_nad.offset as u8,
            acs_nad_page: acs_nad.row.page,
            acs_nad_offset: acs_nad.offset as u8,
            scs_page: scs_config.row.page,
            scs_config_offset: scs_config.offset as u8,
            scs_recall_offset: scs_recall.offset as u8,
            acs_page: dp_state.row.page,
            dp_state_offset: dp_state.offset as u8,
            config_status_offset: config_status.offset as u8,
            active_config_offset: active_config.offset as u8,
            hold: catalog_entry(
                "CmisPage10hLaneControl",
                "dp_deinit_lane",
                LaneSelection::One(1),
            )
            .range(),
            apply: catalog_entry(
                "CmisPage10hLaneControl",
                "scs0_apply_dp_init_lane",
                LaneSelection::One(1),
            )
            .range(),
            pending: catalog_entry(
                "CmisPage11hLaneStatus",
                "dp_init_pending_lane",
                LaneSelection::One(1),
            )
            .range(),
            descriptors,
        }
    })
}

fn descriptor(slot: u8) -> Range {
    layout().descriptors[usize::from(slot - 1)]
}

fn passive_read(standard: Standard, range: Range) -> bool {
    underneath_effects(&CATALOG, standard.decoded_revision, range).is_empty()
}

/// Why application selection stopped. A failure does not undo any writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ApplicationSelectFailure {
    /// The observed revision no longer matches the opened module.
    #[error("The module no longer reports the CMIS revision used for this plan.")]
    RevisionChanged,
    /// The module does not have paged memory.
    #[error("Application selection requires paged memory.")]
    FlatMemory,
    /// The module is not ready to accept configuration.
    #[error("Application selection requires ModuleReady.")]
    ModuleNotReady,
    /// Writes to bank 0 cannot be confined to bank 0.
    #[error("Application selection requires bank broadcast to be disabled.")]
    BankBroadcastEnabled,
    /// The requested classic AppSel is at or after the end of the list.
    #[error("The requested AppSel is not in the advertised classic descriptor list.")]
    ApplicationNotAdvertised,
    /// The placement or count does not match the application advertisement.
    #[error("The first lane or lane count does not match the advertised application.")]
    InvalidLaneAssignment,
    /// A needed transition has no finite advertised upper bound.
    #[error("The module does not advertise finite bounds for DPInit and DPTxTurnOn.")]
    TimingUnavailable,
    /// The lanes are not safe to provision without changing an existing data path.
    #[error("Selection requires unused lanes held in DPDeactivated, no pending configuration and application-default signal settings.")]
    LanesNotReady,
    /// A required NAD block index window was not advertised or could not be read passively.
    #[error("Application selection requires an advertised, passively readable NADBlockIndex on Page {page:02X}h.")]
    NadBlockIndexUnavailable {
        /// CMIS page containing the unavailable fields.
        page: u8,
    },
    /// Apply reported success but a selected lane's active NAD block was not zero.
    #[error("Lane {lane} reported active NADBlockIndex {index}; classic AppSel requires block 0.")]
    ActiveNadBlockIndexMismatch {
        /// One-based host lane.
        lane: u8,
        /// Reported active NAD block index.
        index: u8,
    },
    /// A selected lane reported rejected or unrecognized configuration status.
    #[error("Lane {lane} reported unsuccessful configuration status 0x{status:x}.")]
    ConfigurationFailed {
        /// One-based host lane.
        lane: u8,
        /// Raw configuration status nibble.
        status: u8,
    },
    /// Configuration status and the active control set did not confirm Apply in time.
    #[error("The Apply command was not confirmed within the configuration wait budget.")]
    ConfigurationTimeout,
    /// A selected lane reported a reserved data path state.
    #[error("Lane {lane} reported invalid data path state 0x{state:x}.")]
    InvalidDataPathState {
        /// One-based host lane.
        lane: u8,
        /// Raw data path state nibble.
        state: u8,
    },
    /// A selected lane did not reach DPInitialized or DPActivated in time.
    #[error("The data path did not initialize within the advertised transition budget.")]
    DataPathTimeout,
}

/// Selection read back in the active control set and initialized on the requested lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplicationSelectOutcome {
    /// Standard used for the operation.
    pub standard: Standard,
    /// One-based classic CMIS AppSel code.
    pub application: u8,
    /// Bank 0 host lanes; bit 0 is lane 1.
    pub lane_mask: u8,
}

/// A single externally driven selection. Holds neither transport nor clock.
///
/// Keep the same module and exclusive custody of configuration and banked writes
/// for the entire sequence. The plan releases Deinit only on the selected lanes
/// after provisioning is confirmed. It does not change live Tx controls or
/// guarantee traffic is flowing. After Apply, a lane's terminal ConfigStatus
/// counts only after that lane was observed in ConfigInProgress or the read
/// was issued at least tWRITE after Apply completed. Success also requires
/// matching active settings. A successful read report must contain bytes from
/// the requested page, not a transport fallback. A failure does not imply the
/// module is unchanged; recovery is the caller's responsibility.
pub struct ApplicationSelectStepper {
    standard: Standard,
    application: u8,
    first: u8, // bank-local, zero-based
    count: u8,
    mask: u8,
    phase: Phase,
    action: StepAction<ApplicationSelectOutcome, ApplicationSelectFailure>,
    advertising: Vec<(Range, Vec<u8>)>,
    release: u8,
    config_matches: bool,
    config_in_progress: u8,
    nad_supported: bool,
    eq_recall_supported: bool,
    staged_nad: Vec<u8>,
    staged_recall: Vec<u8>,
    init_budget: Duration,
    state_budget: Duration,
    elapsed: Duration,
}

#[derive(Clone, Copy)]
enum Phase {
    Header,
    Broadcast,
    MediaType,
    Descriptor(u8),
    InitTime,
    TxOnTime,
    EqRecallAdvertisement,
    NadAdvertisement,
    UnidirAdvertisement,
    Hold,
    InitialState,
    InitialConfig,
    InitialActive,
    Pending,
    ExplicitControl,
    InitialActiveNad,
    StagedNad,
    StagedRecall,
    StageNad,
    StageRecall,
    Stage,
    Apply,
    Active,
    ConfigStatus,
    ActiveNad,
    ConfigWait,
    Release,
    State,
    StateWait,
}

/// Plan one classic AppSel on one complete, contiguous data path in bank 0.
/// Lanes are one-based (1–8) in ascending order. Only exactly reported CMIS 5.3
/// is admitted. Preflight uses caller-executed reads before offering any write.
pub fn plan_select_application(
    standard: Standard,
    application: u8,
    lanes: &[u16],
) -> Result<ApplicationSelectStepper, XcvrError> {
    let error = |kind, message| XcvrError::new(kind, Some("application_selection".into()), message);
    if standard.family != Family::Cmis
        || standard.reported_revision != 0x53
        || standard.decoded_revision != Rev::CMIS_5_3
        || standard.assumed
    {
        return Err(error(
            ErrorKind::Unsupported,
            "Application selection requires exactly reported CMIS 5.3.",
        ));
    }
    if !(1..=15).contains(&application) {
        return Err(error(
            ErrorKind::InvalidRequest,
            "Application must be a classic AppSel code (1–15).",
        ));
    }
    let Some((&first, &last)) = lanes.first().zip(lanes.last()).filter(|&(first, last)| {
        (1..=8).contains(first)
            && (1..=8).contains(last)
            && lanes
                .windows(2)
                .all(|pair| pair[1].checked_sub(pair[0]) == Some(1))
    }) else {
        return Err(error(
            ErrorKind::InvalidRequest,
            "Application lanes must be contiguous, ascending and in bank 0 (1–8).",
        ));
    };
    let first = first as u8 - 1;
    let count = last as u8 - first;
    let l = layout();
    let plan = ApplicationSelectStepper {
        standard,
        application,
        first,
        count,
        mask: (((1u16 << count) - 1) << first) as u8,
        phase: Phase::Header,
        action: StepAction::Read { range: l.header },
        advertising: Vec::with_capacity(usize::from(application) + 2),
        release: 0,
        config_matches: false,
        config_in_progress: 0,
        nad_supported: false,
        eq_recall_supported: false,
        staged_nad: Vec::new(),
        staged_recall: Vec::new(),
        init_budget: Duration::ZERO,
        state_budget: Duration::ZERO,
        elapsed: Duration::ZERO,
    };
    let reads = [
        l.header,
        l.broadcast,
        l.media_type,
        l.init_time,
        l.tx_on_time,
        l.eq_recall_advertisement,
        l.unidir_advertisement,
        l.nad_advertisement,
        plan.recall_range(),
        l.hold,
        l.pending,
        plan.nibbles(l.dp_state_offset),
        plan.nibbles(l.config_status_offset),
        plan.lane_bytes(l.acs_page, l.active_config_offset),
        plan.lane_bytes(l.scs_page, l.scs_config_offset),
    ];
    // Lower byte 26 also holds the write-only SoftwareReset trigger. Reading
    // the byte is permitted; only its BankBroadcastEnable bit is interpreted.
    for range in reads.into_iter().chain((1..=application).map(descriptor)) {
        if !passive_read(standard, range) {
            return Err(error(
                ErrorKind::StateChangingRead,
                "Application selection requires passive reads and does not clear any flags.",
            ));
        }
    }
    Ok(plan)
}

impl Xcvr {
    /// Plan application selection without reading, writing or borrowing the handle's source.
    pub fn plan_select_application(
        &self,
        application: u8,
        lanes: &[u16],
    ) -> Result<ApplicationSelectStepper, XcvrError> {
        plan_select_application(self.standard(), application, lanes)
    }
}

impl ApplicationSelectStepper {
    /// The standard under which the actions were planned.
    pub fn standard(&self) -> Standard {
        self.standard
    }

    /// Inspect the one outstanding action. Execute it at most once and report
    /// what happened before executing another. Terminal actions are stable.
    pub fn next_action(&self) -> &StepAction<ApplicationSelectOutcome, ApplicationSelectFailure> {
        &self.action
    }

    /// Report the outcome and elapsed time since the action was issued, including
    /// caller scheduling delay. Apply and Deinit-release timers start at the
    /// completion of the corresponding write. Terminal actions ignore reports.
    pub fn advance(&mut self, outcome: StepOutcome, elapsed: Duration) {
        if self.action.is_terminal() {
            return;
        }
        let result = self.action.accept(outcome, elapsed).and_then(|bytes| {
            let started = self.elapsed;
            self.elapsed = started.saturating_add(elapsed);
            self.advance_phase(bytes, started)
                .map_err(StepFailure::Procedure)
        });
        if let Err(reason) = result {
            let l = layout();
            // A failed or short NAD read cannot establish that the required
            // window is available. Do not treat it as a zero block index.
            let reason = match (&reason, &self.action) {
                (
                    StepFailure::ActionFailed(_) | StepFailure::ReadLength { .. },
                    StepAction::Read { range },
                ) if range.page == l.scs_nad_page || range.page == l.acs_nad_page => {
                    StepFailure::Procedure(ApplicationSelectFailure::NadBlockIndexUnavailable {
                        page: range.page,
                    })
                }
                _ => reason,
            };
            self.action = StepAction::Failure { reason };
        }
    }

    fn lane_bytes(&self, page: u8, offset: u8) -> Range {
        range(page, offset + self.first, u16::from(self.count))
    }

    fn nibbles(&self, offset: u8) -> Range {
        let first_byte = self.first / 2;
        let last_byte = (self.first + self.count - 1) / 2;
        range(
            layout().acs_page,
            offset + first_byte,
            u16::from(last_byte - first_byte + 1),
        )
    }

    fn recall_range(&self) -> Range {
        // Table 8-73: four two-bit lane controls per byte, LSB lane first.
        let l = layout();
        let first = self.first / 4;
        let last = (self.first + self.count - 1) / 4;
        range(
            l.scs_page,
            l.scs_recall_offset + first,
            u16::from(last - first + 1),
        )
    }

    fn lane_codes<'a>(&self, bytes: &'a [u8]) -> impl Iterator<Item = (u8, u8)> + 'a {
        let first = self.first;
        (first..first + self.count).map(move |lane| {
            let byte = bytes[usize::from(lane / 2 - first / 2)];
            (lane + 1, (byte >> (4 * (lane % 2))) & 0xf)
        })
    }

    fn setting(&self) -> u8 {
        (self.application << 4) | (self.first << 1)
    }

    fn config_budget(&self) -> Duration {
        // No independent Apply validation duration is advertised. Bound this
        // pre-release observation conservatively by tWRITE plus the advertised
        // DPInit upper bound; this is a host cutoff, not a module guarantee.
        T_WRITE + self.init_budget
    }

    fn offer(&mut self, phase: Phase) {
        use Phase::*;
        let l = layout();
        let read = |range| StepAction::Read { range };
        let write = |range, bytes| StepAction::Write { range, bytes };
        let wait = |budget: Duration| StepAction::Wait {
            min: Duration::ZERO,
            max: budget - self.elapsed,
        };
        self.phase = phase;
        self.action = match phase {
            Header => read(l.header),
            Broadcast => read(l.broadcast),
            MediaType => read(l.media_type),
            Descriptor(slot) => read(descriptor(slot)),
            InitTime => read(l.init_time),
            TxOnTime => read(l.tx_on_time),
            EqRecallAdvertisement => read(l.eq_recall_advertisement),
            NadAdvertisement => read(l.nad_advertisement),
            UnidirAdvertisement => read(l.unidir_advertisement),
            Hold => read(l.hold),
            InitialState | State => read(self.nibbles(l.dp_state_offset)),
            InitialConfig | ConfigStatus => read(self.nibbles(l.config_status_offset)),
            InitialActive | Active => read(self.lane_bytes(l.acs_page, l.active_config_offset)),
            Pending => read(l.pending),
            ExplicitControl => read(self.lane_bytes(l.scs_page, l.scs_config_offset)),
            InitialActiveNad | ActiveNad => read(self.lane_bytes(l.acs_nad_page, l.acs_nad_offset)),
            StagedNad => read(self.lane_bytes(l.scs_nad_page, l.scs_nad_offset)),
            StagedRecall => read(self.recall_range()),
            StageNad => write(
                self.lane_bytes(l.scs_nad_page, l.scs_nad_offset),
                std::mem::take(&mut self.staged_nad),
            ),
            StageRecall => write(self.recall_range(), std::mem::take(&mut self.staged_recall)),
            Stage => write(
                self.lane_bytes(l.scs_page, l.scs_config_offset),
                vec![self.setting(); usize::from(self.count)],
            ),
            Apply => write(l.apply, vec![self.mask]),
            ConfigWait => StepAction::Wait {
                min: if self.config_in_progress == self.mask {
                    Duration::ZERO
                } else {
                    T_WRITE.saturating_sub(self.elapsed)
                },
                max: self.config_budget() - self.elapsed,
            },
            Release => write(l.hold, vec![self.release]),
            StateWait => wait(self.state_budget),
        };
    }

    fn advance_phase(
        &mut self,
        mut bytes: Vec<u8>,
        started: Duration,
    ) -> Result<(), ApplicationSelectFailure> {
        use ApplicationSelectFailure as Failure;
        use CmisConfigStatus::{ConfigInProgress, ConfigSuccess, ConfigUndefined};
        use Phase::*;
        let l = layout();
        let next = match self.phase {
            Header => {
                if bytes[0] != self.standard.reported_revision {
                    return Err(Failure::RevisionChanged);
                }
                if bytes[1] & 0x80 != 0 {
                    return Err(Failure::FlatMemory);
                }
                if CmisModuleState::from_rev(0x53, (bytes[2] >> 1) & 7)
                    != CmisModuleState::ModuleReady
                {
                    return Err(Failure::ModuleNotReady);
                }
                self.advertising.push((l.header, bytes));
                Broadcast
            }
            Broadcast => {
                if bytes[0] & 0x80 != 0 {
                    return Err(Failure::BankBroadcastEnabled);
                }
                MediaType
            }
            MediaType => {
                self.advertising.push((l.media_type, bytes));
                Descriptor(1)
            }
            Descriptor(slot) => {
                if bytes[0] == 0xff {
                    return Err(Failure::ApplicationNotAdvertised);
                }
                self.advertising.push((descriptor(slot), bytes));
                if slot < self.application {
                    Descriptor(slot + 1)
                } else {
                    self.validate_application()?;
                    InitTime
                }
            }
            InitTime => {
                self.init_budget = transition_bound(bytes[0]).ok_or(Failure::TimingUnavailable)?;
                TxOnTime
            }
            TxOnTime => {
                self.state_budget = self.init_budget
                    + transition_bound(bytes[0]).ok_or(Failure::TimingUnavailable)?;
                EqRecallAdvertisement
            }
            EqRecallAdvertisement => {
                self.eq_recall_supported = matches!((bytes[0] >> 5) & 3, 1 | 2);
                NadAdvertisement
            }
            NadAdvertisement => {
                self.nad_supported = bytes[0] & 0x0f != 0;
                if self.nad_supported {
                    UnidirAdvertisement
                } else {
                    Hold
                }
            }
            UnidirAdvertisement => {
                // §8.17: Page 1Ch support implies Page 18h. §8.18: Page
                // 19h requires unidirectional reconfiguration or ACS VCS
                // overflow. VCS support alone does not establish overflow.
                if bytes[0] & 0x40 == 0 {
                    return Err(Failure::NadBlockIndexUnavailable {
                        page: l.acs_nad_page,
                    });
                }
                for range in [
                    self.lane_bytes(l.scs_nad_page, l.scs_nad_offset),
                    self.lane_bytes(l.acs_nad_page, l.acs_nad_offset),
                ] {
                    if !passive_read(self.standard, range) {
                        return Err(Failure::NadBlockIndexUnavailable { page: range.page });
                    }
                }
                Hold
            }
            Hold => {
                if bytes[0] & self.mask != self.mask {
                    return Err(Failure::LanesNotReady);
                }
                self.release = bytes[0] & !self.mask;
                InitialState
            }
            InitialState => {
                if !self
                    .lane_codes(&bytes)
                    .all(|(_, state)| self.state(state) == DpState::Deactivated)
                {
                    return Err(Failure::LanesNotReady);
                }
                InitialConfig
            }
            InitialConfig => {
                // §6.2.4.3 and Table 8-91: previous results, including
                // rejections, do not prevent Apply; ConfigInProgress does.
                if self
                    .lane_codes(&bytes)
                    .any(|(_, code)| CmisConfigStatus::from_rev(0x53, code) == ConfigInProgress)
                {
                    return Err(Failure::LanesNotReady);
                }
                InitialActive
            }
            InitialActive => {
                if bytes.iter().any(|byte| byte >> 4 != 0) {
                    return Err(Failure::LanesNotReady);
                }
                Pending
            }
            Pending => {
                if bytes[0] & self.mask != 0 {
                    return Err(Failure::LanesNotReady);
                }
                ExplicitControl
            }
            ExplicitControl => {
                if bytes.iter().any(|byte| byte & 1 != 0) {
                    return Err(Failure::LanesNotReady);
                }
                if self.nad_supported {
                    InitialActiveNad
                } else if self.eq_recall_supported {
                    StagedRecall
                } else {
                    Stage
                }
            }
            // Confirm that the ACS window is readable before staging anything.
            InitialActiveNad => StagedNad,
            StagedNad => {
                for byte in &mut bytes {
                    *byte &= 0xf0; // Table 8-156: preserve reserved bits 7–4.
                }
                self.staged_nad = bytes;
                if self.eq_recall_supported {
                    StagedRecall
                } else {
                    StageNad
                }
            }
            StagedRecall => {
                for lane in self.first..self.first + self.count {
                    bytes[usize::from(lane / 4 - self.first / 4)] &= !(3 << (2 * (lane % 4)));
                }
                self.staged_recall = bytes;
                if self.nad_supported {
                    StageNad
                } else {
                    StageRecall
                }
            }
            StageNad => {
                if self.eq_recall_supported {
                    StageRecall
                } else {
                    Stage
                }
            }
            StageRecall => Stage,
            Stage => Apply,
            Apply => {
                self.elapsed = Duration::ZERO;
                Active
            }
            Active => {
                if self.elapsed > self.config_budget() {
                    return Err(Failure::ConfigurationTimeout);
                }
                self.config_matches = bytes.iter().all(|&byte| byte == self.setting());
                ConfigStatus
            }
            ConfigStatus => {
                if self.elapsed > self.config_budget() {
                    return Err(Failure::ConfigurationTimeout);
                }
                // A terminal status can be from the previous Apply until
                // this lane has shown ConfigInProgress (§8.10.5), or until
                // the status read was issued after tWRITE (Table 10-4).
                // A read that merely *returns* after tWRITE may be stale.
                let mut success = self.config_matches;
                for (lane, status) in self.lane_codes(&bytes) {
                    let bit = 1 << (lane - 1);
                    let status_kind = CmisConfigStatus::from_rev(0x53, status);
                    if status_kind == ConfigInProgress {
                        self.config_in_progress |= bit;
                        success = false;
                    } else if status_kind == ConfigUndefined
                        || (started < T_WRITE && self.config_in_progress & bit == 0)
                    {
                        success = false;
                    } else if status_kind != ConfigSuccess {
                        return Err(Failure::ConfigurationFailed { lane, status });
                    }
                }
                if success {
                    if self.nad_supported {
                        ActiveNad
                    } else {
                        Release
                    }
                } else if self.elapsed < self.config_budget() {
                    ConfigWait
                } else {
                    return Err(Failure::ConfigurationTimeout);
                }
            }
            ConfigWait => Active,
            ActiveNad => {
                if self.elapsed > self.config_budget() {
                    return Err(Failure::ConfigurationTimeout);
                }
                for (i, byte) in bytes.into_iter().enumerate() {
                    let index = byte & 0x0f;
                    if index != 0 {
                        return Err(Failure::ActiveNadBlockIndexMismatch {
                            lane: self.first + i as u8 + 1,
                            index,
                        });
                    }
                }
                Release
            }
            Release => {
                self.elapsed = Duration::ZERO;
                State
            }
            State => {
                if self.elapsed > self.state_budget {
                    return Err(Failure::DataPathTimeout);
                }
                let mut ready = true;
                for (lane, state) in self.lane_codes(&bytes) {
                    match self.state(state) {
                        DpState::Initialized | DpState::Activated => (),
                        DpState::Unknown(_) => {
                            return Err(Failure::InvalidDataPathState { lane, state })
                        }
                        _ => ready = false,
                    }
                }
                if ready {
                    self.action = StepAction::Finished {
                        outcome: ApplicationSelectOutcome {
                            standard: self.standard,
                            application: self.application,
                            lane_mask: self.mask,
                        },
                    };
                    return Ok(());
                }
                if self.elapsed >= self.state_budget {
                    return Err(Failure::DataPathTimeout);
                }
                StateWait
            }
            StateWait => State,
        };
        self.offer(next);
        Ok(())
    }

    fn state(&self, raw: u8) -> DpState {
        DpState::from_nibble_for_rev(raw, self.standard.decoded_revision)
    }

    fn validate_application(&mut self) -> Result<(), ApplicationSelectFailure> {
        use ApplicationSelectFailure as Failure;
        let ranges = std::mem::take(&mut self.advertising);
        let supplied: Vec<_> = ranges
            .iter()
            .map(|(range, bytes)| ApplicationRange {
                range: *range,
                bytes,
            })
            .collect();
        let records = application_records_from_ranges(self.standard.decoded_revision, &supplied)
            .map_err(|_| Failure::ApplicationNotAdvertised)?;
        let application = records.slots[usize::from(self.application - 1)]
            .application
            .as_ref()
            .ok_or(Failure::ApplicationNotAdvertised)?;
        if application.host_lane_count != self.count
            || application.host_lane_assignment_options & (1 << self.first) == 0
        {
            return Err(Failure::InvalidLaneAssignment);
        }
        Ok(())
    }
}

fn transition_bound(byte: u8) -> Option<Duration> {
    // CMIS 5.3 Table 8-48: finite bin upper edges, in milliseconds.
    // 0xD has no upper edge; 0xE and 0xF do not give a duration.
    const UPPER_MS: [u64; 13] = [
        1, 5, 10, 50, 100, 500, 1_000, 5_000, 10_000, 60_000, 300_000, 600_000, 3_000_000,
    ];
    UPPER_MS
        .get(usize::from(byte & 0xf))
        .copied()
        .map(Duration::from_millis)
}
