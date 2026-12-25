//! Standalone native Rust QwenWork pool orchestrator.
//! Reuses an isolated `PoolCoordinator` + `qwenwork_http::send` for balance polling,
//! device-token refresh, and multi-account failover without Bun.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::native_qwenwork_stream::{
    build_qwen_headers, build_qwen_messages_body, inspect_and_stream, is_empty_balance,
};
use super::native_upstream::Sent;
use super::pool_coordinator::{PoolConfig, PoolCoordinator};
use super::qwenwork_http;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;

pub const QWEN_CLIENT_ID: &str = "cc65e5fc-05bd-4f5d-a4e8-0df19aa3d75a";
pub const CLIENT_HEADERS: &[(&str, &str)] = &[
    ("x-qwenwork-version", "2.1.0"),
    ("x-qwenwork-release-version", "2.1.0-26120204"),
    ("x-qwenwork-build", "26120204"),
    ("x-qwenwork-platform", "win32"),
    ("x-qwenwork-arch", "x64"),
    ("x-qwenwork-channel", "stable"),
    ("x-qwenwork-app-mode", "standard"),
    ("user-agent", "node"),
];

pub struct QwenWorkService {
    pub pool: PoolCoordinator,
    pub base_url: String,
    client: reqwest::Client,
}

fn persist_qwen_account_fields(
    state_dir: Option<&std::path::Path>,
    account_id: &str,
    patch: Value,
) {
    let Some(dir) = state_dir else {
        return;
    };
    let _ = crate::storage::update_settings(dir, |s| {
        if let Some(arr) = s
            .get_mut("qwenwork")
            .and_then(|q| q.get_mut("accounts"))
            .and_then(Value::as_array_mut)
            && let Some(obj) = arr
                .iter_mut()
                .find(|a| {
                    a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                        == Some(account_id)
                })
                .and_then(Value::as_object_mut)
            && let Some(pm) = patch.as_object()
        {
            for (k, v) in pm {
                obj.insert(k.clone(), v.clone());
            }
        }
        Ok::<_, ()>(())
    });
}

