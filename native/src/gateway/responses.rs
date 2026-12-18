use super::http::{Backend, strip};
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde_json::Value;
pub(super) async fn api(
    models: bool,
    mut pending: Option<Body>,
    upstream: reqwest::Response,
    mut headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let (status, output) = if models {
        let catalog: super::catalog::Catalog =
            upstream.json().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
        (StatusCode::OK, catalog.list())
    } else {
        let approval: Value = upstream.json().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
        if approval["authorized"] != true {
            return Err(StatusCode::BAD_GATEWAY);
        }
        match axum::body::to_bytes(pending.take().unwrap(), 8 * 1024 * 1024).await {
            Err(_) => (
                StatusCode::PAYLOAD_TOO_LARGE,
                serde_json::json!({"error":{"type":"request_too_large","message":"Request exceeds 8 MiB"}}),
            ),
            Ok(bytes) => {
                match serde_json::from_slice::<Value>(if bytes.is_empty() { b"{}" } else { &bytes })
                {
                    Ok(v) if v.is_object() => (StatusCode::OK, super::catalog::estimate(&v)),
                    _ => (
                        StatusCode::BAD_REQUEST,
                        serde_json::json!({"error":{"type":"invalid_json","message":"Request body must be a JSON object"}}),
                    ),
                }
            }
        }
    };
    headers.remove(header::CONTENT_LENGTH);
    strip(&mut headers);
    let mut result = Response::new(Body::from(output.to_string()));
    *result.status_mut() = status;
    *result.headers_mut() = headers;
    return Ok(result);
}

pub(super) async fn report(
    backend: &Backend,
    usage: bool,
    days: usize,
    hours: i64,
    history: bool,
    upstream: reqwest::Response,
    mut headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let mut payload: Value = upstream.json().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    let now = payload["sampleAt"]
        .as_i64()
        .ok_or(StatusCode::BAD_GATEWAY)?;
    if usage {
        payload = crate::analytics::usage(&backend.db, days, now, &payload)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    } else {
        payload = crate::analytics::summary(&backend.db, hours, now, &payload)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        if history {
            crate::analytics::history(&backend.db, now, &mut payload)
                .await
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        }
    }
    headers.remove(header::CONTENT_LENGTH);
    strip(&mut headers);
    let mut result = Response::new(Body::from(payload.to_string()));
    *result.headers_mut() = headers;
    return Ok(result);
}
