//! Native Rust dashboard authentication: scrypt password hashing, HMAC-SHA256 session
//! cookies, `Set-Cookie` formatting, and bounded IP login lockout matching `backend/auth.ts`.
#![allow(dead_code)]
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use scrypt::{Params, scrypt};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::net::IpAddr;
use subtle::ConstantTimeEq;

pub const SESSION_COOKIE: &str = "polygate_session";
pub const DAY_MS: u64 = 86_400_000;

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").expect("writing to string");
    }
    out
}

fn hex_decode(input: &str) -> Option<Vec<u8>> {
    let b = input.as_bytes();
    if !b.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 2);
    for pair in b.as_chunks::<2>().0 {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

pub fn hash_password(password: &str, salt: Option<&str>) -> Result<(String, String), &'static str> {
    let salt_str = match salt {
        Some(s) if !s.is_empty() => s.to_owned(),
        _ => {
            let mut raw = [0u8; 16];
            SystemRandom::new()
                .fill(&mut raw)
                .map_err(|_| "rng_failed")?;
            hex_lower(&raw)
        }
    };
    let params = Params::new(14, 8, 1, 32).map_err(|_| "kdf_failed")?;
    let mut key = [0u8; 32];
    scrypt(password.as_bytes(), salt_str.as_bytes(), &params, &mut key)
        .map_err(|_| "kdf_failed")?;
    Ok((salt_str, hex_lower(&key)))
}

pub fn verify_password(password: &str, salt: &str, expected_hex: &str) -> bool {
    if password.is_empty() || salt.is_empty() || expected_hex.is_empty() {
        return false;
    }
    let Ok((_, got_hex)) = hash_password(password, Some(salt)) else {
        return false;
    };
    let (Some(got), Some(want)) = (hex_decode(&got_hex), hex_decode(expected_hex)) else {
        return false;
    };
    got.len() == want.len() && bool::from(got.ct_eq(&want))
}

pub fn issue_session(key: &[u8], expires_ms: u64, epoch: u64) -> String {
    let mut body = format!("{expires_ms}.{epoch}");
    let mac = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), body.as_bytes());
    body.push('.');
    body.push_str(&hex_lower(mac.as_ref()));
    body
}

pub fn check_session(key: &[u8], value: &str, now_ms: u64, epoch: u64) -> bool {
    let Some((expiry, _)) = value.split_once('.') else {
        return false;
    };
    let Ok(expires_ms) = expiry.parse::<u64>() else {
        return false;
    };
    if expires_ms <= now_ms {
        return false;
    }
    let expected = issue_session(key, expires_ms, epoch);
    expected.len() == value.len() && bool::from(expected.as_bytes().ct_eq(value.as_bytes()))
}

pub fn format_session_cookie(
    value: &str,
    dashboard_path: &str,
    secure: bool,
    max_age_secs: u64,
) -> String {
    let path = if dashboard_path.is_empty() {
        "/"
    } else {
        dashboard_path
    };
    let sec = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE}={value}; HttpOnly; SameSite=Strict; Path={path}; Max-Age={max_age_secs}{sec}"
    )
}

pub fn read_session_cookie(cookie_header: &str) -> Option<&str> {
    let prefix = format!("{SESSION_COOKIE}=");
    cookie_header.split(';').find_map(|part| {
        let trimmed = part.trim();
        trimmed.strip_prefix(&prefix)
    })
}

pub fn verify_admin_credentials(
    settings: &Value,
    supplied_password: &str,
    admin_token: &str,
) -> bool {
    if supplied_password.is_empty() {
        return false;
    }
    if let Some(pw) = settings.get("admin").and_then(|a| a.get("password"))
        && let (Some(salt), Some(hash)) = (
            pw.get("salt").and_then(Value::as_str),
            pw.get("hash").and_then(Value::as_str),
        )
    {
        return verify_password(supplied_password, salt, hash);
    }
    !admin_token.is_empty()
        && supplied_password.len() == admin_token.len()
        && bool::from(supplied_password.as_bytes().ct_eq(admin_token.as_bytes()))
}

pub fn admin_epoch(settings: &Value) -> u64 {
    settings
        .get("admin")
        .and_then(|a| a.get("epoch"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

pub fn bump_epoch(settings: &mut Value) -> u64 {
    let next = admin_epoch(settings).saturating_add(1);
    let obj = settings
        .as_object_mut()
        .expect("settings must be JSON object");
    let admin = obj.entry("admin").or_insert_with(|| json!({}));
    if let Some(aobj) = admin.as_object_mut() {
        aobj.insert("epoch".into(), Value::from(next));
    }
    next
}

fn bucket_key(ip: &str) -> String {
    let raw = ip.split('%').next().unwrap_or(ip);
    match raw.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.to_string(),
        Ok(IpAddr::V6(v6)) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.to_string();
            }
            let [a, b, c, d, ..] = v6.segments();
            format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
        }
        Err(_) => ip.to_owned(),
    }
}

