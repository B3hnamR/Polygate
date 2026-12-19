//! Stable model order after provider eligibility and request-specific filters.
use std::cmp::Ordering;

#[derive(Clone, Copy, serde::Deserialize)]
pub(super) struct Rank(pub bool, pub f64, pub f64, pub f64);

impl Rank {
    pub(super) fn compare(self, other: Self) -> Ordering {
        let Self(cooling, priority, adjusted, latency) = self;
        let Self(other_cooling, other_priority, other_adjusted, other_latency) = other;
        cooling
            .cmp(&other_cooling)
            .then_with(|| priority.total_cmp(&other_priority))
            .then_with(|| other_adjusted.total_cmp(&adjusted))
            .then_with(|| latency.total_cmp(&other_latency))
    }
}
