use super::http::{Backend, strip};
use crate::analytics::requests;
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub(super) enum View {
    State,
    Request,
    Diagnostics,
}
impl View {
    pub(super) fn route(path: &str) -> Option<Self> {
        match path {
            "/admin/state" => Some(Self::State),
            "/admin/request" => Some(Self::Request),
            "/admin/diagnostics" => Some(Self::Diagnostics),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "activity", rename_all = "lowercase")]
enum Approval {
    State { now: i64, state: Value },
    Request { id: String },
    Diagnostics { failures: i64, baseline: i64 },
}

pub(super) async fn respond(
    backend: &Backend,
    view: View,
    upstream: reqwest::Response,
    mut headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let approval: Approval = upstream.json().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    let unavailable = |_: sqlx::Error| StatusCode::SERVICE_UNAVAILABLE;
    let mut status = StatusCode::OK;
    let result = match (view, approval) {
        (View::State, Approval::State { now, mut state }) if state.is_object() => {
            requests::snapshot(&backend.db, now, &mut state)
                .await
                .map_err(unavailable)?;
            state
        }
        (View::Request, Approval::Request { id }) => match requests::detail(&backend.db, &id)
            .await
            .map_err(unavailable)?
        {
            Some(row) => row,
            None => {
                status = StatusCode::NOT_FOUND;
                json!({"error":{"type":"gateway_error","message":"Request not found"}})
            }
        },
        (View::Diagnostics, Approval::Diagnostics { failures, baseline }) => {
            requests::diagnostics(&backend.db, failures, baseline)
                .await
                .map_err(unavailable)?
        }
        _ => return Err(StatusCode::BAD_GATEWAY),
    };
    strip(&mut headers);
    headers.remove(header::CONTENT_LENGTH);
    let mut reply = Response::new(Body::from(result.to_string()));
    *reply.status_mut() = status;
    *reply.headers_mut() = headers;
    Ok(reply)
}
