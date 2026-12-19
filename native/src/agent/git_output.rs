//! Parse porcelain v1 -z. Paths are repo-relative even for nested sessions.
use serde_json::{Value, json};

pub(super) fn status(raw: &str, prefix: &str, log: &str, at: u64) -> Value {
    let mut records = raw.split('\0');
    let mut files = Vec::new();
    let mut branch = "";
    while let Some(line) = records.next() {
        if let Some(name) = line.strip_prefix("## ") {
            branch = name;
            continue;
        }
        let Some(file) = line.get(3..) else { continue };
        let codes = &line.as_bytes()[..2];
        let from = if codes.iter().any(|c| matches!(c, b'R' | b'C')) {
            records.next()
        } else {
            None
        };
        let Some(file) = file.strip_prefix(prefix) else {
            continue;
        };
        let mut row = json!({"file":file,"index":codes[0] as char,"worktree":codes[1] as char});
        if let Some(path) = from {
            row["from"] = json!(path.strip_prefix(prefix).unwrap_or(path))
        }
        files.push(row);
    }
    let commits: Vec<_> = log
        .trim()
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (hash, subject) = line.split_once('\t').unwrap_or((line, ""));
            json!({"hash":hash,"subject":subject})
        })
        .collect();
    json!({"repository":true,"branch":branch,"files":files,"commits":commits,"at":at})
}

fn preview(s: &str) -> (&str, bool) {
    let mut units = 0;
    for (index, c) in s.char_indices() {
        units += c.len_utf16();
        if units > 200_000 {
            return (&s[..index], true);
        }
    }
    (s, false)
}

pub(super) fn diff(file: &str, worktree: &str, staged: &str) -> Value {
    let (a, x) = preview(worktree);
    let (b, y) = preview(staged);
    json!({"repository":true,"file":file,"worktree":a,"staged":b,"truncated":x||y})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_rename_consumes_both_records() {
        let result = status(
            "## main\0R  outside\0inside/old\0R  inside/文\0inside/from\0",
            "inside/",
            "abc\tsubject\n",
            1,
        );
        assert_eq!(
            result["files"],
            json!([{"file":"文","from":"from","index":"R","worktree":" "}])
        );
        assert_eq!(result["commits"][0]["subject"], "subject");
    }
    #[test]
    fn utf16_limit_never_splits_a_scalar() {
        let s = "a".repeat(199999) + "🌊";
        assert_eq!(preview(&s), (&s[..199999], true));
    }
}
