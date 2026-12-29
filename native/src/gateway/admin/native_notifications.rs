//! Native Rust webhook notification dispatcher with event filtering and cooldown throttling.
//! Replaces `backend/notifications.ts` policy + delivery without Bun.
#![allow(dead_code)]
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

const MAX_NOTICES: usize = 100;

fn notices_path(state_dir: &Path) -> std::path::PathBuf {
    state_dir.join("notifications.json")
}

fn load_items(state_dir: &Path) -> Vec<Value> {
    std::fs::read(notices_path(state_dir))
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<Value>>(&b).ok())
        .unwrap_or_default()
}

fn save_items(state_dir: &Path, items: &[Value]) {
    let _ = std::fs::create_dir_all(state_dir);
    let path = notices_path(state_dir);
    if let Ok(data) = serde_json::to_vec(items)
        && let Ok(mut tmp) = tempfile::NamedTempFile::new_in(state_dir)
    {
        use std::io::Write as _;
        if tmp.write_all(&data).is_ok() {
            let _ = tmp.persist(path);
        }
    }
}

pub fn list_notices(state_dir: &Path) -> Value {
    let mut items = load_items(state_dir);
    items.truncate(MAX_NOTICES);
    for item in &mut items {
        if let Some(obj) = item.as_object_mut()
            && !obj.contains_key("type")
        {
            let lvl = obj
                .get("level")
                .cloned()
                .unwrap_or_else(|| json!("info"));
            obj.insert("type".to_owned(), lvl);
        }
    }
    let unread = items
        .iter()
        .filter(|n| !n.get("read").and_then(Value::as_bool).unwrap_or(false))
        .count();
    json!({ "items": items, "unread": unread })
}

pub fn mark_all_read(state_dir: &Path) {
    let mut items = load_items(state_dir);
    for n in &mut items {
        if let Some(obj) = n.as_object_mut() {
            obj.insert("read".to_owned(), Value::Bool(true));
        }
    }
    save_items(state_dir, &items);
}

pub fn dismiss_notices(state_dir: &Path, ids: &[String]) {
    let dismissed: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut items = load_items(state_dir);
    items.retain(|n| {
        n.get("id")
            .and_then(Value::as_str)
            .is_none_or(|id| !dismissed.contains(id))
    });
    save_items(state_dir, &items);
}

pub fn clear_notices(state_dir: &Path) {
    save_items(state_dir, &[]);
}

/// Appends a persistent dashboard notice unless an identical `dedupe_key` was
/// recorded within `cooldown_ms`. Newest notices appear first.
pub fn record_notice(
    state_dir: &Path,
    title: &str,
    message: &str,
    level: &str,
    dedupe_key: &str,
    cooldown_ms: u64,
    now_ms: u64,
) {
    static WRITE:Mutex<()>=Mutex::new(());
    let _guard=WRITE.lock().unwrap_or_else(|e|e.into_inner());
    let mut items = load_items(state_dir);
    if !dedupe_key.is_empty()
        && items.iter().any(|n| {
            n.get("key").and_then(Value::as_str) == Some(dedupe_key)
                && n.get("time")
                    .and_then(Value::as_u64)
                    .is_some_and(|t| t.saturating_add(cooldown_ms) > now_ms)
        })
    {
        return;
    }
    let title=super::native_diagnostics::redact(title);
    let message=super::native_diagnostics::redact(message);
    let entry = json!({
        "id": uuid::Uuid::new_v4().simple().to_string(),
        "title": title,
        "message": message,
        "type": level,
        "level": level,
        "key": dedupe_key,
        "time": now_ms,
        "read": false,
    });
    items.insert(0, entry);
    items.truncate(MAX_NOTICES);
    save_items(state_dir, &items);
    if dedupe_key!="webhook-test" && let Ok(runtime)=tokio::runtime::Handle::try_current(){
        let root=state_dir.to_owned();
        let kind=level.to_owned();
        runtime.spawn(async move {
            let Some(settings)=crate::storage::load_settings(&root) else{return};
            let Some(url)=destination(&settings["notify"],&kind) else{return};
            let _=Notifier::default().send_webhook(url,&kind,&title,&message,now_ms).await;
        });
    }
}

fn destination<'a>(notify:&'a Value,level:&str)->Option<&'a str>{
    let rank=|s:&str|["info","success","warning","error"].iter().position(|v|*v==s);
    if rank(level)?<rank(notify["minLevel"].as_str().unwrap_or("warning")).unwrap_or(2){return None}
    notify["webhookUrl"].as_str().filter(|v|!v.is_empty())
}

#[test]
fn webhook_threshold(){
    let cfg=json!({"webhookUrl":"https://example.invalid"});
    assert!(destination(&cfg,"success").is_none());
    assert!(destination(&cfg,"warning").is_some());
    assert!(destination(&json!({"minLevel":"error","webhookUrl":"x"}),"warning").is_none());
}

#[derive(Clone)]
pub struct Notifier {
    client: reqwest::Client,
    last_sent: Arc<Mutex<HashMap<String, u64>>>,
    cooldown_ms: u64,
}

impl Default for Notifier {
    fn default() -> Self {
        Self::new(60_000)
    }
}

#[derive(Debug)]
pub enum WebhookError {
    Invalid(&'static str),
    Delivery(String),
}

impl Notifier {
    pub fn new(cooldown_ms: u64) -> Self {
        Self {
            client: reqwest::Client::new(),
            last_sent: Arc::new(Mutex::new(HashMap::new())),
            cooldown_ms,
        }
    }

    pub fn should_send(&self, event_key: &str, now_ms: u64) -> bool {
        let Ok(mut g) = self.last_sent.lock() else {
            return false;
        };
        if let Some(&prev) = g.get(event_key)
            && prev.saturating_add(self.cooldown_ms) > now_ms
        {
            return false;
        }
        g.insert(event_key.to_owned(), now_ms);
        true
    }

