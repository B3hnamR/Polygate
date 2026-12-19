//! Pure Z.ai generator log-line parsing, failure classification, JWT redaction and options normalization.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

static INBOX_REJECTED_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"inbox poll got HTTP (401|403|404|503)\b").expect("valid regex"));
static POST_CAPTCHA_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bCaptcha solved!|\bWaiting for the verification email").expect("valid regex")
});
static JWT_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"([^\s:]+@[^\s:]+):([^:\s]*):(?:([^:\s]+):)?(eyJ[A-Za-z0-9_.-]+\.[A-Za-z0-9_.-]+\.[A-Za-z0-9_.-]+)",
    )
    .expect("valid regex")
});
static CREATED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d+) fully created.*?\((\d+) with Starter plan\)").expect("valid regex")
});
static PROXY_EQ_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"proxy=([^\s]+)").expect("valid regex"));
static MAIL_TIMEOUT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)mail.*timeout|verification.*timeout").expect("valid regex"));
static CAPTCHA_FAIL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)captcha.*fail|slider.*fail|3007").expect("valid regex"));
static PROXY_FAIL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)proxy_unavailable|no working proxy|CONNECT refused").expect("valid regex")
});
static BROWSER_FAIL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)browser|playwright|chromium|EXECUTABLE").expect("valid regex")
});
static FINISH_FAIL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)finish.*signup|signup.*failed").expect("valid regex"));

fn truncate_utf16(value: &str, max_units: usize) -> String {
    let units: Vec<u16> = value.encode_utf16().take(max_units).collect();
    String::from_utf16_lossy(&units)
}

fn parse_worker_line(line: &str) -> Value {
    let mut email: Option<String> = None;
    let mut proxy_used: Option<String> = None;
    let mut starter: Option<bool> = None;
    let mut starter_fallback_false = false;
    let mut global_build = false;
    let mut giveaway500 = false;
    let mut giveaway500_unavailable = false;
    let mut start_plan = false;

    if let Some((_, val)) = line.rsplit_once("Account token email=") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            email = Some(trimmed.to_owned());
        }
    } else if let Some((_, val)) = line.rsplit_once("Using pool proxy:") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            proxy_used = Some(trimmed.to_owned());
        }
    } else if line.contains("proxy=")
        && line.contains("email=")
        && let Some(caps) = PROXY_EQ_RE.captures(line)
    {
        proxy_used = Some(caps[1].to_owned());
    }

    if let Some(caps) = CREATED_RE.captures(line) {
        let made: u64 = caps[1].parse().unwrap_or(0);
        let starters: u64 = caps[2].parse().unwrap_or(0);
        if starters > 0 {
            starter = Some(true);
        } else if made > 0 {
            starter_fallback_false = true;
        }
    }

    if line.contains("100M Global Build active")
        || line.contains("issued=1")
        || line.contains("progress=3/3")
        || line.contains("tasks 3/3 complete")
    {
        global_build = true;
    }
    if line.contains("500M giveaway claimed") {
        giveaway500 = true;
    }
    if line.contains("500M giveaway unavailable") {
        giveaway500_unavailable = true;
    }
    if line.contains("Start Plan claimed") {
        start_plan = true;
    }

    let inbox_rejected_status = INBOX_REJECTED_RE
        .captures(line)
        .and_then(|c| c[1].parse::<u16>().ok());
    let post_captcha = POST_CAPTCHA_LINE_RE.is_match(line);

    json!({
        "email": email,
        "proxy_used": proxy_used,
        "starter": starter,
        "starter_fallback_false": starter_fallback_false,
        "global_build": global_build,
        "giveaway500": giveaway500,
        "giveaway500_unavailable": giveaway500_unavailable,
        "start_plan": start_plan,
        "inbox_rejected_status": inbox_rejected_status,
        "post_captcha": post_captcha,
    })
}

fn classify_failure(logs: &[String], timed_out: bool, stopped: bool) -> &'static str {
    if stopped {
        return "stopped";
    }
    if timed_out {
        return "timeout";
    }
    let joined = logs.join("\n");
    if joined.contains("EMAIL_DOMAIN_BLOCKED") {
        return "email_domain_blocked";
    }
    if MAIL_TIMEOUT_RE.is_match(&joined) {
        return "mail_timeout";
    }
    if CAPTCHA_FAIL_RE.is_match(&joined) {
        return "captcha_failed";
    }
    if PROXY_FAIL_RE.is_match(&joined) {
        return "proxy_unavailable";
    }
    if BROWSER_FAIL_RE.is_match(&joined) {
        return "browser_failed";
    }
    if FINISH_FAIL_RE.is_match(&joined) {
        return "finish_signup_failed";
    }
    "failed"
}

