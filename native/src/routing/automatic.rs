use super::{Candidate, Mode, Needs, Request};
use serde::Serialize;

#[derive(Default, Serialize)]
pub(super) struct Report {
    pub selected: Vec<usize>,
    pub skipped: Vec<usize>,
    pub extra: usize,
    pub relaxed: bool,
}

impl Candidate {
    fn capable(&self, n: &Needs) -> bool {
        !(n.tools && self.tools == Some(false)
            || n.images && self.images == Some(false)
            || self.context > 0 && n.tokens > self.context)
    }
}

impl Request {
    pub(super) fn automatic(
        &self,
        ranked: &[usize],
        mode: Mode,
        limit: usize,
    ) -> (Vec<usize>, Report) {
        let mut order = ranked.to_vec();
        match mode {
            Mode::Smart => order.retain(|&i| self.rows[i].reasoning || self.rows[i].score >= 65.0),
            Mode::Fast => {
                order.sort_by(|&i, &j| self.rows[i].latency.total_cmp(&self.rows[j].latency))
            }
            Mode::Default => {}
        }
        let mut chosen = Vec::new();
        let mut passed = Vec::new();
        let mut before_last = 0;
        for &i in &order {
            let row = &self.rows[i];
            if row.routed && row.capable(&self.needs) {
                chosen.push(i);
                before_last = passed.len();
                if chosen.len() == limit {
                    break;
                }
            } else {
                passed.push(i);
            }
        }
        if chosen.is_empty() {
            // Capability metadata can be incomplete. Never relax key permissions
            // or cooldowns, which have already been applied to the snapshot.
            chosen = order
                .iter()
                .copied()
                .filter(|&i| self.rows[i].routed)
                .take(limit)
                .collect();
            if !chosen.is_empty() {
                passed.truncate(3);
                return (
                    chosen,
                    Report {
                        selected: Vec::new(),
                        skipped: passed,
                        extra: 0,
                        relaxed: true,
                    },
                );
            }
            // Preserve the actual route error if no route was usable at preview time.
            chosen.extend(order.into_iter().take(limit));
            before_last = chosen.len().saturating_sub(1);
        }
        passed.truncate(before_last.min(10));
        (
            chosen,
            Report {
                selected: Vec::new(),
                skipped: passed,
                extra: before_last.saturating_sub(10),
                relaxed: false,
            },
        )
    }
}
