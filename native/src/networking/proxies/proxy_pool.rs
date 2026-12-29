//! Native Rust HTTP/SOCKS proxy pool with latency ranking, cooldown backoff,
//! URL scheme validation, OpenCode API/model health fields, and strict no-Direct fallback.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use url::Url;

const MAX_STORED: usize = 5_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyEntry {
    pub id: String,
    pub url: String,
    pub enabled: bool,
    pub latency_ms: Option<u64>,
    pub cooldown_until_ms: u64,
    pub fail_count: u32,
    #[serde(default)]
    pub exit_ip: Option<String>,
    #[serde(default)]
    pub added_at: u64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub checked_at: u64,
    #[serde(default)]
    pub deep: bool,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub successes: u32,
    #[serde(default)]
    pub exhausted_until_ms: u64,
    #[serde(default)]
    pub api_ok: Option<bool>,
    #[serde(default)]
    pub api_latency_ms: u64,
    #[serde(default)]
    pub api_checked_at: u64,
}

impl ProxyEntry {
    pub fn new(id: String, url: String, now_ms: u64) -> Self {
        Self {
            id,
            url,
            enabled: true,
            latency_ms: None,
            cooldown_until_ms: 0,
            fail_count: 0,
            exit_ip: None,
            added_at: now_ms,
            status: "untested".to_owned(),
            checked_at: 0,
            deep: false,
            error: String::new(),
            successes: 0,
            exhausted_until_ms: 0,
            api_ok: None,
            api_latency_ms: 0,
            api_checked_at: 0,
        }
    }

    pub fn host(&self) -> String {
        Url::parse(&self.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default()
    }

    pub fn exit_key(&self) -> String {
        self.exit_ip
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.host())
    }
}

pub fn is_entry_usable(p: &ProxyEntry, deep_test: bool, now_ms: u64) -> bool {
    p.enabled
        && p.status == "ready"
        && (!deep_test || p.deep)
        && p.cooldown_until_ms <= now_ms
        && p.exhausted_until_ms <= now_ms
}

