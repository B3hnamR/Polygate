//! Pure Freebuff CLI OAuth loopback port, challenge, HMAC bind proof and redirect policies.
use regex::Regex;
use ring::hmac;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;
use subtle::ConstantTimeEq;
use url::Url;

const LOOPBACK_DOMAIN: &str = "freebuff-cli-login-bind:v1";
const CLI_LOGIN_BIND_PARAM: &str = "cli_bind";
const B64URL_CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

static CHALLENGE_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{43}$").expect("valid regex"));
static PORT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[1-9][0-9]{3,4}$").expect("valid regex"));

fn base64url_no_pad(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() * 4).div_ceil(3));
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = if chunk.len() > 1 {
            chunk[1] as usize
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            chunk[2] as usize
        } else {
            0
        };
        out.push(B64URL_CHARS[b0 >> 2] as char);
        out.push(B64URL_CHARS[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
        if chunk.len() > 1 {
            out.push(B64URL_CHARS[((b1 & 0x0f) << 2) | (b2 >> 6)] as char);
        }
        if chunk.len() > 2 {
            out.push(B64URL_CHARS[b2 & 0x3f] as char);
        }
    }
    out
}

fn loopback_port(value: &Value) -> Option<u16> {
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    if !PORT_RE.is_match(&text) {
        return None;
    }
    let port: u16 = text.parse().ok()?;
    (1024..=65_535).contains(&port).then_some(port)
}

fn is_challenge(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| CHALLENGE_TOKEN_RE.is_match(s))
}

fn bind_proof(fingerprint_hash: &str, challenge: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, fingerprint_hash.as_bytes());
    let message = format!("{LOOPBACK_DOMAIN}\n{challenge}");
    let tag = hmac::sign(&key, message.as_bytes());
    base64url_no_pad(tag.as_ref())
}

fn verify_bind_proof(fingerprint_hash: &str, challenge: &Value, proof: &Value) -> bool {
    if fingerprint_hash.is_empty() || !is_challenge(challenge) {
        return false;
    }
    let Some(actual) = proof.as_str().filter(|s| CHALLENGE_TOKEN_RE.is_match(s)) else {
        return false;
    };
    let expected = bind_proof(fingerprint_hash, challenge.as_str().unwrap_or(""));
    expected.len() == actual.len() && bool::from(expected.as_bytes().ct_eq(actual.as_bytes()))
}

fn confirm_redirect(hosted_login_url: &str, fingerprint_hash: &str, challenge: &str) -> Value {
    let Ok(mut url) = Url::parse(hosted_login_url) else {
        return json!({ "ok": false, "error": "Invalid hosted login URL" });
    };
    url.set_path("/onboard");
    url.set_fragment(None);
    let proof = bind_proof(fingerprint_hash, challenge);
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| k != CLI_LOGIN_BIND_PARAM)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut qp = url.query_pairs_mut();
        qp.clear();
        for (k, v) in pairs {
            qp.append_pair(&k, &v);
        }
        qp.append_pair(CLI_LOGIN_BIND_PARAM, &proof);
    }
    json!({ "ok": true, "url": url.to_string() })
}

fn is_own_loopback_host(host: Option<&str>, port: u16) -> bool {
    matches!(
        host,
        Some(h) if h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}")
    )
}

fn with_cli_flow_attribution(login_url: &str, cli_flow_id: &str) -> String {
    let Ok(mut url) = Url::parse(login_url) else {
        return login_url.to_owned();
    };
    if !matches!(url.scheme(), "http" | "https") {
        return login_url.to_owned();
    }
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| k != "cli_flow")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut qp = url.query_pairs_mut();
        qp.clear();
        for (k, v) in pairs {
            qp.append_pair(&k, &v);
        }
        qp.append_pair("cli_flow", cli_flow_id);
    }
    url.to_string()
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum Request {
    LoopbackPort {
        value: Value,
    },
    IsChallenge {
        value: Value,
    },
    BindProof {
        fingerprint_hash: String,
        challenge: String,
    },
    VerifyBindProof {
        fingerprint_hash: String,
        challenge: Value,
        proof: Value,
    },
    ConfirmRedirect {
        hosted_login_url: String,
        fingerprint_hash: String,
        challenge: String,
    },
    IsOwnLoopbackHost {
        host: Option<String>,
        port: u16,
    },
    WithCliFlowAttribution {
        login_url: String,
        cli_flow_id: String,
    },
}

pub(super) fn run(request: Request) -> Value {
    match request {
        Request::LoopbackPort { value } => json!({ "port": loopback_port(&value) }),
        Request::IsChallenge { value } => json!({ "valid": is_challenge(&value) }),
        Request::BindProof {
            fingerprint_hash,
            challenge,
        } => json!({ "proof": bind_proof(&fingerprint_hash, &challenge) }),
        Request::VerifyBindProof {
            fingerprint_hash,
            challenge,
            proof,
        } => json!({ "valid": verify_bind_proof(&fingerprint_hash, &challenge, &proof) }),
        Request::ConfirmRedirect {
            hosted_login_url,
            fingerprint_hash,
            challenge,
        } => confirm_redirect(&hosted_login_url, &fingerprint_hash, &challenge),
        Request::IsOwnLoopbackHost { host, port } => {
            json!({ "ok": is_own_loopback_host(host.as_deref(), port) })
        }
        Request::WithCliFlowAttribution {
            login_url,
            cli_flow_id,
        } => json!({ "url": with_cli_flow_attribution(&login_url, &cli_flow_id) }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ports_challenges_proofs_and_redirects() {
        assert_eq!(loopback_port(&json!(45123)), Some(45123));
        assert_eq!(loopback_port(&json!("1023")), None);
        assert_eq!(loopback_port(&json!("08080")), None);
        let challenge = "a".repeat(43);
        assert!(is_challenge(&json!(challenge)));
        assert!(!is_challenge(&json!("short")));
        let proof = bind_proof("fp-synthetic-hash", &challenge);
        assert_eq!(proof.len(), 43);
        assert!(verify_bind_proof(
            "fp-synthetic-hash",
            &json!(challenge),
            &json!(proof)
        ));
        assert!(!verify_bind_proof(
            "other-hash",
            &json!(challenge),
            &json!(proof)
        ));
        assert!(is_own_loopback_host(Some("127.0.0.1:45123"), 45123));
        assert!(!is_own_loopback_host(Some("evil.example:45123"), 45123));
        let redir = confirm_redirect(
            "https://codebuff.com/login#frag",
            "fp-synthetic-hash",
            &challenge,
        );
        assert_eq!(redir["ok"], true);
        let url_str = redir["url"].as_str().unwrap();
        assert!(url_str.starts_with("https://codebuff.com/onboard?cli_bind="));
        assert!(!url_str.contains("#frag"));
        assert_eq!(
            with_cli_flow_attribution("https://codebuff.com/login?a=1", "flow-9"),
            "https://codebuff.com/login?a=1&cli_flow=flow-9"
        );
    }
}
