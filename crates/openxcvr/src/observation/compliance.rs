use super::{basic::monitor_entry, FieldObservation, ObservationError, ObservationState};
use crate::catalog::FieldEntry;
use openxcvr_core::{
    types::management::{supplied_bytes, ByteView, CacheEpoch, InputError, ModuleGeneration},
    Family, Rev,
};

/// The revision compliance a snapshot reports: the raw code plus the
/// schema's meaning for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportedCompliance {
    /// The raw compliance code.
    pub code: u8,
    /// The schema's meaning for the code.
    pub meaning: &'static str,
}
// ─── Revision compliance reported by SFF snapshots ──────────────────────
//
// The SFF families do not carry a plain revision number: the module
// reports a compliance code whose meaning is "includes functionality
// described in revision X of the standard". The tables below mirror the
// schema enums `Sff8636RevisionCompliance` and `Sff8472ComplianceCode`
// (meanings verbatim), which cite SFF-8636 Rev 2.12 § 6.2.2 Table 6-4
// (PDF p. 33) and SFF-8472 Rev 12.5a § 8.11 Table 8-8 (PDF p. 35). They
// must move with those enums. `reports` is the single family revision the
// code names; codes naming several revisions, SFF-8436 codes, unspecified
// and reserved codes name none. A decode is admitted only where the
// reported code names exactly the schema revision the catalog decodes.

struct ComplianceCode {
    code: u8,
    meaning: &'static str,
    reports: Option<Rev>,
}

const SFF8636_COMPLIANCE: &[ComplianceCode] = &[
    ComplianceCode {
        code: 0x00,
        meaning: "Revision not specified; not used for SFF-8636 rev 2.5 or higher",
        reports: None,
    },
    ComplianceCode {
        code: 0x01,
        meaning: "SFF-8436 Rev 4.8 or earlier",
        reports: None,
    },
    ComplianceCode {
        code: 0x02,
        meaning: "SFF-8436 Rev 4.8 or earlier except this byte and bytes 186-189 follow SFF-8636",
        reports: None,
    },
    ComplianceCode {
        code: 0x03,
        meaning: "SFF-8636 Rev 1.3 or earlier",
        reports: Some(Rev {
            family: Family::Sff8636,
            major: 1,
            minor: 3,
        }),
    },
    ComplianceCode {
        code: 0x04,
        meaning: "SFF-8636 Rev 1.4",
        reports: Some(Rev {
            family: Family::Sff8636,
            major: 1,
            minor: 4,
        }),
    },
    ComplianceCode {
        code: 0x05,
        meaning: "SFF-8636 Rev 1.5",
        reports: Some(Rev {
            family: Family::Sff8636,
            major: 1,
            minor: 5,
        }),
    },
    ComplianceCode {
        code: 0x06,
        meaning: "SFF-8636 Rev 2.0",
        reports: Some(Rev {
            family: Family::Sff8636,
            major: 2,
            minor: 0,
        }),
    },
    // 07h and 08h each name several revisions (2.5-2.7, 2.8-2.10): none of
    // them is the single revision the schema decodes.
    ComplianceCode {
        code: 0x07,
        meaning: "SFF-8636 Rev 2.5, 2.6, and 2.7",
        reports: None,
    },
    ComplianceCode {
        code: 0x08,
        meaning: "SFF-8636 Rev 2.8, 2.9, and 2.10",
        reports: None,
    },
    // 09h names Rev 2.11: a named code in the schema enum, but not a
    // revision this schema decodes.
    ComplianceCode {
        code: 0x09,
        meaning: "SFF-8636 Rev 2.11",
        reports: Some(Rev {
            family: Family::Sff8636,
            major: 2,
            minor: 11,
        }),
    },
    // 0Ah names Rev 2.12, the revision this schema decodes.
    ComplianceCode {
        code: 0x0a,
        meaning: "SFF-8636 Rev 2.12",
        reports: Some(Rev {
            family: Family::Sff8636,
            major: 2,
            minor: 12,
        }),
    },
];

