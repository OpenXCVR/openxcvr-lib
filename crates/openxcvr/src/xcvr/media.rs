//! CMIS descriptors and SFF compliance declarations over the same supplied
//! view for planning and decoding. Neither calls a legacy page decoder.
use super::{pure, Concept, ErrorKind, Standard, Value, XcvrError};
use crate::catalog::{self, FieldEntry, FieldQuery, LaneSelection};
use crate::generated::unified::{
    self, Binding, ComplianceName, ComplianceSource, EntryCode, EnumEntry,
};
use crate::observation::{coalesce_field_reads, range_is_qualified_passive, PlannedRead};
use openxcvr_core::observation::{
    evaluate_page_presence, field_raw_code, prerequisite_raw_code, PresenceOutcome,
};
use openxcvr_core::types::management::{ByteView, Range, RangeObservation, RangeOutcome, Snapshot};
use pure::{Reason, Support};
use std::collections::BTreeMap;

const APPS: Concept = Concept::Applications;

pub(super) fn application_member(concept: Concept) -> bool {
    concept.record() == Some(APPS)
}

fn member_bindings(bindings: &[Binding]) -> impl Iterator<Item = &Binding> {
    bindings.iter().filter(|b| application_member(b.concept))
}

fn sff_sources(standard: Standard) -> &'static [ComplianceSource] {
    unified::COMPLIANCE
        .iter()
        .find_map(|&(rev, rows)| (rev == standard.decoded_revision).then_some(rows))
        .unwrap_or(&[])
}

pub(super) fn compliance_family(standard: Standard) -> bool {
    unified::COMPLIANCE
        .iter()
        .any(|(rev, _)| rev.family == standard.family)
}

pub(super) fn bound(standard: Standard, bindings: &[Binding]) -> bool {
    !standard.assumed
        && (!sff_sources(standard).is_empty() || member_bindings(bindings).next().is_some())
}

fn field_error(detail: &'static str) -> XcvrError {
    pure::invalid(APPS, detail)
}

struct Field<'a> {
    entry: FieldEntry<'static>,
    binding: &'a Binding,
}

impl Field<'_> {
    fn read(&self, bank: u8) -> PlannedRead {
        pure::read(self.at(bank).range(), self.entry.row.name)
    }

    fn at(&self, bank: u8) -> FieldEntry<'static> {
        FieldEntry { bank, ..self.entry }
    }
}

// All scan entry points are called after pure.rs validates the snapshot.
// Snapshot::get revalidates the entire view on each lookup; doing that here
// for every scalar would make high-bank supplied observations impractical.
#[derive(Default)]
struct ViewIndex {
    starts: BTreeMap<(u8, u8, u8, u8), usize>,
    seen: usize,
}

impl ViewIndex {
    fn key(range: Range) -> (u8, u8, u8, u8) {
        (range.address, range.page, range.bank, range.offset)
    }

    fn observe<'a, 'b>(&'b mut self, view: &'a Snapshot) -> Observed<'a, 'b> {
        for (index, obs) in view.ranges.iter().enumerate().skip(self.seen) {
            self.starts.insert(Self::key(obs.range), index);
        }
        self.seen = view.ranges.len();
        Observed { view, index: self }
    }
}

struct Observed<'a, 'b> {
    view: &'a Snapshot,
    index: &'b ViewIndex,
}

impl ByteView for Observed<'_, '_> {
    fn get(&self, range: Range) -> Option<&RangeObservation> {
        let (_, &i) = self
            .index
            .starts
            .range(..=ViewIndex::key(range))
            .next_back()?;
        let observation = &self.view.ranges[i];
        observation.range.contains(range).then_some(observation)
    }
}

impl Observed<'_, '_> {
    fn byte(&self, range: Range) -> Option<u8> {
        self.get(range).and_then(|o| {
            o.bytes()
                .map(|b| b[usize::from(range.offset - o.range.offset)])
        })
    }
}

