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
        .or_else(|| {
            settings
                .get("zai")
                .and_then(|z| z.get("generator"))
                .and_then(|g| g.get("autoGenerate"))
        })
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
            let verified = super::native_mail_probe::delivery_verified(mail_val, item);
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
    let prov_route = settings
        .get("providers")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|p| p.get("id").and_then(Value::as_str) == Some("zai"))
        })
        .and_then(|p| p.get("routeId"))
        .and_then(Value::as_str);
    let exit =
        super::native_exit_resolver::resolve_exit(&settings, prov_route, &state.proxies, now)
            .map(|(_, e)| e)
            .unwrap_or(super::compatible_exit::Exit::Direct {});
    let allow_refresh = settings
        .pointer("/zai/allowTokenRefresh")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    type RefreshTarget = (String, String, String, Option<String>, Option<Value>);
    let targets: Vec<RefreshTarget> = settings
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
                    let rt = acct
                        .get("refreshToken")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    Some((id, tok, mid, rt, Some(acct.clone())))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut updates: Vec<(String, Result<Value, String>, Option<String>)> = Vec::new();
    let mut refreshed = 0usize;
    let mut failed = 0usize;
    for (id, tok, mid, rt, meta) in targets {
        let mut active_tok = tok.clone();
        let mut refreshed_tok = None;
        let mut res = super::native_zai_client::fetch_balance(
            &state.backend.client,
            &exit,
            &base,
            &ver,
            &active_tok,
            &mid,
        )
        .await;
        if let Err(ref msg) = res
            && allow_refresh
            && (msg.contains("401") || msg.contains("403"))
            && let Some(ref refresh) = rt
            && let Some(fresh) = state
                .providers
                .zai
                .refresh_workos_token_with_persist(
                    &exit,
                    &id,
                    meta.as_ref(),
                    &active_tok,
                    refresh,
                    Some(&state.backend.state_dir),
                )
                .await
        {
            active_tok = fresh.clone();
            refreshed_tok = Some(fresh);
            res = super::native_zai_client::fetch_balance(
                &state.backend.client,
                &exit,
                &base,
                &ver,
                &active_tok,
                &mid,
            )
            .await;
        }
        if res.is_ok() {
            refreshed += 1;
        } else {
            failed += 1;
        }
        updates.push((id, res, refreshed_tok));
    }
    if !updates.is_empty() {
        let mut updated_snap = None;
        let saved = crate::storage::update_settings(&state.backend.state_dir, |s| {
            if let Some(arr) = s
                .get_mut("zai")
                .and_then(|z| z.get_mut("accounts"))
                .and_then(Value::as_array_mut)
            {
                for (id, res, new_tok) in &updates {
                    if let Some(obj) = arr
                        .iter_mut()
                        .find(|a| a.get("id").and_then(Value::as_str) == Some(id.as_str()))
                        .and_then(Value::as_object_mut)
                    {
                        if let Some(nt) = new_tok {
                            obj.insert("token".into(), json!(nt));
                        }
                        match res {
                            Ok(bal) => {
                                let (plans, quotas) =
                                    super::native_zai_balance::parse_balance(bal, now);
                                obj.insert("plans".into(), Value::Array(plans));
                                obj.insert("quotas".into(), Value::Object(quotas));
                                if let Some(balances) = bal.get("balances") {
                                    obj.insert("balances".into(), balances.clone());
                                } else {
                                    obj.remove("balances");
                                }
                                let active_plan = obj
                                    .get("plans")
                                    .and_then(Value::as_array)
                                    .is_some_and(|ps| {
                                        ps.iter()
                                            .any(|p| p.get("status").and_then(Value::as_str) == Some("active"))
                                    });
                                obj.insert("hasPlan".into(), json!(active_plan));
                                obj.insert("checkedAt".into(), json!(now));
                                obj.insert("planCheckedAt".into(), json!(now));
                                obj.remove("quotaCheckError");
                                obj.remove("authStrikes");
                                obj.remove("quotaStrikes");
                                if active_plan {
                                    if obj.get("deathReason").and_then(Value::as_str)
                                        == Some("plan_lost")
                                    {
                                        obj.remove("deathReason");
                                    }
                                    if obj
                                        .get("problem")
                                        .and_then(Value::as_str)
                                        .is_some_and(|p| {
                                            let low = p.to_ascii_lowercase();
                                            low.contains("plan lost")
                                                || low.contains("no active plan")
                                                || low.contains("z.ai rejected")
                                                || low.starts_with("exhausted:")
                                        })
                                    {
                                        obj.remove("problem");
                                    }
                                }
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
    let mut out = super::native_zai_balance::zai_summary(state);
    if let Some(o) = out.as_object_mut() {
        o.insert("ok".into(), json!(refreshed));
        o.insert("refreshed".into(), json!(refreshed));
        o.insert("failed".into(), json!(failed));
    }
    super::direct::json_response(StatusCode::OK, out)
}

fn export_entry(a: &Value) -> Value {
    let id = a.get("id").and_then(Value::as_str).unwrap_or("");
    let mut out = json!({
        "format": "autozcoder-account",
        "version": 1,
        "account_id": id,
        "email": a.get("email").and_then(Value::as_str).unwrap_or(""),
        "name": a.get("name").and_then(Value::as_str).unwrap_or(""),
        "device_mid": a.get("deviceMid").and_then(Value::as_str).unwrap_or(""),
        "access_token": a.get("token").or_else(|| a.get("accessToken")).and_then(Value::as_str).unwrap_or(""),
        "expires_at_ms": a.get("expiresAt").and_then(Value::as_u64).unwrap_or(0),
    });
    if let Some(o) = out.as_object_mut() {
        for (src, dst) in [
            ("refreshToken", "refresh_token"),
            ("refreshCookie", "refresh_cookie"),
            ("password", "password"),
            ("clientId", "client_id"),
            ("issuer", "issuer"),
        ] {
            if let Some(v) = a.get(src).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                o.insert(dst.to_owned(), json!(v));
            }
        }
    }
    out
}

/// Exports one Z.ai account (`autozcoder-account` v1) or all (`autozcoder-accounts` v1).
pub fn export_zai_account(state: &StandaloneState, target_id: Option<&str>) -> Response {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let list = settings
        .pointer("/zai/accounts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(id) = target_id.filter(|s| !s.is_empty()) {
        let Some(found) = list
            .iter()
            .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
        else {
            return super::direct::json_response(
                StatusCode::NOT_FOUND,
                json!({ "error": "Z.ai account not found" }),
            );
        };
        return account_store::no_store_json(StatusCode::OK, export_entry(found));
    }
    let exported: Vec<Value> = list.iter().map(export_entry).collect();
    account_store::no_store_json(
        StatusCode::OK,
        json!({
            "format": "autozcoder-accounts",
            "version": 1,
            "accounts": exported,
        }),
    )
}

fn parse_single_zai_entry(raw: &str) -> Option<serde_json::Map<String, Value>> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let mut bundle: Option<serde_json::Map<String, Value>> = None;
    let tok_raw = if text.starts_with('{') {
        let v: Value = serde_json::from_str(text).ok()?;
        let obj = v.as_object()?.clone();
        let t = obj
            .get("access_token")
            .or_else(|| obj.get("accessToken"))
            .or_else(|| obj.get("token"))
            .and_then(Value::as_str)?
            .to_owned();
        bundle = Some(obj);
        t
    } else if text.contains("access_token:") || text.contains("account_id:") || text.starts_with('#')
    {
        let mut fields = serde_json::Map::new();
        for line in text.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = l.split_once(':') {
                fields.insert(k.trim().to_ascii_lowercase(), json!(v.trim()));
            }
        }
        let t = fields
            .get("access_token")
            .or_else(|| fields.get("token"))
            .and_then(Value::as_str)?
            .to_owned();
        bundle = Some(fields);
        t
    } else if let Some((email, pw, cookie, tok)) =
        super::native_zai_gen_results::parse_account_line(text)
    {
        let mut fields = serde_json::Map::new();
        fields.insert("email".into(), json!(email));
        if !pw.is_empty() {
            fields.insert("password".into(), json!(pw));
        }
        if let Some(rc) = cookie {
            fields.insert("refresh_cookie".into(), json!(rc));
        }
        bundle = Some(fields);
        tok
    } else {
        text.to_owned()
    };
    let clean_tok = tok_raw
        .trim()
        .strip_prefix("Bearer ")
        .or_else(|| tok_raw.trim().strip_prefix("bearer "))
        .unwrap_or(tok_raw.trim())
        .to_owned();
    if clean_tok.is_empty() || clean_tok.split('.').count() < 3 {
        return None;
    }
    let claims = super::native_zai_client::decode_jwt_claims(&clean_tok);
    let b = bundle.as_ref();
    let id = b
        .and_then(|m| {
            m.get("account_id")
                .or_else(|| m.get("zcode_user_id"))
                .or_else(|| m.get("id"))
                .and_then(Value::as_str)
        })
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            claims
                .get("user_id")
                .or_else(|| claims.get("sub"))
                .or_else(|| claims.get("id"))
                .and_then(Value::as_str)
        })
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())?;
    let mut out = serde_json::Map::new();
    out.insert("id".into(), json!(id));
    out.insert("token".into(), json!(clean_tok));
    out.insert("enabled".into(), json!(true));
    out.insert("source".into(), json!("import"));
    let email = b
        .and_then(|m| m.get("email").and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .or_else(|| claims.get("email").and_then(Value::as_str))
        .unwrap_or("");
    if !email.is_empty() {
        out.insert("email".into(), json!(email.trim().to_ascii_lowercase()));
    }
    if let Some(name) = b
        .and_then(|m| m.get("name").and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
    {
        out.insert("name".into(), json!(name.trim()));
    }
    let mid = b
        .and_then(|m| {
            m.get("device_mid")
                .or_else(|| m.get("deviceMid"))
                .and_then(Value::as_str)
        })
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    out.insert("deviceMid".into(), json!(mid));
    if let Some(exp) = claims.get("exp").and_then(Value::as_u64) {
        out.insert("expiresAt".into(), json!(exp.saturating_mul(1000)));
    }
    for (src_snake, src_camel, dst) in [
        ("refresh_token", "refreshToken", "refreshToken"),
        ("refresh_cookie", "refreshCookie", "refreshCookie"),
        ("password", "password", "password"),
        ("client_id", "clientId", "clientId"),
        ("issuer", "issuer", "issuer"),
    ] {
        if let Some(v) = b
            .and_then(|m| {
                m.get(src_snake)
                    .or_else(|| m.get(src_camel))
                    .and_then(Value::as_str)
            })
            .filter(|s| !s.trim().is_empty())
        {
            out.insert(dst.to_owned(), json!(v.trim()));
        }
    }
    Some(out)
}

fn split_snapshot_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if (t.len() >= 3 && t.bytes().all(|b| b == b'-' || b == b'='))
            || t.to_ascii_lowercase().starts_with("# zcode account snapshot")
        {
            if cur.iter().any(|l| {
                let s = l.trim();
                !s.is_empty() && !s.starts_with('#')
            }) {
                blocks.push(cur.join("\n"));
            }
            cur.clear();
            if t.starts_with('#') {
                cur.push(line);
            }
            continue;
        }
        cur.push(line);
    }
    if cur.iter().any(|l| {
        let s = l.trim();
        !s.is_empty() && !s.starts_with('#')
    }) {
        blocks.push(cur.join("\n"));
    }
    blocks
}

/// Imports Z.ai accounts from `autozcoder-account(s)` v1 JSON, snapshot blocks, JWTs, or lines.
pub fn import_zai_accounts(state: &StandaloneState, val: &Value) -> Response {
    let mut entries: Vec<String> = Vec::new();
    if let Some(arr) = val
        .get("accounts")
        .or_else(|| val.get("tokens"))
        .and_then(Value::as_array)
    {
        for item in arr {
            if let Some(s) = item.as_str() {
                entries.push(s.to_owned());
            } else {
                entries.push(item.to_string());
            }
        }
    } else {
        let raw = val
            .get("raw")
            .or_else(|| val.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if raw.starts_with('{') {
            if let Ok(doc) = serde_json::from_str::<Value>(raw)
                && doc.get("format").and_then(Value::as_str) == Some("autozcoder-accounts")
                && let Some(arr) = doc.get("accounts").and_then(Value::as_array)
            {
                for item in arr {
                    entries.push(item.to_string());
                }
            } else {
                entries.push(raw.to_owned());
            }
        } else if raw.starts_with('[') {
            if let Ok(arr) = serde_json::from_str::<Vec<Value>>(raw) {
                for item in arr {
                    entries.push(item.to_string());
                }
            }
        } else if raw.contains("access_token:") || raw.contains("account_id:") {
            entries = split_snapshot_blocks(raw);
        } else {
            entries = raw
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.starts_with('#'))
                .map(str::to_owned)
                .collect();
        }
    }

    let mut imported = 0usize;
    let mut updated = 0usize;
    let mut failed: Vec<Value> = Vec::new();
    let mut snap_for_pool = Value::Null;
    let saved = crate::storage::update_settings(&state.backend.state_dir, |settings| {
        for (idx, item) in entries.iter().enumerate() {
            let Some(acct) = parse_single_zai_entry(item) else {
                failed.push(json!({ "index": idx, "error": "Invalid Z.ai account copy or JWT token." }));
                continue;
            };
            let id = acct.get("id").and_then(Value::as_str).unwrap_or("");
            let existed = settings
                .get("zai")
                .and_then(|z| z.get("accounts"))
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter()
                        .any(|a| a.get("id").and_then(Value::as_str) == Some(id))
                });
            match account_store::upsert_account_auto_id(settings, "zai", &acct) {
                Ok(_) => {
                    if existed {
                        updated += 1;
                    } else {
                        imported += 1;
                    }
                }
                Err(e) => failed.push(json!({ "index": idx, "error": e })),
            }
        }
        snap_for_pool = settings.clone();
        Ok::<_, ()>(())
    });
    if saved.is_err() {
        return super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed" }),
        );
    }
    account_store::sync_into_pool(&snap_for_pool, "zai", &state.providers.zai.pool);
    let mut out = super::native_zai_balance::zai_summary(state);
    if let Some(o) = out.as_object_mut() {
        o.insert("ok".into(), json!(true));
        o.insert("imported".into(), json!(imported));
        o.insert("added".into(), json!(imported));
        o.insert("updated".into(), json!(updated));
        o.insert("skipped".into(), json!(failed.len()));
        o.insert("failed".into(), json!(failed));
    }
    super::direct::json_response(StatusCode::OK, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_autozcoder_bundle_snapshot_and_exports_v1_format() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJ1c2VyX2lkIjoiMTExMTExMTEtMTExMS0xMTExLTExMTEtMTExMTExMTExMTExIiwiZW1haWwiOiJ1c2VyQGV4YW1wbGUudGVzdCIsImV4cCI6MTg5MzQ1NjAwMH0.sig";
        let snap = format!(
            "# zcode account snapshot\naccount_id: 11111111-1111-1111-1111-111111111111\nemail: user@example.test\naccess_token: {jwt}\nrefresh_token: rt-1\n"
        );
        let parsed = parse_single_zai_entry(&snap).unwrap();
        assert_eq!(parsed["id"], "11111111-1111-1111-1111-111111111111");
        assert_eq!(parsed["email"], "user@example.test");
        assert_eq!(parsed["refreshToken"], "rt-1");
        let exp = export_entry(&Value::Object(parsed));
        assert_eq!(exp["format"], "autozcoder-account");
        assert_eq!(exp["version"], 1);
        assert_eq!(exp["access_token"], jwt);
        assert_eq!(exp["refresh_token"], "rt-1");
    }
}
