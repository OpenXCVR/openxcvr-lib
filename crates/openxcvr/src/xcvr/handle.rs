//! Caller-directed acquisition, shared by transport handles and supplied-byte steps.
use super::{
    indexed::ViewIndex, json, media, open::Capture, pure, status, summary, underneath, Area,
    Concept, ErrorKind, FieldReading, Firmware, Health, Identity, LatchedFlags, Media, Monitoring,
    NamedValue, OpenOptions, Page, PageSet, RawPage, Readings, Standard, Status, Summary,
    XcvrError,
};
use crate::{catalog, classify, engine, TransportErrorKind};
use openxcvr_core::{
    field_catalog::FieldEntry, transport::Transport, types::management::*, Family,
};
use std::{collections::VecDeque, sync::Arc};

const REDACTED_READ_FAILURE: &str = "caller transport did not supply the requested read";

pub(crate) enum Source {
    Capture(Capture),
    Transport(Box<dyn Transport>),
    #[cfg(target_os = "linux")]
    Device(Box<dyn Transport>),
}

/// An opened module. Queries use fresh observations, never writes or a cache.
/// A step-opened handle has no transport; use its `begin_*` operations instead.
///
/// Live direct queries check observed identifier and revision bytes against
/// the opened `Standard`. After static admission, queries targeting hazardous
/// reads verify the header before those reads: upper memory (offsets 128 and
/// above, Upper 00h included) on CMIS and SFF-8636, clearing, acknowledge-on-read, unknown or write-only effects,
/// and SFF-8472 ranges outside the header that are not qualified passive.
/// This covers admitted latched flags, hazardous named fields or concepts,
/// and raw windows and page sets when they would make such a transfer.
/// The passive `identity`, `summary`, `readings`, `media`, `health` and
/// `status` methods and `get(Concept::Applications)` retain their existing
/// traces, as do passive area, concept and capability plans that already
/// stage a revision read. Captured sources and caller-driven `begin_*` steps
/// get no prelude. Static refusals still perform no reads.
///
/// This is a family and revision check, not module continuity tracking. A
/// replacement reporting the same identifier and revision, or even a different
/// identifier that routes to the same family, can pass. A swap during a query's
/// transfers can also go undetected. Continuity is the caller's responsibility.
pub struct Xcvr {
    pub(crate) source: Option<Source>,
    pub(crate) standard: Standard,
    pub(crate) flat_memory: Option<bool>,
    #[cfg(all(target_os = "linux", feature = "linux-i2c"))]
    pub(super) kmod_revision: Option<super::kmod::RevisionCompanion>,
}

impl Xcvr {
    /// Family and revision established at open.
    pub fn standard(&self) -> Standard {
        self.standard
    }
    fn run(&mut self, operation: Operation) -> Result<Output, XcvrError> {
        let extent = operation
            .underneath()
            .then(|| self.capture_pages())
            .flatten();
        let source = self.source.as_mut().ok_or_else(|| {
            invalid("No transport; use a begin_* operation and supply its reads.")
        })?;
        let flat = self.flat_memory;
        let extent = extent.as_deref();
        let captured = matches!(source, Source::Capture(_));
        let guarded = match source {
            Source::Capture(_) => false,
            #[cfg(target_os = "linux")]
            Source::Device(_) if operation.underneath() => false,
            _ => true,
        };
        let standard = self.standard;
        let mut acquisition = Acquisition::new(
            operation.family(),
            (!captured).then_some(standard),
            |v: &Snapshot, progress: &mut PlanningProgress| {
                // Once started, finish the SFF-8472 two-stage prelude before
                // re-entering the operation planner. Its bytes share this view.
                if progress.header == HeaderPrelude::Reading {
                    let header = pure::standard_verification_plan(standard, v)?;
                    if !header.reads.is_empty() {
                        return Ok(header);
                    }
                    progress.header = HeaderPrelude::Verified;
                }
                let plan = operation.plan_with_layout(v, flat, extent, captured, progress)?;
                if guarded
                    && progress.header == HeaderPrelude::NotStarted
                    && operation.needs_header(standard, &plan, v, flat)?
                {
                    let header = pure::standard_verification_plan(standard, v)?;
                    if !header.reads.is_empty() {
                        progress.header = HeaderPrelude::Reading;
                        return Ok(header);
                    }
                    progress.header = HeaderPrelude::Verified;
                }
                Ok(plan)
            },
        );
        let attempt = match source {
            #[cfg(all(target_os = "linux", feature = "linux-i2c"))]
            Source::Device(_) if operation.underneath() => {
                qualified_kmod_field(operation, &mut self.kmod_revision, &mut acquisition)
            }
            #[cfg(all(target_os = "linux", not(feature = "linux-i2c")))]
            Source::Device(_) if operation.underneath() => Err(device_underneath_refused()),
            _ => drive(source, &mut acquisition, operation.underneath()),
        };
        attempt
            .and_then(|()| {
                operation.decode_with_layout(&acquisition.view, flat, extent, |range| {
                    matches!(&*source, Source::Capture(capture)
                if !capture.supplies(ReadRequest::for_range(range, operation.family())))
                })
            })
            .map_err(|e| {
                if captured && matches!(operation, Operation::LatchedFlags(_)) {
                    e
                } else {
                    operation.annotate(e, &acquisition)
                }
            })
    }
    /// Passively recheck that the module still reports the opened family and
    /// revision without touching clearing registers or upper pages.
    ///
    /// Reads CMIS/SFF-8636 lower bytes 0–1, or SFF-8472 A0h byte 0 followed
    /// by byte 94. Returns [`ErrorKind::InvalidData`] if the identifier no
    /// longer routes to the opened family or the reported revision differs.
    /// Admitted hazardous live queries use this same check as described on
    /// [`Xcvr`]; the passive methods listed there retain their ordinary traces.
    /// A successful check does not distinguish modules reporting the same
    /// identifier and revision (or different identifiers in the same family
    /// with the same revision), nor fence subsequent transfers.
    pub fn verify_standard(&mut self) -> Result<(), XcvrError> {
        let standard = self.standard;
        let source = self.source.as_mut().ok_or_else(|| {
            invalid("No transport; use a begin_* operation and supply its reads.")
        })?;
        let mut acquisition = Acquisition::new(
            Some(standard.family),
            None,
            |v: &Snapshot, _: &mut PlanningProgress| pure::standard_verification_plan(standard, v),
        );
        drive(source, &mut acquisition, false)?;
        pure::verify_standard(standard, &acquisition.view)
    }

