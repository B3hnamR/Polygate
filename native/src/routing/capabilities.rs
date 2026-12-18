//! Anonymous provider signals. A missing image flag leaves an existing capability intact.
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Signals {
    code: bool,
    thinker: bool,
    light: bool,
    large: bool,
    context: u64,
    known_context: u64,
    prior_context: u64,
    output: u64,
    known_output: u64,
    prior_output: u64,
    learned: u64,
    reasoning: bool,
    known_reasoning: bool,
    prior_reasoning: bool,
    tools: bool,
    images: Option<bool>,
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
pub(super) struct Capabilities {
    context: u64,
    output: u64,
    reasoning: bool,
    tools: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    images: Option<bool>,
    score: i32,
    priority: u16,
}

fn first(values: [u64; 3]) -> u64 {
    values.into_iter().find(|&v| v > 0).unwrap_or(0)
}

impl Signals {
    pub fn resolve(&self, kind: &str) -> Capabilities {
        let advertised = first([self.known_output, self.output, self.prior_output]);
        let output = match (advertised, self.learned) {
            (0, n) | (n, 0) => n,
            (a, b) => a.min(b),
        };
        let score = 50 + 15 * i32::from(self.code) + 8 * i32::from(self.thinker)
            - 4 * i32::from(self.light)
            + 10 * i32::from(self.large);
        Capabilities {
            context: first([self.context, self.known_context, self.prior_context]),
            output,
            score,
            reasoning: self.reasoning
                || self.known_reasoning
                || (self.prior_reasoning && !matches!(kind, "workbuddy" | "qwenwork")),
            tools: self.tools,
            images: self.images,
            priority: if kind == "kilo" { 150 } else { 100 },
        }
    }
}
