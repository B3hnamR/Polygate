//! Thread-safe in-memory request metrics & privacy-preserving activity ledger
//! for Bun-free native mode (never stores prompts or credentials).
//! Feeds `/admin/state`, `/admin/metrics`, `/admin/usage`, and `/admin/request`.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

const MAX_ROWS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestRecord {
    pub id: String,
    pub time: u64,
    pub model: String,
    pub provider: String,
    pub protocol: String,
    #[serde(default)]
    pub key: String,
    pub route: String,
    pub status: u16,
    pub ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub error: String,
    pub has_detail: bool,
}

#[derive(Clone, Default)]
pub struct MetricsStore {
    inner: Arc<Mutex<VecDeque<RequestRecord>>>,
}

fn percentile(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = (sorted.len().saturating_sub(1) * pct) / 100;
    sorted[idx]
}

impl MetricsStore {
    pub fn record(&self, mut row: RequestRecord) {
        row.error = row.error.chars().take(300).collect();
        if let Ok(mut g) = self.inner.lock() {
            if g.len() >= MAX_ROWS {
                g.pop_front();
            }
            g.push_back(row);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.clear();
        }
    }

    pub fn prometheus_text(
        &self,
        now_ms: u64,
        uptime_secs: u64,
        ready: bool,
        models_ready: usize,
        routes_up: usize,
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
                "polygate_queue{{state=\"active\"}} 0\n",
                "polygate_queue{{state=\"waiting\"}} 0\n",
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
            uptime_secs = uptime_secs,
            ready_num = u8::from(ready),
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
        let hours = range_hours.clamp(1, 24);
        let window_ms = hours * 3_600_000u64;
        let cutoff = now_ms.saturating_sub(window_ms);
        let rows: Vec<RequestRecord> = self.inner.lock().map_or_else(
            |_| Vec::new(),
            |g| g.iter().filter(|r| r.time >= cutoff).cloned().collect(),
        );
        let total = rows.len() as u64;
        let errors = rows.iter().filter(|r| r.status >= 400).count() as u64;
        let ok = total.saturating_sub(errors);
        let success_rate = if total > 0 {
            Some(((ok as f64 / total as f64) * 1000.0).round() / 10.0)
        } else {
            None
        };
        let input_tokens: u64 = rows.iter().map(|r| r.input_tokens).sum();
        let output_tokens: u64 = rows.iter().map(|r| r.output_tokens).sum();
        let mut latencies: Vec<u64> = rows.iter().map(|r| r.ms).collect();
        latencies.sort_unstable();
        let avg_ms = latencies
            .iter()
            .sum::<u64>()
            .checked_div(total)
            .unwrap_or(0);
        let total_secs = (latencies.iter().sum::<u64>() as f64 / 1000.0).max(0.001);
        let tps = if output_tokens > 0 {
            (output_tokens as f64 / total_secs).round() as u64
        } else {
            0
        };
        let mut hourly_map = BTreeMap::<u64, (u64, u64, u64)>::new();
        let mut model_map = BTreeMap::<String, (u64, u64, u64, u64)>::new();
        let mut route_map = BTreeMap::<String, (u64, u64, u64)>::new();
        let mut provider_map = BTreeMap::<String, (u64, u64, u64, u64)>::new();
        let mut status_map = BTreeMap::<u16, u64>::new();
        let mut key_map = BTreeMap::<String, (u64, u64, u64)>::new();
        let mut failure_map = BTreeMap::<(u16, String), (u64, u64, String)>::new();
        for r in &rows {
            let bucket = (r.time / 3_600_000) * 3_600_000;
            let h = hourly_map.entry(bucket).or_default();
            h.0 += 1;
            if r.status >= 400 {
                h.1 += 1;
            }
            h.2 += r.input_tokens + r.output_tokens;

            let m = model_map.entry(r.model.clone()).or_default();
            m.0 += 1;
            if r.status >= 400 {
                m.1 += 1;
            }
            m.2 += r.input_tokens + r.output_tokens;
            m.3 += r.ms;

            let rt = route_map.entry(r.route.clone()).or_default();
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

            *status_map.entry(r.status).or_insert(0) += 1;
            if !r.key.is_empty() {
                let k = key_map.entry(r.key.clone()).or_default();
                k.0 += 1;
                if r.status >= 400 {
                    k.1 += 1;
                }
                k.2 += r.input_tokens + r.output_tokens;
            }

            if r.status >= 400 {
                let f = failure_map.entry((r.status, r.error.clone())).or_insert((
                    0,
                    0,
                    r.model.clone(),
                ));
                f.0 += 1;
                if r.time >= f.1 {
                    f.1 = r.time;
                    f.2 = r.model.clone();
                }
            }
        }
        let hourly: Vec<Value> = hourly_map
            .into_iter()
            .map(|(hour, (requests, errors, tokens))| {
                json!({ "hour": hour, "requests": requests, "errors": errors, "tokens": tokens })
            })
            .collect();
        let by_model: Vec<Value> = model_map
            .into_iter()
            .map(|(model, (requests, errors, tokens, ms_sum))| {
                json!({ "model": model, "requests": requests, "errors": errors, "tokens": tokens, "avgMs": ms_sum / requests.max(1) })
            })
            .collect();
        let by_route: Vec<Value> = route_map
            .into_iter()
            .map(|(route, (requests, errors, ms_sum))| {
                json!({ "route": route, "requests": requests, "errors": errors, "avgMs": ms_sum / requests.max(1) })
            })
            .collect();
        let by_provider: Vec<Value> = provider_map
            .into_iter()
            .map(|(provider, (requests, errors, tokens, ms_sum))| {
                json!({ "provider": provider, "requests": requests, "errors": errors, "tokens": tokens, "avgMs": ms_sum / requests.max(1) })
            })
            .collect();
        let by_status: Vec<Value> = status_map
            .into_iter()
            .map(|(status, count)| json!({ "status": status, "count": count }))
            .collect();
        let by_key: Vec<Value> = key_map
            .into_iter()
            .map(|(key, (requests, errors, tokens))| {
                json!({ "key": key, "name": key, "requests": requests, "errors": errors, "tokens": tokens })
            })
            .collect();
        let failures: Vec<Value> = failure_map
            .into_iter()
            .map(|((status, message), (count, last_at, model))| {
                json!({ "status": status, "message": message, "count": count, "lastAt": last_at, "model": model })
            })
            .collect();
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
            "byLink": [],
            "byKey": by_key,
            "byAccount": [],
            "previousRequests": 0,
            "failures": failures,
            "keys": [],
            "performance": [],
            "providerHistory": [],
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
        let days = days.clamp(1, 90);
        let cutoff = now_ms.saturating_sub(days * 86_400_000);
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
                        .unwrap_or("")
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
        for r in &rows {
            if r.route.is_empty() || r.route == "direct" {
                continue;
            }
            let day = (r.time / 86_400_000) * 86_400_000;
            let entry = by_route.entry(r.route.clone()).or_default();
            entry.requests += 1;
            entry.ms_sum += r.ms;
            match r.status {
                200..=299 => entry.ok += 1,
                300..=399 => entry.redirected += 1,
                401 | 403 => entry.refused += 1,
                429 => entry.used_up += 1,
                _ => entry.failed += 1,
            }
            if r.status >= 400 || r.status == 0 {
                entry.errors += 1;
            }
            let d = entry.daily.entry(day).or_default();
            d.0 += 1;
            if r.status >= 400 || r.status == 0 {
                d.1 += 1;
            }
        }
        let relays: Vec<Value> = by_route
            .into_iter()
            .map(|(id, agg)| {
                let (name, region, platform, enabled) =
                    route_meta.remove(&id).unwrap_or_else(|| {
                        (id.clone(), String::new(), String::new(), true)
                    });
                let active_days = agg.daily.len() as u64;
                let (tone, advice) = if agg.requests == 0 {
                    ("neutral", "No traffic in this window")
                } else if agg.ok == 0 && (agg.failed > 0 || agg.refused > 0 || agg.redirected > 0) {
                    (
                        "bad",
                        "Has not worked in this window — consider removing and deploying another region",
                    )
                } else if agg.ok > 0
                    && (agg.failed + agg.refused + agg.redirected) * 2 >= agg.requests
                {
                    ("warn", "Mixed results lately")
                } else {
                    ("good", "Working normally")
                };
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
                    "avgMs": agg.ms_sum / agg.requests.max(1),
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
        let cutoff = now_ms.saturating_sub(days.max(1).saturating_mul(86_400_000));
        let rows = self.inner.lock().map_or_else(
            |_| Vec::new(),
            |g| g.iter().filter(|r| r.time >= cutoff).cloned().collect(),
        );
        let mut daily_map = BTreeMap::<u64, (u64, u64, u64, u64)>::new();
        let mut model_map = BTreeMap::<String, (u64, u64, u64, u64)>::new();
        let mut route_map = BTreeMap::<String, (u64, u64, u64, u64)>::new();
        let mut total_req = 0u64;
        let mut total_err = 0u64;
        let mut total_in = 0u64;
        let mut total_out = 0u64;
        for r in &rows {
            let day = (r.time / 86_400_000) * 86_400_000;
            let d = daily_map.entry(day).or_default();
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

            let m = model_map.entry(r.model.clone()).or_default();
            m.0 += 1;
            if r.status >= 400 {
                m.1 += 1;
            }
            m.2 += r.input_tokens + r.output_tokens;
            m.3 += r.ms;

            let rt = route_map.entry(r.route.clone()).or_default();
            rt.0 += 1;
            if r.status >= 400 {
                rt.1 += 1;
            }
            rt.2 += r.input_tokens + r.output_tokens;
            rt.3 += r.ms;
        }
        let mut busiest_day = 0u64;
        let mut busiest_requests = 0u64;
        let daily: Vec<Value> = daily_map
            .into_iter()
            .map(|(day, (requests, errors, input, output))| {
                if requests > busiest_requests {
                    busiest_requests = requests;
                    busiest_day = day;
                }
                json!({ "day": day, "requests": requests, "errors": errors, "input": input, "output": output })
            })
            .collect();
        let active_days = daily.len() as u64;
        let models: Vec<Value> = model_map
            .into_iter()
            .map(|(name, (requests, errors, tokens, ms_sum))| {
                json!({ "name": name, "requests": requests, "errors": errors, "tokens": tokens, "avgMs": ms_sum / requests.max(1), "daily": [requests] })
            })
            .collect();
        let routes: Vec<Value> = route_map
            .into_iter()
            .map(|(name, (requests, errors, tokens, ms_sum))| {
                json!({ "name": name, "requests": requests, "errors": errors, "tokens": tokens, "avgMs": ms_sum / requests.max(1), "daily": [requests] })
            })
            .collect();
        json!({
            "days": days,
            "daily": daily,
            "models": models,
            "routes": routes,
            "keys": [],
            "accounts": [],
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_percentiles_hourly_buckets_usage_and_privacy_safe_lookup() {
        let store = MetricsStore::default();
        store.record(RequestRecord {
            id: "r1".into(),
            time: 1_700_000_000_000,
            model: "kilo/free-1".into(),
            provider: "kilo".into(),
            protocol: "openai".into(),
            key: "dev-key".into(),
            route: "direct".into(),
            status: 200,
            ms: 120,
            input_tokens: 10,
            output_tokens: 20,
            error: String::new(),
            has_detail: true,
        });
        store.record(RequestRecord {
            id: "r2".into(),
            time: 1_700_000_005_000,
            model: "kilo/free-1".into(),
            provider: "kilo".into(),
            protocol: "openai".into(),
            key: "dev-key".into(),
            route: "direct".into(),
            status: 502,
            ms: 300,
            input_tokens: 5,
            output_tokens: 0,
            error: "upstream 502".into(),
            has_detail: true,
        });
        let m = store.metrics_json(1_700_000_010_000, 10, json!({}), 0);
        assert_eq!(m["requests"], 2);
        assert_eq!(m["errors"], 1);
        assert_eq!(m["successRate"], 50.0);
        assert_eq!(m["byModel"].as_array().unwrap().len(), 1);
        assert_eq!(m["byStatus"].as_array().unwrap().len(), 2);
        assert_eq!(m["byKey"].as_array().unwrap().len(), 1);
        assert_eq!(m["failures"].as_array().unwrap().len(), 1);
        let u = store.usage_json_at(30, 1_700_000_010_000);
        assert_eq!(u["totals"]["requests"], 2);
        assert_eq!(u["totals"]["errors"], 1);
        assert_eq!(store.find("r2").unwrap().status, 502);
        store.record(RequestRecord {
            id: "rel1".into(),
            time: 1_700_000_005_000,
            model: "m1".into(),
            provider: "opencode".into(),
            protocol: "openai".into(),
            key: "dev-key".into(),
            route: "cf-eu".into(),
            status: 200,
            ms: 120,
            input_tokens: 1,
            output_tokens: 1,
            error: String::new(),
            has_detail: false,
        });
        store.record(RequestRecord {
            id: "rel2".into(),
            time: 1_700_000_006_000,
            model: "m1".into(),
            provider: "opencode".into(),
            protocol: "openai".into(),
            key: "dev-key".into(),
            route: "cf-eu".into(),
            status: 429,
            ms: 90,
            input_tokens: 1,
            output_tokens: 0,
            error: "rate".into(),
            has_detail: false,
        });
        let settings = json!({
            "routes": [
                {
                    "id": "cf-eu",
                    "name": "EU Relay",
                    "kind": "relay",
                    "url": "https://eu-relay.example.workers.dev",
                    "enabled": true,
                    "deployed": { "region": "fra", "platform": "cloudflare" }
                }
            ]
        });
        let rep = store.relay_report_with_settings(30, 1_700_000_010_000, Some(&settings));
        assert_eq!(rep["days"], 30);
        let r0 = &rep["relays"][0];
        assert_eq!(r0["id"], "cf-eu");
        assert_eq!(r0["name"], "EU Relay");
        assert_eq!(r0["region"], "fra");
        assert_eq!(r0["platform"], "cloudflare");
        assert_eq!(r0["enabled"], true);
        assert_eq!(r0["ok"], 1);
        assert_eq!(r0["usedUp"], 1);
        assert_eq!(r0["refused"], 0);
        assert_eq!(r0["redirected"], 0);
        assert_eq!(r0["failed"], 0);
        assert_eq!(r0["activeDays"], 1);
        assert_eq!(r0["tone"], "good");
        assert!(r0["advice"].as_str().is_some_and(|s| !s.is_empty()));
        store.clear();
        assert_eq!(store.recent_logs(10).len(), 0);
    }
}
