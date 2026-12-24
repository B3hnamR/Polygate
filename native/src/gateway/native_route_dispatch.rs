//! Shared route planning, multi-region VPN exit-group dispatch (Surfshark & Psiphon),
//! proxy-pool rotation, and clean upstream error formatting.
//! Shared by both `native_inference.rs` (`/v1/*`) and `native_agent_turn.rs` (Agent UI).
use super::compatible_exit::Exit;
use super::model_registry::ModelRecord;
use super::native_diagnostics::LogEvent;
use super::native_exit_resolver;
use super::native_psiphon;
use super::native_routing::is_exhausted_refusal;
use super::native_server::StandaloneState;
use super::native_surfshark;
use super::native_tool_guard::ToolGuard;
use super::native_upstream::{self, Sent, Target};
use super::native_vpn_common::ExitScope;
use super::kilo_service;
use axum::body::Body;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

const OPENCODE_SPENT_TTL_MS: u64 = 6 * 3_600_000;
const KILO_SPENT_TTL_MS: u64 = 30 * 60_000;

/// Extracts a human-readable message from upstream JSON or HTML error bodies
/// without ever slicing raw JSON mid-object (parity with `backend/gateway.ts:formatModelError`
/// and `backend/plain-error.ts`).
pub(super) fn format_upstream_error(model: &str, status: u16, raw: &str) -> String {
    let extracted = extract_plain_text(raw, 0);
    if status == 429 && is_exhausted_refusal(status, raw) {
        let lower = raw.to_ascii_lowercase();
        if lower.contains("freeusagelimit") || lower.contains("free usage limit") {
            return format!(
                "{model} HTTP 429: OpenCode Free usage limit reached for this exit. Try another route/location or model."
            );
        }
    }
    if extracted.is_empty() {
        return format!("{model} HTTP {status}");
    }
    let snippet: String = extracted.chars().take(320).collect();
    format!("{model} HTTP {status}: {snippet}")
}

fn extract_plain_text(raw: &str, depth: u8) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if depth < 2 && (trimmed.starts_with('{') || trimmed.starts_with('[')) {
        if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
            if let Some(obj) = parsed.as_object() {
                let err_obj = obj.get("error").and_then(Value::as_object);
                let msg = err_obj
                    .and_then(|e| e.get("message").and_then(Value::as_str))
                    .or_else(|| obj.get("error").and_then(Value::as_str))
                    .or_else(|| obj.get("message").and_then(Value::as_str))
                    .or_else(|| obj.get("detail").and_then(Value::as_str))
                    .or_else(|| err_obj.and_then(|e| e.get("code").and_then(Value::as_str)));
                if let Some(m) = msg.map(str::trim).filter(|s| !s.is_empty()) {
                    let clean = extract_plain_text(m, depth + 1);
                    if !clean.is_empty() {
                        let code_tag = err_obj.and_then(|e| {
                            e.get("reason")
                                .or_else(|| e.get("type"))
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty() && *s != "error")
                        });
                        if let Some(tag) = code_tag
                            && !clean.contains(tag)
                        {
                            return format!("{clean} ({tag})");
                        }
                        return clean;
                    }
                }
            }
        } else if let Some(inner) = regex_like_json_message(trimmed) {
            return inner;
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<!doctype html") || lower.starts_with("<html") {
        if let Some(title) = extract_html_title(trimmed) {
            return title;
        }
        return "Upstream returned an HTML error page".to_owned();
    }
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn regex_like_json_message(raw: &str) -> Option<String> {
    for key in ["\"message\"", "\"detail\"", "\"error\""] {
        if let Some(pos) = raw.find(key) {
            let after_key = raw[pos + key.len()..].trim_start();
            let Some(after_colon) = after_key.strip_prefix(':') else {
                continue;
            };
            let Some(after_quote) = after_colon.trim_start().strip_prefix('"') else {
                continue;
            };
            let mut out = String::new();
            let mut chars = after_quote.chars();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    match chars.next() {
                        Some('"') => out.push('"'),
                        Some('\\') => out.push('\\'),
                        Some('n' | 'r' | 't') => out.push(' '),
                        Some(other) => out.push(other),
                        None => break,
                    }
                } else if ch == '"' {
                    break;
                } else {
                    out.push(ch);
                }
            }
            let norm = out.split_whitespace().collect::<Vec<_>>().join(" ");
            if !norm.is_empty() {
                return Some(norm);
            }
        }
    }
    None
}