pub fn validate_proxy_url(raw: &str) -> Result<(), &'static str> {
    let parsed = Url::parse(raw).map_err(|_| "invalid_url")?;
    match parsed.scheme() {
        "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h" => {}
        _ => return Err("unsupported_scheme"),
    }
    if [parsed.username(), parsed.password().unwrap_or_default()].iter()
        .any(|value| super::native_socks_bridge::pct_decode(value).is_none())
    {
        return Err("invalid_credentials");
    }
    if parsed.host_str().is_none() || parsed.port_or_known_default().is_none_or(|p| p == 0) {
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

pub fn bare_proxy_key(raw: &str) -> String {
    let Ok(u) = Url::parse(raw) else {
        return raw.to_owned();
    };
    let proto = match u.scheme() {
        "socks5h" => "socks5",
        other => other,
    };
    let host = u.host_str().unwrap_or("");
    let port = u.port().unwrap_or(0);
    format!("{proto}://{host}:{port}")
}

#[derive(Clone, Default)]
pub struct ProxyPool {
    inner: Arc<Mutex<Vec<ProxyEntry>>>,
    turns: Arc<Mutex<HashMap<String, usize>>>,
}

impl ProxyPool {
    pub fn next_turn(&self, provider: &str, count: usize) -> usize {
        let mut turns = self.turns.lock().unwrap_or_else(|e| e.into_inner());
        let index = turns.entry(provider.to_owned()).or_default();
        let current = *index % count;
        *index = current + 1;
        current
    }

    /// The public pool's model health is measured against OpenCode only.
    pub fn record_model_refusal(&self, url: &str, now: u64) {
        if let Ok(mut entries) = self.inner.lock()
            && let Some(p) = entries.iter_mut().find(|p| p.url == url)
        {
            p.status = "blocked".into();
            p.error = "OpenCode refused the request (HTTP 403)".into();
            p.checked_at = now;
            p.deep = false;
            p.fail_count = p.fail_count.saturating_add(1);
        }
    }

    pub fn add(&self, id: impl Into<String>, url: impl Into<String>) -> Result<(), &'static str> {
        let u = url.into();
        validate_proxy_url(&u)?;
        if let Ok(mut g) = self.inner.lock() {
            g.push(ProxyEntry::new(id.into(), u, 0));
        }
        Ok(())
    }

    /// Inserts or updates verified HTTPS-alive proxies, sorted by latency and capped at 5,000.
    pub fn upsert_verified(&self, verified: Vec<(String, u64, Option<String>, u64)>) {
        let Ok(mut g) = self.inner.lock() else {
            return;
        };
        let mut by_key: HashMap<String, ProxyEntry> = g
            .drain(..)
            .map(|e| (bare_proxy_key(&e.url), e))
            .collect();
        for (proxy_url, latency_ms, exit_ip, now_ms) in verified {
            if validate_proxy_url(&proxy_url).is_err() {
                continue;
            }
            let key = bare_proxy_key(&proxy_url);
            if let Some(existing) = by_key.get_mut(&key) {
                existing.url = proxy_url;
                existing.latency_ms = Some(latency_ms);
                if exit_ip.is_some() {
                    existing.exit_ip = exit_ip;
                }
                if existing.added_at == 0 {
                    existing.added_at = now_ms;
                }
            } else {
                let mut e = ProxyEntry::new(
                    format!("px-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
                    proxy_url,
                    now_ms,
                );
                e.latency_ms = Some(latency_ms);
                e.exit_ip = exit_ip;
                by_key.insert(key, e);
            }
        }
        let mut next: Vec<ProxyEntry> = by_key.into_values().collect();
        next.sort_by_key(|p| p.latency_ms.unwrap_or(u64::MAX));
        next.truncate(MAX_STORED);
        *g = next;
    }

    pub fn set_api_result(&self, url: &str, ok: bool, latency_ms: u64, at_ms: u64) {
        let target = bare_proxy_key(url);
        if let Ok(mut g) = self.inner.lock()
            && let Some(p) = g.iter_mut().find(|p| p.url == url || bare_proxy_key(&p.url) == target)
        {
            p.api_ok = Some(ok);
            p.api_latency_ms = if ok { latency_ms } else { 0 };
            p.api_checked_at = at_ms;
            if !ok {
                if matches!(p.status.as_str(), "" | "untested" | "reachable" | "ready") {
                    p.status = "unreachable".to_owned();
                    p.error = "No usable reply from the OpenCode API (refused, hijacked or too slow)".to_owned();
                    p.deep = false;
                }
            } else if p.status == "unreachable" && p.error.starts_with("No usable reply") {
                p.status = "untested".to_owned();
                p.error.clear();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_health(
        &self,
        url: &str,
        status: &str,
        latency_ms: u64,
        deep: bool,
        error: &str,
        cool_until_ms: u64,
        exhausted_until_ms: u64,
        at_ms: u64,
    ) {
        let target = bare_proxy_key(url);
        if let Ok(mut g) = self.inner.lock()
            && let Some(p) = g.iter_mut().find(|p| p.url == url || bare_proxy_key(&p.url) == target)
        {
            p.status = status.to_owned();
            p.deep = deep;
            p.error = error.to_owned();
            p.checked_at = at_ms;
            p.cooldown_until_ms = cool_until_ms;
            if exhausted_until_ms > 0 || status == "ready" {
                p.exhausted_until_ms = exhausted_until_ms;
            }
            if latency_ms > 0 {
                p.latency_ms = Some(latency_ms);
            }
            if matches!(status, "ready" | "reachable") {
                p.fail_count = 0;
                p.successes = p.successes.saturating_add(1);
            } else if status != "untested" && status != "exhausted" {
                p.fail_count = p.fail_count.saturating_add(1);
            }
        }
    }

    /// Marks the given proxy and all siblings sharing the same exit IP/host as exhausted until `until_ms`.
    pub fn mark_exhausted_exit(&self, url: &str, until_ms: u64, at_ms: u64) {
        let target = bare_proxy_key(url);
        if let Ok(mut g) = self.inner.lock() {
            let exit_key = g
                .iter()
                .find(|p| p.url == url || bare_proxy_key(&p.url) == target)
                .map(ProxyEntry::exit_key);
            for p in g.iter_mut() {
                let matches = p.url == url
                    || bare_proxy_key(&p.url) == target
                    || exit_key.as_deref().is_some_and(|k| !k.is_empty() && p.exit_key() == k);
                if matches {
                    p.status = "exhausted".to_owned();
                    p.exhausted_until_ms = until_ms;
                    p.cooldown_until_ms = until_ms;
                    p.checked_at = at_ms;
                    p.fail_count = 0;
                    p.error = "The daily Free allowance of this exit address is used up (resets at 00:00 UTC)".to_owned();
                }
            }
        }
    }

    pub fn ready_count(&self, now_ms: u64) -> usize {
        self.inner.lock().map_or(0, |g| {
            g.iter()
                .filter(|p| p.enabled && p.cooldown_until_ms <= now_ms && p.exhausted_until_ms <= now_ms)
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

    pub fn remove_by_url_or_masked(&self, urls: &std::collections::HashSet<&str>) -> usize {
        let Ok(mut g) = self.inner.lock() else {
            return 0;
        };
        let before = g.len();
        g.retain(|p| {
            let masked = mask_proxy_url(&p.url);
            let bare = bare_proxy_key(&p.url);
            !urls.contains(p.url.as_str())
                && !urls.contains(masked.as_str())
                && !urls.contains(bare.as_str())
        });
        before - g.len()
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

    /// Selects the fastest healthy proxy. Prefers model-ready entries when any exist.
    /// Returns `None` rather than falling back to Direct.
    pub fn select_fastest(&self, now_ms: u64) -> Option<ProxyEntry> {
        let g = self.inner.lock().ok()?;
        let ready = g
            .iter()
            .filter(|p| is_entry_usable(p, false, now_ms))
            .min_by_key(|p| p.latency_ms.unwrap_or(u64::MAX));
        if ready.is_some() {
            return ready.cloned();
        }
        g.iter()
            .filter(|p| p.enabled && p.cooldown_until_ms <= now_ms && p.exhausted_until_ms <= now_ms)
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
            p.successes = p.successes.saturating_add(1);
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

    #[test]
    fn upsert_verified_and_exhaust_sibling_exits() {
        let pool = ProxyPool::default();
        pool.upsert_verified(vec![
            ("http://1.2.3.4:8080".into(), 220, Some("8.8.8.8".into()), 100),
            ("socks5://5.6.7.8:1080".into(), 90, Some("8.8.8.8".into()), 100),
            ("http://9.9.9.9:3128".into(), 150, Some("1.1.1.1".into()), 100),
        ]);
        assert_eq!(pool.total_count(), 3);
        pool.mark_exhausted_exit("http://1.2.3.4:8080", 50_000, 1_000);
        assert_eq!(pool.ready_count(2_000), 1);
        assert_eq!(pool.select_fastest(2_000).unwrap().url, "http://9.9.9.9:3128");
    }
}
