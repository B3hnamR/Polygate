//! Resolve persisted references before retiring any baseline or saved copy.
use super::blobs::valid;
use crate::files::regular;
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::Path,
};

#[derive(Deserialize)]
struct Saved {
    hash: String,
    mode: u32,
}

#[derive(Deserialize)]
struct Backup {
    files: HashMap<String, Saved>,
    #[serde(rename = "excluded")]
    _excluded: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Change {
    before: Option<Saved>,
    after: Option<String>,
    hash_only: Option<bool>,
}

#[derive(Deserialize)]
struct Turn {
    files: Vec<Change>,
}

#[derive(Deserialize)]
struct Journal {
    rollback: Vec<(String, Option<Saved>)>,
    target: Vec<(String, Option<Saved>)>,
    remaining: Vec<Turn>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Pending {
    version: u32,
    backup: Option<Backup>,
    #[serde(rename = "turnMessage")]
    _message: Option<String>,
    #[serde(rename = "unsafeTurn")]
    _reason: Option<String>,
    completions: Vec<Turn>,
}

fn invalid() -> io::Error {
    io::Error::other("Unreadable Agent turn record")
}

type Refs = HashSet<String>;

fn saved(refs: &mut Refs, file: Saved) -> io::Result<()> {
    if file.mode > 0o777 || !valid(&file.hash) {
        return Err(invalid());
    }
    refs.insert(file.hash);
    Ok(())
}

fn turns(refs: &mut Refs, records: Vec<Turn>) -> io::Result<()> {
    for change in records.into_iter().flat_map(|t| t.files) {
        if let Some(before) = change.before {
            saved(refs, before)?;
        }
        if let Some(after) = change.after {
            if !valid(&after) {
                return Err(invalid());
            }
            if change.hash_only != Some(true) {
                refs.insert(after);
            }
        }
    }
    Ok(())
}

fn valid_pending(value: &serde_json::Value) -> bool {
    let unsafe_reason = |s: &serde_json::Value| {
        matches!(s.as_str(), Some("busy" | "delegated" | "gap" | "foreign"))
    };
    value.get("unsafeTurn").is_none_or(unsafe_reason)
        && value.get("turnMessage").is_none_or(|v| v.is_string())
        && value.get("backup").is_none_or(|v| v.is_object())
        && value["completions"].as_array().is_some_and(|items| {
            items.iter().all(|c| {
                c["id"].as_str().is_some_and(|id| !id.is_empty())
                    && c["at"].is_number()
                    && c.get("message").is_none_or(|v| v.is_string())
                    && c.get("noBackup")
                        .is_none_or(|v| v.as_str() == Some("off") || unsafe_reason(v))
                    && c["files"].as_array().is_some_and(|files| {
                        files.iter().all(|f| {
                            f["file"].is_string()
                                && f["status"].is_string()
                                && f["patch"].is_string()
                                && f["additions"].is_number()
                                && f["deletions"].is_number()
                                && f.get("hashOnly").is_none_or(|v| v.as_bool() == Some(true))
                        })
                    })
            })
        })
}

fn record(name: &str, bytes: &[u8], refs: &mut Refs) -> io::Result<()> {
    if name.ends_with(".undo") {
        let journal: Journal = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        for (_, file) in journal.rollback.into_iter().chain(journal.target) {
            if let Some(file) = file {
                saved(refs, file)?;
            }
        }
        turns(refs, journal.remaining)
    } else if name.ends_with(".pending") {
        let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        let backup = if value.get("version").is_none() {
            Some(serde_json::from_value::<Backup>(value).map_err(|_| invalid())?)
        } else {
            if !valid_pending(&value) {
                return Err(invalid());
            }
            let pending: Pending = serde_json::from_value(value).map_err(|_| invalid())?;
            if pending.version != 1 {
                return Err(invalid());
            }
            turns(refs, pending.completions)?;
            pending.backup
        };
        if let Some(snapshot) = backup {
            for file in snapshot.files.into_values() {
                saved(refs, file)?;
            }
        }
        Ok(())
    } else {
        turns(refs, serde_json::from_slice(bytes).map_err(|_| invalid())?)
    }
}

pub(super) fn collect(dir: &Path, refs: &mut Refs) -> io::Result<()> {
    if !regular(dir, true)? {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().into_string().map_err(|_| invalid())?;
        if ![".json", ".json.pending", ".json.undo"]
            .iter()
            .any(|suffix| name.ends_with(*suffix))
        {
            continue;
        }
        let path = entry.path();
        if !regular(&path, false)? || fs::metadata(&path)?.len() > 128 * 1024 * 1024 {
            return Err(invalid());
        }
        record(&name, &fs::read(path)?, refs)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_legacy_pending_completions_and_both_sides_of_undo() {
        let mut refs = Refs::new();
        let ids = ["a", "b", "c", "d", "e", "f"].map(|v| v.repeat(64));
        let copy = |i: usize| json!({"hash":ids[i],"mode":420});
        let snapshot = json!({"files":{"a":copy(0)},"excluded":[]});
        let turns = json!([{"id":"x","at":1,"files":[
        {"file":"a","status":"modified","additions":1,"deletions":1,"patch":"","before":copy(1),"after":ids[2]},
        {"file":"b","status":"added","patch":"","additions":1,"deletions":0,"after":ids[5],"hashOnly":true}
        ]}]);
        for (name, value) in [
            ("a.json.pending", snapshot),
            ("b.json.pending", json!({"version":1,"completions":turns})),
            (
                "c.json.undo",
                json!({"rollback":[["c",copy(3)]],"target":[["c",copy(4)]],"remaining":turns}),
            ),
        ] {
            record(name, &serde_json::to_vec(&value).unwrap(), &mut refs).unwrap();
        }
        assert_eq!(refs, ids[..5].iter().cloned().collect::<Refs>());
        for name in ["a.json", "a.json.pending", "a.json.undo"] {
            assert!(record(name, b"{}", &mut refs).is_err());
        }
    }
}