fn extract_html_title(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let start_tag = lower.find("<title")?;
    let after_open = lower[start_tag..].find('>')? + start_tag + 1;
    let end_tag = lower[after_open..].find("</title>")? + after_open;
    let title = raw[after_open..end_tag]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!title.is_empty()).then_some(title)
}

pub(super) fn group_ready_count(settings: &Value, group: &str, scope: ExitScope) -> usize {
    match group {
        "surfshark" => native_surfshark::ready_count(settings, scope),
        "psiphon" => native_psiphon::ready_count(settings, scope),
        _ => 0,
    }
}

pub(super) fn group_live_count(group: &str) -> usize {
    match group {
        "surfshark" => native_surfshark::live_count(),
        "psiphon" => native_psiphon::live_count(),
        _ => 0,
    }
}

pub(super) fn group_skips(settings: &Value, group: &str) -> bool {
    match group {
        "surfshark" => native_surfshark::skips(settings),
        "psiphon" => native_psiphon::skips(settings),
        _ => true,
    }
}

pub(super) fn group_unavailable_reason(settings: &Value, group: &str, scope: ExitScope) -> String {
    match group {
        "surfshark" => native_surfshark::unavailable_reason(settings, scope),
        "psiphon" => native_psiphon::unavailable_reason(settings, scope),
        _ => format!("Route '{group}' is unavailable"),
    }
}

