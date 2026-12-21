//! Native Rust proxy-pool import, removal, source list, and source test endpoints
//! extracted from `native_net_misc_routes.rs` to keep modules under 1,000 lines.
use super::native_server::StandaloneState;
use super::proxy_pool;
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

async fn read_json(body: Body) -> Result<Value, Response> {
    let bytes = axum::body::to_bytes(body, 2 * 1024 * 1024)
        .await
        .map_err(|_| bad_req("too_large"))?;
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&bytes).map_err(|_| bad_req("bad_json"))
}

fn bad_req(msg: &str) -> Response {
    super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    match (method, path) {
        (&Method::POST, "/admin/proxies/import") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let mut added = 0usize;
            let mut candidates: Vec<String> = Vec::new();
            if let Some(text) = val.get("text").and_then(Value::as_str) {
                for line in text.lines() {
                    let t = line.trim();
                    if !t.is_empty() && !t.starts_with('#') {
                        candidates.push(t.to_owned());
                    }
                }
            }
            if let Some(arr) = val.get("proxies").and_then(Value::as_array) {
                for item in arr {
                    if let Some(u) = item.as_str() {
                        candidates.push(u.trim().to_owned());
                    }
                }
            }
            let existing: std::collections::HashSet<String> = state
                .proxies
                .list()
                .into_iter()
                .map(|p| p.url)
                .collect();
            for u in candidates {
                if !existing.contains(&u)
                    && proxy_pool::validate_proxy_url(&u).is_ok()
                    && state
                        .proxies
                        .add(format!("px-{}", uuid::Uuid::new_v4().simple()), &u)
                        .is_ok()
                {
                    added += 1;
                }
            }
            if added > 0 {
                let _ = state
                    .proxies
                    .save_to_file(&state.backend.state_dir.join("proxy-pool.json"));
            }
            Some(ok_json(
                json!({ "ok": true, "imported": added, "added": added }),
            ))
        }
        (&Method::GET, "/admin/proxies/sources") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let lists = s.get("proxyLists").and_then(Value::as_object);
            let builtin = lists
                .and_then(|l| l.get("builtin"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let sources = lists
                .and_then(|l| l.get("sources"))
                .or_else(|| s.get("proxySources"))
                .cloned()
                .unwrap_or_else(|| json!([]));
            Some(ok_json(json!({
                "builtin": builtin,
                "builtinCount": 0,
                "sources": sources,
            })))
        }
        (&Method::POST, "/admin/proxies/remove") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let mut removed_count = 0usize;
            if val.get("all").and_then(Value::as_bool) == Some(true) {
                for p in state.proxies.list() {
                    if state.proxies.remove(&p.id) {
                        removed_count += 1;
                    }
                }
            } else if let Some(urls) = val.get("urls").and_then(Value::as_array) {
                let set: std::collections::HashSet<&str> =
                    urls.iter().filter_map(Value::as_str).collect();
                for p in state.proxies.list() {
                    if set.contains(p.url.as_str()) && state.proxies.remove(&p.id) {
                        removed_count += 1;
                    }
                }
            } else if let Some(id) = val.get("id").and_then(Value::as_str)
                && state.proxies.remove(id)
            {
                removed_count = 1;
            }
            if removed_count > 0 {
                let _ = state
                    .proxies
                    .save_to_file(&state.backend.state_dir.join("proxy-pool.json"));
            }
            Some(ok_json(json!({ "ok": true, "removed": removed_count })))
        }
        (&Method::POST, "/admin/proxies/sources") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            let builtin = val
                .get("builtin")
                .and_then(Value::as_bool)
                .or_else(|| {
                    settings
                        .get("proxyLists")
                        .and_then(|l| l.get("builtin"))
                        .and_then(Value::as_bool)
                })
                .unwrap_or(true);
            let sources = val
                .get("sources")
                .cloned()
                .or_else(|| {
                    settings
                        .get("proxyLists")
                        .and_then(|l| l.get("sources"))
                        .cloned()
                })
                .unwrap_or_else(|| json!([]));
            if let Some(root) = settings.as_object_mut() {
                root.insert(
                    "proxyLists".into(),
                    json!({ "builtin": builtin, "sources": sources }),
                );
            }
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                ));
            }
            Some(ok_json(json!({
                "builtin": builtin,
                "builtinCount": 0,
                "sources": sources,
            })))
        }
        (&Method::POST, "/admin/proxies/sources/test") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let target = val.get("url").and_then(Value::as_str).unwrap_or("");
            let parsed = match url::Url::parse(target) {
                Ok(u) if matches!(u.scheme(), "http" | "https") => u,
                _ => return Some(bad_req("invalid_url")),
            };
            match state
                .backend
                .client
                .get(parsed)
                .timeout(std::time::Duration::from_secs(10))
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let text = resp.text().await.unwrap_or_default();
                    let mut by_proto = serde_json::Map::new();
                    let mut sample = Vec::new();
                    let mut count = 0usize;
                    for raw in text.lines() {
                        let line = raw.trim();
                        if line.is_empty() || line.starts_with('#') {
                            continue;
                        }
                        if proxy_pool::validate_proxy_url(line).is_ok() {
                            count += 1;
                            if sample.len() < 5 {
                                sample.push(json!(line));
                            }
                            let proto = line
                                .split("://")
                                .next()
                                .unwrap_or("http")
                                .to_ascii_lowercase();
                            let prev = by_proto.get(&proto).and_then(Value::as_u64).unwrap_or(0);
                            by_proto.insert(proto, json!(prev + 1));
                        }
                    }
                    Some(ok_json(json!({
                        "count": count,
                        "byProtocol": Value::Object(by_proto),
                        "error": if (200..300).contains(&status) { "" } else { "HTTP error" },
                        "sample": sample,
                    })))
                }
                Err(e) => Some(ok_json(json!({
                    "count": 0,
                    "byProtocol": {},
                    "error": e.to_string(),
                    "sample": [],
                }))),
            }
        }
        (&Method::GET, "/admin/surfshark/keys") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let sf = s.get("surfshark");
            let has_priv = sf
                .and_then(|x| x.get("privateKey"))
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty());
            let pub_key = sf
                .and_then(|x| x.get("publicKey"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let addr = sf
                .and_then(|x| x.get("address"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let keys: Vec<Value> = sf
                .and_then(|x| x.get("keys"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|k| {
                            let mut c = k.clone();
                            if let Some(o) = c.as_object_mut()
                                && o.get("privateKey")
                                    .and_then(Value::as_str)
                                    .is_some_and(|v| !v.is_empty())
                            {
                                o.insert("privateKey".into(), json!("••••••••"));
                            }
                            c
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(ok_json(json!({
                "configured": has_priv,
                "privateKey": if has_priv { "••••••••" } else { "" },
                "publicKey": pub_key,
                "address": addr,
                "keys": keys,
            })))
        }
        (&Method::POST, "/admin/surfshark/keys") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(root) = settings.as_object_mut() {
                let sf = root.entry("surfshark").or_insert_with(|| json!({}));
                if let (Some(dst), Some(src)) = (sf.as_object_mut(), val.as_object()) {
                    for k in ["privateKey", "publicKey", "address"] {
                        if let Some(v) = src.get(k) {
                            if k == "privateKey" && v.as_str() == Some("••••••••") {
                                continue;
                            }
                            dst.insert(k.to_owned(), v.clone());
                        }
                    }
                }
            }
            let status_doc = super::native_vpn_status::surfshark_status(state, &settings);
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                ));
            }
            Some(ok_json(status_doc))
        }
        (&Method::POST, "/admin/surfshark/keys/remove") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
                return Some(bad_req("no_settings"));
            };
            if let Some(sf) = settings.get_mut("surfshark").and_then(Value::as_object_mut) {
                if id.is_empty() {
                    sf.remove("privateKey");
                    sf.remove("publicKey");
                    sf.remove("address");
                }
                if let Some(arr) = sf.get_mut("keys").and_then(Value::as_array_mut) {
                    arr.retain(|k| k.get("id").and_then(Value::as_str) != Some(id));
                }
            }
            if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
                return Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                ));
            }
            Some(ok_json(json!({ "ok": true })))
        }
        _ => None,
    }
}