    fn capture_pages(&self) -> Option<Vec<Page>> {
        match &self.source {
            Some(Source::Capture(capture)) => Some(capture.pages().collect()),
            _ => None,
        }
    }
    /// Read one exact schema field or alias without consuming latched state.
    /// Use `page.field` to disambiguate, and a one-based lane for instanced fields.
    /// Library-opened devices refuse this except for the qualified CMIS revision
    /// read on a supporting [`super::open_kmod`] handle.
    pub fn field(&mut self, name: &str, lane: Option<u16>) -> Result<FieldReading, XcvrError> {
        self.read_field(name, lane, false)
    }
    /// Read one field, explicitly consenting to clear- and acknowledge-on-read.
    pub fn field_clearing(
        &mut self,
        name: &str,
        lane: Option<u16>,
    ) -> Result<FieldReading, XcvrError> {
        self.read_field(name, lane, true)
    }
    fn read_field(
        &mut self,
        name: &str,
        lane: Option<u16>,
        clearing: bool,
    ) -> Result<FieldReading, XcvrError> {
        let entry = underneath::resolve_field(self.standard, name, lane)?;
        match self
            .run(Operation::Field(self.standard, entry, clearing))
            .map_err(|e| e.with_subject(name))?
        {
            Output::Field(v) => Ok(v),
            _ => unreachable!(),
        }
    }
    /// Read a full caller-owned window without consuming latched state.
    pub fn raw_page(&mut self, bank: u8, page: Page) -> Result<RawPage, XcvrError> {
        self.read_page(bank, page, false)
    }
    /// Read a full window, explicitly consenting to clear- and acknowledge-on-read.
    pub fn raw_page_clearing(&mut self, bank: u8, page: Page) -> Result<RawPage, XcvrError> {
        self.read_page(bank, page, true)
    }
    fn read_page(&mut self, bank: u8, page: Page, clearing: bool) -> Result<RawPage, XcvrError> {
        match self.run(Operation::RawPage(self.standard, bank, page, clearing))? {
            Output::RawPage(v) => Ok(v),
            _ => unreachable!(),
        }
    }
    /// Read proven family windows. Report effect-withheld and unresolved
    /// candidates separately from absent windows.
    pub fn family_pages(&mut self) -> Result<PageSet, XcvrError> {
        self.read_family_pages(false)
    }
    /// Read proven family windows, consenting to clear- and acknowledge-on-read.
    /// Unknown effects are still withheld; unresolved windows are not probed.
    pub fn family_pages_clearing(&mut self) -> Result<PageSet, XcvrError> {
        self.read_family_pages(true)
    }
    fn read_family_pages(&mut self, clearing: bool) -> Result<PageSet, XcvrError> {
        match self.run(Operation::PageSet(self.standard, clearing))? {
            Output::PageSet(v) => Ok(v),
            _ => unreachable!(),
        }
    }
    /// Begin a passive named-field read; never touches the handle's source.
    pub fn begin_field(&self, name: &str, lane: Option<u16>) -> Result<Step, XcvrError> {
        self.begin_field_mode(name, lane, false)
    }
    /// Begin an explicitly clearing named-field read with supplied bytes.
    pub fn begin_field_clearing(&self, name: &str, lane: Option<u16>) -> Result<Step, XcvrError> {
        self.begin_field_mode(name, lane, true)
    }
    fn begin_field_mode(
        &self,
        name: &str,
        lane: Option<u16>,
        clearing: bool,
    ) -> Result<Step, XcvrError> {
        let entry = underneath::resolve_field(self.standard, name, lane)?;
        let mut step = self.begin_underneath(Operation::Field(self.standard, entry, clearing));
        step.field_subject = Some(name.into());
        Ok(step)
    }
    /// Begin a passive window read with supplied bytes. For a capture-opened
    /// handle, the step is scoped to that capture's page keys (not its bytes).
    pub fn begin_raw_page(&self, bank: u8, page: Page) -> Result<Step, XcvrError> {
        self.begin_raw_page_mode(bank, page, false)
    }
    /// Begin an explicitly clearing window read with supplied bytes.
    pub fn begin_raw_page_clearing(&self, bank: u8, page: Page) -> Result<Step, XcvrError> {
        self.begin_raw_page_mode(bank, page, true)
    }
    fn begin_raw_page_mode(&self, bank: u8, page: Page, clearing: bool) -> Result<Step, XcvrError> {
        underneath::validate_window(self.standard, bank, page)?;
        Ok(self.begin_underneath(Operation::RawPage(self.standard, bank, page, clearing)))
    }
    /// Begin a passive family-page read with supplied bytes. A capture-opened
    /// handle scopes the request to that capture's page keys, without reading it.
    pub fn begin_family_pages(&self) -> Step {
        self.begin_underneath(Operation::PageSet(self.standard, false))
    }
    /// Begin an explicitly clearing family-page read with supplied bytes.
    pub fn begin_family_pages_clearing(&self) -> Step {
        self.begin_underneath(Operation::PageSet(self.standard, true))
    }
    fn begin_underneath(&self, op: Operation) -> Step {
        Step::with_scope(op, self.flat_memory, self.capture_pages())
    }
    /// Read identity and its prerequisites.
    pub fn identity(&mut self) -> Result<Identity, XcvrError> {
        match self.run(Operation::Area(self.standard, Area::Identity))? {
            Output::Identity(v) => Ok(*v),
            _ => unreachable!(),
        }
    }
    /// Read available media declarations with the standard used to decode them.
    /// An incomplete application list is omitted rather than returned as a prefix.
    pub fn media(&mut self) -> Result<Media, XcvrError> {
        match self.run(Operation::Area(self.standard, Area::Media))? {
            Output::Media(v) => Ok(*v),
            _ => unreachable!(),
        }
    }
    /// Read available module and lane measurements.
    pub fn readings(&mut self) -> Result<Readings, XcvrError> {
        match self.run(Operation::Area(self.standard, Area::Readings))? {
            Output::Readings(v) => Ok(*v),
            _ => unreachable!(),
        }
    }
    /// Live threshold verdicts, without reading latched flags.
    pub fn health(&mut self) -> Result<Health, XcvrError> {
        match self.run(Operation::Area(self.standard, Area::Health))? {
            Output::Health(value) => Ok(*value),
            _ => unreachable!(),
        }
    }
    /// Read status without clearing a latched flag or acknowledging startup.
    pub fn status(&mut self) -> Result<Status, XcvrError> {
        match self.run(Operation::Area(self.standard, Area::Status))? {
            Output::Status(v) => Ok(*v),
            _ => unreachable!(),
        }
    }
    /// Read advertised VDM observables and thresholds without touching latched flags.
    ///
    /// Only VDM bank 0 is read. CMIS 5.3 §8.22 and 5.4 §8.27 allow additional
    /// VDM banks; their observables are not reported by this release.
    pub fn vdm(&mut self) -> Result<Monitoring, XcvrError> {
        match self.run(Operation::Area(self.standard, Area::Monitoring))? {
            Output::Monitoring(v) => Ok(*v),
            _ => unreachable!(),
        }
    }
    /// Read passive firmware registers. This never issues a CDB command.
    pub fn firmware(&mut self) -> Result<Firmware, XcvrError> {
        match self.run(Operation::Area(self.standard, Area::Firmware))? {
            Output::Firmware(v) => Ok(*v),
            _ => unreachable!(),
        }
    }
    /// Read the available passive areas using a single set of observations.
    pub fn summary(&mut self) -> Result<Summary, XcvrError> {
        match self.run(Operation::Summary(self.standard))? {
            Output::Summary(value) => Ok(*value),
            _ => unreachable!(),
        }
    }
    /// Begin an independent passive summary with caller-supplied reads.
    pub fn begin_summary(&self) -> Step {
        Step::with_layout(Operation::Summary(self.standard), self.flat_memory)
    }
    /// Read latched status and alarm/warning flags. On a live module the
    /// addressed flag bytes may clear; no startup acknowledgement is requested.
    pub fn latched_flags(&mut self) -> Result<LatchedFlags, XcvrError> {
        match self.run(Operation::LatchedFlags(self.standard))? {
            Output::LatchedFlags(v) => Ok(*v),
            _ => unreachable!(),
        }
    }
    /// Begin the explicitly clearing operation with caller-supplied reads.
    pub fn begin_latched_flags(&self) -> Step {
        Step::with_layout(Operation::LatchedFlags(self.standard), self.flat_memory)
    }
    /// Read one concept with the standard used to decode it.
    pub fn get(&mut self, concept: Concept) -> Result<NamedValue, XcvrError> {
        match self.run(Operation::Get(self.standard, concept))? {
            Output::Value(v) => Ok(v),
            _ => unreachable!(),
        }
    }
    /// Answer from advertisements and, for a capture, its known byte extent.
    /// Never reads the concept data to check whether it is available.
    pub fn supports(&mut self, concept: Concept) -> Result<pure::Support, XcvrError> {
        match self.run(Operation::Supports(self.standard, concept))? {
            Output::Support(v) => Ok(v),
            _ => unreachable!(),
        }
    }
    /// List capabilities using the same evidence as [`Self::supports`].
    pub fn capabilities(&mut self) -> Result<Vec<pure::Capability>, XcvrError> {
        match self.run(Operation::Capabilities(self.standard))? {
            Output::Capabilities(v) => Ok(v),
            _ => unreachable!(),
        }
    }
    /// Begin an independent area operation; it never touches this handle's transport.
    pub fn begin_read_area(&self, area: Area) -> Step {
        Step::with_layout(Operation::Area(self.standard, area), self.flat_memory)
    }
    /// Begin an independent concept operation.
    pub fn begin_get(&self, concept: Concept) -> Step {
        Step::with_layout(Operation::Get(self.standard, concept), self.flat_memory)
    }
    /// Begin a support operation using the step supplier's advertisements.
    /// The supplier has no extent contract; this handle's capture extent does
    /// not apply to independently supplied reads.
    pub fn begin_supports(&self, concept: Concept) -> Step {
        Step::with_layout(
            Operation::Supports(self.standard, concept),
            self.flat_memory,
        )
    }
    /// Begin an independent capabilities operation (see [`Self::begin_supports`]).
    pub fn begin_capabilities(&self) -> Step {
        Step::with_layout(Operation::Capabilities(self.standard), self.flat_memory)
    }
}