const SFF8472_COMPLIANCE: &[ComplianceCode] = &[
    ComplianceCode {
        code: 0x00,
        meaning: "SFF-8472 compliance not specified.",
        reports: None,
    },
    ComplianceCode {
        code: 0x01,
        meaning: "Complies with SFF-8472 Rev 9.3.",
        reports: Some(Rev {
            family: Family::Sff8472,
            major: 9,
            minor: 3,
        }),
    },
    ComplianceCode {
        code: 0x02,
        meaning: "Complies with SFF-8472 Rev 9.5.",
        reports: Some(Rev {
            family: Family::Sff8472,
            major: 9,
            minor: 5,
        }),
    },
    ComplianceCode {
        code: 0x03,
        meaning: "Complies with SFF-8472 Rev 10.2.",
        reports: Some(Rev {
            family: Family::Sff8472,
            major: 10,
            minor: 2,
        }),
    },
    ComplianceCode {
        code: 0x04,
        meaning: "Complies with SFF-8472 Rev 10.4.",
        reports: Some(Rev {
            family: Family::Sff8472,
            major: 10,
            minor: 4,
        }),
    },
    ComplianceCode {
        code: 0x05,
        meaning: "Complies with SFF-8472 Rev 11.0.",
        reports: Some(Rev {
            family: Family::Sff8472,
            major: 11,
            minor: 0,
        }),
    },
    ComplianceCode {
        code: 0x06,
        meaning: "Complies with SFF-8472 Rev 11.3.",
        reports: Some(Rev {
            family: Family::Sff8472,
            major: 11,
            minor: 3,
        }),
    },
    ComplianceCode {
        code: 0x07,
        meaning: "Complies with SFF-8472 Rev 11.4.",
        reports: Some(Rev {
            family: Family::Sff8472,
            major: 11,
            minor: 4,
        }),
    },
    ComplianceCode {
        code: 0x08,
        meaning: "Complies with SFF-8472 Rev 12.3.",
        reports: Some(Rev {
            family: Family::Sff8472,
            major: 12,
            minor: 3,
        }),
    },
    ComplianceCode {
        code: 0x09,
        meaning: "Complies with SFF-8472 Rev 12.4.",
        reports: Some(Rev {
            family: Family::Sff8472,
            major: 12,
            minor: 4,
        }),
    },
    ComplianceCode {
        code: 0x0a,
        meaning: "Complies with SFF-8472 Rev 12.5.",
        reports: Some(Rev {
            family: Family::Sff8472,
            major: 12,
            minor: 5,
        }),
    },
];

/// Codes above the last named entry are the enums' reserved range.
const RESERVED_MEANING: &str = "Reserved";

/// The compliance code a snapshot reports, decoded against the family's
/// table. Codes outside the table fall into the reserved range.
pub(super) fn reported_compliance_for(family: Family, code: u8) -> ReportedCompliance {
    let table = match family {
        Family::Sff8636 => SFF8636_COMPLIANCE,
        Family::Sff8472 => SFF8472_COMPLIANCE,
        _ => unreachable!("no compliance table for {family:?}"),
    };
    match table.iter().find(|entry| entry.code == code) {
        Some(entry) => ReportedCompliance {
            code,
            meaning: entry.meaning,
        },
        None => ReportedCompliance {
            code,
            meaning: RESERVED_MEANING,
        },
    }
}

/// Whether a reported compliance code establishes applicability to the
/// given (schema) revision: the code must name exactly that revision.
pub(super) fn compliance_admits(family: Family, code: u8, revision: Rev) -> bool {
    let table = match family {
        Family::Sff8636 => SFF8636_COMPLIANCE,
        Family::Sff8472 => SFF8472_COMPLIANCE,
        _ => return false,
    };
    table
        .iter()
        .find(|entry| entry.code == code)
        .is_some_and(|entry| entry.reports == Some(revision))
}

/// Where each SFF family's revision-compliance byte lives, by catalog page
/// and field name (the catalog supplies the location).
pub(super) fn compliance_field(family: Family) -> Option<(&'static str, &'static str)> {
    match family {
        Family::Sff8636 => Some(("Sff8636LowerMemory", "revision_compliance")),
        Family::Sff8472 => Some(("page_a0h_base_memory", "sff8472_compliance")),
        _ => None,
    }
}

/// The catalog row of an SFF family's compliance byte, for a decode at
/// `revision`: the row at that revision, else the row at the earliest known
/// revision that defines it. The byte sits at the same location in every
/// revision that defines it (tested below), and a revision that predates the
/// byte reports it there too: SFF-8636 1.4 added Revision Compliance and
/// named code 03h "1.3 or earlier", which is how the library recognizes 1.3.
pub(super) fn compliance_entry(
    revision: Rev,
    page: &'static str,
    name: &'static str,
) -> Result<openxcvr_core::field_catalog::FieldEntry<'static>, ObservationError> {
    monitor_entry(revision, page, name).or_else(|absent| {
        Rev::known_for(revision.family)
            .iter()
            .find_map(|defining| monitor_entry(*defining, page, name).ok())
            .ok_or(absent)
    })
}

const COMPLIANCE_BYTE_NOT_SUPPLIED: &str =
    "revision compliance byte not supplied; module revision undetermined";

