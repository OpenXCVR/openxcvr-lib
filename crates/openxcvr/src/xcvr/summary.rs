//! Passive composition over a single operation-local snapshot.
use super::{
    media, pure, status, Area, ErrorKind, Health, Identity, Media, Readings, Standard, Status,
    XcvrError,
};
use openxcvr_core::types::management::Snapshot;

/// Available passive areas, all decoded under the same standard.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    /// Provenance shared by every present area.
    pub standard: Standard,
    /// Module identity, when supported.
    pub identity: Option<Identity>,
    /// Media declarations, when supported.
    pub media: Option<Media>,
    /// Module and lane measurements, when supported.
    pub readings: Option<Readings>,
    /// Live threshold verdicts, when supported.
    pub health: Option<Health>,
    /// Passive module status, when supported.
    pub status: Option<Status>,
}

const AREAS: [Area; 5] = [
    Area::Identity,
    Area::Media,
    Area::Readings,
    Area::Health,
    Area::Status,
];

/// The prefix of areas whose planners completed for this acquisition.
/// Decode their values only once, against the final shared snapshot: later
/// areas can supply bytes that also contribute to an earlier decode.
#[derive(Default)]
pub(super) struct Progress {
    pub(super) next_area_idx: usize,
}

pub(super) fn plan(
    standard: Standard,
    view: &Snapshot,
    flat: Option<bool>,
    captured: bool,
    progress: &mut Progress,
    applications: &mut media::Progress,
) -> Result<pure::ReadPlan, XcvrError> {
    // Let each area resolve its prerequisites against the same observations.
    // Combining plans up front would bypass that ordering and duplicate reads.
    while let Some(&area) = AREAS.get(progress.next_area_idx) {
        match pure::read_plan_with_layout(
            standard,
            pure::Request::Area(area),
            view,
            flat,
            captured,
            (area == Area::Media && media::later(standard)).then_some(&mut *applications),
        ) {
            Ok(plan) if !plan.reads.is_empty() => return Ok(plan),
            Ok(_) => progress.next_area_idx += 1,
            Err(error) if error.kind() == ErrorKind::Unsupported => progress.next_area_idx += 1,
            Err(error) => return Err(error),
        }
    }
    Ok(pure::ReadPlan {
        standard: Some(standard),
        reads: Vec::new(),
    })
}

pub(super) fn check_standard(
    standard: Standard,
    child: Standard,
    area: Area,
) -> Result<(), XcvrError> {
    if child != standard {
        return Err(XcvrError::new(
            ErrorKind::InvalidData,
            Some(area.name().into()),
            "Summary area uses a different standard.",
        ));
    }
    Ok(())
}

pub(super) fn decode(
    standard: Standard,
    view: &Snapshot,
    flat: Option<bool>,
) -> Result<Summary, XcvrError> {
    macro_rules! child {
        ($area:ident, $decode:path) => {
            match $decode(standard, view, flat) {
                Ok(value) => {
                    check_standard(standard, value.standard, Area::$area)?;
                    Some(value)
                }
                Err(error) if error.kind() == ErrorKind::Unsupported => None,
                Err(error) => return Err(error),
            }
        };
    }
    let summary = Summary {
        standard,
        identity: child!(Identity, pure::identity_with_layout),
        media: child!(Media, pure::media_with_layout),
        readings: child!(Readings, pure::readings_with_layout),
        health: child!(Health, pure::health_with_layout),
        status: child!(Status, status::status),
    };
    if summary.identity.is_none()
        && summary.media.is_none()
        && summary.readings.is_none()
        && summary.health.is_none()
        && summary.status.is_none()
    {
        return Err(XcvrError::new(
            ErrorKind::Unsupported,
            Some("summary".into()),
            "The module does not support any summary area.",
        ));
    }
    Ok(summary)
}
