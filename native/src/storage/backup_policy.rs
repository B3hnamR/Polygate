//! Backup envelope, KDF cost limits, and settings structure validation.
//! Accepts only projected metadata; passphrases and secret values never enter this module.
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueueField {
    present: bool,
    value: Value,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
enum Request {
    PassphraseLen {
        len: usize,
    },
    Envelope {
        format: String,
        version: i64,
        #[serde(rename = "hasKdf")]
        has_kdf: bool,
        #[serde(rename = "hasData")]
        has_data: bool,
        #[serde(rename = "kdfN")]
        kdf_n: i64,
        #[serde(rename = "kdfR")]
        kdf_r: i64,
        #[serde(rename = "kdfP")]
        kdf_p: i64,
    },
    SettingsShape {
        #[serde(rename = "isPlainObject")]
        is_plain_object: bool,
        #[serde(rename = "hasProto")]
        has_proto: bool,
        #[serde(rename = "providersValid")]
        providers_valid: bool,
        #[serde(rename = "providerIds")]
        provider_ids: Vec<String>,
        #[serde(rename = "routesValid")]
        routes_valid: bool,
        #[serde(rename = "routeIds")]
        route_ids: Vec<String>,
        #[serde(rename = "keysValid")]
        keys_valid: bool,
        #[serde(rename = "keyIds")]
        key_ids: Vec<String>,
        #[serde(rename = "maxConcurrent")]
        max_concurrent: QueueField,
        #[serde(rename = "maxQueue")]
        max_queue: QueueField,
        #[serde(rename = "timeoutMs")]
        timeout_ms: QueueField,
        retries: QueueField,
        #[serde(rename = "mcpPresent")]
        mcp_present: bool,
        #[serde(rename = "mcpValid")]
        mcp_valid: bool,
        #[serde(rename = "mcpIds")]
        mcp_ids: Vec<String>,
        #[serde(rename = "mcpNames")]
        mcp_names: Vec<String>,
    },
}

fn has_duplicates(items: &[String]) -> bool {
    let mut seen = HashSet::with_capacity(items.len());
    items.iter().any(|item| !seen.insert(item.as_str()))
}

fn valid_queue_int(field: &QueueField, min: i64, max: i64) -> bool {
    if !field.present {
        return true;
    }
    let val = &field.value;
    if let Some(i) = val.as_i64() {
        return (min..=max).contains(&i);
    }
    val.as_f64()
        .is_some_and(|f| f.is_finite() && f.fract() == 0.0 && f >= min as f64 && f <= max as f64)
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::PassphraseLen { len } => json!({ "ok": len >= 8 }),
        Request::Envelope {
            format,
            version,
            has_kdf,
            has_data,
            kdf_n,
            kdf_r,
            kdf_p,
        } => {
            if format != "polygate-backup" || version != 1 || !has_kdf || !has_data {
                json!({ "ok": false, "error": "not_backup" })
            } else if !matches!(kdf_n, 16_384 | 32_768 | 65_536) || kdf_r != 8 || kdf_p != 1 {
                json!({ "ok": false, "error": "unsupported_kdf" })
            } else {
                json!({ "ok": true, "error": Value::Null })
            }
        }
        Request::SettingsShape {
            is_plain_object,
            has_proto,
            providers_valid,
            provider_ids,
            routes_valid,
            route_ids,
            keys_valid,
            key_ids,
            max_concurrent,
            max_queue,
            timeout_ms,
            retries,
            mcp_present,
            mcp_valid,
            mcp_ids,
            mcp_names,
        } => {
            let error = if !is_plain_object
                || has_proto
                || !providers_valid
                || !routes_valid
                || !keys_valid
                || key_ids.is_empty()
            {
                Some("unusable_settings")
            } else if has_duplicates(&provider_ids)
                || has_duplicates(&route_ids)
                || has_duplicates(&key_ids)
            {
                Some("duplicate_ids")
            } else if !valid_queue_int(&max_concurrent, 0, 64)
                || !valid_queue_int(&max_queue, 0, 512)
                || !valid_queue_int(&timeout_ms, 1000, 600_000)
                || !valid_queue_int(&retries, 0, 2)
            {
                Some("invalid_queue")
            } else if mcp_present && !mcp_valid {
                Some("invalid_mcp")
            } else if mcp_present && (has_duplicates(&mcp_ids) || has_duplicates(&mcp_names)) {
                Some("duplicate_mcp")
            } else {
                None
            };
            json!({ "ok": error.is_none(), "error": error })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_backup_policy_v1(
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
    fn validates_envelope_kdf_and_settings_shape() {
        assert_eq!(eval(json!({"op":"passphrase_len","len":7}))["ok"], false);
        assert_eq!(eval(json!({"op":"passphrase_len","len":8}))["ok"], true);
        assert_eq!(
            eval(
                json!({"op":"envelope","format":"polygate-backup","version":1,"hasKdf":true,"hasData":true,"kdfN":1048576,"kdfR":8,"kdfP":1})
            )["error"],
            "unsupported_kdf"
        );
        assert_eq!(
            eval(json!({
                "op":"settings_shape","isPlainObject":true,"hasProto":false,
                "providersValid":true,"providerIds":["p1","p1"],
                "routesValid":true,"routeIds":["direct"],
                "keysValid":true,"keyIds":["k1"],
                "maxConcurrent":{"present":true,"value":8},"maxQueue":{"present":true,"value":32},"timeoutMs":{"present":true,"value":30000},"retries":{"present":true,"value":1},
                "mcpPresent":false,"mcpValid":true,"mcpIds":[],"mcpNames":[]
            }))["error"],
            "duplicate_ids"
        );
    }
}
