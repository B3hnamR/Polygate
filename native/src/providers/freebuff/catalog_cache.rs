//! One opaque slot per worker account lifetime. No tokens or persistent handles.
use super::{
    live_catalog::{available, parse},
    trim,
};
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
};

#[derive(Default)]
struct Entry {
    catalog: Option<Arc<Value>>,
    stale_at: Option<i64>,
}
static CACHE: LazyLock<Mutex<HashMap<String, Entry>>> = LazyLock::new(Default::default);

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Command {
    Publish { body: String, now: i64 },
    Read,
    Status { now: i64 },
    Reserve { now: i64 },
    Select { requested: String, now: i64 },
    Clear,
    Remove,
}

fn select(catalog: &Value, requested: &str, now: i64) -> Option<Value> {
    let clean = trim(requested);
    let name = clean.to_lowercase();
    let hash: String = digest(&SHA256, clean.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let key = |field: &str| catalog[field].as_str().filter(|s| !s.is_empty());
    let rank = |r: &&Value| {
        let has = |field: &str| {
            r[field]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
        };
        if !clean.is_empty() {
            if r["key"] == clean || r["handle"] == clean {
                return 0;
            }
            if has("replacesKeys").any(|s| s == clean) {
                return 1;
            }
            if has("legacyDigests").any(|s| s.eq_ignore_ascii_case(&hash)) {
                return 2;
            }
            if r["displayName"]
                .as_str()
                .is_some_and(|s| s.to_lowercase() == name)
            {
                return 3;
            }
        }
        if key("recommendedKey") == r["key"].as_str() {
            return 4;
        }
        if key("fallbackKey") == r["key"].as_str() {
            return 5;
        }
        if r["access"] == "open" { 6 } else { 7 }
    };
    let row = catalog["rows"]
        .as_array()?
        .iter()
        .filter(|r| available(r, now))
        .min_by_key(rank)?;
    let mut result =
        json!({"wireModel":row["handle"],"catalogKey":row["key"],"catalogMode":true,"row":row});
    if let Some(fetch) = catalog["fetchId"].as_str() {
        result["fetchId"] = json!(fetch);
    }
    Some(result)
}

pub(super) fn run(slot: String, command: Command) -> Option<Value> {
    if slot.is_empty() || slot.len() > 128 {
        return None;
    }
    // Do expensive parsing and selection outside the process-wide lock.
    let snapshot = || {
        CACHE
            .lock()
            .ok()
            .map(|map| map.get(&slot).and_then(|e| e.catalog.clone()))
    };
    Some(match command {
        Command::Publish { body, now } => {
            let value = parse(&body, now).map(Arc::new);
            let accepted = value.is_some();
            CACHE.lock().ok()?.entry(slot.clone()).or_default().catalog = value;
            json!(accepted)
        }
        Command::Read => snapshot()?.map_or(Value::Null, |v| (*v).clone()),
        Command::Status { now } => match snapshot()? {
            None => json!("empty"),
            Some(v) if v["refreshAt"].as_f64().is_some_and(|t| t <= now as f64) => json!("due"),
            _ => json!("fresh"),
        },
        Command::Reserve { now } => {
            let mut cache = CACHE.lock().ok()?;
            let entry = cache.entry(slot.clone()).or_default();
            let ready = entry
                .stale_at
                .is_none_or(|last| now.saturating_sub(last) >= 5000);
            if ready {
                entry.stale_at = Some(now);
            }
            json!(ready)
        }
        Command::Select { requested, now } => snapshot()?
            .and_then(|c| select(&c, &requested, now))
            .unwrap_or(Value::Null),
        Command::Clear => {
            if let Some(entry) = CACHE.lock().ok()?.get_mut(&slot) {
                entry.catalog = None;
            }
            json!(true)
        }
        Command::Remove => {
            CACHE.lock().ok()?.remove(&slot);
            json!(true)
        }
    })
}
