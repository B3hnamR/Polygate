//! Soft rotation for clean (probe-passing) refusals of large requests.
use super::{NodeRole, StandaloneState, log_event, now_ms, promote_next_active_locked, runtime};

/// A small probe can pass while a large/tool-heavy request is refused with a clean 429.
/// Rotate that exit out of the primary slot and move it to the back of the bench so the
/// next request does not repeat the same slow refusal, without killing its live tunnel.
pub fn record_clean_refusal(state: &StandaloneState, region: &str) {
    if let Some(message) = rotate_clean_refusal_inner(region) {
        log_event(state, "info", message);
    }
}

pub(super) fn rotate_clean_refusal_inner(region: &str) -> Option<String> {
    let mut rt = runtime().lock().ok()?;
    if !rt.running {
        return None;
    }
    let now = now_ms();
    if rt.active.as_deref() != Some(region) {
        if let Some(pos) = rt.standby.iter().position(|id| id == region) {
            rt.standby.remove(pos);
            rt.standby.push_back(region.to_owned());
            if let Some(node) = rt.nodes.get_mut(region) {
                node.note = "Large request refused · moved back in bench".to_owned();
                node.updated_at = now;
            }
        }
        return None;
    }
    if rt.standby.is_empty() {
        if let Some(node) = rt.nodes.get_mut(region) {
            node.note = "Large request refused · no standby to swap".to_owned();
            node.updated_at = now;
        }
        return None;
    }
    let old = region.to_owned();
    rt.active = None;
    rt.standby.retain(|id| id != &old);
    if let Some(node) = rt.nodes.get_mut(&old) {
        node.role = NodeRole::Standby;
        node.note = "Large request refused · moved back in bench".to_owned();
        node.updated_at = now;
    }
    promote_next_active_locked(&mut rt);
    if rt.active.is_none() {
        if let Some(node) = rt.nodes.get_mut(&old) {
            node.role = NodeRole::Active;
        }
        rt.active = Some(old);
        return None;
    }
    rt.standby.push_back(old.clone());
    rt.rotations = rt.rotations.saturating_add(1);
    rt.last_action = format!("Rotated away from {old} after clean refusal");
    Some(format!(
        "{region} passed probe but refused a large request · moving it back in the bench"
    ))
}
