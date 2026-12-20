//! Native Rust webhook notification dispatcher with event filtering and cooldown throttling.
//! Replaces `backend/notifications.ts` policy + delivery without Bun.
#![allow(dead_code)]
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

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
    ) -> Result<bool, String> {
        let parsed = Url::parse(webhook_url).map_err(|_| "Invalid webhook URL".to_owned())?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err("Unsupported webhook scheme".to_owned());
        }
        if !self.should_send(event_key, now_ms) {
            return Ok(false);
        }
        let resp = self
            .client
            .post(webhook_url)
            .timeout(Duration::from_secs(10))
            .json(&json!({
                "app": "Polygate",
                "event": event_key,
                "title": title,
                "message": message,
                "ts": now_ms,
            }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("Webhook HTTP {}", resp.status().as_u16()));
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
}
