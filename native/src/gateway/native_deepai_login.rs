//! Native Bun-free DeepAI Code PKCE OAuth login hub.
//! Mirrors `startDeepaiLogin`, `getDeepaiLoginStatus`, `cancelDeepaiLogin`, and
//! `exchangeDeepaiCode` from `backend/providers/deepai/auth.ts`.
#![allow(dead_code)]
use super::account_store;
use super::compatible_exit::Exit;
use super::native_exit_resolver;
use super::pool_coordinator::PoolCoordinator;
use axum::{Router, extract::Query, http::StatusCode, response::Html, routing::get};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

const DEFAULT_DEEPAI_ORIGIN: &str = "https://api.deepai.org";
const DEEPAI_PATH_PREFIX: &str = "/deepai_code";
const LOGIN_TTL_MS: u64 = 10 * 60_000;
const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn b64url_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64URL[((n >> 18) & 63) as usize] as char);
        out.push(B64URL[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64URL[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(B64URL[(n & 63) as usize] as char);
        }
    }
    out
}

fn generate_pkce() -> (String, String) {
    let mut raw = [0u8; 32];
    let _ = SystemRandom::new().fill(&mut raw);
    let verifier = b64url_encode(&raw);
    let challenge = b64url_encode(digest(&SHA256, verifier.as_bytes()).as_ref());
    (verifier, challenge)
}

#[derive(Clone, Debug, Default)]
struct DeepaiSession {
    id: String,
    state: String,
    verifier: String,
    auth_url: String,
    redirect_uri: String,
    port: u16,
    callback_listening: bool,
    expires_at: u64,
    status: String,
    error: String,
    stop_tx: Option<Arc<Mutex<Option<oneshot::Sender<()>>>>>,
}

impl DeepaiSession {
    fn to_public(&self) -> Value {
        if self.status.is_empty() || self.status == "idle" {
            return json!({ "id": "", "running": false, "status": "idle" });
        }
        let status = if self.status == "pending" && now_ms() >= self.expires_at {
            "expired"
        } else {
            self.status.as_str()
        };
        json!({
            "id": self.id,
            "running": status == "pending",
            "status": status,
            "authUrl": self.auth_url,
            "redirectUri": self.redirect_uri,
            "port": self.port,
            "callbackListening": self.callback_listening,
            "expiresAt": self.expires_at,
            "error": self.error,
        })
    }
}

#[derive(Clone, Default)]
pub struct DeepaiLoginHub {
    active: Arc<Mutex<Option<DeepaiSession>>>,
}

impl DeepaiLoginHub {
    pub fn status(&self) -> Value {
        self.active.lock().ok().and_then(|g| g.clone()).map_or_else(
            || json!({ "id": "", "running": false, "status": "idle" }),
            |s| s.to_public(),
        )
    }

    pub fn cancel(&self) -> Value {
        if let Ok(mut g) = self.active.lock()
            && let Some(ref mut s) = *g
        {
            s.status = "cancelled".to_owned();
            if let Some(slot) = s.stop_tx.take()
                && let Ok(mut tx) = slot.lock()
                && let Some(sender) = tx.take()
            {
                let _ = sender.send(());
            }
        }
        self.status()
    }

    pub async fn start(
        &self,
        client: reqwest::Client,
        exit: Exit,
        origin_override: Option<String>,
        state_dir: PathBuf,
        pool: PoolCoordinator,
    ) -> Value {
        let _ = self.cancel();
        let raw_origin = origin_override
            .as_deref()
            .map(|s| s.trim().trim_end_matches('/'))
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_DEEPAI_ORIGIN);
        let origin = if raw_origin.eq_ignore_ascii_case("https://api2.deepai.org") {
            DEFAULT_DEEPAI_ORIGIN.to_owned()
        } else {
            raw_origin.to_owned()
        };
        let (verifier, challenge) = generate_pkce();
        let id = uuid::Uuid::new_v4().simple().to_string();
        let state = uuid::Uuid::new_v4().simple().to_string();
        let expires_at = now_ms() + LOGIN_TTL_MS;

