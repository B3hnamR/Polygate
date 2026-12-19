//! Pure model-check scheduling, provider sharing classification, and run note formatting.
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AutoCandidate {
    id: String,
    cooldown_until: f64,
    checked_at: f64,
    attempted_at: f64,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    IsShared {
        kind: String,
    },
    AutoCheckMinutes {
        own_minutes: Option<f64>,
        auto_probe: bool,
        kind: String,
        refresh_minutes: f64,
    },
    PickNextAutoCheck {
        minutes: f64,
        now: f64,
        candidates: Vec<AutoCandidate>,
    },
    FormatRunNote {
        halted: String,
        stopped: bool,
        done: usize,
        total: usize,
        limited: usize,
    },
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let result = match serde_json::from_slice::<Request>(input).ok()? {
        Request::IsShared { kind } => {
            let shared = matches!(kind.as_str(), "free" | "kilo" | "zai" | "freebuff");
            json!({ "shared": shared })
        }
        Request::AutoCheckMinutes {
            own_minutes,
            auto_probe,
            kind,
            refresh_minutes,
        } => {
            let minutes = match own_minutes {
                Some(m) => m,
                None if auto_probe && kind != "kilo" => refresh_minutes,
                None => 0.0,
            };
            json!({ "minutes": minutes })
        }
        Request::PickNextAutoCheck {
            minutes,
            now,
            candidates,
        } => {
            if !minutes.is_finite() || minutes == 0.0 {
                json!({ "id": Value::Null })
            } else {
                let due = now - minutes * 60_000.0;
                let mut eligible: Vec<AutoCandidate> = candidates
                    .into_iter()
                    .filter(|c| c.cooldown_until <= now && c.checked_at.max(c.attempted_at) < due)
                    .collect();
                eligible.sort_by(|a, b| a.checked_at.total_cmp(&b.checked_at));
                match eligible.into_iter().next() {
                    Some(c) => json!({ "id": c.id }),
                    None => json!({ "id": Value::Null }),
                }
            }
        }
        Request::FormatRunNote {
            halted,
            stopped,
            done,
            total,
            limited,
        } => {
            let own = if limited == 0 {
                String::new()
            } else if limited == 1 {
                "1 model has no allowance of its own left for now; the other models were still checked.".to_owned()
            } else {
                format!(
                    "{limited} models have no allowance of their own left for now; the other models were still checked."
                )
            };
            let head = if !halted.is_empty() {
                halted
            } else if stopped {
                format!("Stopped after {done} of {total}.")
            } else {
                String::new()
            };
            let parts: Vec<&str> = [head.as_str(), own.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect();
            if parts.is_empty() {
                json!({ "note": Value::Null })
            } else {
                json!({ "note": parts.join(" ") })
            }
        }
    };
    serde_json::to_vec(&result).ok()
}

/// # Safety
/// Caller keeps readable input and separate writable output live during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_checks_policy_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(v: Value) -> Value {
        serde_json::from_slice(&convert(&serde_json::to_vec(&v).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn picks_oldest_due_model_and_formats_run_note() {
        assert_eq!(
            eval(json!({"op":"is_shared","kind":"freebuff"}))["shared"],
            true
        );
        assert_eq!(
            eval(json!({"op":"is_shared","kind":"openai"}))["shared"],
            false
        );
        assert_eq!(
            eval(json!({
                "op": "auto_check_minutes",
                "own_minutes": null,
                "auto_probe": true,
                "kind": "kilo",
                "refresh_minutes": 60
            }))["minutes"],
            0.0
        );
        assert_eq!(
            eval(json!({
                "op": "pick_next_auto_check",
                "minutes": 60,
                "now": 7_200_000,
                "candidates": [
                    { "id": "a", "cooldown_until": 0, "checked_at": 2_000_000, "attempted_at": 0 },
                    { "id": "b", "cooldown_until": 0, "checked_at": 1_000_000, "attempted_at": 0 },
                    { "id": "c", "cooldown_until": 9_000_000, "checked_at": 0, "attempted_at": 0 }
                ]
            }))["id"],
            "b"
        );
        assert_eq!(
            eval(json!({
                "op": "format_run_note",
                "halted": "",
                "stopped": true,
                "done": 2,
                "total": 5,
                "limited": 1
            }))["note"],
            "Stopped after 2 of 5. 1 model has no allowance of its own left for now; the other models were still checked."
        );
    }
}
