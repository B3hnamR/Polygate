//! Resolve one throttle identity per request. Forwarded addresses require
//! explicit hop configuration and a TCP peer. Unix management stays local.
use axum::extract::{ConnectInfo, Request};
use std::net::{IpAddr, SocketAddr};

struct ClientContext {
    address: String,
    manager: bool,
}
tokio::task_local! { static CLIENT: ClientContext; }

pub(super) fn may_edit_programs() -> bool {
    cfg!(feature = "desktop") || CLIENT.try_with(|c| c.manager).unwrap_or(false)
}

pub(super) fn current() -> String {
    CLIENT
        .try_with(|client| client.address.clone())
        .unwrap_or_else(|_| "127.0.0.1".into())
}

fn hops(raw: &str) -> usize {
    if !raw.bytes().all(|c| c.is_ascii_digit()) {
        return 0;
    }
    raw.bytes()
        .fold(0, |n, digit| (n * 10 + usize::from(digit - b'0')).min(10))
}

fn resolve(request: &Request, count: usize) -> IpAddr {
    let Some(ConnectInfo(peer)) = request.extensions().get::<ConnectInfo<SocketAddr>>() else {
        return IpAddr::from([127, 0, 0, 1]);
    };
    if count == 0 {
        return peer.ip();
    }
    // Preserve positions across repeated fields. A malformed trusted hop
    // must never cause us to shift left into client-supplied values.
    let mut tail = std::collections::VecDeque::with_capacity(count);
    for header in request.headers().get_all("x-forwarded-for") {
        let Ok(value) = header.to_str() else {
            return peer.ip();
        };
        for part in value.split(',') {
            if tail.len() == count {
                tail.pop_front();
            }
            tail.push_back(part.trim());
        }
    }
    if tail.len() != count {
        return peer.ip();
    }
    tail[0].parse().unwrap_or_else(|_| peer.ip())
}

pub(super) fn address(request: &Request) -> String {
    let count = hops(&std::env::var("POLYGATE_TRUST_PROXY").unwrap_or_default());
    resolve(request, count).to_string()
}

pub(super) async fn scope<F: std::future::Future>(ip: String, manager: bool, f: F) -> F::Output {
    CLIENT
        .scope(
            ClientContext {
                address: ip,
                manager,
            },
            f,
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;

    #[test]
    fn trusted_chain_counts_from_the_right_and_defaults_to_peer() {
        let peer = "127.0.0.1:8000".parse::<SocketAddr>().unwrap();
        let client = "198.51.100.9";
        for (trust, chain, expected) in [
            ("1", "6.6.6.6, 198.51.100.9", client),
            ("1", client, client),
            ("2", "6.6.6.6, 198.51.100.9, 203.0.113.5", client),
            ("", "6.6.6.6", "127.0.0.1"),
            ("2", client, "127.0.0.1"),
            ("2", "", "127.0.0.1"),
            ("2", "198.51.100.9, 203.0.113.5", client),
            ("1", "6.6.6.6, invalid", "127.0.0.1"),
            ("1", "6.6.6.6,", "127.0.0.1"),
            ("+1", client, "127.0.0.1"),
        ] {
            let req = Request::builder()
                .extension(ConnectInfo(peer))
                .header("x-forwarded-for", chain)
                .body(Body::empty())
                .unwrap();
            assert_eq!(resolve(&req, hops(trust)).to_string(), expected);
        }
        let req = Request::builder()
            .extension(ConnectInfo(peer))
            .header("x-forwarded-for", "6.6.6.6, 198.51.100.9")
            .header("x-forwarded-for", "203.0.113.5")
            .body(Body::empty())
            .unwrap();
        assert_eq!(resolve(&req, 2).to_string(), client);
        assert_eq!(hops("999999999999999999999999999999"), 10);
    }

    #[tokio::test]
    async fn actual_gateway_uses_separate_login_and_key_buckets_per_peer() {
        use crate::gateway::{native_mcp_http, native_server};
        use tower::ServiceExt;
        let (_dir, state, _, _) = native_mcp_http::tests::fixture().await;
        let router = native_server::router(state);
        let send = |addr: &str, login: bool| {
            let req = Request::builder()
                .extension(ConnectInfo(addr.parse::<SocketAddr>().unwrap()))
                .method(if login { "POST" } else { "GET" })
                .uri(if login { "/admin/login" } else { "/v1/models" })
                .header("host", "127.0.0.1:14317")
                .header("content-type", "application/json")
                .header("authorization", "Bearer invalid")
                .body(Body::from(r#"{"password":"incorrect"}"#))
                .unwrap();
            router.clone().oneshot(req)
        };
        for (login, limit) in [(true, 5), (false, 30)] {
            for _ in 0..limit {
                assert_eq!(send("192.0.2.1:1000", login).await.unwrap().status(), 401);
            }
            let blocked = send("192.0.2.1:2000", login).await.unwrap();
            assert_eq!(blocked.status(), 429);
            assert!(blocked.headers().contains_key("retry-after"));
            assert_eq!(send("192.0.2.2:1000", login).await.unwrap().status(), 401);
        }
    }

    #[tokio::test]
    async fn concurrent_logins_respect_failure_capacity_and_address_boundaries() {
        use crate::gateway::{dashboard_auth::LoginGate, native_mcp_http, native_server};
        use tower::ServiceExt;
        let (_dir, state, _, _) = native_mcp_http::tests::fixture().await;
        let router = native_server::router(state);
        let login = |body| {
            router.clone().oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/admin/login")
                    .header("host", "127.0.0.1:14317")
                    .header("content-type", "application/json")
                    .body(body)
                    .unwrap(),
            )
        };
        assert_eq!(
            login(Body::from("x".repeat(5000))).await.unwrap().status(),
            413
        );
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(8));
        let pending = (0..8).map(|i| {
            let wait = barrier.clone();
            login(Body::from_stream(futures_util::stream::once(async move {
                wait.wait().await;
                Ok::<_, std::io::Error>(
                    serde_json::json!({"password":format!("guess-{i}")}).to_string(),
                )
            })))
        });
        let replies = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            futures_util::future::join_all(pending),
        )
        .await
        .unwrap();
        let codes: Vec<_> = replies
            .into_iter()
            .map(|r| r.unwrap().status().as_u16())
            .collect();
        assert_eq!(codes.iter().filter(|&&c| c == 401).count(), 5);
        assert_eq!(codes.iter().filter(|&&c| c == 429).count(), 3);
        let mut gate = LoginGate::new(2, 60000, 3);
        for ip in ["10.0.0.1", "10.0.0.1", "10.0.0.2", "10.0.0.3"] {
            gate.fail(ip, 0);
        }
        assert!(gate.retry_after_secs("10.0.0.1", 1) > 0);
        gate.fail("10.0.0.4", 2);
        assert_eq!(gate.retry_after_secs("10.0.0.1", 3), 0);
        gate.fail("10.0.0.2", 4);
        assert!(gate.retry_after_secs("10.0.0.2", 5) > 0);
        for ip in ["2001:db8:1:2:aaaa::1", "::ffff:192.0.2.7"] {
            gate.fail(ip, 6);
            gate.fail(ip, 7);
        }
        assert!(gate.retry_after_secs("2001:db8:1:2:ffff:1:2:3", 8) > 0);
        assert_eq!(gate.retry_after_secs("2001:db8:1:3::1", 8), 0);
        assert!(gate.retry_after_secs("192.0.2.7", 8) > 0);
    }
}
