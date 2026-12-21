//! Isolated vault-backed per-provider account persistence and `PoolCoordinator` sync.
//! Reads/writes strictly inside `settings[provider].accounts` so providers never share state.
#![allow(dead_code)]
use super::pool_coordinator::{PoolAccount, PoolCoordinator};
use serde_json::{Map, Value, json};

pub const POOLED_PROVIDERS: &[&str] = &["zai", "qwenwork", "workbuddy", "deepai", "freebuff"];
const MASK: &str = "••••••••";

fn validate_provider(provider: &str) -> Result<(), &'static str> {
    if POOLED_PROVIDERS.contains(&provider) {
        Ok(())
    } else {
        Err("unknown_provider")
    }
}

fn ensure_accounts_mut<'a>(
    settings: &'a mut Value,
    provider: &str,
) -> Result<&'a mut Vec<Value>, &'static str> {
    validate_provider(provider)?;
    let root = settings.as_object_mut().ok_or("invalid_settings")?;
    let section = root
        .entry(provider)
        .or_insert_with(|| Value::Object(Map::new()));
    let sobj = section.as_object_mut().ok_or("invalid_settings")?;
    let arr = sobj
        .entry("accounts")
        .or_insert_with(|| Value::Array(Vec::new()));
    arr.as_array_mut().ok_or("invalid_settings")
}

/// Returns accounts for one provider with secrets masked for dashboard display.
pub fn list_public(settings: &Value, provider: &str) -> Result<Vec<Value>, &'static str> {
    validate_provider(provider)?;
    let Some(arr) = settings
        .get(provider)
        .and_then(|p| p.get("accounts"))
        .and_then(Value::as_array)
    else {
        return Ok(Vec::new());
    };
    Ok(arr
        .iter()
        .map(|entry| {
            let Some(mut obj) = entry.as_object().cloned() else {
                return entry.clone();
            };
            for secret_key in [
                "token",
                "accessToken",
                "refreshToken",
                "apiKey",
                "cookie",
                "password",
            ] {
                if let Some(v) = obj.get(secret_key).and_then(Value::as_str)
                    && !v.is_empty()
                {
                    obj.insert(secret_key.into(), Value::String(MASK.to_owned()));
                }
            }
            Value::Object(obj)
        })
        .collect())
}

pub fn upsert_account(
    settings: &mut Value,
    provider: &str,
    input: &Map<String, Value>,
) -> Result<Value, &'static str> {
    let id = input
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("missing_id")?;
    let accounts = ensure_accounts_mut(settings, provider)?;
    if let Some(pos) = accounts
        .iter()
        .position(|a| a.get("id").and_then(Value::as_str) == Some(id))
    {
        let mut next = accounts[pos].as_object().cloned().unwrap_or_default();
        for (k, v) in input {
            if v.as_str() == Some(MASK) {
                continue;
            }
            next.insert(k.clone(), v.clone());
        }
        let saved = Value::Object(next);
        accounts[pos] = saved.clone();
        return Ok(saved);
    }
    let created = Value::Object(input.clone());
    accounts.push(created.clone());
    Ok(created)
}

pub fn delete_account(settings: &mut Value, provider: &str, id: &str) -> Result<(), &'static str> {
    let accounts = ensure_accounts_mut(settings, provider)?;
    let before = accounts.len();
    accounts.retain(|a| a.get("id").and_then(Value::as_str) != Some(id));
    if accounts.len() == before {
        return Err("not_found");
    }
    Ok(())
}

/// Bulk-imports accounts, skipping invalid entries and deduplicating by `id`.
pub fn import_accounts(
    settings: &mut Value,
    provider: &str,
    entries: &[Value],
) -> Result<usize, &'static str> {
    validate_provider(provider)?;
    let mut added = 0usize;
    for entry in entries {
        if let Some(obj) = entry.as_object()
            && obj
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
        {
            upsert_account(settings, provider, obj)?;
            added += 1;
        }
    }
    Ok(added)
}

/// Hydrates a provider's isolated `PoolCoordinator` from the encrypted vault JSON,
/// pruning any in-memory accounts and affinity entries removed from settings.
pub fn sync_into_pool(settings: &Value, provider: &str, pool: &PoolCoordinator) {
    let mut keep = std::collections::HashSet::new();
    let Some(arr) = settings
        .get(provider)
        .and_then(|p| p.get("accounts"))
        .and_then(Value::as_array)
    else {
        pool.retain_ids(&keep);
        return;
    };
    for item in arr {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let access_token = item
            .get("accessToken")
            .or_else(|| item.get("token"))
            .or_else(|| item.get("apiKey"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if access_token.is_empty() {
            continue;
        }
        keep.insert(id.to_owned());
        pool.upsert(PoolAccount {
            id: id.to_owned(),
            access_token,
            refresh_token: item
                .get("refreshToken")
                .and_then(Value::as_str)
                .map(str::to_owned),
            expires_at_ms: item.get("expiresAt").and_then(Value::as_u64),
            credits: item.get("credits").and_then(Value::as_f64),
            paused: item.get("paused").and_then(Value::as_bool).unwrap_or(false),
            disabled: item
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            exceeded: item
                .get("exceeded")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            cooldown_until_ms: item
                .get("cooldownUntil")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            last_used_ms: 0,
            in_flight: 0,
            fail_count: 0,
        });
    }
    pool.retain_ids(&keep);
}

pub fn export_accounts(settings: &Value, provider: &str) -> Result<Value, &'static str> {
    validate_provider(provider)?;
    let arr = settings
        .get(provider)
        .and_then(|p| p.get("accounts"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(json!({ "provider": provider, "accounts": arr }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::pool_coordinator::PoolConfig;

    #[test]
    fn isolates_accounts_masks_secrets_and_syncs_pool() {
        let mut settings = json!({});
        let acct =
            json!({ "id": "z1", "email": "a@example.com", "token": "jwt-secret", "credits": 4.0 })
                .as_object()
                .unwrap()
                .clone();
        upsert_account(&mut settings, "zai", &acct).unwrap();
        assert!(list_public(&settings, "qwenwork").unwrap().is_empty());
        assert_eq!(list_public(&settings, "zai").unwrap()[0]["token"], MASK);

        // Masked edit must not clobber stored token.
        let edit = json!({ "id": "z1", "token": MASK, "credits": 9.0 })
            .as_object()
            .unwrap()
            .clone();
        upsert_account(&mut settings, "zai", &edit).unwrap();
        assert_eq!(settings["zai"]["accounts"][0]["token"], "jwt-secret");
        assert_eq!(settings["zai"]["accounts"][0]["credits"], 9.0);

        let pool = PoolCoordinator::new(PoolConfig::default());
        sync_into_pool(&settings, "zai", &pool);
        assert_eq!(pool.ready_count(1000), 1);

        assert_eq!(
            upsert_account(&mut settings, "unknown", &edit).unwrap_err(),
            "unknown_provider"
        );
        delete_account(&mut settings, "zai", "z1").unwrap();
        assert!(list_public(&settings, "zai").unwrap().is_empty());
        sync_into_pool(&settings, "zai", &pool);
        assert_eq!(pool.total_count(), 0);
        assert_eq!(pool.ready_count(1000), 0);
    }
}
