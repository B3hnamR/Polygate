//! Native Rust HTTPS/ACME operational helpers extracted from `native_core_ui_routes.rs`:
//! - Temporary HTTP-01 challenge listener (`0.0.0.0:{httpPort}`) with RAII shutdown.
//! - Pure-Rust X.509 DER/PEM validity parser (`notBefore` / `notAfter` -> `issuedAt`, `expiresAt`, `daysLeft`).
//! - Public IPv4 RFC1918/loopback guard + public IP auto-detection.
//! - Apply/Disable/Status handlers with job progress & rollback on failed ACME issuance.
//! - Background daily auto-renewal helper (`daysLeft <= 30`).
#![allow(dead_code)]
use super::native_acme;
use super::native_https::{self, HttpsConfig};
use super::native_server::StandaloneState;
use axum::Router;
use axum::extract::Path as AxumPath;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use serde_json::{Value, json};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;

const DAY_MS: u64 = 86_400_000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Default, Clone)]
struct HttpsJobState {
    running: bool,
    started_at: u64,
    finished_at: u64,
    steps: Vec<Value>,
    error: String,
    url: String,
}

fn job_state() -> &'static Mutex<HttpsJobState> {
    static ST: OnceLock<Mutex<HttpsJobState>> = OnceLock::new();
    ST.get_or_init(|| Mutex::new(HttpsJobState::default()))
}

fn job_start() {
    if let Ok(mut j) = job_state().lock() {
        j.running = true;
        j.started_at = now_ms();
        j.finished_at = 0;
        j.steps.clear();
        j.error.clear();
        j.url.clear();
    }
}

pub(super) fn job_step(msg: &str, level: &str) {
    if let Ok(mut j) = job_state().lock() {
        j.steps.push(json!({ "t": now_ms(), "msg": msg, "level": level }));
        if j.steps.len() > 60 {
            j.steps.remove(0);
        }
    }
}

fn job_finish(err: &str, url: &str) {
    if let Ok(mut j) = job_state().lock() {
        j.running = false;
        j.finished_at = now_ms();
        j.error = err.to_owned();
        if !url.is_empty() {
            j.url = url.to_owned();
        }
    }
}

fn job_snapshot(default_url: &str) -> Value {
    let j = job_state().lock().map(|g| g.clone()).unwrap_or_default();
    json!({
        "running": j.running,
        "startedAt": j.started_at,
        "finishedAt": j.finished_at,
        "steps": j.steps,
        "error": j.error,
        "url": if j.url.is_empty() { default_url } else { &j.url },
    })
}

pub fn is_private_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (o[0] == 100 && (64..=127).contains(&o[1]))
        || o[0] >= 224
}

pub async fn detect_public_ip(client: &reqwest::Client) -> Option<String> {
    if let Ok(env_ip) = std::env::var("POLYGATE_PUBLIC_IP")
        && env_ip.trim().parse::<Ipv4Addr>().is_ok()
    {
        return Some(env_ip.trim().to_owned());
    }
    for url in [
        "https://1.1.1.1/cdn-cgi/trace",
        "https://api.ipify.org",
        "https://ifconfig.me/ip",
    ] {
        if let Ok(resp) = client
            .get(url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            && resp.status().is_success()
            && let Ok(text) = resp.text().await
        {
            let candidate = text
                .lines()
                .find_map(|l| l.strip_prefix("ip="))
                .unwrap_or(text.trim())
                .trim();
            if let Ok(ip) = candidate.parse::<Ipv4Addr>()
                && !is_private_ipv4(ip)
            {
                return Some(ip.to_string());
            }
        }
    }
    None
}

/// RAII guard for the temporary ACME HTTP-01 challenge listener on `0.0.0.0:{port}`.
pub struct Http01Guard {
    shutdown: Option<oneshot::Sender<()>>,
}

impl Drop for Http01Guard {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

pub async fn spawn_http01_listener(port: u16) -> Result<Http01Guard, String> {
    let app = Router::new().route(
        "/.well-known/acme-challenge/{token}",
        get(|AxumPath(token): AxumPath<String>| async move {
            match native_acme::lookup_http01_challenge(&token) {
                Some(key_auth) => (
                    StatusCode::OK,
                    [("content-type", "text/plain")],
                    key_auth,
                ),
                None => (
                    StatusCode::NOT_FOUND,
                    [("content-type", "text/plain")],
                    "Not found".to_owned(),
                ),
            }
        }),
    );
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("Could not listen on port {port} for ACME HTTP-01 ({e})"))?;
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await;
    });
    Ok(Http01Guard { shutdown: Some(tx) })
}

