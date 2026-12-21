//! Native Bun-free Z.ai ZCode device OAuth login hub.
//! Mirrors `startDeviceLogin`, `getDeviceLoginStatus`, and `cancelDeviceLogin` from
//! `backend/providers/zai/auth.ts` with strict Exit isolation and background polling.
#![allow(dead_code)]
use super::account_store;
use super::compatible_exit::Exit;
use super::native_exit_resolver;
use super::pool_coordinator::PoolCoordinator;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

const DEFAULT_ZAI_BASE: &str = "https://zcode.z.ai/api/v1";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Clone, Debug, Default)]
struct LoginSession {
    id: String,
    state: String,
    verification_url: String,
    email: String,
    error: String,
    expires_at: u64,
    cancelled: bool,
}

impl LoginSession {
    fn to_public(&self) -> Value {
        if self.state.is_empty() || self.state == "idle" {
            return json!({ "state": "idle", "status": "idle" });
        }
        json!({
            "state": self.state,
            "status": self.state,
            "verificationUrl": self.verification_url,
            "email": self.email,
            "error": self.error,
            "expiresAt": self.expires_at,
        })
    }
}

#[derive(Clone, Default)]
pub struct ZaiLoginHub {
    active: Arc<Mutex<Option<LoginSession>>>,
}