/// Plans the ordered list of route IDs for a provider request, matching
/// `backend/transport.ts:224-296` (`providers[].routes.ids`, `paused`, `backups`,
/// global `routeId`, `rotate`, `failover`, `exhaustedFailover`, `allowDirect`,
/// and exit-group readiness).
pub(super) fn plan_routes_for_provider(
    settings: &Value,
    config: &Value,
    kind: &str,
    now: u64,
    spread_cursor: &AtomicUsize,
) -> Result<Vec<String>, String> {
    let failover_enabled = settings
        .get("failover")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let exhausted_failover = settings
        .get("exhaustedFailover")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let allow_direct = settings
        .get("allowDirect")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let rotate_on = settings
        .get("rotate")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let spread_direct = settings
        .get("spreadDirect")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let scope = ExitScope::from_provider_kind(kind);

    let routes_arr = settings.get("routes").and_then(Value::as_array);
    let paused_set: Vec<String> = config
        .pointer("/routes/paused")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let route_usable = |rid: &str| -> bool {
        if paused_set.iter().any(|p| p == rid) {
            return false;
        }
        if let Some(m) = routes_arr.and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(rid))
        }) {
            if m.get("enabled").and_then(Value::as_bool) == Some(false)
                || m.get("paused").and_then(Value::as_bool) == Some(true)
            {
                return false;
            }
            if m.get("cooldownUntil")
                .and_then(Value::as_u64)
                .is_some_and(|u| u > now)
            {
                return false;
            }
            if matches!(scope, ExitScope::OpenCode)
                && m.get("exhaustedUntil")
                    .and_then(Value::as_u64)
                    .is_some_and(|u| u > now)
            {
                return false;
            }
        }
        if let Some(group) = native_exit_resolver::exit_group_of(settings, rid)
            && group_ready_count(settings, group, scope) == 0
        {
            return false;
        }
        true
    };

    let explicit_ids: Option<Vec<String>> = config
        .pointer("/routes/ids")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .or_else(|| {
            config
                .get("routeId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_owned()])
        });

    let allow_backups = config
        .pointer("/routes/backups")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && exhausted_failover;

    let append_global_backups = |ids: &mut Vec<String>| {
        if let Some(arr) = routes_arr {
            for r in arr {
                let rid = r.get("id").and_then(Value::as_str).unwrap_or("");
                if rid.is_empty()
                    || r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false)
                    || ids.iter().any(|x| x == rid)
                {
                    continue;
                }
                let rkind = r.get("kind").and_then(Value::as_str).unwrap_or("");
                if rkind == "direct" && !allow_direct {
                    continue;
                }
                if route_usable(rid) {
                    ids.push(rid.to_owned());
                }
            }
        }
    };

    let mut route_ids: Vec<String> = Vec::new();
    if let Some(exp) = explicit_ids {
        for rid in &exp {
            if route_usable(rid) && !route_ids.iter().any(|x| x == rid) {
                route_ids.push(rid.clone());
            }
        }
        // If explicit exit-group route(s) are strictly disconnected (not merely used up),
        // never leak to backup routes even when `backups: true`.
        let all_groups_disconnected = route_ids.is_empty()
            && !exp.is_empty()
            && exp.iter().all(|rid| {
                native_exit_resolver::exit_group_of(settings, rid)
                    .is_some_and(|g| group_live_count(g) == 0)
            });
        if all_groups_disconnected
            && let Some(group) = exp
                .iter()
                .find_map(|rid| native_exit_resolver::exit_group_of(settings, rid))
        {
            return Err(group_unavailable_reason(settings, group, scope));
        }
        if allow_backups {
            append_global_backups(&mut route_ids);
        }
        if route_ids.is_empty() {
            if let Some(group) = exp
                .iter()
                .find_map(|rid| native_exit_resolver::exit_group_of(settings, rid))
            {
                return Err(group_unavailable_reason(settings, group, scope));
            }
            return Err(
                "None of the routes chosen for this provider can take this request right now."
                    .to_owned(),
            );
        }
        return Ok(route_ids);
    }

    if rotate_on
        && let Some(arr) = routes_arr
    {
        let mut pool: Vec<String> = arr
            .iter()
            .filter(|r| !r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false))
            .filter(|r| r.get("kind").and_then(Value::as_str) != Some("direct") || spread_direct)
            .filter_map(|r| r.get("id").and_then(Value::as_str))
            .filter(|rid| route_usable(rid))
            .map(str::to_owned)
            .collect();
        if pool.len() > 1 {
            let off = spread_cursor.fetch_add(1, Ordering::Relaxed) % pool.len();
            pool.rotate_left(off);
        }
        route_ids.extend(pool);
    }
    let active = settings
        .get("routeId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if route_ids.is_empty()
        && let Some(act) = active
        && route_usable(act)
    {
        route_ids.push(act.to_owned());
    }
    if failover_enabled || exhausted_failover {
        append_global_backups(&mut route_ids);
    }
    if route_ids.is_empty() && routes_arr.is_none() {
        route_ids.push("direct".to_owned());
    }
    if route_ids.is_empty() {
        if let Some(act) = active
            && let Some(group) = native_exit_resolver::exit_group_of(settings, act)
        {
            return Err(group_unavailable_reason(settings, group, scope));
        }
        return Err("All configured routes are unavailable or cooling down.".to_owned());
    }
    Ok(route_ids)
}

pub(super) enum RouteSendOutcome {
    Stream {
        route_label: String,
        region: Option<String>,
        body: Body,
        guard: Option<ToolGuard>,
    },
    Refused {
        status: u16,
        message: String,
        raw: String,
        exhausted: bool,
        kilo_limit: bool,
        route_label: String,
        region: Option<String>,
    },
    Failed {
        message: String,
        route_label: String,
        region: Option<String>,
    },
}

