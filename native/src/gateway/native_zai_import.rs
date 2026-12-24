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
        .and_then(|z| z.get("generator"))
        .and_then(|g| g.get("autoGenerate"))
        .or_else(|| settings.get("zai").and_then(|z| z.get("autogen")))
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
        "target": raw.and_then(|m| m.get("target")).and_then(Value::as_u64).unwrap_or(20),
        "attemptLimit": raw.and_then(|m| m.get("attemptLimit")).and_then(Value::as_u64).unwrap_or(100),
        "concurrency": raw.and_then(|m| m.get("concurrency")).and_then(Value::as_u64).unwrap_or(1),
        "cooldownSeconds": raw.and_then(|m| m.get("cooldownSeconds")).and_then(Value::as_u64).unwrap_or(60),
        "ipSource": ip_source,
        "ipSources": ip_sources,
        "ipMode": raw.and_then(|m| m.get("ipMode")).and_then(Value::as_str).unwrap_or("spread"),
        "ipPick": raw.and_then(|m| m.get("ipPick")).and_then(Value::as_str).unwrap_or(""),
        "captcha": raw.and_then(|m| m.get("captcha")).and_then(Value::as_str).unwrap_or("ai"),
        "timeoutSeconds": raw.and_then(|m| m.get("timeoutSeconds")).and_then(Value::as_u64).unwrap_or(900),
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
            "interruptedAttempts": 0,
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
    let mail_val = settings
        .get("zai")
        .and_then(|z| z.get("mail"))
        .unwrap_or(&Value::Null);
    let blocked = super::native_mail_probe::blocked_domains_set(
        Some(&state.backend.state_dir),
        "zai",
        mail_val,
    );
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
            let verified = if item.get("deliveryFingerprint").is_some() {
                super::native_mail_probe::delivery_verified(mail_val, item)
            } else {
                true
            };
            if enabled
                && !dom.is_empty()
                && !blocked.contains(&dom)
                && verified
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
    let has_secret = mail
        .and_then(|m| m.get("inboxSecret"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let inbox_ok = mail
        .and_then(|m| m.get("inboxOk"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mail_ready = has_inbox && has_secret && inbox_ok && !usable_domains.is_empty();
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
        .and_then(|z| z.get("claimSchedule").or_else(|| z.get("claimsSchedule")))
        .and_then(Value::as_object);
    let cap = settings
        .get("zai")
        .and_then(|z| z.get("captcha"))
        .and_then(Value::as_object);
    let offset = sched
        .and_then(|s| s.get("utcOffsetHours"))
        .and_then(Value::as_f64)
        .unwrap_or(8.0);
    let weekend = super::native_zai_client::weekend_window(
        super::native_zai_client::now_ms(),
        offset,
    );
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
            "batchError": "",
            "results": [],
        },
        "schedule": {
            "enabled": sched.and_then(|s| s.get("enabled")).and_then(Value::as_bool).unwrap_or(false),
            "dailyTime": sched.and_then(|s| s.get("dailyTime")).and_then(Value::as_str).unwrap_or("19:02"),
            "utcOffsetHours": offset,
            "lastRunDate": sched.and_then(|s| s.get("lastRunDate")).and_then(Value::as_str).unwrap_or(""),
            "lastRunAt": sched.and_then(|s| s.get("lastRunAt")).and_then(Value::as_u64).unwrap_or(0),
            "lastError": sched.and_then(|s| s.get("lastError")).and_then(Value::as_str).unwrap_or(""),
        },
        "weekend": weekend,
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

#[allow(dead_code)]
pub fn doctor_repair(state: &StandaloneState, val: &Value) -> Response {
    super::native_zai_doctor::doctor_repair(state, val)
}

pub fn zcode_status() -> Value {
    let home = super::native_zai_client::zcode_home_dir();
    let cred_path = home.join("v2").join("credentials.json");
    let detected = super::native_zai_client::read_zcode_desktop_accounts(None).unwrap_or_default();
    let count = detected.len();
    let first = detected.first();
    let installed = cred_path.is_file() || home.is_dir();
    let logged_in = count > 0;
    let email = first
        .and_then(|a| a.get("email"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let account_id = first
        .and_then(|a| a.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let expires_at = first
        .and_then(|a| a.get("expiresAt"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let chip_kind = if logged_in {
        "ready"
    } else if installed {
        "installed"
    } else {
        "off"
    };
    let detail = if logged_in {
        if email.is_empty() {
            format!("{count} account(s) ready")
        } else {
            email.to_owned()
        }
    } else if installed {
        "ZCode installed".to_owned()
    } else {
        "ZCode not found".to_owned()
    };
    json!({
        "ok": true,
        "found": installed,
        "installed": installed,
        "running": false,
        "loggedIn": logged_in,
        "detected": logged_in,
        "path": cred_path.to_string_lossy(),
        "count": count,
        "email": email,
        "accountId": account_id,
        "expiresAt": expires_at,
        "error": "",
        "chipKind": chip_kind,
        "detail": detail,
    })
}

#[allow(dead_code)]
pub fn default_zcode_credentials_path() -> PathBuf {
    super::native_zai_client::zcode_home_dir()
        .join("v2")
        .join("credentials.json")
}

pub fn import_app(state: &StandaloneState, val: &Value) -> Response {
    let custom = val
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let list = match super::native_zai_client::read_zcode_desktop_accounts(custom.as_deref()) {
        Ok(l) => l,
        Err(msg) => {
            return super::direct::json_response(
                StatusCode::NOT_FOUND,
                json!({ "error": msg }),
            );
        }
    };
    let mut imported = 0usize;
    let mut updated = 0usize;
    if let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) {
        for acct in list {
            let id = acct.get("id").and_then(Value::as_str).unwrap_or("");
            let existed = settings
                .get("zai")
                .and_then(|z| z.get("accounts"))
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter()
                        .any(|a| a.get("id").and_then(Value::as_str) == Some(id))
                });
            if account_store::upsert_account(&mut settings, "zai", &acct).is_ok() {
                if existed {
                    updated += 1;
                } else {
                    imported += 1;
                }
            }
        }
        let snap = settings.clone();
        if crate::storage::save_settings(&state.backend.state_dir, settings).is_ok() {
            account_store::sync_into_pool(&snap, "zai", &state.providers.zai.pool);
        }
    }
    if imported == 0 && updated == 0 {
        return super::direct::json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "No ZCode coding-plan accounts were found in the local credentials file." }),
        );
    }
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let accounts = account_store::list_public(&settings, "zai").unwrap_or_default();
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ok": true,
            "imported": imported,
            "updated": updated,
            "errors": [],
            "total": accounts.len(),
            "accounts": accounts,
        }),
    )
}