    pub async fn send_webhook(
        &self,
        webhook_url: &str,
        event_key: &str,
        title: &str,
        message: &str,
        now_ms: u64,
    ) -> Result<bool, WebhookError> {
        let parsed = Url::parse(webhook_url).map_err(|_| WebhookError::Invalid("Invalid webhook URL"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(WebhookError::Invalid("Unsupported webhook scheme"));
        }
        if event_key != "test" && !self.should_send(event_key, now_ms) {
            return Ok(false);
        }
        let lower_url = webhook_url.to_ascii_lowercase();
        let payload = if lower_url.contains("discord.com/api/webhooks")
            || lower_url.contains("discordapp.com/api/webhooks")
        {
            json!({ "content": format!("**{title}**\n{message}") })
        } else if lower_url.contains("hooks.slack.com") {
            json!({ "text": format!("*{title}*\n{message}") })
        } else {
            json!({
                "app": "Polygate",
                "event": event_key,
                "type": event_key,
                "title": title,
                "message": message,
                "text": format!("{title}: {message}"),
                "time": now_ms,
                "ts": now_ms,
            })
        };
        let resp = self
            .client
            .post(webhook_url)
            .timeout(Duration::from_secs(10))
            .json(&payload)
            .send()
            .await
            .map_err(|e| {
                // Transport errors may contain the entire secret-bearing webhook URL.
                let message = if e.is_timeout() { "Webhook timed out" } else { "Webhook delivery failed" };
                WebhookError::Delivery(message.to_owned())
            })?;
        if !resp.status().is_success() {
            return Err(WebhookError::Delivery(format!("Webhook HTTP {}", resp.status().as_u16())));
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, http::StatusCode, routing::post};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn recording_a_warning_delivers_one_redacted_notification() {
        let d=tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("vault.key"),[0x11u8;32]).unwrap();
        let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url=format!("http://{}/hook",listener.local_addr().unwrap());
        crate::storage::save_settings(d.path(),json!({"providers":[],"keys":[],"notify":{"webhookUrl":url,"minLevel":"warning"}})).unwrap();
        let (tx,mut rx)=tokio::sync::mpsc::channel(4);
        let app=Router::new().route("/hook",post(move |axum::Json(v):axum::Json<Value>|async move{
            tx.send(v).await.unwrap();
            StatusCode::OK
        }));
        let server=tokio::spawn(async move{axum::serve(listener,app).await.unwrap()});
        for (lvl,key) in [("info","skip"),("warning","send"),("warning","send")]{
            record_notice(d.path(),"Test","Bearer secret",lvl,key,60000,100);
        }
        let v=tokio::time::timeout(Duration::from_secs(5),rx.recv()).await.unwrap().unwrap();
        assert_eq!(v["type"],"warning");
        assert_eq!(v["message"],"[redacted]");
        assert_eq!(list_notices(d.path())["unread"],2);
        assert!(tokio::time::timeout(Duration::from_millis(100),rx.recv()).await.is_err());
        server.abort();
    }

    #[tokio::test]
    async fn delivers_webhook_once_per_cooldown_window() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route("/hook", post(|| async { StatusCode::OK }));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let notifier = Notifier::new(30_000);
        let url = format!("http://{addr}/hook");
        assert!(
            notifier
                .send_webhook(&url, "quota_low", "Low quota", "Z.ai drained", 1000)
                .await
                .unwrap()
        );
        // Throttled within cooldown window.
        assert!(
            !notifier
                .send_webhook(&url, "quota_low", "Low quota", "Z.ai drained", 5000)
                .await
                .unwrap()
        );
        // Allowed again after cooldown expires.
        assert!(
            notifier
                .send_webhook(&url, "quota_low", "Low quota", "Z.ai drained", 35_000)
                .await
                .unwrap()
        );
        assert!(
            notifier
                .send_webhook("ftp://bad", "k", "t", "m", 40_000)
                .await
                .is_err()
        );
    }

    #[test]
    fn persists_lists_reads_dismisses_and_clears_notices() {
        let dir = tempfile::tempdir().unwrap();
        let initial = vec![
            json!({ "id": "n1", "read": false, "title": "A" }),
            json!({ "id": "n2", "read": false, "title": "B" }),
        ];
        save_items(dir.path(), &initial);
        assert_eq!(list_notices(dir.path())["unread"], 2);
        dismiss_notices(dir.path(), &["n1".to_owned()]);
        let after_dismiss = list_notices(dir.path());
        assert_eq!(after_dismiss["items"].as_array().unwrap().len(), 1);
        assert_eq!(after_dismiss["items"][0]["id"], "n2");
        mark_all_read(dir.path());
        assert_eq!(list_notices(dir.path())["unread"], 0);
        clear_notices(dir.path());
        assert_eq!(
            list_notices(dir.path())["items"].as_array().unwrap().len(),
            0
        );
    }

    #[test]
    fn record_notice_persists_and_deduplicates_by_key() {
        let dir = tempfile::tempdir().unwrap();
        record_notice(dir.path(), "Token budget used up", "k1 reached limit", "warning", "budget|k1", 60_000, 1_000);
        record_notice(dir.path(), "Token budget used up", "k1 reached limit", "warning", "budget|k1", 60_000, 5_000);
        record_notice(dir.path(), "Token budget used up", "k2 reached limit", "warning", "budget|k2", 60_000, 5_000);
        let listed = list_notices(dir.path());
        assert_eq!(listed["unread"], 2);
        assert_eq!(listed["items"][0]["key"], "budget|k2");
    }
}

#[cfg(test)]
#[path = "webhook_tests.rs"]
mod webhook_tests;
