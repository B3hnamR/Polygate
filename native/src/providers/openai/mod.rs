//! Compatible discovery receives request-local IDs, never provider strings.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Deserialize)]
struct Entry {
    key: usize,
    units: usize,
}

#[derive(Deserialize)]
struct Discovery {
    id: u64,
    detect: bool,
    rows: Vec<Option<Entry>>,
    selected: Vec<usize>,
    manual: Vec<usize>,
}

#[derive(Serialize, Debug, Default, PartialEq)]
struct Plan {
    rows: Vec<usize>,
    manual: Vec<usize>,
}

impl Discovery {
    fn plan(&self) -> Plan {
        let allow: HashSet<_> = self.selected.iter().copied().collect();
        let mut seen = HashSet::new();
        let mut plan = Plan::default();
        for (i, row) in self.rows.iter().enumerate() {
            let Some(entry) = row else { continue };
            if self.detect {
                // Model picker counts JavaScript UTF-16 units. Refresh keeps longer IDs.
                if entry.units < 200 && seen.insert(entry.key) {
                    plan.rows.push(i);
                }
            } else if allow.is_empty() || allow.contains(&entry.key) {
                // Keep duplicate positions so the last metadata record wins downstream.
                seen.insert(entry.key);
                plan.rows.push(i);
            }
        }
        if !self.detect {
            for (i, &key) in self.manual.iter().enumerate() {
                if seen.insert(key) {
                    plan.manual.push(i);
                }
            }
        }
        plan
    }
}

pub(crate) fn reply(frame: &str) -> std::io::Result<String> {
    let request: Discovery = serde_json::from_str(frame)
        .map_err(|_| std::io::Error::other("Invalid compatible discovery frame"))?;
    let result = serde_json::to_string(&request.plan()).map_err(std::io::Error::other)?;
    Ok(format!("C{} {result}\n", request.id))
}

#[cfg(test)]
mod tests;