fn route_disabled_in_settings(settings: &Value, route_id: &str) -> bool {
    settings
        .get("routes")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(route_id))
        })
        .is_some_and(|r| r.get("enabled").and_then(Value::as_bool) == Some(false))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn send_on_route(
    state: &StandaloneState,
    settings: &Value,
    model: &ModelRecord,
    config: &Value,
    kind: &str,
    candidate_route: &str,
    chat: &Value,
    timeout: Duration,
    now: u64,
    incoming_headers: &BTreeMap<String, String>,
    canceled: Option<&AtomicBool>,
) -> RouteSendOutcome {
    let scope = ExitScope::from_provider_kind(kind);
    if let Some(group) = native_exit_resolver::exit_group_of(settings, candidate_route) {
        return send_on_exit_group(
            state,
            settings,
            model,
            config,
            candidate_route,
            group,
            scope,
            chat,
            timeout,
            now,
            incoming_headers,
            canceled,
        )
        .await;
    }
    if candidate_route == "proxy-pool" {
        return send_on_proxy_pool(
            state,
            settings,
            model,
            config,
            kind,
            scope,
            chat,
            timeout,
            now,
            incoming_headers,
            canceled,
        )
        .await;
    }
    let (route, exit) = match native_exit_resolver::resolve_exit(
        settings,
        Some(candidate_route),
        &state.proxies,
        now,
    ) {
        Ok(pair) => pair,
        Err(message) => {
            return RouteSendOutcome::Failed {
                message,
                route_label: candidate_route.to_owned(),
                region: None,
            };
        }
    };
    let target = Target {
        model,
        config,
        exit,
        timeout,
        now,
        incoming_headers: incoming_headers.clone(),
    };
    match native_upstream::send(state, target, chat.clone()).await {
        Ok(Sent::Stream(body, guard)) => RouteSendOutcome::Stream {
            route_label: route,
            region: None,
            body,
            guard,
        },
        Ok(Sent::Refused(status, raw)) => {
            let exhausted = is_exhausted_refusal(status, &raw);
            let kilo_limit = kind == "kilo" && kilo_service::is_address_limit(status, &raw);
            RouteSendOutcome::Refused {
                status,
                message: format_upstream_error(&model.id, status, &raw),
                raw,
                exhausted,
                kilo_limit,
                route_label: route,
                region: None,
            }
        }
        Err(message) => RouteSendOutcome::Failed {
            message,
            route_label: route,
            region: None,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CanaryVerdict {
    Exhausted,
    Clean,
    Unknown,
}

async fn canary_check_exit(
    state: &StandaloneState,
    model: &ModelRecord,
    config: &Value,
    exit: Exit,
    timeout: Duration,
    now: u64,
) -> CanaryVerdict {
    let probe = serde_json::json!({
        "model": model.upstream_id,
        "messages": [{ "role": "user", "content": "Reply with OK." }],
        "max_tokens": 8,
        "stream": true,
    });
    let target = Target {
        model,
        config,
        exit,
        timeout: timeout.min(Duration::from_secs(15)),
        now,
        incoming_headers: BTreeMap::new(),
    };
    match native_upstream::send(state, target, probe).await {
        Ok(Sent::Stream(..)) => CanaryVerdict::Clean,
        Ok(Sent::Refused(st, text)) if is_exhausted_refusal(st, &text) => CanaryVerdict::Exhausted,
        _ => CanaryVerdict::Unknown,
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_on_exit_group(
    state: &StandaloneState,
    settings: &Value,
    model: &ModelRecord,
    config: &Value,
    candidate_route: &str,
    group: &str,
    scope: ExitScope,
    chat: &Value,
    timeout: Duration,
    now: u64,
    incoming_headers: &BTreeMap<String, String>,
    canceled: Option<&AtomicBool>,
) -> RouteSendOutcome {
    if route_disabled_in_settings(settings, candidate_route) {
        return RouteSendOutcome::Failed {
            message: format!("Selected route '{candidate_route}' is disabled"),
            route_label: candidate_route.to_owned(),
            region: None,
        };
    }
    let max_tries = group_live_count(group).max(1);
    let mut tried: HashSet<String> = HashSet::new();
    let mut last_refused: Option<(u16, String, String, String)> = None;
    let mut last_clean_refusal: Option<(String, String, String)> = None;
    let mut clean_refusals: usize = 0;
    let mut last_err: Option<(String, String)> = None;
    let mut any_exhausted = false;
    let mut any_kilo_limit = false;
    let group_label = if group == "surfshark" {
        "Surfshark"
    } else {
        "Psiphon"
    };
    let mut latest_settings = settings.clone();

    for _ in 0..max_tries {
        if canceled.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return RouteSendOutcome::Failed {
                message: "Turn canceled".to_owned(),
                route_label: candidate_route.to_owned(),
                region: None,
            };
        }
        if let Some(fresh) = crate::storage::load_settings(&state.backend.state_dir) {
            latest_settings = fresh;
        }
        let pick = match group {
            "surfshark" => native_surfshark::pick_exit(&latest_settings, &tried, scope),
            "psiphon" => native_psiphon::pick_exit(&latest_settings, &tried, scope),
            _ => None,
        };
        let Some(pick) = pick else {
            break;
        };
        let skips = group_skips(&latest_settings, group);
        let region = pick.region.clone();
        let route_label = format!("{candidate_route}:{region}");
        let exit_url = format!("socks5h://127.0.0.1:{}", pick.port);
        tried.insert(region.clone());

        let target = Target {
            model,
            config,
            exit: Exit::Proxy {
                url: exit_url.clone(),
            },
            timeout,
            now,
            incoming_headers: incoming_headers.clone(),
        };
        match native_upstream::send(state, target, chat.clone()).await {
            Ok(Sent::Stream(body, guard)) => {
                match group {
                    "surfshark" => {
                        native_surfshark::record_ok(&state.backend.state_dir, &region, scope);
                    }
                    "psiphon" => {
                        native_psiphon::record_ok(&state.backend.state_dir, &region, scope);
                    }
                    _ => {}
                }
                return RouteSendOutcome::Stream {
                    route_label,
                    region: Some(region),
                    body,
                    guard,
                };
            }
            Ok(Sent::Refused(status, raw)) => {
                let exhausted = scope == ExitScope::OpenCode && is_exhausted_refusal(status, &raw);
                let kilo_limit =
                    scope == ExitScope::Kilo && kilo_service::is_address_limit(status, &raw);
                let formatted = format_upstream_error(&model.id, status, &raw);
                if exhausted {
                    match canary_check_exit(
                        state,
                        model,
                        config,
                        Exit::Proxy { url: exit_url },
                        timeout,
                        now,
                    )
                    .await
                    {
                        CanaryVerdict::Exhausted => {
                            any_exhausted = true;
                            match group {
                                "surfshark" => native_surfshark::record_spent(
                                    &state.backend.state_dir,
                                    &latest_settings,
                                    &region,
                                    ExitScope::OpenCode,
                                    OPENCODE_SPENT_TTL_MS,
                                    now,
                                ),
                                "psiphon" => native_psiphon::record_spent(
                                    &state.backend.state_dir,
                                    &latest_settings,
                                    &region,
                                    ExitScope::OpenCode,
                                    OPENCODE_SPENT_TTL_MS,
                                    now,
                                ),
                                _ => {}
                            }
                            state.events.push(LogEvent {
                                id: 0,
                                ts_ms: now,
                                level: "info".into(),
                                tag: group.into(),
                                message: format!(
                                    "{group_label} {region} confirmed used up for OpenCode Free; trying next location"
                                ),
                                status: Some(status),
                                provider: Some(model.provider_id.clone()),
                            });
                            if skips {
                                last_refused = Some((status, formatted, raw, region));
                                continue;
                            }
                        }
                        CanaryVerdict::Clean => {
                            clean_refusals += 1;
                            let clean_msg = format!(
                                "OpenCode Free refused this request (HTTP 429), even though {group_label} {region} is working (a small check passed). Try another model, a shorter conversation, or fewer tools."
                            );
                            state.events.push(LogEvent {
                                id: 0,
                                ts_ms: now,
                                level: "info".into(),
                                tag: group.into(),
                                message: clean_msg.clone(),
                                status: Some(status),
                                provider: Some(model.provider_id.clone()),
                            });
                            if skips && clean_refusals <= 2 {
                                last_clean_refusal = Some((clean_msg, raw, region));
                                continue;
                            }
                            return RouteSendOutcome::Refused {
                                status: 429,
                                message: clean_msg,
                                raw,
                                exhausted: false,
                                kilo_limit: false,
                                route_label,
                                region: Some(region),
                            };
                        }
                        CanaryVerdict::Unknown => {
                            if skips && clean_refusals < 1 {
                                clean_refusals += 1;
                                last_refused = Some((status, formatted, raw, region));
                                continue;
                            }
                            return RouteSendOutcome::Refused {
                                status,
                                message: formatted,
                                raw,
                                exhausted: false,
                                kilo_limit: false,
                                route_label,
                                region: Some(region),
                            };
                        }
                    }
                } else if kilo_limit {
                    any_kilo_limit = true;
                    match group {
                        "surfshark" => native_surfshark::record_spent(
                            &state.backend.state_dir,
                            &latest_settings,
                            &region,
                            ExitScope::Kilo,
                            KILO_SPENT_TTL_MS,
                            now,
                        ),
                        "psiphon" => native_psiphon::record_spent(
                            &state.backend.state_dir,
                            &latest_settings,
                            &region,
                            ExitScope::Kilo,
                            KILO_SPENT_TTL_MS,
                            now,
                        ),
                        _ => {}
                    }
                    state.events.push(LogEvent {
                        id: 0,
                        ts_ms: now,
                        level: "info".into(),
                        tag: group.into(),
                        message: format!(
                            "{group_label} {region} hit Kilo's free limit; trying next location"
                        ),
                        status: Some(status),
                        provider: Some(model.provider_id.clone()),
                    });
                    if skips {
                        last_refused = Some((status, formatted, raw, region));
                        continue;
                    }
                } else if skips
                    && (matches!(status, 502..=504)
                        || (status == 403 && scope == ExitScope::OpenCode))
                {
                    last_refused = Some((status, formatted, raw, region));
                    continue;
                }
                return RouteSendOutcome::Refused {
                    status,
                    message: formatted,
                    raw,
                    exhausted,
                    kilo_limit,
                    route_label,
                    region: Some(region),
                };
            }
            Err(message) => {
                match group {
                    "surfshark" => native_surfshark::record_failed(
                        &state.backend.state_dir,
                        &latest_settings,
                        &region,
                    ),
                    "psiphon" => {
                        native_psiphon::record_failed(&state.backend.state_dir, &region);
                    }
                    _ => {}
                }
                last_err = Some((message, region));
            }
        }
    }

    if let Some(fresh) = crate::storage::load_settings(&state.backend.state_dir) {
        latest_settings = fresh;
    }
    if tried.is_empty() {
        return RouteSendOutcome::Failed {
            message: group_unavailable_reason(&latest_settings, group, scope),
            route_label: candidate_route.to_owned(),
            region: None,
        };
    }
    if let Some((msg, raw, region)) = last_clean_refusal
        && !any_exhausted
    {
        return RouteSendOutcome::Refused {
            status: 429,
            message: msg,
            raw,
            exhausted: false,
            kilo_limit: false,
            route_label: format!("{candidate_route}:{region}"),
            region: Some(region),
        };
    }
    if any_exhausted && group_skips(&latest_settings, group) {
        let count = tried.len();
        let reason = group_unavailable_reason(&latest_settings, group, scope);
        let raw = last_refused
            .as_ref()
            .map(|(_, _, r, _)| r.clone())
            .unwrap_or_default();
        let last_reg = last_refused.as_ref().map(|(_, _, _, reg)| reg.clone());
        return RouteSendOutcome::Refused {
            status: 429,
            message: format!("Tried {count} {group_label} location(s). {reason}"),
            raw,
            exhausted: true,
            kilo_limit: false,
            route_label: candidate_route.to_owned(),
            region: last_reg,
        };
    }
    if any_kilo_limit && group_skips(&latest_settings, group) {
        let count = tried.len();
        let reason = group_unavailable_reason(&latest_settings, group, scope);
        let raw = last_refused
            .as_ref()
            .map(|(_, _, r, _)| r.clone())
            .unwrap_or_default();
        let last_reg = last_refused.as_ref().map(|(_, _, _, reg)| reg.clone());
        return RouteSendOutcome::Refused {
            status: 429,
            message: format!("Tried {count} {group_label} location(s). {reason}"),
            raw,
            exhausted: false,
            kilo_limit: true,
            route_label: candidate_route.to_owned(),
            region: last_reg,
        };
    }
    if let Some((status, message, raw, region)) = last_refused {
        return RouteSendOutcome::Refused {
            status,
            message,
            raw,
            exhausted: false,
            kilo_limit: false,
            route_label: format!("{candidate_route}:{region}"),
            region: Some(region),
        };
    }
    let (message, region) = last_err.unwrap_or_else(|| {
        (
            group_unavailable_reason(&latest_settings, group, scope),
            String::new(),
        )
    });
    RouteSendOutcome::Failed {
        message,
        route_label: candidate_route.to_owned(),
        region: (!region.is_empty()).then_some(region),
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_on_proxy_pool(
    state: &StandaloneState,
    settings: &Value,
    model: &ModelRecord,
    config: &Value,
    kind: &str,
    scope: ExitScope,
    chat: &Value,
    timeout: Duration,
    now: u64,
    incoming_headers: &BTreeMap<String, String>,
    canceled: Option<&AtomicBool>,
) -> RouteSendOutcome {
    let max_tries = settings
        .pointer("/pool/retries")
        .and_then(Value::as_u64)
        .unwrap_or(3)
        .clamp(1, 10) as usize;
    let mut tried: HashSet<String> = HashSet::new();
    let mut last_refused: Option<(u16, String, String, bool, bool)> = None;
    let mut last_err: Option<String> = None;

    for _ in 0..max_tries {
        if canceled.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return RouteSendOutcome::Failed {
                message: "Turn canceled".to_owned(),
                route_label: "proxy-pool".to_owned(),
                region: None,
            };
        }
        let Ok((url, exit)) =
            native_exit_resolver::resolve_proxy_pool_exit(settings, &state.proxies, now, &tried)
        else {
            break;
        };
        tried.insert(url.clone());
        let target = Target {
            model,
            config,
            exit,
            timeout,
            now,
            incoming_headers: incoming_headers.clone(),
        };
        match native_upstream::send(state, target, chat.clone()).await {
            Ok(Sent::Stream(body, guard)) => {
                return RouteSendOutcome::Stream {
                    route_label: "proxy-pool".to_owned(),
                    region: None,
                    body,
                    guard,
                };
            }
            Ok(Sent::Refused(status, raw)) => {
                let exhausted = scope == ExitScope::OpenCode && is_exhausted_refusal(status, &raw);
                let kilo_limit = kind == "kilo" && kilo_service::is_address_limit(status, &raw);
                let message = format_upstream_error(&model.id, status, &raw);
                if exhausted {
                    state
                        .proxies
                        .mark_exhausted_exit(&url, now + OPENCODE_SPENT_TTL_MS, now);
                    last_refused = Some((status, message, raw, true, false));
                    continue;
                }
                if kilo_limit {
                    last_refused = Some((status, message, raw, false, true));
                    continue;
                }
                if status == 403 && scope == ExitScope::OpenCode {
                    last_refused = Some((status, message, raw, false, false));
                    continue;
                }
                return RouteSendOutcome::Refused {
                    status,
                    message,
                    raw,
                    exhausted,
                    kilo_limit,
                    route_label: "proxy-pool".to_owned(),
                    region: None,
                };
            }
            Err(message) => {
                last_err = Some(message);
            }
        }
    }

    if let Some((status, message, raw, exhausted, kilo_limit)) = last_refused {
        return RouteSendOutcome::Refused {
            status,
            message,
            raw,
            exhausted,
            kilo_limit,
            route_label: "proxy-pool".to_owned(),
            region: None,
        };
    }
    RouteSendOutcome::Failed {
        message: last_err.unwrap_or_else(|| "No healthy proxy available in proxy-pool".to_owned()),
        route_label: "proxy-pool".to_owned(),
        region: None,
    }
}
