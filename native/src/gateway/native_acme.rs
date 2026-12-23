//! Pure-Rust RFC 8555 / RFC 8738 ACME building blocks (using `ring` — zero extra crates):
//! canonical P-256 JWK thumbprint, ES256 JWS signing, minimal PKCS#10 DER CSR builder
//! (DNS & IPv4 SAN), journaled atomic PEM pair storage, and HTTP-01 challenge registry.
#![allow(dead_code)]
use ring::digest::{SHA256, digest};
use ring::rand::SystemRandom;
use ring::signature::{
    ECDSA_P256_SHA256_ASN1_SIGNING, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn b64url(input: &[u8]) -> String {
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

pub enum Identifier<'a> {
    Dns(&'a str),
    Ip(Ipv4Addr),
}

/// Generates a fresh P-256 PKCS#8 private key DER document.
pub fn generate_p256_pkcs8() -> Result<Vec<u8>, &'static str> {
    let rng = SystemRandom::new();
    EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
        .map(|d| d.as_ref().to_vec())
        .map_err(|_| "ec_keygen_failed")
}

/// Extracts the RFC 7517 public JWK `{ crv, kty, x, y }` (canonical key order) from a P-256 PKCS#8 key.
pub fn p256_jwk(pkcs8: &[u8]) -> Result<Value, &'static str> {
    let rng = SystemRandom::new();
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8, &rng)
        .map_err(|_| "invalid_pkcs8")?;
    let pub_bytes = kp.public_key().as_ref();
    // Uncompressed EC point: 0x04 || X (32) || Y (32).
    if pub_bytes.len() != 65 || pub_bytes[0] != 0x04 {
        return Err("unexpected_ec_point");
    }
    let x = b64url(&pub_bytes[1..33]);
    let y = b64url(&pub_bytes[33..65]);
    Ok(json!({ "crv": "P-256", "kty": "EC", "x": x, "y": y }))
}

/// Computes the RFC 7638 SHA-256 JWK thumbprint (base64url, unpadded).
pub fn jwk_thumbprint(jwk: &Value) -> Result<String, &'static str> {
    let crv = jwk.get("crv").and_then(Value::as_str).ok_or("bad_jwk")?;
    let kty = jwk.get("kty").and_then(Value::as_str).ok_or("bad_jwk")?;
    let x = jwk.get("x").and_then(Value::as_str).ok_or("bad_jwk")?;
    let y = jwk.get("y").and_then(Value::as_str).ok_or("bad_jwk")?;
    let canonical = format!(r#"{{"crv":"{crv}","kty":"{kty}","x":"{x}","y":"{y}"}}"#);
    Ok(b64url(digest(&SHA256, canonical.as_bytes()).as_ref()))
}

/// Signs an RFC 8555 flattened JWS object using ES256 (fixed 64-byte IEEE-P1363 signature).
pub fn sign_acme_jws(
    pkcs8: &[u8],
    url: &str,
    nonce: &str,
    kid: Option<&str>,
    payload: Option<&Value>,
) -> Result<Value, &'static str> {
    let rng = SystemRandom::new();
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8, &rng)
        .map_err(|_| "invalid_pkcs8")?;
    let mut header = json!({ "alg": "ES256", "nonce": nonce, "url": url });
    if let Some(k) = kid.filter(|s| !s.is_empty()) {
        header["kid"] = json!(k);
    } else {
        header["jwk"] = p256_jwk(pkcs8)?;
    }
    let protected = b64url(header.to_string().as_bytes());
    let body = match payload {
        Some(v) => b64url(v.to_string().as_bytes()),
        None => String::new(),
    };
    let signing_input = format!("{protected}.{body}");
    let sig = kp
        .sign(&rng, signing_input.as_bytes())
        .map_err(|_| "sign_failed")?;
    Ok(json!({
        "protected": protected,
        "payload": body,
        "signature": b64url(sig.as_ref()),
    }))
}

fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body_len: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = Vec::with_capacity(body_len + 4);
    out.push(tag);
    if body_len < 128 {
        out.push(body_len as u8);
    } else if body_len < 256 {
        out.push(0x81);
        out.push(body_len as u8);
    } else {
        out.push(0x82);
        out.push((body_len >> 8) as u8);
        out.push((body_len & 0xff) as u8);
    }
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

fn der_oid(arcs: &[u32]) -> Vec<u8> {
    let mut body = vec![(arcs[0] * 40 + arcs[1]) as u8];
    for &arc in &arcs[2..] {
        let mut stack = vec![(arc & 0x7f) as u8];
        let mut v = arc >> 7;
        while v > 0 {
            stack.push(((v & 0x7f) | 0x80) as u8);
            v >>= 7;
        }
        stack.reverse();
        body.extend_from_slice(&stack);
    }
    der(0x06, &[&body])
}

