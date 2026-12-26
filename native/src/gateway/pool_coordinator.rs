//! Isolated per-provider account pool coordinator for Bun-free multi-account orchestration.
//! Tracks account eligibility, per-account in-flight RAII leases, session affinity,
//! cooldowns, credit exhaustion, and an edge circuit breaker without sharing state across providers.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolAccount {
    pub id: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ms: Option<u64>,
    pub credits: Option<f64>,
    pub paused: bool,
    pub disabled: bool,
    pub exceeded: bool,
    pub cooldown_until_ms: u64,
    pub last_used_ms: u64,
    pub in_flight: usize,
    pub fail_count: u32,
}

impl PoolAccount {
    pub fn is_eligible(&self, now_ms: u64, max_in_flight: usize) -> bool {
        !self.paused
            && !self.disabled
            && !self.exceeded
            && self.credits.is_none_or(|c| c > 0.0)
            && self.cooldown_until_ms <= now_ms
            && self.in_flight < max_in_flight
    }

    pub fn needs_refresh(&self, now_ms: u64, lead_ms: u64) -> bool {
        self.refresh_token.as_deref().is_some_and(|s| !s.is_empty())
            && self
                .expires_at_ms
                .is_some_and(|exp| exp <= now_ms.saturating_add(lead_ms))
    }
}

#[derive(Debug, Clone)]
pub struct PoolConfig {
    pub max_in_flight_per_account: usize,
    pub max_attempts: usize,
    pub cooldown_ms: u64,
    pub refresh_lead_ms: u64,
    pub affinity_ttl_ms: u64,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            max_in_flight_per_account: 2,
            max_attempts: 3,
            cooldown_ms: 60_000,
            refresh_lead_ms: 300_000,
            affinity_ttl_ms: 1_800_000,
        }
    }
}

struct Inner {
    accounts: BTreeMap<String, PoolAccount>,
    affinity: HashMap<String, (String, u64)>,
    cursors: HashMap<String, String>,
}

/// Thread-safe, per-provider account pool. Each provider instance owns its own `PoolCoordinator`.
#[derive(Clone)]
pub struct PoolCoordinator {
    config: PoolConfig,
    inner: Arc<Mutex<Inner>>,
}

pub struct AccountLease {
    pool: PoolCoordinator,
    pub account: PoolAccount,
    released: bool,
}

tokio::task_local! {static ACCOUNT:std::cell::RefCell<String>;}
pub(super) async fn track_account<F: std::future::Future>(f: F) -> (F::Output, String) {
    ACCOUNT
        .scope(Default::default(), async {
            let out = f.await;
            (out, ACCOUNT.with(|a| a.take()))
        })
        .await
}
fn track(id: &str) {
    let _ = ACCOUNT.try_with(|a| a.replace(id.to_owned()));
}

impl Drop for AccountLease {
    fn drop(&mut self) {
        if !self.released {
            self.pool.release(&self.account.id);
        }
    }
}

impl AccountLease {
    pub fn finish_ok(mut self, now_ms: u64) {
        self.released = true;
        self.pool.mark_success(&self.account.id, now_ms);
    }

    pub fn finish_fail(mut self, status: u16, exhausted: bool, retry_after_ms: u64, now_ms: u64) {
        self.released = true;
        self.pool
            .mark_failure(&self.account.id, status, exhausted, retry_after_ms, now_ms);
    }
}

impl PoolCoordinator {
    pub fn new(config: PoolConfig) -> Self {
        Self {
            config,
            inner: Arc::new(Mutex::new(Inner {
                accounts: BTreeMap::new(),
                affinity: HashMap::new(),
                cursors: HashMap::new(),
            })),
        }
    }

    pub fn config(&self) -> &PoolConfig {
        &self.config
    }

