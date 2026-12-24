//! DeepAI clean-route classification, `/deepai_code/theos` check-in probe,
//! and Stage-2 `/deepai_code/chat/completions` probe.
//! Extracted from `native_deepai_proxies.rs` to keep modules under 1,000 lines.
use super::native_deepai_stream::{build_deepai_headers, deepai_model_url};
use super::native_proxy_parser::ProxyCandidate;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const DEEPAI_CHECKIN_PATH: &str = "/theos";
const DEFAULT_PROBE_TIMEOUT_MS: u64 = 3_500;
const DEFAULT_CHAT_TIMEOUT_MS: u64 = 25_000;
pub const DEEPAI_CLEAN_ROUTE_ID: &str = "deepai-proxy-pool";

pub fn is_route_attached(settings: &Value) -> bool {
    let Some(prov) = settings
        .get("providers")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find(|p| {
                p.get("id").and_then(Value::as_str) == Some("deepai")
                    || p.get("kind").and_then(Value::as_str) == Some("deepai")
            })
        })
    else {
        return false;
    };
    let in_ids = prov
        .pointer("/routes/ids")
        .and_then(Value::as_array)
        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(DEEPAI_CLEAN_ROUTE_ID)));
    let paused = prov
        .pointer("/routes/paused")
        .and_then(Value::as_array)
        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(DEEPAI_CLEAN_ROUTE_ID)));
    in_ids && !paused
}

pub fn sync_route(state_dir: &std::path::Path, pool_urls: Vec<String>, fastest: Option<u64>, attach: bool) {
    let count = pool_urls.len();
    let status_text = if count > 0 {
        format!(
            "{count} clean DeepAI {}",
            if count == 1 { "proxy" } else { "proxies" }
        )
    } else {
        "No clean DeepAI proxy yet".to_owned()
    };
    let _ = crate::storage::update_settings(state_dir, |s| {
        let root = s.as_object_mut().ok_or("corrupt_settings")?;
        if count > 0 || attach {
            let routes = root.entry("routes").or_insert_with(|| json!([]));
            if let Some(arr) = routes.as_array_mut() {
                let mut obj = json!({
                    "id": DEEPAI_CLEAN_ROUTE_ID,
                    "name": "DeepAI Clean Proxies",
                    "kind": "proxy",
                    "url": "",
                    "enabled": count > 0,
                    "managed": true,
                    "only": "deepai",
                    "models": [],
                    "poolUrls": pool_urls,
                    "poolCount": count,
                    "status": status_text,
                    "cooldownUntil": 0,
                });
                if let Some(ms) = fastest
                    && let Some(m) = obj.as_object_mut()
                {
                    m.insert("latency".into(), json!(ms));
                }
                if let Some(old) = arr
                    .iter_mut()
                    .find(|r| r.get("id").and_then(Value::as_str) == Some(DEEPAI_CLEAN_ROUTE_ID))
                {
                    *old = obj;
                } else {
                    arr.push(obj);
                }
            }
        }
        if attach
            && count > 0
            && let Some(arr) = root.get_mut("providers").and_then(Value::as_array_mut)
            && let Some(prov) = arr
                .iter_mut()
                .find(|p| {
                    p.get("id").and_then(Value::as_str) == Some("deepai")
                        || p.get("kind").and_then(Value::as_str) == Some("deepai")
                })
                .and_then(Value::as_object_mut)
        {
            let mut ids: Vec<String> = prov
                .get("routes")
                .and_then(|r| r.get("ids"))
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .filter(|id| *id != DEEPAI_CLEAN_ROUTE_ID)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            ids.insert(0, DEEPAI_CLEAN_ROUTE_ID.to_owned());
            let paused: Vec<String> = prov
                .get("routes")
                .and_then(|r| r.get("paused"))
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .filter(|id| *id != DEEPAI_CLEAN_ROUTE_ID)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let mut r_obj = json!({ "ids": ids });
            if !paused.is_empty()
                && let Some(m) = r_obj.as_object_mut()
            {
                m.insert("paused".into(), json!(paused));
            }
            prov.insert("routes".into(), r_obj);
        }
        Ok::<_, &'static str>(())
    });
}

pub fn looks_like_html(body: &str, content_type: &str) -> bool {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("text/html") {
        return true;
    }
    let head: String = body.trim_start().chars().take(256).collect();
    let low = head.to_ascii_lowercase();
    low.starts_with("<!doctype html")
        || low.starts_with("<html")
        || low.contains("cf-browser-verification")
        || low.contains("just a moment...")
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Clean,
    NonProxyError(String),
    Dirty(String),
}

