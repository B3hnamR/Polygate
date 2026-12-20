//! Pure OpenCode Free bridge policy: TLS ClientHello parser & baseline checker,
//! reasoning token budgeting, and HTTP/HTTPS proxy URL validation/display.
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::OnceLock;
use url::Url;

const MIN_ANSWER_TOKENS: u64 = 1024;
const THINKING_BUDGET: u64 = 4096;
const MAX_OUTPUT_TOKENS: u64 = 131_072;
const MIN_PLAIN_TOKENS: u64 = 512;

const BASELINE_JSON: &str = include_str!("../../../../vendor/bridge/transport-baseline.json");

struct Baseline {
    ciphers: Vec<String>,
    extensions: Vec<String>,
}

fn baseline() -> &'static Baseline {
    static BASE: OnceLock<Baseline> = OnceLock::new();
    BASE.get_or_init(|| {
        let v: Value = serde_json::from_str(BASELINE_JSON)
            .expect("transport-baseline.json must be valid JSON");
        let list = |key: &str| {
            v.get(key)
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        Baseline {
            ciphers: list("ciphers"),
            extensions: list("extensions"),
        }
    })
}

fn decode_hex(raw: &str) -> Option<Vec<u8>> {
    let clean = raw.trim();
    if !clean.len().is_multiple_of(2) {
        return None;
    }
    let bytes = clean.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn read_u16_be(buf: &[u8], offset: usize) -> Option<u16> {
    let bytes = buf.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn parse_client_hello(buf: &[u8]) -> Result<(String, Vec<String>, Vec<String>), &'static str> {
    if buf.len() < 43 || buf[0] != 0x16 {
        return Err("not a TLS handshake record");
    }
    let mut o: usize = 5;
    if buf.get(o).copied() != Some(0x01) {
        return Err("not a ClientHello");
    }
    o += 4;
    let legacy_version = read_u16_be(buf, o).ok_or("truncated ClientHello")?;
    o += 2 + 32;
    let sid_len = *buf.get(o).ok_or("truncated ClientHello")? as usize;
    o += 1 + sid_len;
    let cs_len = read_u16_be(buf, o).ok_or("truncated ClientHello")? as usize;
    o += 2;
    if !cs_len.is_multiple_of(2) || o + cs_len >= buf.len() {
        return Err("truncated ClientHello");
    }
    let mut ciphers = Vec::with_capacity(cs_len / 2);
    for i in (0..cs_len).step_by(2) {
        let suite = read_u16_be(buf, o + i).ok_or("truncated ClientHello")?;
        ciphers.push(format!("{suite:04x}"));
    }
    o += cs_len;
    let comp_len = *buf.get(o).ok_or("truncated ClientHello")? as usize;
    o += 1 + comp_len;
    let ext_len = read_u16_be(buf, o).ok_or("truncated ClientHello")? as usize;
    o += 2;
    if o + ext_len > buf.len() {
        return Err("truncated ClientHello");
    }
    let end = o + ext_len;
    let mut extensions = Vec::new();
    while o < end {
        if o + 4 > end {
            return Err("truncated ClientHello");
        }
        let ext_type = read_u16_be(buf, o).ok_or("truncated ClientHello")?;
        let len = read_u16_be(buf, o + 2).ok_or("truncated ClientHello")? as usize;
        if o + 4 + len > end {
            return Err("truncated ClientHello");
        }
        extensions.push(format!("{ext_type:04x}"));
        o += 4 + len;
    }
    Ok((format!("0x{legacy_version:x}"), ciphers, extensions))
}

fn parse_requested_tokens(requested: &Value) -> u64 {
    let raw = match requested {
        Value::Null | Value::Bool(_) => return MAX_OUTPUT_TOKENS,
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return MAX_OUTPUT_TOKENS;
            }
            match trimmed.parse::<f64>() {
                Ok(n) => n,
                Err(_) => return MAX_OUTPUT_TOKENS,
            }
        }
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        _ => return MAX_OUTPUT_TOKENS,
    };
    if !raw.is_finite() || raw < 0.0 {
        return MAX_OUTPUT_TOKENS;
    }
    raw.floor() as u64
}

