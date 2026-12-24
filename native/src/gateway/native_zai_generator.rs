//! Native Bun-free supervisor for the Python Z.ai signup generator (`resources/generator/main.py`).
//! Replaces worker spawning, env wiring, log confinement, and lifecycle controls from
//! `backend/providers/zai/generator.ts` without Bun or shell invocation.
#![allow(dead_code)]
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::oneshot;

const MAX_LOGS: usize = 500;
const MAX_WORKERS: usize = 25;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Clone, Debug, Default)]
pub struct AutogenWorkerMeta {
    pub run_id: String,
    pub attempt_id: String,
}

#[derive(Clone, Debug)]
struct WorkerRecord {
    id: String,
    kind: String,
    status: String,
    category: Option<String>,
    account_id: Option<String>,
    started_at: u64,
    finished_at: u64,
    exit_code: Option<i32>,
    ip_source: String,
    exit_label: Option<String>,
    proxy_used: String,
    imported: usize,
    log_file: PathBuf,
    password: Option<String>,
    email: Option<String>,
    starter: Option<bool>,
    start_plan: bool,
    global_build: bool,
    giveaway500: bool,
    logs: VecDeque<String>,
    stop_tx: Option<Arc<Mutex<Option<oneshot::Sender<()>>>>>,
}

pub use super::native_zai_gen_results::{
    generator_output_dir, import_disk_results, invalidate_inbox, kill_process_tree,
    mark_domain_blocked, normalize_hub_url, register_disk_results_live, remove_worker_profiles,
    strip_ansi, usable_mail_domains,
};

/// Parses known `resources/generator/main.py` outcome markers into `WorkerRecord` fields.
fn apply_worker_line(w: &mut WorkerRecord, line: &str) {
    if let Some(rest) = line.strip_prefix("AUTO_GENERATE_RESULT ")
        && let Ok(v) = serde_json::from_str::<Value>(rest.trim())
    {
        if let Some(em) = v.get("email").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            w.email = Some(em.to_ascii_lowercase());
        }
        if let Some(cat) = v.get("category").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            w.category = Some(cat.to_owned());
        }
        if v.get("startPlan").and_then(Value::as_bool) == Some(true) {
            w.start_plan = true;
        }
        if let Some(st) = v.get("starter").and_then(Value::as_bool) {
            w.starter = Some(st);
        }
        if v.get("globalBuild").and_then(Value::as_bool) == Some(true) {
            w.global_build = true;
        }
        if v.get("giveaway500").and_then(Value::as_bool) == Some(true) {
            w.giveaway500 = true;
        }
    }
    if line.contains("EMAIL_DOMAIN_BLOCKED") { w.category = Some("email_domain_blocked".to_owned()); }
    let lower = line.to_ascii_lowercase();
    if w.email.is_none()
        && (lower.contains("email:") || lower.contains("registering "))
        && let Some(tok) = line
            .split_whitespace()
            .find(|t| t.contains('@') && t.contains('.'))
    {
        w.email = Some(
            tok.trim_matches(|c: char| matches!(c, ',' | ';' | ':' | '"' | '\'' | '(' | ')'))
                .to_owned(),
        );
    }
    if lower.contains("start plan") && (lower.contains("claimed") || lower.contains("active")) {
        w.start_plan = true;
    }
    if lower.contains("starter") && lower.contains("claimed") {
        w.starter = Some(true);
    }
    if lower.contains("global build") && lower.contains("claimed") {
        w.global_build = true;
    }
    if lower.contains("500m") && lower.contains("claimed") {
        w.giveaway500 = true;
    }
}

impl WorkerRecord {
    fn to_public(&self) -> Value {
        let recent: Vec<String> = self
            .logs
            .iter()
            .rev()
            .take(80)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let has_log =
            self.status != "running" && self.status != "stopped" && self.log_file.is_file();
        json!({
            "id": self.id,
            "kind": self.kind,
            "status": self.status,
            "category": self.category,
            "accountId": self.account_id,
            "startedAt": self.started_at,
            "finishedAt": self.finished_at,
            "exitCode": self.exit_code,
            "ipSource": self.ip_source,
            "exitLabel": self.exit_label,
            "proxyUsed": self.proxy_used,
            "imported": self.imported,
            "email": self.email,
            "starter": self.starter,
            "startPlan": self.start_plan,
            "globalBuild": self.global_build,
            "giveaway500": self.giveaway500,
            "logs": recent,
            "hasPassword": self.status == "finished" && self.password.as_deref().is_some_and(|s| !s.is_empty()),
            "hasLog": has_log,
        })
    }
}

