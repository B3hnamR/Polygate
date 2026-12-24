//! Unified native Rust OpenCode Free service combining handshake, catalog discovery,
//! tool fingerprint injection, BoringSSL transport, session LRU, and reactive 403/426 retry.
//! Replaces `vendor/bridge/server.js` + `identity.js` for Bun-free execution.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::opencode_catalog::{self, CATALOG_FALLBACK_URL, CATALOG_URL};
use super::opencode_handshake::{self, ATOM_URL, ReleaseInfo, UPDATE_API_BASE};
use super::opencode_identity::{
    DEFAULT_CHAT_URL, DEFAULT_MODELS_URL, DEFAULT_RESPONSES_URL, IdentityState,
};
use super::opencode_runner::{self, RequestSpec};
use super::opencode_sessions::SessionCache;
use super::opencode_tools::{self, PreparedTools};
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};

#[derive(Clone)]
pub struct ServiceConfig {
    pub update_api_base: String,
    pub atom_url: String,
    pub catalog_url: String,
    pub catalog_fallback_url: String,
    pub channel: String,
    pub major_pin: Option<String>,
    pub cache_file: Option<PathBuf>,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            update_api_base: UPDATE_API_BASE.to_owned(),
            atom_url: ATOM_URL.to_owned(),
            catalog_url: CATALOG_URL.to_owned(),
            catalog_fallback_url: CATALOG_FALLBACK_URL.to_owned(),
            channel: "latest".to_owned(),
            major_pin: None,
            cache_file: None,
        }
    }
}

pub struct OpenCodeService {
    config: ServiceConfig,
    identity: RwLock<IdentityState>,
    last_release: Mutex<Option<ReleaseInfo>>,
    sessions: Mutex<SessionCache>,
    fingerprint_defs: BTreeMap<String, Value>,
}

fn clone_exit(exit: &Exit) -> Exit {
    match exit {
        Exit::Direct {} => Exit::Direct {},
        Exit::Proxy { url } => Exit::Proxy { url: url.clone() },
        Exit::Relay { url, key, avoid } => Exit::Relay {
            url: url.clone(),
            key: key.clone(),
            avoid: avoid.clone(),
        },
    }
}

impl OpenCodeService {
    pub fn new(config: ServiceConfig) -> Self {
        let initial = config
            .cache_file
            .as_deref()
            .and_then(|p| IdentityState::load(p).ok())
            .unwrap_or_else(|| IdentityState {
                version: "2.6.7".to_owned(),
                user_agent: "opencode/latest/2.6.7/cli".to_owned(),
                chat_url: Some(DEFAULT_CHAT_URL.to_owned()),
                responses_url: Some(DEFAULT_RESPONSES_URL.to_owned()),
                models_url: Some(DEFAULT_MODELS_URL.to_owned()),
                ..Default::default()
            });
        let fingerprint_defs = super::opencode_tool_defs::default_tools();
        Self {
            config,
            identity: RwLock::new(initial),
            last_release: Mutex::new(None),
            sessions: Mutex::new(SessionCache::default()),
            fingerprint_defs,
        }
    }

