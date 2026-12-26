pub(crate) mod activity;
mod crypto;
mod database;
mod layout;
pub(crate) mod models;
#[cfg(test)]
mod provider_path_tests;
mod provider_paths;
mod vault;
mod retired;
#[cfg(test)]
mod vault_parity;
pub(crate) mod vault_smoke;
mod vault_write;

// Bind external Agent undo data to this vault and session without exporting the master key.
fn undo_key(root: &Path, session: &str) -> io::Result<ring::hmac::Tag> {
    let master = vault_write::master(root)?;
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &master);
    Ok(ring::hmac::sign(&key, format!("agent-undo-v1/{session}").as_bytes()))
}

pub(crate) fn seal_undo(root: &Path, session: &str, data: &[u8]) -> io::Result<Vec<u8>> {
    crypto::seal(undo_key(root, session)?.as_ref(), data)
}

pub(crate) fn open_undo(root: &Path, session: &str, data: Vec<u8>) -> io::Result<Vec<u8>> {
    crypto::open(undo_key(root, session)?.as_ref(), data)
}
#[cfg(test)]
mod vault_write_tests;

use std::{
    fs, io,
    path::Path,
    sync::{PoisonError, RwLock},
};

// A save retires old provider files, so readers and other writers must wait for it.
static VAULT: RwLock<()> = RwLock::new(());

mod files;
use files::{directory, regular};

pub fn verify(root: &Path) -> io::Result<()> {
    if !regular(root, true)? {
        return Ok(());
    }
    vault::load(root).map(drop)
}

pub(crate) fn load_enabled(root: &Path) -> bool {
    load_settings(root)
        .and_then(|v| v.get("enabled").and_then(|e| e.as_bool()))
        .unwrap_or(true)
}

// Legacy admin handlers still save complete snapshots. Refuse stale snapshots under
// the vault lock. Field-specific update_settings callers always operate on current data.
tokio::task_local! {
    static ADMIN_READ: std::cell::RefCell<Option<(std::path::PathBuf,serde_json::Value)>>;
}
pub(crate) async fn guard_admin<F:std::future::Future>(f:F)->F::Output{
    ADMIN_READ.scope(Default::default(),f).await
}

pub(crate) fn load_settings(root: &Path) -> Option<serde_json::Value> {
    let _guard = VAULT.read().unwrap_or_else(PoisonError::into_inner);
    let value=vault::load(root).ok().flatten()?;
    let _=ADMIN_READ.try_with(|cell|{
        cell.borrow_mut().get_or_insert_with(||(root.to_owned(),value.clone()));
    });
    Some(value)
}

pub(crate) fn save_settings(root: &Path, mut settings: serde_json::Value) -> io::Result<()> {
    retired::clean(&mut settings);
    let _guard = VAULT.write().unwrap_or_else(PoisonError::into_inner);
    if let Ok(result)=ADMIN_READ.try_with(|cell|->io::Result<()>{
        let mut read=cell.borrow_mut();
        if let Some((path,base))=read.as_ref()
            && path==root && vault::load(root)?.as_ref()!=Some(base){
            return Err(io::Error::other("Settings changed during this action. Refresh and retry."));
        }
        *read=Some((root.to_owned(),settings.clone()));
        Ok(())
    }) {result?;}
    vault_write::save(root, settings)
}

/// Loads, edits and saves without letting another save in between.
/// Nothing is written when `edit` refuses.
pub(crate) fn update_settings<T, E>(
    root: &Path,
    edit: impl FnOnce(&mut serde_json::Value) -> Result<T, E>,
) -> io::Result<Result<T, E>> {
    let _guard = VAULT.write().unwrap_or_else(PoisonError::into_inner);
    let mut settings = vault::load(root)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No saved settings"))?;
    let edited = edit(&mut settings);
    if edited.is_ok() {
        vault_write::save(root, settings)?;
    }
    Ok(edited)
}

pub(crate) fn snapshot_settings(root: &Path, stamp: u64) -> io::Result<()> {
    let _guard = VAULT.read().unwrap_or_else(PoisonError::into_inner);
    vault_write::snapshot(root, stamp)
}

// Run once, after the temporary harness has checked that its profile is empty.
pub(crate) async fn prepare(root: &Path) -> sqlx::Result<()> {
    database::prepare(root).await?;
    ensure_key(root)?;
    provider_paths::prepare(root)?;
    if let Some(mut settings) = vault::load(root)? && retired::clean(&mut settings) {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default().as_millis() as u64;
        vault_write::snapshot(root, stamp)?;
        vault_write::save(root, settings)?;
    }
    Ok(())
}

fn ensure_key(root: &Path) -> io::Result<()> {
    use ring::rand::{SecureRandom, SystemRandom};
    use std::io::Write;
    let path = root.join("vault.key");
    if regular(&path, false)? {
        if fs::metadata(path)?.len() != 32 {
            return Err(crypto::corrupt());
        }
        return Ok(());
    }
    // Never regenerate a key over an existing manifest or surviving provider shards.
    verify(root)?;
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("Cannot create the v2 vault key"))?;
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests;

#[tokio::test]
async fn stale_admin_snapshot_cannot_erase_newer_key(){
 let d=tempfile::tempdir().unwrap();
 let root=d.path();
 fs::write(root.join("vault.key"),[12u8;32]).unwrap();
 save_settings(root,serde_json::json!({"providers":[],"keys":[]})).unwrap();
 guard_admin(async{
 let old=load_settings(root).unwrap();
 update_settings(root,|v|{v["keys"]=serde_json::json!([{"id":"new"}]);Ok::<(),()>(())}).unwrap().unwrap();
 assert!(save_settings(root,old).is_err());
 }).await;
 assert_eq!(load_settings(root).unwrap()["keys"][0]["id"],"new");
}
