//! Single-writer transaction. Immutable revisions are durable before the manifest switch.
use super::{
    crypto::{corrupt, derive, open, revision, seal},
    directory,
    layout::split,
    regular,
    vault::{self, Reference},
};
use serde_json::Value;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

fn install(path: &Path, bytes: &[u8], replace: bool) -> io::Result<()> {
    let dir = path.parent().ok_or_else(corrupt)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    if replace {
        file.persist(path).map_err(|e| e.error)?;
    } else {
        file.persist_noclobber(path).map_err(|e| e.error)?;
    }
    Ok(())
}

pub(super) fn master(root: &Path) -> io::Result<Vec<u8>> {
    let path = root.join("vault.key");
    if !regular(root, true)? || !regular(&path, false)? {
        return Err(corrupt());
    }
    let key = fs::read(path)?;
    if key.len() != 32 {
        return Err(corrupt());
    }
    Ok(key)
}

pub(super) fn snapshot(root: &Path, stamp: u64) -> io::Result<()> {
    let key = master(root)?;
    let settings = vault::load(root)?.ok_or_else(corrupt)?;
    let bytes = serde_json::to_vec(&settings)?;
    let target = root.join(format!("settings.vault.before-restore-{stamp}"));
    install(&target, &seal(&key, &bytes)?, false)
}

pub(super) fn save(root: &Path, settings: Value) -> io::Result<()> {
    commit(root, settings, |path, data| install(path, data, true))
}

pub(super) fn commit(
    root: &Path,
    mut settings: Value,
    switch: impl FnOnce(&Path, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let key = master(root)?;
    let index = root.join("settings.vault");
    let base = root.join("providers");
    // All old paths must have passed validation before cleanup is permitted.
    let mut previous = Vec::new();
    vault::read_with_refs(root, &mut previous)?;
    super::retired::clean(&mut settings);
    let blocks = split(&mut settings)?;
    directory(&base)?;
    let mut created = Vec::<PathBuf>::new();
    let mut refs = Vec::<Reference>::new();
    let result = (|| -> io::Result<()> {
        for (folder, block) in blocks {
            let dir = base.join(&folder);
            directory(&dir)?;
            let subkey = derive(&key, &folder);
            let data = serde_json::to_vec(&block)?;
            let revision = revision(subkey.as_ref(), &data);
            let target = dir.join(format!("{revision}.vault"));
            if regular(&target, false)? {
                if open(subkey.as_ref(), fs::read(&target)?)? != data {
                    return Err(corrupt());
                }
            } else {
                install(&target, &seal(subkey.as_ref(), &data)?, false)?;
                created.push(target);
            }
            refs.push(Reference { folder, revision });
        }
        settings["providerFiles"] = serde_json::to_value(&refs)?;
        let bytes = seal(&key, &serde_json::to_vec(&settings)?)?;
        switch(&index, &bytes)
    })();
    if let Err(error) = result {
        for path in created {
            let _ = fs::remove_file(path);
        }
        return Err(error);
    }
    for old in previous {
        if !refs.contains(&old) {
            let path = base
                .join(old.folder)
                .join(format!("{}.vault", old.revision));
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

#[test]
fn atomic_install_replaces_complete_file_without_temporary_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.json");
    install(&path, br#"{"a":1}"#, true).unwrap();
    install(&path, br#"{"a":2}"#, true).unwrap();
    assert!(install(&path, b"unexpected", false).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), br#"{"a":2}"#);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn failed_vault_file_replacement_preserves_directory_and_removes_candidate() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("destination");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("original"), b"keep").unwrap();
    assert!(install(&target, b"candidate", true).is_err());
    assert_eq!(fs::read(target.join("original")).unwrap(), b"keep");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
