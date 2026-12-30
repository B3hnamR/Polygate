//! Secondary native Rust `/admin/*` endpoints for events, diagnostics, bulk account
//! import/export/delete, MCP upstream tool sync, HTTPS validation, proxy checks, and webhooks.
#![allow(dead_code)]
use super::account_store;
use super::native_https::{self, HttpsConfig};
use super::native_mcp_client;
use super::native_provider_import;
use super::native_server::StandaloneState;
use super::proxy_pool;
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

async fn read_json(body: Body) -> Result<Value, Response> {
    let bytes = axum::body::to_bytes(body, 2 * 1024 * 1024)
        .await
        .map_err(|_| {
            super::direct::json_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({ "error": "too_large" }),
            )
        })?;
    serde_json::from_slice(&bytes).map_err(|_| {
        super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": "bad_json" }))
    })
}

fn bad_req(msg: &str) -> Response {
    super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

fn pool_for<'a>(
    state: &'a StandaloneState,
    provider: &str,
) -> Option<&'a super::pool_coordinator::PoolCoordinator> {
    match provider {
        "zai" => Some(&state.providers.zai.pool),
        "qwenwork" => Some(&state.providers.qwenwork.pool),
        "workbuddy" => Some(&state.providers.workbuddy.pool),
        "deepai" => Some(&state.providers.deepai.pool),
        "freebuff" => Some(&state.providers.freebuff.pool),
        _ => None,
    }
}

struct EventPage {
    entries: Vec<Value>,
    events: Vec<super::native_diagnostics::LogEvent>,
    levels: Value,
    sources: Vec<Value>,
    limit: usize,
    live: bool,
}

fn filter_events(state: &StandaloneState, query: &str) -> EventPage {
    let param = |key: &str| {
        query.split('&').find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            (k == key).then(|| {
                url::form_urlencoded::parse(format!("v={v}").as_bytes())
                    .map(|(_, val)| val.into_owned())
                    .next()
                    .unwrap_or_else(|| v.to_owned())
            })
        })
    };
    let level_set: std::collections::HashSet<String> = param("level")
        .map(|s| {
            s.split(',')
                .map(|t| t.trim().to_ascii_lowercase())
                .filter(|t| !t.is_empty() && t != "all")
                .map(|t| if t == "warning" { "warn".to_owned() } else { t })
                .collect()
        })
        .unwrap_or_default();
    let level_set = level_set.into_iter().filter(|l| matches!(l.as_str(), "info" | "warn" | "error")).collect::<std::collections::HashSet<_>>();
    let source_set: std::collections::HashSet<String> = param("source")
        .map(|s| {
            s.split(',')
                .map(|t| t.trim().to_ascii_lowercase())
                .filter(|t| !t.is_empty() && t != "all")
                .collect()
        })
        .unwrap_or_default();
    let q_f = param("q")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let from_ms = param("from").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let to_ms = param("to").and_then(|s| s.parse::<u64>().ok());
    let after_id = param("after").and_then(|s| s.parse::<u64>().ok());
    let before_id = param("before").and_then(|s| s.parse::<u64>().ok());
    let limit = param("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(200)
        .clamp(1, 500);
    let raw = state.events.query(None, None, usize::MAX);
    let mut levels = serde_json::Map::new();
    let mut source_counts = std::collections::BTreeMap::<String, u64>::new();
    let mut entries = Vec::new();
    let mut filtered_events = Vec::new();
    for (i, e) in raw.iter().enumerate() {
        let entry_id = if e.id > 0 { e.id } else { (raw.len() - i) as u64 };
        let lvl = if e.level == "warning" {
            "warn"
        } else {
            e.level.as_str()
        };
        if e.ts_ms < from_ms || to_ms.is_some_and(|end| e.ts_ms > end) {
            continue;
        }
        let mut detail = json!({});
        if let Some(status) = e.status { detail["status"] = json!(status); }
        if let Some(provider) = &e.provider { detail["provider"] = json!(provider); }
        if q_f.as_deref().is_some_and(|q| {
            !e.message.to_ascii_lowercase().contains(q)
                && !e.tag.to_ascii_lowercase().contains(q)
                && !detail.to_string().to_ascii_lowercase().contains(q)
        }) {
            continue;
        }
        let next = levels.get(lvl).and_then(Value::as_u64).unwrap_or(0) + 1;
        levels.insert(lvl.to_owned(), json!(next));
        *source_counts.entry(e.tag.clone()).or_default() += 1;
        if after_id.is_some_and(|aid| entry_id <= aid) {
            continue;
        }
        if before_id.is_some_and(|bid| entry_id >= bid) {
            continue;
        }
        if !level_set.is_empty() && !level_set.contains(lvl) {
            continue;
        }
        if !source_set.is_empty() && !source_set.contains(&e.tag.to_ascii_lowercase()) {
            continue;
        }
        entries.push(json!({
            "id": entry_id,
            "time": e.ts_ms,
            "level": lvl,
            "source": e.tag,
            "message": e.message,
            "detail": detail,
        }));
        filtered_events.push(e.clone());
    }
    let sources: Vec<Value> = source_counts
        .into_iter()
        .map(|(source, count)| json!({ "source": source, "count": count }))
        .collect();
    EventPage { entries, events: filtered_events, levels: Value::Object(levels), sources, limit, live: after_id.is_some() }
}

