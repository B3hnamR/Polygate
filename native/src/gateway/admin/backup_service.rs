//! Native Rust `.pgbackup` creation, decryption, and validation service for the desktop host.
//! Matches `backend/backup.ts` format (`polygate-backup` v1, scrypt N=32768 seal, N in
//! {16384, 32768, 65536} open, AES-256-GCM, strips `admin` and ephemeral routes).
#![allow(dead_code)]
use super::deepai_http::decode_base64;
use ring::{
    aead,
    rand::{SecureRandom, SystemRandom},
};
use scrypt::{Params, scrypt};
use serde_json::{Value, json};
use std::collections::HashSet;

const FORMAT: &str = "polygate-backup";
const SEAL_N: u32 = 32_768;
const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TABLE[((n >> 18) & 63) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64_TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64_TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn derive_key(
    passphrase: &str,
    salt: &[u8],
    n: u32,
    r: u32,
    p: u32,
) -> Result<[u8; 32], &'static str> {
    let log_n = match n {
        16_384 => 14,
        32_768 => 15,
        65_536 => 16,
        _ => return Err("unsupported_kdf"),
    };
    if r != 8 || p != 1 {
        return Err("unsupported_kdf");
    }
    let params = Params::new(log_n, r, p, 32).map_err(|_| "unsupported_kdf")?;
    let mut out = [0u8; 32];
    scrypt(passphrase.as_bytes(), salt, &params, &mut out).map_err(|_| "kdf_failed")?;
    Ok(out)
}

pub fn create_backup(
    settings: &Value,
    passphrase: &str,
    app_version: &str,
) -> Result<Value, &'static str> {
    if passphrase.chars().count() < 8 {
        return Err("passphrase_too_short");
    }
    let mut content = settings.as_object().cloned().ok_or("invalid_settings")?;
    content.remove("admin");
    if let Some(routes) = content.get_mut("routes").and_then(Value::as_array_mut) {
        routes.retain(|r| !r.get("ephemeral").and_then(Value::as_bool).unwrap_or(false));
    }
    let providers_len = content
        .get("providers")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let routes_len = content
        .get("routes")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let keys_len = content
        .get("keys")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let mut plaintext =
        serde_json::to_vec(&Value::Object(content)).map_err(|_| "serialize_failed")?;

    let rng = SystemRandom::new();
    let mut salt = [0u8; 16];
    let mut iv = [0u8; 12];
    rng.fill(&mut salt).map_err(|_| "rng_failed")?;
    rng.fill(&mut iv).map_err(|_| "rng_failed")?;
    let key_bytes = derive_key(passphrase, &salt, SEAL_N, 8, 1)?;
    let key = aead::UnboundKey::new(&aead::AES_256_GCM, &key_bytes).map_err(|_| "cipher_failed")?;
    let tag = aead::LessSafeKey::new(key)
        .seal_in_place_separate_tag(
            aead::Nonce::assume_unique_for_key(iv),
            aead::Aad::empty(),
            &mut plaintext,
        )
        .map_err(|_| "cipher_failed")?;

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let (date, hour, minute) = super::native_zai_maint::local_date_parts(now_ms, 0.0);
    let sec = (now_ms / 1000) % 60;
    let created = format!("{date}T{hour:02}:{minute:02}:{sec:02}Z");
    let filename = format!("polygate-backup-{date}.pgbackup");
    let envelope = json!({
        "format": FORMAT,
        "version": 1,
        "app": app_version,
        "created": created,
        "kdf": { "name": "scrypt", "N": SEAL_N, "r": 8, "p": 1, "salt": b64_encode(&salt) },
        "iv": b64_encode(&iv),
        "tag": b64_encode(tag.as_ref()),
        "data": b64_encode(&plaintext),
    });
    Ok(json!({
        "content": serde_json::to_string(&envelope).map_err(|_| "serialize_failed")?,
        "filename": filename,
        "created": created,
        "providers": providers_len,
        "routes": routes_len,
        "keys": keys_len,
    }))
}

fn has_unique_ids(items: &[Value], key: &str) -> bool {
    let mut seen = HashSet::with_capacity(items.len());
    for item in items {
        let Some(id) = item.get(key).and_then(Value::as_str) else {
            return false;
        };
        if !seen.insert(id) {
            return false;
        }
    }
    true
}

