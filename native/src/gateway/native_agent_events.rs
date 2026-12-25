//! In-memory SSE event broadcaster and transcript store for the native Agent UI.
//! Feeds `GET /admin/agent/events?id=...` and `GET /admin/agent/session?id=...`.
use axum::body::{Body, Bytes};
use axum::http::{StatusCode, header};
use axum::response::Response;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use tokio::sync::broadcast;

#[derive(Clone, Debug)]
pub struct AgentEvent {
    pub session_id: String,
    pub sse_id: String,
    pub payload: String,
}

struct AgentEventHub {
    tx: broadcast::Sender<AgentEvent>,
    epoch: String,
    seqs: Mutex<HashMap<String, u64>>,
    published: AtomicU64,
    messages: Mutex<HashMap<String, Vec<Value>>>,
}

fn hub() -> &'static AgentEventHub {
    static HUB: OnceLock<AgentEventHub> = OnceLock::new();
    HUB.get_or_init(|| {
        let (tx, _) = broadcast::channel(4096);
        AgentEventHub {
            tx,
            epoch: uuid::Uuid::new_v4().to_string(),
            seqs: Mutex::new(HashMap::new()),
            published: AtomicU64::new(0),
            messages: Mutex::new(HashMap::new()),
        }
    })
}

fn key_for(state_dir: &Path, session_id: &str) -> String {
    format!("{}::{session_id}", state_dir.display())
}

/// Returns `(event_epoch, current_seq)` matching `backend/agent.ts` reconnect boundaries.
pub fn current_boundary(state_dir: &Path, session_id: &str) -> (String, u64) {
    let h = hub();
    let k = key_for(state_dir, session_id);
    let seq = h
        .seqs
        .lock()
        .ok()
        .and_then(|m| m.get(&k).copied())
        .unwrap_or(0);
    (h.epoch.clone(), seq)
}

pub fn publish(state_dir: &Path, session_id: &str, event_type: &str, data: Value) {
    let h = hub();
    let k = key_for(state_dir, session_id);
    let seq = h
        .seqs
        .lock()
        .map(|mut m| {
            let entry = m.entry(k.clone()).or_insert(0);
            *entry = entry.saturating_add(1);
            *entry
        })
        .unwrap_or(0);
    let pub_id = h.published.fetch_add(1, Ordering::Relaxed) + 1;
    let envelope = json!({
        "id": format!("pg_{pub_id}"),
        "type": event_type,
        "data": data,
        "controller": {
            "epoch": &h.epoch,
            "seq": seq,
        },
    });
    let payload = envelope.to_string();
    let _ = h.tx.send(AgentEvent {
        session_id: k,
        sse_id: format!("{}:{seq}", h.epoch),
        payload,
    });
}

fn messages_file(state_dir: &Path, session_id: &str) -> PathBuf {
    let safe: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .take(80)
        .collect();
    let name = if safe.is_empty() { "default" } else { &safe };
    state_dir
        .join("agent")
        .join("sessions")
        .join(format!("{name}.json"))
}

pub fn append_message(state_dir: &Path, session_id: &str, msg: Value) {
    let k = key_for(state_dir, session_id);
    let snapshot = if let Ok(mut map) = hub().messages.lock() {
        let list = map.entry(k).or_insert_with(|| {
            std::fs::read_to_string(messages_file(state_dir, session_id))
                .ok()
                .and_then(|raw| serde_json::from_str::<Vec<Value>>(&raw).ok())
                .unwrap_or_default()
        });
        list.push(msg);
        if list.len() > 200 {
            let drop_n = list.len() - 200;
            list.drain(0..drop_n);
        }
        Some(list.clone())
    } else {
        None
    };
    if let Some(list) = snapshot
        && state_dir.exists()
    {
        let path = messages_file(state_dir, session_id);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(bytes) = serde_json::to_vec(&list) {
            let _ = std::fs::write(path, bytes);
        }
    }
}

pub fn get_messages(state_dir: &Path, session_id: &str) -> Vec<Value> {
    let k = key_for(state_dir, session_id);
    if let Ok(mut map) = hub().messages.lock() {
        if let Some(list) = map.get(&k) {
            return list.clone();
        }
        if let Ok(raw) = std::fs::read_to_string(messages_file(state_dir, session_id))
            && let Ok(loaded) = serde_json::from_str::<Vec<Value>>(&raw)
        {
            map.insert(k, loaded.clone());
            return loaded;
        }
    }
    Vec::new()
}