fn effective_max_tokens(
    requested: &Value,
    is_reasoning: bool,
    reasoning_effort: Option<&str>,
    model_max_output: Option<u64>,
) -> u64 {
    let wanted = parse_requested_tokens(requested);
    let wants_reasoning =
        is_reasoning || reasoning_effort.is_some_and(|e| !e.is_empty() && e != "none");
    let effective = if wants_reasoning {
        wanted
            .max(MIN_ANSWER_TOKENS)
            .saturating_add(THINKING_BUDGET)
    } else {
        wanted.max(MIN_PLAIN_TOKENS)
    };
    let ceiling = model_max_output
        .filter(|&m| m > 0)
        .map_or(MAX_OUTPUT_TOKENS, |m| m.min(MAX_OUTPUT_TOKENS));
    effective.min(ceiling)
}

fn parse_proxy_url(raw: &str) -> Value {
    let value = raw.trim();
    if value.is_empty() {
        return json!({ "ok": true, "url": "" });
    }
    let Ok(u) = Url::parse(value) else {
        return json!({
            "ok": false,
            "error": "URL proxy tidak valid. Contoh: http://user:pass@host:8080",
        });
    };
    if !matches!(u.scheme(), "http" | "https") {
        return json!({
            "ok": false,
            "error": format!(
                "Skema {}: tidak didukung. Bun fetch hanya mendukung proxy http:// dan https:// (tunnel CONNECT). SOCKS5 ditolak runtime, jadi tidak bisa dipakai di sini.",
                u.scheme()
            ),
        });
    }
    let Some(host) = u.host_str().filter(|h| !h.is_empty()) else {
        return json!({ "ok": false, "error": "Host proxy kosong." });
    };
    if u.path() != "/" || u.query().is_some() || u.fragment().is_some() {
        return json!({
            "ok": false,
            "error": "URL proxy hanya boleh berisi skema, kredensial, host, dan port.",
        });
    }
    let user = u.username();
    let pass = u.password().unwrap_or("");
    let auth = if !user.is_empty() || !pass.is_empty() {
        if pass.is_empty() {
            format!("{user}@")
        } else {
            format!("{user}:{pass}@")
        }
    } else {
        String::new()
    };
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    json!({
        "ok": true,
        "url": format!("{}://{auth}{host}{port}", u.scheme()),
    })
}