pub async fn refresh_accounts(
    state: &StandaloneState,
    target_id: Option<&str>,
    now: u64,
) -> Response {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let base = super::native_zai_client::zai_base_url(&settings);
    let ver = super::native_zai_client::zai_client_version(&settings);
    let exit = super::native_exit_resolver::resolve_exit(&settings, None, &state.proxies, now)
        .map(|(_, e)| e)
        .unwrap_or(super::compatible_exit::Exit::Direct {});
    let targets: Vec<(String, String, String)> = settings
        .pointer("/zai/accounts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|acct| {
                    let id = acct.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                    let enabled = acct.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    if !enabled || target_id.is_some_and(|t| t != id) {
                        return None;
                    }
                    let tok = acct.get("token").and_then(Value::as_str).unwrap_or("").to_owned();
                    if tok.is_empty() {
                        return None;
                    }
                    let mid = acct
                        .get("deviceMid")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("polygate")
                        .to_owned();
                    Some((id, tok, mid))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut updates: Vec<(String, Result<Value, String>)> = Vec::new();
    let mut refreshed = 0usize;
    let mut failed = 0usize;
    for (id, tok, mid) in targets {
        let res = super::native_zai_client::fetch_balance(
            &state.backend.client,
            &exit,
            &base,
            &ver,
            &tok,
            &mid,
        )
        .await;
        if res.is_ok() {
            refreshed += 1;
        } else {
            failed += 1;
        }
        updates.push((id, res));
    }
    if !updates.is_empty() {
        let mut updated_snap = None;
        let saved = crate::storage::update_settings(&state.backend.state_dir, |s| {
            if let Some(arr) = s
                .get_mut("zai")
                .and_then(|z| z.get_mut("accounts"))
                .and_then(Value::as_array_mut)
            {
                for (id, res) in &updates {
                    if let Some(obj) = arr
                        .iter_mut()
                        .find(|a| a.get("id").and_then(Value::as_str) == Some(id.as_str()))
                        .and_then(Value::as_object_mut)
                    {
                        match res {
                            Ok(bal) => {
                                let (plans, quotas) =
                                    super::native_zai_balance::parse_balance(bal, now);
                                if !plans.is_empty() || bal.get("plans").is_some() {
                                    obj.insert("plans".into(), Value::Array(plans));
                                }
                                if !quotas.is_empty() {
                                    obj.insert("quotas".into(), Value::Object(quotas));
                                }
                                if let Some(balances) = bal.get("balances") {
                                    obj.insert("balances".into(), balances.clone());
                                }
                                obj.insert("checkedAt".into(), json!(now));
                                obj.remove("quotaCheckError");
                            }
                            Err(e) => {
                                obj.insert("quotaCheckError".into(), json!(e));
                            }
                        }
                    }
                }
            }
            updated_snap = Some(s.clone());
            Ok::<_, ()>(())
        });
        if let (Ok(Ok(())), Some(snap)) = (saved, updated_snap) {
            account_store::sync_into_pool(&snap, "zai", &state.providers.zai.pool);
        }
    }
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ok": true,
            "refreshed": refreshed,
            "failed": failed,
            "ready": state.providers.zai.pool.ready_count(now),
            "total": state.providers.zai.pool.total_count(),
        }),
    )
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
    let ver = super::native_zai_client::zai_client_version(&settings);
    let base = super::native_zai_client::zai_base_url(&settings);
    let dry_run = val.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
    let device_mid = acct
        .get("deviceMid")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("polygate");
    let platform = super::native_zai_client::claim_platform();
    let email = acct.get("email").and_then(Value::as_str).unwrap_or("");
    let refresh_cookie = acct.get("refreshCookie").and_then(Value::as_str);
    // Use ZCode JWT directly if balance accepts it; otherwise exchange chat.z.ai token via OAuth CLI.
    let active_tok = if super::native_zai_client::fetch_balance(
        &state.backend.client,
        &exit,
        &base,
        &ver,
        token,
        device_mid,
    )
    .await
    .is_ok()
    {
        token.to_owned()
    } else if let Ok((minted, _, _)) = super::native_zai_client::exchange_chat_for_zcode_jwt(
        &state.backend.client,
        &exit,
        &base,
        &ver,
        email,
        token,
        refresh_cookie,
        device_mid,
    )
    .await
    {
        minted
    } else {
        token.to_owned()
    };
    let headers = super::native_zai_client::zai_client_headers(&active_tok, device_mid, true, &ver);
    report_app_activity(&state.backend.client, &exit, &base, &headers, &active_tok, device_mid, &ver).await;
    if dry_run {
        let preview_url = format!(
            "{base}/zcode-plan/billing/preview?platform={}&app_version={}",
            super::native_relay_deploy::pct_encode(&platform),
            super::native_relay_deploy::pct_encode(&ver)
        );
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
        let marketing = fetch_marketing_offers(&state.backend.client, &exit, &base, &headers).await;
        return match req
            .headers(headers)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
        {
            Ok(resp) => {
                let st = resp.status().as_u16();
                let data: Value = resp.json().await.unwrap_or(json!({}));
                super::direct::json_response(
                    StatusCode::OK,
                    json!({
                        "ok": st < 400,
                        "status": st,
                        "dryRun": true,
                        "preview": data,
                        "marketingOffers": marketing,
                    }),
                )
            }
            Err(e) => super::direct::json_response(
                StatusCode::BAD_GATEWAY,
                json!({ "ok": false, "error": e.to_string() }),
            ),
        };
    }
    let mut plan_id = val
        .get("planId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    if plan_id.is_empty() {
        let offers = fetch_marketing_offers(&state.backend.client, &exit, &base, &headers).await;
        if let Some(pid) = offers.first().and_then(|o| o.get("planId")).and_then(Value::as_str) {
            plan_id = pid.to_owned();
        }
    }
    let claim_url = format!("{base}/zcode-plan/billing/claim");
    let mut req = match super::native_exit_resolver::request_for_exit(
        &state.backend.client,
        &exit,
        reqwest::Method::POST,
        &claim_url,
    ) {
        Ok(r) => r
            .headers(headers)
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
            let code = data.get("code").and_then(Value::as_i64).unwrap_or(if st < 400 { 0 } else { -1 });
            let msg = data
                .get("msg")
                .or_else(|| data.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let already = code == 1003 || msg.to_ascii_lowercase().contains("already");
            let needs_captcha = code == 3007;
            let unavailable = code == 1005;
            let claimed = st < 400 && (code == 0 || already);
            if claimed {
                let fresh_bal = super::native_zai_client::fetch_balance(
                    &state.backend.client, &exit, &base, &ver, &active_tok, device_mid,
                )
                .await
                .ok();
                let target_id = acct.get("id").and_then(Value::as_str).unwrap_or("");
                super::native_zai_balance::persist_claim_result(
                    &state.backend.state_dir, target_id, &active_tok, token, &plan_id, fresh_bal.as_ref(), now,
                );
            }
            let error = if claimed {
                Value::Null
            } else if needs_captcha {
                json!("The claim endpoint asked for an Aliyun captcha ticket (3007).")
            } else if unavailable {
                json!("Server answered 1005 (quota/limit reached) for the requested plan.")
            } else {
                json!(if msg.is_empty() { format!("HTTP {st} (code {code})") } else { format!("{code}: {msg}") })
            };
            super::direct::json_response(
                StatusCode::OK,
                json!({
                    "ok": claimed,
                    "claimed": claimed,
                    "alreadyClaimed": already,
                    "needsCaptcha": needs_captcha,
                    "unavailable": unavailable,
                    "code": code,
                    "status": st,
                    "result": data,
                    "error": error,
                }),
            )
        }
        Err(e) => super::direct::json_response(
            StatusCode::BAD_GATEWAY,
            json!({ "ok": false, "error": e.to_string() }),
        ),
    }
}