pub(super) fn later(standard: Standard) -> bool {
    matches!(standard.reported_revision, 0x53 | 0x54)
}

fn fields(standard: Standard, bindings: &[Binding]) -> Result<Vec<Field<'_>>, XcvrError> {
    let mut fields = Vec::new();
    for binding in member_bindings(bindings) {
        for entry in catalog::resolve(
            standard.decoded_revision,
            &FieldQuery {
                pattern: binding.field,
                page: Some(binding.page_id),
                lane: LaneSelection::All,
                bank: 0,
            },
        )
        .map_err(pure::input)?
        {
            let width = match binding.concept {
                Concept::ApplicationsHostInterfaceCode
                | Concept::ApplicationsMediaInterfaceCode => 8,
                Concept::ApplicationsHostLaneCount
                | Concept::ApplicationsMediaLaneCount
                | Concept::ApplicationsHostInterfaceGroup
                | Concept::ApplicationsMediaInterfaceGroup => 4,
                _ => return Err(field_error("unexpected application source binding")),
            };
            if entry.lane.is_none() || entry.row.len != 1 || entry.width_bits() != width {
                return Err(field_error("invalid application instance metadata"));
            }
            fields.push(Field { entry, binding });
        }
    }
    fields.sort_by_key(|f| (f.entry.range().page, f.entry.range().offset));
    Ok(fields)
}

fn host_ids<'a, 'b>(fields: &'a [Field<'b>]) -> impl Iterator<Item = &'a Field<'b>> {
    fields
        .iter()
        .filter(|f| f.binding.concept == Concept::ApplicationsHostInterfaceCode)
}

fn revision_read(standard: Standard) -> PlannedRead {
    pure::read(pure::revision_range(standard.family), "revision")
}

fn check_revision(standard: Standard, view: &Snapshot) -> Result<(), XcvrError> {
    if pure::bytes(view, revision_read(standard).range)? != [standard.reported_revision] {
        return Err(field_error(
            "observed revision does not match the reported revision",
        ));
    }
    Ok(())
}

pub(super) fn capability_reads(standard: Standard, view: &Snapshot) -> Vec<PlannedRead> {
    if sff_sources(standard).is_empty() {
        pure::unanswered([revision_read(standard)], view)
    } else {
        // Open already identified the edition. SFF declarations don't carry
        // a separate application-support advertisement.
        Vec::new()
    }
}

pub(super) fn supports(
    standard: Standard,
    bindings: &[Binding],
    view: &Snapshot,
    known_absent: impl Fn(Range) -> bool,
) -> Result<Support, XcvrError> {
    let sff = sff_sources(standard);
    if !sff.is_empty() {
        return Ok(
            if sff_required(sff).any(|r| known_absent(r.range) || pure::unavailable(view, r.range))
            {
                Support::Unsupported(Reason::NotSupplied)
            } else {
                Support::Supported
            },
        );
    }
    match check_revision(standard, view) {
        Err(e) if e.kind() == ErrorKind::NotSupplied => {
            return Ok(Support::Unsupported(Reason::NotSupplied));
        }
        result => result?,
    }
    let fields = fields(standard, bindings)?;
    let first = host_ids(&fields)
        .next()
        .ok_or_else(|| field_error("no first application slot"))?;
    let range = first.entry.range();
    // Classic CMIS mandates an application. Known missing extent is different
    // from a source that has not yet been asked. No descriptor is fetched or
    // inspected to make this capability decision.
    Ok(if known_absent(range) || pure::unavailable(view, range) {
        Support::Unsupported(Reason::NotSupplied)
    } else {
        Support::Supported
    })
}

