//! Bound instance recovery per request and keep spent addresses private to each provider.
use super::native_relay_feedback::Feedback;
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

type SpendMap = HashMap<(String, String), Vec<(String, u64)>>;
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

fn prune_spent(provider: &str, url: &str, now: u64) -> Vec<String> {
    let mut g = spent_map().lock().unwrap_or_else(|e| e.into_inner());
    let list = g.entry((provider.to_owned(), url.to_owned())).or_default();
    list.retain(|(_, until)| *until > now);
    list.iter().map(|(ip, _)| ip.clone()).collect()
}

pub(super) fn avoid_header(provider: &str, url: &str) -> Option<String> {
    let list = prune_spent(provider, url, now_ms());
    if list.is_empty() {
        None
    } else {
        Some(list.join(","))
    }
}

fn mark_spent(provider: &str, url: &str, egress: &str) {
    if egress.is_empty() {
        return;
    }
    let now = now_ms();
    let mut g = spent_map().lock().unwrap_or_else(|e| e.into_inner());
    let list = g.entry((provider.to_owned(), url.to_owned())).or_default();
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

async fn control(
    client: &reqwest::Client,
    url: &str,
    key: &str,
    control: &str,
    expected: &str,
) -> Option<Instance> {
    let r = client
        .get(url)
        .header("x-relay-key", key)
        .header("x-relay-control", control)
        .header("x-relay-expected-instance", expected)
        .timeout(Duration::from_millis(2500))
        .send()
        .await
        .ok()?;
    if !r.status().is_success() {
        return None;
    }
    let doc: serde_json::Value = r.json().await.ok()?;
    let instance = doc
        .get("instance")?
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 128)?
        .to_owned();
    let egress = doc
        .get("egress")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| s.parse::<std::net::IpAddr>().ok())
        .map(|ip| ip.to_string())
        .unwrap_or_default();
    Some(Instance { instance, egress })
}

/// Charge the same budget for repeated NAT addresses and follow-up attempts.
pub(super) async fn rotate(
    client: &reqwest::Client,
    provider: &str,
    url: &str,
    key: &str,
    reply: &Feedback,
    remaining: &mut usize,
) -> bool {
    let Some(mut current) = reply.instance.clone() else {
        return false;
    };
    if key.is_empty() || *remaining == 0 {
        return false;
    }
    if let Some(ip) = reply.egress {
        mark_spent(provider, url, &ip.to_string());
    }
    let lock = relay_lock(url);
    let Ok(_guard) = lock.try_lock() else {
        return false;
    };
    while *remaining > 0 {
        *remaining -= 1;
        let Some(ack) = control(client, url, key, "recycle", &current).await else {
            return false;
        };
        // A guarded recycle that landed elsewhere reports the live instance unchanged.
        let mut next = (ack.instance != current).then_some(ack);
        for delay in [250, 600, 1100] {
            if next.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(delay)).await;
            if let Some(p) = control(client, url, key, "ping", &current).await
                && p.instance != current
            {
                next = Some(p);
            }
        }
        let Some(p) = next else { return false };
        if p.egress.is_empty() {
            // With no trace, only a new instance is known. Never store an empty IP.
            return reply.egress.is_none();
        }
        if !prune_spent(provider, url, now_ms()).contains(&p.egress) {
            return true;
        }
        current = p.instance;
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
        let generation = n.load(Ordering::SeqCst);
        if ctl == "recycle" {
            assert_eq!(
                headers["x-relay-expected-instance"],
                format!("inst-{generation}")
            );
            n.fetch_add(1, Ordering::SeqCst);
        } else {
            assert!(generation > 0, "unexpected preflight ping");
        }
        Json(serde_json::json!({
            "instance": format!("inst-{generation}"),
            "egress": if generation < 2 { "1.1.1.1" } else { "2.2.2.2" },
            "runtime": "bun test"
        }))
    }

    #[tokio::test]
    async fn no_trace_accepts_new_instance_without_caching_an_ip() {
        let app = Router::new().route(
            "/",
            get(|| async { Json(serde_json::json!({"instance":"different","egress":""})) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let reply = Feedback {
            instance: Some("old".into()),
            ..Default::default()
        };
        let mut budget = 1;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        assert!(rotate(&client, "fixture", &url, "k", &reply, &mut budget).await);
        assert!(avoid_header("fixture", &url).is_none());
        assert!(!rotate(&client, "fixture", &url, "k", &reply, &mut budget).await);
    }

    #[tokio::test]
    async fn rotate_marks_old_egress_and_finds_new_instance() {
        let n = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route("/", get(relay)).with_state(n);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let url = format!("http://{addr}/");
        let client = reqwest::Client::new();
        let feedback = Feedback {
            instance: Some("inst-0".into()),
            egress: Some("1.1.1.1".parse().unwrap()),
            ..Default::default()
        };
        let mut budget = 2;
        assert!(rotate(&client, "free", &url, "k", &feedback, &mut budget).await);
        assert!(avoid_header("kilo", &url).is_none());
        assert_eq!(budget, 0);
        let avoid = avoid_header("free", &url).unwrap();
        assert!(avoid.contains("1.1.1.1"));
        assert!(!avoid.contains("2.2.2.2"));
    }
}
