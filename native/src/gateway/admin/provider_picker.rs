//! Read an OpenAI-compatible catalog without changing provider settings.
use super::{
    admin_crud::{MASK, address, same_server},
    direct::json_response,
    native_server::StandaloneState,
};
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};

fn error(status: StatusCode, message: &str) -> Response {
    json_response(
        status,
        json!({"ok":false,"models":[],"error":{"message":message}}),
    )
}

pub(super) async fn detect(state: &StandaloneState, input: Value) -> Response {
    let bad = |message: &str| error(StatusCode::BAD_REQUEST, message);
    let failed = |message: &str| error(StatusCode::BAD_GATEWAY, message);
    if input.get("kind").is_some_and(|kind| kind != "openai") {
        return bad("Choose an OpenAI-compatible provider.");
    }
    if let Err(e) = address(&input["baseUrl"], false) {
        return bad(e);
    }
    let base = input["baseUrl"].as_str().unwrap_or_default().trim();
    let settings = crate::storage::load_settings(&state.backend.state_dir).unwrap_or_default();
    let id = input
        .get("id")
        .or_else(|| input.get("providerId"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    let saved = id.and_then(|id| {
        settings["providers"]
            .as_array()?
            .iter()
            .find(|p| p["id"] == id)
    });
    let key = match input["apiKey"].as_str() {
        Some(MASK) => {
            let Some(provider) = saved else {
                return bad("Enter the API key again.");
            };
            if provider["kind"] != "openai"
                || !same_server(Some(base), provider["baseUrl"].as_str())
            {
                return bad("Enter the API key again for the new server.");
            }
            provider["apiKey"].as_str()
        }
        other => other,
    };
    let config = saved.unwrap_or(&input);
    let (_, exit) = match super::native_route_plan::provider_exit(
        &settings,
        config,
        "openai",
        &state.proxies,
        super::native_keys::now_ms(),
    ) {
        Ok(pair) => pair,
        Err(e) => return bad(&e),
    };
    let url = format!("{}/models", base.trim_end_matches('/'));
    let Ok(mut req) = super::native_exit_resolver::request_for_exit(
        &state.backend.client,
        &exit,
        reqwest::Method::GET,
        &url,
    ) else {
        return failed("Could not prepare the model list request.");
    };
    if let Some(key) = key.filter(|k| !k.is_empty() && *k != MASK) {
        req = req.bearer_auth(key);
    }
    let Ok(reply) = req.send().await else {
        return failed("Could not reach the model server. Check the address and route.");
    };
    match reply.status().as_u16() {
        200..=299 => match super::native_catalog_sync::compatible_page::picker(reply).await {
            Ok(models) => json_response(StatusCode::OK, json!({"ok":true,"models":models})),
            Err(e) => failed(&e),
        },
        401 | 403 => failed("Check the API key and its model permissions."),
        code => failed(&format!(
            "Model server returned HTTP {code}. Check the server address."
        )),
    }
}

#[cfg(test)]
#[path = "provider_picker_tests.rs"]
mod tests;
