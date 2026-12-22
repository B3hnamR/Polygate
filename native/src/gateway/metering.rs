use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Pair {
    pub input: u64,
    pub output: u64,
}

#[derive(Default, Deserialize)]
pub(super) struct Refusal {
    pub input: Option<u64>,
    pub output: Option<u64>,
}

/// Sanitized counts only. No prompts, text fragments or provider payloads.
#[derive(Deserialize)]
pub(super) struct Evidence {
    pub estimated: u64,
    pub characters: u64,
    pub reported: Pair,
    pub terminal: Option<Pair>,
    pub refused: Option<Refusal>,
}

impl Evidence {
    pub(super) fn charge(self) -> u64 {
        let used = self.usage();
        used.input
            .saturating_add(used.output)
            .min(super::tokens::MAX_TOKENS)
    }

    pub(super) fn usage(self) -> Pair {
        // Only a cleanly completed response can replace observed maxima.
        let usage = self.terminal.unwrap_or_else(|| Pair {
            input: self.estimated.max(self.reported.input),
            output: self.characters.div_ceil(4).max(self.reported.output),
        });
        let refused = self.refused.unwrap_or_default();
        Pair {
            input: refused.input.unwrap_or(usage.input),
            output: refused.output.unwrap_or(usage.output),
        }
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
