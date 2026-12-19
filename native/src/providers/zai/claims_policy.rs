//! Pure Z.ai claim plan/campaign rules, UTC weekend window math, and captcha data-URL checks.
//! Never receives account tokens, passwords, cookies, or returns image bytes.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

const DAY_MS: i64 = 86_400_000;
const WEEKEND_START_DAY: i64 = 6;
const WEEKEND_LENGTH_MS: i64 = 2 * DAY_MS;
const DEFAULT_DAILY_TIME: &str = "19:02";
const MAX_CAPTCHA_BYTES: usize = 2 * 1024 * 1024;
const STALE_CARD_MS: f64 = 10.0 * 60.0 * 1000.0;

static DAILY_TIME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{1,2}):(\d{2})$").expect("valid regex"));
static MULTI_WS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("valid regex"));
static DATA_URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^data:image/(png|jpeg|jpg|webp);base64,([A-Za-z0-9+/=]+)$")
        .expect("valid regex")
});

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    IsStartPlanId {
        plan_id: String,
        include_campaign: bool,
    },
    IsCampaignPlanName {
        name: String,
    },
    ParseDailyTime {
        raw: Option<String>,
    },
    WeekendWindow {
        now_ms: i64,
        utc_offset_hours: f64,
    },
    ClampPollIntervalMs {
        raw_sec: Option<f64>,
    },
    ValidateCaptchaDataUrl {
        raw: String,
        label: String,
    },
    IsStaleCard {
        updated_at: f64,
        now: f64,
    },
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result: Value = match serde_json::from_slice::<Request>(input).ok()? {
        Request::IsStartPlanId {
            plan_id,
            include_campaign,
        } => {
            let id = plan_id.trim();
            let ok = id.starts_with("zcode-v3-start-plan-")
                && (include_campaign
                    || !matches!(id, "zcode-v3-start-plan-1024" | "zcode-v3-start-plan-500m"));
            json!({ "ok": ok })
        }
        Request::IsCampaignPlanName { name } => {
            let normalized = MULTI_WS_RE
                .replace_all(name.trim().to_uppercase().as_str(), " ")
                .into_owned();
            let matched = matches!(
                normalized.as_str(),
                "ZCODE GLOBAL BUILD" | "ZCODE WEEKEND BUILD"
            );
            json!({ "matched": matched })
        }
        Request::ParseDailyTime { raw } => {
            let s = raw.unwrap_or_default();
            let trimmed = s.trim();
            if let Some(caps) = DAILY_TIME_RE.captures(trimmed)
                && let (Ok(h), Ok(m)) = (caps[1].parse::<u32>(), caps[2].parse::<u32>())
                && h <= 23
                && m <= 59
            {
                json!({
                    "hour": h,
                    "minute": m,
                    "formatted": format!("{h:02}:{m:02}")
                })
            } else {
                json!({
                    "hour": 19,
                    "minute": 2,
                    "formatted": DEFAULT_DAILY_TIME
                })
            }
        }
        Request::WeekendWindow {
            now_ms,
            utc_offset_hours,
        } => {
            let offset_ms = (utc_offset_hours * 3_600_000.0) as i64;
            let shifted_ms = now_ms + offset_ms;
            let day_index = shifted_ms.div_euclid(DAY_MS);
            let utc_day = (day_index + 4).rem_euclid(7);
            let days_since_sat = (utc_day - WEEKEND_START_DAY + 7).rem_euclid(7);
            let start_local_ms = (day_index - days_since_sat) * DAY_MS;
            let end_local_ms = start_local_ms + WEEKEND_LENGTH_MS;
            let active = shifted_ms >= start_local_ms && shifted_ms < end_local_ms;
            let next_local_ms = if start_local_ms > shifted_ms {
                start_local_ms
            } else {
                start_local_ms + 7 * DAY_MS
            };
            json!({
                "active": active,
                "startsAt": start_local_ms - offset_ms,
                "endsAt": end_local_ms - offset_ms,
                "nextStartsAt": next_local_ms - offset_ms,
                "utcOffsetHours": utc_offset_hours,
            })
        }
        Request::ClampPollIntervalMs { raw_sec } => {
            let base = raw_sec
                .filter(|v| v.is_finite() && *v != 0.0)
                .unwrap_or(2.0)
                .trunc();
            let clamped = base.clamp(1.0, 30.0) as i64;
            json!({ "ms": clamped * 1000 })
        }
        Request::ValidateCaptchaDataUrl { raw, label } => {
            let trimmed = raw.trim();
            let Some(caps) = DATA_URL_RE.captures(trimmed) else {
                return serde_json::to_vec(&json!({
                    "ok": false,
                    "error": format!("Invalid {label} image data URL")
                }))
                .ok();
            };
            let ext = caps[1].to_lowercase();
            let subtype = if ext == "jpg" { "jpeg" } else { ext.as_str() };
            let b64 = &caps[2];
            let prefix_len = b64.find('=').unwrap_or(b64.len());
            let decoded_len = (prefix_len * 3) / 4;
            if decoded_len == 0 || decoded_len > MAX_CAPTCHA_BYTES {
                return serde_json::to_vec(&json!({
                    "ok": false,
                    "error": format!("{label} image size out of bounds")
                }))
                .ok();
            }
            json!({
                "ok": true,
                "mime": format!("image/{subtype}"),
                "decoded_len": decoded_len,
            })
        }
        Request::IsStaleCard { updated_at, now } => {
            json!({ "stale": now - updated_at > STALE_CARD_MS })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_zai_claims_policy_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(v: Value) -> Value {
        serde_json::from_slice(&convert(&serde_json::to_vec(&v).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn evaluates_plans_weekend_window_and_captcha_data_url() {
        assert_eq!(
            eval(
                json!({"op":"is_start_plan_id","plan_id":"zcode-v3-start-plan-1024","include_campaign":false})
            )["ok"],
            false
        );
        assert_eq!(
            eval(
                json!({"op":"is_start_plan_id","plan_id":"zcode-v3-start-plan-1024","include_campaign":true})
            )["ok"],
            true
        );
        assert_eq!(
            eval(json!({"op":"is_campaign_plan_name","name":"  zcode   weekend build "}))["matched"],
            true
        );
        assert_eq!(
            eval(json!({"op":"parse_daily_time","raw":"9:05"}))["formatted"],
            "09:05"
        );
        assert_eq!(
            eval(json!({"op":"parse_daily_time","raw":"25:00"}))["formatted"],
            "19:02"
        );
        // Saturday 1970-01-03 00:00:00 UTC is active at offset 0.
        let win = eval(json!({"op":"weekend_window","now_ms":2 * DAY_MS,"utc_offset_hours":0.0}));
        assert_eq!(win["active"], true);
        assert_eq!(win["startsAt"], 2 * DAY_MS);
        assert_eq!(win["endsAt"], 4 * DAY_MS);
        assert_eq!(win["nextStartsAt"], 9 * DAY_MS);
        assert_eq!(
            eval(json!({"op":"clamp_poll_interval_ms","raw_sec":99.9}))["ms"],
            30_000
        );
        let ok = eval(json!({
            "op": "validate_captcha_data_url",
            "raw": "data:image/jpg;base64,AA==",
            "label": "background"
        }));
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["mime"], "image/jpeg");
        assert_eq!(ok["decoded_len"], 1);
    }
}
