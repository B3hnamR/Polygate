//! Pure client API key grant matching, kind derivation, and numeric limit validation.
//! Never receives, validates, or returns API key secrets.
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

static AUTO_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^auto(:|$)").expect("valid regex"));

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GrantEntry {
    grant: String,
    kind: String,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    GrantKind {
        has_explicit: bool,
        explicit_kind: Option<String>,
        grant: String,
    },
    ModelAllowed {
        model: String,
        grants: Vec<GrantEntry>,
        upstream_id: Option<String>,
    },
    ValidateWhole {
        blank: bool,
        num: Option<f64>,
        lo: f64,
        hi: f64,
        label: String,
    },
    DeriveGrantKinds {
        grants: Vec<String>,
        saved_grants: Vec<String>,
        saved_kinds: HashMap<String, String>,
        model_ids: Vec<String>,
        upstream_ids: Vec<String>,
    },
}

fn grant_kind(has_explicit: bool, explicit_kind: Option<&str>, grant: &str) -> &'static str {
    if has_explicit {
        if explicit_kind == Some("upstream") {
            "upstream"
        } else {
            "qualified"
        }
    } else if grant.contains('/') {
        "qualified"
    } else {
        "upstream"
    }
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::GrantKind {
            has_explicit,
            explicit_kind,
            grant,
        } => {
            json!({ "kind": grant_kind(has_explicit, explicit_kind.as_deref(), &grant) })
        }
        Request::ModelAllowed {
            model,
            grants,
            upstream_id,
        } => {
            let allowed = grants.is_empty()
                || AUTO_RE.is_match(&model)
                || grants.iter().any(|entry| {
                    if entry.kind == "qualified" {
                        entry.grant == model
                    } else {
                        upstream_id.as_deref() == Some(entry.grant.as_str())
                    }
                });
            json!({ "allowed": allowed })
        }
        Request::ValidateWhole {
            blank,
            num,
            lo,
            hi,
            label,
        } => {
            if blank {
                json!({ "ok": true, "value": Value::Null })
            } else {
                match num {
                    Some(n) if n.is_finite() && n >= lo && n <= hi => {
                        json!({ "ok": true, "value": n.floor() })
                    }
                    _ => json!({
                        "ok": false,
                        "error": format!("{label} must be between {lo} and {hi}")
                    }),
                }
            }
        }
        Request::DeriveGrantKinds {
            grants,
            saved_grants,
            saved_kinds,
            model_ids,
            upstream_ids,
        } => {
            let saved_set: HashSet<String> = saved_grants.into_iter().collect();
            let model_set: HashSet<String> = model_ids.into_iter().collect();
            let upstream_set: HashSet<String> = upstream_ids.into_iter().collect();
            let mut kinds = Map::new();
            for grant in grants {
                let kind = if saved_set.contains(&grant) {
                    grant_kind(
                        saved_kinds.contains_key(&grant),
                        saved_kinds.get(&grant).map(String::as_str),
                        &grant,
                    )
                } else if model_set.contains(&grant) {
                    "qualified"
                } else if upstream_set.contains(&grant) {
                    "upstream"
                } else if grant.contains('/') {
                    "qualified"
                } else {
                    "upstream"
                };
                kinds.insert(grant, Value::String(kind.to_owned()));
            }
            json!({ "kinds": kinds })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_keys_policy_v1(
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
    fn validates_grants_and_whole_limits() {
        assert_eq!(
            eval(json!({
                "op": "grant_kind",
                "has_explicit": false,
                "explicit_kind": null,
                "grant": "opencode/model-a"
            }))["kind"],
            "qualified"
        );
        assert_eq!(
            eval(json!({
                "op": "model_allowed",
                "model": "auto:fast",
                "grants": [{ "grant": "other", "kind": "upstream" }],
                "upstream_id": "m1"
            }))["allowed"],
            true
        );
        assert_eq!(
            eval(json!({
                "op": "model_allowed",
                "model": "p/m1",
                "grants": [{ "grant": "m1", "kind": "upstream" }],
                "upstream_id": "m1"
            }))["allowed"],
            true
        );
        assert_eq!(
            eval(json!({
                "op": "validate_whole",
                "blank": false,
                "num": 4.9,
                "lo": 1,
                "hi": 64,
                "label": "Concurrent limit"
            })),
            json!({ "ok": true, "value": 4.0 })
        );
        assert_eq!(
            eval(json!({
                "op": "validate_whole",
                "blank": false,
                "num": 0,
                "lo": 1,
                "hi": 64,
                "label": "Concurrent limit"
            }))["ok"],
            false
        );
    }
}
