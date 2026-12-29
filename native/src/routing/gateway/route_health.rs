//! Inference delivery health. A provider refusal is evidence of delivery.
//! Background lookups and cancelled dispatches never call this hook.
use super::native_route_dispatch::RouteSendOutcome;
use serde_json::{Value, json};
use std::path::Path;

#[path = "route_reasons.rs"]
mod reasons;
pub(super) use reasons::explain_limit;

fn route<'a>(s: &'a Value, id: &str) -> Option<&'a Value> {
    s["routes"].as_array()?.iter().find(|r| r["id"] == id)
}

fn same_exit(old: &Value, row: &Value) -> bool {
    ["kind", "url", "token", "only", "enabled", "paused"]
        .iter()
        .all(|k| old[*k] == row[*k])
}

fn transition(row: &mut Value, delivered: bool, standby: bool, now: u64, ms: u64) {
    if delivered {
        row["status"] = json!("healthy");
        row["latency"] = json!(ms);
        row["failures"] = json!(0);
        row["opened"] = json!(0);
        row["cooldownUntil"] = json!(0);
        return;
    }
    row["status"] = json!("Connection failed");
    let failures = row["failures"]
        .as_u64()
        .unwrap_or_default()
        .saturating_add(1);
    row["failures"] = json!(if failures >= 3 { 0 } else { failures });
    if failures >= 3 && standby {
        let opened = row["opened"].as_u64().unwrap_or_default();
        let duration = (30_000u64 << opened.min(4)).min(300_000);
        row["opened"] = json!(opened.saturating_add(1));
        row["cooldownUntil"] = json!(now.saturating_add(duration));
    }
}

pub(super) struct Delivery<'a> {
    pub root: &'a Path,
    pub snapshot: &'a Value,
    pub id: &'a str,
    pub standby: Option<&'a str>,
    pub now: u64,
    pub ms: u64,
}

impl Delivery<'_> {
    pub fn record(
        self,
        outcome: &RouteSendOutcome,
        http_status: u16,
        events: &super::native_diagnostics::EventLogbook,
    ) {
        let Some(old) = route(self.snapshot, self.id) else {
            return;
        };
        if !matches!(old["kind"].as_str(), Some("direct" | "proxy" | "relay"))
            || old["ephemeral"] == true
            || self.id == "proxy-pool"
            || super::native_exit_resolver::exit_group_of(self.snapshot, self.id).is_some()
        {
            return;
        }
        let delivered = match outcome {
            RouteSendOutcome::RelayError { .. } => return,
            RouteSendOutcome::Failed { .. } if http_status == 0 => false,
            _ if http_status > 0 => true,
            _ => return,
        };
        // Avoid rewriting the encrypted vault on every healthy request.
        if delivered
            && old["status"] == "healthy"
            && ["failures", "opened", "cooldownUntil"]
                .iter()
                .all(|k| old[*k].as_u64().unwrap_or_default() == 0)
        {
            return;
        }
        let result = crate::storage::update_settings(self.root, |s| {
            let standby = s["failover"] != false
                && self.standby.is_some_and(|id| {
                    let (Some(before), Some(after)) = (route(self.snapshot, id), route(s, id))
                    else {
                        return false;
                    };
                    id != self.id
                        && same_exit(before, after)
                        && after["enabled"] != false
                        && after["paused"] != true
                        && after["ephemeral"] != true
                        && after["cooldownUntil"].as_u64().unwrap_or_default() <= self.now
                });
            let row = s["routes"]
                .as_array_mut()
                .and_then(|a| a.iter_mut().find(|r| r["id"] == self.id))
                .ok_or(())?;
            if !same_exit(old, row) || row["cooldownUntil"].as_u64().unwrap_or_default() > self.now
            {
                return Err(());
            }
            transition(row, delivered, standby, self.now, self.ms);
            if let RouteSendOutcome::Failed { message, .. } = outcome
                && !delivered
            {
                let plain = reasons::network(message, row["kind"] == "relay");
                row["status"] = json!(plain);
                if row["cooldownUntil"].as_u64().unwrap_or_default() > self.now {
                    let name = row["name"].as_str().unwrap_or(self.id);
                    return Ok(Some(format!(
                        "{name} is paused. {}",
                        super::native_diagnostics::redact(message)
                    )));
                }
            }
            Ok(None)
        });
        if let Ok(Ok(Some(message))) = result {
            events.record("routes", message, 502);
        }
    }
}

#[test]
fn circuit_requires_a_standby_and_caps_repeated_cooldowns() {
    let mut row = json!({"exhaustedUntil":42});
    for _ in 0..3 {
        transition(&mut row, false, false, 0, 0);
    }
    assert!(row.get("cooldownUntil").is_none());
    assert_eq!(row["failures"], 0);
    let mut now = 1000;
    for (index, wait) in [30000, 60000, 120000, 240000, 300000, 300000]
        .into_iter()
        .enumerate()
    {
        for n in 1..=2 {
            transition(&mut row, false, true, now, 0);
            assert_eq!(row["failures"], n);
            assert!(row["cooldownUntil"].as_u64().unwrap_or_default() <= now);
        }
        transition(&mut row, false, true, now, 0);
        assert_eq!(row["opened"], index + 1);
        now += wait;
        assert_eq!(row["cooldownUntil"], now);
    }
    transition(&mut row, true, true, now, 127);
    assert_eq!(row["opened"], 0);
    assert_eq!(row["cooldownUntil"], 0);
    assert_eq!(row["exhaustedUntil"], 42);
    assert_eq!(row["latency"], 127);
}
