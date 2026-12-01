use super::{
    catalog, error, missing, plan,
    raw_page::{page_check, PageCheck, Window},
    schema_page, RawPage,
};
use crate::{
    observation::{engine, PlannedRead},
    xcvr::{handle::Source, pure, ErrorKind, Page, Standard, Xcvr, XcvrError},
    CmisModule, ModuleError, Sff8472Module, Sff8636Module,
};
use openxcvr_core::{
    transport::Transport,
    types::management::{ReadEffect, Snapshot},
    DetectError, Family,
};
use std::{collections::BTreeSet, fmt};

/// A known-present page withheld because its read effects were not consented to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    /// Skipped window.
    pub page: Page,
    /// Skipped bank.
    pub bank: u8,
    /// State-changing effects precluding a passive read.
    pub effects: Vec<ReadEffect>,
    /// Clearing call, only if it can consent to all the page's effects.
    pub use_instead: Option<&'static str>,
}

/// Why passive evidence cannot settle a catalog window's presence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnresolvedReason {
    /// The source did not establish memory layout and it cannot be read passively.
    LayoutUnestablished,
    /// The schema says passive advertisement cannot settle presence.
    NoPassiveAdvertisement,
    /// A declared advertisement operand is undefined at the decoded revision.
    AdvertisementUndefinedAtRevision,
}

impl UnresolvedReason {
    /// Stable reason token used by the canonical encoder.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LayoutUnestablished => "layout_unestablished",
            Self::NoPassiveAdvertisement => "no_passive_advertisement",
            Self::AdvertisementUndefinedAtRevision => "advertisement_undefined_at_revision",
        }
    }

    pub(super) fn refusal(self, subject: &str) -> XcvrError {
        let detail = match self {
            Self::LayoutUnestablished => {
                "the memory layout was not established and cannot be read passively"
            }
            Self::NoPassiveAdvertisement => {
                "the schema declares no conclusive passive advertisement"
            }
            Self::AdvertisementUndefinedAtRevision => {
                "the schema's advertisement is undefined at this revision"
            }
        };
        error(
            ErrorKind::Unsupported,
            subject,
            format!("Page presence is unknown: {detail}."),
        )
    }
}

/// A catalog window that was not probed and could not be classified passively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnresolvedPage {
    /// Candidate bank; multiple banks can remain unresolved for the same page.
    pub bank: u8,
    /// Candidate window.
    pub page: Page,
    /// Why its presence could not be classified.
    pub reason: UnresolvedReason,
}

/// Available family pages and the windows omitted from the set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageSet {
    /// Revision provenance of the set and of every page.
    pub standard: Standard,
    /// Complete pages, ordered by bank and page.
    pub pages: Vec<RawPage>,
    /// Supplied or advertised pages omitted because of their effects.
    pub left_out: Vec<LeftOut>,
    /// Catalog windows outside the capture extent or proven not advertised.
    pub absent: Vec<(u8, Page)>,
    /// Unproved candidates, ordered by bank and page. They are never read or absent.
    pub unresolved: Vec<UnresolvedPage>,
}

/// Native family access over the caller's borrowed transport.
#[derive(Debug)]
pub struct FamilyAccess<'a> {
    /// The handle's strict (non-assumed) standard.
    pub standard: Standard,
    /// Advanced, caller-directed adapter; its methods are not unified reads.
    pub module: FamilyModule<'a>,
}

/// The native adapter for a handle's family.
pub enum FamilyModule<'a> {
    /// CMIS.
    Cmis(Box<CmisModule<HandleTransport<'a>>>),
    /// SFF-8636.
    Sff8636(Sff8636Module<HandleTransport<'a>>),
    /// SFF-8472.
    Sff8472(Sff8472Module<HandleTransport<'a>>),
}

impl fmt::Debug for FamilyModule<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Cmis(_) => "Cmis(..)",
            Self::Sff8636(_) => "Sff8636(..)",
            Self::Sff8472(_) => "Sff8472(..)",
        })
    }
}

