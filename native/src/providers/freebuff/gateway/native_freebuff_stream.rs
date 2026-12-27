//! Native Freebuff streaming adapter for `freebuff_service.rs`.
//! Matches `backend/providers/freebuff/{chat-client,session-protocol,signing-policy,extras}.ts`:
//! `codebuff_metadata`, CLI v0.2.39 headers (raw `x-freebuff-env` omitted on chat),
//! optional Ed25519 device signing, gzip >= 1KB with 400 fallback, first-event
//! inspection, and live zero-buffer SSE streaming holding `AccountLease`.
use super::pool_coordinator::AccountLease;
use axum::body::{Body, Bytes};
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use flate2::{Compression, write::GzEncoder};
use futures_util::StreamExt;
use ring::digest::{SHA256, digest};
use ring::signature::Ed25519KeyPair;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

pub const CODEBUFF_API_BASE: &str = "https://www.codebuff.com";
pub const DEFAULT_CLI_VERSION: &str = "0.2.39";
pub const CODEBUFF_HEADER_UA: &str =
    "ai-sdk/openai-compatible/0.0.0-test/codebuff ai-sdk/provider-utils/3.0.25 runtime/browser";
pub const CHAT_PATH: &str = "/api/v1/chat/completions";
const MIN_GZIP_BYTES: usize = 1024;
const MAX_FIRST_EVENT_BYTES: usize = 64 * 1024;
const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn normalize_codebuff_base(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "https://codebuff.com" {
        CODEBUFF_API_BASE.to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub fn client_environment_descriptor() -> String {
    let ci = if std::env::var_os("CI").is_some() { "1" } else { "0" };
    let ssh = if std::env::var_os("SSH_CONNECTION").is_some()
        || std::env::var_os("SSH_CLIENT").is_some()
        || std::env::var_os("SSH_TTY").is_some()
    {
        "1"
    } else {
        "0"
    };
    let px = if std::env::var_os("HTTPS_PROXY").is_some()
        || std::env::var_os("https_proxy").is_some()
        || std::env::var_os("HTTP_PROXY").is_some()
        || std::env::var_os("http_proxy").is_some()
    {
        "http"
    } else {
        "none"
    };
    let tp = if std::env::var_os("WT_SESSION").is_some() {
        "windows_terminal"
    } else if std::env::var_os("TERM_PROGRAM").is_some() {
        "other"
    } else {
        "none"
    };
    format!(
        "v1;in=1;out=1;tp={tp};term=1;ct=1;sz=120x40;ci={ci};ssh={ssh};l=1;p=shell;g=terminal;osc=0;tzo=0;px={px};tls=1;ca=0"
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    let sum = digest(&SHA256, bytes);
    let mut hex = String::with_capacity(sum.as_ref().len() * 2);
    for b in sum.as_ref() {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let clean = s.trim();
    if clean.is_empty() || !clean.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    let bytes = clean.as_bytes();
    for pair in bytes.as_chunks::<2>().0 {
        let hi = std::str::from_utf8(pair).ok()?;
        out.push(u8::from_str_radix(hi, 16).ok()?);
    }
    Some(out)
}

fn b64url_encode(input: &[u8]) -> String {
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

pub const WEB_HOST: &str = "https://freebuff.com";
pub const DESKTOP_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36";

fn fnv1a64(input: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in input.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn cookie_session_seed(cookie: &str) -> &str {
    for part in cookie.split(';') {
        let t = part.trim();
        if let Some(rest) = t.strip_prefix("__Secure-next-auth.session-token=") {
            return rest;
        }
    }
    cookie
}

pub fn instance_id_for_cookie(cookie: &str) -> String {
    let seed = cookie_session_seed(cookie);
    let hex = format!(
        "{:016x}{:016x}",
        fnv1a64(seed),
        fnv1a64(&format!("{seed}#instance"))
    );
    format!(
        "{}-{}-4{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        &hex[16..20],
        &hex[20..32]
    )
}

pub fn gravity_context_for_cookie(cookie: &str) -> Value {
    let seed = cookie_session_seed(cookie);
    let v = fnv1a64(seed);
    let v2 = fnv1a64(&format!("{seed}#client-ctx"));
    let pick = |salt: u32, lo: u64, hi: u64| -> u64 {
        lo + (fnv1a64(&format!("{seed}#{salt}")) % (hi - lo + 1))
    };
    let dpr = [1.0, 1.25, 1.5, 2.0][(v2 % 4) as usize];
    let mem = [8, 16, 16, 32, 32][(v % 5) as usize];
    let hw = [4, 8, 12, 16, 24][(v2 % 5) as usize];
    json!({
        "user_data": {
            "visitor_id": format!("gruid_{:016x}{}", v, &format!("{:016x}", v.rotate_left(21))[..8]),
            "session_id": format!("gr_sess_{:016x}{}", v.rotate_right(13), &format!("{:016x}", v ^ 0x9e37_79b9_7f4a_7c15)[..8]),
            "client_user_agent": DESKTOP_UA,
        },
        "event_source_url": "https://freebuff.com/chat",
        "client_context": {
            "timezone": "Asia/Shanghai",
            "screen": { "width": pick(1, 1366, 2560), "height": pick(2, 768, 1440), "color_depth": 24, "pixel_depth": 24 },
            "viewport": { "width": pick(3, 1024, 1600), "height": pick(4, 720, 1000) },
            "device_pixel_ratio": dpr,
            "platform": "Windows",
            "device_memory": mem,
            "hardware_concurrency": hw,
            "max_touch_points": Value::Null,
            "connection": { "effective_type": "4g", "downlink": 8.3, "rtt": 250, "save_data": false },
            "font": "Arial",
            "webgl": Value::Null,
            "fonts": ["Arial", "Segoe UI", "Consolas"],
            "audio_fingerprint": "0",
            "navigator_ext": { "languages": ["zh-CN", "zh"], "webdriver": false, "pdf_viewer": true, "cookies_enabled": true },
            "math_fingerprint": "0",
        },
    })
}

pub fn build_web_headers(cookie: &str, json_ct: bool) -> HeaderMap {
    let mut h = HeaderMap::new();
    let inst = instance_id_for_cookie(cookie);
    for (k, v) in [
        ("cookie", cookie.trim()),
        ("origin", WEB_HOST),
        ("referer", "https://freebuff.com/chat"),
        ("accept", "*/*"),
        ("user-agent", DESKTOP_UA),
        ("x-freebuff-instance-id", inst.as_str()),
    ] {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            h.insert(name, val);
        }
    }
    if json_ct {
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
    }
    h
}

pub fn device_signature_headers(
    settings: &Value,
    method: &str,
    path: &str,
    body_bytes: &[u8],
    timestamp_ms: u64,
    fetch_id: Option<&str>,
) -> Vec<(&'static str, String)> {
    let Some(key_cfg) = settings.pointer("/freebuff/deviceKey") else {
        return Vec::new();
    };
    let pkcs8 = if let Some(priv_b64) = key_cfg
        .get("privateKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        super::native_zai_client::b64_decode(priv_b64)
    } else if let Some(priv_hex) = key_cfg.get("privatePkcs8Hex").and_then(Value::as_str) {
        hex_decode(priv_hex)
    } else {
        None
    };
    let Some(pkcs8) = pkcs8 else {
        return Vec::new();
    };
    let reg_key_id = key_cfg
        .get("registrations")
        .and_then(Value::as_object)
        .and_then(|m| m.values().find_map(|v| v.as_str()).filter(|s| !s.is_empty()));
    let key_id = key_cfg
        .get("keyId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or(reg_key_id)
        .or_else(|| {
            key_cfg
                .get("publicKey")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        });
    let Some(key_id) = key_id else {
        return Vec::new();
    };
    let Ok(pair) = Ed25519KeyPair::from_pkcs8(&pkcs8) else {
        return Vec::new();
    };
    let payload = [
        "freebuff-device-v1",
        &method.to_ascii_uppercase(),
        path,
        &timestamp_ms.to_string(),
        &sha256_hex(body_bytes),
        fetch_id.unwrap_or(""),
    ]
    .join("\n");
    let sig = pair.sign(payload.as_bytes());
    vec![
        ("x-freebuff-device-key", key_id.to_owned()),
        ("x-freebuff-device-ts", timestamp_ms.to_string()),
        ("x-freebuff-device-sig", b64url_encode(sig.as_ref())),
    ]
}

pub fn build_chat_payload(
    upstream_model: &str,
    body: &Value,
    settings: &Value,
    instance_id: Option<&str>,
    reasoning_effort: Option<&str>,
) -> Value {
    let mut out = body.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.insert("model".into(), Value::String(upstream_model.to_owned()));
        obj.insert("stream".into(), Value::Bool(true));
        let mut meta = obj
            .get("codebuff_metadata")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let multi = settings
            .pointer("/freebuff/multiSession")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        meta.insert("run_id".into(), json!(uuid::Uuid::new_v4().to_string()));
        meta.insert("cost_mode".into(), json!("free"));
        meta.insert(
            "client_id".into(),
            json!(format!("client_{}", uuid::Uuid::new_v4().simple())),
        );
        if let Some(inst) = instance_id.filter(|s| !s.is_empty()) {
            meta.insert("freebuff_instance_id".into(), json!(inst));
        }
        if multi || instance_id.is_some_and(|s| s.starts_with("cli:")) {
            meta.insert("freebuff_multi_session".into(), json!("1"));
            meta.insert("surface".into(), json!("cli"));
        }
        if let Some(effort) = reasoning_effort.filter(|s| !s.is_empty()) {
            meta.insert("freebuff_reasoning_effort".into(), json!(effort));
        }
        meta.insert(
            "freebuff_client_env".into(),
            json!(client_environment_descriptor()),
        );
        obj.insert("codebuff_metadata".into(), Value::Object(meta));
    }
    out
}

pub fn build_bearer_chat_headers(
    token: &str,
    settings: &Value,
    user_id: Option<&str>,
    fetch_id: Option<&str>,
    plain_body: &[u8],
    timestamp_ms: u64,
) -> HeaderMap {
    let cli_ver = settings
        .pointer("/freebuff/cliVersion")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_CLI_VERSION);
    let mut pairs = vec![
        ("authorization", format!("Bearer {}", token.trim())),
        ("content-type", "application/json".to_owned()),
        ("user-agent", CODEBUFF_HEADER_UA.to_owned()),
        ("x-freebuff-client-version", cli_ver.to_owned()),
        ("x-freebuff-sse-gzip-recovery", "1".to_owned()),
    ];
    if let Some(uid) = user_id.filter(|s| !s.trim().is_empty()) {
        pairs.push(("x-freebuff-acting-user-id", uid.trim().to_owned()));
    }
    if let Some(fid) = fetch_id.filter(|s| !s.trim().is_empty()) {
        pairs.push(("x-freebuff-catalog-fetch-id", fid.trim().to_owned()));
    }
    // Sign over the exact plain body bytes before optional gzip encoding.
    let sign_enabled = settings
        .pointer("/freebuff/deviceSigningEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if sign_enabled {
        pairs.extend(device_signature_headers(
            settings,
            "POST",
            CHAT_PATH,
            plain_body,
            timestamp_ms,
            fetch_id,
        ));
    }
    // Official v0.2.39 chat omits raw x-freebuff-env header (it goes in codebuff_metadata).
    let mut h = HeaderMap::new();
    for (k, v) in pairs {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) {
            h.insert(name, val);
        }
    }
    h
}

pub fn maybe_gzip(plain: &[u8], settings: &Value) -> Option<Vec<u8>> {
    let enabled = settings
        .pointer("/freebuff/compressRequests")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !enabled || plain.len() < MIN_GZIP_BYTES {
        return None;
    }
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(plain).ok()?;
    enc.finish().ok()
}

pub fn is_gzip_refusal(status: u16, text: &str) -> bool {
    status == 400
        && serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
            .is_some_and(|m| m == "Invalid JSON in request body")
}

pub fn is_quota_error(status: u16, text: &str) -> bool {
    if status == 402 {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    lower.contains("insufficient_freebucks")
        || lower.contains("insufficient freebucks")
        || lower.contains("quota_exceeded")
        || lower.contains("out of freebucks")
}

fn find_sse_boundary(text: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\n' && bytes[i + 1] == b'\n' {
            return Some((i, 2));
        }
        if i + 3 < bytes.len()
            && bytes[i] == b'\r'
            && bytes[i + 1] == b'\n'
            && bytes[i + 2] == b'\r'
            && bytes[i + 3] == b'\n'
        {
            return Some((i, 4));
        }
        i += 1;
    }
    None
}

fn sse_data(block: &str) -> String {
    block
        .lines()
        .filter_map(|l| l.strip_prefix("data:").map(|r| r.trim_start_matches(' ')))
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_inline_error(data: &str) -> Option<String> {
    let obj: Value = serde_json::from_str(data.trim()).ok()?;
    let ev_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
    if ev_type == "error" || obj.get("error").is_some_and(|v| !v.is_null() && v != &Value::Bool(false)) {
        return Some(data.to_owned());
    }
    None
}

pub type StreamReject = Box<(u16, String, AccountLease)>;

/// Inspects the start of a Freebuff response, rejecting inline errors so the caller
/// can rotate accounts, and returning a live OpenAI chat SSE `Body` holding `lease`.
pub async fn inspect_and_stream(
    response: reqwest::Response,
    lease: AccountLease,
    now_ms: u64,
) -> Result<Body, StreamReject> {
    let ct = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ct.contains("text/event-stream") {
        let text = response.text().await.unwrap_or_default();
        if ct.contains("text/html") {
            return Err(Box::new((502, text, lease)));
        }
        let body = if text.trim_start().starts_with("data:") {
            text
        } else {
            match super::native_reply::json_as_stream(&text) {
                Ok(sse) => sse,
                Err(e) => return Err(Box::new((502, e, lease))),
            }
        };
        lease.finish_ok(now_ms);
        return Ok(Body::from(body));
    }

    let mut stream = response.bytes_stream();
    let mut buf = String::new();
    let mut initial_out = Vec::<u8>::new();
    let mut decided = false;

    while !decided && buf.len() < MAX_FIRST_EVENT_BYTES {
        let next = stream.next().await;
        let eof = match next {
            Some(Ok(chunk)) => {
                buf.push_str(&String::from_utf8_lossy(&chunk));
                false
            }
            Some(Err(e)) => {
                return Err(Box::new((
                    502,
                    format!("Freebuff stream error: {}", e.without_url()),
                    lease,
                )));
            }
            None => true,
        };
        while let Some((idx, sep)) = find_sse_boundary(&buf) {
            let block = buf[..idx].to_owned();
            buf = buf[idx + sep..].to_owned();
            let data = sse_data(&block);
            if data.trim().is_empty() {
                continue;
            }
            if let Some(err_raw) = extract_inline_error(&data) {
                let st = if is_quota_error(0, &err_raw) { 402 } else { 502 };
                return Err(Box::new((st, err_raw, lease)));
            }
            initial_out.extend_from_slice(format!("{block}\n\n").as_bytes());
            decided = true;
            break;
        }
        if eof && !decided {
            if !buf.trim().is_empty() {
                let data = sse_data(&buf);
                if let Some(err_raw) = extract_inline_error(&data) {
                    let st = if is_quota_error(0, &err_raw) { 402 } else { 502 };
                    return Err(Box::new((st, err_raw, lease)));
                }
                initial_out.extend_from_slice(buf.as_bytes());
            }
            lease.finish_ok(now_ms);
            return Ok(Body::from(initial_out));
        }
    }

    struct RelayState<S> {
        stream: S,
        buf: String,
        pending: Vec<u8>,
        lease: Option<AccountLease>,
        now_ms: u64,
        done: bool,
    }
    impl<S> Drop for RelayState<S> {
        fn drop(&mut self) {
            if let Some(l) = self.lease.take() {
                l.finish_ok(self.now_ms);
            }
        }
    }
    let state = RelayState {
        stream,
        buf,
        pending: initial_out,
        lease: Some(lease),
        now_ms,
        done: false,
    };
    let out_stream = futures_util::stream::unfold(state, |mut st| async move {
        if !st.pending.is_empty() {
            return Some((
                Ok::<_, std::io::Error>(Bytes::from(std::mem::take(&mut st.pending))),
                st,
            ));
        }
        if st.done {
            return None;
        }
        loop {
            if !st.buf.is_empty() {
                let raw = std::mem::take(&mut st.buf);
                if extract_inline_error(&sse_data(&raw)).is_some()
                    && let Some(l) = st.lease.take()
                {
                    l.finish_fail(502, false, 0, st.now_ms);
                }
                return Some((Ok(Bytes::from(raw)), st));
            }
            match st.stream.next().await {
                Some(Ok(chunk)) => st.buf.push_str(&String::from_utf8_lossy(&chunk)),
                Some(Err(e)) => {
                    st.done = true;
                    if let Some(l) = st.lease.take() {
                        l.finish_fail(502, false, 0, st.now_ms);
                    }
                    let err = json!({ "error": { "message": e.without_url().to_string() } });
                    return Some((Ok(Bytes::from(format!("data: {err}\n\n"))), st));
                }
                None => {
                    st.done = true;
                    if let Some(l) = st.lease.take() {
                        l.finish_ok(st.now_ms);
                    }
                    return None;
                }
            }
        }
    });
    Ok(Body::from_stream(out_stream))
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