fn redact_jwt_lines(text: &str, all: bool) -> String {
    if all {
        JWT_LINE_RE
            .replace_all(text, "$1:[redacted]:[redacted]")
            .into_owned()
    } else {
        JWT_LINE_RE
            .replace(text, "$1:[redacted]:[redacted]")
            .into_owned()
    }
}

fn trunc_int(v: Option<&Value>, fallback: i64, min: i64, max: i64) -> i64 {
    let raw = match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(fallback as f64),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Bool(true)) => 1.0,
        _ => 0.0,
    };
    let base = if raw.is_finite() && raw != 0.0 {
        raw.trunc() as i64
    } else {
        fallback
    };
    base.clamp(min, max)
}

fn normalize_options(patch: &Value, current: &Value) -> Value {
    let empty = Map::new();
    let o = patch.as_object().unwrap_or(&empty);
    let cur = current.as_object().unwrap_or(&empty);

    let browsers = if o.contains_key("browsers") {
        trunc_int(o.get("browsers"), 1, 1, 8)
    } else {
        cur.get("browsers").and_then(Value::as_i64).unwrap_or(1)
    };
    let retries = if o.contains_key("retries") {
        trunc_int(o.get("retries"), 0, 0, 10)
    } else {
        cur.get("retries").and_then(Value::as_i64).unwrap_or(5)
    };
    let pick_enum = |key: &str, allowed: &[&str], fallback: &str| -> String {
        if let Some(s) = o.get(key).and_then(Value::as_str)
            && allowed.contains(&s)
        {
            return s.to_owned();
        }
        cur.get(key)
            .and_then(Value::as_str)
            .unwrap_or(fallback)
            .to_owned()
    };
    let captcha = pick_enum(
        "captcha",
        &["auto", "ai", "classic", "mint", "manual", "cards"],
        "manual",
    );
    let ai_judge = pick_enum("aiJudge", &["auto", "ai", "classic"], "auto");
    let vpn_mode = pick_enum("vpnMode", &["spread", "single"], "spread");
    let proxy_types = pick_enum(
        "proxyTypes",
        &["all", "socks", "socks5", "socks4", "http"],
        "socks",
    );
    let browser_display = pick_enum(
        "browserDisplay",
        &["auto", "desktop", "virtual", "headless"],
        "auto",
    );
    let ip_sources: Vec<Value> = if let Some(list) = o.get("ipSources").and_then(Value::as_array)
        && !list.is_empty()
    {
        list.iter()
            .filter(|v| {
                v.as_str().is_some_and(|s| {
                    matches!(s, "pool" | "direct" | "pin" | "psiphon" | "surfshark")
                })
            })
            .cloned()
            .collect()
    } else {
        cur.get("ipSources")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| vec![json!("direct")])
    };
    let pick_str = |key: &str, max_len: usize| -> String {
        if let Some(s) = o.get(key).and_then(Value::as_str) {
            truncate_utf16(s.trim(), max_len)
        } else {
            cur.get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        }
    };
    let claim_start = if let Some(v) = o.get("claimStart") {
        match v {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
            Value::String(s) => !s.is_empty(),
            _ => true,
        }
    } else {
        cur.get("claimStart")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };

    json!({
        "browsers": browsers,
        "captcha": captcha,
        "aiJudge": ai_judge,
        "ipSources": ip_sources,
        "vpnMode": vpn_mode,
        "vpnPick": pick_str("vpnPick", 32),
        "proxyTypes": proxy_types,
        "countryFilter": pick_str("countryFilter", 120),
        "pinnedProxy": pick_str("pinnedProxy", 256),
        "browserDisplay": browser_display,
        "retries": retries,
        "claimStart": claim_start,
    })
}

fn is_exact_int_in(v: Option<&Value>, lo: i64, hi: i64) -> Option<i64> {
    let n = v?.as_f64()?;
    if !n.is_finite() || n.fract() != 0.0 || n < lo as f64 || n > hi as f64 {
        return None;
    }
    Some(n as i64)
}

