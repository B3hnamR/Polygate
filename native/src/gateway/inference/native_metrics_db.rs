//! SQLite persistence helpers for `MetricsStore` (`activity.sqlite`).
//! Reuses the existing `requests` and `usage_*` schema from `storage/schema/`.
use super::native_metrics::RequestRecord;
use serde_json::Value;
use sqlx::{
    Row, SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use std::path::{Path, PathBuf};
use std::time::Duration;

const BASE_SQL: &str = include_str!("../../storage/schema/base.sql");
const ROLLUPS_SQL: &str = include_str!("../../storage/schema/rollups.sql");

async fn connect(path: &Path) -> sqlx::Result<SqlitePool> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await?;
    sqlx::raw_sql(BASE_SQL).execute(&pool).await?;
    let cols: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('requests')")
        .fetch_all(&pool)
        .await?;
    for (name, alter) in [
        ("detail", "ALTER TABLE requests ADD COLUMN detail TEXT"),
        ("session", "ALTER TABLE requests ADD COLUMN session TEXT"),
        (
            "accountId",
            "ALTER TABLE requests ADD COLUMN accountId TEXT",
        ),
        (
            "fault",
            "ALTER TABLE requests ADD COLUMN fault INTEGER NOT NULL DEFAULT 0",
        ),
    ] {
        if !cols.iter().any(|c| c.eq_ignore_ascii_case(name)) {
            let _ = sqlx::query(alter).execute(&pool).await;
        }
    }
    sqlx::raw_sql(ROLLUPS_SQL).execute(&pool).await?;
    Ok(pool)
}

pub async fn penalties(path: &Path, now: u64) -> sqlx::Result<std::collections::HashMap<String,i64>> {
    let pool = connect(path).await?;
    let rows = sqlx::query_as::<_, (String,i64,i64)>(
        "SELECT model, COUNT(*), SUM(fault) FROM requests WHERE time > ? AND (fault=1 OR status<400) GROUP BY model HAVING COUNT(*)>=5"
    ).bind(now.saturating_sub(7*86_400_000) as i64).fetch_all(&pool).await?;
    Ok(rows.into_iter().map(|(model,n,errors)| {
        (model, if errors*5 >= n*4 {8} else if errors*2 >= n {4} else {0})
    }).collect())
}

#[cfg(test)]
pub async fn load_recent(path: PathBuf, limit: usize) -> Vec<RequestRecord> {
    load_rows(path,limit,0).await
}
pub async fn load_window(path:PathBuf,cutoff:u64)->Vec<RequestRecord>{
    load_rows(path,i64::MAX as usize,cutoff).await
}
async fn load_rows(path:PathBuf,limit:usize,cutoff:u64)->Vec<RequestRecord>{
    if !path.is_file() {
        return Vec::new();
    }
    let Ok(pool) = connect(&path).await else {
        return Vec::new();
    };
    let rows = sqlx::query(
        "SELECT id, time, model, provider, protocol, route, status, ms, input, output, error, keyId, accountId, detail \
         FROM (SELECT * FROM requests WHERE time>=? ORDER BY time DESC LIMIT ?) ORDER BY time ASC",
    )
    .bind(cutoff as i64)
    .bind(limit as i64)
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    pool.close().await;
    rows.into_iter()
        .filter_map(|r| {
            let detail_raw: Option<String> = r.try_get("detail").ok().flatten();
            let detail: Option<Value> =
                detail_raw.and_then(|s| serde_json::from_str::<Value>(&s).ok());
            Some(RequestRecord {
                id: r.try_get("id").ok()?,
                time: r.try_get::<i64, _>("time").unwrap_or(0).max(0) as u64,
                model: r.try_get::<Option<String>, _>("model").ok().flatten().unwrap_or_default(),
                provider: r.try_get::<Option<String>, _>("provider").ok().flatten().unwrap_or_default(),
                protocol: r.try_get::<Option<String>, _>("protocol").ok().flatten().unwrap_or_default(),
                key: r.try_get::<Option<String>, _>("keyId").ok().flatten().unwrap_or_default(),
                account_id: r.try_get::<Option<String>, _>("accountId").ok().flatten().unwrap_or_default(),
                route: r.try_get::<Option<String>, _>("route").ok().flatten().unwrap_or_default(),
                status: r.try_get::<i64, _>("status").unwrap_or(0).clamp(0, 65535) as u16,
                ms: r.try_get::<i64, _>("ms").unwrap_or(0).max(0) as u64,
                input_tokens: r.try_get::<i64, _>("input").unwrap_or(0).max(0) as u64,
                output_tokens: r.try_get::<i64, _>("output").unwrap_or(0).max(0) as u64,
                error: r.try_get::<Option<String>, _>("error").ok().flatten().unwrap_or_default(),
                has_detail: detail.is_some(),
                detail,
            })
        })
        .collect()
}

