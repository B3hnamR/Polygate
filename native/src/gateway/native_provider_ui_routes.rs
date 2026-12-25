//! Native Rust handlers for the 5 isolated provider dashboard workspaces
//! (`zai`, `freebuff`, `deepai`, `qwenwork`, `workbuddy`).
//! Strictly reads/writes each provider's own `settings[kind]` shard and masks secrets.
#![allow(dead_code)]
use super::account_store;
use super::native_provider_import;
use super::native_server::StandaloneState;
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

async fn read_json(body: Body) -> Result<Value, Response> {
    let bytes = axum::body::to_bytes(body, 2 * 1024 * 1024)
        .await
        .map_err(|_| bad_req("too_large"))?;
    serde_json::from_slice(&bytes).map_err(|_| bad_req("bad_json"))
}

fn bad_req(msg: &str) -> Response {
    super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

fn pool_for<'a>(
    state: &'a StandaloneState,
    provider: &str,
) -> Option<&'a super::pool_coordinator::PoolCoordinator> {
    match provider {
        "zai" => Some(&state.providers.zai.pool),
        "qwenwork" => Some(&state.providers.qwenwork.pool),
        "workbuddy" => Some(&state.providers.workbuddy.pool),
        "deepai" => Some(&state.providers.deepai.pool),
        "freebuff" => Some(&state.providers.freebuff.pool),
        _ => None,
    }
}

