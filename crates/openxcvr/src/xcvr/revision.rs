//! Revision decisions confined to the unified API; legacy detection stays strict.
use super::{ErrorKind, XcvrError};
use crate::{dispatch_identifier, generated::unified::Standard, SpecKind};
use openxcvr_core::rev::{Family, Rev};

/// Options for opening or deciding a module's standard.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenOptions {
    /// Decode unknown revision bytes using the documented nearest-revision rule.
    pub assume_nearest_revision: bool,
    /// Allow `open_i2c` to acknowledge the SFF-8636 startup interrupt once.
    pub acknowledge_startup_interrupt: bool,
}
impl OpenOptions {
    /// Enable or disable explicitly assumed revisions.
    pub fn with_assume_nearest_revision(mut self, enabled: bool) -> Self {
        self.assume_nearest_revision = enabled;
        self
    }

    /// Enable or disable the one-time SFF-8636 startup acknowledgment at I2C open.
    pub fn with_acknowledge_startup_interrupt(mut self, enabled: bool) -> Self {
        self.acknowledge_startup_interrupt = enabled;
        self
    }
}

pub(crate) fn family(identifier: u8, second: u8) -> Result<Family, XcvrError> {
    dispatch_identifier(identifier, second)
        .map(|kind| match kind {
            SpecKind::Cmis => Family::Cmis,
            SpecKind::Sff8636 => Family::Sff8636,
            SpecKind::Sff8472 => Family::Sff8472,
        })
        .map_err(|_| {
            XcvrError::new(
                ErrorKind::UnknownIdentifier,
                None,
                format!("Unknown module identifier 0x{identifier:02X}."),
            )
        })
}

pub(crate) fn decide(
    family: Family,
    byte: u8,
    options: OpenOptions,
) -> Result<Standard, XcvrError> {
    let known = Rev::known_for(family);
    let parsed = match family {
        Family::Cmis => Rev::from_major_byte_cmis(byte),
        Family::Sff8636 => Rev::from_compliance_byte_sff8636(byte),
        Family::Sff8472 => Rev::from_compliance_byte_sff8472(byte),
        _ => None,
    };
    let decoded = parsed.or_else(|| {
        if !options.assume_nearest_revision { return None; }
        if family == Family::Cmis {
            let major = byte >> 4;
            let minor = byte & 15;
            if let Some(newest) = known.iter().rev().find(|rev| rev.major == major) {
                // Only a newer minor is promised for a known major.
                return (minor > newest.minor).then_some(*newest);
            }
            if major > 0 && known.first().is_some_and(|earliest| major < earliest.major) {
                return known.first().copied();
            }
        }
        known.last().copied()
    }).ok_or_else(|| {
        let revisions = known.iter().map(|rev| format!("{}.{}", rev.major, rev.minor))
            .collect::<Vec<_>>().join(", ");
        XcvrError::new(ErrorKind::UnknownRevision, None, format!(
            "Unknown {family:?} revision byte 0x{byte:02X}; known revisions: {revisions}. Use assume_nearest_revision to opt in to an assumed decode."))
    })?;
    Ok(Standard {
        family,
        reported_revision: byte,
        decoded_revision: decoded,
        assumed: parsed != Some(decoded),
    })
}
