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

fn generate_pkce() -> Option<(String, String)> {
    let mut raw = [0u8; 32];
    SystemRandom::new().fill(&mut raw).ok()?;
    let verifier = b64url_encode(&raw);
    let challenge = b64url_encode(digest(&SHA256, verifier.as_bytes()).as_ref());
    Some((verifier, challenge))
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
    account: Option<Value>,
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
        let mut out = json!({
            "id": self.id,
            "running": matches!(status, "pending" | "exchanging"),
            "status": status,
            "authUrl": self.auth_url,
            "redirectUri": self.redirect_uri,
            "port": self.port,
            "callbackListening": self.callback_listening,
            "expiresAt": self.expires_at,
            "error": self.error,
        });
        if let (Some(acct), Some(obj)) = (self.account.as_ref(), out.as_object_mut()) {
            obj.insert("account".into(), acct.clone());
        }
        out
    }
}

fn retryable_exchange_status(status: u16) -> bool {
    matches!(status, 409 | 500 | 502 | 503 | 504)
}

fn clip_err(raw: &str, max_chars: usize) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect()
}

#[derive(Clone, Default)]
pub struct DeepaiLoginHub {
    active: Arc<Mutex<Option<DeepaiSession>>>,
}

impl DeepaiLoginHub {
    fn fail_session(&self, sid: &str, msg: String) {
        if let Ok(mut g) = self.active.lock()
            && let Some(ref mut s) = *g
            && s.id == sid
            && s.status != "cancelled"
        {
            s.status = "failed".to_owned();
            s.error = clip_err(&msg, 300);
            if let Some(slot) = s.stop_tx.take()
                && let Ok(mut tx) = slot.lock()
                && let Some(sender) = tx.take()
            {
                let _ = sender.send(());
            }
        }
    }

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
        let mut state_bytes = [0u8; 32];
        let Some((verifier, challenge)) = generate_pkce()
            .filter(|_| SystemRandom::new().fill(&mut state_bytes).is_ok())
        else {
            return json!({"running":false, "status":"failed", "error":"Unable to initialize DeepAI sign-in."});
        };
        let id = uuid::Uuid::new_v4().simple().to_string();
        let mut state = String::with_capacity(64);
        for b in state_bytes {
            use std::fmt::Write;
            write!(state, "{b:02x}").expect("writing to a string");
        }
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
                            .redeem(&sid, code, cb_state, true, &client, &exit, &origin, &state_dir, &pool)
                            .await
                        {
                            Ok(()) => (
                                StatusCode::OK,
                                Html("<!doctype html><html><body><h2>Signed in to DeepAI Code</h2><p>You can close this tab and return to Polygate.</p></body></html>"),
                            ),
                            Err((code, _)) => (
                                StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
                                Html("<!doctype html><html><body><p>DeepAI sign-in failed. Return to Polygate to see the error details and try again.</p></body></html>"),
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
                account: None,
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
        self.redeem(&id, code, cb_state, false, client, exit, origin, state_dir, pool)
            .await?;
        Ok(self.status())
    }

    #[allow(clippy::too_many_arguments)]
    async fn redeem(
        &self,
        sid: &str,
        code: &str,
        cb_state: &str,
        require_state: bool,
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
                || code.len() > 4096
                || (require_state && cb_state.is_empty())
                || (!cb_state.is_empty()
                    && (cb_state.len() != s.state.len()
                        || !bool::from(cb_state.as_bytes().ct_eq(s.state.as_bytes()))))
            {
                return Err((400, "Invalid DeepAI sign-in callback.".to_owned()));
            }
            s.status = "exchanging".to_owned();
            s.verifier.clone()
        };
        let clean_code = code.trim();
        let payload = if verifier.is_empty() {
            json!({ "code": clean_code })
        } else {
            json!({ "code": clean_code, "code_verifier": verifier })
        };
        let v2_url = format!("{origin}{DEEPAI_PATH_PREFIX}/desktop_auth/exchange/v2/");
        let v1_url = format!("{origin}{DEEPAI_PATH_PREFIX}/desktop_auth/exchange/");
        let mut recoverable = !verifier.is_empty();
        let mut status: u16 = 500;
        let mut resp_body = String::new();

        for attempt in 0..=4u64 {
            let cancelled = self
                .active
                .lock()
                .ok()
                .is_some_and(|g| g.as_ref().is_some_and(|s| s.id == sid && s.status == "cancelled"));
            if cancelled {
                return Err((499, "Sign-in cancelled".to_owned()));
            }
            let target_url = if recoverable { &v2_url } else { &v1_url };
            let req = match native_exit_resolver::request_for_exit(
                client,
                exit,
                reqwest::Method::POST,
                target_url,
            ) {
                Ok(r) => r,
                Err(e) => {
                    let msg = format!("DeepAI login exchange failed: {e}");
                    self.fail_session(sid, msg.clone());
                    return Err((502, msg));
                }
            };
            let sent = req
                .timeout(Duration::from_secs(25))
                .header(reqwest::header::USER_AGENT, "node")
                .header(reqwest::header::ACCEPT, "*/*")
                .json(&payload)
                .send()
                .await;
            let resp = match sent {
                Ok(r) => r,
                Err(e) => {
                    if recoverable && attempt < 2 {
                        let wait_ms = (500 * (attempt + 1)).min(2_000);
                        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                        continue;
                    }
                    let msg = format!("DeepAI login exchange failed: {}", clip_err(&e.to_string(), 200));
                    self.fail_session(sid, msg.clone());
                    return Err((502, msg));
                }
            };
            let st = resp.status().as_u16();
            if recoverable && attempt == 0 && st == 404 {
                recoverable = false;
                continue;
            }
            if recoverable && attempt < 2 && retryable_exchange_status(st) {
                let wait_ms = (500 * (attempt + 1)).min(2_000);
                tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                continue;
            }
            status = st;
            resp_body = resp.text().await.unwrap_or_default();
            break;
        }
        if !(200..300).contains(&status) {
            let snippet = clip_err(&resp_body, 200);
            let msg = if snippet.is_empty() {
                format!("DeepAI login exchange failed (HTTP {status})")
            } else {
                format!("DeepAI login exchange failed (HTTP {status}): {snippet}")
            };
            self.fail_session(sid, msg.clone());
            let out_code = if (400..500).contains(&status) { status } else { 502 };
            return Err((out_code, msg));
        }
        let body: Value = match serde_json::from_str(&resp_body) {
            Ok(v) => v,
            Err(_) => {
                let msg = "Failed to parse DeepAI login exchange response".to_owned();
                self.fail_session(sid, msg.clone());
                return Err((502, msg));
            }
        };
        let api_key = body
            .get("api_key")
            .or_else(|| body.get("apiKey"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if api_key.is_empty() || api_key.bytes().any(|b| b.is_ascii_whitespace()) {
            let msg = "DeepAI login exchange response did not contain a valid API key".to_owned();
            self.fail_session(sid, msg.clone());
            return Err((502, msg));
        }
        let raw_user = body
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let username = if raw_user.is_empty() {
            let tail: String = api_key.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
            format!("DeepAI …{tail}")
        } else {
            raw_user.to_owned()
        };
        let is_pro = body
            .get("is_pro")
            .or_else(|| body.get("isPro"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let acct_id = uuid::Uuid::new_v4().simple().to_string();
        let mut acct = serde_json::Map::new();
        acct.insert("id".into(), json!(acct_id));
        acct.insert("name".into(), json!(username));
        acct.insert("apiKey".into(), json!(api_key));
        acct.insert("isPro".into(), json!(is_pro));
        acct.insert("enabled".into(), json!(true));
        acct.insert("group".into(), json!("default"));
        acct.insert("status".into(), json!("unknown"));
        acct.insert("addedAt".into(), json!(now_ms()));
        acct.insert("machineId".into(), json!(uuid::Uuid::new_v4().to_string()));
        acct.insert("source".into(), json!("oauth"));
        let mut saved_ok = false;
        let mut public_acct: Option<Value> = None;
        if let Some(mut settings) = crate::storage::load_settings(state_dir) {
            if let Some(existing) = settings
                .get("deepai")
                .and_then(|d| d.get("accounts"))
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|a| a.get("apiKey").and_then(Value::as_str) == Some(api_key.as_str()))
                })
            {
                for field in ["id", "group", "addedAt", "machineId"] {
                    if let Some(v) = existing.get(field)
                        && !v.is_null()
                        && v.as_str().is_none_or(|s| !s.is_empty())
                    {
                        acct.insert(field.into(), v.clone());
                    }
                }
                if let Some(src) = existing.get("source").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    acct.insert("source".into(), json!(src));
                }
            }
            if account_store::upsert_account(&mut settings, "deepai", &acct).is_ok() {
                let snap = settings.clone();
                if crate::storage::save_settings(state_dir, settings).is_ok() {
                    account_store::sync_into_pool(&snap, "deepai", pool);
                    let mut pub_map = acct.clone();
                    pub_map.remove("apiKey");
                    public_acct = Some(Value::Object(pub_map));
                    saved_ok = true;
                }
            }
        }
        if !saved_ok {
            self.fail_session(sid, "Failed to save DeepAI account to vault.".to_owned());
            return Err((500, "save_failed".to_owned()));
        }
        if let Ok(mut g) = self.active.lock()
            && let Some(ref mut s) = *g
            && s.id == sid
        {
            s.status = "succeeded".to_owned();
            s.error.clear();
            s.account = public_acct;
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

    #[test]
    fn deepai_pkce_uses_random_url_safe_verifiers_and_s256() {
        let (verifier, challenge) = generate_pkce().unwrap();
        assert_ne!(verifier, generate_pkce().unwrap().0);
        for value in [&verifier, &challenge] {
            assert_eq!(value.len(), 43);
            assert!(value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')));
        }
        let encoded = challenge.replace('-', "+").replace('_', "/") + "=";
        let decoded = crate::gateway::deepai_http::decode_base64(&encoded).unwrap();
        assert_eq!(decoded, digest(&SHA256, verifier.as_bytes()).as_ref());
    }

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
        assert_eq!(state.len(), 64);
        assert!(state.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(auth_url.contains("code_challenge_method=S256"));
        assert_eq!(st["running"], true);
        let parsed = url::Url::parse(auth_url).unwrap();
        assert_eq!(parsed.path(), "/deepai_code/desktop_auth/");
        assert_eq!(parsed.query_pairs().map(|(k,_)| k.into_owned()).collect::<Vec<_>>(),
            ["code_challenge", "code_challenge_method", "port", "state"]);
        let bad = reqwest::get(format!("http://127.0.0.1:{}/auth-callback?code=c123&state=wrong", st["port"]))
            .await.unwrap();
        assert_eq!(bad.status(), reqwest::StatusCode::BAD_REQUEST);
        assert_eq!(hub.status()["status"], "pending");
        let port = st["port"].as_u64().unwrap();
        let cb = reqwest::get(format!(
            "http://127.0.0.1:{port}/auth-callback?code=c123&state={state}"
        ))
        .await
        .unwrap();
        assert_eq!(cb.status(), reqwest::StatusCode::OK);
        assert_eq!(hub.status()["status"], "succeeded");
        assert_eq!(pool.total_count(), 1);
        assert!(hub.status()["account"]["machineId"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(hub.status()["account"]["source"], "oauth");
        assert_eq!(hub.status()["account"]["group"], "default");
    }

    #[tokio::test]
    async fn deepai_login_v2_404_falls_back_to_v1_with_code_verifier_and_records_errors() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::write(state_dir.join("vault.key"), [0x78u8; 32]).unwrap();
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
        let app = Router::new()
            .route(
                "/deepai_code/desktop_auth/exchange/v2/",
                post(|| async { (StatusCode::NOT_FOUND, "not found") }),
            )
            .route(
                "/deepai_code/desktop_auth/exchange/",
                post(|axum::Json(body): axum::Json<Value>| async move {
                    let has_verifier = body
                        .get("code_verifier")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                    if !has_verifier {
                        return (
                            StatusCode::BAD_REQUEST,
                            axum::Json(json!({ "error": "missing code_verifier" })),
                        );
                    }
                    if body.get("code").and_then(Value::as_str) == Some("bad") {
                        return (
                            StatusCode::BAD_REQUEST,
                            axum::Json(json!({ "error": "invalid code" })),
                        );
                    }
                    (
                        StatusCode::OK,
                        axum::Json(
                            json!({ "api_key": "da-v1-key", "username": "bob", "is_pro": true }),
                        ),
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
                state_dir.clone(),
                pool.clone(),
            )
            .await;
        let state = st["authUrl"].as_str().unwrap().split("state=").nth(1).unwrap();
        let port = st["port"].as_u64().unwrap();
        let cb = reqwest::get(format!(
            "http://127.0.0.1:{port}/auth-callback?code=ok&state={state}"
        ))
        .await
        .unwrap();
        assert_eq!(cb.status(), reqwest::StatusCode::OK);
        assert_eq!(hub.status()["status"], "succeeded");
        assert_eq!(hub.status()["account"]["isPro"], true);
        assert_eq!(pool.total_count(), 1);

        // Second login returning HTTP 400 records failed status + upstream message.
        let st2 = hub
            .start(
                reqwest::Client::new(),
                Exit::Direct {},
                Some(origin),
                state_dir,
                pool,
            )
            .await;
        let state2 = st2["authUrl"].as_str().unwrap().split("state=").nth(1).unwrap();
        let port2 = st2["port"].as_u64().unwrap();
        let cb2 = reqwest::get(format!(
            "http://127.0.0.1:{port2}/auth-callback?code=bad&state={state2}"
        ))
        .await
        .unwrap();
        assert_eq!(cb2.status(), reqwest::StatusCode::BAD_REQUEST);
        let status2 = hub.status();
        assert_eq!(status2["status"], "failed");
        assert_eq!(status2["running"], false);
        let err = status2["error"].as_str().unwrap_or("");
        assert!(err.contains("HTTP 400") && err.contains("invalid code"), "unexpected err: {err}");
    }
}

#[cfg(test)]
#[path = "login_exchange_tests.rs"]
mod exchange_tests;
