//! Live permission approval registry for native Agent turns.
//! Pauses write/exec tool execution until `POST /admin/agent/session/approve` resolves
//! the pending request (or the turn is canceled / times out).
use super::native_agent_events;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::oneshot;
use uuid::Uuid;

struct PendingEntry {
    id: String,
    session_id: String,
    action: String,
    resources: Vec<String>,
    note: String,
    input: Value,
    scope: Vec<u8>,
    tx: Option<oneshot::Sender<String>>,
}

#[derive(Default)]
struct ApprovalHub {
    pending: HashMap<String, PendingEntry>,
    session_allows: HashMap<String, HashSet<Vec<u8>>>,
}

fn hub() -> &'static Mutex<ApprovalHub> {
    static HUB: OnceLock<Mutex<ApprovalHub>> = OnceLock::new();
    HUB.get_or_init(|| Mutex::new(ApprovalHub::default()))
}

/// Returns pending permission requests for a session, formatted for `agent.state` & `/admin/agent/session`.
pub fn list_pending(session_id: &str) -> Vec<Value> {
    let Ok(g) = hub().lock() else {
        return Vec::new();
    };
    g.pending
        .values()
        .filter(|e| session_id.is_empty() || e.session_id == session_id)
        .map(|e| {
            json!({
                "id": e.id,
                "action": e.action,
                "resources": e.resources,
                "note": e.note,
                "input": e.input,
            })
        })
        .collect()
}

/// Keep only a digest after approval, never the command or file contents.
fn scope_key(
    folder: &Path,
    tool: &str,
    action: &str,
    resources: &[String],
    input: &Value,
) -> Vec<u8> {
    let encoded = serde_json::to_vec(&(folder, tool, action, resources, input))
        .expect("validated UTF-8 workspace and JSON request");
    ring::digest::digest(&ring::digest::SHA256, &encoded)
        .as_ref()
        .to_vec()
}

pub fn forget_session(session_id: &str) {
    if let Ok(mut g) = hub().lock() {
        g.session_allows.remove(session_id);
        g.pending.retain(|_, entry| entry.session_id != session_id);
    }
}

/// Resolves a pending approval request by ID. Returns `true` if a live waiter was resumed.
pub fn resolve_approval(request_id: &str, decision: &str) -> bool {
    let Ok(mut g) = hub().lock() else {
        return false;
    };
    let Some(entry) = g.pending.remove(request_id) else {
        return false;
    };
    let Some(tx) = entry.tx else { return false };
    if tx.send(decision.to_owned()).is_err() {
        return false;
    }
    if matches!(decision, "session" | "always") {
        g.session_allows
            .entry(entry.session_id)
            .or_default()
            .insert(entry.scope);
    }
    true
}

/// Emits `permission.asked`, waits for user decision (up to 300s, polling `canceled`),
/// then emits `permission.replied` and returns the decision string.
#[allow(clippy::too_many_arguments)]
pub async fn request_approval(
    state_dir: &Path,
    session_id: &str,
    folder: &Path,
    tool: &str,
    action: &str,
    resources: Vec<String>,
    note: &str,
    input: Value,
    canceled: &AtomicBool,
) -> String {
    let scope = scope_key(folder, tool, action, &resources, &input);
    if hub().lock().is_ok_and(|g| {
        g.session_allows
            .get(session_id)
            .is_some_and(|set| set.contains(&scope))
    }) {
        return "session".to_owned();
    }
    let id = format!("perm-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let (tx, mut rx) = oneshot::channel::<String>();
    if let Ok(mut g) = hub().lock() {
        g.pending.insert(
            id.clone(),
            PendingEntry {
                id: id.clone(),
                session_id: session_id.to_owned(),
                action: action.to_owned(),
                resources: resources.clone(),
                note: note.to_owned(),
                input: input.clone(),
                scope,
                tx: Some(tx),
            },
        );
    }
    native_agent_events::publish(
        state_dir,
        session_id,
        "permission.asked",
        json!({
            "id": id,
            "sessionID": session_id,
            "action": action,
            "resources": resources,
            "note": note,
            "input": input,
        }),
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    let decision = loop {
        if canceled.load(Ordering::SeqCst) {
            break "deny".to_owned();
        }
        if tokio::time::Instant::now() >= deadline {
            break "deny".to_owned();
        }
        match tokio::time::timeout(Duration::from_millis(200), &mut rx).await {
            Ok(Ok(dec)) => break dec,
            Ok(Err(_)) => break "deny".to_owned(),
            Err(_) => continue,
        }
    };
    if let Ok(mut g) = hub().lock() {
        g.pending.remove(&id);
    }
    native_agent_events::publish(
        state_dir,
        session_id,
        "permission.replied",
        json!({
            "sessionID": session_id,
            "requestID": id,
            "decision": decision,
        }),
    );
    decision
}

#[test]
fn session_scope_covers_workspace_tool_target_and_input() {
    let key = |folder: &str, tool: &str, path: &str, value: &str| {
        scope_key(
            Path::new(folder),
            tool,
            "external_directory",
            &[path.into()],
            &json!({"input":value}),
        )
    };
    let approved = key("ws", "read", "a", "1");
    assert_eq!(approved, key("ws", "read", "a", "1"));
    assert_ne!(approved, key("ws2", "read", "a", "1"));
    assert_ne!(approved, key("ws", "list_dir", "a", "1"));
    assert_ne!(approved, key("ws", "read", "b", "1"));
    assert_ne!(approved, key("ws", "read", "a", "2"));
}

#[tokio::test]
async fn session_grant_reuses_only_exact_requests_and_expires_on_delete() {
    let dir = tempfile::tempdir().unwrap();
    let sid = "approval-scope-regression";
    let canceled = AtomicBool::new(false);
    let ask = |target: &str| {
        request_approval(
            dir.path(),
            sid,
            dir.path(),
            "read",
            "external_directory",
            vec![target.into()],
            "read",
            json!({}),
            &canceled,
        )
    };
    let respond = |decision: &'static str| async move {
        tokio::task::yield_now().await;
        let pending = list_pending(sid);
        assert_eq!(pending.len(), 1);
        assert!(resolve_approval(
            pending[0]["id"].as_str().unwrap(),
            decision
        ));
    };
    assert_eq!(tokio::join!(ask("a"), respond("session")).0, "session");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), ask("a"))
            .await
            .unwrap(),
        "session"
    );
    assert_eq!(tokio::join!(ask("b"), respond("deny")).0, "deny");
    forget_session(sid);
    assert_eq!(tokio::join!(ask("a"), respond("deny")).0, "deny");
}