fn validate_autogen_config(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return json!({ "ok": false, "error": "Config must be an object" });
    };
    const KEYS: &[&str] = &[
        "mode",
        "target",
        "attemptLimit",
        "concurrency",
        "cooldownSeconds",
        "ipSource",
        "ipSources",
        "ipMode",
        "ipPick",
        "captcha",
        "timeoutSeconds",
        "failureLimit",
        "browserDisplay",
    ];
    if obj.keys().any(|k| !KEYS.contains(&k.as_str())) {
        return json!({ "ok": false, "error": "Unknown config fields" });
    }
    for (key, lo, hi) in [
        ("target", 1, 1000),
        ("attemptLimit", 1, 10000),
        ("concurrency", 1, 100),
        ("cooldownSeconds", 0, 3600),
        ("timeoutSeconds", 60, 3600),
        ("failureLimit", 1, 100),
    ] {
        if is_exact_int_in(obj.get(key), lo, hi).is_none() {
            return json!({
                "ok": false,
                "error": format!("{key} must be an integer between {lo} and {hi}"),
            });
        }
    }
    let enum_checks: &[(&str, &[&str])] = &[
        ("mode", &["goal", "attempts"]),
        (
            "ipSource",
            &["pool", "direct", "pin", "psiphon", "surfshark"],
        ),
        ("ipMode", &["spread", "single"]),
        ("captcha", &["auto", "ai", "classic", "mint", "cards"]),
        ("browserDisplay", &["background", "desktop"]),
    ];
    for (key, allowed) in enum_checks {
        if !obj
            .get(*key)
            .and_then(Value::as_str)
            .is_some_and(|s| allowed.contains(&s))
        {
            return json!({ "ok": false, "error": format!("Invalid {key}") });
        }
    }
    let Some(sources) = obj.get("ipSources").and_then(Value::as_array) else {
        return json!({ "ok": false, "error": "Invalid ipSources" });
    };
    if sources.len() > 5 {
        return json!({ "ok": false, "error": "Invalid ipSources" });
    }
    let mut seen: Vec<&str> = Vec::new();
    for item in sources {
        let Some(s) = item.as_str() else {
            return json!({ "ok": false, "error": "Invalid ipSources" });
        };
        if !matches!(s, "pool" | "direct" | "pin" | "psiphon" | "surfshark") || seen.contains(&s) {
            return json!({ "ok": false, "error": "Invalid ipSources" });
        }
        seen.push(s);
    }
    let Some(ip_pick) = obj.get("ipPick").and_then(Value::as_str) else {
        return json!({ "ok": false, "error": "Invalid ipPick" });
    };
    if ip_pick.encode_utf16().count() > 64 {
        return json!({ "ok": false, "error": "Invalid ipPick" });
    }
    let target = obj["target"].as_f64().unwrap_or(0.0);
    let attempt_limit = obj["attemptLimit"].as_f64().unwrap_or(0.0);
    if obj["mode"].as_str() == Some("goal") && attempt_limit < target {
        return json!({
            "ok": false,
            "error": "attemptLimit must be at least target in goal mode",
        });
    }
    json!({ "ok": true, "config": raw })
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    ParseWorkerLine {
        line: String,
    },
    ClassifyFailure {
        logs: Vec<String>,
        timed_out: bool,
        stopped: bool,
    },
    RedactJwtLines {
        text: String,
        all: bool,
    },
    NormalizeOptions {
        patch: Value,
        current: Value,
    },
    ValidateAutogenConfig {
        config: Value,
    },
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::ParseWorkerLine { line } => parse_worker_line(&line),
        Request::ClassifyFailure {
            logs,
            timed_out,
            stopped,
        } => json!({ "category": classify_failure(&logs, timed_out, stopped) }),
        Request::RedactJwtLines { text, all } => json!({ "text": redact_jwt_lines(&text, all) }),
        Request::NormalizeOptions { patch, current } => normalize_options(&patch, &current),
        Request::ValidateAutogenConfig { config } => validate_autogen_config(&config),
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_zai_generator_policy_v1(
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

    #[test]
    fn parses_lines_classifies_failures_redacts_and_normalizes_options() {
        let parsed = parse_worker_line(
            "2 fully created (1 with Starter plan); 100M Global Build active; Start Plan claimed; inbox poll got HTTP 403",
        );
        assert_eq!(parsed["starter"], true);
        assert_eq!(parsed["global_build"], true);
        assert_eq!(parsed["start_plan"], true);
        assert_eq!(parsed["inbox_rejected_status"], 403);

        assert_eq!(
            classify_failure(&["EMAIL_DOMAIN_BLOCKED".to_owned()], false, false),
            "email_domain_blocked"
        );
        assert_eq!(classify_failure(&[], true, false), "timeout");
        assert_eq!(classify_failure(&[], true, true), "stopped");

        let redacted = redact_jwt_lines(
            "alice@example.com:pw123:eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig",
            true,
        );
        assert_eq!(redacted, "alice@example.com:[redacted]:[redacted]");

        let norm = normalize_options(
            &json!({ "browsers": 99, "retries": -2, "captcha": "bogus", "vpnPick": "  us  " }),
            &json!({ "browsers": 2, "captcha": "manual", "ipSources": ["direct"], "vpnMode": "spread", "vpnPick": "", "proxyTypes": "socks", "countryFilter": "", "pinnedProxy": "", "browserDisplay": "auto", "retries": 5, "claimStart": false, "aiJudge": "auto" }),
        );
        assert_eq!(norm["browsers"], 8);
        assert_eq!(norm["retries"], 0);
        assert_eq!(norm["captcha"], "manual");
        assert_eq!(norm["vpnPick"], "us");
    }
}