// Scan stops at the first unanswered prerequisite, not the last known slot.
// Capture, live, and supplied steps differ only in whether a missing physical
// byte may be acquired without an explicit whole-byte passive classification.
enum Stop {
    Read(Vec<PlannedRead>),
    Missing,
    Indirect,
    Malformed(&'static str),
    Error(XcvrError),
}

impl From<XcvrError> for Stop {
    fn from(value: XcvrError) -> Self {
        Self::Error(value)
    }
}

struct Scan<'a, 'b> {
    standard: Standard,
    view: Observed<'a, 'b>,
    flat: Option<bool>,
    decoding: bool,
}

#[derive(Clone, Copy)]
enum Basic {
    Classic,
    Flat,
    Paged,
    Mirror,
}

#[derive(Clone, Copy)]
struct Descriptor {
    host_id: u64,
    media_id: u64,
    host_lanes: u64,
    media_lanes: u64,
    host_group: Option<u64>,
    media_group: Option<u64>,
    media_type: u64,
}

impl Scan<'_, '_> {
    // All application prerequisites and members are single-byte catalog rows.
    fn require(&self, reads: impl IntoIterator<Item = PlannedRead>) -> Result<(), Stop> {
        let mut needed = Vec::new();
        for read in reads {
            debug_assert_eq!(read.range.len, 1);
            match self.view.get(read.range).map(|o| &o.outcome) {
                Some(RangeOutcome::Bytes(_)) => (),
                Some(RangeOutcome::Absent | RangeOutcome::Uncertain { .. }) => {
                    return Err(Stop::Missing)
                }
                Some(RangeOutcome::Failed { reason }) => {
                    return Err(XcvrError::new(
                        ErrorKind::Transport,
                        Some(APPS.name().into()),
                        format!("Application read failed at {:?}: {reason}", read.range),
                    )
                    .into())
                }
                None => needed.push(read),
            }
        }
        if needed.is_empty() {
            Ok(())
        } else {
            Err(Stop::Read(
                coalesce_field_reads(needed).map_err(pure::input)?,
            ))
        }
    }

    fn code(&self, entry: FieldEntry<'_>) -> Result<u64, Stop> {
        let byte = self.view.byte(entry.range()).ok_or(Stop::Missing)?;
        field_raw_code(&[byte], &entry)
            .ok_or_else(|| field_error("application field is not a scalar code").into())
    }

    fn layout(&self) -> Result<bool, Stop> {
        let layout = catalog::resolve(
            self.standard.decoded_revision,
            &FieldQuery {
                pattern: "memory_model",
                lane: LaneSelection::Unspecified,
                page: None,
                bank: 0,
            },
        )
        .map_err(pure::input)?;
        let [model] = layout.as_slice() else {
            return Err(field_error("missing CMIS memory-model metadata").into());
        };
        let read = pure::read(model.range(), model.row.name);
        if let Some(flat) = self.flat.filter(|_| self.view.byte(read.range).is_none()) {
            return Ok(flat);
        }
        self.require([read])?;
        let observed = self.code(*model)? != 0;
        if self.flat.is_some_and(|flat| flat != observed) {
            return Err(
                field_error("supplied memory model disagrees with the established layout").into(),
            );
        }
        Ok(observed)
    }

    fn admit_continuation(&self, host: &Field<'_>, flat: bool) -> Result<bool, Stop> {
        let mut entry = host.entry;
        entry.flat_memory = Some(flat);
        let view = self.view.view;
        match evaluate_page_presence(&entry, &self.view, view.generation, view.epoch) {
            PresenceOutcome::Advertised => Ok(true),
            PresenceOutcome::NotAdvertised => Ok(false),
            PresenceOutcome::Need(range)
            | PresenceOutcome::Unknown {
                missing: Some(range),
                ..
            } => {
                self.require([pure::read(range, "application continuation admission")])?;
                Err(Stop::Missing)
            }
            PresenceOutcome::Unknown { .. } | PresenceOutcome::Unsupported(_) => Err(Stop::Missing),
            PresenceOutcome::Effect(_) | PresenceOutcome::Invalid => {
                Err(field_error("invalid application continuation admission").into())
            }
        }
    }