/// Borrow of the transport explicitly supplied by the caller at open.
pub struct HandleTransport<'a>(&'a mut dyn Transport);

impl Transport for HandleTransport<'_> {
    fn read(&mut self, a: u8, p: u8, b: u8, o: u8, out: &mut [u8]) -> Result<(), ModuleError> {
        self.0.read(a, p, b, o, out)
    }
    fn write(&mut self, a: u8, p: u8, b: u8, o: u8, data: &[u8]) -> Result<(), ModuleError> {
        self.0.write(a, p, b, o, data)
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        self.0.probe()
    }
}
impl openxcvr_cmis::module::CmisTransport for HandleTransport<'_> {}

impl Xcvr {
    /// Borrow the native module over an explicitly supplied transport. This call
    /// does not write; subsequent use of the adapter is caller-directed and
    /// has exactly the authority of that transport. No library-opened device
    /// transport or assumed revision is handed out here.
    pub fn family(&mut self) -> Result<FamilyAccess<'_>, XcvrError> {
        let standard = self.standard;
        if standard.assumed {
            return Err(error(
                ErrorKind::UnknownRevision,
                "family",
                "A native adapter requires a reported, known revision.",
            ));
        }
        let Some(Source::Transport(transport)) = self.source.as_mut() else {
            return Err(error(
                ErrorKind::InvalidRequest,
                "family",
                "Native access requires an explicitly caller-supplied transport.",
            ));
        };
        let transport = HandleTransport(transport.as_mut());
        let module = match standard.family {
            Family::Cmis => FamilyModule::Cmis(Box::new(CmisModule::with_ctx(
                transport,
                openxcvr_cmis::ctx::Ctx {
                    detected_rev: standard.decoded_revision,
                },
            ))),
            Family::Sff8636 => {
                let module = Sff8636Module::open(transport).map_err(detect_error)?;
                check_detected(standard, module.detected_rev())?;
                FamilyModule::Sff8636(module)
            }
            Family::Sff8472 => {
                let module = Sff8472Module::open(transport).map_err(detect_error)?;
                check_detected(standard, module.detected_rev())?;
                FamilyModule::Sff8472(module)
            }
            _ => {
                return Err(error(
                    ErrorKind::Unsupported,
                    "family",
                    "No native adapter for this family.",
                ))
            }
        };
        Ok(FamilyAccess { standard, module })
    }

    /// Catalog-defined windows and schema-possible banks at the decoded revision.
    /// This does not assert advertisement, capture extent, or access permission.
    pub fn catalog_pages(&self) -> Vec<(u8, Page)> {
        catalog_pages(self.standard).into_iter().collect()
    }
}

fn check_detected(
    standard: Standard,
    detected: Option<openxcvr_core::Rev>,
) -> Result<(), XcvrError> {
    if detected == Some(standard.decoded_revision) {
        return Ok(());
    }
    Err(error(
        ErrorKind::InvalidData,
        "family",
        "Native adapter revision differs from the opened standard.",
    ))
}

