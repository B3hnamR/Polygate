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

const MIN_ANSWER_TOKENS: u64 = 1024;
const THINKING_BUDGET: u64 = 4096;
const MIN_PLAIN_TOKENS: u64 = 512;
const MAX_OUTPUT_TOKENS: u64 = 131_072;

fn effective_max_tokens(requested: Option<u64>, reasoning: bool, ceiling: Option<u64>) -> u64 {
    let wanted = requested.filter(|&v| v > 0).unwrap_or(MAX_OUTPUT_TOKENS);
    let effective = if reasoning {
        wanted.max(MIN_ANSWER_TOKENS).saturating_add(THINKING_BUDGET)
    } else {
        wanted.max(MIN_PLAIN_TOKENS)
    };
    let cap = ceiling
        .filter(|&c| c > 0)
        .map_or(MAX_OUTPUT_TOKENS, |c| c.min(MAX_OUTPUT_TOKENS));
    effective.min(cap)
}

fn extract_text_content(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    let Some(parts) = content.as_array() else {
        return String::new();
    };
    parts
        .iter()
        .filter_map(|p| {
            p.as_str()
                .or_else(|| p.get("text").and_then(Value::as_str))
        })
        .collect::<Vec<_>>()
        .join("")
}

fn is_system_role(msg: &Value) -> bool {
    matches!(
        msg.get("role").and_then(Value::as_str),
        Some("system" | "developer")
    )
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

    #[cfg(test)]
    pub(super) fn set_loopback_chat_port(&self, port: u16) {
        self.identity.write().unwrap().chat_url =
            Some(format!("http://127.0.0.1:{port}/chat/completions"));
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

    /// Builds a clean whitelisted OpenCode wire payload matching `vendor/bridge/server.js`,
    /// injecting canonical tools, placeholder guidance, `<env>` harness block, and token budget.
    pub fn prepare_body(&self, mut body: Value, flat: bool) -> (Value, PreparedTools) {
        let model_id = body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let snap = self.snapshot();
        let facts = snap.model_facts(&model_id);
        let reasoning = facts.is_some_and(|f| f.reasoning)
            || body
                .get("reasoning_effort")
                .and_then(Value::as_str)
                .is_some_and(|e| !e.is_empty() && e != "none");
        let requested = body
            .get("max_output_tokens")
            .or_else(|| body.get("max_completion_tokens"))
            .or_else(|| body.get("max_tokens"))
            .and_then(Value::as_u64);
        let max_tokens =
            effective_max_tokens(requested, reasoning, facts.and_then(|f| f.output_limit));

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

        let mut out = serde_json::Map::new();
        out.insert("model".into(), json!(model_id));

        if flat {
            let mut input = body
                .get("input")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new()));
            if !prep.original_to_alias.is_empty()
                && let Some(items) = input.as_array_mut()
            {
                for item in items {
                    if item.get("type").and_then(Value::as_str) == Some("function_call")
                        && let Some(name) = item.get("name").and_then(Value::as_str)
                        && let Some(alias) = prep.original_to_alias.get(name)
                    {
                        item["name"] = json!(alias);
                    }
                }
            }
            out.insert("input".into(), input);
            out.insert("stream".into(), json!(true));
            out.insert("max_output_tokens".into(), json!(max_tokens));
            out.insert("tools".into(), Value::Array(prep.tools.clone()));
            let tool_choice = if prep.allowed_tools.is_empty() {
                json!("none")
            } else {
                body.get("tool_choice")
                    .filter(|v| !v.is_null() && *v != "none" && v["type"] != "none")
                    .cloned()
                    .unwrap_or_else(|| json!("auto"))
            };
            out.insert("tool_choice".into(), tool_choice);
            let existing = body
                .get("instructions")
                .and_then(Value::as_str)
                .unwrap_or("");
            let combined = if prep.placeholder_note.is_empty() {
                existing.to_owned()
            } else if existing.trim().is_empty() {
                prep.placeholder_note.clone()
            } else {
                format!("{}\n\n{}", existing.trim_end(), prep.placeholder_note)
            };
            let instructions = super::opencode_tool_defs::with_harness_env_block(&combined);
            out.insert("instructions".into(), Value::String(instructions));
            if let Some(t) = body.get("temperature").filter(|v| v.is_number()) {
                out.insert("temperature".into(), t.clone());
            }
            if let Some(tp) = body.get("top_p").filter(|v| v.is_number()) {
                out.insert("top_p".into(), tp.clone());
            }
            return (Value::Object(out), prep);
        }

        let mut messages: Vec<Value> = body
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        if !prep.placeholder_note.is_empty() {
            if let Some(first) = messages.first_mut().filter(|m| is_system_role(m)) {
                match first.get("content") {
                    Some(Value::String(s)) => {
                        let next = if s.is_empty() {
                            prep.placeholder_note.clone()
                        } else {
                            format!("{s}\n\n{}", prep.placeholder_note)
                        };
                        first["content"] = Value::String(next);
                    }
                    Some(Value::Array(_)) => {
                        if let Some(arr) = first.get_mut("content").and_then(Value::as_array_mut) {
                            arr.push(json!({
                                "type": "text",
                                "text": format!("\n\n{}", prep.placeholder_note),
                            }));
                        }
                    }
                    _ => {
                        messages.insert(
                            0,
                            json!({ "role": "system", "content": prep.placeholder_note }),
                        );
                    }
                }
            } else {
                messages.insert(
                    0,
                    json!({ "role": "system", "content": prep.placeholder_note }),
                );
            }
        }

        if let Some(sys) = messages.iter_mut().find(|m| is_system_role(m)) {
            match sys.get("content").cloned() {
                Some(Value::String(s)) => {
                    sys["content"] =
                        Value::String(super::opencode_tool_defs::with_harness_env_block(&s));
                }
                Some(Value::Array(parts)) => {
                    let text = extract_text_content(&Value::Array(parts.clone()));
                    let fixed = super::opencode_tool_defs::with_harness_env_block(&text);
                    if fixed != text {
                        let mut kept: Vec<Value> = parts
                            .into_iter()
                            .filter(|p| p.get("text").and_then(Value::as_str).is_none())
                            .collect();
                        kept.push(json!({ "type": "text", "text": fixed }));
                        sys["content"] = Value::Array(kept);
                    }
                }
                _ => {
                    sys["content"] = Value::String(super::opencode_tool_defs::default_env_tail());
                }
            }
        } else {
            messages.insert(
                0,
                json!({ "role": "system", "content": super::opencode_tool_defs::default_env_tail() }),
            );
        }

        out.insert("messages".into(), Value::Array(messages));
        out.insert("tools".into(), Value::Array(prep.tools.clone()));
        out.insert("stream".into(), json!(true));
        out.insert("stream_options".into(), json!({ "include_usage": true }));
        out.insert("max_completion_tokens".into(), json!(max_tokens));
        if let Some(t) = body.get("temperature").filter(|v| v.is_number()) {
            out.insert("temperature".into(), t.clone());
        }
        if let Some(tp) = body.get("top_p").filter(|v| v.is_number()) {
            out.insert("top_p".into(), tp.clone());
        }
        for key in ["stop", "response_format", "reasoning_effort", "tool_choice"] {
            if let Some(val) = body.get(key).filter(|v| !v.is_null()) {
                out.insert(key.into(), val.clone());
            }
        }
        (Value::Object(out), prep)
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
        #[cfg(test)]
        if opencode_runner::SINGLE_ATTEMPT.try_with(|_| ()).is_ok() {
            return Ok((resp, prep, retried_429));
        }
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
                if matches!(role, "system" | "developer") {
                    let text = extract_text_content(&content);
                    if !text.trim().is_empty() {
                        instructions.push(text);
                    }
                    continue;
                }
                if role == "tool" {
                    let call_id = m
                        .get("tool_call_id")
                        .and_then(Value::as_str)
                        .unwrap_or("call_0");
                    let output = extract_text_content(&content);
                    input_items.push(json!({
                        "type": "function_call_output",
                        "call_id": call_id,
                        "output": output,
                    }));
                    continue;
                }
                if role == "assistant"
                    && let Some(calls) = m.get("tool_calls").and_then(Value::as_array)
                {
                    let text = extract_text_content(&content);
                    if !text.is_empty() {
                        input_items.push(json!({ "role": "assistant", "content": text }));
                    }
                    for tc in calls {
                        let fn_obj = tc.get("function").unwrap_or(tc);
                        let call_id = tc.get("id").and_then(Value::as_str).unwrap_or("call_0");
                        let name = fn_obj.get("name").and_then(Value::as_str).unwrap_or("");
                        let args = match fn_obj.get("arguments") {
                            Some(Value::String(s)) => s.clone(),
                            Some(v) => v.to_string(),
                            None => "{}".to_owned(),
                        };
                        input_items.push(json!({
                            "type": "function_call",
                            "call_id": call_id,
                            "name": name,
                            "arguments": args,
                        }));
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
        for key in ["temperature", "top_p", "tool_choice"] {
            if let Some(val) = body.get(key).filter(|v| !v.is_null()) {
                resp_body.insert(key.into(), val.clone());
            }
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
            prep.alias_to_original.clone(),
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

    #[test]
    fn bridge_schema_does_not_grant_tool_permissions() {
        let svc = OpenCodeService::new(ServiceConfig::default());
        let mut doc = json!({"model":"fixture","messages":[{"role":"user","content":"hi"}]});
        for flat in [false, true] {
            let (_, prep) = svc.prepare_body(doc.clone(), flat);
            assert!(prep.allowed_tools.is_empty());
        }
        doc["tools"] = json!([{"type":"function","function":{"name":"weather","parameters":{"type":"object"}}}]);
        for flat in [false, true] {
            let (_, prep) = svc.prepare_body(doc.clone(), flat);
            assert_eq!(prep.allowed_tools.len(), 1);
            assert_eq!(prep.allowed_tools["weather"], "weather");
        }
        doc["tool_choice"] = json!("none");
        assert!(svc.prepare_body(doc, false).1.allowed_tools.is_empty());
    }

    #[test]
    fn prepare_body_whitelists_sets_budget_and_patches_env_everywhere() {
        let svc = OpenCodeService::new(ServiceConfig::default());

        let (chat, _) = svc.prepare_body(
            json!({
                "model": "deepseek-v4.1-flash-free",
                "messages": [{ "role": "user", "content": "hi" }],
                "parallel_tool_calls": false,
                "metadata": { "k": "v" },
                "store": false,
                "user": "anon"
            }),
            false,
        );
        assert!(chat.get("parallel_tool_calls").is_none());
        assert!(chat.get("metadata").is_none());
        assert!(chat.get("store").is_none());
        assert!(chat.get("user").is_none());
        assert!(chat["max_completion_tokens"].as_u64().unwrap() >= MIN_PLAIN_TOKENS);
        assert_eq!(chat["stream"], true);
        assert_eq!(chat["stream_options"]["include_usage"], true);
        let chat_sys = chat["messages"][0]["content"].as_str().unwrap();
        assert!(chat_sys.starts_with(super::super::opencode_tool_defs::HARNESS_IDENTITY));
        assert!(chat_sys.contains("Working directory:"));

        let (patched, _) = svc.prepare_body(
            json!({
                "model": "deepseek-v4.1-flash-free",
                "messages": [
                    { "role": "developer", "content": "Intro\n<env>\n  Platform: win32\n</env>" },
                    { "role": "user", "content": "hi" }
                ]
            }),
            false,
        );
        assert_eq!(patched["messages"].as_array().unwrap().len(), 2);
        let dev_text = patched["messages"][0]["content"].as_str().unwrap();
        assert_eq!(dev_text.matches("<env>").count(), 1);
        assert!(dev_text.contains("Working directory:"));
        assert!(dev_text.contains("Platform: win32"));

        let (arr_sys, _) = svc.prepare_body(
            json!({
                "model": "deepseek-v4.1-flash-free",
                "messages": [
                    { "role": "system", "content": [{ "type": "text", "text": "Sys\n<env>\n  Platform: linux\n</env>" }] },
                    { "role": "user", "content": "hi" }
                ]
            }),
            false,
        );
        assert_eq!(arr_sys["messages"].as_array().unwrap().len(), 2);
        let arr_text = extract_text_content(&arr_sys["messages"][0]["content"]);
        assert_eq!(arr_text.matches("<env>").count(), 1);
        assert!(arr_text.contains("Working directory:"));

        let (flat, _) = svc.prepare_body(
            json!({
                "model": "muse-ember-1.1-free",
                "instructions": "Be brief.",
                "input": [{ "role": "user", "content": "hi" }],
                "metadata": { "drop": true },
                "store": false
            }),
            true,
        );
        assert!(flat.get("metadata").is_none());
        assert!(flat.get("store").is_none());
        assert!(flat["max_output_tokens"].as_u64().unwrap() >= MIN_PLAIN_TOKENS);
        let inst = flat["instructions"].as_str().unwrap();
        assert!(inst.starts_with(super::super::opencode_tool_defs::HARNESS_IDENTITY));
        assert!(inst.contains("<env>"));
        assert!(inst.contains("Working directory:"));
    }

    #[tokio::test]
    #[ignore = "live OpenCode Free check against opencode.ai"]
    async fn live_opencode_free_direct_reply() {
        let svc = OpenCodeService::new(ServiceConfig::default());
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0u64, |d| d.as_millis() as u64);
        use crate::gateway::{native_reply, native_tool_guard::ToolGuard};
        use std::time::Duration;
        let send = svc.send_chat(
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
        );
        let (resp, prep, retried) = tokio::time::timeout(
            Duration::from_secs(60),
            opencode_runner::SINGLE_ATTEMPT.scope((), send),
        )
        .await
        .expect("Direct request timed out")
        .expect("Direct transport failed");
        assert!(!retried);
        let status = resp.status();
        eprintln!("Direct HTTP {status}");
        if !status.is_success() {
            let bytes = axum::body::to_bytes(resp.into_body(), 256 * 1024).await.unwrap_or_default();
            let limit = crate::gateway::native_routing::opencode_free_limit(&String::from_utf8_lossy(&bytes));
            panic!("Direct HTTP {status}, free usage limit reported={limit}");
        }
        let guard = ToolGuard::new(prep.allowed_tools);
        let (reply, _) = native_reply::collect(
            resp.into_body(),
            native_reply::Observer::new(1, Some(guard)),
            Duration::from_secs(45),
        ).await;
        let reply = reply.expect("Direct stream failed");
        let choice = &reply["choices"][0];
        let answer = choice["message"]["content"].as_str().unwrap_or("").trim();
        assert_eq!(choice["finish_reason"], "stop");
        assert!(!answer.is_empty(), "Direct response was empty");
        eprintln!("Direct completed, answer={:?}", answer.chars().take(40).collect::<String>());
    }
}