#[derive(Clone, Copy)]
enum Operation {
    Open(OpenOptions),
    Area(Standard, Area),
    Summary(Standard),
    LatchedFlags(Standard),
    Get(Standard, Concept),
    Supports(Standard, Concept),
    Capabilities(Standard),
    Field(Standard, FieldEntry<'static>, bool),
    RawPage(Standard, u8, Page, bool),
    PageSet(Standard, bool),
}
enum Output {
    Standard(Standard),
    Identity(Box<Identity>),
    Media(Box<Media>),
    Readings(Box<Readings>),
    Health(Box<Health>),
    Status(Box<Status>),
    Monitoring(Box<Monitoring>),
    Firmware(Box<Firmware>),
    Summary(Box<Summary>),
    LatchedFlags(Box<LatchedFlags>),
    Value(NamedValue),
    Support(pure::Support),
    Capabilities(Vec<pure::Capability>),
    Field(FieldReading),
    RawPage(RawPage),
    PageSet(PageSet),
}
impl Operation {
    fn underneath(self) -> bool {
        matches!(
            self,
            Self::Field(..) | Self::RawPage(..) | Self::PageSet(..)
        )
    }
    fn annotate<P>(self, error: XcvrError, acquisition: &Acquisition<P>) -> XcvrError {
        match self {
            Self::Field(s, _, true)
            | Self::RawPage(s, _, _, true)
            | Self::PageSet(s, true)
            | Self::LatchedFlags(s) => underneath::with_effect_uncertainty(
                s,
                error,
                acquisition
                    .view
                    .ranges
                    .iter()
                    .filter(|obs| obs.bytes().is_some())
                    .map(|obs| obs.range)
                    .chain(acquisition.outstanding.map(|(range, _)| range)),
            ),
            _ => error,
        }
    }
    fn standard(self) -> Option<Standard> {
        match self {
            Self::Open(_) => None,
            Self::Area(s, _)
            | Self::Summary(s)
            | Self::LatchedFlags(s)
            | Self::Get(s, _)
            | Self::Supports(s, _)
            | Self::Capabilities(s)
            | Self::Field(s, ..)
            | Self::RawPage(s, ..)
            | Self::PageSet(s, ..) => Some(s),
        }
    }
    fn family(self) -> Option<Family> {
        self.standard().map(|s| s.family)
    }
    fn needs_header(
        self,
        standard: Standard,
        plan: &pure::ReadPlan,
        view: &Snapshot,
        flat: Option<bool>,
    ) -> Result<bool, XcvrError> {
        if plan.reads.is_empty() {
            return Ok(false);
        }
        // These passive queries retain their established, supplied-step trace.
        if matches!(
            self,
            Self::Summary(_)
                | Self::Get(_, Concept::Applications)
                | Self::Area(
                    _,
                    Area::Identity | Area::Media | Area::Readings | Area::Health | Area::Status
                )
        ) {
            return Ok(false);
        }
        let catalog = catalog::family_catalog(standard.family).expect("opened family catalog");
        let hazardous = |range| hazardous_read(standard, catalog, range);
        let revision = pure::revision_range(standard.family);
        // Passive area, concept and capability queries that already stage
        // the shared revision check retain their plans. Underneath and
        // clearing queries do not qualify for this exception.
        if matches!(
            self,
            Self::Area(..) | Self::Get(..) | Self::Supports(..) | Self::Capabilities(..)
        ) && (view.get(revision).is_some()
            || plan.reads.iter().any(|read| read.range == revision))
        {
            return Ok(false);
        }
        if plan.reads.iter().any(|read| hazardous(read.range)) {
            return Ok(true);
        }
        // A named hazardous target can first need a passive layout,
        // advertisement or revision read. Guard it before that staging, but
        // only after its ordinary planner gives a nonempty, admitted plan.
        // On SFF-8636 with unestablished layout, an upper target can only
        // probe base advertisements; it cannot transfer the upper payload.
        let can_page = standard.family != Family::Sff8636 || flat == Some(false);
        Ok(match self {
            Self::LatchedFlags(_) => true,
            Self::Field(_, entry, _) => {
                (entry.range().page == 0 || can_page) && hazardous(entry.range())
            }
            Self::RawPage(_, _, Page::Upper(page), _) => page == 0 || can_page,
            Self::Get(_, concept) => {
                let mut bindings = pure::bound(standard)?
                    .iter()
                    .filter(|b| b.concept == concept);
                if let Some(first) = bindings.next() {
                    let hazardous_target = |binding| {
                        pure::entries(standard, binding).is_ok_and(|entries| {
                            !entries.is_empty()
                                && entries.iter().all(|entry| {
                                    let range = entry.range();
                                    (range.page == 0 || can_page) && hazardous(range)
                                })
                        })
                    };
                    hazardous_target(first) && bindings.all(hazardous_target)
                } else {
                    false
                }
            }
            _ => false,
        })
    }
    fn plan(self, view: &Snapshot) -> Result<pure::ReadPlan, XcvrError> {
        self.plan_with_layout(view, None, None, false, &mut PlanningProgress::default())
    }
    fn plan_with_layout(
        self,
        view: &Snapshot,
        flat: Option<bool>,
        capture: Option<&[Page]>,
        captured: bool,
        progress: &mut PlanningProgress,
    ) -> Result<pure::ReadPlan, XcvrError> {
        match self {
            Self::Open(_) => Ok(pure::standard_plan(view)),
            Self::Area(s, a) => pure::read_plan_with_layout(
                s,
                pure::Request::Area(a),
                view,
                flat,
                captured,
                (a == Area::Media && media::later(s)).then_some(&mut progress.applications),
            ),
            Self::Summary(s) => summary::plan(
                s,
                view,
                flat,
                captured,
                &mut progress.summary,
                &mut progress.applications,
            ),
            Self::LatchedFlags(s) => status::plan(
                s,
                pure::Request::Area(Area::LatchedFlags),
                view,
                flat,
                captured,
                true,
            ),
            Self::Get(s, c) => pure::read_plan_with_layout(
                s,
                pure::Request::Concept(c),
                view,
                flat,
                captured,
                (c == Concept::Applications && media::later(s))
                    .then_some(&mut progress.applications),
            ),
            Self::Supports(s, c) => pure::capability_plan_with_layout(
                s,
                Some(pure::Request::Concept(c)),
                view,
                flat,
                captured,
            ),
            Self::Capabilities(s) => {
                pure::capability_plan_with_layout(s, None, view, flat, captured)
            }
            Self::Field(s, e, clearing) => {
                underneath::field_plan(s, e, e.name(), clearing, view, flat, capture)
            }
            Self::RawPage(s, bank, p, clearing) => {
                underneath::raw_page_plan(s, bank, p, clearing, view, flat, capture)
            }
            Self::PageSet(s, clearing) => {
                underneath::family_pages_plan(s, clearing, view, flat, capture)
            }
        }
    }
    fn decode(self, view: &Snapshot) -> Result<Output, XcvrError> {
        self.decode_with_layout(view, None, None, |_| false)
    }
    fn decode_with_layout(
        self,
        view: &Snapshot,
        flat: Option<bool>,
        capture: Option<&[Page]>,
        known_absent: impl Fn(Range) -> bool,
    ) -> Result<Output, XcvrError> {
        match self {
            Self::Open(o) => pure::standard(view, o).map(Output::Standard),
            Self::Area(s, Area::Identity) => {
                pure::identity_with_layout(s, view, flat).map(|v| Output::Identity(Box::new(v)))
            }
            Self::Area(s, Area::Media) => {
                pure::media_with_layout(s, view, flat).map(|v| Output::Media(Box::new(v)))
            }
            Self::Area(s, Area::Readings) => {
                pure::readings_with_layout(s, view, flat).map(|v| Output::Readings(Box::new(v)))
            }
            Self::Area(s, Area::Health) => {
                pure::health_with_layout(s, view, flat).map(|v| Output::Health(Box::new(v)))
            }
            Self::Area(s, Area::Status) => {
                status::status(s, view, flat).map(|v| Output::Status(Box::new(v)))
            }
            Self::Area(s, Area::Monitoring) => {
                pure::monitoring_with_layout(s, view, flat).map(|v| Output::Monitoring(Box::new(v)))
            }
            Self::Area(s, Area::Firmware) => {
                pure::firmware_with_layout(s, view, flat).map(|v| Output::Firmware(Box::new(v)))
            }
            Self::Summary(s) => {
                summary::decode(s, view, flat).map(|v| Output::Summary(Box::new(v)))
            }
            Self::LatchedFlags(s) => {
                status::latched_flags(s, view, flat).map(|v| Output::LatchedFlags(Box::new(v)))
            }
            Self::Area(_, a) => Err(XcvrError::new(
                ErrorKind::Unsupported,
                Some(a.name().into()),
                "The module does not support this area.",
            )),
            Self::Get(standard, concept) => {
                let value = pure::get_with_layout(standard, concept, view, flat)?;
                Ok(Output::Value(NamedValue {
                    concept,
                    standard,
                    value,
                }))
            }
            Self::Supports(s, c) => {
                pure::supports_with_layout(s, c, view, flat, known_absent).map(Output::Support)
            }
            Self::Capabilities(s) => pure::capabilities_with_layout(s, view, flat, known_absent)
                .map(Output::Capabilities),
            Self::Field(s, e, clearing) => {
                underneath::decode_field(s, e, e.name(), clearing, view).map(Output::Field)
            }
            Self::RawPage(s, bank, p, _) => {
                underneath::decode_raw_page(s, bank, p, view).map(Output::RawPage)
            }
            Self::PageSet(s, clearing) => {
                underneath::decode_family_pages(s, clearing, view, flat, capture)
                    .map(Output::PageSet)
            }
        }
    }
    fn encode(self, output: Output) -> Result<String, XcvrError> {
        match (self, output) {
            (Self::Area(_, a), Output::Identity(v)) => json::area(a, v.standard, &v.values()),
            (Self::Area(_, a), Output::Media(v)) => json::area(a, v.standard, &v.values()),
            (Self::Area(_, a), Output::Readings(v)) => json::area(a, v.standard, &v.values()),
            (Self::Area(_, a), Output::Health(v)) => json::area(a, v.standard, &v.values()),
            (Self::Area(_, a), Output::Status(v)) => json::area(a, v.standard, &v.values()),
            (Self::Area(_, a), Output::Monitoring(v)) => json::area(a, v.standard, &v.values()),
            (Self::Area(_, a), Output::Firmware(v)) => json::area(a, v.standard, &v.values()),
            (Self::Summary(_), Output::Summary(v)) => json::summary(&v),
            (Self::LatchedFlags(_), Output::LatchedFlags(v)) => {
                json::area(Area::LatchedFlags, v.standard, &v.values())
            }
            (Self::Get(..), Output::Value(v)) => json::concept(v.concept, v.standard, &v.value),
            (Self::Supports(s, c), Output::Support(support)) => json::capabilities(
                s,
                &[pure::Capability {
                    standard: s,
                    concept: c,
                    support,
                }],
            ),
            (Self::Capabilities(s), Output::Capabilities(v)) => json::capabilities(s, &v),
            (Self::Field(..), Output::Field(v)) => json::field(&v),
            (Self::RawPage(..), Output::RawPage(v)) => json::raw_page(&v),
            (Self::PageSet(..), Output::PageSet(v)) => json::page_set(&v),
            _ => unreachable!(),
        }
    }
}

/// One planned read, in the exact argument order/conventions of `Transport::read`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadRequest {
    /// Transport slave address (including SFF-8472's A0/A2 mapping).
    pub slave_addr: u8,
    /// Page selector.
    pub page: u8,
    /// Bank selector.
    pub bank: u8,
    /// Byte offset.
    pub offset: u8,
    /// Exact byte count required by `supply`.
    pub len: usize,
}