pub fn open_backup(raw_envelope: &str, passphrase: &str) -> Result<Value, &'static str> {
    if passphrase.chars().count() < 8 {
        return Err("passphrase_too_short");
    }
    let env: Value = serde_json::from_str(raw_envelope).map_err(|_| "not_backup")?;
    if env.get("format").and_then(Value::as_str) != Some(FORMAT)
        || env.get("version").and_then(Value::as_i64) != Some(1)
    {
        return Err("not_backup");
    }
    let kdf = env
        .get("kdf")
        .and_then(Value::as_object)
        .ok_or("not_backup")?;
    let n = kdf
        .get("N")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or("unsupported_kdf")?;
    let r = kdf
        .get("r")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or("unsupported_kdf")?;
    let p = kdf
        .get("p")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or("unsupported_kdf")?;
    let salt_b64 = kdf
        .get("salt")
        .and_then(Value::as_str)
        .ok_or("not_backup")?;
    let iv_b64 = env.get("iv").and_then(Value::as_str).ok_or("not_backup")?;
    let tag_b64 = env.get("tag").and_then(Value::as_str).ok_or("not_backup")?;
    let data_b64 = env
        .get("data")
        .and_then(Value::as_str)
        .ok_or("not_backup")?;

    let salt = decode_base64(salt_b64).map_err(|_| "bad_passphrase")?;
    let iv = decode_base64(iv_b64).map_err(|_| "bad_passphrase")?;
    let tag = decode_base64(tag_b64).map_err(|_| "bad_passphrase")?;
    let mut ciphertext = decode_base64(data_b64).map_err(|_| "bad_passphrase")?;
    if iv.len() != 12 || tag.len() != 16 {
        return Err("bad_passphrase");
    }
    let key_bytes = derive_key(passphrase, &salt, n, r, p)?;
    let nonce = aead::Nonce::try_assume_unique_for_key(&iv).map_err(|_| "bad_passphrase")?;
    let key = aead::UnboundKey::new(&aead::AES_256_GCM, &key_bytes).map_err(|_| "cipher_failed")?;
    ciphertext.extend_from_slice(&tag);
    let plain = aead::LessSafeKey::new(key)
        .open_in_place(nonce, aead::Aad::empty(), &mut ciphertext)
        .map_err(|_| "bad_passphrase")?;
    let parsed: Value = serde_json::from_slice(plain).map_err(|_| "invalid_settings")?;
    validated_settings(parsed)
}

