//! Caller-executed controls. The pure planner uses a fresh supplied snapshot;
//! its acquisition plan only asks for passive control and advertisement bytes.
use super::{handle, pure, Concept, ErrorKind, ReadRequest, Standard, Xcvr, XcvrError};
use crate::{
    catalog::{self, FieldEntry, FieldQuery, LaneSelection},
    generated::unified::Binding,
    observation::{self, PlannedRead},
    raw::WriteBytes,
    raw_write::{self, RawReadback, RawWriteStep, RawWriteVerdict},
};
use openxcvr_cmis::{
    adapter::msm::Msm,
    generated::{
        fsm::cmis_module_state_machine::CmisModuleStateSpace, CmisConfigStatus, CmisDataPathState,
        CmisModuleState, Sff8024HostElectricalInterface,
    },
    ops::application::can_provision_unused_lane,
};
use openxcvr_core::{
    field_catalog::{AccessKind, CatalogError},
    fsm::plan_path,
    observation::{evaluate_presence, field_raw_code, prerequisite_raw_code, PresenceOutcome},
    types::management::{Range, Snapshot},
    Family,
};
use openxcvr_sff8636::generated::Sff8024Identifier;
use openxcvr_transports::bus::Address7;

/// One-based lane across banks, or every lane in the advertised control banks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlLanes {
    /// One lane, numbered from one.
    Lane(u16),
    /// All addressable instances of the control.
    All,
}

/// A pure planning request. Application lanes describe one complete data path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlRequest<'a> {
    /// Set or clear the software transmitter-disable request.
    TxDisable(ControlLanes, bool),
    /// Request or release software low-power mode, not the hardware signal.
    LowPower(bool),
    /// Trigger a module software reset.
    Reset,
    /// Provision one advertised application without waiting for a data path.
    ProvisionApplication {
        /// One-based classic AppSel descriptor slot, not an interface code.
        app_sel: u8,
        /// Contiguous one-based host lanes in one bank, in ascending order.
        lanes: &'a [u16],
    },
}

/// A transport write to execute at exactly the given coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlWrite {
    /// Address, bank, page, offset, and length in `Transport` conventions.
    pub range: ReadRequest,
    /// Bytes to send, in wire order.
    pub bytes: Vec<u8>,
}

/// A passive confirmation. Only the bits set in `mask` are compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlConfirmation {
    /// Address, bank, page, offset, and length in `Transport` conventions.
    pub range: ReadRequest,
    /// Mask selecting the bits that answer the request.
    pub mask: u8,
    /// Expected byte after masking.
    pub expected: u8,
}

/// An ordered write batch and its passive confirmations. It owns no executor.
///
/// Keep the same module and exclusive control of its relevant registers from
/// acquisition through execution; a plan is not a fence, retry, or permission
/// to write. Confirmations check documented register values, not physical
/// output. A readback that already matched at acquisition cannot confirm a
/// plan: it provides no evidence that the writes reached the module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlPlan {
    /// Revision provenance of the plan.
    pub standard: Standard,
    writes: Vec<ControlWrite>,
    confirmations: Vec<ControlConfirmation>,
    distinguishable: bool,
}

impl ControlPlan {
    /// Writes in the order the caller must execute them.
    pub fn writes(&self) -> &[ControlWrite] {
        &self.writes
    }

    /// Reads to make after the writes, when the caller can observe the result.
    pub fn confirmations(&self) -> &[ControlConfirmation] {
        &self.confirmations
    }

    /// Compare exact-length observations in confirmation order. Missing,
    /// extra, short, or mismatching observations do not confirm the plan.
    /// Neither does a match the acquisition already satisfied.
    pub fn check(&self, readback: &[Vec<u8>]) -> bool {
        self.distinguishable && self.holds(readback)
    }

    /// Like [`Self::check`], without asking whether the writes caused the match.
    pub(super) fn holds(&self, readback: &[Vec<u8>]) -> bool {
        self.confirmations.len() == readback.len()
            && self.confirmations.iter().zip(readback).all(|(c, bytes)| {
                let [byte] = bytes.as_slice() else {
                    return false;
                };
                let Some(range) = confirmation_range(c.range) else {
                    return false;
                };
                raw_write::classify_readback(
                    range,
                    &[c.expected],
                    RawReadback::Bytes(&[byte & c.mask]),
                ) == RawWriteVerdict::Stored
            })
    }
}

// ReadRequest uses transport addresses, but the pure readback uses catalog ranges.
fn confirmation_range(request: ReadRequest) -> Option<Range> {
    Some(Range {
        address: Address7::from_legacy(request.slave_addr).ok()?.get(),
        bank: request.bank,
        page: request.page,
        offset: request.offset,
        len: 1,
    })
}

/// The next passive acquisition round for a pure control request. An empty
/// round means the same supplied view can produce a concrete plan.
pub fn control_read_plan(
    standard: Standard,
    request: ControlRequest<'_>,
    view: &Snapshot,
) -> Result<pure::ReadPlan, XcvrError> {
    control_read_plan_with_layout(standard, request, view, None)
}

