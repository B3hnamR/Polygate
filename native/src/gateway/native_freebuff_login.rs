//! Native Bun-free Freebuff CLI login hub.
//! Mirrors `startFreebuffLogin`, `getFreebuffLoginStatus`, and `cancelFreebuffLogin`
//! from `backend/providers/freebuff/auth.ts` with strict Exit isolation.
#![allow(dead_code)]
use super::account_store;
use super::compatible_exit::Exit;
use super::native_exit_resolver;
use super::pool_coordinator::PoolCoordinator;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_CODEBUFF_BASE: &str = "https://www.codebuff.com";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Clone, Debug, Default)]
struct FreebuffFlow {
    id: String,
    state: String,
    launch_url: String,
    hosted_login_url: String,
    expires_at: String,
    email: String,
    account_id: String,
    error: String,
    cancelled: bool,
}

impl FreebuffFlow {
    fn to_public(&self) -> Value {
        if self.state.is_empty() || self.state == "idle" {
            return json!({ "state": "idle", "status": "idle", "loopbackActive": false });
        }
        json!({
            "state": self.state,
            "status": self.state,
            "launchUrl": self.launch_url,
            "hostedLoginUrl": self.hosted_login_url,
            "loopbackActive": false,
            "expiresAt": self.expires_at,
            "email": self.email,
            "accountId": self.account_id,
            "error": self.error,
        })
    }
}

#[derive(Clone, Default)]
pub struct FreebuffLoginHub {
    active: Arc<Mutex<Option<FreebuffFlow>>>,
}

impl FreebuffLoginHub {
    pub fn status(&self) -> Value {
        self.active.lock().ok().and_then(|g| g.clone()).map_or_else(
            || json!({ "state": "idle", "status": "idle", "loopbackActive": false }),
            |f| f.to_public(),
        )
    }

    pub fn cancel(&self) -> Value {
        if let Ok(mut g) = self.active.lock()
            && let Some(ref mut f) = *g
            && matches!(f.state.as_str(), "starting" | "awaiting_user")
        {
            f.cancelled = true;
            f.state = "cancelled".to_owned();
        }
        self.status()
    }

