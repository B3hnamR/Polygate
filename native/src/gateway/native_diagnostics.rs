//! Native Rust event logbook and diagnostics summary store.
//! Replaces the Bun in-memory event ring buffer, filtering, and NDJSON/text export.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const MAX_EVENTS: usize = 500;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEvent {
    #[serde(default)]
    pub id: u64,
    pub ts_ms: u64,
    pub level: String,
    pub tag: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

struct EventBookInner {
    next_id: u64,
    events: VecDeque<LogEvent>,
}

impl Default for EventBookInner {
    fn default() -> Self {
        Self {
            next_id: 1,
            events: VecDeque::new(),
        }
    }
}

#[derive(Clone, Default)]
pub struct EventLogbook {
    inner: Arc<Mutex<EventBookInner>>,
}

impl EventLogbook {
    pub fn push(&self, mut event: LogEvent) {
        event.message = event.message.chars().take(600).collect();
        if let Ok(mut g) = self.inner.lock() {
            event.id = g.next_id;
            g.next_id = g.next_id.saturating_add(1);
            if g.events.len() >= MAX_EVENTS {
                g.events.pop_front();
            }
            g.events.push_back(event);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.events.clear();
        }
    }

    pub fn query(&self, level: Option<&str>, tag: Option<&str>, limit: usize) -> Vec<LogEvent> {
        let Ok(g) = self.inner.lock() else {
            return Vec::new();
        };
        g.events
            .iter()
            .rev()
            .filter(|e| level.is_none_or(|l| e.level.eq_ignore_ascii_case(l)))
            .filter(|e| tag.is_none_or(|t| e.tag.eq_ignore_ascii_case(t)))
            .take(limit.clamp(1, MAX_EVENTS))
            .cloned()
            .collect()
    }

    pub fn export_ndjson(&self, level: Option<&str>, tag: Option<&str>) -> String {
        self.query(level, tag, MAX_EVENTS)
            .into_iter()
            .filter_map(|e| serde_json::to_string(&e).ok())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn export_text(&self, level: Option<&str>, tag: Option<&str>) -> String {
        self.query(level, tag, MAX_EVENTS)
            .into_iter()
            .map(|e| format!("{} [{}] ({}) {}", e.ts_ms, e.level, e.tag, e.message))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn diagnostics_summary(&self, failure_limit: usize) -> Value {
        let failures = self.query(Some("error"), None, failure_limit);
        let warnings = self.query(Some("warn"), None, failure_limit);
        json!({
            "failures": failures,
            "warnings": warnings,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_exports_and_bounds_event_ring_buffer() {
        let book = EventLogbook::default();
        for i in 0..(MAX_EVENTS + 10) {
            book.push(LogEvent {
                id: 0,
                ts_ms: i as u64,
                level: if i % 5 == 0 {
                    "error".into()
                } else {
                    "info".into()
                },
                tag: if i % 2 == 0 {
                    "gateway".into()
                } else {
                    "auth".into()
                },
                message: format!("event-{i}"),
                status: if i % 5 == 0 { Some(502) } else { None },
                provider: Some("zai".into()),
            });
        }
        assert_eq!(book.query(None, None, 1000).len(), MAX_EVENTS);
        let newest = book.query(None, None, 1);
        assert_eq!(newest[0].id, (MAX_EVENTS + 10) as u64);
        let errs = book.query(Some("error"), Some("gateway"), 5);
        assert!(!errs.is_empty());
        assert!(
            errs.iter()
                .all(|e| e.level == "error" && e.tag == "gateway")
        );
        assert!(
            book.export_ndjson(Some("error"), None)
                .contains("\"status\":502")
        );
        assert!(book.export_text(Some("info"), None).contains("[info]"));
        assert!(
            book.diagnostics_summary(5)["failures"]
                .as_array()
                .unwrap()
                .len()
                <= 5
        );
        book.clear();
        assert!(book.query(None, None, 10).is_empty());
    }
}
