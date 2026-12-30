//! Thread-safe in-memory request metrics & privacy-preserving activity ledger
//! for Bun-free native mode (never stores prompts or credentials).
//! Feeds `/admin/state`, `/admin/metrics`, `/admin/usage`, and `/admin/request`.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[path="metrics_rollups.rs"]
mod rollups;

const MAX_ROWS: usize = 500;
const WINDOW:u64=48*3_600_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestRecord {
    pub id: String,
    pub time: u64,
    pub model: String,
    pub provider: String,
    pub protocol: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub account_id: String,
    pub route: String,
    pub status: u16,
    pub ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub error: String,
    pub has_detail: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

#[derive(Clone, Default)]
pub struct MetricsStore {
    inner: Arc<Mutex<VecDeque<RequestRecord>>>,
    db_path: Option<PathBuf>,
    retained: Arc<Mutex<Vec<rollups::Hour>>>,
}

use super::native_metrics_db::{
    account_label, build_performance, build_provider_history, normalize_failure_key,
};

fn percentile(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = (sorted.len().saturating_sub(1) * pct) / 100;
    sorted[idx]
}

impl RequestRecord {
    pub(super) fn is_fault(&self) -> bool {
        (self.status >= 500 || self.status == 0)
            && self.detail.as_ref().and_then(|d| d.pointer("/route/platformStatus")).is_none()
    }
}

impl MetricsStore {
    pub fn with_persistence(state_dir: &Path) -> Self {
        Self {
            inner: Arc::new(Mutex::new(VecDeque::new())),
            db_path: Some(state_dir.join("activity.sqlite")),
            retained:Default::default(),
        }
    }

    pub async fn hydrate_from_sqlite(&self) {
        self.hydrate_at(super::native_keys::now_ms()).await;
    }

    async fn hydrate_at(&self, now: u64) {
        let Some(ref path) = self.db_path else {
            return;
        };
        let loaded =
            super::native_metrics_db::load_window(path.clone(), now.saturating_sub(WINDOW)).await;
        // Preserve only totals missing from the detail table. These never
        // supply invented provider labels, request timestamps or latency samples.
        if let Ok(extra) = rollups::missing(path, now).await
            && let Ok(mut retained) = self.retained.lock()
        {
            *retained = extra;
        }
        if loaded.is_empty() {
            return;
        }
        if let Ok(mut g) = self.inner.lock() {
            let mut ids = std::collections::HashSet::new();
            let mut rows: Vec<_> = g
                .drain(..)
                .chain(loaded)
                .filter(|r| ids.insert(r.id.clone()))
                .collect();
            rows.sort_by_key(|r| r.time);
            *g = rows.into();
        }
    }

    pub fn record(&self, mut row: RequestRecord) {
        row.error = row.error.chars().take(300).collect();
        if row.detail.is_some() {
            row.has_detail = true;
        }
        if let Some(ref path) = self.db_path
            && tokio::runtime::Handle::try_current().is_ok()
        {
            let p = path.clone();
            let rec = row.clone();
            tokio::spawn(async move {
                super::native_metrics_db::persist_record(p, rec).await;
            });
        }
        if let Ok(mut g) = self.inner.lock() {
            let cutoff=row.time.saturating_sub(WINDOW);
            while g.front().is_some_and(|r|r.time<cutoff){g.pop_front();}
            g.push_back(row);
            if g.len()>MAX_ROWS{
                let idx=g.len()-MAX_ROWS-1;
                g[idx].detail=None;
            }
        }
    }

    pub fn clear(&self) {
        if let Ok(mut retained)=self.retained.lock(){retained.clear();}
        if let Ok(mut g) = self.inner.lock() {
            g.clear();
        }
        if let Some(ref path) = self.db_path
            && tokio::runtime::Handle::try_current().is_ok()
        {
            let p = path.clone();
            tokio::spawn(async move {
                super::native_metrics_db::clear_requests(p).await;
            });
        }
    }

    pub fn prometheus_text(
        &self,
        now_ms: u64,
        uptime_secs: u64,
        ready: bool,
        models_ready: usize,
        routes_up: usize,
        (active,waiting):(usize,usize),
    ) -> String {
        let cutoff_24h = now_ms.saturating_sub(24 * 3_600_000);
        let cutoff_1m = now_ms.saturating_sub(60_000);
        let rows: Vec<RequestRecord> = self.inner.lock().map_or_else(
            |_| Vec::new(),
            |g| g.iter().filter(|r| r.time >= cutoff_24h).cloned().collect(),
        );
        let total = rows.len() as u64;
        let errors = rows.iter().filter(|r| r.status >= 400).count() as u64;
        let ok = total.saturating_sub(errors);
        let input_tokens: u64 = rows.iter().map(|r| r.input_tokens).sum();
        let output_tokens: u64 = rows.iter().map(|r| r.output_tokens).sum();
        let rpm = rows.iter().filter(|r| r.time >= cutoff_1m).count() as u64;
        let mut ok_lat: Vec<u64> = rows
            .iter()
            .filter(|r| r.status < 400)
            .map(|r| r.ms)
            .collect();
        ok_lat.sort_unstable();
        let p50 = percentile(&ok_lat, 50);
        let p95 = percentile(&ok_lat, 95);
        let p99 = percentile(&ok_lat, 99);
        format!(
            concat!(
                "# HELP polygate_requests_24h Requests in the last 24 hours.\n",
                "# TYPE polygate_requests_24h gauge\n",
                "polygate_requests_24h{{result=\"success\"}} {ok}\n",
                "polygate_requests_24h{{result=\"error\"}} {errors}\n",
                "# HELP polygate_tokens_24h Tokens in the last 24 hours.\n",
                "# TYPE polygate_tokens_24h gauge\n",
                "polygate_tokens_24h{{type=\"input\"}} {input_tokens}\n",
                "polygate_tokens_24h{{type=\"output\"}} {output_tokens}\n",
                "# HELP polygate_latency_ms Successful request latency over 24 hours.\n",
                "# TYPE polygate_latency_ms gauge\n",
                "polygate_latency_ms{{quantile=\"0.5\"}} {p50}\n",
                "polygate_latency_ms{{quantile=\"0.95\"}} {p95}\n",
                "polygate_latency_ms{{quantile=\"0.99\"}} {p99}\n",
                "# HELP polygate_requests_per_minute Requests in the last minute.\n",
                "# TYPE polygate_requests_per_minute gauge\n",
                "polygate_requests_per_minute {rpm}\n",
                "# HELP polygate_queue Admission queue state.\n",
                "# TYPE polygate_queue gauge\n",
                "polygate_queue{{state=\"active\"}} {active}\n",
                "polygate_queue{{state=\"waiting\"}} {waiting}\n",
                "# HELP polygate_ready 1 when the gateway can serve requests.\n",
                "# TYPE polygate_ready gauge\n",
                "polygate_ready {ready_num}\n",
                "# HELP polygate_models_ready Models that are not unavailable.\n",
                "# TYPE polygate_models_ready gauge\n",
                "polygate_models_ready {models_ready}\n",
                "# HELP polygate_routes_up Enabled routes that are not cooling down.\n",
                "# TYPE polygate_routes_up gauge\n",
                "polygate_routes_up {routes_up}\n",
                "# HELP polygate_uptime_seconds Process uptime.\n",
                "# TYPE polygate_uptime_seconds counter\n",
                "polygate_uptime_seconds {uptime_secs}\n",
            ),
            ok = ok,
            errors = errors,
            input_tokens = input_tokens,
            output_tokens = output_tokens,
            p50 = p50,
            p95 = p95,
            p99 = p99,
            rpm = rpm,
            models_ready = models_ready,
            routes_up = routes_up,
            active=active,waiting=waiting,
            uptime_secs = uptime_secs,
            ready_num = u8::from(ready),
        )
    }

    pub(super) fn diagnostic_rows(&self, failed: bool, cap: usize) -> Vec<RequestRecord> {
        self.inner.lock().map_or_else(
            |_| Vec::new(),
            |rows| rows.iter().rev()
                .filter(|r| r.detail.is_some() && if failed { r.is_fault() } else { (1..400).contains(&r.status) })
                .take(cap).cloned().collect(),
        )
    }

    pub fn recent_logs(&self, limit: usize) -> Vec<RequestRecord> {
        self.inner.lock().map_or_else(
            |_| Vec::new(),
            |g| {
                g.iter()
                    .rev()
                    .take(limit.clamp(1, MAX_ROWS))
                    .cloned()
                    .collect()
            },
        )
    }

    pub fn find(&self, id: &str) -> Option<RequestRecord> {
        self.inner
            .lock()
            .ok()?
            .iter()
            .rev()
            .find(|r| r.id == id)
            .cloned()
    }

    pub fn stats_summary(&self) -> Value {
        let Ok(g) = self.inner.lock() else {
            return json!({
                "total": 0, "success": 0, "ok": 0, "failed": 0, "errors": 0,
                "latency": 0, "avgLatencyMs": 0, "input": 0, "output": 0,
                "byProvider": {}, "byModel": {},
            });
        };
        let total = g.len() as u64;
        let mut ok = 0u64;
        let mut err = 0u64;
        let mut sum_ms = 0u64;
        let mut input = 0u64;
        let mut output = 0u64;
        let mut by_provider = BTreeMap::<String, u64>::new();
        let mut by_model = BTreeMap::<String, u64>::new();
        for r in g.iter() {
            if r.status < 400 {
                ok += 1;
            } else {
                err += 1;
            }
            sum_ms += r.ms;
            input += r.input_tokens;
            output += r.output_tokens;
            *by_provider.entry(r.provider.clone()).or_insert(0) += 1;
            *by_model.entry(r.model.clone()).or_insert(0) += 1;
        }
        let avg = sum_ms.checked_div(total).unwrap_or(0);
        json!({
            "total": total,
            "success": ok,
            "ok": ok,
            "failed": err,
            "errors": err,
            "latency": avg,
            "avgLatencyMs": avg,
            "input": input,
            "output": output,
            "byProvider": by_provider,
            "byModel": by_model,
        })
    }

    pub fn metrics_json(
        &self,
        now_ms: u64,
        uptime_secs: u64,
        pool_counts: Value,
        events_count: usize,
    ) -> Value {
        self.metrics_json_range(now_ms, uptime_secs, pool_counts, events_count, 24)
    }

    pub fn metrics_json_range(
        &self,
        now_ms: u64,
        uptime_secs: u64,
        pool_counts: Value,
        events_count: usize,
        range_hours: u64,
    ) -> Value {
        self.metrics_json_with_settings(now_ms, uptime_secs, pool_counts, events_count, range_hours, None)
    }

    pub fn metrics_json_with_settings(
        &self,
        now_ms: u64,
        uptime_secs: u64,
        pool_counts: Value,
        events_count: usize,
        range_hours: u64,
        settings: Option<&Value>,
    ) -> Value {
        let hours = range_hours.clamp(1, 24);
        let window_ms = hours * 3_600_000u64;
        let cutoff = now_ms.saturating_sub(window_ms);
        let prev_cutoff = cutoff.saturating_sub(window_ms);
        let bucket_ms = match hours {
            1 => 5 * 60_000u64,
            6 => 15 * 60_000u64,
            _ => 3_600_000u64,
        };
        let all_rows: Vec<RequestRecord> = self
            .inner
            .lock()
            .map_or_else(|_| Vec::new(), |g| g.iter().cloned().collect());
        let rows: Vec<&RequestRecord> = all_rows
            .iter()
            .filter(|r| r.time > cutoff && r.time <= now_ms)
            .collect();
        let mut previous_requests = all_rows
            .iter()
            .filter(|r| r.time > prev_cutoff && r.time <= cutoff)
            .count() as u64;
        let mut total = rows.len() as u64;
        let mut errors = rows.iter().filter(|r| r.status >= 400).count() as u64;
        let mut input_tokens: u64 = rows.iter().map(|r| r.input_tokens).sum();
        let mut output_tokens: u64 = rows.iter().map(|r| r.output_tokens).sum();
        let mut elapsed: u64 = rows.iter().map(|r| r.ms).sum();
        let mut hourly_map = BTreeMap::<u64, (u64, u64, u64, u64)>::new();
        if hours == 24
            && let Ok(retained) = self.retained.lock()
        {
            let future = all_rows
                .iter()
                .any(|r| r.time > now_ms && r.time / bucket_ms == now_ms / bucket_ms);
            for h in retained.iter() {
                if h.start > prev_cutoff && h.start + bucket_ms - 1 <= cutoff {
                    previous_requests += h.n;
                }
                if h.start <= cutoff
                    || h.start > now_ms
                    || (future && h.start / bucket_ms == now_ms / bucket_ms)
                {
                    continue;
                }
                total += h.n;
                errors += h.errors;
                input_tokens += h.input;
                output_tokens += h.output;
                elapsed += h.ms;
                hourly_map.insert(h.start, (h.n, h.errors, h.input + h.output, h.ms));
            }
        }
        let ok = total.saturating_sub(errors);
        let success_rate = if total > 0 {
            Some(((ok as f64 / total as f64) * 1000.0).round() / 10.0)
        } else {
            None
        };
        let mut latencies: Vec<u64> = rows
            .iter()
            .filter(|r| r.status < 400)
            .map(|r| r.ms)
            .collect();
        latencies.sort_unstable();
        let avg_ms = elapsed.checked_div(total).unwrap_or(0);
        let speed_out: u64 = rows
            .iter()
            .filter(|r| r.status < 400 && r.output_tokens > 0 && r.ms > 0)
            .map(|r| r.output_tokens)
            .sum();
        let speed_ms: u64 = rows
            .iter()
            .filter(|r| r.status < 400 && r.output_tokens > 0 && r.ms > 0)
            .map(|r| r.ms)
            .sum();
        let tps = if speed_ms > 0 {
            ((speed_out as f64 / (speed_ms as f64 / 1000.0)) * 10.0).round() / 10.0
        } else {
            0.0
        };
        let mut model_map = BTreeMap::<String, (u64, u64, u64, u64)>::new();
        let mut route_map = BTreeMap::<String, (u64, u64, u64)>::new();
        let mut provider_map = BTreeMap::<String, (u64, u64, u64, u64)>::new();
        let mut link_map = BTreeMap::<(String, String), u64>::new();
        let mut status_map = BTreeMap::<u16, u64>::new();
        let mut key_map = BTreeMap::<String, (u64, u64, u64)>::new();
        let mut account_map = BTreeMap::<String, (u64, u64, u64, u64)>::new();
        let mut failure_map = BTreeMap::<String, (u16, String, u64, u64, String)>::new();
        for r in &rows {
            let bucket = (r.time / bucket_ms) * bucket_ms;
            let h = hourly_map.entry(bucket).or_default();
            h.0 += 1;
            if r.status >= 400 {
                h.1 += 1;
            }
            h.2 += r.input_tokens + r.output_tokens;
            h.3 += r.ms;

            let m = model_map.entry(r.model.clone()).or_default();
            m.0 += 1;
            if r.status >= 400 {
                m.1 += 1;
            }
            m.2 += r.input_tokens + r.output_tokens;
            m.3 += r.ms;

            let route_key = if r.route.is_empty() { "-" } else { r.route.as_str() };
            let rt = route_map.entry(route_key.to_owned()).or_default();
            rt.0 += 1;
            if r.status >= 400 {
                rt.1 += 1;
            }
            rt.2 += r.ms;

            let p = provider_map.entry(r.provider.clone()).or_default();
            p.0 += 1;
            if r.status >= 400 {
                p.1 += 1;
            }
            p.2 += r.input_tokens + r.output_tokens;
            p.3 += r.ms;

            if !r.route.is_empty() {
                *link_map
                    .entry((r.provider.clone(), r.route.clone()))
                    .or_insert(0) += 1;
            }

            *status_map.entry(r.status).or_insert(0) += 1;
            {
                let k = key_map.entry(r.key.clone()).or_default();
                k.0 += 1;
                if r.status >= 400 {
                    k.1 += 1;
                }
                k.2 += r.input_tokens + r.output_tokens;
            }
            if !r.account_id.is_empty() {
                let a = account_map.entry(r.account_id.clone()).or_default();
                a.0 += 1;
                if r.status >= 400 {
                    a.1 += 1;
                }
                a.2 += r.input_tokens + r.output_tokens;
                a.3 += r.ms;
            }

            if r.status >= 400 && r.status != 499 {
                let msg = crate::analytics::failure_message(&r.error, i64::from(r.status));
                let fkey = normalize_failure_key(r.status, &msg);
                let f = failure_map
                    .entry(fkey)
                    .or_insert((r.status, msg, 0, 0, r.model.clone()));
                f.2 += 1;
                if r.time >= f.3 {
                    f.3 = r.time;
                    f.4 = r.model.clone();
                }
            }
        }
        let hourly: Vec<Value> = hourly_map
            .into_iter()
            .map(|(hour, (requests, errors, tokens, ms_sum))| {
                json!({ "hour": hour, "requests": requests, "errors": errors, "tokens": tokens, "avgMs": ms_sum / requests.max(1) })
            })
            .collect();
        let mut by_model_vec: Vec<_> = model_map.into_iter().collect();
        by_model_vec.sort_by_key(|a| std::cmp::Reverse(a.1.0));
        let by_model: Vec<Value> = by_model_vec
            .into_iter()
            .take(12)
            .map(|(model, (requests, errors, tokens, ms_sum))| {
                json!({ "model": model, "requests": requests, "errors": errors, "tokens": tokens, "avgMs": ms_sum / requests.max(1) })
            })
            .collect();
        let mut by_route_vec: Vec<_> = route_map.into_iter().collect();
        by_route_vec.sort_by_key(|a| std::cmp::Reverse(a.1.0));
        let by_route: Vec<Value> = by_route_vec
            .into_iter()
            .take(12)
            .map(|(route, (requests, errors, ms_sum))| {
                json!({ "route": route, "requests": requests, "errors": errors, "avgMs": ms_sum / requests.max(1) })
            })
            .collect();
        let mut by_prov_vec: Vec<_> = provider_map.into_iter().collect();
        by_prov_vec.sort_by_key(|a| std::cmp::Reverse(a.1.0));
        let by_provider: Vec<Value> = by_prov_vec
            .into_iter()
            .take(60)
            .map(|(provider, (requests, errors, tokens, ms_sum))| {
                json!({ "provider": provider, "requests": requests, "errors": errors, "tokens": tokens, "avgMs": ms_sum / requests.max(1) })
            })
            .collect();
        let by_link: Vec<Value> = link_map
            .into_iter()
            .take(500)
            .map(|((provider, route), requests)| {
                json!({ "provider": provider, "route": route, "requests": requests })
            })
            .collect();
        let mut by_status_vec: Vec<_> = status_map.into_iter().collect();
        by_status_vec.sort_by_key(|a| std::cmp::Reverse(a.1));
        let by_status: Vec<Value> = by_status_vec
            .into_iter()
            .take(8)
            .map(|(status, count)| json!({ "status": status, "requests": count, "count": count }))
            .collect();
        let mut by_key_vec: Vec<_> = key_map.into_iter().collect();
        by_key_vec.sort_by_key(|a| std::cmp::Reverse(a.1.0));
        let by_key: Vec<Value> = by_key_vec
            .into_iter()
            .take(8)
            .map(|(key, (requests, errors, tokens))| {
                json!({ "key": key, "name": if key.is_empty(){"No key"}else{key.as_str()}, "requests": requests, "errors": errors, "tokens": tokens })
            })
            .collect();
        let mut by_acct_vec: Vec<_> = account_map.into_iter().collect();
        by_acct_vec.sort_by_key(|a| std::cmp::Reverse(a.1.0));
        let by_account: Vec<Value> = by_acct_vec
            .into_iter()
            .take(12)
            .map(|(account_id, (requests, errors, tokens, ms_sum))| {
                json!({
                    "accountId": account_id,
                    "name": account_label(settings, &account_id),
                    "requests": requests,
                    "errors": errors,
                    "tokens": tokens,
                    "avgMs": ms_sum / requests.max(1),
                })
            })
            .collect();
        let mut failures_vec: Vec<_> = failure_map.into_values().collect();
        failures_vec.sort_by_key(|a| std::cmp::Reverse(a.2));
        let failures: Vec<Value> = failures_vec
            .into_iter()
            .take(5)
            .map(|(status, message, count, last_at, model)| {
                json!({ "status": status, "message": message, "count": count, "lastAt": last_at, "model": model })
            })
            .collect();
        let keys_summary: Vec<Value> = settings
            .and_then(|s| s.get("keys"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|k| {
                        json!({
                            "id": k.get("id").and_then(Value::as_str).unwrap_or(""),
                            "name": k.get("name").and_then(Value::as_str).unwrap_or(""),
                            "requests": k.get("requests").and_then(Value::as_u64).unwrap_or(0),
                            "tokens": k.get("used").and_then(Value::as_u64).unwrap_or(0),
                            "budget": k.get("budget").and_then(Value::as_u64).unwrap_or(0),
                            "lastUsed": k.get("lastUsed").and_then(Value::as_u64).unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let performance = build_performance(&all_rows, now_ms);
        let provider_history = build_provider_history(&all_rows, now_ms);

        let minute_ago = now_ms.saturating_sub(60_000);
        let rpm = rows.iter().filter(|r| r.time >= minute_ago).count() as u64;
        let tpm: u64 = rows
            .iter()
            .filter(|r| r.time >= minute_ago)
            .map(|r| r.input_tokens + r.output_tokens)
            .sum();

        json!({
            "rangeHours": hours,
            "uptimeSeconds": uptime_secs,
            "uptime": uptime_secs,
            "requests": total,
            "successRate": success_rate,
            "errors": errors,
            "inputTokens": input_tokens,
            "outputTokens": output_tokens,
            "avgMs": avg_ms,
            "p50": percentile(&latencies, 50),
            "p95": percentile(&latencies, 95),
            "p99": percentile(&latencies, 99),
            "rpm": rpm,
            "tpm": tpm,
            "tokensPerSecond": tps,
            "hourly": hourly,
            "byModel": by_model,
            "byRoute": by_route,
            "byStatus": by_status,
            "byProvider": by_provider,
            "byLink": by_link,
            "byKey": by_key,
            "byAccount": by_account,
            "previousRequests": previous_requests,
            "failures": failures,
            "keys": keys_summary,
            "performance": performance,
            "providerHistory": provider_history,
            "poolCounts": pool_counts,
            "events": events_count,
            "version": env!("CARGO_PKG_VERSION"),
        })
    }

    pub fn relay_report_json(&self, days: u64, now_ms: u64) -> Value {
        self.relay_report_with_settings(days, now_ms, None)
    }

    pub fn relay_report_with_settings(
        &self,
        days: u64,
        now_ms: u64,
        settings: Option<&Value>,
    ) -> Value {
        self.relay_report_from_history(days,now_ms,settings,&[])
    }

    pub(super) fn relay_report_from_history(&self,days:u64,now_ms:u64,settings:Option<&Value>,history:&[super::relay_history::Daily])->Value {
        let days = days.clamp(1, 90);
        let cutoff = (now_ms/86_400_000).saturating_sub(days-1)*86_400_000;
        let rows = self.inner.lock().map_or_else(
            |_| Vec::new(),
            |g| g.iter().filter(|r| r.time >= cutoff).cloned().collect(),
        );
        #[derive(Default)]
        struct RelayAgg {
            requests: u64,
            errors: u64,
            ok: u64,
            refused: u64,
            used_up: u64,
            redirected: u64,
            failed: u64,
            ms_sum: u64,
            ms_samples: u64,
            daily: BTreeMap<u64, (u64, u64)>,
        }
        let mut by_route: BTreeMap<String, RelayAgg> = BTreeMap::new();
        let mut route_meta: BTreeMap<String, (String, String, String, bool)> = BTreeMap::new();
        if let Some(arr) = settings
            .and_then(|s| s.get("routes"))
            .and_then(Value::as_array)
        {
            for r in arr {
                let Some(id) = r.get("id").and_then(Value::as_str) else {
                    continue;
                };
                if r.get("kind").and_then(Value::as_str) == Some("relay") {
                    let name = r
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_owned();
                    let region = r
                        .pointer("/deployed/region")
                        .or_else(|| r.get("region"))
                        .and_then(Value::as_str)
                        .filter(|s|!s.is_empty())
                        .unwrap_or_else(||super::relay_history::region(&name))
                        .to_owned();
                    let url = r.get("url").and_then(Value::as_str).unwrap_or("");
                    let platform = r
                        .pointer("/deployed/platform")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| infer_relay_platform_from_url(url))
                        .to_owned();
                    let enabled = r.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    route_meta.insert(id.to_owned(), (name, region, platform, enabled));
                    by_route.entry(id.to_owned()).or_default();
                }
            }
        }
        // A persisted day supersedes only that relay/day pair, not newer samples.
        let persisted: std::collections::HashSet<_> = history.iter()
            .filter(|(_, _, outcome, n)| *n > 0 && matches!(outcome.as_str(),
                "ok" | "refused" | "used_up" | "redirected" | "failed"))
            .map(|(day, id, _, _)| (id.as_str(), *day))
            .collect();
        for r in &rows {
            if r.status == 499 || r.route.is_empty() || r.route == "direct" || !route_meta.contains_key(&r.route) {
                continue;
            }
            let day = (r.time / 86_400_000) * 86_400_000;
            let entry = by_route.entry(r.route.clone()).or_default();
            entry.ms_sum += r.ms;
            entry.ms_samples += 1;
            if persisted.contains(&(r.route.as_str(), (day / 86_400_000) as i64)) {
                continue;
            }
            entry.requests += 1;
            match r.status {
                200..=299 => entry.ok += 1,
                300..=399 => entry.redirected += 1,
                401 | 403 => entry.refused += 1,
                429 => entry.used_up += 1,
                _ => entry.failed += 1,
            }
            if !(200..300).contains(&r.status) {
                entry.errors += 1;
            }
            let d = entry.daily.entry(day).or_default();
            d.0 += 1;
            if !(200..300).contains(&r.status) {
                d.1 += 1;
            }
        }
        for (day,id,outcome,n) in history {
            let Some(entry)=by_route.get_mut(id) else { continue };
            let (Ok(day),Ok(n))=(u64::try_from(*day),u64::try_from(*n)) else {continue};
            if n == 0 || day < cutoff / 86_400_000 || day > now_ms / 86_400_000 { continue; }
            match outcome.as_str(){
                "ok"=>entry.ok+=n,
                "refused"=>entry.refused+=n,
                "used_up"=>entry.used_up+=n,
                "redirected"=>entry.redirected+=n,
                "failed"=>entry.failed+=n,
                _=>continue
            }
            entry.requests+=n;
            let d=entry.daily.entry(day*86_400_000).or_default();
            d.0+=n;
            if outcome!="ok"{entry.errors+=n;d.1+=n;}
        }
        let relays: Vec<Value> = by_route
            .into_iter()
            .map(|(id, agg)| {
                let (name, region, platform, enabled) =
                    route_meta.remove(&id).unwrap_or_else(|| {
                        (id.clone(), String::new(), String::new(), true)
                    });
                let active_days = agg.daily.len() as u64;
                let (tone,advice)=super::relay_history::verdict(agg.ok,agg.refused+agg.redirected+agg.failed,agg.used_up,active_days);
                let daily: Vec<Value> = agg
                    .daily
                    .into_iter()
                    .map(|(day, (req, err))| json!({ "day": day, "requests": req, "errors": err }))
                    .collect();
                json!({
                    "id": id,
                    "name": name,
                    "region": region,
                    "platform": platform,
                    "enabled": enabled,
                    "ok": agg.ok,
                    "refused": agg.refused,
                    "usedUp": agg.used_up,
                    "redirected": agg.redirected,
                    "failed": agg.failed,
                    "activeDays": active_days,
                    "tone": tone,
                    "advice": advice,
                    "requests": agg.requests,
                    "errors": agg.errors,
                    "avgMs": agg.ms_sum / agg.ms_samples.max(1),
                    "daily": daily,
                })
            })
            .collect();
        json!({ "days": days, "relays": relays })
    }

    pub fn usage_json(&self, days: u64) -> Value {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.usage_json_at(days, now_ms)
    }

    pub fn usage_json_at(&self, days: u64, now_ms: u64) -> Value {
        self.usage_json_with_settings(days, now_ms, None)
    }

    pub fn usage_json_with_settings(
        &self,
        days: u64,
        now_ms: u64,
        settings: Option<&Value>,
    ) -> Value {
        let days = days.max(1) as usize;
        let today = now_ms / 86_400_000;
        let first_day = today.saturating_sub(days.saturating_sub(1) as u64);
        let cutoff = first_day.saturating_mul(86_400_000);
        let rows = self.inner.lock().map_or_else(
            |_| Vec::new(),
            |g| g.iter().filter(|r| r.time >= cutoff).cloned().collect(),
        );
        let mut daily_map = BTreeMap::<u64, (u64, u64, u64, u64)>::new();
        type GroupEntry = (u64, u64, u64, u64, Vec<u64>);
        let mut model_map = BTreeMap::<String, GroupEntry>::new();
        let mut route_map = BTreeMap::<String, GroupEntry>::new();
        let mut key_map = BTreeMap::<String, GroupEntry>::new();
        let mut account_map = BTreeMap::<String, GroupEntry>::new();
        let mut total_req = 0u64;
        let mut total_err = 0u64;
        let mut total_in = 0u64;
        let mut total_out = 0u64;
        for r in &rows {
            let day_idx = r.time / 86_400_000;
            if day_idx < first_day || day_idx > today {
                continue;
            }
            let slot = (day_idx - first_day) as usize;
            let d = daily_map.entry(day_idx).or_default();
            d.0 += 1;
            if r.status >= 400 {
                d.1 += 1;
                total_err += 1;
            }
            d.2 += r.input_tokens;
            d.3 += r.output_tokens;
            total_req += 1;
            total_in += r.input_tokens;
            total_out += r.output_tokens;

            let bump = |map: &mut BTreeMap<String, GroupEntry>, name: &str| {
                let e = map
                    .entry(name.to_owned())
                    .or_insert_with(|| (0, 0, 0, 0, vec![0; days]));
                e.0 += 1;
                if r.status >= 400 {
                    e.1 += 1;
                }
                e.2 += r.input_tokens + r.output_tokens;
                e.3 += r.ms;
                if slot < e.4.len() {
                    e.4[slot] += 1;
                }
            };
            bump(&mut model_map, &r.model);
            bump(
                &mut route_map,
                if r.route.is_empty() { "-" } else { r.route.as_str() },
            );
            bump(&mut key_map, if r.key.is_empty() { "No key" } else { &r.key });
            if !r.account_id.is_empty() {
                bump(&mut account_map, &account_label(settings, &r.account_id));
            }
        }
        let mut busiest_day = 0u64;
        let mut busiest_requests = 0u64;
        let mut active_days = 0u64;
        let daily: Vec<Value> = (0..days)
            .map(|i| {
                let day_idx = first_day + i as u64;
                let (requests, errors, input, output) =
                    daily_map.get(&day_idx).copied().unwrap_or_default();
                if requests > 0 {
                    active_days += 1;
                }
                if requests > busiest_requests {
                    busiest_requests = requests;
                    busiest_day = day_idx * 86_400_000;
                }
                json!({
                    "day": day_idx * 86_400_000,
                    "requests": requests,
                    "errors": errors,
                    "input": input,
                    "output": output,
                })
            })
            .collect();
        let finish_group = |map: BTreeMap<String, GroupEntry>| -> Vec<Value> {
            let mut vec: Vec<_> = map.into_iter().collect();
            vec.sort_by_key(|a| std::cmp::Reverse(a.1.0));
            vec.into_iter()
                .take(10)
                .map(|(name, (requests, errors, tokens, ms_sum, spark))| {
                    json!({
                        "name": name,
                        "requests": requests,
                        "errors": errors,
                        "tokens": tokens,
                        "avgMs": ms_sum / requests.max(1),
                        "daily": spark,
                    })
                })
                .collect()
        };
        json!({
            "days": days,
            "daily": daily,
            "models": finish_group(model_map),
            "routes": finish_group(route_map),
            "keys": finish_group(key_map),
            "accounts": finish_group(account_map),
            "totals": {
                "requests": total_req,
                "errors": total_err,
                "input": total_in,
                "output": total_out,
                "activeDays": active_days,
                "busiestDay": busiest_day,
                "busiestRequests": busiest_requests,
            },
        })
    }
}

pub(crate) fn infer_relay_platform_from_url(url: &str) -> &'static str {
    let lower = url.to_ascii_lowercase();
    if lower.contains("workers.dev") {
        "cloudflare"
    } else if lower.contains("vercel.app") {
        "vercel"
    } else if lower.contains("deno.dev") {
        "deno"
    } else if lower.contains("netlify.app") {
        "netlify"
    } else if lower.contains("render.com") {
        "render"
    } else if lower.contains("fly.dev") {
        "fly"
    } else {
        ""
    }
}

#[test]
fn usage_keeps_more_than_500_records(){
 let store=MetricsStore::default();
 for i in 0..650{store.record(RequestRecord{id:i.to_string(),time:1700000000000,status:200,output_tokens:10,..Default::default()});}
 let report=store.usage_json_at(30,1700000001000);
 assert_eq!(report["totals"]["requests"],650);
 assert_eq!(report["totals"]["output"],6500);
}