/// Produce a plan from the same fresh observations used by `control_read_plan`.
/// This function never acquires bytes on its own.
pub fn control_plan(
    standard: Standard,
    request: ControlRequest<'_>,
    view: &Snapshot,
) -> Result<ControlPlan, XcvrError> {
    build(standard, request, view, None).map_err(|e| e.into_error(request))
}

/// Pure software transmitter disable plan over supplied bytes.
pub fn plan_tx_disable(
    standard: Standard,
    view: &Snapshot,
    lanes: ControlLanes,
    on: bool,
) -> Result<ControlPlan, XcvrError> {
    control_plan(standard, ControlRequest::TxDisable(lanes, on), view)
}

/// Pure software low-power request plan over supplied bytes.
/// See [`Xcvr::plan_low_power`] for the SFF-8636 override behavior.
pub fn plan_low_power(
    standard: Standard,
    view: &Snapshot,
    on: bool,
) -> Result<ControlPlan, XcvrError> {
    control_plan(standard, ControlRequest::LowPower(on), view)
}

/// Pure software reset plan over supplied bytes.
/// See [`Xcvr::plan_reset`] for the required reset evidence.
pub fn plan_reset(standard: Standard, view: &Snapshot) -> Result<ControlPlan, XcvrError> {
    control_plan(standard, ControlRequest::Reset, view)
}

/// Pure single-exchange application provision plan over supplied bytes.
pub fn plan_application_provision(
    standard: Standard,
    view: &Snapshot,
    app_sel: u8,
    lanes: &[u16],
) -> Result<ControlPlan, XcvrError> {
    control_plan(
        standard,
        ControlRequest::ProvisionApplication { app_sel, lanes },
        view,
    )
}

impl Xcvr {
    /// Plan a software transmitter-disable change; no write is executed.
    pub fn plan_tx_disable(
        &mut self,
        lanes: ControlLanes,
        on: bool,
    ) -> Result<ControlPlan, XcvrError> {
        self.plan_control(ControlRequest::TxDisable(lanes, on))
    }

    /// Plan a software low-power request; no write is executed.
    ///
    /// On SFF-8636 QSFP, `false` selects software high power: Power_set is
    /// cleared, Power_override remains enabled, and the power-class enable
    /// bits are preserved. This does not return control to the LPMode pin.
    /// On microQSFP, only the directly defined Low Power Mode bit is changed.
    pub fn plan_low_power(&mut self, on: bool) -> Result<ControlPlan, XcvrError> {
        self.plan_control(ControlRequest::LowPower(on))
    }

    /// Plan a software reset; no write is executed.
    ///
    /// To distinguish reset defaults from unchanged input, the plan needs a
    /// control away from its reset default: on QSFP (SFF-8636) Power_override
    /// set, on microQSFP Low Power Mode released (byte 93 bit 1 clear), and on
    /// CMIS LowPwrRequestSW set, except in ModuleFault, which only reset
    /// leaves. A `plan_low_power` plan applied first provides that evidence.
    /// If it is absent, the call returns `ErrorKind::Unsupported`, naming the
    /// remedy, rather than claiming a reset from a readback that could be
    /// unchanged.
    pub fn plan_reset(&mut self) -> Result<ControlPlan, XcvrError> {
        self.plan_control(ControlRequest::Reset)
    }

    /// Plan provisioning an advertised AppSel on one unused, already
    /// deactivated data path: the single-exchange part of application
    /// selection. Active reconfiguration, commissioning and procedures that
    /// need waits are not part of this call; `plan_select_application` is the
    /// stepper that selects, applies and waits for the data path.
    pub fn plan_application_provision(
        &mut self,
        app_sel: u8,
        lanes: &[u16],
    ) -> Result<ControlPlan, XcvrError> {
        self.plan_control(ControlRequest::ProvisionApplication { app_sel, lanes })
    }

    fn plan_control(&mut self, request: ControlRequest<'_>) -> Result<ControlPlan, XcvrError> {
        let standard = self.standard();
        let flat = self.flat_memory;
        let source = self.source.as_mut().ok_or_else(|| {
            request.error(
                ErrorKind::InvalidRequest,
                "Use the pure control planner with supplied bytes.",
            )
        })?;
        let view = handle::acquire(source, Some(standard.family), |view| {
            control_read_plan_with_layout(standard, request, view, flat)
        })?;
        build(standard, request, &view, flat).map_err(|e| e.into_error(request))
    }
}

impl ControlRequest<'_> {
    fn concept(self) -> Concept {
        match self {
            Self::TxDisable(..) => Concept::TxDisableControl,
            Self::LowPower(..) => Concept::LowPowerControl,
            Self::Reset => Concept::SoftwareResetControl,
            Self::ProvisionApplication { .. } => Concept::StagedApplicationCode,
        }
    }

    fn error(self, kind: ErrorKind, message: impl Into<String>) -> XcvrError {
        XcvrError::new(kind, Some(self.concept().name().into()), message)
    }
}

