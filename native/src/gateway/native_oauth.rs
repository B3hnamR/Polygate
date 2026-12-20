//! Native Rust OAuth PKCE (S256), CSRF state verification, and loopback callback server.
//! Shared by Freebuff, WorkBuddy, QwenWork, and DeepAI desktop sign-in flows without Bun.
#![allow(dead_code)]
use axum::{Router, extract::Query, http::StatusCode, routing::get};
use ring::{
    digest::{SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64url_nopad(input: &[u8]) -> String {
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

pub struct PkcePair {
    pub verifier: String,
    pub challenge: String,
    pub state: String,
}

pub fn generate_pkce() -> Result<PkcePair, &'static str> {
    let rng = SystemRandom::new();
    let mut verifier_raw = [0u8; 32];
    let mut state_raw = [0u8; 16];
    rng.fill(&mut verifier_raw).map_err(|_| "rng_failed")?;
    rng.fill(&mut state_raw).map_err(|_| "rng_failed")?;
    let verifier = b64url_nopad(&verifier_raw);
    let challenge = b64url_nopad(digest(&SHA256, verifier.as_bytes()).as_ref());
    let state = b64url_nopad(&state_raw);
    Ok(PkcePair {
        verifier,
        challenge,
        state,
    })
}

pub fn state_matches(expected: &str, supplied: &str) -> bool {
    !expected.is_empty()
        && expected.len() == supplied.len()
        && bool::from(expected.as_bytes().ct_eq(supplied.as_bytes()))
}

/// Binds an ephemeral `127.0.0.1` callback listener and returns `(redirect_url, receiver)`.
pub async fn start_loopback_callback(
    expected_state: String,
    callback_path: &str,
) -> Result<(String, oneshot::Receiver<String>), String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let path = if callback_path.starts_with('/') {
        callback_path.to_owned()
    } else {
        format!("/{callback_path}")
    };
    let redirect_url = format!("http://{addr}{path}");
    let (tx, rx) = oneshot::channel::<String>();
    let tx_slot = Arc::new(Mutex::new(Some(tx)));

    let app = Router::new().route(
        &path,
        get(move |Query(params): Query<HashMap<String, String>>| {
            let expected = expected_state.clone();
            let slot = tx_slot.clone();
            async move {
                let got_state = params.get("state").map(String::as_str).unwrap_or("");
                if !state_matches(&expected, got_state) {
                    return (StatusCode::BAD_REQUEST, "Invalid OAuth state");
                }
                let Some(code) = params.get("code").filter(|c| !c.is_empty()) else {
                    return (StatusCode::BAD_REQUEST, "Missing authorization code");
                };
                if let Some(sender) = slot.lock().ok().and_then(|mut g| g.take()) {
                    let _ = sender.send(code.clone());
                }
                (StatusCode::OK, "Sign-in complete. You can close this tab.")
            }
        }),
    );

    tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(300), axum::serve(listener, app)).await;
    });
    Ok((redirect_url, rx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn verifies_pkce_state_and_receives_code_on_loopback() {
        let pkce = generate_pkce().unwrap();
        assert_eq!(pkce.verifier.len(), 43);
        assert_eq!(pkce.challenge.len(), 43);
        assert!(state_matches(&pkce.state, &pkce.state));
        assert!(!state_matches(&pkce.state, "wrong"));

        let (redirect, rx) = start_loopback_callback(pkce.state.clone(), "/callback")
            .await
            .unwrap();
        let client = reqwest::Client::new();
        assert_eq!(
            client
                .get(format!("{redirect}?code=abc&state=bad"))
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
        assert_eq!(
            client
                .get(format!("{redirect}?code=real-code&state={}", pkce.state))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert_eq!(rx.await.unwrap(), "real-code");
    }
}