impl ReadRequest {
    pub(super) fn for_range(range: Range, family: Option<Family>) -> Self {
        Self {
            slave_addr: if family == Some(Family::Sff8472) {
                range.address << 1
            } else {
                range.address
            },
            page: range.page,
            bank: range.bank,
            offset: range.offset,
            len: usize::from(range.len),
        }
    }
}

/// An independent open or query in progress. Owns its plan and observations,
/// never a transport or a borrowed handle, and can be sent to another thread.
/// Errors of the operation are terminal
/// outcomes: `next_read` returns None, and the matching finish returns the error.
/// Misuse errors leave the operation unchanged. Finishing never frees the step.
pub struct Step {
    operation: Operation,
    acquisition: Acquisition<Box<Planner>>,
    result: Option<Result<Output, XcvrError>>,
    finished: bool,
    flat_memory: Option<bool>,
    capture: Option<Arc<[Page]>>,
    field_subject: Option<String>,
}
type Planner =
    dyn Fn(&Snapshot, &mut PlanningProgress) -> Result<pure::ReadPlan, XcvrError> + Send + Sync;
impl Step {
    /// Begin an open with caller-supplied reads.
    pub fn open(options: OpenOptions) -> Self {
        Self::new(Operation::Open(options))
    }
    fn new(operation: Operation) -> Self {
        Self::with_layout(operation, None)
    }
    fn with_layout(operation: Operation, flat_memory: Option<bool>) -> Self {
        Self::with_scope(operation, flat_memory, None)
    }
    fn with_scope(
        operation: Operation,
        flat_memory: Option<bool>,
        capture: Option<Vec<Page>>,
    ) -> Self {
        let capture = capture.map(Arc::<[Page]>::from);
        let extent = capture.clone();
        Self {
            flat_memory,
            operation,
            acquisition: Acquisition::new(
                operation.family(),
                None,
                Box::new(move |v, progress| {
                    operation.plan_with_layout(v, flat_memory, extent.as_deref(), false, progress)
                }),
            ),
            capture,
            field_subject: None,
            result: None,
            finished: false,
        }
    }
    /// Obtain the outstanding read, idempotently, or None when finishable.
    pub fn next_read(&mut self) -> Result<Option<ReadRequest>, XcvrError> {
        if self.finished {
            return Err(invalid("Step already finished."));
        }
        if self.result.is_some() {
            return Ok(None);
        }
        match self.acquisition.next() {
            Ok(Some(read)) => Ok(Some(read)),
            Ok(None) => {
                self.result = Some(self.operation.decode_with_layout(
                    &self.acquisition.view,
                    self.flat_memory,
                    self.capture.as_deref(),
                    |_| false,
                ));
                if self.result.as_ref().is_some_and(Result::is_err) {
                    self.acquisition.progress = PlanningProgress::default();
                }
                Ok(None)
            }
            Err(error) => {
                self.result = Some(Err(error));
                Ok(None)
            }
        }
    }
    /// Answer the outstanding read exactly once; wrong lengths are retryable.
    pub fn supply(&mut self, bytes: &[u8]) -> Result<(), XcvrError> {
        if self.finished || self.result.is_some() {
            return Err(invalid("No outstanding read."));
        }
        self.acquisition.supply(bytes)?;
        self.next_read()?;
        Ok(())
    }
    /// Terminate an outstanding read with the caller's transport error message.
    pub fn supply_failure(&mut self, message: Option<&str>) -> Result<(), XcvrError> {
        if self.finished || self.result.is_some() {
            return Err(invalid("No outstanding read."));
        }
        let error = self.acquisition.failure(if self.operation.underneath() {
            Some(REDACTED_READ_FAILURE)
        } else {
            message
        })?;
        self.result = Some(Err(error));
        Ok(())
    }
    fn take(&mut self, open: bool) -> Result<Result<Output, XcvrError>, XcvrError> {
        if self.finished
            || open != matches!(self.operation, Operation::Open(_))
            || self.result.is_none()
        {
            return Err(invalid(
                "Wrong finish kind, unfinished or already finished step.",
            ));
        }
        self.finished = true;
        Ok(self.result.take().unwrap())
    }
    /// Finish an open. The outer Result diagnoses misuse without consuming it;
    /// the inner Result is the terminal operation outcome.
    pub fn finish_open(&mut self) -> Result<Result<Xcvr, XcvrError>, XcvrError> {
        Ok(self.take(true)?.map(|v| match v {
            Output::Standard(standard) => Xcvr {
                source: None,
                flat_memory: None,
                standard,
                #[cfg(all(target_os = "linux", feature = "linux-i2c"))]
                kmod_revision: None,
            },
            _ => unreachable!(),
        }))
    }
    /// Finish a query using the direct calls' canonical encoder. Outer errors
    /// diagnose misuse; inner errors are the operation's terminal outcome.
    pub fn finish_json(&mut self) -> Result<Result<String, XcvrError>, XcvrError> {
        let result = self.take(false)?;
        Ok(result.and_then(|v| self.operation.encode(v)).map_err(|e| {
            let e = self.operation.annotate(e, &self.acquisition);
            if let Some(name) = self.field_subject.as_deref() {
                e.with_subject(name)
            } else {
                e
            }
        }))
    }
}