/// Builds a minimal RFC 2986 PKCS#10 DER CSR with a SAN DNS or IPv4 extension.
pub fn build_csr_der(id: Identifier<'_>, pkcs8: &[u8]) -> Result<Vec<u8>, &'static str> {
    let rng = SystemRandom::new();
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8, &rng)
        .map_err(|_| "invalid_pkcs8")?;
    let pub_bytes = kp.public_key().as_ref();
    let spki_alg = der(
        0x30,
        &[
            &der_oid(&[1, 2, 840, 10045, 2, 1]),
            &der_oid(&[1, 2, 840, 10045, 3, 1, 7]),
        ],
    );
    let mut pub_bit = Vec::with_capacity(pub_bytes.len() + 1);
    pub_bit.push(0);
    pub_bit.extend_from_slice(pub_bytes);
    let spki = der(0x30, &[&spki_alg, &der(0x03, &[&pub_bit])]);

    let (subject, san_entry) = match id {
        Identifier::Dns(name) => {
            super::native_https::validate_acme_domain(name)?;
            let cn = der(
                0x30,
                &[
                    &der_oid(&[2, 5, 4, 3]),
                    &der(0x0c, &[name.as_bytes()]),
                ],
            );
            (
                der(0x30, &[&der(0x31, &[&cn])]),
                der(0x82, &[name.as_bytes()]),
            )
        }
        Identifier::Ip(ip) => {
            let octets = ip.octets();
            (der(0x30, &[]), der(0x87, &[&octets]))
        }
    };
    let ext = der(
        0x30,
        &[
            &der_oid(&[2, 5, 29, 17]),
            &der(0x04, &[&der(0x30, &[&san_entry])]),
        ],
    );
    let attr = der(
        0xa0,
        &[&der(
            0x30,
            &[
                &der_oid(&[1, 2, 840, 113549, 1, 9, 14]),
                &der(0x31, &[&der(0x30, &[&ext])]),
            ],
        )],
    );
    let version = [0x02u8, 0x01, 0x00];
    let info = der(0x30, &[&version, &subject, &spki, &attr]);
    let sig = kp.sign(&rng, &info).map_err(|_| "sign_failed")?;
    let mut sig_bit = Vec::with_capacity(sig.as_ref().len() + 1);
    sig_bit.push(0);
    sig_bit.extend_from_slice(sig.as_ref());
    let sig_alg = der(0x30, &[&der_oid(&[1, 2, 840, 10045, 4, 3, 2])]);
    Ok(der(0x30, &[&info, &sig_alg, &der(0x03, &[&sig_bit])]))
}

fn tls_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("tls")
}

fn cert_path(state_dir: &Path, id: &str) -> PathBuf {
    tls_dir(state_dir).join(format!("{id}-fullchain.pem"))
}

fn key_path(state_dir: &Path, id: &str) -> PathBuf {
    tls_dir(state_dir).join(format!("{id}-privkey.pem"))
}

fn journal_path(state_dir: &Path, id: &str) -> PathBuf {
    tls_dir(state_dir).join(format!("{id}-pair-before.json"))
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let parent = path.parent().ok_or("invalid_path")?;
    fs::create_dir_all(parent).map_err(|_| "mkdir_failed")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|_| "write_failed")?;
    tmp.write_all(bytes).map_err(|_| "write_failed")?;
    tmp.as_file().sync_all().map_err(|_| "write_failed")?;
    tmp.persist(path).map_err(|_| "write_failed")?;
    Ok(())
}

/// Reads the authoritative PEM pair for `id`, preferring the rollback journal if an
/// earlier write was interrupted between replacing the certificate and private key.
pub fn read_pem_pair(state_dir: &Path, id: &str) -> (Option<String>, Option<String>) {
    let jp = journal_path(state_dir, id);
    if jp.is_file()
        && let Ok(raw) = fs::read_to_string(&jp)
        && let Ok(doc) = serde_json::from_str::<Value>(&raw)
    {
        return (
            doc.get("cert").and_then(Value::as_str).map(str::to_owned),
            doc.get("key").and_then(Value::as_str).map(str::to_owned),
        );
    }
    (
        fs::read_to_string(cert_path(state_dir, id)).ok(),
        fs::read_to_string(key_path(state_dir, id)).ok(),
    )
}

