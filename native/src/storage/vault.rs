use super::{
    crypto::{corrupt, derive, open, revision},
    regular,
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    path::Path,
};

#[derive(Deserialize)]
struct Reference {
    folder: String,
    revision: String,
}

fn hex_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn allowed(s: &str) -> bool {
    matches!(
        s,
        "zai"
            | "deepai"
            | "workbuddy"
            | "qwenwork"
            | "freebuff"
            | "kilo"
            | "opencode"
            | "nexamodel"
    ) || s.strip_prefix("custom-").is_some_and(hex_digest)
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    if !regular(path, false)? {
        return Err(corrupt());
    }
    fs::read(path)
}

// A missing manifest is a fresh profile only if no provider revisions survive.
fn has_revisions(base: &Path) -> io::Result<bool> {
    if !regular(base, true)? {
        return Ok(false);
    }
    for dir in fs::read_dir(base)? {
        let dir = dir?;
        if !allowed(&dir.file_name().to_string_lossy()) {
            continue;
        }
        if !regular(&dir.path(), true)? {
            return Err(corrupt());
        }
        for entry in fs::read_dir(dir.path())? {
            if entry?.path().extension().is_some_and(|s| s == "vault") {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(super) fn verify(root: &Path) -> io::Result<()> {
    load(root).map(drop)
}

// Reassemble in memory only. Do not copy decrypted settings to the worker pipe.
pub(super) fn load(root: &Path) -> io::Result<Option<serde_json::Value>> {
    let index = root.join("settings.vault");
    let master = root.join("vault.key");
    let base = root.join("providers");
    let exists = regular(&index, false)?;
    if !regular(&master, false)? {
        return if exists || has_revisions(&base)? {
            Err(corrupt())
        } else {
            Ok(None)
        };
    }
    let key = read(&master)?;
    if key.len() != 32 {
        return Err(corrupt());
    }
    if !exists {
        return if has_revisions(&base)? {
            Err(corrupt())
        } else {
            Ok(None)
        };
    }
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&open(&key, read(&index)?)?).map_err(|_| corrupt())?;
    if !manifest["providers"].is_array() {
        return Err(corrupt());
    }
    let Some(refs) = manifest
        .as_object_mut()
        .ok_or_else(corrupt)?
        .remove("providerFiles")
    else {
        return Ok(Some(manifest));
    };
    let refs: Vec<Reference> = serde_json::from_value(refs).map_err(|_| corrupt())?;
    let mut folders = HashSet::new();
    let mut slots = BTreeMap::new();
    if !refs.is_empty() && !regular(&base, true)? {
        return Err(corrupt());
    }
    for r in refs {
        if !allowed(&r.folder) || !hex_digest(&r.revision) || !folders.insert(r.folder.clone()) {
            return Err(corrupt());
        }
        let dir = base.join(&r.folder);
        if !regular(&dir, true)? {
            return Err(corrupt());
        }
        let key = derive(&key, &r.folder);
        let file = dir.join(format!("{}.vault", r.revision));
        let data = open(key.as_ref(), read(&file)?)?;
        if revision(key.as_ref(), &data) != r.revision {
            return Err(corrupt());
        }
        let mut block: serde_json::Value = serde_json::from_slice(&data).map_err(|_| corrupt())?;
        if matches!(
            r.folder.as_str(),
            "zai" | "deepai" | "qwenwork" | "workbuddy" | "freebuff"
        ) && let Some(pool) = block.as_object_mut().ok_or_else(corrupt)?.remove("pool")
        {
            manifest[r.folder.as_str()] = pool;
        }
        for entry in block
            .get_mut("entries")
            .and_then(serde_json::Value::as_array_mut)
            .ok_or_else(corrupt)?
        {
            let slot = entry[0].as_u64().ok_or_else(corrupt)?;
            if !entry[1].is_object() || slots.insert(slot, entry[1].take()).is_some() {
                return Err(corrupt());
            }
        }
    }
    if slots.keys().any(|&i| i >= slots.len() as u64) {
        return Err(corrupt());
    }
    manifest["providers"] = serde_json::Value::Array(slots.into_values().collect());
    Ok(Some(manifest))
}