fn is_allowed_auth_url(raw: &str, base: &str) -> bool {
    let Ok(parsed) = Url::parse(raw) else {
        return false;
    };
    if !matches!(parsed.scheme(), "https" | "http") {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let base_host = Url::parse(base)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default();
    let h = host.to_ascii_lowercase();
    h == "chat.z.ai" || h == "zcode.z.ai" || (!base_host.is_empty() && h == base_host)
}

impl ZaiLoginHub {
    pub fn status(&self) -> Value {
        self.active.lock().ok().and_then(|g| g.clone()).map_or_else(
            || json!({ "state": "idle", "status": "idle" }),
            |s| s.to_public(),
        )
    }

    pub fn cancel(&self) -> Value {
        if let Ok(mut g) = self.active.lock()
            && let Some(ref mut s) = *g
            && matches!(s.state.as_str(), "starting" | "awaiting_user")
        {
            s.cancelled = true;
            s.state = "cancelled".to_owned();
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
        if let Ok(g) = self.active.lock()
            && let Some(ref s) = *g
            && matches!(
                s.state.as_str(),
                "starting" | "awaiting_user" | "registering"
            )
        {
            return s.to_public();
        }
        let base = base_override
            .map(|s| s.trim().trim_end_matches('/'))
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_ZAI_BASE)
            .to_owned();
        let id = uuid::Uuid::new_v4().to_string();
        let device_mid = super::native_zai_client::read_zcode_device_mid()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let ver = super::native_zai_client::ZAI_APP_VERSION;
        let mut poll_token = uuid::Uuid::new_v4().simple().to_string();
        {
            if let Ok(mut g) = self.active.lock() {
                *g = Some(LoginSession {
                    id: id.clone(),
                    state: "starting".to_owned(),
                    expires_at: now_ms() + 300_000,
                    ..Default::default()
                });
            }
        }
        let init_url = format!("{base}/oauth/cli/init");
        let req = match native_exit_resolver::request_for_exit(
            client,
            &exit,
            reqwest::Method::POST,
            &init_url,
        ) {
            Ok(r) => r,
            Err(e) => {
                self.set_error(&id, e);
                return self.status();
            }
        };
        let resp = match req
            .timeout(Duration::from_secs(20))
            .headers(super::native_zai_client::zai_client_headers(
                &poll_token,
                &device_mid,
                false,
                ver,
            ))
            .json(&json!({ "provider": "zai" }))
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
                format!("ZCode OAuth init answered HTTP {}", resp.status().as_u16()),
            );
            return self.status();
        }
        let env: Value = match resp.json().await {
            Ok(v) => v,
            Err(_) => {
                self.set_error(&id, "ZCode returned invalid JSON.".to_owned());
                return self.status();
            }
        };
        let data = env.get("data").cloned().unwrap_or(json!({}));
        let flow_id = data
            .get("flow_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let auth_url = data
            .get("authorize_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if env.get("code").and_then(Value::as_i64) != Some(0)
            || flow_id.is_empty()
            || auth_url.is_empty()
        {
            self.set_error(&id, "ZCode did not return a valid login flow.".to_owned());
            return self.status();
        }
        if !is_allowed_auth_url(&auth_url, &base) {
            self.set_error(&id, "ZCode returned an unexpected login URL.".to_owned());
            return self.status();
        }
        if let Some(pt) = data
            .get("poll_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            poll_token = pt.to_owned();
        }
        let exp_raw = data.get("expires_at").and_then(Value::as_u64).unwrap_or(0);
        let expires_at = if exp_raw == 0 {
            now_ms() + 300_000
        } else if exp_raw < 1_000_000_000_000 {
            exp_raw * 1000
        } else {
            exp_raw
        };
        let interval_sec = data
            .get("poll_interval_sec")
            .and_then(Value::as_u64)
            .unwrap_or(2)
            .clamp(1, 30);
        if let Ok(mut g) = self.active.lock()
            && let Some(ref mut s) = *g
            && s.id == id
            && !s.cancelled
        {
            s.state = "awaiting_user".to_owned();
            s.verification_url = auth_url;
            s.expires_at = expires_at;
        }
        let hub = self.clone();
        let client_c = client.clone();
        tokio::spawn(async move {
            hub.poll_loop(
                id,
                client_c,
                exit,
                base,
                flow_id,
                poll_token,
                device_mid,
                expires_at,
                interval_sec,
                state_dir,
                pool,
            )
            .await;
        });
        self.status()
    }

    fn set_error(&self, id: &str, msg: String) {
        if let Ok(mut g) = self.active.lock()
            && let Some(ref mut s) = *g
            && s.id == id
        {
            s.state = "error".to_owned();
            s.error = msg;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn poll_loop(
        self,
        id: String,
        client: reqwest::Client,
        exit: Exit,
        base: String,
        flow_id: String,
        poll_token: String,
        device_mid: String,
        expires_at: u64,
        interval_sec: u64,
        state_dir: PathBuf,
        pool: PoolCoordinator,
    ) {
        while now_ms() < expires_at {
            tokio::time::sleep(Duration::from_secs(interval_sec)).await;
            let cancelled = self
                .active
                .lock()
                .ok()
                .is_none_or(|g| g.as_ref().is_none_or(|s| s.id != id || s.cancelled));
            if cancelled {
                return;
            }
            let poll_url = format!("{base}/oauth/cli/poll/{flow_id}");
            let Ok(req) = native_exit_resolver::request_for_exit(
                &client,
                &exit,
                reqwest::Method::GET,
                &poll_url,
            ) else {
                continue;
            };
            let Ok(resp) = req
                .timeout(Duration::from_secs(15))
                .bearer_auth(&poll_token)
                .header("x-device-mid", &device_mid)
                .send()
                .await
            else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(env) = resp.json::<Value>().await else {
                continue;
            };
            if env.get("code").and_then(Value::as_i64) != Some(0) {
                self.set_error(&id, "ZCode rejected the login poll.".to_owned());
                return;
            }
            let data = env.get("data").cloned().unwrap_or(json!({}));
            let status = data.get("status").and_then(Value::as_str).unwrap_or("");
            if status == "ready"
                && let Some(token) = data.get("token").and_then(Value::as_str)
                && !token.is_empty()
            {
                if let Ok(mut g) = self.active.lock()
                    && let Some(ref mut s) = *g
                    && s.id == id
                {
                    s.state = "registering".to_owned();
                }
                let claims = super::native_zai_client::decode_jwt_claims(token);
                let user = data.get("user").cloned().unwrap_or(json!({}));
                let acct_id = claims
                    .get("user_id")
                    .or_else(|| claims.get("sub"))
                    .or_else(|| user.get("user_id"))
                    .and_then(Value::as_str)
                    .map(str::to_ascii_lowercase)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let email = user
                    .get("email")
                    .or_else(|| claims.get("email"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let name = user
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&email)
                    .to_owned();
                let mut acct = serde_json::Map::new();
                acct.insert("id".into(), json!(acct_id));
                acct.insert("email".into(), json!(email));
                acct.insert("name".into(), json!(name));
                acct.insert("token".into(), json!(token));
                acct.insert("deviceMid".into(), json!(device_mid));
                acct.insert("enabled".into(), json!(true));
                acct.insert("source".into(), json!("oauth"));
                if let Some(exp) = claims.get("exp").and_then(Value::as_u64) {
                    acct.insert("expiresAt".into(), json!(exp.saturating_mul(1000)));
                }
                if let Some(rf) = data.get("refresh_token").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    acct.insert("refreshToken".into(), json!(rf));
                }
                if let Some(cid) = claims.get("client_id").and_then(Value::as_str) {
                    acct.insert("clientId".into(), json!(cid));
                }
                if let Some(iss) = claims.get("iss").and_then(Value::as_str) {
                    acct.insert("issuer".into(), json!(iss));
                }
                let mut saved_ok = false;
                if let Some(mut settings) = crate::storage::load_settings(&state_dir)
                    && account_store::upsert_account(&mut settings, "zai", &acct).is_ok()
                {
                    let snap = settings.clone();
                    if crate::storage::save_settings(&state_dir, settings).is_ok() {
                        account_store::sync_into_pool(&snap, "zai", &pool);
                        saved_ok = true;
                    }
                }
                if let Ok(mut g) = self.active.lock()
                    && let Some(ref mut s) = *g
                    && s.id == id
                {
                    s.email = email;
                    if saved_ok {
                        s.state = "done".to_owned();
                    } else {
                        s.state = "error".to_owned();
                        s.error = "Failed to save account to vault.".to_owned();
                    }
                }
                return;
            }
            if matches!(
                status,
                "expired" | "cancelled" | "denied" | "error" | "failed"
            ) {
                if let Ok(mut g) = self.active.lock()
                    && let Some(ref mut s) = *g
                    && s.id == id
                {
                    s.state = if status == "expired" {
                        "expired".to_owned()
                    } else {
                        "error".to_owned()
                    };
                    s.error = if status == "expired" {
                        "Login expired.".to_owned()
                    } else {
                        "Login was not approved.".to_owned()
                    };
                }
                return;
            }
        }
        if let Ok(mut g) = self.active.lock()
            && let Some(ref mut s) = *g
            && s.id == id
            && matches!(s.state.as_str(), "starting" | "awaiting_user")
        {
            s.state = "expired".to_owned();
            s.error = "Login expired.".to_owned();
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
    async fn zai_login_initiates_polls_and_enrolls_account() {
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
                "zai": { "accounts": [] }
            }),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}/api/v1");
        let auth_url = format!("http://{addr}/authorize");
        let app = Router::new()
            .route(
                "/api/v1/oauth/cli/init",
                post(move || {
                    let u = auth_url.clone();
                    async move {
                        axum::Json(json!({
                            "code": 0,
                            "data": {
                                "flow_id": "flow-1",
                                "authorize_url": u,
                                "poll_interval_sec": 1
                            }
                        }))
                    }
                }),
            )
            .route(
                "/api/v1/oauth/cli/poll/flow-1",
                get(|| async {
                    axum::Json(json!({
                        "code": 0,
                        "data": {
                            "status": "ready",
                            "token": "tok-synth-12345",
                            "user": { "user_id": "11111111-1111-1111-1111-111111111111", "email": "u@test.local" }
                        }
                    }))
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let hub = ZaiLoginHub::default();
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
        tokio::time::sleep(Duration::from_millis(1250)).await;
        assert_eq!(hub.status()["state"], "done");
        assert_eq!(pool.total_count(), 1);
    }
}
