//! Built-in tools operate on projected public facts. Return indices rather
//! than reserializing full model descriptions, routes or log entries.
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Query {
    Status {
        now: f64,
        models: Vec<(String, f64)>,
        routes: Vec<(bool, f64)>,
        servers: Vec<String>,
    },
    Models {
        rows: Vec<(String, String, f64, f64)>,
        enabled: HashSet<String>,
        state: Option<String>,
        provider: Option<String>,
        limit: f64,
    },
    Route {
        rows: Vec<(String, String)>,
        selected: String,
    },
    Logs {
        now: f64,
        minutes: f64,
        limit: f64,
    },
}

fn bound(input: f64, default: f64, max: f64) -> f64 {
    if input == 0.0 {
        default
    } else {
        input.clamp(1.0, max)
    }
}

pub(super) fn project(query: Query) -> Value {
    match query {
        Query::Status {
            now,
            models,
            routes,
            servers,
        } => {
            let count = |state: &str| models.iter().filter(|(s, _)| s == state).count();
            json!({
                "models":{"available":count("available"),"resting":models.iter().filter(|(_,end)|*end>now).count(),
                    "unchecked":count("unchecked"),"unavailable":count("unavailable")},
                "enabled":routes.iter().filter(|r|r.0).count(),
                "paused":routes.iter().filter(|(on,end)|*on&&*end>now).count(),
                "ready":servers.iter().filter(|s|s.as_str()=="ready").count(),
            })
        }
        Query::Models {
            rows,
            enabled,
            state,
            provider,
            limit,
        } => {
            let mut selected: Vec<usize> = rows
                .iter()
                .enumerate()
                .filter_map(|(i, (id, health, _, _))| {
                    (enabled.contains(id)
                        && state.as_ref().is_none_or(|s| s == health)
                        && provider.as_ref().is_none_or(|s| s == id))
                    .then_some(i)
                })
                .collect();
            selected.sort_by(|&a, &b| {
                rows[a]
                    .2
                    .total_cmp(&rows[b].2)
                    .then_with(|| rows[b].3.total_cmp(&rows[a].3))
            });
            selected.truncate(bound(limit, 100.0, 500.0) as usize);
            json!(selected)
        }
        Query::Route { rows, selected } => {
            let name = selected.to_lowercase();
            json!(
                rows.iter()
                    .position(|(id, label)| id == &selected || label.to_lowercase() == name)
            )
        }
        Query::Logs {
            now,
            minutes,
            limit,
        } => json!({
            "from":(now-bound(minutes,60.0,10080.0)*60000.0).ceil(),
            "limit":bound(limit,30.0,100.0).floor(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mcp_route_projection_preserves_the_requested_destination() {
        let choice = project(Query::Route {
            selected: "Test".into(),
            rows: vec![("one".into(),"Other".into()),("two".into(),"test".into())],
        });
        assert_eq!(choice,json!(1));
    }

    #[test]
    fn ranking_respects_enablement_priority_and_stable_ties() {
        let row = |id: &str, priority: f64, score: f64| {
            (id.to_owned(), "available".to_owned(), priority, score)
        };
        let query = Query::Models {
            rows: vec![
                row("off", 0., 99.),
                row("a", 2., 8.),
                row("a", 1., 3.),
                row("b", 1., 4.),
                row("a", 1., 4.),
            ],
            enabled: HashSet::from(["a".into(), "b".into()]),
            state: None,
            provider: None,
            limit: 3.9,
        };
        assert_eq!(project(query), json!([3, 4, 2]));
    }
}