struct Bucket {
    order: u64,
    times: Vec<u64>,
}

pub struct LoginGate {
    max: usize,
    window_ms: u64,
    capacity: usize,
    hits: HashMap<String, Bucket>,
    order: BTreeMap<u64, String>,
    seq: u64,
}

impl Default for LoginGate {
    fn default() -> Self {
        Self::new(5, 600_000, 5000)
    }
}

impl LoginGate {
    pub fn new(max: usize, window_ms: u64, capacity: usize) -> Self {
        Self {
            max,
            window_ms,
            capacity,
            hits: HashMap::new(),
            order: BTreeMap::new(),
            seq: 0,
        }
    }

    pub fn retry_after_secs(&mut self, ip: &str, now_ms: u64) -> u64 {
        let key = bucket_key(ip);
        let Some(bucket) = self.hits.get_mut(&key) else {
            return 0;
        };
        bucket
            .times
            .retain(|&t| t.saturating_add(self.window_ms) > now_ms);
        if bucket.times.len() < self.max {
            return 0;
        }
        bucket.times[0]
            .saturating_add(self.window_ms)
            .saturating_sub(now_ms)
            .div_ceil(1000)
    }

    pub fn fail(&mut self, ip: &str, now_ms: u64) {
        let key = bucket_key(ip);
        let mut times = self
            .hits
            .remove(&key)
            .map(|b| {
                self.order.remove(&b.order);
                b.times
            })
            .unwrap_or_default();
        times.retain(|&t| t.saturating_add(self.window_ms) > now_ms);
        times.push(now_ms);
        self.seq += 1;
        self.order.insert(self.seq, key.clone());
        self.hits.insert(
            key,
            Bucket {
                order: self.seq,
                times,
            },
        );
        if self.hits.len() > self.capacity
            && let Some((_, oldest)) = self.order.pop_first()
        {
            self.hits.remove(&oldest);
        }
    }

    pub fn clear(&mut self, ip: &str) {
        let key = bucket_key(ip);
        if let Some(b) = self.hits.remove(&key) {
            self.order.remove(&b.order);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_cookie_scrypt_password_and_login_lockout_work() {
        let key = [0x11u8; 32];
        let tok = issue_session(&key, 5000, 2);
        assert!(check_session(&key, &tok, 4999, 2));
        assert!(!check_session(&key, &tok, 5000, 2));
        assert!(!check_session(&key, &tok, 1000, 3));

        let hdr = format_session_cookie(&tok, "/polygate", true, 3600);
        assert!(hdr.contains("HttpOnly; SameSite=Strict; Path=/polygate; Max-Age=3600; Secure"));
        assert_eq!(
            read_session_cookie(&format!("other=1; {SESSION_COOKIE}={tok}; x=2")),
            Some(tok.as_str())
        );

        let (salt, hash) = hash_password("correct-horse", None).unwrap();
        let settings =
            json!({ "admin": { "epoch": 2, "password": { "salt": salt, "hash": hash } } });
        assert!(verify_admin_credentials(
            &settings,
            "correct-horse",
            "fallback"
        ));
        assert!(!verify_admin_credentials(
            &settings,
            "wrong-horse",
            "fallback"
        ));

        let fallback_settings = json!({});
        assert!(verify_admin_credentials(
            &fallback_settings,
            "tok-1",
            "tok-1"
        ));
        assert!(!verify_admin_credentials(
            &fallback_settings,
            "tok-2",
            "tok-1"
        ));

        let mut gate = LoginGate::default();
        for i in 0..5 {
            assert_eq!(gate.retry_after_secs("2001:db8:1:2::1", i * 1000), 0);
            gate.fail("2001:db8:1:2::99", i * 1000);
        }
        assert!(gate.retry_after_secs("2001:db8:1:2::ff", 5000) > 0);
        gate.clear("2001:db8:1:2::1");
        assert_eq!(gate.retry_after_secs("2001:db8:1:2::1", 5000), 0);
    }
    #[test]
    fn matches_legacy_node_password_vector() {
        let salt = "0123456789abcdef0123456789abcdef";
        let expected = "404e96f075f67f45f194ac81a1bd393a862fc7ee5e5aed253b214590a1df4dff";
        let (actual_salt, hash) = hash_password("synthetic-password-42",Some(salt)).unwrap();
        assert_eq!(actual_salt, salt);
        assert_eq!(hash, expected);
        assert!(verify_password("synthetic-password-42",salt,expected));
        assert!(!verify_password("wrong-password",salt,expected));
    }
}
