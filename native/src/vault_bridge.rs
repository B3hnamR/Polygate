//! Synchronous worker boundary. No runtime, process or network startup per save.
#[path = "dashboard/admin_policy.rs"]
mod admin_policy;
#[path = "agent/mod.rs"]
mod agent;
#[path = "storage/backup_policy.rs"]
mod backup_policy;
#[path = "routing/browser_policy.rs"]
mod browser_policy;
#[path = "providers/catalog_bridge.rs"]
mod catalog_bridge;
#[path = "gateway/checklist_policy.rs"]
mod checklist_policy;
/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_checklist_policy_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(checklist_policy::convert, input, len, out, capacity) }
}


#[path = "gateway/checks_policy.rs"]
mod checks_policy;
#[path = "providers/openai/chat.rs"]
mod compatible_chat;
#[path = "providers/openai/error.rs"]
mod compatible_error;
#[path = "providers/openai/limits.rs"]
mod compatible_limits;
#[path = "providers/openai/refusal.rs"]
mod compatible_refusal;
#[path = "storage/retired.rs"]
mod retired;
#[path = "storage/crypto.rs"]
mod crypto;
#[path = "dashboard/auth_policy.rs"]
mod dashboard_auth_policy;
#[path = "dashboard/session.rs"]
mod dashboard_session;
#[path = "dashboard/throttle.rs"]
mod dashboard_throttle;
#[path = "providers/deepai/identity.rs"]
mod deepai_identity;
#[path = "providers/deepai/policy.rs"]
mod deepai_policy;
#[path = "providers/deepai/proxy_policy.rs"]
mod deepai_proxy_policy;
#[path = "gateway/diagnostics_policy.rs"]
mod diagnostics_policy;
#[path = "gateway/edge_policy.rs"]
mod edge_policy;
#[path = "routing/eligibility.rs"]
mod eligibility;
#[path = "providers/openai/envelope.rs"]
mod envelope;
#[path = "routing/exit_policy.rs"]
mod exit_policy;
#[path = "gateway/explain_policy.rs"]
mod explain_policy;
#[path = "storage/files.rs"]
mod files;
#[path = "providers/freebuff/mod.rs"]
mod freebuff;
#[path = "storage/kdf_crypto.rs"]
mod kdf_crypto;
#[path = "dashboard/keys_policy.rs"]
mod keys_policy;
#[path = "providers/kilo.rs"]
mod kilo_policy;
#[path = "storage/layout.rs"]
mod layout;
#[path = "dashboard/logbook_policy.rs"]
mod logbook_policy;
#[path = "mcp/mod.rs"]
mod mcp;
#[path = "providers/messages/mod.rs"]
mod messages_bridge;
#[path = "routing/network.rs"]
mod network_route;
#[path = "providers/opencode/bridge_policy.rs"]
mod opencode_bridge_policy;
#[path = "providers/opencode/identity_policy.rs"]
mod opencode_identity_policy;
#[path = "providers/opencode/js.rs"]
mod opencode_js;
#[path = "providers/opencode/server_policy.rs"]
mod opencode_server_policy;
#[path = "routing/order_bridge.rs"]
mod order_bridge;
#[path = "providers/payload_bridge.rs"]
mod payload_bridge;
#[path = "routing/plan_policy.rs"]
mod plan_policy;
#[path = "providers/bridge.rs"]
mod provider_bridge;
#[path = "providers/schedule.rs"]
mod provider_schedule;
#[path = "providers/qwenwork/generator_policy.rs"]
mod qwenwork_generator_policy;
#[path = "providers/qwenwork/policy.rs"]
mod qwenwork_policy;
#[path = "providers/qwenwork/quota.rs"]
mod qwenwork_quota;
#[path = "routing/rank.rs"]
mod rank;
#[path = "gateway/toolargs_policy.rs"]
mod toolargs_policy;
#[path = "storage/vault.rs"]
mod vault;
#[path = "storage/vault_write.rs"]
mod vault_write;
#[path = "providers/workbuddy/balance.rs"]
mod workbuddy_balance;
#[path = "providers/workbuddy/policy.rs"]
mod workbuddy_policy;
#[path = "providers/zai/claims_policy.rs"]
mod zai_claims_policy;
#[path = "providers/zai/generator_policy.rs"]
mod zai_generator_policy;
#[path = "providers/zai/import_policy.rs"]
mod zai_import_policy;
#[path = "providers/zai/mail_policy.rs"]
mod zai_mail_policy;
#[path = "providers/zai/policy.rs"]
mod zai_policy;

use files::{directory, regular};
use serde::Deserialize;
use std::{io, path::Path, slice, str, sync::Mutex};

static WRITER: Mutex<()> = Mutex::new(());

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Save { settings: serde_json::Value },
    Snapshot { stamp: u64 },
}

fn apply(root: &Path, bytes: &[u8]) -> io::Result<()> {
    if !root.is_absolute() {
        return Err(crypto::corrupt());
    }
    let _guard = WRITER.lock().map_err(|_| crypto::corrupt())?;
    let master = vault_write::master(root)?;
    let key = crypto::derive(&master, "vault-bridge/v1");
    let plain = crypto::open(key.as_ref(), bytes.to_vec())?;
    let request: Request = serde_json::from_slice(&plain).map_err(|_| crypto::corrupt())?;
    match request {
        Request::Save { settings } => vault_write::save(root, settings),
        Request::Snapshot { stamp } => vault_write::snapshot(root, stamp),
    }
}

fn status(result: io::Result<()>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => match e.kind() {
            io::ErrorKind::InvalidData => 1,
            io::ErrorKind::AlreadyExists => 2,
            io::ErrorKind::PermissionDenied => 3,
            _ => 4,
        },
    }
}

/// # Safety
/// Both pointers must reference readable, immutable buffers of the indicated
/// byte length for the call. Neither pointer is retained across the return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_vault_commit_v1(
    path: *const u8,
    path_len: u64,
    packet: *const u8,
    packet_len: u64,
) -> i32 {
    if path.is_null()
        || packet.is_null()
        || path_len == 0
        || packet_len < 28
        || path_len > isize::MAX as u64
        || packet_len > isize::MAX as u64
    {
        return 1;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: caller provides the two borrowed buffers described above.
        let (root, bytes) = unsafe {
            (
                slice::from_raw_parts(path, path_len as usize),
                slice::from_raw_parts(packet, packet_len as usize),
            )
        };
        let Ok(root) = str::from_utf8(root) else {
            return 1;
        };
        status(apply(Path::new(root), bytes))
    })
    .unwrap_or(5)
}

#[cfg(test)]
mod vault_bridge_tests;