    fn bank_count(&self, host: &Field<'_>) -> Result<u8, Stop> {
        let entry = host.entry;
        let limits = entry
            .catalog
            .and_then(|catalog| {
                catalog.pages.iter().find(|page| {
                    page.id == entry.row.page_id
                        && page.since.is_none_or(|rev| rev <= entry.rev)
                        && page.until.is_none_or(|rev| entry.rev < rev)
                })
            })
            .and_then(|page| page.bank_limits.as_ref())
            .filter(|limits| limits.count && limits.extended.is_none())
            .ok_or_else(|| field_error("missing normalized application bank count metadata"))?;
        let prereq = &limits.prerequisite;
        let range = prereq.loc.range(0);
        self.require([pure::read(range, prereq.field)])?;
        let byte = self.view.byte(range).ok_or(Stop::Missing)?;
        prerequisite_raw_code(prereq, &[byte])
            .and_then(|n| u8::try_from(n).ok())
            .ok_or_else(|| field_error("invalid normalized application bank count").into())
    }

    fn walk(
        &self,
        fields: &[Field<'_>],
        number: &mut u64,
        mut emit: impl FnMut(u64, &Field<'_>, &Field<'_>, Descriptor),
    ) -> Result<(), Stop> {
        self.require([revision_read(self.standard)])?;
        if self.view.byte(revision_read(self.standard).range)
            != Some(self.standard.reported_revision)
        {
            return Err(
                field_error("observed revision does not match the reported revision").into(),
            );
        }
        let mut basic = Basic::Classic;
        let mut banks = 0;
        if later(self.standard) {
            basic = if self.layout()? {
                Basic::Flat
            } else {
                Basic::Paged
            };
            if matches!(basic, Basic::Paged) {
                let nad = host_ids(fields)
                    .find(|host| host.entry.row.banked)
                    .ok_or_else(|| field_error("no first normalized application slot"))?;
                match self.bank_count(nad) {
                    Ok(count) => banks = count,
                    Err(Stop::Missing) => basic = Basic::Mirror,
                    Err(Stop::Read(_)) if self.decoding => basic = Basic::Mirror,
                    Err(stop) => return Err(stop),
                }
                // Only use the basic mirror as a fallback when the NAD start
                // is unavailable. Once a normalized list has started, gaps in
                // it are missing data, not a shorter list or a change of source.
                let start = self.view.get(nad.at(0).range());
                if banks > 0
                    && (start.is_some_and(|o| o.outcome == RangeOutcome::Absent)
                        || (self.decoding && start.is_none()))
                {
                    banks = 0;
                    basic = Basic::Mirror;
                }
            }
        }

        let mut selector = None;
        let hosts: Vec<_> = host_ids(fields)
            .filter(|h| h.entry.row.banked == (banks > 0))
            .collect();
        if hosts.is_empty() {
            return Err(field_error("no application slots in the binding table").into());
        }
        let slots = hosts.len() as u64;
        let start_bank = *number / slots;
        let start_slot = (*number % slots) as usize;
        // The ordinary layout has one logical pass over Lower / 01h. With
        // NADs, the same instanced rows are walked once per admitted bank.
        let mut last_page = start_slot.checked_sub(1).map(|i| hosts[i].entry.row.page);
        for bank in start_bank as u8..banks.max(1) {
            let skip = if u64::from(bank) == start_bank {
                start_slot
            } else {
                0
            };
            for &host in &hosts[skip..] {
                let page = host.entry.row.page;
                if last_page != Some(page) {
                    if last_page.is_some() {
                        let flat = match basic {
                            Basic::Classic => self.layout()?,
                            Basic::Flat => true,
                            _ => false,
                        };
                        if !self.admit_continuation(host, flat)? {
                            return Ok(());
                        }
                    }
                    last_page = Some(page);
                }
                self.require([host.read(bank)])?;
                let host_id = self.code(host.at(bank))?;
                if host_id == 0xff {
                    return if *number == 0 {
                        Err(Stop::Malformed(
                            "the first slot must advertise an application",
                        ))
                    } else {
                        Ok(())
                    };
                }
                let group_ids = self.standard.reported_revision == 0x54;
                let paged_basic = group_ids && banks == 0 && !matches!(basic, Basic::Flat);
                // Table 8-22, not the inconsistent decimal value in §6.2.1.6.2.
                let check_escape = |id| {
                    if paged_basic && id == 0xbe {
                        Err(if matches!(basic, Basic::Mirror) {
                            Stop::Missing
                        } else {
                            Stop::Malformed(
                                "basic descriptor requires an unadvertised normalized identity",
                            )
                        })
                    } else {
                        Ok(())
                    }
                };
                check_escape(host_id)?;
                let member = |concept| {
                    let mut hits = fields.iter().filter(|f| {
                        f.binding.concept == concept
                            && f.entry.row.page_id == host.entry.row.page_id
                            && f.entry.lane == host.entry.lane
                    });
                    match (hits.next(), hits.next()) {
                        (Some(member), None) => Ok(member),
                        _ => Err(field_error(
                            "application slot is not bound to exactly one row per member",
                        )),
                    }
                };
                let media = member(Concept::ApplicationsMediaInterfaceCode)?;
                let hl = member(Concept::ApplicationsHostLaneCount)?;
                let ml = member(Concept::ApplicationsMediaLaneCount)?;
                let host_group = (group_ids && (banks > 0 || matches!(basic, Basic::Flat)))
                    .then(|| member(Concept::ApplicationsHostInterfaceGroup))
                    .transpose()?;
                let media_group = (group_ids && banks > 0)
                    .then(|| member(Concept::ApplicationsMediaInterfaceGroup))
                    .transpose()?;
                let media_type = if let Some(code) = selector {
                    code
                } else {
                    let discriminators = pure::discriminator_entries(self.standard, media.binding)?;
                    let [media_type] = discriminators.as_slice() else {
                        return Err(field_error("missing application media table selector").into());
                    };
                    self.require([pure::read(media_type.range(), media_type.row.name)])?;
                    let code = self.code(*media_type)?;
                    selector = Some(code);
                    code
                };
                self.require(
                    [media.read(bank), hl.read(bank), ml.read(bank)]
                        .into_iter()
                        .chain(
                            host_group
                                .into_iter()
                                .chain(media_group)
                                .map(|f| f.read(bank)),
                        ),
                )?;
                let media_id = self.code(media.at(bank))?;
                let host_lanes = self.code(hl.at(bank))?;
                let media_lanes = self.code(ml.at(bank))?;
                check_escape(media_id)?;
                let group = |field: Option<&Field<'_>>| -> Result<Option<u64>, Stop> {
                    if !group_ids {
                        return Ok(None);
                    }
                    Ok(Some(
                        field
                            .map(|f| self.code(f.at(bank)))
                            .transpose()?
                            .unwrap_or(0),
                    ))
                };
                let host_group = group(host_group)?;
                let media_group = group(media_group)?;
                if (host_id, media_id, host_lanes, media_lanes) == (0, 0, 0, 0)
                    && host_group.unwrap_or(0) == 0
                    && media_group.unwrap_or(0) == 0
                {
                    return Err(Stop::Malformed(
                        "zero-filled slot has no application declaration",
                    ));
                }
                *number += 1;
                emit(
                    *number,
                    host,
                    media,
                    Descriptor {
                        host_id,
                        media_id,
                        host_lanes,
                        media_lanes,
                        host_group,
                        media_group,
                        media_type,
                    },
                );
            }
        }
        if matches!(basic, Basic::Mirror) && banks == 0 {
            // A full basic mirror does not establish the end of a NAD list.
            return Err(Stop::Missing);
        }
        if *number == 0 {
            return Err(field_error("no application slots in the binding table").into());
        }
        Ok(())
    }
}

fn sff_required(sources: &[ComplianceSource]) -> impl Iterator<Item = PlannedRead> + '_ {
    sources.iter().flat_map(|s| {
        s.when
            .iter()
            .map(|test| pure::read(test.at, APPS.name()))
            .chain(s.when.is_empty().then(|| pure::read(s.at, APPS.name())))
    })
}

