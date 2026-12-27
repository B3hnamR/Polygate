//! Freebuff's local model policy and workspace prompt conversion.
mod auth_policy;
mod catalog;
mod catalog_cache;
#[cfg(test)]
mod catalog_tests;
mod device_policy;
mod economy;
mod lifecycle;
mod live_catalog;
mod pool_policy;
mod probe;
mod session;
mod signing;
mod stream;
pub(super) mod wire;
mod wire_args;
mod wire_to_client;
mod wire_to_official;
mod workspace_policy;
use serde::Deserialize;
use serde_json::{Value, json};

use stream::trim;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
#[allow(clippy::large_enum_variant)]
enum Request {
    Auth {
        command: auth_policy::Request,
    },
    Catalog {
        slot: String,
        command: catalog_cache::Command,
    },
    Session {
        row: Value,
        model: String,
        now: i64,
        ceiling: u64,
    },
    Economy {
        previous: Value,
        freebucks: Value,
        subscription: Value,
    },
    Lifecycle {
        command: lifecycle::Request,
    },
    Pool {
        command: pool_policy::Request,
    },
    Probe {
        snapshot: probe::Request,
    },
    Signing {
        command: signing::Request,
    },
    Device {
        command: device_policy::Request,
    },
    Workspace {
        command: workspace_policy::Request,
    },
    Frame {
        block: String,
        ids: Vec<String>,
    },
    Resolve {
        requested: String,
        chain: Vec<String>,
        now: i64,
    },
    List {
        now: i64,
        rows: Vec<Value>,
        prices: Value,
    },
    Prompt {
        messages: Vec<Value>,
    },
}

fn prompt(messages: &[Value]) -> String {
    let mut lines = Vec::new();
    for message in messages {
        let content = match &message["content"] {
            Value::String(s) => s.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|p| p["text"].as_str())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => continue,
        };
        if trim(&content).is_empty() {
            continue;
        }
        match message["role"].as_str() {
            Some(role @ ("system" | "assistant")) => lines.push(format!("[{role}]\n{content}")),
            _ => lines.push(content),
        }
    }
    if lines.is_empty() {
        "Hello".to_owned()
    } else {
        trim(&lines.join("\n\n")).to_owned()
    }
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice(input).ok()? {
        Request::Auth { command } => auth_policy::run(command),
        Request::Catalog { slot, command } => catalog_cache::run(slot, command)?,
        Request::Economy {
            previous,
            freebucks,
            subscription,
        } => economy::updates(previous, &freebucks, &subscription),
        Request::Lifecycle { command } => lifecycle::run(command),
        Request::Pool { command } => pool_policy::run(command),
        Request::Probe { snapshot } => probe::project(snapshot),
        Request::Signing { command } => signing::run(command),
        Request::Device { command } => device_policy::run(command),
        Request::Workspace { command } => workspace_policy::run(command),
        Request::Session {
            row,
            model,
            now,
            ceiling,
        } => session::project(&row, &model, now, ceiling),
        Request::Resolve {
            requested,
            chain,
            now,
        } => json!(catalog::resolve(&requested, &chain, now)),
        Request::List { now, rows, prices } => Value::Array(catalog::list(now, &rows, &prices)?),
        Request::Frame { block, mut ids } => {
            let frame = stream::block(&block, &mut ids);
            json!({"ids":ids,"thread":frame.thread,"error":frame.error,"done":frame.done,"output":frame.output})
        }
        Request::Prompt { messages } => json!(prompt(&messages)),
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_freebuff_policy_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // Mutations return booleans. Never replay a cooldown reservation on resize.
    if capacity < 5 {
        return -5;
    }
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}
