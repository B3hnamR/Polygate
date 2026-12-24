//! Native Rust handlers for core React UI `/admin/*` endpoints (metrics, session,
//! chains, keys, routes, model state, events export, browser, HTTPS, notifications,
//! pool settings, VPN status/disconnect/settings, and MCP server actions).
#![allow(dead_code)]
use super::dashboard_auth;
use super::native_https::{self, HttpsConfig};
use super::native_mcp_client;
use super::native_server::StandaloneState;
use axum::{
    body::Body,
    http::{HeaderValue, Method, StatusCode, header},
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
        .map_err(|_| bad_req("too_large"))?;
    serde_json::from_slice(&bytes).map_err(|_| bad_req("bad_json"))
}

pub fn pool_json(state: &StandaloneState, query: &str) -> Response {
    let now = now_ms();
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
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let route_id = settings
        .get("routeId")
        .and_then(Value::as_str)
        .unwrap_or("direct");
    let prev_route = settings
        .get("previousRouteId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != "proxy-pool")
        .unwrap_or(if route_id == "proxy-pool" {
            "direct"
        } else {
            route_id
        });
    let ready = state.proxies.ready_count(now);
    let raw_list = state.proxies.list();
    let all_count = raw_list.len();
    let mut untested_count = 0usize;
    let mut exhausted_count = 0usize;
    let mut ready_count = 0usize;
    let mut failed_count = 0usize;
    let mut all_entries: Vec<Value> = raw_list
        .iter()
        .map(|p| {
            let parsed = url::Url::parse(&p.url).ok();
            let proto = parsed
                .as_ref()
                .map_or("http", url::Url::scheme)
                .to_ascii_lowercase();
            let host = parsed
                .as_ref()
                .and_then(url::Url::host_str)
                .unwrap_or("")
                .to_owned();
            let port = parsed.as_ref().and_then(url::Url::port).unwrap_or(0);
            let healthy = p.enabled && p.cooldown_until_ms <= now;
            let status = if !healthy {
                if p.fail_count > 0 {
                    failed_count += 1;
                    "failed"
                } else {
                    exhausted_count += 1;
                    "limited"
                }
            } else if p.latency_ms.is_some() {
                ready_count += 1;
                "ready"
            } else {
                untested_count += 1;
                "untested"
            };
            let masked = super::proxy_pool::mask_proxy_url(&p.url);
            json!({
                "id": p.id,
                "url": masked,
                "proto": proto,
                "host": host,
                "port": port,
                "latencyMs": p.latency_ms.unwrap_or(0),
                "stage": if p.latency_ms.is_some() { "api" } else { "untested" },
                "health": {
                    "status": status,
                    "latency": p.latency_ms.unwrap_or(0),
                    "checkedAt": 0,
                    "deep": false,
                    "error": "",
                    "coolUntil": p.cooldown_until_ms,
                },
            })
        })
        .collect();
    let tab = param("tab").unwrap_or_default().to_ascii_lowercase();
    if !tab.is_empty() && tab != "all" {
        all_entries.retain(|e| {
            let st = e.pointer("/health/status").and_then(Value::as_str).unwrap_or("");
            match tab.as_str() {
                "ready" | "api" => st == "ready",
                "exhausted" | "limited" => st == "limited",
                "untested" => st == "untested",
                "failed" => st == "failed",
                _ => true,
            }
        });
    }
    if let Some(proto_f) = param("proto").map(|s| s.to_ascii_lowercase()).filter(|s| !s.is_empty() && s != "all") {
        all_entries.retain(|e| {
            let p = e.get("proto").and_then(Value::as_str).unwrap_or("");
            if proto_f == "socks" {
                p.starts_with("socks")
            } else {
                p == proto_f
            }
        });
    }
    if let Some(q) = param("q").map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()) {
        all_entries.retain(|e| {
            e.get("url")
                .and_then(Value::as_str)
                .is_some_and(|u| u.to_ascii_lowercase().contains(&q))
                || e.get("host")
                    .and_then(Value::as_str)
                    .is_some_and(|h| h.to_ascii_lowercase().contains(&q))
        });
    }
    match param("sort").as_deref() {
        Some("latency" | "best") => all_entries.sort_by_key(|e| {
            let st_rank = match e.pointer("/health/status").and_then(Value::as_str).unwrap_or("") {
                "ready" => 0u8,
                "untested" => 1,
                "limited" => 2,
                _ => 3,
            };
            let l = e.get("latencyMs").and_then(Value::as_u64).unwrap_or(0);
            (st_rank, if l == 0 { u64::MAX } else { l })
        }),
        Some("host") => all_entries.sort_by(|a, b| {
            a.get("host")
                .and_then(Value::as_str)
                .unwrap_or("")
                .cmp(b.get("host").and_then(Value::as_str).unwrap_or(""))
        }),
        _ => {}
    }
    let filtered_total = all_entries.len();
    let page_size = param("pageSize")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(25)
        .clamp(1, 200);
    let pages = filtered_total.div_ceil(page_size).max(1);
    let page = param("page")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, pages);
    let start = (page - 1) * page_size;
    let slice: Vec<Value> = all_entries.into_iter().skip(start).take(page_size).collect();
    ok_json(json!({
        "entries": slice,
        "total": filtered_total,
        "page": page,
        "pages": pages,
        "pageSize": page_size,
        "counts": {
            "all": all_count,
            "ready": ready_count,
            "standby": untested_count,
            "api": ready_count,
            "exhausted": exhausted_count,
            "failed": failed_count,
            "untested": untested_count,
        },
        "job": super::native_proxy_scan::job_snapshot(ready),
        "list": super::native_proxy_scan::list_snapshot(),
        "config": super::native_vpn_status::pool_config(&settings),
        "ready": ready,
        "enabled": true,
        "route": {
            "attached": all_count > 0,
            "active": route_id == "proxy-pool",
            "previous": prev_route,
        },
        "api": {
            "running": false,
            "at": 0,
            "checked": 0,
            "passed": 0,
            "message": "",
            "gate": 2500,
            "url": "",
        },
    }))
}

