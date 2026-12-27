//! Native Rust model selection strategy and route fallback selector.
//! Implements `single`, `round_robin`, `random`, and `fastest` strategies with
//! cooldown filtering and ordered fallback candidate lists for `/admin/route-preview`.
#![allow(dead_code)]
use super::model_registry::{ModelRecord, ModelState};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    Single,
    RoundRobin,
    Random,
    Fastest,
}

impl Strategy {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "round_robin" => Self::RoundRobin,
            "random" => Self::Random,
            "fastest" => Self::Fastest,
            _ => Self::Single,
        }
    }
}

#[derive(Default)]
pub struct RouteSelector {
    cursor: AtomicUsize,
}

impl RouteSelector {
    pub fn preview(&self)->Self{Self{cursor:AtomicUsize::new(self.cursor.load(Ordering::Relaxed))}}

    /// Returns ordered candidate models eligible right now plus reasons for skipped models.
    pub fn select_candidates(
        &self,
        models: &[ModelRecord],
        strategy: Strategy,
        requested_model: Option<&str>,
        now_ms: f64,
    ) -> (Vec<ModelRecord>, Vec<Value>) {
        let mut eligible = Vec::new();
        let mut skipped = Vec::new();

        for m in models {
            if let Some(req) = requested_model
                && !req.is_empty()
                && req != "auto"
                && m.id != req
                && m.upstream_id != req
            {
                continue;
            }
            if m.state == ModelState::Unavailable {
                skipped.push(json!({ "id": m.id, "reason": "unavailable" }));
                continue;
            }
            if m.cooldown_until > now_ms {
                skipped.push(json!({
                    "id": m.id,
                    "reason": "cooldown",
                    "cooldownUntil": m.cooldown_until
                }));
                continue;
            }
            eligible.push(m.clone());
        }

        if eligible.len() > 1 {
            match strategy {
                Strategy::Single => {
                    eligible.sort_by_key(|m| (m.priority, std::cmp::Reverse(m.score-m.penalty),m.latency == 0, m.latency, m.id.clone()));
                }
                Strategy::Fastest => {
                    eligible.sort_by_key(|m| (m.latency == 0, m.latency, m.priority));
                }
                Strategy::RoundRobin => {
                    let offset = self.cursor.fetch_add(1, Ordering::Relaxed) % eligible.len();
                    eligible.rotate_left(offset);
                }
                Strategy::Random => {
                    let mut buf = [0u8; 8];
                    if SystemRandom::new().fill(&mut buf).is_ok() {
                        let offset = (u64::from_le_bytes(buf) as usize) % eligible.len();
                        eligible.rotate_left(offset);
                    }
                }
            }
        }
        (eligible, skipped)
    }

    /// Resolves the ordered exit route IDs for a provider (explicit pins -> active route -> backups).
    pub fn route_order(settings: &Value, provider_id: &str, now_ms: f64) -> Vec<String> {
        let mut candidates = Vec::new();
        let routes = settings
            .get("routes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let usable = |id: &str| {
            routes.iter().any(|r| {
                r.get("id").and_then(Value::as_str) == Some(id)
                    && r.get("enabled").and_then(Value::as_bool).unwrap_or(false)
                    && !r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false)
                    && r.get("cooldownUntil")
                        .and_then(Value::as_f64)
                        .is_none_or(|t| t <= now_ms)
            })
        };

        if let Some(prov) = settings
            .get("providers")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|p| p.get("id").and_then(Value::as_str) == Some(provider_id))
            })
            && let Some(ids) = prov
                .get("routes")
                .and_then(|r| r.get("ids"))
                .and_then(Value::as_array)
        {
            for id in ids.iter().filter_map(Value::as_str) {
                if usable(id) && !candidates.contains(&id.to_owned()) {
                    candidates.push(id.to_owned());
                }
            }
        }

        if let Some(active) = settings.get("routeId").and_then(Value::as_str)
            && usable(active)
            && !candidates.contains(&active.to_owned())
        {
            candidates.push(active.to_owned());
        }
        if candidates.is_empty() && usable("direct") {
            candidates.push("direct".to_owned());
        }
        candidates
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(id: &str, state: ModelState, until: f64) -> ModelRecord {
        ModelRecord {
            id: id.into(),
            provider_id: "p1".into(),
            upstream_id: id.into(),
            name: id.into(),
            state,
            cooldown_until: until,
            ..ModelRecord::default()
        }
    }

    #[test]
    fn rotates_round_robin_skips_cooldown_and_orders_routes() {
        let sel = RouteSelector::default();
        let models = vec![
            mk("a", ModelState::Available, 0.0),
            mk("b", ModelState::Cooldown, 5000.0),
            mk("c", ModelState::Available, 0.0),
            mk("d", ModelState::Unavailable, 0.0),
        ];
        let (first, skipped) = sel.select_candidates(&models, Strategy::RoundRobin, None, 1000.0);
        assert_eq!(
            first.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "c"]
        );
        assert_eq!(skipped.len(), 2);
        let (second, _) = sel.select_candidates(&models, Strategy::RoundRobin, None, 1000.0);
        assert_eq!(
            second.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["c", "a"]
        );

        let settings = json!({
            "routeId": "r2",
            "providers": [{ "id": "p1", "routes": { "ids": ["r1", "cooling"] } }],
            "routes": [
                { "id": "r1", "enabled": true },
                { "id": "cooling", "enabled": true, "cooldownUntil": 9999.0 },
                { "id": "r2", "enabled": true },
                { "id": "direct", "enabled": true }
            ]
        });
        assert_eq!(
            RouteSelector::route_order(&settings, "p1", 1000.0),
            vec!["r1", "r2"]
        );

        let mut p_high = mk("p1/high", ModelState::Available, 0.0);
        p_high.upstream_id = "high".into();
        p_high.priority = 10;
        let mut p_low = mk("p1/low", ModelState::Available, 0.0);
        p_low.upstream_id = "low".into();
        p_low.priority = 200;
        let (ordered, _) =
            sel.select_candidates(&[p_low, p_high], Strategy::Single, None, 1000.0);
        assert_eq!(ordered[0].id, "p1/high");

        let (bare, _) =
            sel.select_candidates(&ordered, Strategy::Single, Some("high"), 1000.0);
        assert_eq!(bare.len(), 1);
        assert_eq!(bare[0].id, "p1/high");
    }
}
