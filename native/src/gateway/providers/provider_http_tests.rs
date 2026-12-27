use super::compatible_exit::Exit;
use super::{deepai_http, qwenwork_http, workbuddy_http, zai_mail_http};
use axum::{
    Router,
    extract::Request,
    http::{HeaderMap, StatusCode},
    routing::any,
};
use serde_json::json;
use tokio::net::TcpListener;

async fn spawn_echo() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().fallback(any(|headers: HeaderMap, req: Request| async move {
        let method = req.method().to_string();
        let path = req
            .uri()
            .path_and_query()
            .map(|p| p.as_str().to_owned())
            .unwrap_or_default();
        (
            StatusCode::OK,
            axum::Json(json!({
                "method": method,
                "path": path,
                "has_auth": headers.contains_key("authorization"),
                "has_refresh": headers.contains_key("x-refresh-token"),
            })),
        )
    }));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn direct_exit() -> Exit {
    serde_json::from_value(json!({ "kind": "direct" })).unwrap()
}

#[tokio::test]
async fn qwenwork_and_workbuddy_http_validate_operations_and_headers() {
    let base = spawn_echo().await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    // QwenWork account context GET with query
    let qt: qwenwork_http::Transport = serde_json::from_value(json!({
        "operation": "accountContext",
        "headers": { "authorization": "Bearer tok", "user-agent": "qoderwork/2.1.0" }
    }))
    .unwrap();
    let resp = qwenwork_http::send(
        &client,
        direct_exit(),
        format!("{base}/api/v1/adapter/user/account-context?include=user,plan,quota"),
        qt,
    )
    .await
    .unwrap();
    let data: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(data["method"], "GET");
    assert_eq!(data["has_auth"], true);

    // Reject missing auth on QwenWork balance
    let q_no_auth: qwenwork_http::Transport = serde_json::from_value(json!({
        "operation": "userBalance",
        "headers": {}
    }))
    .unwrap();
    assert_eq!(
        qwenwork_http::send(
            &client,
            direct_exit(),
            format!("{base}/api/v1/adapter/user/balance"),
            q_no_auth
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // WorkBuddy token refresh POST requires both authorization and x-refresh-token
    let wt: workbuddy_http::Transport = serde_json::from_value(json!({
        "operation": "tokenRefresh",
        "headers": {
            "content-type": "application/json",
            "x-domain": "www.codebuddy.ai",
            "authorization": "Bearer tok",
            "x-refresh-token": "ref"
        },
        "body": "{}"
    }))
    .unwrap();
    let resp = workbuddy_http::send(
        &client,
        direct_exit(),
        format!("{base}/v2/plugin/auth/token/refresh"),
        wt,
    )
    .await
    .unwrap();
    let data: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(data["method"], "POST");
    assert_eq!(data["has_refresh"], true);

    // Reject WorkBuddy refresh missing x-refresh-token
    let w_bad: workbuddy_http::Transport = serde_json::from_value(json!({
        "operation": "tokenRefresh",
        "headers": { "authorization": "Bearer tok" },
        "body": "{}"
    }))
    .unwrap();
    assert_eq!(
        workbuddy_http::send(
            &client,
            direct_exit(),
            format!("{base}/v2/plugin/auth/token/refresh"),
            w_bad
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // Reject unexpected header on WorkBuddy
    let w_hdr: workbuddy_http::Transport = serde_json::from_value(json!({
        "operation": "config",
        "headers": { "authorization": "Bearer tok", "x-evil": "1" }
    }))
    .unwrap();
    assert_eq!(
        workbuddy_http::send(&client, direct_exit(), format!("{base}/v3/config"), w_hdr)
            .await
            .unwrap_err(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn zai_mail_http_validates_cf_api_multipart_and_inbox_queries() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().fallback(any(
        |headers: HeaderMap, req: Request| async move {
            let method = req.method().to_string();
            let path = req
                .uri()
                .path_and_query()
                .map(|p| p.as_str().to_owned())
                .unwrap_or_default();
            let content_type = headers
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
                .await
                .unwrap_or_default();
            let body_str = String::from_utf8_lossy(&body).into_owned();
            (
                StatusCode::OK,
                axum::Json(json!({
                    "method": method,
                    "path": path,
                    "has_auth": headers.contains_key("authorization"),
                    "has_global": headers.contains_key("x-auth-email") && headers.contains_key("x-auth-key"),
                    "content_type": content_type,
                    "body": body_str,
                })),
            )
        },
    ));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    // CfApi GET with bearer token
    let cf_get: zai_mail_http::Transport = serde_json::from_value(json!({
        "operation": "cfApi",
        "method": "GET",
        "headers": { "authorization": "Bearer cf-tok" }
    }))
    .unwrap();
    let data: serde_json::Value = zai_mail_http::send(
        &client,
        direct_exit(),
        format!("{base}/client/v4/accounts"),
        cf_get,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["method"], "GET");
    assert_eq!(data["has_auth"], true);

    // CfApi PUT multipart upload
    let cf_put: zai_mail_http::Transport = serde_json::from_value(json!({
        "operation": "cfApi",
        "method": "PUT",
        "headers": { "x-auth-email": "a@example.com", "x-auth-key": "global-key" },
        "multipart": [
            { "name": "metadata", "contentType": "application/json", "value": "{\"main_module\":\"index.js\"}" },
            { "name": "index.js", "filename": "index.js", "contentType": "application/javascript+module", "value": "export default {};" }
        ]
    }))
    .unwrap();
    let data: serde_json::Value = zai_mail_http::send(
        &client,
        direct_exit(),
        format!("{base}/client/v4/accounts/acct/workers/scripts/zai-mail"),
        cf_put,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["method"], "PUT");
    assert_eq!(data["has_global"], true);
    assert!(
        data["content_type"]
            .as_str()
            .unwrap()
            .starts_with("multipart/form-data; boundary=----PolyGateForm")
    );
    let body = data["body"].as_str().unwrap();
    assert!(body.contains("name=\"metadata\""));
    assert!(body.contains("name=\"index.js\"; filename=\"index.js\""));
    assert!(body.contains("export default {};"));

    // Reject CfApi outside /client/v4/
    let cf_bad_path: zai_mail_http::Transport = serde_json::from_value(json!({
        "operation": "cfApi",
        "method": "GET",
        "headers": { "authorization": "Bearer tok" }
    }))
    .unwrap();
    assert_eq!(
        zai_mail_http::send(&client, direct_exit(), format!("{base}/other"), cf_bad_path)
            .await
            .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // Reject CfApi missing auth
    let cf_no_auth: zai_mail_http::Transport = serde_json::from_value(json!({
        "operation": "cfApi",
        "method": "GET",
        "headers": {}
    }))
    .unwrap();
    assert_eq!(
        zai_mail_http::send(
            &client,
            direct_exit(),
            format!("{base}/client/v4/zones"),
            cf_no_auth
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // Reject multipart header injection
    let cf_bad_part: zai_mail_http::Transport = serde_json::from_value(json!({
        "operation": "cfApi",
        "method": "PUT",
        "headers": { "authorization": "Bearer tok" },
        "multipart": [{ "name": "bad\r\nname", "value": "x" }]
    }))
    .unwrap();
    assert_eq!(
        zai_mail_http::send(
            &client,
            direct_exit(),
            format!("{base}/client/v4/accounts/a/workers/scripts/s"),
            cf_bad_part
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // InboxProbe valid & rejects extra query
    let probe: zai_mail_http::Transport = serde_json::from_value(json!({
        "operation": "inboxProbe"
    }))
    .unwrap();
    let data: serde_json::Value = zai_mail_http::send(
        &client,
        direct_exit(),
        format!("{base}/inbox?k=secret"),
        probe,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["method"], "GET");
    assert_eq!(data["path"], "/inbox?k=secret");

    let probe_extra: zai_mail_http::Transport = serde_json::from_value(json!({
        "operation": "inboxProbe"
    }))
    .unwrap();
    assert_eq!(
        zai_mail_http::send(
            &client,
            direct_exit(),
            format!("{base}/inbox?k=secret&to=a@b.com"),
            probe_extra
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // InboxFetch allows k, to, kind=link|code and rejects invalid kind
    let fetch_ok: zai_mail_http::Transport = serde_json::from_value(json!({
        "operation": "inboxFetch"
    }))
    .unwrap();
    let data: serde_json::Value = zai_mail_http::send(
        &client,
        direct_exit(),
        format!("{base}/inbox?k=secret&to=u@example.com&kind=code"),
        fetch_ok,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["path"], "/inbox?k=secret&to=u@example.com&kind=code");

    let fetch_bad_kind: zai_mail_http::Transport = serde_json::from_value(json!({
        "operation": "inboxFetch"
    }))
    .unwrap();
    assert_eq!(
        zai_mail_http::send(
            &client,
            direct_exit(),
            format!("{base}/inbox?k=secret&kind=all"),
            fetch_bad_kind
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn deepai_http_validates_operations_headers_and_base64_multipart() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().fallback(any(|headers: HeaderMap, req: Request| async move {
        let method = req.method().to_string();
        let path = req.uri().path().to_owned();
        let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
            .await
            .unwrap_or_default();
        (
            StatusCode::OK,
            axum::Json(json!({
                "method": method,
                "path": path,
                "has_key": headers.contains_key("api-key"),
                "body": String::from_utf8_lossy(&body).into_owned(),
            })),
        )
    }));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    // Models GET requires api-key
    let ok_models: deepai_http::Transport = serde_json::from_value(json!({
        "operation": "models",
        "headers": { "api-key": "da-tok", "x-deepai-code-theos": "1" }
    }))
    .unwrap();
    let data: serde_json::Value = deepai_http::send(
        &client,
        direct_exit(),
        format!("{base}/deepai_code/models"),
        ok_models,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["method"], "GET");
    assert_eq!(data["has_key"], true);

    // AuthExchange POST allows no api-key
    let ok_auth: deepai_http::Transport = serde_json::from_value(json!({
        "operation": "authExchange",
        "headers": { "content-type": "application/json" },
        "body": "{\"code\":\"abc\"}"
    }))
    .unwrap();
    let data: serde_json::Value = deepai_http::send(
        &client,
        direct_exit(),
        format!("{base}/desktop_auth/exchange/v2/"),
        ok_auth,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["method"], "POST");
    assert_eq!(data["has_key"], false);
    assert_eq!(data["body"], "{\"code\":\"abc\"}");

    // SpeechToText decodes base64 multipart body ("hello" = "aGVsbG8=")
    let ok_stt: deepai_http::Transport = serde_json::from_value(json!({
        "operation": "speechToText",
        "headers": { "api-key": "da-tok", "content-type": "multipart/form-data; boundary=xyz" },
        "bodyBase64": "aGVsbG8="
    }))
    .unwrap();
    let data: serde_json::Value = deepai_http::send(
        &client,
        direct_exit(),
        format!("{base}/speech_to_text"),
        ok_stt,
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(data["body"], "hello");

    // Reject missing api-key on Theos
    let bad_theos: deepai_http::Transport = serde_json::from_value(json!({
        "operation": "theos",
        "headers": {}
    }))
    .unwrap();
    assert_eq!(
        deepai_http::send(
            &client,
            direct_exit(),
            format!("{base}/deepai_code/theos"),
            bad_theos
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );

    // Reject invalid base64 on SpeechToText
    let bad_stt: deepai_http::Transport = serde_json::from_value(json!({
        "operation": "speechToText",
        "headers": { "api-key": "da-tok", "content-type": "multipart/form-data; boundary=xyz" },
        "bodyBase64": "!!!"
    }))
    .unwrap();
    assert_eq!(
        deepai_http::send(
            &client,
            direct_exit(),
            format!("{base}/speech_to_text"),
            bad_stt
        )
        .await
        .unwrap_err(),
        StatusCode::BAD_REQUEST
    );
}