pub async fn persist_record(path: PathBuf, rec: RequestRecord) {
    let Ok(pool) = connect(&path).await else {
        return;
    };
    let time = rec.time as i64;
    let day = time.div_euclid(86_400_000);
    let hour = time.div_euclid(3_600_000);
    let failed = i64::from(rec.status >= 400);
    let fault = i64::from(rec.status >= 500 || rec.status == 0);
    let detail_text = rec
        .detail
        .as_ref()
        .and_then(|d| serde_json::to_string(d).ok());
    let account_opt = (!rec.account_id.is_empty()).then_some(rec.account_id.as_str());
    let _ = sqlx::query(
        "INSERT OR REPLACE INTO requests (id, time, model, provider, protocol, route, status, ms, input, output, error, keyId, fault, detail, accountId) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&rec.id)
    .bind(time)
    .bind(&rec.model)
    .bind(&rec.provider)
    .bind(&rec.protocol)
    .bind(&rec.route)
    .bind(rec.status as i64)
    .bind(rec.ms as i64)
    .bind(rec.input_tokens as i64)
    .bind(rec.output_tokens as i64)
    .bind(&rec.error)
    .bind(&rec.key)
    .bind(fault)
    .bind(detail_text.as_deref())
    .bind(account_opt)
    .execute(&pool)
    .await;

    let _ = sqlx::query(
        "INSERT INTO usage_daily (day, model, route, requests, errors, input, output, ms) \
         VALUES (?, ?, ?, 1, ?, ?, ?, ?) \
         ON CONFLICT(day, model, route) DO UPDATE SET \
         requests = requests + 1, errors = errors + excluded.errors, \
         input = input + excluded.input, output = output + excluded.output, ms = ms + excluded.ms",
    )
    .bind(day)
    .bind(&rec.model)
    .bind(&rec.route)
    .bind(failed)
    .bind(rec.input_tokens as i64)
    .bind(rec.output_tokens as i64)
    .bind(rec.ms as i64)
    .execute(&pool)
    .await;

    let _ = sqlx::query(
        "INSERT INTO usage_hourly (hour, requests, errors, input, output, ms) \
         VALUES (?, 1, ?, ?, ?, ?) \
         ON CONFLICT(hour) DO UPDATE SET \
         requests = requests + 1, errors = errors + excluded.errors, \
         input = input + excluded.input, output = output + excluded.output, ms = ms + excluded.ms",
    )
    .bind(hour)
    .bind(failed)
    .bind(rec.input_tokens as i64)
    .bind(rec.output_tokens as i64)
    .bind(rec.ms as i64)
    .execute(&pool)
    .await;

    if !rec.key.is_empty() {
        let _ = sqlx::query(
            "INSERT INTO usage_keys_daily (day, key, requests, errors, input, output, ms) \
             VALUES (?, ?, 1, ?, ?, ?, ?) \
             ON CONFLICT(day, key) DO UPDATE SET \
             requests = requests + 1, errors = errors + excluded.errors, \
             input = input + excluded.input, output = output + excluded.output, ms = ms + excluded.ms",
        )
        .bind(day)
        .bind(&rec.key)
        .bind(failed)
        .bind(rec.input_tokens as i64)
        .bind(rec.output_tokens as i64)
        .bind(rec.ms as i64)
        .execute(&pool)
        .await;
    }

    if let Some(acct) = account_opt {
        let _ = sqlx::query(
            "INSERT INTO usage_accounts_daily (day, account, requests, errors, input, output, ms) \
             VALUES (?, ?, 1, ?, ?, ?, ?) \
             ON CONFLICT(day, account) DO UPDATE SET \
             requests = requests + 1, errors = errors + excluded.errors, \
             input = input + excluded.input, output = output + excluded.output, ms = ms + excluded.ms",
        )
        .bind(day)
        .bind(acct)
        .bind(failed)
        .bind(rec.input_tokens as i64)
        .bind(rec.output_tokens as i64)
        .bind(rec.ms as i64)
        .execute(&pool)
        .await;
    }
    pool.close().await;
}

pub async fn clear_requests(path: PathBuf) {
    if !path.is_file() {
        return;
    }
    if let Ok(pool) = connect(&path).await {
        let _ = sqlx::query("DELETE FROM requests").execute(&pool).await;
        pool.close().await;
    }
}

pub(crate) fn normalize_failure_key(status: u16, msg: &str) -> String {
    let mut out = String::with_capacity(msg.len() + 8);
    out.push_str(&status.to_string());
    out.push(':');
    let mut in_digits = false;
    for ch in msg.chars() {
        if ch.is_ascii_digit() {
            if !in_digits {
                out.push('#');
                in_digits = true;
            }
        } else {
            in_digits = false;
            out.push(ch);
        }
    }
    out
}

pub(crate) fn account_label(settings: Option<&Value>, id: &str) -> String {
    if id.is_empty() {
        return "-".to_owned();
    }
    if let Some(s) = settings {
        for (ptr, id_key, name_keys) in [
            ("/zai/accounts", "id", &["email", "name"][..]),
            ("/deepai/accounts", "id", &["name", "email"][..]),
            ("/freebuff/accounts", "id", &["email", "name"][..]),
            ("/qwenwork/accounts", "uid", &["remark", "name"][..]),
            ("/workbuddy/accounts", "uid", &["remark", "name"][..]),
        ] {
            if let Some(arr) = s.pointer(ptr).and_then(Value::as_array)
                && let Some(a) = arr
                    .iter()
                    .find(|x| x.get(id_key).and_then(Value::as_str) == Some(id))
            {
                for nk in name_keys {
                    if let Some(name) = a.get(*nk).and_then(Value::as_str).filter(|v| !v.is_empty())
                    {
                        return name.to_owned();
                    }
                }
            }
        }
    }
    format!("Account {}", id.chars().take(8).collect::<String>())
}

pub(crate) fn build_performance(all_rows: &[RequestRecord], now_ms: u64) -> Vec<Value> {
    use std::collections::BTreeMap;
    let end_min = now_ms / 60_000;
    let start_min = end_min.saturating_sub(29);
    let mut perf_map = BTreeMap::<u64, (u64, u64, u64, u64)>::new();
    for r in all_rows {
        if !(200..=299).contains(&r.status) {
            continue;
        }
        let slot = r.time / 60_000;
        if slot < start_min || slot > end_min {
            continue;
        }
        let p = perf_map.entry(slot).or_default();
        p.0 += 1;
        p.1 += r.ms;
        if r.output_tokens > 0 && r.ms > 0 {
            p.2 += r.output_tokens;
            p.3 += r.ms;
        }
    }
    (0..30u64)
        .map(|i| {
            let slot = start_min + i;
            if let Some(&(n, lat_sum, tok, dur)) = perf_map.get(&slot) {
                let speed =
                    (dur > 0).then(|| ((tok as f64 * 10_000.0) / dur as f64).round() / 10.0);
                serde_json::json!({
                    "time": slot * 60_000,
                    "requests": n,
                    "latency": (lat_sum as f64 / n.max(1) as f64).round() as u64,
                    "speed": speed,
                })
            } else {
                serde_json::json!({
                    "time": slot * 60_000,
                    "requests": 0,
                    "latency": Value::Null,
                    "speed": Value::Null,
                })
            }
        })
        .collect()
}

pub(crate) fn build_provider_history(all_rows: &[RequestRecord], now_ms: u64) -> Vec<Value> {
    use std::collections::BTreeMap;
    let end_min = now_ms / 60_000;
    let hist_start_min = end_min.saturating_sub(1439);
    let mut prov_min: BTreeMap<(String, u64), bool> = BTreeMap::new();
    for r in all_rows {
        if r.provider.is_empty() || r.status == 499 {
            continue;
        }
        let min = r.time / 60_000;
        if min < hist_start_min || min > end_min {
            continue;
        }
        let is_up = (200..=299).contains(&r.status);
        let is_fault = r.status >= 500 || r.status == 0;
        if is_up || is_fault {
            let e = prov_min.entry((r.provider.clone(), min)).or_insert(false);
            if is_up {
                *e = true;
            }
        }
    }
    let mut prov_hist: BTreeMap<String, Vec<(u64, u64)>> = BTreeMap::new();
    for ((prov, min), up) in prov_min {
        let slot = ((min.saturating_sub(hist_start_min)) / 60).min(23) as usize;
        let hrs = prov_hist.entry(prov).or_insert_with(|| vec![(0, 0); 24]);
        hrs[slot].0 += 1;
        if up {
            hrs[slot].1 += 1;
        }
    }
    prov_hist
        .into_iter()
        .map(|(provider, hrs)| {
            let observed: u64 = hrs.iter().map(|x| x.0).sum();
            let healthy: u64 = hrs.iter().map(|x| x.1).sum();
            let hours_json: Vec<Value> = hrs
                .into_iter()
                .enumerate()
                .map(|(i, (obs, ok_c))| {
                    serde_json::json!({
                        "time": (hist_start_min + 60 * i as u64) * 60_000,
                        "observed": obs,
                        "healthy": ok_c,
                    })
                })
                .collect();
            serde_json::json!({
                "provider": provider,
                "observed": observed,
                "healthy": healthy,
                "hours": hours_json,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn persists_and_hydrates_requests_with_detail_and_account_id() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("activity.sqlite");
        let rec = RequestRecord {
            id: "req-1".into(),
            time: 1_700_000_000_000,
            model: "zai/GLM-5.4".into(),
            provider: "zai".into(),
            protocol: "openai".into(),
            key: "k1".into(),
            account_id: "acct-1".into(),
            route: "direct".into(),
            status: 200,
            ms: 250,
            input_tokens: 12,
            output_tokens: 34,
            error: String::new(),
            has_detail: true,
            detail: Some(serde_json::json!({ "clientShape": { "stream": false } })),
        };
        persist_record(db_path.clone(), rec).await;
        let loaded = load_recent(db_path.clone(), 10).await;
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "req-1");
        assert_eq!(loaded[0].account_id, "acct-1");
        for i in 0..4 {
            let mut r = loaded[0].clone();
            r.id = format!("failed-{i}");
            r.status = 503;
            persist_record(db_path.clone(),r).await;
        }
        let now = loaded[0].time+1;
        assert_eq!(penalties(&db_path,now).await.unwrap()["zai/GLM-5.4"],8);
        assert!(penalties(&db_path,now+7*86_400_000).await.unwrap().is_empty());
        assert_eq!(
            loaded[0].detail.as_ref().unwrap()["clientShape"]["stream"],
            false
        );
        clear_requests(db_path).await;
        assert!(load_recent(dir.path().join("activity.sqlite"), 10).await.is_empty());
    }

    #[test]
    fn computes_percentiles_hourly_buckets_usage_and_privacy_safe_lookup() {
        use super::super::native_metrics::MetricsStore;
        use serde_json::json;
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
            has_detail: true,
            ..Default::default()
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
            error: "upstream 502".into(),
            has_detail: true,
            ..Default::default()
        });
        store.record(RequestRecord {
            id: "r499".into(),
            time: 1_700_000_006_000,
            model: "kilo/free-1".into(),
            provider: "kilo".into(),
            protocol: "openai".into(),
            key: "dev-key".into(),
            route: "direct".into(),
            status: 499,
            ms: 100,
            error: "cancelled".into(),
            ..Default::default()
        });
        let m = store.metrics_json(1_700_000_010_000, 10, json!({}), 0);
        assert_eq!(m["requests"], 3);
        assert_eq!(m["errors"], 2);
        assert_eq!(m["byModel"].as_array().unwrap().len(), 1);
        assert_eq!(m["byStatus"].as_array().unwrap().len(), 3);
        assert!(m["byStatus"][0]["requests"].is_number());
        assert_eq!(m["byKey"].as_array().unwrap().len(), 1);
        assert_eq!(m["byLink"].as_array().unwrap().len(), 1);
        assert_eq!(m["failures"].as_array().unwrap().len(), 1);
        assert_eq!(m["performance"].as_array().unwrap().len(), 30);
        let u = store.usage_json_at(7, 1_700_000_010_000);
        assert_eq!(u["daily"].as_array().unwrap().len(), 7);
        assert_eq!(u["models"][0]["daily"].as_array().unwrap().len(), 7);
        assert_eq!(u["totals"]["requests"], 3);
        assert_eq!(u["totals"]["errors"], 2);
        assert_eq!(u["totals"]["activeDays"], 1);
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
            ..Default::default()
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
            error: "rate".into(),
            ..Default::default()
        });
        let settings = json!({
            "routes": [{
                "id": "cf-eu",
                "name": "EU Relay",
                "kind": "relay",
                "url": "https://eu-relay.example.workers.dev",
                "enabled": true,
                "deployed": { "region": "fra", "platform": "cloudflare" }
            }]
        });
        let rep = store.relay_report_with_settings(30, 1_700_000_010_000, Some(&settings));
        assert_eq!(rep["days"], 30);
        let r0 = &rep["relays"][0];
        assert_eq!(r0["id"], "cf-eu");
        assert_eq!(r0["platform"], "cloudflare");
        assert_eq!(r0["ok"], 1);
        assert_eq!(r0["usedUp"], 1);
        assert_eq!(r0["activeDays"], 1);
        assert_eq!(r0["tone"], "good");
        store.clear();
        assert_eq!(store.recent_logs(10).len(), 0);
    }
}
