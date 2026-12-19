//! Indexed lookups on an already validated, append-only operation snapshot.
use openxcvr_core::types::management::{ByteView, Range, RangeObservation, Snapshot};
use std::collections::BTreeMap;
#[derive(Default)]
pub(super) struct ViewIndex {
    starts: BTreeMap<(u8, u8, u8, u8), usize>,
    seen: usize,
}

impl ViewIndex {
    fn key(range: Range) -> (u8, u8, u8, u8) {
        (range.address, range.page, range.bank, range.offset)
    }

    pub(super) fn record(&mut self, range: Range) {
        let previous = self.starts.insert(Self::key(range), self.seen);
        debug_assert!(previous.is_none());
        self.seen += 1;
    }

    // The two neighbors in start order suffice because all recorded spans
    // are nonempty and non-overlapping.
    pub(super) fn overlaps(&self, view: &Snapshot, range: Range) -> bool {
        let key = Self::key(range);
        let overlaps = |(_, &i): (&_, &usize)| {
            let prior = view.ranges[i].range;
            (prior.address, prior.page, prior.bank) == (range.address, range.page, range.bank)
                && u32::from(prior.offset) < range.end()
                && u32::from(range.offset) < prior.end()
        };
        self.starts.range(..key).next_back().is_some_and(overlaps)
            || self.starts.range(key..).next().is_some_and(overlaps)
    }

    pub(super) fn observe<'a, 'b>(&'b mut self, view: &'a Snapshot) -> Observed<'a, 'b> {
        for obs in &view.ranges[self.seen..] {
            self.record(obs.range);
        }
        Observed { view, index: self }
    }
}

pub(super) struct Observed<'a, 'b> {
    pub(super) view: &'a Snapshot,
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
    pub(super) fn byte(&self, range: Range) -> Option<u8> {
        self.get(range).and_then(|o| {
            o.bytes()
                .map(|b| b[usize::from(range.offset - o.range.offset)])
        })
    }
}