fn invalid(message: &str) -> XcvrError {
    XcvrError::new(ErrorKind::InvalidRequest, None, message)
}
fn internal(message: &str) -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidData,
        None,
        format!("Internal acquisition error: {message}."),
    )
}

fn hazardous_read(standard: Standard, catalog: &catalog::FamilyCatalog, range: Range) -> bool {
    let revision = standard.decoded_revision;
    if standard.family == Family::Sff8472 {
        let identifier = Range {
            offset: 0,
            ..pure::revision_range(standard.family)
        };
        range != identifier
            && range != pure::revision_range(standard.family)
            && !engine::range_is_qualified_passive(catalog, revision, range)
    } else {
        // Upper memory (offset 128 and above) of any page, Upper 00h included.
        range.page != 0
            || usize::from(range.offset) + usize::from(range.len) > 128
            || engine::restrictive_effect(catalog, revision, range).is_some()
            || engine::underneath_effects(catalog, revision, range).contains(&ReadEffect::Unknown)
    }
}

#[derive(Default, PartialEq, Eq)]
enum HeaderPrelude {
    #[default]
    NotStarted,
    Reading,
    Verified,
}

#[derive(Default)]
struct PlanningProgress {
    applications: media::Progress,
    summary: summary::Progress,
    header: HeaderPrelude,
}