/// Validates and atomically writes a PEM pair using a rollback journal.
pub fn write_pem_pair(
    state_dir: &Path,
    id: &str,
    cert_pem: &str,
    key_pem: &str,
) -> Result<(), &'static str> {
    super::native_https::validate_pem_pair(cert_pem, key_pem)?;
    let (prev_cert, prev_key) = read_pem_pair(state_dir, id);
    let jp = journal_path(state_dir, id);
    let journal = json!({ "cert": prev_cert, "key": prev_key });
    atomic_write(&jp, journal.to_string().as_bytes())?;
    atomic_write(&cert_path(state_dir, id), cert_pem.as_bytes())?;
    atomic_write(&key_path(state_dir, id), key_pem.as_bytes())?;
    let _ = fs::remove_file(&jp);
    Ok(())
}

fn challenges() -> &'static Mutex<HashMap<String, String>> {
    static MAP: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn set_http01_challenge(token: &str, key_auth: &str) -> Result<(), &'static str> {
    super::native_https::validate_acme_token(token)?;
    let mut guard = challenges().lock().map_err(|_| "lock_failed")?;
    guard.insert(token.to_owned(), key_auth.to_owned());
    Ok(())
}

pub fn clear_http01_challenge(token: &str) {
    if let Ok(mut guard) = challenges().lock() {
        guard.remove(token);
    }
}

pub fn lookup_http01_challenge(token: &str) -> Option<String> {
    challenges().lock().ok()?.get(token).cloned()
}

/// Returns a host-pinned `https://` redirect location, refusing untrusted `Host` headers
/// so port 80 cannot become an open redirect.
pub fn safe_https_redirect(
    req_host: Option<&str>,
    allowed_hosts: &[&str],
    https_port: u16,
    path_and_query: &str,
) -> Option<String> {
    let asked = req_host
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let chosen = allowed_hosts
        .iter()
        .copied()
        .find(|h| h.eq_ignore_ascii_case(&asked))
        .or_else(|| allowed_hosts.first().copied())?;
    if chosen.is_empty() {
        return None;
    }
    let suffix = if https_port == 443 {
        String::new()
    } else {
        format!(":{https_port}")
    };
    let pq = if path_and_query.starts_with('/') {
        path_and_query
    } else {
        "/"
    };
    Some(format!("https://{chosen}{suffix}{pq}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_jws_thumbprint_dns_and_ip_csr_and_journaled_pem_pair() {
        let pkcs8 = generate_p256_pkcs8().unwrap();
        let jwk = p256_jwk(&pkcs8).unwrap();
        assert_eq!(jwk["kty"], "EC");
        assert_eq!(jwk["crv"], "P-256");
        let tp = jwk_thumbprint(&jwk).unwrap();
        assert_eq!(tp.len(), 43);

        let jws = sign_acme_jws(
            &pkcs8,
            "https://acme.example/new-order",
            "nonce-1",
            None,
            Some(&json!({ "identifiers": [{ "type": "dns", "value": "gw.example.com" }] })),
        )
        .unwrap();
        assert!(jws["protected"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(jws["signature"].as_str().is_some_and(|s| !s.is_empty()));

        let csr_dns = build_csr_der(Identifier::Dns("gw.example.com"), &pkcs8).unwrap();
        assert_eq!(csr_dns[0], 0x30);
        let csr_ip = build_csr_der(Identifier::Ip(Ipv4Addr::new(198, 51, 100, 1)), &pkcs8).unwrap();
        assert_eq!(csr_ip[0], 0x30);

        let dir = tempfile::tempdir().unwrap();
        let cert = "-----BEGIN CERTIFICATE-----\nAAA\n-----END CERTIFICATE-----";
        let key = "-----BEGIN PRIVATE KEY-----\nBBB\n-----END PRIVATE KEY-----";
        write_pem_pair(dir.path(), "acme", cert, key).unwrap();
        assert_eq!(
            read_pem_pair(dir.path(), "acme"),
            (Some(cert.to_owned()), Some(key.to_owned()))
        );
        assert!(!journal_path(dir.path(), "acme").exists());

        set_http01_challenge("tok_123-abc", "tok_123-abc.thumb").unwrap();
        assert_eq!(
            lookup_http01_challenge("tok_123-abc").as_deref(),
            Some("tok_123-abc.thumb")
        );
        clear_http01_challenge("tok_123-abc");
        assert!(lookup_http01_challenge("tok_123-abc").is_none());

        assert_eq!(
            safe_https_redirect(Some("evil.example"), &["gw.example.com"], 443, "/v1/models"),
            Some("https://gw.example.com/v1/models".to_owned())
        );
    }
}
