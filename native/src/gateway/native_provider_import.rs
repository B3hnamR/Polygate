//! Native Rust bulk account/token import parser shared across pooled providers.
//! Supports JSON arrays, `{accounts:[...]}`, and line-delimited tokens/keys with
//! deduplication and redacted error summaries (never echoes raw secrets).
#![allow(dead_code)]
use ring::digest::{SHA256, digest};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fmt::Write as _;

fn short_hash(raw: &str) -> String {
    let d = digest(&SHA256, raw.as_bytes());
    let mut out = String::with_capacity(12);
    for b in &d.as_ref()[..6] {
        write!(out, "{b:02x}").expect("writing to string");
    }
    out
}

pub struct ImportResult {
    pub accounts: Vec<Map<String, Value>>,
    pub skipped: usize,
    pub duplicates: usize,
}

/// Parses bulk JSON or line-delimited account entries without logging secret values.
pub fn parse_bulk_accounts(raw: &str, id_prefix: &str) -> ImportResult {
    let trimmed = raw.trim();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut skipped = 0usize;
    let mut duplicates = 0usize;

    if trimmed.is_empty() {
        return ImportResult {
            accounts: out,
            skipped,
            duplicates,
        };
    }

    if (trimmed.starts_with('[') || trimmed.starts_with('{'))
        && let Ok(val) = serde_json::from_str::<Value>(trimmed)
    {
        let items = if let Some(arr) = val.as_array() {
            arr.clone()
        } else if let Some(arr) = val.get("accounts").and_then(Value::as_array) {
            arr.clone()
        } else if val.is_object() {
            vec![val]
        } else {
            Vec::new()
        };
        for item in items {
            let Some(mut obj) = item.as_object().cloned() else {
                skipped += 1;
                continue;
            };
            let token = obj
                .get("accessToken")
                .or_else(|| obj.get("access_token"))
                .or_else(|| obj.get("token"))
                .or_else(|| obj.get("apiKey"))
                .or_else(|| obj.get("cookie"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let id = obj
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if token.is_empty() {
                        String::new()
                    } else {
                        format!("{id_prefix}-{}", short_hash(token))
                    }
                });
            if id.is_empty() || token.is_empty() {
                skipped += 1;
                continue;
            }
            if !seen.insert(id.clone()) {
                duplicates += 1;
                continue;
            }
            obj.insert("id".into(), Value::String(id));
            out.push(obj);
        }
        return ImportResult {
            accounts: out,
            skipped,
            duplicates,
        };
    }

    for line in trimmed.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let id = format!("{id_prefix}-{}", short_hash(l));
        if !seen.insert(id.clone()) {
            duplicates += 1;
            continue;
        }
        let mut obj = Map::new();
        obj.insert("id".into(), Value::String(id));
        if let Some((email, rest)) = l.split_once(':')
            && email.contains('@')
            && !rest.is_empty()
        {
            obj.insert("email".into(), Value::String(email.trim().to_owned()));
            obj.insert("token".into(), Value::String(rest.trim().to_owned()));
        } else {
            obj.insert("token".into(), Value::String(l.to_owned()));
        }
        out.push(obj);
    }

    let _ = json!({});
    ImportResult {
        accounts: out,
        skipped,
        duplicates,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_and_line_imports_with_dedup_and_skip_counts() {
        let res = parse_bulk_accounts(
            r#"{"accounts":[{"token":"tok-a"},{"token":"tok-a"},{"email":"x@y.z"},{"id":"c1","apiKey":"k1"}]}"#,
            "zai",
        );
        assert_eq!(res.accounts.len(), 2);
        assert_eq!(res.duplicates, 1);
        assert_eq!(res.skipped, 1);
        assert_eq!(res.accounts[1]["id"], "c1");

        let lines = parse_bulk_accounts("# comment\na@b.com:jwt1\na@b.com:jwt1\nrawtok2\n", "qw");
        assert_eq!(lines.accounts.len(), 2);
        assert_eq!(lines.duplicates, 1);
        assert_eq!(lines.accounts[0]["email"], "a@b.com");
        assert_eq!(lines.accounts[0]["token"], "jwt1");
    }
}
