use serde::Deserialize;

#[derive(Deserialize)]
struct Pair {
    input: u64,
    output: u64,
}

#[derive(Default, Deserialize)]
struct Refusal {
    input: Option<u64>,
    output: Option<u64>,
}

/// Sanitized counts only. No prompts, text fragments or provider payloads.
#[derive(Deserialize)]
pub(super) struct Evidence {
    estimated: u64,
    characters: u64,
    reported: Pair,
    terminal: Option<Pair>,
    refused: Option<Refusal>,
}

impl Evidence {
    pub(super) fn charge(self) -> u64 {
        // Only a cleanly completed response can replace observed maxima.
        let usage = self.terminal.unwrap_or_else(|| Pair {
            input: self.estimated.max(self.reported.input),
            output: self.characters.div_ceil(4).max(self.reported.output),
        });
        let refused = self.refused.unwrap_or_default();
        let input = refused.input.unwrap_or(usage.input);
        let output = refused.output.unwrap_or(usage.output);
        input.saturating_add(output).min(super::tokens::MAX_TOKENS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn terminal_and_partial_counters() {
        let mut sample = json!({"estimated":20,"characters":17,"reported":{"input":10,"output":2}});
        let charge = |v: &serde_json::Value| {
            serde_json::from_value::<Evidence>(v.clone())
                .unwrap()
                .charge()
        };
        assert_eq!(charge(&sample), 25);
        sample["refused"] = json!({"input":0});
        assert_eq!(charge(&sample), 5);
        sample["terminal"] = json!({"input":4,"output":1});
        assert_eq!(charge(&sample), 1);
        sample["refused"] = json!(null);
        assert_eq!(charge(&sample), 5);
        sample["terminal"] = json!({"input":u64::MAX,"output":10});
        assert_eq!(charge(&sample), super::super::tokens::MAX_TOKENS);
    }
}
