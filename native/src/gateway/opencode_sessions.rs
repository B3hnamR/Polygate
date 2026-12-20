//! OpenCode Free persistent session LRU cache ported from `vendor/bridge/server.js`.
//! Preserves upstream prompt/KV cache across turns (max 500 sessions, 3-hour TTL)
//! and supports invalidation (`regenerate`) after a transient 429 gate refusal.
#![allow(dead_code)]
use super::opencode_framing::generate_session_id;
use ring::digest::{SHA256, digest};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;

pub const MAX_SESSIONS: usize = 500;
pub const SESSION_TTL_MS: u64 = 3 * 3600 * 1000;

const SESSION_HEADERS: &[&str] = &[
    "x-opencode-session",
    "x-opencode-session-id",
    "x-session-id",
    "session-id",
    "x-conversation-id",
    "x-9r-session-id",
];

#[derive(Clone)]
struct Entry {
    session_id: String,
    last_seen_ms: u64,
}

#[derive(Default)]
pub struct SessionCache {
    entries: BTreeMap<String, Entry>,
    order: VecDeque<String>,
}

fn sha256_prefix20(input: &str) -> String {
    let sum = digest(&SHA256, input.as_bytes());
    let mut hex = String::with_capacity(20);
    for b in &sum.as_ref()[..10] {
        write!(hex, "{b:02x}").expect("writing to string");
    }
    hex
}

fn sample_content(content: Option<&Value>, max_chars: usize) -> String {
    let Some(val) = content else {
        return String::new();
    };
    if let Some(s) = val.as_str() {
        return s.chars().take(max_chars).collect();
    }
    serde_json::to_string(val)
        .unwrap_or_default()
        .chars()
        .take(max_chars)
        .collect()
}

pub fn lookup_key(headers: &BTreeMap<String, String>, body: Option<&Value>) -> Option<String> {
    for name in SESSION_HEADERS {
        if let Some((_, val)) = headers
            .iter()
            .find(|(k, v)| k.eq_ignore_ascii_case(name) && !v.is_empty())
        {
            let truncated: String = val.chars().take(256).collect();
            return Some(format!("hdr:{truncated}"));
        }
    }
    let msgs = body?.get("messages")?.as_array()?;
    if msgs.is_empty() {
        return None;
    }
    let first = sample_content(msgs.first().and_then(|m| m.get("content")), 1000);
    let second = sample_content(msgs.get(1).and_then(|m| m.get("content")), 1000);
    let sig = format!("{first}::{second}");
    if sig == "::" {
        return None;
    }
    Some(format!("conv:{}", sha256_prefix20(&sig)))
}

impl SessionCache {
    pub fn get_or_create(
        &mut self,
        headers: &BTreeMap<String, String>,
        body: Option<&Value>,
        now_ms: u64,
    ) -> String {
        let key = lookup_key(headers, body);
        if let Some(ref k) = key
            && let Some(existing) = self.entries.get_mut(k)
        {
            if now_ms.saturating_sub(existing.last_seen_ms) < SESSION_TTL_MS {
                existing.last_seen_ms = now_ms;
                let sid = existing.session_id.clone();
                self.touch(k);
                return sid;
            }
            self.remove_key(k);
        }
        let sid = generate_session_id();
        if let Some(k) = key {
            if self.entries.len() >= MAX_SESSIONS {
                self.evict_expired(now_ms);
            }
            if self.entries.len() >= MAX_SESSIONS
                && let Some(oldest) = self.order.pop_front()
            {
                self.entries.remove(&oldest);
            }
            self.order.push_back(k.clone());
            self.entries.insert(
                k,
                Entry {
                    session_id: sid.clone(),
                    last_seen_ms: now_ms,
                },
            );
        }
        sid
    }

    pub fn regenerate(
        &mut self,
        headers: &BTreeMap<String, String>,
        body: Option<&Value>,
        stale_id: &str,
        now_ms: u64,
    ) -> String {
        let doomed: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| e.session_id == stale_id)
            .map(|(k, _)| k.clone())
            .collect();
        for k in doomed {
            self.remove_key(&k);
        }
        self.get_or_create(headers, body, now_ms)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    fn touch(&mut self, key: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_owned());
    }

    fn remove_key(&mut self, key: &str) {
        self.entries.remove(key);
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
    }

    fn evict_expired(&mut self, now_ms: u64) {
        let expired: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| now_ms.saturating_sub(e.last_seen_ms) >= SESSION_TTL_MS)
            .map(|(k, _)| k.clone())
            .collect();
        for k in expired {
            self.remove_key(&k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reuses_session_by_header_and_message_signature_and_regenerates() {
        let mut cache = SessionCache::default();
        let mut h = BTreeMap::new();
        h.insert("X-Session-Id".into(), "client-1".into());
        let first = cache.get_or_create(&h, None, 1_000);
        assert_eq!(first.len(), 30);
        assert_eq!(cache.get_or_create(&h, None, 2_000), first);

        // Expire after 3 hours
        let expired = cache.get_or_create(&h, None, 2_000 + SESSION_TTL_MS);
        assert_ne!(expired, first);

        // Regenerate invalidates stale ID
        let fresh = cache.regenerate(&h, None, &expired, 3_000 + SESSION_TTL_MS);
        assert_ne!(fresh, expired);

        // Fallback conversation signature for headerless clients
        let empty = BTreeMap::new();
        let body = json!({ "messages": [{ "role": "user", "content": "hello world" }] });
        let conv1 = cache.get_or_create(&empty, Some(&body), 10_000);
        let conv2 = cache.get_or_create(&empty, Some(&body), 11_000);
        assert_eq!(conv1, conv2);
    }

    #[test]
    fn evicts_lru_when_full() {
        let mut cache = SessionCache::default();
        let mut first_h = BTreeMap::new();
        first_h.insert("x-session-id".into(), "s0".into());
        let _ = cache.get_or_create(&first_h, None, 1);
        for i in 1..=MAX_SESSIONS {
            let mut h = BTreeMap::new();
            h.insert("x-session-id".into(), format!("s{i}"));
            let _ = cache.get_or_create(&h, None, 1 + i as u64);
        }
        assert_eq!(cache.len(), MAX_SESSIONS);
        assert!(!cache.entries.contains_key("hdr:s0"));
        assert!(cache.entries.contains_key(&format!("hdr:s{MAX_SESSIONS}")));
    }
}
