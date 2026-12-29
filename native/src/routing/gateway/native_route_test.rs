//! Real route-test handler for `POST /admin/routes/test`, matching `src/route-test.tsx`
//! and `backend/transport.ts` (`testRoute`, `testGroup`).
//! Strictly isolates exits, tests every connected Psiphon/Surfshark region concurrently,
//! uses clean OpenCode/Kilo limit wording (never dumping marketing URLs), and persists
//! route `status` / `latency` back to `settings.routes`.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::native_server::StandaloneState;
use axum::http::StatusCode;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(super) fn extract_error_detail(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(doc) = serde_json::from_str::<Value>(trimmed)
        && let Some(msg) = doc
            .get("error")
            .and_then(|e| e.get("message").or(Some(e)))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
    {
        return msg.trim().chars().take(240).collect();
    }
    trimmed.chars().take(240).collect()
}

pub(super) fn route_display_name(settings: &Value, route_id: &str) -> String {
    if route_id == "direct" {
        return "Direct connection".to_owned();
    }
    if route_id == "proxy-pool" {
        return "Proxy pool".to_owned();
    }
    settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(route_id))
        })
        .and_then(|r| r.get("name").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .unwrap_or(route_id)
        .to_owned()
}

fn check_rank(id: &str) -> usize {
    let lower = id.to_ascii_lowercase();
    if lower.contains("deepseek-v4.1-flash") {
        0
    } else if lower.contains("glm-5.3-flash") {
        1
    } else if lower.contains("minimax-m3.1-flash") {
        2
    } else {
        3
    }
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

fn persist_route_result(
    state_dir: &std::path::Path,
    route_id: &str,
    prov_kind: &str,
    ok: bool,
    status: u16,
    chat: &str,
    latency_ms: u64,
) {
    let _ = crate::storage::update_settings(state_dir, |s| {
        if let Some(r) = s
            .get_mut("routes")
            .and_then(Value::as_array_mut)
            .and_then(|arr| {
                arr.iter_mut()
                    .find(|r| r.get("id").and_then(Value::as_str) == Some(route_id))
            })
            .and_then(Value::as_object_mut)
        {
            let healthy = ok && status < 400 && chat == "ok";
            let label = if healthy {
                "healthy".to_owned()
            } else if chat == "provider-limit" {
                "HTTP 429 · OpenCode limit".to_owned()
            } else if chat == "used-up" {
                "used-up".to_owned()
            } else if chat == "limited" {
                "limited".to_owned()
            } else if chat == "busy" {
                "HTTP 429 · Rate limited".to_owned()
            } else if chat == "refused" {
                "refused".to_owned()
            } else if chat == "incomplete" {
                "incomplete".to_owned()
            } else if status == 0 || status == 502 {
                "unreachable".to_owned()
            } else {
                format!("HTTP {status}")
            };
            r.insert("status".into(), json!(label));
            r.insert("latency".into(), json!(latency_ms));
            if healthy {
                r.insert("failures".into(), json!(0));
                r.insert("opened".into(), json!(0));
                r.remove("cooldownUntil");
                if prov_kind == "free" {
                    r.remove("exhaustedUntil");
                }
            }
        }
        Ok::<_, ()>(())
    });
}

/// Sends a small known-good OpenCode Free probe on `exit` to distinguish a genuinely
/// exhausted exit from a per-model or request-shape 429 refusal.
/// Returns `Some(true)` if the exit answered (NOT exhausted), `Some(false)` if confirmed
/// exhausted (`used-up`), or `None` if inconclusive.
pub(super) async fn verify_opencode_exit(
    state: &StandaloneState,
    exit: Exit,
    config: &Value,
    prov_id: &str,
    now: u64,
    original: Option<&super::native_relay_feedback::Feedback>,
) -> Option<bool> {
    let mut models = state.models.usable_for_providers(&[prov_id], now as f64);
    models.sort_by_key(|m| {
        (
            check_rank(&m.upstream_id),
            m.state != super::model_registry::ModelState::Available,
            m.latency == 0,
            m.latency,
        )
    });
    for model in models.into_iter().take(2) {
        let (status, chat, _) = probe_once(state, clone_exit(&exit), &model, config, now, original, false).await;
        if chat == "ok" {
            return Some(true);
        }
        if chat == "used-up" {
            return Some(false);
        }
        if !matches!(status, 400 | 404 | 410 | 502 | 503) {
            return None;
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
async fn probe_single_exit(
    state: &StandaloneState,
    exit: Exit,
    route_name: &str,
    prov_id: &str,
    prov_kind: &str,
    prov_name: &str,
    prov_base: &str,
    prov_key: Option<&str>,
    now: u64,
) -> Value {
    use super::model_registry::ModelRecord;
    let started = Instant::now();
    let timeout = std::time::Duration::from_secs(30);
    let config = json!({"id":prov_id,"kind":prov_kind,"baseUrl":prov_base,"apiKey":prov_key});
    let mut models = state.models.usable_for_providers(&[prov_id], now as f64);
    models.sort_by_key(|m| {
        let rank = if matches!(prov_kind, "free" | "opencode") {
            check_rank(&m.upstream_id)
        } else {
            0
        };
        (
            rank,
            m.state != super::model_registry::ModelState::Available,
            m.latency == 0,
            m.latency,
        )
    });
    let mut chosen = models.into_iter().next();
    if matches!(prov_kind, "openai" | "kilo") {
        let base = if prov_kind == "kilo" && prov_base.is_empty() {
            super::kilo_service::KILO_BASE
        } else {
            prov_base
        };
        let url = format!("{}/models", base.trim_end_matches('/'));
        let result = async {
            let mut req = super::native_exit_resolver::request_for_exit(
                &state.backend.client,
                &exit,
                reqwest::Method::GET,
                &url,
            )
            .ok()?;
            if let Some(key) = prov_key.filter(|s| !s.is_empty()) {
                req = req.bearer_auth(key);
            }
            let resp = req.timeout(timeout).send().await.ok()?;
            Some((
                resp.status().as_u16(),
                resp.json::<Value>().await.unwrap_or_default(),
            ))
        }
        .await;
        let Some((status, doc)) = result else {
            return json!({"ok":false,"status":502,"chat":"unknown","provider":prov_name,
                "summary":format!("Could not connect through {route_name}. Check the route and provider address."),
                "error":{"type":"route_unreachable","message":format!("Could not connect through {route_name}. Check the route and provider address.")}});
        };
        if !(200..300).contains(&status) {
            return json!({"ok":false,"status":status,"chat":"unknown","provider":prov_name,"summary":format!("{route_name}: the {prov_name} model list answered HTTP {status}.")});
        }
        if chosen.is_none()
            && !state.models.all().iter().any(|m| m.provider_id == prov_id)
            && let Some(id) = doc["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m["id"].as_str())
                .find(|id| !id.is_empty() && (prov_kind != "kilo" || id.ends_with(":free")))
        {
            chosen = Some(ModelRecord {
                id: format!("{prov_id}/{id}"),
                upstream_id: id.into(),
                provider_id: prov_id.into(),
                ..Default::default()
            });
        }
    }
    let Some(model) = chosen else {
        return json!({"ok":false,"status":503,"chat":"unknown","provider":prov_name,"summary":format!("{route_name}: no {prov_name} model is ready.")});
    };
    let (status, chat, note) = probe_chat(state, exit, &model, &config, now).await;
    let ms = started.elapsed().as_millis() as u64;
    let label = if model.name.trim().is_empty() { &model.upstream_id } else { &model.name };
    let summary = match chat {
        "ok" => format!("{route_name}: connected, and {label} answered a small {prov_name} chat request."),
        "limited" if prov_kind == "kilo" => format!("{route_name}: {prov_name} limits anonymous use per address (HTTP {status})."),
        "busy" if prov_kind == "kilo" => format!("{route_name}: {label} was busy (HTTP {status})."),
        "refused" => format!("{route_name}: {prov_name} refused the request to {label} (HTTP {status})."),
        "incomplete" => format!("{route_name}: connected, and {prov_name} accepted a small chat request to {label}, but the answer ended before it was complete."),
        _ => format!("{route_name}: {prov_name} {label} {note} (HTTP {status})."),
    };
    json!({"ok":chat=="ok","status":status,"latency":ms,"latencyMs":ms,"chat":chat,"model":label,"provider":prov_name,"summary":summary})
}

pub async fn handle(state: &StandaloneState, val: &Value) -> (StatusCode, Value) {
    if let Some(target) = val.get("url").and_then(Value::as_str) {
        let parsed = match url::Url::parse(target) {
            Ok(u) if matches!(u.scheme(), "http" | "https") => u,
            _ => return (StatusCode::BAD_REQUEST, json!({ "error": "invalid_url" })),
        };
        let started = Instant::now();
        return match state
            .backend
            .client
            .get(parsed)
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await
        {
            Ok(resp) => {
                let st = resp.status().as_u16();
                let ms = started.elapsed().as_millis() as u64;
                let ok = st < 400;
                (
                    StatusCode::OK,
                    json!({
                        "ok": ok,
                        "status": st,
                        "latency": ms,
                        "latencyMs": ms,
                        "chat": if ok { "ok" } else { "unknown" },
                        "summary": if ok {
                            format!("Reachable (HTTP {st}).")
                        } else {
                            format!("Target answered HTTP {st}.")
                        },
                    }),
                )
            }
            Err(e) => {
                let ms = started.elapsed().as_millis() as u64;
                let msg = e.to_string();
                (
                    StatusCode::OK,
                    json!({
                        "ok": false,
                        "status": 0,
                        "latency": ms,
                        "latencyMs": ms,
                        "chat": "unknown",
                        "error": msg,
                        "summary": format!("Could not connect: {msg}."),
                    }),
                )
            }
        };
    }

    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let Some(route_id) = val["id"].as_str().filter(|s| !s.trim().is_empty()) else {
        return (StatusCode::BAD_REQUEST,json!({"ok":false,"error":{"message":"Say which route to test."}}));
    };
    let route_name = route_display_name(&settings, route_id);
    let route_obj = settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(route_id))
        });
    if route_obj.is_none()
        && !matches!(
            route_id,
            "direct"
                | "psiphon"
                | "surfshark"
                | "warp"
                | "tor"
                | "lantern"
                | "urnetwork"
                | "mullvad"
                | "windscribe"
                | "proxy-pool"
        )
    {
        return (StatusCode::NOT_FOUND,json!({"ok":false,"chat":"unknown","error":{"message":"Route not found"},"summary":format!("Unknown route {route_id}")}));
    }
    if route_obj.is_some_and(|r| r["enabled"] == false) {
        return (StatusCode::BAD_REQUEST,json!({"ok":false,"error":{"message":"Route is disabled"}}));
    }
    let route_url = route_obj
        .and_then(|r| r.get("url").and_then(Value::as_str))
        .unwrap_or("");
    let req_pid = val
        .get("providerId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let prov_cfg = settings
        .get("providers")
        .and_then(Value::as_array)
        .and_then(|arr| {
            if let Some(pid) = req_pid {
                arr.iter()
                    .find(|p| p.get("id").and_then(Value::as_str) == Some(pid))
            } else if route_obj.is_some_and(|r| r["only"] == "kilo") {
                arr.iter().find(|p|p["enabled"] == true && p["kind"] == "kilo")
            } else {
                arr.iter()
                    .find(|p| {
                        p.get("enabled").and_then(Value::as_bool).unwrap_or(false)
                            && matches!(
                                p.get("kind").and_then(Value::as_str),
                                Some("free" | "opencode")
                            )
                    })
                    .or_else(|| {
                        arr.iter()
                            .find(|p| p.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                    })
            }
        });
    if !prov_cfg.is_some_and(|p| p["enabled"] == true) {
        return (
            StatusCode::BAD_REQUEST,
            json!({"ok":false,"error":"That provider is not enabled"}),
        );
    }
    let prov_id = prov_cfg
        .and_then(|p| p.get("id").and_then(Value::as_str))
        .or(req_pid)
        .unwrap_or("opencode");
    let prov_kind = prov_cfg
        .and_then(|p| p.get("kind").and_then(Value::as_str))
        .unwrap_or(prov_id);
    if route_obj.is_some_and(|r| !super::native_route_plan::carries(r, prov_kind)) {
        return (
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "route_provider_mismatch" }),
        );
    }
    let prov_name = prov_cfg
        .and_then(|p| p.get("name").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .unwrap_or(if matches!(prov_kind, "free" | "opencode") {
            "OpenCode Free"
        } else {
            prov_id
        });
    let prov_base = prov_cfg
        .and_then(|p| p.get("baseUrl").and_then(Value::as_str))
        .unwrap_or("");
    let prov_key = prov_cfg.and_then(|p| p.get("apiKey").and_then(Value::as_str));
    let now = now_ms();

    let vpn_kind = if route_id == "psiphon" || route_url.starts_with("psiphon://") {
        Some("psiphon")
    } else if route_id == "surfshark" || route_url.starts_with("surfshark://") {
        Some("surfshark")
    } else {
        None
    };
    let scope = super::native_vpn_common::ExitScope::for_provider(prov_kind, prov_cfg.unwrap_or(&Value::Null));
    if let Some(vk) = vpn_kind {
        let rows = if vk == "psiphon" {
            super::native_psiphon::regions_for(scope)
        } else {
            super::native_surfshark::regions_for(scope)
        };
        if !rows.is_empty() {
            let futs = rows.into_iter().map(|(region, port, exit_ip)| {
                let rname = format!("{route_name} · {region}");
                let ex = Exit::Proxy {
                    url: format!("socks5h://127.0.0.1:{port}"),
                };
                async move {
                    let res = probe_single_exit(
                        state, ex, &rname, prov_id, prov_kind, prov_name, prov_base, prov_key, now,
                    )
                    .await;
                    json!({
                        "region": region,
                        "model": res["model"],
                        "exitIp": exit_ip,
                        "ok": res["ok"],
                        "chat": res["chat"],
                        "status": res["status"],
                        "latency": res["latency"],
                        "summary": res["summary"],
                    })
                }
            });
            // Keep the region order without bursting the entire pool at once.
            let mut regions: Vec<_> = stream::iter(futs).buffered(4).collect().await;
            let total = regions.len();
            let ok_cnt = regions.iter().filter(|r| r["chat"] == "ok").count();
            let used_cnt = regions.iter().filter(|r| r["chat"] == "used-up").count();
            // The same provider refusal everywhere cannot establish independent
            // IP exhaustion. Keep the 429 and any prior holds. A manual test must
            // not renew the tunnels or assign speculative six-hour IP penalties.
            let uniform_limit = used_cnt == total;
            let root = &state.backend.state_dir;
            for reg in &mut regions {
                if uniform_limit {
                    reg["chat"] = json!("provider-limit");
                    continue;
                }
                // Attribute results to the tested address even if the region
                // reconnected while another probe was pending.
                let ip = reg["exitIp"].as_str().unwrap_or("");
                match reg["chat"].as_str() {
                    Some("ok") => super::native_vpn_common::clear_scope_mark(root, vk, ip, scope),
                    Some("used-up") if ok_cnt > 0 => {
                        super::native_vpn_common::mark_spent(root, vk, ip, 6 * 3_600_000, now)
                    }
                    Some("limited") => {
                        super::native_vpn_common::mark_kilo_limited(root, vk, ip, 3_600_000, now)
                    }
                    _ => {}
                }
            }
            let lim_cnt = regions.iter().filter(|r| r["chat"] == "limited").count();
            let busy_cnt = regions.iter().filter(|r| r["chat"] == "busy").count();
            let ref_cnt = regions.iter().filter(|r| r["chat"] == "refused").count();
            let any_ok = ok_cnt > 0;
            let agg_chat = if ok_cnt > 0 {
                "ok"
            } else if busy_cnt > 0 {
                "busy"
            } else if uniform_limit {
                "provider-limit"
            } else if used_cnt > 0 {
                "used-up"
            } else if lim_cnt > 0 {
                "limited"
            } else if ref_cnt > 0 {
                "refused"
            } else {
                "unknown"
            };
            let best_ms = regions
                .iter()
                .filter(|r| !any_ok || r["chat"] == "ok")
                .filter_map(|r| r["latency"].as_u64())
                .min()
                .unwrap_or(0);
            let agg_status = regions
                .iter()
                .find(|r| r["chat"] == agg_chat)
                .and_then(|r| r["status"].as_u64())
                .unwrap_or(if any_ok { 200 } else { 502 }) as u16;
            let summary = if ok_cnt > 0 {
                let unit = match (vk, total) {
                    ("psiphon", 1) => "region",
                    ("psiphon", _) => "regions",
                    (_, 1) => "location",
                    _ => "locations",
                };
                let names = |outcome: &str| regions.iter()
                    .filter(|row| row["chat"] == outcome)
                    .filter_map(|row| row["region"].as_str())
                    .collect::<Vec<_>>().join(", ");
                let mut summary = format!("{route_name}: {ok_cnt} of {total} {unit} answered");
                if total <= 8 {
                    summary.push_str(&format!(" ({})", names("ok")));
                    if used_cnt > 0 {
                        let verb = if used_cnt == 1 { "is" } else { "are" };
                        summary.push_str(&format!("; {} {verb} used up", names("used-up")));
                    }
                }
                format!("{summary}.")
            } else if busy_cnt > 0 {
                format!("{route_name}: {busy_cnt}/{total} requests were rate limited (HTTP 429). The provider did not confirm exhaustion for those locations.")
            } else if uniform_limit {
                format!("{route_name}: OpenCode returned HTTP 429 for all {total} locations. The test cannot tell whether the limit applies to individual IPs.")
            } else if used_cnt > 0 {
                format!("{route_name}: the provider reported a free usage limit for {used_cnt}/{total} locations.")
            } else if lim_cnt > 0 {
                format!("{route_name}: {lim_cnt}/{total} locations hit Kilo's free limit.")
            } else {
                format!("{route_name}: tested {total} location(s); none answered.")
            };
            persist_route_result(
                &state.backend.state_dir,
                route_id,
                prov_kind,
                any_ok,
                agg_status,
                agg_chat,
                best_ms,
            );
            return (
                StatusCode::OK,
                json!({
                    "ok": any_ok,
                    "status": agg_status,
                    "latency": best_ms,
                    "latencyMs": best_ms,
                    "chat": agg_chat,
                    "provider": prov_name,
                    "summary": summary,
                    "model": regions[0]["model"],
                    "regions": regions,
                }),
            );
        }
    }

    let exit = match super::native_exit_resolver::resolve_scoped_exit(
        &settings,
        Some(route_id),
        &state.proxies,
        now,
        scope,
    ) {
        Ok((_, e)) => e,
        Err(e) => {
            persist_route_result(
                &state.backend.state_dir,
                route_id,
                prov_kind,
                false,
                502,
                "unknown",
                0,
            );
            return (
                StatusCode::BAD_GATEWAY,
                json!({
                    "ok": false,
                    "error":{"type":"route_unreachable","message":format!("Could not connect through {route_name} ({e}).")},
                    "status": 502,
                    "latency": 0,
                    "latencyMs": 0,
                    "chat": "unknown",
                    "summary": format!("{route_name}: could not connect ({e})."),
                }),
            );
        }
    };
    let res = probe_single_exit(
        state,
        exit,
        &route_name,
        prov_id,
        prov_kind,
        prov_name,
        prov_base,
        prov_key,
        now,
    )
    .await;
    persist_route_result(
        &state.backend.state_dir,
        route_id,
        prov_kind,
        res["ok"].as_bool().unwrap_or(false),
        res["status"].as_u64().unwrap_or(0) as u16,
        res["chat"].as_str().unwrap_or("unknown"),
        res["latency"].as_u64().unwrap_or(0),
    );
    let status = if res["error"]["type"]=="route_unreachable" { StatusCode::BAD_GATEWAY } else { StatusCode::OK };
    (status, res)
}

pub(super) async fn probe_chat(
    state: &StandaloneState,
    exit: Exit,
    model: &super::model_registry::ModelRecord,
    config: &Value,
    now: u64,
) -> (u16, &'static str, &'static str) {
    probe_once(state, exit, model, config, now, None, false).await
}

pub(super) async fn probe_model(
    state: &StandaloneState,
    exit: Exit,
    model: &super::model_registry::ModelRecord,
    config: &Value,
    now: u64,
) -> (u16, &'static str, &'static str) {
    probe_once(state, exit, model, config, now, None, true).await
}

fn model_only(raw: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(raw) else { return false };
    let mut scopes = [value.get("scope"), value.pointer("/error/scope")].into_iter().flatten();
    scopes.next().is_some_and(|s| s == "model") && scopes.all(|s| s == "model")
}

async fn probe_once(
    state: &StandaloneState,
    exit: Exit,
    model: &super::model_registry::ModelRecord,
    config: &Value,
    now: u64,
    original: Option<&super::native_relay_feedback::Feedback>,
    checking_model: bool,
) -> (u16, &'static str, &'static str) {
    use super::{
        native_reply,
        native_upstream::{self, Sent, Target},
    };
    let prov_kind = config["kind"].as_str().unwrap_or(&model.provider_id);
    let timeout = std::time::Duration::from_secs(30);
    let is_relay = matches!(exit, Exit::Relay { .. });
    let target = Target {
        model,
        config,
        exit,
        timeout,
        now,
        incoming_headers: BTreeMap::new(),
    };
    let request = json!({"model":model.upstream_id,"messages":[{"role":"user","content":"Reply with OK."}],"max_tokens":8,"stream":true});
    let attempt = async {
        let mut feedback = super::native_relay_feedback::Feedback::default();
        // One diagnostic sample must never recycle a relay or change the caller's wait.
        let (result, _) = super::native_retry::observe(
            native_upstream::send_inner(state, target, request, &mut feedback)
        ).await;
        if let Some(status) = feedback.platform_status {
            return if status < 500 {
                (status, "refused", "could not access this relay. Check its public URL, deployment protection and token. Use Update for an old Vercel URL")
            } else {
                (status, "unknown", "could not verify the relay runtime. Check its public URL and deployment protection")
            };
        }
        if original.is_some_and(|first| !first.same_exit(&feedback)) {
            return (0, "unknown", "relay instance changed during verification");
        }
        match result {
            Ok(Sent::Stream(body, guard)) => {
                match native_reply::collect(body, native_reply::Observer::new(1, guard), timeout)
                    .await
                    .0
                {
                    Ok(data) if data["choices"][0]["finish_reason"].is_string() => {
                        (200, "ok", "answered a small chat request")
                    }
                    _ => (502, "incomplete", "did not complete the chat response"),
                }
            }
            Ok(Sent::Refused(st, text))
                if prov_kind == "kilo" && super::kilo_service::is_address_limit(st, &text) =>
            {
                (st, "limited", "reached the free limit on this address")
            }
            Ok(Sent::Refused(429, text)) if checking_model && model_only(&text) => {
                (429, "model-limit", "reported a limit for this model only")
            }
            Ok(Sent::Refused(429, text)) if is_relay && prov_kind == "free" && feedback.instance.is_none() => {
                if feedback.runtime && (super::native_routing::unscoped_free_limit(429, &text)
                    || super::native_routing::address_limit("free",429,&text)) {
                    (429, "used-up", "reached the OpenCode Free limit")
                } else {
                    (429, "provider-limit", "returned a limit without a verifiable relay instance")
                }
            }
            Ok(Sent::Refused(429, text)) if prov_kind == "free" && (super::native_routing::unscoped_free_limit(429, &text)
                || super::native_routing::address_limit("free",429,&text)) => {
                (429, "used-up", "reached the OpenCode Free limit")
            }
            Ok(Sent::Refused(429, _)) => (429, "busy", "was rate limited without a confirmed exit limit"),
            Ok(Sent::Refused(st, _)) => (st, "refused", "refused the chat request"),
            Err(_) => (502, "unknown", "could not complete the chat request"),
        }
    };
    let (status, chat, note) =
        tokio::time::timeout(timeout, attempt)
            .await
            .unwrap_or((504, "unknown", "timed out"));
    (status, chat, note)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passing_opencode_test_clears_stale_exhausted_until() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("vault.key"), vec![7u8; 32]).unwrap();
        let initial = json!({
            "enabled": true,
            "routeId": "direct",
            "providers": [{ "id": "opencode", "kind": "free", "enabled": true }],
            "routes": [
                {
                    "id": "direct",
                    "kind": "direct",
                    "enabled": true,
                    "exhaustedUntil": 999_999_999_999u64,
                    "cooldownUntil": 888_888_888_888u64,
                    "status": "used-up",
                    "failures": 3
                }
            ]
        });
        crate::storage::save_settings(dir.path(), initial).unwrap();

        persist_route_result(dir.path(), "direct", "kilo", true, 200, "ok", 120);
        persist_route_result(dir.path(), "direct", "opencode", true, 200, "ok", 115);
        let after_kilo = crate::storage::load_settings(dir.path()).unwrap();
        assert!(after_kilo["routes"][0].get("exhaustedUntil").is_some());

        persist_route_result(dir.path(), "direct", "free", true, 200, "ok", 110);
        let after_oc = crate::storage::load_settings(dir.path()).unwrap();
        let direct = &after_oc["routes"][0];
        assert!(direct.get("exhaustedUntil").is_none());
        assert!(direct.get("cooldownUntil").is_none());
        assert_eq!(direct["status"], "healthy");
        assert_eq!(direct["failures"], 0);
        assert_eq!(direct["latency"], 110);
    }

    #[test]
    fn check_rank_prefers_opencode_check_models() {
        assert_eq!(check_rank("deepseek-v4.1-flash-free"), 0);
        assert_eq!(check_rank("glm-5.3-flash-free"), 1);
        assert_eq!(check_rank("minimax-m3.1-flash-free"), 2);
        assert_eq!(check_rank("big-pickle"), 3);
    }
}
