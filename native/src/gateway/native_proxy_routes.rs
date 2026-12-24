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

fn is_private_host(host: &str) -> bool {
    let h = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
    if h.is_empty() {
        return true;
    }
    #[cfg(test)]
    if h == "127.0.0.1" || h == "::1" || h == "localhost" {
        return false;
    }
    if h == "localhost" || h.ends_with(".local") {
        return true;
    }
    if let Ok(ip) = h.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || v4.is_multicast()
            }
            std::net::IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified() || v6.is_multicast(),
        };
    }
    false
}

fn normalize_proxy_candidate(raw: &str, default_proto: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains("://") {
        return trimmed.to_owned();
    }
    if !trimmed.contains('@') {
        let parts: Vec<&str> = trimmed.split(':').collect();
        if parts.len() == 4
            && !parts[0].is_empty()
            && parts[1].parse::<u16>().is_ok()
            && !parts[2].is_empty()
        {
            return format!(
                "{default_proto}://{}:{}@{}:{}",
                parts[2], parts[3], parts[0], parts[1]
            );
        }
    }
    format!("{default_proto}://{trimmed}")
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
            let proto = val
                .get("proto")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| matches!(s.as_str(), "http" | "https" | "socks4" | "socks5" | "socks5h"))
                .unwrap_or_else(|| "http".to_owned());
            let mut added = 0usize;
            let mut candidates: Vec<String> = Vec::new();
            if let Some(text) = val.get("text").and_then(Value::as_str) {
                for line in text.lines() {
                    let t = line.trim();
                    if !t.is_empty() && !t.starts_with('#') {
                        candidates.push(normalize_proxy_candidate(t, &proto));
                    }
                }
            }
            if let Some(arr) = val.get("proxies").and_then(Value::as_array) {
                for item in arr {
                    if let Some(u) = item.as_str() {
                        let t = u.trim();
                        if !t.is_empty() {
                            candidates.push(normalize_proxy_candidate(t, &proto));
                        }
                    }
                }
            }
            if let Some(list_url) = val.get("url").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                let Ok(parsed) = url::Url::parse(list_url) else {
                    return Some(bad_req("invalid_url"));
                };
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Some(bad_req("invalid_url"));
                }
                if is_private_host(parsed.host_str().unwrap_or("")) {
                    return Some(bad_req("blocked_private_host"));
                }
                if let Ok(resp) = state
                    .backend
                    .client
                    .get(parsed)
                    .timeout(std::time::Duration::from_secs(12))
                    .send()
                    .await
                    && resp.status().is_success()
                {
                    let fetched = resp.text().await.unwrap_or_default();
                    let fetched = if fetched.len() > 4 * 1024 * 1024 {
                        &fetched[..fetched.floor_char_boundary(4 * 1024 * 1024)]
                    } else {
                        &fetched
                    };
                    for line in fetched.lines() {
                        let t = line.trim();
                        if !t.is_empty() && !t.starts_with('#') {
                            candidates.push(normalize_proxy_candidate(t, &proto));
                        }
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
                "builtinCount": super::proxy_sources::PROXY_SOURCES.len(),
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
            let mut sources = val
                .get("sources")
                .cloned()
                .or_else(|| {
                    settings
                        .get("proxyLists")
                        .and_then(|l| l.get("sources"))
                        .cloned()
                })
                .unwrap_or_else(|| json!([]));
            if let Some(arr) = sources.as_array_mut() {
                for item in arr.iter_mut() {
                    if let Some(obj) = item.as_object_mut() {
                        let missing = obj
                            .get("id")
                            .and_then(Value::as_str)
                            .is_none_or(|s| s.trim().is_empty());
                        if missing {
                            let short = uuid::Uuid::new_v4().simple().to_string();
                            obj.insert("id".into(), json!(format!("src-{}", &short[..8])));
                        }
                    }
                }
            }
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
                "builtinCount": super::proxy_sources::PROXY_SOURCES.len(),
                "sources": sources,
            })))
        }
        (&Method::POST, "/admin/proxies/sources/test") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let target = val.get("url").and_then(Value::as_str).unwrap_or("");
            let proto_hint = val
                .get("proto")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| matches!(s.as_str(), "http" | "https" | "socks4" | "socks5" | "socks5h"))
                .unwrap_or_else(|| "http".to_owned());
            let parsed = match url::Url::parse(target) {
                Ok(u) if matches!(u.scheme(), "http" | "https") => u,
                _ => return Some(bad_req("invalid_url")),
            };
            if is_private_host(parsed.host_str().unwrap_or("")) {
                return Some(bad_req("blocked_private_host"));
            }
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
                    let text = if text.len() > 4 * 1024 * 1024 {
                        &text[..text.floor_char_boundary(4 * 1024 * 1024)]
                    } else {
                        &text
                    };
                    let mut by_proto = serde_json::Map::new();
                    let mut sample = Vec::new();
                    let mut count = 0usize;
                    for raw in text.lines() {
                        let line = raw.trim();
                        if line.is_empty() || line.starts_with('#') {
                            continue;
                        }
                        let cand = normalize_proxy_candidate(line, &proto_hint);
                        if proxy_pool::validate_proxy_url(&cand).is_ok() {
                            count += 1;
                            if sample.len() < 5 {
                                sample.push(json!(cand));
                            }
                            let proto = cand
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
            let priv_in = val
                .get("privateKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let pub_in = val
                .get("publicKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let addr_in = val
                .get("address")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if priv_in.is_empty() {
                return Some(bad_req(
                    "Paste the private key from your Surfshark account.",
                ));
            }
            let mut derived_pub: Option<String> = None;
            if priv_in != "••••••••" {
                let d = match super::native_vpn_common::derive_x25519_public_key(priv_in) {
                    Ok(k) => k,
                    Err(_) => {
                        return Some(bad_req(
                            "That is not a WireGuard private key: it is 44 characters ending in \"=\". Copy it again from your Surfshark account.",
                        ));
                    }
                };
                if !pub_in.is_empty() && pub_in != d {
                    return Some(bad_req(
                        "The public key does not belong to this private key. Copy both from the same key pair in your Surfshark account.",
                    ));
                }
                derived_pub = Some(d);
            }
            let mut status_doc = Value::Null;
            let res = crate::storage::update_settings(&state.backend.state_dir, |settings| {
                let root = settings.as_object_mut().ok_or("corrupt_settings")?;
                let sf = root.entry("surfshark").or_insert_with(|| json!({}));
                if let Some(dst) = sf.as_object_mut() {
                    if let Some(d) = &derived_pub {
                        dst.insert("privateKey".into(), json!(priv_in));
                        dst.insert("publicKey".into(), json!(d));
                    }
                    if let Some(a) = addr_in {
                        dst.insert("address".into(), json!(a));
                    } else if dst
                        .get("address")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                    {
                        dst.insert("address".into(), json!("10.14.0.2/16"));
                    }
                }
                status_doc = super::native_surfshark::status(settings);
                Ok::<_, &'static str>(())
            });
            match res {
                Ok(Ok(())) => {
                    if derived_pub.is_some()
                        && !super::native_surfshark::ready_regions_with_info().is_empty()
                    {
                        let st = state.clone();
                        tokio::spawn(async move {
                            super::native_surfshark::reconnect_all_running(&st);
                        });
                    }
                    Some(ok_json(status_doc))
                }
                Ok(Err(e)) => Some(bad_req(e)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(bad_req("no_settings")),
                Err(_) => Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                )),
            }
        }
        (&Method::POST, "/admin/surfshark/keys/remove") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let id = val.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            if id.is_empty() {
                let _ = super::native_surfshark::disconnect(state);
            }
            let mut status_doc = Value::Null;
            let res = crate::storage::update_settings(&state.backend.state_dir, |settings| {
                if let Some(sf) = settings.get_mut("surfshark").and_then(Value::as_object_mut) {
                    if id.is_empty() {
                        sf.remove("privateKey");
                        sf.remove("publicKey");
                        sf.remove("address");
                    }
                    if let Some(arr) = sf.get_mut("keys").and_then(Value::as_array_mut) {
                        arr.retain(|k| k.get("id").and_then(Value::as_str) != Some(id.as_str()));
                    }
                }
                status_doc = super::native_surfshark::status(settings);
                Ok::<_, &'static str>(())
            });
            match res {
                Ok(Ok(())) => Some(ok_json(status_doc)),
                Ok(Err(e)) => Some(bad_req(e)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(bad_req("no_settings")),
                Err(_) => Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                )),
            }
        }
        _ => None,
    }
}
