//! Native Rust URnetwork exit manager ported from `opencode-infinite` (`infinite-core/src/engine/urnetwork.rs`).
//! Zero-binary, zero-signup residential HTTP proxy via `https://api.bringyour.com`:
//! stores `jwt`, `seedphrase`, `proxyUrl`, and `clientId` strictly inside PolyGate's encrypted vault
//! (stripped from public settings), and rotates by removing the active client and provisioning a new one.
#![allow(dead_code)]
use super::native_server::StandaloneState;
use super::native_vpn_common::{EgressInfo, clear_route_limits, ensure_managed_route, trace_via_proxy_url};
use serde_json::{Value, json};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const API: &str = "https://api.bringyour.com";
const TIMEOUT_SECS: u64 = 45;
const ROUTE_ID: &str = "urnetwork";

#[derive(Clone)]
struct Account {
    jwt: String,
    seedphrase: String,
}

#[derive(Default)]
struct UrnState {
    live_proxy: Option<String>,
    egress: Option<EgressInfo>,
    busy: bool,
    state: String,
    last_error: String,
    #[cfg(test)]
    test_url: Option<String>,
}

fn state_lock() -> &'static Mutex<UrnState> {
    static STATE: OnceLock<Mutex<UrnState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(UrnState {
            state: "disconnected".to_owned(),
            ..Default::default()
        })
    })
}

fn op_lock() -> &'static tokio::sync::Mutex<()> {
    static OP: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    OP.get_or_init(|| tokio::sync::Mutex::new(()))
}

pub fn current_ip() -> Option<String> {
    state_lock()
        .lock()
        .ok()
        .and_then(|g| g.egress.as_ref().map(|e| e.ip.clone()))
        .filter(|s| !s.is_empty())
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(TIMEOUT_SECS))
        .build()
        .map_err(|e| format!("URnetwork client: {e}"))
}

/// Every refusal from `api.bringyour.com` arrives as HTTP 200 with an `error` object.
pub fn checked(value: Value) -> Result<Value, String> {
    match value.get("error") {
        Some(err) => Err(err["message"]
            .as_str()
            .or_else(|| err.as_str())
            .unwrap_or("URnetwork refused the request.")
            .to_owned()),
        None => Ok(value),
    }
}

pub fn build_authenticated_proxy_url(raw: &str, token: &str) -> Result<String, String> {
    if raw.trim().is_empty() || token.trim().is_empty() {
        return Err("URnetwork returned no proxy.".to_owned());
    }
    let mut url = url::Url::parse(raw.trim()).map_err(|e| format!("URnetwork proxy URL: {e}"))?;
    let _ = url.set_username(token.trim());
    let _ = url.set_password(Some("x"));
    Ok(url.to_string().trim_end_matches('/').to_owned())
}

fn map_api_error(e: reqwest::Error) -> String {
    if e.is_decode() {
        "URnetwork answered with something unexpected. Try again later or pick another mode.".to_owned()
    } else {
        "Could not reach URnetwork. This network may block it: pick another mode.".to_owned()
    }
}

async fn api_post(
    cli: &reqwest::Client,
    path: &str,
    jwt: Option<&str>,
    body: Value,
) -> Result<Value, String> {
    let mut req = cli.post(format!("{API}{path}")).json(&body);
    if let Some(j) = jwt {
        req = req.bearer_auth(j);
    }
    let value: Value = req
        .send()
        .await
        .map_err(map_api_error)?
        .json()
        .await
        .map_err(map_api_error)?;
    checked(value)
}

async fn api_get(cli: &reqwest::Client, path: &str, jwt: &str) -> Result<Value, String> {
    let value: Value = cli
        .get(format!("{API}{path}"))
        .bearer_auth(jwt)
        .send()
        .await
        .map_err(map_api_error)?
        .json()
        .await
        .map_err(map_api_error)?;
    checked(value)
}

fn read_account(settings: &Value) -> Option<Account> {
    let u = settings.get("urnetwork")?;
    let jwt = u.get("jwt").and_then(Value::as_str)?.trim();
    if jwt.is_empty() {
        return None;
    }
    Some(Account {
        jwt: jwt.to_owned(),
        seedphrase: u
            .get("seedphrase")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    })
}