// --- Pure-Rust minimal X.509 DER validity parser (zero extra crates) ---

fn b64_decode_std(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in s.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn read_tlv(data: &[u8], pos: usize) -> Option<(u8, usize, usize)> {
    let tag = *data.get(pos)?;
    let len_b = *data.get(pos + 1)?;
    let (len, hdr) = if len_b < 0x80 {
        (usize::from(len_b), 2)
    } else {
        let n = usize::from(len_b & 0x7f);
        if n == 0 || n > 4 || pos + 2 + n > data.len() {
            return None;
        }
        let mut l = 0usize;
        for &b in &data[pos + 2..pos + 2 + n] {
            l = (l << 8) | usize::from(b);
        }
        (l, 2 + n)
    };
    let start = pos + hdr;
    let end = start.checked_add(len)?;
    if end > data.len() {
        return None;
    }
    Some((tag, start, end))
}

fn parse_asn1_time_ms(tag: u8, bytes: &[u8]) -> Option<u64> {
    let s = std::str::from_utf8(bytes).ok()?;
    let (year, rest): (i64, &str) = match tag {
        0x17 if s.len() >= 12 => {
            let yy: i64 = s[0..2].parse().ok()?;
            (if yy >= 50 { 1900 + yy } else { 2000 + yy }, &s[2..])
        }
        0x18 if s.len() >= 14 => (s[0..4].parse().ok()?, &s[4..]),
        _ => return None,
    };
    let month: u32 = rest.get(0..2)?.parse().ok()?;
    let day: u32 = rest.get(2..4)?.parse().ok()?;
    let hour: u64 = rest.get(4..6)?.parse().ok()?;
    let min: u64 = rest.get(6..8)?.parse().ok()?;
    let sec: u64 = rest.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Howard Hinnant civil-from-days inverse (UTC epoch days).
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    if days < 0 {
        return None;
    }
    let secs = (days as u64) * 86_400 + hour * 3600 + min * 60 + sec;
    Some(secs * 1000)
}

/// Extracts `(issued_at_ms, expires_at_ms)` from the first CERTIFICATE block in a PEM string.
pub fn parse_cert_validity(cert_pem: &str) -> Option<(u64, u64)> {
    let start_marker = "-----BEGIN CERTIFICATE-----";
    let end_marker = "-----END CERTIFICATE-----";
    let b64 = cert_pem
        .split_once(start_marker)?
        .1
        .split_once(end_marker)?
        .0;
    let der = b64_decode_std(b64)?;
    let (tag, cert_s, _) = read_tlv(&der, 0)?;
    if tag != 0x30 {
        return None;
    }
    let (tbs_tag, tbs_s, tbs_e) = read_tlv(&der, cert_s)?;
    if tbs_tag != 0x30 {
        return None;
    }
    let mut pos = tbs_s;
    // Optional [0] EXPLICIT version
    if let Some((0xa0, _, e)) = read_tlv(&der, pos) {
        pos = e;
    }
    // serialNumber, signature, issuer, validity
    for _ in 0..3 {
        let (_, _, e) = read_tlv(&der, pos)?;
        pos = e;
    }
    if pos >= tbs_e {
        return None;
    }
    let (val_tag, val_s, val_e) = read_tlv(&der, pos)?;
    if val_tag != 0x30 {
        return None;
    }
    let (nb_tag, nb_s, nb_e) = read_tlv(&der, val_s)?;
    let not_before = parse_asn1_time_ms(nb_tag, &der[nb_s..nb_e])?;
    if nb_e >= val_e {
        return None;
    }
    let (na_tag, na_s, na_e) = read_tlv(&der, nb_e)?;
    let not_after = parse_asn1_time_ms(na_tag, &der[na_s..na_e])?;
    Some((not_before, not_after))
}

fn default_http_url(state: &StandaloneState, raw: &Value, host: &str) -> String {
    let raw_http = raw.get("httpUrl").and_then(Value::as_str).unwrap_or("");
    if !raw_http.is_empty() {
        return raw_http.to_owned();
    }
    let http_port = raw.get("httpPort").and_then(Value::as_u64).unwrap_or(80);
    if !host.is_empty() {
        return if http_port == 80 {
            format!("http://{host}")
        } else {
            format!("http://{host}:{http_port}")
        };
    }
    let plain_port = state
        .backend
        .address
        .rsplit(':')
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(4317);
    format!("http://127.0.0.1:{plain_port}")
}

pub fn handle_status(state: &StandaloneState) -> Response {
    status_at(state, &super::dashboard_path::configured())
}

pub(super) fn status_at(state: &StandaloneState, prefix: &str) -> Response {
    let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let raw = s.get("https").cloned().unwrap_or(json!({}));
    let mode = raw.get("mode").and_then(Value::as_str).unwrap_or("off");
    let cert_pem = raw.get("certPem").and_then(Value::as_str).unwrap_or("");
    let key_pem = raw.get("keyPem").and_then(Value::as_str).unwrap_or("");
    let store_id = match mode {
        "manual" | "custom" => "manual",
        "ip" => "ip",
        _ => "acme",
    };
    let (disk_cert, disk_key) = native_acme::read_pem_pair(&state.backend.state_dir, store_id);
    let eff_cert = if !cert_pem.is_empty() {
        cert_pem
    } else {
        disk_cert.as_deref().unwrap_or("")
    };
    let has_cert = !eff_cert.is_empty();
    let has_key = !key_pem.is_empty() || disk_key.is_some();
    let (parsed_nb, parsed_na) = parse_cert_validity(eff_cert).unwrap_or((0, 0));
    let issued_at = raw
        .get("issuedAt")
        .and_then(Value::as_u64)
        .filter(|&v| v > 0)
        .unwrap_or(parsed_nb);
    let expires_at = raw
        .get("expiresAt")
        .and_then(Value::as_u64)
        .filter(|&v| v > 0)
        .unwrap_or(parsed_na);
    let now = now_ms();
    let days_left = if expires_at > now {
        (expires_at - now) / DAY_MS
    } else {
        0
    };
    let domain = raw.get("domain").and_then(Value::as_str).unwrap_or("");
    let ip = raw.get("ip").and_then(Value::as_str).unwrap_or("");
    let port = raw.get("port").and_then(Value::as_u64).unwrap_or(443);
    let http_port = raw.get("httpPort").and_then(Value::as_u64).unwrap_or(80);
    let redirect = raw.get("redirect").and_then(Value::as_bool).unwrap_or(true);
    let staging = raw.get("staging").and_then(Value::as_bool).unwrap_or(false);
    let host = if !domain.is_empty() { domain } else { ip };
    let url = if mode != "off" && !host.is_empty() {
        if port == 443 {
            format!("https://{host}")
        } else {
            format!("https://{host}:{port}")
        }
    } else {
        String::new()
    };
    let url = super::dashboard_path::address(url, prefix);
    let http_url = super::dashboard_path::address(default_http_url(state, &raw, host), prefix);
    let (rt_active, rt_addr, rt_err) = super::native_tls_server::runtime_status();
    let last_error = if !rt_err.is_empty() {
        rt_err
    } else {
        raw.get("lastError")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    super::direct::json_response(
        StatusCode::OK,
        json!({
            "mode": mode,
            "active": rt_active && rt_addr.is_some(),
            "boundAddr": rt_addr.unwrap_or_default(),
            "challengeServer": super::native_tls_server::http_listener_active(),
            "domain": domain,
            "ip": ip,
            "email": raw.get("email").and_then(Value::as_str).unwrap_or(""),
            "port": port,
            "httpPort": http_port,
            "redirect": redirect,
            "staging": staging,
            "hsts": raw.get("hsts").and_then(Value::as_bool).unwrap_or(false),
            "certSet": has_cert,
            "keySet": has_key,
            "certPem": if has_cert { "••••••••" } else { "" },
            "keyPem": if has_key { "••••••••" } else { "" },
            "issuedAt": issued_at,
            "expiresAt": expires_at,
            "daysLeft": days_left,
            "issuer": raw.get("issuer").and_then(Value::as_str).unwrap_or(""),
            "lastError": last_error,
            "publicIp": raw.get("publicIp").and_then(Value::as_str).unwrap_or(""),
            "url": url,
            "httpUrl": http_url,
            "job": job_snapshot(&url),
        }),
    )
}

pub async fn handle_apply(state: &StandaloneState, val: Value) -> Response {
    let state_dir = state.backend.state_dir.clone();
    let prev_https = crate::storage::load_settings(&state_dir)
        .and_then(|s| s.get("https").cloned());
    let mut pem_to_write: Option<(String, String)> = None;
    let mut applied_mode = String::from("off");
    let mut detected_ip: Option<String> = None;

    if val.get("mode").and_then(Value::as_str) == Some("ip")
        && val
            .get("ip")
            .and_then(Value::as_str)
            .map(str::trim)
            .is_none_or(str::is_empty)
    {
        detected_ip = detect_public_ip(&state.backend.client).await;
    }

    let res = crate::storage::update_settings(&state_dir, |settings| {
        let root = settings.as_object_mut().ok_or("corrupt_settings")?;
        let slot = root.entry("https").or_insert_with(|| json!({}));
        if let (Some(dst), Some(src)) = (slot.as_object_mut(), val.as_object()) {
            for (k, v) in src {
                if matches!(k.as_str(), "keyPem" | "certPem")
                    && v.as_str() == Some("••••••••")
                {
                    continue;
                }
                dst.insert(k.clone(), v.clone());
            }
            if let Some(ref ip) = detected_ip {
                dst.insert("ip".into(), json!(ip));
                dst.insert("publicIp".into(), json!(ip));
            }
        } else {
            *slot = val;
        }
        let mode = slot.get("mode").and_then(Value::as_str).unwrap_or("off");
        applied_mode = mode.to_owned();
        if mode == "ip" {
            let ip_val = slot.get("ip").and_then(Value::as_str).unwrap_or("").trim();
            let parsed: Ipv4Addr = ip_val.parse().map_err(|_| "invalid_ip")?;
            if is_private_ipv4(parsed) {
                return Err("That is not a public IPv4 address, so a certificate cannot be issued for it.");
            }
        } else if matches!(mode, "manual" | "custom" | "acme" | "domain") {
            let mut check = slot.clone();
            if let Some(co) = check.as_object_mut() {
                co.entry("hsts").or_insert(json!(false));
                if mode == "custom" {
                    co.insert("mode".into(), json!("manual"));
                } else if mode == "domain" {
                    co.insert("mode".into(), json!("acme"));
                }
            }
            if let Ok(cfg) = serde_json::from_value::<HttpsConfig>(check) {
                native_https::validate_https_config(&cfg)?;
            }
        }
        if matches!(mode, "manual" | "custom")
            && let (Some(cert), Some(key)) = (
                slot.get("certPem").and_then(Value::as_str),
                slot.get("keyPem").and_then(Value::as_str),
            )
            && !cert.is_empty()
            && !key.is_empty()
        {
            pem_to_write = Some((cert.to_owned(), key.to_owned()));
        }
        Ok::<_, &'static str>(())
    });

    match res {
        Ok(Ok(())) => {
            job_start();
            if let Some((cert, key)) = pem_to_write {
                if let Err(e) = native_acme::write_pem_pair(&state_dir, "manual", &cert, &key) {
                    rollback_https(&state_dir, prev_https);
                    job_finish(e, "");
                    return super::direct::json_response(
                        StatusCode::BAD_REQUEST,
                        json!({ "ok": false, "error": e }),
                    );
                }
                if let Some((nb, na)) = parse_cert_validity(&cert) {
                    let _ = crate::storage::update_settings(&state_dir, |s| {
                        if let Some(h) = s.get_mut("https").and_then(Value::as_object_mut) {
                            h.insert("issuedAt".into(), json!(nb));
                            h.insert("expiresAt".into(), json!(na));
                        }
                        Ok::<_, ()>(())
                    });
                }
            }
            if matches!(applied_mode.as_str(), "domain" | "ip" | "acme") {
                job_step("Requesting certificate from ACME authority…", "info");
                let (code, acme_body) =
                    native_acme::renew_from_settings(&state.backend.client, &state_dir).await;
                if code >= 400 || acme_body.get("ok").and_then(Value::as_bool) != Some(true) {
                    let msg = acme_body
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("ACME issuance failed");
                    rollback_https(&state_dir, prev_https);
                    job_finish(msg, "");
                    let status = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY);
                    return super::direct::json_response(status, acme_body);
                }
                job_step("Certificate issued and saved.", "ok");
            }
            if let Err(e) = super::native_tls_server::reload_registered(&state_dir).await
                && applied_mode != "off"
            {
                job_finish(&e, "");
                return super::direct::json_response(
                    StatusCode::BAD_REQUEST,
                    json!({ "ok": false, "error": e }),
                );
            }
            job_finish("", "");
            super::direct::json_response(StatusCode::OK, json!({ "ok": true }))
        }
        Ok(Err(e)) => super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": e }),
        ),
        Err(_) => super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "save_failed" }),
        ),
    }
}

