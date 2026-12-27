//! Action-dispatched `POST /admin/{qwenwork,workbuddy}/accounts` handlers,
//! default Freebuff settings hydration, and full `GET /admin/qwenwork/signup` snapshot.
//! Keeps each provider's shard strictly isolated in `settings[kind]` and masks secrets.
#![allow(dead_code)]
use super::account_store;
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

fn err_json(status: StatusCode, msg: &str) -> Response {
    super::direct::json_response(status, json!({ "error": msg }))
}

fn mask_secret(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        "••••".into()
    } else {
        let head: String = chars[..4].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{head}…{tail}")
    }
}

/// Returns the full UI-expected `settings` object for `GET /admin/freebuff`,
/// ensuring `workspace` and `deviceWorker` sub-objects always exist and secrets stay masked.
pub fn public_freebuff_settings(settings: &Value) -> Value {
    let f = settings
        .get("freebuff")
        .and_then(|p| p.get("settings"))
        .or_else(|| settings.get("freebuff"));
    let str_or = |obj: Option<&Value>, key: &str, def: &str| -> String {
        obj.and_then(|o| o.get(key))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(def)
            .to_owned()
    };
    let bool_or = |obj: Option<&Value>, key: &str, def: bool| -> bool {
        obj.and_then(|o| o.get(key))
            .and_then(Value::as_bool)
            .unwrap_or(def)
    };
    let ws = f.and_then(|o| o.get("workspace")).filter(|v| v.is_object());
    let dw = f
        .and_then(|o| o.get("deviceWorker"))
        .filter(|v| v.is_object());
    let ws_cookie = ws
        .and_then(|o| o.get("cookie"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let dw_bearer = dw
        .and_then(|o| o.get("bearerToken"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let fallback_chain = f
        .and_then(|o| o.get("fallbackChain"))
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .cloned()
        .unwrap_or_default();
    let safety = if str_or(dw, "safetyMode", "read_only") == "full_tools" {
        "full_tools"
    } else {
        "read_only"
    };
    json!({
        "transportMode": str_or(f, "transportMode", "auto"),
        "baseUrl": str_or(f, "baseUrl", "https://www.codebuff.com"),
        "webHost": str_or(f, "webHost", "https://freebuff.com"),
        "fallbackChain": fallback_chain,
        "keepalive": bool_or(f, "keepalive", false),
        "threadCleanupIntervalSec": f.and_then(|o| o.get("threadCleanupIntervalSec")).and_then(Value::as_u64).unwrap_or(0),
        "requestTimeoutMs": f.and_then(|o| o.get("requestTimeoutMs")).and_then(Value::as_u64).unwrap_or(120_000),
        "catalogEnabled": bool_or(f, "catalogEnabled", true),
        "deviceSigningEnabled": bool_or(f, "deviceSigningEnabled", true),
        "compressRequests": bool_or(f, "compressRequests", true),
        "multiSession": bool_or(f, "multiSession", true),
        "cliVersion": str_or(f, "cliVersion", "0.2.39"),
        "installId": str_or(f, "installId", ""),
        "workspace": {
            "enabled": bool_or(ws, "enabled", false),
            "workspaceId": str_or(ws, "workspaceId", ""),
            "projectId": str_or(ws, "projectId", ""),
            "deviceSessionId": str_or(ws, "deviceSessionId", ""),
            "bindingId": str_or(ws, "bindingId", ""),
            "instanceId": str_or(ws, "instanceId", ""),
            "model": str_or(ws, "model", "deepseek/deepseek-v4-flash"),
            "effort": str_or(ws, "effort", "high"),
            "cookieAccountId": str_or(ws, "cookieAccountId", ""),
            "hasCookie": !ws_cookie.trim().is_empty(),
            "cookieHint": mask_secret(ws_cookie),
            "pendingPath": str_or(ws, "pendingPath", ""),
        },
        "deviceWorker": {
            "enabled": bool_or(dw, "enabled", false),
            "cwd": str_or(dw, "cwd", ""),
            "deviceId": str_or(dw, "deviceId", ""),
            "bindingId": str_or(dw, "bindingId", ""),
            "projectId": str_or(dw, "projectId", ""),
            "projectName": str_or(dw, "projectName", "Freebuff"),
            "bearerAccountId": str_or(dw, "bearerAccountId", ""),
            "hasBearerToken": !dw_bearer.trim().is_empty(),
            "bearerHint": mask_secret(dw_bearer),
            "apiBase": str_or(dw, "apiBase", "https://www.codebuff.com"),
            "safetyMode": safety,
            "installId": str_or(dw, "installId", ""),
        },
    })
}

/// Full UI-expected snapshot for `GET /admin/qwenwork/signup`.
pub fn public_qwen_signup_snapshot(settings: &Value) -> Value {
    let qw = settings.get("qwenwork");
    let mail = qw.and_then(|q| q.get("mail"));
    let mail_provider = mail
        .and_then(|m| m.get("mailProvider"))
        .or_else(|| qw.and_then(|q| q.get("mailProvider")))
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "cloudflare" | "temptf" | "tempmail_lol"))
        .unwrap_or("cloudflare");
    let blocked: Vec<String> = mail
        .and_then(|m| m.get("blockedDomains"))
        .or_else(|| qw.and_then(|q| q.get("blockedDomains")))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let usable_domains: Vec<String> = mail
        .and_then(|m| m.get("domains"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|d| d.get("enabled").and_then(Value::as_bool).unwrap_or(true))
                .filter_map(|d| {
                    d.get("domain")
                        .and_then(Value::as_str)
                        .or_else(|| d.as_str())
                })
                .filter(|s| !s.is_empty() && !blocked.contains(&s.to_ascii_lowercase()))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let cf_ready = !usable_domains.is_empty()
        && mail
            .and_then(|m| m.get("inboxUrl"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
    let lol = mail
        .and_then(|m| m.get("tempmailLol"))
        .or_else(|| qw.and_then(|q| q.get("tempmailLol")));
    let lol_key = lol
        .and_then(|t| t.get("apiKey"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let lol_domain = lol
        .and_then(|t| t.get("domain"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let lol_community = lol
        .and_then(|t| t.get("community"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tf_providers = mail
        .and_then(|m| m.get("temptf"))
        .or_else(|| qw.and_then(|q| q.get("temptf")))
        .and_then(|t| t.get("providers"))
        .filter(|v| v.is_array())
        .cloned()
        .unwrap_or_else(|| json!(["outlook", "hotmail", "gmail"]));
    let mail_ready = match mail_provider {
        "temptf" => true,
        "tempmail_lol" => lol_key,
        _ => cf_ready,
    };
    let routes: Vec<Value> = settings
        .get("routes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|r| r.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                .filter(|r| r.get("kind").and_then(Value::as_str) != Some("direct"))
                .map(|r| {
                    json!({
                        "id": r.get("id").and_then(Value::as_str).unwrap_or(""),
                        "name": r.get("name").and_then(Value::as_str).unwrap_or("Route"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let ag = qw.and_then(|q| q.get("autogen")).filter(|v| v.is_object());
    let default_cfg = json!({
        "mode": ag.and_then(|o| o.get("mode")).and_then(Value::as_str).unwrap_or("goal"),
        "target": ag.and_then(|o| o.get("target")).and_then(Value::as_u64).unwrap_or(5),
        "attemptLimit": ag.and_then(|o| o.get("attemptLimit")).and_then(Value::as_u64).unwrap_or(20),
        "concurrency": ag.and_then(|o| o.get("concurrency")).and_then(Value::as_u64).unwrap_or(2),
        "cooldownSeconds": ag.and_then(|o| o.get("cooldownSeconds")).and_then(Value::as_u64).unwrap_or(15),
        "sources": ag.and_then(|o| o.get("sources")).filter(|v| v.is_array()).cloned()
            .unwrap_or_else(|| json!(["psiphon", "surfshark", "routes", "direct"])),
        "vpnMode": ag.and_then(|o| o.get("vpnMode")).and_then(Value::as_str).unwrap_or("spread"),
        "vpnPick": ag.and_then(|o| o.get("vpnPick")).and_then(Value::as_str).unwrap_or(""),
        "pinnedProxy": ag.and_then(|o| o.get("pinnedProxy")).and_then(Value::as_str).unwrap_or(""),
        "mailProvider": ag.and_then(|o| o.get("mailProvider")).cloned().unwrap_or(Value::Null),
        "domain": ag.and_then(|o| o.get("domain")).and_then(Value::as_str).unwrap_or(""),
        "timeoutMinutes": ag.and_then(|o| o.get("timeoutMinutes")).and_then(Value::as_u64).unwrap_or(10),
        "failureLimit": ag.and_then(|o| o.get("failureLimit")).and_then(Value::as_u64).unwrap_or(5),
    });
    json!({
        "job": Value::Null,
        "workers": [],
        "mailProvider": mail_provider,
        "cloudflareReady": cf_ready,
        "temptf": { "providers": tf_providers },
        "tempmailLolReady": lol_key,
        "tempmailLol": { "apiKeySet": lol_key, "domain": lol_domain, "community": lol_community },
        "mailReady": mail_ready,
        "usableDomains": usable_domains,
        "exitSummary": {
            "psiphon": [],
            "surfshark": [],
            "routes": routes,
            "poolCount": 0,
            "warpReady": false,
        },
        "autogen": {
            "status": "idle",
            "reason": "",
            "runId": "",
            "config": default_cfg,
            "counts": {
                "attempts": 0,
                "completedAttempts": 0,
                "succeeded": 0,
                "failed": 0,
                "consecutiveFailures": 0,
            },
            "active": 0,
            "events": [],
            "startedAt": 0,
            "finishedAt": 0,
        },
    })
}

fn qwen_options(settings: &Value) -> Value {
    let opts = settings
        .get("qwenwork")
        .and_then(|q| q.get("options"))
        .filter(|v| v.is_object());
    let u = |k: &str, d: u64| {
        opts.and_then(|o| o.get(k))
            .and_then(Value::as_u64)
            .unwrap_or(d)
    };
    json!({
        "paceMs": u("paceMs", 500),
        "rateSeconds": u("rateSeconds", 30),
        "balanceMinutes": u("balanceMinutes", 10),
        "refreshMinutes": u("refreshMinutes", 15),
        "loginMinutes": u("loginMinutes", 5),
        "effort": opts.and_then(|o| o.get("effort")).and_then(Value::as_str).unwrap_or("auto"),
        "fallback": opts.and_then(|o| o.get("fallback")).and_then(Value::as_bool).unwrap_or(true),
    })
}

fn account_row(a: &Value, provider: &str, selected_id: &str) -> Value {
    let uid = a
        .get("uid")
        .or_else(|| a.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let name = a
        .get("name")
        .or_else(|| a.get("email"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(uid);
    let region = if provider == "qwenwork" {
        a.get("plan").and_then(Value::as_str).unwrap_or("—")
    } else if a.get("site").and_then(Value::as_str) == Some("cn") {
        "CN"
    } else {
        "Global"
    };
    let problems = a
        .get("problems")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let has_session = a
        .get("session")
        .and_then(Value::as_object)
        .is_some_and(|s| s.contains_key("access") && s.contains_key("id"));
    let issues = problems.len();
    json!({
        "uid": uid,
        "name": name,
        "group": a.get("group").and_then(Value::as_str).unwrap_or(""),
        "remark": a.get("remark").and_then(Value::as_str).unwrap_or(""),
        "region": region,
        "paused": a.get("paused").and_then(Value::as_bool).unwrap_or(false),
        "disabled": a.get("disabled").and_then(Value::as_bool).unwrap_or(false),
        "active": 0,
        "credits": a.get("credits").cloned().unwrap_or(Value::Null),
        "total": a.get("total").cloned().unwrap_or(Value::Null),
        "cooldown": a.get("cooldown").cloned().unwrap_or(Value::Null),
        "expires": a.get("expires").cloned().unwrap_or(Value::Null),
        "hasSession": has_session,
        "problems": problems.into_iter().take(5).collect::<Vec<_>>(),
        "selected": !selected_id.is_empty() && uid == selected_id,
        "exceeded": a.get("exceeded").and_then(Value::as_bool).unwrap_or(false),
        "checked": a.get("checked").cloned().unwrap_or(Value::Null),
        "issues": issues,
    })
}

fn save_and_sync(state: &StandaloneState, provider: &str, settings: Value) -> Result<(), Response> {
    let pool = if provider == "qwenwork" {
        &state.providers.qwenwork.pool
    } else {
        &state.providers.workbuddy.pool
    };
    account_store::sync_into_pool(&settings, provider, pool);
    crate::storage::save_settings(&state.backend.state_dir, settings)
        .map_err(|_| err_json(StatusCode::INTERNAL_SERVER_ERROR, "save_failed"))
}

pub fn handle_accounts_action(state: &StandaloneState, provider: &str, val: &Value) -> Response {
    let action = val.get("action").and_then(Value::as_str).unwrap_or("list");
    let mut settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let default_strategy = if provider == "qwenwork" {
        "failover"
    } else {
        "weighted"
    };
    let strategy = settings
        .get(provider)
        .and_then(|p| p.get("strategy"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_strategy)
        .to_owned();
    let selected = settings
        .get(provider)
        .and_then(|p| p.get("selected"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    match action {
        "list" => {
            let accounts: Vec<Value> = settings
                .get(provider)
                .and_then(|p| p.get("accounts"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|a| account_row(a, provider, &selected))
                        .collect()
                })
                .unwrap_or_default();
            ok_json(json!({
                "strategy": strategy,
                "selected": selected,
                "accounts": accounts,
            }))
        }
        "settings" if provider == "qwenwork" => ok_json(qwen_options(&settings)),
        "saveSettings" if provider == "qwenwork" => {
            let Some(opts) = val.get("options").and_then(Value::as_object) else {
                return err_json(StatusCode::BAD_REQUEST, "Invalid QwenWork settings.");
            };
            let next = json!({
                "paceMs": opts.get("paceMs").and_then(Value::as_u64).unwrap_or(500).clamp(100, 10_000),
                "rateSeconds": opts.get("rateSeconds").and_then(Value::as_u64).unwrap_or(30).clamp(5, 3600),
                "balanceMinutes": opts.get("balanceMinutes").and_then(Value::as_u64).unwrap_or(10).clamp(1, 60),
                "refreshMinutes": opts.get("refreshMinutes").and_then(Value::as_u64).unwrap_or(15).clamp(0, 1440),
                "loginMinutes": opts.get("loginMinutes").and_then(Value::as_u64).unwrap_or(5).clamp(1, 30),
                "effort": opts.get("effort").and_then(Value::as_str).filter(|s| matches!(*s, "auto"|"low"|"medium"|"high"|"none")).unwrap_or("auto"),
                "fallback": opts.get("fallback").and_then(Value::as_bool).unwrap_or(true),
            });
            if let Some(root) = settings.as_object_mut() {
                let sec = root.entry(provider).or_insert_with(|| json!({}));
                if let Some(obj) = sec.as_object_mut() {
                    obj.insert("options".into(), next.clone());
                }
            }
            if let Err(r) = save_and_sync(state, provider, settings) {
                return r;
            }
            ok_json(next)
        }
        "schedule" => ok_json(json!({ "strategy": strategy })),
        "saveSchedule" => {
            let next = val.get("strategy").and_then(Value::as_str).unwrap_or("");
            let prev = val.get("previous").and_then(Value::as_str).unwrap_or("");
            let valid = if provider == "qwenwork" {
                matches!(next, "failover" | "round_robin")
            } else {
                matches!(next, "weighted" | "round_robin" | "sequential")
            };
            if !valid {
                return err_json(StatusCode::BAD_REQUEST, "Invalid scheduling strategy.");
            }
            if prev != strategy {
                return err_json(
                    StatusCode::CONFLICT,
                    "Scheduling changed. Reopen scheduling.",
                );
            }
            if let Some(root) = settings.as_object_mut() {
                let sec = root.entry(provider).or_insert_with(|| json!({}));
                if let Some(obj) = sec.as_object_mut() {
                    obj.insert("strategy".into(), json!(next));
                }
            }
            if let Err(r) = save_and_sync(state, provider, settings) {
                return r;
            }
            ok_json(json!({ "strategy": next }))
        }
        "cancel" => ok_json(json!({ "ok": true })),
        "poll" => ok_json(json!({ "done": false })),
        "login" => err_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "Browser OAuth sign-in requires the online sign-in helper.",
        ),
        "history" => {
            let uid = val.get("uid").and_then(Value::as_str).unwrap_or("");
            let entries = settings
                .get(provider)
                .and_then(|p| p.get("accounts"))
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find(|a| {
                        a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str) == Some(uid)
                    })
                })
                .and_then(|a| a.get("history"))
                .cloned()
                .unwrap_or_else(|| json!([]));
            ok_json(json!({ "entries": entries }))
        }
        "details" => {
            let uid = val.get("uid").and_then(Value::as_str).unwrap_or("");
            let acct = settings
                .get(provider)
                .and_then(|p| p.get("accounts"))
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find(|a| {
                        a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str) == Some(uid)
                    })
                });
            ok_json(json!({
                "usage": { "requests": 0, "errors": 0, "input": 0, "output": 0, "ms": 0 },
                "problems": acct.and_then(|a| a.get("problems")).cloned().unwrap_or_else(|| json!([])),
                "history": acct.and_then(|a| a.get("history")).cloned().unwrap_or_else(|| json!([])),
                "plan": acct.and_then(|a| a.get("subscription")).cloned().unwrap_or_else(|| json!({})),
                "balance": acct.and_then(|a| a.get("balance")).cloned().unwrap_or_else(|| json!({})),
                "expires": acct.and_then(|a| a.get("expires")).and_then(Value::as_u64).unwrap_or(0),
                "sessionExpires": acct.and_then(|a| a.get("session")).and_then(|s| s.get("expires")).cloned().unwrap_or(Value::Null),
                "checked": acct.and_then(|a| a.get("checked")).cloned().unwrap_or(Value::Null),
                "balanceChecked": acct.and_then(|a| a.get("balanceChecked")).cloned().unwrap_or(Value::Null),
                "accountModels": acct.and_then(|a| a.get("formats")).and_then(Value::as_object).map_or(0, |m| m.len()),
            }))
        }
        "exportAll" => {
            if provider == "workbuddy" {
                return err_json(StatusCode::BAD_REQUEST, "Unsupported account action.");
            }
            let accounts: Vec<Value> = settings
                .get(provider)
                .and_then(|p| p.get("accounts"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|a| {
                            let mut obj = json!({
                                "user_id": a.get("uid").or_else(|| a.get("id")).cloned().unwrap_or(json!("")),
                                "user_name": a.get("name").cloned().unwrap_or(json!("")),
                                "email": a.get("email").cloned().unwrap_or(json!("")),
                                "account_token": a.get("token").cloned().unwrap_or(json!("")),
                                "refresh_token": a.get("refresh").or_else(|| a.get("refreshToken")).cloned().unwrap_or(json!("")),
                                "expires_at": a.get("expires").or_else(|| a.get("expiresAt")).cloned().unwrap_or(json!(0)),
                                "group": a.get("group").cloned().unwrap_or(json!("")),
                                "disabled": a.get("disabled").cloned().unwrap_or(json!(false)),
                            });
                            if let Some(sess) = a.get("session")
                                && let Some(m) = obj.as_object_mut()
                            {
                                m.insert("session".into(), sess.clone());
                            }
                            obj
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut resp = ok_json(json!({
                "format": format!("polygate-{provider}-accounts"),
                "version": 1,
                "accounts": accounts,
            }));
            resp.headers_mut().insert(
                axum::http::header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("no-store, private"),
            );
            resp
        }
        "group" | "remark" | "pause" | "resume" | "remove" | "activate" | "invalidate" => {
            let uid = val.get("uid").and_then(Value::as_str).unwrap_or("");
            let value = val.get("value").and_then(Value::as_str).unwrap_or("");
            let mut found = false;
            if let Some(root) = settings.as_object_mut() {
                let sec = root.entry(provider).or_insert_with(|| json!({}));
                if let Some(arr) = sec.get_mut("accounts").and_then(Value::as_array_mut) {
                    if action == "remove" {
                        let before = arr.len();
                        arr.retain(|a| {
                            a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str)
                                != Some(uid)
                        });
                        found = arr.len() < before;
                    } else if let Some(a) = arr.iter_mut().find(|a| {
                        a.get("uid").or_else(|| a.get("id")).and_then(Value::as_str) == Some(uid)
                    }) {
                        found = true;
                        if let Some(obj) = a.as_object_mut() {
                            match action {
                                "group" => {
                                    obj.insert("group".into(), json!(value.trim()));
                                }
                                "remark" => {
                                    obj.insert("remark".into(), json!(value.trim()));
                                }
                                "pause" => {
                                    obj.insert("paused".into(), json!(true));
                                }
                                "resume" => {
                                    obj.insert("paused".into(), json!(false));
                                }
                                "invalidate" => {
                                    obj.remove("session");
                                }
                                _ => {}
                            }
                        }
                    }
                }
                if found
                    && action == "activate"
                    && let Some(obj) = sec.as_object_mut()
                {
                    obj.insert("selected".into(), json!(uid));
                }
                if found
                    && action == "remove"
                    && selected == uid
                    && let Some(obj) = sec.as_object_mut()
                {
                    obj.remove("selected");
                }
            }
            if !found {
                return err_json(StatusCode::BAD_REQUEST, "Account not found.");
            }
            if let Err(r) = save_and_sync(state, provider, settings) {
                return r;
            }
            ok_json(json!({ "ok": true }))
        }
        "purgeUnusable" => {
            let reviewed: Option<std::collections::HashSet<String>> = val
                .get("reviewed")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                });
            let mut removed = 0usize;
            let mut unknown_state_kept = 0usize;
            if let Some(sec) = settings.get_mut(provider).and_then(Value::as_object_mut)
                && let Some(arr) = sec.get_mut("accounts").and_then(Value::as_array_mut)
            {
                let before = arr.len();
                arr.retain(|a| {
                    let uid = a
                        .get("uid")
                        .or_else(|| a.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Some(ref set) = reviewed
                        && !set.contains(uid)
                    {
                        return true;
                    }
                    let disabled = a.get("disabled").and_then(Value::as_bool).unwrap_or(false);
                    let exceeded = a.get("exceeded").and_then(Value::as_bool).unwrap_or(false);
                    let zero = a
                        .get("credits")
                        .and_then(Value::as_f64)
                        .is_some_and(|c| c <= 0.0);
                    !(disabled || exceeded || zero)
                });
                removed = before - arr.len();
                unknown_state_kept = arr
                    .iter()
                    .filter(|a| {
                        let disabled = a.get("disabled").and_then(Value::as_bool).unwrap_or(false);
                        let exceeded = a.get("exceeded").and_then(Value::as_bool).unwrap_or(false);
                        let has_credits = a.get("credits").and_then(Value::as_f64).is_some();
                        !disabled && !exceeded && !has_credits
                    })
                    .count();
                if removed > 0 {
                    let keep: std::collections::HashSet<String> = arr
                        .iter()
                        .filter_map(|a| {
                            a.get("uid")
                                .or_else(|| a.get("id"))
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        })
                        .collect();
                    for key in ["selected", "next"] {
                        if sec
                            .get(key)
                            .and_then(Value::as_str)
                            .is_some_and(|u| !keep.contains(u))
                        {
                            sec.remove(key);
                        }
                    }
                }
            }
            if removed > 0
                && let Err(r) = save_and_sync(state, provider, settings)
            {
                return r;
            }
            ok_json(json!({ "removed": removed, "unknownStateKept": unknown_state_kept }))
        }
        "next" => {
            let list = settings
                .get(provider)
                .and_then(|p| p.get("accounts"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let now = now_ms() as i64;
            let next_uid = list.iter().find_map(|a| {
                let uid = a
                    .get("uid")
                    .or_else(|| a.get("id"))
                    .and_then(Value::as_str)?;
                let credits_ok = a
                    .get("credits")
                    .and_then(Value::as_f64)
                    .is_none_or(|c| c > 0.0);
                let ok = uid != selected
                    && credits_ok
                    && !a.get("paused").and_then(Value::as_bool).unwrap_or(false)
                    && !a.get("disabled").and_then(Value::as_bool).unwrap_or(false)
                    && !a.get("exceeded").and_then(Value::as_bool).unwrap_or(false)
                    && a.get("cooldown").and_then(Value::as_i64).unwrap_or(0) <= now;
                ok.then(|| uid.to_owned())
            });
            let Some(uid) = next_uid else {
                return err_json(StatusCode::CONFLICT, "No other eligible account.");
            };
            if let Some(obj) = settings.get_mut(provider).and_then(Value::as_object_mut) {
                obj.insert("selected".into(), json!(uid));
                obj.insert("next".into(), json!(uid));
            }
            if let Err(r) = save_and_sync(state, provider, settings) {
                return r;
            }
            ok_json(json!({ "ok": true }))
        }
        "refreshAll" => ok_json(json!({ "refreshed": 0, "failed": 0, "total": 0 })),
        "balance" => ok_json(json!({ "ok": true })),
        "checkBalance" => ok_json(json!({ "balance": {} })),
        "import" => err_json(
            StatusCode::BAD_REQUEST,
            "Use provider account import endpoint to add credentials.",
        ),
        _ => err_json(StatusCode::BAD_REQUEST, "Unsupported account action."),
    }
}

/// Handles `POST /admin/qwenwork/signup` actions cleanly without fabricating browser runs.
pub fn handle_qwen_signup_post(state: &StandaloneState, val: &Value) -> Response {
    let action = val.get("action").and_then(Value::as_str).unwrap_or("start");
    match action {
        "autogen-config" => {
            let mut settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            if let Some(cfg) = val.get("config").filter(|v| v.is_object())
                && let Some(root) = settings.as_object_mut()
            {
                let qw = root.entry("qwenwork").or_insert_with(|| json!({}));
                if let Some(qw_obj) = qw.as_object_mut() {
                    qw_obj.insert("autogen".into(), cfg.clone());
                }
                if crate::storage::save_settings(&state.backend.state_dir, settings.clone())
                    .is_err()
                {
                    return err_json(StatusCode::INTERNAL_SERVER_ERROR, "save_failed");
                }
            }
            ok_json(public_qwen_signup_snapshot(&settings))
        }
        "cancel" | "remove" | "clear" | "autogen-pause" | "autogen-resume" | "autogen-stop" => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            ok_json(public_qwen_signup_snapshot(&settings))
        }
        "start" | "autogen-start" => err_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "Automated Chromium signup requires an installed Chromium browser.",
        ),
        _ => err_json(StatusCode::BAD_REQUEST, "Unsupported signup action."),
    }
}
