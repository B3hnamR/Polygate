//! Pure-Rust Cloudflare Mail Worker preflight, deployment, and inbox probe
//! shared cleanly (with strictly isolated per-scope state) by Z.ai and QwenWork.
//! Embeds `resources/mail-worker/src/index.js` and routes all outbound HTTP
//! through `zai_mail_http::send` with zero Bun runtime dependency.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::native_server::StandaloneState;
use super::zai_mail_http::{self, Transport};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAIL_WORKER_SRC: &str = include_str!("../../../resources/mail-worker/src/index.js");

#[derive(Clone, Debug)]
pub struct MailEndpoints {
    pub cf_api: String,
}

impl Default for MailEndpoints {
    fn default() -> Self {
        Self {
            cf_api: "https://api.cloudflare.com/client/v4".into(),
        }
    }
}

fn rand_hex<const N: usize>() -> Result<String, (u16, String)> {
    let mut buf = [0u8; N];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| (500, "Cannot generate inbox secret".to_owned()))?;
    let mut out = String::with_capacity(N * 2);
    for b in buf {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

fn cf_headers(token: &str, email: Option<&str>, has_json: bool) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    if let Some(em) = email.filter(|s| !s.trim().is_empty()) {
        h.insert("x-auth-email".into(), em.trim().to_owned());
        h.insert("x-auth-key".into(), token.trim().to_owned());
    } else {
        h.insert("authorization".into(), format!("Bearer {}", token.trim()));
    }
    if has_json {
        h.insert("content-type".into(), "application/json".into());
    }
    h
}

fn extract_cf_error(doc: Option<&Value>, text: &str, token: &str) -> String {
    let raw = doc
        .and_then(|d| {
            d.pointer("/errors/0/message")
                .or_else(|| d.get("message"))
                .and_then(Value::as_str)
        })
        .unwrap_or(text);
    raw.replace(token, "***")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(260)
        .collect()
}

fn default_worker_name(scope: &str) -> &'static str {
    if scope == "qwenwork" {
        "qwen-mail"
    } else {
        "zai-mail"
    }
}

fn valid_account_id(raw: &str) -> Result<String, (u16, String)> {
    let acct = raw.trim().to_ascii_lowercase();
    if acct.len() == 32 && acct.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(acct)
    } else {
        Err((
            400,
            "Enter a valid 32-character Cloudflare Account ID.".into(),
        ))
    }
}

