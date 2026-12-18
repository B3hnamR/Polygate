//! The worker supplies an eligible catalog snapshot. Reply only with positions
//! in that snapshot, never credentials, messages, account IDs or route URLs.
mod automatic;
mod capabilities;
#[cfg(test)]
mod capability_tests;
pub(crate) mod exact;
pub(crate) mod reconcile;
mod retry;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

#[derive(Deserialize, Clone, Copy)]
enum Mode {
    #[serde(rename = "auto")]
    Default,
    #[serde(rename = "auto:smart")]
    Smart,
    #[serde(rename = "auto:fast")]
    Fast,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Step {
    Named(usize),
    Auto(Mode),
}

#[derive(Deserialize)]
struct Needs {
    tools: bool,
    images: bool,
    tokens: u64,
}

#[derive(Deserialize)]
struct Candidate {
    priority: f64,
    score: f64,
    penalty: f64,
    latency: f64,
    reasoning: bool,
    tools: Option<bool>,
    images: Option<bool>,
    context: u64,
    routed: bool,
}

#[derive(Deserialize)]
pub(crate) struct Request {
    pub id: u64,
    agent: bool,
    fallback: bool,
    chain: bool,
    steps: Vec<Step>,
    needs: Needs,
    rows: Vec<Candidate>,
}

#[derive(Default, Serialize)]
pub(crate) struct Plan {
    picks: Vec<usize>,
    retry: retry::Retry,
    reports: Vec<automatic::Report>,
}

impl Request {
    pub fn select(&self) -> Plan {
        let mut plan = Plan::default();
        let limit = if self.chain || self.fallback { 3 } else { 1 };
        let mut order: Vec<usize> = (0..self.rows.len()).collect();
        order.sort_by(|&i, &j| {
            let (a, b) = (&self.rows[i], &self.rows[j]);
            a.priority
                .total_cmp(&b.priority)
                .then_with(|| (b.score - b.penalty).total_cmp(&(a.score - a.penalty)))
                .then_with(|| a.latency.total_cmp(&b.latency))
        });
        for step in &self.steps {
            match step {
                Step::Named(i) => {
                    if self
                        .rows
                        .get(*i)
                        .is_some_and(|row| !self.agent || row.tools == Some(true))
                        && !plan.picks.contains(i)
                    {
                        plan.picks.push(*i);
                    }
                }
                Step::Auto(mode) => {
                    let (picks, mut report) = self.automatic(&order, *mode, limit);
                    report.selected = picks;
                    for &i in &report.selected {
                        if !plan.picks.contains(&i) {
                            plan.picks.push(i);
                        }
                    }
                    plan.reports.push(report);
                }
            }
        }
        plan.retry = retry::Retry::for_plan(self.chain, plan.picks.len());
        plan
    }
}
