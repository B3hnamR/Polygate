//! Pure dashboard admin validation: bounded integers, URL checks, origin comparison,
//! provider prefix validation, and provider route-list policy.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;
use url::Url;

const PREFIX_RESERVED: &[&str] = &[
    "opencode",
    "kilo",
    "zai",
    "deepai",
    "nexamodel",
    "workbuddy",
    "qwenwork",
    "freebuff",
    "free",
    "auto",
    "chain",
];

static PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,29}$").expect("valid regex"));
static NON_ALNUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^a-z0-9]+").expect("valid regex"));

fn bounded(value: &Value, lo: f64, hi: f64) -> Value {
    let n = match value {
        Value::Number(num) => num.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                f64::NAN
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    };
    if !n.is_finite() || n < lo || n > hi {
        return json!({
            "ok": false,
            "error": format!("Expected a number between {} and {}", lo, hi),
        });
    }
    json!({ "ok": true, "value": n.floor() as i64 })
}

fn same_server(a: &str, b: &str) -> bool {
    match (Url::parse(a), Url::parse(b)) {
        (Ok(ua), Ok(ub)) => ua.origin().ascii_serialization() == ub.origin().ascii_serialization(),
        _ => a == b,
    }
}

fn validate_url(raw: &str, schemes: &[String]) -> Value {
    let Ok(u) = Url::parse(raw) else {
        return json!({ "ok": false, "error": "Enter a complete URL including its protocol" });
    };
    let scheme_with_colon = format!("{}:", u.scheme());
    if !schemes.iter().any(|s| s == &scheme_with_colon) {
        return json!({ "ok": false, "error": "Unsupported URL protocol" });
    }
    json!({ "ok": true, "url": u.as_str().trim_end_matches('/') })
}

fn check_prefix(typed: &str, name: &str, existing_ids: &[String]) -> Value {
    let clean = typed.trim().to_lowercase();
    if !clean.is_empty() {
        if !PREFIX_RE.is_match(&clean) {
            return json!({
                "ok": false,
                "error": "The model prefix can use lowercase letters, numbers and dashes, up to 30 characters.",
            });
        }
        if PREFIX_RESERVED.contains(&clean.as_str()) || existing_ids.iter().any(|id| id == &clean) {
            return json!({
                "ok": false,
                "error": format!("The prefix \"{clean}\" is already used. Choose another."),
            });
        }
        return json!({ "ok": true, "prefix": clean, "needs_suffix": false });
    }
    let lowered = name.to_lowercase();
    let replaced = NON_ALNUM_RE.replace_all(&lowered, "-");
    let trimmed = replaced.trim_matches('-');
    let base: String = trimmed
        .encode_utf16()
        .take(24)
        .collect::<Vec<_>>()
        .pipe_utf16();
    if !base.is_empty()
        && !PREFIX_RESERVED.contains(&base.as_str())
        && !existing_ids.iter().any(|id| id == &base)
    {
        return json!({ "ok": true, "prefix": base, "needs_suffix": false });
    }
    let fallback = if base.is_empty() {
        "p".to_owned()
    } else {
        base
    };
    json!({ "ok": true, "prefix": fallback, "needs_suffix": true })
}

trait PipeUtf16 {
    fn pipe_utf16(self) -> String;
}

impl PipeUtf16 for Vec<u16> {
    fn pipe_utf16(self) -> String {
        String::from_utf16_lossy(&self)
    }
}

#[derive(Deserialize)]
struct RouteMeta {
    id: String,
    ephemeral: bool,
    only: Option<String>,
    steady: bool,
}

