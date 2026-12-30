//! Source checkouts can check stable release metadata. They never install a binary.
use serde_json::{Value, json};
use std::time::Duration;
const RELEASES: &str = "https://github.com/B3hnamR/Polygate/releases";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
fn numbers(s: &str) -> Option<[u64; 3]> {
    let mut parts = s.split('.');
    let mut n = [0; 3];
    for v in &mut n {
        let part = parts.next()?;
        if !part.bytes().all(|c| c.is_ascii_digit()) || part.len() > 1 && part.starts_with('0') {
            return None;
        }
        *v = part.parse().ok()?;
    }
    parts.next().is_none().then_some(n)
}
fn report(data: &Value, now: u64) -> Value {
    let latest = data["tag_name"]
        .as_str()
        .and_then(|v| v.strip_prefix('v'))
        .filter(|v| data["draft"] == false && data["prerelease"] == false && numbers(v).is_some());
    let installed = CURRENT.split(['-', '+']).next().and_then(numbers);
    let available = latest.is_some_and(|v| {
        numbers(v) > installed || numbers(v) == installed && CURRENT.contains('-')
    });
    let link = latest.map_or_else(
        || format!("{RELEASES}/latest"),
        |v| format!("{RELEASES}/tag/v{v}"),
    );
    json!({"currentVersion":CURRENT,"latestVersion":latest.unwrap_or_default(),"available":available,"releaseUrl":link,"checkedAt":now,
 "status":if latest.is_none(){"error"}else if available{"available"}else{"current"},
 "error":if latest.is_none(){"Could not verify a published stable release."}else{""},"kind":"manual","canInstall":false,"label":concat!("v",env!("CARGO_PKG_VERSION"))})
}
#[cfg(not(test))]
async fn fetch() -> Option<Value> {
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .ok()?
        .get("https://api.github.com/repos/B3hnamR/Polygate/releases/latest")
        .header("accept", "application/vnd.github+json")
        .header("user-agent", "Polygate-update-check")
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    response.json().await.ok()
}
#[cfg(test)]
async fn fetch() -> Option<Value> {
    None
}
pub async fn check(force: bool) -> Value {
    static LAST: tokio::sync::Mutex<Option<Value>> = tokio::sync::Mutex::const_new(None);
    let before = super::native_keys::now_ms();
    let mut last = LAST.lock().await;
    if let Some(s) = last.as_ref() {
        let age = before.saturating_sub(s["checkedAt"].as_u64().unwrap_or_default());
        let ttl = if s["status"] == "error" {
            Duration::from_secs(600)
        } else {
            Duration::from_secs(21600)
        };
        if age == 0 || (!force && age < ttl.as_millis() as u64) {
            return s.clone();
        }
    }
    let next = report(
        &fetch().await.unwrap_or_default(),
        super::native_keys::now_ms(),
    );
    *last = Some(next.clone());
    next
}
#[test]
fn accepts_only_published_stable_tags() {
    let mut data = json!({"tag_name":"v20.0.10","draft":false,"prerelease":false});
    assert_eq!(report(&data, 1)["available"], true);
    let base = CURRENT.split_once('-').map_or(CURRENT, |(base, _)| base);
    data["tag_name"] = json!(format!("v{base}"));
    assert_eq!(report(&data, 1)["available"], CURRENT.contains('-'));
    data["tag_name"] = json!("v0.9.9");
    assert_eq!(report(&data, 1)["available"], false);
    for tag in ["v2.0.0-beta.3", "v02.1.1", "v2.1", "v1.2.3/extra"] {
        data["tag_name"] = json!(tag);
        assert_eq!(report(&data, 1)["status"], "error");
    }
    data["tag_name"] = json!("v10.1.0");
    data["draft"] = json!(true);
    assert_eq!(report(&data, 1)["status"], "error");
}
