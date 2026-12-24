//! Native Rust HTTP/SOCKS proxy pool with latency ranking, cooldown backoff,
//! URL scheme validation, and strict no-Direct fallback.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyEntry {
    pub id: String,
    pub url: String,
    pub enabled: bool,
    pub latency_ms: Option<u64>,
    pub cooldown_until_ms: u64,
    pub fail_count: u32,
}

pub fn validate_proxy_url(raw: &str) -> Result<(), &'static str> {
    let parsed = Url::parse(raw).map_err(|_| "invalid_url")?;
    match parsed.scheme() {
        "http" | "https" | "socks4" | "socks5" | "socks5h" => {}
        _ => return Err("unsupported_scheme"),
    }
    if parsed.host_str().is_none() || parsed.port().is_none() {
        return Err("missing_host_or_port");
    }
    Ok(())
}

/// Masks embedded userinfo credentials before returning a proxy URL to the UI.
pub fn mask_proxy_url(raw: &str) -> String {
    let Ok(mut parsed) = Url::parse(raw) else {
        return raw.to_owned();
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        let _ = parsed.set_username("***");
        let _ = parsed.set_password(Some("***"));
    }
    parsed.to_string()
}

#[derive(Clone, Default)]
pub struct ProxyPool {
    inner: Arc<Mutex<Vec<ProxyEntry>>>,
}

impl ProxyPool {
    pub fn add(&self, id: impl Into<String>, url: impl Into<String>) -> Result<(), &'static str> {
        let u = url.into();
        validate_proxy_url(&u)?;
        if let Ok(mut g) = self.inner.lock() {
            g.push(ProxyEntry {
                id: id.into(),
                url: u,
                enabled: true,
                latency_ms: None,
                cooldown_until_ms: 0,
                fail_count: 0,
            });
        }
        Ok(())
    }

    pub fn ready_count(&self, now_ms: u64) -> usize {
        self.inner.lock().map_or(0, |g| {
            g.iter()
                .filter(|p| p.enabled && p.cooldown_until_ms <= now_ms)
                .count()
        })
    }

    pub fn remove(&self, id: &str) -> bool {
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        let before = g.len();
        g.retain(|p| p.id != id);
        g.len() != before
    }

    pub fn total_count(&self) -> usize {
        self.inner.lock().map_or(0, |g| g.len())
    }

    pub fn list(&self) -> Vec<ProxyEntry> {
        self.inner.lock().map_or_else(|_| Vec::new(), |g| g.clone())
    }

    pub fn save_to_file(&self, path: &std::path::Path) -> std::io::Result<()> {
        let entries = self.list();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(&entries).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, path)
    }

    pub fn load_from_file(&self, path: &std::path::Path) -> usize {
        let Ok(bytes) = std::fs::read(path) else {
            return 0;
        };
        let Ok(entries) = serde_json::from_slice::<Vec<ProxyEntry>>(&bytes) else {
            return 0;
        };
        let valid: Vec<ProxyEntry> = entries
            .into_iter()
            .filter(|e| validate_proxy_url(&e.url).is_ok())
            .collect();
        let count = valid.len();
        if let Ok(mut g) = self.inner.lock() {
            *g = valid;
        }
        count
    }

    /// Selects the fastest healthy proxy. Returns `None` rather than falling back to Direct.
    pub fn select_fastest(&self, now_ms: u64) -> Option<ProxyEntry> {
        let g = self.inner.lock().ok()?;
        g.iter()
            .filter(|p| p.enabled && p.cooldown_until_ms <= now_ms)
            .min_by_key(|p| p.latency_ms.unwrap_or(u64::MAX))
            .cloned()
    }

    pub fn record_ok(&self, id: &str, latency_ms: u64) {
        if let Ok(mut g) = self.inner.lock()
            && let Some(p) = g.iter_mut().find(|p| p.id == id)
        {
            p.latency_ms = Some(latency_ms);
            p.fail_count = 0;
            p.cooldown_until_ms = 0;
        }
    }

    pub fn record_fail(&self, id: &str, now_ms: u64, base_cooldown_ms: u64) {
        if let Ok(mut g) = self.inner.lock()
            && let Some(p) = g.iter_mut().find(|p| p.id == id)
        {
            p.fail_count = p.fail_count.saturating_add(1);
            let backoff =
                base_cooldown_ms.saturating_mul(1u64 << p.fail_count.saturating_sub(1).min(4));
            p.cooldown_until_ms = now_ms.saturating_add(backoff);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_schemes_ranks_by_latency_and_never_falls_back_to_direct() {
        let pool = ProxyPool::default();
        assert!(pool.add("bad", "ftp://127.0.0.1:21").is_err());
        pool.add("slow", "socks5://127.0.0.1:1080").unwrap();
        pool.add("fast", "http://127.0.0.1:8080").unwrap();
        pool.record_ok("slow", 400);
        pool.record_ok("fast", 50);

        assert_eq!(pool.select_fastest(1000).unwrap().id, "fast");
        pool.record_fail("fast", 1000, 10_000);
        assert_eq!(pool.select_fastest(2000).unwrap().id, "slow");
        pool.record_fail("slow", 2000, 10_000);
        // Both cooling down -> None (never implicit Direct!).
        assert!(pool.select_fastest(3000).is_none());
        assert_eq!(pool.ready_count(20_000), 2);

        // Atomic save + reload keeps only valid proxy URLs.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("proxy-pool.json");
        pool.save_to_file(&file).unwrap();
        let restored = ProxyPool::default();
        assert_eq!(restored.load_from_file(&file), 2);
        assert_eq!(restored.total_count(), 2);
    }
}
