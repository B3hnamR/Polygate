//! Pure DeepAI machine identity fingerprinting and proof-helper validation.
//! Never receives API keys or spawns external helper processes.
use regex::Regex;
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use serde_json::json;
use std::sync::LazyLock;

static PROOF_HEX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{24,64}$").expect("valid regex"));
static CALL_NONCE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{32}$").expect("valid regex"));

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Fingerprint { raw_id: String },
    ValidHostId { raw: String },
    NormalizeProof { raw: String },
    ValidCallNonce { nonce: String },
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn is_placeholder(clean: &str) -> bool {
    matches!(
        clean,
        "00000000-0000-0000-0000-000000000000"
            | "ffffffff-ffff-ffff-ffff-ffffffffffff"
            | "03000200-0400-0500-0006-000700080009"
            | "00000000000000000000000000000000"
    )
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::Fingerprint { raw_id } => {
            let clean = raw_id.trim().to_lowercase();
            let fp = if clean.is_empty() {
                String::new()
            } else {
                hex_lower(digest(&SHA256, clean.as_bytes()).as_ref())
            };
            json!({ "fingerprint": fp })
        }
        Request::ValidHostId { raw } => {
            let clean = raw.trim().to_lowercase();
            let id = if clean.is_empty() || is_placeholder(&clean) {
                String::new()
            } else {
                clean
            };
            json!({ "id": id })
        }
        Request::NormalizeProof { raw } => {
            let clean = raw.trim().to_lowercase();
            let value = if PROOF_HEX_RE.is_match(&clean) {
                clean
            } else {
                String::new()
            };
            json!({ "value": value })
        }
        Request::ValidCallNonce { nonce } => {
            json!({ "valid": CALL_NONCE_RE.is_match(&nonce) })
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_deepai_identity_v1(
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
    fn fingerprints_filters_placeholders_and_validates_proofs() {
        assert_eq!(
            eval(json!({"op":"fingerprint","raw_id":"  "}))["fingerprint"],
            ""
        );
        assert_eq!(
            eval(json!({"op":"fingerprint","raw_id":"ABC"}))["fingerprint"],
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            eval(json!({"op":"valid_host_id","raw":"00000000-0000-0000-0000-000000000000"}))["id"],
            ""
        );
        assert_eq!(
            eval(json!({"op":"valid_host_id","raw":"  ABCD-1234 "}))["id"],
            "abcd-1234"
        );
        assert_eq!(
            eval(json!({"op":"normalize_proof","raw":format!("  {}", "a".repeat(24))}))["value"],
            "a".repeat(24)
        );
        assert_eq!(
            eval(json!({"op":"normalize_proof","raw":"short"}))["value"],
            ""
        );
        assert_eq!(
            eval(json!({"op":"valid_call_nonce","nonce":"a".repeat(32)}))["valid"],
            true
        );
    }
}