struct Acquisition<P> {
    view: Snapshot,
    index: ViewIndex,
    provenance: (ModuleGeneration, CacheEpoch),
    family: Option<Family>,
    plan: P,
    verify: Option<Standard>,
    reads: VecDeque<Range>,
    outstanding: Option<(Range, ReadRequest)>,
    rounds: usize,
    progress: PlanningProgress,
}
impl<P: Fn(&Snapshot, &mut PlanningProgress) -> Result<pure::ReadPlan, XcvrError>> Acquisition<P> {
    fn new(family: Option<Family>, verify: Option<Standard>, plan: P) -> Self {
        let provenance = (ModuleGeneration(0), CacheEpoch(0));
        Self {
            index: ViewIndex::default(),
            provenance,
            view: Snapshot {
                validity_interval: (MonoTime(0), MonoTime(0)),
                generation: provenance.0,
                epoch: provenance.1,
                ranges: Vec::new(),
            },
            family,
            plan,
            verify,
            reads: VecDeque::new(),
            outstanding: None,
            rounds: 0,
            progress: PlanningProgress::default(),
        }
    }
    fn ensure_current(&mut self) -> Result<(), XcvrError> {
        if (self.view.generation, self.view.epoch) != self.provenance {
            // This acquisition cannot re-stamp outstanding work or reuse
            // completed plans across a fence. Start a new operation instead.
            self.progress = PlanningProgress::default();
            self.reads.clear();
            self.outstanding = None;
            return Err(pure::input(InputError::StaleObservation));
        }
        Ok(())
    }
    fn next(&mut self) -> Result<Option<ReadRequest>, XcvrError> {
        let result = self.next_request();
        if result.is_err() {
            self.progress = PlanningProgress::default();
        }
        result
    }
    fn next_request(&mut self) -> Result<Option<ReadRequest>, XcvrError> {
        self.ensure_current()?;
        if let Some((_, request)) = self.outstanding {
            return Ok(Some(request));
        }
        if self.reads.is_empty() {
            // The staged prelude checks its own evidence with the full
            // verifier, including SFF-8472's identifier-before-compliance gate.
            if let Some(standard) = self
                .verify
                .filter(|_| self.progress.header != HeaderPrelude::Reading)
            {
                let observed = self.index.observe(&self.view);
                pure::verify_indexed_header_if_present(standard, &observed)?;
            }
            if self.rounds == 256 {
                return Err(internal("planner exceeded the round limit"));
            }
            self.rounds += 1;
            let before = self.progress.applications.records;
            self.reads = (self.plan)(&self.view, &mut self.progress)?
                .reads
                .into_iter()
                .map(|r| r.range)
                .collect();
            // A committed application slot proves progress within the schema
            // bound. Keep the original round guard for stalled plans and all
            // other operations, not as an accidental limit on the NAD array.
            if self.progress.applications.records > before {
                self.rounds = 0;
            }
            if self.reads.is_empty() {
                return Ok(None);
            }
        }
        let range = self.reads.pop_front().unwrap();
        range
            .validate()
            .map_err(|_| internal("planner returned an invalid range"))?;
        // Only this acquisition appends to its view. Check the new extent
        // against existing ones without revalidating all prior range pairs.
        if self.index.overlaps(&self.view, range) {
            return Err(internal("planner repeated answered bytes"));
        }
        let detected = self.family.or_else(|| {
            let head = supplied_bytes(
                &self.index.observe(&self.view),
                Range {
                    address: 0x50,
                    bank: 0,
                    page: 0,
                    offset: 0,
                    len: 2,
                },
                self.view.generation,
                self.view.epoch,
            )
            .ok()?;
            super::revision::family(head[0], head[1]).ok()
        });
        let request = ReadRequest::for_range(range, detected);
        self.outstanding = Some((range, request));
        Ok(Some(request))
    }
    fn record(&mut self, range: Range, outcome: RangeOutcome) {
        // Only the planner's validated non-overlapping range (or disjoint
        // prefix and suffix of it) reaches this point, with exact byte lengths.
        self.index.record(range);
        self.view.ranges.push(RangeObservation {
            range,
            outcome,
            stamp: ObservationStamp {
                generation: self.view.generation,
                epoch: self.view.epoch,
                started_at: MonoTime(0),
                completed_at: MonoTime(0),
                source: ObservationSource::Supplied,
                freshness: Freshness::Fresh,
                consumed_effects: Vec::new(),
            },
            requester: ReadRequester::PassiveInspection,
        });
    }
    fn answer_prefix(&mut self, bytes: &[u8]) -> Result<(), XcvrError> {
        self.ensure_current()?;
        let (range, _) = self
            .outstanding
            .take()
            .ok_or_else(|| invalid("No outstanding read."))?;
        let len = bytes.len() as u16;
        debug_assert!(len <= range.len);
        if len != 0 {
            self.record(Range { len, ..range }, RangeOutcome::Bytes(bytes.to_vec()));
        }
        if len < range.len {
            self.progress = PlanningProgress::default();
            // A coalesced capture read can contain complete fields followed
            // by missing bytes. Keep the supplied prefix without padding it.
            self.record(
                Range {
                    offset: (u16::from(range.offset) + len) as u8,
                    len: range.len - len,
                    ..range
                },
                RangeOutcome::Absent,
            );
        }
        Ok(())
    }
    fn supply(&mut self, bytes: &[u8]) -> Result<(), XcvrError> {
        let (_, read) = self
            .outstanding
            .ok_or_else(|| invalid("No outstanding read."))?;
        if bytes.len() != read.len {
            return Err(invalid(
                "Supplied bytes must exactly match the requested length.",
            ));
        }
        self.answer_prefix(bytes)
    }
    fn failure(&mut self, message: Option<&str>) -> Result<XcvrError, XcvrError> {
        let (range, _) = self
            .outstanding
            .ok_or_else(|| invalid("No outstanding read."))?;
        self.progress = PlanningProgress::default();
        let subject = format!(
            "address=0x{:02x} bank={} page=0x{:02x} offset={} length={}",
            range.address, range.bank, range.page, range.offset, range.len
        );
        Ok(XcvrError::new(
            ErrorKind::Transport,
            Some(subject.clone()),
            format!("Read {subject}: {}", message.unwrap_or("")),
        ))
    }
}
pub(super) fn acquire(
    source: &mut Source,
    family: Option<Family>,
    plan: impl Fn(&Snapshot) -> Result<pure::ReadPlan, XcvrError>,
) -> Result<Snapshot, XcvrError> {
    let mut acquisition =
        Acquisition::new(family, None, |v: &Snapshot, _: &mut PlanningProgress| {
            plan(v)
        });
    drive(source, &mut acquisition, false)?;
    Ok(acquisition.view)
}

