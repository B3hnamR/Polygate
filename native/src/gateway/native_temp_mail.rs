//! Exit-aware native Rust clients for `temp.tf` and `TempMail.lol v3` disposable email tests.
//! Strictly respects `native_exit_resolver::request_for_exit` and redacts API keys from errors.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::native_exit_resolver::request_for_exit;
use serde_json::{Value, json};
use std::time::Duration;

const TEMPTF_BASE: &str = "https://temp.tf/api";
const TEMPMAIL_LOL_BASE: &str = "https://api.tempmail.lol/v3";
const TEMPTF_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";

fn scrub(text: &str, secret: &str) -> String {
    if secret.len() < 4 {
        return text.to_owned();
    }
    text.replace(secret, "[redacted]")
}

fn temptf_query(cfg: &Value) -> String {
    let dot = if cfg.get("dot").and_then(Value::as_bool).unwrap_or(true) {
        "1"
    } else {
        "0"
    };
    let plus = if cfg.get("plus").and_then(Value::as_bool).unwrap_or(true) {
        "1"
    } else {
        "0"
    };
    let mut providers: Vec<&str> = cfg
        .get("providers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|p| matches!(*p, "outlook" | "hotmail" | "gmail" | "high.edu.pl"))
                .collect()
        })
        .unwrap_or_default();
    if providers.is_empty() {
        providers = vec!["outlook", "hotmail", "gmail"];
    }
    format!("dot={dot}&plus={plus}&providers={}", providers.join(","))
}

