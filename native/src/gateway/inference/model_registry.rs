//! Thread-safe in-memory model registry with cooldowns, provider pause, and health transitions.
//! Replaces the Bun worker's `models` Map + `changeModels` + `resetCooldowns` at cutover.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::RwLock;

fn next_revision() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelState {
    Available,
    #[default]
    Unchecked,
    Unavailable,
    Cooldown,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRecord {
    /// A snapshot may update only the catalog entry it selected.
    #[serde(skip)]
    pub revision: u64,
    pub id: String,
    pub provider_id: String,
    pub upstream_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub api: String,
    pub state: ModelState,
    pub fail_count: u64,
    pub cooldown_until: f64,
    pub error: Option<String>,
    #[serde(default)]
    pub tools: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<bool>,
    #[serde(default)]
    pub score: i64,
    #[serde(skip)]
    pub penalty: i64,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub context: u64,
    /// Known output limit in tokens, or 0.
    #[serde(default)]
    pub output: u64,
    #[serde(skip)]
    pub learned_output: u64,
    #[serde(default)]
    pub latency: u64,
    #[serde(default = "default_priority")]
    pub priority: i64,
    #[serde(default)]
    pub checked_at: u64,
    #[serde(default)]
    pub ok_at: u64,
    #[serde(default)]
    pub last_status: u16,
}

impl ModelRecord {
    /// OpenAI/OpenRouter-style per-model metadata for `/v1/models` clients so they know
    /// each model's real context and output limits before sending or compacting.
    pub fn openai_json(&self) -> serde_json::Value {
        let modalities = if self.images == Some(true) {
            serde_json::json!(["text", "image"])
        } else {
            serde_json::json!(["text"])
        };
        let mut row = serde_json::json!({
            "id": self.id,
            "object": "model",
            "owned_by": self.provider_id,
            "name": if self.name.is_empty() { &self.id } else { &self.name },
            "reasoning": self.reasoning,
            "tools": self.tools,
            "input_modalities": modalities,
        });
        if self.context > 0 {
            row["context_length"] = serde_json::json!(self.context);
            row["context_window"] = serde_json::json!(self.context);
        }
        if self.output > 0 {
            row["max_output_tokens"] = serde_json::json!(self.output);
            row["max_completion_tokens"] = serde_json::json!(self.output);
        }
        if self.context > 0 || self.output > 0 {
            row["top_provider"] = serde_json::json!({
                "context_length": self.context,
                "max_completion_tokens": self.output,
            });
        }
        row
    }
}

fn coding_score(id: &str) -> i64 {
    static SIZE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"([0-9]+)b(?:\b|-)").unwrap());
    let id = id.to_ascii_lowercase();
    let any = |terms: &[&str]| terms.iter().any(|t| id.contains(t));
    50 + 15 * i64::from(any(&["coder", "code", "deepseek", "qwen", "glm"]))
        + 8 * i64::from(any(&["reason", "thinking"]))
        - 4 * i64::from(any(&["flash", "mini", "light"]))
        + 10 * i64::from(
            SIZE.captures(&id)
                .and_then(|c| c[1].parse::<u64>().ok())
                .is_some_and(|n| n >= 70),
        )
}

fn default_priority() -> i64 {
    100
}

#[derive(Default)]
pub struct ModelRegistry {
    pub(super) refreshes: super::catalog_generation::Refreshes,
    preferences: preferences::Store,
    catalog_errors: RwLock<BTreeMap<String,String>>,
    models: RwLock<BTreeMap<String, ModelRecord>>,
}

impl ModelRegistry {
    pub fn record_catalog(&self, targets:&[serde_json::Value], errors:&[String]){
        let Ok(mut issues)=self.catalog_errors.write() else{return};
        for id in targets.iter().filter_map(|p|p["id"].as_str()){
            let prefix=format!("{id}: ");
            if let Some(message)=errors.iter().find_map(|e|e.strip_prefix(&prefix)){
                issues.insert(id.to_owned(),super::native_diagnostics::redact(message));
            }else{
                issues.remove(id);
            }
        }
    }

