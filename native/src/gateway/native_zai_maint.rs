//! Native Z.ai background maintenance loop (WorkOS `/authenticate` token refresh +
//! balance poll) and daily claim scheduler.
//! Faithfully mirrors `backend/providers/zai/auth.ts:876-1016` and `claims.ts:972-1045`.
use super::account_store;
use super::compatible_exit::Exit;
use super::native_server::StandaloneState;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_WORKOS_ISSUER: &str = "https://api.workos.com/user_management";
const DEFAULT_REFRESH_LEAD_SEC: u64 = 600;
const DEFAULT_BALANCE_POLL_SEC: u64 = 120;
const DEFAULT_UTC_OFFSET_HOURS: f64 = 8.0;
const DEFAULT_DAILY_TIME: &str = "19:02";
const DEFAULT_SCHEDULER_RETRY_MS: u64 = 15 * 60_000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn parse_daily_time(raw: Option<&str>) -> (u32, u32, String) {
    let s = raw.unwrap_or(DEFAULT_DAILY_TIME).trim();
    let mut parts = s.split(':');
    let h = parts
        .next()
        .and_then(|p| p.trim().parse::<u32>().ok())
        .filter(|&v| v < 24);
    let m = parts
        .next()
        .and_then(|p| p.trim().parse::<u32>().ok())
        .filter(|&v| v < 60);
    if let (Some(hh), Some(mm)) = (h, m)
        && parts.next().is_none()
    {
        (hh, mm, format!("{hh:02}:{mm:02}"))
    } else {
        (19, 2, DEFAULT_DAILY_TIME.to_owned())
    }
}

/// Converts UTC millis + offset hours into `(YYYY-MM-DD, hour, minute)` using Howard Hinnant's civil date algorithm.
pub fn local_date_parts(now_ms: u64, utc_offset_hours: f64) -> (String, u32, u32) {
    let shift_ms = (utc_offset_hours * 3_600_000.0).round() as i64;
    let total_secs = (now_ms as i64 + shift_ms).div_euclid(1000);
    let days = total_secs.div_euclid(86_400);
    let tod = total_secs.rem_euclid(86_400) as u32;
    let hour = tod / 3600;
    let minute = (tod % 3600) / 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (format!("{year:04}-{m:02}-{d:02}"), hour, minute)
}

fn workos_roots(issuer: &str) -> Vec<String> {
    let trimmed = issuer.trim().trim_end_matches('/');
    let mut roots = Vec::new();
    if !trimmed.is_empty() {
        let stripped = if let Some(idx) = trimmed.rfind("/client_") {
            &trimmed[..idx]
        } else {
            trimmed
        };
        if !stripped.is_empty() {
            roots.push(stripped.to_owned());
        }
        if stripped != trimmed {
            roots.push(trimmed.to_owned());
        }
    }
    if !roots.iter().any(|r| r == DEFAULT_WORKOS_ISSUER) {
        roots.push(DEFAULT_WORKOS_ISSUER.to_owned());
    }
    roots
}

