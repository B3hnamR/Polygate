//! Freebuff v1 dynamic model catalog parser, compiled defaults loader,
//! Beijing-weekday off-peak window evaluator, and base64url Ed25519 device-key helpers.
//! Mirrors `backend/providers/freebuff/{catalog-format,models,signing}.ts`.
use super::compatible_exit::Exit;
use super::native_exit_resolver;
use ring::digest::{SHA256, digest};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::time::Duration;

const CATALOG_DEFAULTS_JSON: &str =
    include_str!("../../../../../shared/providers/freebuff/catalog-defaults.json");
const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn b64url_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64URL[((n >> 18) & 63) as usize] as char);
        out.push(B64URL[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64URL[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(B64URL[(n & 63) as usize] as char);
        }
    }
    out
}

pub fn sha256_hex(input: &str) -> String {
    let sum = digest(&SHA256, input.as_bytes());
    let mut hex = String::with_capacity(sum.as_ref().len() * 2);
    for b in sum.as_ref() {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn defaults_doc() -> Value {
    serde_json::from_str(CATALOG_DEFAULTS_JSON).unwrap_or_else(|_| json!({}))
}

fn is_deepseek_expensive_window(now_ms: u64) -> bool {
    // UTC+8 day of week: 1970-01-01 was Thursday (4).
    let bj_sec = (now_ms / 1000) + 8 * 3600;
    let bj_day = ((bj_sec / 86_400) + 4) % 7;
    if bj_day == 0 || bj_day == 6 {
        return false;
    }
    let utc_hour = ((now_ms / 1000) / 3600) % 24;
    utc_hour < 10
}

/// Parses a v1 Freebuff model catalog envelope (`{ protocol: 1, version, issuedAt, refreshAt, rows, ... }`).
pub fn parse_v1_catalog(raw: &Value) -> Option<Value> {
    let r = raw.as_object()?;
    if r.get("protocol").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let version = r.get("version").and_then(Value::as_str)?;
    let issued_at = r.get("issuedAt").and_then(Value::as_u64)?;
    let refresh_at = r.get("refreshAt").and_then(Value::as_u64)?;
    let raw_rows = r.get("rows").and_then(Value::as_array)?;
    let mut rows = Vec::new();
    for item in raw_rows {
        let Some(row) = item.as_object() else {
            continue;
        };
        let key = row.get("key").and_then(Value::as_str).unwrap_or("");
        let handle = row.get("handle").and_then(Value::as_str).unwrap_or("");
        let display = row.get("displayName").and_then(Value::as_str).unwrap_or("");
        if key.is_empty() || handle.is_empty() || display.is_empty() {
            continue;
        }
        let mut clean = serde_json::Map::new();
        clean.insert("key".into(), json!(key));
        clean.insert("handle".into(), json!(handle));
        clean.insert("displayName".into(), json!(display));
        clean.insert(
            "tagline".into(),
            json!(row.get("tagline").and_then(Value::as_str).unwrap_or("")),
        );
        clean.insert(
            "badges".into(),
            row.get("badges").cloned().unwrap_or_else(|| json!([])),
        );
        clean.insert(
            "multimodal".into(),
            json!(row.get("multimodal").and_then(Value::as_bool).unwrap_or(false)),
        );
        clean.insert(
            "premium".into(),
            json!(row.get("premium").and_then(Value::as_bool).unwrap_or(false)),
        );
        clean.insert(
            "dataUse".into(),
            json!(if row.get("dataUse").and_then(Value::as_str) == Some("training") {
                "training"
            } else {
                "service"
            }),
        );
        clean.insert(
            "access".into(),
            json!(if row.get("access").and_then(Value::as_str) == Some("locked") {
                "locked"
            } else {
                "open"
            }),
        );
        for k in [
            "warning",
            "lockedLabel",
            "efforts",
            "defaultEffort",
            "reasoningEffort",
            "contextWindow",
            "opensAt",
            "legacyDigests",
            "replacesKeys",
            "compaction",
            "placement",
        ] {
            if let Some(v) = row.get(k) {
                clean.insert(k.to_owned(), v.clone());
            }
        }
        clean.insert(
            "sortOrder".into(),
            json!(
                row.get("sortOrder")
                    .and_then(Value::as_u64)
                    .unwrap_or(rows.len() as u64)
            ),
        );
        rows.push(Value::Object(clean));
    }
    let mut out = json!({
        "protocol": 1,
        "version": version,
        "issuedAt": issued_at,
        "refreshAt": refresh_at,
        "rows": rows,
        "plansUrl": r.get("plansUrl").and_then(Value::as_str).unwrap_or("https://freebuff.com/plans"),
    });
    if let Some(o) = out.as_object_mut() {
        for k in ["recommendedKey", "fallbackKey", "sections", "fetchId", "costLadder"] {
            if let Some(v) = r.get(k) {
                o.insert(k.to_owned(), v.clone());
            }
        }
    }
    Some(out)
}

fn find_compiled_for_digests(digests: &[String], defaults: &[Value]) -> Option<String> {
    if digests.is_empty() {
        return None;
    }
    let set: HashSet<String> = digests
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    for m in defaults {
        if let Some(id) = m.get("id").and_then(Value::as_str)
            && set.contains(&sha256_hex(id))
        {
            return Some(id.to_owned());
        }
    }
    None
}

/// Returns compiled baseline + extra Freebuff models from `catalog-defaults.json`.
pub fn compiled_default_models(now_ms: u64) -> Vec<Value> {
    let doc = defaults_doc();
    let expensive = is_deepseek_expensive_window(now_ms);
    let mut out = Vec::new();
    for key in ["models", "extras"] {
        if let Some(arr) = doc.get(key).and_then(Value::as_array) {
            for m in arr {
                let id = m.get("id").and_then(Value::as_str).unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                let avail = m
                    .get("availability")
                    .and_then(Value::as_str)
                    .unwrap_or("always");
                let base_ok = m.get("available").and_then(Value::as_bool).unwrap_or(true);
                let avail_now = base_ok && (avail != "off_peak_only" || !expensive);
                let mut row = m.clone();
                if let Some(o) = row.as_object_mut() {
                    o.entry("displayName").or_insert_with(|| json!(id));
                    o.entry("contextWindow").or_insert_with(|| json!(128_000));
                    o.insert("availableNow".into(), json!(avail_now));
                    o.insert("availableAt".into(), Value::Null);
                    o.insert("source".into(), json!("compiled"));
                }
                out.push(row);
            }
        }
    }
    out
}

/// Extracts model IDs from a parsed v1 catalog (resolving `legacyDigests` against defaults).
pub fn extract_catalog_model_ids(catalog: &Value, now_ms: u64) -> Vec<String> {
    let defaults = compiled_default_models(now_ms);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(rows) = catalog.get("rows").and_then(Value::as_array) {
        for r in rows {
            if let Some(opens) = r.get("opensAt").and_then(Value::as_u64)
                && opens > now_ms
            {
                continue;
            }
            let digests: Vec<String> = r
                .get("legacyDigests")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let id = find_compiled_for_digests(&digests, &defaults)
                .or_else(|| r.get("key").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_default();
            if !id.is_empty() && seen.insert(id.clone()) {
                out.push(id);
            }
        }
    }
    out
}

/// Merges live v1 catalog rows with compiled defaults matching `backend/providers/freebuff/models.ts`.
pub fn merged_freebuff_models(
    live_catalog: Option<&Value>,
    fallback_live_ids: &[String],
    now_ms: u64,
) -> Vec<Value> {
    let defaults = compiled_default_models(now_ms);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let agent = defaults_doc()
        .get("agent")
        .and_then(Value::as_str)
        .unwrap_or("base3-free-catalog")
        .to_owned();
    if let Some(rows) = live_catalog
        .and_then(|c| c.get("rows"))
        .and_then(Value::as_array)
    {
        for r in rows {
            if let Some(opens) = r.get("opensAt").and_then(Value::as_u64)
                && opens > now_ms
            {
                continue;
            }
            let key = r.get("key").and_then(Value::as_str).unwrap_or("");
            if key.is_empty() {
                continue;
            }
            let digests: Vec<String> = r
                .get("legacyDigests")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let id = find_compiled_for_digests(&digests, &defaults)
                .unwrap_or_else(|| key.to_owned());
            if !seen.insert(id.clone()) {
                continue;
            }
            let access = r.get("access").and_then(Value::as_str).unwrap_or("open");
            out.push(json!({
                "id": id,
                "name": r.get("displayName").and_then(Value::as_str).unwrap_or(&id),
                "displayName": r.get("displayName").and_then(Value::as_str).unwrap_or(&id),
                "agent": agent,
                "catalogKey": key,
                "premium": r.get("premium").and_then(Value::as_bool).unwrap_or(false),
                "multimodal": r.get("multimodal").and_then(Value::as_bool).unwrap_or(false),
                "available": access != "locked",
                "availableNow": access != "locked",
                "availableAt": Value::Null,
                "availability": "always",
                "contextWindow": r.get("contextWindow").and_then(Value::as_u64).unwrap_or(128_000),
                "efforts": r.get("efforts").cloned().unwrap_or(Value::Null),
                "defaultEffort": r.get("defaultEffort").or_else(|| r.get("reasoningEffort")).cloned().unwrap_or(Value::Null),
                "access": access,
                "badges": r.get("badges").cloned().unwrap_or_else(|| json!([])),
                "source": "live",
            }));
        }
    } else {
        for mid in fallback_live_ids {
            if seen.insert(mid.clone()) {
                out.push(json!({
                    "id": mid,
                    "name": mid,
                    "displayName": mid,
                    "catalogKey": mid,
                    "available": true,
                    "availableNow": true,
                    "multimodal": false,
                    "source": "live",
                }));
            }
        }
    }
    for m in defaults {
        if let Some(id) = m.get("id").and_then(Value::as_str)
            && seen.insert(id.to_owned())
        {
            out.push(m);
        }
    }
    out
}

/// Generates a Freebuff-compatible Ed25519 keypair encoded in base64url (raw pubkey + PKCS#8 privkey).
pub fn generate_device_key_b64url() -> Result<(String, String), String> {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "keygen_failed".to_owned())?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "keyparse_failed".to_owned())?;
    Ok((
        b64url_encode(pair.public_key().as_ref()),
        b64url_encode(pkcs8.as_ref()),
    ))
}

/// Registers an Ed25519 public key at `POST {base}/api/v1/freebuff/device-keys`.
pub async fn register_device_key_via_exit(
    client: &reqwest::Client,
    exit: &Exit,
    base: &str,
    bearer_token: &str,
    public_key_b64url: &str,
) -> Option<String> {
    let url = format!("{}/api/v1/freebuff/device-keys", base.trim_end_matches('/'));
    let req = native_exit_resolver::request_for_exit(client, exit, reqwest::Method::POST, &url)
        .ok()?;
    let resp = req
        .bearer_auth(bearer_token)
        .header("x-codebuff-api-key", bearer_token)
        .header("x-freebuff-client", "cli")
        .timeout(Duration::from_secs(10))
        .json(&json!({
            "publicKey": public_key_b64url,
            "client": "cli",
        }))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let doc: Value = resp.json().await.ok()?;
    doc.get("keyId")
        .or_else(|| doc.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

/// Calls upstream `POST {base}/api/auth/cli/logout` best-effort for a bearer account.
pub async fn logout_cli_via_exit(
    client: &reqwest::Client,
    exit: &Exit,
    base: &str,
    bearer_token: &str,
) {
    let url = format!("{}/api/auth/cli/logout", base.trim_end_matches('/'));
    if let Ok(req) = native_exit_resolver::request_for_exit(client, exit, reqwest::Method::POST, &url)
    {
        let _ = req
            .bearer_auth(bearer_token)
            .header("x-codebuff-api-key", bearer_token)
            .timeout(Duration::from_secs(10))
            .json(&json!({}))
            .send()
            .await;
    }
}

/// Calls live Freebuff web `GET /api/chat/threads` using cookie auth.
pub async fn fetch_web_threads_via_exit(
    client: &reqwest::Client,
    exit: &Exit,
    web_base: &str,
    cookie: &str,
) -> Result<Value, String> {
    let url = format!("{}/api/chat/threads", web_base.trim_end_matches('/'));
    let req = native_exit_resolver::request_for_exit(client, exit, reqwest::Method::GET, &url)?;
    let resp = req
        .headers(super::native_freebuff_stream::build_web_headers(cookie, false))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("Web threads HTTP {}", resp.status().as_u16()));
    }
    let doc: Value = resp.json().await.map_err(|e| e.to_string())?;
    Ok(doc
        .get("threads")
        .cloned()
        .or_else(|| doc.as_array().map(|_| doc.clone()))
        .unwrap_or_else(|| json!([])))
}

/// Calls live Freebuff web `DELETE /api/chat/threads/{tid}` using cookie auth.
pub async fn delete_web_thread_via_exit(
    client: &reqwest::Client,
    exit: &Exit,
    web_base: &str,
    cookie: &str,
    thread_id: &str,
) -> Result<bool, String> {
    let encoded = super::native_relay_deploy::pct_encode(thread_id);
    let url = format!("{}/api/chat/threads/{encoded}", web_base.trim_end_matches('/'));
    let req = native_exit_resolver::request_for_exit(client, exit, reqwest::Method::DELETE, &url)?;
    let resp = req
        .headers(super::native_freebuff_stream::build_web_headers(cookie, false))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if resp.status().is_success() {
        Ok(true)
    } else if resp.status().as_u16() == 404 {
        Ok(false)
    } else {
        Err(format!("Delete thread HTTP {}", resp.status().as_u16()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_v1_catalog_merges_defaults_and_generates_b64url_ed25519_key() {
        let digest = sha256_hex("z-ai/glm-5.3-flash");
        let raw = json!({
            "protocol": 1,
            "version": "2026.12",
            "issuedAt": 1000,
            "refreshAt": 2000,
            "recommendedKey": "fbm-1",
            "sections": [{ "id": "fast", "label": "Fast", "tooltip": "" }],
            "costLadder": { "stops": [], "top": "", "newTab": "", "resetsAt": "" },
            "rows": [{
                "key": "fbm-1",
                "handle": "fbm1.abc",
                "displayName": "Live GLM 5.3",
                "tagline": "Fast",
                "multimodal": true,
                "premium": false,
                "access": "open",
                "legacyDigests": [digest]
            }]
        });
        let cat = parse_v1_catalog(&raw).unwrap();
        assert_eq!(cat["protocol"], 1);
        assert_eq!(cat["sections"].as_array().unwrap().len(), 1);
        let ids = extract_catalog_model_ids(&cat, 10_000);
        assert_eq!(ids, vec!["z-ai/glm-5.3-flash"]);
        let merged = merged_freebuff_models(Some(&cat), &[], 10_000);
        assert_eq!(merged[0]["id"], "z-ai/glm-5.3-flash");
        assert_eq!(merged[0]["source"], "live");
        assert!(merged.len() > 20);

        let (pub_k, priv_k) = generate_device_key_b64url().unwrap();
        assert!(!pub_k.contains('+') && !pub_k.contains('/') && !pub_k.contains('='));
        assert!(!priv_k.is_empty());
        assert!(super::super::native_zai_client::b64_decode(&pub_k).unwrap().len() == 32);
    }
}
