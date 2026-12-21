//! Native Z.ai ZCode desktop credential importer and Doctor environment repair check.
//! Never touches personal profiles unless explicitly requested at runtime; tests use tempdirs.
use super::account_store;
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::path::PathBuf;

pub fn public_generator_settings(settings: &Value) -> Value {
    let g = settings
        .get("zai")
        .and_then(|z| z.get("generator"))
        .and_then(Value::as_object);
    let opts = g.and_then(|m| m.get("options")).and_then(Value::as_object);
    let judge = g.and_then(|m| m.get("aiJudge")).and_then(Value::as_object);
    let api_key_set = judge
        .and_then(|j| j.get("apiKey"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    let default_captcha = if cfg!(target_os = "linux") {
        "ai"
    } else {
        "manual"
    };
    let ip_sources = opts
        .and_then(|o| o.get("ipSources"))
        .filter(|v| v.as_array().is_some_and(|a| !a.is_empty()))
        .cloned()
        .unwrap_or_else(|| json!(["direct"]));
    json!({
        "zcodeautoDir": g.and_then(|m| m.get("zcodeautoDir")).and_then(Value::as_str).unwrap_or(""),
        "pythonExe": g.and_then(|m| m.get("pythonExe")).and_then(Value::as_str).unwrap_or(""),
        "options": {
            "browsers": opts.and_then(|o| o.get("browsers")).and_then(Value::as_u64).unwrap_or(1),
            "captcha": opts.and_then(|o| o.get("captcha")).and_then(Value::as_str).unwrap_or(default_captcha),
            "aiJudge": opts.and_then(|o| o.get("aiJudge")).and_then(Value::as_str).unwrap_or("auto"),
            "ipSources": ip_sources,
            "vpnMode": opts.and_then(|o| o.get("vpnMode")).and_then(Value::as_str).unwrap_or("spread"),
            "vpnPick": opts.and_then(|o| o.get("vpnPick")).and_then(Value::as_str).unwrap_or(""),
            "proxyTypes": opts.and_then(|o| o.get("proxyTypes")).and_then(Value::as_str).unwrap_or("socks"),
            "countryFilter": opts.and_then(|o| o.get("countryFilter")).and_then(Value::as_str).unwrap_or(""),
            "pinnedProxy": opts.and_then(|o| o.get("pinnedProxy")).and_then(Value::as_str).unwrap_or(""),
            "browserDisplay": opts.and_then(|o| o.get("browserDisplay")).and_then(Value::as_str).unwrap_or("auto"),
            "retries": opts.and_then(|o| o.get("retries")).and_then(Value::as_u64).unwrap_or(5),
            "claimStart": opts.and_then(|o| o.get("claimStart")).and_then(Value::as_bool).unwrap_or(false),
        },
        "aiJudge": {
            "url": judge.and_then(|j| j.get("url")).and_then(Value::as_str).unwrap_or(""),
            "model": judge.and_then(|j| j.get("model")).and_then(Value::as_str).unwrap_or("GLM-5.3-Flash"),
            "apiKey": if api_key_set { "••••••••" } else { "" },
            "apiKeySet": api_key_set,
        }
    })
}

pub fn public_autogen_config(settings: &Value) -> Value {
    let raw = settings
        .get("zai")
        .and_then(|z| z.get("autogen"))
        .and_then(Value::as_object);
    let ip_source = raw
        .and_then(|m| m.get("ipSource"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("direct");
    let ip_sources = raw
        .and_then(|m| m.get("ipSources"))
        .filter(|v| v.as_array().is_some_and(|a| !a.is_empty()))
        .cloned()
        .unwrap_or_else(|| json!([ip_source]));
    json!({
        "mode": raw.and_then(|m| m.get("mode")).and_then(Value::as_str).unwrap_or("goal"),
        "target": raw.and_then(|m| m.get("target")).and_then(Value::as_u64).unwrap_or(5),
        "attemptLimit": raw.and_then(|m| m.get("attemptLimit")).and_then(Value::as_u64).unwrap_or(20),
        "concurrency": raw.and_then(|m| m.get("concurrency")).and_then(Value::as_u64).unwrap_or(1),
        "cooldownSeconds": raw.and_then(|m| m.get("cooldownSeconds")).and_then(Value::as_u64).unwrap_or(15),
        "ipSource": ip_source,
        "ipSources": ip_sources,
        "ipMode": raw.and_then(|m| m.get("ipMode")).and_then(Value::as_str).unwrap_or("spread"),
        "ipPick": raw.and_then(|m| m.get("ipPick")).and_then(Value::as_str).unwrap_or(""),
        "captcha": raw.and_then(|m| m.get("captcha")).and_then(Value::as_str).unwrap_or("auto"),
        "timeoutSeconds": raw.and_then(|m| m.get("timeoutSeconds")).and_then(Value::as_u64).unwrap_or(240),
        "failureLimit": raw.and_then(|m| m.get("failureLimit")).and_then(Value::as_u64).unwrap_or(5),
        "browserDisplay": raw.and_then(|m| m.get("browserDisplay")).and_then(Value::as_str).unwrap_or("background"),
    })
}

pub fn public_autogen_snapshot(settings: &Value) -> Value {
    json!({
        "status": "idle",
        "reason": "",
        "runId": "",
        "config": public_autogen_config(settings),
        "counts": {
            "attempts": 0,
            "completedAttempts": 0,
            "qualified": 0,
            "failed": 0,
            "duplicates": 0,
            "noPlan": 0,
            "consecutiveFailures": 0,
        },
        "categories": {},
        "active": 0,
        "events": [],
        "startedAt": 0,
        "finishedAt": 0,
    })
}

pub fn public_generator_snapshot(state: &StandaloneState, settings: &Value) -> Value {
    let mail = settings
        .get("zai")
        .and_then(|z| z.get("mail"))
        .and_then(Value::as_object);
    let blocked: Vec<String> = mail
        .and_then(|m| m.get("blockedDomains"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let mut usable_domains: Vec<String> = Vec::new();
    if let Some(arr) = mail
        .and_then(|m| m.get("domains"))
        .and_then(Value::as_array)
    {
        for item in arr {
            let dom = item
                .as_str()
                .or_else(|| item.get("domain").and_then(Value::as_str))
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let enabled = item.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            if enabled
                && !dom.is_empty()
                && !blocked.contains(&dom)
                && !usable_domains.contains(&dom)
            {
                usable_domains.push(dom);
            }
        }
    }
    let has_inbox = mail
        .and_then(|m| m.get("inboxUrl"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let mail_ready = has_inbox && !usable_domains.is_empty();
    let platform = if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    json!({
        "settings": public_generator_settings(settings),
        "workers": state.zai_generator.list_workers(),
        "running": state.zai_generator.is_running(),
        "platform": platform,
        "mailReady": mail_ready,
        "usableDomains": usable_domains,
        "autogen": public_autogen_snapshot(settings),
    })
}

pub fn public_claims_status(settings: &Value) -> Value {
    let sched = settings
        .get("zai")
        .and_then(|z| z.get("claimsSchedule"))
        .and_then(Value::as_object);
    let cap = settings
        .get("zai")
        .and_then(|z| z.get("captcha"))
        .and_then(Value::as_object);
    let offset = sched
        .and_then(|s| s.get("utcOffsetHours"))
        .and_then(Value::as_i64)
        .unwrap_or(8);
    json!({
        "running": false,
        "batch": {
            "running": false,
            "stopRequested": false,
            "total": 0,
            "done": 0,
            "succeeded": 0,
            "alreadyClaimed": 0,
            "failed": 0,
            "needsCaptcha": 0,
            "startedAt": 0,
            "finishedAt": 0,
            "currentEmail": "",
            "lastError": "",
            "results": [],
        },
        "schedule": {
            "enabled": sched.and_then(|s| s.get("enabled")).and_then(Value::as_bool).unwrap_or(false),
            "dailyTime": sched.and_then(|s| s.get("dailyTime")).and_then(Value::as_str).unwrap_or("09:00"),
            "utcOffsetHours": offset,
        },
        "weekend": {
            "active": false,
            "startsAt": 0,
            "endsAt": 0,
            "nextStartsAt": 0,
            "utcOffsetHours": offset,
        },
        "captcha": {
            "enabled": cap.and_then(|c| c.get("enabled")).and_then(Value::as_bool).unwrap_or(false),
            "size": cap.and_then(|c| c.get("size")).and_then(Value::as_u64).unwrap_or(0),
            "ttlSeconds": cap.and_then(|c| c.get("ttlSeconds")).and_then(Value::as_u64).unwrap_or(90),
            "ready": 0,
            "minted": 0,
            "failed": 0,
        },
    })
}

pub fn doctor_repair(state: &StandaloneState, val: &Value) -> Response {
    let action = val.get("action").and_then(Value::as_str).unwrap_or("all");
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let python =
        super::native_zai_generator::resolve_python_exe(&state.backend.state_dir, &settings);
    let gen_dir = super::native_zai_generator::find_generator_dir(&settings);
    let ok = python.is_some() && gen_dir.is_some();
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ok": ok,
            "running": false,
            "action": action,
            "pythonExe": python.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "generatorDir": gen_dir.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "error": if ok { "" } else { "Install Python 3 and verify resources/generator/main.py" },
        }),
    )
}

pub fn default_zcode_credentials_path() -> PathBuf {
    std::env::var_os("ZCODE_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            if cfg!(windows) {
                std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("ZCode"))
            } else {
                std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config").join("ZCode"))
            }
        })
        .unwrap_or_default()
        .join("v2")
        .join("credentials.json")
}

pub fn import_app(state: &StandaloneState, val: &Value) -> Response {
    let path = val
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_zcode_credentials_path);
    if !path.is_file() {
        return super::direct::json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "ZCode desktop credentials were not found on this machine. Open ZCode and sign in, or use Login with ZCode." }),
        );
    }
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Could not read ZCode credentials file" }),
        );
    };
    let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON in ZCode credentials file" }),
        );
    };
    let mut imported = 0usize;
    if let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) {
        let list: Vec<Value> = doc
            .as_array()
            .cloned()
            .or_else(|| doc.get("accounts").and_then(Value::as_array).cloned())
            .unwrap_or_else(|| vec![doc]);
        for entry in list {
            let token = entry
                .get("access_token")
                .or_else(|| entry.get("token"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if token.is_empty() {
                continue;
            }
            let id = entry
                .get("account_id")
                .or_else(|| entry.get("id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let mut acct = serde_json::Map::new();
            acct.insert("id".into(), json!(id));
            acct.insert("token".into(), json!(token));
            acct.insert("enabled".into(), json!(true));
            if let Some(e) = entry.get("email").and_then(Value::as_str) {
                acct.insert("email".into(), json!(e));
            }
            if account_store::upsert_account(&mut settings, "zai", &acct).is_ok() {
                imported += 1;
            }
        }
        account_store::sync_into_pool(&settings, "zai", &state.providers.zai.pool);
        let _ = crate::storage::save_settings(&state.backend.state_dir, settings);
    }
    if imported == 0 {
        return super::direct::json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "No ZCode coding-plan accounts were found in the local credentials file." }),
        );
    }
    super::direct::json_response(StatusCode::OK, json!({ "ok": true, "imported": imported }))
}