/// Refreshes a single Z.ai account's WorkOS access token when expiring or forced.
pub async fn refresh_account_token(
    state: &StandaloneState,
    exit: &Exit,
    account_id: &str,
    force: bool,
    now: u64,
) -> bool {
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    if settings
        .pointer("/zai/allowTokenRefresh")
        .and_then(Value::as_bool)
        == Some(false)
    {
        return false;
    }
    let lead_ms = settings
        .pointer("/zai/refreshLeadSec")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_REFRESH_LEAD_SEC)
        * 1000;
    let Some(acct) = settings
        .pointer("/zai/accounts")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|a| a.get("id").and_then(Value::as_str) == Some(account_id))
        })
        .cloned()
    else {
        return false;
    };
    let tok = acct
        .get("token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let exp = acct.get("expiresAt").and_then(Value::as_u64).unwrap_or(0);
    let valid = !tok.is_empty() && (exp == 0 || exp > now);
    if !force && valid && (exp == 0 || exp.saturating_sub(now) > lead_ms) {
        return true;
    }
    let refresh = acct
        .get("refreshToken")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .strip_prefix("workos:")
        .or_else(|| {
            acct.get("refreshToken")
                .and_then(Value::as_str)
                .map(str::trim)
        })
        .unwrap_or("")
        .to_owned();
    let claims = super::native_zai_client::decode_jwt_claims(&tok);
    let client_id = acct
        .get("clientId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| claims.get("client_id").and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_owned();
    if refresh.is_empty() || client_id.is_empty() {
        return false;
    }
    let issuer = acct
        .get("issuer")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| claims.get("iss").and_then(Value::as_str))
        .unwrap_or("");
    let roots = workos_roots(issuer);
    let mut response = None;
    for root in roots {
        let url = format!("{root}/authenticate");
        let Ok(req) = super::native_exit_resolver::request_for_exit(
            &state.backend.client,
            exit,
            reqwest::Method::POST,
            &url,
        ) else {
            return false;
        };
        match req
            .header("content-type", "application/json")
            .json(&json!({
                "client_id": client_id,
                "grant_type": "refresh_token",
                "refresh_token": refresh,
            }))
            .timeout(Duration::from_secs(20))
            .send()
            .await
        {
            Ok(resp) if resp.status().as_u16() == 404 => continue,
            Ok(resp) => {
                response = Some(resp);
                break;
            }
            Err(_) => return false,
        }
    }
    let Some(resp) = response else {
        return false;
    };
    let status = resp.status().as_u16();
    if matches!(status, 400 | 401 | 403) {
        // Spent or revoked grant: drop refreshToken under lock so concurrent writes are preserved.
        let mut updated_snap = None;
        let saved = crate::storage::update_settings(&state.backend.state_dir, |s| {
            if let Some(obj) = s
                .get_mut("zai")
                .and_then(|z| z.get_mut("accounts"))
                .and_then(Value::as_array_mut)
                .and_then(|arr| {
                    arr.iter_mut()
                        .find(|a| a.get("id").and_then(Value::as_str) == Some(account_id))
                })
                .and_then(Value::as_object_mut)
            {
                obj.remove("refreshToken");
                updated_snap = Some(s.clone());
            }
            Ok::<_, ()>(())
        });
        if let (Ok(Ok(())), Some(snap)) = (saved, updated_snap) {
            account_store::sync_into_pool(&snap, "zai", &state.providers.zai.pool);
        }
        return false;
    }
    if status >= 400 {
        return false;
    }
    let Ok(data) = resp.json::<Value>().await else {
        return false;
    };
    let Some(new_token) = data
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| s.split('.').count() == 3)
    else {
        return false;
    };
    let fresh = super::native_zai_client::decode_jwt_claims(new_token);
    let ident = fresh
        .get("user_id")
        .or_else(|| fresh.get("sub"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ident.is_empty() && ident != account_id.to_ascii_lowercase() {
        return false;
    }
    let stored_tok = if new_token.starts_with("workos:") {
        new_token.to_owned()
    } else {
        format!("workos:{new_token}")
    };
    let next_refresh = data
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&refresh)
        .to_owned();
    let new_exp = fresh
        .get("exp")
        .and_then(Value::as_f64)
        .map(|v| (v * 1000.0) as u64)
        .unwrap_or(0);
    let mut updated_snap = None;
    let saved = crate::storage::update_settings(&state.backend.state_dir, |s| {
        if let Some(obj) = s
            .get_mut("zai")
            .and_then(|z| z.get_mut("accounts"))
            .and_then(Value::as_array_mut)
            .and_then(|arr| {
                arr.iter_mut()
                    .find(|a| a.get("id").and_then(Value::as_str) == Some(account_id))
            })
            .and_then(Value::as_object_mut)
        {
            obj.insert("token".into(), json!(stored_tok));
            obj.insert("refreshToken".into(), json!(next_refresh));
            obj.insert("expiresAt".into(), json!(new_exp));
            obj.insert("clientId".into(), json!(client_id));
            obj.remove("problem");
            obj.insert("authStrikes".into(), json!(0));
            obj.insert("quotaStrikes".into(), json!(0));
            obj.insert("cooldownUntil".into(), json!(0));
            updated_snap = Some(s.clone());
        }
        Ok::<_, ()>(())
    });
    if let (Ok(Ok(())), Some(snap)) = (saved, updated_snap) {
        account_store::sync_into_pool(&snap, "zai", &state.providers.zai.pool);
        return true;
    }
    false
}

