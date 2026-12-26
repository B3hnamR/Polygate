//! Live native Rust OAuth, quota, balance, refreshAll, and import flows for
//! QwenWork and WorkBuddy with strict per-provider Exit and pool isolation.
#![allow(dead_code)]
use super::native_exit_resolver;
use super::native_qw_wb_hubs::*;
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

pub async fn handle_async_action(
    state: &StandaloneState,
    provider: &str,
    action: &str,
    val: &Value,
) -> Option<Response> {
    if !matches!(
        action,
        "login" | "poll" | "cancel" | "balance" | "checkBalance" | "refreshAll" | "import"
    ) {
        return None;
    }
    let mut settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let base_ov = provider_base_override(&settings, provider);
    let client = &state.backend.client;

    match (provider, action) {
        ("qwenwork", "cancel") => {
            let sid = val.get("state").and_then(Value::as_str).unwrap_or("");
            state.providers.qwenwork_login.cancel(sid);
            Some(ok_json(json!({ "ok": true })))
        }
        ("workbuddy", "cancel") => {
            let sid = val.get("state").and_then(Value::as_str).unwrap_or("");
            state.providers.workbuddy_login.cancel(sid);
            Some(ok_json(json!({ "ok": true })))
        }
        ("qwenwork", "login") => {
            let expected = val
                .get("uid")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let mins = settings
                .get("qwenwork")
                .and_then(|q| q.get("options"))
                .and_then(|o| o.get("loginMinutes"))
                .and_then(Value::as_u64)
                .unwrap_or(5);
            let route_id = settings
                .get("qwenwork")
                .and_then(|q| q.get("routeId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some(
                match state.providers.qwenwork_login.start(
                    expected,
                    route_id,
                    mins * 60_000,
                    base_ov.as_deref(),
                ) {
                    Ok(doc) => ok_json(doc),
                    Err((st, msg)) => err_json(st, msg),
                },
            )
        }
        ("qwenwork", "poll") => {
            let sid = val.get("state").and_then(Value::as_str).unwrap_or("");
            let pend = match state.providers.qwenwork_login.take_busy(sid) {
                Ok(Some(p)) => p,
                Ok(None) => return Some(ok_json(json!({ "done": false }))),
                Err((st, msg)) => return Some(err_json(st, msg)),
            };
            let exit =
                match resolve_provider_exit(state, &settings, "qwenwork", pend.route_id.as_deref())
                {
                    Ok(e) => e,
                    Err(e) => {
                        state.providers.qwenwork_login.clear_busy(sid);
                        return Some(err_json(StatusCode::BAD_GATEWAY, &e));
                    }
                };
            let base = base_ov.as_deref().unwrap_or(QWEN_BASE);
            let Ok(mut url) = Url::parse(&format!("{base}/api/v1/deviceToken/poll")) else {
                state.providers.qwenwork_login.clear_busy(sid);
                return Some(err_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Bad QwenWork URL",
                ));
            };
            url.query_pairs_mut()
                .append_pair("nonce", &pend.nonce)
                .append_pair("verifier", &pend.verifier)
                .append_pair("challenge_method", "S256");
            let req = match native_exit_resolver::request_for_exit(
                client,
                &exit,
                reqwest::Method::GET,
                url.as_str(),
            ) {
                Ok(r) => with_qwen_client_headers(
                    r.header("accept", "application/json")
                        .header("x-request-id", Uuid::new_v4().to_string()),
                ),
                Err(e) => {
                    state.providers.qwenwork_login.clear_busy(sid);
                    return Some(err_json(StatusCode::BAD_GATEWAY, &e));
                }
            };
            let resp = match req.send().await {
                Ok(r) => r,
                Err(_) => {
                    state.providers.qwenwork_login.clear_busy(sid);
                    return Some(ok_json(json!({ "done": false })));
                }
            };
            if matches!(resp.status().as_u16(), 404 | 502 | 503 | 504) {
                state.providers.qwenwork_login.clear_busy(sid);
                return Some(ok_json(json!({ "done": false })));
            }
            let doc: Value = resp.json().await.unwrap_or(json!({}));
            let d = doc.get("data").unwrap_or(&doc);
            let tok = d
                .get("device_token")
                .or_else(|| d.get("token"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if tok.is_empty() {
                state.providers.qwenwork_login.clear_busy(sid);
                return Some(ok_json(json!({ "done": false })));
            }
            let claims = decode_jwt_payload(tok).unwrap_or(json!({}));
            let uid = d
                .get("user_id")
                .or_else(|| claims.get("user_id"))
                .or_else(|| claims.get("sub"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if !valid_uid(uid) {
                state.providers.qwenwork_login.cancel(sid);
                return Some(err_json(
                    StatusCode::BAD_GATEWAY,
                    "Missing QwenWork account identity.",
                ));
            }
            if let Some(ref exp) = pend.expected
                && exp != uid
            {
                state.providers.qwenwork_login.cancel(sid);
                return Some(err_json(
                    StatusCode::CONFLICT,
                    "The signed-in account does not match this profile.",
                ));
            }
            let name = d
                .get("user_name")
                .or_else(|| claims.get("username"))
                .or_else(|| claims.get("email"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(uid);
            let refresh = d.get("refresh_token").and_then(Value::as_str).unwrap_or("");
            let expires = parse_expiry_ms(
                d.get("expires_at").or_else(|| claims.get("exp")),
                604_800_000,
            );
            let mut acct = json!({
                "id": uid,
                "uid": uid,
                "name": name,
                "token": tok,
                "refresh": refresh,
                "expires": expires,
                "group": "",
                "remark": "",
                "paused": false,
                "disabled": false,
                "credits": Value::Null,
                "total": Value::Null,
                "history": [],
            });
            let mut initial_credits = Value::Null;
            if let Ok(ctx) = fetch_qwen_balance(client, &exit, base, tok).await
                && let Some(obj) = acct.as_object_mut()
            {
                apply_qwen_context_update(obj, &ctx);
                initial_credits = obj.get("credits").cloned().unwrap_or(Value::Null);
            }
            upsert_account(&mut settings, "qwenwork", uid, acct);
            state.providers.qwenwork_login.cancel(sid);
            if let Err(r) = save_and_sync(state, "qwenwork", settings) {
                return Some(r);
            }
            Some(ok_json(
                json!({ "done": true, "uid": uid, "name": name, "credits": initial_credits }),
            ))
        }
        ("workbuddy", "login") => {
            let site = val.get("site").and_then(Value::as_str).unwrap_or("intl");
            if !matches!(site, "intl" | "cn" | "workbuddy") {
                return Some(err_json(StatusCode::BAD_REQUEST, "Invalid WorkBuddy site."));
            }
            let now = now_ms();
            state.providers.workbuddy_login.expire(now);
            let route_id = settings
                .get("workbuddy")
                .and_then(|w| w.get("routeId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let exit =
                match resolve_provider_exit(state, &settings, "workbuddy", route_id.as_deref()) {
                    Ok(e) => e,
                    Err(e) => return Some(err_json(StatusCode::BAD_GATEWAY, &e)),
                };
            let auth_origin = wb_auth_origin(site, base_ov.as_deref());
            let platform = if site == "cn" {
                "workbuddy"
            } else {
                "workbuddy-ai"
            };
            let url = format!("{auth_origin}/v2/plugin/auth/state?platform={platform}");
            let req = match native_exit_resolver::request_for_exit(
                client,
                &exit,
                reqwest::Method::POST,
                &url,
            ) {
                Ok(r) => super::native_wb_headers::apply_login_headers(
                    r.body("{}"),
                    site,
                    super::native_wb_headers::LoginEndpoint::State,
                    None,
                ),
                Err(e) => return Some(err_json(StatusCode::BAD_GATEWAY, &e)),
            };
            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    return Some(err_json(
                        StatusCode::BAD_GATEWAY,
                        &format!("Cannot reach WorkBuddy: {e}"),
                    ));
                }
            };
            let doc: Value = resp.json().await.unwrap_or(json!({}));
            let d = doc.get("data").unwrap_or(&doc);
            let auth_url = d.get("authUrl").and_then(Value::as_str).unwrap_or("");
            let remote_state = d.get("state").and_then(Value::as_str).unwrap_or("");
            if !is_allowed_wb_auth_url(auth_url, base_ov.as_deref()) || remote_state.is_empty() {
                return Some(err_json(
                    StatusCode::BAD_GATEWAY,
                    "Unexpected WorkBuddy sign-in link.",
                ));
            }
            let local_id = Uuid::new_v4().to_string();
            let Ok(mut guard) = state.providers.workbuddy_login.sessions.lock() else {
                return Some(err_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Login state poisoned",
                ));
            };
            if guard.len() >= MAX_PENDING_LOGINS {
                return Some(err_json(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Too many pending sign-ins.",
                ));
            }
            guard.insert(
                local_id.clone(),
                WorkBuddyPending {
                    remote_state: remote_state.to_owned(),
                    site: site.to_owned(),
                    route_id,
                    expires: now.saturating_add(300_000),
                    busy: false,
                    token: None,
                },
            );
            Some(ok_json(json!({
                "url": super::native_wb_headers::decorate_auth_url(auth_url, site, &local_id),
                "state": local_id
            })))
        }
        ("workbuddy", "poll") => {
            let sid = val.get("state").and_then(Value::as_str).unwrap_or("");
            let pend = match state.providers.workbuddy_login.take_busy(sid) {
                Ok(Some(p)) => p,
                Ok(None) => return Some(ok_json(json!({ "done": false }))),
                Err((st, msg)) => return Some(err_json(st, msg)),
            };
            let exit = match resolve_provider_exit(
                state,
                &settings,
                "workbuddy",
                pend.route_id.as_deref(),
            ) {
                Ok(e) => e,
                Err(e) => {
                    state
                        .providers
                        .workbuddy_login
                        .finish_busy(sid, None, false);
                    return Some(err_json(StatusCode::BAD_GATEWAY, &e));
                }
            };
            let auth_origin = wb_auth_origin(&pend.site, base_ov.as_deref());
            let mut tok_obj = pend.token.clone();
            if tok_obj.is_none() {
                let url = format!(
                    "{auth_origin}/v2/plugin/auth/token?state={}",
                    super::native_relay_deploy::pct_encode(&pend.remote_state)
                );
                let Ok(req) = native_exit_resolver::request_for_exit(
                    client,
                    &exit,
                    reqwest::Method::GET,
                    &url,
                )
                .map(|r| {
                    super::native_wb_headers::apply_login_headers(
                        r,
                        &pend.site,
                        super::native_wb_headers::LoginEndpoint::Token,
                        None,
                    )
                }) else {
                    state
                        .providers
                        .workbuddy_login
                        .finish_busy(sid, None, false);
                    return Some(err_json(StatusCode::BAD_GATEWAY, "Route error"));
                };
                let Ok(resp) = req.send().await else {
                    state
                        .providers
                        .workbuddy_login
                        .finish_busy(sid, None, false);
                    return Some(err_json(StatusCode::BAD_GATEWAY, "Cannot reach WorkBuddy."));
                };
                if !resp.status().is_success() {
                    state
                        .providers
                        .workbuddy_login
                        .finish_busy(sid, None, false);
                    return Some(ok_json(json!({ "done": false })));
                }
                let doc: Value = resp.json().await.unwrap_or(json!({}));
                let code = doc.get("code").and_then(Value::as_i64).unwrap_or(0);
                if matches!(code, 11217 | 12151) {
                    state
                        .providers
                        .workbuddy_login
                        .finish_busy(sid, None, false);
                    return Some(ok_json(json!({ "done": false })));
                }
                if code != 0 {
                    state
                        .providers
                        .workbuddy_login
                        .finish_busy(sid, None, false);
                    return Some(err_json(StatusCode::BAD_GATEWAY, "WorkBuddy rejected token poll."));
                }
                let d = doc.get("data").cloned().unwrap_or(doc);
                if d.get("accessToken")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .is_empty()
                {
                    state
                        .providers
                        .workbuddy_login
                        .finish_busy(sid, None, false);
                    return Some(ok_json(json!({ "done": false })));
                }
                tok_obj = Some(d);
            }
            let tok = tok_obj.clone().unwrap_or(json!({}));
            let access = tok.get("accessToken").and_then(Value::as_str).unwrap_or("");
            let url = format!(
                "{auth_origin}/v2/plugin/login/account?state={}",
                super::native_relay_deploy::pct_encode(&pend.remote_state)
            );
            let Ok(req) =
                native_exit_resolver::request_for_exit(client, &exit, reqwest::Method::GET, &url)
                    .map(|r| {
                        super::native_wb_headers::apply_login_headers(
                            r,
                            &pend.site,
                            super::native_wb_headers::LoginEndpoint::Account,
                            Some(access),
                        )
                    })
            else {
                state
                    .providers
                    .workbuddy_login
                    .finish_busy(sid, tok_obj, false);
                return Some(err_json(StatusCode::BAD_GATEWAY, "Route error"));
            };
            let Ok(resp) = req.send().await else {
                state
                    .providers
                    .workbuddy_login
                    .finish_busy(sid, tok_obj, false);
                return Some(err_json(StatusCode::BAD_GATEWAY, "Cannot reach WorkBuddy."));
            };
            let doc: Value = resp.json().await.unwrap_or(json!({}));
            let code = doc.get("code").and_then(Value::as_i64).unwrap_or(0);
            if matches!(code, 11217 | 12151) {
                state
                    .providers
                    .workbuddy_login
                    .finish_busy(sid, tok_obj, false);
                return Some(ok_json(json!({ "done": false })));
            }
            let d = doc.get("data").unwrap_or(&doc);
            let raw_uid = d.get("uid").and_then(Value::as_str).unwrap_or("");
            if raw_uid.is_empty() || raw_uid.len() > 200 {
                state
                    .providers
                    .workbuddy_login
                    .finish_busy(sid, tok_obj, true);
                return Some(err_json(
                    StatusCode::BAD_GATEWAY,
                    "Invalid WorkBuddy identity.",
                ));
            }
            let uid = if pend.site == "cn" {
                format!("cn:{raw_uid}")
            } else {
                format!("global:{raw_uid}")
            };
            let name = d
                .get("nickname")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&uid);
            let mut acct = json!({
                "id": uid,
                "uid": uid,
                "name": name,
                "site": pend.site,
                "token": access,
                "refresh": tok.get("refreshToken").and_then(Value::as_str).unwrap_or(""),
                "expires": parse_relative_expiry_ms(tok.get("expiresIn"), 86_400_000),
                "group": "",
                "remark": "",
                "paused": false,
                "disabled": false,
                "credits": Value::Null,
                "total": Value::Null,
                "history": [],
            });
            let origin = wb_origin(&pend.site, base_ov.as_deref());
            if let Ok((rem, total)) = fetch_wb_balance(client, &exit, &origin, &pend.site, &uid, access, None).await
                && let Some(obj) = acct.as_object_mut()
            {
                apply_credit_update(obj, rem, total);
            }
            upsert_account_preserving(&mut settings, "workbuddy", &uid, acct);
            state.providers.workbuddy_login.finish_busy(sid, None, true);
            if let Err(r) = save_and_sync(state, "workbuddy", settings) {
                return Some(r);
            }
            Some(ok_json(json!({ "done": true })))
        }
        ("qwenwork", "checkBalance") | ("qwenwork", "balance") | ("workbuddy", "balance") => {
            let uid = val.get("uid").and_then(Value::as_str).unwrap_or("");
            let exit = match resolve_provider_exit(state, &settings, provider, None) {
                Ok(e) => e,
                Err(e) => return Some(err_json(StatusCode::BAD_GATEWAY, &e)),
            };
            let Some((mut tok, refresh_tok, expires_at, site, device_tok)) = settings
                .get(provider)
                .and_then(|p| p.get("accounts"))
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find(|a| {
                        a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str) == Some(uid)
                    })
                })
                .map(|a| {
                    (
                        a.get("token")
                            .or_else(|| a.get("accessToken"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        a.get("refresh")
                            .or_else(|| a.get("refreshToken"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        a.get("expires")
                            .or_else(|| a.get("expiresAt"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        a.get("site")
                            .and_then(Value::as_str)
                            .unwrap_or("intl")
                            .to_owned(),
                        super::native_wb_headers::account_device_token(a).map(str::to_owned),
                    )
                })
            else {
                return Some(err_json(StatusCode::BAD_REQUEST, "Account not found."));
            };
            if tok.is_empty() {
                return Some(err_json(StatusCode::BAD_REQUEST, "Account has no token."));
            }
            if provider == "qwenwork" {
                let base = base_ov.as_deref().unwrap_or(QWEN_BASE);
                if expires_at > 0
                    && expires_at <= now_ms().saturating_add(60_000)
                    && !refresh_tok.is_empty()
                    && let Ok((nt, nr, ne)) =
                        refresh_qwen_token(client, &exit, base, &refresh_tok).await
                {
                    tok = nt.clone();
                    if let Some(arr) = settings
                        .get_mut("qwenwork")
                        .and_then(|p| p.get_mut("accounts"))
                        .and_then(Value::as_array_mut)
                        && let Some(obj) = arr
                            .iter_mut()
                            .find(|a| {
                                a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                    == Some(uid)
                            })
                            .and_then(Value::as_object_mut)
                    {
                        obj.insert("token".into(), json!(nt));
                        obj.insert("refresh".into(), json!(nr));
                        obj.insert("expires".into(), json!(ne));
                    }
                }
                let mut res = if action == "checkBalance" {
                    fetch_qwen_user_balance(client, &exit, base, &tok).await
                } else {
                    fetch_qwen_balance(client, &exit, base, &tok).await
                };
                if let Err(ref e) = res
                    && e.contains("401")
                    && !refresh_tok.is_empty()
                    && let Ok((nt, nr, ne)) =
                        refresh_qwen_token(client, &exit, base, &refresh_tok).await
                {
                    tok = nt.clone();
                    if let Some(arr) = settings
                        .get_mut("qwenwork")
                        .and_then(|p| p.get_mut("accounts"))
                        .and_then(Value::as_array_mut)
                        && let Some(obj) = arr
                            .iter_mut()
                            .find(|a| {
                                a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                    == Some(uid)
                            })
                            .and_then(Value::as_object_mut)
                    {
                        obj.insert("token".into(), json!(nt));
                        obj.insert("refresh".into(), json!(nr));
                        obj.insert("expires".into(), json!(ne));
                    }
                    res = if action == "checkBalance" {
                        fetch_qwen_user_balance(client, &exit, base, &tok).await
                    } else {
                        fetch_qwen_balance(client, &exit, base, &tok).await
                    };
                }
                let data = match res {
                    Ok(d) => d,
                    Err(e) => return Some(err_json(StatusCode::BAD_GATEWAY, &e)),
                };
                let mut fields = numeric_fields(&data);
                if let Some(arr) = settings
                    .get_mut("qwenwork")
                    .and_then(|p| p.get_mut("accounts"))
                    .and_then(Value::as_array_mut)
                    && let Some(obj) = arr
                        .iter_mut()
                        .find(|a| {
                            a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                == Some(uid)
                        })
                        .and_then(Value::as_object_mut)
                {
                    fields = apply_qwen_context_update(obj, &data);
                }
                if let Err(r) = save_and_sync(state, "qwenwork", settings) {
                    return Some(r);
                }
                if action == "checkBalance" {
                    Some(ok_json(json!({ "balance": fields })))
                } else {
                    Some(ok_json(json!({ "ok": true, "balance": fields })))
                }
            } else {
                let origin = wb_origin(&site, base_ov.as_deref());
                let dev_tok = device_tok.as_deref();
                if expires_at > 0
                    && expires_at <= now_ms().saturating_add(60_000)
                    && !refresh_tok.is_empty()
                    && let Ok((nt, nr, ne)) =
                        refresh_wb_token(client, &exit, &origin, &site, &uid, &tok, &refresh_tok, dev_tok).await
                {
                    tok = nt.clone();
                    if let Some(arr) = settings
                        .get_mut("workbuddy")
                        .and_then(|p| p.get_mut("accounts"))
                        .and_then(Value::as_array_mut)
                        && let Some(obj) = arr
                            .iter_mut()
                            .find(|a| {
                                a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                    == Some(uid)
                            })
                            .and_then(Value::as_object_mut)
                    {
                        obj.insert("token".into(), json!(nt));
                        obj.insert("refresh".into(), json!(nr));
                        obj.insert("expires".into(), json!(ne));
                    }
                }
                let mut wb_res = fetch_wb_balance(client, &exit, &origin, &site, &uid, &tok, dev_tok).await;
                if let Err(ref e) = wb_res
                    && e.contains("401")
                    && !refresh_tok.is_empty()
                    && let Ok((nt, nr, ne)) =
                        refresh_wb_token(client, &exit, &origin, &site, &uid, &tok, &refresh_tok, dev_tok).await
                {
                    tok = nt.clone();
                    if let Some(arr) = settings
                        .get_mut("workbuddy")
                        .and_then(|p| p.get_mut("accounts"))
                        .and_then(Value::as_array_mut)
                        && let Some(obj) = arr
                            .iter_mut()
                            .find(|a| {
                                a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                    == Some(uid)
                            })
                            .and_then(Value::as_object_mut)
                    {
                        obj.insert("token".into(), json!(nt));
                        obj.insert("refresh".into(), json!(nr));
                        obj.insert("expires".into(), json!(ne));
                    }
                    wb_res = fetch_wb_balance(client, &exit, &origin, &site, &uid, &tok, dev_tok).await;
                }
                let (rem, total) = match wb_res {
                    Ok(v) => v,
                    Err(e) => return Some(err_json(StatusCode::BAD_GATEWAY, &e)),
                };
                if let Some(arr) = settings
                    .get_mut("workbuddy")
                    .and_then(|p| p.get_mut("accounts"))
                    .and_then(Value::as_array_mut)
                    && let Some(obj) = arr
                        .iter_mut()
                        .find(|a| {
                            a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                == Some(uid)
                        })
                        .and_then(Value::as_object_mut)
                {
                    apply_credit_update(obj, rem, total);
                }
                if let Err(r) = save_and_sync(state, "workbuddy", settings) {
                    return Some(r);
                }
                Some(ok_json(
                    json!({ "ok": true, "credits": rem, "total": total }),
                ))
            }
        }
        (_, "refreshAll") => {
            let exit = match resolve_provider_exit(state, &settings, provider, None) {
                Ok(e) => e,
                Err(e) => return Some(err_json(StatusCode::BAD_GATEWAY, &e)),
            };
            let targets: Vec<(String, String, String, u64, String, Option<String>)> = settings
                .get(provider)
                .and_then(|p| p.get("accounts"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|a| !a.get("disabled").and_then(Value::as_bool).unwrap_or(false))
                        .filter_map(|a| {
                            let uid = a
                                .get("uid")
                                .or_else(|| a.get("id"))
                                .and_then(Value::as_str)?
                                .to_owned();
                            let tok = a
                                .get("token")
                                .or_else(|| a.get("accessToken"))
                                .and_then(Value::as_str)?
                                .to_owned();
                            let ref_tok = a
                                .get("refresh")
                                .or_else(|| a.get("refreshToken"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            let exp = a
                                .get("expires")
                                .or_else(|| a.get("expiresAt"))
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                            let site = a
                                .get("site")
                                .and_then(Value::as_str)
                                .unwrap_or("intl")
                                .to_owned();
                            let dev_tok =
                                super::native_wb_headers::account_device_token(a).map(str::to_owned);
                            Some((uid, tok, ref_tok, exp, site, dev_tok))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let total = targets.len();
            let mut refreshed = 0usize;
            let mut failed = 0usize;
            for (uid, mut tok, ref_tok, exp, site, dev_tok) in targets {
                if provider == "qwenwork" {
                    let base = base_ov.as_deref().unwrap_or(QWEN_BASE);
                    if exp > 0
                        && exp <= now_ms().saturating_add(60_000)
                        && !ref_tok.is_empty()
                        && let Ok((nt, nr, ne)) =
                            refresh_qwen_token(client, &exit, base, &ref_tok).await
                    {
                        tok = nt.clone();
                        if let Some(arr) = settings
                            .get_mut("qwenwork")
                            .and_then(|p| p.get_mut("accounts"))
                            .and_then(Value::as_array_mut)
                            && let Some(obj) = arr
                                .iter_mut()
                                .find(|a| {
                                    a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                        == Some(&uid)
                                })
                                .and_then(Value::as_object_mut)
                        {
                            obj.insert("token".into(), json!(nt));
                            obj.insert("refresh".into(), json!(nr));
                            obj.insert("expires".into(), json!(ne));
                        }
                    }
                    match fetch_qwen_balance(client, &exit, base, &tok).await {
                        Ok(data) => {
                            if let Some(arr) = settings
                                .get_mut("qwenwork")
                                .and_then(|p| p.get_mut("accounts"))
                                .and_then(Value::as_array_mut)
                                && let Some(obj) = arr
                                    .iter_mut()
                                    .find(|a| {
                                        a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                            == Some(&uid)
                                    })
                                    .and_then(Value::as_object_mut)
                            {
                                apply_qwen_context_update(obj, &data);
                            }
                            refreshed += 1;
                        }
                        Err(_) => failed += 1,
                    }
                } else {
                    let origin = wb_origin(&site, base_ov.as_deref());
                    let dev = dev_tok.as_deref();
                    if exp > 0
                        && exp <= now_ms().saturating_add(60_000)
                        && !ref_tok.is_empty()
                        && let Ok((nt, nr, ne)) =
                            refresh_wb_token(client, &exit, &origin, &site, &uid, &tok, &ref_tok, dev).await
                    {
                        tok = nt.clone();
                        if let Some(arr) = settings
                            .get_mut("workbuddy")
                            .and_then(|p| p.get_mut("accounts"))
                            .and_then(Value::as_array_mut)
                            && let Some(obj) = arr
                                .iter_mut()
                                .find(|a| {
                                    a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                        == Some(&uid)
                                })
                                .and_then(Value::as_object_mut)
                        {
                            obj.insert("token".into(), json!(nt));
                            obj.insert("refresh".into(), json!(nr));
                            obj.insert("expires".into(), json!(ne));
                        }
                    }
                    match fetch_wb_balance(client, &exit, &origin, &site, &uid, &tok, dev).await {
                        Ok((rem, tot)) => {
                            if let Some(arr) = settings
                                .get_mut("workbuddy")
                                .and_then(|p| p.get_mut("accounts"))
                                .and_then(Value::as_array_mut)
                                && let Some(obj) = arr
                                    .iter_mut()
                                    .find(|a| {
                                        a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                            == Some(&uid)
                                    })
                                    .and_then(Value::as_object_mut)
                            {
                                apply_credit_update(obj, rem, tot);
                            }
                            refreshed += 1;
                        }
                        Err(_) => failed += 1,
                    }
                }
            }
            if total > 0
                && let Err(r) = save_and_sync(state, provider, settings)
            {
                return Some(r);
            }
            Some(ok_json(
                json!({ "refreshed": refreshed, "failed": failed, "total": total }),
            ))
        }
        ("qwenwork", "import") => {
            let text = val.get("text").and_then(Value::as_str).unwrap_or("").trim();
            if text.is_empty() {
                return Some(err_json(
                    StatusCode::BAD_REQUEST,
                    "Paste JSON account data to import.",
                ));
            }
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                return Some(err_json(StatusCode::BAD_REQUEST, "Invalid JSON payload."));
            };
            let items: Vec<Value> = if let Some(a) = parsed.as_array() {
                a.clone()
            } else if let Some(a) = parsed.get("accounts").and_then(Value::as_array) {
                a.clone()
            } else if parsed.is_object() {
                vec![parsed]
            } else {
                Vec::new()
            };
            let mut imported = 0usize;
            let mut updated = 0usize;
            let mut skipped = 0usize;
            for item in items {
                let uid = item
                    .get("user_id")
                    .or_else(|| item.get("uid"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let tok = item
                    .get("account_token")
                    .or_else(|| item.get("token"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if !valid_uid(uid) || tok.is_empty() {
                    skipped += 1;
                    continue;
                }
                let existed = settings
                    .get("qwenwork")
                    .and_then(|p| p.get("accounts"))
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        arr.iter().any(|a| {
                            a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                == Some(uid)
                        })
                    });
                let name = item
                    .get("user_name")
                    .or_else(|| item.get("name"))
                    .or_else(|| item.get("email"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(uid);
                let acct = json!({
                    "id": uid,
                    "uid": uid,
                    "name": name,
                    "token": tok,
                    "refresh": item.get("refresh_token").or_else(|| item.get("refresh")).and_then(Value::as_str).unwrap_or(""),
                    "expires": parse_expiry_ms(item.get("expires_at").or_else(|| item.get("expires")), 604_800_000),
                    "group": item.get("group").and_then(Value::as_str).unwrap_or(""),
                    "remark": item.get("email").or_else(|| item.get("remark")).and_then(Value::as_str).unwrap_or(""),
                    "paused": false,
                    "disabled": item.get("disabled").and_then(Value::as_bool).unwrap_or(false),
                    "credits": Value::Null,
                    "total": Value::Null,
                    "history": [],
                });
                upsert_account(&mut settings, "qwenwork", uid, acct);
                if existed {
                    updated += 1;
                } else {
                    imported += 1;
                }
            }
            if imported == 0 && updated == 0 {
                return Some(err_json(
                    StatusCode::BAD_REQUEST,
                    "No valid QwenWork accounts found in payload.",
                ));
            }
            if let Err(r) = save_and_sync(state, "qwenwork", settings) {
                return Some(r);
            }
            Some(ok_json(
                json!({ "ok": true, "imported": imported, "updated": updated, "skipped": skipped }),
            ))
        }
        ("workbuddy", "import") => {
            let text = val.get("text").and_then(Value::as_str).unwrap_or("").trim();
            if text.is_empty() {
                return Some(err_json(
                    StatusCode::BAD_REQUEST,
                    "Paste JSON account data to import.",
                ));
            }
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                return Some(err_json(StatusCode::BAD_REQUEST, "Invalid JSON payload."));
            };
            let items: Vec<Value> = if let Some(a) = parsed.as_array() {
                a.clone()
            } else if let Some(a) = parsed.get("accounts").and_then(Value::as_array) {
                a.clone()
            } else if parsed.is_object() {
                vec![parsed]
            } else {
                Vec::new()
            };
            let mut imported = 0usize;
            let mut updated = 0usize;
            let mut skipped = 0usize;
            for item in items {
                let auth = item.get("auth").unwrap_or(&Value::Null);
                let account = item.get("account").unwrap_or(&Value::Null);
                let raw_uid = item
                    .get("uid")
                    .or_else(|| item.get("user_id"))
                    .or_else(|| item.get("id"))
                    .or_else(|| account.get("uid"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let tok = item
                    .get("token")
                    .or_else(|| item.get("accessToken"))
                    .or_else(|| auth.get("accessToken"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if !valid_uid(raw_uid) || tok.is_empty() {
                    skipped += 1;
                    continue;
                }
                let declared_site = item
                    .get("site")
                    .and_then(Value::as_str)
                    .filter(|s| matches!(*s, "intl" | "cn" | "workbuddy"));
                let domain = item
                    .get("domain")
                    .or_else(|| auth.get("domain"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let realm = item
                    .get("realm")
                    .or_else(|| auth.get("realm"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let site = declared_site.unwrap_or_else(|| {
                    if raw_uid.starts_with("cn:")
                        || domain.contains("workbuddy.cn")
                        || domain.ends_with("codebuddy.cn")
                        || realm == "cn"
                        || realm.starts_with("cn:")
                    {
                        "cn"
                    } else if domain.contains("codebuddy.ai") {
                        "intl"
                    } else if domain.contains("workbuddy.ai") {
                        "workbuddy"
                    } else {
                        "intl"
                    }
                });
                let uid = if raw_uid.starts_with("cn:") || raw_uid.starts_with("global:") {
                    raw_uid.to_owned()
                } else if site == "cn" {
                    format!("cn:{raw_uid}")
                } else {
                    format!("global:{raw_uid}")
                };
                let existed = settings
                    .get("workbuddy")
                    .and_then(|p| p.get("accounts"))
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        arr.iter().any(|a| {
                            a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                == Some(uid.as_str())
                        })
                    });
                let name = item
                    .get("name")
                    .or_else(|| item.get("nickname"))
                    .or_else(|| account.get("nickname"))
                    .or_else(|| account.get("name"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&uid);
                let acct = json!({
                    "id": uid,
                    "uid": uid,
                    "name": name,
                    "site": site,
                    "token": tok,
                    "refresh": item.get("refreshToken").or_else(|| item.get("refresh")).or_else(|| auth.get("refreshToken")).and_then(Value::as_str).unwrap_or(""),
                    "expires": parse_expiry_ms(item.get("expiresAt").or_else(|| item.get("expires")).or_else(|| auth.get("expiresAt")), 86_400_000),
                    "deviceToken": item.get("deviceToken").or_else(|| item.get("device_token")).or_else(|| auth.get("deviceToken")).or_else(|| auth.get("device_token")).and_then(Value::as_str).unwrap_or(""),
                    "group": item.get("group").and_then(Value::as_str).unwrap_or(""),
                    "remark": item.get("remark").and_then(Value::as_str).unwrap_or(""),
                    "paused": false,
                    "disabled": item.get("disabled").and_then(Value::as_bool).unwrap_or(false),
                    "credits": Value::Null,
                    "total": Value::Null,
                    "history": [],
                });
                upsert_account_preserving(&mut settings, "workbuddy", &uid, acct);
                if existed {
                    updated += 1;
                } else {
                    imported += 1;
                }
            }
            if imported == 0 && updated == 0 {
                return Some(err_json(
                    StatusCode::BAD_REQUEST,
                    "No valid WorkBuddy accounts found in payload.",
                ));
            }
            if let Err(r) = save_and_sync(state, "workbuddy", settings) {
                return Some(r);
            }
            Some(ok_json(
                json!({ "ok": true, "imported": imported, "updated": updated, "skipped": skipped }),
            ))
        }
        _ => None,
    }
}