#[cfg(target_os = "linux")]
fn device_underneath_refused() -> XcvrError {
    invalid(
        "Underneath access requires caller-supplied bytes or transport, not a library-opened device.",
    )
}

#[cfg(all(target_os = "linux", feature = "linux-i2c"))]
fn qualified_kmod_field<
    P: Fn(&Snapshot, &mut PlanningProgress) -> Result<pure::ReadPlan, XcvrError>,
>(
    operation: Operation,
    bound: &mut Option<super::kmod::RevisionCompanion>,
    acquisition: &mut Acquisition<P>,
) -> Result<(), XcvrError> {
    use crate::catalog::FieldKind;
    // Fixed footprint of XCVR_IOC_CMIS_REVISION, not a range transport.
    const FOOTPRINT: Range = Range {
        address: 0x50,
        bank: 0,
        page: 0,
        offset: 1,
        len: 1,
    };
    let refuse = device_underneath_refused;
    let Operation::Field(standard, entry, false) = operation else {
        return Err(refuse());
    };
    if bound.is_none()
        || standard.family != Family::Cmis
        || standard.assumed
        || entry.name() != "cmis_revision"
        || entry.lane.is_some()
        || entry.row.page_label != "lower"
        || entry.range() != FOOTPRINT
        || entry.bit_offset != 0
        || entry.width_bits() != 8
        || entry.row.kind != FieldKind::U8
        || entry.row.read_effects != [ReadEffect::None]
    {
        return Err(refuse());
    }
    // The shared planner checks the complete byte for read effects and must
    // request only this byte. It serves as both revision evidence and payload.
    acquisition.next()?;
    if !matches!(acquisition.outstanding, Some((FOOTPRINT, _))) || !acquisition.reads.is_empty() {
        return Err(refuse());
    }
    let byte = super::kmod::RevisionCompanion::read(bound, standard.reported_revision)?;
    acquisition.supply(&[byte])?;
    if acquisition.next()?.is_some() {
        return Err(refuse());
    }
    Ok(())
}

fn drive<P: Fn(&Snapshot, &mut PlanningProgress) -> Result<pure::ReadPlan, XcvrError>>(
    source: &mut Source,
    acquisition: &mut Acquisition<P>,
    redact: bool,
) -> Result<(), XcvrError> {
    while let Some(r) = acquisition.next()? {
        let transport = match source {
            Source::Capture(capture) => {
                acquisition.answer_prefix(capture.prefix(r))?;
                continue;
            }
            Source::Transport(transport) => transport,
            #[cfg(target_os = "linux")]
            Source::Device(transport) => transport,
        };
        let mut bytes = vec![0; r.len];
        if let Err(e) = transport.read(r.slave_addr, r.page, r.bank, r.offset, &mut bytes) {
            // A bank that the transport cannot reach is a gap in the source, as in a
            // capture. It is not a failed read.
            if r.bank != 0
                && classify::transport_failure(&e)
                    .is_some_and(|e| e.kind == TransportErrorKind::Unsupported)
            {
                acquisition.answer_prefix(&[])?;
                continue;
            }
            let message = if redact {
                REDACTED_READ_FAILURE.into()
            } else {
                e.to_string()
            };
            return Err(acquisition
                .failure(Some(&message))?
                .with_transport_cause(&e, redact.then_some(REDACTED_READ_FAILURE)));
        }
        acquisition.supply(&bytes)?;
    }
    Ok(())
}

