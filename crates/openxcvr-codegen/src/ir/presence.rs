//! Pure IR data types for lowered presence conditions and field locations.
//!
//! Kept in `ir` so `ir::unified`, `presence`, `lower`, `validator`, and
//! `emitters` share a strict acyclic dependency graph without `ir` importing
//! `presence` or `lower`.

use std::collections::BTreeSet;

use crate::ir::version::Rev;

/// A physical byte location in a transceiver memory map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmittedLoc {
    pub address: u8,
    pub page: u8,
    pub offset: u16,
    pub len: u16,
}

/// How a content switch settles, per the revision the decode runs at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settling {
    /// CMIS 4.0 § 8.11.1 (printed p. 179): the selected data is updated
    /// within the advertised tNACK time after the selector has been
    /// written.
    TnackAdvertised,
    /// CMIS 5.0+ § 8.13.1 (printed p. 244) and Table 10-5 (printed p. 353):
    /// pure timing, no completion confirmation; the host waits a tDDCS
    /// guard period (at most 10 ms from WRITE STOP to READ START).
    Tddcs,
}

/// One revision-qualified settling bound, emitted for consumers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmittedSwitchBound {
    /// Revision the bound applies from, inclusive (`None` means unbounded).
    pub since: Option<Rev>,
    pub settling: Settling,
}

/// Emitted content-switch metadata carried by a selector prerequisite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmittedContentSwitch {
    /// The multiplexed data window (window offsets, `len` bytes).
    pub data: EmittedLoc,
    /// Settling bounds, ascending by `since`.
    pub bound: Vec<EmittedSwitchBound>,
}

impl EmittedContentSwitch {
    /// The settling bound in force at `rev` (the latest bound whose `since`
    /// is at or below it), or `None` below the first bound.
    pub fn settling_at(&self, rev: Rev) -> Option<Settling> {
        self.bound
            .iter()
            .rev()
            .find(|bound| bound.since.is_none_or(|since| rev >= since))
            .map(|bound| bound.settling)
    }
}

/// A resolved equality prerequisite, as emitted into the catalogs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmittedEquals {
    /// Schema field path as written (for example
    /// `page_00h_upper_administrative.option_control_or_flag_support[rx_squelch_disable]`).
    pub field: String,
    /// Location of the referenced field (or its selected instance).
    pub loc: EmittedLoc,
    /// The referenced field's page is banked.
    pub banked: bool,
    /// FieldKind name of the referenced field, for raw-code extraction.
    pub kind: &'static str,
    pub bit_offset: u32,
    pub bit_width: u32,
    /// The raw code the prerequisite must carry (true → 1, false → 0).
    pub expected: u64,
    /// Content-switch metadata declared by the referenced field: this
    /// prerequisite selects the content of a multiplexed data window.
    pub content_switch: Option<EmittedContentSwitch>,
    /// Revisions (of the family's table) at which the referenced field
    /// applies; empty for single-revision families, where the span check
    /// does not apply.
    pub applicable: BTreeSet<Rev>,
}

/// Classified field-level presence, as emitted into the catalogs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmittedPresence {
    Unconditional,
    Equals(EmittedEquals),
    Compare {
        prerequisite: EmittedEquals,
        op: String,
    },
    All(Vec<EmittedPresence>),
    Any(Vec<EmittedPresence>),
    PassiveUnknown {
        reason: String,
    },
    Unsupported {
        expr: String,
    },
}
