//! Shared route planning, multi-region VPN exit-group dispatch (Surfshark & Psiphon),
//! proxy-pool rotation, and clean upstream error formatting.
use super::compatible_exit::Exit;
use super::model_registry::ModelRecord;
use super::native_exit_resolver;
use super::native_psiphon;
use super::native_routing::is_exhausted_refusal;
use super::native_server::StandaloneState;
use super::native_surfshark;
use super::tor_opencode_pool;
use super::native_tool_guard::ToolGuard;
use super::native_upstream::{self, Sent, Target};
use super::native_vpn_common::ExitScope;
use super::kilo_service;
use axum::body::Body;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const OPENCODE_SPENT_TTL_MS: u64 = 6 * 3_600_000;
const KILO_SPENT_TTL_MS: u64 = 30 * 60_000;

/// Extracts a human-readable message from upstream JSON or HTML error bodies
/// without ever slicing raw JSON mid-object (parity with `backend/gateway.ts:formatModelError`).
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
        "tor" => tor_opencode_pool::ready_count(scope),
        _ => 0,
    }
}

pub(super) fn group_live_count(group: &str, scope: ExitScope) -> usize {
    match group {
        "surfshark" => native_surfshark::live_count_for(scope),
        "psiphon" => native_psiphon::live_count_for(scope),
        "tor" => tor_opencode_pool::live_count(),
        _ => 0,
    }
}

pub(super) fn group_skips(settings: &Value, group: &str) -> bool {
    match group {
        "surfshark" => native_surfshark::skips(settings),
        "psiphon" => native_psiphon::skips(settings),
        "tor" => true,
        _ => true,
    }
}

pub(super) fn group_unavailable_reason(settings: &Value, group: &str, scope: ExitScope) -> String {
    match group {
        "surfshark" => native_surfshark::unavailable_reason(settings, scope),
        "psiphon" => native_psiphon::unavailable_reason(settings, scope),
        "tor" => tor_opencode_pool::unavailable_reason(),
        _ => format!("Route '{group}' is unavailable"),
    }
}

#[cfg(test)]
pub(super) use super::native_route_plan::plan_routes_for_provider;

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
    RelayError {
        status: u16,
        message: String,
        outage: Option<super::platform_outage::Outage>,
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
    let scope = ExitScope::for_provider(kind, config);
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
    let mut feedback = super::native_relay_feedback::Feedback::default();
    match native_upstream::send_with_feedback(state, target, chat.clone(), &mut feedback).await {
        Ok(Sent::Stream(body, guard)) => RouteSendOutcome::Stream {
            route_label: route,
            region: None,
            body,
            guard,
        },
        Ok(Sent::Refused(status, raw)) => {
            let exhausted = scope == ExitScope::OpenCode
                && (feedback.confirmed || super::native_routing::address_limit(kind, status, &raw));
            if exhausted && route == "tor" {
                super::native_tor::record_burned_current();
            }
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
        Err(message) if feedback.platform_status.is_some() => RouteSendOutcome::RelayError {
            status: feedback.platform_status.unwrap_or(502),
            message,
            outage: feedback.outage,
        },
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
    use std::sync::atomic::AtomicU64;
    static CANARY_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = CANARY_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut incoming_headers = BTreeMap::new();
    incoming_headers.insert("x-session-id".to_owned(), format!("canary-{now}-{seq}"));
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
        incoming_headers,
    };
    verify_result(target.timeout, Box::pin(native_upstream::send(state, target, probe))).await
}

// The outer deadline also covers a refusal that sends headers and stalls mid-body.
// A countdown, missing reply or oversized explanation is inconclusive on its own.
async fn verify_result(
    timeout: Duration,
    request: impl std::future::Future<Output = Result<Sent, String>>,
) -> CanaryVerdict {
    let observed = super::native_retry::observe(request);
    match tokio::time::timeout(timeout, observed).await {
        Ok((Ok(Sent::Stream(..)), _)) => CanaryVerdict::Clean,
        Ok((Ok(Sent::Refused(st, text)), _))
            if text.len() <= 2048 && is_exhausted_refusal(st, &text) => CanaryVerdict::Exhausted,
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
    let max_tries = group_live_count(group, scope).max(1);
    let mut tried: HashSet<String> = HashSet::new();
    let mut last_refused: Option<(u16, String, String, String)> = None;
    let mut last_clean_refusal: Option<(String, String, String)> = None;
    let mut clean_refusals: usize = 0;
    let mut last_err: Option<(String, String)> = None;
    let mut any_exhausted = false;
    let mut any_kilo_limit = false;
    let group_label = match group {
        "surfshark" => "Surfshark",
        "tor" => "Tor",
        _ => "Psiphon",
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
        let picked = match group {
            "surfshark" => native_surfshark::pick_exit(&latest_settings, &tried, scope)
                .map(|p| (p.region, format!("socks5h://127.0.0.1:{}", p.port), p.port)),
            "psiphon" => native_psiphon::pick_exit(&latest_settings, &tried, scope)
                .map(|p| (p.region, format!("socks5h://127.0.0.1:{}", p.port), p.port)),
            "tor" => tor_opencode_pool::pick_exit(&tried, scope)
                .map(|p| (p.slot_id, p.socks_url, 0)),
            _ => None,
        };
        let Some((region, exit_url, port)) = picked else {
            break;
        };
        let lease = match (scope, group) {
            (ExitScope::OpenCode, "surfshark") => super::surfshark_opencode_pool::lease_exit(&region, port),
            (ExitScope::OpenCode, "psiphon") => super::psiphon_opencode_pool::lease_exit(&region, port),
            _ => None,
        };
        let skips = group_skips(&latest_settings, group);
        let route_label = format!("{candidate_route}:{region}");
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
                    "tor" => {
                        tor_opencode_pool::record_ok(&region);
                    }
                    _ => {}
                }
                let body = match lease {
                    Some(lease) => lease.wrap(body),
                    None => body,
                };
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
                                "tor" => tor_opencode_pool::record_spent(
                                    &state.backend.state_dir,
                                    &region,
                                    now,
                                ),
                                _ => {}
                            }
                            if skips {
                                last_refused = Some((status, formatted, raw, region));
                                continue;
                            }
                        }
                        CanaryVerdict::Clean => {
                            if group == "surfshark" {
                                super::surfshark_opencode_pool::record_clean_refusal(
                                    state, &region,
                                );
                            } else if group == "psiphon" {
                                super::psiphon_opencode_pool::record_clean_refusal(
                                    state, &region,
                                );
                            } else if group == "tor" {
                                super::tor_opencode_pool::record_clean_refusal(&region);
                            }
                            clean_refusals += 1;
                            let clean_msg = format!(
                                "OpenCode Free refused this request (HTTP 429), even though {group_label} {region} is working (a small check passed). Try another model, a shorter conversation, or fewer tools."
                            );
                            if skips && clean_refusals <= 1 {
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
                        scope,
                    ),
                    "psiphon" => {
                        native_psiphon::record_failed(&state.backend.state_dir, &region, scope);
                    }
                    "tor" => {
                        tor_opencode_pool::record_failed(&region);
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
            native_exit_resolver::resolve_proxy_pool_exit(settings, &state.proxies, now, &tried, &model.provider_id, scope)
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
                    state.proxies.record_model_refusal(&url, now);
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

#[cfg(test)]
#[path = "confirmation_tests.rs"]
mod confirmation_tests;
