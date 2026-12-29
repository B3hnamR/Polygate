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
const B64STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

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

fn b64std_pem(input: &[u8]) -> String {
    let mut raw = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        raw.push(B64STD[((n >> 18) & 63) as usize] as char);
        raw.push(B64STD[((n >> 12) & 63) as usize] as char);
        raw.push(if chunk.len() > 1 {
            B64STD[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        raw.push(if chunk.len() > 2 {
            B64STD[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    let mut out = String::with_capacity(raw.len() + raw.len() / 64 + 1);
    for (i, ch) in raw.bytes().enumerate() {
        if i > 0 && i % 64 == 0 {
            out.push('\n');
        }
        out.push(ch as char);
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
                &[&der_oid(&[2, 5, 4, 3]), &der(0x0c, &[name.as_bytes()])],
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

pub(super) fn tls_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("tls")
}

fn cert_path(state_dir: &Path, id: &str) -> PathBuf {
    tls_dir(state_dir).join(format!("{id}-fullchain.pem"))
}

fn key_path(state_dir: &Path, id: &str) -> PathBuf {
    tls_dir(state_dir).join(format!("{id}-privkey.pem"))
}

pub(super) fn journal_path(state_dir: &Path, id: &str) -> PathBuf {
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
    if journal_path(state_dir, id).exists() {
        let doc = fs::read(journal_path(state_dir, id))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .unwrap_or_default();
        return (
            doc["cert"].as_str().map(str::to_owned),
            doc["key"].as_str().map(str::to_owned),
        );
    }
    let cert = cert_path(state_dir, id);
    let key = key_path(state_dir, id);
    if !cert.exists() && !key.exists() {
        match id {
            "manual" => return read_pem_pair(state_dir, "custom"),
            "acme" => return read_pem_pair(state_dir, "domain"),
            _ => {}
        }
    }
    (fs::read_to_string(cert).ok(), fs::read_to_string(key).ok())
}

pub(super) fn pair_present(state_dir: &Path, id: &str) -> bool {
    journal_path(state_dir, id).exists()
        || cert_path(state_dir, id).exists()
        || key_path(state_dir, id).exists()
        || match id {
            "manual" => pair_present(state_dir, "custom"),
            "acme" => pair_present(state_dir, "domain"),
            _ => false,
        }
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
    fs::remove_file(&jp).map_err(|_| "journal_commit_failed")
}

// Publish only after bind and certificate validation. Hold the vault write lock
// during the compare and pair write so concurrent edits cannot be overwritten.
pub(super) fn save_candidate(
    state_dir: &Path,
    expected: Option<&Value>,
    candidate: &Value,
) -> Result<(), String> {
    let id = match candidate["mode"].as_str() {
        Some("manual" | "custom") => "manual",
        Some("ip") => "ip",
        Some("domain" | "acme") => "acme",
        _ => return Err("Unsupported HTTPS mode".into()),
    };
    let cert = candidate["certPem"].as_str().ok_or("Missing certificate")?;
    let key = candidate["keyPem"].as_str().ok_or("Missing key")?;
    let mut previous = None;
    let result = crate::storage::update_settings(state_dir, |s| {
        if s.get("https") != expected {
            return Err("HTTPS settings changed during installation.");
        }
        previous = Some(read_pem_pair(state_dir, id));
        write_pem_pair(state_dir, id, cert, key)?;
        s["https"] = candidate.clone();
        Ok(())
    });
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(reason)) => Err(reason.into()),
        Err(_) => {
            if let Some((old_cert, old_key)) = previous {
                let journal = json!({"cert":old_cert,"key":old_key});
                atomic_write(&journal_path(state_dir, id), journal.to_string().as_bytes())?;
            }
            Err("Could not save HTTPS settings.".into())
        }
    }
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

async fn acme_post(
    client: &reqwest::Client,
    pkcs8: &[u8],
    url: &str,
    nonce: &mut String,
    new_nonce_url: &str,
    kid: Option<&str>,
    payload: Option<&Value>,
) -> Result<(reqwest::header::HeaderMap, String), String> {
    for attempt in 0..2 {
        if nonce.is_empty() {
            let r = client
                .head(new_nonce_url)
                .timeout(std::time::Duration::from_secs(15))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            *nonce = r
                .headers()
                .get("replay-nonce")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
        }
        let jws = sign_acme_jws(pkcs8, url, nonce, kid, payload).map_err(str::to_owned)?;
        let resp = client
            .post(url)
            .header("content-type", "application/jose+json")
            .timeout(std::time::Duration::from_secs(30))
            .json(&jws)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = resp.status();
        let hdrs = resp.headers().clone();
        *nonce = hdrs
            .get("replay-nonce")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let text = resp.text().await.unwrap_or_default();
        if status.is_success() {
            return Ok((hdrs, text));
        }
        if attempt == 0 && text.contains("badNonce") {
            continue;
        }
        return Err(format!("ACME HTTP {}: {text}", status.as_u16()));
    }
    Err("ACME badNonce retry exhausted".to_owned())
}

/// Runs a complete RFC 8555 ACME HTTP-01 issuance flow against `directory_url`
/// and atomically stores the resulting certificate + private key PEM pair.
#[allow(clippy::too_many_arguments)]
pub async fn issue_certificate(
    client: &reqwest::Client,
    directory_url: &str,
    identifier: Identifier<'_>,
    acct_pkcs8: &[u8],
    cert_pkcs8: &[u8],
    state_dir: &Path,
    store_id: &str,
    email: Option<&str>,
) -> Result<(String, String), String> {
    let (cert, key) = request_pair(
        client,
        directory_url,
        identifier,
        acct_pkcs8,
        cert_pkcs8,
        email,
    )
    .await?;
    write_pem_pair(state_dir, store_id, &cert, &key).map_err(str::to_owned)?;
    Ok((cert, key))
}

async fn request_pair(
    client: &reqwest::Client,
    directory_url: &str,
    identifier: Identifier<'_>,
    acct_pkcs8: &[u8],
    cert_pkcs8: &[u8],
    email: Option<&str>,
) -> Result<(String, String), String> {
    let dir: Value = client
        .get(directory_url)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let new_nonce = dir["newNonce"]
        .as_str()
        .ok_or("ACME directory missing newNonce")?;
    let new_account = dir["newAccount"]
        .as_str()
        .ok_or("ACME directory missing newAccount")?;
    let new_order = dir["newOrder"]
        .as_str()
        .ok_or("ACME directory missing newOrder")?;
    let mut nonce = String::new();

    let mut acct_payload = json!({ "termsOfServiceAgreed": true });
    if let Some(em) = email.filter(|s| !s.trim().is_empty()) {
        acct_payload["contact"] = json!([format!("mailto:{}", em.trim())]);
    }
    let (acct_hdrs, _) = acme_post(
        client,
        acct_pkcs8,
        new_account,
        &mut nonce,
        new_nonce,
        None,
        Some(&acct_payload),
    )
    .await?;
    let kid = acct_hdrs
        .get("location")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        .ok_or("ACME newAccount missing Location header")?;

    let (id_obj, is_ip) = match identifier {
        Identifier::Dns(name) => (json!({ "type": "dns", "value": name }), false),
        Identifier::Ip(ip) => (json!({ "type": "ip", "value": ip.to_string() }), true),
    };
    let mut order_req = json!({ "identifiers": [id_obj] });
    if is_ip {
        order_req["profile"] = json!("shortlived");
    }
    let (order_hdrs, order_text) = acme_post(
        client,
        acct_pkcs8,
        new_order,
        &mut nonce,
        new_nonce,
        Some(&kid),
        Some(&order_req),
    )
    .await?;
    let order_url = order_hdrs
        .get("location")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let mut order: Value = serde_json::from_str(&order_text).map_err(|e| e.to_string())?;
    let thumb =
        jwk_thumbprint(&p256_jwk(acct_pkcs8).map_err(str::to_owned)?).map_err(str::to_owned)?;

    if let Some(authzs) = order["authorizations"].as_array().cloned() {
        for authz_val in authzs {
            let Some(authz_url) = authz_val.as_str() else {
                continue;
            };
            let (_, authz_text) = acme_post(
                client,
                acct_pkcs8,
                authz_url,
                &mut nonce,
                new_nonce,
                Some(&kid),
                None,
            )
            .await?;
            let authz: Value = serde_json::from_str(&authz_text).map_err(|e| e.to_string())?;
            if authz["status"] == "valid" {
                continue;
            }
            let ch = authz["challenges"]
                .as_array()
                .and_then(|arr| arr.iter().find(|c| c["type"] == "http-01"))
                .ok_or("ACME offered no http-01 challenge")?;
            let token = ch["token"].as_str().ok_or("Missing challenge token")?;
            let ch_url = ch["url"].as_str().ok_or("Missing challenge URL")?;
            set_http01_challenge(token, &format!("{token}.{thumb}")).map_err(str::to_owned)?;
            struct ChallengeGuard(String);
            impl Drop for ChallengeGuard {
                fn drop(&mut self) {
                    clear_http01_challenge(&self.0);
                }
            }
            let _ch_guard = ChallengeGuard(token.to_owned());
            acme_post(
                client,
                acct_pkcs8,
                ch_url,
                &mut nonce,
                new_nonce,
                Some(&kid),
                Some(&json!({})),
            )
            .await?;
            let mut validated = false;
            for i in 0..45 {
                let (_, st_text) = acme_post(
                    client,
                    acct_pkcs8,
                    authz_url,
                    &mut nonce,
                    new_nonce,
                    Some(&kid),
                    None,
                )
                .await?;
                let st_doc: Value = serde_json::from_str(&st_text).unwrap_or(json!({}));
                if st_doc["status"] == "valid" {
                    validated = true;
                    break;
                }
                if st_doc["status"] == "invalid" {
                    return Err("ACME http-01 validation failed".to_owned());
                }
                tokio::time::sleep(std::time::Duration::from_millis(if i < 3 {
                    50
                } else {
                    500
                }))
                .await;
            }
            drop(_ch_guard);
            if !validated {
                return Err("ACME validation timed out".to_owned());
            }
        }
    }

    let finalize_url = order["finalize"]
        .as_str()
        .ok_or("ACME order missing finalize URL")?
        .to_owned();
    let csr_der = build_csr_der(identifier, cert_pkcs8).map_err(str::to_owned)?;
    let (_, fin_text) = acme_post(
        client,
        acct_pkcs8,
        &finalize_url,
        &mut nonce,
        new_nonce,
        Some(&kid),
        Some(&json!({ "csr": b64url(&csr_der) })),
    )
    .await?;
    order = serde_json::from_str(&fin_text).unwrap_or(order);
    let poll_ms = if directory_url.contains("127.0.0.1") || directory_url.contains("localhost") {
        50
    } else {
        1500
    };
    let mut tries = 0;
    while order["status"] != "valid" && !order_url.is_empty() && tries < 40 {
        tokio::time::sleep(std::time::Duration::from_millis(poll_ms)).await;
        let (_, pol_text) = acme_post(
            client,
            acct_pkcs8,
            &order_url,
            &mut nonce,
            new_nonce,
            Some(&kid),
            None,
        )
        .await?;
        order = serde_json::from_str(&pol_text).unwrap_or(order);
        if order["status"] == "invalid" {
            return Err("ACME certificate order rejected".to_owned());
        }
        tries += 1;
    }
    let cert_url = order["certificate"]
        .as_str()
        .ok_or("ACME order missing certificate URL")?;
    let (_, cert_pem) = acme_post(
        client,
        acct_pkcs8,
        cert_url,
        &mut nonce,
        new_nonce,
        Some(&kid),
        None,
    )
    .await?;
    let key_b64 = b64std_pem(cert_pkcs8);
    let key_pem = format!("-----BEGIN PRIVATE KEY-----\n{key_b64}\n-----END PRIVATE KEY-----\n");

    Ok((cert_pem, key_pem))
}

const LETSENCRYPT_DIRECTORY: &str = "https://acme-v02.api.letsencrypt.org/directory";
const LETSENCRYPT_STAGING_DIRECTORY: &str =
    "https://acme-staging-v02.api.letsencrypt.org/directory";

pub fn default_directory_url(staging: bool) -> &'static str {
    if staging {
        LETSENCRYPT_STAGING_DIRECTORY
    } else {
        LETSENCRYPT_DIRECTORY
    }
}

fn load_or_create_account_key(state_dir: &Path, directory_url: &str) -> Result<Vec<u8>, String> {
    let dir = tls_dir(state_dir);
    let key_file = dir.join("acme-account.der");
    let meta_file = dir.join("acme-account.dir");
    if key_file.is_file()
        && let Ok(saved_dir) = fs::read_to_string(&meta_file)
        && saved_dir.trim() == directory_url
        && let Ok(bytes) = fs::read(&key_file)
        && !bytes.is_empty()
    {
        return Ok(bytes);
    }
    let fresh = generate_p256_pkcs8().map_err(str::to_owned)?;
    atomic_write(&key_file, &fresh).map_err(str::to_owned)?;
    atomic_write(&meta_file, directory_url.as_bytes()).map_err(str::to_owned)?;
    Ok(fresh)
}

/// Runs ACME renewal directly from `settings.https` and persists the resulting PEM pair.
pub async fn renew_from_settings(client: &reqwest::Client, state_dir: &Path) -> (u16, Value) {
    let Ok(_guard) = super::native_https_ops::ISSUANCE.try_lock() else {
        return (
            409,
            json!({"ok":false,"error":"HTTPS change already running."}),
        );
    };
    super::native_tls_server::until_stopped(renew_current(client, state_dir))
        .await
        .unwrap_or_else(|| (409, json!({"ok":false,"error":"HTTPS renewal cancelled."})))
}

async fn renew_current(client: &reqwest::Client, state_dir: &Path) -> (u16, Value) {
    let settings = crate::storage::load_settings(state_dir).unwrap_or(json!({}));
    let previous = settings.get("https");
    renew_candidate(
        client,
        state_dir,
        previous,
        previous.cloned().unwrap_or(json!({})),
        super::native_tls_server::revision(),
    )
    .await
}

pub(super) async fn renew_candidate(
    client: &reqwest::Client,
    state_dir: &Path,
    previous: Option<&Value>,
    mut https: Value,
    revision: u64,
) -> (u16, Value) {
    let mode = https
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("off")
        .to_owned();
    let domain = https
        .get("domain")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let ip_str = https
        .get("ip")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let email = https
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let staging = https
        .get("staging")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let directory_url = https
        .get("directoryUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_directory_url(staging))
        .to_owned();

    let parsed_ip = match mode.as_str() {
        "off" => {
            return (
                400,
                json!({ "ok": false, "error": "HTTPS is not enabled with a domain to renew" }),
            );
        }
        "manual" | "custom" => {
            return (
                400,
                json!({ "ok": false, "mode": mode, "error": "Manual certificates must be replaced directly" }),
            );
        }
        "ip" => match ip_str.parse::<Ipv4Addr>() {
            Ok(ip) => Some(ip),
            Err(_) => {
                return (
                    400,
                    json!({ "ok": false, "mode": mode, "error": "Valid IPv4 address required for IP certificate renewal" }),
                );
            }
        },
        "acme" | "domain" => {
            if let Err(e) = super::native_https::validate_acme_domain(&domain) {
                return (
                    400,
                    json!({ "ok": false, "mode": mode, "domain": domain, "error": e }),
                );
            }
            None
        }
        other => {
            return (
                400,
                json!({ "ok": false, "mode": other, "error": "Unsupported HTTPS mode for ACME renewal" }),
            );
        }
    };

    let identifier = match parsed_ip {
        Some(ip) => Identifier::Ip(ip),
        None => Identifier::Dns(&domain),
    };
    let acct_key = match load_or_create_account_key(state_dir, &directory_url) {
        Ok(k) => k,
        Err(e) => {
            return (
                500,
                json!({ "ok": false, "mode": mode, "domain": domain, "error": e }),
            );
        }
    };
    let cert_key = match generate_p256_pkcs8() {
        Ok(k) => k,
        Err(e) => {
            return (
                500,
                json!({ "ok": false, "mode": mode, "domain": domain, "error": e }),
            );
        }
    };

    let http_port = https
        .get("httpPort")
        .and_then(Value::as_u64)
        .filter(|&p| (1..=65535).contains(&p))
        .unwrap_or(80) as u16;
    let is_loopback_dir =
        directory_url.contains("127.0.0.1") || directory_url.contains("localhost");
    let _http01_guard = if super::native_tls_server::serves_challenges(http_port) {
        None
    } else {
        match super::native_https_ops::spawn_http01_listener(http_port).await {
            Ok(g) => Some(g),
            Err(e) if is_loopback_dir => {
                let _ = e;
                None
            }
            Err(e) => {
                return (
                    502,
                    json!({ "ok": false, "mode": mode, "domain": domain, "ip": ip_str, "error": e }),
                );
            }
        }
    };

    let issued = request_pair(
        client,
        &directory_url,
        identifier,
        &acct_key,
        &cert_key,
        email.as_deref(),
    )
    .await;
    if let Some(guard) = _http01_guard {
        guard.close().await;
    }
    match issued {
        Ok((cert_pem, key_pem)) => {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            let issuer = if directory_url.contains("letsencrypt") {
                "Let's Encrypt"
            } else {
                directory_url.as_str()
            };
            if let Some((nb, na)) = super::native_https_ops::parse_cert_validity(&cert_pem) {
                https["issuedAt"] = json!(nb);
                https["expiresAt"] = json!(na);
            }
            https["certPem"] = json!(cert_pem);
            https["keyPem"] = json!(key_pem);
            https["issuer"] = json!(issuer);
            https["lastError"] = json!("");
            https["active"] = json!(true);
            https["renewedAt"] = json!(now_ms);
            if let Err(e) =
                super::native_tls_server::install(state_dir, previous, &https, revision).await
            {
                return (502, json!({"ok":false,"error":e}));
            }
            (
                200,
                json!({
                    "ok": true,
                    "mode": mode,
                    "domain": domain,
                    "ip": ip_str,
                    "issuer": issuer,
                    "renewedAt": now_ms,
                }),
            )
        }
        Err(e) => (
            200,
            json!({
                "ok": false,
                "mode": mode,
                "domain": domain,
                "ip": ip_str,
                "error": e,
            }),
        ),
    }
}

#[cfg(test)]
mod staging_tests {
    use super::*;

    #[test]
    fn default_directory_honors_staging_flag() {
        assert_eq!(
            default_directory_url(false),
            "https://acme-v02.api.letsencrypt.org/directory"
        );
        assert_eq!(
            default_directory_url(true),
            "https://acme-staging-v02.api.letsencrypt.org/directory"
        );
    }
}
