use crate::gateway::native_diagnostics::redact;

pub(super) fn network(raw: &str, relay: bool) -> String {
    let lower = raw.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&[
        "econnreset",
        "socket connection was closed",
        "connection reset",
        "connection was reset",
        "forcibly closed",
        "closed unexpectedly",
    ]) {
        if relay {
            "Connection reset: the network or relay host closed it"
        } else {
            "Connection reset: the network closed it"
        }
    } else if has(&[
        "etimedout",
        "timeout",
        "timed out",
        "deadline",
        "stopped responding",
    ]) {
        "No answer in time"
    } else if has(&[
        "enotfound",
        "eai_again",
        "getaddrinfo",
        "no such host",
        "could not resolve",
        "dns error",
    ]) {
        "Name not found. Check the address and DNS settings."
    } else if has(&[
        "econnrefused",
        "connection refused",
        "unable to connect",
        "connectionrefused",
    ]) {
        "Connection refused. Check that the server is listening."
    } else if has(&[
        "certificate",
        "cert_",
        "self-signed",
        "ssl",
        "tls handshake",
        "unable to verify",
    ]) {
        "Secure connection failed. Check the certificate and TLS settings."
    } else {
        let cleaned = redact(raw);
        let reason = ["TypeError:", "SyntaxError:", "Error:"]
            .iter()
            .find_map(|p| cleaned.strip_prefix(p))
            .unwrap_or(&cleaned)
            .trim();
        if reason.is_empty() {
            return "Connection failed".into();
        }
        return reason.chars().take(160).collect();
    }
    .into()
}

pub(in crate::gateway) fn explain_limit(
    message: &mut String,
    confirmed: bool,
    bytes: usize,
    count: usize,
) {
    message.push_str(if confirmed {
        " The retry time is not a guaranteed daily reset. An access restriction may also apply."
    }else{
        " This response does not prove that the route is exhausted. It may reflect a usage limit or an access restriction."
    });
    if bytes >= 400_000 {
        message.push_str(&format!(
            " This request is large ({count} messages, {:.1} MB). Try compacting the conversation.",
            bytes as f64 / 1_048_576.0
        ));
    }
}

#[test]
fn route_errors_are_plain_bounded_and_redacted() {
    let reset = "TypeError: ECONNRESET: The socket connection was closed unexpectedly.";
    assert!(network(reset, true).contains("relay host"));
    assert_eq!(
        network(reset, false),
        "Connection reset: the network closed it"
    );
    for (input, expected) in [
        ("TimeoutError", "No answer in time"),
        ("getaddrinfo ENOTFOUND example.test", "Name not found"),
        ("ConnectionRefused: Unable to connect", "Connection refused"),
        (
            "unable to verify the first certificate",
            "Secure connection failed",
        ),
        ("HTTP 502", "HTTP 502"),
        (
            "TypeError: something odd happened",
            "something odd happened",
        ),
    ] {
        assert!(network(input, false).starts_with(expected));
    }
    assert_eq!(network(&"x".repeat(400), false).len(), 160);
    assert!(!network("https://secret.test/token", false).contains("secret"));
}

#[test]
fn provider_limit_messages_distinguish_evidence_and_count_large_requests() {
    for (bytes, expected) in [
        (0, ""),
        (12000, ""),
        (399999, ""),
        (400000, "0.4 MB"),
        (2721437, "2.6 MB"),
    ] {
        for confirmed in [true, false] {
            let mut s = String::new();
            explain_limit(&mut s, confirmed, bytes, 539);
            assert!(s.contains(if confirmed {
                "not a guaranteed daily reset"
            } else {
                "does not prove"
            }));
            assert!(s.contains("access restriction"));
            assert!(!s.contains("different IP") && !s.contains("TLS identity"));
            assert_eq!(s.contains("This request is large"), !expected.is_empty());
            if !expected.is_empty() {
                assert!(
                    s.contains(expected) && s.contains("539 messages") && s.contains("compacting")
                );
            }
        }
    }
}

#[test]
fn route_pause_persists_plain_status_and_logs_redacted_failure_only_after_commit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("vault.key"), [0x55u8; 32]).unwrap();
    let s = serde_json::json!({"providers":[],"routes":[{"id":"a","kind":"relay","name":"Test relay","failures":2},{"id":"b","kind":"proxy"}]});
    crate::storage::save_settings(root, s.clone()).unwrap();
    let events = crate::gateway::native_diagnostics::EventLogbook::default();
    let outcome = super::RouteSendOutcome::Failed {
        message: "TypeError: ECONNRESET https://secret.invalid/path".into(),
        route_label: "Test relay".into(),
        region: None,
    };
    for _ in 0..2 {
        super::Delivery {
            root,
            snapshot: &s,
            id: "a",
            standby: Some("b"),
            now: 100,
            ms: 1,
        }
        .record(&outcome, 0, &events);
    }
    let status = crate::storage::load_settings(root).unwrap()["routes"][0]["status"].clone();
    assert!(
        status.as_str().unwrap().contains("Connection reset")
            && !status.to_string().contains("TypeError")
    );
    let logs = events.query(None, Some("routes"), 10);
    assert_eq!(logs.len(), 1);
    let msg = &logs[0].message;
    assert!(
        msg.contains("Test relay is paused")
            && msg.contains("ECONNRESET")
            && !msg.contains("secret")
    );
}
