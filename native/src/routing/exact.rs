//! Compare anonymous matches only. Authorization follows resolution so a
//! denied canonical ID cannot silently fall through to a different provider.
use serde::Deserialize;

#[derive(Deserialize)]
pub(crate) struct Lookup {
    pub id: u64,
    rows: Vec<Match>,
}

#[derive(Deserialize)]
struct Match {
    canonical: bool,
    upstream: bool,
    display: bool,
    alias: bool,
    cooling: bool,
    priority: f64,
    score: f64,
    latency: f64,
}

impl Match {
    fn tier(&self) -> Option<u8> {
        if self.canonical {
            Some(0)
        } else if self.upstream {
            Some(1)
        } else if self.display {
            Some(2)
        } else if self.alias {
            Some(3)
        } else {
            None
        }
    }
}

impl Lookup {
    pub fn resolve(&self) -> Option<usize> {
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(i, m)| Some((i, m.tier()?, m)))
            .min_by(|(_, at, a), (_, bt, b)| {
                at.cmp(bt)
                    .then_with(|| a.cooling.cmp(&b.cooling))
                    .then_with(|| a.priority.total_cmp(&b.priority))
                    .then_with(|| b.score.total_cmp(&a.score))
                    .then_with(|| a.latency.total_cmp(&b.latency))
            })
            .map(|(i, _, _)| i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row() -> Match {
        Match {
            canonical: false,
            upstream: true,
            display: false,
            alias: false,
            cooling: false,
            priority: 1.,
            score: 50.,
            latency: 30.,
        }
    }
    fn choose(rows: Vec<Match>) -> Option<usize> {
        Lookup { id: 1, rows }.resolve()
    }

    #[test]
    fn identity_precedes_health() {
        let shortcut = Match {
            alias: true,
            upstream: false,
            ..row()
        };
        let name = Match {
            display: true,
            upstream: false,
            ..row()
        };
        assert_eq!(choose(vec![shortcut, name]), Some(1));
        assert_eq!(
            choose(vec![
                row(),
                Match {
                    canonical: true,
                    cooling: true,
                    ..row()
                }
            ]),
            Some(1)
        );
        assert_eq!(
            choose(vec![Match {
                upstream: false,
                ..row()
            }]),
            None
        );
    }

    #[test]
    fn collisions_use_cooldown_priority_adjusted_score_then_latency() {
        assert_eq!(
            choose(vec![
                Match {
                    cooling: true,
                    priority: 0.,
                    ..row()
                },
                Match {
                    priority: 2.,
                    score: 99.,
                    ..row()
                },
                Match {
                    score: 40.,
                    latency: 1.,
                    ..row()
                },
                row(),
                Match {
                    latency: 10.,
                    ..row()
                },
                Match {
                    latency: 10.,
                    ..row()
                },
            ]),
            Some(4)
        );
    }
}
