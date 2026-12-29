//! Render helper failures without including the invocation or identity file path.
use std::path::PathBuf;

pub(in crate::gateway) fn resolve_usque(configured: Option<&str>) -> Result<PathBuf, String> {
    let path = configured
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("POLYGATE_WARP_HELPER")
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| {
            crate::gateway::native_vpn_live::find_binary(
                crate::gateway::native_vpn_live::binary_name("warp"),
            )
        })
        .ok_or("WARP helper is not installed in resources/warp.")?;
    if !path.is_file() {
        return Err(
            "WARP helper is not installed at the selected path. Choose a helper file.".into(),
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path
            .metadata()
            .map_err(|_| "Cannot read WARP helper permissions.")?
            .permissions()
            .mode()
            & 0o111
            == 0
        {
            let quoted = path.to_string_lossy().replace('\'', "'\\''");
            return Err(format!(
                "The WARP helper exists but cannot be run. Check its source before granting execute permission with chmod +x -- '{quoted}'."
            ));
        }
    }
    Ok(path)
}

pub(super) fn registration_error(raw: &str) -> String {
    let reason = raw
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("Command failed:")
                && !line.contains("Config file not found:")
                && !line.contains("--accept-tos")
        })
        .max_by_key(|line| line.to_ascii_lowercase().contains("failed to register"));
    let Some(reason) = reason else {
        return "The WARP helper stopped without a registration error message.".into();
    };
    if reason.contains("429") || reason.contains("1015") {
        return "Cloudflare is rate limiting WARP registrations. Try again in 15 minutes.".into();
    }
    reason.chars().take(300).collect()
}

pub(super) fn short_reason(raw: &str, alive: bool) -> &'static str {
    let msg = raw.to_ascii_lowercase();
    if msg.contains("connection reset") || msg.contains("forcibly closed") {
        "connection reset"
    } else if msg
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|s| s == "eof")
        || msg.contains("connection closed")
    {
        "connection closed"
    } else if msg.contains("no such host") || msg.contains("name resolution") {
        "name lookup failed"
    } else if alive || msg.contains("timeout") || msg.contains("timed out") {
        "no answer in time"
    } else {
        "helper stopped"
    }
}

pub(super) fn explain(tried: &[String]) -> String {
    let has = |reason: &str| tried.iter().any(|t| t.ends_with(reason));
    let hint = if has("connection reset") {
        "The network reset the connection. Check for a conflicting VPN or try another network."
    } else if has("connection closed") {
        "The WARP connection closed before it was ready. Check for a conflicting VPN or try another network."
    } else if has("name lookup failed") {
        "Name lookup failed. Check your DNS settings."
    } else if has("no answer in time") {
        "WARP did not answer in time. Check your connection and firewall."
    } else {
        "The WARP helper could not open its tunnel. Check the helper and local port settings."
    };
    format!("{hint} Tried {}.", tried.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registration_errors_prefer_the_cause_over_invocation_noise() {
        let reason =
            "Failed to register: Post https://fixture.invalid/reg: net/http: TLS handshake timeout";
        assert_eq!(
            registration_error(&format!(
                "{reason}\nCommand failed: helper -c private.json register --accept-tos\nConfig file not found: failed to open config"
            )),
            reason
        );
        assert_eq!(
            registration_error("only noise\nCommand failed: x"),
            "only noise"
        );
        assert!(!registration_error("Command failed: private").contains("private"));
        assert_eq!(registration_error(&"é".repeat(900)).chars().count(), 300);
        assert!(registration_error("Failed to register: HTTP 429").contains("15 minutes"));
    }
    #[test]
    fn warp_failures_explain_resets_timeouts_dns_and_early_closes() {
        for (msg, reason, hint) in [
            (
                "write tcp: wsasend: An existing connection was forcibly closed by the remote host.",
                "connection reset",
                "reset the connection",
            ),
            (
                "Failed: net/http: TLS handshake timeout",
                "no answer in time",
                "did not answer in time",
            ),
            (
                "dial tcp: lookup example: no such host",
                "name lookup failed",
                "DNS",
            ),
            (
                "Failed to connect tunnel: Connect https://example.invalid: EOF",
                "connection closed",
                "closed before it was ready",
            ),
            (
                "something EOFX else",
                "helper stopped",
                "could not open its tunnel",
            ),
        ] {
            assert_eq!(short_reason(msg, false), reason);
            let trial = format!("192.0.2.1 plain: {reason}");
            let text = explain(std::slice::from_ref(&trial));
            assert!(text.contains(hint) && text.contains(&trial));
            if reason.starts_with("connection") {
                assert!(text.contains("VPN") && text.contains("another network"))
            }
        }
    }
}
