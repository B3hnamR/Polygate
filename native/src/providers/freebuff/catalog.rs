use super::trim;
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::LazyLock;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Defaults {
    agent: String,
    default_model: String,
    fallback: Vec<String>,
    models: Vec<Value>,
    extras: Vec<Value>,
}
static DEFAULTS: LazyLock<Defaults> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../shared/providers/freebuff/catalog-defaults.json"
    ))
    .expect("Freebuff model manifest")
});

fn inventory() -> impl Iterator<Item = &'static Value> {
    DEFAULTS.models.iter().chain(&DEFAULTS.extras)
}

static LEGACY: LazyLock<Vec<(String, &'static str)>> = LazyLock::new(|| {
    inventory()
        .map(|row| {
            let id = row["id"].as_str().expect("Freebuff model ID");
            let hash = digest(&SHA256, id.as_bytes())
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            (hash, id)
        })
        .collect()
});

fn identity(row: &Value) -> Option<&str> {
    if let Some(digests) = row["legacyDigests"].as_array() {
        let keys: HashSet<_> = digests
            .iter()
            .filter_map(Value::as_str)
            .map(|d| trim(d).to_ascii_lowercase())
            .collect();
        if let Some((_, id)) = LEGACY.iter().find(|(hash, _)| keys.contains(hash)) {
            return Some(*id);
        }
    }
    row["key"].as_str()
}

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

fn reopens(row: &Value, now: i64) -> Option<i64> {
    if row["availability"] != "off_peak_only" || row["available"] != true {
        return None;
    }
    let day = now.div_euclid(DAY);
    let elapsed = now.rem_euclid(DAY);
    // Unix epoch Thursday. During 00–10 UTC Beijing is on the same calendar day.
    let weekday = (day + 4).rem_euclid(7);
    (elapsed < 10 * HOUR && (1..=5).contains(&weekday)).then(|| now - elapsed + 10 * HOUR)
}

pub(super) fn resolve(requested: &str, chain: &[String], now: i64) -> String {
    let id = trim(requested);
    let find = |id: &str| inventory().find(|m| m["id"] == id);
    let ready =
        |id: &str| find(id).is_some_and(|m| m["available"] == true && reopens(m, now).is_none());
    if ready(id) {
        return id.to_owned();
    }
    if let Some(fb) = find(id)
        .and_then(|m| m["fallback"].as_str())
        .filter(|fb| ready(fb))
    {
        return fb.to_owned();
    }
    let chain = if chain.is_empty() {
        DEFAULTS.fallback.as_slice()
    } else {
        chain
    };
    if let Some(m) = chain.iter().find(|m| ready(m)) {
        return m.clone();
    }
    if ready(&DEFAULTS.default_model) || id.is_empty() {
        DEFAULTS.default_model.clone()
    } else {
        id.to_owned()
    }
}

fn live(row: &Value, id: &str, prices: &Value) -> Option<Value> {
    let key = row["key"].as_str()?;
    let open = row["access"] != "locked";
    let effort = &row["reasoningEffort"];
    let efforts = if row["efforts"].as_array().is_some_and(|v| !v.is_empty()) {
        row["efforts"].clone()
    } else if effort.as_str().is_some_and(|v| !v.is_empty()) {
        json!([effort])
    } else {
        Value::Null
    };
    let mut meta = json!({
        "id":id,"displayName":row["displayName"],"agent":DEFAULTS.agent,
        "premium":row["premium"],"multimodal":row["multimodal"],"available":open,
        "availability":"always","efforts":efforts,"fallback":null,
        "contextWindow":row["contextWindow"].as_u64().filter(|n|*n>0).unwrap_or(128000),
        "availableNow":open,"availableAt":null,"source":"live","catalogKey":key,
        "access":row["access"],"priceFreebucks":prices.get(key).filter(|v|!v.is_null()).unwrap_or(&prices[id]),
        "badges":row["badges"]
    });
    if let Some(value) = row["defaultEffort"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| effort.as_str())
    {
        meta["defaultEffort"] = json!(value);
    }
    Some(meta)
}

pub(super) fn list(now: i64, rows: &[Value], prices: &Value) -> Option<Vec<Value>> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for row in rows {
        let id = identity(row)?;
        if seen.insert(id) {
            result.push(live(row, id, prices)?)
        }
    }
    for model in inventory() {
        let id = model["id"].as_str()?;
        if !seen.insert(id) {
            continue;
        }
        let mut meta = model.clone();
        let at = reopens(model, now);
        meta["availableNow"] = json!(model["available"] == true && at.is_none());
        meta["availableAt"] = json!(at);
        meta["source"] = json!("compiled");
        if !meta["displayName"].as_str().is_some_and(|s| !s.is_empty()) {
            meta["displayName"] = json!(id)
        }
        if meta["contextWindow"].as_u64().unwrap_or(0) == 0 {
            meta["contextWindow"] = json!(128000)
        }
        if prices[id].is_number() {
            meta["priceFreebucks"] = prices[id].clone()
        }
        result.push(meta)
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn freebuff_inventory_efforts_availability_and_fallback_order() {
        assert_eq!(DEFAULTS.models.len(), 20);
        let wed = 1792558800000_i64;
        let off_peak = json!({"availability":"off_peak_only","available":true});
        assert_eq!(reopens(&off_peak, wed), Some(wed + 5 * HOUR));
        for time in [wed + 5 * HOUR, wed + 3 * DAY, wed + 2 * DAY + 13 * HOUR] {
            assert_eq!(reopens(&off_peak, time), None);
        }
        let paused = "google/gemini-3.8-flash";
        let live = "deepseek/deepseek-v4-flash";
        assert_eq!(resolve(paused, &[], wed), "google/gemini-3.1-flash-lite");
        assert_eq!(
            resolve("unknown/model", &[paused.into(), live.into()], wed),
            live
        );
        let rows = list(wed, &[], &json!({})).unwrap();
        let find = |id: &str| rows.iter().find(|m| m["id"] == id).unwrap();
        assert_eq!(find(paused)["availableNow"], false);
        assert_eq!(
            find("z-ai/glm-5.3-flash")["efforts"],
            json!(["low", "high", "max"])
        );
        assert_eq!(find("z-ai/glm-5.3-flash")["availableNow"], true);
        for id in ["upstage/solar-pro4", "mimo/mimo-v2.5"] {
            assert!(find(id)["efforts"].is_null());
        }
    }

    #[test]
    fn weekday_boundaries() {
        let row = json!({"availability":"off_peak_only","available":true});
        assert_eq!(reopens(&row, 0), Some(10 * HOUR));
        assert_eq!(reopens(&row, 10 * HOUR - 1), Some(10 * HOUR));
        assert_eq!(reopens(&row, 10 * HOUR), None);
        assert_eq!(reopens(&row, 2 * DAY), None);
        assert_eq!(reopens(&row, 3 * DAY), None);
        assert_eq!(reopens(&row, 4 * DAY), Some(4 * DAY + 10 * HOUR));
    }
}
