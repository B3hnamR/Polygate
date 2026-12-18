use serde::Serialize;

/// Applies only between candidates, before any response has been forwarded.
/// Provider quotas and retries on a single network route have separate owners.
#[derive(Default, Serialize)]
pub(super) struct Retry {
    statuses: Vec<u16>,
    server_errors: bool,
}

impl Retry {
    pub(super) fn for_plan(chain: bool, picks: usize) -> Self {
        if picks < 2 {
            return Self::default();
        }
        let mut statuses = vec![404, 410, 429];
        if chain {
            statuses.extend([401, 403]);
        }
        Self {
            statuses,
            server_errors: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_chains_can_advance_on_auth_refusals() {
        for chain in [true, false] {
            for count in 0..=3 {
                let rule = Retry::for_plan(chain, count);
                for status in 100..=599 {
                    let advance =
                        rule.statuses.contains(&status) || (rule.server_errors && status >= 500);
                    assert_eq!(
                        advance,
                        count > 1
                            && (status >= 500
                                || matches!(status, 404 | 410 | 429)
                                || chain && matches!(status, 401 | 403))
                    );
                }
            }
        }
    }
}