enum Pending {
    Read(PlannedRead),
    Error(XcvrError),
}

impl From<XcvrError> for Pending {
    fn from(error: XcvrError) -> Self {
        Self::Error(error)
    }
}

impl Pending {
    fn into_error(self, request: ControlRequest<'_>) -> XcvrError {
        match self {
            Self::Read(read) => pure::missing(read.purpose),
            Self::Error(error) if error.subject().is_none() => {
                request.error(error.kind(), error.message())
            }
            Self::Error(error) => error,
        }
    }
}

type Planning<T> = Result<T, Pending>;

fn control_read_plan_with_layout(
    standard: Standard,
    request: ControlRequest<'_>,
    view: &Snapshot,
    flat: Option<bool>,
) -> Result<pure::ReadPlan, XcvrError> {
    let reads = match build(standard, request, view, flat) {
        Ok(_) => Vec::new(),
        Err(Pending::Read(read)) => vec![read],
        Err(error) => return Err(error.into_error(request)),
    };
    Ok(pure::ReadPlan {
        standard: Some(standard),
        reads,
    })
}

fn build(
    standard: Standard,
    request: ControlRequest<'_>,
    view: &Snapshot,
    flat: Option<bool>,
) -> Planning<ControlPlan> {
    view.validate().map_err(pure::input)?;
    let bindings = pure::bound(standard)?;
    if standard.assumed {
        return Err(request
            .error(
                ErrorKind::Unsupported,
                "Controls are refused under an assumed revision.",
            )
            .into());
    }
    let catalog = catalog::family_catalog(standard.family).ok_or_else(|| {
        request.error(ErrorKind::Unsupported, "No catalog supplies this control.")
    })?;
    let builder = Builder {
        standard,
        request,
        view,
        flat,
        bindings,
        catalog,
    };
    let (binding, entries) = builder.bound(request.concept())?;
    if matches!(request, ControlRequest::TxDisable(ControlLanes::Lane(0), _)) {
        return Err(builder.invalid("Lane numbers start at one."));
    }
    if builder.byte(pure::revision_range(standard.family), "revision")?
        != standard.reported_revision
    {
        return Err(request
            .error(
                ErrorKind::InvalidData,
                "The supplied revision no longer matches the opened standard.",
            )
            .into());
    }
    let mut plan = ControlPlan {
        standard,
        writes: Vec::new(),
        confirmations: Vec::new(),
        distinguishable: false,
    };
    match request {
        ControlRequest::TxDisable(lanes, on) => {
            builder.tx_disable(&mut plan, binding, &entries, lanes, on)?
        }
        ControlRequest::LowPower(on) => {
            let entry = builder.one(&entries)?;
            builder.admit(&entry, Some(binding))?;
            builder.low_power(&mut plan, entry, on)?;
        }
        ControlRequest::Reset => {
            let entry = builder.one(&entries)?;
            builder.admit(&entry, Some(binding))?;
            builder.reset(&mut plan, entry)?;
        }
        ControlRequest::ProvisionApplication { app_sel, lanes } => {
            builder.select_application(&mut plan, binding, &entries, app_sel, lanes)?
        }
    }
    Ok(plan)
}

struct Builder<'a> {
    standard: Standard,
    request: ControlRequest<'a>,
    view: &'a Snapshot,
    flat: Option<bool>,
    bindings: &'static [Binding],
    catalog: &'static catalog::FamilyCatalog,
}