pub async fn temptf_test(
    client: &reqwest::Client,
    exit: &Exit,
    base_url: Option<&str>,
    cfg: &Value,
    preview_email: bool,
) -> Result<Value, String> {
    let base = base_url.unwrap_or(TEMPTF_BASE).trim_end_matches('/');
    let qs = temptf_query(cfg);
    let stats_url = format!("{base}/stats?{qs}");
    let req = request_for_exit(client, exit, reqwest::Method::GET, &stats_url)?
        .header("user-agent", TEMPTF_UA)
        .header("origin", "https://temp.tf")
        .header("referer", "https://temp.tf/")
        .header("accept", "application/json")
        .timeout(Duration::from_secs(12));
    let resp = req
        .send()
        .await
        .map_err(|e| format!("temp.tf request failed: {e}"))?;
    let status = resp.status().as_u16();
    let retry_after = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let text = resp.text().await.unwrap_or_default();
    if status >= 400 {
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .or_else(|| v.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let mut msg = format!("temp.tf HTTP {status}");
        if !detail.is_empty() {
            msg.push_str(&format!(": {detail}"));
        }
        if let Some(ra) = retry_after.filter(|s| !s.is_empty()) {
            msg.push_str(&format!(" (retry after {ra}s)"));
        }
        return Err(msg);
    }
    let raw: Value =
        serde_json::from_str(&text).map_err(|_| "temp.tf returned non-JSON response".to_owned())?;
    let mut sample_email = String::new();
    if preview_email {
        let acct_url = format!("{base}/account?{qs}");
        let areq = request_for_exit(client, exit, reqwest::Method::GET, &acct_url)?
            .header("user-agent", TEMPTF_UA)
            .header("accept", "application/json")
            .timeout(Duration::from_secs(15));
        let aresp = areq
            .send()
            .await
            .map_err(|e| format!("temp.tf account request failed: {e}"))?;
        let astatus = aresp.status().as_u16();
        let atext = aresp.text().await.unwrap_or_default();
        if astatus >= 400 {
            let short: String = atext.trim().chars().take(160).collect();
            return Err(if short.is_empty() {
                format!("temp.tf /account HTTP {astatus}")
            } else {
                format!("temp.tf /account HTTP {astatus}: {short}")
            });
        }
        let doc: Value = serde_json::from_str(&atext)
            .map_err(|_| "temp.tf /account returned non-JSON response".to_owned())?;
        if let Some(em) = doc.get("email").and_then(Value::as_str)
            && em.contains('@')
        {
            sample_email = em.trim().to_owned();
        }
    }
    Ok(json!({
        "ok": true,
        "stats": {
            "totalFormatted": raw.get("totalFormatted").and_then(Value::as_str).unwrap_or(""),
            "totalReceived": raw.get("totalReceived").and_then(Value::as_u64).unwrap_or(0),
            "accounts": raw.get("accounts").cloned().unwrap_or_else(|| json!({})),
            "raw": raw,
        },
        "sampleEmail": sample_email,
    }))
}

pub async fn tempmail_lol_test(
    client: &reqwest::Client,
    exit: &Exit,
    base_url: Option<&str>,
    cfg: &Value,
    preview_email: bool,
) -> Result<Value, String> {
    let base = base_url.unwrap_or(TEMPMAIL_LOL_BASE).trim_end_matches('/');
    let api_key = cfg
        .get("apiKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if api_key.is_empty() {
        return Err("Save a TempMail.lol API key first.".to_owned());
    }
    let usage_url = format!("{base}/usage");
    let req = request_for_exit(client, exit, reqwest::Method::GET, &usage_url)?
        .header("accept", "application/json")
        .header("authorization", format!("Bearer {api_key}"))
        .timeout(Duration::from_secs(12));
    let resp = req
        .send()
        .await
        .map_err(|e| scrub(&format!("TempMail.lol request failed: {e}"), api_key))?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    let (usage, scoped_only) = if status == 403 && text.contains("insufficient_scope") {
        (
            json!({
                "tier": "scoped-key",
                "limit": 0,
                "used": 0,
                "remaining": 0,
                "inboxesActive": 0,
                "scopedOnly": true,
            }),
            true,
        )
    } else if status >= 400 {
        let msg = scrub(&text, api_key);
        let snippet: String = msg.chars().take(200).collect();
        return Err(format!("TempMail.lol HTTP {status}: {snippet}"));
    } else {
        let doc: Value = serde_json::from_str(&text)
            .map_err(|_| "Invalid JSON response from TempMail.lol.".to_owned())?;
        let quota = doc.get("inbox_creation");
        (
            json!({
                "tier": doc.get("tier").and_then(Value::as_str).unwrap_or("free"),
                "limit": quota.and_then(|q| q.get("limit")).and_then(Value::as_u64).unwrap_or(0),
                "used": quota.and_then(|q| q.get("used")).and_then(Value::as_u64).unwrap_or(0),
                "remaining": quota.and_then(|q| q.get("remaining")).and_then(Value::as_u64).unwrap_or(0),
                "inboxesActive": doc.get("inboxes_active").and_then(Value::as_u64).unwrap_or(0),
                "scopedOnly": false,
            }),
            false,
        )
    };
    let mut sample_email = String::new();
    if preview_email || scoped_only {
        let mut body = serde_json::Map::new();
        body.insert("prefix".into(), json!("pg-test"));
        if let Some(d) = cfg
            .get("domain")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            body.insert("domain".into(), json!(d.trim()));
        }
        if cfg.get("community").and_then(Value::as_bool) == Some(true) {
            body.insert("community".into(), json!(true));
        }
        let create_url = format!("{base}/inboxes");
        let creq = request_for_exit(client, exit, reqwest::Method::POST, &create_url)?
            .header("accept", "application/json")
            .header("authorization", format!("Bearer {api_key}"))
            .json(&Value::Object(body))
            .timeout(Duration::from_secs(15));
        let cresp = creq
            .send()
            .await
            .map_err(|e| scrub(&format!("TempMail.lol /inboxes failed: {e}"), api_key))?;
        let cstatus = cresp.status().as_u16();
        let ctext = cresp.text().await.unwrap_or_default();
        if cstatus >= 400 {
            let msg = scrub(&ctext, api_key);
            let short: String = msg.trim().chars().take(160).collect();
            return Err(if short.is_empty() {
                format!("TempMail.lol /inboxes HTTP {cstatus}")
            } else {
                format!("TempMail.lol /inboxes HTTP {cstatus}: {short}")
            });
        }
        let doc: Value = serde_json::from_str(&ctext)
            .map_err(|_| "TempMail.lol /inboxes returned invalid JSON.".to_owned())?;
        if let Some(addr) = doc.get("address").and_then(Value::as_str) {
            sample_email = addr.trim().to_owned();
        }
        if let Some(tok) = doc
            .get("token")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
        {
            let del_url = format!("{base}/inboxes/{tok}");
            if let Ok(dreq) = request_for_exit(client, exit, reqwest::Method::DELETE, &del_url) {
                let _ = dreq
                    .header("authorization", format!("Bearer {api_key}"))
                    .timeout(Duration::from_secs(8))
                    .send()
                    .await;
            }
        }
    }
    Ok(json!({
        "ok": true,
        "usage": usage,
        "sampleEmail": sample_email,
    }))
}