        let listener = TcpListener::bind("127.0.0.1:0").await.ok();
        let (port, listening, stop_slot) = if let Some(l) = listener {
            let p = l.local_addr().map_or(0, |a| a.port());
            let (tx, rx) = oneshot::channel::<()>();
            let hub = self.clone();
            let sid = id.clone();
            let origin_c = origin.clone();
            let app = Router::new().route(
                "/auth-callback",
                get(move |Query(q): Query<HashMap<String, String>>| {
                    let hub = hub.clone();
                    let sid = sid.clone();
                    let client = client.clone();
                    let exit = match &exit {
                        Exit::Direct {} => Exit::Direct {},
                        Exit::Proxy { url } => Exit::Proxy { url: url.clone() },
                        Exit::Relay { url, key, avoid } => Exit::Relay {
                            url: url.clone(),
                            key: key.clone(),
                            avoid: avoid.clone(),
                        },
                    };
                    let origin = origin_c.clone();
                    let state_dir = state_dir.clone();
                    let pool = pool.clone();
                    async move {
                        let code = q.get("code").map(String::as_str).unwrap_or("");
                        let cb_state = q.get("state").map(String::as_str).unwrap_or("");
                        match hub
                            .redeem(&sid, code, cb_state, &client, &exit, &origin, &state_dir, &pool)
                            .await
                        {
                            Ok(()) => (
                                StatusCode::OK,
                                Html("<!doctype html><html><body><h2>Signed in to DeepAI Code</h2><p>You can close this tab and return to Polygate.</p></body></html>"),
                            ),
                            Err((code, _)) => (
                                StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
                                Html("<!doctype html><html><body><p>DeepAI sign-in failed. Return to Polygate and try again.</p></body></html>"),
                            ),
                        }
                    }
                }),
            );
            tokio::spawn(async move {
                let _ = axum::serve(l, app)
                    .with_graceful_shutdown(async {
                        let _ = rx.await;
                    })
                    .await;
            });
            (p, true, Some(Arc::new(Mutex::new(Some(tx)))))
        } else {
            (45_123, false, None)
        };

