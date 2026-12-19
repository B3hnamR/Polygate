//! Client sessions are advisory. Each operation still requires independent key checks.
use serde::Deserialize;
use std::collections::VecDeque;
use std::sync::Mutex;
use uuid::Uuid;

const MAX: usize = 2000;
const DAY: u64 = 86_400_000;

struct Entry {
    id: Uuid,
    owner: String,
    last: u64,
}
static SESSIONS: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub(super) enum Action {
    Open,
    Touch,
    Close,
}

fn apply(
    entries: &mut VecDeque<Entry>,
    action: Action,
    owner: &str,
    id: &str,
    now: u64,
) -> Option<String> {
    if matches!(action, Action::Open) {
        if entries.len() >= MAX {
            entries.retain(|entry| now.saturating_sub(entry.last) <= DAY);
            while entries.len() >= MAX {
                entries.pop_front();
            }
        }
        let id = Uuid::new_v4();
        entries.push_back(Entry {
            id,
            owner: owner.to_owned(),
            last: now,
        });
        return Some(id.to_string());
    }
    let parsed = Uuid::parse_str(id).ok()?;
    if parsed.to_string() != id {
        return None;
    }
    let index = entries
        .iter()
        .position(|entry| entry.id == parsed && entry.owner == owner)?;
    if matches!(action, Action::Touch) {
        entries[index].last = now
    } else {
        entries.remove(index);
    }
    Some(id.to_owned())
}

pub(super) fn update(action: Action, owner: &str, id: &str, now: u64) -> Option<Vec<u8>> {
    let mut entries = SESSIONS.lock().ok()?;
    let result = apply(&mut entries, action, owner, id, now);
    serde_json::to_vec(&result).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_and_scoped() {
        let mut entries = VecDeque::new();
        let id = apply(&mut entries, Action::Open, "a", "", 0).unwrap();
        assert_eq!(apply(&mut entries, Action::Close, "b", &id, 10), None);
        assert!(apply(&mut entries, Action::Touch, "a", &id, 10).is_some());
        for _ in 1..MAX {
            apply(&mut entries, Action::Open, "a", "", DAY);
        }
        apply(&mut entries, Action::Open, "a", "", DAY + 11);
        assert_eq!(entries.len(), MAX);
        assert_eq!(apply(&mut entries, Action::Touch, "a", &id, DAY + 12), None);
    }
}
