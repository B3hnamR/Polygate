//! Per-relay-instance rotation for serverless relays (Vercel bun).
//!
//! A serverless relay forwards from whichever instance serves the request, and each
//! instance can have its own egress address. When OpenCode reports that address is
//! used up, PolyGate marks it spent, asks the relay to recycle the instance, waits for
//! a new instance/egress and retries. Old spend entries expire after 6h.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex as AsyncMutex;

const SPEND_TTL_MS: u64 = 6 * 60 * 60 * 1000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

type SpendMap = HashMap<String, Vec<(String, u64)>>;
static SPENT: OnceLock<Mutex<SpendMap>> = OnceLock::new();
static LOCKS: OnceLock<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>> = OnceLock::new();

fn spent_map() -> &'static Mutex<SpendMap> {
    SPENT.get_or_init(|| Mutex::new(HashMap::new()))
}

fn relay_lock(url: &str) -> Arc<AsyncMutex<()>> {
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut g = map.lock().unwrap_or_else(|e| e.into_inner());
    g.entry(url.to_owned())
        .or_insert_with(|| Arc::new(AsyncMutex::new(())))
        .clone()
}

fn prune_spent(url: &str, now: u64) -> Vec<String> {
    let mut g = spent_map().lock().unwrap_or_else(|e| e.into_inner());
    let list = g.entry(url.to_owned()).or_default();
    list.retain(|(_, until)| *until > now);
    list.iter().map(|(ip, _)| ip.clone()).collect()
}

pub(super) fn avoid_header(url: &str) -> Option<String> {
    let list = prune_spent(url, now_ms());
    if list.is_empty() {
        None
    } else {
        Some(list.join(","))
    }
}

fn mark_spent(url: &str, egress: &str) {
    if egress.is_empty() {
        return;
    }
    let now = now_ms();
    let mut g = spent_map().lock().unwrap_or_else(|e| e.into_inner());
    let list = g.entry(url.to_owned()).or_default();
    list.retain(|(_, until)| *until > now);
    if let Some(entry) = list.iter_mut().find(|(ip, _)| ip == egress) {
        entry.1 = now + SPEND_TTL_MS;
    } else {
        list.push((egress.to_owned(), now + SPEND_TTL_MS));
    }
    if list.len() > 64 {
        let drop = list.len() - 64;
        list.drain(0..drop);
    }
}

struct Instance {
    instance: String,
    egress: String,
}

async fn control(client: &reqwest::Client, url: &str, key: &str, control: &str) -> Option<Instance> {
    let r = client
        .get(url)
        .header("x-relay-key", key)
        .header("x-relay-control", control)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    if !r.status().is_success() {
        return None;
    }
    let doc: serde_json::Value = r.json().await.ok()?;
    let instance = doc.get("instance")?.as_str()?.to_owned();
    let egress = doc
        .get("egress")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned();
    Some(Instance { instance, egress })
}

/// Marks the current instance's egress spent, asks the relay to recycle it, and waits
/// until a different instance with a different, unspent egress answers ping.
pub(super) async fn rotate(client: &reqwest::Client, url: &str, key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    let lock = relay_lock(url);
    let _guard = lock.lock().await;
    let Some(before) = control(client, url, key, "ping").await else {
        return false;
    };
    mark_spent(url, &before.egress);
    if control(client, url, key, "recycle").await.is_none() {
        return false;
    }
    for i in 0..10u64 {
        tokio::time::sleep(Duration::from_millis(if i == 0 { 1200 } else { 800 })).await;
        if let Some(p) = control(client, url, key, "ping").await
            && p.instance != before.instance
            && p.egress != before.egress
            && !prune_spent(url, now_ms()).iter().any(|ip| ip == &p.egress)
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::State, http::HeaderMap, routing::get};
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn relay(
        State(n): State<Arc<AtomicUsize>>,
        headers: HeaderMap,
    ) -> Json<serde_json::Value> {
        let ctl = headers
            .get("x-relay-control")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if ctl == "recycle" {
            n.fetch_add(1, Ordering::SeqCst);
        }
        let generation = n.load(Ordering::SeqCst);
        Json(serde_json::json!({
            "instance": format!("inst-{generation}"),
            "egress": if generation == 0 { "1.1.1.1" } else { "2.2.2.2" },
            "runtime": "bun test"
        }))
    }

    #[tokio::test]
    async fn rotate_marks_old_egress_and_finds_new_instance() {
        let n = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route("/", get(relay))
            .with_state(n);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let url = format!("http://{addr}/");
        let client = reqwest::Client::new();
        assert!(rotate(&client, &url, "k").await);
        let avoid = avoid_header(&url).unwrap();
        assert!(avoid.contains("1.1.1.1"));
        assert!(!avoid.contains("2.2.2.2"));
    }
}