fn extract_qwen_token(doc: &Value) -> Option<(String, Option<String>, Option<u64>)> {
    let d = doc.get("data").unwrap_or(doc);
    let tok = d
        .get("device_token")
        .or_else(|| d.get("accessToken"))
        .or_else(|| d.get("token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let refresh = d
        .get("refresh_token")
        .or_else(|| d.get("refreshToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let exp = d
        .get("expires_at")
        .or_else(|| d.get("expiresAt"))
        .and_then(|v| {
            let ms = super::native_qw_wb_hubs::parse_expiry_ms(Some(v), 604_800_000);
            (ms > 0).then_some(ms)
        });
    Some((tok, refresh, exp))
}

impl QwenWorkService {
    pub fn new(base_url: impl Into<String>, config: PoolConfig) -> Self {
        Self {
            pool: PoolCoordinator::new(config),
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            client: reqwest::Client::new(),
        }
    }

    pub async fn refresh_device_token(
        &self,
        account_id: &str,
        refresh_token: &str,
    ) -> Result<Value, String> {
        self.refresh_device_token_via_exit(&Exit::Direct {}, account_id, refresh_token, None)
            .await
    }

    pub(super) async fn refresh_device_token_via_exit(
        &self,
        exit: &Exit,
        account_id: &str,
        refresh_token: &str,
        state_dir: Option<&std::path::Path>,
    ) -> Result<Value, String> {
        let mut headers: BTreeMap<String, String> = BTreeMap::new();
        headers.insert("content-type".into(), "application/json".into());
        headers.insert("accept".into(), "application/json".into());
        headers.insert("x-request-id".into(), uuid::Uuid::new_v4().to_string());
        for (k, v) in CLIENT_HEADERS {
            headers.insert((*k).into(), (*v).into());
        }
        let body = serde_json::to_string(&json!({
            "client_id": QWEN_CLIENT_ID,
            "redirect_uri": "qwenwork://",
            "refresh_token": refresh_token,
        }))
        .map_err(|e| e.to_string())?;
        let transport: qwenwork_http::Transport = serde_json::from_value(json!({
            "operation": "deviceTokenRefresh",
            "headers": headers,
            "body": body
        }))
        .map_err(|e| e.to_string())?;
        let url = format!("{}/api/v1/deviceToken/refresh", self.base_url);
        let resp = qwenwork_http::send(&self.client, exit.clone(), url, transport)
            .await
            .map_err(|s| format!("HTTP {s}"))?;
        if !resp.status().is_success() {
            return Err(format!("Refresh HTTP {}", resp.status().as_u16()));
        }
        let doc: Value = resp.json().await.map_err(|e| e.to_string())?;
        if let Some((tok, next_ref, exp)) = extract_qwen_token(&doc) {
            self.pool
                .update_tokens(account_id, tok.clone(), next_ref.clone(), exp);
            let mut patch = json!({ "token": tok });
            if let Some(pm) = patch.as_object_mut() {
                if let Some(r) = next_ref {
                    pm.insert("refresh".into(), json!(r));
                }
                if let Some(e) = exp {
                    pm.insert("expires".into(), json!(e));
                }
            }
            persist_qwen_account_fields(state_dir, account_id, patch);
        }
        Ok(doc)
    }

    #[allow(clippy::too_many_arguments)]
    async fn ensure_maas_session(
        &self,
        exit: &Exit,
        account_id: &str,
        uid: &str,
        device_token: &str,
        old_session: Option<&Value>,
        state_dir: Option<&std::path::Path>,
        now_ms: u64,
    ) -> Result<(String, String, String), String> {
        let old_id = old_session
            .and_then(|s| s.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let old_access = old_session
            .and_then(|s| s.get("access"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let old_base = old_session
            .and_then(|s| s.get("base"))
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .map(|s| s.trim_end_matches('/').to_owned());
        let old_exp = old_session
            .and_then(|s| s.get("expires"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if let (Some(id), Some(acc), Some(base)) = (&old_id, &old_access, &old_base) {
            if old_exp > now_ms.saturating_add(60_000) {
                return Ok((id.clone(), acc.clone(), base.clone()));
            }
            let ex_url = format!("{base}/v1/access-tokens/exchange");
            if let Ok(mut req) = super::native_exit_resolver::request_for_exit(
                &self.client,
                exit,
                reqwest::Method::POST,
                &ex_url,
            ) {
                req = req
                    .bearer_auth(acc)
                    .header("x-session-id", id)
                    .header("content-type", "application/json");
                for (k, v) in CLIENT_HEADERS {
                    req = req.header(*k, *v);
                }
                if let Ok(r) = req
                    .json(&json!({ "ttl_ms": 7_200_000 }))
                    .timeout(Duration::from_secs(15))
                    .send()
                    .await
                    && r.status().is_success()
                    && let Ok(d) = r.json::<Value>().await
                    && let Some(fresh) = d
                        .get("access_token")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                {
                    let exp = super::native_qw_wb_hubs::parse_expiry_ms(
                        d.get("expires_at_ms").or_else(|| d.get("expires_at")),
                        7_200_000,
                    );
                    persist_qwen_account_fields(
                        state_dir,
                        account_id,
                        json!({
                            "session": { "id": id, "access": fresh, "base": base, "expires": exp }
                        }),
                    );
                    return Ok((id.clone(), fresh.to_owned(), base.clone()));
                }
            }
        }
        let sid = old_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mint_url = format!("{}/api/desktop-sessions", self.base_url);
        let mut req = super::native_exit_resolver::request_for_exit(
            &self.client,
            exit,
            reqwest::Method::POST,
            &mint_url,
        )?;
        req = req
            .bearer_auth(device_token)
            .header("accept", "application/json")
            .header("content-type", "application/json")
            .header("x-request-id", uuid::Uuid::new_v4().to_string())
            .header("x-qwenwork-user-id", uid);
        for (k, v) in CLIENT_HEADERS {
            req = req.header(*k, *v);
        }
        let resp = req
            .json(&json!({ "session_id": sid }))
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let st = resp.status().as_u16();
        if st >= 400 {
            return Err(format!("session_mint_http_{st}"));
        }
        let d: Value = resp.json().await.map_err(|e| e.to_string())?;
        let access = d
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "missing_session_access_token".to_owned())?
            .to_owned();
        let next_sid = d
            .get("session_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&sid)
            .to_owned();
        let base = d
            .get("base_url")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .map(|s| s.trim_end_matches('/').to_owned())
            .unwrap_or_else(|| self.base_url.clone());
        let ttl = d.get("ttl_ms").and_then(Value::as_u64).unwrap_or(7_200_000);
        let exp = super::native_qw_wb_hubs::parse_expiry_ms(d.get("expires_at_ms"), ttl);
        persist_qwen_account_fields(
            state_dir,
            account_id,
            json!({
                "session": { "id": next_sid, "access": access, "base": base, "expires": exp }
            }),
        );
        Ok((next_sid, access, base))
    }

    pub async fn fetch_balance(
        &self,
        account_id: &str,
        access_token: &str,
    ) -> Result<Value, String> {
        self.fetch_balance_via_exit(&Exit::Direct {}, account_id, access_token)
            .await
    }

    pub(super) async fn fetch_balance_via_exit(
        &self,
        exit: &Exit,
        account_id: &str,
        access_token: &str,
    ) -> Result<Value, String> {
        let mut headers: BTreeMap<String, String> = BTreeMap::new();
        headers.insert("accept".into(), "application/json".into());
        headers.insert("authorization".into(), format!("Bearer {access_token}"));
        let transport: qwenwork_http::Transport = serde_json::from_value(json!({
            "operation": "accountContext",
            "headers": headers
        }))
        .map_err(|e| e.to_string())?;
        let url = format!(
            "{}/api/v1/adapter/user/account-context?include=user,plan,quota",
            self.base_url
        );
        let resp = qwenwork_http::send(&self.client, exit.clone(), url, transport)
            .await
            .map_err(|s| format!("HTTP {s}"))?;
        if !resp.status().is_success() {
            return Err(format!("Balance HTTP {}", resp.status().as_u16()));
        }
        let doc: Value = resp.json().await.map_err(|e| e.to_string())?;
        let quota = doc
            .pointer("/data/quota")
            .or_else(|| doc.get("quota"));
        let credits = quota
            .and_then(|q| q.get("remaining").or_else(|| q.get("available")))
            .and_then(Value::as_f64)
            .or_else(|| {
                doc.get("credits")
                    .or_else(|| doc.pointer("/data/credits"))
                    .and_then(Value::as_f64)
            })
            .or_else(|| {
                quota
                    .and_then(|q| q.get("exceeded"))
                    .and_then(Value::as_bool)
                    .filter(|b| *b)
                    .map(|_| 0.0)
            });
        if let Some(c) = credits {
            self.pool.update_credits(account_id, c);
        }
        Ok(doc)
    }

    pub async fn send_chat(
        &self,
        affinity_key: Option<&str>,
        upstream_model: &str,
        body: &Value,
        now_ms: u64,
    ) -> Result<(u16, String, String), String> {
        self.send_chat_via_exit(&Exit::Direct {}, affinity_key, upstream_model, body, now_ms)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send_stream_via_exit(
        &self,
        exit: &Exit,
        affinity_key: Option<&str>,
        upstream_model: &str,
        is_messages: bool,
        body: &Value,
        settings: &Value,
        timeout: Duration,
        now_ms: u64,
        state_dir: Option<&std::path::Path>,
    ) -> Result<Sent, String> {
        let client_model = body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(upstream_model)
            .to_owned();
        let accts_json = settings
            .pointer("/qwenwork/accounts")
            .and_then(Value::as_array);
        let mut tried = Vec::new();
        let mut last_refusal: Option<(u16, String)> = None;

        for _ in 0..self.pool.config().max_attempts.max(1) {
            let Some(lease) = self.pool.scheduled("qwenwork",settings,upstream_model,affinity_key,&tried,now_ms) else {
                break;
            };
            let acct_id = lease.account.id.clone();
            let rotating=settings.pointer("/qwenwork/strategy").and_then(Value::as_str)==Some("round_robin");
            if let Some(dir)=state_dir && tried.is_empty() && (rotating || settings["qwenwork"]["next"]==acct_id){
                let _=crate::storage::update_settings(dir,|s|{
                    if let Some(obj)=s["qwenwork"].as_object_mut(){
                        if obj.get("next")==Some(&serde_json::Value::String(acct_id.clone())){obj.remove("next");}
                        if rotating {obj.insert("selected".into(),serde_json::Value::String(acct_id.clone()));}
                    }
                    Ok::<(),()>(())
                });
            }
            let acct_meta = accts_json.and_then(|arr| {
                arr.iter().find(|a| {
                    a.get("id").or_else(|| a.get("uid")).and_then(Value::as_str)
                        == Some(acct_id.as_str())
                })
            });
            let mut device_tok = lease.account.access_token.clone();
            if lease
                .account
                .needs_refresh(now_ms, self.pool.config().refresh_lead_ms)
                && let Some(ref rt) = lease.account.refresh_token
                && let Ok(refreshed) = self
                    .refresh_device_token_via_exit(exit, &acct_id, rt, state_dir)
                    .await
                && let Some((fresh, _, _)) = extract_qwen_token(&refreshed)
            {
                device_tok = fresh;
            }
            let uid = acct_meta
                .and_then(|a| a.get("uid").or_else(|| a.get("id")))
                .and_then(Value::as_str)
                .unwrap_or(&acct_id);
            let old_session = acct_meta.and_then(|a| a.get("session"));
            let (session_id, mut token, base) = match self
                .ensure_maas_session(
                    exit,
                    &acct_id,
                    uid,
                    &device_tok,
                    old_session,
                    state_dir,
                    now_ms,
                )
                .await
            {
                Ok(t) => t,
                Err(e) if e == "session_mint_http_401" => {
                    if let Some(ref rt) = lease.account.refresh_token
                        && let Ok(refreshed) = self
                            .refresh_device_token_via_exit(exit, &acct_id, rt, state_dir)
                            .await
                        && let Some((fresh, _, _)) = extract_qwen_token(&refreshed)
                        && let Ok(t) = self
                            .ensure_maas_session(
                                exit,
                                &acct_id,
                                uid,
                                &fresh,
                                old_session,
                                state_dir,
                                now_ms,
                            )
                            .await
                    {
                        t
                    } else {
                        lease.finish_fail(401, false, 0, now_ms);
                        last_refusal = Some((401, e));
                        tried.push(acct_id);
                        continue;
                    }
                }
                Err(e) => {
                    lease.finish_fail(502, false, 0, now_ms);
                    last_refusal = Some((502, e));
                    tried.push(acct_id);
                    continue;
                }
            };

            let url = format!(
                "{base}{}",
                if is_messages {
                    "/v1/messages"
                } else {
                    "/v1/chat/completions"
                }
            );
            let payload = if is_messages {
                build_qwen_messages_body(upstream_model, body)
            } else {
                let mut p = body.clone();
                if let Some(obj) = p.as_object_mut() {
                    obj.insert("model".into(), Value::String(upstream_model.to_owned()));
                    obj.insert("stream".into(), Value::Bool(true));
                }
                p
            };

            let mut retried_auth = false;
            loop {
                let headers = build_qwen_headers(&token, &session_id, is_messages, affinity_key);
                let req = super::native_exit_resolver::request_for_exit(
                    &self.client,
                    exit,
                    reqwest::Method::POST,
                    &url,
                )?
                .headers(headers)
                .json(&payload);

                let resp = match tokio::time::timeout(timeout, req.send()).await {
                    Ok(Ok(r)) => r,
                    Ok(Err(_)) | Err(_) => {
                        lease.finish_fail(502, false, 0, now_ms);
                        tried.push(acct_id);
                        break;
                    }
                };
                let status = resp.status().as_u16();
                super::native_retry::received(status,resp.headers().get("retry-after").and_then(|v|v.to_str().ok()));
                if status == 401
                    && !retried_auth
                    && let Some(ref rt) = lease.account.refresh_token
                    && let Ok(refreshed) = self
                        .refresh_device_token_via_exit(exit, &acct_id, rt, state_dir)
                        .await
                    && let Some((fresh_dev, _, _)) = extract_qwen_token(&refreshed)
                    && let Ok((_, fresh_sess, _)) = self
                        .ensure_maas_session(
                            exit,
                            &acct_id,
                            uid,
                            &fresh_dev,
                            None,
                            state_dir,
                            now_ms,
                        )
                        .await
                {
                    token = fresh_sess;
                    retried_auth = true;
                    continue;
                }
                if status < 400 {
                    match inspect_and_stream(
                        resp,
                        client_model.clone(),
                        is_messages,
                        lease,
                        now_ms,
                    )
                    .await
                    {
                        Ok(stream_body) => {
                            if !rotating {
                                self.pool.select_qwen_after_success(&acct_id);
                                if let Some(dir)=state_dir && settings["qwenwork"]["selected"]!=acct_id {
                                    let _=crate::storage::update_settings(dir,|s|{
                                        if let Some(obj)=s["qwenwork"].as_object_mut(){
                                            obj.insert("selected".into(),json!(acct_id));
                                        }
                                        Ok::<(),()>(())
                                    });
                                }
                            }
                            return Ok(Sent::Stream(stream_body, None));
                        }
                        Err(reject) => {
                            let (st, text, lease) = *reject;
                            let exhausted = is_empty_balance(st, &text);
                            lease.finish_fail(st, exhausted, 0, now_ms);
                            last_refusal = Some((st, text));
                            tried.push(acct_id);
                            break;
                        }
                    }
                }
                let text = resp.text().await.unwrap_or_default();
                let exhausted = is_empty_balance(status, &text);
                lease.finish_fail(status, exhausted, 0, now_ms);
                last_refusal = Some((status, text));
                tried.push(acct_id);
                if !matches!(status, 401 | 402 | 403 | 429 | 500..=599) && !exhausted {
                    return Ok(Sent::Refused(status, last_refusal.unwrap().1));
                }
                break;
            }
        }
        if let Some((status, text)) = last_refusal {
            return Ok(Sent::Refused(status, text));
        }
        Err("No eligible QwenWork accounts available".to_owned())
    }

    pub(super) async fn send_chat_via_exit(
        &self,
        exit: &Exit,
        affinity_key: Option<&str>,
        upstream_model: &str,
        body: &Value,
        now_ms: u64,
    ) -> Result<(u16, String, String), String> {
        let url = format!("{}/v1/chat/completions", self.base_url);
        let mut tried = Vec::new();
        for _ in 0..self.pool.config().max_attempts {
            let Some(lease) = self.pool.acquire(affinity_key, &tried, now_ms) else {
                break;
            };
            let acct_id = lease.account.id.clone();
            let mut token = lease.account.access_token.clone();
            if lease
                .account
                .needs_refresh(now_ms, self.pool.config().refresh_lead_ms)
                && let Some(ref rt) = lease.account.refresh_token
                && let Ok(refreshed) = self
                    .refresh_device_token_via_exit(exit, &acct_id, rt, None)
                    .await
                && let Some((fresh, _, _)) = extract_qwen_token(&refreshed)
            {
                token = fresh;
            }
            let mut payload = body.clone();
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("model".into(), Value::String(upstream_model.to_owned()));
            }
            let req = super::native_exit_resolver::request_for_exit(
                &self.client,
                exit,
                reqwest::Method::POST,
                &url,
            )?;
            match req.bearer_auth(&token).json(&payload).send().await {
                Ok(r) => {
                    let status = r.status().as_u16();
                    super::native_retry::received(status,r.headers().get("retry-after").and_then(|v|v.to_str().ok()));
                    let text = r.text().await.unwrap_or_default();
                    if status < 400 {
                        lease.finish_ok(now_ms);
                        return Ok((status, text, acct_id));
                    }
                    let exhausted =
                        status == 402 || text.to_ascii_lowercase().contains("quota_exceeded");
                    lease.finish_fail(status, exhausted, 0, now_ms);
                    tried.push(acct_id);
                    if !matches!(status, 401 | 402 | 403 | 429 | 500..=599) {
                        return Ok((status, text, tried.pop().unwrap_or_default()));
                    }
                }
                Err(_) => {
                    lease.finish_fail(502, false, 0, now_ms);
                    tried.push(acct_id);
                }
            }
        }
        Err("No eligible QwenWork accounts available".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::pool_coordinator::PoolAccount;
    use axum::{
        Router,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
    };
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn polls_balance_marks_zero_exceeded_and_uses_healthy_account() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/api/v1/adapter/user/account-context",
                get(|headers: HeaderMap| async move {
                    let auth = headers["authorization"].to_str().unwrap_or("");
                    let credits = if auth == "Bearer empty" { 0.0 } else { 25.0 };
                    axum::Json(json!({ "data": { "quota": { "remaining": credits } } }))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|headers: HeaderMap| async move {
                    if headers["authorization"] == "Bearer good" {
                        (StatusCode::OK, "qwen-ok")
                    } else {
                        (StatusCode::PAYMENT_REQUIRED, "quota_exceeded")
                    }
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = QwenWorkService::new(format!("http://{addr}"), PoolConfig::default());
        for (id, tok) in [("qw1", "empty"), ("qw2", "good")] {
            svc.pool.upsert(PoolAccount {
                id: id.into(),
                access_token: tok.into(),
                refresh_token: None,
                expires_at_ms: None,
                credits: None,
                paused: false,
                disabled: false,
                exceeded: false,
                cooldown_until_ms: 0,
                last_used_ms: 0,
                in_flight: 0,
                fail_count: 0,
            });
        }
        svc.fetch_balance("qw1", "empty").await.unwrap();
        svc.fetch_balance("qw2", "good").await.unwrap();
        assert_eq!(svc.pool.ready_count(1000), 1);

        let (st, text, acct) = svc
            .send_chat(None, "qwen3-coder", &json!({ "messages": [] }), 1000)
            .await
            .unwrap();
        assert_eq!(st, 200);
        assert_eq!(text, "qwen-ok");
        assert_eq!(acct, "qw2");
    }

    #[tokio::test]
    async fn streams_qwen_messages_sse_with_desktop_headers_and_failover() {
        use axum::http::header;
        use axum::response::IntoResponse;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/api/desktop-sessions",
                post(|headers: HeaderMap| async move {
                    let auth = headers["authorization"].to_str().unwrap_or("");
                    let tok = auth.strip_prefix("Bearer ").unwrap_or("good");
                    axum::Json(json!({
                        "session_id": "sess-mint-1",
                        "access_token": format!("maas-{tok}"),
                        "ttl_ms": 7200000
                    }))
                }),
            )
            .route(
                "/v1/messages",
                post(|headers: HeaderMap| async move {
                    assert_eq!(headers["x-mm-client-request-source"], "qwenwork_desktop");
                    assert_eq!(headers["x-qwenwork-app-mode"], "standard");
                    assert_eq!(headers["anthropic-version"], "2023-06-01");
                    let sse = if headers["authorization"] == "Bearer maas-empty" {
                        "data: {\"type\":\"error\",\"error\":{\"message\":\"balance_insufficient\"}}\n\n"
                    } else {
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_q1\",\"role\":\"assistant\",\"content\":[]}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"qwen-sse\"}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                    };
                    ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = QwenWorkService::new(format!("http://{addr}"), PoolConfig::default());
        for (id, tok) in [("qw1", "empty"), ("qw2", "good")] {
            svc.pool.upsert(PoolAccount {
                id: id.into(),
                access_token: tok.into(),
                refresh_token: None,
                expires_at_ms: None,
                credits: None,
                paused: false,
                disabled: false,
                exceeded: false,
                cooldown_until_ms: 0,
                last_used_ms: 0,
                in_flight: 0,
                fail_count: 0,
            });
        }
        let exit = Exit::Direct {};
        let sent = svc
            .send_stream_via_exit(
                &exit,
                None,
                "qwen4-max",
                true,
                &json!({ "model": "qwenwork/qwen4-max", "messages": [{ "role": "user", "content": "hi" }] }),
                &json!({}),
                Duration::from_secs(5),
                1000,
                None,
            )
            .await
            .unwrap();
        let Sent::Stream(body, _) = sent else {
            panic!("expected live stream");
        };
        let text = String::from_utf8(
            axum::body::to_bytes(body, 64 * 1024).await.unwrap().to_vec(),
        )
        .unwrap();
        assert!(text.contains("qwen-sse"));
        assert!(text.contains("[DONE]"));
    }
}