    pub fn catalog_issues(&self, settings:&serde_json::Value)->Vec<serde_json::Value>{
        let Ok(issues)=self.catalog_errors.read() else{return vec![]};
        settings["providers"].as_array().into_iter().flatten().filter(|p|p["enabled"]==true)
          .filter_map(|p|{
              let id=p["id"].as_str()?;
              let error=issues.get(id)?;
              Some(serde_json::json!({"provider_id":id,"provider_name":p["name"].as_str().unwrap_or(id),"error":error}))
          }).collect()
    }

    pub fn apply_penalties(&self, penalties: &std::collections::HashMap<String,i64>) {
        if let Ok(mut models) = self.models.write() {
            for (id,m) in models.iter_mut() {
                m.penalty = penalties.get(id).copied().unwrap_or_default();
            }
        }
    }

    pub fn refresh(&self, record: ModelRecord) {
        if let Ok(mut guard) = self.models.write() {
            Self::merge(&mut guard, record);
        }
    }

    /// Publish an authoritative catalog under one lock. Fetch and validate
    /// first so a transport or parse error never clears a working catalog.
    pub(super) fn replace_catalog(&self, provider: &str, records: Vec<ModelRecord>) -> usize {
        let Ok(mut guard) = self.models.write() else { return 0 };
        let mut keep = std::collections::HashSet::new();
        for record in records {
            keep.insert(record.id.clone());
            Self::merge(&mut guard, record);
        }
        guard.retain(|id, m| m.provider_id != provider || keep.contains(id));
        keep.len()
    }

    /// Compatible servers can return a partial catalog. Keep a recently
    /// working model, and revive only rows marked missing by discovery.
    pub(super) fn publish_compatible(&self, provider: &str, records: Vec<ModelRecord>,
        selected: &[String], authoritative: bool, now: u64) -> Result<usize, String> {
        const ABSENT: &str = "Absent from latest provider catalog";
        let mut guard = self.models.write().map_err(|_| "Model registry unavailable")?;
        let mut keep = std::collections::HashSet::new();
        for mut record in records {
            keep.insert(record.id.clone());
            if let Some(old) = guard.get(&record.id)
                && old.upstream_id == record.upstream_id {
                record.images = record.images.or(old.images);
                record.reasoning |= old.reasoning;
            }
            if let Some(old) = guard.get_mut(&record.id)
                && old.state == ModelState::Unavailable && old.error.as_deref() == Some(ABSENT) {
                old.state = ModelState::Unchecked;
                old.error = None;
            }
            Self::merge(&mut guard, record);
        }
        guard.retain(|id, m| {
            if m.provider_id != provider || keep.contains(id) { return true; }
            if !selected.is_empty() {
                return !authoritative && selected.iter().any(|key| key == id || key == &m.upstream_id);
            }
            // Same grace period as the frozen routing reconciliation contract.
            let recent = m.state == ModelState::Available
                && m.checked_at.saturating_add(7 * 86_400_000) > now;
            if authoritative && !recent && m.state != ModelState::Unavailable {
                m.state = ModelState::Unavailable;
                m.revision = next_revision();
                m.error = Some(ABSENT.into());
            }
            true
        });
        Ok(keep.len())
    }

    fn merge(guard: &mut BTreeMap<String, ModelRecord>, mut record: ModelRecord) {
        record.revision = next_revision();
        record.score = coding_score(&record.id);
        record.state = ModelState::Unchecked;
        if let Some(old) = guard.get(&record.id) {
            record.priority = old.priority;
            record.score = old.score;
            record.penalty = old.penalty;
            record.state = old.state;
            record.cooldown_until = old.cooldown_until;
            record.error.clone_from(&old.error);
            record.fail_count = old.fail_count;
            record.latency = old.latency;
            record.checked_at = old.checked_at;
            record.ok_at = old.ok_at;
            record.last_status = old.last_status;
            if record.context == 0 {
                record.context = old.context;
            }
            if record.output == 0 {
                record.output = old.output;
            }
            if old.upstream_id == record.upstream_id && old.learned_output > 0 {
                record.learned_output = old.learned_output;
                record.output = if record.output == 0 { old.learned_output }
                    else { record.output.min(old.learned_output) };
            }
        }
        guard.insert(record.id.clone(), record);
    }

