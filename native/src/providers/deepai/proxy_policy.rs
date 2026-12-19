//! Pure DeepAI clean proxy validation, ranking, route response classification, and HTTP head parsing.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

const MAX_SAVED_CLEAN: usize = 500;

static STATUS_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^HTTP/1\.[01]\s+(\d{3})").expect("valid regex"));

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SortRow {
    index: usize,
    chat_ok: bool,
    chat_latency_ms: Option<f64>,
    latency_ms: f64,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    IsValidStored {
        has_url: bool,
        has_proxy: bool,
        proto: String,
        has_host: bool,
        port: f64,
        latency: Option<f64>,
    },
    SortClean {
        rows: Vec<SortRow>,
    },
    IsNonProxyError {
        status: u16,
        looks_html: bool,
    },
    ClassifyCleanRoute {
        status: u16,
        body: String,
        looks_html: bool,
    },
    ParseHttpHead {
        head_text: String,
    },
}

fn effective_latency(row: &SortRow) -> f64 {
    if row.chat_ok
        && let Some(lat) = row.chat_latency_ms
        && lat != 0.0
    {
        return lat;
    }
    row.latency_ms
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result: Value = match serde_json::from_slice::<Request>(input).ok()? {
        Request::IsValidStored {
            has_url,
            has_proxy,
            proto,
            has_host,
            port,
            latency,
        } => {
            let valid_proto = matches!(proto.as_str(), "http" | "socks4" | "socks4a" | "socks5");
            let valid = has_url
                && has_proxy
                && valid_proto
                && has_host
                && port > 0.0
                && latency.is_some_and(|l| l.is_finite() && l >= 0.0);
            json!({ "valid": valid })
        }
        Request::SortClean { mut rows } => {
            rows.sort_by(|a, b| {
                let ac = u8::from(!a.chat_ok);
                let bc = u8::from(!b.chat_ok);
                ac.cmp(&bc)
                    .then_with(|| effective_latency(a).total_cmp(&effective_latency(b)))
            });
            let indices: Vec<usize> = rows
                .into_iter()
                .take(MAX_SAVED_CLEAN)
                .map(|r| r.index)
                .collect();
            json!({ "indices": indices })
        }
        Request::IsNonProxyError { status, looks_html } => {
            let matched = matches!(status, 400 | 404 | 429) && !looks_html;
            json!({ "matched": matched })
        }
        Request::ClassifyCleanRoute {
            status,
            body,
            looks_html,
        } => {
            if matches!(status, 400 | 404 | 429) && !looks_html {
                return serde_json::to_vec(&json!({
                    "outcome": "non_proxy_error",
                    "reason": format!("HTTP {status}"),
                }))
                .ok();
            }
            if !(200..300).contains(&status) {
                let reason = if looks_html {
                    format!("WAF/HTML HTTP {status}")
                } else {
                    format!("HTTP {status}")
                };
                return serde_json::to_vec(&json!({
                    "outcome": "dirty",
                    "reason": reason,
                }))
                .ok();
            }
            if body.trim().is_empty() || looks_html {
                return serde_json::to_vec(&json!({
                    "outcome": "dirty",
                    "reason": "empty_or_html",
                }))
                .ok();
            }
            let Ok(parsed) = serde_json::from_str::<Value>(&body) else {
                return serde_json::to_vec(&json!({
                    "outcome": "dirty",
                    "reason": "invalid_json",
                }))
                .ok();
            };
            let Some(obj) = parsed.as_object() else {
                return serde_json::to_vec(&json!({
                    "outcome": "dirty",
                    "reason": "invalid_json",
                }))
                .ok();
            };
            let code = obj
                .get("error")
                .and_then(|e| e.get("code"))
                .or_else(|| obj.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if code == "check_in_refused" {
                return serde_json::to_vec(&json!({
                    "outcome": "dirty",
                    "reason": "check_in_refused",
                }))
                .ok();
            }
            let is_clean = obj.get("ok").and_then(Value::as_bool) == Some(true)
                || obj.get("enabled").is_some_and(|v| !v.is_null())
                || obj.get("check_in").is_some_and(Value::is_object);
            if is_clean {
                json!({ "outcome": "clean", "reason": Value::Null })
            } else {
                json!({ "outcome": "dirty", "reason": "unexpected_payload" })
            }
        }
        Request::ParseHttpHead { head_text } => {
            let status: u16 = STATUS_LINE_RE
                .captures(&head_text)
                .and_then(|c| c[1].parse().ok())
                .unwrap_or(0);
            let mut content_type = String::new();
            let mut chunked = false;
            for line in head_text.split("\r\n").skip(1) {
                let Some((k, v)) = line.split_once(':') else {
                    continue;
                };
                let key = k.trim().to_lowercase();
                let val = v.trim();
                if key == "content-type" {
                    content_type = val.to_owned();
                } else if key == "transfer-encoding" && val.to_lowercase().contains("chunked") {
                    chunked = true;
                }
            }
            json!({
                "status": status,
                "content_type": content_type,
                "chunked": chunked,
            })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_deepai_proxy_policy_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(v: Value) -> Value {
        serde_json::from_slice(&convert(&serde_json::to_vec(&v).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn classifies_proxy_responses_and_sorts_clean_candidates() {
        assert_eq!(
            eval(
                json!({"op":"classify_clean_route","status":429,"body":"{\"error\":\"limit\"}","looks_html":false})
            )["outcome"],
            "non_proxy_error"
        );
        assert_eq!(
            eval(
                json!({"op":"classify_clean_route","status":403,"body":"<html>cf</html>","looks_html":true})
            )["reason"],
            "WAF/HTML HTTP 403"
        );
        assert_eq!(
            eval(
                json!({"op":"classify_clean_route","status":200,"body":"{\"ok\":true}","looks_html":false})
            )["outcome"],
            "clean"
        );
        assert_eq!(
            eval(
                json!({"op":"classify_clean_route","status":200,"body":"{\"code\":\"check_in_refused\"}","looks_html":false})
            )["reason"],
            "check_in_refused"
        );
        let sorted = eval(json!({
            "op": "sort_clean",
            "rows": [
                { "index": 0, "chat_ok": false, "chat_latency_ms": null, "latency_ms": 50.0 },
                { "index": 1, "chat_ok": true, "chat_latency_ms": 200.0, "latency_ms": 100.0 },
                { "index": 2, "chat_ok": true, "chat_latency_ms": 100.0, "latency_ms": 300.0 }
            ]
        }));
        assert_eq!(sorted["indices"], json!([2, 1, 0]));
        let head = eval(json!({
            "op": "parse_http_head",
            "head_text": "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked"
        }));
        assert_eq!(head["status"], 200);
        assert_eq!(head["content_type"], "application/json");
        assert_eq!(head["chunked"], true);
    }
}