fn display_proxy_host(raw: &str) -> Value {
    if raw.is_empty() {
        return Value::Null;
    }
    let Ok(u) = Url::parse(raw) else {
        return json!("configured");
    };
    let Some(host) = u.host_str() else {
        return json!("configured");
    };
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    json!(format!("{host}{port}"))
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    ParseClientHello {
        hex: String,
    },
    CheckBaseline {
        hex: String,
    },
    EffectiveMaxTokens {
        requested: Value,
        is_reasoning: bool,
        reasoning_effort: Option<String>,
        model_max_output: Option<u64>,
    },
    ParseProxyUrl {
        raw: String,
    },
    DisplayProxyHost {
        url: String,
    },
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::ParseClientHello { hex } => {
            let Some(bytes) = decode_hex(&hex) else {
                return serde_json::to_vec(&json!({ "ok": false, "error": "invalid hex" })).ok();
            };
            match parse_client_hello(&bytes) {
                Ok((legacy_version, ciphers, extensions)) => json!({
                    "ok": true,
                    "legacyVersion": legacy_version,
                    "ciphers": ciphers,
                    "extensions": extensions,
                }),
                Err(err) => json!({ "ok": false, "error": err }),
            }
        }
        Request::CheckBaseline { hex } => {
            let Some(bytes) = decode_hex(&hex) else {
                return serde_json::to_vec(&json!({ "ok": false, "error": "invalid hex" })).ok();
            };
            match parse_client_hello(&bytes) {
                Ok((_, ciphers, extensions)) => {
                    let base = baseline();
                    let matches_ciphers = ciphers == base.ciphers;
                    let matches_extensions = extensions == base.extensions;
                    json!({
                        "ok": true,
                        "matches": matches_ciphers && matches_extensions,
                        "matches_ciphers": matches_ciphers,
                        "matches_extensions": matches_extensions,
                    })
                }
                Err(err) => json!({ "ok": false, "error": err }),
            }
        }
        Request::EffectiveMaxTokens {
            requested,
            is_reasoning,
            reasoning_effort,
            model_max_output,
        } => json!({
            "tokens": effective_max_tokens(
                &requested,
                is_reasoning,
                reasoning_effort.as_deref(),
                model_max_output,
            )
        }),
        Request::ParseProxyUrl { raw } => parse_proxy_url(&raw),
        Request::DisplayProxyHost { url } => json!({ "host": display_proxy_host(&url) }),
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_opencode_bridge_policy_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_client_hello(ciphers: &[u16], exts: &[u16]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&0x0303u16.to_be_bytes());
        body.extend_from_slice(&[0u8; 32]);
        body.push(0); // session id len
        body.extend_from_slice(&((ciphers.len() * 2) as u16).to_be_bytes());
        for c in ciphers {
            body.extend_from_slice(&c.to_be_bytes());
        }
        body.extend_from_slice(&[1, 0]); // compression methods
        let mut ext_bytes = Vec::new();
        for e in exts {
            ext_bytes.extend_from_slice(&e.to_be_bytes());
            ext_bytes.extend_from_slice(&0u16.to_be_bytes());
        }
        body.extend_from_slice(&(ext_bytes.len() as u16).to_be_bytes());
        body.extend_from_slice(&ext_bytes);

        let mut hs = Vec::new();
        hs.push(0x01); // ClientHello
        let len = body.len();
        hs.extend_from_slice(&[(len >> 16) as u8, (len >> 8) as u8, len as u8]);
        hs.extend_from_slice(&body);

        let mut rec = Vec::new();
        rec.push(0x16); // Handshake
        rec.extend_from_slice(&0x0301u16.to_be_bytes());
        rec.extend_from_slice(&(hs.len() as u16).to_be_bytes());
        rec.extend_from_slice(&hs);
        rec
    }

    #[test]
    fn parses_client_hello_checks_baseline_budgets_and_proxies() {
        let base = baseline();
        let ciphers: Vec<u16> = base
            .ciphers
            .iter()
            .map(|c| u16::from_str_radix(c, 16).unwrap())
            .collect();
        let exts: Vec<u16> = base
            .extensions
            .iter()
            .map(|e| u16::from_str_radix(e, 16).unwrap())
            .collect();
        assert_eq!(ciphers.len(), 17);
        assert_eq!(exts.len(), 12);

        let hello = synthetic_client_hello(&ciphers, &exts);
        let (ver, got_c, got_e) = parse_client_hello(&hello).unwrap();
        assert_eq!(ver, "0x303");
        assert_eq!(got_c, base.ciphers);
        assert_eq!(got_e, base.extensions);

        assert_eq!(
            effective_max_tokens(&json!(100), true, None, Some(16384)),
            5120
        );
        assert_eq!(
            effective_max_tokens(&json!(100), false, None, Some(16384)),
            512
        );
        assert_eq!(
            effective_max_tokens(&json!(100), false, Some("high"), Some(4000)),
            4000
        );
        assert_eq!(
            effective_max_tokens(&json!(null), false, None, None),
            131_072
        );

        assert_eq!(parse_proxy_url(""), json!({ "ok": true, "url": "" }));
        assert_eq!(
            parse_proxy_url("http://u:p@127.0.0.1:8080"),
            json!({ "ok": true, "url": "http://u:p@127.0.0.1:8080" })
        );
        assert_eq!(parse_proxy_url("socks5://127.0.0.1:1080")["ok"], false);
        assert_eq!(
            display_proxy_host("http://u:p@127.0.0.1:8080"),
            json!("127.0.0.1:8080")
        );
        assert_eq!(display_proxy_host(""), Value::Null);
    }
}