    fn publish_preferences(&self, settings: &serde_json::Value) {
        if let Some(prefs) = settings["modelPreferences"].as_object()
            && let Ok(mut guard) = self.models.write()
        {
            for (id, p) in prefs {
                if let Some(m) = guard.get_mut(id) {
                    if let Some(v) = p["priority"].as_i64() {
                        m.priority = v.clamp(0, 1000);
                    }
                    if let Some(v) = p["score"].as_i64() {
                        m.score = v.clamp(0, 100);
                    }
                }
            }
        }
    }

    pub fn upsert(&self, mut record: ModelRecord) {
        record.revision = next_revision();
        if record.score == 0 {
            record.score = coding_score(&record.id);
        }
        if let Ok(mut guard) = self.models.write() {
            guard.insert(record.id.clone(), record);
        }
    }

    pub fn get(&self, id: &str) -> Option<ModelRecord> {
        self.models.read().ok()?.get(id).cloned()
    }

    pub fn remove_provider(&self, provider_id: &str) -> usize {
        self.refreshes.invalidate(provider_id);
        let Ok(mut guard) = self.models.write() else {
            return 0;
        };
        let before = guard.len();
        guard.retain(|_, m| m.provider_id != provider_id);
        before - guard.len()
    }

    pub fn retain_provider_models(
        &self,
        provider_id: &str,
        keep_ids: &std::collections::HashSet<String>,
    ) -> usize {
        let Ok(mut guard) = self.models.write() else {
            return 0;
        };
        let before = guard.len();
        guard.retain(|_, m| m.provider_id != provider_id || keep_ids.contains(&m.id));
        before - guard.len()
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
        Self::apply_outcome(m, status, quota, cooldowns, first_pause_ms, retry_after_ms, now_ms);
    }

