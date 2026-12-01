use super::{
    basic::monitor_entry,
    compliance::{compliance_admits, compliance_entry, compliance_field},
    engine::{
        admission_bytes, empty_page_presence, entry_constants, entry_discriminator,
        entry_prerequisite, entry_remaining_dependencies, equality_prerequisites,
        field_has_write_only_bits, restrictive_effects, scaling_needs_bias_advertisement,
        state_changing_effects, supports_revision, validate_entry_ranges,
    },
    PlannedRead,
};
use crate::catalog::{family_catalog, FamilyCatalog, FieldEntry};
use openxcvr_core::{
    field_catalog::{row_in_window, FieldPresence},
    observation::{
        evaluate_page_presence, evaluate_presence, evaluate_presence_with, PresenceOutcome,
    },
    types::management::{ByteView, CacheEpoch, InputError, ModuleGeneration, Range, ReadEffect},
    Family, Rev,
};

// ─── Two-round field read planning (prelude, then remaining) ───────────
//
// Page advertisement is resolved before any dependent selection. The
// staged APIs then decide field and decode dependencies from
// bytes nobody has read yet: a selector-multiplexed row's data is
// meaningless unless the selector names its view, and a gated row is
// absent unless the gate byte says otherwise. Two rounds make that
// decidable before the data transfer — the shape `basic_read_prelude` /
// `basic_read_remaining` already give the fixed basic set, given here to
// arbitrary catalog-resolved entries:
//
//   1. [`field_read_prelude`]: the family gate byte plus every entry's
//      presence-prerequisite byte — no entry data, no discriminator, no
//      calibration constant, no bias advertisement.
//   2. [`field_read_remaining`]: given those bytes through any
//      [`ByteView`], admit or refuse each entry (first matching rule
//      wins) and plan exactly the admitted entries' own ranges and
//      remaining decode dependencies.
//
// R3-A2, stated exactly: the prelude may itself read prerequisite bytes
// (possibly on an upper page) before revision proof; the guarantee is
// only that remaining plans no dependent range after a refusal.

/// Why the remaining round admits no data bytes for one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldAdmissionReason {
    /// The page/bank advertisement explicitly excludes this field.
    NotAdvertised,
    /// A prelude byte this entry's admission needs is absent from the
    /// view (the family gate byte, or this entry's own prerequisite).
    PreludeMissing {
        /// The missing prelude range.
        range: Range,
    },
    /// CMIS lower-memory byte 1 decodes to another (or no known)
    /// revision.
    UnsupportedRevision {
        /// The revision the module reported.
        reported: Rev,
    },
    /// SFF compliance byte does not admit a decode at the schema
    /// revision.
    ComplianceRefused {
        /// The raw compliance code.
        code: u8,
    },
    /// Plain Equals prerequisite present but not equal.
    PrerequisiteNotSatisfied {
        /// The prerequisite's schema field path.
        prerequisite: &'static str,
        /// The code the prerequisite must carry.
        expected: u64,
        /// The code the prerequisite carried.
        actual: u64,
    },
    /// Content-multiplexed entry: the selector names another view.
    ViewNotSelected {
        /// The selector's schema field path.
        selector: &'static str,
        /// The code that would select this view.
        expected: u64,
        /// The code the selector carried.
        actual: u64,
    },
    /// Unknown presence with retained opaque reasons (missing takes status precedence).
    UnknownPresence {
        /// Next missing prerequisite, if one can still change the result.
        missing: Option<Range>,
        /// Evidence the passive mechanism cannot acquire.
        reasons: Vec<&'static str>,
    },
    /// FieldPresence::Unsupported.
    UnsupportedPresence {
        /// The presence expression the surface does not evaluate.
        expr: &'static str,
    },
    /// Existing read-effect refusal (entry bytes or a remaining
    /// dependency).
    Effect(FieldPlanRefusalReason),
    /// The prerequisite's bytes are supplied but carry no scalar code
    /// (a non-scalar kind, or a shape too short for its kind), so no
    /// actual value exists to compare against the expected one. Reachable
    /// only through a hand-built entry — generated prerequisite kinds are
    /// scalar by construction — and never admitted: failed extraction is
    /// never a fabricated actual code.
    PrerequisiteUndecodable {
        /// The prerequisite whose scalar could not be extracted.
        prerequisite: &'static str,
    },
}

/// One entry the remaining round refused, and why no data bytes are
/// planned for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldAdmissionRefusal {
    /// The catalog row's effective name at the requested revision.
    pub field: &'static str,
    /// Instance index for per-lane (or other) instanced fields.
    pub lane: Option<u16>,
    /// Why no data bytes are planned for the entry.
    pub reason: FieldAdmissionReason,
}

/// An admitted content-multiplexed entry: its decode needs a
/// [`SelectorAcquisition`](super::SelectorAcquisition) with these coordinates (a requirement, not
/// an authorization). `selector_range`/`selector_value` name the
/// prerequisite byte and raw code the view selected; `data_range` is
/// the content-switch data window the decode's evidence must cover.
///
/// `data_range` is an evidence coordinate, not a read authorization:
/// it is the one range a plan publishes that never passes the effect
/// classification every planned range passes (it is wider than the
/// entry's own range and is itself never planned), so an acquisition
/// owner must classify it against the catalog's read effects before
/// acquiring it, exactly as this module classifies every range it
/// plans. The generation and epoch the evidence must carry are not
/// repeated here: the decode accepts evidence stamped with exactly the
/// generation and epoch of the decode — and of the planning call — so
/// they are the call's own arguments.
#[derive(Debug, Clone, PartialEq)]
pub struct AcquisitionRequirement {
    /// The catalog row's effective name at the requested revision.
    pub field: &'static str,
    /// Instance index for per-lane (or other) instanced fields.
    pub lane: Option<u16>,
    /// The selector byte's range.
    pub selector_range: Range,
    /// The raw code the view selected.
    pub selector_value: u64,
    /// The content-switch data window the evidence must cover.
    pub data_range: Range,
}

/// The remaining round's plan: the data ranges admitted entries still
/// need, the per-entry admission refusals (in entry order, one per
/// entry — first matching rule wins), and the selector-acquisition
/// evidence admitted content-multiplexed entries require.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldRemainingPlan {
    /// The exact ordered acquisition ranges, sorted and coalesced exactly
    /// as [`FieldReadPlan::reads`] are. Gate and prerequisite bytes the
    /// prelude already acquired are never re-listed.
    pub reads: Vec<PlannedRead>,
    /// Entries the prelude bytes did not admit, in entry order, with
    /// typed reasons. Their bytes appear in no planned range; a byte
    /// also needed by an admitted entry stays planned through that entry.
    pub refusals: Vec<FieldAdmissionRefusal>,
    /// One requirement per admitted content-multiplexed entry, in entry
    /// order.
    pub acquisition_required: Vec<AcquisitionRequirement>,
}

