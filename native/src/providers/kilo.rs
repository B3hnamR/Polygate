//! Kilo Gateway free-tier catalog filtering, error classification, and clamp policy.
//! Receives no API keys, bearer tokens, or private prompts.
use regex::Regex;
use serde::Deserialize;
use serde_json::json;
use std::sync::LazyLock;

pub(super) const CLAMPED_TOKENS: i64 = 4096;

static NOT_CHAT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)content-safety|guard|moderation").expect("valid regex"));
static PAID_REQUIRED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)paid_model_auth_required").expect("valid regex"));
static ADDRESS_LIMIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"PROMOTION_MODEL_LIMIT_REACHED").expect("valid regex"));

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogRow {
    id: String,
    name: Option<String>,
    #[serde(rename = "isFree")]
    is_free: bool,
    #[serde(rename = "contextLength")]
    context_length: f64,
    #[serde(rename = "maxOutput")]
    max_output: f64,
    params: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    FilterCatalog {
        rows: Vec<CatalogRow>,
    },
    IsAddressLimit {
        status: u16,
        message: String,
    },
    NormalizeStatus {
        status: u16,
        text: String,
    },
    ClampKeys {
        status: u16,
        #[serde(rename = "maxTokens")]
        max_tokens: Option<f64>,
        #[serde(rename = "maxCompletionTokens")]
        max_completion_tokens: Option<f64>,
        #[serde(rename = "maxOutputTokens")]
        max_output_tokens: Option<f64>,
    },
}

fn positive_or_zero(v: f64) -> f64 {
    if v.is_finite() && v != 0.0 { v } else { 0.0 }
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::FilterCatalog { rows } => {
            let mut out = Vec::new();
            for row in rows {
                if !row.is_free || NOT_CHAT.is_match(&row.id) {
                    continue;
                }
                let reasoning = row.params.iter().any(|p| p == "reasoning");
                let tool_call = if row.params.is_empty() {
                    true
                } else {
                    row.params.iter().any(|p| p == "tools")
                };
                let name = row
                    .name
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| row.id.clone());
                out.push(json!({
                    "id": row.id,
                    "name": name,
                    "context_length": positive_or_zero(row.context_length),
                    "maxOutput": positive_or_zero(row.max_output),
                    "reasoning": reasoning,
                    "tool_call": tool_call,
                }));
            }
            json!({ "models": out })
        }
        Request::IsAddressLimit { status, message } => {
            json!({ "limited": status == 429 && ADDRESS_LIMIT.is_match(&message) })
        }
        Request::NormalizeStatus { status, text } => {
            let next = if status == 401 && PAID_REQUIRED.is_match(&text) {
                404
            } else {
                status
            };
            json!({ "status": next })
        }
        Request::ClampKeys {
            status,
            max_tokens,
            max_completion_tokens,
            max_output_tokens,
        } => {
            let mut keys = Vec::new();
            if status == 400 {
                for (name, val) in [
                    ("max_tokens", max_tokens),
                    ("max_completion_tokens", max_completion_tokens),
                    ("max_output_tokens", max_output_tokens),
                ] {
                    if val.is_some_and(|n| n.is_finite() && n > CLAMPED_TOKENS as f64) {
                        keys.push(name);
                    }
                }
            }
            json!({ "keys": keys, "limit": CLAMPED_TOKENS })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_kilo_policy_v1(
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
    fn filters_catalog_normalizes_paid_401_and_detects_address_limit() {
        let cat = eval(json!({"op":"filter_catalog","rows":[
            {"id":"chat-free","name":null,"isFree":true,"contextLength":8192,"maxOutput":0,"params":["reasoning","tools"]},
            {"id":"guard-free","name":"Guard","isFree":true,"contextLength":4096,"maxOutput":0,"params":[]},
            {"id":"paid-model","name":"Paid","isFree":false,"contextLength":8192,"maxOutput":0,"params":[]}
        ]}));
        assert_eq!(cat["models"].as_array().unwrap().len(), 1);
        assert_eq!(cat["models"][0]["id"], "chat-free");
        assert_eq!(cat["models"][0]["reasoning"], true);
        assert_eq!(
            eval(json!({"op":"normalize_status","status":401,"text":"PAID_MODEL_AUTH_REQUIRED"}))["status"],
            404
        );
        assert_eq!(
            eval(
                json!({"op":"is_address_limit","status":429,"message":"PROMOTION_MODEL_LIMIT_REACHED"})
            )["limited"],
            true
        );
        assert_eq!(
            eval(
                json!({"op":"clamp_keys","status":400,"maxTokens":8192,"maxCompletionTokens":null,"maxOutputTokens":2048})
            )["keys"],
            json!(["max_tokens"])
        );
    }
}
