//! Layout discovery over a caller-owned bus and deadline.

use super::lower_range;
use crate::xcvr::{revision, ErrorKind as XcvrErrorKind, OpenOptions, Standard, XcvrError};
use openxcvr_core::{Family, Rev};
use openxcvr_transports::{
    bus::{Address7, I2cBus},
    paged::Layout,
    Error, ErrorKind, Result,
};
use std::time::Instant;

/// Passive compatibility helper. Identity acquisition never covers byte 2.
/// SFF-8636 layout acquisition is refused before its startup acknowledgment.
/// CMIS 3.0 acquisition is also refused on this compatibility path. SFF-8472
/// reads only the first options byte (64), not reserved portions of byte 65.
/// Supplied decoding remains available without I/O.
pub fn discover_layout(bus: &mut impl I2cBus, deadline: Instant) -> Result<Layout> {
    discover(bus, deadline, DiscoveryPolicy::Passive, &mut false)
        .map(|(layout, _)| layout)
        .map_err(|cause| match cause {
            DiscoveryCause::Bus { source, .. } => source,
            DiscoveryCause::Rejected(error) => Error::new(ErrorKind::Unsupported, error.message()),
        })
}

/// Layout and revision facts established by a live open's single discovery pass.
#[derive(Debug)]
pub struct Discovered {
    /// The memory layout for subsequent transfers.
    pub layout: Layout,
    /// The standard, retaining the reported revision even when decoding is assumed.
    pub standard: Standard,
    /// Whether the SFF-8636 startup-acknowledging transfer was issued.
    pub ack_read_issued: bool,
}