/// The family gate byte's range and catalog name: the byte whose value
/// decides whether any entry of the family decodes at the requested
/// revision at all. CMIS: lower-memory byte 1, located through the
/// resolved entries' revision probe (the catalog row behind it when no
/// entry carries one — a hand-built entry has no generated catalog
/// behind it). SFF-8636/SFF-8472: the compliance byte's catalog row.
/// After `validate_field_entries` only the three cataloged families
/// reach here, and both SFF ones have a compliance field; a cataloged
/// family without one would be a typed
/// [`FieldPlanError::UnsupportedFamily`] refusal, never a panic on
/// public input.
fn family_gate(
    family: Family,
    revision: Rev,
    entries: &[FieldEntry<'_>],
) -> Result<(Range, &'static str), FieldPlanError> {
    if family == Family::Cmis {
        // The modeled probes live in unbanked lower memory: bank 0,
        // the same location the core decoder's revision admission reads.
        if let Some(probe) = entries.iter().find_map(|entry| entry.revision_probe) {
            return Ok((probe.loc.range(0), probe.field));
        }
        let entry = monitor_entry(revision, "CmisLowerMemory", "cmis_revision").map_err(|_| {
            FieldPlanError::MonitorRowAbsent {
                page: "CmisLowerMemory",
                name: "cmis_revision",
                rev: revision,
            }
        })?;
        Ok((entry.range(), entry.row.name))
    } else {
        // Unreachable for the families cataloged today (both SFF ones
        // carry a compliance field, and `validate_field_entries` refuses
        // every non-cataloged family first) — but reachability is a
        // property of the generated tables, not of this function's
        // contract, so the refusal is typed.
        let Some((page, name)) = compliance_field(family) else {
            return Err(FieldPlanError::UnsupportedFamily(family));
        };
        let entry = compliance_entry(revision, page, name).map_err(|_| {
            FieldPlanError::MonitorRowAbsent {
                page,
                name,
                rev: revision,
            }
        })?;
        Ok((entry.range(), entry.row.name))
    }
}

/// Round 1: the bytes whose values decide admission, before any entry
/// data is acquired — the family gate byte (CMIS lower-memory byte 1
/// through the entries' revision probe; the SFF compliance byte), plus
/// every entry's presence-prerequisite range (bank per the
/// prerequisite's own bank policy), validated, effect-checked, sorted
/// and coalesced exactly as [`field_read_plan`] treats its ranges. No
/// entry data range, no discriminator, no calibration constant and no
/// bias advertisement: those belong to the remaining round, and only
/// for entries the prelude bytes admit.
///
/// Refusals use the existing [`FieldPlanRefusal`] type, with the same
/// consequences [`field_read_plan`] gives them: an entry whose presence
/// prerequisite carries a restrictive read effect is refused (its bytes
/// appear in no planned range), and a gate byte that is not passively
/// readable refuses every surviving entry. Unconditional and
/// [`FieldPresence::Unsupported`] entries contribute only the gate byte.
/// Refusals are published in input-entry order: the two processing
/// passes keep their fixed order (each entry's prerequisite effect
/// first, the shared gate effect second), but a gate refusal discovered
/// in the second pass lands at its entry's input position, never after
/// a prerequisite refusal of a later entry.
///
/// R3-A2, stated exactly: the prelude may itself read prerequisite bytes
/// (possibly on an upper page) before revision proof; the guarantee is
/// only that the remaining round plans no dependent range after a
/// refusal.
pub fn field_read_prelude(
    family: Family,
    revision: Rev,
    entries: &[FieldEntry<'_>],
) -> Result<FieldReadPlan, FieldPlanError> {
    validate_field_entries(family, revision, entries, FIELD_PLAN_DEFAULT_LIMITS)?;
    let catalog = family_catalog(family).ok_or(FieldPlanError::UnsupportedFamily(family))?;
    // Structural validation before any gate logic (rule 8): a malformed
    // entry is a plan-level input error in this round too — without this
    // pass the prelude would plan the gate byte alone for an entry whose
    // own or dependency ranges no later rule of this round consults.
    for entry in entries {
        validate_entry_structure(entry)?;
    }
    // Per-entry refusal reason, when this round refuses the entry —
    // assembled into `refusals` in input order at the end (rule 18), so
    // a gate-effect refusal discovered in the second pass lands at its
    // entry's input position, not after a pass-1 refusal of a later
    // entry. The processing passes keep their fixed order; only the
    // publication order is the input's.
    let mut refusal: Vec<Option<FieldPlanRefusalReason>> = vec![None; entries.len()];
    // Each surviving entry contributes at most its presence prerequisite;
    // refused entries contribute nothing (a byte shared with another,
    // surviving entry stays planned through that entry).
    let mut per_entry: Vec<Vec<(Range, &'static str)>> = vec![Vec::new(); entries.len()];

    // Pass 1 — each entry's presence prerequisite. An effect-tainted
    // prerequisite refuses its entry, exactly as `field_read_plan`
    // refuses a tainted dependency; a clean one is planned. Unconditional
    // and Unsupported entries add nothing here.
    for (index, entry) in entries.iter().enumerate() {
        if let FieldPresence::Equals(p) = &entry.row.presence {
            if let Some(reason) = restrictive_effect(
                catalog,
                revision,
                p.loc.range(if p.banked { entry.bank } else { 0 }),
            ) {
                refusal[index] = Some(reason);
                continue;
            }
        }
        let Some((range, purpose)) = entry_prerequisite(entry) else {
            continue;
        };
        range.validate().map_err(FieldPlanError::Input)?;
        if let Some(reason) = restrictive_effect(catalog, revision, range) {
            refusal[index] = Some(reason);
        } else {
            per_entry[index].push((range, purpose));
        }
    }

    // Pass 2 — the family gate byte, planned exactly as `field_read_plan`
    // plans it: only while an entry survives, and refusing every survivor
    // when the gate byte itself is not passively readable.
    let mut shared: Vec<(Range, &'static str)> = Vec::new();
    if refusal.iter().any(|reason| reason.is_none()) {
        let (range, purpose) = family_gate(family, revision, entries)?;
        range.validate().map_err(FieldPlanError::Input)?;
        if let Some(reason) = restrictive_effect(catalog, revision, range) {
            for (index, slot) in refusal.iter_mut().enumerate() {
                if slot.is_none() {
                    *slot = Some(reason);
                    per_entry[index].clear();
                }
            }
        } else {
            shared.push((range, purpose));
        }
    }

    let planned: Vec<(Range, &'static str)> =
        per_entry.into_iter().flatten().chain(shared).collect();
    let reads = coalesce_reads(planned, FIELD_PLAN_DEFAULT_LIMITS)?;
    // Input order (rule 18): one refusal per refused entry, each at its
    // entry's input position.
    let refusals: Vec<FieldPlanRefusal> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            refusal[index].map(|reason| FieldPlanRefusal {
                field: entry.row.name,
                lane: entry.lane,
                reason,
            })
        })
        .collect();
    Ok(FieldReadPlan { reads, refusals })
}

/// Round 2: which data bytes remain, given the prelude bytes — a
/// self-contained admission: callers may pass the original, unfiltered
/// entries; the round re-checks every effect it relies on itself. Every
/// entry is admitted or refused by the first matching rule, in entry
/// order:
///
/// 1. the family gate byte: a restrictive read effect on its range →
///    [`FieldAdmissionReason::Effect`] for every entry, before the gate
///    byte is read at all; absent from the view →
///    [`FieldAdmissionReason::PreludeMissing`]; a CMIS byte 1 decoding
///    to another or no known revision →
///    [`FieldAdmissionReason::UnsupportedRevision`]; an SFF compliance
///    code that does not admit a decode at the schema revision →
///    [`FieldAdmissionReason::ComplianceRefused`];
/// 2. [`FieldPresence::Unsupported`] →
///    [`FieldAdmissionReason::UnsupportedPresence`];
/// 3. an `Equals` prerequisite: a restrictive read effect on its range →
///    [`FieldAdmissionReason::Effect`], before the prerequisite bytes
///    are read; bytes absent →
///    [`FieldAdmissionReason::PreludeMissing`]; supplied bytes carrying
///    no scalar code →
///    [`FieldAdmissionReason::PrerequisiteUndecodable`]; a raw code
///    (extracted exactly as the core decoder extracts it) other than
///    the expected value → [`FieldAdmissionReason::ViewNotSelected`]
///    for a content-multiplexed row, otherwise
///    [`FieldAdmissionReason::PrerequisiteNotSatisfied`];
/// 4. admitted: the entry's own range plus its remaining decode
///    dependencies (variant discriminator, external-calibration
///    constants, and the CMIS TxBiasCurrentScalingFactor advertisement
///    where [`field_read_plan`] adds it), effect-checked — a
///    restrictive effect refuses the entry with
///    [`FieldAdmissionReason::Effect`].
///
/// Exactly one refusal is published per refused entry, in input order —
/// including refusals discovered while processing an entry's remaining
/// decode dependencies or the shared bias advertisement. The gate and
/// prerequisite bytes the prelude acquired are never re-listed. Refused
/// entries contribute no range of their own; a byte also needed by an
/// admitted entry stays planned through that entry. Every admitted
/// content-multiplexed entry adds one [`AcquisitionRequirement`] — the
/// coordinates its decode's [`SelectorAcquisition`](super::SelectorAcquisition) evidence must carry
/// (a requirement, not an authorization; see [`AcquisitionRequirement`]
/// for what the data window is and where the evidence's generation and
/// epoch come from).
///
/// View errors other than a missing byte (stale generation/epoch,
/// malformed view) are [`FieldPlanError::Input`], never a per-entry
/// refusal. R3-A2, stated exactly: the prelude may itself read
/// prerequisite bytes (possibly on an upper page) before revision
/// proof; the guarantee is only that this round plans no dependent range
/// after a refusal.
pub fn field_read_remaining(
    family: Family,
    revision: Rev,
    entries: &[FieldEntry<'_>],
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Result<FieldRemainingPlan, FieldPlanError> {
    field_read_remaining_impl(
        family, revision, entries, view, generation, epoch, true, false,
    )
}

/// Unified callers already hold a decided revision, including explicit assumptions.
/// Keep the legacy planner strict while sharing its dependency and effect logic.
pub(crate) fn field_read_remaining_decoded(
    family: Family,
    revision: Rev,
    entries: &[FieldEntry<'_>],
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Result<FieldRemainingPlan, FieldPlanError> {
    field_read_remaining_impl(
        family, revision, entries, view, generation, epoch, false, false,
    )
}

/// The clearing target is admitted but omitted from the passive dependencies;
/// the caller schedules it alone, after those dependencies.
pub(crate) fn field_read_remaining_clearing(
    entry: &FieldEntry<'_>,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Result<FieldRemainingPlan, FieldPlanError> {
    field_read_remaining_impl(
        entry.rev.family,
        entry.rev,
        &[*entry],
        view,
        generation,
        epoch,
        false,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn field_read_remaining_impl(
    family: Family,
    revision: Rev,
    entries: &[FieldEntry<'_>],
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
    prove_revision: bool,
    clearing: bool,
) -> Result<FieldRemainingPlan, FieldPlanError> {
    validate_field_entries(family, revision, entries, FIELD_PLAN_DEFAULT_LIMITS)?;
    let catalog = family_catalog(family).ok_or(FieldPlanError::UnsupportedFamily(family))?;
    // Structural validation before the gate and the admission walk
    // (rules 8 and 12: the first-match precedence below applies only
    // after structural validation): every range an entry can contribute
    // — own, `Equals` prerequisite, remaining dependencies — is checked
    // up front, so no earlier outcome (a view lacking the gate byte, a
    // refusing gate, an `Unsupported` presence) can dispose of a
    // malformed entry as a refusal instead of a plan-level input error.
    // The lazy validation sites inside the walk stay as the reference
    // shape and test the same ranges.
    for entry in entries {
        validate_entry_structure(entry)?;
    }
    // Per-entry outcome: the refusal reason, when this round refuses the
    // entry — assembled into `refusals` in input order at the end, so a
    // refusal discovered during shared-dependency processing still lands
    // at its entry's input position, one per entry at most.
    let mut refusal: Vec<Option<FieldAdmissionReason>> = vec![None; entries.len()];
    // Per admitted entry: its own range plus its remaining decode
    // dependencies; per entry in rule-3 order: the acquisition evidence
    // coordinates its decode requires.
    let mut per_entry: Vec<Vec<(Range, &'static str)>> = vec![Vec::new(); entries.len()];
    let mut requirements: Vec<Vec<AcquisitionRequirement>> = vec![Vec::new(); entries.len()];
    let mut admitted = vec![false; entries.len()];

    // Rule 1 — the family gate byte, read once for every entry. An
    // effect-tainted gate refuses every entry before the gate byte is
    // read at all; a gate byte that does not admit the family at this
    // revision refuses every entry before any prerequisite is read or
    // any selector-dependent range is planned (R3-A2); a view that
    // cannot be read at the gate range at all is a plan-level input
    // error.
    if prove_revision && !entries.is_empty() {
        let (gate_range, _) = family_gate(family, revision, entries)?;
        gate_range.validate().map_err(FieldPlanError::Input)?;
        if let Some(reason) = restrictive_effect(catalog, revision, gate_range) {
            return Ok(FieldRemainingPlan {
                reads: Vec::new(),
                refusals: entries
                    .iter()
                    .map(|entry| FieldAdmissionRefusal {
                        field: entry.row.name,
                        lane: entry.lane,
                        reason: FieldAdmissionReason::Effect(reason),
                    })
                    .collect(),
                acquisition_required: Vec::new(),
            });
        }
        let gate_reason = match admission_bytes(gate_range, view, generation, epoch) {
            Ok(None) => Some(FieldAdmissionReason::PreludeMissing { range: gate_range }),
            Err(other) => return Err(FieldPlanError::Input(other)),
            Ok(Some(bytes)) => {
                let gate_byte = bytes[0];
                match family {
                    Family::Cmis => match Rev::from_major_byte_cmis(gate_byte) {
                        Some(detected) if detected == revision => None,
                        Some(detected) => {
                            Some(FieldAdmissionReason::UnsupportedRevision { reported: detected })
                        }
                        // An unknown revision still names what the byte
                        // reports, decoded the same way
                        // `basic_read_remaining` decodes it.
                        None => Some(FieldAdmissionReason::UnsupportedRevision {
                            reported: Rev {
                                family: Family::Cmis,
                                major: gate_byte >> 4,
                                minor: gate_byte & 0x0f,
                            },
                        }),
                    },
                    // validate_field_entries admits only cataloged
                    // families: CMIS plus the two SFF compliance families.
                    _ => {
                        if compliance_admits(family, gate_byte, revision) {
                            None
                        } else {
                            Some(FieldAdmissionReason::ComplianceRefused { code: gate_byte })
                        }
                    }
                }
            }
        };
        if let Some(reason) = gate_reason {
            return Ok(FieldRemainingPlan {
                reads: Vec::new(),
                refusals: entries
                    .iter()
                    .map(|entry| FieldAdmissionRefusal {
                        field: entry.row.name,
                        lane: entry.lane,
                        reason: reason.clone(),
                    })
                    .collect(),
                acquisition_required: Vec::new(),
            });
        }
    }

    // Rules 2-4, per entry in order; the first matching rule wins.
    'entries: for (index, entry) in entries.iter().enumerate() {
        if let Some(reason) = field_effect_refusal(catalog, entry, clearing) {
            refusal[index] = Some(FieldAdmissionReason::Effect(reason));
            continue;
        }
        if let FieldPresence::Equals(p) = &entry.row.presence {
            if let Some(reason) = restrictive_effect(
                catalog,
                revision,
                p.loc.range(if p.banked { entry.bank } else { 0 }),
            ) {
                refusal[index] = Some(FieldAdmissionReason::Effect(reason));
                continue;
            }
        }
        match evaluate_page_presence(entry, view, generation, epoch) {
            PresenceOutcome::Advertised => {}
            PresenceOutcome::NotAdvertised => {
                refusal[index] = Some(FieldAdmissionReason::NotAdvertised);
                continue;
            }
            PresenceOutcome::Unknown { missing, reasons } => {
                refusal[index] = Some(FieldAdmissionReason::UnknownPresence { missing, reasons });
                continue;
            }
            PresenceOutcome::Need(range) => {
                refusal[index] = Some(FieldAdmissionReason::PreludeMissing { range });
                continue;
            }
            PresenceOutcome::Unsupported(expr) => {
                refusal[index] = Some(FieldAdmissionReason::UnsupportedPresence { expr });
                continue;
            }
            PresenceOutcome::Effect(effect) => {
                refusal[index] = Some(FieldAdmissionReason::Effect(effect_reason(effect)));
                continue;
            }
            PresenceOutcome::Invalid => {
                refusal[index] = Some(FieldAdmissionReason::PrerequisiteUndecodable {
                    prerequisite: entry.row.name,
                });
                continue;
            }
        }
        if matches!(
            entry.row.presence,
            FieldPresence::Compare { .. }
                | FieldPresence::All(_)
                | FieldPresence::Any(_)
                | FieldPresence::PassiveUnknown { .. }
        ) {
            match evaluate_presence(entry, view, generation, epoch) {
                PresenceOutcome::Advertised => {}
                PresenceOutcome::NotAdvertised => {
                    refusal[index] = Some(FieldAdmissionReason::NotAdvertised);
                    continue;
                }
                PresenceOutcome::Unknown { missing, reasons } => {
                    refusal[index] =
                        Some(FieldAdmissionReason::UnknownPresence { missing, reasons });
                    continue;
                }
                PresenceOutcome::Need(range) => {
                    refusal[index] = Some(FieldAdmissionReason::PreludeMissing { range });
                    continue;
                }
                PresenceOutcome::Unsupported(expr) => {
                    refusal[index] = Some(FieldAdmissionReason::UnsupportedPresence { expr });
                    continue;
                }
                PresenceOutcome::Effect(e) => {
                    refusal[index] = Some(FieldAdmissionReason::Effect(effect_reason(e)));
                    continue;
                }
                _ => {
                    refusal[index] = Some(FieldAdmissionReason::PrerequisiteUndecodable {
                        prerequisite: entry.row.name,
                    });
                    continue;
                }
            }
        }
        // Rule 2 — a presence condition this surface does not evaluate.
        if let FieldPresence::Unsupported { expr } = &entry.row.presence {
            refusal[index] = Some(FieldAdmissionReason::UnsupportedPresence { expr });
            continue;
        }
        // Rule 3 — the presence prerequisite the prelude acquired: its
        // range is effect-checked before its bytes are read (an effect
        // outranks a missing or mismatching prerequisite), and its raw
        // code is extracted exactly as the Stage 1 core decoder extracts
        // it (openxcvr-core's `prerequisite_raw_code`).
        for prereq in equality_prerequisites(&entry.row.presence) {
            let bank = if prereq.banked { entry.bank } else { 0 };
            let range = prereq.loc.range(bank);
            range.validate().map_err(FieldPlanError::Input)?;
            if let Some(reason) = restrictive_effect(catalog, revision, range) {
                refusal[index] = Some(FieldAdmissionReason::Effect(reason));
                continue 'entries;
            }
            let raw = match admission_bytes(range, view, generation, epoch) {
                Ok(Some(bytes)) => {
                    openxcvr_core::observation::prerequisite_raw_code(prereq, &bytes)
                }
                Ok(None) => {
                    refusal[index] = Some(FieldAdmissionReason::PreludeMissing { range });
                    continue 'entries;
                }
                Err(other) => return Err(FieldPlanError::Input(other)),
            };
            match raw {
                Some(raw) if raw == prereq.expected => {}
                // A successfully extracted unequal code: which variant
                // names it depends only on whether the prerequisite
                // multiplexes content.
                Some(raw) => {
                    refusal[index] = Some(if prereq.content_switch.is_some() {
                        FieldAdmissionReason::ViewNotSelected {
                            selector: prereq.field,
                            expected: prereq.expected,
                            actual: raw,
                        }
                    } else {
                        FieldAdmissionReason::PrerequisiteNotSatisfied {
                            prerequisite: prereq.field,
                            expected: prereq.expected,
                            actual: raw,
                        }
                    });
                    continue 'entries;
                }
                // No scalar code in the prerequisite's supplied bytes:
                // unreachable for generated rows (prerequisite kinds are
                // scalar by construction), reachable only through a
                // hand-built entry. No actual value exists to compare or
                // fabricate — the entry is refused on the typed
                // undecodable reason, never admitted on a guess.
                None => {
                    refusal[index] = Some(FieldAdmissionReason::PrerequisiteUndecodable {
                        prerequisite: prereq.field,
                    });
                    continue 'entries;
                }
            }
        }
        // Also admit the referenced field's own recursive conditions. The
        // detailed plain/selector mismatch above keeps its established reason.
        match evaluate_presence(entry, view, generation, epoch) {
            PresenceOutcome::Advertised => {}
            PresenceOutcome::NotAdvertised => {
                refusal[index] = Some(FieldAdmissionReason::NotAdvertised);
                continue;
            }
            PresenceOutcome::Unknown { missing, reasons } => {
                refusal[index] = Some(FieldAdmissionReason::UnknownPresence { missing, reasons });
                continue;
            }
            PresenceOutcome::Need(range) => {
                refusal[index] = Some(FieldAdmissionReason::PreludeMissing { range });
                continue;
            }
            PresenceOutcome::Unsupported(expr) => {
                refusal[index] = Some(FieldAdmissionReason::UnsupportedPresence { expr });
                continue;
            }
            PresenceOutcome::Effect(e) => {
                refusal[index] = Some(FieldAdmissionReason::Effect(effect_reason(e)));
                continue;
            }
            PresenceOutcome::Invalid => {
                refusal[index] = Some(FieldAdmissionReason::PrerequisiteUndecodable {
                    prerequisite: entry.row.name,
                });
                continue;
            }
        }
        // Rule 4 — an admitted entry: its own range plus its remaining
        // decode dependencies, effect-checked exactly as `field_read_plan`
        // checks them. The gate and prerequisite bytes are not re-listed.
        let range = entry.range();
        range.validate().map_err(FieldPlanError::Input)?;
        if !clearing || state_changing_effects(catalog, revision, range).is_empty() {
            per_entry[index].push((range, entry.row.name));
        }
        let mut effect_refused = false;
        for (need, purpose) in entry_remaining_dependencies(entry) {
            need.validate().map_err(FieldPlanError::Input)?;
            if let Some(reason) = restrictive_effect(catalog, revision, need) {
                refusal[index] = Some(FieldAdmissionReason::Effect(reason));
                effect_refused = true;
                break;
            }
            per_entry[index].push((need, purpose));
        }
        if effect_refused {
            per_entry[index].clear();
            continue;
        }
        admitted[index] = true;
        // A content-multiplexed entry's decode additionally requires
        // selector-acquisition evidence with these coordinates: the
        // prerequisite byte and expected code, and the content-switch
        // data window that evidence must cover.
        for prereq in equality_prerequisites(&entry.row.presence) {
            if let Some(switch) = &prereq.content_switch {
                let bank = if prereq.banked { entry.bank } else { 0 };
                requirements[index].push(AcquisitionRequirement {
                    field: entry.row.name,
                    lane: entry.lane,
                    selector_range: prereq.loc.range(bank),
                    selector_value: prereq.expected,
                    data_range: switch.data.range(bank),
                });
            }
        }
    }

    // The CMIS TxBiasCurrentScalingFactor advertisement, planned exactly
    // where `field_read_plan` plans it: a remaining decode dependency of
    // every admitted laser-bias-scaled entry, acquired once, with an
    // effect-tainted advertisement refusing exactly those entries (and
    // dropping the evidence they would have required — a refused decode
    // needs none).
    let mut shared: Vec<(Range, &'static str)> = Vec::new();
    if family == Family::Cmis {
        let bias_dependents: Vec<usize> = (0..entries.len())
            .filter(|index| admitted[*index])
            .filter(|index| scaling_needs_bias_advertisement(&entries[*index]))
            .collect();
        if !bias_dependents.is_empty() {
            let advertisement = monitor_entry(
                revision,
                "CmisPage01hAdvertising",
                "tx_bias_current_scaling_factor",
            )
            .map_err(|_| FieldPlanError::MonitorRowAbsent {
                page: "CmisPage01hAdvertising",
                name: "tx_bias_current_scaling_factor",
                rev: revision,
            })?;
            let advertisement_range = advertisement.range();
            advertisement_range
                .validate()
                .map_err(FieldPlanError::Input)?;
            if let Some(reason) = restrictive_effect(catalog, revision, advertisement_range) {
                for index in bias_dependents {
                    refusal[index] = Some(FieldAdmissionReason::Effect(reason));
                    admitted[index] = false;
                    per_entry[index].clear();
                    requirements[index].clear();
                }
            } else {
                shared.push((advertisement_range, advertisement.row.name));
            }
        }
    }

    // Assemble from the admitted entries only, then sort and coalesce
    // exactly as `field_read_plan` does; refusals are published in input
    // order, one per entry.
    let planned: Vec<(Range, &'static str)> =
        per_entry.into_iter().flatten().chain(shared).collect();
    let reads = coalesce_reads(planned, FIELD_PLAN_DEFAULT_LIMITS)?;
    let acquisition_required = requirements.into_iter().flatten().collect();
    let refusals: Vec<FieldAdmissionRefusal> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            refusal[index].take().map(|reason| FieldAdmissionRefusal {
                field: entry.row.name,
                lane: entry.lane,
                reason,
            })
        })
        .collect();
    Ok(FieldRemainingPlan {
        reads,
        refusals,
        acquisition_required,
    })
}

// ─── Field read plan for arbitrary catalog-resolved entries ─────────────
//
// `observe_basic` has its own fixed plan (above); arbitrary catalog-
// resolved fields get this one. The consumer resolves field patterns with
// `crate::catalog::resolve` (pure, no module bytes), hands the resolved
// entries to [`field_read_plan`], acquires exactly the returned ranges,
// and decodes with [`observe_fields`] — no offset arithmetic ever lives in
// the consumer. The plan is pure in the same sense: it needs no module
// bytes beyond the family and revision the caller already established,
// Page/bank advertisement is a prerequisite, never inferred from supplied
// data. Without prerequisite bytes, field_read_plan returns the earliest
// safe advertisement round, not a speculative upper-page superset. Repeat
// field_read_prerequisites with the acquired bytes, then use
// field_read_remaining. Unknown layouts rely on present_when; a known flat
// layout excludes every upper page except 00h without reading SFF byte 2.
//
// Alongside each entry's own bytes the plan carries the decode's
// dependencies, derived from the same rows the decoders read: the SFF
// revision-compliance gate byte (every SFF `observe_field` decode reads
// it), the variant-discriminator byte of rows that carry one
// (`decode_scaling` reads it before it can know which variant applies),
// the SFF-8472 external-calibration constants (a pure plan cannot know
// the discriminator byte's value, so it always acquires the declared
// constants — passive static bytes the internal-calibration decode
// simply never reads), and the CMIS TxBiasCurrentScalingFactor
// advertisement for laser-bias-scaled rows.
//
// Clear-on-read, acknowledge-on-read and write-only bytes are refused,
// never planned: an entry whose byte range (classified against every
// catalog row overlapping it at the requested revision) carries such an
// effect is excluded with a typed [`FieldPlanRefusal`] naming the field
// and lane, so the consumer can refuse before any transfer. Write-only
// bytes (CMIS `software_reset` and the password change/entry areas
// among them) return undefined or vendor-specific bytes on read: no
// honest value exists, so none is ever planned or decoded. Coalescing
// never reads a byte nobody asked for: ranges merge only when they
// touch or overlap inside one (address, bank, page) selection, and
// refused bytes are excluded before coalescing runs.

/// Output bounds for one field read plan. Bounds are literal, including
/// zero: a zero allowance admits nothing, and no omitted/unlimited grant
/// is inferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldPlanLimits {
    /// How many resolved entries one plan accepts.
    pub max_entries: usize,
    /// How many coalesced ranges one plan may return.
    pub max_ranges: usize,
}

/// The default bounds: a show-style query resolves tens of entries; 256
/// leaves generous headroom while bounding the plan's wire payload.
pub const FIELD_PLAN_DEFAULT_LIMITS: FieldPlanLimits = FieldPlanLimits {
    max_entries: 256,
    max_ranges: 256,
};

/// Why a resolved entry was excluded from a field read plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldPlanRefusalReason {
    /// Reading the entry's bytes (or a byte merged with them, or a byte
    /// the decode of this entry needs) clears a latched flag.
    ClearOnRead,
    /// Reading the entry's bytes completes a startup-interrupt
    /// acknowledgment.
    AcknowledgeOnRead,
    /// The entry's bytes (or a byte merged with them, or a byte the
    /// decode of this entry needs) are write-only: a read of a
    /// write-only location returns undefined or vendor-specific bytes,
    /// so no honest value exists and none is ever planned or decoded.
    WriteOnly,
    /// Presence cannot be evaluated.
    UnsupportedPresence,
}

impl FieldPlanRefusalReason {
    /// Stable identifier for events, refusals and tests.
    pub const fn id(self) -> &'static str {
        match self {
            FieldPlanRefusalReason::ClearOnRead => "clear-on-read",
            FieldPlanRefusalReason::AcknowledgeOnRead => "acknowledge-on-read",
            FieldPlanRefusalReason::WriteOnly => "write-only",
            FieldPlanRefusalReason::UnsupportedPresence => "unsupported-presence",
        }
    }
}

/// One refused entry: which field instance, and why its bytes appear in
/// no planned range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldPlanRefusal {
    /// The catalog row's effective name at the requested revision.
    pub field: &'static str,
    /// Instance index for per-lane (or other) instanced fields.
    pub lane: Option<u16>,
    /// Why the entry was refused.
    pub reason: FieldPlanRefusalReason,
}

/// The acquisition plan for a set of resolved entries.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldReadPlan {
    /// The exact ordered acquisition ranges: sorted by
    /// (address, page, bank, offset), coalesced where adjacent ranges
    /// touch or overlap within one selection. A coalesced range's
    /// `purpose` names its lowest-offset contributor.
    pub reads: Vec<PlannedRead>,
    /// Entries refused before planning, in entry order, with typed
    /// reasons. Their bytes appear in no planned range, so a consumer
    /// that acquires the plan never touches them.
    pub refusals: Vec<FieldPlanRefusal>,
}

/// Why a field read plan was refused.
/// Why a field read plan was refused.
#[derive(Debug, thiserror::Error)]
pub enum FieldPlanError {
    /// The family has no field-read planning.
    #[error("unsupported family {0:?} for the field read plan")]
    UnsupportedFamily(Family),
    /// The revision has no field-read planning.
    #[error("unsupported revision {rev:?} for the field read plan")]
    UnsupportedRevision {
        /// The revision that was refused.
        rev: Rev,
    },
    /// An entry resolved at a different revision than the planned one.
    #[error(
        "entry {field:?} (lane {lane:?}) resolved at {entry_rev:?}, not the planned revision {rev:?}"
    )]
    EntryRevisionMismatch {
        /// The entry's field name.
        field: &'static str,
        /// The entry's instance index, when instanced.
        lane: Option<u16>,
        /// The revision the entry resolved at.
        entry_rev: Rev,
        /// The revision the plan runs at.
        rev: Rev,
    },
    /// More entries than the plan limit.
    #[error("too many entries: {count} > {limit}")]
    TooManyEntries {
        /// The supplied entry count.
        count: usize,
        /// The plan's entry limit.
        limit: usize,
    },
    /// More planned ranges than the plan limit.
    #[error("too many planned ranges: {count} > {limit}")]
    TooManyRanges {
        /// The resulting range count.
        count: usize,
        /// The plan's range limit.
        limit: usize,
    },
    /// A monitor field's catalog row is absent at the revision.
    #[error("catalog row for {page}::{name} absent at {rev:?}")]
    MonitorRowAbsent {
        /// The row's page id.
        page: &'static str,
        /// The row's field name.
        name: &'static str,
        /// The revision the row is absent at.
        rev: Rev,
    },
    /// The supplied view failed validation.
    #[error("invalid planned range: {0}")]
    Input(InputError),
}

/// The family/revision gates and bounds both plan entry points share:
/// the family's catalog must exist, the revision must be one the family's
/// schemas describe, the entry count must fit the limits, and every entry
/// must have been resolved at exactly the planned revision (an entry from
/// another revision or family is a caller error, never decoded
/// cross-revision).
pub(super) fn validate_field_entries(
    family: Family,
    revision: Rev,
    entries: &[FieldEntry<'_>],
    limits: FieldPlanLimits,
) -> Result<(), FieldPlanError> {
    let catalog = family_catalog(family).ok_or(FieldPlanError::UnsupportedFamily(family))?;
    if !supports_revision(catalog, revision) {
        return Err(FieldPlanError::UnsupportedRevision { rev: revision });
    }
    if entries.len() > limits.max_entries {
        return Err(FieldPlanError::TooManyEntries {
            count: entries.len(),
            limit: limits.max_entries,
        });
    }
    for entry in entries {
        if entry.rev != revision {
            return Err(FieldPlanError::EntryRevisionMismatch {
                field: entry.row.name,
                lane: entry.lane,
                entry_rev: entry.rev,
                rev: revision,
            });
        }
    }
    Ok(())
}

/// Structural per-entry validation, shared by both planning rounds and
/// run before any family-gate logic or admission walk: the entry's row
/// must apply at the entry's revision (`since`/`until`, the same test
/// `field_catalog::resolve` applies — `resolve` never returns rows
/// outside their window, so only a hand-built entry can carry one),
/// and every range an entry can contribute — its own range, its
/// `Equals` prerequisite's range with the prerequisite's content-switch
/// data window (bank per the prerequisite's own policy) and its
/// remaining decode-dependency ranges (variant discriminator,
/// external-calibration constants) — must be a valid `Range`, mapped to
/// [`FieldPlanError::Input`] exactly as the lazy validation sites inside
/// the walks map it. A structurally malformed entry is a plan-level
/// error (rule 8), never an admission refusal: without this pass a
/// malformed entry would escape as a cheaper outcome whenever an
/// earlier rule disposes of it — a view lacking the gate byte, a
/// refusing gate, an `Unsupported` presence. An inapplicable row is
/// named [`FieldPlanError::MonitorRowAbsent`] (row absent at the
/// revision), not the revision-mismatch variant: by the time this runs
/// `validate_field_entries` has already established that the entry's
/// revision equals the planned revision. This mirrors C's
/// `plan_row_valid`, which applies `row_applicable` and validates the
/// content-switch location alongside every other prerequisite
/// location.
fn validate_entry_structure(entry: &FieldEntry<'_>) -> Result<(), FieldPlanError> {
    if !row_in_window(entry.row, entry.rev) {
        return Err(FieldPlanError::MonitorRowAbsent {
            page: entry.row.page_id,
            name: entry.row.name,
            rev: entry.rev,
        });
    }
    validate_entry_ranges(entry).map_err(FieldPlanError::Input)
}

pub(crate) fn restrictive_effect(
    catalog: &FamilyCatalog,
    revision: Rev,
    range: Range,
) -> Option<FieldPlanRefusalReason> {
    restrictive_effects(catalog, revision, range)
        .first()
        .copied()
        .map(effect_reason)
}
pub(crate) fn clearing_consents(clearing: bool, effect: ReadEffect) -> bool {
    clearing
        && matches!(
            effect,
            ReadEffect::ClearOnRead | ReadEffect::AcknowledgeStartupInterrupt
        )
}

pub(crate) fn field_effect_refusal(
    catalog: &FamilyCatalog,
    entry: &FieldEntry<'_>,
    clearing: bool,
) -> Option<FieldPlanRefusalReason> {
    if field_has_write_only_bits(catalog, entry) {
        return Some(FieldPlanRefusalReason::WriteOnly);
    }
    state_changing_effects(catalog, entry.rev, entry.range())
        .into_iter()
        .find(|&effect| !clearing_consents(clearing, effect))
        .map(effect_reason)
}

/// The variant-discriminator range, when the row carries one.
pub(crate) fn effect_reason(effect: ReadEffect) -> FieldPlanRefusalReason {
    match effect {
        ReadEffect::WriteOnly => FieldPlanRefusalReason::WriteOnly,
        ReadEffect::ClearOnRead => FieldPlanRefusalReason::ClearOnRead,
        _ => FieldPlanRefusalReason::AcknowledgeOnRead,
    }
}
/// Next safe passive advertisement round for arbitrary fields. Repeated calls
/// with the newly supplied bytes stage recursive prerequisites, never data.
pub fn field_read_prerequisites(
    entries: &[FieldEntry<'_>],
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Result<FieldReadPlan, FieldPlanError> {
    field_read_prerequisites_with(
        entries.iter().map(|entry| (entry, None)),
        view,
        generation,
        epoch,
    )
}

pub(crate) fn field_read_prerequisites_with<'a, 'row: 'a>(
    entries: impl IntoIterator<Item = (&'a FieldEntry<'row>, Option<&'a FieldPresence>)>,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Result<FieldReadPlan, FieldPlanError> {
    let mut planned = Vec::new();
    let mut refusals = Vec::new();
    for (entry, binding) in entries {
        validate_entry_structure(entry)?;
        match evaluate_presence_with(entry, binding, view, generation, epoch) {
            PresenceOutcome::Need(range)
            | PresenceOutcome::Unknown {
                missing: Some(range),
                ..
            } => planned.push((range, entry.row.name)),
            PresenceOutcome::Effect(effect) => refusals.push(FieldPlanRefusal {
                field: entry.row.name,
                lane: entry.lane,
                reason: effect_reason(effect),
            }),
            // Selector-content checks apply to raw rows only. The generator
            // rejects selectors as additional passive binding conditions.
            PresenceOutcome::Advertised => {
                for p in equality_prerequisites(&entry.row.presence) {
                    if p.content_switch.is_some() {
                        planned.push((p.loc.range(if p.banked { entry.bank } else { 0 }), p.field));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(FieldReadPlan {
        reads: coalesce_reads(planned, FIELD_PLAN_DEFAULT_LIMITS)?,
        refusals,
    })
}

pub(crate) fn coalesce_field_reads(
    reads: Vec<PlannedRead>,
) -> Result<Vec<PlannedRead>, FieldPlanError> {
    coalesce_reads(
        reads.into_iter().map(|r| (r.range, r.purpose)).collect(),
        FIELD_PLAN_DEFAULT_LIMITS,
    )
}

/// One resolved entry's decode dependencies, as byte ranges with purposes.
/// The variant discriminator (`decode_scaling` reads it before it can know
/// which calibration variant applies), the declared external-calibration
/// constants, and the presence prerequisite byte (a row gated on another
/// field's value reads that field's bytes first); purposes follow the
/// basic plan's convention (constants carry the row's name, the
/// discriminator its schema field path).
fn entry_dependencies(entry: &FieldEntry<'_>) -> Vec<(Range, &'static str)> {
    let mut needs = Vec::new();
    if let Some(discriminator) = entry_discriminator(entry) {
        needs.push(discriminator);
    }
    if let Some(prerequisite) = entry_prerequisite(entry) {
        needs.push(prerequisite);
    }
    needs.extend(entry_constants(entry));
    needs
}

/// The pure field read plan for already-resolved entries, with the
/// default output bounds ([`FIELD_PLAN_DEFAULT_LIMITS`]).
///
/// Every range is derived from the entries' own catalog rows or the
/// decode-dependency rows named in the module documentation; nothing here
/// is a second offset table, and no module byte is read.
pub fn field_read_plan(
    family: Family,
    revision: Rev,
    entries: &[FieldEntry<'_>],
) -> Result<FieldReadPlan, FieldPlanError> {
    field_read_plan_with_limits(family, revision, entries, FIELD_PLAN_DEFAULT_LIMITS)
}

/// The pure field read plan with caller-supplied output bounds. See
/// [`field_read_plan`] for the contract; oversize queries are refused
/// typed, never trimmed.
pub fn field_read_plan_with_limits(
    family: Family,
    revision: Rev,
    entries: &[FieldEntry<'_>],
    limits: FieldPlanLimits,
) -> Result<FieldReadPlan, FieldPlanError> {
    validate_field_entries(family, revision, entries, limits)?;
    let catalog = family_catalog(family).ok_or(FieldPlanError::UnsupportedFamily(family))?;
    let mut refusals: Vec<FieldPlanRefusal> = Vec::new();
    let mut refused = vec![false; entries.len()];
    // Each surviving entry contributes its own range plus its decode
    // dependencies; refused entries contribute nothing (a byte shared
    // with another, surviving entry stays planned through that entry).
    let mut per_entry: Vec<Vec<(Range, &'static str)>> = vec![Vec::new(); entries.len()];
    let mut shared: Vec<(Range, &'static str)> = Vec::new();

    // Without supplied advertisement bytes this API can only plan the
    // earliest safe prerequisite. Use the staged API to reach dependent data.
    for (index, entry) in entries.iter().enumerate() {
        if let Some(reason) = field_effect_refusal(catalog, entry, false) {
            refused[index] = true;
            refusals.push(FieldPlanRefusal {
                field: entry.row.name,
                lane: entry.lane,
                reason,
            });
            continue;
        }
        match empty_page_presence(entry) {
            PresenceOutcome::Advertised => {}
            PresenceOutcome::Need(range)
            | PresenceOutcome::Unknown {
                missing: Some(range),
                ..
            } => {
                per_entry[index].push((range, entry.row.name));
                refused[index] = true;
            }
            other => {
                refused[index] = true;
                refusals.push(FieldPlanRefusal {
                    field: entry.row.name,
                    lane: entry.lane,
                    reason: match other {
                        PresenceOutcome::Effect(e) => effect_reason(e),
                        _ => FieldPlanRefusalReason::UnsupportedPresence,
                    },
                });
            }
        }
    }
    // Pass 1 — each entry's own bytes, classified against every catalog
    // row overlapping them at the revision.
    for (index, entry) in entries.iter().enumerate() {
        if refused[index] {
            continue;
        }
        let range = entry.range();
        range.validate().map_err(FieldPlanError::Input)?;
        per_entry[index].push((range, entry.row.name));
    }

    // Pass 2 — per-entry decode dependencies. A tainted dependency
    // refuses its dependent entry: decoding it would read the effectful
    // byte.
    for (index, entry) in entries.iter().enumerate() {
        if refused[index] {
            continue;
        }
        for (need, purpose) in entry_dependencies(entry) {
            need.validate().map_err(FieldPlanError::Input)?;
            if let Some(reason) = restrictive_effect(catalog, revision, need) {
                refusals.push(FieldPlanRefusal {
                    field: entry.row.name,
                    lane: entry.lane,
                    reason,
                });
                refused[index] = true;
                per_entry[index].clear();
                break;
            }
            per_entry[index].push((need, purpose));
        }
    }

    // Pass 3 — shared decode dependencies. The SFF revision-compliance
    // gate byte (every SFF decode reads it), the CMIS revision byte
    // (every CMIS decode proves the snapshot's reported revision against
    // it), and the CMIS TxBiasCurrentScalingFactor advertisement for
    // laser-bias-scaled entries (the same test apply_bias_advertisement
    // uses). Flat-superset planning only: these additions say nothing
    // about acquisition ordering (Stage 1b owns pre-I/O admission).
    if !entries.is_empty() && per_entry.iter().any(|p| !p.is_empty()) {
        if let Some((page, name)) = compliance_field(family) {
            let gate_entry = compliance_entry(revision, page, name).map_err(|_| {
                FieldPlanError::MonitorRowAbsent {
                    page,
                    name,
                    rev: revision,
                }
            })?;
            let gate = gate_entry.range();
            gate.validate().map_err(FieldPlanError::Input)?;
            if let Some(reason) = restrictive_effect(catalog, revision, gate) {
                // The gate byte every SFF decode reads is itself not
                // passively readable: no SFF entry can be observed.
                for (index, entry) in entries.iter().enumerate() {
                    if !refused[index] {
                        refusals.push(FieldPlanRefusal {
                            field: entry.row.name,
                            lane: entry.lane,
                            reason,
                        });
                        refused[index] = true;
                        per_entry[index].clear();
                    }
                }
            } else {
                shared.push((gate, gate_entry.row.name));
            }
        } else if family == Family::Cmis {
            let revision_entry = monitor_entry(revision, "CmisLowerMemory", "cmis_revision")
                .map_err(|_| FieldPlanError::MonitorRowAbsent {
                    page: "CmisLowerMemory",
                    name: "cmis_revision",
                    rev: revision,
                })?;
            let revision_range = revision_entry.range();
            revision_range.validate().map_err(FieldPlanError::Input)?;
            if let Some(reason) = restrictive_effect(catalog, revision, revision_range) {
                for (index, entry) in entries.iter().enumerate() {
                    if !refused[index] {
                        refusals.push(FieldPlanRefusal {
                            field: entry.row.name,
                            lane: entry.lane,
                            reason,
                        });
                        refused[index] = true;
                        per_entry[index].clear();
                    }
                }
            } else {
                shared.push((revision_range, revision_entry.row.name));
            }
        }
        let bias_dependents: Vec<usize> = (0..entries.len())
            .filter(|index| !refused[*index])
            .filter(|index| scaling_needs_bias_advertisement(&entries[*index]))
            .collect();
        if !bias_dependents.is_empty() {
            let advertisement = monitor_entry(
                revision,
                "CmisPage01hAdvertising",
                "tx_bias_current_scaling_factor",
            )
            .map_err(|_| FieldPlanError::MonitorRowAbsent {
                page: "CmisPage01hAdvertising",
                name: "tx_bias_current_scaling_factor",
                rev: revision,
            })?;
            let advertisement_range = advertisement.range();
            advertisement_range
                .validate()
                .map_err(FieldPlanError::Input)?;
            if let Some(reason) = restrictive_effect(catalog, revision, advertisement_range) {
                // The advertisement decoding a scaled laser bias needs is
                // itself effectful: those entries cannot be observed.
                for index in bias_dependents {
                    refusals.push(FieldPlanRefusal {
                        field: entries[index].row.name,
                        lane: entries[index].lane,
                        reason,
                    });
                    refused[index] = true;
                    per_entry[index].clear();
                }
            } else {
                shared.push((advertisement_range, advertisement.row.name));
            }
        }
    }

    // Assemble from the survivors only, then sort and coalesce.
    let planned: Vec<(Range, &'static str)> =
        per_entry.into_iter().flatten().chain(shared).collect();
    let reads = coalesce_reads(planned, limits)?;
    Ok(FieldReadPlan { reads, refusals })
}

/// Sort planned (range, purpose) pairs deterministically by
/// (address, page, bank, offset, len) and coalesce touching or
/// overlapping ranges inside one (address, bank, page) selection; the
/// merged purpose is the lowest-offset contributor's. Refused bytes are
/// excluded by construction, so no merged range absorbs an effectful
/// byte. The plan's range bound applies to the coalesced result.
fn coalesce_reads(
    mut planned: Vec<(Range, &'static str)>,
    limits: FieldPlanLimits,
) -> Result<Vec<PlannedRead>, FieldPlanError> {
    planned.sort_by_key(|(range, _)| {
        (
            range.address,
            range.page,
            range.bank,
            range.offset,
            range.len,
        )
    });
    let mut reads: Vec<PlannedRead> = Vec::with_capacity(planned.len());
    for (range, purpose) in planned {
        match reads.last_mut() {
            Some(last)
                if last.range.address == range.address
                    && last.range.bank == range.bank
                    && last.range.page == range.page
                    && u32::from(range.offset) <= last.range.end() =>
            {
                let merged_end = last.range.end().max(range.end());
                last.range.len = (merged_end - u32::from(last.range.offset)) as u16;
            }
            _ => reads.push(PlannedRead::new(range, purpose)),
        }
    }
    if reads.len() > limits.max_ranges {
        return Err(FieldPlanError::TooManyRanges {
            count: reads.len(),
            limit: limits.max_ranges,
        });
    }
    Ok(reads)
}
