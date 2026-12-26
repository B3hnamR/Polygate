//! Per-session Agent prompt inbox queue, serialized turn mutex, and tool-part
//! builder (split out to keep `native_agent_turn.rs` well under 1,000 lines).
use super::native_agent_events;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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

fn active_cancels() -> &'static Mutex<HashMap<String, TurnCancel>> {
    static MAP: OnceLock<Mutex<HashMap<String, TurnCancel>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone)]
pub struct TurnCancel {
    pub flag: Arc<AtomicBool>,
    pub notify: Arc<tokio::sync::Notify>,
}

impl TurnCancel {
    pub fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn is_canceled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

pub struct ActiveTurnGuard {
    session_id: String,
    cancel: TurnCancel,
}

impl Drop for ActiveTurnGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = active_cancels().lock()
            && map
                .get(&self.session_id)
                .is_some_and(|cur| Arc::ptr_eq(&cur.flag, &self.cancel.flag))
        {
            map.remove(&self.session_id);
        }
    }
}

pub fn register_active_turn(session_id: &str) -> TurnCancel {
    let cancel = TurnCancel::new();
    if let Ok(mut map) = active_cancels().lock()
        && let Some(prev) = map.insert(session_id.to_owned(), cancel.clone())
    {
        prev.cancel();
    }
    cancel
}

pub fn active_turn_guard(session_id: String, cancel: TurnCancel) -> ActiveTurnGuard {
    ActiveTurnGuard { session_id, cancel }
}

/// Returns `true` if a live turn is currently executing for `session_id`.
pub fn is_busy(session_id: &str) -> bool {
    active_cancels()
        .lock()
        .ok()
        .is_some_and(|map| map.contains_key(session_id))
}

/// Signals any running turn for `session_id` to stop immediately.
pub fn cancel_session(session_id: &str) -> bool {
    if let Ok(map) = active_cancels().lock()
        && let Some(cancel) = map.get(session_id)
    {
        cancel.cancel();
        return true;
    }
    false
}

pub async fn wait_canceled(cancel: &TurnCancel) {
    loop {
        let notified = cancel.notify.notified();
        tokio::pin!(notified);
        if cancel.is_canceled() {
            return;
        }
        notified.await;
    }
}

