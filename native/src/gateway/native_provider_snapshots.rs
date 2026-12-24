//! Shared snapshot and probe helpers for DeepAI and Freebuff dashboard routes.
//! Keeps `native_provider_ui_routes.rs`, `native_deepai_qwen_routes.rs`, and
//! `native_freebuff_routes.rs` well under the 1,000-line ceiling while matching
//! the full response shapes expected by `src/providers/{deepai,freebuff}/`.
use super::account_store;
use super::native_server::StandaloneState;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Merges `extra` keys on top of `snapshot` (so snapshot keys provide full UI state
/// while endpoint-specific fields like `ok`, `rotated`, `publicKey`, or `result` stay present).
pub(super) fn merge_snapshot(mut snapshot: Value, extra: Value) -> Value {
    if let (Some(dst), Some(src)) = (snapshot.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    snapshot
}

pub(super) fn deepai_snapshot(state: &StandaloneState, settings: &Value) -> Value {
    let now = now_ms();
    let accounts = account_store::list_public(settings, "deepai").unwrap_or_default();
    let deepai = settings.get("deepai");
    let raw_accounts = deepai.and_then(|d| d.get("accounts")).and_then(Value::as_array);
    let mut cfg = deepai
        .and_then(|d| d.get("settings"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let detected_lane = deepai
        .and_then(|d| d.get("detectedLane"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let configured_lane = deepai
        .and_then(|d| d.get("lane"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            cfg.get("lane")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or("")
        .to_owned();
    let effective_lane = if !configured_lane.is_empty() {
        configured_lane.clone()
    } else if !detected_lane.is_empty() {
        detected_lane.clone()
    } else {
        "9".to_owned()
    };
    if let Some(cfg_obj) = cfg.as_object_mut() {
        cfg_obj.insert("detectedLane".into(), json!(detected_lane));
        cfg_obj.insert("effectiveLane".into(), json!(effective_lane));
        for k in ["origin", "lane", "routeId", "bodyCapMode", "proofMode"] {
            if let Some(v) = deepai.and_then(|d| d.get(k))
                && !cfg_obj.contains_key(k)
            {
                cfg_obj.insert(k.to_owned(), v.clone());
            }
        }
    }

    let total = accounts.len();
    let ready = state.providers.deepai.pool.ready_count(now);
    let mut enabled = 0usize;
    let mut degraded = 0usize;
    let mut blocked = 0usize;
    let mut quota_exhausted = 0usize;
    let mut total_theos = 0.0_f64;
    let mut total_granted = 0.0_f64;
    let mut known_theos = 0usize;
    let mut with_theos = 0usize;
    let mut next_refresh_at = 0_u64;

    if let Some(arr) = raw_accounts {
        for a in arr {
            let is_enabled = a.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            if is_enabled {
                enabled += 1;
            }
            let status = a.get("status").and_then(Value::as_str).unwrap_or("");
            let failures = a.get("failures").and_then(Value::as_u64).unwrap_or(0);
            if status == "blocked" {
                blocked += 1;
            }
            if is_enabled && (status == "degraded" || failures > 0) {
                degraded += 1;
            }
            let quota_until = a.get("quotaUntil").and_then(Value::as_u64).unwrap_or(0);
            let mut zero_rem = false;
            if let Some(theos) = a.get("theos").and_then(Value::as_object) {
                known_theos += 1;
                let rem = theos
                    .get("remaining")
                    .or_else(|| theos.get("balance"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let granted = theos.get("granted").and_then(Value::as_f64).unwrap_or(0.0);
                total_theos += rem;
                total_granted += granted;
                if rem > 0.0 {
                    with_theos += 1;
                } else {
                    zero_rem = true;
                }
                let refresh = theos
                    .get("refreshAt")
                    .or_else(|| theos.get("refresh_at"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if refresh > now && (next_refresh_at == 0 || refresh < next_refresh_at) {
                    next_refresh_at = refresh;
                }
            }
            if quota_until > now || zero_rem {
                quota_exhausted += 1;
            }
        }
    }

    json!({
        "provider": "deepai",
        "accounts": accounts,
        "pool": {
            "total": total,
            "enabled": enabled,
            "ready": ready,
            "cooling": total.saturating_sub(ready),
            "degraded": degraded,
            "blocked": blocked,
            "quotaExhausted": quota_exhausted,
            "totalTheos": total_theos,
            "availableTheos": total_theos,
            "totalGranted": total_granted,
            "knownTheosAccounts": known_theos,
            "withTheosAccounts": with_theos,
            "nextRefreshAt": next_refresh_at,
            "inFlightTotal": 0,
            "lane": effective_lane,
        },
        "settings": cfg,
        "ready": ready,
        "total": total,
    })
}

pub(super) fn freebuff_snapshot(state: &StandaloneState, settings: &Value) -> Value {
    let now = now_ms();
    let accounts = account_store::list_public(settings, "freebuff").unwrap_or_default();
    let cfg = super::native_qw_wb_accounts::public_freebuff_settings(settings);
    let ready = state.providers.freebuff.pool.ready_count(now);
    let total = accounts.len();
    let fb = settings.get("freebuff");
    let raw_accounts = fb.and_then(|f| f.get("accounts")).and_then(Value::as_array);
    let mut cookie_count = 0usize;
    let mut enabled_count = 0usize;
    let mut total_freebucks = 0.0_f64;
    let mut total_daily_remaining = 0.0_f64;
    let mut active_streaks = 0usize;
    if let Some(arr) = raw_accounts {
        for a in arr {
            if a.get("cookie")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
                || a.get("kind").and_then(Value::as_str) == Some("cookie")
            {
                cookie_count += 1;
            }
            if a.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
                enabled_count += 1;
            }
            total_freebucks += a
                .get("freebucksBalance")
                .or_else(|| a.get("freebucks"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            total_daily_remaining += a
                .get("dailyRemaining")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            if a.pointer("/streak/streak")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                > 0
            {
                active_streaks += 1;
            }
        }
    } else {
        enabled_count = total;
    }

    let cached_models: Vec<Value> = state
        .providers
        .freebuff
        .cached_models()
        .into_iter()
        .map(|mid| {
            json!({
                "id": mid,
                "name": mid,
                "displayName": mid,
                "catalogKey": mid,
                "availableNow": true,
                "multimodal": false,
                "source": "live",
            })
        })
        .collect();
    let pending = fb
        .and_then(|f| f.get("pending"))
        .cloned()
        .unwrap_or(Value::Null);
    let device_pub = fb
        .and_then(|f| f.get("deviceKey"))
        .and_then(|d| d.get("publicKey"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let pub_hint = if device_pub.len() > 12 {
        format!(
            "{}…{}",
            &device_pub[..6],
            &device_pub[device_pub.len() - 4..]
        )
    } else {
        device_pub.to_owned()
    };
    let ws_enabled = cfg
        .get("workspace")
        .and_then(|w| w.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ads_policy = fb
        .and_then(|f| f.get("adsPolicy"))
        .cloned()
        .unwrap_or(Value::Null);
    let ads_policy_at = fb
        .and_then(|f| f.get("adsPolicyAt"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    json!({
        "provider": "freebuff",
        "accounts": accounts,
        "pool": {
            "total": total,
            "enabled": enabled_count,
            "ready": ready,
            "cooling": total.saturating_sub(ready),
            "cookieCount": cookie_count,
            "bearerCount": total.saturating_sub(cookie_count),
            "totalFreebucks": total_freebucks,
            "totalDailyRemaining": total_daily_remaining,
            "activeStreaks": active_streaks,
            "workspaceEnabled": ws_enabled,
            "deviceWorkerRunning": false,
        },
        "settings": cfg,
        "models": cached_models,
        "login": state.providers.freebuff_login.status(),
        "deviceKey": {
            "available": true,
            "hasKey": !device_pub.is_empty(),
            "publicKeyHint": pub_hint,
            "publicKey": device_pub,
            "configured": !device_pub.is_empty(),
            "registrationsCount": 0,
        },
        "ads": {
            "requests": 0,
            "impressionsConfirmed": 0,
            "lastError": Value::Null,
            "policy": ads_policy,
            "lastPolicyAt": ads_policy_at,
        },
        "pending": pending,
        "deviceWorker": {
            "running": false,
            "state": "stopped",
            "startedAt": 0,
            "sessionIdMasked": "",
            "operationsHandled": 0,
            "lastEventAt": 0,
            "lastError": "",
            "cwd": "",
        },
        "ready": ready,
        "total": total,
    })
}

pub(super) async fn probe_freebuff_accounts(
    state: &StandaloneState,
    target_id: Option<&str>,
    now: u64,
) -> Value {
    let mut settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let base = settings
        .pointer("/freebuff/baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("https://www.codebuff.com")
        .trim_end_matches('/')
        .to_owned();
    let route_id = settings
        .pointer("/freebuff/routeId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let exit =
        super::native_exit_resolver::resolve_exit(&settings, route_id.as_deref(), &state.proxies, now)
            .map(|(_, e)| e)
            .unwrap_or(super::compatible_exit::Exit::Direct {});

    let mut probed = 0usize;
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    if let Some(arr) = settings
        .get_mut("freebuff")
        .and_then(|f| f.get_mut("accounts"))
        .and_then(Value::as_array_mut)
    {
        for acct in arr.iter_mut() {
            let id = acct.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let enabled = acct.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            if !enabled || target_id.is_some_and(|t| t != id) {
                continue;
            }
            let kind = acct
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("bearer")
                .to_owned();
            let token = acct.get("token").and_then(Value::as_str).unwrap_or("").to_owned();
            let cookie = acct.get("cookie").and_then(Value::as_str).unwrap_or("").to_owned();
            let is_cookie = kind == "cookie";
            if (is_cookie && cookie.is_empty()) || (!is_cookie && token.is_empty()) {
                continue;
            }
            probed += 1;
            let me_url = if is_cookie {
                format!("{base}/api/v1/me?fields=id,email")
            } else {
                format!("{base}/api/v1/me?fields=id,email,discord_id")
            };
            let Ok(mut req) = super::native_exit_resolver::request_for_exit(
                &state.backend.client,
                &exit,
                reqwest::Method::GET,
                &me_url,
            ) else {
                failed += 1;
                continue;
            };
            req = if is_cookie {
                req.header("cookie", &cookie)
            } else {
                req.bearer_auth(&token).header("x-codebuff-api-key", &token)
            };
            match req.timeout(std::time::Duration::from_secs(12)).send().await {
                Ok(resp) if resp.status().is_success() => {
                    succeeded += 1;
                    let me: Value = resp.json().await.unwrap_or(json!({}));
                    if let Some(obj) = acct.as_object_mut() {
                        if let Some(uid) = me.get("id").and_then(Value::as_str) {
                            obj.insert("userId".into(), json!(uid));
                        }
                        if let Some(em) = me.get("email").and_then(Value::as_str) {
                            obj.insert("email".into(), json!(em));
                        }
                        obj.insert("status".into(), json!("ok"));
                        obj.insert("checkedAt".into(), json!(now));
                        obj.remove("lastError");
                    }
                    if !is_cookie {
                        for ep in ["/api/v1/freebuff/streak", "/api/v1/freebuff/balance"] {
                            if let Ok(r) = super::native_exit_resolver::request_for_exit(
                                &state.backend.client,
                                &exit,
                                reqwest::Method::GET,
                                &format!("{base}{ep}"),
                            ) && let Ok(resp2) = r
                                .bearer_auth(&token)
                                .header("x-codebuff-api-key", &token)
                                .timeout(std::time::Duration::from_secs(8))
                                .send()
                                .await
                                && resp2.status().is_success()
                                && let Ok(extra) = resp2.json::<Value>().await
                                && let Some(obj) = acct.as_object_mut()
                            {
                                if ep.ends_with("/streak") && extra.is_object() {
                                    obj.insert("streak".into(), extra);
                                } else {
                                    if let Some(bal) = extra
                                        .get("freebucksBalance")
                                        .or_else(|| extra.get("balance"))
                                        .or_else(|| extra.pointer("/wallet/balance"))
                                        .and_then(Value::as_f64)
                                    {
                                        obj.insert("freebucksBalance".into(), json!(bal));
                                    }
                                    if let Some(rem) = extra
                                        .get("dailyRemaining")
                                        .or_else(|| extra.pointer("/daily/remaining"))
                                        .and_then(Value::as_f64)
                                    {
                                        obj.insert("dailyRemaining".into(), json!(rem));
                                    }
                                    if extra.is_object() {
                                        obj.insert("freebucks".into(), extra);
                                    }
                                }
                            }
                        }
                    }
                }
                Ok(resp) => {
                    failed += 1;
                    let st = resp.status().as_u16();
                    if let Some(obj) = acct.as_object_mut() {
                        obj.insert("checkedAt".into(), json!(now));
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
                Err(e) => {
                    failed += 1;
                    if let Some(obj) = acct.as_object_mut() {
                        obj.insert("checkedAt".into(), json!(now));
                        obj.insert("status".into(), json!("error"));
                        obj.insert("lastError".into(), json!(e.to_string()));
                    }
                }
            }
        }
    }
    let snap = settings.clone();
    if probed > 0 && crate::storage::save_settings(&state.backend.state_dir, settings).is_ok() {
        account_store::sync_into_pool(&snap, "freebuff", &state.providers.freebuff.pool);
    }
    merge_snapshot(
        freebuff_snapshot(state, &snap),
        json!({
            "ok": failed == 0,
            "probed": probed,
            "succeeded": succeeded,
            "failed": failed,
        }),
    )
}