/// Evaluates whether the daily Z.ai claim schedule should trigger right now.
pub async fn tick_claim_scheduler(state: &StandaloneState, now: u64, force: bool) -> bool {
    static LAST_ATTEMPT_MS: AtomicU64 = AtomicU64::new(0);
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let sched = settings
        .pointer("/zai/claimSchedule")
        .or_else(|| settings.pointer("/zai/claimsSchedule"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let enabled = sched.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    if !force && !enabled {
        return false;
    }
    let (hour, minute, formatted) = parse_daily_time(sched.get("dailyTime").and_then(Value::as_str));
    let offset = sched
        .get("utcOffsetHours")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(DEFAULT_UTC_OFFSET_HOURS);
    let (date, local_h, local_m) = local_date_parts(now, offset);
    let last_date = sched.get("lastRunDate").and_then(Value::as_str).unwrap_or("");
    if !force {
        if last_date == date {
            return false;
        }
        if local_h < hour || (local_h == hour && local_m < minute) {
            return false;
        }
        let prev = LAST_ATTEMPT_MS.load(Ordering::Relaxed);
        if prev > 0 && now.saturating_sub(prev) < DEFAULT_SCHEDULER_RETRY_MS {
            return false;
        }
    }
    LAST_ATTEMPT_MS.store(now, Ordering::Relaxed);
    let resp = super::native_zai_batch::handle_claims_action(
        state,
        "start",
        &json!({ "forceDirect": true }),
    )
    .await;
    if !resp.status().is_success() {
        return false;
    }
    let _ = crate::storage::update_settings(&state.backend.state_dir, |s| {
        if let Some(root) = s.as_object_mut() {
            let zai = root.entry("zai").or_insert_with(|| json!({}));
            if let Some(z_obj) = zai.as_object_mut() {
                let cs = z_obj.entry("claimSchedule").or_insert_with(|| json!({}));
                if let Some(cs_obj) = cs.as_object_mut() {
                    cs_obj.insert("dailyTime".into(), json!(formatted));
                    cs_obj.insert("lastRunDate".into(), json!(date));
                    cs_obj.insert("lastRunAt".into(), json!(now));
                    cs_obj.insert("lastError".into(), json!(""));
                }
            }
        }
        Ok::<_, ()>(())
    });
    true
}

/// Spawns Z.ai's background maintenance (token refresh + balance poll) and daily claim scheduler.
pub fn spawn_zai_background_loops(state: StandaloneState) {
    let maint_state = state.clone();
    tokio::spawn(async move {
        let mut last_refresh = 0u64;
        let mut last_balance = 0u64;
        let running_refresh = AtomicBool::new(false);
        let running_balance = AtomicBool::new(false);
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            let settings =
                crate::storage::load_settings(&maint_state.backend.state_dir).unwrap_or(json!({}));
            let enabled = settings
                .get("providers")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter().any(|p| {
                        p.get("id").and_then(Value::as_str) == Some("zai")
                            && p.get("enabled").and_then(Value::as_bool).unwrap_or(true)
                    })
                });
            let ids: Vec<String> = settings
                .pointer("/zai/accounts")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|a| a.get("enabled").and_then(Value::as_bool).unwrap_or(true))
                        .filter_map(|a| a.get("id").and_then(Value::as_str).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            if !enabled || ids.is_empty() {
                continue;
            }
            let now = now_ms();
            if now.saturating_sub(last_refresh) >= 30_000
                && !running_refresh.swap(true, Ordering::SeqCst)
            {
                last_refresh = now;
                let prov_route = settings
                    .get("providers")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter()
                            .find(|p| p.get("id").and_then(Value::as_str) == Some("zai"))
                    })
                    .and_then(|p| p.get("routeId"))
                    .and_then(Value::as_str);
                let exit = super::native_exit_resolver::resolve_exit(
                    &settings,
                    prov_route,
                    &maint_state.proxies,
                    now,
                )
                .map(|(_, e)| e)
                .unwrap_or(Exit::Direct {});
                for id in &ids {
                    let _ = refresh_account_token(&maint_state, &exit, id, false, now_ms()).await;
                }
                running_refresh.store(false, Ordering::SeqCst);
            }
            let poll_ms = settings
                .pointer("/zai/balancePollSec")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_BALANCE_POLL_SEC)
                .max(10)
                * 1000;
            if now.saturating_sub(last_balance) >= poll_ms
                && !running_balance.swap(true, Ordering::SeqCst)
            {
                last_balance = now;
                let _ = super::native_zai_import::refresh_accounts(&maint_state, None, now_ms())
                    .await;
                running_balance.store(false, Ordering::SeqCst);
            }
        }
    });

    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let _ = tick_claim_scheduler(&state, now_ms(), false).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_daily_time_and_computes_local_date_parts() {
        assert_eq!(parse_daily_time(Some("07:05")), (7, 5, "07:05".into()));
        assert_eq!(parse_daily_time(Some("bad")), (19, 2, "19:02".into()));
        // 2026-12-21T20:30:00Z + 8h = 2026-12-22 04:30
        let ts = 1_797_885_000_000u64;
        let (d, h, m) = local_date_parts(ts, 8.0);
        assert_eq!(d, "2026-12-22");
        assert_eq!((h, m), (4, 30));
    }
}
