//! Native Rust HTTPS certificate & ACME HTTP-01 challenge validation.
//! Replaces the core validation layer of `backend/https.ts` without Bun.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HttpsMode {
    Off,
    Manual,
    Acme,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpsConfig {
    pub mode: HttpsMode,
    pub domain: Option<String>,
    pub cert_pem: Option<String>,
    pub key_pem: Option<String>,
    pub hsts: bool,
}

pub fn validate_pem_pair(cert_pem: &str, key_pem: &str) -> Result<(), &'static str> {
    if !cert_pem.contains("-----BEGIN CERTIFICATE-----")
        || !cert_pem.contains("-----END CERTIFICATE-----")
    {
        return Err("invalid_certificate");
    }
    let has_key = (key_pem.contains("-----BEGIN PRIVATE KEY-----")
        && key_pem.contains("-----END PRIVATE KEY-----"))
        || (key_pem.contains("-----BEGIN EC PRIVATE KEY-----")
            && key_pem.contains("-----END EC PRIVATE KEY-----"))
        || (key_pem.contains("-----BEGIN RSA PRIVATE KEY-----")
            && key_pem.contains("-----END RSA PRIVATE KEY-----"));
    if !has_key {
        return Err("invalid_private_key");
    }
    Ok(())
}

pub fn validate_acme_domain(domain: &str) -> Result<(), &'static str> {
    let trimmed = domain.trim();
    if trimmed.is_empty() || trimmed.len() > 253 || trimmed.contains("..") || !trimmed.contains('.')
    {
        return Err("invalid_domain");
    }
    let ok = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
    if !ok {
        return Err("invalid_domain");
    }
    Ok(())
}

pub fn validate_acme_token(token: &str) -> Result<(), &'static str> {
    if token.is_empty() || token.len() > 128 {
        return Err("invalid_acme_token");
    }
    let ok = token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !ok {
        return Err("invalid_acme_token");
    }
    Ok(())
}

pub fn validate_https_config(cfg: &HttpsConfig) -> Result<(), &'static str> {
    match cfg.mode {
        HttpsMode::Off => Ok(()),
        HttpsMode::Manual => validate_pem_pair(
            cfg.cert_pem.as_deref().unwrap_or(""),
            cfg.key_pem.as_deref().unwrap_or(""),
        ),
        HttpsMode::Acme => validate_acme_domain(cfg.domain.as_deref().unwrap_or("")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_pem_pairs_acme_domains_and_challenge_tokens() {
        let cert = "-----BEGIN CERTIFICATE-----\nABC\n-----END CERTIFICATE-----";
        let key = "-----BEGIN PRIVATE KEY-----\nXYZ\n-----END PRIVATE KEY-----";
        assert!(validate_pem_pair(cert, key).is_ok());
        assert!(validate_pem_pair("bad", key).is_err());
        assert!(validate_pem_pair(cert, "bad").is_err());

        assert!(validate_acme_domain("proxy.example.com").is_ok());
        assert!(validate_acme_domain("../evil.com").is_err());
        assert!(validate_acme_domain("localhost").is_err());

        assert!(validate_acme_token("abc_123-XYZ").is_ok());
        assert!(validate_acme_token("../../etc/passwd").is_err());
    }
}
