//! Native Rust admin HTTP routes for Tor, Lantern, URnetwork, Mullvad VPN, and Windscribe.
//! Dispatched from `native_net_misc_routes::try_handle`.
#![allow(dead_code)]
use super::native_server::StandaloneState;
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

async fn read_json(body: Body) -> Value {
    let bytes = axum::body::to_bytes(body, 256 * 1024)
        .await
        .unwrap_or_default();
    if bytes.is_empty() {
        return json!({});
    }
    serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}))
}

fn vpn_resp((st, doc): (u16, Value)) -> Response {
    super::direct::json_response(
        StatusCode::from_u16(st).unwrap_or(StatusCode::BAD_GATEWAY),
        doc,
    )
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

pub fn stop_all_on_shutdown(state: &StandaloneState) {
    super::surfshark_opencode_pool::stop_sync();
    super::psiphon_opencode_pool::stop_sync();
    super::tor_opencode_pool::stop_sync();
    super::native_tor::stop_all_sync();
    super::native_lantern::stop_all_sync();
    super::native_vpn_clients::stop_owned_sync(&state.backend.state_dir);
}

pub fn spawn_auto_start(state: StandaloneState) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        super::surfshark_opencode_pool::maybe_auto_start(state.clone());
        super::psiphon_opencode_pool::maybe_auto_start(state.clone());
        super::tor_opencode_pool::maybe_auto_start(state.clone());
        let s = crate::storage::load_settings(&state.backend.state_dir).unwrap_or(json!({}));
        let auto = |id: &str| s.pointer(&format!("/{id}/autoStart")).and_then(Value::as_bool) == Some(true);
        if auto("tor") {
            let st = state.clone();
            tokio::spawn(async move { let _ = super::native_tor::connect(&st).await; });
        }
        if auto("lantern") {
            let st = state.clone();
            tokio::spawn(async move { let _ = super::native_lantern::connect(&st).await; });
        }
        if auto("urnetwork") {
            let st = state.clone();
            tokio::spawn(async move { let _ = super::native_urnetwork::connect(&st, true).await; });
        }
        if auto("mullvad") {
            let st = state.clone();
            tokio::spawn(async move { let _ = super::native_vpn_clients::connect(&st, "mullvad", None).await; });
        }
        if auto("windscribe") {
            let st = state.clone();
            tokio::spawn(async move { let _ = super::native_vpn_clients::connect(&st, "windscribe", None).await; });
        }
    });
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    let dir = &state.backend.state_dir;
    match (method, path) {
        // --- Tor ---
        (&Method::GET, "/admin/tor/status") => {
            let s = crate::storage::load_settings(dir).unwrap_or(json!({}));
            Some(ok_json(super::native_tor::status(dir, &s)))
        }
        (&Method::POST, "/admin/tor/connect") => {
            Some(vpn_resp(super::native_tor::connect(state).await))
        }
        (&Method::POST, "/admin/tor/disconnect") => {
            super::tor_opencode_pool::stop_sync();
            Some(ok_json(super::native_tor::disconnect(state)))
        }
        (&Method::POST, "/admin/tor/rotate") => {
            Some(vpn_resp(super::native_tor::rotate(state).await))
        }
        (&Method::POST, "/admin/tor/settings") => {
            let v = read_json(body).await;
            Some(vpn_resp(super::native_tor::apply_settings(state, v)))
        }
        (&Method::POST, "/admin/tor/install") => {
            Some(vpn_resp(super::native_tor::install(state).await))
        }
        (&Method::GET, "/admin/tor/opencode-pool/status")
        | (&Method::POST, "/admin/tor/opencode-pool/toggle")
        | (&Method::POST, "/admin/tor/opencode-pool/rotate")
        | (&Method::POST, "/admin/tor/opencode-pool/rescan")
        | (&Method::POST, "/admin/tor/opencode-pool/retry") => {
            super::tor_opencode_pool::try_handle(state, method, path, body).await
        }

        // --- Lantern ---
        (&Method::GET, "/admin/lantern/status") => {
            let s = crate::storage::load_settings(dir).unwrap_or(json!({}));
            Some(ok_json(super::native_lantern::status(dir, &s)))
        }
        (&Method::POST, "/admin/lantern/connect") => {
            Some(vpn_resp(super::native_lantern::connect(state).await))
        }
        (&Method::POST, "/admin/lantern/disconnect") => {
            Some(ok_json(super::native_lantern::disconnect(state)))
        }
        (&Method::POST, "/admin/lantern/rotate") => {
            Some(vpn_resp(super::native_lantern::rotate(state).await))
        }
        (&Method::POST, "/admin/lantern/servers") => {
            Some(vpn_resp(super::native_lantern::refresh_servers(state).await))
        }
        (&Method::POST, "/admin/lantern/settings") => {
            let v = read_json(body).await;
            Some(vpn_resp(super::native_lantern::apply_settings(state, v)))
        }

        // --- URnetwork ---
        (&Method::GET, "/admin/urnetwork/status") => {
            let s = crate::storage::load_settings(dir).unwrap_or(json!({}));
            Some(ok_json(super::native_urnetwork::status(&s)))
        }
        (&Method::POST, "/admin/urnetwork/connect") => {
            Some(vpn_resp(super::native_urnetwork::connect(state, true).await))
        }
        (&Method::POST, "/admin/urnetwork/disconnect") => {
            let v = read_json(body).await;
            let remove = v.get("removeProxy").and_then(Value::as_bool).unwrap_or(false);
            let reset = v.get("resetAccount").and_then(Value::as_bool).unwrap_or(false);
            Some(ok_json(
                super::native_urnetwork::disconnect(state, remove, reset).await,
            ))
        }
        (&Method::POST, "/admin/urnetwork/rotate") => {
            Some(vpn_resp(super::native_urnetwork::rotate(state).await))
        }
        (&Method::POST, "/admin/urnetwork/settings") => {
            let v = read_json(body).await;
            Some(vpn_resp(super::native_urnetwork::apply_settings(state, v)))
        }

        // --- Mullvad VPN ---
        (&Method::GET, "/admin/mullvad/status") => {
            let s = crate::storage::load_settings(dir).unwrap_or(json!({}));
            Some(ok_json(
                super::native_vpn_clients::probe_status(dir, &s, "mullvad").await,
            ))
        }
        (&Method::POST, "/admin/mullvad/connect") => {
            let v = read_json(body).await;
            let loc = v.get("location").and_then(Value::as_str).map(str::to_owned);
            Some(vpn_resp(super::native_vpn_clients::connect(state, "mullvad", loc).await))
        }
        (&Method::POST, "/admin/mullvad/disconnect") => {
            Some(ok_json(super::native_vpn_clients::disconnect(state, "mullvad", true)))
        }
        (&Method::POST, "/admin/mullvad/rotate") => {
            Some(vpn_resp(super::native_vpn_clients::rotate(state, "mullvad").await))
        }
        (&Method::POST, "/admin/mullvad/settings") => {
            let v = read_json(body).await;
            Some(vpn_resp(super::native_vpn_clients::apply_settings(state, "mullvad", v)))
        }

        // --- Windscribe ---
        (&Method::GET, "/admin/windscribe/status") => {
            let s = crate::storage::load_settings(dir).unwrap_or(json!({}));
            Some(ok_json(
                super::native_vpn_clients::probe_status(dir, &s, "windscribe").await,
            ))
        }
        (&Method::POST, "/admin/windscribe/connect") => {
            let v = read_json(body).await;
            let loc = v.get("location").and_then(Value::as_str).map(str::to_owned);
            Some(vpn_resp(super::native_vpn_clients::connect(state, "windscribe", loc).await))
        }
        (&Method::POST, "/admin/windscribe/disconnect") => {
            Some(ok_json(super::native_vpn_clients::disconnect(state, "windscribe", true)))
        }
        (&Method::POST, "/admin/windscribe/rotate") => {
            Some(vpn_resp(super::native_vpn_clients::rotate(state, "windscribe").await))
        }
        (&Method::POST, "/admin/windscribe/settings") => {
            let v = read_json(body).await;
            Some(vpn_resp(super::native_vpn_clients::apply_settings(state, "windscribe", v)))
        }

        _ => None,
    }
}