    pub fn upsert(&self, account: PoolAccount) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.accounts.insert(account.id.clone(), account);
        }
    }

    /// Upserts from vault settings while preserving live `in_flight`, `fail_count`,
    /// `last_used_ms`, active cooldowns, and newer in-memory refreshed tokens.
    pub fn sync_upsert(&self, mut incoming: PoolAccount) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(prev) = guard.accounts.get(&incoming.id) {
                incoming.in_flight = prev.in_flight;
                incoming.fail_count = prev.fail_count;
                incoming.last_used_ms = prev.last_used_ms;
                incoming.cooldown_until_ms = incoming.cooldown_until_ms.max(prev.cooldown_until_ms);
                let prev_newer = match (prev.expires_at_ms, incoming.expires_at_ms) {
                    (Some(p), Some(i)) => p > i,
                    _ => false,
                };
                if prev_newer && prev.access_token != incoming.access_token {
                    incoming.access_token = prev.access_token.clone();
                    incoming.refresh_token = prev.refresh_token.clone();
                    incoming.expires_at_ms = prev.expires_at_ms;
                }
            }
            guard.accounts.insert(incoming.id.clone(), incoming);
        }
    }

    pub fn reset_account(&self, id: &str) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(acct) = guard.accounts.get_mut(id)
        {
            acct.fail_count = 0;
            acct.cooldown_until_ms = 0;
            acct.exceeded = false;
        }
    }

    pub fn retain_ids(&self, keep: &std::collections::HashSet<String>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.accounts.retain(|id, _| keep.contains(id));
            guard
                .affinity
                .retain(|_, (acct_id, _)| keep.contains(acct_id));
        }
    }

    pub fn ready_count(&self, now_ms: u64) -> usize {
        self.inner.lock().map_or(0, |guard| {
            guard
                .accounts
                .values()
                .filter(|a| a.is_eligible(now_ms, self.config.max_in_flight_per_account))
                .count()
        })
    }

    pub fn total_count(&self) -> usize {
        self.inner.lock().map_or(0, |g| g.accounts.len())
    }

    pub fn in_flight_for(&self, id: &str) -> usize {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.accounts.get(id).map(|a| a.in_flight))
            .unwrap_or(0)
    }

    pub fn in_flight_total(&self) -> usize {
        self.inner
            .lock()
            .map_or(0, |g| g.accounts.values().map(|a| a.in_flight).sum())
    }

    #[cfg(test)]
    pub(super) fn test_account(&self, id: &str) -> Option<PoolAccount> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.accounts.get(id).cloned())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn scheduled(
        &self,
        provider: &str,
        settings: &serde_json::Value,
        model: &str,
        affinity: Option<&str>,
        exclude: &[String],
        now: u64,
    ) -> Option<AccountLease> {
        let cfg = &settings[provider];
        let strategy = cfg["strategy"].as_str().unwrap_or(match provider {
            "workbuddy" => "weighted",
            "qwenwork" => "failover",
            _ => "round_robin",
        });
        let mut g = self.inner.lock().ok()?;
        let rows = cfg["accounts"].as_array();
        let meta = |id: &str| {
            rows.and_then(|rows| {
                rows.iter()
                    .enumerate()
                    .find(|(_, v)| v["id"] == id || v["uid"] == id)
            })
        };
        let cursor = match provider {
            "workbuddy" => model,
            _ => provider,
        };
        let prev = g
            .cursors
            .get(cursor)
            .map(String::as_str)
            .or_else(|| cfg["selected"].as_str());
        let mut all: Vec<_> = g.accounts.values().collect();
        all.sort_by_key(|a| meta(&a.id).map_or(usize::MAX, |(i, _)| i));
        if provider == "qwenwork" && !all.is_empty() {
            let manual = cfg["next"].as_str().and_then(|id| {
                all.iter().position(|a| {
                    a.id == id
                        && a.is_eligible(now, self.config.max_in_flight_per_account)
                        && !exclude.contains(&a.id)
                })
            });
            let start = manual
                .or_else(|| {
                    prev.and_then(|id| all.iter().position(|a| a.id == id))
                        .map(|i| i + usize::from(strategy == "round_robin"))
                })
                .unwrap_or_default()
                % all.len();
            all.rotate_left(start);
        }
        let max_in_flight = if provider == "zai" {
            cfg.get("maxInFlightPerAccount")
                .or_else(|| cfg.get("settings").and_then(|s| s.get("maxInFlightPerAccount")))
                .and_then(serde_json::Value::as_u64)
                .filter(|&n| n > 0)
                .map_or(self.config.max_in_flight_per_account, |n| n as usize)
        } else {
            self.config.max_in_flight_per_account
        };
        let eligible: Vec<_> = all
            .into_iter()
            .filter(|a| {
                !exclude.contains(&a.id)
                    && a.is_eligible(now, max_in_flight)
                    && (provider != "zai"
                        || meta(&a.id).is_none_or(|(_, m)| {
                            zai_meta_eligible(
                                m,
                                model,
                                a.refresh_token.as_deref().is_some_and(|s| !s.is_empty()),
                                now,
                            )
                        }))
            })
            .collect();
        let first = *eligible.first()?;
        let sticky = affinity
            .and_then(|k| g.affinity.get(k))
            .filter(|(_, t)| t.saturating_add(self.config.affinity_ttl_ms) > now)
            .and_then(|(id, _)| eligible.iter().find(|a| a.id == *id).copied());
        let quota = |a: &PoolAccount| {
            meta(&a.id)
                .and_then(|(_, v)| v["quotas"][model]["remaining"].as_u64())
                .unwrap_or(u64::MAX)
        };
        let selected = match strategy {
            _ if provider == "qwenwork" => first,
            _ if provider == "zai" && sticky.is_some() => sticky?,
            "round_robin" => {
                let at = prev
                    .and_then(|id| eligible.iter().position(|a| a.id == id))
                    .map_or(0, |i| (i + 1) % eligible.len());
                eligible[at]
            }
            "weighted" => {
                let weight = |a: &PoolAccount| {
                    a.credits.unwrap_or(1.).max(1.).sqrt() / (1. + a.in_flight as f64)
                };
                let mut draw = (uuid::Uuid::new_v4().as_u128() >> 75) as f64
                    / ((1u64 << 53) as f64)
                    * eligible.iter().map(|a| weight(a)).sum::<f64>();
                eligible
                    .iter()
                    .copied()
                    .find(|a| {
                        draw -= weight(a);
                        draw <= 0.
                    })
                    .unwrap_or(first)
            }
            "least_in_flight" => *eligible
                .iter()
                .min_by_key(|a| (a.in_flight, a.last_used_ms))?,
            "lru" => *eligible
                .iter()
                .min_by_key(|a| (a.last_used_ms, a.in_flight))?,
            "drain_first" => *eligible.iter().min_by_key(|a| {
                (
                    quota(a),
                    meta(&a.id)
                        .and_then(|(_, v)| v["quotas"][model]["resetsAt"].as_u64())
                        .unwrap_or(u64::MAX),
                    a.in_flight,
                    a.last_used_ms,
                )
            })?,
            "quota_aware" => *eligible
                .iter()
                .min_by_key(|a| (std::cmp::Reverse(quota(a)), a.in_flight, a.last_used_ms))?,
            _ => first,
        };
        let id = selected.id.clone();
        if provider != "qwenwork" || (strategy == "round_robin" && exclude.is_empty()) {
            g.cursors.insert(cursor.into(), id.clone());
        }
        if let Some(k) = affinity.filter(|_| provider == "zai") {
            g.affinity
                .retain(|_, (_, t)| t.saturating_add(self.config.affinity_ttl_ms) > now);
            g.affinity.insert(k.into(), (id.clone(), now));
        }
        let a = g.accounts.get_mut(&id)?;
        a.in_flight += 1;
        a.last_used_ms = now;
        track(&a.id);
        Some(AccountLease {
            account: a.clone(),
            pool: self.clone(),
            released: false,
        })
    }

    pub fn select_qwen_after_success(&self, id: &str) {
        if let Ok(mut g) = self.inner.lock() {
            g.cursors.insert("qwenwork".to_owned(), id.to_owned());
        }
    }

    pub fn acquire_only(&self, target_id: &str, now_ms: u64) -> Option<AccountLease> {
        let mut guard = self.inner.lock().ok()?;
        let max_in_flight = self.config.max_in_flight_per_account;
        let acct = guard.accounts.get_mut(target_id)?;
        if !acct.is_eligible(now_ms, max_in_flight) {
            return None;
        }
        acct.in_flight += 1;
        acct.last_used_ms = now_ms;
        let snapshot = acct.clone();
        drop(guard);
        track(&snapshot.id);
        Some(AccountLease {
            pool: self.clone(),
            account: snapshot,
            released: false,
        })
    }

    pub fn clear_refresh_token(&self, id: &str) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(acct) = guard.accounts.get_mut(id)
        {
            acct.refresh_token = None;
        }
    }

    pub fn update_tokens(
        &self,
        id: &str,
        access_token: String,
        refresh_token: Option<String>,
        expires_at_ms: Option<u64>,
    ) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(acct) = guard.accounts.get_mut(id)
        {
            acct.access_token = access_token;
            if let Some(rt) = refresh_token {
                acct.refresh_token = Some(rt);
            }
            if let Some(exp) = expires_at_ms {
                acct.expires_at_ms = Some(exp);
            }
        }
    }

    pub fn update_credits(&self, id: &str, credits: f64) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(acct) = guard.accounts.get_mut(id)
        {
            acct.credits = Some(credits);
            acct.exceeded = credits <= 0.0;
        }
    }

    /// Acquires the best eligible account lease (honoring session affinity, then LRU).
    pub fn acquire(
        &self,
        affinity_key: Option<&str>,
        exclude: &[String],
        now_ms: u64,
    ) -> Option<AccountLease> {
        self.acquire_matching(affinity_key, exclude, now_ms, |_| true)
    }

    pub fn acquire_matching(
        &self,
        affinity_key: Option<&str>,
        exclude: &[String],
        now_ms: u64,
        accept: impl Fn(&str) -> bool,
    ) -> Option<AccountLease> {
        let mut guard = self.inner.lock().ok()?;
        let max_in_flight = self.config.max_in_flight_per_account;
        let ttl = self.config.affinity_ttl_ms;
        guard
            .affinity
            .retain(|_, (_, last)| last.saturating_add(ttl) > now_ms);

        let preferred_id = affinity_key
            .and_then(|k| guard.affinity.get(k))
            .map(|(id, _)| id.clone())
            .filter(|id| {
                accept(id)
                    && !exclude.contains(id)
                    && guard
                        .accounts
                        .get(id)
                        .is_some_and(|a| a.is_eligible(now_ms, max_in_flight))
            });

        let chosen_id = preferred_id.or_else(|| {
            guard
                .accounts
                .values()
                .filter(|a| {
                    accept(&a.id)
                        && !exclude.contains(&a.id)
                        && a.is_eligible(now_ms, max_in_flight)
                })
                .min_by_key(|a| (a.in_flight, a.last_used_ms))
                .map(|a| a.id.clone())
        })?;

        let acct = guard.accounts.get_mut(&chosen_id)?;
        acct.in_flight += 1;
        acct.last_used_ms = now_ms;
        let snapshot = acct.clone();
        if let Some(key) = affinity_key {
            guard.affinity.insert(key.to_owned(), (chosen_id, now_ms));
        }
        drop(guard);
        track(&snapshot.id);
        Some(AccountLease {
            pool: self.clone(),
            account: snapshot,
            released: false,
        })
    }

    fn release(&self, id: &str) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(acct) = guard.accounts.get_mut(id)
        {
            acct.in_flight = acct.in_flight.saturating_sub(1);
        }
    }

    fn mark_success(&self, id: &str, now_ms: u64) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(acct) = guard.accounts.get_mut(id)
        {
            acct.in_flight = acct.in_flight.saturating_sub(1);
            acct.fail_count = 0;
            acct.cooldown_until_ms = 0;
            acct.last_used_ms = now_ms;
        }
    }

    fn mark_failure(
        &self,
        id: &str,
        status: u16,
        exhausted: bool,
        retry_after_ms: u64,
        now_ms: u64,
    ) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(acct) = guard.accounts.get_mut(id)
        {
            acct.in_flight = acct.in_flight.saturating_sub(1);
            acct.fail_count = acct.fail_count.saturating_add(1);
            if exhausted {
                acct.exceeded = true;
                acct.credits = Some(0.0);
                return;
            }
            if status == 429 || status == 401 || status == 403 || status == 405 || status >= 500 {
                let backoff = self
                    .config
                    .cooldown_ms
                    .saturating_mul(1u64 << acct.fail_count.saturating_sub(1).min(4));
                acct.cooldown_until_ms = now_ms.saturating_add(retry_after_ms.max(backoff));
            }
        }
    }
}