fn validate_chosen_routes(
    kind: &str,
    ids: &[String],
    spread: bool,
    backups: bool,
    paused: &[String],
    zai_steady_only: bool,
    known_routes: &[RouteMeta],
) -> Value {
    let mut unique_ids = Vec::new();
    for id in ids {
        if !unique_ids.contains(id) {
            unique_ids.push(id.clone());
        }
    }
    if unique_ids.is_empty() {
        return json!({ "ok": true, "routes": null });
    }
    if unique_ids.len() > 50 {
        return json!({ "ok": false, "error": "At most 50 routes" });
    }
    if kind == "zai" && zai_steady_only {
        if unique_ids.len() > 1 {
            return json!({
                "ok": false,
                "error": "Z.ai uses one route at a time while single-account steady mode is active.",
            });
        }
        if let Some(route) = known_routes.iter().find(|r| r.id == unique_ids[0])
            && !route.steady
        {
            return json!({
                "ok": false,
                "error": "Z.ai keeps one steady address while single-account steady mode is active, so it can use Direct or a proxy of your own.",
            });
        }
        if unique_ids[0] == "direct" {
            return json!({ "ok": true, "routes": null });
        }
    }
    for id in &unique_ids {
        let Some(route) = known_routes.iter().find(|r| &r.id == id && !r.ephemeral) else {
            return json!({ "ok": false, "error": "Provider route does not exist" });
        };
        if let Some(only) = route.only.as_deref()
            && only != kind
            && !(only == "kilo"
                && matches!(
                    kind,
                    "openai" | "workbuddy" | "qwenwork" | "zai" | "deepai" | "freebuff"
                ))
        {
            return json!({
                "ok": false,
                "error": "This relay cannot carry that provider: OpenCode refuses a Cloudflare Worker. Choose a Vercel or Netlify relay, Direct, a proxy or WARP.",
            });
        }
    }
    let mut clean_paused = Vec::new();
    for p in paused {
        if unique_ids.contains(p) && !clean_paused.contains(p) {
            clean_paused.push(p.clone());
        }
    }
    let allow_backups = matches!(kind, "free" | "kilo") && backups;
    let mut out = json!({
        "ids": unique_ids,
        "spread": spread,
        "backups": allow_backups,
    });
    if !clean_paused.is_empty() {
        out["paused"] = json!(clean_paused);
    }
    json!({ "ok": true, "routes": out })
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Bounded {
        value: Value,
        lo: f64,
        hi: f64,
    },
    SameServer {
        a: String,
        b: String,
    },
    ValidateUrl {
        raw: String,
        schemes: Vec<String>,
    },
    CheckPrefix {
        typed: String,
        name: String,
        existing_ids: Vec<String>,
    },
    ValidateChosenRoutes {
        kind: String,
        ids: Vec<String>,
        spread: bool,
        backups: bool,
        paused: Vec<String>,
        zai_steady_only: bool,
        known_routes: Vec<RouteMeta>,
    },
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::Bounded { value, lo, hi } => bounded(&value, lo, hi),
        Request::SameServer { a, b } => json!({ "same": same_server(&a, &b) }),
        Request::ValidateUrl { raw, schemes } => validate_url(&raw, &schemes),
        Request::CheckPrefix {
            typed,
            name,
            existing_ids,
        } => check_prefix(&typed, &name, &existing_ids),
        Request::ValidateChosenRoutes {
            kind,
            ids,
            spread,
            backups,
            paused,
            zai_steady_only,
            known_routes,
        } => validate_chosen_routes(
            &kind,
            &ids,
            spread,
            backups,
            &paused,
            zai_steady_only,
            &known_routes,
        ),
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_admin_policy_v1(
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
    fn validates_bounds_origins_urls_prefixes_and_routes() {
        assert_eq!(
            bounded(&json!("42.9"), 1.0, 100.0),
            json!({ "ok": true, "value": 42 })
        );
        assert_eq!(bounded(&json!(""), 1.0, 100.0)["ok"], false);
        assert!(same_server("https://a.example/x", "https://a.example/y"));
        assert!(!same_server("https://a.example", "https://b.example"));
        assert_eq!(
            validate_url("https://api.example.com/", &["https:".to_owned()]),
            json!({ "ok": true, "url": "https://api.example.com" })
        );
        assert_eq!(
            validate_url("ftp://api.example.com", &["https:".to_owned()])["ok"],
            false
        );
        assert_eq!(
            check_prefix("zai", "Z", &[]),
            json!({ "ok": false, "error": "The prefix \"zai\" is already used. Choose another." })
        );
        assert_eq!(
            check_prefix("", "My Custom API!", &[]),
            json!({ "ok": true, "prefix": "my-custom-api", "needs_suffix": false })
        );
        let routes = vec![
            RouteMeta {
                id: "direct".to_owned(),
                ephemeral: false,
                only: None,
                steady: true,
            },
            RouteMeta {
                id: "r1".to_owned(),
                ephemeral: false,
                only: Some("kilo".to_owned()),
                steady: false,
            },
        ];
        assert_eq!(
            validate_chosen_routes(
                "free",
                &["r1".to_owned()],
                false,
                false,
                &[],
                false,
                &routes
            )["ok"],
            false
        );
        assert_eq!(
            validate_chosen_routes("zai", &["r1".to_owned()], false, true, &[], false, &routes),
            json!({ "ok": true, "routes": { "ids": ["r1"], "spread": false, "backups": false } })
        );
    }
}