/// Runs Z.ai Start Plan billing preview or claim strictly through the configured `Exit`.
pub async fn claim_account(state: &StandaloneState, val: &Value) -> Response {
    let id = val.get("id").and_then(Value::as_str).unwrap_or("");
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let Some(acct) = settings
        .get("zai")
        .and_then(|z| z.get("accounts"))
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
        })
        .cloned()
    else {
        return super::direct::json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "That Z.ai account is not in the list" }),
        );
    };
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
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0u64, |d| d.as_millis() as u64);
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
    let route_pick = if force_direct {
        Some("direct")
    } else {
        prov_route
    };
    let exit =
        match super::native_exit_resolver::resolve_exit(&settings, route_pick, &state.proxies, now)
        {
            Ok((_, e)) => e,
            Err(e) => {
                return super::direct::json_response(
                    StatusCode::BAD_GATEWAY,
                    json!({ "ok": false, "error": e }),
                );
            }
        };
    let base = settings
        .get("providers")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|p| p.get("id").and_then(Value::as_str) == Some("zai"))
        })
        .and_then(|p| p.get("baseUrl"))
        .and_then(Value::as_str)
        .unwrap_or("https://zcode.z.ai/api/v1")
        .trim_end_matches('/');
    let dry_run = val.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
    let device_mid = acct
        .get("deviceMid")
        .and_then(Value::as_str)
        .unwrap_or("polygate");
    let platform = if cfg!(windows) { "win32" } else { "linux" };
    if dry_run {
        let preview_url = format!("{base}/zcode-plan/billing/preview?platform={platform}");
        let req = match super::native_exit_resolver::request_for_exit(
            &state.backend.client,
            &exit,
            reqwest::Method::GET,
            &preview_url,
        ) {
            Ok(r) => r,
            Err(e) => {
                return super::direct::json_response(
                    StatusCode::BAD_GATEWAY,
                    json!({ "ok": false, "error": e }),
                );
            }
        };
        return match req
            .bearer_auth(token)
            .header("x-device-mid", device_mid)
            .header("x-platform", platform)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
        {
            Ok(resp) => {
                let st = resp.status().as_u16();
                let data: Value = resp.json().await.unwrap_or(json!({}));
                super::direct::json_response(
                    StatusCode::OK,
                    json!({ "ok": st < 400, "status": st, "dryRun": true, "preview": data }),
                )
            }
            Err(e) => super::direct::json_response(
                StatusCode::BAD_GATEWAY,
                json!({ "ok": false, "error": e.to_string() }),
            ),
        };
    }
    let plan_id = val
        .get("planId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let claim_url = format!("{base}/zcode-plan/billing/claim");
    let mut req = match super::native_exit_resolver::request_for_exit(
        &state.backend.client,
        &exit,
        reqwest::Method::POST,
        &claim_url,
    ) {
        Ok(r) => r
            .bearer_auth(token)
            .header("x-device-mid", device_mid)
            .header("x-platform", platform)
            .timeout(std::time::Duration::from_secs(25)),
        Err(e) => {
            return super::direct::json_response(
                StatusCode::BAD_GATEWAY,
                json!({ "ok": false, "error": e }),
            );
        }
    };
    if let Some(ticket) = val
        .get("captchaParam")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        req = req.header("x-aliyun-captcha-verify-param", ticket);
        if let Some(region) = val
            .get("captchaRegion")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            req = req.header("x-aliyun-captcha-verify-region", region);
        }
    }
    let body = if plan_id.is_empty() {
        json!({})
    } else {
        json!({ "plan_id": plan_id })
    };
    match req.json(&body).send().await {
        Ok(resp) => {
            let st = resp.status().as_u16();
            let data: Value = resp.json().await.unwrap_or(json!({}));
            super::direct::json_response(
                StatusCode::OK,
                json!({ "ok": st < 400, "status": st, "result": data }),
            )
        }
        Err(e) => super::direct::json_response(
            StatusCode::BAD_GATEWAY,
            json!({ "ok": false, "error": e.to_string() }),
        ),
    }
}