    pub fn snapshot(&self) -> IdentityState {
        self.identity.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn active_free_models(&self) -> Vec<String> {
        let snap = self.snapshot();
        let mut ids: Vec<String> = snap
            .models
            .values()
            .filter(|m| m.free && !m.deprecated && m.is_chat)
            .map(|m| m.id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Runs update handshake + catalog discovery over BoringSSL and persists the updated cache.
    pub async fn refresh(&self, exit: Exit) -> (ReleaseInfo, bool) {
        let current = self.snapshot();
        let prev = self.last_release.lock().ok().and_then(|g| g.clone());
        let release = opencode_handshake::resolve_release(
            &self.config.update_api_base,
            &self.config.atom_url,
            &self.config.channel,
            &current.version,
            &current.user_agent,
            self.config.major_pin.as_deref(),
            clone_exit(&exit),
            prev.as_ref(),
        )
        .await;
        if let Ok(mut guard) = self.last_release.lock() {
            *guard = Some(release.clone());
        }

        let catalog = match opencode_catalog::fetch_catalog(
            &self.config.catalog_url,
            clone_exit(&exit),
            &current.user_agent,
        )
        .await
        {
            Ok(snap) => Some(snap),
            Err(_) => opencode_catalog::fetch_catalog(
                &self.config.catalog_fallback_url,
                exit,
                &current.user_agent,
            )
            .await
            .ok(),
        };

        let mut next = current;
        if let Some(ref ver) = release.version
            && !ver.is_empty()
        {
            next.version = ver.clone();
            next.user_agent = format!("opencode/{}/{ver}/cli", self.config.channel);
        }
        let catalog_updated = catalog.is_some();
        if let Some(snap) = catalog {
            opencode_catalog::apply_snapshot(&mut next, snap);
        }
        if let Some(ref path) = self.config.cache_file {
            let _ = next.save_atomic(path);
        }
        if let Ok(mut guard) = self.identity.write() {
            *guard = next;
        }
        (release, catalog_updated)
    }

    /// Injects required `read` anchor tool and placeholder guidance into an outgoing body.
    pub fn prepare_body(&self, mut body: Value, flat: bool) -> (Value, PreparedTools) {
        let client_tools: Vec<Value> = body
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut prep = opencode_tools::prepare_tools_with_fingerprint(
            &client_tools,
            &self.fingerprint_defs,
            flat,
        );
        opencode_tools::apply_client_choice(&mut body, &mut prep);
        if let Some(obj) = body.as_object_mut() {
            // Match `vendor/bridge/server.js` 2.6.x CLI shape: `max_completion_tokens`,
            // `stream: true`, and `stream_options: { include_usage: true }`.
            if !flat {
                if let Some(mt) = obj.remove("max_tokens") {
                    obj.entry("max_completion_tokens").or_insert(mt);
                }
                obj.insert("stream".into(), json!(true));
                obj.entry("stream_options")
                    .or_insert_with(|| json!({ "include_usage": true }));
            }
            obj.insert("tools".into(), Value::Array(prep.tools.clone()));
            if flat {
                if !prep.placeholder_note.is_empty() {
                    let existing = obj
                        .get("instructions")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let next = if existing.is_empty() {
                        prep.placeholder_note.clone()
                    } else {
                        format!("{existing}\n\n{}", prep.placeholder_note)
                    };
                    obj.insert("instructions".into(), Value::String(next));
                }
            } else {
                let msgs = obj
                    .entry("messages")
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(arr) = msgs.as_array_mut() {
                    let has_env = arr.iter().any(|m| {
                        m.get("role").and_then(Value::as_str) == Some("system")
                            && m.get("content")
                                .and_then(Value::as_str)
                                .is_some_and(|c| c.contains("<env>"))
                    });
                    let mut parts = Vec::new();
                    if !has_env {
                        parts.push(super::opencode_tool_defs::default_env_tail());
                    }
                    if !prep.placeholder_note.is_empty() {
                        parts.push(prep.placeholder_note.clone());
                    }
                    if !parts.is_empty() {
                        let note = parts.join("\n\n");
                        if let Some(sys) = arr.iter_mut().find(|m| {
                            m.get("role").and_then(Value::as_str) == Some("system")
                                && m.get("content").and_then(Value::as_str).is_some()
                        }) {
                            let prev = sys
                                .get("content")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            if let Some(mobj) = sys.as_object_mut() {
                                mobj.insert(
                                    "content".into(),
                                    Value::String(if prev.is_empty() {
                                        note
                                    } else {
                                        format!("{prev}\n\n{note}")
                                    }),
                                );
                            }
                        } else {
                            arr.insert(0, json!({ "role": "system", "content": note }));
                        }
                    }
                }
            }
        }
        (body, prep)
    }

    /// Executes an OpenCode Free chat request via BoringSSL with 429 session rotation
    /// and a single reactive identity refresh + retry on 403/426 CLI gate errors.
    pub async fn send_chat(
        &self,
        exit: Exit,
        client_kind: &str,
        project_id: &str,
        incoming_headers: BTreeMap<String, String>,
        body: Value,
        now_ms: u64,
    ) -> Result<(Response, PreparedTools, bool), StatusCode> {
        let resolved_project = if project_id.is_empty() || project_id == "polygate" {
            super::opencode_framing::project_id_for_cwd()
        } else {
            project_id.to_owned()
        };
        let (prepared_body, prep) = self.prepare_body(body, false);
        let snap = self.snapshot();
        let url = snap
            .chat_url
            .clone()
            .unwrap_or_else(|| DEFAULT_CHAT_URL.to_owned());
        let (resp, _sid, retried_429) = opencode_runner::send_chat_with_retry(
            &snap,
            &self.sessions,
            RequestSpec {
                url,
                exit: clone_exit(&exit),
                client_kind: client_kind.to_owned(),
                project_id: resolved_project.clone(),
                user_agent: snap.user_agent.clone(),
                incoming_headers: incoming_headers.clone(),
                body: prepared_body.clone(),
                now_ms,
            },
        )
        .await?;

        let status = resp.status().as_u16();
        if status != 403 && status != 426 {
            return Ok((resp, prep, retried_429));
        }
        let err_bytes = axum::body::to_bytes(resp.into_body(), 256 * 1024)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let err_text = String::from_utf8_lossy(&err_bytes);
        let err_type = serde_json::from_slice::<Value>(&err_bytes)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("type"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        if !opencode_handshake::is_cli_gate_error(status, &err_type, &err_text) {
            let mut rebuilt = Response::new(axum::body::Body::from(err_bytes));
            *rebuilt.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN);
            return Ok((rebuilt, prep, retried_429));
        }

        // Reactive upgrade: refresh identity once and replay the request with the new UA.
        let _ = self.refresh(clone_exit(&exit)).await;
        let fresh = self.snapshot();
        let url = fresh
            .chat_url
            .clone()
            .unwrap_or_else(|| DEFAULT_CHAT_URL.to_owned());
        let (retry_resp, _, _) = opencode_runner::send_chat_with_retry(
            &fresh,
            &self.sessions,
            RequestSpec {
                url,
                exit,
                client_kind: client_kind.to_owned(),
                project_id: resolved_project,
                user_agent: fresh.user_agent.clone(),
                incoming_headers,
                body: prepared_body,
                now_ms,
            },
        )
        .await?;
        Ok((retry_resp, prep, true))
    }

    /// Sends a model request, automatically translating chat payloads to OpenAI Responses API
    /// when the cached catalog declares `recommended_api == "responses"`.
    pub async fn send_model_chat(
        &self,
        exit: Exit,
        client_kind: &str,
        project_id: &str,
        incoming_headers: BTreeMap<String, String>,
        body: Value,
        now_ms: u64,
    ) -> Result<(Response, PreparedTools, bool), StatusCode> {
        let model_id = body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let snap = self.snapshot();
        let use_responses = snap
            .model_facts(&model_id)
            .and_then(|f| f.recommended_api.as_deref())
            == Some("responses");
        if !use_responses {
            return self
                .send_chat(exit, client_kind, project_id, incoming_headers, body, now_ms)
                .await;
        }
        let resolved_project = if project_id.is_empty() || project_id == "polygate" {
            super::opencode_framing::project_id_for_cwd()
        } else {
            project_id.to_owned()
        };
        let mut resp_body = serde_json::Map::new();
        resp_body.insert("model".into(), json!(model_id));
        resp_body.insert("stream".into(), json!(true));
        if let Some(mt) = body
            .get("max_completion_tokens")
            .or_else(|| body.get("max_tokens"))
        {
            resp_body.insert("max_output_tokens".into(), mt.clone());
        }
        let mut instructions = Vec::new();
        let mut input_items = Vec::new();
        if let Some(msgs) = body.get("messages").and_then(Value::as_array) {
            for m in msgs {
                let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
                let content = m.get("content").cloned().unwrap_or(Value::Null);
                if role == "system" {
                    if let Some(s) = content.as_str() {
                        instructions.push(s.to_owned());
                    }
                    continue;
                }
                input_items.push(json!({ "role": role, "content": content }));
            }
        }
        if !instructions.is_empty() {
            resp_body.insert("instructions".into(), json!(instructions.join("\n\n")));
        }
        resp_body.insert("input".into(), Value::Array(input_items));
        if let Some(tools) = body.get("tools") {
            resp_body.insert("tools".into(), tools.clone());
        }
        let (prepared_body, prep) = self.prepare_body(Value::Object(resp_body), true);
        let url = snap
            .responses_url
            .clone()
            .unwrap_or_else(|| DEFAULT_RESPONSES_URL.to_owned());
        let (resp, _sid, retried_429) = opencode_runner::send_chat_with_retry(
            &snap,
            &self.sessions,
            RequestSpec {
                url,
                exit,
                client_kind: client_kind.to_owned(),
                project_id: resolved_project,
                user_agent: snap.user_agent.clone(),
                incoming_headers,
                body: prepared_body,
                now_ms,
            },
        )
        .await?;
        let status = resp.status();
        if !status.is_success() {
            return Ok((resp, prep, retried_429));
        }
        let raw_bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024 * 1024)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let raw_text = String::from_utf8_lossy(&raw_bytes);
        let mut tx = super::opencode_sse::ResponsesSseTranslator::new(
            format!("chatcmpl-{}", uuid::Uuid::new_v4().simple()),
            model_id,
            now_ms / 1000,
            BTreeMap::new(),
        );
        let mut sse_out = String::new();
        for line in raw_text.lines() {
            if let Some(data) = line.strip_prefix("data:")
                && let Ok(frames) = tx.push_data(data)
            {
                for f in frames {
                    sse_out.push_str(&f);
                }
            }
        }
        let mut rebuilt = Response::new(axum::body::Body::from(sse_out));
        *rebuilt.status_mut() = StatusCode::OK;
        rebuilt.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("text/event-stream; charset=utf-8"),
        );
        Ok((rebuilt, prep, retried_429))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        extract::Request,
        http::HeaderMap,
        routing::{get, post},
    };
    use flate2::read::GzDecoder;
    use std::io::Read as _;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn refreshes_on_426_gate_error_and_replays_with_updated_ua() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("identity.json");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = calls.clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let chat_url = format!("{base}/chat");
        let chat_url_c = chat_url.clone();

        let app = Router::new()
            .route(
                "/update/latest/cli/npm",
                get(|| async { axum::Json(json!({ "version": "2.9.0", "minimum": true })) }),
            )
            .route(
                "/catalog",
                get(move || {
                    let _ = chat_url_c.clone();
                    async move {
                        axum::Json(json!({
                            "opencode": {
                                "models": {
                                    "glm-5.3-flash": { "type": "chat", "free": true }
                                }
                            }
                        }))
                    }
                }),
            )
            .route(
                "/chat",
                post(move |headers: HeaderMap, req: Request| {
                    let calls = calls_c.clone();
                    async move {
                        let n = calls.fetch_add(1, Ordering::SeqCst);
                        let ua = headers["user-agent"].to_str().unwrap().to_owned();
                        let raw = axum::body::to_bytes(req.into_body(), 1024 * 1024)
                            .await
                            .unwrap();
                        let mut plain = String::new();
                        GzDecoder::new(raw.as_ref())
                            .read_to_string(&mut plain)
                            .unwrap();
                        assert!(plain.contains("\"name\":\"read\""));
                        if n == 0 {
                            assert!(ua.contains("2.6.7"));
                            (
                                StatusCode::UPGRADE_REQUIRED,
                                r#"{"error":{"type":"UpgradeRequired"}}"#,
                            )
                        } else {
                            assert!(ua.contains("2.9.0"));
                            (StatusCode::OK, r#"{"id":"ok"}"#)
                        }
                    }
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = OpenCodeService::new(ServiceConfig {
            update_api_base: format!("{base}/update"),
            atom_url: format!("{base}/missing.atom"),
            catalog_url: format!("{base}/catalog"),
            catalog_fallback_url: format!("{base}/catalog"),
            channel: "latest".into(),
            major_pin: None,
            cache_file: Some(cache.clone()),
        });
        // Point chat_url at our loopback server.
        svc.identity.write().unwrap().chat_url = Some(chat_url);

        let (resp, prep, retried) = svc
            .send_chat(
                Exit::Direct {},
                "cli",
                "proj-1",
                BTreeMap::new(),
                json!({ "model": "glm-5.3-flash", "messages": [{ "role": "user", "content": "hi" }] }),
                1000,
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(retried);
        assert_eq!(prep.appended.len(), 12);
        assert!(prep.appended.iter().any(|n| n == "read"));
        assert!(prep.appended.iter().any(|n| n == "shell"));
        assert_eq!(svc.snapshot().version, "2.9.0");
        assert_eq!(svc.active_free_models(), vec!["glm-5.3-flash"]);
        assert!(cache.is_file());
    }

    #[tokio::test]
    #[ignore = "live OpenCode Free check against opencode.ai"]
    async fn live_opencode_free_direct_reply() {
        let svc = OpenCodeService::new(ServiceConfig::default());
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0u64, |d| d.as_millis() as u64);
        let (resp, prep, _) = svc
            .send_chat(
                Exit::Direct {},
                "cli",
                "polygate",
                BTreeMap::new(),
                json!({
                    "model": "deepseek-v4.1-flash-free",
                    "messages": [{ "role": "user", "content": "Reply with just OK" }],
                    "max_tokens": 64
                }),
                now_ms,
            )
            .await
            .expect("live send_chat failed");
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 256 * 1024)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&bytes);
        eprintln!(
            "LIVE status={status} tools={} body_head={}",
            prep.tools.len(),
            &text[..text.len().min(300)]
        );
        assert_eq!(status, StatusCode::OK, "unexpected live response: {text}");
    }
}