pub async fn race_cancel<F: std::future::Future>(cancel: &TurnCancel, fut: F) -> Option<F::Output> {
    if cancel.is_canceled() {
        return None;
    }
    tokio::select! {
        biased;
        _ = wait_canceled(cancel) => None,
        out = fut => Some(out),
    }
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

/// Joins non-empty `text` parts from chronological turn parts, ignoring reasoning/tool blocks.
pub fn join_text_parts(parts: &[Value]) -> String {
    parts
        .iter()
        .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|p| p.get("text").and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Separates inline `<think>...</think>` blocks (case-insensitive, including unclosed trailing
/// `<think>...`) from visible assistant text. Returns `(clean_text, extracted_thinking)`.
pub fn split_inline_think(raw: &str) -> (String, String) {
    let open_tag = "<think>";
    let close_tag = "</think>";
    let lower = raw.to_ascii_lowercase();
    if !lower.contains(open_tag) {
        return (raw.to_owned(), String::new());
    }
    let mut visible = String::with_capacity(raw.len());
    let mut thinking = Vec::<String>::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(rel_open) = lower[pos..].find(open_tag) else {
            visible.push_str(&raw[pos..]);
            break;
        };
        let open_at = pos + rel_open;
        visible.push_str(&raw[pos..open_at]);
        let body_start = open_at + open_tag.len();
        if let Some(rel_close) = lower[body_start..].find(close_tag) {
            let close_at = body_start + rel_close;
            let chunk = raw[body_start..close_at].trim();
            if !chunk.is_empty() {
                thinking.push(chunk.to_owned());
            }
            pos = close_at + close_tag.len();
        } else {
            let chunk = raw[body_start..].trim();
            if !chunk.is_empty() {
                thinking.push(chunk.to_owned());
            }
            break;
        }
    }
    let clean = if visible.contains("\n\n\n") {
        let mut out = visible;
        while out.contains("\n\n\n") {
            out = out.replace("\n\n\n", "\n\n");
        }
        out.trim().to_owned()
    } else {
        visible.trim().to_owned()
    };
    (clean, thinking.join("\n"))
}

fn partial_tag_prefix_len(s: &str, tag: &str) -> usize {
    let sb = s.as_bytes();
    let tb = tag.as_bytes();
    let max_n = sb.len().min(tb.len().saturating_sub(1));
    for n in (1..=max_n).rev() {
        if sb[sb.len() - n..].eq_ignore_ascii_case(&tb[..n]) {
            return n;
        }
    }
    0
}

fn emit_part_delta(
    dir: &Path,
    session: &str,
    msg_id: &str,
    kind: &str,
    ord: usize,
    started: &AtomicBool,
    delta: &str,
) {
    if delta.is_empty() {
        return;
    }
    if !started.swap(true, Ordering::SeqCst) {
        native_agent_events::publish(
            dir,
            session,
            &format!("session.{kind}.started"),
            json!({ "sessionID": session, "assistantMessageID": msg_id, "ordinal": ord }),
        );
    }
    native_agent_events::publish(
        dir,
        session,
        &format!("session.{kind}.delta"),
        json!({ "sessionID": session, "assistantMessageID": msg_id, "ordinal": ord, "delta": delta }),
    );
}

/// Attaches live `on_reasoning` and `<think>`-aware `on_text` observers to `observer`.
/// Returns `(text_started, reasoning_started)` flags for cleanup on step retry/failure.
#[allow(clippy::too_many_arguments)]
pub(super) fn attach_turn_observers(
    observer: &mut super::native_reply::Observer,
    dir: PathBuf,
    session: String,
    msg_id: String,
    text_ord: usize,
    reasoning_ord: usize,
    canceled: Arc<AtomicBool>,
) -> (Arc<AtomicBool>, Arc<AtomicBool>) {
    let text_started = Arc::new(AtomicBool::new(false));
    let reasoning_started = Arc::new(AtomicBool::new(false));

    {
        let (dir, session, msg_id, stop, r_started) = (
            dir.clone(),
            session.clone(),
            msg_id.clone(),
            canceled.clone(),
            reasoning_started.clone(),
        );
        observer.on_reasoning = Some(Box::new(move |delta| {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            emit_part_delta(&dir, &session, &msg_id, "reasoning", reasoning_ord, &r_started, delta);
        }));
    }

    {
        let t_started = text_started.clone();
        let r_started = reasoning_started.clone();
        let mut pending = String::new();
        let mut in_think = false;
        observer.on_text = Some(Box::new(move |chunk| {
            if canceled.load(Ordering::SeqCst) {
                return;
            }
            pending.push_str(chunk);
            while !pending.is_empty() {
                let tag = if in_think { "</think>" } else { "<think>" };
                let lower = pending.to_ascii_lowercase();
                if let Some(at) = lower.find(tag) {
                    let before = pending[..at].to_owned();
                    pending.drain(..at + tag.len());
                    if in_think {
                        emit_part_delta(&dir, &session, &msg_id, "reasoning", reasoning_ord, &r_started, &before);
                    } else {
                        emit_part_delta(&dir, &session, &msg_id, "text", text_ord, &t_started, &before);
                    }
                    in_think = !in_think;
                    continue;
                }
                let hold = partial_tag_prefix_len(&pending, tag);
                let flush_len = pending.len() - hold;
                if flush_len == 0 {
                    break;
                }
                let head = pending[..flush_len].to_owned();
                pending.drain(..flush_len);
                if in_think {
                    emit_part_delta(&dir, &session, &msg_id, "reasoning", reasoning_ord, &r_started, &head);
                } else {
                    emit_part_delta(&dir, &session, &msg_id, "text", text_ord, &t_started, &head);
                }
            }
        }));
    }

    (text_started, reasoning_started)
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

    #[test]
    fn splits_inline_think_tags_and_joins_only_text_parts() {
        assert_eq!(
            split_inline_think("plain answer"),
            ("plain answer".into(), String::new())
        );
        assert_eq!(
            split_inline_think("<think>step 1</think>\n\nFinal reply"),
            ("Final reply".into(), "step 1".into())
        );
        assert_eq!(
            split_inline_think("A\n<THINK>one</THINK>\n\n<think>two</think>\nB"),
            ("A\n\nB".into(), "one\ntwo".into())
        );
        assert_eq!(
            split_inline_think("Start<think>unclosed reasoning"),
            ("Start".into(), "unclosed reasoning".into())
        );
        let parts = vec![
            json!({ "type": "reasoning", "text": "secret thought" }),
            json!({ "type": "text", "text": "first" }),
            json!({ "type": "tool", "id": "c1", "name": "read_file" }),
            json!({ "type": "text", "text": "second" }),
        ];
        assert_eq!(join_text_parts(&parts), "first\n\nsecond");
    }

    #[test]
    fn attach_turn_observers_routes_reasoning_and_split_think_tags() {
        let mut rx = native_agent_events::subscribe_test();
        let dir = Path::new("agent-obs-test");
        let sid = format!("s-obs-{}", uuid::Uuid::new_v4().simple());
        let mid = "m1".to_owned();
        let mut obs = super::super::native_reply::Observer::new(1, None);
        let (ts, rs) = attach_turn_observers(
            &mut obs,
            dir.to_path_buf(),
            sid.clone(),
            mid,
            0,
            0,
            Arc::new(AtomicBool::new(false)),
        );
        obs.on_reasoning.as_mut().unwrap()("api-thought ");
        let on_text = obs.on_text.as_mut().unwrap();
        on_text("Hello <thi");
        on_text("nk>inline-thought</th");
        on_text("ink>world");
        assert!(ts.load(Ordering::SeqCst));
        assert!(rs.load(Ordering::SeqCst));

        let mut text = String::new();
        let mut reasoning = String::new();
        while let Ok(ev) = rx.try_recv() {
            if !ev.session_id.ends_with(&format!("::{sid}")) {
                continue;
            }
            let doc: Value = serde_json::from_str(&ev.payload).unwrap();
            match doc["type"].as_str() {
                Some("session.text.delta") => text.push_str(doc["data"]["delta"].as_str().unwrap()),
                Some("session.reasoning.delta") => {
                    reasoning.push_str(doc["data"]["delta"].as_str().unwrap())
                }
                _ => {}
            }
        }
        assert_eq!(text, "Hello world");
        assert_eq!(reasoning, "api-thought inline-thought");
    }

    #[tokio::test]
    async fn race_cancel_interrupts_pending_future_immediately() {
        let sid = format!("sess-race-{}", uuid::Uuid::new_v4().simple());
        let cancel = register_active_turn(&sid);
        let guard = active_turn_guard(sid.clone(), cancel.clone());
        assert!(is_busy(&sid));

        let sid_bg = sid.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            assert!(cancel_session(&sid_bg));
        });

        let started = std::time::Instant::now();
        let res = race_cancel(&cancel, futures_util::future::pending::<()>()).await;
        assert!(res.is_none());
        assert!(started.elapsed() < std::time::Duration::from_millis(250));

        drop(guard);
        assert!(!is_busy(&sid));
        assert!(!cancel_session(&sid));
    }
}
