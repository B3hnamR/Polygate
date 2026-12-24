//! Per-session Agent prompt inbox queue, serialized turn mutex, and tool-part
//! builder (split out to keep `native_agent_turn.rs` well under 1,000 lines).
use super::native_agent_events;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Debug)]
pub struct QueuedPrompt {
    pub id: String,
    pub text: String,
    pub model: Option<String>,
    pub folder: Option<String>,
    pub mode: Option<String>,
    pub files: Value,
    pub skills: Value,
}

fn inbox_map() -> &'static Mutex<HashMap<String, Vec<QueuedPrompt>>> {
    static MAP: OnceLock<Mutex<HashMap<String, Vec<QueuedPrompt>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn turn_locks() -> &'static Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>> {
    static MAP: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Returns the per-session async mutex ensuring only one turn runs at a time per session.
pub fn session_turn_lock(session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut map = turn_locks().lock().unwrap_or_else(|e| e.into_inner());
    map.entry(session_id.to_owned())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

pub fn enqueue(state_dir: &Path, session_id: &str, item: QueuedPrompt) {
    let inbox_id = item.id.clone();
    let payload = json!({
        "text": item.text,
        "files": item.files,
        "skills": item.skills,
    });
    if let Ok(mut map) = inbox_map().lock() {
        map.entry(session_id.to_owned()).or_default().push(item);
    }
    native_agent_events::publish(
        state_dir,
        session_id,
        "session.inbox.enqueued",
        json!({
            "sessionID": session_id,
            "inboxID": inbox_id,
            "item": {
                "type": "user",
                "delivery": "queue",
                "payload": payload,
            }
        }),
    );
}

pub fn list_inbox(session_id: &str) -> Vec<Value> {
    inbox_map()
        .lock()
        .ok()
        .and_then(|map| {
            map.get(session_id).map(|items| {
                items
                    .iter()
                    .map(|q| {
                        json!({
                            "id": q.id,
                            "type": "user",
                            "delivery": "queue",
                            "payload": {
                                "text": q.text,
                                "files": q.files,
                                "skills": q.skills,
                            }
                        })
                    })
                    .collect()
            })
        })
        .unwrap_or_default()
}

pub fn take_next(session_id: &str) -> Option<QueuedPrompt> {
    let mut map = inbox_map().lock().ok()?;
    let list = map.get_mut(session_id)?;
    if list.is_empty() {
        return None;
    }
    let next = list.remove(0);
    if list.is_empty() {
        map.remove(session_id);
    }
    Some(next)
}

pub fn cancel_item(state_dir: &Path, session_id: &str, inbox_id: &str) -> bool {
    let removed = inbox_map()
        .lock()
        .ok()
        .is_some_and(|mut map| {
            let Some(list) = map.get_mut(session_id) else {
                return false;
            };
            let before = list.len();
            list.retain(|q| q.id != inbox_id);
            let changed = list.len() != before;
            if list.is_empty() {
                map.remove(session_id);
            }
            changed
        });
    if removed {
        native_agent_events::publish(
            state_dir,
            session_id,
            "session.inbox.cancelled",
            json!({ "sessionID": session_id, "inboxID": inbox_id }),
        );
    }
    removed
}

pub fn take_item_for_steer(
    state_dir: &Path,
    session_id: &str,
    inbox_id: &str,
) -> Option<QueuedPrompt> {
    let item = {
        let mut map = inbox_map().lock().ok()?;
        let list = map.get_mut(session_id)?;
        let pos = list.iter().position(|q| q.id == inbox_id)?;
        let item = list.remove(pos);
        if list.is_empty() {
            map.remove(session_id);
        }
        item
    };
    native_agent_events::publish(
        state_dir,
        session_id,
        "session.inbox.delivery.changed",
        json!({ "sessionID": session_id, "inboxID": inbox_id, "delivery": "steer" }),
    );
    Some(item)
}

/// Builds a `fromHistory`-compatible user message object.
pub fn build_user_message(id: &str, text: &str, files: &Value, skills: &Value, at: u64) -> Value {
    let mut msg = json!({
        "id": id,
        "type": "user",
        "role": "user",
        "text": text,
        "createdAt": at,
    });
    if let Some(obj) = msg.as_object_mut() {
        if files.as_array().is_some_and(|a| !a.is_empty()) {
            obj.insert("files".into(), files.clone());
        }
        if skills.as_array().is_some_and(|a| !a.is_empty()) {
            obj.insert("skills".into(), skills.clone());
        }
    }
    msg
}

/// Builds a `fromHistory`-compatible tool content block so tool steps survive reload.
pub fn build_tool_content_part(
    call_id: &str,
    tool_name: &str,
    args: &Value,
    ok: bool,
    payload: &str,
) -> Value {
    let mut state = json!({
        "status": if ok { "completed" } else { "error" },
        "input": args,
        "content": [{ "type": "text", "text": payload }],
    });
    if !ok && let Some(obj) = state.as_object_mut() {
        obj.insert("error".into(), json!(payload));
    }
    json!({
        "type": "tool",
        "id": call_id,
        "name": tool_name,
        "state": state,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str, text: &str) -> QueuedPrompt {
        QueuedPrompt {
            id: id.to_owned(),
            text: text.to_owned(),
            model: None,
            folder: None,
            mode: Some("full".to_owned()),
            files: json!([]),
            skills: json!([]),
        }
    }

    #[test]
    fn enqueue_list_cancel_steer_and_fifo_take_next() {
        let dir = Path::new("agent-inbox-test");
        let sid = "s-inbox-unit-1";
        enqueue(dir, sid, sample("q1", "first"));
        enqueue(dir, sid, sample("q2", "second"));
        enqueue(dir, sid, sample("q3", "third"));

        let listed = list_inbox(sid);
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0]["id"], "q1");
        assert_eq!(listed[0]["delivery"], "queue");
        assert_eq!(listed[0]["payload"]["text"], "first");

        assert!(cancel_item(dir, sid, "q2"));
        assert!(!cancel_item(dir, sid, "missing"));

        let steered = take_item_for_steer(dir, sid, "q3").unwrap();
        assert_eq!(steered.text, "third");

        let fifo = take_next(sid).unwrap();
        assert_eq!(fifo.id, "q1");
        assert!(take_next(sid).is_none());
        assert!(list_inbox(sid).is_empty());
    }
}
