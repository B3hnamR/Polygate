//! Native Rust event logbook and diagnostics summary store.
//! Replaces the Bun in-memory event ring buffer, filtering, and NDJSON/text export.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
const MAX_EVENTS: usize = 50_000;
const DAY: u64 = 86_400_000;

pub fn redact(text: &str) -> String {
    static SECRET: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?i)(?:bearer\s+|(?:api[_-]?key|token|password|secret|cookie)["']?\s*[:=]\s*["']?)[^\s,;"']+|(?:https?|socks5)://\S+|[A-Za-z0-9+/]{43}=|\b(?:sk-|pg[-_]|eyJ)[\w.-]{10,}"#).unwrap()
    });
    SECRET
        .replace_all(text, "[redacted]")
        .chars()
        .take(600)
        .collect()
}

fn files(dir: &Path, cutoff: u64) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = file.path();
        if path.extension().is_none_or(|x| x != "ndjson") {
            continue;
        }
        if let Some(day) = path
            .file_stem()
            .and_then(|v| v.to_str())
            .and_then(|v| v.parse::<u64>().ok())
        {
            if day < cutoff {
                let _ = std::fs::remove_file(path);
            } else {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths
}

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
    day: u64,
    next_id: u64,
    events: VecDeque<LogEvent>,
}

impl Default for EventBookInner {
    fn default() -> Self {
        Self {
            day: 0,
            next_id: 1,
            events: VecDeque::new(),
        }
    }
}

#[derive(Clone, Default)]
pub struct EventLogbook {
    dir: Option<PathBuf>,
    inner: Arc<Mutex<EventBookInner>>,
}

#[path = "../../dashboard/log_actions.rs"]
mod actions;

impl EventLogbook {
    pub fn record_start(&self, address: &str) {
        if let Ok(addr) = address.parse::<std::net::SocketAddr>() {
            self.record("gateway", format!("Polygate {} listening at {addr}", env!("CARGO_PKG_VERSION")), 200);
        }
    }

    pub fn record_admin(&self, path: &str, status: u16) {
        let Some((source, label)) = actions::action_for(path) else { return };
        let message = if status >= 400 {
            format!("{} failed: HTTP {status}", actions::ATTEMPT_SUFFIX.replace(label, ""))
        } else {
            label.to_owned()
        };
        self.record(source, message, status);
    }

    pub fn record(&self, source: &str, message: String, status: u16) {
        self.push(LogEvent {
            ts_ms: super::native_keys::now_ms(),
            tag: source.into(),
            level: if status >= 400 { "warn" } else { "info" }.into(),
            status: Some(status),
            message,
            ..Default::default()
        });
    }

    pub fn open(root: &Path) -> Self {
        let dir = root.join("events");
        let _ = std::fs::create_dir_all(&dir);
        let mut g = EventBookInner::default();
        let now = super::native_keys::now_ms();
        g.day = now / DAY;
        for path in files(&dir, g.day.saturating_sub(7)) {
            let Ok(file) = std::fs::File::open(path) else {
                continue;
            };
            for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
                if let Ok(e) = serde_json::from_str::<LogEvent>(&line)
                    && e.ts_ms >= now.saturating_sub(7 * DAY)
                {
                    g.next_id = g.next_id.max(e.id.saturating_add(1));
                    if g.events.len() >= MAX_EVENTS {
                        g.events.pop_front();
                    }
                    g.events.push_back(e);
                }
            }
        }
        Self {
            dir: Some(dir),
            inner: Arc::new(Mutex::new(g)),
        }
    }
    pub fn push(&self, mut event: LogEvent) {
        event.message = redact(&event.message);
        event.provider = event.provider.map(|p| redact(&p));
        if let Ok(mut g) = self.inner.lock() {
            event.id = g.next_id;
            g.next_id = g.next_id.saturating_add(1);
            if g.events.len() >= MAX_EVENTS {
                g.events.pop_front();
            }
            if let Some(dir) = &self.dir {
                let now = super::native_keys::now_ms();
                if g.day != now / DAY {
                    g.day = now / DAY;
                    files(dir, g.day.saturating_sub(7));
                }
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dir.join(format!("{}.ndjson", g.day)))
                    && let Ok(line) = serde_json::to_string(&event)
                {
                    let _ = writeln!(file, "{line}");
                }
            }
            g.events.push_back(event);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.events.clear();
            if let Some(dir) = &self.dir {
                files(dir, u64::MAX);
            }
        }
    }

    pub fn query(&self, level: Option<&str>, tag: Option<&str>, limit: usize) -> Vec<LogEvent> {
        let Ok(g) = self.inner.lock() else {
            return Vec::new();
        };
        let cutoff = if self.dir.is_some() {
            super::native_keys::now_ms().saturating_sub(7 * DAY)
        } else {
            0
        };
        g.events
            .iter()
            .filter(|e| e.ts_ms >= cutoff)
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
    fn persisted_events_expire_and_clear() {
        let d = tempfile::tempdir().unwrap();
        let book = EventLogbook::open(d.path());
        for ts_ms in [1, super::super::native_keys::now_ms()] {
            book.push(LogEvent {
                ts_ms,
                message: "Bearer abc123".into(),
                ..Default::default()
            });
        }
        let events = EventLogbook::open(d.path()).query(None, None, 10);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].message, "[redacted]");
        book.clear();
        assert!(
            EventLogbook::open(d.path())
                .query(None, None, 10)
                .is_empty()
        );
    }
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
        assert_eq!(book.query(None, None, MAX_EVENTS).len(), MAX_EVENTS);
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

#[path = "request_diagnostics.rs"]
mod request_diagnostics;
pub(super) use request_diagnostics::requests;
