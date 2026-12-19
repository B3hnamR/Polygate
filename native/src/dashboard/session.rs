//! The worker supplies only the derived dashboard key, never the vault key.
use ring::hmac;
use serde::Deserialize;
use std::fmt::Write;
use subtle::ConstantTimeEq;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Issue { expires: u64, epoch: u64 },
    Check { now: u64, epoch: u64, value: String },
}

fn issue(key: &[u8], expires: u64, epoch: u64) -> String {
    let mut body = format!("{expires}.{epoch}");
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    let tag = hmac::sign(&key, body.as_bytes());
    body.push('.');
    for byte in tag.as_ref() {
        write!(body, "{byte:02x}").expect("writing to string");
    }
    body
}

fn valid(key: &[u8], value: &str, now: u64, epoch: u64) -> bool {
    let Some((expiry, _)) = value.split_once('.') else {
        return false;
    };
    let Ok(expires) = expiry.parse::<u64>() else {
        return false;
    };
    if expires <= now {
        return false;
    }
    let expected = issue(key, expires, epoch);
    bool::from(expected.as_bytes().ct_eq(value.as_bytes()))
}

fn evaluate(key: &[u8], input: &[u8], out: &mut [u8]) -> u32 {
    if key.len() != 32 {
        return 0;
    }
    let Ok(request) = serde_json::from_slice::<Request>(input) else {
        return 0;
    };
    let result = match request {
        Request::Issue { expires, epoch } => issue(key, expires, epoch),
        Request::Check { now, epoch, value } => valid(key, &value, now, epoch).to_string(),
    };
    let Some(target) = out.get_mut(..result.len()) else {
        return 0;
    };
    target.copy_from_slice(result.as_bytes());
    result.len() as u32
}

/// # Safety
/// Caller owns disjoint live key, input and writable output buffers for this
/// synchronous call. The function retains no keys or pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_dashboard_session_v1(
    key: *const u8,
    key_len: u64,
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> u32 {
    if key.is_null()
        || key_len != 32
        || input.is_null()
        || !(1..=2048).contains(&len)
        || out.is_null()
        || !(1..=256).contains(&capacity)
    {
        return 0;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: bounded by the checks above and the caller's lifetime contract.
        unsafe {
            evaluate(
                std::slice::from_raw_parts(key, 32),
                std::slice::from_raw_parts(input, len as usize),
                std::slice::from_raw_parts_mut(out, capacity as usize),
            )
        }
    })
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_expired_revoked_or_malformed_sessions() {
        let key = [7; 32];
        let value = issue(&key, 200, 42);
        assert!(valid(&key, &value, 199, 42));
        assert!(!valid(&key, &value, 200, 42));
        assert!(!valid(&key, &value, 199, 43));
        assert!(!valid(&[8; 32], &value, 199, 42));
        assert!(!valid(&key, &format!("{value}.extra"), 199, 42));
    }
    #[test]
    fn no_partial_results() {
        let input = br#"{"op":"issue","expires":200,"epoch":42}"#;
        let mut out = [0; 2];
        assert_eq!(evaluate(&[7; 32], input, &mut out), 0);
        assert_eq!(out, [0; 2]);
    }
}
