//! Shared OAuth, VPN and dashboard route dispatch.
use super::native_oauth;
use super::native_server::StandaloneState;
use super::vpn_config;
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use std::path::PathBuf;
async fn read_json(body: Body) -> Result<Value, Response> {
    let bytes = axum::body::to_bytes(body, 1024 * 1024).await.map_err(|_| {
        super::direct::json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": "too_large" }),
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|_| {
        super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": "bad_json" }))
    })
}

fn bad_req(msg: &str) -> Response {
    super::direct::json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
}

fn ok_json(v: Value) -> Response {
    super::direct::json_response(StatusCode::OK, v)
}

pub async fn try_handle(
    state: &StandaloneState,
    method: &Method,
    path: &str,
    body: Body,
) -> Option<Response> {
    match (method, path) {
        (&Method::POST, "/admin/oauth/start") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let callback_path = val
                .get("callbackPath")
                .and_then(Value::as_str)
                .unwrap_or("/callback");
            let Ok(pkce) = native_oauth::generate_pkce() else {
                return Some(bad_req("pkce_failed"));
            };
            match native_oauth::start_loopback_callback(pkce.state.clone(), callback_path).await {
                Ok((redirect_url, _rx)) => Some(ok_json(json!({
                    "ok": true,
                    "redirectUrl": redirect_url,
                    "challenge": pkce.challenge,
                    "state": pkce.state,
                }))),
                Err(e) => Some(bad_req(&e)),
            }
        }
        (&Method::POST, "/admin/vpn/start") => {
            let val = match read_json(body).await {
                Ok(v) => v,
                Err(r) => return Some(r),
            };
            let kind = val.get("kind").and_then(Value::as_str).unwrap_or("");
            let executable = val.get("executable").and_then(Value::as_str).unwrap_or("");
            let port = val.get("socksPort").and_then(Value::as_u64).unwrap_or(0) as u16;
            let cfg_path = val.get("configPath").and_then(Value::as_str).unwrap_or("");

            let (sup, args) = match kind {
                "warp" => match vpn_config::build_usque_args(cfg_path, port) {
                    Ok(a) => (&state.providers.warp, a),
                    Err(e) => return Some(bad_req(e)),
                },
                "psiphon" => {
                    if vpn_config::build_psiphon_config(
                        port,
                        val.get("region").and_then(Value::as_str),
                        cfg_path,
                    )
                    .is_err()
                    {
                        return Some(bad_req("invalid_psiphon_config"));
                    }
                    (
                        &state.providers.psiphon,
                        vec!["-config".to_owned(), cfg_path.to_owned()],
                    )
                }
                "surfshark" => {
                    if port < 1024 {
                        return Some(bad_req("invalid_port"));
                    }
                    (
                        &state.providers.surfshark,
                        vec!["-c".to_owned(), cfg_path.to_owned()],
                    )
                }
                _ => return Some(bad_req("unknown_vpn")),
            };
            match sup.start(&PathBuf::from(executable), &args) {
                Ok(pid) => Some(ok_json(json!({ "ok": true, "pid": pid }))),
                Err(e) => Some(bad_req(&e)),
            }
        }
        _ => {
            let bytes = match axum::body::to_bytes(body, 2 * 1024 * 1024).await {
                Ok(b) => b,
                Err(_) => return None,
            };
            if let Some(resp) = super::native_core_ui_routes::try_handle(
                state,
                method,
                path,
                Body::from(bytes.clone()),
            )
            .await
            {
                return Some(resp);
            }
            super::native_provider_ui_routes::try_handle(state, method, path, Body::from(bytes))
                .await
        }
    }
}
