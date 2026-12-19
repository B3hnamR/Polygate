use crate::protocol::input::{self, Issue};
use axum::{
    Json,
    body::{Body, to_bytes},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::json;
use subtle::ConstantTimeEq;

pub(super) const PREFIX: &str = "/_v2/normalize/";

pub(super) fn authorized(secret: &str, headers: &HeaderMap) -> bool {
    !secret.is_empty()
        && headers
            .get("x-pg-input")
            .is_some_and(|h| bool::from(h.as_bytes().ct_eq(secret.as_bytes())))
}

// The worker has already authenticated the caller and parsed the original
// 8 MiB request. The private round trip never forwards the caller's headers.
pub(super) async fn handle(secret: &str, headers: &HeaderMap, kind: &str, body: Body) -> Response {
    if !authorized(secret, headers)
        || !matches!(kind, "chat" | "completions" | "responses" | "anthropic")
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(bytes) = to_bytes(body, 8 * 1024 * 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    // Large image and tool payloads should not block the listener while
    // other streams are draining. Keep the small request path inline.
    if bytes.len() <= 64 * 1024 {
        return convert(kind, &bytes);
    }
    let kind = kind.to_owned();
    tokio::task::spawn_blocking(move || convert(&kind, &bytes))
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn convert(kind: &str, bytes: &[u8]) -> Response {
    // Deep JSON and number representations outside serde's range stay with the
    // reference adapter. Never log the input or include parser output in errors.
    let Ok(value) = serde_json::from_slice(bytes) else {
        return StatusCode::NO_CONTENT.into_response();
    };
    let (status, result) = match input::normalize(kind, value) {
        Ok(chat) => {
            let needs = input::requirements(&chat);
            let mut result = json!({"needs":needs});
            result["chat"] = chat;
            (StatusCode::OK, result)
        }
        Err(Issue::Compatibility) => return StatusCode::NO_CONTENT.into_response(),
        Err(Issue::Invalid(message)) => (
            StatusCode::BAD_REQUEST,
            json!({"type":"invalid_request_error","message":message}),
        ),
        Err(Issue::Unsupported) => (
            StatusCode::BAD_REQUEST,
            json!({"type":"unsupported_parameter","message":"Send the conversation in input; previous_response_id continuation is not supported by this gateway."}),
        ),
    };
    (status, [("cache-control", "no-store")], Json(result)).into_response()
}

#[cfg(test)]
#[path = "normalize_tests.rs"]
mod tests;