fn bad_req(msg: &str) -> Response {
    super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

fn update_ok(
    state: &StandaloneState,
    edit: impl FnOnce(&mut Value) -> Result<(), &'static str>,
) -> Response {
    match crate::storage::update_settings(&state.backend.state_dir, edit) {
        Ok(Ok(())) => ok_json(json!({ "ok": true })),
        Ok(Err(e)) => bad_req(e),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bad_req("no_settings"),
        Err(_) => super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed" }),
        ),
    }
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    let now = now_ms();
    match (method, path) {
        (&Method::GET, "/admin/metrics") => Some(ok_json(state.metrics.metrics_json(
            now,
            state.backend.started.elapsed().as_secs(),
            state.providers.pool_counts(now),
            state.events.query(None, None, 50).len(),
        ))),
        (&Method::GET, "/admin/usage") => Some(ok_json(state.metrics.usage_json(30))),
        (&Method::POST, "/admin/session") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let epoch = dashboard_auth::admin_epoch(&settings);
            let tok = dashboard_auth::issue_session(
                &state.session_key,
                now + 7 * dashboard_auth::DAY_MS,
                epoch,
            );
            let cookie = dashboard_auth::format_session_cookie(&tok, "/", false, 7 * 86_400);
            let mut resp = ok_json(json!({ "ok": true }));
            if let Ok(hv) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().insert(header::SET_COOKIE, hv);
            }
            Some(resp)
        }
        (&Method::POST, "/admin/chains/save") => {
            let mut val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let explicit_id = val
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let name = val
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if name.is_empty() && explicit_id.is_none() {
                return Some(bad_req("missing_name"));
            }
            let mut saved_chain = Value::Null;
            let res = crate::storage::update_settings(&state.backend.state_dir, |settings| {
                let root = settings
                    .as_object_mut()
                    .ok_or((StatusCode::BAD_REQUEST, "corrupt_settings"))?;
                let chains = root.entry("chains").or_insert_with(|| json!([]));
                let arr = chains
                    .as_array_mut()
                    .ok_or((StatusCode::BAD_REQUEST, "corrupt_settings"))?;
                saved_chain = if let Some(id) = explicit_id {
                    let pos = arr
                        .iter()
                        .position(|c| c.get("id").and_then(Value::as_str) == Some(id.as_str()))
                        .ok_or((StatusCode::NOT_FOUND, "Chain not found"))?;
                    if let (Some(dst), Some(src)) = (arr[pos].as_object_mut(), val.as_object()) {
                        for (k, v) in src {
                            if k != "id" {
                                dst.insert(k.clone(), v.clone());
                            }
                        }
                        if !name.is_empty() {
                            dst.insert("name".into(), json!(name));
                        }
                    }
                    arr[pos].clone()
                } else {
                    if arr.len() >= 100 {
                        return Err((StatusCode::BAD_REQUEST, "Up to 100 chains are supported."));
                    }
                    let id = uuid::Uuid::new_v4().simple().to_string();
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("id".into(), json!(id));
                        obj.insert("name".into(), json!(name));
                        obj.entry("enabled").or_insert(json!(true));
                        obj.entry("models").or_insert(json!([]));
                    }
                    arr.push(val.clone());
                    val
                };
                Ok(())
            });
            match res {
                Ok(Ok(())) => Some(ok_json(json!({ "ok": true, "chain": saved_chain }))),
                Ok(Err((st, msg))) => Some(super::direct::json_response(
                    st,
                    json!({ "error": msg }),
                )),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(bad_req("no_settings")),
                Err(_) => Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                )),
            }
        }
        (&Method::POST, "/admin/chains/delete") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            Some(update_ok(state, |settings| {
                if let Some(arr) = settings.get_mut("chains").and_then(Value::as_array_mut) {
                    arr.retain(|c| c.get("id").and_then(Value::as_str) != Some(id.as_str()));
                }
                Ok(())
            }))
        }
        (&Method::POST, "/admin/routes/toggle") | (&Method::POST, "/admin/routes/resume") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let is_toggle = path.ends_with("/toggle");
            let enabled = val.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            Some(update_ok(state, |settings| {
                let is_ephemeral = settings
                    .get("routes")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter()
                            .find(|r| r.get("id").and_then(Value::as_str) == Some(id.as_str()))
                    })
                    .ok_or("not_found")?
                    .get("ephemeral")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if is_toggle {
                    if !enabled {
                        if is_ephemeral {
                            return Err("ephemeral_route");
                        }
                        if id == "direct" {
                            let other_enabled = settings
                                .get("routes")
                                .and_then(Value::as_array)
                                .is_some_and(|arr| {
                                    arr.iter().any(|r| {
                                        r.get("id").and_then(Value::as_str) != Some("direct")
                                            && r.get("enabled")
                                                .and_then(Value::as_bool)
                                                .unwrap_or(false)
                                    })
                                });
                            if !other_enabled {
                                return Err("protected_route");
                            }
                        }
                    }
                    let route = settings
                        .get_mut("routes")
                        .and_then(Value::as_array_mut)
                        .and_then(|arr| {
                            arr.iter_mut()
                                .find(|r| r.get("id").and_then(Value::as_str) == Some(id.as_str()))
                        })
                        .and_then(Value::as_object_mut)
                        .ok_or("not_found")?;
                    route.insert("enabled".into(), Value::Bool(enabled));
                } else {
                    let route = settings
                        .get_mut("routes")
                        .and_then(Value::as_array_mut)
                        .and_then(|arr| {
                            arr.iter_mut()
                                .find(|r| r.get("id").and_then(Value::as_str) == Some(id.as_str()))
                        })
                        .and_then(Value::as_object_mut)
                        .ok_or("not_found")?;
                    route.remove("cooldownUntil");
                    route.remove("exhaustedUntil");
                    route.insert("failures".into(), json!(0));
                    route.insert("opened".into(), json!(0));
                    route.insert("status".into(), json!("healthy"));
                }
                Ok(())
            }))
        }
        (&Method::POST, "/admin/model") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            if val.get("resetCooldown").and_then(Value::as_bool) == Some(true) {
                state.models.reset_cooldowns();
            }
            if let (Some(id), Some(priority)) = (
                val.get("id").and_then(Value::as_str),
                val.get("priority").and_then(Value::as_i64),
            ) {
                state.models.set_priority(id, priority);
            }
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::POST, "/admin/identity/refresh") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let exit = match super::native_exit_resolver::resolve_exit(
                &settings,
                None,
                &state.proxies,
                now,
            ) {
                Ok((_, e)) => e,
                Err(msg) => return Some(bad_req(&msg)),
            };
            let (rel, cat) = state.providers.opencode.refresh(exit).await;
            Some(ok_json(
                json!({ "ok": true, "release": rel, "catalogUpdated": cat }),
            ))
        }
        (&Method::GET, "/admin/events/export") => {
            let body = state.events.export_ndjson(None, None);
            let mut resp = Response::new(Body::from(body));
            *resp.status_mut() = StatusCode::OK;
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/x-ndjson; charset=utf-8"),
            );
            resp.headers_mut().insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("attachment; filename=\"polygate-logs.ndjson\""),
            );
            Some(resp)
        }
        (&Method::POST, "/admin/logs/clear") => {
            state.events.clear();
            state.metrics.clear();
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::GET, "/admin/updates") | (&Method::POST, "/admin/updates/check") => {
            Some(ok_json(json!({
                "current": env!("CARGO_PKG_VERSION"),
                "latest": env!("CARGO_PKG_VERSION"),
                "available": false,
                "label": "v2-Rust",
            })))
        }
        (&Method::GET, "/admin/browser") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let shared_ok =
                super::native_qw_signup::has_playwright_runner(&state.backend.state_dir, &s);
            Some(ok_json(json!({
                "available": shared_ok,
                "canInstall": false,
                "nativeManaged": true,
                "sharedWithZai": true,
                "install": { "running": false, "ok": shared_ok, "error": "" },
            })))
        }
        (&Method::GET, "/admin/https") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            let raw = settings.get("https").cloned().unwrap_or_else(|| json!({}));
            let mode = raw.get("mode").and_then(Value::as_str).unwrap_or("off");
            let domain = raw.get("domain").and_then(Value::as_str).unwrap_or("");
            let ip = raw.get("ip").and_then(Value::as_str).unwrap_or("");
            let port = raw.get("port").and_then(Value::as_u64).unwrap_or(443);
            let http_port = raw.get("httpPort").and_then(Value::as_u64).unwrap_or(80);
            let redirect = raw
                .get("redirect")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let staging = raw.get("staging").and_then(Value::as_bool).unwrap_or(false);
            let issued_at = raw.get("issuedAt").cloned().unwrap_or(json!(0));
            let expires_at = raw.get("expiresAt").and_then(Value::as_u64).unwrap_or(0);
            let now = now_ms();
            let days_left = if expires_at > now {
                ((expires_at - now) / 86_400_000) as i64
            } else {
                raw.get("daysLeft").and_then(Value::as_i64).unwrap_or(0)
            };
            let has_cert = raw
                .get("certPem")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            let has_key = raw
                .get("keyPem")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            let host = if !domain.is_empty() { domain } else { ip };
            let raw_url = raw.get("url").and_then(Value::as_str).unwrap_or("");
            let url = if !raw_url.is_empty() {
                raw_url.to_owned()
            } else if mode != "off" && !host.is_empty() {
                if port == 443 {
                    format!("https://{host}")
                } else {
                    format!("https://{host}:{port}")
                }
            } else {
                String::new()
            };
            let raw_http_url = raw.get("httpUrl").and_then(Value::as_str).unwrap_or("");
            let http_url = if !raw_http_url.is_empty() {
                raw_http_url.to_owned()
            } else if !host.is_empty() {
                if http_port == 80 {
                    format!("http://{host}")
                } else {
                    format!("http://{host}:{http_port}")
                }
            } else {
                String::new()
            };
            let (rt_active, rt_addr, rt_err) = super::native_tls_server::runtime_status();
            let last_error = if !rt_err.is_empty() {
                rt_err
            } else {
                raw.get("lastError")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            };
            Some(ok_json(json!({
                "mode": mode,
                "active": rt_active || (mode != "off" && has_cert),
                "boundAddr": rt_addr.unwrap_or_default(),
                "domain": domain,
                "ip": ip,
                "email": raw.get("email").and_then(Value::as_str).unwrap_or(""),
                "port": port,
                "httpPort": http_port,
                "redirect": redirect,
                "staging": staging,
                "hsts": raw.get("hsts").and_then(Value::as_bool).unwrap_or(false),
                "certSet": has_cert,
                "keySet": has_key,
                "certPem": if has_cert { "••••••••" } else { "" },
                "keyPem": if has_key { "••••••••" } else { "" },
                "issuedAt": issued_at,
                "expiresAt": expires_at,
                "daysLeft": days_left,
                "issuer": raw.get("issuer").and_then(Value::as_str).unwrap_or(""),
                "lastError": last_error,
                "publicIp": raw.get("publicIp").and_then(Value::as_str).unwrap_or(""),
                "url": url,
                "httpUrl": http_url,
                "job": {
                    "running": false,
                    "steps": [],
                    "error": "",
                    "url": url,
                    "finishedAt": 0,
                },
            })))
        }
        (&Method::POST, "/admin/https/apply") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let state_dir = state.backend.state_dir.clone();
            let mut pem_to_write: Option<(String, String)> = None;
            let mut applied_mode = String::from("off");
            let res = crate::storage::update_settings(&state_dir, |settings| {
                let root = settings.as_object_mut().ok_or("corrupt_settings")?;
                let slot = root.entry("https").or_insert_with(|| json!({}));
                if let (Some(dst), Some(src)) = (slot.as_object_mut(), val.as_object()) {
                    for (k, v) in src {
                        if matches!(k.as_str(), "keyPem" | "certPem")
                            && v.as_str() == Some("••••••••")
                        {
                            continue;
                        }
                        dst.insert(k.clone(), v.clone());
                    }
                } else {
                    *slot = val;
                }
                let mode = slot.get("mode").and_then(Value::as_str).unwrap_or("off");
                applied_mode = mode.to_owned();
                if mode == "ip" {
                    let ip_val = slot.get("ip").and_then(Value::as_str).unwrap_or("").trim();
                    if ip_val.parse::<std::net::Ipv4Addr>().is_err() {
                        return Err("invalid_ip");
                    }
                } else if matches!(mode, "manual" | "custom" | "acme" | "domain") {
                    let mut check = slot.clone();
                    if let Some(co) = check.as_object_mut() {
                        co.entry("hsts").or_insert(json!(false));
                        if mode == "custom" {
                            co.insert("mode".into(), json!("manual"));
                        } else if mode == "domain" {
                            co.insert("mode".into(), json!("acme"));
                        }
                    }
                    if let Ok(cfg) = serde_json::from_value::<HttpsConfig>(check) {
                        native_https::validate_https_config(&cfg)?;
                    }
                }
                if matches!(mode, "manual" | "custom")
                    && let (Some(cert), Some(key)) = (
                        slot.get("certPem").and_then(Value::as_str),
                        slot.get("keyPem").and_then(Value::as_str),
                    )
                    && !cert.is_empty()
                    && !key.is_empty()
                {
                    pem_to_write = Some((cert.to_owned(), key.to_owned()));
                }
                Ok::<_, &'static str>(())
            });
            match res {
                Ok(Ok(())) => {
                    if let Some((cert, key)) = pem_to_write
                        && let Err(e) =
                            super::native_acme::write_pem_pair(&state_dir, "manual", &cert, &key)
                    {
                        return Some(bad_req(e));
                    }
                    if matches!(applied_mode.as_str(), "domain" | "ip" | "acme") {
                        let (code, acme_body) = super::native_acme::renew_from_settings(
                            &state.backend.client,
                            &state_dir,
                        )
                        .await;
                        if code >= 400
                            || acme_body.get("ok").and_then(Value::as_bool) != Some(true)
                        {
                            let status =
                                StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY);
                            return Some(super::direct::json_response(status, acme_body));
                        }
                    }
                    if let Err(e) = super::native_tls_server::reload_registered(&state_dir).await
                        && applied_mode != "off"
                    {
                        return Some(super::direct::json_response(
                            StatusCode::BAD_REQUEST,
                            json!({ "ok": false, "error": e }),
                        ));
                    }
                    Some(ok_json(json!({ "ok": true })))
                }
                Ok(Err(e)) => Some(bad_req(e)),
                Err(_) => Some(bad_req("save_failed")),
            }
        }
        (&Method::POST, "/admin/https/disable") => {
            super::native_tls_server::stop();
            let res = crate::storage::update_settings(&state.backend.state_dir, |settings| {
                let root = settings.as_object_mut().ok_or("corrupt_settings")?;
                let slot = root.entry("https").or_insert_with(|| json!({}));
                super::native_zai_batch::merge_json(slot, json!({ "mode": "off", "active": false }));
                Ok::<_, &'static str>(())
            });
            match res {
                Ok(Ok(())) => Some(ok_json(json!({ "ok": true }))),
                Ok(Err(e)) => Some(bad_req(e)),
                Err(_) => Some(bad_req("save_failed")),
            }
        }
        (&Method::GET, "/admin/notifications") => Some(ok_json(
            super::native_notifications::list_notices(&state.backend.state_dir),
        )),
        (&Method::POST, "/admin/notifications/read") => {
            super::native_notifications::mark_all_read(&state.backend.state_dir);
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::POST, "/admin/notifications/dismiss") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(arr) = val.get("ids").and_then(Value::as_array) else {
                return Some(bad_req("Choose notifications to dismiss"));
            };
            if arr.len() > 100 || !arr.iter().all(Value::is_string) {
                return Some(bad_req("Choose notifications to dismiss"));
            }
            let ids: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            super::native_notifications::dismiss_notices(&state.backend.state_dir, &ids);
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::POST, "/admin/notifications/clear") => {
            super::native_notifications::clear_notices(&state.backend.state_dir);
            Some(ok_json(json!({ "ok": true })))
        }
        (&Method::POST, "/admin/notify/settings") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_ok(state, |settings| {
                let root = settings.as_object_mut().ok_or("corrupt_settings")?;
                let slot = root.entry("notify").or_insert_with(|| json!({}));
                if let (Some(dst), Some(src)) = (slot.as_object_mut(), val.as_object()) {
                    for (k, v) in src {
                        if k == "webhookUrl" {
                            if v.as_str() == Some("••••••••") {
                                continue;
                            }
                            if let Some(s) = v.as_str().filter(|s| !s.is_empty())
                                && url::Url::parse(s)
                                    .ok()
                                    .is_none_or(|u| !matches!(u.scheme(), "http" | "https"))
                            {
                                return Err("invalid_webhook_url");
                            }
                        }
                        if k == "minLevel"
                            && let Some(lv) = v.as_str()
                            && !matches!(lv, "info" | "success" | "warn" | "warning" | "error")
                        {
                            return Err("invalid_min_level");
                        }
                        dst.insert(k.clone(), v.clone());
                    }
                }
                Ok(())
            }))
        }
        (&Method::GET, "/admin/pool") => Some(pool_json(state, "")),
        (&Method::POST, "/admin/pool/settings") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(update_ok(state, |settings| {
                let root = settings.as_object_mut().ok_or("corrupt_settings")?;
                let slot = root.entry("pool").or_insert_with(|| json!({}));
                super::native_zai_batch::merge_json(slot, val);
                Ok(())
            }))
        }
        (&Method::GET, "/admin/warp/status") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(super::native_vpn_status::warp_status(state, &s)))
        }
        (&Method::GET, "/admin/psiphon/status") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(super::native_vpn_status::psiphon_status(state, &s)))
        }
        (&Method::GET, "/admin/surfshark/status") => {
            let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(super::native_vpn_status::surfshark_status(
                state, &s,
            )))
        }
        (&Method::POST, "/admin/warp/disconnect") => {
            Some(ok_json(super::native_warp::disconnect(state)))
        }
        (&Method::POST, "/admin/psiphon/disconnect") => {
            Some(ok_json(super::native_psiphon::disconnect(state)))
        }
        (&Method::POST, "/admin/surfshark/disconnect") => {
            Some(ok_json(super::native_surfshark::disconnect(state)))
        }
        (&Method::POST, "/admin/mcp/settings") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let mut saved = Value::Null;
            let res = crate::storage::update_settings(&state.backend.state_dir, |settings| {
                let root = settings.as_object_mut().ok_or("corrupt_settings")?;
                let slot = root.entry("mcp").or_insert_with(|| json!({}));
                if let (Some(dst), Some(src)) = (slot.as_object_mut(), val.as_object()) {
                    for k in ["enabled", "builtin", "builtinKeys", "builtinTools"] {
                        if let Some(v) = src.get(k) {
                            dst.insert(k.to_owned(), v.clone());
                        }
                    }
                }
                saved = settings.clone();
                Ok::<_, &'static str>(())
            });
            match res {
                Ok(Ok(())) => Some(ok_json(state.mcp.snapshot_with_settings(&saved))),
                Ok(Err(e)) => Some(bad_req(e)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(bad_req("no_settings")),
                Err(_) => Some(super::direct::json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "save_failed" }),
                )),
            }
        }
        (&Method::POST, "/admin/mcp/call") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let server_id = val.get("server").and_then(Value::as_str).unwrap_or("");
            let tool_name = val
                .get("tool")
                .or_else(|| val.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let args = val.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let (resolved_server, resolved_tool) = if !server_id.is_empty() {
                (server_id.to_owned(), tool_name.to_owned())
            } else if let Some(spec) = state.mcp.resolve_tool(tool_name) {
                (spec.server_id, spec.name)
            } else {
                return Some(bad_req("tool_not_found"));
            };
            let Some(url) = state.mcp.server_url(&resolved_server) else {
                return Some(bad_req("missing_server_url"));
            };
            match native_mcp_client::call_http_tool(
                &state.backend.client,
                &url,
                &resolved_tool,
                args,
            )
            .await
            {
                Ok(res) => Some(ok_json(res)),
                Err(e) => Some(bad_req(&e)),
            }
        }
        (&Method::POST, "/admin/mcp/servers/reconnect") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("");
            match native_mcp_client::reconnect_server(&state.backend.client, &state.mcp, id).await {
                Ok(count) => {
                    let view = state
                        .mcp
                        .server_view(id)
                        .unwrap_or_else(|| json!({ "id": id }));
                    Some(ok_json(super::native_provider_snapshots::merge_snapshot(
                        view,
                        json!({ "ok": true, "tools": count }),
                    )))
                }
                Err(e) => Some(bad_req(&e)),
            }
        }
        (&Method::POST, "/admin/pool/test") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let target = val
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or("https://cloudflare.com/cdn-cgi/trace");
            let entries: Vec<(String, String)> =
                if let Some(arr) = val.get("urls").and_then(Value::as_array) {
                    let pool_list = state.proxies.list();
                    arr.iter()
                        .enumerate()
                        .filter_map(|(i, v)| {
                            let u = v.as_str()?;
                            if let Some(e) = pool_list
                                .iter()
                                .find(|e| e.url == u || super::proxy_pool::mask_proxy_url(&e.url) == u)
                            {
                                Some((e.id.clone(), e.url.clone()))
                            } else {
                                Some((format!("url-{i}"), u.to_owned()))
                            }
                        })
                        .collect()
                } else {
                    state
                        .proxies
                        .list()
                        .into_iter()
                        .map(|e| (e.id, e.url))
                        .collect()
                };
            let now = now_ms();
            let mut passed = 0usize;
            let mut results = Vec::new();
            for (id, url) in &entries {
                let exit = super::compatible_exit::Exit::Proxy { url: url.clone() };
                let started = std::time::Instant::now();
                let res = match super::native_exit_resolver::reqwest_client_for_exit(
                    &state.backend.client,
                    &exit,
                ) {
                    Ok(c) => c
                        .head(target)
                        .timeout(std::time::Duration::from_secs(6))
                        .send()
                        .await
                        .map(|r| r.status().as_u16())
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e),
                };
                let ms = started.elapsed().as_millis() as u64;
                match res {
                    Ok(st) if st < 500 => {
                        passed += 1;
                        state.proxies.record_ok(id, ms);
                        results.push(
                            json!({ "id": id, "url": url, "ok": true, "status": st, "latencyMs": ms }),
                        );
                    }
                    Ok(st) => {
                        state.proxies.record_fail(id, now, 30_000);
                        results.push(
                            json!({ "id": id, "url": url, "ok": false, "status": st, "latencyMs": ms }),
                        );
                    }
                    Err(e) => {
                        state.proxies.record_fail(id, now, 30_000);
                        results.push(
                            json!({ "id": id, "url": url, "ok": false, "error": e, "latencyMs": ms }),
                        );
                    }
                }
            }
            let _ = state
                .proxies
                .save_to_file(&state.backend.state_dir.join("proxy-pool.json"));
            Some(ok_json(json!({
                "ok": true,
                "tested": entries.len(),
                "passed": passed,
                "results": results,
            })))
        }
        (&Method::POST, "/admin/pool/stop") => Some(ok_json(json!({ "ok": true }))),
        _ => super::native_net_misc_routes::try_handle(state, method, path, body).await,
    }
}
