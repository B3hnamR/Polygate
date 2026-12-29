use super::{
    dashboard_auth::{self, LoginGate},
    direct,
};
use axum::{
    http::{StatusCode, header},
    response::Response,
};
use serde_json::json;
use std::{path::Path, sync::Mutex};

#[cfg(test)]
pub(super) const LOGIN_BUCKET: &str = "127.0.0.1";

pub(super) fn change(
    root: &Path,
    gate: &Mutex<LoginGate>,
    token: &str,
    current: &str,
    next: &str,
    now: u64,
) -> Result<u64, Box<Response>> {
    let error =
        |status, message: &str| Box::new(direct::json_response(status, json!({"error":message})));
    let unavailable = || {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not save dashboard password",
        )
    };
    let mut gate = gate.lock().map_err(|_| unavailable())?;
    let ip = super::client_address::current();
    let wait = gate.retry_after_secs(&ip, now);
    if wait > 0 {
        let mut reply = error(StatusCode::TOO_MANY_REQUESTS, "Too many sign-in attempts");
        reply.headers_mut().insert(header::RETRY_AFTER, wait.into());
        return Err(reply);
    }
    let before = crate::storage::load_settings(root).ok_or_else(unavailable)?;
    if !dashboard_auth::verify_admin_credentials(&before, current, token) {
        gate.fail(&ip, now);
        return Err(error(
            StatusCode::FORBIDDEN,
            "Current password is incorrect",
        ));
    }
    if next.chars().count() < 12 {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "Use a password of at least 12 characters",
        ));
    }
    let (salt, hash) = dashboard_auth::hash_password(next, None).map_err(|_| unavailable())?;
    // Avoid holding the vault lock through the KDF. Reject intervening changes
    // to the credential or session epoch and retain unrelated settings edits.
    let epoch = crate::storage::update_settings(root, |settings| {
        if settings["admin"] != before["admin"] {
            return Err(error(
                StatusCode::CONFLICT,
                "Dashboard credentials changed. Sign in again.",
            ));
        }
        let epoch = dashboard_auth::bump_epoch(settings);
        let admin = settings["admin"].as_object_mut().ok_or_else(unavailable)?;
        admin.insert("password".into(), json!({"salt":salt,"hash":hash}));
        Ok(epoch)
    })
    .map_err(|_| unavailable())??;
    gate.clear(&ip);
    Ok(epoch)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn current_password_checks_share_login_failures_and_clear_only_on_commit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("vault.key"), [0x67; 32]).unwrap();
        crate::storage::save_settings(root, json!({"providers":[]})).unwrap();
        let gate = Mutex::new(LoginGate::default());
        let attempt = |current, next| change(root, &gate, "fixture-token", current, next, 1000);
        let fail = || gate.lock().unwrap().fail(LOGIN_BUCKET, 1000);
        let wait = || gate.lock().unwrap().retry_after_secs(LOGIN_BUCKET, 1000);
        let reset = || gate.lock().unwrap().clear(LOGIN_BUCKET);
        for _ in 0..5 {
            assert_eq!(attempt("wrong", "short").unwrap_err().status(), 403);
        }
        assert!(wait() > 0);
        let limited = attempt("fixture-token", "short").unwrap_err();
        assert_eq!(limited.status(), 429);
        assert!(limited.headers().contains_key(header::RETRY_AFTER));
        reset();
        for _ in 0..5 {
            fail();
        }
        assert_eq!(
            attempt("fixture-token", "new valid password")
                .unwrap_err()
                .status(),
            429
        );
        reset();
        for _ in 0..4 {
            fail();
        }
        assert_eq!(attempt("fixture-token", "short").unwrap_err().status(), 400);
        assert_eq!(attempt("wrong", "short").unwrap_err().status(), 403);
        assert!(wait() > 0);
        assert!(
            crate::storage::load_settings(root)
                .unwrap()
                .get("admin")
                .is_none()
        );
        reset();
        for _ in 0..4 {
            fail();
        }
        let epoch = attempt("fixture-token", "new fixture password").unwrap();
        let saved = crate::storage::load_settings(root).unwrap();
        assert_eq!(dashboard_auth::admin_epoch(&saved), epoch);
        assert!(dashboard_auth::verify_admin_credentials(
            &saved,
            "new fixture password",
            "fixture-token"
        ));
        assert!(!dashboard_auth::verify_admin_credentials(
            &saved,
            "fixture-token",
            "fixture-token"
        ));
        fail();
        assert_eq!(wait(), 0);
    }
}
