use super::http::strip;
use crate::protocol::Format;
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde::Deserialize;

#[derive(Deserialize)]
struct Collected {
    chat: serde_json::Value,
    model: String,
}

pub(super) async fn convert(
    format: Format,
    upstream: reqwest::Response,
    mut headers: HeaderMap,
) -> Result<Response, StatusCode> {
    strip(&mut headers);
    headers.remove(header::CONTENT_LENGTH);
    let collected: Collected = upstream.json().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    if !collected.chat.is_object() {
        return Err(StatusCode::BAD_GATEWAY);
    }
    let value = format
        .convert(&collected.chat, &collected.model)
        .ok_or(StatusCode::BAD_GATEWAY)?;
    let mut response = Response::new(Body::from(value.to_string()));
    *response.headers_mut() = headers;
    Ok(response)
}
