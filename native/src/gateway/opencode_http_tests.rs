use super::compatible_exit::Exit;
use super::opencode_http::{Transport, build_client, send};
use axum::{
    Router,
    extract::Request,
    http::{HeaderMap, StatusCode},
    routing::any,
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{io::AsyncReadExt, net::TcpListener};

const BASELINE_JSON: &str = include_str!("../../../vendor/bridge/transport-baseline.json");

fn read_u16_be(buf: &[u8], offset: usize) -> Option<u16> {
    let bytes = buf.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn parse_client_hello(buf: &[u8]) -> (String, Vec<String>, Vec<String>) {
    assert!(
        buf.len() >= 43 && buf[0] == 0x16,
        "not a TLS handshake record"
    );
    let mut o: usize = 5;
    assert_eq!(buf[o], 0x01, "not a ClientHello");
    o += 4;
    let legacy_version = read_u16_be(buf, o).unwrap();
    o += 2 + 32;
    let sid_len = buf[o] as usize;
    o += 1 + sid_len;
    let cs_len = read_u16_be(buf, o).unwrap() as usize;
    o += 2;
    let mut ciphers = Vec::with_capacity(cs_len / 2);
    for i in (0..cs_len).step_by(2) {
        ciphers.push(format!("{:04x}", read_u16_be(buf, o + i).unwrap()));
    }
    o += cs_len;
    let comp_len = buf[o] as usize;
    o += 1 + comp_len;
    let ext_len = read_u16_be(buf, o).unwrap() as usize;
    o += 2;
    let end = o + ext_len;
    let mut extensions = Vec::new();
    while o < end {
        let ext_type = read_u16_be(buf, o).unwrap();
        let len = read_u16_be(buf, o + 2).unwrap() as usize;
        extensions.push(format!("{ext_type:04x}"));
        o += 4 + len;
    }
    (format!("0x{legacy_version:x}"), ciphers, extensions)
}

#[tokio::test]
async fn boringssl_client_hello_matches_bun_baseline_exact_order() {
    let baseline: Value = serde_json::from_str(BASELINE_JSON).unwrap();
    let expected_version = baseline["legacyVersion"].as_str().unwrap();
    let expected_ciphers: Vec<String> = baseline["ciphers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    let expected_extensions: Vec<String> = baseline["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let n = socket.read(&mut buf).await.unwrap();
        buf.truncate(n);
        buf
    });

    let client = build_client(None).unwrap();
    let url = format!("https://{addr}/");
    let _ = tokio::time::timeout(Duration::from_secs(2), client.post(&url).send()).await;

    let raw = server.await.unwrap();
    let (legacy_version, ciphers, extensions) = parse_client_hello(&raw);
    assert_eq!(
        legacy_version, expected_version,
        "legacy TLS version mismatch"
    );
    assert_eq!(ciphers, expected_ciphers, "cipher list mismatch");
    assert_eq!(
        extensions, expected_extensions,
        "extension list/order mismatch"
    );
}

#[tokio::test]
async fn opencode_http_forwards_headers_base64_body_and_marks_upstream() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().fallback(any(|headers: HeaderMap, req: Request| async move {
        let method = req.method().to_string();
        let ua = headers
            .get("user-agent")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let has_pg = headers.contains_key("x-pg-input");
        let ce = headers
            .get("content-encoding")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
            .await
            .unwrap_or_default();
        (
            StatusCode::OK,
            axum::Json(json!({
                "method": method,
                "ua": ua,
                "has_pg": has_pg,
                "ce": ce,
                "body": String::from_utf8_lossy(&body).into_owned(),
            })),
        )
    }));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");
    let exit: Exit = serde_json::from_value(json!({ "kind": "direct" })).unwrap();

    // POST with base64 body + custom headers; x-pg-* must be stripped
    let t: Transport = serde_json::from_value(json!({
        "method": "POST",
        "headers": {
            "user-agent": "opencode/latest/2.6.3/cli",
            "content-type": "application/json",
            "content-encoding": "gzip",
            "x-pg-input": "should-be-stripped"
        },
        "bodyBase64": "aGVsbG8="
    }))
    .unwrap();
    let resp = send(exit, format!("{base}/inference/v1/chat/completions"), t)
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["x-pg-upstream"], "1");
    let raw = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let data: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(data["method"], "POST");
    assert_eq!(data["ua"], "opencode/latest/2.6.3/cli");
    assert_eq!(data["has_pg"], false);
    assert_eq!(data["ce"], "gzip");
    assert_eq!(data["body"], "hello");

    // Reject GET with body
    let bad_exit: Exit = serde_json::from_value(json!({ "kind": "direct" })).unwrap();
    let bad: Transport = serde_json::from_value(json!({
        "method": "GET",
        "body": "nope"
    }))
    .unwrap();
    assert_eq!(
        send(bad_exit, format!("{base}/models"), bad)
            .await
            .unwrap_err(),
        StatusCode::BAD_REQUEST
    );
}
