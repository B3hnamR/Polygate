//! Policy for failures before a response is forwarded. No network handles,
//! credentials or provider error text cross the control pipe.
use serde::Deserialize;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Http,
    Transport,
    Route,
}

#[derive(Deserialize)]
pub(super) struct Failure {
    pub id: u64,
    kind: Kind,
    status: u16,
    refused: bool,
    remaining: bool,
    pool: bool,
    chain: bool,
    later: bool,
}

impl Failure {
    pub fn decide(&self) -> &'static str {
        match self.kind {
            Kind::Route if self.later => "next",
            Kind::Route => "reject",
            Kind::Transport if self.remaining => "retry",
            Kind::Transport => "finish",
            Kind::Http if self.refused || matches!(self.status, 401 | 403) => {
                if self.pool && self.remaining {
                    "repeat"
                } else if self.chain && self.later {
                    "finish"
                } else {
                    "reject"
                }
            }
            Kind::Http if self.status >= 500 && self.remaining => "retry",
            Kind::Http => "finish",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn final_attempt_never_retries() {
        for kind in [Kind::Http, Kind::Transport, Kind::Route] {
            for status in [400, 401, 403, 404, 429, 500, 502, 503] {
                for bits in 0..16 {
                    let failure = Failure {
                        id: 1,
                        kind,
                        status,
                        remaining: false,
                        refused: bits & 1 != 0,
                        chain: bits & 2 != 0,
                        later: bits & 4 != 0,
                        pool: bits & 8 != 0,
                    };
                    assert!(!matches!(failure.decide(), "retry" | "repeat"));
                }
            }
        }
    }
}
