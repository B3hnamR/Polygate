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

pub fn upsert_account_auto_id(
    settings: &mut Value,
    provider: &str,
    input: &Map<String, Value>,
) -> Result<Value, &'static str> {
    if input
        .get("id")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
    {
        return upsert_account(settings, provider, input);
    }
    let mut copy = input.clone();
    copy.insert("id".into(), json!(uuid::Uuid::new_v4().to_string()));
    upsert_account(settings, provider, &copy)
}

fn parse_expiry_ms(v: Option<&Value>) -> Option<u64> {
    let val = v?;
    if let Some(n) = val.as_u64() {
        return Some(if n > 0 && n < 1_000_000_000_000 {
            n.saturating_mul(1000)
        } else {
            n
        });
    }
    if let Some(f) = val.as_f64()
        && f.is_finite()
        && f > 0.0
    {
        let n = f as u64;
        return Some(if n < 1_000_000_000_000 {
            n.saturating_mul(1000)
        } else {
            n
        });
    }
    if let Some(s) = val.as_str() {
        let t = s.trim();
        if let Some(ms) = super::native_zai_client::parse_rfc3339_ms(t) {
            return Some(ms);
        }
        if let Ok(n) = t.parse::<u64>() {
            return Some(if n > 0 && n < 1_000_000_000_000 {
                n.saturating_mul(1000)
            } else {
                n
            });
        }
    }
    None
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
        let Some(id) = item
            .get("id")
            .or_else(|| item.get("uid"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let access_token = item
            .get("accessToken")
            .or_else(|| item.get("token"))
            .or_else(|| item.get("apiKey"))
            .or_else(|| item.get("cookie"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if access_token.is_empty() {
            continue;
        }
        let zai_problem_dead = provider == "zai"
            && (item
                .get("deathReason")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
                || item
                    .get("problem")
                    .and_then(Value::as_str)
                    .is_some_and(|s| {
                        let t = s.trim();
                        !t.is_empty() && !t.to_ascii_lowercase().starts_with("exhausted:")
                    }));
        let disabled = item.get("disabled").and_then(Value::as_bool).unwrap_or(false)
            || item.get("enabled").and_then(Value::as_bool) == Some(false)
            || item.get("suspended").and_then(Value::as_bool).unwrap_or(false)
            || item.get("status").and_then(Value::as_str) == Some("blocked")
            || zai_problem_dead;
        let cooldown_until_ms = item
            .get("cooldownUntil")
            .or_else(|| item.get("cooldown"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .max(item.get("quotaUntil").and_then(Value::as_u64).unwrap_or(0))
            .max(
                item.get("suspendedUntil")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            )
            .max(
                item.get("checkInLockedUntil")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
        keep.insert(id.to_owned());
        pool.sync_upsert(PoolAccount {
            id: id.to_owned(),
            access_token,
            refresh_token: item
                .get("refreshToken")
                .or_else(|| item.get("refresh"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            expires_at_ms: parse_expiry_ms(item.get("expiresAt").or_else(|| item.get("expires"))),
            credits: item.get("credits").and_then(Value::as_f64),
            paused: item.get("paused").and_then(Value::as_bool).unwrap_or(false),
            disabled,
            exceeded: item
                .get("exceeded")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            cooldown_until_ms,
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

pub fn no_store_json(status: axum::http::StatusCode, val: Value) -> axum::response::Response {
    let mut resp = super::direct::json_response(status, val);
    resp.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store, private"),
    );
    resp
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

        // Respects enabled: false, status: "blocked", quotaUntil, and Freebuff cookie accounts.
        let fb = json!({
            "freebuff": {
                "accounts": [
                    { "id": "fb-cookie", "cookie": "sess=abc", "enabled": true },
                    { "id": "fb-paused", "cookie": "sess=def", "enabled": false },
                    { "id": "fb-blocked", "apiKey": "k1", "status": "blocked" },
                    { "id": "fb-quota", "apiKey": "k2", "quotaUntil": 99_999_999 }
                ]
            }
        });
        let fb_pool = PoolCoordinator::new(PoolConfig::default());
        sync_into_pool(&fb, "freebuff", &fb_pool);
        assert_eq!(fb_pool.total_count(), 4);
        assert_eq!(fb_pool.ready_count(1000), 1);
    }
}
