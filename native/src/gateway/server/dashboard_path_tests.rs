use super::{
    native_protocol_tests::{SECRET, fixture},
    native_server::{StandaloneState, dispatch},
};
use axum::{
    body::{Body, to_bytes},
    http::{Request, header::*},
    response::Response,
};
use serde_json::Value;

async fn dispatch_at(state: StandaloneState, mut req: Request<Body>, prefix: &str) -> Response {
    req.extensions_mut()
        .insert(super::dashboard_path::TestPrefix(prefix.to_owned()));
    dispatch(axum::extract::State(state), req).await
}

async fn json(resp: Response) -> Value {
    serde_json::from_slice(&to_bytes(resp.into_body(), 1024 * 1024).await.unwrap()).unwrap()
}
#[tokio::test]
async fn dashboard_mount_redirects_and_isolates_assets() {
    let f = fixture().await;
    for (prefix, path, status, location) in [
        ("/polygate", "/polygate/", 200, ""),
        ("/polygate", "/polygate?tab=1", 301, "/polygate/?tab=1"),
        ("/polygate", "/", 302, "/polygate/"),
        ("/polygate", "/polygate/theme-boot.js", 200, ""),
        ("/polygate", "/theme-boot.js", 404, ""),
        ("/polygate", "/index.html", 404, ""),
        ("/polygate", "/polygate2/theme-boot.js", 404, ""),
        ("", "/", 200, ""),
        ("", "/theme-boot.js", 200, ""),
    ] {
        let req = Request::builder()
            .uri(path)
            .header(HOST, "localhost")
            .body(Body::empty())
            .unwrap();
        let resp = Box::pin(dispatch_at(f.state.clone(), req, prefix)).await;
        assert_eq!(resp.status(), status, "{path}");
        if !location.is_empty() {
            assert_eq!(resp.headers()[LOCATION], location);
        }
        if status == 200 {
            assert!(resp.headers().contains_key(CONTENT_SECURITY_POLICY));
        }
    }
    let resp = super::native_https_ops::status_at(&f.state, "/polygate");
    assert!(
        json(resp).await["httpUrl"]
            .as_str()
            .unwrap()
            .ends_with("/polygate/")
    );
    assert_eq!(
        super::dashboard_path::address("https://example.test".into(), "/polygate"),
        "https://example.test/polygate/"
    );
}

#[tokio::test]
async fn dashboard_mount_preserves_admin_sessions_and_api_guards() {
    let f = fixture().await;
    let send = |path: &str, h: HeaderName, v: &str| {
        let method = if path.ends_with("session") {
            "POST"
        } else {
            "GET"
        };
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header(HOST, "localhost")
            .header(h, v)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap();
        Box::pin(dispatch_at(f.state.clone(), req, "/polygate"))
    };
    for prefix in ["", "/polygate"] {
        for (suffix, auth, code) in [
            ("/healthz", "", 200),
            ("/admin/state", "synthetic", 200),
            ("/admin/state", "", 401),
            ("/v1/models", SECRET, 200),
            ("/v1/models", "", 401),
        ] {
            let path = format!("{prefix}{suffix}");
            let resp = send(&path, AUTHORIZATION, &format!("Bearer {auth}")).await;
            assert_eq!(resp.status(), code, "{path}");
            if suffix.starts_with("/v1/") {
                assert_eq!(resp.headers()[ACCESS_CONTROL_ALLOW_ORIGIN], "*");
                if code == 200 {
                    assert_eq!(json(resp).await["object"], "list");
                }
            }
        }
    }
    assert_eq!(
        send("/polygate/admin/session", ORIGIN, "https://external.test")
            .await
            .status(),
        403
    );
    let login = send("/polygate/admin/session", AUTHORIZATION, "Bearer synthetic").await;
    assert_eq!(login.status(), 200);
    let cookie = login.headers()[SET_COOKIE].to_str().unwrap();
    assert!(cookie.contains("Path=/"));
    let who = send(
        "/polygate/admin/whoami",
        COOKIE,
        cookie.split(';').next().unwrap(),
    )
    .await;
    assert_eq!(json(who).await["authenticated"], true);
}