/// Best-effort ZCode desktop activity report (`app_launch`, `app_daily_active`).
pub(super) async fn report_app_activity(
    client: &reqwest::Client,
    exit: &super::compatible_exit::Exit,
    base: &str,
    headers: &reqwest::header::HeaderMap,
    jwt: &str,
    device_mid: &str,
    ver: &str,
) {
    let claims = super::native_zai_client::decode_jwt_claims(jwt);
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
        let Ok(req) = super::native_exit_resolver::request_for_exit(
            client,
            exit,
            reqwest::Method::POST,
            &url,
        ) else {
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
            .timeout(std::time::Duration::from_secs(15))
            .json(&body)
            .send()
            .await;
    }
}

/// Parses claimable `zcode-*` offers from `GET /marketing/touch?seq=0`.
pub(super) async fn fetch_marketing_offers(
    client: &reqwest::Client,
    exit: &super::compatible_exit::Exit,
    base: &str,
    headers: &reqwest::header::HeaderMap,
) -> Vec<Value> {
    let url = format!("{base}/marketing/touch?seq=0");
    let Ok(req) =
        super::native_exit_resolver::request_for_exit(client, exit, reqwest::Method::GET, &url)
    else {
        return Vec::new();
    };
    let Ok(resp) = req
        .headers(headers.clone())
        .timeout(std::time::Duration::from_secs(20))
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
    let mut seen = std::collections::HashSet::new();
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
                    if content.pointer(&format!("/{k}/args/zcode_plan/plan_id")).and_then(Value::as_str)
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


#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn reports_activity_and_parses_marketing_offers() {
        use axum::{Json, Router, routing::{get, post}};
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
        let exit = super::super::compatible_exit::Exit::Direct {};
        let headers = reqwest::header::HeaderMap::new();

        report_app_activity(&client, &exit, &base, &headers, "", "mid-1", "1.0.0").await;
        let recorded = events.lock().unwrap().clone();
        assert_eq!(recorded, vec!["app_launch", "app_daily_active"]);

        let offers = fetch_marketing_offers(&client, &exit, &base, &headers).await;
        assert_eq!(offers.len(), 2);
        assert_eq!(offers[0]["planId"], "zcode-start");
        assert_eq!(offers[0]["name"], "Start Plan");
        assert_eq!(offers[0]["campaignId"], "camp-1");
        assert_eq!(offers[1]["planId"], "zcode-weekend");
        assert_eq!(offers[1]["name"], "zcode-weekend");
    }
}
