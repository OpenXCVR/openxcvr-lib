//! Passive firmware register readings and projection of caller-owned CDB outcomes.
use super::{pure, Area, Concept, ErrorKind, Firmware, Standard, Value, XcvrError};
use crate::catalog::{self, FieldEntry, FieldQuery, LaneSelection};
use openxcvr_cmis::{
    firmware_info::OperationalStatus,
    firmware_management_features::{HitlessRestart, Mechanism},
    managed_cdb::CdbOutcome,
};
use openxcvr_core::{
    observation::{field_raw_code, PresenceOutcome},
    types::management::Snapshot,
    Family, Rev,
};

pub(super) fn decode(
    standard: Standard,
    view: &Snapshot,
    flat: Option<bool>,
) -> Result<Firmware, XcvrError> {
    let values = pure::area_values(Area::Firmware, standard, view, flat)?;
    if values.is_empty() {
        return Err(pure::missing(Area::Firmware.name()));
    }
    project(standard, values)
}

// CMIS 5.4 §§8.1.2 and 8.12: Page 0Dh's advertisement is on Page 01h,
// which cannot be selected until paged layout is established. Do not make
// the raw Page 01h field optional in the schema: on Page 01h it is required.
pub(super) fn page_0dh_layout(entry: &FieldEntry<'_>, view: &Snapshot) -> PresenceOutcome {
    use PresenceOutcome::*;
    if entry.row.page != 0x0d {
        return Advertised;
    }
    if let Some(flat) = entry.flat_memory {
        return if flat { NotAdvertised } else { Advertised };
    }
    let Ok(model) = catalog::resolve(
        entry.rev,
        &FieldQuery {
            pattern: "memory_model",
            page: Some("lower"),
            lane: LaneSelection::Unspecified,
            bank: 0,
        },
    ) else {
        return Invalid;
    };
    let Some(model) = model.first() else {
        return Invalid;
    };
    let range = model.range();
    if let Some(effect) = entry.catalog.and_then(|catalog| {
        crate::observation::underneath_effects(catalog, entry.rev, range)
            .first()
            .copied()
    }) {
        return Effect(effect);
    }
    match pure::bytes(view, range) {
        Ok(bytes) => match field_raw_code(&bytes, model) {
            Some(0) => Advertised,
            Some(_) => NotAdvertised,
            None => Invalid,
        },
        Err(e) if e.kind() == ErrorKind::NotSupplied => Need(range),
        Err(_) => Invalid,
    }
}

/// The active/inactive register versions use a paired wire encoding. Page 0Dh
/// load descriptors and CDB replies have their own presence rules instead.
pub(super) fn version_pair(concept: Concept) -> Option<[Concept; 2]> {
    use Concept::*;
    match concept {
        RunningFirmware | RunningFirmwareMajor | RunningFirmwareMinor => {
            Some([RunningFirmwareMajor, RunningFirmwareMinor])
        }
        InactiveFirmware | InactiveFirmwareMajor | InactiveFirmwareMinor => {
            Some([InactiveFirmwareMajor, InactiveFirmwareMinor])
        }
        _ => None,
    }
}

pub(super) fn version_value(
    concept: Concept,
    [(major, major_value), (minor, minor_value)]: [(Concept, Value); 2],
) -> Result<Value, XcvrError> {
    // CMIS §§8.2.9 and 8.4.1: 00/00 is absent, FF/FF is invalid. The
    // vocabulary has no invalid-image value, so neither pair is a version.
    if matches!(
        (&major_value, &minor_value),
        (Value::Count(0), Value::Count(0)) | (Value::Count(255), Value::Count(255))
    ) {
        return Err(XcvrError::new(
            ErrorKind::Unsupported,
            Some(concept.name().into()),
            "The CMIS registers do not report a valid firmware version.",
        ));
    }
    Ok(if concept == major {
        major_value
    } else if concept == minor {
        minor_value
    } else {
        Value::Record(vec![(major, major_value), (minor, minor_value)])
    })
}

fn project(standard: Standard, values: Vec<(Concept, Value)>) -> Result<Firmware, XcvrError> {
    Firmware::from_values(standard, values).map_err(|e| pure::invalid(e.concept, e.detail))
}