        let redirect_uri = format!("http://127.0.0.1:{port}/auth-callback");
        let auth_url = format!(
            "{origin}{DEEPAI_PATH_PREFIX}/desktop_auth/?code_challenge={challenge}&code_challenge_method=S256&port={port}&state={state}"
        );
        if let Ok(mut g) = self.active.lock() {
            *g = Some(DeepaiSession {
                id,
                state,
                verifier,
                auth_url,
                redirect_uri,
                port,
                callback_listening: listening,
                expires_at,
                status: "pending".to_owned(),
                error: String::new(),
                stop_tx: stop_slot,
            });
        }
        self.status()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn redeem_manual(
        &self,
        code: &str,
        cb_state: &str,
        client: &reqwest::Client,
        exit: &Exit,
        origin_override: Option<&str>,
        state_dir: &Path,
        pool: &PoolCoordinator,
    ) -> Result<Value, (u16, String)> {
        let id = self
            .active
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.id.clone()))
            .unwrap_or_default();
        if id.is_empty() {
            return Err((409, "No active DeepAI sign-in session.".to_owned()));
        }
        let raw_origin = origin_override
            .map(|s| s.trim().trim_end_matches('/'))
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_DEEPAI_ORIGIN);
        let origin = if raw_origin.eq_ignore_ascii_case("https://api2.deepai.org") {
            "https://api.deepai.org"
        } else {
            raw_origin
        };
        self.redeem(&id, code, cb_state, client, exit, origin, state_dir, pool)
            .await?;
        Ok(self.status())
    }

    #[allow(clippy::too_many_arguments)]
    async fn redeem(
        &self,
        sid: &str,
        code: &str,
        cb_state: &str,
        client: &reqwest::Client,
        exit: &Exit,
        origin: &str,
        state_dir: &Path,
        pool: &PoolCoordinator,
    ) -> Result<(), (u16, String)> {
        let verifier = {
            let mut g = self
                .active
                .lock()
                .map_err(|_| (500, "lock_failed".to_owned()))?;
            let Some(ref mut s) = *g else {
                return Err((409, "No active sign-in session.".to_owned()));
            };
            if s.id != sid || s.status != "pending" || now_ms() >= s.expires_at {
                return Err((
                    409,
                    "This sign-in link was already used or expired.".to_owned(),
                ));
            }
            if code.trim().is_empty()
                || (!cb_state.is_empty()
                    && (cb_state.len() != s.state.len()
                        || !bool::from(cb_state.as_bytes().ct_eq(s.state.as_bytes()))))
            {
                return Err((400, "Invalid DeepAI sign-in callback.".to_owned()));
            }
            s.status = "exchanging".to_owned();
            s.verifier.clone()
        };
        let v2_url = format!("{origin}{DEEPAI_PATH_PREFIX}/desktop_auth/exchange/v2/");
        let v1_url = format!("{origin}{DEEPAI_PATH_PREFIX}/desktop_auth/exchange/");
        let mut resp =
            native_exit_resolver::request_for_exit(client, exit, reqwest::Method::POST, &v2_url)
                .map_err(|e| (502, e))?
                .timeout(Duration::from_secs(25))
                .json(&json!({ "code": code.trim(), "code_verifier": verifier }))
                .send()
                .await
                .map_err(|e| (502, e.to_string()))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            resp = native_exit_resolver::request_for_exit(
                client,
                exit,
                reqwest::Method::POST,
                &v1_url,
            )
            .map_err(|e| (502, e))?
            .timeout(Duration::from_secs(25))
            .json(&json!({ "code": code.trim() }))
            .send()
            .await
            .map_err(|e| (502, e.to_string()))?;
        }
        if !resp.status().is_success() {
            let st = resp.status().as_u16();
            if let Ok(mut g) = self.active.lock()
                && let Some(ref mut s) = *g
                && s.id == sid
            {
                s.status = "failed".to_owned();
                s.error = format!("DeepAI login exchange failed (HTTP {st})");
            }
            return Err((502, format!("HTTP {st}")));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|_| (502, "bad_json".to_owned()))?;
        let api_key = body
            .get("api_key")
            .or_else(|| body.get("apiKey"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if api_key.is_empty() {
            return Err((502, "DeepAI returned no API key.".to_owned()));
        }
        let username = body
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or("DeepAI")
            .trim();
        let is_pro = body
            .get("is_pro")
            .or_else(|| body.get("isPro"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut acct = serde_json::Map::new();
        acct.insert(
            "id".into(),
            json!(uuid::Uuid::new_v4().simple().to_string()),
        );
        acct.insert("name".into(), json!(username));
        acct.insert("apiKey".into(), json!(api_key));
        acct.insert("isPro".into(), json!(is_pro));
        acct.insert("enabled".into(), json!(true));
        let mut saved_ok = false;
        if let Some(mut settings) = crate::storage::load_settings(state_dir) {
            let existing_id = settings
                .get("deepai")
                .and_then(|d| d.get("accounts"))
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|a| a.get("apiKey").and_then(Value::as_str) == Some(api_key.as_str()))
                        .and_then(|a| a.get("id").and_then(Value::as_str))
                        .map(str::to_owned)
                });
            if let Some(eid) = existing_id {
                acct.insert("id".into(), json!(eid));
            }
            if account_store::upsert_account(&mut settings, "deepai", &acct).is_ok() {
                let snap = settings.clone();
                if crate::storage::save_settings(state_dir, settings).is_ok() {
                    account_store::sync_into_pool(&snap, "deepai", pool);
                    saved_ok = true;
                }
            }
        }
        if !saved_ok {
            if let Ok(mut g) = self.active.lock()
                && let Some(ref mut s) = *g
                && s.id == sid
            {
                s.status = "failed".to_owned();
                s.error = "Failed to save DeepAI account to vault.".to_owned();
            }
            return Err((500, "save_failed".to_owned()));
        }
        if let Ok(mut g) = self.active.lock()
            && let Some(ref mut s) = *g
            && s.id == sid
        {
            s.status = "succeeded".to_owned();
            if let Some(slot) = s.stop_tx.take()
                && let Ok(mut tx) = slot.lock()
                && let Some(sender) = tx.take()
            {
                let _ = sender.send(());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;

    #[tokio::test]
    async fn deepai_login_pkce_callback_exchanges_and_enrolls_account() {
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
                "deepai": { "accounts": [] }
            }),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let app = Router::new().route(
            "/deepai_code/desktop_auth/exchange/v2/",
            post(|| async {
                axum::Json(
                    json!({ "api_key": "da-synth-key", "username": "alice", "is_pro": false }),
                )
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let hub = DeepaiLoginHub::default();
        let pool = PoolCoordinator::new(super::super::pool_coordinator::PoolConfig::default());
        let st = hub
            .start(
                reqwest::Client::new(),
                Exit::Direct {},
                Some(origin.clone()),
                state_dir,
                pool.clone(),
            )
            .await;
        assert_eq!(st["status"], "pending");
        assert!(st["callbackListening"].as_bool().unwrap());
        let auth_url = st["authUrl"].as_str().unwrap();
        let state = auth_url.split("state=").nth(1).unwrap();
        let port = st["port"].as_u64().unwrap();
        let cb = reqwest::get(format!(
            "http://127.0.0.1:{port}/auth-callback?code=c123&state={state}"
        ))
        .await
        .unwrap();
        assert_eq!(cb.status(), reqwest::StatusCode::OK);
        assert_eq!(hub.status()["status"], "succeeded");
        assert_eq!(pool.total_count(), 1);
    }
}
