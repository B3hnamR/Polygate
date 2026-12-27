//! Native Bun-free `/v1/messages/count_tokens`.
use super::catalog;
use axum::{body::Body, http::StatusCode, response::Response};
use serde_json::{Value, json};

pub async fn handle_count_tokens(body: Body) -> Response {
    let Ok(bytes) = axum::body::to_bytes(body, 4 * 1024 * 1024).await else {
        return super::direct::json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "error": { "message": "Request body too large", "type": "invalid_request_error" } }),
        );
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&bytes) else {
        return super::direct::json_response(
            StatusCode::BAD_REQUEST,
            json!({ "error": { "message": "Invalid JSON body", "type": "invalid_request_error" } }),
        );
    };
    super::direct::json_response(StatusCode::OK, catalog::estimate(&payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn counts_tokens_natively() {
        let resp = handle_count_tokens(Body::from(
            r#"{"messages":[{"role":"user","content":"hello world"}]}"#,
        ))
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let data: Value =
            serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 1024).await.unwrap())
                .unwrap();
        assert_eq!(data["estimated"], true);
        assert!(data["input_tokens"].as_u64().unwrap() > 0);
    }
}
