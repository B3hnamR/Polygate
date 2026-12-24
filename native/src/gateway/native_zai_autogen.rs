//! Persistent `AutoGenerateController` state machine for Z.ai Auto Generate.
//! Faithfully mirrors `backend/providers/zai/autogen.ts` (journal persistence,
//! restart recovery, attempt budgets, pause categories, failure limits, and slot cooldowns).
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const ACTIVE_STATUSES: &[&str] = &["preparing", "running", "paused", "stopping"];
const PAUSE_CATEGORIES: &[&str] = &[
    "pool_empty",
    "proxy_unavailable",
    "mail_error",
    "mail_timeout",
    "rate_limited",
    "registration_error",
    "email_domain_blocked",
];
const VALID_CATEGORIES: &[&str] = &[
    "qualified",
    "duplicate",
    "failed",
    "no_plan",
    "signup_failed",
    "registration_failed",
    "launch_failed",
    "timeout",
    "stopped",
    "interrupted",
    "proxy_unavailable",
    "captcha_failed",
    "other",
    "mail_error",
    "pool_empty",
    "rate_limited",
    "generated",
    "registration_error",
    "finish_signup_failed",
    "browser_failed",
    "mail_timeout",
    "email_domain_blocked",
];

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn write_file_atomic(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, content).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Counts {
    pub attempts: u64,
    #[serde(rename = "completedAttempts")]
    pub completed_attempts: u64,
    pub qualified: u64,
    pub failed: u64,
    pub duplicates: u64,
    #[serde(rename = "noPlan")]
    pub no_plan: u64,
    #[serde(rename = "consecutiveFailures")]
    pub consecutive_failures: u64,
    #[serde(rename = "interruptedAttempts")]
    pub interrupted_attempts: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ActiveAttempt {
    id: String,
    #[serde(rename = "slotIndex")]
    slot_index: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Receipt {
    #[serde(rename = "accountId")]
    account_id: String,
    #[serde(rename = "registeredAt")]
    registered_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct JournalDoc {
    status: String,
    reason: String,
    #[serde(rename = "runId")]
    run_id: String,
    config: Value,
    counts: Counts,
    categories: BTreeMap<String, u64>,
    #[serde(rename = "accountIds")]
    account_ids: Vec<String>,
    outcomes: BTreeMap<String, String>,
    #[serde(rename = "startedAt")]
    started_at: u64,
    #[serde(rename = "finishedAt")]
    finished_at: u64,
    #[serde(rename = "activeAttempts")]
    active_attempts: Vec<ActiveAttempt>,
    active: usize,
    #[serde(rename = "readyAt")]
    ready_at: Vec<u64>,
}

#[derive(Clone, Debug)]
pub struct Controller {
    journal_path: PathBuf,
    pub status: String,
    pub reason: String,
    pub run_id: String,
    pub config: Value,
    pub counts: Counts,
    pub categories: BTreeMap<String, u64>,
    account_ids: BTreeSet<String>,
    receipts: BTreeMap<String, Receipt>,
    outcomes: BTreeMap<String, String>,
    active: Vec<ActiveAttempt>,
    ready_at: Vec<u64>,
    pub events: Vec<Value>,
    event_seq: u64,
    pub started_at: u64,
    pub finished_at: u64,
}

impl Controller {
    pub fn open(state_dir: &Path, default_config: Value) -> Self {
        let journal_path = state_dir.join("zai").join("zai-autogen.json");
        let mut ctrl = Self {
            journal_path,
            status: "idle".to_owned(),
            reason: String::new(),
            run_id: String::new(),
            config: default_config,
            counts: Counts::default(),
            categories: BTreeMap::new(),
            account_ids: BTreeSet::new(),
            receipts: BTreeMap::new(),
            outcomes: BTreeMap::new(),
            active: Vec::new(),
            ready_at: Vec::new(),
            events: Vec::new(),
            event_seq: 0,
            started_at: 0,
            finished_at: 0,
        };
        ctrl.load_journal();
        ctrl
    }

    pub fn push_event(&mut self, level: &str, message: String, worker: Option<&str>) {
        self.event_seq += 1;
        let mut ev = json!({
            "id": self.event_seq,
            "ts": now_ms(),
            "level": level,
            "message": message,
        });
        if let (Some(w), Some(obj)) = (worker, ev.as_object_mut()) {
            obj.insert("worker".into(), json!(w));
        }
        self.events.push(ev);
        if self.events.len() > 200 {
            let drop_n = self.events.len() - 200;
            self.events.drain(0..drop_n);
        }
    }

    fn load_journal(&mut self) {
        let Ok(raw) = std::fs::read_to_string(&self.journal_path) else {
            return;
        };
        let Ok(doc) = serde_json::from_str::<JournalDoc>(&raw) else {
            self.status = "failed".to_owned();
            self.reason = "invalid_saved_progress".to_owned();
            return;
        };
        let valid_status = matches!(
            doc.status.as_str(),
            "idle"
                | "preparing"
                | "running"
                | "paused"
                | "stopping"
                | "stopped"
                | "completed"
                | "failed"
                | "interrupted"
        );
        if !valid_status {
            self.status = "failed".to_owned();
            self.reason = "invalid_saved_progress".to_owned();
            return;
        }
        self.run_id = doc.run_id;
        if doc.config.is_object() {
            self.config = doc.config;
        }
        self.counts = doc.counts;
        self.categories = doc.categories;
        self.account_ids = doc.account_ids.into_iter().collect();
        self.outcomes = doc.outcomes;
        self.started_at = doc.started_at;
        self.finished_at = doc.finished_at;
        let cooldown_ms = self
            .config
            .get("cooldownSeconds")
            .and_then(Value::as_u64)
            .unwrap_or(60)
            * 1000;
        let cap = now_ms().saturating_add(cooldown_ms);
        self.ready_at = doc.ready_at.into_iter().map(|t| t.min(cap)).collect();

        let reg_path = self.journal_path.with_extension("json.registrations");
        if let Ok(rr) = std::fs::read_to_string(&reg_path)
            && let Ok(rv) = serde_json::from_str::<Value>(&rr)
            && rv.get("runId").and_then(Value::as_str) == Some(self.run_id.as_str())
            && let Some(regs) = rv.get("registrations").and_then(Value::as_object)
        {
            for (k, v) in regs {
                if let Ok(rec) = serde_json::from_value::<Receipt>(v.clone()) {
                    self.receipts.insert(k.clone(), rec);
                }
            }
        }

        if ACTIVE_STATUSES.contains(&doc.status.as_str()) {
            self.status = "interrupted".to_owned();
            self.reason = "process_restart".to_owned();
            for att in &doc.active_attempts {
                if self.outcomes.contains_key(&att.id) || self.receipts.contains_key(&att.id) {
                    continue;
                }
                self.counts.completed_attempts += 1;
                self.counts.interrupted_attempts += 1;
                self.outcomes.insert(att.id.clone(), "interrupted".to_owned());
                *self.categories.entry("interrupted".to_owned()).or_insert(0) += 1;
            }
            let unknown = doc.active.saturating_sub(doc.active_attempts.len()) as u64;
            if unknown > 0 {
                self.counts.completed_attempts += unknown;
                self.counts.interrupted_attempts += unknown;
                *self.categories.entry("interrupted".to_owned()).or_insert(0) += unknown;
            }
            self.push_event(
                "warn",
                "Previous Auto Generate session was interrupted by restart; click Resume to continue.".to_owned(),
                None,
            );
            let _ = self.save_journal();
        } else {
            self.status = doc.status;
            self.reason = doc.reason;
        }
    }

    pub fn save_journal(&self) -> Result<(), String> {
        let doc = JournalDoc {
            status: self.status.clone(),
            reason: self.reason.clone(),
            run_id: self.run_id.clone(),
            config: self.config.clone(),
            counts: self.counts.clone(),
            categories: self.categories.clone(),
            account_ids: self.account_ids.iter().cloned().collect(),
            outcomes: self.outcomes.clone(),
            started_at: self.started_at,
            finished_at: self.finished_at,
            active_attempts: self.active.clone(),
            active: self.active.len(),
            ready_at: self.ready_at.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
        write_file_atomic(&self.journal_path, &bytes)
    }

    pub fn target_reached(&self) -> bool {
        let mode = self
            .config
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("goal");
        if mode == "goal" {
            let target = self.config.get("target").and_then(Value::as_u64).unwrap_or(20);
            self.counts.qualified >= target
        } else {
            let limit = self
                .config
                .get("attemptLimit")
                .and_then(Value::as_u64)
                .unwrap_or(100);
            self.counts.completed_attempts >= limit
        }
    }

    pub fn budget_remaining(&self) -> bool {
        let limit = self
            .config
            .get("attemptLimit")
            .and_then(Value::as_u64)
            .unwrap_or(100);
        self.counts.attempts < limit
    }

    pub fn start(&mut self, config: Value) -> Result<(), (u16, String)> {
        if ACTIVE_STATUSES.contains(&self.status.as_str()) || !self.active.is_empty() {
            return Err((409, "Auto Generate is already running.".to_owned()));
        }
        self.status = "running".to_owned();
        self.reason.clear();
        self.run_id = uuid::Uuid::new_v4().simple().to_string();
        self.config = config;
        self.counts = Counts::default();
        self.categories.clear();
        self.account_ids.clear();
        self.receipts.clear();
        self.outcomes.clear();
        self.active.clear();
        let conc = self
            .config
            .get("concurrency")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .clamp(1, 8) as usize;
        self.ready_at = vec![0; conc];
        self.started_at = now_ms();
        self.finished_at = 0;
        self.events.clear();
        let mode = self
            .config
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("goal");
        let target = self.config.get("target").and_then(Value::as_u64).unwrap_or(20);
        let limit = self
            .config
            .get("attemptLimit")
            .and_then(Value::as_u64)
            .unwrap_or(100);
        self.push_event(
            "info",
            format!(
                "Auto Generate started ({}, concurrency {conc}).",
                if mode == "goal" {
                    format!("goal {target}")
                } else {
                    format!("{limit} attempts")
                }
            ),
            None,
        );
        let _ = self.save_journal();
        Ok(())
    }

    pub fn pause(&mut self, reason: &str) -> Result<(), (u16, String)> {
        if self.status != "running" && self.status != "preparing" {
            return Err((409, "Only a running or preparing run can be paused".to_owned()));
        }
        self.status = "paused".to_owned();
        self.reason = reason.to_owned();
        self.push_event(
            "warn",
            "Auto Generate paused; active workers will finish their current signup.".to_owned(),
            None,
        );
        let _ = self.save_journal();
        Ok(())
    }

    pub fn resume(&mut self) -> Result<(), (u16, String)> {
        if self.status != "paused" && self.status != "interrupted" {
            return Err((400, "Only paused or interrupted runs can resume.".to_owned()));
        }
        self.status = "running".to_owned();
        self.reason.clear();
        self.push_event("info", "Auto Generate resumed.".to_owned(), None);
        let _ = self.save_journal();
        Ok(())
    }

    pub fn stop(&mut self) {
        if !ACTIVE_STATUSES.contains(&self.status.as_str())
            && self.active.is_empty()
            && self.status != "interrupted"
        {
            return;
        }
        self.status = if self.active.is_empty() {
            "stopped".to_owned()
        } else {
            "stopping".to_owned()
        };
        self.reason = "user_stopped".to_owned();
        self.ready_at.fill(0);
        if self.active.is_empty() {
            self.finished_at = now_ms();
        }
        self.push_event(
            "warn",
            "Stop requested; terminating active workers.".to_owned(),
            None,
        );
        let _ = self.save_journal();
    }

    pub fn reset(&mut self) -> Result<(), (u16, String)> {
        if ACTIVE_STATUSES.contains(&self.status.as_str()) || !self.active.is_empty() {
            return Err((409, "Stop Auto Generate before resetting progress.".to_owned()));
        }
        self.status = "idle".to_owned();
        self.reason.clear();
        self.run_id.clear();
        self.counts = Counts::default();
        self.categories.clear();
        self.account_ids.clear();
        self.receipts.clear();
        self.outcomes.clear();
        self.events.clear();
        self.ready_at.clear();
        self.started_at = 0;
        self.finished_at = 0;
        let _ = self.save_journal();
        Ok(())
    }

    #[allow(dead_code)]
    pub fn record_attempt_finished(&mut self, attempt_id: &str, raw_cat: &str, account_id: Option<&str>) {
        self.active.retain(|a| a.id != attempt_id);
        self.counts.completed_attempts += 1;
        let cat = if VALID_CATEGORIES.contains(&raw_cat) {
            raw_cat
        } else {
            "other"
        };
        let final_cat = if let Some(aid) = account_id.filter(|s| !s.is_empty()) {
            if self.account_ids.contains(aid) {
                self.counts.duplicates += 1;
                self.counts.failed += 1;
                self.counts.consecutive_failures += 1;
                "duplicate"
            } else {
                self.account_ids.insert(aid.to_owned());
                self.counts.qualified += 1;
                self.counts.consecutive_failures = 0;
                "qualified"
            }
        } else {
            self.counts.failed += 1;
            self.counts.consecutive_failures += 1;
            if cat == "no_plan" {
                self.counts.no_plan += 1;
            }
            if cat == "duplicate" {
                self.counts.duplicates += 1;
            }
            cat
        };
        *self.categories.entry(final_cat.to_owned()).or_insert(0) += 1;
        self.outcomes.insert(attempt_id.to_owned(), final_cat.to_owned());
        self.push_event(
            if final_cat == "qualified" { "info" } else { "warn" },
            format!(
                "Attempt {attempt_id} finished: {} ({} qualified / {} failed).",
                final_cat.replace('_', " "),
                self.counts.qualified,
                self.counts.failed
            ),
            Some(attempt_id),
        );
        let fail_limit = self
            .config
            .get("failureLimit")
            .and_then(Value::as_u64)
            .unwrap_or(5);
        if PAUSE_CATEGORIES.contains(&final_cat) && self.status == "running" {
            self.status = "paused".to_owned();
            self.reason = final_cat.to_owned();
            self.push_event(
                "warn",
                format!(
                    "Queue paused for prerequisite failure: {}. Repair it before Resume.",
                    final_cat.replace('_', " ")
                ),
                None,
            );
        } else if self.counts.consecutive_failures >= fail_limit && self.status == "running" {
            self.status = "failed".to_owned();
            self.reason = "failure_limit".to_owned();
            self.finished_at = now_ms();
            self.push_event(
                "error",
                "Consecutive failure limit reached; session stopped launching attempts.".to_owned(),
                None,
            );
        } else if self.status == "running"
            && (self.target_reached() || !self.budget_remaining())
            && self.active.is_empty()
        {
            self.status = "completed".to_owned();
            self.reason = if self.config.get("mode").and_then(Value::as_str) == Some("goal")
                && self.target_reached()
            {
                "goal_reached".to_owned()
            } else {
                "attempts_exhausted".to_owned()
            };
            self.finished_at = now_ms();
        }
        let _ = self.save_journal();
    }

    pub fn fail(&mut self, reason: String) {
        self.status = "failed".to_owned();
        self.reason = reason.clone();
        self.finished_at = now_ms();
        self.push_event("error", reason, None);
        let _ = self.save_journal();
    }

    pub fn record_attempts_started(&mut self, ids: &[String]) {
        for (slot_index, id) in ids.iter().enumerate() {
            if !self.active.iter().any(|a| a.id == *id) {
                self.active.push(ActiveAttempt {
                    id: id.clone(),
                    slot_index,
                });
            }
        }
        self.counts.attempts = self.counts.attempts.saturating_add(ids.len() as u64);
        let _ = self.save_journal();
    }

    pub fn snapshot(&self, latest_config: &Value) -> Value {
        let events: Vec<Value> = self
            .events
            .iter()
            .rev()
            .take(60)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        json!({
            "status": self.status,
            "reason": self.reason,
            "runId": self.run_id,
            "config": if self.run_id.is_empty() { latest_config } else { &self.config },
            "counts": self.counts,
            "categories": self.categories,
            "active": self.active.len(),
            "events": events,
            "startedAt": self.started_at,
            "finishedAt": self.finished_at,
        })
    }
}

fn hub() -> &'static Mutex<HashMap<PathBuf, Controller>> {
    static HUB: OnceLock<Mutex<HashMap<PathBuf, Controller>>> = OnceLock::new();
    HUB.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn with_controller<R>(
    state_dir: &Path,
    default_cfg: &Value,
    f: impl FnOnce(&mut Controller) -> R,
) -> R {
    let mut guard = hub().lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard
        .entry(state_dir.to_path_buf())
        .or_insert_with(|| Controller::open(state_dir, default_cfg.clone()));
    f(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_journal_recovers_interrupted_and_handles_pause_and_goal() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = json!({ "mode": "goal", "target": 1, "attemptLimit": 5, "concurrency": 1, "failureLimit": 3, "cooldownSeconds": 10 });
        let mut c = Controller::open(tmp.path(), cfg.clone());
        c.start(cfg.clone()).unwrap();
        c.active.push(ActiveAttempt {
            id: format!("{}-1", c.run_id),
            slot_index: 0,
        });
        c.counts.attempts = 1;
        c.save_journal().unwrap();

        // Simulate restart recovery
        let mut recovered = Controller::open(tmp.path(), cfg.clone());
        assert_eq!(recovered.status, "interrupted");
        assert_eq!(recovered.reason, "process_restart");
        assert_eq!(recovered.counts.interrupted_attempts, 1);

        // Resume and pause on prerequisite failure
        recovered.resume().unwrap();
        assert_eq!(recovered.status, "running");
        recovered.record_attempt_finished("a-2", "mail_error", None);
        assert_eq!(recovered.status, "paused");
        assert_eq!(recovered.reason, "mail_error");

        // Resume and reach goal
        recovered.resume().unwrap();
        recovered.record_attempt_finished("a-3", "qualified", Some("acct-1"));
        assert_eq!(recovered.status, "completed");
        assert_eq!(recovered.reason, "goal_reached");
        assert_eq!(recovered.counts.qualified, 1);
    }
}
