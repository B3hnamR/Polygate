//! In-memory SSE event broadcaster and transcript store for the native Agent UI.
//! Feeds `GET /admin/agent/events?id=...` and `GET /admin/agent/session?id=...`.
use axum::body::{Body, Bytes};
use axum::http::{StatusCode, header};
use axum::response::Response;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tokio::sync::broadcast;

#[derive(Clone, Debug)]
pub struct AgentEvent {
    pub session_id: String,
    pub payload: String,
}

struct AgentEventHub {
    tx: broadcast::Sender<AgentEvent>,
    messages: Mutex<HashMap<String, Vec<Value>>>,
}

fn hub() -> &'static AgentEventHub {
    static HUB: OnceLock<AgentEventHub> = OnceLock::new();
    HUB.get_or_init(|| {
        let (tx, _) = broadcast::channel(256);
        AgentEventHub {
            tx,
            messages: Mutex::new(HashMap::new()),
        }
    })
}

fn key_for(state_dir: &Path, session_id: &str) -> String {
    format!("{}::{session_id}", state_dir.display())
}

pub fn publish(state_dir: &Path, session_id: &str, event_type: &str, data: Value) {
    let envelope = json!({
        "type": event_type,
        "data": data,
    });
    let payload = envelope.to_string();
    let _ = hub().tx.send(AgentEvent {
        session_id: key_for(state_dir, session_id),
        payload,
    });
}

pub fn append_message(state_dir: &Path, session_id: &str, msg: Value) {
    let k = key_for(state_dir, session_id);
    if let Ok(mut map) = hub().messages.lock() {
        let list = map.entry(k).or_default();
        list.push(msg);
        if list.len() > 200 {
            let drop_n = list.len() - 200;
            list.drain(0..drop_n);
        }
    }
}

pub fn get_messages(state_dir: &Path, session_id: &str) -> Vec<Value> {
    let k = key_for(state_dir, session_id);
    hub()
        .messages
        .lock()
        .ok()
        .and_then(|m| m.get(&k).cloned())
        .unwrap_or_default()
}

pub fn sse_response(state_dir: PathBuf, session_id: String) -> Response {
    let target = key_for(&state_dir, &session_id);
    let rx = hub().tx.subscribe();
    let initial = futures_util::stream::once(async {
        Ok::<_, std::convert::Infallible>(Bytes::from_static(b": connected\n\n"))
    });
    let live = futures_util::stream::unfold(rx, move |mut rx| {
        let target = target.clone();
        async move {
            loop {
                match rx.recv().await {
                    Ok(ev) if target.ends_with("::") || ev.session_id == target => {
                        let frame = format!("data: {}\n\n", ev.payload);
                        return Some((Ok::<_, std::convert::Infallible>(Bytes::from(frame)), rx));
                    }
                    Ok(_) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        }
    });
    let stream = initial.chain(live);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| {
            Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .body(Body::empty())
                .unwrap()
        })
}

pub fn parse_query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| {
            url::form_urlencoded::parse(format!("v={v}").as_bytes())
                .map(|(_, val)| val.into_owned())
                .next()
                .unwrap_or_else(|| v.to_owned())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_messages_and_parses_query_params() {
        let dir = Path::new("agent-ev-test");
        append_message(dir, "s1", json!({ "role": "user", "text": "hello" }));
        assert_eq!(get_messages(dir, "s1").len(), 1);
        assert_eq!(
            parse_query_param("id=abc&folder=%2Ftmp%2Fdemo", "folder").as_deref(),
            Some("/tmp/demo")
        );
    }
}