pub fn sse_response(state_dir: PathBuf, session_id: String) -> Response {
    let target = key_for(&state_dir, &session_id);
    let rx = hub().tx.subscribe();
    let (epoch, seq) = current_boundary(&state_dir, &session_id);
    let pending = super::native_agent_approvals::list_pending(&session_id);
    let busy = super::native_agent_turn::is_busy(&session_id);
    let replay_frame = json!({
        "type": "agent.replay",
        "data": { "reset": true, "epoch": epoch, "seq": seq },
    });
    let init_frame = json!({
        "type": "agent.state",
        "data": {
            "sessionID": session_id,
            "pending": pending,
            "paused": "",
            "busy": busy,
        }
    });
    let init_bytes = Bytes::from(format!(
        ": connected\n\ndata: {replay_frame}\n\ndata: {init_frame}\n\n"
    ));
    let initial = futures_util::stream::once(async move {
        Ok::<_, std::convert::Infallible>(init_bytes)
    });
    let live = futures_util::stream::unfold((rx, state_dir, session_id), move |(mut rx, state_dir, session_id)| {
        let target = target.clone();
        async move {
            loop {
                match rx.recv().await {
                    Ok(ev) if target.ends_with("::") || ev.session_id == target => {
                        let frame = format!("id: {}\ndata: {}\n\n", ev.sse_id, ev.payload);
                        return Some((Ok::<_, std::convert::Infallible>(Bytes::from(frame)), (rx, state_dir, session_id)));
                    }
                    Ok(_) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let (ep, seq) = current_boundary(&state_dir, &session_id);
                        let replay = json!({
                            "type": "agent.replay",
                            "data": { "reset": true, "epoch": ep, "seq": seq },
                        });
                        let frame = format!("data: {replay}\n\n");
                        return Some((Ok::<_, std::convert::Infallible>(Bytes::from(frame)), (rx, state_dir, session_id)));
                    }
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

pub fn project_message(m: Value) -> Value {
    if matches!(
        m.get("type").and_then(Value::as_str),
        Some("idle" | "agent-switched")
    ) {
        return m;
    }
    let mid = m.get("id").cloned().unwrap_or(json!(""));
    let role = m
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("assistant");
    let text = m
        .get("text")
        .or_else(|| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let ts = m
        .get("time")
        .or_else(|| m.get("createdAt"))
        .or_else(|| m.get("at"))
        .cloned()
        .unwrap_or(json!(0));
    let content = match m.get("content") {
        Some(Value::Array(arr)) if !arr.is_empty() => Value::Array(arr.clone()),
        _ => json!([{ "type": "text", "text": text }]),
    };
    let mut out = json!({
        "id": mid,
        "type": if role == "user" { "user" } else { "assistant" },
        "text": text,
        "content": content,
        "info": { "id": mid, "role": role, "time": ts },
        "parts": [{ "type": "text", "text": text }],
    });
    if let Some(obj) = out.as_object_mut() {
        if m.get("error").and_then(Value::as_bool) == Some(true) {
            obj.insert("error".into(), json!(true));
        }
        for key in ["files", "skills"] {
            if let Some(val) = m.get(key) {
                obj.insert(key.into(), val.clone());
            }
        }
    }
    out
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
pub(super) fn subscribe_test() -> broadcast::Receiver<AgentEvent> {
    hub().tx.subscribe()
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

        let mut rx = hub().tx.subscribe();
        let (ep0, s0) = current_boundary(dir, "s-seq-test");
        assert!(!ep0.is_empty());
        publish(dir, "s-seq-test", "agent.state", json!({ "ok": true }));
        let (ep1, s1) = current_boundary(dir, "s-seq-test");
        assert_eq!(ep0, ep1);
        assert_eq!(s1, s0 + 1);
        let ev = rx.try_recv().unwrap();
        assert_eq!(ev.sse_id, format!("{ep1}:{s1}"));
        let parsed: Value = serde_json::from_str(&ev.payload).unwrap();
        assert_eq!(parsed["controller"]["epoch"], ep1);
        assert_eq!(parsed["controller"]["seq"], s1);

        let idle_failed = json!({
            "id": "m-fail",
            "type": "idle",
            "outcome": "failed",
            "error": { "message": "Selected route 'surfshark' is disabled" },
        });
        assert_eq!(project_message(idle_failed.clone()), idle_failed);

        let switched = json!({ "id": "m-sw", "type": "agent-switched", "agent": "polygate-plan" });
        assert_eq!(project_message(switched.clone()), switched);

        let legacy = json!({
            "id": "m-old",
            "type": "assistant",
            "role": "assistant",
            "text": "Agent error: boom",
            "error": true,
        });
        let proj = project_message(legacy);
        assert_eq!(proj["type"], "assistant");
        assert_eq!(proj["error"], true);
        assert_eq!(proj["text"], "Agent error: boom");
    }
}
