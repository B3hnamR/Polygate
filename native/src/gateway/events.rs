use super::http::{Backend, strip};
use crate::analytics::events;
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde::Deserialize;

#[derive(Deserialize)]
struct Approval {
    events: events::Filter,
    format: String,
}

// The authenticated worker has drained writes and normalized the URL filters.
// Never query a page on an unexpected response, including a login page.
pub(super) async fn respond(
    backend: &Backend,
    export: bool,
    upstream: reqwest::Response,
    mut headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let approval: Approval = upstream.json().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    let body = match (export, approval.format.as_str()) {
        (false, "page") => events::page(&backend.db, &approval.events)
            .await
            .map(|page| page.to_string()),
        (true, "txt" | "json") => {
            events::download(&backend.db, &approval.events, approval.format == "json").await
        }
        _ => return Err(StatusCode::BAD_GATEWAY),
    }
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    strip(&mut headers);
    headers.remove(header::CONTENT_LENGTH);
    let mut result = Response::new(Body::from(body));
    *result.headers_mut() = headers;
    Ok(result)
}
