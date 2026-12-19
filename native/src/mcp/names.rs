//! Public MCP names use the existing six-character identifier suffix. All
//! names are assigned before caller-specific filtering, in server order.
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use std::collections::{HashMap, HashSet};

fn suffix(input: &str) -> String {
    let hash = digest(&SHA1_FOR_LEGACY_USE_ONLY, input.as_bytes());
    hash.as_ref()[..3]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn base(server: &str, tool: &str) -> String {
    // Match the worker's non-Unicode JS regex: one underscore per UTF-16 unit.
    let normalized: String = format!("{server}__{tool}")
        .encode_utf16()
        .map(|unit| {
            let c = char::from_u32(u32::from(unit)).unwrap_or('_');
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if normalized.len() <= 64 {
        normalized
    } else {
        format!("{}_{}", &normalized[..57], suffix(&normalized))
    }
}

pub(super) fn assign(rows: &[[String; 3]]) -> Vec<String> {
    let mut used = HashSet::new();
    let mut names: HashMap<(&str, &str), String> = HashMap::new();
    let mut result = Vec::with_capacity(rows.len());
    for [id, server, tool] in rows {
        let key = (id.as_str(), tool.as_str());
        if let Some(name) = names.get(&key) {
            result.push(name.clone());
            continue;
        }
        let mut name = base(server, tool);
        if used.contains(&name) {
            let prefix = &name[..name.len().min(57)];
            let seed = format!("{id}/{tool}");
            let mut candidate = format!("{prefix}_{}", suffix(&seed));
            let mut i = 1;
            while used.contains(&candidate) {
                candidate = format!("{prefix}_{}", suffix(&format!("{seed}/{i}")));
                i += 1;
            }
            name = candidate;
        }
        used.insert(name.clone());
        names.insert(key, name.clone());
        result.push(name);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_names_survive_sanitizing_and_truncation() {
        let rows = [
            "a.b".to_owned(),
            "a b".into(),
            "a.b".into(),
            "🌊".into(),
            "x".repeat(90),
        ]
        .map(|tool| ["id".into(), "server".into(), tool]);
        let result = assign(&rows);
        assert_eq!(result[0], "server__a_b");
        assert_ne!(result[0], result[1]);
        assert_eq!(result[0], result[2]);
        assert_eq!(result[3], "server____");
        assert_eq!(result[4].len(), 64);
    }
}
