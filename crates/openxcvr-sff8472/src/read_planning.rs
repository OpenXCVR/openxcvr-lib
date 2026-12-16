//! Exact passive detection windows after the common identifier routes to SFF-8472.

use openxcvr_core::types::management::Range;

/// A0h only: read the compliance byte, then the diagnostics and enhanced
/// options bytes. These are exact windows, not permission to combine or widen
/// them or to access A2h.
///
/// SFF-8472 Rev 12.5a Table 4-2 places all three in static Extended ID
/// storage. Table 8-8 (§8.11) defines the revision at byte 94; Tables 8-5 and
/// 8-6 (§§8.8–8.10) describe advertisement data at 92–93, not controls or
/// latched status. In particular, reading byte 92 bit 2 reports that an
/// address change is required; it does not cause that change. Rev 12.3 and
/// 12.4 Tables 8-5, 8-6 and 8-8 define the same passive fields. These windows
/// discover a revision; they do not admit an unknown revision for decoding.
pub const BOOTSTRAP_READ_WINDOWS: [Range; 2] = [
    Range {
        address: 0x50,
        bank: 0,
        page: 0,
        offset: 94,
        len: 1,
    },
    Range {
        address: 0x50,
        bank: 0,
        page: 0,
        offset: 92,
        len: 2,
    },
];
