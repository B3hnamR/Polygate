//! Shared DeepAI desktop credential discovery (`app-status` and `import-app`).
//! Matches `backend/providers/deepai/auth.ts` (`$T3CODE_HOME`, `$DEEPAI_CODE_HOME`, `~/.deepai-code`).
use super::account_store;
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::path::PathBuf;

pub fn effective_deepai_lane(settings: &Value) -> String {
    for ptr in ["/deepai/lane", "/deepai/settings/lane", "/deepai/detectedLane"] {
        if let Some(s) = settings
            .pointer(ptr)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return s.to_owned();
        }
    }
    "9".to_owned()
}

pub fn parse_json_f64(v: Option<&Value>) -> Option<f64> {
    let val = v?;
    if let Some(n) = val.as_f64() {
        return n.is_finite().then_some(n);
    }
    if let Some(s) = val.as_str() {
        let t = s.trim();
        if !t.is_empty()
            && let Ok(n) = t.parse::<f64>()
            && n.is_finite()
        {
            return Some(n);
        }
    }
    None
}

pub fn parse_refresh_at_ms(v: Option<&Value>) -> u64 {
    let Some(val) = v else {
        return 0;
    };
    if let Some(n) = val.as_u64() {
        return if n > 0 && n < 1_000_000_000_000 {
            n.saturating_mul(1000)
        } else {
            n
        };
    }
    if let Some(s) = val.as_str() {
        let t = s.trim();
        if t.is_empty() {
            return 0;
        }
        let has_tz = t.ends_with('Z')
            || t.ends_with('z')
            || (t.len() > 6
                && matches!(t.as_bytes()[t.len() - 6], b'+' | b'-')
                && t.as_bytes()[t.len() - 3] == b':');
        let normalized = if has_tz {
            t.to_owned()
        } else {
            format!("{t}Z")
        };
        if let Some(ms) = super::native_zai_client::parse_rfc3339_ms(&normalized) {
            return ms;
        }
    }
    0
}

pub fn find_deepai_credentials(explicit: Option<PathBuf>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p);
    } else {
        for var in ["T3CODE_HOME", "DEEPAI_CODE_HOME"] {
            if let Some(base) = std::env::var_os(var).filter(|v| !v.is_empty()) {
                let b = PathBuf::from(base);
                for sub in [".", "userdata/secrets", "secrets", "dev", "dev/secrets"] {
                    candidates.push(b.join(sub).join("deepai-account.bin"));
                }
            }
        }
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            let b = PathBuf::from(home).join(".deepai-code");
            for sub in [".", "userdata/secrets", "secrets", "dev", "dev/secrets"] {
                candidates.push(b.join(sub).join("deepai-account.bin"));
            }
        }
        if let Some(app) = std::env::var_os("APPDATA") {
            candidates.push(
                PathBuf::from(app)
                    .join("DeepAI Code")
                    .join("deepai-account.bin"),
            );
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub fn app_status(state: &StandaloneState) -> Response {
    let hit = find_deepai_credentials(None);
    let mut username = String::new();
    let mut is_pro = false;
    if let Some(ref p) = hit
        && let Ok(raw) = std::fs::read_to_string(p)
        && let Ok(doc) = serde_json::from_str::<Value>(&raw)
    {
        username = doc
            .get("username")
            .or_else(|| doc.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        is_pro = doc
            .get("is_pro")
            .or_else(|| doc.get("isPro"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    }
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ok": true,
            "found": hit.is_some(),
            "path": hit.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "username": username,
            "isPro": is_pro,
            "accounts": state.providers.deepai.pool.total_count(),
        }),
    )
}

pub fn import_app(state: &StandaloneState, val: &Value) -> Response {
    let explicit = val
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let Some(file) = find_deepai_credentials(explicit) else {
        return super::direct::json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "DeepAI desktop credentials were not found on this machine." }),
        );
    };
    let Ok(raw) = std::fs::read_to_string(&file) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Could not read DeepAI credentials file" }),
        );
    };
    let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid JSON in DeepAI credentials file" }),
        );
    };
    let api_key = doc
        .get("api_key")
        .or_else(|| doc.get("apiKey"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if api_key.is_empty() {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "No DeepAI API key found in credentials file" }),
        );
    }
    let name = doc
        .get("username")
        .or_else(|| doc.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("DeepAI");
    let is_pro = doc
        .get("is_pro")
        .or_else(|| doc.get("isPro"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let Some(mut settings) = crate::storage::load_settings(&state.backend.state_dir) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": "no_settings" }),
        );
    };
    let existing_id = settings
        .get("deepai")
        .and_then(|d| d.get("accounts"))
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|a| a.get("apiKey").and_then(Value::as_str) == Some(api_key))
                .and_then(|a| a.get("id").and_then(Value::as_str))
                .map(str::to_owned)
        });
    let mut acct = serde_json::Map::new();
    acct.insert(
        "id".into(),
        json!(existing_id.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string())),
    );
    acct.insert("name".into(), json!(name));
    acct.insert("apiKey".into(), json!(api_key));
    acct.insert("isPro".into(), json!(is_pro));
    acct.insert("enabled".into(), json!(true));
    if let Err(e) = account_store::upsert_account(&mut settings, "deepai", &acct) {
        return super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": e }));
    }
    let snap = settings.clone();
    if crate::storage::save_settings(&state.backend.state_dir, settings).is_err() {
        return super::direct::json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "save_failed" }),
        );
    }
    account_store::sync_into_pool(&snap, "deepai", &state.providers.deepai.pool);
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "ok": true,
            "imported": true,
            "path": file.to_string_lossy(),
        }),
    )
}