/// Allocates a `temp.tf` disposable inbox returning `(email, query_string)`.
pub async fn temptf_allocate(
    client: &reqwest::Client,
    exit: &Exit,
    cfg: &Value,
) -> Result<(String, String), String> {
    let qs = temptf_query(cfg);
    let acct_url = format!("{TEMPTF_BASE}/account?{qs}");
    let req = request_for_exit(client, exit, reqwest::Method::GET, &acct_url)?
        .header("user-agent", TEMPTF_UA)
        .header("origin", "https://temp.tf")
        .header("referer", "https://temp.tf/")
        .header("accept", "application/json")
        .timeout(Duration::from_secs(15));
    let resp = req
        .send()
        .await
        .map_err(|e| format!("temp.tf /account failed: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    if status >= 400 {
        return Err(format!("temp.tf /account HTTP {status}"));
    }
    let doc: Value = serde_json::from_str(&text)
        .map_err(|_| "temp.tf /account returned non-JSON".to_owned())?;
    let email = doc
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.contains('@'))
        .ok_or_else(|| "temp.tf did not return an email address".to_owned())?
        .to_owned();
    Ok((email, qs))
}

/// Allocates a TempMail.lol v3 inbox returning `(email, token, api_key)`.
pub async fn tempmail_lol_allocate(
    client: &reqwest::Client,
    exit: &Exit,
    cfg: &Value,
) -> Result<(String, String, String), String> {
    let api_key = cfg
        .get("apiKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    if api_key.is_empty() {
        return Err("Save a TempMail.lol API key first.".to_owned());
    }
    let mut body = serde_json::Map::new();
    body.insert("prefix".into(), json!("qw"));
    if let Some(d) = cfg
        .get("domain")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        body.insert("domain".into(), json!(d.trim()));
    }
    if cfg.get("community").and_then(Value::as_bool) == Some(true) {
        body.insert("community".into(), json!(true));
    }
    let create_url = format!("{TEMPMAIL_LOL_BASE}/inboxes");
    let req = request_for_exit(client, exit, reqwest::Method::POST, &create_url)?
        .header("accept", "application/json")
        .header("authorization", format!("Bearer {api_key}"))
        .json(&Value::Object(body))
        .timeout(Duration::from_secs(15));
    let resp = req
        .send()
        .await
        .map_err(|e| scrub(&format!("TempMail.lol /inboxes failed: {e}"), &api_key))?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    if status >= 400 {
        return Err(format!("TempMail.lol /inboxes HTTP {status}"));
    }
    let doc: Value = serde_json::from_str(&text)
        .map_err(|_| "TempMail.lol /inboxes returned invalid JSON".to_owned())?;
    let email = doc
        .get("address")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.contains('@'))
        .ok_or_else(|| "TempMail.lol did not return an inbox address".to_owned())?
        .to_owned();
    let token = doc
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "TempMail.lol did not return an inbox token".to_owned())?
        .to_owned();
    Ok((email, token, api_key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        http::StatusCode,
        routing::{delete, get, post},
    };
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn tests_temptf_and_tempmail_lol_over_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/stats",
                get(|| async {
                    r#"{"totalFormatted":"1,200","totalReceived":1200,"accounts":{"gmail":5}}"#
                }),
            )
            .route("/account", get(|| async { r#"{"email":"a@gmail.com"}"# }))
            .route(
                "/usage",
                get(|| async {
                    (
                        StatusCode::FORBIDDEN,
                        r#"{"error":{"code":"insufficient_scope"}}"#,
                    )
                }),
            )
            .route(
                "/inboxes",
                post(|| async { r#"{"address":"pg-test@temp.lol","token":"tok1"}"# }),
            )
            .route("/inboxes/tok1", delete(|| async { StatusCode::NO_CONTENT }));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");
        let exit = Exit::Direct {};
        let tf = temptf_test(&client, &exit, Some(&base), &json!({}), true)
            .await
            .unwrap();
        assert_eq!(tf["stats"]["totalReceived"], 1200);
        assert_eq!(tf["sampleEmail"], "a@gmail.com");

        let lol = tempmail_lol_test(
            &client,
            &exit,
            Some(&base),
            &json!({ "apiKey": "secret-key-123" }),
            false,
        )
        .await
        .unwrap();
        assert_eq!(lol["usage"]["scopedOnly"], true);
        assert_eq!(lol["sampleEmail"], "pg-test@temp.lol");
    }
}