pub fn events_json(state: &StandaloneState, query: &str) -> Response {
    let EventPage { mut entries, mut events, levels, sources, limit, live } = filter_events(state, query);
    let total = entries.len();
    let more = total > limit;
    // A live poll advances to the first returned ID. Page from the oldest
    // unseen entry so a burst larger than the limit cannot skip the middle.
    if live && more {
        entries.drain(..total - limit);
        events.drain(..total - limit);
    } else {
        entries.truncate(limit);
        events.truncate(limit);
    }
    ok_json(json!({
        "entries": entries,
        "events": events,
        "more": more,
        "levels": levels,
        "sources": sources,
        "total": total,
    }))
}

pub fn events_export_response(state: &StandaloneState, query: &str) -> Response {
    let is_txt = query.split('&').any(|kv| kv == "format=txt");
    let mut entries = filter_events(state, query).entries;
    entries.reverse();
    let stamp = now_ms();
    let mut resp = if is_txt {
        let text: String = entries
            .iter()
            .map(|e| {
                format!(
                    "[{}] {} {} {}\n",
                    e.get("time").and_then(Value::as_u64).unwrap_or(0),
                    e.get("level").and_then(Value::as_str).unwrap_or("info").to_ascii_uppercase(),
                    e.get("source").and_then(Value::as_str).unwrap_or(""),
                    e.get("message").and_then(Value::as_str).unwrap_or(""),
                )
            })
            .collect();
        let mut r = Response::new(Body::from(text));
        r.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        r.headers_mut().insert(
            axum::http::header::CONTENT_DISPOSITION,
            axum::http::HeaderValue::from_str(&format!("attachment; filename=\"polygate-logs-{stamp}.txt\"")).unwrap(),
        );
        r
    } else {
        let ndjson = entries
            .iter()
            .filter_map(|e| serde_json::to_string(e).ok())
            .collect::<Vec<_>>()
            .join("\n");
        let mut r = Response::new(Body::from(ndjson));
        r.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/x-ndjson; charset=utf-8"),
        );
        r.headers_mut().insert(
            axum::http::header::CONTENT_DISPOSITION,
            axum::http::HeaderValue::from_str(&format!("attachment; filename=\"polygate-logs-{stamp}.ndjson\"")).unwrap(),
        );
        r
    };
    *resp.status_mut() = StatusCode::OK;
    resp
}

