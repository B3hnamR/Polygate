//! MCP hub policy and server response parsing. Transport credentials stay with the caller.
mod access;
mod batch;
mod builtins;
mod client;
mod decode;
mod dispatch;
mod editor;
mod events;
mod lifecycle;
mod names;
mod pending;
mod protocol;
mod route;
mod sessions;
mod stream;
mod stream_bridge;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Builtin {
        query: builtins::Query,
    },
    Editor {
        edit: editor::Edit,
    },
    Dispatch {
        target: dispatch::Target,
    },
    Access {
        identity: access::Identity,
    },
    Visible {
        grants: access::Grants,
    },
    Pending {
        command: pending::Command,
    },
    Lifecycle {
        snapshot: lifecycle::Snapshot,
    },
    Client {
        command: client::Command,
    },
    Route {
        routes: Vec<route::Route>,
        selected: String,
        pin: String,
    },
    Event {
        block: String,
    },
    Batch {
        batch: bool,
        count: usize,
        rows: Vec<batch::Envelope>,
    },
    Initialize {
        asked: String,
        scope: String,
        version: String,
    },
    Session {
        action: sessions::Action,
        owner: String,
        id: String,
        now: u64,
    },
    Names {
        rows: Vec<[String; 3]>,
    },
}
fn convert(input: &[u8]) -> Option<Vec<u8>> {
    match serde_json::from_slice(input).ok()? {
        Request::Builtin { query } => serde_json::to_vec(&builtins::project(query)).ok(),
        Request::Editor { edit } => serde_json::to_vec(&editor::plan(edit)).ok(),
        Request::Dispatch { target } => serde_json::to_vec(&dispatch::resolve(target)).ok(),
        Request::Access { identity } => serde_json::to_vec(access::check(identity)).ok(),
        Request::Visible { grants } => serde_json::to_vec(&access::visible(grants)).ok(),
        Request::Pending { command } => pending::update(command),
        Request::Lifecycle { snapshot } => serde_json::to_vec(lifecycle::action(snapshot)).ok(),
        Request::Client { command } => serde_json::to_vec(&client::plan(command)).ok(),
        Request::Route {
            routes,
            selected,
            pin,
        } => serde_json::to_vec(route::select(&routes, &selected, &pin)).ok(),
        Request::Event { block } => serde_json::to_vec(&events::event(&block)).ok(),
        Request::Batch { batch, count, rows } => {
            serde_json::to_vec(&batch::plan(batch, count, &rows)?).ok()
        }
        Request::Initialize {
            asked,
            scope,
            version,
        } => serde_json::to_vec(&protocol::initialize(&asked, &scope, &version)).ok(),
        Request::Session {
            action,
            owner,
            id,
            now,
        } => sessions::update(action, &owner, &id, now),
        Request::Names { rows } => serde_json::to_vec(&names::assign(&rows)).ok(),
    }
}

/// # Safety
/// Caller retains separate readable input and writable output until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mcp_v1(input: *const u8, len: u64, out: *mut u8, capacity: u64) -> i32 {
    // Session and pending mutations fit 38 bytes (UUID or integer pair). Reject smaller
    // output buffers before changing the registry to prevent a replay on resize.
    if capacity < 38 {
        return -38;
    }
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}