fn rollback_https(state_dir: &Path, prev: Option<Value>) {
    let _ = crate::storage::update_settings(state_dir, |s| {
        if let Some(root) = s.as_object_mut() {
            match prev {
                Some(p) => {
                    root.insert("https".into(), p);
                }
                None => {
                    root.remove("https");
                }
            }
        }
        Ok::<_, ()>(())
    });
}

pub fn handle_disable(state: &StandaloneState) -> Response {
    super::native_tls_server::stop();
    let res = crate::storage::update_settings(&state.backend.state_dir, |settings| {
        let root = settings.as_object_mut().ok_or("corrupt_settings")?;
        let slot = root.entry("https").or_insert_with(|| json!({}));
        super::native_zai_batch::merge_json(slot, json!({ "mode": "off", "active": false }));
        Ok::<_, &'static str>(())
    });
    let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
    let raw = s.get("https").cloned().unwrap_or(json!({}));
    let http_url = super::dashboard_path::address(default_http_url(state, &raw, ""), &super::dashboard_path::configured());
    match res {
        Ok(Ok(())) => super::direct::json_response(
            StatusCode::OK,
            json!({ "ok": true, "httpUrl": http_url }),
        ),
        Ok(Err(e)) => super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": e })),
        Err(_) => {
            super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": "save_failed" }))
        }
    }
}

/// Spawns a daily background renewal task that renews ACME/IP certs with `<= 30` days left.
pub fn spawn_auto_renew_task(client: reqwest::Client, state_dir: PathBuf) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(86_400)).await;
            let s = crate::storage::load_settings(&state_dir).unwrap_or(json!({}));
            let mode = s.pointer("/https/mode").and_then(Value::as_str).unwrap_or("off");
            if !matches!(mode, "acme" | "domain" | "ip") {
                continue;
            }
            let expires_at = s
                .pointer("/https/expiresAt")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let now = now_ms();
            let days_left = expires_at.saturating_sub(now) / DAY_MS;
            if expires_at == 0 || days_left <= 30 {
                let _ = native_acme::renew_from_settings(&client, &state_dir).await;
                let _ = super::native_tls_server::reload_registered(&state_dir).await;
            }
        }
    });
}