async fn ensure_account(state_dir: &std::path::Path, cli: &reqwest::Client) -> Result<Account, String> {
    let settings = crate::storage::load_settings(state_dir).unwrap_or(json!({}));
    if let Some(acc) = read_account(&settings) {
        return Ok(acc);
    }
    let value = api_post(
        cli,
        "/auth/network-create",
        None,
        json!({ "terms": true, "product_updates": false }),
    )
    .await?;
    let jwt = value["network"]["by_jwt"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "URnetwork: the API returned no credential.".to_owned())?
        .to_owned();
    let seedphrase = value["seedphrase"].as_str().unwrap_or("").to_owned();
    let _ = crate::storage::update_settings(state_dir, |s| {
        if let Some(root) = s.as_object_mut() {
            let slot = root.entry("urnetwork").or_insert_with(|| json!({}));
            if let Some(obj) = slot.as_object_mut() {
                obj.insert("jwt".into(), json!(jwt));
                obj.insert("seedphrase".into(), json!(seedphrase));
            }
        }
        Ok::<_, ()>(())
    });
    Ok(Account { jwt, seedphrase })
}

async fn list_clients(cli: &reqwest::Client, jwt: &str) -> Vec<String> {
    let Ok(value) = api_get(cli, "/network/proxies", jwt).await else {
        return Vec::new();
    };
    value["clients"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row["client_id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

async fn remove_client(cli: &reqwest::Client, jwt: &str, client_id: &str) {
    if client_id.is_empty() {
        return;
    }
    let _ = api_post(
        cli,
        "/network/remove-client",
        Some(jwt),
        json!({ "client_id": client_id }),
    )
    .await;
}

async fn create_proxy(cli: &reqwest::Client, jwt: &str) -> Result<(String, String), String> {
    let body = json!({
        "description": "PolyGate",
        "device_spec": "polygate",
        "proxy_config": {
            "initial_device_state": {
                "location": { "connect_location_id": { "best_available": true } }
            }
        }
    });
    let value = api_post(cli, "/network/auth-client", Some(jwt), body).await?;
    let result = &value["proxy_config_result"];
    let raw = result["http_proxy_url"].as_str().unwrap_or("");
    let token = result["auth_token"].as_str().unwrap_or("");
    let proxy_url = build_authenticated_proxy_url(raw, token)?;
    let client_id = value["client_id"].as_str().unwrap_or("").to_owned();
    Ok((proxy_url, client_id))
}

#[cfg(test)]
pub fn set_test_url(url: Option<String>) {
    if let Ok(mut g) = state_lock().lock() {
        g.test_url = url;
    }
}

pub fn live_proxy_url() -> Option<String> {
    let Ok(g) = state_lock().lock() else {
        return None;
    };
    #[cfg(test)]
    if let Some(u) = &g.test_url {
        return Some(u.clone());
    }
    if g.state == "connected" {
        g.live_proxy.clone()
    } else {
        None
    }
}

pub fn is_running() -> bool {
    live_proxy_url().is_some()
}

/// Never exposes `jwt`, `seedphrase`, or `proxyUrl` (which embeds the auth token).
pub fn status(settings: &Value) -> Value {
    let has_account = settings
        .pointer("/urnetwork/jwt")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    let has_saved_proxy = settings
        .pointer("/urnetwork/proxyUrl")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    let auto_start = settings
        .pointer("/urnetwork/autoStart")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (state, busy, egress, last_error) = state_lock()
        .lock()
        .ok()
        .map(|g| {
            (
                g.state.clone(),
                g.busy,
                g.egress.clone(),
                g.last_error.clone(),
            )
        })
        .unwrap_or_else(|| ("disconnected".into(), false, None, String::new()));
    json!({
        "state": state,
        "running": state == "connected",
        "busy": busy,
        "hasAccount": has_account,
        "hasSavedProxy": has_saved_proxy,
        "autoStart": auto_start,
        "egress": egress.map(|e| json!({ "ip": e.ip, "colo": e.colo, "loc": e.loc })),
        "lastError": last_error,
        "config": { "autoStart": auto_start },
    })
}

pub fn apply_settings(state: &StandaloneState, val: Value) -> (u16, Value) {
    let dir = &state.backend.state_dir;
    let res = crate::storage::update_settings(dir, |settings| {
        let root = settings.as_object_mut().ok_or("corrupt_settings")?;
        let slot = root.entry("urnetwork").or_insert_with(|| json!({}));
        let Some(dst) = slot.as_object_mut() else {
            return Err("corrupt_settings");
        };
        if let Some(a) = val.get("autoStart").and_then(Value::as_bool) {
            dst.insert("autoStart".into(), json!(a));
        }
        Ok(())
    });
    match res {
        Ok(Ok(())) => {
            let s = crate::storage::load_settings(dir).unwrap_or(json!({}));
            (200, status(&s))
        }
        Ok(Err(msg)) => (400, json!({ "error": msg })),
        Err(_) => (500, json!({ "error": "save_failed" })),
    }
}

pub async fn connect(state: &StandaloneState, reuse: bool) -> (u16, Value) {
    let _op = op_lock().lock().await;
    let dir = state.backend.state_dir.clone();
    if let Ok(mut g) = state_lock().lock() {
        g.busy = true;
        g.last_error.clear();
    }
    let settings = crate::storage::load_settings(&dir).unwrap_or(json!({}));
    if reuse
        && let Some(saved_proxy) = settings
            .pointer("/urnetwork/proxyUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        && let Some(info) = trace_via_proxy_url(Some(&saved_proxy), 16_000).await
    {
        if let Ok(mut g) = state_lock().lock() {
            g.busy = false;
            g.state = "connected".to_owned();
            g.live_proxy = Some(saved_proxy);
            g.egress = Some(info);
            g.last_error.clear();
        }
        ensure_managed_route(&dir, ROUTE_ID, "URnetwork", "urnetwork://local", true, false);
        clear_route_limits(&dir, ROUTE_ID);
        let s = crate::storage::load_settings(&dir).unwrap_or(json!({}));
        return (200, status(&s));
    }

    let cli = match client() {
        Ok(c) => c,
        Err(e) => return finish_err(&e),
    };
    let account = match ensure_account(&dir, &cli).await {
        Ok(a) => a,
        Err(e) => return finish_err(&e),
    };
    let old_client = settings
        .pointer("/urnetwork/clientId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut stale = list_clients(&cli, &account.jwt).await;
    if !old_client.is_empty() && !stale.contains(&old_client) {
        stale.push(old_client);
    }
    for cid in stale {
        remove_client(&cli, &account.jwt, &cid).await;
    }
    let (proxy_url, client_id) = match create_proxy(&cli, &account.jwt).await {
        Ok(pair) => pair,
        Err(e) => return finish_err(&e),
    };
    let mut ip_info = None;
    for _ in 0..6 {
        ip_info = trace_via_proxy_url(Some(&proxy_url), 16_000).await;
        if ip_info.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1200)).await;
    }
    let Some(info) = ip_info else {
        remove_client(&cli, &account.jwt, &client_id).await;
        let _ = crate::storage::update_settings(&dir, |s| {
            if let Some(obj) = s.get_mut("urnetwork").and_then(Value::as_object_mut) {
                obj.remove("proxyUrl");
                obj.remove("clientId");
            }
            Ok::<_, ()>(())
        });
        return finish_err("URnetwork proxy did not answer.");
    };
    let _ = crate::storage::update_settings(&dir, |s| {
        if let Some(root) = s.as_object_mut() {
            let slot = root.entry("urnetwork").or_insert_with(|| json!({}));
            if let Some(obj) = slot.as_object_mut() {
                obj.insert("proxyUrl".into(), json!(proxy_url));
                obj.insert("clientId".into(), json!(client_id));
            }
        }
        Ok::<_, ()>(())
    });
    if let Ok(mut g) = state_lock().lock() {
        g.busy = false;
        g.state = "connected".to_owned();
        g.live_proxy = Some(proxy_url);
        g.egress = Some(info);
        g.last_error.clear();
    }
    ensure_managed_route(&dir, ROUTE_ID, "URnetwork", "urnetwork://local", true, false);
    clear_route_limits(&dir, ROUTE_ID);
    let s = crate::storage::load_settings(&dir).unwrap_or(json!({}));
    (200, status(&s))
}

fn finish_err(msg: &str) -> (u16, Value) {
    if let Ok(mut g) = state_lock().lock() {
        g.busy = false;
        g.state = "error".to_owned();
        g.live_proxy = None;
        g.last_error = msg.to_owned();
    }
    (502, json!({ "ok": false, "error": msg }))
}

pub async fn rotate(state: &StandaloneState) -> (u16, Value) {
    connect(state, false).await
}

pub async fn disconnect(state: &StandaloneState, remove_proxy: bool, reset_account: bool) -> Value {
    let dir = &state.backend.state_dir;
    if remove_proxy || reset_account {
        let settings = crate::storage::load_settings(dir).unwrap_or(json!({}));
        if let Some(acc) = read_account(&settings)
            && let Some(cid) = settings
                .pointer("/urnetwork/clientId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            && let Ok(cli) = client()
        {
            remove_client(&cli, &acc.jwt, cid).await;
        }
        let _ = crate::storage::update_settings(dir, |s| {
            if let Some(obj) = s.get_mut("urnetwork").and_then(Value::as_object_mut) {
                obj.remove("proxyUrl");
                obj.remove("clientId");
                if reset_account {
                    obj.remove("jwt");
                    obj.remove("seedphrase");
                }
            }
            Ok::<_, ()>(())
        });
    }
    if let Ok(mut g) = state_lock().lock() {
        g.busy = false;
        g.state = "disconnected".to_owned();
        g.live_proxy = None;
        g.egress = None;
    }
    ensure_managed_route(dir, ROUTE_ID, "URnetwork", "urnetwork://local", false, true);
    let s = crate::storage::load_settings(dir).unwrap_or(json!({}));
    status(&s)
}
