//! Routing plan capability checks, image refusal detection, and API key status policy.
//! Receives only anonymous numeric and boolean metadata; no keys or prompts.
use regex::Regex;
use serde::Deserialize;
use serde_json::json;
use std::sync::LazyLock;

static IMAGE_MIME_OR_FORMAT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bimage/[\w.+-]+|\b(?:file|image|mime) (?:type|format)s?\b")
        .expect("valid regex")
});
static IMAGE_UNSUPPORTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)no endpoints? found that supports? image input\b|does not support (?:images\b|image input\b|vision\b)|images? (?:input )?(?:is |are )?not supported\b|image_url (?:is )?not supported\b|not a multimodal model\b|model does not accept images\b",
    )
    .expect("valid regex")
});

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AutoCandidate {
    reasoning: bool,
    score: f64,
    latency: f64,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    RefusesImages {
        status: u16,
        message: String,
    },
    Lacks {
        #[serde(rename = "needsTools")]
        needs_tools: bool,
        #[serde(rename = "needsImages")]
        needs_images: bool,
        #[serde(rename = "needsTokens")]
        needs_tokens: f64,
        #[serde(rename = "modelTools")]
        model_tools: Option<bool>,
        #[serde(rename = "modelImages")]
        model_images: Option<bool>,
        #[serde(rename = "modelContext")]
        model_context: f64,
    },
    KeyProblem {
        enabled: bool,
        #[serde(rename = "expiresAt")]
        expires_at: Option<i64>,
        budget: Option<f64>,
        used: f64,
        now: i64,
    },
    AutoOrder {
        requested: String,
        candidates: Vec<AutoCandidate>,
    },
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::RefusesImages { status, message } => {
            let refused = (400..500).contains(&status)
                && !IMAGE_MIME_OR_FORMAT.is_match(&message)
                && IMAGE_UNSUPPORTED.is_match(&message);
            json!({ "refused": refused })
        }
        Request::Lacks {
            needs_tools,
            needs_images,
            needs_tokens,
            model_tools,
            model_images,
            model_context,
        } => {
            let code = if needs_tools && model_tools == Some(false) {
                Some("no_tools")
            } else if needs_images && model_images == Some(false) {
                Some("text_only")
            } else if needs_tokens > 0.0 && model_context > 0.0 && needs_tokens > model_context {
                Some("context_small")
            } else {
                None
            };
            json!({ "code": code })
        }
        Request::KeyProblem {
            enabled,
            expires_at,
            budget,
            used,
            now,
        } => {
            let code = if !enabled {
                Some("disabled")
            } else if expires_at.is_some_and(|e| e != 0 && e <= now) {
                Some("expired")
            } else if budget.is_some_and(|b| b > 0.0 && used >= b) {
                Some("budget_exhausted")
            } else {
                None
            };
            json!({ "code": code })
        }
        Request::AutoOrder {
            requested,
            candidates,
        } => {
            let mut indices: Vec<usize> = (0..candidates.len()).collect();
            match requested.as_str() {
                "auto:smart" => {
                    indices.retain(|&i| candidates[i].reasoning || candidates[i].score >= 65.0);
                }
                "auto:fast" => {
                    indices.sort_by(|&a, &b| {
                        let la = if candidates[a].latency > 0.0 {
                            candidates[a].latency
                        } else {
                            1e9
                        };
                        let lb = if candidates[b].latency > 0.0 {
                            candidates[b].latency
                        } else {
                            1e9
                        };
                        la.partial_cmp(&lb).unwrap_or(std::cmp::Ordering::Equal)
                    });
                }
                _ => {}
            }
            json!({ "indices": indices })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_plan_policy_v1(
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
    use serde_json::Value;

    fn eval(v: Value) -> Value {
        serde_json::from_slice(&convert(&serde_json::to_vec(&v).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn evaluates_refusals_capabilities_keys_and_auto_order() {
        assert_eq!(
            eval(
                json!({"op":"refuses_images","status":400,"message":"This model does not support vision"})
            )["refused"],
            true
        );
        assert_eq!(
            eval(
                json!({"op":"refuses_images","status":400,"message":"Unsupported image/webp format"})
            )["refused"],
            false
        );
        assert_eq!(
            eval(
                json!({"op":"lacks","needsTools":true,"needsImages":false,"needsTokens":100,"modelTools":false,"modelImages":null,"modelContext":8000})
            )["code"],
            "no_tools"
        );
        assert_eq!(
            eval(
                json!({"op":"key_problem","enabled":true,"expiresAt":null,"budget":100,"used":100,"now":5000})
            )["code"],
            "budget_exhausted"
        );
        assert_eq!(
            eval(
                json!({"op":"auto_order","requested":"auto:fast","candidates":[
                    {"reasoning":false,"score":50,"latency":0},
                    {"reasoning":true,"score":70,"latency":250},
                    {"reasoning":false,"score":40,"latency":100}
                ]})
            )["indices"],
            json!([2, 1, 0])
        );
    }
}