pub(super) fn validated_settings(parsed: Value) -> Result<Value, &'static str> {
    let obj = parsed.as_object().ok_or("invalid_settings")?;
    if obj.contains_key("__proto__")
        || obj.contains_key("constructor")
        || obj.contains_key("prototype")
    {
        return Err("invalid_settings");
    }
    let providers = obj
        .get("providers")
        .and_then(Value::as_array)
        .ok_or("invalid_settings")?;
    let routes = obj
        .get("routes")
        .and_then(Value::as_array)
        .ok_or("invalid_settings")?;
    let keys = obj
        .get("keys")
        .and_then(Value::as_array)
        .ok_or("invalid_settings")?;
    if !has_unique_ids(providers, "id")
        || !has_unique_ids(routes, "id")
        || !has_unique_ids(keys, "id")
    {
        return Err("duplicate_ids");
    }
    // Earlier v2 dashboards wrote only the hub switches until the first server was added.
    if let Some(hub) = obj.get("mcp") {
        let hub = hub.as_object().ok_or("invalid_mcp")?;
        if let Some(rows) = hub.get("servers") {
            let servers = rows.as_array().ok_or("invalid_mcp")?;
            if !has_unique_ids(servers, "id")
                || !has_unique_ids(servers, "name")
                || servers.iter().any(|server| {
                    !matches!(server["transport"].as_str(), Some("http" | "sse" | "stdio"))
                        || ["id", "name"]
                            .iter()
                            .any(|k| server[*k].as_str().is_none_or(|v| v.trim().is_empty()))
                })
            {
                return Err("invalid_mcp");
            }
        }
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seals_opens_strips_admin_and_ephemeral_routes() {
        let settings = json!({
            "enabled": true,
            "admin": { "password": { "hash": "HASH-VALUE" } },
            "providers": [{ "id": "p1", "name": "One" }],
            "routes": [
                { "id": "direct", "kind": "direct" },
                { "id": "tmp", "kind": "proxy", "ephemeral": true },
                {"id":"relay-test","name":"Backed-up relay","token":"relay-secret-token-1234"}
            ],
            "keys": [{ "id": "k1", "value": "pg-test" }]
        });
        let created = create_backup(&settings, "synthetic-passphrase", "2.0.0").unwrap();
        assert_eq!(created["providers"], 1);
        assert_eq!(created["routes"], 2);
        assert_eq!(created["keys"], 1);
        let content = created["content"].as_str().unwrap();

        let opened = open_backup(content, "synthetic-passphrase").unwrap();
        assert!(opened.get("admin").is_none());
        assert_eq!(opened["routes"].as_array().unwrap().len(), 2);
        assert_eq!(opened["routes"][1]["token"], "relay-secret-token-1234");
        assert!(regex::Regex::new(r"^polygate-backup-\d{4}-\d{2}-\d{2}\.pgbackup$")
            .unwrap().is_match(created["filename"].as_str().unwrap()));
        for value in ["Backed-up relay","HASH-VALUE","relay-secret-token-1234","pg-test"] {
            assert!(!content.contains(value));
        }
        let pass = "synthetic-passphrase";
        assert_eq!(open_backup("not json",pass).unwrap_err(),"not_backup");
        let mut envelope:Value = serde_json::from_str(content).unwrap();
        let mut data = decode_base64(envelope["data"].as_str().unwrap()).unwrap();
        data[0] ^= 1;
        envelope["data"] = json!(b64_encode(&data));
        assert_eq!(open_backup(&envelope.to_string(),pass).unwrap_err(),"bad_passphrase");
        for (field, invalid) in [("N",1u64<<24),("N",(1u64<<32)+16384),("p",(1u64<<32)+1),("r",(1u64<<32)+8)] {
            let mut envelope:Value = serde_json::from_str(content).unwrap();
            envelope["kdf"][field] = json!(invalid);
            assert_eq!(open_backup(&envelope.to_string(),pass).unwrap_err(),"unsupported_kdf");
        }
        assert_eq!(
            open_backup(content, "wrong-passphrase").unwrap_err(),
            "bad_passphrase"
        );
        assert_eq!(
            create_backup(&settings, "short", "2.0.0").unwrap_err(),
            "passphrase_too_short"
        );
    }
    // Public interoperability vector from Node crypto using the legacy settings
    // shape. No profile, account or actual backup is involved.
    // Only the synthetic fixture is emitted. The Node test reads this line from
    // cargo test --show-output, without opening the desktop or a user profile.
    #[test]
    fn emit_synthetic_backup_for_node_interop() {
        let data = json!({"providers":[{"id":"p1"}],"routes":[{"id":"direct"}],"keys":[]});
        let sealed = create_backup(&data, "synthetic-backup-passphrase", "fixture").unwrap();
        println!("PG_SYNTHETIC_BACKUP={}",sealed["content"].as_str().unwrap());
    }

    #[test]
    fn legacy_node_envelope_opens_and_rejects_wrong_password() {
        let envelope = r#"{"format":"polygate-backup","version":1,"kdf":{"N":32768,"r":8,"p":1,"salt":"e3t7e3t7e3t7e3t7e3t7ew=="},"iv":"ODg4ODg4ODg4ODg4","tag":"WxGaLn4OOHV9bqi4d1MD7w==","data":"vT7e5D5W8gjSihsvjQKuJPAT0DG44tZ2UBk/dXaKGTil6IlyegP2bVrUD+QSiHkWXPhfjkB09/DM4oZRO7v1dQ=="}"#;
        let settings = open_backup(envelope, "synthetic-backup-passphrase").unwrap();
        assert_eq!(settings,json!({"providers":[{"id":"p1"}],"routes":[{"id":"direct"}],"keys":[]}));
        assert_eq!(open_backup(envelope, "wrong-password").unwrap_err(),"bad_passphrase");
    }
}