#[derive(Clone, Default)]
pub struct ZaiGeneratorHub {
    workers: Arc<Mutex<BTreeMap<String, WorkerRecord>>>,
    seq: Arc<AtomicU64>,
}



/// Locates `resources/generator/main.py` using optional configured override, cwd, or exe dir.
pub fn find_generator_dir(settings: &Value) -> Option<PathBuf> {
    if let Some(custom) = settings
        .get("zai")
        .and_then(|z| z.get("generator"))
        .and_then(|g| g.get("zcodeautoDir"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = PathBuf::from(custom);
        if p.join("main.py").is_file() {
            return Some(p);
        }
    }
    let mut roots = Vec::new();
    if let Some(app) = std::env::var_os("POLYGATE_APP_DIR") {
        roots.push(PathBuf::from(app).join("resources").join("generator"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd.join("resources").join("generator"));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for anc in dir.ancestors().take(8) {
            roots.push(anc.join("resources").join("generator"));
        }
    }
    if cfg!(debug_assertions)
        && let Some(repo) = Path::new(env!("CARGO_MANIFEST_DIR")).parent()
    {
        roots.push(repo.join("resources").join("generator"));
    }
    roots.into_iter().find(|p| p.join("main.py").is_file())
}

/// Resolves a usable Python interpreter (configured override, zai genenv, bundled python, or PATH).
pub fn resolve_python_exe(state_dir: &Path, settings: &Value) -> Option<PathBuf> {
    if let Some(custom) = settings
        .get("zai")
        .and_then(|z| z.get("generator"))
        .and_then(|g| g.get("pythonExe"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = PathBuf::from(custom);
        if p.is_file() {
            return Some(p);
        }
    }
    let rel = if cfg!(windows) {
        PathBuf::from("Scripts").join("python.exe")
    } else {
        PathBuf::from("bin").join("python3")
    };
    // Check Doctor's install path (`state_dir/zai/genenv`) FIRST before legacy fallbacks.
    let zai_genenv = state_dir.join("zai").join("genenv").join(&rel);
    if zai_genenv.is_file() {
        return Some(zai_genenv);
    }
    let zai_genenv_bin = state_dir.join("zai").join("genenv").join("bin").join("python");
    if zai_genenv_bin.is_file() {
        return Some(zai_genenv_bin);
    }
    let genenv = state_dir.join("genenv").join(&rel);
    if genenv.is_file() {
        return Some(genenv);
    }
    let alt_genenv = state_dir
        .join("providers")
        .join("zai")
        .join("genenv")
        .join(&rel);
    if alt_genenv.is_file() {
        return Some(alt_genenv);
    }
    let path_var = std::env::var_os("PATH")?;
    let names: &[&str] = if cfg!(windows) {
        &["python.exe", "python3.exe"]
    } else {
        &["python3", "python"]
    };
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

impl ZaiGeneratorHub {
    pub fn list_workers(&self) -> Vec<Value> {
        let Ok(guard) = self.workers.lock() else {
            return Vec::new();
        };
        let mut out: Vec<(u64, Value)> = guard
            .values()
            .map(|w| (w.started_at, w.to_public()))
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.0));
        out.into_iter().map(|(_, v)| v).collect()
    }

    pub fn is_running(&self) -> bool {
        self.workers
            .lock()
            .is_ok_and(|g| g.values().any(|w| w.status == "running"))
    }

    pub fn logs_for(&self, id: &str) -> Vec<String> {
        self.workers
            .lock()
            .ok()
            .and_then(|g| g.get(id).map(|w| w.logs.iter().cloned().collect()))
            .unwrap_or_default()
    }

    pub fn stop(&self, id: Option<&str>) -> Value {
        let mut stopped = 0usize;
        if let Ok(mut guard) = self.workers.lock() {
            for (wid, w) in guard.iter_mut() {
                if id.is_some_and(|t| t != wid) || w.status != "running" {
                    continue;
                }
                w.status = "stopped".to_owned();
                w.finished_at = now_ms();
                if let Some(slot) = w.stop_tx.take()
                    && let Ok(mut s) = slot.lock()
                    && let Some(tx) = s.take()
                {
                    let _ = tx.send(());
                }
                stopped += 1;
            }
        }
        json!({ "ok": true, "stopped": stopped, "running": self.is_running() })
    }

    pub fn remove(&self, id: &str) -> Value {
        let mut removed = 0usize;
        if let Ok(mut guard) = self.workers.lock()
            && guard.get(id).is_some_and(|w| w.status != "running")
            && guard.remove(id).is_some()
        {
            removed = 1;
        }
        json!({ "ok": removed > 0, "removed": removed })
    }

    pub fn clear_finished(&self, kind: Option<&str>) -> Value {
        let mut cleared = 0usize;
        if let Ok(mut guard) = self.workers.lock() {
            let before = guard.len();
            guard.retain(|_, w| w.status == "running" || kind.is_some_and(|k| w.kind != k));
            cleared = before.saturating_sub(guard.len());
        }
        json!({ "ok": true, "cleared": cleared, "removed": cleared })
    }

    /// Reads strictly confined worker details (password, log text, or open-log).
    pub fn worker_details(
        &self,
        state_dir: &Path,
        id: &str,
        started_at: Option<u64>,
        action: &str,
    ) -> Result<Value, (u16, &'static str)> {
        let (status, password, log_file) = {
            let guard = self.workers.lock().map_err(|_| (500, "lock_failed"))?;
            let Some(w) = guard.get(id) else {
                return Err((404, "Worker is no longer available"));
            };
            if started_at.is_some_and(|ts| ts != w.started_at) {
                return Err((404, "Worker is no longer available"));
            }
            (w.status.clone(), w.password.clone(), w.log_file.clone())
        };
        if status == "running" || status == "stopped" {
            return Err((409, "Wait for the worker to finish"));
        }
        if action == "password" {
            let Some(pw) = password.filter(|s| !s.is_empty()) else {
                return Err((404, "No signup password was saved for this worker"));
            };
            return Ok(json!({ "password": pw }));
        }
        let log_dir = generator_output_dir(state_dir).join("logs").join("workers");
        let canon_dir =
            std::fs::canonicalize(&log_dir).map_err(|_| (404, "Worker log file is unavailable"))?;
        let canon_file = std::fs::canonicalize(&log_file)
            .map_err(|_| (404, "Worker log file is unavailable"))?;
        if canon_file.parent() != Some(canon_dir.as_path())
            || canon_file
                .extension()
                .and_then(|e| e.to_str())
                .is_none_or(|e| !e.eq_ignore_ascii_case("log"))
            || !canon_file.is_file()
        {
            return Err((404, "Worker log file is unavailable"));
        }
        if action == "open-log" {
            if !cfg!(windows) {
                return Err((
                    400,
                    "Opening the file directly requires Windows. Use Copy log instead.",
                ));
            }
            open::that(&canon_file).map_err(|_| (409, "Could not access the worker log file"))?;
            return Ok(json!({ "opened": true }));
        }
        let text = std::fs::read_to_string(&canon_file)
            .map_err(|_| (409, "Could not access the worker log file"))?;
        let redacted = super::native_zai_client::redact_jwt_lines(&text, true);
        Ok(json!({ "log": redacted }))
    }

    pub fn start_manual(
        &self,
        state_dir: &Path,
        settings: &Value,
        opts: &Value,
        hub_url: &str,
        hub_token: &str,
    ) -> Result<Vec<String>, String> {
        self.start_manual_with_pool_and_cards(state_dir, settings, opts, hub_url, hub_token, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_manual_with_pool_and_cards(
        &self,
        state_dir: &Path,
        settings: &Value,
        opts: &Value,
        hub_url: &str,
        hub_token: &str,
        pool: Option<super::pool_coordinator::PoolCoordinator>,
        captcha_cards: Option<super::native_captcha_cards::CaptchaCardHub>,
    ) -> Result<Vec<String>, String> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .ok();
        self.start_worker_inner(
            state_dir,
            settings,
            opts,
            hub_url,
            hub_token,
            pool,
            client,
            "manual",
            captcha_cards,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_worker_inner(
        &self,
        state_dir: &Path,
        settings: &Value,
        opts: &Value,
        hub_url: &str,
        hub_token: &str,
        pool: Option<super::pool_coordinator::PoolCoordinator>,
        http_client: Option<reqwest::Client>,
        kind: &str,
        captcha_cards: Option<super::native_captcha_cards::CaptchaCardHub>,
        autogen_meta: Option<AutogenWorkerMeta>,
    ) -> Result<Vec<String>, String> {
        let (inbox_url, inbox_secret, domains) = usable_mail_domains(settings);
        if inbox_url.is_empty() {
            return Err("Finish Email setup (deploy Mail Worker, configure domain routing, and check domain delivery) before generating accounts.".to_owned());
        }
        if domains.is_empty() {
            return Err("No usable email domains remain (all configured domains were blocked by Z.ai). Add another domain or clear blocked domains.".to_owned());
        }
        let gen_dir = find_generator_dir(settings).ok_or_else(|| {
            "Z.ai generator scripts (resources/generator/main.py) were not found.".to_owned()
        })?;
        let python = resolve_python_exe(state_dir, settings).ok_or_else(|| {
            "Python runtime not found. Open Doctor -> Prepare Python environment first.".to_owned()
        })?;

        let saved_gen = settings
            .get("zai")
            .and_then(|z| z.get("generator"))
            .and_then(Value::as_object);
        let saved_opts = saved_gen
            .and_then(|g| g.get("options"))
            .and_then(Value::as_object);
        let saved_judge = saved_gen
            .and_then(|g| g.get("aiJudge"))
            .and_then(Value::as_object);

        let opt_str = |k: &str| {
            opts.get(k)
                .and_then(Value::as_str)
                .or_else(|| saved_opts.and_then(|s| s.get(k)).and_then(Value::as_str))
        };
        let count = opts
            .get("count")
            .and_then(Value::as_u64)
            .or_else(|| saved_opts.and_then(|s| s.get("browsers")).and_then(Value::as_u64))
            .unwrap_or(1)
            .clamp(1, 8) as usize;
        let out_dir = generator_output_dir(state_dir);
        let log_dir = out_dir.join("logs").join("workers");
        let captcha = opt_str("captcha").unwrap_or(if cfg!(target_os = "linux") {
            "ai"
        } else {
            "manual"
        });
        let pinned = opt_str("pinnedProxy").unwrap_or("").trim();
        let ip_sources: Vec<String> = opts
            .get("ipSources")
            .or_else(|| saved_opts.and_then(|s| s.get("ipSources")))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .filter(|v: &Vec<String>| !v.is_empty())
            .unwrap_or_else(|| vec!["direct".to_owned()]);
        let vpn_mode = opt_str("vpnMode").unwrap_or("spread");
        let vpn_pick = opt_str("vpnPick").unwrap_or("");
        let is_autogen = kind == "autogen";
        let ver = super::native_zai_client::zai_client_version(settings);
        let retries = if is_autogen {
            0
        } else {
            opts.get("retries")
                .and_then(Value::as_u64)
                .or_else(|| saved_opts.and_then(|s| s.get("retries")).and_then(Value::as_u64))
                .unwrap_or(5)
        };
        let judge_url = saved_judge
            .and_then(|j| j.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let judge_key = saved_judge
            .and_then(|j| j.get("apiKey"))
            .and_then(Value::as_str)
            .filter(|s| *s != super::native_zai_client::MASK)
            .unwrap_or("");
        let judge_model = saved_judge
            .and_then(|j| j.get("model"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("GLM-5.3-Flash");
        let gw_key = settings
            .get("keys")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|k| k.get("enabled").and_then(Value::as_bool).unwrap_or(true))
                    .and_then(|k| k.get("value").and_then(Value::as_str))
            })
            .unwrap_or("");
        let zai_base = super::native_zai_client::zai_base_url(settings);

        let mut started = Vec::new();
        for _ in 0..count {
            let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
            let (worker_ip_source, worker_exit_label, worker_proxy, use_pool, require_proxy) =
                super::native_zai_gen_results::resolve_worker_exit(
                    &ip_sources,
                    pinned,
                    vpn_mode,
                    vpn_pick,
                    n,
                )?;
            let zai_proxy_env = super::native_socks_bridge::bridge_socks_url(&worker_proxy);
            let now = now_ms();
            let id = format!("w-{n}-{now}");
            let log_file = log_dir.join(format!("{id}.log"));
            let (stop_tx, stop_rx) = oneshot::channel::<()>();
            let stop_slot = Arc::new(Mutex::new(Some(stop_tx)));

            let mut cmd = Command::new(&python);
            cmd.arg("-u")
                .arg(gen_dir.join("main.py"))
                .arg("1")
                .current_dir(&gen_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            for (k, _) in std::env::vars_os() {
                let name = k.to_string_lossy();
                if name.starts_with("ZAI_")
                    || name.eq_ignore_ascii_case("http_proxy")
                    || name.eq_ignore_ascii_case("https_proxy")
                    || name.eq_ignore_ascii_case("all_proxy")
                    || name.eq_ignore_ascii_case("no_proxy")
                {
                    cmd.env_remove(k);
                }
            }
            let proxy_types = opt_str("proxyTypes")
                .map(|s| if s == "socks" { "socks4,socks5" } else { s })
                .unwrap_or("socks4,socks5");
            let country = opt_str("countryFilter")
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("ALL");
            let display = opt_str("browserDisplay").unwrap_or("auto");
            let headless = captcha != "manual" && display == "headless";
            let claim_start = is_autogen
                || opts
                    .get("claimStart")
                    .and_then(Value::as_bool)
                    .or_else(|| saved_opts.and_then(|s| s.get("claimStart")).and_then(Value::as_bool))
                    .unwrap_or(false);
            cmd.env("PYTHONUNBUFFERED", "1")
                .env("ZAI_OUTPUT_DIR", &out_dir)
                .env("ZAI_WORKER_ID", &id)
                .env("ZAI_OUT_SUFFIX", &id)
                .env("ZAI_LOG_FILE", &log_file)
                .env("ZAI_INBOX_URL", &inbox_url)
                .env("ZAI_INBOX_SECRET", &inbox_secret)
                .env("ZAI_MAIL_DOMAINS", domains.join(","))
                .env("ZAI_MAIL_DOMAIN", &domains[0])
                .env("ZAI_MANUAL", if captcha == "manual" { "1" } else { "0" })
                .env("ZAI_INVITE_CODE", "")
                .env("ZAI_APP_VERSION", &ver)
                .env("ZAI_CLAIM_START", if claim_start { "1" } else { "0" })
                .env("ZAI_CLAIM500", "0")
                .env("ZAI_PROXY_RETRIES", retries.to_string())
                .env("ZAI_AUTO_GENERATE", if is_autogen { "1" } else { "0" })
                .env("ZAI_USE_POOL", if use_pool { "1" } else { "0" })
                .env("ZAI_PROXY_TYPES", proxy_types)
                .env("ZAI_SOCKS_ONLY", "0")
                .env("ZAI_PROXY_COUNTRY", country)
                .env(
                    "ZAI_PROXY",
                    if zai_proxy_env.is_empty() {
                        "0"
                    } else {
                        &zai_proxy_env
                    },
                )
                .env(
                    "ZAI_REQUIRE_PROXY",
                    if require_proxy { "1" } else { "0" },
                )
                .env("ZAI_HEADLESS", if headless { "1" } else { "0" });
            if let Some(pw_dir) = super::native_zai_doctor::playwright_browsers_dir(state_dir) {
                cmd.env("PLAYWRIGHT_BROWSERS_PATH", pw_dir);
            }
            let auto_route_file = if is_autogen {
                cmd.env("ZAI_ROUTE_POLICY", super::native_zai_gen_results::auto_route_policy(use_pool, &zai_proxy_env));
                if let Some(ref am) = autogen_meta {
                    if !am.run_id.is_empty() { cmd.env("ZAI_AUTO_RUN_ID", &am.run_id); }
                    cmd.env("ZAI_AUTO_ATTEMPT_ID", if am.attempt_id.is_empty() { &id } else { &am.attempt_id });
                }
                let rf = super::native_zai_gen_results::prepare_auto_route_file(&out_dir, &id);
                if let Some(ref p) = rf { cmd.env("ZAI_AUTO_ROUTE_FILE", p); }
                rf
            } else { None };
            if !judge_url.is_empty() {
                cmd.env("ZAI_CUSTOM_AI", "1")
                    .env("ZAI_AI_URL", judge_url)
                    .env("ZAI_AI_KEY", judge_key)
                    .env("ZAI_AI_MODEL", judge_model);
            } else {
                cmd.env("ZAI_CUSTOM_AI", "0")
                    .env("ZAI_GATEWAY_URL", hub_url)
                    .env("ZAI_GATEWAY_KEY", gw_key)
                    .env("ZAI_GATEWAY_AI_MODEL", judge_model);
            }
            if captcha == "cards" {
                cmd.env("ZAI_CAPTCHA_STRATEGY", "cards")
                    .env("ZAI_CAPTCHA_HUB_URL", hub_url)
                    .env("ZAI_CAPTCHA_HUB_TOKEN", hub_token);
            } else if captcha != "manual" {
                cmd.env("ZAI_CAPTCHA_STRATEGY", captcha);
            }

            if let Some(ref cc) = captcha_cards {
                cc.register_worker(&id, kind, worker_exit_label.as_deref().unwrap_or(&worker_ip_source), &worker_proxy);
            }
            let mut child = cmd
                .spawn()
                .map_err(|e| {
                    if let Some(ref cc) = captcha_cards {
                        cc.clear_worker(&id);
                    }
                    format!("Failed to spawn Python worker: {e}")
                })?;
            let child_pid = child.id();
            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            if let Ok(mut guard) = self.workers.lock() {
                if guard.len() >= MAX_WORKERS
                    && let Some(oldest) = guard
                        .iter()
                        .find(|(_, w)| w.status != "running")
                        .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest);
                }
                guard.insert(
                    id.clone(),
                    WorkerRecord {
                        id: id.clone(),
                        kind: kind.to_owned(),
                        status: "running".to_owned(),
                        category: None,
                        account_id: None,
                        started_at: now,
                        finished_at: 0,
                        exit_code: None,
                        ip_source: worker_ip_source,
                        exit_label: worker_exit_label,
                        proxy_used: if worker_proxy.is_empty() {
                            "direct".to_owned()
                        } else {
                            worker_proxy
                        },
                        imported: 0,
                        log_file,
                        password: None,
                        email: None,
                        starter: None,
                        start_plan: false,
                        global_build: false,
                        giveaway500: false,
                        logs: VecDeque::new(),
                        stop_tx: Some(stop_slot),
                    },
                );
            }

            let workers_arc = self.workers.clone();
            let wid = id.clone();
            let sd = state_dir.to_path_buf();
            let out_dir_c = out_dir.clone();
            let pool_for_worker = pool.clone();
            let cards_for_worker = captcha_cards.clone();
            let client_for_worker = http_client.clone();
            let base_c = zai_base.clone();
            let ver_c = ver.clone();
            tokio::spawn(async move {
                let inbox_rejected = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let push = |arc: &Arc<Mutex<BTreeMap<String, WorkerRecord>>>,
                            wid: &str,
                            sd: &Path,
                            rej: &Arc<std::sync::atomic::AtomicBool>,
                            line: String| {
                    let clean = super::native_zai_client::redact_jwt_lines(&line, false);
                    if clean.contains("EMAIL_DOMAIN_BLOCKED")
                        && let Some(at) = clean.find('@')
                    {
                        let dom: String = clean[at + 1..]
                            .chars()
                            .take_while(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
                            .collect();
                        if !dom.is_empty() {
                            mark_domain_blocked(sd, &dom);
                        }
                    }
                    if clean.contains("inbox poll got HTTP ")
                        && (clean.contains("HTTP 401")
                            || clean.contains("HTTP 403")
                            || clean.contains("HTTP 404")
                            || clean.contains("HTTP 503"))
                    {
                        rej.store(true, Ordering::SeqCst);
                        invalidate_inbox(sd);
                    }
                    if let Ok(mut g) = arc.lock()
                        && let Some(w) = g.get_mut(wid)
                    {
                        apply_worker_line(w, &clean);
                        if w.logs.len() >= MAX_LOGS {
                            w.logs.pop_front();
                        }
                        w.logs.push_back(clean);
                    }
                };
                let out_task = stdout.map(|out| {
                    let arc = workers_arc.clone();
                    let w = wid.clone();
                    let sd2 = sd.clone();
                    let rej = inbox_rejected.clone();
                    tokio::spawn(async move {
                        let mut lines = BufReader::new(out).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            push(&arc, &w, &sd2, &rej, line);
                        }
                    })
                });
                let err_task = stderr.map(|err| {
                    let arc = workers_arc.clone();
                    let w = wid.clone();
                    let sd2 = sd.clone();
                    let rej = inbox_rejected.clone();
                    tokio::spawn(async move {
                        let mut lines = BufReader::new(err).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            push(&arc, &w, &sd2, &rej, format!("[stderr] {line}"));
                        }
                    })
                });
                let exit_code = tokio::select! {
                    res = child.wait() => res.ok().and_then(|s| s.code()),
                    _ = stop_rx => {
                        if let Some(pid) = child_pid {
                            kill_process_tree(pid);
                        }
                        let _ = child.kill().await;
                        None
                    }
                };
                if let Some(t) = out_task {
                    let _ = t.await;
                }
                if let Some(t) = err_task {
                    let _ = t.await;
                }
                // Ingest blocked_domains.txt written by main.py.
                if let Ok(txt) = std::fs::read_to_string(out_dir_c.join("blocked_domains.txt")) {
                    for line in txt.lines() {
                        if let Some(dom) = line.split('\t').next().map(str::trim).filter(|s| !s.is_empty()) {
                            mark_domain_blocked(&sd, dom);
                        }
                    }
                }
                let (imported, emails, last_cred, plan_rec) = if let Some(ref c) = client_for_worker
                    && exit_code == Some(0)
                    && !inbox_rejected.load(Ordering::SeqCst)
                {
                    register_disk_results_live(c, &sd, Some(&wid), &base_c, &ver_c, pool_for_worker.as_ref()).await
                } else {
                    import_disk_results(&sd, Some(&wid), pool_for_worker.as_ref())
                };
                if let Some(ref cc) = cards_for_worker {
                    cc.clear_worker(&wid);
                }
                remove_worker_profiles(&out_dir_c, &wid);
                if let Some(rf) = auto_route_file { let _ = std::fs::remove_file(rf); }
                if let Ok(mut g) = workers_arc.lock()
                    && let Some(w) = g.get_mut(&wid)
                {
                    if let Some((em, pw)) = last_cred {
                        w.email = Some(em);
                        if !pw.is_empty() {
                            w.password = Some(pw);
                        }
                    }
                    if let Some(rec) = plan_rec {
                        if let Some(st) = rec.get("starter").and_then(Value::as_bool) {
                            w.starter = Some(st);
                        }
                        if rec.get("start_plan").and_then(Value::as_bool) == Some(true) {
                            w.start_plan = true;
                        }
                        if rec.get("global_build").and_then(Value::as_bool) == Some(true) {
                            w.global_build = true;
                        }
                        if rec.get("giveaway500").and_then(Value::as_bool) == Some(true) {
                            w.giveaway500 = true;
                        }
                    }
                    w.imported = imported;
                    w.exit_code = exit_code;
                    w.finished_at = now_ms();
                    if w.status == "running" {
                        w.status = if exit_code == Some(0) && !inbox_rejected.load(Ordering::SeqCst) {
                            "finished".to_owned()
                        } else {
                            "failed".to_owned()
                        };
                    }
                    if imported > 0 {
                        w.account_id = emails.first().cloned().or_else(|| w.email.clone());
                        w.category = Some(if w.start_plan || w.starter == Some(true) {
                            "qualified".to_owned()
                        } else {
                            "no_plan".to_owned()
                        });
                    } else if w.status == "stopped" {
                        w.category = Some("stopped".to_owned());
                    } else if inbox_rejected.load(Ordering::SeqCst) {
                        w.category = Some("mail_error".to_owned());
                    } else if w.category.is_none() || matches!(w.category.as_deref(), Some("qualified" | "generated")) {
                        w.category = Some("failed".to_owned());
                    }
                }
            });
            started.push(id);
        }
        Ok(started)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_mail_prerequisites_and_worker_history_rules() {
        let dir = tempfile::tempdir().unwrap();
        let hub = ZaiGeneratorHub::default();
        let err = hub
            .start_manual(
                dir.path(),
                &json!({}),
                &json!({}),
                "http://127.0.0.1:0",
                "tok",
            )
            .unwrap_err();
        assert!(err.contains("Email setup"));

        let blocked = json!({
            "zai": {
                "mail": {
                    "inboxUrl": "https://inbox.example",
                    "domains": ["a.test"],
                    "blockedDomains": ["a.test"]
                }
            }
        });
        let err2 = hub
            .start_manual(
                dir.path(),
                &blocked,
                &json!({}),
                "http://127.0.0.1:0",
                "tok",
            )
            .unwrap_err();
        assert!(err2.contains("No usable email domains"));

        assert_eq!(
            hub.worker_details(dir.path(), "missing", None, "log")
                .unwrap_err()
                .0,
            404
        );
        assert!(hub.list_workers().is_empty());
        assert!(!hub.is_running());

        let mut rec = WorkerRecord {
            id: "w-test".to_owned(),
            kind: "manual".to_owned(),
            status: "finished".to_owned(),
            category: None,
            account_id: None,
            started_at: 1,
            finished_at: 2,
            exit_code: Some(0),
            ip_source: "direct".to_owned(),
            exit_label: None,
            proxy_used: String::new(),
            imported: 0,
            log_file: dir.path().join("missing.log"),
            password: None,
            email: None,
            starter: None,
            start_plan: false,
            global_build: false,
            giveaway500: false,
            logs: VecDeque::new(),
            stop_tx: None,
        };
        apply_worker_line(&mut rec, "Registering demo@example.test now");
        apply_worker_line(&mut rec, "Start Plan claimed successfully");
        apply_worker_line(&mut rec, "Starter claimed");
        assert_eq!(rec.email.as_deref(), Some("demo@example.test"));
        assert!(rec.start_plan);
        assert_eq!(rec.starter, Some(true));

        let parsed = crate::gateway::native_zai_gen_results::parse_account_line(
            "demo@example.test:s3cr3t:refresh123:eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1MSJ9.sig",
        )
        .unwrap();
        assert_eq!(parsed.0, "demo@example.test");
        assert_eq!(parsed.1, "s3cr3t");
        assert_eq!(parsed.2.as_deref(), Some("refresh123"));
        assert!(parsed.3.starts_with("eyJ"));
        assert!(crate::gateway::native_zai_gen_results::parse_account_line("not-an-account").is_none());

        let gen_dir = generator_output_dir(dir.path());
        std::fs::write(
            gen_dir.join("results").join("accounts-w1.txt"),
            "demo@example.test:pw123:eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1MSJ9.sig\n",
        )
        .unwrap();
        std::fs::write(
            gen_dir.join("results").join("plans-w1.jsonl"),
            "{\"email\":\"demo@example.test\",\"starter\":true,\"start_plan\":true}\n",
        )
        .unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let state_dir = dir.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        rt.block_on(crate::storage::prepare(&state_dir)).unwrap();
        crate::storage::save_settings(
            &state_dir,
            json!({
                "enabled": true,
                "routeId": "direct",
                "strategy": "single",
                "providers": [],
                "routes": [{ "id": "direct", "name": "Direct", "kind": "direct", "enabled": true }],
                "keys": [],
                "zai": { "accounts": [] }
            }),
        )
        .unwrap();
        let gen_dir2 = generator_output_dir(&state_dir);
        std::fs::write(
            gen_dir2.join("results").join("accounts-w1.txt"),
            "demo@example.test:pw123:eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1MSJ9.sig\n",
        )
        .unwrap();
        std::fs::write(
            gen_dir2.join("results").join("plans-w1.jsonl"),
            "{\"email\":\"demo@example.test\",\"starter\":true,\"start_plan\":true}\n",
        )
        .unwrap();
        let (imp, ems, last, prec) = import_disk_results(&state_dir, Some("-w1"), None);
        assert_eq!(imp, 1);
        assert_eq!(ems, vec!["demo@example.test"]);
        assert_eq!(last.unwrap().1, "pw123");
        assert_eq!(prec.unwrap()["start_plan"], true);
    }
}
