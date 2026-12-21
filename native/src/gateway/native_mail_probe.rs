//! Cloudflare Mail Worker `/inbox` probe with retries, strict array validation,
//! `workers.dev` block detection, and secret scrubbing.
use super::compatible_exit::Exit;
use super::zai_mail_http::{self, Transport};
use serde_json::{Value, json};

pub async fn test_inbox(
    client: &reqwest::Client,
    exit: Exit,
    inbox_url: &str,
    inbox_secret: &str,
) -> Result<Value, (u16, String)> {
    let base = super::native_mail_worker::normalize_inbox_url(inbox_url);
    if base.is_empty() || inbox_secret.trim().is_empty() || inbox_secret.trim() == "••••••••" {
        return Err((400, "Inbox URL and secret are required.".into()));
    }
    let is_workers_dev = url::Url::parse(&base)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.to_ascii_lowercase().ends_with(".workers.dev"))
        })
        .unwrap_or(false);
    let sep = if base.contains('?') { '&' } else { '?' };
    let target = format!(
        "{base}{sep}k={}",
        super::native_relay_deploy::pct_encode(inbox_secret.trim())
    );
    let mut last_err = String::new();
    for attempt in 0..4 {
        let transport: Transport = serde_json::from_value(json!({
            "operation": "inboxProbe",
            "method": "GET",
        }))
        .map_err(|e| (400, e.to_string()))?;
        let resp = match zai_mail_http::send(client, exit.clone(), target.clone(), transport).await
        {
            Ok(r) => r,
            Err(st) => {
                last_err = format!("Inbox probe failed (HTTP {})", st.as_u16());
                if is_workers_dev && attempt == 3 {
                    return Ok(json!({
                        "ok": false,
                        "status": st.as_u16(),
                        "count": 0,
                        "inboxUrl": base,
                        "workersDevBlocked": true,
                        "error": format!("Could not reach {base} — workers.dev may be blocked on this network. Bind a custom domain."),
                    }));
                }
                if attempt < 3 {
                    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
                }
                continue;
            }
        };
        let status = resp.status().as_u16();
        let body_text = resp.text().await.unwrap_or_default();
        let body_json: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
        let is_ok_array = status == 200
            && (body_json.is_array()
                || body_json
                    .get("messages")
                    .or_else(|| body_json.get("items"))
                    .is_some_and(Value::is_array));
        if is_ok_array {
            let count = body_json
                .as_array()
                .map(Vec::len)
                .or_else(|| {
                    body_json
                        .get("messages")
                        .or_else(|| body_json.get("items"))
                        .and_then(Value::as_array)
                        .map(Vec::len)
                })
                .unwrap_or(0);
            return Ok(json!({
                "ok": true,
                "status": status,
                "count": count,
                "inboxUrl": base,
            }));
        }
        let hint = body_json
            .get("error")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(body_text.trim())
            .replace(inbox_secret.trim(), "[redacted]");
        let short: String = hint.chars().take(160).collect();
        last_err = if short.is_empty() {
            format!("Inbox answered HTTP {status} (expected 200 JSON array from /inbox).")
        } else {
            format!("Inbox answered HTTP {status}: {short}")
        };
        if status == 404 || attempt == 3 {
            return Ok(json!({
                "ok": false,
                "status": status,
                "count": 0,
                "inboxUrl": base,
                "error": last_err,
            }));
        }
        tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    }
    Ok(json!({
        "ok": false,
        "status": 0,
        "count": 0,
        "inboxUrl": base,
        "error": last_err,
    }))
}
