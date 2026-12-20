//! Native Rust scrypt password hashing/verification and AES-256-GCM .pgbackup envelope crypto.
//! Matches Node/Bun `scryptSync` defaults (N=16384, r=8, p=1) for passwords and backup KDF
//! (N=32768 seal, N in {16384, 32768, 65536}, r=8, p=1 open) with constant-time digest checks.
use ring::{
    aead,
    rand::{SecureRandom, SystemRandom},
};
use scrypt::{Params, scrypt};
use serde::Deserialize;
use serde_json::json;
use std::fmt::Write;
use subtle::ConstantTimeEq;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    HashPassword {
        password: String,
        salt: Option<String>,
    },
    VerifyPassword {
        password: String,
        salt: String,
        hash: String,
    },
    SealBackup {
        passphrase: String,
        plaintext: String,
    },
    OpenBackup {
        passphrase: String,
        #[serde(rename = "kdfN")]
        kdf_n: u32,
        #[serde(rename = "kdfR")]
        kdf_r: u32,
        #[serde(rename = "kdfP")]
        kdf_p: u32,
        salt: String,
        iv: String,
        tag: String,
        data: String,
    },
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").expect("writing to string");
    }
    out
}

fn hex_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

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

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn b64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for (idx, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let last = idx + 1 == bytes.len() / 4;
        let a = b64_val(chunk[0])?;
        let b = b64_val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !last || chunk[3] != b'=' {
                return None;
            }
            break;
        }
        let c = b64_val(chunk[2])?;
        out.push((b << 4) | (c >> 2));
        if chunk[3] == b'=' {
            if !last {
                return None;
            }
            break;
        }
        let d = b64_val(chunk[3])?;
        out.push((c << 6) | d);
    }
    Some(out)
}

fn log_n_for(n: u32) -> Option<u8> {
    match n {
        16_384 => Some(14),
        32_768 => Some(15),
        65_536 => Some(16),
        _ => None,
    }
}