pub(crate) fn open_owned(mut source: Source, options: OpenOptions) -> Result<Xcvr, XcvrError> {
    let operation = Operation::Open(options);
    let view = acquire(&mut source, None, |v| operation.plan(v))?;
    match operation.decode(&view)? {
        Output::Standard(standard) => Ok(Xcvr {
            source: Some(source),
            flat_memory: None,
            standard,
            #[cfg(all(target_os = "linux", feature = "linux-i2c"))]
            kmod_revision: None,
        }),
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core::transport::BufTransport,
        engine::PlannedRead,
        xcvr::{open_path, OpenOptions},
    };

    fn plan(range: Range) -> pure::ReadPlan {
        pure::ReadPlan {
            standard: None,
            reads: vec![PlannedRead {
                range,
                purpose: "test witness",
                optional: false,
            }],
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn underneath_does_not_reopen_or_lend_a_library_owned_device() {
        let mut h = open_owned(
            Source::Device(Box::new(BufTransport::from_slice(&[0x18, 0x53]))),
            OpenOptions::default(),
        )
        .unwrap();
        // The transport has no bytes beyond the open probe. None of these
        // paths may reach it, regardless of explicit consent to read effects.
        assert_eq!(
            h.field("low_pwr_request_sw", None).unwrap_err().kind(),
            ErrorKind::InvalidRequest
        );
        assert_eq!(
            h.raw_page_clearing(0, Page::Lower).unwrap_err().kind(),
            ErrorKind::InvalidRequest
        );
        assert_eq!(
            h.family_pages_clearing().unwrap_err().kind(),
            ErrorKind::InvalidRequest
        );
        assert_eq!(h.family().err().unwrap().kind(), ErrorKind::InvalidRequest);
    }

    #[test]
    fn summary_cursor_preserves_fixture_goldens() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests");
        for stem in [
            "cmis/synthetic-cmis-5-2-qsfp-dd",
            "sff-8636/synthetic-sff8636-rev2-8",
            "sff-8472/synthetic-sfp28-25g-sr",
        ] {
            let mut handle =
                open_path(root.join("fixtures").join(stem), OpenOptions::default()).unwrap();
            let actual = json::summary(&handle.summary().unwrap()).unwrap();
            let golden = std::fs::read_to_string(
                root.join("golden/unified")
                    .join(format!("{stem}.summary.json")),
            )
            .unwrap();
            assert_eq!(actual, golden.trim_end(), "{stem}");
        }
    }

    fn summary_with_completed_identity() -> (Step, ReadRequest) {
        let stem = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/cmis/synthetic-cmis-5-2-qsfp-dd");
        let handle = open_path(stem, OpenOptions::default()).unwrap();
        let mut step = handle.begin_summary();
        let Some(Source::Capture(capture)) = handle.source else {
            panic!("expected a capture source");
        };
        loop {
            let read = step
                .next_read()
                .unwrap()
                .expect("summary must issue further reads");
            if step.acquisition.progress.summary.next_area_idx > 0 {
                return (step, read);
            }
            step.supply(capture.prefix(read)).unwrap();
        }
    }

    #[test]
    fn summary_cursor_resets_after_failure_and_partial_read() {
        let (mut step, read) = summary_with_completed_identity();
        step.supply(&vec![0; read.len - 1]).unwrap_err();
        assert!(
            step.acquisition.progress.summary.next_area_idx > 0,
            "retryable misuse changed the cursor"
        );
        assert_eq!(step.next_read().unwrap(), Some(read));
        step.supply_failure(Some("read failed")).unwrap();
        assert_eq!(step.acquisition.progress.summary.next_area_idx, 0);
        assert_eq!(step.next_read().unwrap(), None);
        assert_eq!(
            step.finish_json().unwrap().unwrap_err().kind(),
            ErrorKind::Transport
        );

        let (mut step, _) = summary_with_completed_identity();
        // A capture can supply only a prefix; the public Step requires exact lengths.
        step.acquisition.answer_prefix(&[]).unwrap();
        assert_eq!(step.acquisition.progress.summary.next_area_idx, 0);
    }

    #[test]
    fn summary_cursor_cannot_cross_a_generation_or_epoch_fence() {
        for generation_changed in [true, false] {
            let (mut step, read) = summary_with_completed_identity();
            let before = step.acquisition.view.ranges.len();
            if generation_changed {
                step.acquisition.view.generation = ModuleGeneration(1);
                assert_eq!(step.next_read().unwrap(), None);
                assert_eq!(
                    step.finish_json().unwrap().unwrap_err(),
                    pure::input(InputError::StaleObservation)
                );
            } else {
                step.acquisition.view.epoch = CacheEpoch(1);
                assert_eq!(
                    step.supply(&vec![0; read.len]).unwrap_err(),
                    pure::input(InputError::StaleObservation)
                );
            }
            assert_eq!(step.acquisition.progress.summary.next_area_idx, 0);
            assert_eq!(step.acquisition.view.ranges.len(), before);
            assert!(step.acquisition.outstanding.is_none());
        }
    }

    #[test]
    fn round_limit_counts_plans_not_reads() {
        let range = Range {
            address: 0x50,
            page: 0,
            bank: 0,
            offset: 0,
            len: 1,
        };
        let mut acquisition =
            Acquisition::new(None, None, |v: &Snapshot, _: &mut PlanningProgress| {
                let mut p = plan(Range {
                    page: v.ranges.len() as u8,
                    bank: (v.ranges.len() / 256) as u8,
                    ..range
                });
                if v.ranges.is_empty() {
                    p.reads.extend((1..300).map(|i| PlannedRead {
                        range: Range {
                            page: (i % 256) as u8,
                            bank: (i / 256) as u8,
                            ..range
                        },
                        purpose: "many reads",
                        optional: false,
                    }));
                }
                Ok(p)
            });
        for _ in 0..300 {
            acquisition.next().unwrap().unwrap();
            acquisition.supply(&[0]).unwrap();
        }
        assert_eq!(acquisition.rounds, 1);
        for _ in 1..256 {
            acquisition.next().unwrap().unwrap();
            acquisition.supply(&[0]).unwrap();
        }
        assert!(acquisition
            .next()
            .unwrap_err()
            .message()
            .contains("round limit"));
    }

    #[test]
    fn same_round_detection_and_range_guards() {
        let range = Range {
            address: 0x50,
            bank: 0,
            page: 0,
            offset: 0,
            len: 2,
        };
        let mut acquisition =
            Acquisition::new(None, None, |_: &Snapshot, _: &mut PlanningProgress| {
                let mut p = plan(range);
                p.reads.extend(
                    plan(Range {
                        offset: 94,
                        len: 1,
                        ..range
                    })
                    .reads,
                );
                Ok(p)
            });
        assert_eq!(acquisition.next().unwrap().unwrap().slave_addr, 0x50);
        acquisition.supply(&[3, 0]).unwrap();
        assert_eq!(acquisition.next().unwrap().unwrap().slave_addr, 0xa0);
        let mut invalid = Acquisition::new(None, None, |_: &Snapshot, _: &mut PlanningProgress| {
            Ok(plan(Range {
                offset: 255,
                len: 2,
                ..range
            }))
        });
        assert!(invalid
            .next()
            .unwrap_err()
            .message()
            .contains("invalid range"));
    }

    #[test]
    fn a_repeated_plan_fails_instead_of_spinning() {
        let range = Range {
            address: 0x50,
            bank: 0,
            page: 0,
            offset: 0,
            len: 1,
        };
        let mut source = Source::Transport(Box::new(BufTransport::from_slice(&[0])));
        let error = acquire(&mut source, None, |_| Ok(plan(range))).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(error.message().contains("repeated answered bytes"));
    }

    #[test]
    fn sfp_diagnostics_map_seven_bit_51_to_transport_a2() {
        // Task 9 binds identity only (A0h); explicitly exercise the acquisition
        // mechanism for A2h against the same independent diagnostics fixture.
        let stem = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/sff-8472/finisar-ftlx8571d3bcl-mup0wb0");
        let mut h = open_path(&stem, OpenOptions::default()).unwrap();
        let range = Range {
            address: 0x51,
            bank: 0,
            page: 0,
            offset: 96,
            len: 14,
        };
        let view = acquire(h.source.as_mut().unwrap(), Some(Family::Sff8472), |view| {
            if view.ranges.is_empty() {
                Ok(plan(range))
            } else {
                Ok(pure::ReadPlan {
                    standard: None,
                    reads: vec![],
                })
            }
        })
        .unwrap();
        let capture = std::fs::read(stem.with_extension("a2h.bin")).unwrap();
        assert_eq!(view.ranges[0].bytes().unwrap(), &capture[96..110]);
    }
    #[test]
    fn vdm_advertisement_reuses_established_paged_layout() {
        let mut handle = super::super::open_transport(
            BufTransport::from_slice(&[0x18, 0x54]),
            OpenOptions::default(),
        )
        .unwrap();
        handle.flat_memory = Some(false); // the fact open_i2c retains from Layout
        let mut step = handle.begin_supports(Concept::VdmObservables);
        let read = step.next_read().unwrap().unwrap();
        assert_eq!(
            (read.bank, read.page, read.offset, read.len),
            (0, 1, 142, 1)
        );
        step.supply(&[0]).unwrap();
        assert!(step.next_read().unwrap().is_none());
    }

    #[test]
    fn established_flat_layout_applies_to_direct_and_step_operations() {
        let mut bytes = vec![0; 256];
        bytes[0] = 0x11;
        bytes[1] = 0x0a;
        // Both advertisements true, but a flat layout still excludes page 02h.
        bytes[129] = 0x10;
        bytes[195] = 0x80;
        let mut handle =
            super::super::open_transport(BufTransport::from_slice(&bytes), OpenOptions::default())
                .unwrap();
        handle.flat_memory = Some(true); // the fact open_i2c retains from Layout
        assert_eq!(
            handle.supports(Concept::Clei).unwrap(),
            pure::Support::Unsupported(pure::Reason::NotAdvertised)
        );
        assert_eq!(
            handle.get(Concept::Clei).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        let mut step = handle.begin_get(Concept::Clei);
        while let Some(read) = step.next_read().unwrap() {
            assert_eq!((read.page, read.offset, read.len), (0, 1, 1));
            step.supply(&[0x0a]).unwrap();
        }
        assert_eq!(
            step.finish_json().unwrap().unwrap_err().kind(),
            ErrorKind::Unsupported
        );
    }
}