    pub async fn start(
        &self,
        client: &reqwest::Client,
        exit: Exit,
        base_override: Option<&str>,
        state_dir: PathBuf,
        pool: PoolCoordinator,
    ) -> Value {
        let _ = self.cancel();
        let base = base_override
            .map(|s| s.trim().trim_end_matches('/'))
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_CODEBUFF_BASE)
            .to_owned();
        let id = uuid::Uuid::new_v4().to_string();
        let fp_id = uuid::Uuid::new_v4().to_string();
        if let Ok(mut g) = self.active.lock() {
            *g = Some(FreebuffFlow {
                id: id.clone(),
                state: "starting".to_owned(),
                ..Default::default()
            });
        }
        let code_url = format!("{base}/api/auth/cli/code");
        let req = match native_exit_resolver::request_for_exit(
            client,
            &exit,
            reqwest::Method::POST,
            &code_url,
        ) {
            Ok(r) => r,
            Err(e) => {
                self.set_error(&id, e);
                return self.status();
            }
        };
        let resp = match req
            .timeout(Duration::from_secs(20))
            .json(&json!({ "fingerprintId": fp_id }))
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                self.set_error(&id, e.to_string());
                return self.status();
            }
        };
        if !resp.status().is_success() {
            self.set_error(
                &id,
                format!("Freebuff login request HTTP {}", resp.status().as_u16()),
            );
            return self.status();
        }
        let data: Value = match resp.json().await {
            Ok(v) => v,
            Err(_) => {
                self.set_error(&id, "Freebuff returned invalid JSON.".to_owned());
                return self.status();
            }
        };
        let login_url = data
            .get("loginUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let fp_hash = data
            .get("fingerprintHash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let expires_at = data
            .get("expiresAt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if login_url.is_empty() || fp_hash.is_empty() || expires_at.is_empty() {
            self.set_error(
                &id,
                "Freebuff returned an incomplete login flow.".to_owned(),
            );
            return self.status();
        }
        if let Ok(mut g) = self.active.lock()
            && let Some(ref mut f) = *g
            && f.id == id
            && !f.cancelled
        {
            f.hosted_login_url = login_url.clone();
            f.launch_url = login_url;
            f.expires_at = expires_at.clone();
            f.state = "awaiting_user".to_owned();
        }
        let hub = self.clone();
        let client_c = client.clone();
        tokio::spawn(async move {
            hub.poll_loop(
                id, client_c, exit, base, fp_id, fp_hash, expires_at, state_dir, pool,
            )
            .await;
        });
        self.status()
    }

    fn set_error(&self, id: &str, msg: String) {
        if let Ok(mut g) = self.active.lock()
            && let Some(ref mut f) = *g
            && f.id == id
        {
            f.state = "error".to_owned();
            f.error = msg;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn poll_loop(
        self,
        id: String,
        client: reqwest::Client,
        exit: Exit,
        base: String,
        fp_id: String,
        fp_hash: String,
        expires_at: String,
        state_dir: PathBuf,
        pool: PoolCoordinator,
    ) {
        let deadline = now_ms() + 10 * 60_000;
        while now_ms() < deadline {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let cancelled = self
                .active
                .lock()
                .ok()
                .is_none_or(|g| g.as_ref().is_none_or(|f| f.id != id || f.cancelled));
            if cancelled {
                return;
            }
            let Ok(mut url) = url::Url::parse(&format!("{base}/api/auth/cli/status")) else {
                return;
            };
            url.query_pairs_mut()
                .append_pair("fingerprintId", &fp_id)
                .append_pair("fingerprintHash", &fp_hash)
                .append_pair("expiresAt", &expires_at);
            let Ok(req) = native_exit_resolver::request_for_exit(
                &client,
                &exit,
                reqwest::Method::GET,
                url.as_str(),
            ) else {
                continue;
            };
            let Ok(resp) = req.timeout(Duration::from_secs(15)).send().await else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(data) = resp.json::<Value>().await else {
                continue;
            };
            let Some(user) = data.get("user").and_then(Value::as_object) else {
                continue;
            };
            let token = user
                .get("authToken")
                .or_else(|| user.get("token"))
                .or_else(|| user.get("access_token"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if token.len() < 8 {
                continue;
            }
            let email = user
                .get("email")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let name = user
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(if email.is_empty() { "Freebuff" } else { &email })
                .to_owned();
            let acct_id = user
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let mut acct = serde_json::Map::new();
            acct.insert("id".into(), json!(acct_id));
            acct.insert("name".into(), json!(name));
            acct.insert("token".into(), json!(token));
            acct.insert("kind".into(), json!("bearer"));
            acct.insert("enabled".into(), json!(true));
            let mut saved_ok = false;
            if let Some(mut settings) = crate::storage::load_settings(&state_dir)
                && account_store::upsert_account(&mut settings, "freebuff", &acct).is_ok()
            {
                let snap = settings.clone();
                if crate::storage::save_settings(&state_dir, settings).is_ok() {
                    account_store::sync_into_pool(&snap, "freebuff", &pool);
                    saved_ok = true;
                }
            }
            if let Ok(mut g) = self.active.lock()
                && let Some(ref mut f) = *g
                && f.id == id
            {
                f.email = email;
                f.account_id = acct_id;
                if saved_ok {
                    f.state = "done".to_owned();
                } else {
                    f.state = "error".to_owned();
                    f.error = "Failed to save Freebuff account to vault.".to_owned();
                }
            }
            return;
        }
        if let Ok(mut g) = self.active.lock()
            && let Some(ref mut f) = *g
            && f.id == id
            && matches!(f.state.as_str(), "starting" | "awaiting_user")
        {
            f.state = "expired".to_owned();
            f.error = "Sign-in link expired before approval.".to_owned();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        routing::{get, post},
    };
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn freebuff_cli_login_polls_and_enrolls_bearer_account() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::write(state_dir.join("vault.key"), [0x77u8; 32]).unwrap();
        crate::storage::save_settings(
            &state_dir,
            json!({
                "enabled": true,
                "routeId": "direct",
                "providers": [],
                "routes": [{ "id": "direct", "enabled": true, "kind": "direct" }],
                "keys": [],
                "freebuff": { "accounts": [] }
            }),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let login_url = format!("http://{addr}/login");
        let app = Router::new()
            .route(
                "/api/auth/cli/code",
                post(move || {
                    let u = login_url.clone();
                    async move {
                        axum::Json(json!({
                            "loginUrl": u,
                            "fingerprintHash": "fp-hash-1",
                            "expiresAt": "2099-01-01T00:00:00.000Z"
                        }))
                    }
                }),
            )
            .route(
                "/api/auth/cli/status",
                get(|| async {
                    axum::Json(json!({
                        "user": { "id": "fb-1", "email": "fb@test.local", "authToken": "fb-synth-token-99" }
                    }))
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let hub = FreebuffLoginHub::default();
        let pool = PoolCoordinator::new(super::super::pool_coordinator::PoolConfig::default());
        let st = hub
            .start(
                &reqwest::Client::new(),
                Exit::Direct {},
                Some(&base),
                state_dir,
                pool.clone(),
            )
            .await;
        assert_eq!(st["state"], "awaiting_user");
        tokio::time::sleep(Duration::from_millis(3200)).await;
        assert_eq!(hub.status()["state"], "done");
        assert_eq!(pool.total_count(), 1);
    }
}
