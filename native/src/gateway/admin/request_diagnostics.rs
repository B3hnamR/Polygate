//! Merge recent in-flight database writes with the same restricted SQLite projection.
use crate::gateway::native_server::StandaloneState;
use serde_json::{Value, json};
use std::collections::HashSet;

fn limit(query: &str, key: &str, default: usize, max: usize) -> usize {
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| v.trim().parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .map(f64::floor)
        .filter(|n| *n != 0.0)
        .map_or(default, |n| (n as usize).clamp(1, max))
}

pub(crate) async fn requests(state: &StandaloneState, query: &str) -> Value {
    let failures = limit(query, "failures", 20, 100);
    let baseline = limit(query, "baseline", 5, 20);
    let mut saved = crate::analytics::requests::diagnostics(
        &state.backend.db,
        failures as i64,
        baseline as i64,
    )
    .await
    .unwrap_or_default();
    let mut result = state.events.diagnostics_summary(failures);
    result["eventFailures"] = result["failures"].take();

    for (name, cap, failed) in [("failures", failures, true), ("baseline", baseline, false)] {
        let mut rows: Vec<Value> = state.metrics.diagnostic_rows(failed, cap)
            .into_iter()
            .map(|r| {
                let mut row = json!({
                    "id": r.id, "time": r.time, "model": r.model, "protocol": r.protocol,
                    "route": r.route, "status": r.status, "ms": r.ms, "detail": r.detail
                });
                if failed {
                    row["error"] = json!(r.error);
                }
                row
            })
            .collect();
        if let Some(stored) = saved[name].as_array_mut() {
            rows.append(stored);
        }
        rows.sort_by_key(|r| std::cmp::Reverse(r["time"].as_u64().unwrap_or_default()));
        let mut ids = HashSet::new();
        rows.retain(|r| ids.insert(r["id"].as_str().unwrap_or_default().to_owned()));
        rows.truncate(cap);
        result[name] = Value::Array(rows);
    }
    result
}