fn derive_key(secret: &[u8], salt: &[u8], n: u32, r: u32, p: u32) -> Option<[u8; 32]> {
    let log_n = log_n_for(n)?;
    if r != 8 || p != 1 {
        return None;
    }
    let params = Params::new(log_n, r, p, 32).ok()?;
    let mut key = [0u8; 32];
    scrypt(secret, salt, &params, &mut key).ok()?;
    Some(key)
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let rng = SystemRandom::new();
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::HashPassword { password, salt } => {
            let salt = match salt {
                Some(s) if !s.is_empty() => s,
                _ => {
                    let mut raw = [0u8; 16];
                    rng.fill(&mut raw).ok()?;
                    hex_encode(&raw)
                }
            };
            let key = derive_key(password.as_bytes(), salt.as_bytes(), 16_384, 8, 1)?;
            json!({ "salt": salt, "hash": hex_encode(&key) })
        }
        Request::VerifyPassword {
            password,
            salt,
            hash,
        } => {
            let got = derive_key(password.as_bytes(), salt.as_bytes(), 16_384, 8, 1)?;
            let ok = hex_decode(&hash)
                .is_some_and(|want| want.len() == got.len() && bool::from(got.ct_eq(&want)));
            json!({ "ok": ok })
        }
        Request::SealBackup {
            passphrase,
            plaintext,
        } => {
            let mut salt = [0u8; 16];
            let mut iv = [0u8; 12];
            rng.fill(&mut salt).ok()?;
            rng.fill(&mut iv).ok()?;
            let key_bytes = derive_key(passphrase.as_bytes(), &salt, 32_768, 8, 1)?;
            let key = aead::UnboundKey::new(&aead::AES_256_GCM, &key_bytes).ok()?;
            let mut buf = plaintext.into_bytes();
            let tag = aead::LessSafeKey::new(key)
                .seal_in_place_separate_tag(
                    aead::Nonce::assume_unique_for_key(iv),
                    aead::Aad::empty(),
                    &mut buf,
                )
                .ok()?;
            json!({
                "kdf": {
                    "name": "scrypt",
                    "N": 32_768,
                    "r": 8,
                    "p": 1,
                    "salt": b64_encode(&salt),
                },
                "iv": b64_encode(&iv),
                "tag": b64_encode(tag.as_ref()),
                "data": b64_encode(&buf),
            })
        }
        Request::OpenBackup {
            passphrase,
            kdf_n,
            kdf_r,
            kdf_p,
            salt,
            iv,
            tag,
            data,
        } => {
            let (Some(salt), Some(iv), Some(tag), Some(mut ciphertext)) = (
                b64_decode(&salt),
                b64_decode(&iv),
                b64_decode(&tag),
                b64_decode(&data),
            ) else {
                return serde_json::to_vec(&json!({ "ok": false, "error": "invalid_envelope" }))
                    .ok();
            };
            if iv.len() != 12 || tag.len() != 16 {
                return serde_json::to_vec(&json!({ "ok": false, "error": "invalid_envelope" }))
                    .ok();
            }
            let Some(key_bytes) = derive_key(passphrase.as_bytes(), &salt, kdf_n, kdf_r, kdf_p)
            else {
                return serde_json::to_vec(&json!({ "ok": false, "error": "unsupported_kdf" }))
                    .ok();
            };
            let nonce = aead::Nonce::try_assume_unique_for_key(&iv).ok()?;
            let key = aead::UnboundKey::new(&aead::AES_256_GCM, &key_bytes).ok()?;
            ciphertext.extend_from_slice(&tag);
            match aead::LessSafeKey::new(key).open_in_place(
                nonce,
                aead::Aad::empty(),
                &mut ciphertext,
            ) {
                Ok(plain) => match std::str::from_utf8(plain) {
                    Ok(text) => json!({ "ok": true, "plaintext": text }),
                    Err(_) => json!({ "ok": false, "error": "invalid_envelope" }),
                },
                Err(_) => json!({ "ok": false, "error": "bad_passphrase" }),
            }
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Both buffers must be valid and disjoint for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_kdf_crypto_v1(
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
    fn password_hash_and_verify_roundtrip() {
        let hashed = eval(json!({
            "op": "hash_password",
            "password": "synthetic-password-1",
            "salt": "0123456789abcdef0123456789abcdef"
        }));
        let ok = eval(json!({
            "op": "verify_password",
            "password": "synthetic-password-1",
            "salt": hashed["salt"],
            "hash": hashed["hash"]
        }));
        assert_eq!(ok["ok"], true);
        let bad = eval(json!({
            "op": "verify_password",
            "password": "wrong-password",
            "salt": hashed["salt"],
            "hash": hashed["hash"]
        }));
        assert_eq!(bad["ok"], false);
    }

    #[test]
    fn backup_seal_and_open_roundtrip_and_rejects_bad_passphrase() {
        let sealed = eval(json!({
            "op": "seal_backup",
            "passphrase": "synthetic-passphrase",
            "plaintext": "{\"providers\":[],\"routes\":[]}"
        }));
        assert_eq!(sealed["kdf"]["N"], 32_768);
        let opened = eval(json!({
            "op": "open_backup",
            "passphrase": "synthetic-passphrase",
            "kdfN": sealed["kdf"]["N"],
            "kdfR": sealed["kdf"]["r"],
            "kdfP": sealed["kdf"]["p"],
            "salt": sealed["kdf"]["salt"],
            "iv": sealed["iv"],
            "tag": sealed["tag"],
            "data": sealed["data"]
        }));
        assert_eq!(opened["ok"], true);
        assert_eq!(opened["plaintext"], "{\"providers\":[],\"routes\":[]}");

        let wrong = eval(json!({
            "op": "open_backup",
            "passphrase": "wrong-passphrase",
            "kdfN": sealed["kdf"]["N"],
            "kdfR": sealed["kdf"]["r"],
            "kdfP": sealed["kdf"]["p"],
            "salt": sealed["kdf"]["salt"],
            "iv": sealed["iv"],
            "tag": sealed["tag"],
            "data": sealed["data"]
        }));
        assert_eq!(wrong["ok"], false);
        assert_eq!(wrong["error"], "bad_passphrase");
    }
}
