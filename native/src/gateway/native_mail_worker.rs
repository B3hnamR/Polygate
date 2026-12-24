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

pub(super) fn cf_headers(
    token: &str,
    email: Option<&str>,
    has_json: bool,
) -> BTreeMap<String, String> {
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

pub(super) fn extract_cf_error(doc: Option<&Value>, text: &str, token: &str) -> String {
    let raw = doc
        .and_then(|d| {
            d.pointer("/errors/0/message")
                .or_else(|| d.get("message"))
                .and_then(Value::as_str)
        })
        .unwrap_or(text);
    let redacted = if !token.is_empty() {
        raw.replace(token, "***")
    } else {
        raw.to_owned()
    };
    redacted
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

pub(super) fn creds_from_body_or_settings(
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
            .filter(|s| !s.is_empty() && *s != "••••••••")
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
pub(super) async fn cf_request(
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
    let parsed = doc.unwrap_or_else(|| json!({}));
    if parsed.get("success").and_then(Value::as_bool) == Some(false) {
        return Err((
            502,
            format!(
                "Cloudflare returned success=false: {}",
                extract_cf_error(Some(&parsed), &text, secret)
            ),
        ));
    }
    Ok(parsed)
}

pub(super) async fn resolve_account_id(
    client: &reqwest::Client,
    exit: Exit,
    ep: &MailEndpoints,
    account_id: &str,
    token: &str,
    email: Option<&str>,
) -> Result<(String, Vec<Value>), (u16, String)> {
    let mut accounts: Vec<Value> = Vec::new();
    if let Ok(accts_doc) = cf_request(
        client,
        exit,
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
        return Ok((String::new(), accounts));
    }
    let acct = valid_account_id(&acct)?;
    if accounts.is_empty() {
        accounts.push(json!({ "id": acct, "name": acct }));
    }
    Ok((acct, accounts))
}

fn persist_account_id(settings: &mut Value, scope: &str, account_id: &str) {
    if account_id.is_empty() {
        return;
    }
    if let Some(root) = settings.as_object_mut() {
        let sc = root.entry(scope).or_insert_with(|| json!({}));
        if let Some(sc_obj) = sc.as_object_mut() {
            let mail = sc_obj.entry("mail").or_insert_with(|| json!({}));
            if let Some(m) = mail.as_object_mut() {
                m.insert("cfAccountId".into(), json!(account_id));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn configure_routing(
    client: &reqwest::Client,
    exit: Exit,
    ep: &MailEndpoints,
    domain: &str,
    account_id: &str,
    token: &str,
    email: Option<&str>,
    worker_name: &str,
) -> Result<Value, (u16, String)> {
    super::native_mail_probe::configure_routing_with_confirm(
        client,
        exit,
        ep,
        domain,
        account_id,
        token,
        email,
        worker_name,
        false,
        None,
    )
    .await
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
    let mut checks: Vec<Value> = Vec::new();
    let (acct, accounts) =
        resolve_account_id(client, exit.clone(), ep, account_id, token, email).await?;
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

pub(super) fn normalize_inbox_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(mut u) = url::Url::parse(trimmed) {
        if u.path().is_empty() || u.path() == "/" {
            u.set_path("/inbox");
        }
        return u.to_string().trim_end_matches('/').to_owned();
    }
    trimmed.to_owned()
}

async fn ensure_kv_namespace(
    client: &reqwest::Client,
    exit: Exit,
    ep: &MailEndpoints,
    acct: &str,
    token: &str,
    email: Option<&str>,
    title: &str,
) -> Result<String, (u16, String)> {
    let list_doc = cf_request(
        client,
        exit.clone(),
        &format!(
            "{}/accounts/{acct}/storage/kv/namespaces?per_page=100",
            ep.cf_api
        ),
        "GET",
        cf_headers(token, email, false),
        None,
        None,
        token,
    )
    .await?;
    if let Some(id) = list_doc
        .get("result")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|ns| ns.get("title").and_then(Value::as_str) == Some(title))
                .and_then(|ns| ns.get("id").and_then(Value::as_str))
        })
    {
        return Ok(id.to_owned());
    }
    let created = cf_request(
        client,
        exit,
        &format!("{}/accounts/{acct}/storage/kv/namespaces", ep.cf_api),
        "POST",
        cf_headers(token, email, true),
        Some(json!({ "title": title }).to_string()),
        None,
        token,
    )
    .await?;
    created
        .pointer("/result/id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            (
                502,
                "Cloudflare did not return a KV namespace ID.".to_owned(),
            )
        })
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
    let kv_title = if worker_name.contains("qwen") {
        "QWEN_MAIL"
    } else {
        "MAIL"
    };
    let kv_id =
        ensure_kv_namespace(client, exit.clone(), ep, &acct, token, email, kv_title).await?;
    let meta = json!({
        "main_module": "index.js",
        "compatibility_date": "2025-01-01",
        "bindings": [
            { "type": "secret_text", "name": "INBOX_SECRET", "text": secret },
            { "type": "kv_namespace", "name": "MAIL", "namespace_id": kv_id },
        ],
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
    let worker_url = format!("https://{worker_name}.{subdomain}.workers.dev");
    let inbox_url = format!("{worker_url}/inbox");
    Ok(json!({
        "ok": true,
        "workerName": worker_name,
        "workerUrl": worker_url,
        "inboxUrl": inbox_url,
        "inboxSecret": secret,
        "subdomain": subdomain,
        "kvNamespaceId": kv_id,
        "probe": null,
    }))
}

pub use super::native_mail_probe::test_inbox;

/// Dispatch helper for `POST /admin/<scope>/mail/{preflight,deploy,test}`.
pub async fn handle_route(
    state: &StandaloneState,
    scope: &str,
    action: &str,
    val: Value,
) -> (axum::http::StatusCode, Value) {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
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
            match preflight(
                &state.backend.client,
                exit,
                &ep,
                &acct,
                &token,
                email.as_deref(),
            )
            .await
            {
                Ok(doc) => {
                    if let Some(resolved) = doc.get("accountId").and_then(Value::as_str)
                        && !resolved.is_empty()
                    {
                        let resolved = resolved.to_owned();
                        let _ = crate::storage::update_settings(&state.backend.state_dir, |s| {
                            persist_account_id(s, scope, &resolved);
                            Ok::<_, ()>(())
                        });
                    }
                    Ok(doc)
                }
                Err(e) => Err(e),
            }
        }
        "route" => {
            let domain = val.get("domain").and_then(Value::as_str).unwrap_or("");
            let replace_existing = val
                .get("replaceExisting")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let confirm_fp = val.get("confirmationFingerprint").and_then(Value::as_str);
            match super::native_mail_probe::configure_routing_with_confirm(
                &state.backend.client,
                exit,
                &ep,
                domain,
                &acct,
                &token,
                email.as_deref(),
                &worker_name,
                replace_existing,
                confirm_fp,
            )
            .await
            {
                Ok(mut doc) => {
                    if doc.get("needsConfirmation").and_then(Value::as_bool) == Some(true) {
                        return (axum::http::StatusCode::OK, doc);
                    }
                    let resolved_opt = doc.get("accountId").and_then(Value::as_str).map(str::to_owned);
                    let dom = doc.get("domain").and_then(Value::as_str).unwrap_or("").to_owned();
                    let zid = doc.get("zoneId").and_then(Value::as_str).unwrap_or("").to_owned();
                    let tag = doc.get("catchAllTag").and_then(Value::as_str).unwrap_or("").to_owned();
                    let mut mail_pub = Value::Null;
                    let _ = crate::storage::update_settings(&state.backend.state_dir, |s| {
                        if let Some(resolved) = &resolved_opt {
                            persist_account_id(s, scope, resolved);
                        }
                        if let Some(m) = s
                            .get_mut(scope)
                            .and_then(|sc| sc.get_mut("mail"))
                            .and_then(Value::as_object_mut)
                        {
                            if m.get("activeDomain")
                                .and_then(Value::as_str)
                                .is_none_or(str::is_empty)
                            {
                                m.insert("activeDomain".into(), json!(dom));
                            }
                            if let Some(arr) = m.get_mut("domains").and_then(Value::as_array_mut)
                                && let Some(item) = arr.iter_mut().find(|d| {
                                    d.get("domain")
                                        .and_then(Value::as_str)
                                        .map(str::to_ascii_lowercase)
                                        .as_deref()
                                        == Some(dom.as_str())
                                })
                                && let Some(obj) = item.as_object_mut()
                            {
                                obj.insert("routingStatus".into(), json!("routed"));
                                obj.insert("lastCheckedAt".into(), json!(now));
                                if !zid.is_empty() {
                                    obj.insert("zoneId".into(), json!(zid));
                                }
                                if !tag.is_empty() {
                                    obj.insert("catchAllTag".into(), json!(tag));
                                }
                                obj.remove("delivery");
                                obj.remove("deliveryFingerprint");
                            }
                        }
                        mail_pub = super::native_provider_ui_routes::public_mail_snapshot(scope, s);
                        Ok::<_, ()>(())
                    });
                    if let Some(obj) = doc.as_object_mut() {
                        obj.insert("mail".into(), mail_pub);
                    }
                    Ok(doc)
                }
                Err(e) => Err(e),
            }
        }
        "deploy" => {
            let saved_secret = settings
                .get(scope)
                .and_then(|s| s.get("mail"))
                .and_then(|m| m.get("inboxSecret"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let resolved_acct = if acct.is_empty() {
                match resolve_account_id(
                    &state.backend.client,
                    exit.clone(),
                    &ep,
                    &acct,
                    &token,
                    email.as_deref(),
                )
                .await
                {
                    Ok((id, _)) => id,
                    Err(e) => {
                        return (
                            axum::http::StatusCode::from_u16(e.0)
                                .unwrap_or(axum::http::StatusCode::BAD_GATEWAY),
                            json!({ "ok": false, "error": e.1 }),
                        );
                    }
                }
            } else {
                acct.clone()
            };
            match deploy(
                &state.backend.client,
                exit.clone(),
                &ep,
                &resolved_acct,
                &token,
                email.as_deref(),
                &worker_name,
                saved_secret.as_deref(),
            )
            .await
            {
                Ok(mut doc) => {
                    let mut final_inbox = doc["inboxUrl"].as_str().unwrap_or("").to_owned();
                    let final_secret = doc["inboxSecret"].as_str().unwrap_or("").to_owned();
                    let w_name = doc["workerName"].clone();
                    let w_url = doc["workerUrl"].clone();
                    let d_inbox = doc["inboxUrl"].clone();
                    let d_secret = doc["inboxSecret"].clone();
                    let _ = crate::storage::update_settings(&state.backend.state_dir, |s| {
                        persist_account_id(s, scope, &resolved_acct);
                        if let Some(root) = s.as_object_mut() {
                            let sc = root.entry(scope).or_insert_with(|| json!({}));
                            if let Some(sc_obj) = sc.as_object_mut() {
                                let mail = sc_obj.entry("mail").or_insert_with(|| json!({}));
                                if let Some(m) = mail.as_object_mut() {
                                    let existing_url = m
                                        .get("inboxUrl")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .trim()
                                        .to_owned();
                                    let is_custom = !existing_url.is_empty()
                                        && url::Url::parse(&existing_url).ok().is_some_and(|u| {
                                            u.host_str().is_some_and(|h| {
                                                !h.to_ascii_lowercase().ends_with(".workers.dev")
                                            })
                                        });
                                    m.insert("workerName".into(), w_name.clone());
                                    m.insert("workerUrl".into(), w_url.clone());
                                    if is_custom {
                                        final_inbox = normalize_inbox_url(&existing_url);
                                        m.insert("inboxUrl".into(), json!(final_inbox));
                                    } else {
                                        m.insert("inboxUrl".into(), d_inbox.clone());
                                    }
                                    m.insert("inboxSecret".into(), d_secret.clone());
                                    m.insert("inboxOk".into(), json!(false));
                                }
                            }
                        }
                        Ok::<_, ()>(())
                    });
                    doc["inboxUrl"] = json!(final_inbox);
                    let probe = test_inbox(&state.backend.client, exit, &final_inbox, &final_secret)
                        .await
                        .ok();
                    let probe_ok = probe
                        .as_ref()
                        .and_then(|p| p.get("ok").and_then(Value::as_bool))
                        .unwrap_or(false);
                    let mut mail_pub = Value::Null;
                    let _ = crate::storage::update_settings(&state.backend.state_dir, |s| {
                        persist_account_id(s, scope, &resolved_acct);
                        if let Some(m) = s
                            .get_mut(scope)
                            .and_then(|sc| sc.get_mut("mail"))
                            .and_then(Value::as_object_mut)
                        {
                            for k in ["cfAuthMode", "cfEmail", "cfApiToken", "cfGlobalKey"] {
                                if let Some(v) = val
                                    .get(k)
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|x| !x.is_empty() && *x != "••••••••")
                                {
                                    m.insert(k.into(), json!(v));
                                }
                            }
                            m.insert("inboxOk".into(), json!(probe_ok));
                        }
                        mail_pub = super::native_provider_ui_routes::public_mail_snapshot(scope, s);
                        Ok::<_, ()>(())
                    });
                    if let Some(obj) = doc.as_object_mut() {
                        obj.remove("inboxSecret");
                        obj.insert("ok".into(), json!(probe_ok));
                        obj.insert("probe".into(), probe.unwrap_or(Value::Null));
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
                .filter(|s| !s.is_empty() && *s != "••••••••")
                .or_else(|| {
                    saved_mail
                        .and_then(|m| m.get("inboxSecret"))
                        .and_then(Value::as_str)
                })
                .unwrap_or("");
            let res = test_inbox(&state.backend.client, exit, url, secret).await;
            if let Ok(ref doc) = res {
                let ok = doc.get("ok").and_then(Value::as_bool).unwrap_or(false);
                let next_url = doc.get("inboxUrl").and_then(Value::as_str).map(str::to_owned);
                let _ = crate::storage::update_settings(&state.backend.state_dir, |s| {
                    if let Some(root) = s.as_object_mut() {
                        let sc = root.entry(scope).or_insert_with(|| json!({}));
                        if let Some(sc_obj) = sc.as_object_mut() {
                            let mail = sc_obj.entry("mail").or_insert_with(|| json!({}));
                            if let Some(m) = mail.as_object_mut() {
                                m.insert("inboxOk".into(), json!(ok));
                                if let Some(u) = &next_url {
                                    m.insert("inboxUrl".into(), json!(u));
                                }
                            }
                        }
                    }
                    Ok::<_, ()>(())
                });
            }
            res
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
