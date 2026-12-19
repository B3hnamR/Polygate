use super::{Backup, Store, link};
use std::{fs, path::Path};

const MAX_FILE: u64 = 8 * 1024 * 1024;

fn skipped(name: &str) -> bool {
    [".git", "node_modules", ".venv", "venv"]
        .iter()
        .any(|&item| {
            if cfg!(windows) {
                name.eq_ignore_ascii_case(item)
            } else {
                name == item
            }
        })
}

fn normal_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !link(&m))
}

pub(super) fn snapshot(
    source: &Path,
    storage: &Path,
    store: &mut Store,
    mut count: usize,
    mut bytes: u64,
) -> Backup {
    let mut result = Backup::default();
    let mut pending = vec![String::new()];
    while let Some(dir) = pending.pop() {
        let mut full = source.to_owned();
        if !dir.is_empty() {
            full.extend(dir.split('/'));
        }
        if !full
            .ancestors()
            .take_while(|p| *p != source)
            .all(normal_dir)
            || !normal_dir(source)
            || full
                .canonicalize()
                .map_or(true, |p| p.starts_with(storage) || !p.starts_with(source))
        {
            result.excluded.push(dir);
            continue;
        }
        let Ok(entries) = fs::read_dir(&full) else {
            result.excluded.push(dir);
            continue;
        };
        let mut names = Vec::new();
        let mut incomplete = false;
        for entry in entries {
            match entry.ok().and_then(|e| e.file_name().into_string().ok()) {
                Some(name) if !name.contains('\\') => names.push(name),
                _ => incomplete = true,
            }
        }
        if incomplete {
            result.excluded.push(dir.clone());
        }
        names.sort_unstable();
        let mut dirs = Vec::new();
        for name in names {
            let path = full.join(&name);
            let rel = if dir.is_empty() {
                name.clone()
            } else {
                format!("{dir}/{name}")
            };
            let Ok(meta) = fs::symlink_metadata(&path) else {
                result.excluded.push(rel);
                continue;
            };
            if link(&meta)
                || (meta.is_dir() && skipped(&name))
                || (!meta.is_file() && !meta.is_dir())
            {
                result.excluded.push(rel);
            } else if meta.is_dir() {
                dirs.push(rel);
            } else if count == 0 || bytes == 0 {
                // All unvisited paths are unknown. An exact saved entry still wins during undo.
                result.excluded.push(String::new());
                result.limited = true;
                return result;
            } else {
                count -= 1;
                if meta.len() > MAX_FILE || meta.len() > bytes {
                    result.limited = true;
                    result.excluded.push(rel);
                    continue;
                }
                bytes -= meta.len();
                match store.save(&path, &rel, &meta) {
                    Ok(saved) => {
                        result.files.insert(rel, saved);
                    }
                    Err(_) => result.excluded.push(rel),
                }
            }
        }
        pending.extend(dirs.into_iter().rev());
    }
    result
}