/// Ports `classifyCleanRoutePolicy` from `backend/providers/deepai/proxy-policy.ts`.
pub fn classify_clean_route(status: u16, body: &str, content_type: &str) -> Outcome {
    let html = looks_like_html(body, content_type);
    if matches!(status, 400 | 404 | 429) && !html {
        return Outcome::NonProxyError(format!("HTTP {status}"));
    }
    if !(200..300).contains(&status) {
        return Outcome::Dirty(if html {
            format!("WAF/HTML HTTP {status}")
        } else {
            format!("HTTP {status}")
        });
    }
    if body.trim().is_empty() || html {
        return Outcome::Dirty("empty_or_html".to_owned());
    }
    let Ok(parsed) = serde_json::from_str::<Value>(body) else {
        return Outcome::Dirty("invalid_json".to_owned());
    };
    let Some(obj) = parsed.as_object() else {
        return Outcome::Dirty("invalid_json".to_owned());
    };
    let code = obj
        .get("error")
        .and_then(|e| e.get("code"))
        .or_else(|| obj.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if code == "check_in_refused" {
        return Outcome::Dirty("check_in_refused".to_owned());
    }
    if obj.get("ok").and_then(Value::as_bool) == Some(true)
        || obj.get("enabled").is_some_and(|v| !v.is_null())
        || obj.get("check_in").is_some_and(Value::is_object)
    {
        return Outcome::Clean;
    }
    Outcome::Dirty("unexpected_payload".to_owned())
}

pub fn deepai_origin(settings: &Value) -> String {
    let raw = settings
        .pointer("/deepai/origin")
        .or_else(|| settings.pointer("/deepai/baseUrl"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("https://api.deepai.org")
        .trim()
        .trim_end_matches('/');
    raw.replace("https://api2.deepai.org", "https://api.deepai.org")
}

pub fn pick_scan_accounts(settings: &Value) -> Vec<(String, Option<String>)> {
    let Some(arr) = settings.pointer("/deepai/accounts").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut ok = Vec::new();
    let mut other = Vec::new();
    let mut blocked = Vec::new();
    for a in arr {
        if a.get("enabled").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let Some(key) = a
            .get("apiKey")
            .or_else(|| a.get("accessToken"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let mid = a
            .get("machineId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        match a.get("status").and_then(Value::as_str).unwrap_or("ok") {
            "ok" => ok.push((key.to_owned(), mid)),
            "blocked" => blocked.push((key.to_owned(), mid)),
            _ => other.push((key.to_owned(), mid)),
        }
    }
    ok.extend(other);
    ok.extend(blocked);
    ok
}

pub fn candidate_from_url(raw: &str) -> Option<ProxyCandidate> {
    let u = url::Url::parse(raw.trim()).ok()?;
    let proto = match u.scheme() {
        "socks5h" => "socks5",
        other @ ("http" | "socks4" | "socks4a" | "socks5") => other,
        _ => return None,
    };
    let host = u.host_str()?.to_owned();
    let port = u.port()?;
    Some(ProxyCandidate {
        url: format!("{proto}://{host}:{port}"),
        proxy: raw.trim().to_owned(),
        proto: proto.to_owned(),
        host,
        port,
    })
}

pub async fn probe_checkin(
    client: &reqwest::Client,
    cand: &ProxyCandidate,
    origin: &str,
    lane: &str,
    api_key: &str,
    machine_id: Option<&str>,
) -> (Outcome, u64) {
    let started = Instant::now();
    let exit = super::compatible_exit::Exit::Proxy {
        url: cand.proxy.clone(),
    };
    let Ok(c) = super::native_exit_resolver::reqwest_client_for_exit(client, &exit) else {
        return (Outcome::Dirty("invalid_proxy".to_owned()), 0);
    };
    let url = deepai_model_url(origin, DEEPAI_CHECKIN_PATH);
    let mut headers = build_deepai_headers(api_key, lane, machine_id, None, None, None, true);
    headers.remove(reqwest::header::CONTENT_TYPE);
    headers.insert(
        reqwest::header::ACCEPT,
        reqwest::header::HeaderValue::from_static("application/json"),
    );
    let res = c
        .get(&url)
        .headers(headers)
        .timeout(Duration::from_millis(DEFAULT_PROBE_TIMEOUT_MS))
        .send()
        .await;
    let ms = started.elapsed().as_millis().max(1) as u64;
    match res {
        Ok(r) => {
            let st = r.status().as_u16();
            let ct = r
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let body = r.text().await.unwrap_or_default();
            (classify_clean_route(st, &body, &ct), ms)
        }
        Err(e) => (
            Outcome::Dirty(e.to_string().chars().take(120).collect()),
            ms,
        ),
    }
}

pub async fn probe_chat(
    client: &reqwest::Client,
    proxy_url: &str,
    origin: &str,
    lane: &str,
    api_key: &str,
    machine_id: Option<&str>,
    model: &str,
) -> (Value, bool) {
    let started = Instant::now();
    let exit = super::compatible_exit::Exit::Proxy {
        url: proxy_url.to_owned(),
    };
    let Ok(c) = super::native_exit_resolver::reqwest_client_for_exit(client, &exit) else {
        return (
            json!({
                "ok": false, "status": 0, "latencyMs": 1, "model": model,
                "proxy": proxy_url, "error": "Invalid proxy URL",
            }),
            true,
        );
    };
    let url = deepai_model_url(origin, "/chat/completions");
    let mut headers = build_deepai_headers(api_key, lane, machine_id, None, None, None, false);
    headers.insert(
        reqwest::header::ACCEPT,
        reqwest::header::HeaderValue::from_static("application/json"),
    );
    let body = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": "Be brief." },
            { "role": "user", "content": "Reply with OK." },
        ],
        "max_tokens": 24,
        "stream": false,
    });
    let res = c
        .post(&url)
        .headers(headers)
        .json(&body)
        .timeout(Duration::from_millis(DEFAULT_CHAT_TIMEOUT_MS))
        .send()
        .await;
    let ms = started.elapsed().as_millis().max(1) as u64;
    match res {
        Ok(r) => {
            let st = r.status().as_u16();
            let ct = r
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let text = r.text().await.unwrap_or_default();
            if (300..400).contains(&st) {
                return (
                    json!({
                        "ok": false, "status": st, "latencyMs": ms, "model": model,
                        "proxy": proxy_url, "error": format!("Redirected (HTTP {st})"),
                    }),
                    false,
                );
            }
            if looks_like_html(&text, &ct) {
                return (
                    json!({
                        "ok": false, "status": st, "latencyMs": ms, "model": model,
                        "proxy": proxy_url, "error": format!("WAF / HTML response (HTTP {st})"),
                    }),
                    true,
                );
            }
            let parsed = serde_json::from_str::<Value>(&text).ok();
            if (200..300).contains(&st)
                && parsed
                    .as_ref()
                    .and_then(|v| v.get("choices").and_then(Value::as_array))
                    .is_some_and(|a| !a.is_empty())
            {
                let reply = parsed
                    .as_ref()
                    .and_then(|v| v.pointer("/choices/0/message"))
                    .and_then(|m| {
                        m.get("content")
                            .or_else(|| m.get("reasoning_content"))
                            .and_then(Value::as_str)
                    })
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                let mut res_obj = json!({
                    "ok": true, "status": st, "latencyMs": ms,
                    "model": model, "proxy": proxy_url,
                });
                if !reply.is_empty()
                    && let Some(m) = res_obj.as_object_mut()
                {
                    m.insert("reply".into(), json!(reply));
                }
                return (res_obj, false);
            }
            let err_msg = parsed
                .as_ref()
                .and_then(|v| {
                    v.pointer("/error/message")
                        .or_else(|| v.get("detail"))
                        .or_else(|| v.get("message"))
                        .and_then(Value::as_str)
                })
                .unwrap_or(&text);
            let clipped: String = if err_msg.trim().is_empty() {
                format!("HTTP {st}")
            } else {
                err_msg
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(180)
                    .collect()
            };
            let proxy_fail = st >= 502
                && parsed
                    .as_ref()
                    .and_then(|v| v.pointer("/error/message"))
                    .is_none();
            (
                json!({
                    "ok": false, "status": st, "latencyMs": ms,
                    "model": model, "proxy": proxy_url, "error": clipped,
                }),
                proxy_fail,
            )
        }
        Err(e) => (
            json!({
                "ok": false, "status": 0, "latencyMs": ms, "model": model,
                "proxy": proxy_url, "error": e.to_string().chars().take(160).collect::<String>(),
            }),
            true,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_deepai_clean_route_responses_per_proxy_policy() {
        assert_eq!(
            classify_clean_route(200, r#"{"ok":true}"#, "application/json"),
            Outcome::Clean
        );
        assert_eq!(
            classify_clean_route(200, r#"{"check_in":{"granted":1}}"#, "application/json"),
            Outcome::Clean
        );
        assert!(matches!(
            classify_clean_route(429, r#"{"detail":"limit"}"#, "application/json"),
            Outcome::NonProxyError(_)
        ));
        assert!(matches!(
            classify_clean_route(403, "<html>Just a moment...</html>", "text/html"),
            Outcome::Dirty(_)
        ));
        assert!(matches!(
            classify_clean_route(200, r#"{"error":{"code":"check_in_refused"}}"#, "application/json"),
            Outcome::Dirty(_)
        ));
    }
}
