//! Native Rust relay exit manager, header signing, and rotation/cooldown tracking.
//! Replaces the Bun relay runtime helper without falling back to Direct egress.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayNode {
    pub id: String,
    pub url: String,
    pub key: String,
    pub enabled: bool,
    pub cooldown_until_ms: u64,
    pub fail_count: u32,
}

pub fn build_relay_headers(
    relay_key: &str,
    target_url: &str,
    avoid: Option<&str>,
) -> Result<BTreeMap<String, String>, &'static str> {
    let parsed = Url::parse(target_url).map_err(|_| "invalid_target")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("unsupported_target_scheme");
    }
    if relay_key.is_empty() {
        return Err("missing_relay_key");
    }
    let mut headers = BTreeMap::new();
    headers.insert("x-polygate-key".to_owned(), relay_key.to_owned());
    headers.insert("x-polygate-target".to_owned(), target_url.to_owned());
    if let Some(a) = avoid.filter(|s| !s.is_empty()) {
        headers.insert("x-polygate-avoid".to_owned(), a.to_owned());
    }
    Ok(headers)
}

#[derive(Clone, Default)]
pub struct RelayPool {
    inner: Arc<Mutex<Vec<RelayNode>>>,
}

impl RelayPool {
    pub fn add(&self, id: &str, url: &str, key: &str) -> Result<(), &'static str> {
        let parsed = Url::parse(url).map_err(|_| "invalid_relay_url")?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err("invalid_relay_scheme");
        }
        if key.is_empty() {
            return Err("missing_relay_key");
        }
        if let Ok(mut g) = self.inner.lock() {
            g.push(RelayNode {
                id: id.to_owned(),
                url: url.to_owned(),
                key: key.to_owned(),
                enabled: true,
                cooldown_until_ms: 0,
                fail_count: 0,
            });
        }
        Ok(())
    }

    pub fn select(&self, exclude: &[String], now_ms: u64) -> Option<RelayNode> {
        let g = self.inner.lock().ok()?;
        g.iter()
            .filter(|n| n.enabled && n.cooldown_until_ms <= now_ms && !exclude.contains(&n.id))
            .min_by_key(|n| (n.fail_count, n.cooldown_until_ms))
            .cloned()
    }

    pub fn mark_ok(&self, id: &str) {
        if let Ok(mut g) = self.inner.lock()
            && let Some(n) = g.iter_mut().find(|n| n.id == id)
        {
            n.fail_count = 0;
            n.cooldown_until_ms = 0;
        }
    }

    pub fn mark_fail(&self, id: &str, now_ms: u64, base_cooldown_ms: u64) {
        if let Ok(mut g) = self.inner.lock()
            && let Some(n) = g.iter_mut().find(|n| n.id == id)
        {
            n.fail_count = n.fail_count.saturating_add(1);
            let wait =
                base_cooldown_ms.saturating_mul(1u64 << n.fail_count.saturating_sub(1).min(4));
            n.cooldown_until_ms = now_ms.saturating_add(wait);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_relay_headers_rotates_and_never_falls_back_to_direct() {
        let hdrs =
            build_relay_headers("rk-1", "https://example.com/v1/chat", Some("1.2.3.4")).unwrap();
        assert_eq!(hdrs["x-polygate-key"], "rk-1");
        assert_eq!(hdrs["x-polygate-avoid"], "1.2.3.4");
        assert!(build_relay_headers("", "https://example.com", None).is_err());

        let pool = RelayPool::default();
        pool.add("r1", "https://relay1.example.com", "k1").unwrap();
        pool.add("r2", "https://relay2.example.com", "k2").unwrap();
        assert_eq!(pool.select(&[], 1000).unwrap().id, "r1");
        pool.mark_fail("r1", 1000, 5000);
        assert_eq!(pool.select(&[], 2000).unwrap().id, "r2");
        pool.mark_fail("r2", 2000, 5000);
        assert!(pool.select(&[], 3000).is_none());
        assert_eq!(pool.select(&[], 10_000).unwrap().id, "r1");
    }
}
