use super::{
    crypto::corrupt,
    ensure_key,
    vault::load,
    vault_write::{save, snapshot},
};
use serde_json::json;
use std::{fs, io, path::Path};

// This profile is separate from the empty state directory required by the worker harness.
pub(crate) fn prepare(profile: &Path) -> io::Result<()> {
    let root = profile.join("vault-smoke");
    fs::create_dir(&root)?;
    ensure_key(&root)?;
    let first = json!({
        "providers":[{"id":"demo/模型","kind":"openai"},{"id":"zai","kind":"zai"}],
        "zai":{"accounts":[]},"enabled":false
    });
    save(&root, first.clone())?;
    snapshot(&root, 1)?;
    let mut second = first;
    second["providers"]
        .as_array_mut()
        .ok_or_else(corrupt)?
        .reverse();
    second["enabled"] = json!(true);
    save(&root, second.clone())?;
    if load(&root)?.as_ref() != Some(&second) {
        return Err(corrupt());
    }
    let restored = profile.join("vault-smoke-restore");
    fs::create_dir(&restored)?;
    fs::copy(root.join("vault.key"), restored.join("vault.key"))?;
    fs::copy(
        root.join("settings.vault.before-restore-1"),
        restored.join("settings.vault"),
    )?;
    Ok(())
}
