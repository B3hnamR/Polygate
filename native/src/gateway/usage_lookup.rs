use super::http::Backend;
use crate::analytics::{events, relay, usage_lookup};
use axum::{
    Json,
    body::{Body, to_bytes},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Logs { filter: events::Filter },
    Relays { days: u8 },
    Agent { id: String },
    Account { id: String },
}

pub(super) async fn handle(backend: &Backend, headers: &HeaderMap, body: Body) -> Response {
    if !super::normalize::authorized(&backend.input_secret, headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(bytes) = to_bytes(body, 16384).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Ok(request) = serde_json::from_slice::<Request>(&bytes) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let day = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
        / 86400;
    let result = match request {
        Request::Logs { filter } => events::recent(&backend.db, &filter).await,
        Request::Relays {
            days: days @ (7 | 30),
        } => relay::outcomes(&backend.db, day - i64::from(days) + 1).await,
        Request::Agent { id } if !id.is_empty() => usage_lookup::agent(&backend.db, &id).await,
        Request::Account { id } if !id.is_empty() => {
            usage_lookup::account(&backend.db, &id, day).await
        }
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    match result {
        Ok(report) => Json(report).into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