    fn apply_outcome(m: &mut ModelRecord, status: u16, quota: bool, cooldowns: bool,
        first_pause_ms: u64, retry_after_ms: f64, now_ms: u64) {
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
                m.revision = next_revision();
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
                m.revision = next_revision();
                m.state = ModelState::Available;
                m.cooldown_until = 0.0;
                m.fail_count = 0;
                m.error = None;
                count += 1;
            }
        }
        count
    }

    // A concurrent refresh may have deleted the model or lowered its ceiling.
    #[cfg(test)]
    pub(super) fn learn_output(&self, id: &str, upstream: &str, limit: u64) {
        if let Some(row) = self.get(id) {
            self.learn_current_output(id, row.revision, upstream, limit);
        }
    }

    pub(super) fn learn_current_output(&self, id: &str, revision: u64, upstream: &str, limit: u64) {
        if let Ok(mut guard) = self.models.write()
            && let Some(m) = guard.get_mut(id)
            && m.revision == revision
            && m.upstream_id == upstream
            && limit > 0
        {
            if m.learned_output == 0 || limit < m.learned_output {
                m.learned_output = limit;
            }
            if m.output == 0 || m.output > limit {
                m.output = limit;
            }
        }
    }

    pub fn set_priority(&self, id: &str, priority: i64) -> bool {
        let Ok(mut guard) = self.models.write() else {
            return false;
        };
        let Some(m) = guard.get_mut(id) else {
            return false;
        };
        m.priority = priority.clamp(0, 1000);
        true
    }

    // Apply the diagnostic and cooldown under one lock, so concurrent
    // completions cannot leave a success paired with a failure's status.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_attempt(&self, id: &str, revision: u64, status: u16,
        latency_ms: u64, note: Option<String>, began: u64, cooldowns: bool,
        first_pause_ms: u64, retry_after_ms: f64, now: u64) {
        if let Ok(mut rows) = self.models.write()
            && let Some(m) = rows.get_mut(id)
            && m.revision == revision
        {
            Self::apply_probe(m, status, latency_ms, status < 400, note, began);
            Self::apply_outcome(m, status, false, cooldowns, first_pause_ms, retry_after_ms, now);
        }
    }

    pub fn record_current_probe(
        &self,
        row: &ModelRecord,
        status: u16,
        latency_ms: u64,
        ok: bool,
        err: Option<String>,
        now_ms: u64,
    ) {
        let Ok(mut guard) = self.models.write() else {
            return;
        };
        let Some(m) = guard.get_mut(&row.id).filter(|m| m.revision == row.revision) else {
            return;
        };
        // Inference can start a cooldown while a probe is in flight.
        if m.cooldown_until > now_ms as f64 && m.cooldown_until > row.cooldown_until {
            return;
        }
        m.revision = next_revision();
        Self::apply_probe(m, status, latency_ms, ok, err, now_ms);
    }

    fn apply_probe(m: &mut ModelRecord, status: u16, latency_ms: u64, ok: bool, err: Option<String>, now_ms: u64) {
        m.checked_at = now_ms;
        m.last_status = status;
        if ok {
            m.state = ModelState::Available;
            m.ok_at = now_ms;
            m.latency = latency_ms;
            m.fail_count = 0;
            m.cooldown_until = 0.0;
            m.error = None;
        } else {
            m.error = err.map(|s| s.chars().take(300).collect());
            if matches!(status, 404 | 410) {
                m.state = ModelState::Unavailable;
            } else {
                m.state = ModelState::Unchecked;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_preferences_and_cooldowns_survive_concurrent_provider_refresh() {
        let reg = ModelRegistry::default();
        let model = |provider: &str| ModelRecord {
            id: format!("{provider}/same"),
            provider_id: provider.into(),
            upstream_id: "same".into(),
            context: 8192,
            ..Default::default()
        };
        reg.refresh(model("first"));
        reg.refresh(model("second"));
        reg.apply_preferences(&serde_json::json!({
            "modelPreferences":{"first/same":{"priority":88,"score":91}}
        }));
        reg.record_outcome("first/same", 429, false, true, 500, 3000.0, 1000);
        std::thread::scope(|scope| {
            for id in ["first", "second"] {
                let registry = &reg;
                scope.spawn(move || {
                    for _ in 0..32 {
                        registry.refresh(ModelRecord {
                            context: 0,
                            tools: true,
                            ..model(id)
                        });
                    }
                });
            }
        });
        let saved = reg.get("first/same").unwrap();
        assert_eq!((saved.priority, saved.score, saved.context), (88, 91, 8192));
        assert!(saved.tools);
        assert_eq!(saved.cooldown_until, 4000.0);
        let visible = reg.usable_for_providers(&["first", "second"], 3999.0);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "second/same");
        assert_eq!(reg.usable_for_providers(&["first"], 4000.0).len(), 1);
        assert_eq!(reg.retain_provider_models("second", &Default::default()), 1);
        assert!(reg.get("first/same").is_some());
    }

    #[test]
    fn tracks_health_backoff_provider_pause_and_reset() {
        let reg = ModelRegistry::default();
        for (id, prov) in [("kilo/a", "kilo"), ("kilo/b", "kilo"), ("other/c", "other")] {
            reg.upsert(ModelRecord {
                id: id.into(),
                provider_id: prov.into(),
                upstream_id: id.into(),
                name: id.into(),
                state: ModelState::Available,
                ..ModelRecord::default()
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

#[cfg(test)]
#[path = "registry_health_tests.rs"]
mod registry_health_tests;

#[path = "model_preferences.rs"]
mod preferences;