fn provider_summary(state: &StandaloneState, provider: &str) -> Response {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let accounts = account_store::list_public(&settings, provider).unwrap_or_default();
    let cfg = settings
        .get(provider)
        .and_then(|p| p.get("settings"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let ready = pool_for(state, provider).map_or(0, |p| p.ready_count(now_ms()));
    let total = accounts.len();
    ok_json(json!({
        "provider": provider,
        "accounts": accounts,
        "pool": {
            "total": total,
            "ready": ready,
            "cooling": total.saturating_sub(ready),
        },
        "settings": cfg,
        "ready": ready,
        "total": total,
    }))
}

use super::native_provider_snapshots::{deepai_snapshot, freebuff_snapshot, merge_snapshot};

fn save_freebuff_settings(state: &StandaloneState, val: Value) -> Response {
    if val["workspace"].get("pendingPath").is_some(){
        let root=&state.backend.state_dir;
        let old=crate::storage::load_settings(root).unwrap_or_default();
        let Ok(next)=super::native_workspace::journal_path(root,&json!({"freebuff":val})) else{return bad_req("Use a JSON filename for the workspace journal")};
        if super::native_workspace::journal_path(root,&old).is_ok_and(|p|p!=next&&p.exists()){return bad_req("Reconcile pending workspace run before changing journal")}
    }
    const MASK: &str = "••••••••";
    let mut snapshot = Value::Null;
    let res = crate::storage::update_settings(&state.backend.state_dir, |settings| {
        let root = settings.as_object_mut().ok_or("corrupt_settings")?;
        let section = root.entry("freebuff").or_insert_with(|| json!({}));
        let sec_obj = section.as_object_mut().ok_or("corrupt_settings")?;
        if let Some(src) = val.as_object() {
            // Mirror top-level route/baseUrl/deviceWorker onto settings.freebuff AND settings.freebuff.settings.
            let mut clean = serde_json::Map::new();
            for (k, v) in src {
                if matches!(k.as_str(), "workspace" | "deviceWorker")
                    && let Some(sub_src) = v.as_object()
                {
                    let mut sub_clean = serde_json::Map::new();
                    for (sk, sv) in sub_src {
                        if matches!(sk.as_str(), "cookie" | "bearerToken")
                            && sv.as_str() == Some(MASK)
                        {
                            continue;
                        }
                        if sk == "clearCookie" && sv.as_bool() == Some(true) {
                            sub_clean.insert("cookie".into(), json!(""));
                            continue;
                        }
                        if sk == "clearBearerToken" && sv.as_bool() == Some(true) {
                            sub_clean.insert("bearerToken".into(), json!(""));
                            continue;
                        }
                        sub_clean.insert(sk.clone(), sv.clone());
                    }
                    if k == "deviceWorker" {
                        let top_dw = sec_obj.entry("deviceWorker").or_insert_with(|| json!({}));
                        super::native_zai_batch::merge_json(top_dw, Value::Object(sub_clean.clone()));
                    }
                    clean.insert(k.clone(), Value::Object(sub_clean));
                } else {
                    if matches!(k.as_str(), "baseUrl" | "routeId") {
                        sec_obj.insert(k.clone(), v.clone());
                    }
                    clean.insert(k.clone(), v.clone());
                }
            }
            let target = sec_obj.entry("settings").or_insert_with(|| json!({}));
            if let Some(dst) = target.as_object_mut() {
                for (k, v) in clean {
                    if matches!(k.as_str(), "workspace" | "deviceWorker") {
                        let sub_dst = dst.entry(k).or_insert_with(|| json!({}));
                        super::native_zai_batch::merge_json(sub_dst, v);
                    } else {
                        dst.insert(k, v);
                    }
                }
            }
        }
        snapshot = freebuff_snapshot(state, settings);
        Ok::<_, &'static str>(())
    });
    match res {
        Ok(Ok(())) => {
            if let Some(obj) = snapshot.as_object_mut() {
                obj.insert("ok".into(), json!(true));
            }
            ok_json(snapshot)
        }
        Ok(Err(e)) => bad_req(e),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bad_req("no_settings"),
        Err(_) => super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed" }),
        ),
    }
}

fn save_provider_settings(state: &StandaloneState, provider: &str, val: Value) -> Response {
    let mut snap = Value::Null;
    let res = crate::storage::update_settings(&state.backend.state_dir, |settings| {
        let root = settings.as_object_mut().ok_or("corrupt_settings")?;
        let section = root.entry(provider).or_insert_with(|| json!({}));
        if let Some(obj) = section.as_object_mut() {
            if provider == "deepai"
                && let Some(src) = val.as_object()
            {
                for k in ["lane", "origin", "routeId", "bodyCapMode", "proofMode"] {
                    if let Some(v) = src.get(k) {
                        obj.insert(k.to_owned(), v.clone());
                    }
                }
            }
            if provider == "zai"
                && let Some(src) = val.as_object()
            {
                for k in [
                    "poolMode",
                    "strategy",
                    "active",
                    "glm54Reasoning",
                    "glm54Guidance",
                    "allowTokenRefresh",
                    "refreshLeadSec",
                    "balancePollSec",
                    "pacingMs",
                    "clientVersion",
                    "bootstrapHarness",
                    "maxAttempts",
                    "maxInFlightPerAccount",
                    "cooldownSec",
                    "blockedModelCooldownSec",
                    "pacing",
                    "affinityTtlMs",
                    "upstreamReadTimeoutMs",
                ] {
                    if let Some(v) = src.get(k) {
                        obj.insert(k.to_owned(), v.clone());
                    }
                }
            }
            let slot = obj.entry("settings").or_insert_with(|| json!({}));
            super::native_zai_batch::merge_json(slot, val);
        }
        snap = if provider == "deepai" {
            merge_snapshot(deepai_snapshot(state, settings), json!({ "ok": true }))
        } else {
            json!({ "ok": true })
        };
        Ok::<_, &'static str>(())
    });
    match res {
        Ok(Ok(())) => {
            if provider == "zai" {
                let mut sum = super::native_zai_balance::zai_summary(state);
                if let Some(o) = sum.as_object_mut() {
                    o.insert("ok".into(), json!(true));
                }
                ok_json(sum)
            } else {
                ok_json(snap)
            }
        }
        Ok(Err(e)) => bad_req(e),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bad_req("no_settings"),
        Err(_) => super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed" }),
        ),
    }
}

fn mask_mail_secrets(val: &mut Value) {
    const SECRET_KEYS: &[&str] = &[
        "apiKey",
        "inboxSecret",
        "cfApiToken",
        "cfGlobalKey",
        "cfToken",
        "cloudflareToken",
        "apiToken",
        "workerSecret",
        "secret",
        "token",
    ];
    match val {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if SECRET_KEYS.contains(&k.as_str()) {
                    if v.as_str().is_some_and(|s| !s.is_empty()) {
                        *v = json!("••••••••");
                    }
                } else {
                    mask_mail_secrets(v);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr.iter_mut() {
                mask_mail_secrets(item);
            }
        }
        _ => {}
    }
}