fn creds_from_body_or_settings(
    val: &Value,
    settings: &Value,
    scope: &str,
) -> (String, String, Option<String>, String) {
    let saved = settings
        .get(scope)
        .and_then(|s| s.get("mail"))
        .unwrap_or(&Value::Null);
    let pick = |k: &str| {
        val.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('•'))
            .or_else(|| {
                saved
                    .get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("")
            .to_owned()
    };
    let account_id = pick("cfAccountId");
    let auth_mode = val
        .get("cfAuthMode")
        .or_else(|| saved.get("cfAuthMode"))
        .and_then(Value::as_str)
        .unwrap_or("token");
    let (token, email) = if auth_mode == "global" {
        let em = pick("cfEmail");
        (pick("cfGlobalKey"), (!em.is_empty()).then_some(em))
    } else {
        (pick("cfApiToken"), None)
    };
    let worker_name = {
        let w = pick("workerName");
        if w.is_empty() {
            default_worker_name(scope).to_owned()
        } else {
            w
        }
    };
    (account_id, token, email, worker_name)
}

#[allow(clippy::too_many_arguments)]
async fn cf_request(
    client: &reqwest::Client,
    exit: Exit,
    url: &str,
    method: &str,
    headers: BTreeMap<String, String>,
    body: Option<String>,
    multipart: Option<Value>,
    secret: &str,
) -> Result<Value, (u16, String)> {
    let mut payload = json!({
        "operation": "cfApi",
        "method": method,
        "headers": headers,
    });
    if let Some(b) = body {
        payload["body"] = json!(b);
    }
    if let Some(m) = multipart {
        payload["multipart"] = m;
    }
    let transport: Transport =
        serde_json::from_value(payload).map_err(|e| (400, format!("Invalid CF request: {e}")))?;
    let resp = zai_mail_http::send(client, exit, url.to_owned(), transport)
        .await
        .map_err(|st| {
            (
                st.as_u16(),
                format!("Cloudflare transport failed (HTTP {})", st.as_u16()),
            )
        })?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    let doc = serde_json::from_str::<Value>(&text).ok();
    if !(200..300).contains(&status) {
        return Err((
            if matches!(status, 401 | 403) {
                400
            } else {
                502
            },
            format!(
                "Cloudflare refused the request (HTTP {status}): {}",
                extract_cf_error(doc.as_ref(), &text, secret)
            ),
        ));
    }
    Ok(doc.unwrap_or_else(|| json!({})))
}

pub async fn preflight(
    client: &reqwest::Client,
    exit: Exit,
    ep: &MailEndpoints,
    account_id: &str,
    token: &str,
    email: Option<&str>,
) -> Result<Value, (u16, String)> {
    if token.trim().is_empty() {
        return Err((
            400,
            "Enter your Cloudflare API token or Global API key.".into(),
        ));
    }
    let mut accounts: Vec<Value> = Vec::new();
    let mut checks: Vec<Value> = Vec::new();
    if let Ok(accts_doc) = cf_request(
        client,
        exit.clone(),
        &format!("{}/accounts?per_page=50", ep.cf_api),
        "GET",
        cf_headers(token, email, false),
        None,
        None,
        token,
    )
    .await
        && let Some(arr) = accts_doc.get("result").and_then(Value::as_array)
    {
        for a in arr {
            let id = a.get("id").and_then(Value::as_str).unwrap_or("").trim();
            if !id.is_empty() {
                let name = a
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(id);
                accounts.push(json!({ "id": id, "name": name }));
            }
        }
    }
    let mut acct = account_id.trim().to_ascii_lowercase();
    if acct.is_empty() && accounts.len() == 1 {
        acct = accounts[0]
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
    }
    if acct.is_empty() {
        if accounts.len() > 1 {
            checks.push(json!({
                "name": "account",
                "title": "Cloudflare account",
                "status": "warn",
                "detail": format!("Found {} Cloudflare accounts. Choose the one that owns your domain.", accounts.len()),
                "fix": "Select your account above, save settings, and rerun preflight."
            }));
            return Ok(json!({
                "ok": false,
                "accountId": "",
                "subdomain": "",
                "zones": [],
                "accounts": accounts,
                "checks": checks,
                "caveat": "Workers deployment and Email Routing changes apply directly to your Cloudflare account."
            }));
        }
        return Err((
            400,
            "Enter a valid 32-character Cloudflare Account ID.".into(),
        ));
    }
    let acct = valid_account_id(&acct)?;
    if accounts.is_empty() {
        accounts.push(json!({ "id": acct, "name": acct }));
    }
    checks.push(json!({
        "name": "auth",
        "title": "Cloudflare credentials",
        "status": "ok",
        "detail": if email.is_some_and(|e| !e.trim().is_empty()) {
            "Global API key and email accepted."
        } else {
            "API token accepted."
        }
    }));
    checks.push(json!({
        "name": "account",
        "title": "Cloudflare account",
        "status": "ok",
        "detail": format!("Using account {acct}.")
    }));
    let sub_doc = cf_request(
        client,
        exit.clone(),
        &format!("{}/accounts/{acct}/workers/subdomain", ep.cf_api),
        "GET",
        cf_headers(token, email, false),
        None,
        None,
        token,
    )
    .await?;
    let subdomain = sub_doc
        .pointer("/result/subdomain")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if subdomain.is_empty() {
        checks.push(json!({
            "name": "subdomain",
            "title": "Workers subdomain",
            "status": "warn",
            "detail": "No workers.dev subdomain configured on this account yet.",
            "fix": "Open Workers & Pages in Cloudflare and create a workers.dev subdomain."
        }));
    } else {
        checks.push(json!({
            "name": "subdomain",
            "title": "Workers subdomain",
            "status": "ok",
            "detail": format!("{subdomain}.workers.dev")
        }));
    }
    let zones_doc = cf_request(
        client,
        exit,
        &format!("{}/zones?per_page=50", ep.cf_api),
        "GET",
        cf_headers(token, email, false),
        None,
        None,
        token,
    )
    .await?;
    let zones: Vec<Value> = zones_doc
        .get("result")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|z| {
                    json!({
                        "id": z.get("id").and_then(Value::as_str).unwrap_or(""),
                        "name": z.get("name").and_then(Value::as_str).unwrap_or(""),
                        "status": z.get("status").and_then(Value::as_str).unwrap_or(""),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if zones.is_empty() {
        checks.push(json!({
            "name": "zones",
            "title": "DNS zones",
            "status": "warn",
            "detail": "No domains/zones returned for this credential.",
            "fix": "Ensure your domain is active in Cloudflare DNS and included in token scope."
        }));
    } else {
        checks.push(json!({
            "name": "zones",
            "title": "DNS zones",
            "status": "ok",
            "detail": format!("{} zone(s) visible.", zones.len())
        }));
    }
    Ok(json!({
        "ok": !subdomain.is_empty(),
        "accountId": acct,
        "subdomain": subdomain,
        "zones": zones,
        "accounts": accounts,
        "checks": checks,
        "caveat": "Workers deployment and Email Routing changes apply directly to your Cloudflare account."
    }))
}

#[allow(clippy::too_many_arguments)]
pub async fn deploy(
    client: &reqwest::Client,
    exit: Exit,
    ep: &MailEndpoints,
    account_id: &str,
    token: &str,
    email: Option<&str>,
    worker_name: &str,
    existing_secret: Option<&str>,
) -> Result<Value, (u16, String)> {
    let acct = valid_account_id(account_id)?;
    if token.trim().is_empty() {
        return Err((
            400,
            "Enter your Cloudflare API token or Global API key.".into(),
        ));
    }
    let secret = match existing_secret.filter(|s| !s.is_empty()) {
        Some(s) => s.to_owned(),
        None => rand_hex::<24>()?,
    };
    let sub_doc = cf_request(
        client,
        exit.clone(),
        &format!("{}/accounts/{acct}/workers/subdomain", ep.cf_api),
        "GET",
        cf_headers(token, email, false),
        None,
        None,
        token,
    )
    .await?;
    let subdomain = sub_doc
        .pointer("/result/subdomain")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            (
                400,
                "No workers.dev subdomain configured for this account.".to_owned(),
            )
        })?
        .to_owned();
    let meta = json!({
        "main_module": "index.js",
        "compatibility_date": "2025-01-01",
        "bindings": [{ "type": "secret_text", "name": "INBOX_SECRET", "text": secret }],
    });
    let _ = cf_request(
        client,
        exit.clone(),
        &format!("{}/accounts/{acct}/workers/scripts/{worker_name}", ep.cf_api),
        "PUT",
        cf_headers(token, email, false),
        None,
        Some(json!([
            { "name": "metadata", "contentType": "application/json", "value": meta.to_string() },
            { "name": "index.js", "filename": "index.js", "contentType": "application/javascript+module", "value": MAIL_WORKER_SRC },
        ])),
        token,
    )
    .await?;
    let _ = cf_request(
        client,
        exit,
        &format!(
            "{}/accounts/{acct}/workers/scripts/{worker_name}/subdomain",
            ep.cf_api
        ),
        "POST",
        cf_headers(token, email, true),
        Some(json!({ "enabled": true }).to_string()),
        None,
        token,
    )
    .await?;
    let inbox_url = format!("https://{worker_name}.{subdomain}.workers.dev");
    Ok(json!({
        "ok": true,
        "workerName": worker_name,
        "workerUrl": inbox_url,
        "inboxUrl": inbox_url,
        "inboxSecret": secret,
        "subdomain": subdomain,
        "probe": null,
    }))
}

pub async fn test_inbox(
    client: &reqwest::Client,
    exit: Exit,
    inbox_url: &str,
    inbox_secret: &str,
) -> Result<Value, (u16, String)> {
    let base = inbox_url.trim().trim_end_matches('/');
    if base.is_empty() || inbox_secret.trim().is_empty() {
        return Err((400, "Inbox URL and secret are required.".into()));
    }
    let sep = if base.contains('?') { '&' } else { '?' };
    let target = format!(
        "{base}{sep}k={}",
        super::native_relay_deploy::pct_encode(inbox_secret.trim())
    );
    let transport: Transport = serde_json::from_value(json!({
        "operation": "inboxProbe",
        "method": "GET",
    }))
    .map_err(|e| (400, e.to_string()))?;
    let resp = zai_mail_http::send(client, exit, target, transport)
        .await
        .map_err(|st| {
            (
                st.as_u16(),
                format!("Inbox probe failed (HTTP {})", st.as_u16()),
            )
        })?;
    let status = resp.status().as_u16();
    Ok(json!({
        "ok": (200..300).contains(&status),
        "status": status,
        "inboxUrl": base,
    }))
}

/// Dispatch helper for `POST /admin/<scope>/mail/{preflight,deploy,test}`.
pub async fn handle_route(
    state: &StandaloneState,
    scope: &str,
    action: &str,
    val: Value,
) -> (axum::http::StatusCode, Value) {
    let mut settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let (acct, token, email, worker_name) = creds_from_body_or_settings(&val, &settings, scope);
    let ep = MailEndpoints::default();
    let mail_route = settings
        .get(scope)
        .and_then(|s| s.get("mailRouteId"))
        .and_then(|v| {
            v.as_str()
                .or_else(|| v.get("routeId").and_then(Value::as_str))
        });
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let (_, exit) =
        match super::native_exit_resolver::resolve_exit(&settings, mail_route, &state.proxies, now)
        {
            Ok(pair) => pair,
            Err(msg) => {
                return (
                    axum::http::StatusCode::BAD_GATEWAY,
                    json!({ "ok": false, "error": msg }),
                );
            }
        };
    let result = match action {
        "preflight" => {
            preflight(
                &state.backend.client,
                exit,
                &ep,
                &acct,
                &token,
                email.as_deref(),
            )
            .await
        }
        "deploy" => {
            let saved_secret = settings
                .get(scope)
                .and_then(|s| s.get("mail"))
                .and_then(|m| m.get("inboxSecret"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            match deploy(
                &state.backend.client,
                exit,
                &ep,
                &acct,
                &token,
                email.as_deref(),
                &worker_name,
                saved_secret.as_deref(),
            )
            .await
            {
                Ok(mut doc) => {
                    if let Some(root) = settings.as_object_mut() {
                        let sc = root.entry(scope).or_insert_with(|| json!({}));
                        if let Some(sc_obj) = sc.as_object_mut() {
                            let mail = sc_obj.entry("mail").or_insert_with(|| json!({}));
                            if let Some(m) = mail.as_object_mut() {
                                m.insert("workerName".into(), doc["workerName"].clone());
                                m.insert("inboxUrl".into(), doc["inboxUrl"].clone());
                                m.insert("inboxSecret".into(), doc["inboxSecret"].clone());
                            }
                        }
                    }
                    let mail_pub =
                        super::native_provider_ui_routes::public_mail_snapshot(scope, &settings);
                    let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
                    if let Some(obj) = doc.as_object_mut() {
                        obj.remove("inboxSecret");
                        obj.insert("mail".into(), mail_pub);
                    }
                    Ok(doc)
                }
                Err(e) => Err(e),
            }
        }
        _ => {
            let saved_mail = settings.get(scope).and_then(|s| s.get("mail"));
            let url = val
                .get("inboxUrl")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    saved_mail
                        .and_then(|m| m.get("inboxUrl"))
                        .and_then(Value::as_str)
                })
                .unwrap_or("");
            let secret = val
                .get("inboxSecret")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    saved_mail
                        .and_then(|m| m.get("inboxSecret"))
                        .and_then(Value::as_str)
                })
                .unwrap_or("");
            test_inbox(&state.backend.client, exit, url, secret).await
        }
    };
    match result {
        Ok(doc) => (axum::http::StatusCode::OK, doc),
        Err((st, msg)) => (
            axum::http::StatusCode::from_u16(st).unwrap_or(axum::http::StatusCode::BAD_GATEWAY),
            json!({ "ok": false, "error": msg }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        routing::{get, post, put},
    };
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn preflights_deploys_and_probes_mail_worker_over_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let acct = "abcdef0123456789abcdef0123456789";
        let app = Router::new()
            .route(
                "/client/v4/accounts",
                get(|| async {
                    axum::Json(json!({ "result": [{ "id": "abcdef0123456789abcdef0123456789", "name": "Test Acct" }] }))
                }),
            )
            .route(
                &format!("/client/v4/accounts/{acct}/workers/subdomain"),
                get(|| async { axum::Json(json!({ "result": { "subdomain": "mailteam" } })) }),
            )
            .route(
                "/client/v4/zones",
                get(|| async {
                    axum::Json(json!({ "result": [{ "id": "z1", "name": "example.com", "status": "active" }] }))
                }),
            )
            .route(
                &format!("/client/v4/accounts/{acct}/workers/scripts/zai-mail"),
                put(|| async { axum::Json(json!({ "success": true })) }),
            )
            .route(
                &format!("/client/v4/accounts/{acct}/workers/scripts/zai-mail/subdomain"),
                post(|| async { axum::Json(json!({ "success": true })) }),
            )
            .route("/inbox", get(|| async { axum::Json(json!({ "ok": true })) }));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let ep = MailEndpoints {
            cf_api: format!("http://{addr}/client/v4"),
        };
        let pre = preflight(
            &client,
            Exit::Direct {},
            &ep,
            "",
            "cf-tok-1234",
            Some("u@example.test"),
        )
        .await
        .unwrap();
        assert_eq!(pre["ok"], true);
        assert_eq!(pre["accountId"], acct);
        assert_eq!(pre["subdomain"], "mailteam");
        assert_eq!(pre["zones"][0]["name"], "example.com");
        assert_eq!(pre["accounts"][0]["id"], acct);
        assert_eq!(pre["accounts"][0]["name"], "Test Acct");
        assert!(pre["checks"].as_array().unwrap().len() >= 3);
        assert!(pre["caveat"].is_string());

        let dep = deploy(
            &client,
            Exit::Direct {},
            &ep,
            acct,
            "cf-tok-1234",
            None,
            "zai-mail",
            None,
        )
        .await
        .unwrap();
        assert_eq!(dep["ok"], true);
        assert_eq!(dep["workerUrl"], "https://zai-mail.mailteam.workers.dev");
        assert_eq!(dep["inboxUrl"], "https://zai-mail.mailteam.workers.dev");
        assert_eq!(dep["inboxSecret"].as_str().unwrap().len(), 48);

        let probe = test_inbox(
            &client,
            Exit::Direct {},
            &format!("http://{addr}/inbox"),
            "sec-1",
        )
        .await
        .unwrap();
        assert_eq!(probe["ok"], true);
        assert_eq!(probe["status"], 200);
    }
}