impl Scan<'_, '_> {
    fn sff(&self, sources: &[ComplianceSource], direct: bool) -> Result<Vec<Value>, Stop> {
        // Ask for the complete base set and selectors first. No inactive
        // extension or unrelated intervening octet becomes a planned read.
        self.require(sff_required(sources))?;
        let byte = |at| self.view.byte(at).ok_or(Stop::Missing);
        let mut active = Vec::new();
        for source in sources {
            let mut admitted = source.when.is_empty();
            for condition in source.when {
                admitted |= byte(condition.at)? & condition.mask == condition.equals;
            }
            if admitted {
                active.push(source);
            }
        }
        if direct {
            self.require(
                active
                    .iter()
                    .filter_map(|s| s.direct_when)
                    .map(|test| pure::read(test.at, APPS.name())),
            )?;
            for source in &active {
                if let Some(test) = source.direct_when {
                    if self.view.get(source.at).is_none()
                        && byte(test.at)? & test.mask != test.equals
                    {
                        return Err(Stop::Indirect);
                    }
                }
            }
        }
        self.require(active.iter().map(|s| pure::read(s.at, APPS.name())))?;
        let mut records = Vec::new();
        let mut seen_codes = std::collections::BTreeSet::new();
        for source in active {
            let raw = byte(source.at)?;
            if source.bits.is_empty() {
                // 00h is unspecified, not an unknown interface. An assigned
                // code describing alternatives is still one declaration.
                if raw != 0 && seen_codes.insert((source.namespace, raw)) {
                    records.push(sff_record(
                        source,
                        None,
                        Some(raw),
                        lookup(source.names, raw),
                    ));
                }
                continue;
            }
            for &(bit, name) in source.bits {
                if raw & (1 << bit) == 0 {
                    continue;
                }
                let name = match name {
                    ComplianceName::Plain(name) => Some(name),
                    ComplianceName::Qualified(names) => {
                        let qualifier = source
                            .qualifier
                            .expect("validated qualified compliance entry");
                        self.require([pure::read(qualifier.at, APPS.name())])?;
                        lookup(names, byte(qualifier.at)? & qualifier.mask)
                    }
                };
                records.push(sff_record(source, Some(bit), None, name));
            }
        }
        Ok(records)
    }
}