pub(super) fn public_mail_snapshot(provider: &str, settings: &Value) -> Value {
    let raw = settings
        .get(provider)
        .and_then(|p| p.get("mail"))
        .and_then(Value::as_object);
    let fallback_worker = if provider == "qwenwork" {
        "qwen-mail"
    } else {
        "zai-mail"
    };
    let non_empty = |k: &str| {
        raw.and_then(|m| m.get(k))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    };
    let blocked: Vec<String> = raw
        .and_then(|m| m.get("blockedDomains"))
        .or_else(|| settings.get(provider).and_then(|p| p.get("blockedDomains")))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let mail_val = settings
        .get(provider)
        .and_then(|p| p.get("mail"))
        .unwrap_or(&Value::Null);
    let mut domains: Vec<Value> = Vec::new();
    let mut usable: Vec<String> = Vec::new();
    if let Some(arr) = raw.and_then(|m| m.get("domains")).and_then(Value::as_array) {
        for item in arr {
            let (dom, enabled, obj) = if let Some(s) = item.as_str() {
                let d = s.trim().to_ascii_lowercase();
                (d.clone(), true, json!({ "domain": d, "enabled": true }))
            } else if let Some(m) = item.as_object() {
                let d = m
                    .get("domain")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                let en = m.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                let mut cloned = Value::Object(m.clone());
                if let Some(cm) = cloned.as_object_mut() {
                    cm.insert("domain".into(), json!(d));
                    cm.insert("enabled".into(), json!(en));
                    // Hide stale delivery status when settings changed since verification.
                    let has_fp = cm.contains_key("deliveryFingerprint");
                    if has_fp {
                        let stored = cm
                            .get("deliveryFingerprint")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let expected = super::native_mail_probe::delivery_fingerprint(
                            mail_val,
                            &Value::Object(m.clone()),
                        );
                        if stored != expected {
                            cm.remove("delivery");
                        }
                        cm.remove("deliveryFingerprint");
                    }
                }
                (d, en, cloned)
            } else {
                continue;
            };
            if dom.is_empty() {
                continue;
            }
            domains.push(obj.clone());
            let verified = super::native_mail_probe::delivery_verified(mail_val, item);
            if enabled && !blocked.contains(&dom) && verified && !usable.contains(&dom) {
                usable.push(dom);
            }
        }
    }
    let inbox_url = raw
        .and_then(|m| m.get("inboxUrl"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let inbox_ok = raw
        .and_then(|m| m.get("inboxOk"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ready = !inbox_url.trim().is_empty()
        && non_empty("inboxSecret")
        && inbox_ok
        && !usable.is_empty();
    let cf_token_set = non_empty("cfApiToken");
    let cf_global_set = non_empty("cfGlobalKey");
    let inbox_secret_set = non_empty("inboxSecret");
    let temptf = raw.and_then(|m| m.get("temptf")).cloned().unwrap_or_else(
        || json!({ "providers": ["outlook", "hotmail", "gmail"], "dot": true, "plus": true }),
    );
    let lol_raw = raw
        .and_then(|m| m.get("tempmailLol"))
        .and_then(Value::as_object);
    let lol_key_set = lol_raw
        .and_then(|l| l.get("apiKey"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let mut out = json!({
        "cfAuthMode": raw.and_then(|m| m.get("cfAuthMode")).and_then(Value::as_str).unwrap_or("token"),
        "cfApiToken": if cf_token_set { "••••••••" } else { "" },
        "cfApiTokenSet": cf_token_set,
        "cfEmail": raw.and_then(|m| m.get("cfEmail")).and_then(Value::as_str).unwrap_or(""),
        "cfGlobalKey": if cf_global_set { "••••••••" } else { "" },
        "cfGlobalKeySet": cf_global_set,
        "cfAccountId": raw.and_then(|m| m.get("cfAccountId")).and_then(Value::as_str).unwrap_or(""),
        "workerName": raw.and_then(|m| m.get("workerName")).and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(fallback_worker),
        "workerUrl": raw.and_then(|m| m.get("workerUrl")).and_then(Value::as_str).unwrap_or(""),
        "inboxUrl": inbox_url,
        "inboxSecret": if inbox_secret_set { "••••••••" } else { "" },
        "inboxSecretSet": inbox_secret_set,
        "inboxOk": inbox_ok,
        "domains": domains,
        "rotateDomains": raw.and_then(|m| m.get("rotateDomains")).and_then(Value::as_bool).unwrap_or(true),
        "activeDomain": raw.and_then(|m| m.get("activeDomain")).and_then(Value::as_str).unwrap_or(""),
        "blockedDomains": blocked,
        "usableDomains": usable,
        "ready": ready,
        "mailProvider": raw.and_then(|m| m.get("mailProvider")).and_then(Value::as_str).unwrap_or("cloudflare"),
        "temptf": temptf,
        "tempmailLol": {
            "apiKey": if lol_key_set { "••••••••" } else { "" },
            "apiKeySet": lol_key_set,
            "domain": lol_raw.and_then(|l| l.get("domain")).and_then(Value::as_str).unwrap_or(""),
            "community": lol_raw.and_then(|l| l.get("community")).and_then(Value::as_bool).unwrap_or(false),
        },
    });
    mask_mail_secrets(&mut out);
    out
}

fn save_mail_patch(state: &StandaloneState, provider: &str, patch: Value) -> Response {
    const SECRET_KEYS: &[&str] = &["cfApiToken", "cfGlobalKey", "inboxSecret", "apiKey"];
    let Some(patch_obj) = patch.as_object() else {
        return bad_req("bad_json");
    };
    let mut out = Value::Null;
    let res = crate::storage::update_settings(&state.backend.state_dir, |settings| {
        let root = settings.as_object_mut().ok_or("corrupt_settings")?;
        let prov = root.entry(provider).or_insert_with(|| json!({}));
        if !prov.is_object() {
            *prov = json!({});
        }
        if let Some(prov_obj) = prov.as_object_mut() {
            let mail = prov_obj.entry("mail").or_insert_with(|| json!({}));
            if !mail.is_object() {
                *mail = json!({});
            }
            if let Some(mail_obj) = mail.as_object_mut() {
                for (k, v) in patch_obj {
                    if SECRET_KEYS.contains(&k.as_str()) && v.as_str() == Some("••••••••") {
                        continue;
                    }
                    if k == "tempmailLol"
                        && let Some(new_lol) = v.as_object()
                    {
                        let lol = mail_obj.entry("tempmailLol").or_insert_with(|| json!({}));
                        if !lol.is_object() {
                            *lol = json!({});
                        }
                        if let Some(lol_obj) = lol.as_object_mut() {
                            for (lk, lv) in new_lol {
                                if lk == "apiKey" && lv.as_str() == Some("••••••••") {
                                    continue;
                                }
                                if lk == "clearApiKey" && lv.as_bool() == Some(true) {
                                    lol_obj.insert("apiKey".into(), json!(""));
                                    continue;
                                }
                                lol_obj.insert(lk.clone(), lv.clone());
                            }
                        }
                        continue;
                    }
                    if k == "domains"
                        && let Some(new_arr) = v.as_array()
                    {
                        let old_domains = mail_obj
                            .get("domains")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let merged: Vec<Value> = new_arr
                            .iter()
                            .map(|item| {
                                let Some(mut obj) = item.as_object().cloned() else {
                                    return item.clone();
                                };
                                let dom = obj
                                    .get("domain")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .trim()
                                    .to_ascii_lowercase();
                                if let Some(prev) = old_domains
                                    .iter()
                                    .find(|p| {
                                        p.get("domain")
                                            .and_then(Value::as_str)
                                            .map(str::to_ascii_lowercase)
                                            .as_deref()
                                            == Some(dom.as_str())
                                    })
                                    .and_then(Value::as_object)
                                {
                                    for pk in [
                                        "delivery",
                                        "deliveryFingerprint",
                                        "routingStatus",
                                        "zoneId",
                                        "catchAllTag",
                                        "lastCheckedAt",
                                    ] {
                                        if !obj.contains_key(pk)
                                            && let Some(pv) = prev.get(pk)
                                        {
                                            obj.insert(pk.to_owned(), pv.clone());
                                        }
                                    }
                                }
                                Value::Object(obj)
                            })
                            .collect();
                        mail_obj.insert("domains".into(), Value::Array(merged));
                        continue;
                    }
                    mail_obj.insert(k.clone(), v.clone());
                }
            }
        }
        out = public_mail_snapshot(provider, settings);
        Ok::<_, &'static str>(())
    });
    match res {
        Ok(Ok(())) => ok_json(out),
        Ok(Err(e)) => bad_req(e),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bad_req("no_settings"),
        Err(_) => super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed" }),
        ),
    }
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    match (method, path) {
        (&Method::GET, "/admin/zai") => {
            Some(ok_json(super::native_zai_balance::zai_summary(state)))
        }
        (&Method::GET, "/admin/freebuff") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(freebuff_snapshot(state, &settings)))
        }
        (&Method::GET, "/admin/deepai") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(deepai_snapshot(state, &settings)))
        }
        (&Method::GET, "/admin/qwenwork/accounts") => Some(provider_summary(state, "qwenwork")),
        (&Method::GET, "/admin/workbuddy/accounts") => Some(provider_summary(state, "workbuddy")),
        (&Method::POST, "/admin/qwenwork/accounts")
        | (&Method::POST, "/admin/workbuddy/accounts") => {
            let provider = if path.contains("workbuddy") {
                "workbuddy"
            } else {
                "qwenwork"
            };
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let action = val.get("action").and_then(Value::as_str).unwrap_or("list");
            if let Some(resp) =
                super::native_qw_wb_live::handle_async_action(state, provider, action, &val).await
            {
                return Some(resp);
            }
            Some(super::native_qw_wb_accounts::handle_accounts_action(
                state, provider, &val,
            ))
        }
        (&Method::POST, "/admin/zai/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(save_provider_settings(state, "zai", v))
        }
        (&Method::POST, "/admin/freebuff/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(save_freebuff_settings(state, v))
        }
        (&Method::POST, "/admin/deepai/settings") => {
            let v = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(save_provider_settings(state, "deepai", v))
        }
        (&Method::POST, "/admin/zai/export") | (&Method::POST, "/admin/zai/export-all") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let want_id = if path.ends_with("/export") {
                val.get("id").and_then(Value::as_str).filter(|s| !s.is_empty())
            } else {
                None
            };
            Some(super::native_zai_import::export_zai_account(state, want_id))
        }
        (&Method::POST, "/admin/freebuff/export") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(
                match account_store::export_accounts(&settings, "freebuff") {
                    Ok(out) => account_store::no_store_json(StatusCode::OK, out),
                    Err(e) => bad_req(e),
                },
            )
        }
        (&Method::POST, "/admin/zai/import") | (&Method::POST, "/admin/zai/import-bulk") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(super::native_zai_import::import_zai_accounts(state, &val))
        }
        (&Method::POST, "/admin/freebuff/import") => {
            let provider = "freebuff";
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let mut count = 0usize;
            let mut skipped = 0usize;
            let mut duplicates = 0usize;
            let mut snap_for_pool = Value::Null;
            let res = crate::storage::update_settings(&state.backend.state_dir, |settings| {
                if let Some(arr) = val
                    .get("accounts")
                    .or_else(|| val.get("tokens"))
                    .and_then(Value::as_array)
                {
                    for item in arr {
                        if let Some(obj) = item.as_object() {
                            if account_store::upsert_account_auto_id(settings, provider, obj)
                                .is_ok()
                            {
                                count += 1;
                            } else {
                                skipped += 1;
                            }
                        } else if let Some(s) = item.as_str() {
                            let parsed = native_provider_import::parse_bulk_accounts(s, provider);
                            skipped += parsed.skipped;
                            duplicates += parsed.duplicates;
                            for acct in &parsed.accounts {
                                if account_store::upsert_account_auto_id(settings, provider, acct)
                                    .is_ok()
                                {
                                    count += 1;
                                }
                            }
                        }
                    }
                } else {
                    let raw = val
                        .get("raw")
                        .or_else(|| val.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let parsed = native_provider_import::parse_bulk_accounts(raw, provider);
                    skipped = parsed.skipped;
                    duplicates = parsed.duplicates;
                    for acct in &parsed.accounts {
                        if account_store::upsert_account_auto_id(settings, provider, acct).is_ok() {
                            count += 1;
                        }
                    }
                }
                snap_for_pool = settings.clone();
                Ok::<_, &'static str>(())
            });
            match res {
                Ok(Ok(())) => {
                    if let Some(pool) = pool_for(state, provider) {
                        account_store::sync_into_pool(&snap_for_pool, provider, pool);
                    }
                    let extra = json!({
                        "ok": true,
                        "imported": count,
                        "added": count,
                        "updated": 0,
                        "skipped": skipped,
                        "duplicates": duplicates,
                        "failed": skipped,
                    });
                    if provider == "freebuff" {
                        Some(ok_json(merge_snapshot(
                            freebuff_snapshot(state, &snap_for_pool),
                            extra,
                        )))
                    } else {
                        let accounts =
                            account_store::list_public(&snap_for_pool, provider).unwrap_or_default();
                        let ready = pool_for(state, provider).map_or(0, |p| p.ready_count(now_ms()));
                        Some(ok_json(merge_snapshot(
                            json!({
                                "accounts": accounts,
                                "pool": { "total": accounts.len(), "ready": ready },
                            }),
                            extra,
                        )))
                    }
                }
                Ok(Err(e)) => Some(bad_req(e)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(bad_req("no_settings")),
                Err(_) => Some(bad_req("save_failed")),
            }
        }
        (&Method::POST, "/admin/zai/remove")
        | (&Method::POST, "/admin/freebuff/remove")
        | (&Method::POST, "/admin/deepai/remove") => {
            let provider = if path.contains("freebuff") {
                "freebuff"
            } else if path.contains("deepai") {
                "deepai"
            } else {
                "zai"
            };
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let id = val.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let mut snap_for_pool = Value::Null;
            let res = crate::storage::update_settings(&state.backend.state_dir, |settings| {
                account_store::delete_account(settings, provider, &id)?;
                snap_for_pool = settings.clone();
                Ok::<_, &'static str>(())
            });
            match res {
                Ok(Ok(())) => {
                    if let Some(pool) = pool_for(state, provider) {
                        account_store::sync_into_pool(&snap_for_pool, provider, pool);
                    }
                    Some(ok_json(json!({ "ok": true })))
                }
                Ok(Err(e)) => Some(bad_req(e)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(bad_req("no_settings")),
                Err(_) => Some(bad_req("save_failed")),
            }
        }
        (&Method::POST, "/admin/freebuff/add") | (&Method::POST, "/admin/deepai/add") => {
            let provider = if path.contains("freebuff") {
                "freebuff"
            } else {
                "deepai"
            };
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let Some(obj) = val.as_object() else {
                return Some(bad_req("bad_json"));
            };
            let mut saved = Value::Null;
            let mut snap_for_pool = Value::Null;
            let res = crate::storage::update_settings(&state.backend.state_dir, |settings| {
                saved = account_store::upsert_account_auto_id(settings, provider, obj)?;
                snap_for_pool = settings.clone();
                Ok::<_, &'static str>(())
            });
            match res {
                Ok(Ok(())) => {
                    if let Some(pool) = pool_for(state, provider) {
                        account_store::sync_into_pool(&snap_for_pool, provider, pool);
                    }
                    let extra = json!({
                        "ok": true,
                        "id": saved.get("id").cloned().unwrap_or(json!("")),
                    });
                    let snap = if provider == "freebuff" {
                        freebuff_snapshot(state, &snap_for_pool)
                    } else {
                        deepai_snapshot(state, &snap_for_pool)
                    };
                    Some(ok_json(merge_snapshot(snap, extra)))
                }
                Ok(Err(e)) => Some(bad_req(e)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(bad_req("no_settings")),
                Err(_) => Some(bad_req("save_failed")),
            }
        }
        (&Method::GET, "/admin/zai/availability") => {
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(super::native_zai_balance::zai_availability(
                &settings,
                &state.providers.zai.pool,
                now_ms(),
            )))
        }
        (&Method::GET, "/admin/freebuff/availability")
        | (&Method::GET, "/admin/deepai/availability") => {
            let provider = if path.contains("freebuff") {
                "freebuff"
            } else {
                "deepai"
            };
            let ready = pool_for(state, provider).map_or(0, |p| p.ready_count(now_ms()));
            let total = pool_for(state, provider).map_or(0, |p| p.total_count());
            Some(ok_json(
                json!({ "provider": provider, "ready": ready, "total": total }),
            ))
        }
        (&Method::POST, "/admin/zai/purge-drained") => {
            let val = read_json(body).await.unwrap_or(json!({}));
            let include_dead = val.get("includeDead").and_then(Value::as_bool).unwrap_or(false);
            let reviewed: Option<std::collections::HashSet<String>> = val
                .get("reviewed")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
            let mut removed = 0usize;
            let mut unknown_kept = 0usize;
            let mut snap_for_pool = Value::Null;
            let res = crate::storage::update_settings(&state.backend.state_dir, |settings| {
                if let Some(arr) = settings
                    .get_mut("zai")
                    .and_then(|z| z.get_mut("accounts"))
                    .and_then(Value::as_array_mut)
                {
                    let now = now_ms();
                    let before = arr.len();
                    arr.retain(|a| {
                        let id = a.get("id").and_then(Value::as_str).unwrap_or("");
                        let checked = a.get("checkedAt").and_then(Value::as_u64).unwrap_or(0) > 0;
                        let exceeded = a.get("exceeded").and_then(Value::as_bool).unwrap_or(false);
                        let dead = a.get("suspended").and_then(Value::as_bool).unwrap_or(false)
                            || a.get("deathReason").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
                        let q = super::native_zai_balance::ensure_account_quotas(a, now);
                        let zero_quota = q.as_object().is_some_and(|m| {
                            !m.is_empty()
                                && m.values().all(|v| {
                                    v.get("total").and_then(Value::as_i64).unwrap_or(0) > 0
                                        && v.get("remaining").and_then(Value::as_i64).unwrap_or(0) <= 0
                                })
                        });
                        let candidate = exceeded || zero_quota || (include_dead && dead);
                        let drop_it = match &reviewed {
                            Some(set) => candidate && set.contains(id),
                            None => candidate,
                        };
                        if !drop_it && !checked && a.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
                            unknown_kept += 1;
                        }
                        !drop_it
                    });
                    removed = before - arr.len();
                }
                snap_for_pool = settings.clone();
                Ok::<_, &'static str>(())
            });
            match res {
                Ok(Ok(())) => {
                    account_store::sync_into_pool(&snap_for_pool, "zai", &state.providers.zai.pool);
                    Some(ok_json(json!({
                        "ok": true,
                        "removed": removed,
                        "count": removed,
                        "unknownStateKept": unknown_kept,
                    })))
                }
                Ok(Err(e)) => Some(bad_req(e)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(bad_req("no_settings")),
                Err(_) => Some(bad_req("save_failed")),
            }
        }
        (&Method::GET, "/admin/zai/mail") | (&Method::GET, "/admin/qwenwork/mail") => {
            let provider = if path.contains("qwenwork") {
                "qwenwork"
            } else {
                "zai"
            };
            let settings =
                crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
            Some(ok_json(public_mail_snapshot(provider, &settings)))
        }
        (&Method::POST, "/admin/zai/mail") | (&Method::POST, "/admin/qwenwork/mail") => {
            let provider = if path.contains("qwenwork") {
                "qwenwork"
            } else {
                "zai"
            };
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            Some(save_mail_patch(state, provider, val))
        }
        _ => {
            if path.starts_with("/admin/zai/") {
                return super::native_zai_routes::try_handle(state, method, path, body).await;
            }
            if path.starts_with("/admin/freebuff/") {
                return super::native_freebuff_routes::try_handle(state, method, path, body).await;
            }
            if path.starts_with("/admin/deepai/")
                || path.starts_with("/admin/qwenwork/")
                || path.starts_with("/admin/workbuddy/")
            {
                return super::native_deepai_qwen_routes::try_handle(state, method, path, body)
                    .await;
            }
            None
        }
    }
}