fn detect_error(e: DetectError) -> XcvrError {
    if e.is_unsupported_revision() {
        error(ErrorKind::UnknownRevision, "family", e.to_string())
    } else {
        const MESSAGE: &str = "Native adapter revision read failed.";
        error(ErrorKind::Transport, "family", MESSAGE).with_transport_cause(&e, Some(MESSAGE))
    }
}
pub(super) fn catalog_pages(standard: Standard) -> BTreeSet<(u8, Page)> {
    let mut pages = BTreeSet::new();
    for meta in catalog(standard)
        .pages
        .iter()
        .filter(|p| engine::page_applies(p, standard.decoded_revision))
    {
        if let Some(page) = schema_page(meta.address, meta.page, meta.label) {
            let max = meta.bank_limits.as_ref().map_or(0, |limits| {
                let bound = |width: u16| u8::MAX >> (8 - width.min(8));
                let code_max = limits
                    .codes
                    .iter()
                    .map(|&(_, bank)| bank)
                    .max()
                    .unwrap_or(0);
                if limits.count {
                    bound(limits.prerequisite.bit_width).saturating_sub(1)
                } else if let Some((_, extra)) = &limits.extended {
                    code_max.max(bound(extra.bit_width))
                } else {
                    code_max
                }
            });
            for bank in 0..=max {
                pages.insert((bank, page));
            }
        }
    }
    pages
}
pub(super) const SET_CLEARING: &str = "family_pages_clearing()";
#[derive(Default)]
struct PageSelection {
    windows: Vec<Window>,
    left_out: Vec<LeftOut>,
    absent: Vec<(u8, Page)>,
    unresolved: Vec<UnresolvedPage>,
    prelude: Vec<PlannedRead>,
}

fn select_pages(
    standard: Standard,
    clearing: bool,
    view: &Snapshot,
    flat: Option<bool>,
    capture: Option<&[Page]>,
) -> Result<PageSelection, XcvrError> {
    view.validate().map_err(pure::input)?;
    let mut selected = PageSelection::default();
    for (bank, page) in catalog_pages(standard) {
        if capture.is_some_and(|extent| bank != 0 || !extent.contains(&page)) {
            selected.absent.push((bank, page));
            continue;
        }
        let window = Window::new(standard, bank, page)?;
        match page_check(standard, bank, page, flat, capture, view)? {
            PageCheck::NotAdvertised | PageCheck::NotCaptured => selected.absent.push((bank, page)),
            PageCheck::Need(read) => {
                // A single earliest dependency keeps each planning round
                // passive and prevents overlapping prerequisite requests.
                selected.prelude.push(read);
                break;
            }
            PageCheck::Unresolved(reason) => {
                // An unresolved page condition cannot establish the actual
                // bank limit; retain every schema-possible candidate.
                selected
                    .unresolved
                    .push(UnresolvedPage { bank, page, reason });
            }
            PageCheck::Present if !window.can_read(clearing) => {
                selected.left_out.push(window.withhold());
            }
            PageCheck::Present => selected.windows.push(window),
        }
    }
    Ok(selected)
}

pub(in crate::xcvr) fn family_pages_plan(
    standard: Standard,
    clearing: bool,
    view: &Snapshot,
    flat: Option<bool>,
    capture: Option<&[Page]>,
) -> Result<pure::ReadPlan, XcvrError> {
    let selected = select_pages(standard, clearing, view, flat, capture)?;
    if !selected.prelude.is_empty() {
        return Ok(plan(standard, selected.prelude));
    }
    for changing in [false, true] {
        let mut pending = Vec::new();
        for window in selected
            .windows
            .iter()
            .filter(|w| changing != w.effects.is_empty())
        {
            if window
                .ranges
                .iter()
                .any(|&range| pure::unavailable(view, range))
            {
                return Err(missing(&window.page.label()));
            }
            pending.extend(pure::unanswered(window.reads(), view));
        }
        if !pending.is_empty() {
            return Ok(plan(standard, pending));
        }
    }
    Ok(plan(standard, Vec::new()))
}

pub(in crate::xcvr) fn decode_family_pages(
    standard: Standard,
    clearing: bool,
    view: &Snapshot,
    flat: Option<bool>,
    capture: Option<&[Page]>,
) -> Result<PageSet, XcvrError> {
    let selected = select_pages(standard, clearing, view, flat, capture)?;
    let pages = selected
        .windows
        .into_iter()
        .map(|window| window.decode(standard, view))
        .collect::<Result<_, _>>()?;
    Ok(PageSet {
        standard,
        pages,
        left_out: selected.left_out,
        absent: selected.absent,
        unresolved: selected.unresolved,
    })
}