pub fn route_preview_json(state: &StandaloneState, req_val: &Value) -> Response {
    use super::native_routing::{Needs, dispatch_candidates};
    use super::route_selector::Strategy;

    let asked = req_val
        .get("model")
        .or_else(|| req_val.pointer("/request/model"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto")
        .to_owned();
    let from_request = if let Some(body) = req_val.get("request").filter(|b| !b.is_null()) {
        let protocol = req_val["protocol"].as_str().unwrap_or("chat");
        let mut body = body.clone();
        if !body.is_object() {
            return bad_req("A request object is required");
        }
        body["model"] = json!(asked);
        match crate::protocol::input::normalize(protocol, body) {
            Ok(chat) => Some(super::native_routing::needs_of(&chat)),
            Err(crate::protocol::input::Issue::Invalid(msg)) => return bad_req(&msg),
            Err(_) => return bad_req("Unsupported request protocol"),
        }
    } else {
        None
    };
    let needs_tools = req_val
        .get("tools")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let needs_images = req_val
        .get("images")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let needs_tokens = req_val.get("tokens").and_then(Value::as_u64).unwrap_or(0);
    let needs = from_request.unwrap_or(Needs {
        tools: needs_tools,
        images: needs_images,
        tokens: needs_tokens,
    });
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let mut notes: Vec<String> = Vec::new();
    let key_id = req_val
        .get("keyId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut key_name: Value = Value::Null;
    let mut selected_key: Option<super::native_keys::ClientKey> = None;
    if let Some(kid) = key_id {
        let Some(kval) = settings
            .get("keys")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|k| k.get("id").and_then(Value::as_str) == Some(kid))
            })
        else {
            return super::direct::json_response(
                StatusCode::NOT_FOUND,
                json!({ "error": "Key not found" }),
            );
        };
        let parsed = super::native_keys::ClientKey::read(kval);
        key_name = json!(
            kval.get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(kid)
        );
        if kval.get("enabled").and_then(Value::as_bool) == Some(false) {
            notes.push("This client key is switched off.".to_owned());
        }
        selected_key = Some(parsed);
    }

    let strategy = settings
        .get("strategy")
        .and_then(Value::as_str)
        .map(Strategy::parse)
        .unwrap_or(Strategy::Single);
    let mut provider_names = std::collections::HashMap::<String, String>::new();
    let mut enabled = Vec::new();
    if let Some(arr) = settings.get("providers").and_then(Value::as_array) {
        for p in arr {
            let pid = p.get("id").and_then(Value::as_str).unwrap_or("");
            if pid.is_empty() {
                continue;
            }
            let pname = p
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(pid);
            provider_names.insert(pid.to_owned(), pname.to_owned());
            if p.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
                enabled.push(pid.to_owned());
            }
        }
    }
    let refs: Vec<&str> = enabled.iter().map(String::as_str).collect();
    let now = now_ms() as f64;
    let all = state.models.all();
    let canonical = super::native_routing::resolve_alias(&asked, &settings, &all);
    let all_usable = state.models.usable_for_providers(&refs, now);
    let mut skipped: Vec<Value> = Vec::new();
    let mut usable = Vec::new();
    for m in all_usable {
        if let Some(k) = &selected_key
            && !k.may_use(&m.id, &m.upstream_id)
        {
            skipped
                .push(json!({ "id": m.id, "reason": "this client key does not allow that model" }));
            continue;
        }
        usable.push(m);
    }
    let checked = usable.len() + skipped.len();
    let (order, is_chain) = dispatch_candidates(
        &settings,
        &usable,
        Some(canonical),
        needs,
        strategy,
        &state.selector.preview(),
        now,
    );
    for (id, reason) in
        super::native_routing::capability_skips(&settings, &asked, &usable, &order, needs)
    {
        let reason = super::native_routing::preview_reason(reason, needs);
        skipped.push(json!({"id":id,"reason":reason}));
    }
    let kind = if is_chain {
        "chain"
    } else if matches!(asked.as_str(), "auto" | "auto:smart" | "auto:fast") {
        "auto"
    } else {
        "model"
    };
    let mut first_model = None;
    let mut attempts = 0;
    let mut steps: Vec<Value> = order
        .iter()
        .map(|c| {
            let provider = provider_names
                .get(&c.provider_id)
                .map(String::as_str)
                .unwrap_or(&c.provider_id);
            let cfg = settings["providers"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|p| p["id"] == c.provider_id)
                .unwrap_or(&Value::Null);
            let plan = super::native_route_plan::plan(
                &settings,
                cfg,
                cfg["kind"].as_str().unwrap_or(&c.provider_id),
                now as u64,
                &super::native_route_plan::SPREAD_CURSOR,
                &c.id,
                true,
            );
            match plan {
                Err(reason) => {
                    json!({"model":c.id,"provider":provider,"status":"skip","reason":format!("its configured route is unavailable: {reason}")})
                }
                Ok(ids) => {
                    let id = &ids[0];
                    let name = settings["routes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|r| r["id"] == id.as_str())
                        .and_then(|r| r["name"].as_str())
                        .unwrap_or(id);
                    let status = if first_model.is_none() {
                        first_model = Some(c);
                        "try"
                    } else {
                        "backup"
                    };
                    json!({"model":c.id,"provider":provider,"status":status,"via":name,
                        "reason":"Eligible under current strategy"})
                }
            }
        })
        .take_while(|step| {
            if kind == "auto" && attempts == 3 {
                return false;
            }
            if step["status"] != "skip" {
                attempts += 1;
            }
            true
        })
        .take(if kind == "auto" { usize::MAX } else { 12 })
        .collect();
    if kind == "model" {
        skipped.retain(|s| s["id"] == canonical);
        if steps.is_empty() && skipped.is_empty() {
            let reason = if settings["chains"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|c| c["name"] == asked && c["enabled"] == false)
            {
                "This chain is switched off"
            } else if all.iter().any(|m| m.id == canonical) {
                "This model or its provider is unavailable"
            } else {
                "PolyGate does not know this model"
            };
            skipped.push(json!({"id":canonical,"reason":reason}));
        }
    }
    if kind == "chain" {
        let members = settings["chains"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["name"] == asked)
            .and_then(|c| c["models"].as_array())
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        let mut explicit = Vec::new();
        let mut has_auto = false;
        for member in members {
            if matches!(member, "auto" | "auto:fast" | "auto:smart") {
                has_auto = true;
                continue;
            }
            explicit.push(super::native_routing::resolve_alias(
                member, &settings, &all,
            ));
        }
        if !has_auto {
            let mut seen = std::collections::HashSet::new();
            steps = explicit
                .iter()
                .take(12)
                .map(|&id| {
                    let reason = if !seen.insert(id) {
                        "Duplicate model in this chain"
                    } else if let Some(step) = steps.iter().find(|s| s["model"] == id) {
                        return step.clone();
                    } else if let Some(skip) = skipped.iter().find(|s| s["id"] == id) {
                        skip["reason"].as_str().unwrap_or_default()
                    } else {
                        "Model unavailable or resting after errors"
                    };
                    json!({"model":id,"provider":"-","status":"skip","reason":reason})
                })
                .collect();
            skipped = steps
                .iter()
                .filter(|s| s["status"] == "skip")
                .map(|s| json!({"id":s["model"],"reason":s["reason"]}))
                .collect();
        }
    }
    for s in skipped.iter().take(5) {
        let sid = s.get("id").and_then(Value::as_str).unwrap_or("");
        let reason = s.get("reason").and_then(Value::as_str).unwrap_or("");
        if !steps
            .iter()
            .any(|v| v["model"] == sid && v["status"] == "skip")
        {
            steps.push(json!({
                "model": sid,
                "provider": "-",
                "status": "skip",
                "reason": reason,
            }));
        }
        notes.push(format!("Skipped {sid}: {reason}"));
    }
    if kind == "auto" {
        if steps.len() > 25 {
            // Keep the first viable model visible even after many unavailable routes.
            if let Some(i) = steps.iter().position(|row| row["status"] == "try")
                && i >= 25
            {
                steps.swap(24, i);
            }
            steps.truncate(25);
        }
        skipped.truncate(25);
        if checked > steps.len() {
            notes.push(format!("{} more models were checked.", checked - steps.len()));
        }
    }
    let summary = if let Some(first) = first_model {
        let via = steps
            .iter()
            .find(|s| s["status"] == "try")
            .and_then(|s| s["via"].as_str())
            .unwrap_or(&first.provider_id);
        format!("Would try {} first, through {via}.", first.id)
    } else {
        "No model can take this request right now.".to_owned()
    };
    ok_json(json!({
        "request": asked,
        "kind": kind,
        "key": key_name,
        "needs": { "tools": needs.tools, "images": needs.images, "tokens": needs.tokens },
        "steps": steps,
        "notes": notes,
        "summary": summary,
        "sent": false,
        "candidates": order,
        "skipped": skipped,
    }))
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    match (method, path) {
        (&Method::GET, "/admin/events") => Some(events_json(state, "")),
        (&Method::POST, "/admin/events/clear") => {
            state.events.clear();
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::POST, "/admin/accounts/import") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let provider = val.get("provider").and_then(Value::as_str).unwrap_or("");
            let raw = val.get("raw").and_then(Value::as_str).unwrap_or("");
            let parsed = native_provider_import::parse_bulk_accounts(raw, provider);
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let mut imported = 0usize;
            for acct in &parsed.accounts {
                if account_store::upsert_account(&mut settings, provider, acct).is_ok() {
                    imported += 1;
                }
            }
            let snapshot_for_pool = settings.clone();
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                ));
            }
            if let Some(pool) = pool_for(state, provider) {
                account_store::sync_into_pool(&snapshot_for_pool, provider, pool);
            }
            Some(ok_json(json!({
                "ok": true,
                "imported": imported,
                "skipped": parsed.skipped,
                "duplicates": parsed.duplicates,
            })))
        }
        (&Method::POST, "/admin/accounts/export") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let provider = val.get("provider").and_then(Value::as_str).unwrap_or("");
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            match account_store::export_accounts(&settings, provider) {
                Ok(out) => Some(account_store::no_store_json(StatusCode::OK, out)),
                Err(e) => Some(bad_req(e)),
            }
        }
        (&Method::POST, "/admin/accounts/delete") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let provider = val.get("provider").and_then(Value::as_str).unwrap_or("");
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Err(e) = account_store::delete_account(&mut settings, provider, id) {
                return Some(bad_req(e));
            }
            let snapshot_for_pool = settings.clone();
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                ));
            }
            if let Some(pool) = pool_for(state, provider) {
                account_store::sync_into_pool(&snapshot_for_pool, provider, pool);
            }
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::POST, "/admin/mcp/sync") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(url) = state.mcp.server_url(id) else {
                return Some(bad_req("missing_server_url"));
            };
            let client = match super::mcp_exit::saved(state, id) {
                Ok(client) => client,
                Err(message) => return Some(bad_req(&message)),
            };
            match native_mcp_client::sync_http_server_tools(
                &client,
                &state.mcp,
                id,
                &url,
            )
            .await
            {
                Ok(count) => Some(ok_json(json!({ "ok": true, "tools": count }))),
                Err(e) => Some(bad_req(&e)),
            }
        }
        (&Method::POST, "/admin/https/validate") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Ok(cfg) = serde_json::from_value::<HttpsConfig>(val) else {
                return Some(bad_req("invalid_https_config"));
            };
            match native_https::validate_https_config(&cfg) {
                Ok(()) => Some(ok_json(json!({ "ok": true }))),
                Err(e) => Some(bad_req(e)),
            }
        }
        (&Method::POST, "/admin/proxy/check") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let url = val.get("url").and_then(Value::as_str).unwrap_or("");
            match proxy_pool::validate_proxy_url(url) {
                Ok(()) => Some(ok_json(json!({ "ok": true }))),
                Err(e) => Some(bad_req(e)),
            }
        }
        (&Method::POST, "/admin/notify/test") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let body_url = val
                .get("webhookUrl")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && *s != "••••••••");
            let saved_url = settings
                .get("notify")
                .and_then(|n| n.get("webhookUrl"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let url = body_url.unwrap_or(saved_url);
            if url.is_empty() {
                return Some(bad_req("Save a webhook URL first"));
            }
            match state
                .notifier
                .send_webhook(url, "test", "PolyGate test", "Native webhook OK", now_ms())
                .await
            {
                Ok(sent) => {
                    super::native_notifications::record_notice(
                        &state.backend.state_dir,
                        "Test notification",
                        "Webhook test sent from PolyGate.",
                        "info",
                        "webhook-test",
                        0,
                        now_ms(),
                    );
                    Some(ok_json(json!({ "ok": true, "sent": sent })))
                }
                Err(super::native_notifications::WebhookError::Invalid(reason)) => Some(bad_req(reason)),
                Err(super::native_notifications::WebhookError::Delivery(message)) => Some(
                    super::direct::json_response(
                        StatusCode::BAD_GATEWAY,
                        json!({"error":{"type":"upstream_error","message":message}}),
                    ),
                ),
            }
        }
        (&Method::POST, "/admin/discover") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let provider_id = val
                .get("providerId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let base_url = val.get("baseUrl").and_then(Value::as_str).unwrap_or("");
            let api_key = val.get("apiKey").and_then(Value::as_str);
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            if let Some(pid) = provider_id
                && !base_url.is_empty()
            {
                let route_id = val.get("routeId").and_then(Value::as_str).or_else(|| {
                    settings
                        .get("providers")
                        .and_then(Value::as_array)
                        .and_then(|arr| {
                            arr.iter()
                                .find(|p| p.get("id").and_then(Value::as_str) == Some(pid))
                                .and_then(|p| p.get("routeId").and_then(Value::as_str))
                        })
                });
                let exit = match super::native_exit_resolver::resolve_scoped_exit(
                    &settings,
                    route_id,
                    &state.proxies,
                    now_ms(),
                    super::native_exit_resolver::catalog_scope(&settings, pid),
                ) {
                    Ok((_, e)) => e,
                    Err(e) => return Some(bad_req(&e)),
                };
                let res = if pid == "kilo" {
                    super::native_catalog_sync::sync_kilo_models_via_exit(
                        &state.backend.client,
                        &exit,
                        &state.models,
                        base_url,
                        api_key,
                        &super::native_catalog_sync::kilo_selection(&settings),
                    )
                    .await
                } else {
                    super::native_catalog_sync::sync_openai_compat_models_via_exit(
                        &state.backend.client,
                        &exit,
                        &state.models,
                        pid,
                        base_url,
                        api_key,
                        None,
                        None,
                    )
                    .await
                };
                return Some(match res {
                    Ok(count) => ok_json(json!({ "ok": true, "models": count })),
                    Err(e) => bad_req(&e),
                });
            }
            let (count, errors) = super::native_catalog_sync::sync_from_settings(
                &state.backend.client,
                &state.providers,
                &state.models,
                &state.proxies,
                &settings,
                provider_id,
                now_ms(),
            )
            .await;
            let summary = if errors.is_empty() {
                format!("Discovered {count} models")
            } else {
                format!("Discovered {count} models ({})", errors.join("; "))
            };
            state.events.push(super::native_diagnostics::LogEvent {
                id: 0,
                ts_ms: now_ms(),
                level: if errors.is_empty() { "info" } else { "warn" }.into(),
                tag: "catalog".into(),
                message: summary.clone(),
                status: None,
                provider: provider_id.map(str::to_owned),
            });
            Some(ok_json(json!({
                "ok": true,
                "models": count,
                "errors": errors,
                "summary": summary,
            })))
        }
        _ => super::native_ui_dispatch::try_handle(state, method, path, body).await,
    }
}