/// Probes one or all enabled DeepAI accounts against `GET /deepai_code/theos` through the configured exit.
pub async fn probe_accounts(
    state: &StandaloneState,
    target_id: Option<&str>,
    now: u64,
) -> Response {
    let mut settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let base = settings
        .pointer("/deepai/origin")
        .or_else(|| settings.pointer("/deepai/baseUrl"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("https://api.deepai.org")
        .trim()
        .trim_end_matches('/')
        .replace("https://api2.deepai.org", "https://api.deepai.org");
    let mut lane = effective_deepai_lane(&settings);
    let before=settings["deepai"].clone();
    let mut detected_lane_update: Option<String> = None;
    let route_id = settings
        .pointer("/deepai/routeId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let exit = match super::native_exit_resolver::resolve_manual_exit(
        &settings, route_id.as_deref(), &state.proxies, now,
    ) {
        Ok((_, exit)) => exit,
        Err(message) => return super::direct::json_response(StatusCode::SERVICE_UNAVAILABLE, json!({"ok":false,"error":message})),
    };
    let theos_url = super::native_deepai_stream::deepai_model_url(&base, "/theos");
    let mut probed = 0usize;
    let mut ok_count = 0usize;
    let mut failed = 0usize;
    if let Some(arr) = settings
        .get_mut("deepai")
        .and_then(|d| d.get_mut("accounts"))
        .and_then(Value::as_array_mut)
    {
        for acct in arr.iter_mut() {
            let id = acct.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let enabled = acct.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            if !enabled || target_id.is_some_and(|t| t != id) {
                continue;
            }
            let key = acct
                .get("apiKey")
                .or_else(|| acct.get("accessToken"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if key.is_empty() {
                continue;
            }
            let machine_id = acct
                .get("machineId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let check_in_nonce = acct
                .get("checkInNonce")
                .and_then(Value::as_str)
                .map(str::to_owned);
            probed += 1;
            let mut retried_lane = false;
            loop {
                let Ok(req) = super::native_exit_resolver::request_for_exit(
                    &state.backend.client,
                    &exit,
                    reqwest::Method::GET,
                    &theos_url,
                ) else {
                    failed += 1;
                    break;
                };
                let headers = super::native_deepai_stream::build_deepai_headers(
                    &key,
                    &lane,
                    machine_id.as_deref(),
                    None,
                    None,
                    check_in_nonce.as_deref(),
                    true,
                );
                match req
                    .headers(headers)
                    .timeout(std::time::Duration::from_secs(15))
                    .send()
                    .await
                {
                    Ok(resp) if resp.status().is_success() => {
                        ok_count += 1;
                        let data: Value = resp.json().await.unwrap_or(json!({}));
                        if let Some(lv) = data
                            .get("lane_version")
                            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                        {
                            let cur_n = lane.parse::<u64>().unwrap_or(0);
                            if lv > cur_n {
                                lane = lv.to_string();
                                detected_lane_update = Some(lane.clone());
                            }
                        }
                        if let Some(obj) = acct.as_object_mut() {
                            let balance = parse_json_f64(data.get("balance"))
                                .or_else(|| parse_json_f64(data.get("remaining")));
                            let granted = parse_json_f64(data.get("granted"));
                            let raw_refresh = data
                                .get("refresh_at")
                                .or_else(|| data.get("refreshAt"));
                            let refresh_ms = parse_refresh_at_ms(raw_refresh);
                            let refresh_iso = raw_refresh
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .unwrap_or_default();
                            if balance.is_some() || granted.is_some() || refresh_ms > 0 {
                                let rem = balance.unwrap_or(0.0);
                                obj.insert(
                                    "theos".into(),
                                    json!({
                                        "balance": rem,
                                        "remaining": rem,
                                        "granted": granted.unwrap_or(rem),
                                        "refreshAt": if !refresh_iso.is_empty() { json!(refresh_iso) } else { json!(refresh_ms) },
                                        "refreshAtMs": refresh_ms,
                                        "checkedAt": now,
                                    }),
                                );
                            }
                            if let Some(lv) = data.get("lane_version") {
                                obj.insert("laneVersion".into(), lv.clone());
                            }
                            if let Some(pro) = data
                                .get("is_pro")
                                .or_else(|| data.get("isPro"))
                                .and_then(Value::as_bool)
                            {
                                obj.insert("isPro".into(), json!(pro));
                            }
                            let ci_val = data.get("check_in").or_else(|| data.get("checkIn"));
                            if let Some(ci_obj) = ci_val.and_then(Value::as_object) {
                                if let Some(nonce) = ci_obj
                                    .get("nonce")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                {
                                    obj.insert("checkInNonce".into(), json!(nonce));
                                }
                                if let Some(secs) = ci_obj.get("seconds").and_then(Value::as_u64) {
                                    obj.insert("checkInSeconds".into(), json!(secs));
                                }
                            } else if let Some(nonce) = ci_val
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                obj.insert("checkInNonce".into(), json!(nonce));
                            }
                            obj.insert("ackedAt".into(), json!(now));
                            obj.insert("checkInAt".into(), json!(now));
                            obj.insert("status".into(), json!("ok"));
                            obj.remove("lastError");
                            if balance.is_some_and(|b| b > 0.0) {
                                obj.insert("quotaUntil".into(), json!(0));
                            }
                        }
                        break;
                    }
                    Ok(resp) => {
                        let st = resp.status().as_u16();
                        let text = resp.text().await.unwrap_or_default();
                        let err_code = serde_json::from_str::<Value>(&text)
                            .ok()
                            .and_then(|v| {
                                v.pointer("/error/code")
                                    .or_else(|| v.get("code"))
                                    .and_then(Value::as_str)
                                    .map(|s| s.to_ascii_lowercase())
                            })
                            .unwrap_or_default();
                        if (st == 426 || err_code == "lane_version_unsupported") && !retried_lane {
                            retried_lane = true;
                            if let Ok(detected) = state
                                .providers
                                .deepai
                                .detect_lane_via_exit(&exit, &key, &lane, Some(&base))
                                .await
                                && detected != lane
                            {
                                lane = detected.clone();
                                detected_lane_update = Some(detected);
                                continue;
                            }
                        }
                        failed += 1;
                        if let Some(obj) = acct.as_object_mut() {
                            obj.insert("checkInAt".into(), json!(now));
                            if err_code == "social_login_required" {
                                obj.insert("status".into(), json!("blocked"));
                                obj.insert("lastError".into(), json!("social_login_required"));
                            } else if err_code == "check_in_refused" {
                                obj.insert("checkInLockedUntil".into(), json!(now + 6 * 3_600_000));
                                obj.insert("lastError".into(), json!("check_in_refused"));
                            } else {
                                obj.insert(
                                    "status".into(),
                                    json!(if st == 401 || st == 403 {
                                        "blocked"
                                    } else {
                                        "error"
                                    }),
                                );
                                obj.insert("lastError".into(), json!(format!("HTTP {st}")));
                            }
                        }
                        break;
                    }
                    Err(e) => {
                        failed += 1;
                        if let Some(obj) = acct.as_object_mut() {
                            obj.insert("checkInAt".into(), json!(now));
                            obj.insert("status".into(), json!("error"));
                            obj.insert("lastError".into(), json!(e.to_string()));
                        }
                        break;
                    }
                }
            }
        }
    }
    if let Some(dl) = detected_lane_update
        && let Some(obj) = settings
            .as_object_mut()
            .and_then(|r| r.entry("deepai").or_insert_with(|| json!({})).as_object_mut())
    {
        obj.insert("detectedLane".into(), json!(dl));
    }
    let snap=if probed==0 {settings} else {
        let Ok(updated)=super::native_merge::commit(&state.backend.state_dir,"deepai",&before,&settings["deepai"]) else{
            return super::direct::json_response(StatusCode::CONFLICT,json!({"error":"Could not merge account check. Refresh and retry."}));
        };
        updated
    };
    if probed>0 {
        account_store::sync_into_pool(&snap, "deepai", &state.providers.deepai.pool);
    }
    super::direct::json_response(
        StatusCode::OK,
        super::native_provider_snapshots::merge_snapshot(
            super::native_provider_snapshots::deepai_snapshot(state, &snap),
            json!({
                "ok": failed == 0,
                "probed": probed,
                "succeeded": ok_count,
                "failed": failed,
            }),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_deepai_lane_string_numbers_refresh_iso_and_omits_chat_checkin_headers() {
        let s = json!({ "deepai": { "lane": "", "detectedLane": "12" } });
        assert_eq!(effective_deepai_lane(&s), "12");
        assert_eq!(parse_json_f64(Some(&json!("15.5"))), Some(15.5));
        assert_eq!(parse_json_f64(Some(&json!(""))), None);
        assert!(parse_refresh_at_ms(Some(&json!("2026-12-25T00:00:00"))) > 1_700_000_000_000);
        let valid_nonce = "0123456789abcdef0123456789abcdef";
        let chat_h = super::super::native_deepai_stream::build_deepai_headers(
            "k",
            "12",
            None,
            None,
            None,
            Some(valid_nonce),
            false,
        );
        assert!(chat_h.get("x-deepai-code-check-in").is_none());
        let probe_h = super::super::native_deepai_stream::build_deepai_headers(
            "k",
            "12",
            None,
            None,
            None,
            Some(valid_nonce),
            true,
        );
        assert_eq!(
            probe_h
                .get("x-deepai-code-check-in")
                .and_then(|v| v.to_str().ok()),
            Some(valid_nonce)
        );
    }
}