impl Builder<'_> {
    fn invalid(&self, message: &str) -> Pending {
        self.request
            .error(ErrorKind::InvalidRequest, message)
            .into()
    }

    fn unsupported(&self, message: &str) -> Pending {
        self.request.error(ErrorKind::Unsupported, message).into()
    }

    fn passive(&self, range: Range) -> Planning<()> {
        // Unlike ordinary aggregate readers this must also reject explicit
        // Unknown. WO bits are safe to span but cannot be echoed in writes.
        if let Some(effect) =
            observation::underneath_effects(self.catalog, self.standard.decoded_revision, range)
                .first()
        {
            return Err(self.request.error(ErrorKind::StateChangingRead, format!("Control plans require passive reads; {range:?} declares {effect:?}. Use an explicitly named read separately for clear-on-read or acknowledge-on-read effects; no call consents to an unknown effect.")).into());
        }
        Ok(())
    }

    fn bytes(&self, range: Range, purpose: &'static str) -> Planning<Vec<u8>> {
        self.passive(range)?;
        let mut reads = pure::unanswered(
            [PlannedRead {
                range,
                purpose,
                optional: false,
            }],
            self.view,
        );
        if !reads.is_empty() {
            return Err(Pending::Read(reads.remove(0)));
        }
        Ok(pure::bytes(self.view, range).map_err(|e| {
            if e.kind() == ErrorKind::NotSupplied {
                pure::missing(purpose)
            } else {
                e
            }
        })?)
    }

    fn byte(&self, range: Range, purpose: &'static str) -> Planning<u8> {
        Ok(self.bytes(range, purpose)?[0])
    }

    fn code(&self, entry: &FieldEntry<'static>) -> Planning<u64> {
        let bytes = self.bytes(entry.range(), entry.row.name)?;
        field_raw_code(&bytes, entry)
            .ok_or_else(|| pure::input("control evidence is not a scalar").into())
    }

    fn bound(&self, concept: Concept) -> Planning<(&'static Binding, Vec<FieldEntry<'static>>)> {
        let mut matches = self.bindings.iter().filter(|b| b.concept == concept);
        let binding = matches.next().ok_or_else(|| {
            pure::unavailable_value(concept, pure::unbound_reason(self.standard, concept))
        })?;
        if matches.next().is_some() {
            return Err(self.unsupported("More than one control row applies to the revision."));
        }
        let mut entries = pure::entries(self.standard, binding)?;
        for entry in &mut entries {
            entry.flat_memory = self.flat;
        }
        Ok((binding, entries))
    }

    fn one(&self, entries: &[FieldEntry<'static>]) -> Planning<FieldEntry<'static>> {
        match entries {
            [entry] => Ok(*entry),
            _ => Err(self.unsupported("Expected one schema row for this control.")),
        }
    }

    fn named(
        &self,
        pattern: &str,
        page: Option<&str>,
        lane: LaneSelection,
        bank: u8,
    ) -> Planning<Vec<FieldEntry<'static>>> {
        let mut entries = catalog::resolve(
            self.standard.decoded_revision,
            &FieldQuery {
                pattern,
                lane,
                page,
                bank,
            },
        )
        .map_err(pure::input)?;
        for entry in &mut entries {
            entry.flat_memory = self.flat;
        }
        if entries.is_empty() {
            return Err(self.unsupported("Required control evidence has no schema row."));
        }
        Ok(entries)
    }

    fn presence(&self, outcome: PresenceOutcome) -> Planning<bool> {
        match outcome {
            PresenceOutcome::Advertised => Ok(true),
            PresenceOutcome::NotAdvertised => Ok(false),
            PresenceOutcome::Need(range) => {
                self.passive(range)?;
                if pure::unavailable(self.view, range) {
                    return Err(pure::missing("control advertisement").into());
                }
                let read = pure::unanswered([PlannedRead { range, purpose: "control advertisement", optional: false }], self.view);
                let first = read.first().ok_or_else(|| pure::missing("control advertisement"))?;
                Err(Pending::Read(*first))
            }
            PresenceOutcome::Effect(effect) => Err(self.request.error(ErrorKind::StateChangingRead, format!("Control advertisement requires a read with {effect:?}; control reads must be passive.")).into()),
            other => Err(self.unsupported(&format!("Control advertisement cannot be established: {other:?}."))),
        }
    }

    fn admit(&self, entry: &FieldEntry<'static>, binding: Option<&Binding>) -> Planning<()> {
        let outcome = match binding {
            Some(b) => pure::advertised(entry, b, self.view),
            None => evaluate_presence(entry, self.view, self.view.generation, self.view.epoch),
        };
        if !self.presence(outcome)? {
            return Err(
                self.unsupported("The module does not advertise this control, field or bank.")
            );
        }
        Ok(())
    }

    fn require_no_broadcast(&self) -> Planning<()> {
        // Where the field exists, no banked control may proceed without
        // observing broadcast disabled.
        let entries = match catalog::resolve(
            self.standard.decoded_revision,
            &FieldQuery {
                pattern: "bank_broadcast_enable",
                lane: LaneSelection::Unspecified,
                page: None,
                bank: 0,
            },
        ) {
            // Editions before CMIS 5.2 reserve the bit.
            Err(CatalogError::NoMatch { .. }) => return Ok(()),
            entries => entries.map_err(pure::input)?,
        };
        if self.code(&self.one(&entries)?)? != 0 {
            return Err(self.unsupported(
                "Bank broadcast is enabled; this plan requires explicit per-bank writes.",
            ));
        }
        Ok(())
    }

    fn last_bank(&self, entry: &FieldEntry<'static>) -> Planning<u8> {
        // Use the same edition-qualified catalog limits as page admission.
        let rev = self.standard.decoded_revision;
        let limits = self
            .catalog
            .pages
            .iter()
            .find(|p| {
                p.id == entry.row.page_id
                    && p.since.is_none_or(|r| rev >= r)
                    && p.until.is_none_or(|r| rev < r)
            })
            .and_then(|p| p.bank_limits.as_ref())
            .ok_or_else(|| self.unsupported("No bank limit is defined for this control."))?;
        let read_code =
            |prerequisite: &openxcvr_core::field_catalog::PrerequisiteEquals| -> Planning<u64> {
                let bytes = self.bytes(prerequisite.loc.range(0), "control bank advertisement")?;
                prerequisite_raw_code(prerequisite, &bytes)
                    .ok_or_else(|| pure::input("invalid bank advertisement").into())
            };
        let code = read_code(&limits.prerequisite)?;
        let max = match &limits.extended {
            Some((escape, extra)) if *escape == code => u8::try_from(read_code(extra)?).ok(),
            _ if limits.count => code.checked_sub(1).and_then(|n| u8::try_from(n).ok()),
            _ => limits
                .codes
                .iter()
                .find_map(|&(c, n)| (c == code).then_some(n)),
        };
        max.ok_or_else(|| {
            self.unsupported("The bank advertisement does not name a supported bank count.")
        })
    }

    fn tx_disable(
        &self,
        plan: &mut ControlPlan,
        binding: &Binding,
        entries: &[FieldEntry<'static>],
        selected: ControlLanes,
        on: bool,
    ) -> Planning<()> {
        let first = entries
            .first()
            .ok_or_else(|| self.unsupported("No transmitter control instances."))?;
        let banked = first.row.banked;
        let count = entries.len() as u16;
        let banks = match selected {
            ControlLanes::Lane(lane) if banked => {
                let bank = u8::try_from((lane - 1) / count)
                    .map_err(|_| self.invalid("Lane is outside the catalog's bank range."))?;
                bank..=bank
            }
            ControlLanes::All if banked => {
                // Admit bank 0 before reading the bank-count advertisement.
                self.admit(first, Some(binding))?;
                0..=self.last_bank(first)?
            }
            _ => 0..=0,
        };
        let mut fields = Vec::new();
        for bank in banks {
            for entry in entries.iter().map(|entry| FieldEntry { bank, ..*entry }) {
                let index =
                    entry.lane.or(binding.project_lane).unwrap_or(1) + u16::from(bank) * count;
                if selected == ControlLanes::All || selected == ControlLanes::Lane(index) {
                    self.admit(&entry, Some(binding))?;
                    fields.push((entry, u8::from(on)));
                }
            }
        }
        if fields.is_empty() {
            return Err(self.invalid("No transmitter control exists for the requested lane."));
        }
        if banked {
            self.require_no_broadcast()?;
        }
        self.write_fields(plan, &fields)?;
        for (entry, value) in fields {
            self.confirm(plan, entry, value)?;
        }
        Ok(())
    }

    fn field_bits(&self, entry: FieldEntry<'static>, value: u8) -> Planning<(u8, u8)> {
        let width = entry.width_bits();
        if entry.range().len != 1
            || width == 0
            || u16::from(entry.bit_offset) + width > 8
            || u16::from(value) >= 1 << width
        {
            return Err(self.invalid("The control value does not fit a one-byte catalog field."));
        }
        let mask = ((1u16 << width) - 1) as u8;
        Ok((mask << entry.bit_offset, value << entry.bit_offset))
    }

    fn low_power(
        &self,
        plan: &mut ControlPlan,
        entry: FieldEntry<'static>,
        on: bool,
    ) -> Planning<()> {
        let mut fields = vec![(entry, u8::from(on))];
        // SFF-8636 §6.2.6 distinguishes microQSFP's direct Low Power Mode
        // bit from QSFP's replacement for the LPMode pin.
        if self.standard.family == Family::Sff8636 && !self.micro_qsfp()? {
            fields.push((self.power_override()?, 1));
        }
        self.write_fields(plan, &fields)?;
        for (entry, value) in fields {
            self.confirm(plan, entry, value)?;
        }
        Ok(())
    }

    fn micro_qsfp(&self) -> Planning<bool> {
        let identifier =
            self.one(&self.named("sff8024_identifier", None, LaneSelection::Unspecified, 0)?)?;
        Ok(self.code(&identifier)? == u64::from(Sff8024Identifier::MicroQsfp.repr()))
    }

    fn power_override(&self) -> Planning<FieldEntry<'static>> {
        let entry =
            self.one(&self.named("power_override", None, LaneSelection::Unspecified, 0)?)?;
        self.admit(&entry, None)?;
        Ok(entry)
    }

    // Coalesce siblings of the same byte without reordering distinct write
    // locations. A separate call is an ordering boundary (staging vs apply).
    fn write_fields(
        &self,
        plan: &mut ControlPlan,
        fields: &[(FieldEntry<'static>, u8)],
    ) -> Planning<()> {
        let mut writes = Vec::<(Range, u8, u8, &'static str)>::new();
        for &(entry, value) in fields {
            if !matches!(
                entry.row.access,
                AccessKind::Rw | AccessKind::Wo | AccessKind::WoSc
            ) {
                return Err(
                    self.unsupported("The catalog does not allow a plain write to this control.")
                );
            }
            let (mask, bits) = self.field_bits(entry, value)?;
            let range = entry.range();
            let write = match writes.iter_mut().find(|(r, ..)| *r == range) {
                Some(write) => write,
                None => {
                    writes.push((range, 0, 0, entry.row.name));
                    writes.last_mut().unwrap()
                }
            };
            if write.1 & mask != 0 {
                return Err(self.invalid("Control writes overlap the same bits."));
            }
            write.1 |= mask;
            write.2 |= bits;
        }
        for (range, mask, bits, name) in writes {
            let mut ignored =
                observation::write_only_mask(self.catalog, self.standard.decoded_revision, range);
            // Some standards allow reading a self-clearing trigger. Do not
            // propagate that transient value into unrelated writes either.
            for binding in self
                .bindings
                .iter()
                .filter(|b| b.concept == Concept::SoftwareResetControl)
            {
                for reset in pure::entries(self.standard, binding)? {
                    if reset.range() == range {
                        ignored |= self.field_bits(reset, 0)?.0;
                    }
                }
            }
            let keep = !(mask | ignored);
            let byte = if keep == 0 {
                bits
            } else {
                (self.byte(range, name)? & keep) | bits
            };
            let payload = [byte];
            let RawWriteStep::Write { range, bytes } =
                raw_write::exact_write(range, WriteBytes::new(&payload)).map_err(pure::input)?
            else {
                unreachable!()
            };
            plan.writes.push(ControlWrite {
                range: self.transport(range),
                bytes: bytes.expose().to_vec(),
            });
        }
        Ok(())
    }

    fn transport(&self, range: Range) -> ReadRequest {
        ReadRequest::for_range(range, Some(self.standard.family))
    }

    fn confirm(
        &self,
        plan: &mut ControlPlan,
        entry: FieldEntry<'static>,
        value: u8,
    ) -> Planning<()> {
        let (mask, expected) = self.field_bits(entry, value)?;
        self.confirm_bits(plan, entry, mask, expected)
    }

    fn confirm_bits(
        &self,
        plan: &mut ControlPlan,
        entry: FieldEntry<'static>,
        mask: u8,
        expected: u8,
    ) -> Planning<()> {
        let range = entry.range();
        if mask & observation::write_only_mask(self.catalog, self.standard.decoded_revision, range)
            != 0
        {
            return Err(self.unsupported("A write-only value cannot confirm the control."));
        }
        let before = self.byte(range, entry.row.name)?;
        plan.distinguishable |= before & mask != expected;
        let range = self.transport(range);
        if let Some(existing) = plan.confirmations.iter_mut().find(|c| c.range == range) {
            if existing.mask & mask != 0 {
                return Err(self.invalid("Control confirmations overlap the same bits."));
            }
            existing.mask |= mask;
            existing.expected |= expected;
        } else {
            plan.confirmations.push(ControlConfirmation {
                range,
                mask,
                expected,
            });
        }
        Ok(())
    }

    fn reset(&self, plan: &mut ControlPlan, entry: FieldEntry<'static>) -> Planning<()> {
        match self.standard.family {
            Family::Sff8636 if self.micro_qsfp()? => {
                // §6.2.6 Table 6-10: on microQSFP byte 93 bit 1 is Low Power
                // Mode, default 1, and bit 0 is not the host's control. A
                // host-released Low Power Mode returning to 1 is the evidence.
                let (binding, modes) = self.bound(Concept::LowPowerControl)?;
                let mode = self.one(&modes)?;
                self.admit(&mode, Some(binding))?;
                if self.code(&mode)? != 0 {
                    return Err(self.unsupported(
                        "The plan cannot confirm reset: microQSFP Low Power Mode is already at its reset default. Apply plan_low_power(false) first.",
                    ));
                }
                self.confirm(plan, mode, 1)?;
                self.confirm(plan, entry, 0)?;
            }
            Family::Sff8636 => {
                // §4.4.3 restores register defaults. Requiring nondefault
                // Power_override before writing makes its return to zero
                // evidence of reset; SW Reset's self-clear alone cannot.
                let power_override = self.power_override()?;
                self.require_reset_evidence(
                    power_override,
                    "Power_override",
                    "Apply a plan_low_power plan first; it sets Power_override.",
                )?;
                self.confirm(plan, power_override, 0)?;
                self.confirm(plan, entry, 0)?;
            }
            Family::Cmis => self.confirm_cmis_reset(plan)?,
            _ => return Err(self.unsupported("No confirmation is defined for this reset.")),
        }
        self.write_fields(plan, &[(entry, 1)])
    }

    fn require_reset_evidence(
        &self,
        entry: FieldEntry<'static>,
        name: &str,
        remedy: &str,
    ) -> Planning<()> {
        if self.code(&entry)? == 0 {
            return Err(self.unsupported(&format!(
                "The plan cannot confirm reset: {name} is already at its reset default. {remedy}"
            )));
        }
        Ok(())
    }

    fn confirm_cmis_reset(&self, plan: &mut ControlPlan) -> Planning<()> {
        let (binding, states) = self.bound(Concept::ModuleState)?;
        let state = self.one(&states)?;
        self.admit(&state, Some(binding))?;
        let current = CmisModuleState::from(self.code(&state)? as u8);
        let table = Msm::fsm_for_rev(self.standard.decoded_revision)
            .ok_or_else(|| self.unsupported("No generated reset state machine."))?;
        let from = CmisModuleStateSpace::from_reported(current)
            .ok_or_else(|| self.unsupported("The current module state is not recognized."))?;
        let resetting = CmisModuleStateSpace::Resetting;
        if !matches!(plan_path(table, from, resetting), Ok(path) if path.len() == 1)
            || [
                CmisModuleStateSpace::ModuleLowPwr,
                CmisModuleStateSpace::ModuleReady,
            ]
            .into_iter()
            .any(|target| plan_path(table, resetting, target).is_err())
        {
            return Err(
                self.unsupported("This module state cannot confirm a single-exchange reset.")
            );
        }
        // MgmtInit restores LowPwrRequestSW even when the module ultimately
        // returns to its starting state. State alone can change without reset,
        // except from a state whose every generated exit is Resetting
        // (ModuleFault, Table 6-14 and §6.3.2.5.8): leaving it is evidence.
        let mut exits = table.transitions.iter().filter(|t| t.from == from);
        let only_reset_exits = exits.clone().next().is_some() && exits.all(|t| t.to == resetting);
        let (binding, requests) = self.bound(Concept::LowPowerControl)?;
        let request = self.one(&requests)?;
        self.admit(&request, Some(binding))?;
        if !only_reset_exits {
            self.require_reset_evidence(
                request,
                "LowPwrRequestSW",
                "Apply plan_low_power(true) first.",
            )?;
        }
        self.confirm(plan, request, 0)?;
        // Accept exactly the two steady post-startup states: their encodings
        // differ by one bit, which is omitted from the ModuleState mask.
        let (mask, low) = self.field_bits(state, CmisModuleState::ModuleLowPwr.repr())?;
        let (_, ready) = self.field_bits(state, CmisModuleState::ModuleReady.repr())?;
        let differing = low ^ ready;
        if differing.count_ones() != 1 {
            return Err(
                self.unsupported("The reset landing states cannot share a confirmation mask.")
            );
        }
        self.confirm_bits(plan, state, mask & !differing, low & !differing)
    }

    fn select_application(
        &self,
        plan: &mut ControlPlan,
        binding: &Binding,
        staged: &[FieldEntry<'static>],
        app_sel: u8,
        lanes: &[u16],
    ) -> Planning<()> {
        let per_bank = staged.len() as u16;
        let Some((&first, rest)) = lanes.split_first() else {
            return Err(
                self.invalid("Application lanes must name one complete contiguous data path.")
            );
        };
        if first == 0
            || per_bank == 0
            || rest
                .iter()
                .enumerate()
                .any(|(i, &lane)| usize::from(lane) != usize::from(first) + i + 1)
        {
            return Err(self.invalid("Application lanes must be contiguous and one-based."));
        }
        let bank = u8::try_from((first - 1) / per_bank)
            .map_err(|_| self.invalid("Application bank is out of range."))?;
        let first_local = (first - 1) % per_bank;
        if usize::from(first_local) + lanes.len() > usize::from(per_bank) {
            return Err(self.invalid("One application data path must fit in one bank."));
        }
        // AppSel is the one-based *classic* descriptor slot, not a SFF-8024
        // identifier, normalized application number, or NAD bank index.
        let hosts = {
            let mut entries = Vec::new();
            for binding in self
                .bindings
                .iter()
                .filter(|b| b.concept == Concept::ApplicationsHostInterfaceCode)
            {
                entries.extend(self.named(
                    binding.field,
                    Some(binding.page_id),
                    LaneSelection::All,
                    0,
                )?);
            }
            entries.sort_by_key(|e| (e.row.page, e.offset));
            entries
        };
        let slot = usize::from(app_sel)
            .checked_sub(1)
            .filter(|&i| i < hosts.len())
            .ok_or_else(|| self.invalid("Application must be a nonzero classic AppSel code."))?;
        let descriptor = hosts[slot];
        let descriptor_lane = descriptor
            .lane
            .ok_or_else(|| self.unsupported("Application descriptor has no slot index."))?;
        let entry_at = |field| {
            self.one(&self.named(
                field,
                Some(descriptor.row.page_id),
                LaneSelection::One(descriptor_lane),
                0,
            )?)
        };
        let count = entry_at("host_lane_count_app")?;
        let assignment = entry_at("host_lane_assignment_options_app")?;
        let staged_at = |index: u16| FieldEntry {
            bank,
            ..staged[usize::from(index)]
        };
        self.admit(&staged_at(first_local), Some(binding))?;
        for (index, host) in hosts[..=slot].iter().enumerate() {
            self.admit(host, None)?;
            let code = Sff8024HostElectricalInterface::from(self.code(host)? as u8);
            if code == Sff8024HostElectricalInterface::EndOfList {
                return Err(
                    self.unsupported("The requested AppSel follows the descriptor terminator.")
                );
            }
            if index == slot && code == Sff8024HostElectricalInterface::Undefined {
                return Err(
                    self.unsupported("The requested AppSel has an undefined HostInterfaceID.")
                );
            }
        }
        self.admit(&count, None)?;
        self.admit(&assignment, None)?;
        let assignment = self.byte(assignment.range(), "host lane assignment options")?;
        if self.code(&count)? != lanes.len() as u64 || assignment & (1 << first_local) == 0 {
            return Err(
                self.invalid("Lane count or first lane does not match the advertised application.")
            );
        }
        self.require_no_broadcast()?;
        let (state_binding, states) = self.bound(Concept::ModuleState)?;
        let state = self.one(&states)?;
        self.admit(&state, Some(state_binding))?;
        if self.code(&state)? != u64::from(CmisModuleState::ModuleReady.repr()) {
            return Err(
                self.unsupported("Single-exchange application selection requires ModuleReady.")
            );
        }
        let (path_binding, path_ids) = self.bound(Concept::StagedDataPathId)?;
        let (apply_binding, apply) = self.bound(Concept::ApplyStagedApplication)?;
        if path_ids.len() != staged.len() || apply.len() != staged.len() {
            return Err(
                self.unsupported("Staged configuration and apply do not cover the same lanes.")
            );
        }
        let mut staging = Vec::new();
        let mut trigger = Vec::new();
        for index in first_local..first_local + lanes.len() as u16 {
            let local = index + 1;
            let stage = staged_at(index);
            let at = |pattern: &str| -> Planning<FieldEntry<'static>> {
                self.one(&self.named(pattern, None, LaneSelection::One(local), bank)?)
            };
            let state = at("dp_state_host_lane")?;
            let hold = at("dp_deinit_lane")?;
            let active = at("app_sel_code_lane")?;
            let active_id = at("data_path_id_lane")?;
            let status = at("config_status_lane")?;
            let explicit = at("scs0_explicit_control_lane")?;
            for entry in [state, hold, active, active_id, status, explicit] {
                self.admit(&entry, None)?;
            }
            if !can_provision_unused_lane(
                CmisDataPathState::from(self.code(&state)? as u8),
                self.code(&hold)? != 0,
                self.code(&active)? as u8,
                CmisConfigStatus::from(self.code(&status)? as u8),
                self.code(&explicit)? != 0,
            ) {
                return Err(self.unsupported("Application selection needs unused, deactivated lanes held in deinit, no pending configuration, and application-default signal settings."));
            }
            let path = FieldEntry {
                bank,
                ..path_ids[usize::from(index)]
            };
            let apply = FieldEntry {
                bank,
                ..apply[usize::from(index)]
            };
            self.admit(&stage, Some(binding))?;
            self.admit(&path, Some(path_binding))?;
            self.admit(&apply, Some(apply_binding))?;
            staging.extend([(stage, app_sel), (path, first_local as u8)]);
            trigger.push((apply, 1));
            self.confirm(plan, active, app_sel)?;
            self.confirm(plan, active_id, first_local as u8)?;
            self.confirm(plan, status, CmisConfigStatus::ConfigSuccess.repr())?;
        }
        self.write_fields(plan, &staging)?;
        self.write_fields(plan, &trigger)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openxcvr_core::Rev;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_library_owned_device_plans_the_same_change_as_a_caller_transport() {
        use super::super::handle::{open_owned, Source};
        use openxcvr_core::transport::{BufTransport, Transport};

        // CMIS 5.3, ModuleReady; every advertisement is absent.
        let mut bytes = [0; 256];
        bytes[..4].copy_from_slice(&[0x18, 0x53, 0, 0x06]);
        let plan = |source: fn(Box<dyn Transport>) -> Source| {
            let module = Box::new(BufTransport::from_slice(&bytes));
            let mut handle = open_owned(source(module), Default::default()).unwrap();
            let plan = handle.plan_low_power(true).unwrap();
            (
                format!("{:?}", plan.writes()),
                format!("{:?}", plan.confirmations()),
            )
        };
        let expected = plan(Source::Transport);
        assert!(expected.0.contains("offset: 26"), "{expected:?}");
        assert_eq!(plan(Source::Device), expected);
    }

    #[test]
    fn sff8472_confirmation_checks_use_seven_bit_ranges() {
        let confirmations = [(0xa0, 0x50), (0xa2, 0x51)].map(|(legacy, address)| {
            let request = ReadRequest {
                slave_addr: legacy,
                bank: 0,
                page: 0,
                offset: 110,
                len: 1,
            };
            assert_eq!(
                confirmation_range(request).unwrap(),
                Range {
                    address,
                    bank: request.bank,
                    page: request.page,
                    offset: request.offset,
                    len: 1,
                }
            );
            ControlConfirmation {
                range: request,
                mask: 0x40,
                expected: 0x40,
            }
        });
        let mut plan = ControlPlan {
            standard: Standard {
                family: Family::Sff8472,
                reported_revision: 0x09,
                decoded_revision: Rev::SFF8472_12_4,
                assumed: false,
            },
            writes: Vec::new(),
            confirmations: confirmations.into(),
            distinguishable: true,
        };
        assert!(plan.check(&[vec![0x41], vec![0x40]]));
        assert!(!plan.check(&[vec![0x41], vec![0]]));
        plan.confirmations[0].range.slave_addr = 0xfe;
        assert!(!plan.check(&[vec![0x41], vec![0x40]]));
    }
}