/// Discovery failed; the startup interrupt may still have been acknowledged.
#[derive(Debug, thiserror::Error)]
#[error("{cause}")]
pub struct DiscoveryError {
    #[source]
    pub(crate) cause: DiscoveryCause,
    /// True once the SFF-8636 acknowledgment read has been submitted, even if it failed.
    pub ack_read_issued: bool,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum DiscoveryCause {
    #[error("{subject}: {source}")]
    Bus {
        subject: &'static str,
        source: Error,
    },
    #[error(transparent)]
    Rejected(#[from] XcvrError),
}

/// Discover for a live open, using its per-open revision and acknowledgment policy.
/// Unlike [`discover_layout`], this uses the qualified CMIS 3.0 byte-2 footprint.
/// SFF-8636 byte 2 requires explicit consent even for a known revision.
pub fn discover_layout_with_options(
    bus: &mut impl I2cBus,
    deadline: Instant,
    options: OpenOptions,
) -> std::result::Result<Discovered, DiscoveryError> {
    let mut ack_read_issued = false;
    match discover(
        bus,
        deadline,
        DiscoveryPolicy::LiveOpen(options),
        &mut ack_read_issued,
    ) {
        Ok((layout, standard)) => Ok(Discovered {
            layout,
            standard: standard.expect("live discovery establishes the standard"),
            ack_read_issued,
        }),
        Err(cause) => Err(DiscoveryError {
            cause,
            ack_read_issued,
        }),
    }
}

#[derive(Clone, Copy)]
enum DiscoveryPolicy {
    Passive,
    LiveOpen(OpenOptions),
}

fn discover(
    bus: &mut impl I2cBus,
    deadline: Instant,
    policy: DiscoveryPolicy,
    ack_read_issued: &mut bool,
) -> std::result::Result<(Layout, Option<Standard>), DiscoveryCause> {
    let identifier_error = |source| DiscoveryCause::Bus {
        subject: "open_i2c identifier",
        source,
    };
    let layout_error = |source| DiscoveryCause::Bus {
        subject: "open_i2c layout",
        source,
    };
    let address = Address7::new(0x50).map_err(identifier_error)?;
    let mut prefix = [0; 2];
    bus.write_read(address, &[0], &mut prefix, deadline)
        .map_err(identifier_error)?;
    let family = revision::family(prefix[0], prefix[1])?;
    let options = match policy {
        DiscoveryPolicy::Passive => None,
        DiscoveryPolicy::LiveOpen(options) => Some(options),
    };
    if family == Family::Sff8472 {
        let mut byte = [0];
        bus.write_read(address, &[64], &mut byte, deadline)
            .map_err(layout_error)?;
        let paged_diagnostics =
            openxcvr_sff8472::generated::union::PageA0hBaseMemory::decode_options_supplied(
                &byte, 64, 2,
            )
            .map_err(unsupported_layout)?;
        // The passive helper has always inspected only the options byte;
        // the live open additionally needs the reported compliance code.
        let standard = if let Some(options) = options {
            bus.write_read(address, &[94], &mut byte, deadline)
                .map_err(identifier_error)?;
            Some(revision::decide(family, byte[0], options)?)
        } else {
            None
        };
        return Ok((Layout::Sff8472 { paged_diagnostics }, standard));
    }
    if family == Family::Sff8636 {
        let Some(options) = options else {
            return Err(
                unsupported_layout("passive layout footprint is not fully qualified").into(),
            );
        };
        // Refuse before deciding the revision: the caller has not authorized
        // touching byte 2, regardless of the reported compliance code.
        if !options.acknowledge_startup_interrupt {
            return Err(XcvrError::new(
                XcvrErrorKind::StateChangingRead,
                Some("open_i2c layout".into()),
                "SFF-8636 layout requires reading the startup status byte. Use acknowledge_startup_interrupt to opt in to the acknowledgment.",
            ).into());
        }
        let standard = revision::decide(family, prefix[1], options)?;
        let flat = sff8636_startup(
            bus,
            deadline,
            address,
            standard.decoded_revision,
            ack_read_issued,
        )?;
        return Ok((Layout::Sff8636 { flat }, Some(standard)));
    }
    let standard = revision::decide(family, prefix[1], options.unwrap_or_default())?;
    if matches!(policy, DiscoveryPolicy::Passive) && standard.decoded_revision == Rev::CMIS_3_0 {
        return Err(unsupported_layout("CMIS 3.0 reserved-bit authority is unresolved").into());
    }
    // CMIS 3.0's exact byte-2 read is passive under the schema interpretation
    // cmis3_management_byte2, including when 3.0 is the assumed revision.
    let mut capability = [0];
    bus.write_read(address, &[2], &mut capability, deadline)
        .map_err(layout_error)?;
    let flat = openxcvr_cmis::generated::union::CmisLowerMemory::decode_memory_model_supplied(
        &capability,
        2,
    )
    .map_err(unsupported_layout)?;
    Ok((Layout::Cmis { flat }, Some(standard)))
}

fn unsupported_layout(detail: impl std::fmt::Display) -> XcvrError {
    XcvrError::new(
        XcvrErrorKind::Unsupported,
        Some("open_i2c layout".into()),
        detail.to_string(),
    )
}

fn sff8636_startup(
    bus: &mut impl I2cBus,
    deadline: Instant,
    address: Address7,
    revision: Rev,
    ack_read_issued: &mut bool,
) -> std::result::Result<bool, DiscoveryCause> {
    use openxcvr_core::types::management::ReadEffect;
    use openxcvr_sff8636::{generated::union::Sff8636LowerMemory, readiness::planned_read};

    let read = planned_read(revision).map_err(unsupported_layout)?;
    let allowed = [ReadEffect::AcknowledgeStartupInterrupt];
    if read.address != address.get()
        || (usize::from(read.offset), usize::from(read.len))
            != Sff8636LowerMemory::FLAT_MEMORY_RANGE
        || read.read_effects != allowed
        || read.len != 1
    {
        return Err(
            unsupported_layout("SFF-8636 startup read is not the qualified status byte").into(),
        );
    }
    let catalog = &openxcvr_sff8636::generated::catalog::CATALOG;
    let range = lower_range(read.offset, read.len);
    if crate::observation::underneath_effects(catalog, revision, range) != allowed
        || crate::observation::restrictive_effects(catalog, revision, range) != allowed
    {
        return Err(
            unsupported_layout("SFF-8636 startup read has other or unknown read effects").into(),
        );
    }
    let mut status = [0];
    // The transfer can reach the module even when the backend returns an error.
    *ack_read_issued = true;
    bus.write_read(address, &[read.offset], &mut status, deadline)
        .map_err(|source| DiscoveryCause::Bus {
            subject: "open_i2c layout",
            source,
        })?;
    if status[0] & 1 != 0 {
        return Err(XcvrError::new(
            XcvrErrorKind::NotReady,
            Some("open_i2c layout".into()),
            "SFF-8636 module reports Data_Not_Ready.",
        )
        .into());
    }
    Ok(
        Sff8636LowerMemory::decode_flat_memory_supplied(&status, usize::from(read.offset))
            .map_err(unsupported_layout)?,
    )
}
