//! Thread-safe in-memory model registry with cooldowns, provider pause, and health transitions.
//! Replaces the Bun worker's `models` Map + `changeModels` + `resetCooldowns` at cutover.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::RwLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelState {
    Available,
    Unchecked,
    Unavailable,
    Cooldown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRecord {
    pub id: String,
    pub provider_id: String,
    pub upstream_id: String,
    pub state: ModelState,
    pub fail_count: u64,
    pub cooldown_until: f64,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct ModelRegistry {
    models: RwLock<BTreeMap<String, ModelRecord>>,
}

impl ModelRegistry {
    pub fn upsert(&self, record: ModelRecord) {
        if let Ok(mut guard) = self.models.write() {
            guard.insert(record.id.clone(), record);
        }
    }

    pub fn get(&self, id: &str) -> Option<ModelRecord> {
        self.models.read().ok()?.get(id).cloned()
    }

    pub fn all(&self) -> Vec<ModelRecord> {
        self.models
            .read()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn usable_for_providers(
        &self,
        enabled_providers: &[&str],
        now_ms: f64,
    ) -> Vec<ModelRecord> {
        let Ok(guard) = self.models.read() else {
            return Vec::new();
        };
        guard
            .values()
            .filter(|m| {
                m.state != ModelState::Unavailable
                    && m.cooldown_until <= now_ms
                    && enabled_providers.contains(&m.provider_id.as_str())
            })
            .cloned()
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_outcome(
        &self,
        id: &str,
        status: u16,
        quota: bool,
        cooldowns: bool,
        first_pause_ms: u64,
        retry_after_ms: f64,
        now_ms: u64,
    ) {
        let Ok(mut guard) = self.models.write() else {
            return;
        };
        let Some(m) = guard.get_mut(id) else {
            return;
        };
        let limited = status == 429 || quota;
        let transient = status == 403 || status >= 500;
        if status < 400 {
            m.state = ModelState::Available;
            m.fail_count = 0;
            m.cooldown_until = 0.0;
            m.error = None;
        } else if !cooldowns && (limited || transient) {
            m.state = ModelState::Unchecked;
            m.cooldown_until = 0.0;
        } else if limited || transient {
            let delay = if limited {
                retry_after_ms.max(match m.fail_count {
                    0 => first_pause_ms as f64,
                    1 | 2 => 3_600_000.0,
                    _ => 21_600_000.0,
                })
            } else {
                60_000.0
            };
            m.state = ModelState::Cooldown;
            m.fail_count = m.fail_count.saturating_add(1);
            m.cooldown_until = now_ms as f64 + delay;
        } else if matches!(status, 404 | 410) {
            m.state = ModelState::Unavailable;
        }
    }

    pub fn pause_provider(&self, provider_id: &str, until_ms: f64, note: &str) -> usize {
        let Ok(mut guard) = self.models.write() else {
            return 0;
        };
        let truncated: String = note.chars().take(300).collect();
        let mut count = 0;
        for m in guard.values_mut() {
            if m.provider_id == provider_id && m.state != ModelState::Unavailable {
                m.state = ModelState::Cooldown;
                m.cooldown_until = until_ms;
                m.error = Some(truncated.clone());
                count += 1;
            }
        }
        count
    }

    pub fn reset_cooldowns(&self) -> usize {
        let Ok(mut guard) = self.models.write() else {
            return 0;
        };
        let mut count = 0;
        for m in guard.values_mut() {
            if m.state == ModelState::Cooldown || m.cooldown_until > 0.0 {
                m.state = ModelState::Available;
                m.cooldown_until = 0.0;
                m.fail_count = 0;
                m.error = None;
                count += 1;
            }
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_health_backoff_provider_pause_and_reset() {
        let reg = ModelRegistry::default();
        for (id, prov) in [("kilo/a", "kilo"), ("kilo/b", "kilo"), ("other/c", "other")] {
            reg.upsert(ModelRecord {
                id: id.into(),
                provider_id: prov.into(),
                upstream_id: id.into(),
                state: ModelState::Available,
                fail_count: 0,
                cooldown_until: 0.0,
                error: None,
            });
        }
        assert_eq!(reg.usable_for_providers(&["kilo"], 100.0).len(), 2);

        reg.record_outcome("kilo/a", 429, false, true, 120_000, 0.0, 1000);
        assert_eq!(reg.get("kilo/a").unwrap().cooldown_until, 121_000.0);
        assert_eq!(reg.usable_for_providers(&["kilo"], 1000.0).len(), 1);

        reg.record_outcome("kilo/b", 404, false, true, 0, 0.0, 1000);
        assert_eq!(reg.get("kilo/b").unwrap().state, ModelState::Unavailable);

        assert_eq!(reg.pause_provider("kilo", 500_000.0, "address limit"), 1);
        assert_eq!(reg.get("kilo/b").unwrap().state, ModelState::Unavailable);

        assert_eq!(reg.reset_cooldowns(), 1);
        assert_eq!(reg.get("kilo/a").unwrap().state, ModelState::Available);
    }
}