/// The revision compliance an SFF snapshot reports, or `None` when the
/// compliance byte is not supplied. Other read errors propagate.
pub(super) fn read_reported_compliance(
    revision: Rev,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Result<Option<ReportedCompliance>, ObservationError> {
    let Some((page, name)) = compliance_field(revision.family) else {
        return Ok(None);
    };
    let entry = compliance_entry(revision, page, name)?;
    match supplied_bytes(view, entry.range(), generation, epoch) {
        Ok(bytes) => Ok(Some(reported_compliance_for(revision.family, bytes[0]))),
        Err(InputError::InsufficientInput { .. }) => Ok(None),
        Err(other) => Err(ObservationError::Input(other)),
    }
}

/// The SFF revision gate for one resolved field: `Some(refusal)` when the
/// snapshot's compliance byte does not admit a decode at the entry's
/// revision, `None` when it does (or the family has no gate).
pub(super) fn sff_compliance_refusal(
    entry: &FieldEntry<'_>,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Option<FieldObservation> {
    compliance_field(entry.rev.family)?;
    let mut observation = FieldObservation {
        field: entry.row.name,
        lane: entry.lane,
        state: ObservationState::UnsupportedRevision(entry.rev),
        value: None,
        note: None,
        presence_reasons: Vec::new(),
    };
    match read_reported_compliance(entry.rev, view, generation, epoch) {
        Ok(Some(reported)) => {
            if compliance_admits(entry.rev.family, reported.code, entry.rev) {
                return None;
            }
            observation.note = Some(reported.meaning);
            Some(observation)
        }
        Ok(None) => {
            observation.note = Some(COMPLIANCE_BYTE_NOT_SUPPLIED);
            Some(observation)
        }
        // A view that cannot be read at the compliance location is a view
        // problem, not a compliance verdict: fail closed like the core
        // decoder's own read errors.
        Err(_) => {
            observation.state = ObservationState::Invalid;
            observation.note = Some("revision compliance byte could not be read");
            Some(observation)
        }
    }
}
// ─── CMIS revision proof ────────────────────────────────────────────────

/// CMIS: prove the requested revision against the snapshot's own revision
/// byte (lower memory byte 1). The decode never assumes a revision the
/// snapshot contradicts.
pub(super) fn verify_cmis_revision(
    revision: Rev,
    view: &impl ByteView,
    generation: ModuleGeneration,
    epoch: CacheEpoch,
) -> Result<(), ObservationError> {
    let entry = monitor_entry(revision, "CmisLowerMemory", "cmis_revision")?;
    match supplied_bytes(view, entry.range(), generation, epoch) {
        Ok(bytes) => {
            let byte = bytes[0];
            match Rev::from_major_byte_cmis(byte) {
                None => Err(ObservationError::UnsupportedRevision {
                    rev: Rev {
                        family: Family::Cmis,
                        major: byte >> 4,
                        minor: byte & 0x0f,
                    },
                }),
                Some(detected) if detected != revision => Err(ObservationError::RevisionMismatch {
                    requested: revision,
                    byte,
                }),
                Some(_) => Ok(()),
            }
        }
        Err(InputError::InsufficientInput { .. }) => Err(ObservationError::MissingRevisionByte),
        Err(other) => Err(ObservationError::Input(other)),
    }
}
#[cfg(test)]
mod compliance_location_tests {
    use super::*;
    use crate::observation::basic_read_prelude;
    use openxcvr_core::types::management::Range;

    #[test]
    fn compliance_byte_sits_at_one_location_in_every_defining_revision() {
        for family in [Family::Sff8636, Family::Sff8472] {
            let (page, name) = compliance_field(family).unwrap();
            let ranges: Vec<Range> = Rev::known_for(family)
                .iter()
                .filter_map(|rev| monitor_entry(*rev, page, name).ok())
                .map(|entry| entry.range())
                .collect();
            assert!(!ranges.is_empty(), "{family:?}");
            assert!(
                ranges.windows(2).all(|pair| pair[0] == pair[1]),
                "{family:?}"
            );
        }
    }

    // SFF-8636 1.3 predates the Revision Compliance byte, so its catalog has
    // no row for it; a 1.3 decode still reads the byte where 1.4 defines it.
    #[test]
    fn sff8636_1_3_plans_the_compliance_byte_where_1_4_defines_it() {
        let (page, name) = compliance_field(Family::Sff8636).unwrap();
        assert!(monitor_entry(Rev::SFF8636_1_3, page, name).is_err());
        let at_1_4 = monitor_entry(Rev::SFF8636_1_4, page, name).unwrap().range();
        assert_eq!(
            compliance_entry(Rev::SFF8636_1_3, page, name)
                .unwrap()
                .range(),
            at_1_4
        );
        let prelude = basic_read_prelude(Family::Sff8636, Rev::SFF8636_1_3).unwrap();
        assert!(prelude.iter().any(|read| read.range == at_1_4));
    }
}