/// Project already-completed CMIS 5.3 firmware information (0100h) and/or
/// management features (0041h). This is separate from the passive register
/// query: a CDB reply requires the caller to run the command, and mailbox bytes
/// alone do not establish which command completed. The caller must supply
/// outcomes for the same module represented by `standard`.
///
/// A non-completed outcome contributes no firmware data. The 5.3 CDB codecs
/// are not applied to another edition, including one decoded by assumption.
pub(super) fn from_cdb(standard: Standard, outcomes: &[CdbOutcome]) -> Result<Firmware, XcvrError> {
    use Concept::*;
    pure::bound(standard)?;
    if standard.family != Family::Cmis
        || standard.decoded_revision != Rev::CMIS_5_3
        || standard.assumed
    {
        return Err(XcvrError::new(
            ErrorKind::Unsupported,
            Some(Area::Firmware.name().into()),
            "The completed firmware CDB projections require an exact CMIS 5.3 standard.",
        ));
    }
    let (mut images, mut features) = (None, None);
    for outcome in outcomes {
        if let Some(info) = outcome.firmware_info().map_err(pure::input)? {
            if images.replace(info).is_some() {
                return Err(duplicate());
            }
        }
        if let Some(advertisement) = outcome.firmware_management_features() {
            if features.replace(advertisement).is_some() {
                return Err(duplicate());
            }
        }
    }
    let mut values = Vec::new();
    if let Some(info) = images {
        for (image, fields) in [
            (
                info.image_a,
                [
                    FirmwareImageAMajor,
                    FirmwareImageAMinor,
                    FirmwareImageABuild,
                ],
            ),
            (
                info.image_b,
                [
                    FirmwareImageBMajor,
                    FirmwareImageBMinor,
                    FirmwareImageBBuild,
                ],
            ),
            (
                info.factory_boot,
                [
                    FirmwareFixedImageMajor,
                    FirmwareFixedImageMinor,
                    FirmwareFixedImageBuild,
                ],
            ),
        ] {
            if let Some(image) = image {
                let version = [
                    image.major.into(),
                    image.minor.into(),
                    u64::from(image.build),
                ];
                values.extend(fields.into_iter().zip(version.map(Value::Count)));
            }
        }
        let running = match (
            info.status.image_a.operational,
            info.status.image_b.operational,
        ) {
            (OperationalStatus::Running, OperationalStatus::NotRunning) => info.image_a,
            (OperationalStatus::NotRunning, OperationalStatus::Running) => info.image_b,
            // Neither bit set does not identify which factory/boot image runs.
            _ => None,
        };
        if let Some(image) = running {
            values.extend([
                (RunningFirmwareMajor, Value::Count(image.major.into())),
                (RunningFirmwareMinor, Value::Count(image.minor.into())),
                (RunningFirmwareBuild, Value::Count(image.build.into())),
            ]);
        }
    }
    if let Some(features) = features {
        values.extend(
            [
                (FirmwareManagementImageReadback, features.image_readback),
                (
                    FirmwareManagementSkippingErasedBlocks,
                    features.skipping_erased_blocks,
                ),
                (FirmwareManagementCopyCmd, features.copy_cmd),
                (FirmwareManagementAbortCmd, features.abort_cmd),
            ]
            .map(|(concept, flag)| (concept, Value::Flag(flag))),
        );
        values.extend(
            [
                (
                    FirmwareManagementStartCmdPayloadSize,
                    features.start_cmd_payload_size,
                ),
                (FirmwareManagementErasedByte, features.erased_byte),
                (
                    FirmwareManagementReadWriteLengthExtension,
                    features.read_write_length_ext,
                ),
            ]
            .map(|(concept, raw)| (concept, Value::Count(raw.into()))),
        );
        // Reserved codes have no advertised meaning; never present one as
        // the defined `not_supported` mechanism or as a restart recommendation.
        let mechanism = |m| match m {
            Mechanism::None => "not_supported",
            Mechanism::Lpl => "lpl",
            Mechanism::Epl => "epl",
            Mechanism::LplAndEpl => "lpl_and_epl",
        };
        for (concept, name) in [
            (
                FirmwareManagementWriteMechanism,
                features.write_mechanism().map(mechanism),
            ),
            (
                FirmwareManagementReadMechanism,
                features.read_mechanism().map(mechanism),
            ),
            (
                FirmwareManagementHitlessRestart,
                features.hitless_restart().map(|restart| match restart {
                    HitlessRestart::Reset => "reset",
                    HitlessRestart::BestEffort => "best_effort",
                }),
            ),
        ] {
            if let Some(name) = name {
                values.push((
                    concept,
                    Value::Enumeration {
                        name: name.into(),
                        unified: Some(name),
                    },
                ));
            }
        }
        let multiplier = f64::from(features.duration_multiplier);
        values.extend(
            [
                (
                    FirmwareManagementMaxDurationStartMs,
                    features.max_duration_start,
                ),
                (
                    FirmwareManagementMaxDurationAbortMs,
                    features.max_duration_abort,
                ),
                (
                    FirmwareManagementMaxDurationWriteMs,
                    features.max_duration_write,
                ),
                (
                    FirmwareManagementMaxDurationCompleteMs,
                    features.max_duration_complete,
                ),
                (
                    FirmwareManagementMaxDurationCopyMs,
                    features.max_duration_copy,
                ),
            ]
            .map(|(concept, duration)| {
                (concept, Value::Quantity(f64::from(duration) * multiplier))
            }),
        );
    }
    if values.is_empty() {
        return Err(pure::missing(Area::Firmware.name()));
    }
    project(standard, values)
}

fn duplicate() -> XcvrError {
    XcvrError::new(
        ErrorKind::InvalidRequest,
        Some(Area::Firmware.name().into()),
        "Supply at most one completed outcome per firmware command.",
    )
}