fn zai_meta_eligible(meta: &serde_json::Value, model: &str, has_refresh: bool, now: u64) -> bool {
    if meta.get("problem").and_then(serde_json::Value::as_str).is_some_and(|s| !s.trim().is_empty())
        || meta.get("deathReason").and_then(serde_json::Value::as_str).is_some_and(|s| !s.trim().is_empty())
        || meta.get("suspended").and_then(serde_json::Value::as_bool) == Some(true)
    {
        return false;
    }
    let exp = meta.get("expiresAt").and_then(serde_json::Value::as_u64).unwrap_or(0);
    if exp > 0 && exp <= now && !has_refresh {
        return false;
    }
    if meta.get("blocked").and_then(|b| b.get(model)).is_some_and(|v| !v.is_null()) {
        return false;
    }
    if meta.get("exhausted").and_then(|e| e.get(model)).and_then(serde_json::Value::as_u64).unwrap_or(0) > now {
        return false;
    }
    if meta
        .get("modelCaps")
        .and_then(|c| c.get(model))
        .and_then(|e| e.get("releaseAt"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
        > now
    {
        return false;
    }
    if let Some(plans) = meta.get("plans").and_then(serde_json::Value::as_array)
        && !plans.is_empty()
    {
        let active = plans.iter().any(|p| {
            let st = p.get("status").and_then(serde_json::Value::as_str) == Some("active");
            let sa = p.get("startsAt").or_else(|| p.get("starts_at")).and_then(serde_json::Value::as_f64).unwrap_or(0.0);
            let ea = p.get("endsAt").or_else(|| p.get("ends_at")).and_then(serde_json::Value::as_f64).unwrap_or(0.0);
            let sa_ms = if sa > 0.0 && sa < 1_000_000_000_000.0 { sa * 1000.0 } else { sa };
            let ea_ms = if ea > 0.0 && ea < 1_000_000_000_000.0 { ea * 1000.0 } else { ea };
            st && (sa_ms == 0.0 || sa_ms <= now as f64) && (ea_ms == 0.0 || ea_ms > now as f64)
        });
        if !active {
            return false;
        }
    }
    if let Some(quotas) = meta.get("quotas").and_then(serde_json::Value::as_object)
        && !quotas.is_empty()
    {
        let Some(q) = quotas.get(model) else {
            return false;
        };
        let starts = q.get("startsAt").and_then(serde_json::Value::as_u64).unwrap_or(0);
        if starts > now.saturating_add(5_000) {
            return false;
        }
        let rem = q.get("remaining").and_then(serde_json::Value::as_f64).unwrap_or(0.0);
        if rem <= 0.0 {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_selection_respects_policy_and_exhaustion() {
        for (provider, strategy, expected) in [
            ("workbuddy", "sequential", "b"),
            ("workbuddy", "round_robin", "a"),
            ("qwenwork", "round_robin", "a"),
            ("qwenwork", "failover", "b"),
        ] {
            let pool = PoolCoordinator::new(Default::default());
            pool.upsert(mk("a", 10.));
            pool.upsert(mk("b", 5.));
            let settings = serde_json::json!({(provider):{"strategy":strategy,"accounts":[{"id":"b"},{"id":"a"}]}});
            let pick = |now| {
                pool.scheduled(provider, &settings, "demo", None, &[], now)
                    .unwrap()
                    .account
                    .id
                    .clone()
            };
            assert_eq!(pick(100), "b");
            assert_eq!(pick(200), expected);
            pool.update_credits("b", 0.);
            assert_eq!(pick(300), "a");
        }
    }

    #[test]
    fn failover_only_remembers_success_and_rotating_retries_do_not_advance() {
        for strategy in ["failover", "round_robin"] {
            let pool = PoolCoordinator::new(Default::default());
            for id in ["a", "b", "c"] {
                pool.upsert(mk(id, 5.));
            }
            let s = serde_json::json!({"qwenwork":{"strategy":strategy,"accounts":[{"id":"a"},{"id":"b"},{"id":"c"}]}});
            let pick = |exclude: &[String]| {
                pool.scheduled("qwenwork", &s, "m", None, exclude, 100)
                    .unwrap()
                    .account
                    .id
                    .clone()
            };
            assert_eq!(pick(&[]), "a");
            assert_eq!(pick(&["a".into()]), "b");
            if strategy == "failover" {
                assert_eq!(pick(&[]), "a");
                pool.select_qwen_after_success("b");
            }
            assert_eq!(pick(&[]), "b");
        }
    }

    fn mk(id: &str, credits: f64) -> PoolAccount {
        PoolAccount {
            id: id.into(),
            access_token: format!("tok-{id}"),
            refresh_token: Some(format!("ref-{id}")),
            expires_at_ms: Some(10_000),
            credits: Some(credits),
            paused: false,
            disabled: false,
            exceeded: false,
            cooldown_until_ms: 0,
            last_used_ms: 0,
            in_flight: 0,
            fail_count: 0,
        }
    }

    #[test]
    fn enforces_affinity_in_flight_limits_cooldowns_and_exhaustion() {
        let pool = PoolCoordinator::new(PoolConfig {
            max_in_flight_per_account: 1,
            cooldown_ms: 5_000,
            ..Default::default()
        });
        pool.upsert(mk("a1", 10.0));
        pool.upsert(mk("a2", 10.0));
        assert_eq!(pool.ready_count(1000), 2);

        let lease1 = pool.acquire(Some("sess-1"), &[], 1000).unwrap();
        assert_eq!(lease1.account.id, "a1");
        assert_eq!(pool.ready_count(1000), 1);
        lease1.finish_ok(1100);

        // Affinity reuses a1.
        let lease2 = pool.acquire(Some("sess-1"), &[], 1200).unwrap();
        assert_eq!(lease2.account.id, "a1");
        lease2.finish_fail(429, false, 0, 1300);

        // After 429 cooldown, rotates cleanly to a2.
        let lease3 = pool.acquire(Some("sess-1"), &[], 1400).unwrap();
        assert_eq!(lease3.account.id, "a2");
        lease3.finish_fail(402, true, 0, 1500);
        assert_eq!(pool.ready_count(1500), 0);
        assert_eq!(pool.ready_count(7000), 1);
    }

    #[test]
    fn sync_upsert_preserves_live_state_and_newer_tokens() {
        let pool = PoolCoordinator::new(PoolConfig {
            max_in_flight_per_account: 2,
            cooldown_ms: 5_000,
            ..Default::default()
        });
        pool.upsert(mk("a1", 10.0));
        let lease = pool.acquire(None, &[], 1_000).unwrap();
        lease.finish_fail(429, false, 9_000, 1_000);
        let held = pool.acquire(None, &[], 11_000).unwrap();
        pool.update_tokens(
            "a1",
            "newer-tok".into(),
            Some("newer-ref".into()),
            Some(99_000),
        );

        let mut stale = mk("a1", 8.0);
        stale.access_token = "older-tok".into();
        stale.expires_at_ms = Some(50_000);
        stale.cooldown_until_ms = 2_000;
        pool.sync_upsert(stale);

        let snap = pool
            .inner
            .lock()
            .unwrap()
            .accounts
            .get("a1")
            .cloned()
            .unwrap();
        assert_eq!(snap.in_flight, 1);
        assert_eq!(snap.fail_count, 1);
        assert_eq!(snap.cooldown_until_ms, 10_000);
        assert_eq!(snap.access_token, "newer-tok");
        assert_eq!(snap.expires_at_ms, Some(99_000));
        drop(held);
    }
}
