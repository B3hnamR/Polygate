use super::opencode_http::build_client;
use serde_json::Value;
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
