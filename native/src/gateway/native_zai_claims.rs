//! Full Z.ai Start Plan & campaign claiming parity ported from `backend/providers/zai/claims.ts`.
//! Supports billing preview discovery, marketing touch offers, daily-only campaign filtering,
//! `x-platform` (`win32-x64`), eligible offer loop, post-grant balance refresh, and live pool sync.
use super::compatible_exit::Exit;
use super::native_exit_resolver;
use super::native_server::StandaloneState;
use super::native_zai_balance;
use super::native_zai_client;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CAMPAIGN_NAMES: &[&str] = &["ZCODE GLOBAL BUILD", "ZCODE WEEKEND BUILD"];

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn is_campaign_plan_name(name: &str) -> bool {
    let up = name.trim().to_ascii_uppercase();
    CAMPAIGN_NAMES.contains(&up.as_str())
}

fn walk_plan_ids(node: &Value, out: &mut Vec<Value>, seen: &mut HashSet<String>) {
    match node {
        Value::Array(arr) => {
            for item in arr {
                walk_plan_ids(item, out, seen);
            }
        }
        Value::Object(obj) => {
            if let Some(pid) = obj
                .get("plan_id")
                .or_else(|| obj.get("planId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| s.starts_with("zcode-"))
                && seen.insert(pid.to_owned())
            {
                let name = obj
                    .get("name")
                    .or_else(|| obj.get("show_name"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(pid);
                out.push(json!({
                    "planId": pid,
                    "name": name,
                    "source": "billing",
                }));
            }
            for v in obj.values() {
                walk_plan_ids(v, out, seen);
            }
        }
        _ => {}
    }
}

/// Fetches `GET /zcode-plan/billing/preview?app_version=...&platform=...` and extracts `zcode-*` offers.
pub(super) async fn fetch_billing_preview(
    client: &reqwest::Client,
    exit: &Exit,
    base: &str,
    headers: &reqwest::header::HeaderMap,
    ver: &str,
    platform: &str,
) -> Result<(u16, Value, Vec<Value>), (Option<i64>, bool, String)> {
    let url = format!(
        "{base}/zcode-plan/billing/preview?app_version={}&platform={}",
        super::native_relay_deploy::pct_encode(ver),
        super::native_relay_deploy::pct_encode(platform),
    );
    let req = native_exit_resolver::request_for_exit(client, exit, reqwest::Method::GET, &url)
        .map_err(|e| (None, true, e))?;
    let resp = req
        .headers(headers.clone())
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| (None, true, e.to_string()))?;
    let st = resp.status().as_u16();
    if st >= 400 {
        let route_prob = matches!(st, 403 | 405 | 408 | 429 | 500..=599);
        return Err((None, route_prob, format!("Billing preview HTTP {st}")));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|_| (None, false, "Malformed billing preview response".to_owned()))?;
    if let Some(code) = body.get("code").and_then(Value::as_i64)
        && code != 0
        && code != 200
    {
        let route_prob = matches!(code, 3012 | 405 | -1);
        return Err((
            Some(code),
            route_prob,
            format!("Billing preview failed (code={code})"),
        ));
    }
    let mut offers = Vec::new();
    let mut seen = HashSet::new();
    walk_plan_ids(&body, &mut offers, &mut seen);
    Ok((st, body, offers))
}

/// Parses claimable `zcode-*` offers from `GET /marketing/touch?seq=0`.
pub(super) async fn fetch_marketing_offers(
    client: &reqwest::Client,
    exit: &Exit,
    base: &str,
    headers: &reqwest::header::HeaderMap,
) -> Vec<Value> {
    let url = format!("{base}/marketing/touch?seq=0");
    let Ok(req) = native_exit_resolver::request_for_exit(client, exit, reqwest::Method::GET, &url)
    else {
        return Vec::new();
    };
    let Ok(resp) = req
        .headers(headers.clone())
        .timeout(Duration::from_secs(20))
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(doc) = resp.json::<Value>().await else {
        return Vec::new();
    };
    let Some(deliveries) = doc.pointer("/data/deliveries").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut offers = Vec::new();
    let mut seen = HashSet::new();
    for delivery in deliveries {
        let campaign_id = delivery
            .get("campaign_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        for slot in ["banner", "popup"] {
            let Some(content) = delivery.get(slot) else {
                continue;
            };
            let Some(buttons) = content.get("buttons").and_then(Value::as_array) else {
                continue;
            };
            for button in buttons {
                let Some(action) = button.get("action") else {
                    continue;
                };
                if action.get("type").and_then(Value::as_str) != Some("claim_zcode_plan") {
                    continue;
                }
                let pid = action
                    .pointer("/args/plan_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if pid.is_empty() || !seen.insert(pid.to_owned()) {
                    continue;
                }
                let mut name = pid;
                for k in ["background", "hero"] {
                    if content
                        .pointer(&format!("/{k}/args/zcode_plan/plan_id"))
                        .and_then(Value::as_str)
                        == Some(pid)
                        && let Some(n) = content
                            .pointer(&format!("/{k}/args/zcode_plan/name"))
                            .and_then(Value::as_str)
                    {
                        name = n;
                        break;
                    }
                }
                let mut offer = json!({
                    "planId": pid,
                    "name": name,
                    "source": "marketing",
                });
                if !campaign_id.is_empty() {
                    offer["campaignId"] = json!(campaign_id);
                }
                offers.push(offer);
            }
        }
    }
    offers
}

/// Best-effort ZCode desktop activity report (`app_launch`, `app_daily_active`).
pub(super) async fn report_app_activity(
    client: &reqwest::Client,
    exit: &Exit,
    base: &str,
    headers: &reqwest::header::HeaderMap,
    jwt: &str,
    device_mid: &str,
    ver: &str,
) {
    let claims = native_zai_client::decode_jwt_claims(jwt);
    let user_id = claims
        .get("user_id")
        .or_else(|| claims.get("sub"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let url = format!("{base}/event/report");
    let os_cat = if cfg!(windows) { "windows" } else { "linux" };
    let os_ver = if cfg!(windows) {
        "Windows 11 Pro"
    } else {
        "Linux"
    };
    for element_name in ["app_launch", "app_daily_active"] {
        let Ok(req) =
            native_exit_resolver::request_for_exit(client, exit, reqwest::Method::POST, &url)
        else {
            return;
        };
        let body = json!({
            "client_timezone": "UTC",
            "client_language": "en-US",
            "event_text": "",
            "user_id": user_id,
            "screen_resolution": "1920x1080",
            "app_version": ver,
            "device_os_category": os_cat,
            "device_os_version": os_ver,
            "device_mid": device_mid,
            "mac_id": "",
            "marketing_params": "{\"utm_source\":\"z.ai\"}",
            "event_id": uuid::Uuid::new_v4().to_string(),
            "element_name": element_name,
            "event_region": "app",
            "event_type": "view",
            "event_extra_detail": {},
        });
        let _ = req
            .headers(headers.clone())
            .timeout(Duration::from_secs(15))
            .json(&body)
            .send()
            .await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn resolve_zcode_jwt_for_claim(
    client: &reqwest::Client,
    exit: &Exit,
    base: &str,
    ver: &str,
    token: &str,
    email: &str,
    refresh_cookie: Option<&str>,
    device_mid: &str,
) -> (String, Option<Value>) {
    let lower = token.to_ascii_lowercase();
    if lower.starts_with("workos:") {
        let bal = native_zai_client::fetch_balance(client, exit, base, ver, token, device_mid)
            .await
            .ok();
        return (token.to_owned(), bal);
    }
    let claims = native_zai_client::decode_jwt_claims(token);
    let iss = claims
        .get("iss")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if iss.contains("zcode") || iss.contains("workos") {
        let bal = native_zai_client::fetch_balance(client, exit, base, ver, token, device_mid)
            .await
            .ok();
        return (token.to_owned(), bal);
    }
    if let Ok(bal) =
        native_zai_client::fetch_balance(client, exit, base, ver, token, device_mid).await
    {
        return (token.to_owned(), Some(bal));
    }
    if let Ok((minted, _, _)) = native_zai_client::exchange_chat_for_zcode_jwt(
        client,
        exit,
        base,
        ver,
        email,
        token,
        refresh_cookie,
        device_mid,
    )
    .await
    {
        let bal = native_zai_client::fetch_balance(client, exit, base, ver, &minted, device_mid)
            .await
            .ok();
        return (minted, bal);
    }
    (token.to_owned(), None)
}

fn active_and_entitled_ids(bal: Option<&Value>) -> (Vec<String>, HashSet<String>) {
    let mut active = Vec::new();
    let mut entitled = HashSet::new();
    if let Some(plans) = bal
        .and_then(|b| b.get("plans"))
        .and_then(Value::as_array)
    {
        for p in plans {
            let pid = p.get("plan_id").and_then(Value::as_str).unwrap_or("");
            if !pid.is_empty() && p.get("status").and_then(Value::as_str) == Some("active") {
                active.push(pid.to_owned());
                entitled.insert(pid.to_owned());
            }
            if let Some(ents) = p.get("entitlements").and_then(Value::as_array) {
                for e in ents {
                    if let Some(eid) = e
                        .get("plan_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| (!pid.is_empty()).then_some(pid))
                    {
                        entitled.insert(eid.to_owned());
                    }
                }
            }
        }
    }
    (active, entitled)
}

fn is_route_code(code: i64, msg: &str) -> bool {
    if matches!(code, -1 | 405 | 3012) {
        return true;
    }
    let low = msg.to_ascii_lowercase();
    low.contains("waf") || low.contains("blocked") || low.contains("rate") || low.contains("timeout")
}

/// Runs Z.ai Start Plan / campaign claim strictly through the configured `Exit`.
/// Returns full `ClaimResult` matching `backend/providers/zai/claims.ts:ClaimResult`.
pub async fn claim_account(state: &StandaloneState, val: &Value) -> Response {
    let id = val.get("id").and_then(Value::as_str).unwrap_or("");
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let Some(acct) = settings
        .get("zai")
        .and_then(|z| z.get("accounts"))
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find(|a| {
                a.get("id").and_then(Value::as_str) == Some(id)
                    || a.get("email").and_then(Value::as_str) == Some(id)
            })
        })
        .cloned()
    else {
        return super::direct::json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "That Z.ai account is not in the list" }),
        );
    };
    let account_id = acct.get("id").and_then(Value::as_str).unwrap_or(id).to_owned();
    let email = acct
        .get("email")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| acct.get("name").and_then(Value::as_str))
        .unwrap_or(&account_id)
        .to_owned();
    let token = acct
        .get("token")
        .or_else(|| acct.get("accessToken"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if token.is_empty() {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Selected Z.ai account has no token" }),
        );
    }
    let now = now_ms();
    let prov_route = settings
        .get("providers")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|p| p.get("id").and_then(Value::as_str) == Some("zai"))
        })
        .and_then(|p| p.get("routeId"))
        .and_then(Value::as_str);
    let force_direct = val
        .get("forceDirect")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let explicit_route = val
        .get("routeId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let route_pick = if let Some(r) = explicit_route {
        Some(r)
    } else if force_direct {
        Some("direct")
    } else {
        prov_route
    };
    let (route_name, exit) =
        match native_exit_resolver::resolve_exit(&settings, route_pick, &state.proxies, now) {
            Ok((rname, e)) => (rname, e),
            Err(e) => {
                return super::direct::json_response(
                    StatusCode::BAD_GATEWAY,
                    json!({
                        "accountId": account_id,
                        "email": email,
                        "ok": false,
                        "claimed": false,
                        "alreadyClaimed": false,
                        "needsCaptcha": false,
                        "routeProblem": true,
                        "plans": [],
                        "granted": [],
                        "offers": [],
                        "route": route_pick.unwrap_or(""),
                        "error": e,
                    }),
                );
            }
        };
    let ver = native_zai_client::zai_client_version(&settings);
    let base = native_zai_client::zai_base_url(&settings);
    let dry_run = val.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
    let daily_only = val.get("dailyOnly").and_then(Value::as_bool).unwrap_or(false);
    let requested_plan = val
        .get("planId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let device_mid = acct
        .get("deviceMid")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("polygate");
    let platform = native_zai_client::claim_platform();
    let refresh_cookie = acct.get("refreshCookie").and_then(Value::as_str);

    let (active_tok, initial_bal) = resolve_zcode_jwt_for_claim(
        &state.backend.client,
        &exit,
        &base,
        &ver,
        token,
        &email,
        refresh_cookie,
        device_mid,
    )
    .await;
    let headers = native_zai_client::zai_client_headers(&active_tok, device_mid, true, &ver);
    let (active_ids, entitled_ids) = active_and_entitled_ids(initial_bal.as_ref());
    let already_starter = active_ids
        .iter()
        .any(|pid| native_zai_client::is_start_plan_id(pid, false));
    report_app_activity(
        &state.backend.client,
        &exit,
        &base,
        &headers,
        &active_tok,
        device_mid,
        &ver,
    )
    .await;

    let mut offers: Vec<Value> = Vec::new();
    let mut seen_offers: HashSet<String> = HashSet::new();
    let mut preview_doc = Value::Null;
    let mut preview_status: u16 = 200;
    let mut preview_err: Option<(Option<i64>, bool, String)> = None;
    if !already_starter || dry_run {
        match fetch_billing_preview(
            &state.backend.client,
            &exit,
            &base,
            &headers,
            &ver,
            &platform,
        )
        .await
        {
            Ok((st, doc, found)) => {
                preview_status = st;
                preview_doc = doc;
                for o in found {
                    if let Some(pid) = o.get("planId").and_then(Value::as_str)
                        && seen_offers.insert(pid.to_owned())
                    {
                        offers.push(o);
                    }
                }
            }
            Err(e) => preview_err = Some(e),
        }
    }
    let marketing = fetch_marketing_offers(&state.backend.client, &exit, &base, &headers).await;
    for o in &marketing {
        if let Some(pid) = o.get("planId").and_then(Value::as_str)
            && seen_offers.insert(pid.to_owned())
        {
            offers.push(o.clone());
        }
    }
    let plans_list: Vec<String> = entitled_ids.iter().cloned().collect();
    if dry_run {
        return super::direct::json_response(
            StatusCode::OK,
            json!({
                "accountId": account_id,
                "email": email,
                "ok": already_starter || preview_err.is_none(),
                "claimed": already_starter,
                "alreadyClaimed": already_starter,
                "needsCaptcha": false,
                "routeProblem": preview_err.as_ref().is_some_and(|e| e.1),
                "dryRun": true,
                "status": preview_status,
                "plans": plans_list,
                "granted": [],
                "offers": offers,
                "marketingOffers": marketing,
                "preview": preview_doc,
                "route": route_name,
                "error": preview_err.map(|e| json!(e.2)).unwrap_or(Value::Null),
            }),
        );
    }

    let mut candidates: Vec<(String, String)> = offers
        .iter()
        .filter_map(|o| {
            let pid = o.get("planId").and_then(Value::as_str)?.to_owned();
            let name = o
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&pid)
                .to_owned();
            if daily_only && !is_campaign_plan_name(&name) {
                return None;
            }
            Some((pid, name))
        })
        .collect();
    if !requested_plan.is_empty() && !candidates.iter().any(|(p, _)| p == requested_plan) {
        candidates.insert(0, (requested_plan.to_owned(), requested_plan.to_owned()));
    }
    candidates.retain(|(pid, _)| pid == requested_plan || !entitled_ids.contains(pid));

    if candidates.is_empty() {
        let err = if already_starter {
            Value::Null
        } else if let Some((_, _, msg)) = &preview_err {
            json!(msg)
        } else {
            json!("No claimable plan in billing preview or marketing feed")
        };
        return super::direct::json_response(
            StatusCode::OK,
            json!({
                "accountId": account_id,
                "email": email,
                "ok": already_starter,
                "claimed": already_starter,
                "alreadyClaimed": already_starter,
                "needsCaptcha": false,
                "routeProblem": preview_err.as_ref().is_some_and(|e| e.1),
                "plans": plans_list,
                "granted": [],
                "offers": offers,
                "route": route_name,
                "code": preview_err.and_then(|e| e.0),
                "error": err,
            }),
        );
    }

    let claim_url = format!("{base}/zcode-plan/billing/claim");
    let captcha_param = val
        .get("captchaParam")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let captcha_region = val
        .get("captchaRegion")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let mut granted: Vec<String> = Vec::new();
    let mut already_any = false;
    let mut needs_captcha = false;
    let mut unavailable = false;
    let mut route_problem = false;
    let mut last_code: i64 = -1;
    let mut last_status: u16 = 200;
    let mut last_data = Value::Null;
    let mut last_msg = String::new();

    for (pid, _name) in &candidates {
        if needs_captcha {
            break;
        }
        let Ok(mut req) =
            native_exit_resolver::request_for_exit(&state.backend.client, &exit, reqwest::Method::POST, &claim_url)
        else {
            route_problem = true;
            last_msg = "Failed to build claim request for configured exit.".to_owned();
            break;
        };
        req = req.headers(headers.clone()).timeout(Duration::from_secs(25));
        if let Some(ticket) = captcha_param {
            req = req.header("x-aliyun-captcha-verify-param", ticket);
            if let Some(region) = captcha_region {
                req = req.header("x-aliyun-captcha-verify-region", region);
            }
        }
        match req.json(&json!({ "plan_id": pid })).send().await {
            Ok(resp) => {
                let st = resp.status().as_u16();
                let data: Value = resp.json().await.unwrap_or(json!({}));
                let code = data
                    .get("code")
                    .and_then(Value::as_i64)
                    .unwrap_or(if st < 400 { 0 } else { -1 });
                let msg = data
                    .get("msg")
                    .or_else(|| data.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                last_status = st;
                last_code = code;
                last_data = data;
                if st < 400 && code == 0 {
                    granted.push(pid.clone());
                } else if code == 1003 || msg.to_ascii_lowercase().contains("already") {
                    already_any = true;
                } else if code == 3007 {
                    needs_captcha = true;
                } else if code == 1005 {
                    unavailable = true;
                } else if is_route_code(code, &msg) {
                    route_problem = true;
                }
                last_msg = if msg.is_empty() {
                    format!("{pid}: HTTP {st} (code {code})")
                } else {
                    format!("{pid}: {code} {msg}")
                };
            }
            Err(e) => {
                route_problem = true;
                last_msg = e.to_string();
            }
        }
    }

    let ok = !granted.is_empty() || already_any || already_starter;
    let claimed = !granted.is_empty() || already_any || already_starter;
    if !granted.is_empty() || already_any {
        let fresh_bal = native_zai_client::fetch_balance(
            &state.backend.client,
            &exit,
            &base,
            &ver,
            &active_tok,
            device_mid,
        )
        .await
        .ok();
        let last_pid = granted
            .last()
            .map(String::as_str)
            .unwrap_or(requested_plan);
        native_zai_balance::persist_claim_result(
            &state.backend.state_dir,
            &account_id,
            &active_tok,
            token,
            last_pid,
            fresh_bal.as_ref(),
            now,
            Some(&state.providers.zai.pool),
        );
    }
    let error = if ok {
        Value::Null
    } else if needs_captcha {
        json!("The claim endpoint asked for an Aliyun captcha ticket (3007).")
    } else if unavailable {
        json!("Server answered 1005 (quota/limit reached) for the requested plan.")
    } else {
        json!(last_msg)
    };
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "accountId": account_id,
            "email": email,
            "ok": ok,
            "claimed": claimed,
            "alreadyClaimed": already_any || (already_starter && granted.is_empty()),
            "needsCaptcha": needs_captcha,
            "unavailable": unavailable,
            "routeProblem": route_problem,
            "plans": plans_list,
            "granted": granted,
            "offers": offers,
            "route": route_name,
            "code": last_code,
            "status": last_status,
            "result": last_data,
            "error": error,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn parses_billing_preview_marketing_and_reports_activity() {
        use axum::{
            Json, Router,
            routing::{get, post},
        };
        use std::sync::{Arc, Mutex};
        use tokio::net::TcpListener;

        let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let ev = events.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        let app = Router::new()
            .route(
                "/event/report",
                post(move |Json(body): Json<Value>| {
                    let ev = ev.clone();
                    async move {
                        if let Some(name) = body.get("element_name").and_then(Value::as_str) {
                            ev.lock().unwrap().push(name.to_owned());
                        }
                        Json(json!({ "code": 0 }))
                    }
                }),
            )
            .route(
                "/zcode-plan/billing/preview",
                get(|| async {
                    Json(json!({
                        "code": 0,
                        "data": {
                            "available": [
                                { "plan_id": "zcode-v3-start-plan-free", "show_name": "ZCode Start Plan" }
                            ]
                        }
                    }))
                }),
            )
            .route(
                "/marketing/touch",
                get(|| async {
                    Json(json!({
                        "code": 0,
                        "data": {
                            "deliveries": [
                                {
                                    "campaign_id": "camp-1",
                                    "banner": {
                                        "hero": { "args": { "zcode_plan": { "plan_id": "zcode-start", "name": "Start Plan" } } },
                                        "buttons": [
                                            { "action": { "type": "claim_zcode_plan", "args": { "plan_id": "zcode-start" } } },
                                            { "action": { "type": "open_url", "args": { "url": "https://example.test" } } }
                                        ]
                                    },
                                    "popup": {
                                        "buttons": [
                                            { "action": { "type": "claim_zcode_plan", "args": { "plan_id": "zcode-start" } } },
                                            { "action": { "type": "claim_zcode_plan", "args": { "plan_id": "zcode-weekend" } } }
                                        ]
                                    }
                                }
                            ]
                        }
                    }))
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let exit = Exit::Direct {};
        let headers = reqwest::header::HeaderMap::new();

        report_app_activity(&client, &exit, &base, &headers, "", "mid-1", "1.0.0").await;
        assert_eq!(
            *events.lock().unwrap(),
            vec!["app_launch", "app_daily_active"]
        );

        let (_, _, preview_offers) =
            fetch_billing_preview(&client, &exit, &base, &headers, "4.2.0", "win32-x64")
                .await
                .unwrap();
        assert_eq!(preview_offers.len(), 1);
        assert_eq!(preview_offers[0]["planId"], "zcode-v3-start-plan-free");
        assert_eq!(preview_offers[0]["name"], "ZCode Start Plan");

        let offers = fetch_marketing_offers(&client, &exit, &base, &headers).await;
        assert_eq!(offers.len(), 2);
        assert_eq!(offers[0]["planId"], "zcode-start");
        assert_eq!(offers[0]["campaignId"], "camp-1");
        assert_eq!(offers[1]["planId"], "zcode-weekend");
        assert!(is_campaign_plan_name("ZCode Global Build"));
        assert!(!is_campaign_plan_name("Start Plan"));
    }
}
