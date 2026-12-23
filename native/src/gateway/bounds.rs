use super::tokens::MAX_TOKENS;
use serde::Deserialize;

#[derive(Clone, Deserialize)]
pub(super) struct Bound {
    pub kind: String,
    pub input: u64,
    pub ceiling: u64,
    pub fixed: bool,
    pub max: Option<u64>,
    pub completion: Option<u64>,
    pub output: Option<u64>,
    pub n: u64,
    pub best: u64,
}

impl Bound {
    pub fn amount(&self) -> Option<u64> {
        if self.n == 0 || self.best < self.n || self.ceiling > MAX_TOKENS {
            return None;
        }
        if self.output.is_some() && !matches!(self.kind.as_str(), "zai" | "deepai") {
            return None;
        }
        let limits = [self.max, self.completion, self.output];
        if limits.iter().flatten().any(|&v| v == 0 || v > MAX_TOKENS) {
            return None;
        }
        let largest = limits.into_iter().flatten().max();
        let capped = |cap: u64| largest.unwrap_or(cap).min(cap);
        let ceiling = |default| {
            if self.ceiling == 0 {
                default
            } else {
                self.ceiling
            }
        };
        let tokens = match self.kind.as_str() {
            "zai" => self
                .max
                .or(self.completion)
                .unwrap_or(self.ceiling)
                .min(self.ceiling),
            "deepai" => capped(ceiling(131072)),
            "freebuff" if self.fixed => ceiling(16384),
            "freebuff" => capped(ceiling(16384)),
            "kilo" => largest.unwrap_or(self.ceiling),
            "openai" | "workbuddy" | "qwenwork" if self.ceiling > 0 => capped(self.ceiling),
            "openai" | "workbuddy" | "qwenwork" => largest?,
            _ => return None,
        };
        if tokens == 0 {
            return None;
        }
        tokens
            .checked_mul(self.best)?
            .checked_add(self.input)
            .filter(|v| *v <= MAX_TOKENS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds_match_transport_and_choice_count() {
        let mut b = Bound {
            kind: "zai".into(),
            input: 10,
            ceiling: 60,
            fixed: false,
            max: Some(20),
            completion: Some(90),
            output: None,
            n: 1,
            best: 2,
        };
        assert_eq!(b.amount(), Some(50));
        for kind in ["openai", "workbuddy", "qwenwork", "deepai", "freebuff"] {
            b.kind = kind.into();
            assert_eq!(b.amount(), Some(130));
        }
        b.kind = "kilo".into();
        assert_eq!(b.amount(), Some(190));
        b.kind = "freebuff".into();
        b.fixed = true;
        b.ceiling = 0;
        assert_eq!(b.amount(), Some(32778));
        b.best = u64::MAX;
        assert_eq!(b.amount(), None);
        b.best = 1;
        b.kind = "opencode".into();
        assert_eq!(b.amount(), None);
    }
}