fn lookup(names: &[(u8, &'static str)], raw: u8) -> Option<&'static str> {
    names
        .iter()
        .find_map(|&(code, name)| (code == raw).then_some(name))
}

fn sff_record(
    source: &ComplianceSource,
    bit: Option<u8>,
    code: Option<u8>,
    name: Option<&str>,
) -> Value {
    use Concept::*;
    let mut members = vec![
        (
            ApplicationsDeclarationKind,
            Value::Text("sff_compliance".into()),
        ),
        (
            ApplicationsComplianceNamespace,
            Value::Text(source.namespace.into()),
        ),
    ];
    if let Some(bit) = bit {
        members.push((
            ApplicationsComplianceByte,
            Value::Count(source.at.offset.into()),
        ));
        members.push((ApplicationsComplianceBit, Value::Count(bit.into())));
    }
    if let Some(code) = code {
        members.push((ApplicationsComplianceCode, Value::Count(code.into())));
    }
    if let Some(name) = name {
        members.push((ApplicationsComplianceName, Value::Text(name.into())));
    }
    Value::Record(members)
}

fn known_name(entries: &[EnumEntry], code: u64) -> Option<&'static str> {
    entries.iter().find_map(|entry| {
        (entry.code == EntryCode::Single(code)
            && ![
                "undefined",
                "unspecified",
                "reserved",
                "vendor_specific",
                "custom",
                "overflow_escape", // BEh is not a normalized-ID escape in classic editions.
            ]
            .iter()
            .any(|prefix| entry.name.starts_with(prefix)))
        .then_some(entry.name)
    })
}

fn record(
    standard: Standard,
    host: &Field<'_>,
    media: &Field<'_>,
    number: u64,
    descriptor: Descriptor,
) -> Value {
    use Concept::*;
    let Descriptor {
        host_id,
        media_id,
        host_lanes,
        media_lanes,
        host_group,
        media_group,
        media_type,
    } = descriptor;
    let media_case = media
        .binding
        .variants
        .iter()
        .find(|case| case.when == media_type);
    let original = standard.reported_revision == 0x30;
    let (host_namespace, media_namespace) = if original {
        // CMIS 3.0 Appendix C Tables 78–83. The generated SFF tables
        // are NOT authorities for names in these older namespaces.
        let namespace = match media_type {
            1 => Some("cmis_3_0_table_79"),
            2 => Some("cmis_3_0_table_80"),
            3 => Some("cmis_3_0_table_81"),
            4 => Some("cmis_3_0_table_82"),
            5 => Some("cmis_3_0_table_83"),
            _ => None,
        };
        (Some("cmis_3_0_table_78"), namespace)
    } else {
        (
            if host_group.unwrap_or(0) != 0 {
                Some("cmis_5_4_host_interface_uid")
            } else {
                host.entry.row.enum_ref
            },
            if media_group.unwrap_or(0) != 0 {
                Some("cmis_5_4_media_interface_uid")
            } else {
                media_case.and_then(|c| c.enum_ref)
            },
        )
    };
    let mut members = Vec::new();
    // Walk the generated relationship to preserve the record's stable member
    // vocabulary, independent of source offsets and acquisition order.
    for &member in APPS.members() {
        let count = match member {
            ApplicationsApplicationNumber if later(standard) => Some(number),
            ApplicationsHostInterfaceGroup => host_group,
            ApplicationsMediaInterfaceGroup => media_group,
            ApplicationsHostInterfaceCode => Some(host_id),
            ApplicationsMediaInterfaceCode => Some(media_id),
            ApplicationsMediaTypeCode => Some(media_type),
            ApplicationsHostLaneCount if (1..=8).contains(&host_lanes) => Some(host_lanes),
            ApplicationsMediaLaneCount if (1..=8).contains(&media_lanes) => Some(media_lanes),
            _ => None,
        };
        if let Some(count) = count {
            members.push((member, Value::Count(count)));
            continue;
        }
        let text = match member {
            ApplicationsDeclarationKind => Some("cmis_descriptor"),
            ApplicationsHostInterfaceNamespace => host_namespace,
            ApplicationsMediaInterfaceNamespace => media_namespace,
            ApplicationsHostInterfaceName if !original && host_group.unwrap_or(0) == 0 => {
                known_name(host.binding.entries, host_id)
            }
            ApplicationsMediaInterfaceName if !original && media_group.unwrap_or(0) == 0 => {
                media_case.and_then(|case| known_name(case.entries, media_id))
            }
            _ => None,
        };
        if let Some(text) = text {
            members.push((member, Value::Text(text.into())));
        }
    }
    Value::Record(members)
}

/// Cursor for a single acquisition's append-only observations. Public pure
/// queries always validate and scan their supplied snapshot from scratch.
#[derive(Default)]
pub(super) struct Progress {
    fields: Option<Vec<Field<'static>>>,
    index: ViewIndex,
    pub(super) records: u64,
}

impl Progress {
    pub(super) fn started(&self) -> bool {
        self.fields.is_some()
    }
}

pub(super) fn plan(
    standard: Standard,
    bindings: &'static [Binding],
    view: &Snapshot,
    flat: Option<bool>,
    capture: bool,
    named: bool,
    progress: Option<&mut Progress>,
) -> Result<Vec<PlannedRead>, XcvrError> {
    let mut fresh = Progress::default();
    let progress = progress.unwrap_or(&mut fresh);
    let sff = sff_sources(standard);
    if !sff.is_empty() {
        return match (Scan {
            standard,
            view: progress.index.observe(view),
            flat,
            decoding: false,
        })
        .sff(sff, !capture)
        {
            Err(Stop::Read(reads)) => {
                // Every byte is covered by the generated table's positive
                // passive evidence. Recheck the current catalog veto too.
                pure::check_passive(standard, &reads.iter().map(|r| r.range).collect::<Vec<_>>())?;
                Ok(reads)
            }
            Err(Stop::Error(e)) => Err(e),
            Err(Stop::Indirect) if named => Err(XcvrError::new(
                ErrorKind::Unsupported,
                Some(APPS.name().into()),
                "A required application byte is not directly addressable without a state change.",
            )),
            _ => Ok(Vec::new()),
        };
    }
    if progress.fields.is_none() {
        progress.fields = Some(fields(standard, bindings)?);
    }
    match (Scan {
        standard,
        view: progress.index.observe(view),
        flat,
        decoding: false,
    })
    .walk(
        progress.fields.as_deref().unwrap(),
        &mut progress.records,
        |_, _, _, _| (),
    ) {
        Err(Stop::Read(reads)) => {
            let ranges: Vec<_> = reads.iter().map(|r| r.range).collect();
            pure::check_passive(standard, &ranges)?;
            let catalog =
                catalog::family_catalog(standard.family).expect("CMIS binding needs its catalog");
            if !capture {
                if let Some(range) = ranges
                    .into_iter()
                    .find(|&r| !range_is_qualified_passive(catalog, standard.decoded_revision, r))
                {
                    return if named {
                        Err(XcvrError::new(ErrorKind::Unsupported, Some(APPS.name().into()), format!("Passive application read lacks complete read-effect qualification: page {:#04x}, byte {}.", range.page, range.offset)))
                    } else {
                        Ok(Vec::new())
                    };
                }
            }
            Ok(reads)
        }
        Err(Stop::Error(e)) => Err(e),
        Ok(_) | Err(Stop::Missing | Stop::Indirect | Stop::Malformed(_)) => Ok(Vec::new()),
    }
}

pub(super) fn value(
    standard: Standard,
    bindings: &[Binding],
    view: &Snapshot,
    flat: Option<bool>,
    named: bool,
) -> Result<Option<Value>, XcvrError> {
    let mut records = Vec::new();
    let mut index = ViewIndex::default();
    let scan = Scan {
        standard,
        view: index.observe(view),
        flat,
        decoding: true,
    };
    let sff = sff_sources(standard);
    let result = if sff.is_empty() {
        scan.walk(
            &fields(standard, bindings)?,
            &mut 0,
            |number, host, media, descriptor| {
                records.push(record(standard, host, media, number, descriptor));
            },
        )
    } else {
        scan.sff(sff, false).map(|list| records = list)
    };
    match result {
        Ok(()) => Ok(Some(Value::List(records))),
        Err(Stop::Error(e)) => Err(e),
        Err(Stop::Malformed(detail)) if named => Err(field_error(detail)),
        Err(Stop::Read(_) | Stop::Missing | Stop::Indirect) if named => {
            Err(pure::unavailable_value(APPS, Reason::NotSupplied))
        }
        Err(Stop::Malformed(_) | Stop::Read(_) | Stop::Missing | Stop::Indirect) => Ok(None),
    }
}
