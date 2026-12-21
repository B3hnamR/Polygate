//! Pure-Rust one-click relay deployer & updater for Vercel, Netlify, Cloudflare Workers,
//! and Deno Deploy. Embeds the bundled templates from `relays/`, generates access tokens
//! via `ring::rand::SystemRandom`, never writes platform API tokens to settings or logs,
//! and routes all outbound HTTP through `relay_deploy_http::send`.
#![allow(dead_code)]
use super::compatible_exit::Exit;
use super::relay_deploy_http::{self, Transport};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;

const PLATFORMS: &[&str] = &["vercel", "netlify", "cloudflare", "deno"];

#[derive(Clone, Debug)]
pub struct Endpoints {
    pub vercel: String,
    pub netlify: String,
    pub cloudflare: String,
    pub deno: String,
    pub poll_ms: u64,
    pub verify_ms: u64,
    pub verify_attempts: usize,
    pub worker_streak: usize,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            vercel: "https://api.vercel.com".into(),
            netlify: "https://api.netlify.com/api/v1".into(),
            cloudflare: "https://api.cloudflare.com/client/v4".into(),
            deno: "https://api.deno.com/v2".into(),
            poll_ms: 2_000,
            verify_ms: 2_500,
            verify_attempts: 8,
            worker_streak: 4,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployUpdate {
    pub access: String,
    pub site_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DeployInput {
    pub platform: String,
    pub token: String,
    pub name: Option<String>,
    pub region: Option<String>,
    pub team_id: Option<String>,
    pub runtime: Option<String>,
    pub account_id: Option<String>,
    pub update: Option<DeployUpdate>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployResult {
    pub platform: String,
    pub name: String,
    pub url: String,
    pub access_token: String,
    pub buffered: bool,
    pub runtime: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub only: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub reachable: bool,
    pub status: u16,
    pub detail: String,
}

pub(super) fn rand_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut buf = [0u8; N];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| "Cannot generate random bytes".to_owned())?;
    Ok(buf)
}

pub(super) fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn base64url(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((bytes.len() * 4).div_ceil(3));
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        out.push(T[b0 >> 2] as char);
        out.push(T[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
        if chunk.len() > 1 {
            out.push(T[((b1 & 0x0f) << 2) | (b2 >> 6)] as char);
        }
        if chunk.len() > 2 {
            out.push(T[b2 & 0x3f] as char);
        }
    }
    out
}

fn base64_std(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        out.push(T[b0 >> 2] as char);
        out.push(T[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
        out.push(if chunk.len() > 1 {
            T[((b1 & 0x0f) << 2) | (b2 >> 6)] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[b2 & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

pub(super) fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

pub(super) fn is_valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b) if b.is_ascii_lowercase() || b.is_ascii_digit())
        && name.len() <= 63
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub(super) fn slug(raw: Option<&str>, fallback: &str) -> String {
    let cleaned: String = raw
        .unwrap_or("")
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let collapsed: String = cleaned
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .chars()
        .take(40)
        .collect();
    if !collapsed.is_empty() {
        collapsed
    } else {
        let suf = rand_bytes::<2>().map_or_else(|_| "0000".into(), |b| hex_lower(&b));
        format!("{fallback}-{suf}")
    }
}

pub(super) fn named(input: &DeployInput, fallback: &str) -> Result<String, (u16, String)> {
    if input.update.is_none() {
        return Ok(slug(input.name.as_deref(), fallback));
    }
    let name = input.name.as_deref().unwrap_or("");
    if !is_valid_name(name) {
        return Err((
            400,
            "This relay has no usable platform name, so it cannot be updated. Deploy a new one instead.".into(),
        ));
    }
    Ok(name.to_owned())
}

pub(super) fn redact(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_owned();
    for s in secrets {
        if !s.is_empty() {
            out = out.replace(s, "***");
        }
    }
    out.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(300)
        .collect()
}

pub(super) fn extract_reason(data: Option<&Value>, text: &str, secrets: &[&str]) -> String {
    let found = data
        .and_then(|d| {
            d.pointer("/errors/0/message")
                .or_else(|| d.pointer("/error/message"))
                .or_else(|| d.get("error").filter(|v| v.is_string()))
                .or_else(|| d.get("message"))
                .or_else(|| d.pointer("/errors/0").filter(|v| v.is_string()))
                .and_then(Value::as_str)
        })
        .unwrap_or(text);
    redact(found, secrets)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Builds a store-only ZIP archive for a single Netlify relay function file.
pub fn store_zip(files: &[(&str, &str)]) -> Vec<u8> {
    let mut parts = Vec::new();
    let mut central = Vec::new();
    let mut offset = 0u32;
    for (name, content) in files {
        let nb = name.as_bytes();
        let db = content.as_bytes();
        let crc = crc32(db);
        parts.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        parts.extend_from_slice(&20u16.to_le_bytes());
        parts.extend_from_slice(&0x0800u16.to_le_bytes());
        parts.extend_from_slice(&0u16.to_le_bytes());
        parts.extend_from_slice(&0u16.to_le_bytes());
        parts.extend_from_slice(&0x21u16.to_le_bytes());
        parts.extend_from_slice(&crc.to_le_bytes());
        parts.extend_from_slice(&(db.len() as u32).to_le_bytes());
        parts.extend_from_slice(&(db.len() as u32).to_le_bytes());
        parts.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        parts.extend_from_slice(&0u16.to_le_bytes());
        parts.extend_from_slice(nb);
        parts.extend_from_slice(db);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x21u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(db.len() as u32).to_le_bytes());
        central.extend_from_slice(&(db.len() as u32).to_le_bytes());
        central.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(nb);
        offset += 30 + nb.len() as u32 + db.len() as u32;
    }
    let dir_len = central.len() as u32;
    let count = files.len() as u16;
    let mut out = parts;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&dir_len.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn send_platform(
    client: &reqwest::Client,
    exit: Exit,
    url: &str,
    method: &str,
    headers: BTreeMap<String, String>,
    body: Option<Value>,
    body_bytes: Option<&[u8]>,
    multipart: Option<Value>,
) -> Result<(u16, String, Option<Value>), (u16, String)> {
    let mut payload = json!({
        "operation": "platformApi",
        "method": method,
        "headers": headers,
    });
    if let Some(m) = multipart {
        payload["multipart"] = m;
    } else if let Some(b) = body_bytes {
        payload["bodyBase64"] = json!(base64_std(b));
    } else if let Some(v) = body {
        payload["body"] = json!(v.to_string());
    }
    let transport: Transport = serde_json::from_value(payload)
        .map_err(|e| (400, format!("Invalid relay request: {e}")))?;
    let resp = relay_deploy_http::send(client, exit, url.to_owned(), transport)
        .await
        .map_err(|st| {
            (
                st.as_u16(),
                format!("Relay transport failed (HTTP {})", st.as_u16()),
            )
        })?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    let data = serde_json::from_str::<Value>(&text).ok();
    Ok((status, text, data))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn api_json(
    client: &reqwest::Client,
    exit: Exit,
    label: &str,
    url: &str,
    method: &str,
    token: &str,
    body: Option<Value>,
    ok_statuses: &[u16],
    secrets: &[&str],
) -> Result<Value, (u16, String)> {
    let mut headers = BTreeMap::new();
    headers.insert("authorization".into(), format!("Bearer {token}"));
    if body.is_some() {
        headers.insert("content-type".into(), "application/json".into());
    }
    let (status, text, data) =
        send_platform(client, exit, url, method, headers, body, None, None).await?;
    if !(200..300).contains(&status) && !ok_statuses.contains(&status) {
        let hint = if matches!(status, 401 | 403) {
            ", check the token and its permissions"
        } else {
            ""
        };
        let http_out = if matches!(status, 401 | 403) {
            400
        } else {
            502
        };
        return Err((
            http_out,
            format!(
                "{label} refused the request (HTTP {status}{hint}): {}",
                extract_reason(data.as_ref(), &text, secrets)
            ),
        ));
    }
    Ok(data.unwrap_or_else(|| json!({})))
}

async fn verify(
    client: &reqwest::Client,
    exit: Exit,
    ep: &Endpoints,
    platform: &str,
    url: &str,
    token: &str,
) -> (bool, u16) {
    let worker = matches!(platform, "cloudflare" | "deno");
    let mut status = 0u16;
    let mut streak = 0usize;
    let attempts = if worker {
        ep.worker_streak.max(1) + 4
    } else {
        ep.verify_attempts.max(1)
    };
    for i in 0..attempts {
        let headers = if worker {
            json!({ "x-relay-key": token, "x-relay-control": "ping" })
        } else {
            json!({
                "x-relay-key": token,
                "x-relay-target": "https://opencode.ai",
                "x-relay-path": "/inference/v1/models",
            })
        };
        let payload = json!({
            "operation": "relayVerify",
            "method": "GET",
            "headers": headers,
        });
        if let Ok(t) = serde_json::from_value::<Transport>(payload)
            && let Ok(resp) = relay_deploy_http::send(client, exit.clone(), url.to_owned(), t).await
        {
            status = resp.status().as_u16();
            let is_json = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|s| s.contains("json"));
            if !worker && (200..300).contains(&status) {
                return (true, status);
            }
            if worker && (200..300).contains(&status) && is_json {
                streak += 1;
                if streak >= ep.worker_streak {
                    return (true, status);
                }
            } else {
                streak = 0;
            }
        } else {
            streak = 0;
        }
        if i + 1 < attempts && ep.verify_ms > 0 {
            tokio::time::sleep(Duration::from_millis(ep.verify_ms)).await;
        }
    }
    (false, status)
}

pub async fn deploy_relay(
    client: &reqwest::Client,
    exit: Exit,
    ep: &Endpoints,
    input: DeployInput,
) -> Result<DeployResult, (u16, String)> {
    if !PLATFORMS.contains(&input.platform.as_str()) {
        return Err((
            400,
            "Choose Vercel, Netlify, Cloudflare or Deno Deploy".into(),
        ));
    }
    if input.token.trim().len() < 8 {
        return Err((400, "Enter the platform API token".into()));
    }
    let access = match &input.update {
        Some(u) if !u.access.is_empty() => u.access.clone(),
        _ => base64url(&rand_bytes::<24>().map_err(|e| (500, e))?),
    };
    let (name, url, buffered, runtime, region, site_id, account) = match input.platform.as_str() {
        "vercel" => {
            super::native_relay_platforms::deploy_vercel(client, exit.clone(), ep, &input, &access)
                .await?
        }
        "netlify" => {
            super::native_relay_platforms::deploy_netlify(client, exit.clone(), ep, &input, &access)
                .await?
        }
        "cloudflare" => {
            super::native_relay_platforms::deploy_cloudflare(
                client,
                exit.clone(),
                ep,
                &input,
                &access,
            )
            .await?
        }
        _ => {
            super::native_relay_platforms::deploy_deno(client, exit.clone(), ep, &input, &access)
                .await?
        }
    };
    let (reachable, status) = verify(client, exit, ep, &input.platform, &url, &access).await;
    let only = matches!(input.platform.as_str(), "cloudflare" | "deno").then(|| "kilo".to_owned());
    let detail = if reachable {
        if input.platform == "deno" {
            "The Deno Deploy relay answered its status check through its access token.".into()
        } else if input.platform == "cloudflare" {
            "The Worker answered its status check through its access token.".into()
        } else {
            "The relay answered a catalog request through its access token.".into()
        }
    } else {
        format!(
            "The relay was deployed but did not answer yet (HTTP {}). Give it a minute and use Test.",
            if status == 0 {
                "no answer".into()
            } else {
                status.to_string()
            }
        )
    };
    Ok(DeployResult {
        platform: input.platform,
        name,
        url,
        access_token: access,
        buffered,
        runtime,
        region,
        only,
        site_id,
        account,
        reachable,
        status,
        detail,
    })
}

/// Inspects a Vercel account's teams, billing plan, published limits, and project count.
pub async fn inspect_vercel(
    client: &reqwest::Client,
    exit: Exit,
    ep: &Endpoints,
    raw_token: &str,
    team_id: Option<&str>,
) -> Result<Value, (u16, String)> {
    let token = raw_token.trim();
    if token.len() < 8 {
        return Err((400, "Enter the platform API token".into()));
    }
    let secrets = [token];
    let teams_doc = api_json(
        client,
        exit.clone(),
        "Vercel",
        &format!("{}/v2/teams", ep.vercel),
        "GET",
        token,
        None,
        &[],
        &secrets,
    )
    .await?;
    let teams = teams_doc
        .get("teams")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let team = match team_id.filter(|s| !s.is_empty()) {
        Some(tid) => teams.iter().find(|t| {
            t.get("id").and_then(Value::as_str) == Some(tid)
                || t.get("slug").and_then(Value::as_str) == Some(tid)
        }),
        None => teams.first(),
    };
    let plan = team
        .and_then(|t| t.pointer("/billing/plan"))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_ascii_lowercase();
    let scope = team
        .and_then(|t| t.get("id"))
        .and_then(Value::as_str)
        .map(|id| format!("&teamId={}", pct_encode(id)))
        .unwrap_or_default();
    let list_doc = api_json(
        client,
        exit,
        "Vercel",
        &format!("{}/v9/projects?limit=100{scope}", ep.vercel),
        "GET",
        token,
        None,
        &[],
        &secrets,
    )
    .await?;
    let projects = list_doc
        .get("projects")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let projects_more = list_doc
        .pointer("/pagination/next")
        .is_some_and(|v| !v.is_null());
    let limits = match plan.as_str() {
        "hobby" => json!({ "regionsPerProject": 1, "deploymentsPerDay": 100, "projects": 200 }),
        "pro" => json!({ "regionsPerProject": 5, "deploymentsPerDay": 6000, "projects": null }),
        "enterprise" => {
            json!({ "regionsPerProject": 99, "deploymentsPerDay": 24000, "projects": null })
        }
        _ => Value::Null,
    };
    let mut out = json!({
        "plan": plan,
        "team": team.and_then(|t| t.get("slug")).and_then(Value::as_str).unwrap_or(""),
        "teams": teams.len(),
        "projects": projects,
        "projectsMore": projects_more,
    });
    if !limits.is_null() {
        out["limits"] = limits;
    }
    Ok(out)
}

/// Removes a deployed relay project, site, Worker, or Deno app from its platform.
#[allow(clippy::too_many_arguments)]
pub async fn remove_from_platform(
    client: &reqwest::Client,
    exit: Exit,
    ep: &Endpoints,
    platform: &str,
    token: &str,
    name: &str,
    site_id: Option<&str>,
    account_id: Option<&str>,
    team_id: Option<&str>,
) -> Result<(), (u16, String)> {
    if !PLATFORMS.contains(&platform) {
        return Err((
            400,
            "Choose Vercel, Netlify, Cloudflare or Deno Deploy".into(),
        ));
    }
    if token.trim().len() < 8 {
        return Err((400, "Enter the platform API token".into()));
    }
    if !is_valid_name(name) {
        return Err((
            400,
            "This relay has no usable platform name to remove".into(),
        ));
    }
    let secrets = [token];
    let url = match platform {
        "vercel" => {
            let team = team_id
                .filter(|s| !s.is_empty())
                .map(|t| format!("?teamId={}", pct_encode(t)))
                .unwrap_or_default();
            format!("{}/v9/projects/{}{team}", ep.vercel, pct_encode(name))
        }
        "netlify" => {
            let target = site_id
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{name}.netlify.app"));
            format!("{}/sites/{}", ep.netlify, pct_encode(&target))
        }
        "deno" => {
            let target = site_id.filter(|s| !s.is_empty()).unwrap_or(name);
            format!("{}/apps/{}", ep.deno, pct_encode(target))
        }
        _ => {
            let acct = account_id.unwrap_or("").trim().to_ascii_lowercase();
            if acct.len() != 32 || !acct.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err((
                    400,
                    "Enter the Cloudflare Account ID (32 hex chars).".into(),
                ));
            }
            format!(
                "{}/accounts/{acct}/workers/scripts/{}",
                ep.cloudflare,
                pct_encode(name)
            )
        }
    };
    let label = match platform {
        "vercel" => "Vercel",
        "netlify" => "Netlify",
        "cloudflare" => "Cloudflare",
        _ => "Deno Deploy",
    };
    let _ = api_json(
        client,
        exit,
        label,
        &url,
        "DELETE",
        token,
        None,
        &[404],
        &secrets,
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        http::StatusCode,
        routing::{delete, get, patch, post, put},
    };
    use tokio::net::TcpListener;

    #[test]
    fn builds_valid_store_zip_and_redacts_secrets() {
        let z = store_zip(&[("relay.js", "export default 1;")]);
        assert_eq!(&z[0..4], b"PK\x03\x04");
        assert!(z.windows(4).any(|w| w == b"PK\x05\x06"));
        let cleaned = redact("bad token secret-xyz happened", &["secret-xyz"]);
        assert!(!cleaned.contains("secret-xyz"));
        assert!(cleaned.contains("***"));
    }

    #[tokio::test]
    async fn deploys_all_four_platforms_and_removes_over_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let cf_acct = "0123456789abcdef0123456789abcdef";
        let app = Router::new()
            .route(
                "/v2/teams",
                get(|| async {
                    axum::Json(json!({
                        "teams": [{ "id": "team_1", "slug": "demo-team", "billing": { "plan": "hobby" } }]
                    }))
                }),
            )
            .route(
                "/v9/projects",
                get(|| async {
                    axum::Json(json!({ "projects": [{ "id": "p1" }], "pagination": {} }))
                }),
            )
            .route(
                "/v9/projects/my-relay",
                get(|| async { (StatusCode::NOT_FOUND, "{}") })
                    .delete(|| async { (StatusCode::OK, "{}") }),
            )
            .route(
                "/v9/projects/taken-relay",
                get(|| async { (StatusCode::OK, r#"{"id":"p1"}"#) }),
            )
            .route(
                "/v13/deployments",
                post(|| async {
                    axum::Json(json!({
                        "id": "dep-1",
                        "readyState": "READY",
                        "alias": ["my-relay.vercel.app"]
                    }))
                }),
            )
            // Netlify mock.
            .route(
                "/api/v1/sites",
                post(|| async {
                    axum::Json(json!({
                        "id": "site-1",
                        "name": "nl-relay",
                        "account_id": "acc-1",
                        "default_domain": "nl-relay.netlify.app"
                    }))
                }),
            )
            .route(
                "/api/v1/sites/site-1",
                patch(|| async { axum::Json(json!({ "ok": true })) })
                    .delete(|| async { (StatusCode::NO_CONTENT, "") }),
            )
            .route(
                "/api/v1/accounts/acc-1/env",
                post(|| async { axum::Json(json!([])) }),
            )
            .route(
                "/api/v1/sites/site-1/deploys",
                post(|| async {
                    axum::Json(json!({ "id": "nd-1", "state": "ready", "required": [] }))
                }),
            )
            .route(
                "/api/v1/deploys/nd-1/functions/relay",
                put(|| async { axum::Json(json!({ "ok": true })) }),
            )
            // Cloudflare mock.
            .route(
                &format!("/client/v4/accounts/{cf_acct}/workers/subdomain"),
                get(|| async { axum::Json(json!({ "result": { "subdomain": "myteam" } })) }),
            )
            .route(
                &format!("/client/v4/accounts/{cf_acct}/workers/scripts/cf-relay"),
                put(|| async { axum::Json(json!({ "success": true })) })
                    .delete(|| async { axum::Json(json!({ "success": true })) }),
            )
            .route(
                &format!("/client/v4/accounts/{cf_acct}/workers/scripts/cf-relay/subdomain"),
                post(|| async { axum::Json(json!({ "success": true })) }),
            )
            // Deno Deploy mock.
            .route(
                "/v2/apps",
                post(|| async { axum::Json(json!({ "id": "app-1" })) }),
            )
            .route(
                "/v2/apps/app-1/deploy",
                post(|| async { axum::Json(json!({ "id": "rev-1", "status": "succeeded" })) }),
            )
            .route(
                "/v2/apps/app-1",
                delete(|| async { (StatusCode::OK, "{}") }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let ep = Endpoints {
            vercel: format!("http://{addr}"),
            netlify: format!("http://{addr}/api/v1"),
            cloudflare: format!("http://{addr}/client/v4"),
            deno: format!("http://{addr}/v2"),
            poll_ms: 5,
            verify_ms: 0,
            verify_attempts: 1,
            worker_streak: 1,
        };
        let client = reqwest::Client::new();

        // Vercel deploy + duplicate rejection + remove.
        let res = deploy_relay(
            &client,
            Exit::Direct {},
            &ep,
            DeployInput {
                platform: "vercel".into(),
                token: "vcp-secret-token".into(),
                name: Some("my-relay".into()),
                region: Some("fra1".into()),
                team_id: None,
                runtime: Some("bun".into()),
                account_id: None,
                update: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(res.url, "https://my-relay.vercel.app");
        let dup = deploy_relay(
            &client,
            Exit::Direct {},
            &ep,
            DeployInput {
                platform: "vercel".into(),
                token: "vcp-secret-token".into(),
                name: Some("taken-relay".into()),
                region: Some("fra1".into()),
                team_id: None,
                runtime: None,
                account_id: None,
                update: None,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(dup.0, 409);
        remove_from_platform(
            &client,
            Exit::Direct {},
            &ep,
            "vercel",
            "vcp-secret-token",
            "my-relay",
            None,
            None,
            None,
        )
        .await
        .unwrap();

        // Netlify deploy + remove.
        let nl = deploy_relay(
            &client,
            Exit::Direct {},
            &ep,
            DeployInput {
                platform: "netlify".into(),
                token: "nfp-secret-token".into(),
                name: Some("nl-relay".into()),
                region: None,
                team_id: None,
                runtime: None,
                account_id: None,
                update: None,
            },
        )
        .await
        .unwrap();
        assert!(nl.buffered);
        assert_eq!(nl.site_id.as_deref(), Some("site-1"));
        remove_from_platform(
            &client,
            Exit::Direct {},
            &ep,
            "netlify",
            "nfp-secret-token",
            "nl-relay",
            Some("site-1"),
            None,
            None,
        )
        .await
        .unwrap();

        // Cloudflare deploy + remove.
        let cf = deploy_relay(
            &client,
            Exit::Direct {},
            &ep,
            DeployInput {
                platform: "cloudflare".into(),
                token: "cf-secret-token".into(),
                name: Some("cf-relay".into()),
                region: None,
                team_id: None,
                runtime: None,
                account_id: Some(cf_acct.into()),
                update: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(cf.url, "https://cf-relay.myteam.workers.dev");
        assert_eq!(cf.only.as_deref(), Some("kilo"));
        remove_from_platform(
            &client,
            Exit::Direct {},
            &ep,
            "cloudflare",
            "cf-secret-token",
            "cf-relay",
            None,
            Some(cf_acct),
            None,
        )
        .await
        .unwrap();

        // Deno Deploy + remove.
        let dn = deploy_relay(
            &client,
            Exit::Direct {},
            &ep,
            DeployInput {
                platform: "deno".into(),
                token: "ddp-secret-token".into(),
                name: Some("dn-relay".into()),
                region: None,
                team_id: None,
                runtime: None,
                account_id: Some("my-org.deno.net".into()),
                update: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(dn.url, "https://dn-relay.my-org.deno.net");
        assert_eq!(dn.site_id.as_deref(), Some("app-1"));
        remove_from_platform(
            &client,
            Exit::Direct {},
            &ep,
            "deno",
            "ddp-secret-token",
            "dn-relay",
            Some("app-1"),
            Some("my-org"),
            None,
        )
        .await
        .unwrap();

        // Vercel plan inspection.
        let plan = inspect_vercel(&client, Exit::Direct {}, &ep, "vcp-secret-token", None)
            .await
            .unwrap();
        assert_eq!(plan["plan"], "hobby");
        assert_eq!(plan["team"], "demo-team");
        assert_eq!(plan["projects"], 1);
        assert_eq!(plan["limits"]["regionsPerProject"], 1);
    }
}
