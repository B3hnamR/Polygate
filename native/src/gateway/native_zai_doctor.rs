//! Native Z.ai Doctor checks and background environment repair job.
//! Faithfully mirrors `backend/providers/zai/doctor.ts`.
use super::native_server::StandaloneState;
use axum::{http::StatusCode, response::Response};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const REQUIRED_MODULES: &[&str] = &[
    "playwright",
    "ddddocr",
    "cv2",
    "PIL",
    "numpy",
    "requests",
    "urllib3",
    "certifi",
    "socks",
];

#[derive(Clone, Debug, Default)]
struct RepairState {
    running: bool,
    action: String,
    ok: bool,
    output: String,
    error: String,
    started_at: u64,
    finished_at: u64,
}

impl RepairState {
    fn to_json(&self) -> Value {
        json!({
            "running": self.running,
            "action": self.action,
            "ok": self.ok,
            "output": self.output,
            "error": self.error,
            "startedAt": self.started_at,
            "finishedAt": self.finished_at,
        })
    }
}

fn repair_slot() -> &'static Mutex<RepairState> {
    static SLOT: OnceLock<Mutex<RepairState>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(RepairState::default()))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn genenv_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("zai").join("genenv")
}

pub fn genenv_python_path(base: &Path) -> PathBuf {
    if cfg!(windows) {
        base.join("Scripts").join("python.exe")
    } else {
        base.join("bin").join("python")
    }
}

pub fn writable_playwright_browsers_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("zai").join("ms-playwright")
}

const PLAYWRIGHT_CHROME_EXES: &[&str] = &[
    "chrome.exe",
    "chrome",
    "headless_shell.exe",
    "headless_shell",
    "chrome-headless-shell.exe",
    "chrome-headless-shell",
    "chromium",
];

fn contains_chromium_exe(dir: &Path, depth: usize) -> bool {
    if depth > 3 {
        return false;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_file() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if PLAYWRIGHT_CHROME_EXES.contains(&name.as_str()) {
                return true;
            }
        } else if path.is_dir() && contains_chromium_exe(&path, depth + 1) {
            return true;
        }
    }
    false
}

pub fn has_runnable_playwright_chromium(dir: &Path) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        name.starts_with("chromium") && contains_chromium_exe(&entry.path(), 0)
    })
}

fn default_playwright_browsers_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("AppData").join("Local")))?;
        Some(base.join("ms-playwright"))
    } else if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME").map(PathBuf::from)?;
        Some(home.join("Library").join("Caches").join("ms-playwright"))
    } else {
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
        Some(cache.join("ms-playwright"))
    }
}

fn find_bundled_playwright_browsers_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(app) = std::env::var_os("POLYGATE_APP_DIR") {
        candidates.push(PathBuf::from(app).join("ms-playwright"));
    }
    if let Some(d) = exe_dir() {
        for anc in d.ancestors().take(8) {
            candidates.push(anc.join("ms-playwright"));
        }
    }
    if cfg!(debug_assertions)
        && let Some(repo) = Path::new(env!("CARGO_MANIFEST_DIR")).parent()
    {
        candidates.push(repo.join("ms-playwright"));
    }
    candidates.push(PathBuf::from("ms-playwright"));
    candidates
        .into_iter()
        .find(|p| has_runnable_playwright_chromium(p))
}

/// Resolves `PLAYWRIGHT_BROWSERS_PATH` matching `backend/providers/zai/doctor.ts:172-182`.
/// Returns `None` on Windows/macOS when no writable/bundled Chromium exists so Playwright
/// falls back to its OS default (`%LOCALAPPDATA%\ms-playwright`).
pub fn playwright_browsers_dir(state_dir: &Path) -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("PLAYWRIGHT_BROWSERS_PATH")
        && !custom.trim().is_empty()
    {
        return Some(PathBuf::from(custom.trim()));
    }
    let writable = writable_playwright_browsers_dir(state_dir);
    if has_runnable_playwright_chromium(&writable) {
        return Some(writable);
    }
    if let Some(bundled) = find_bundled_playwright_browsers_dir() {
        return Some(bundled);
    }
    if cfg!(target_os = "linux") {
        if let Some(os_def) = default_playwright_browsers_dir()
            && has_runnable_playwright_chromium(&os_def)
        {
            return Some(os_def);
        }
        return Some(writable);
    }
    None
}

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

fn find_resource_path(rel: &str) -> PathBuf {
    if let Some(app) = std::env::var_os("POLYGATE_APP_DIR") {
        let p = PathBuf::from(app).join(rel);
        if p.exists() {
            return p;
        }
    }
    if let Some(d) = exe_dir() {
        for anc in d.ancestors().take(8) {
            let p = anc.join(rel);
            if p.exists() {
                return p;
            }
        }
    }
    if cfg!(debug_assertions)
        && let Some(repo) = Path::new(env!("CARGO_MANIFEST_DIR")).parent()
    {
        let p = repo.join(rel);
        if p.exists() {
            return p;
        }
    }
    let cwd_p = PathBuf::from(rel);
    if cwd_p.exists() {
        return cwd_p;
    }
    PathBuf::new()
}

pub fn find_mail_worker_path() -> PathBuf {
    find_resource_path("resources/mail-worker/src/index.js")
}

fn run_quiet_with_timeout(
    cmd: &str,
    args: &[&str],
    timeout: Duration,
    envs: &[(&str, &str)],
) -> (bool, String, String) {
    let mut command = std::process::Command::new(cmd);
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null());
    for (k, v) in envs {
        command.env(k, v);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let Ok(mut child) = command.spawn() else {
        return (false, String::new(), "spawn_failed".to_owned());
    };
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return (false, String::new(), "timed_out".to_owned());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return (false, String::new(), e.to_string()),
        }
    }
    match child.wait_with_output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            (out.status.success(), stdout, stderr)
        }
        Err(e) => (false, String::new(), e.to_string()),
    }
}

fn version_supported(ver: &str) -> bool {
    let mut parts = ver.trim().split('.');
    let major = parts.next().and_then(|s| s.parse::<u32>().ok());
    let minor = parts.next().and_then(|s| s.parse::<u32>().ok());
    major == Some(3) && minor.is_some_and(|m| (9..=14).contains(&m))
}

fn redact_tail(raw: &str, max_chars: usize) -> String {
    let cleaned = super::native_zai_client::redact_jwt_lines(raw, false);
    let count = cleaned.chars().count();
    if count <= max_chars {
        cleaned
    } else {
        cleaned.chars().skip(count - max_chars).collect()
    }
}

fn resolve_system_python() -> Option<String> {
    let candidates: &[&str] = if cfg!(windows) {
        &["python", "py", "python3"]
    } else {
        &["python3", "python"]
    };
    for cand in candidates {
        let (ok, _, _) = run_quiet_with_timeout(cand, &["--version"], Duration::from_secs(4), &[]);
        if ok {
            return Some((*cand).to_owned());
        }
    }
    None
}

pub fn run_doctor(state_dir: &Path, settings: &Value, can_run_local: bool) -> Value {
    let generator_dir = super::native_zai_generator::find_generator_dir(settings)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let req_path = if !generator_dir.is_empty() {
        PathBuf::from(&generator_dir)
            .join("requirements.txt")
            .to_string_lossy()
            .into_owned()
    } else {
        String::new()
    };
    let mail_worker_path = find_mail_worker_path().to_string_lossy().into_owned();
    let venv_dir = genenv_dir(state_dir);
    let python_exe = super::native_zai_generator::resolve_python_exe(state_dir, settings)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut checks: Vec<Value> = Vec::new();

    checks.push(json!({
        "id": "generator_scripts",
        "label": "Z.ai Generator scripts",
        "ok": !generator_dir.is_empty(),
        "detail": if !generator_dir.is_empty() {
            format!("Found at {generator_dir}")
        } else {
            "resources/generator/main.py not found".to_owned()
        },
    }));

    checks.push(json!({
        "id": "mail_worker",
        "label": "Cloudflare mail worker template",
        "ok": true,
        "detail": if !mail_worker_path.is_empty() {
            format!("Found at {mail_worker_path}")
        } else {
            "Embedded natively in polygate-v2 (resources/mail-worker/src/index.js not on disk)".to_owned()
        },
    }));

    let mut py_ver = String::new();
    let mut deps_ok = false;
    let mut chromium_ok = false;
    let mut missing_pkgs: Vec<String> = Vec::new();
    if !python_exe.is_empty() {
        let (vok, vout, _) = run_quiet_with_timeout(
            &python_exe,
            &[
                "-c",
                "import sys; print(f'{sys.version_info.major}.{sys.version_info.minor}.{sys.version_info.micro}')",
            ],
            Duration::from_secs(5),
            &[],
        );
        if vok {
            py_ver = vout;
        }
        let mods_py = format!(
            "import importlib\nmods={:?}\nmiss=[]\nfor m in mods:\n try: importlib.import_module(m)\n except Exception: miss.append(m)\nprint(','.join(miss))",
            REQUIRED_MODULES
        );
        let (mok, mout, _) =
            run_quiet_with_timeout(&python_exe, &["-c", &mods_py], Duration::from_secs(30), &[]);
        if mok {
            let last = mout.lines().last().unwrap_or("");
            missing_pkgs = last
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            deps_ok = missing_pkgs.is_empty();
        }
        if !missing_pkgs.iter().any(|m| m == "playwright") && mok {
            let bw_dir = playwright_browsers_dir(state_dir)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let envs: Vec<(&str, &str)> = if bw_dir.is_empty() {
                Vec::new()
            } else {
                vec![("PLAYWRIGHT_BROWSERS_PATH", bw_dir.as_str())]
            };
            let (bok, bout, _) = run_quiet_with_timeout(
                &python_exe,
                &[
                    "-c",
                    "from playwright.sync_api import sync_playwright\nwith sync_playwright() as p:\n b=p.chromium.launch(headless=True,timeout=15000)\n b.close()\n print('ready')",
                ],
                Duration::from_secs(25),
                &envs,
            );
            chromium_ok = bok && bout.contains("ready");
        }
    }

    checks.push(json!({
        "id": "python",
        "label": "Python runtime & venv",
        "ok": !python_exe.is_empty() && version_supported(&py_ver),
        "detail": if !python_exe.is_empty() {
            if py_ver.is_empty() {
                python_exe.clone()
            } else {
                format!("{python_exe} (Python {py_ver})")
            }
        } else {
            "Python 3 not found on PATH or genenv".to_owned()
        },
        "fixHint": "Install Python 3.9-3.14 or set the Python executable in Generator settings.",
    }));

    checks.push(json!({
        "id": "python_deps",
        "label": "Generator Python packages",
        "ok": deps_ok,
        "detail": if deps_ok {
            "All nine AutoZCoder generator packages import successfully".to_owned()
        } else {
            format!(
                "Missing: {}",
                if missing_pkgs.is_empty() {
                    "check failed".to_owned()
                } else {
                    missing_pkgs.join(", ")
                }
            )
        },
        "fixHint": "Click \"Prepare Python environment\" to install requirements into isolated genenv.",
    }));

    checks.push(json!({
        "id": "chromium",
        "label": "Playwright Chromium browser",
        "ok": chromium_ok,
        "detail": if chromium_ok {
            "Playwright Chromium started and closed successfully"
        } else {
            "Chromium is missing or cannot start"
        },
        "fixHint": "Click \"Install Chromium\" to download Playwright Chromium for the generator.",
    }));

    let display_mode = if cfg!(windows) {
        "desktop"
    } else if cfg!(target_os = "linux") {
        let disp = std::env::var("DISPLAY")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var("WAYLAND_DISPLAY").ok().filter(|s| !s.is_empty()));
        if let Some(d) = disp {
            checks.push(json!({
                "id": "display",
                "label": "X11/Wayland display",
                "ok": true,
                "optional": true,
                "detail": format!("DISPLAY={d}"),
            }));
            "desktop"
        } else {
            let (xok, xout, _) =
                run_quiet_with_timeout("which", &["xvfb-run"], Duration::from_secs(3), &[]);
            if xok {
                checks.push(json!({
                    "id": "display",
                    "label": "Virtual framebuffer (Xvfb)",
                    "ok": true,
                    "optional": true,
                    "detail": format!("Headless Linux server ready ({xout})"),
                }));
                "xvfb"
            } else {
                checks.push(json!({
                    "id": "display",
                    "label": "Headless Linux display / Xvfb",
                    "ok": false,
                    "detail": "No DISPLAY or xvfb-run; install Xvfb for automatic captcha or provide a desktop display for manual captcha.",
                }));
                "headless"
            }
        }
    } else {
        "headless"
    };

    let all_ok = checks
        .iter()
        .filter(|c| c.get("optional").and_then(Value::as_bool) != Some(true))
        .all(|c| c.get("ok").and_then(Value::as_bool) == Some(true));

    json!({
        "ok": all_ok,
        "platform": if cfg!(windows) { "win32" } else if cfg!(target_os = "macos") { "darwin" } else { "linux" },
        "canRunLocal": can_run_local,
        "pythonExe": python_exe,
        "genenvDir": venv_dir.to_string_lossy(),
        "generatorDir": generator_dir,
        "requirementsPath": req_path,
        "mailWorkerPath": mail_worker_path,
        "displayMode": display_mode,
        "checks": checks,
        "checkedAt": now_ms(),
        "repair": repair_status(),
    })
}

pub fn repair_status() -> Value {
    repair_slot()
        .lock()
        .map(|s| s.to_json())
        .unwrap_or_else(|_| json!({ "running": false, "ok": false, "action": "", "output": "", "error": "" }))
}

pub fn doctor_repair(state: &StandaloneState, val: &Value) -> Response {
    let raw_action = val.get("action").and_then(Value::as_str).unwrap_or("all");
    let action = match raw_action {
        "venv" | "deps" | "chromium" | "all" => raw_action.to_owned(),
        "prepare-python" => "deps".to_owned(),
        "install-chromium" => "chromium".to_owned(),
        "status" => {
            return super::direct::json_response(StatusCode::OK, repair_status());
        }
        _ => "all".to_owned(),
    };
    {
        let Ok(mut guard) = repair_slot().lock() else {
            return super::direct::json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "ok": false, "error": "repair_state_poisoned" }),
            );
        };
        if guard.running {
            return super::direct::json_response(StatusCode::OK, guard.to_json());
        }
        *guard = RepairState {
            running: true,
            action: action.clone(),
            ok: false,
            output: String::new(),
            error: String::new(),
            started_at: now_ms(),
            finished_at: 0,
        };
    }
    let state_dir = state.backend.state_dir.clone();
    std::thread::spawn(move || {
        let mut logs = Vec::new();
        let outcome = run_repair_sync(&state_dir, &action, &mut logs);
        if let Ok(mut guard) = repair_slot().lock() {
            guard.running = false;
            guard.finished_at = now_ms();
            match outcome {
                Ok(()) => {
                    guard.ok = true;
                    guard.output = redact_tail(&logs.join("\n"), 4000);
                    guard.error.clear();
                }
                Err(msg) => {
                    guard.ok = false;
                    guard.output = redact_tail(&logs.join("\n"), 4000);
                    guard.error = redact_tail(&msg, 1500);
                }
            }
        }
    });
    super::direct::json_response(StatusCode::OK, repair_status())
}

fn run_repair_sync(state_dir: &Path, action: &str, logs: &mut Vec<String>) -> Result<(), String> {
    let settings = crate::storage::load_settings(state_dir).unwrap_or(json!({}));
    let configured = settings
        .pointer("/zai/generator/pythonExe")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && Path::new(s).exists())
        .map(str::to_owned);
    let base_py = configured
        .clone()
        .or_else(resolve_system_python)
        .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.to_owned());
    let venv_dir = genenv_dir(state_dir);
    let venv_py = genenv_python_path(&venv_dir);
    let req_path = super::native_zai_generator::find_generator_dir(&settings)
        .map(|d| d.join("requirements.txt"));

    if venv_py.exists() {
        let (ok, _, _) = run_quiet_with_timeout(
            &venv_py.to_string_lossy(),
            &["--version"],
            Duration::from_secs(4),
            &[],
        );
        if !ok {
            let _ = std::fs::remove_dir_all(&venv_dir);
            logs.push(format!("Removed broken genenv at {}", venv_dir.display()));
        }
    }

    if matches!(action, "venv" | "deps" | "all") && !venv_py.exists() {
        if let Some(parent) = venv_dir.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let vd = venv_dir.to_string_lossy().into_owned();
        let (ok, out, err) =
            run_quiet_with_timeout(&base_py, &["-m", "venv", &vd], Duration::from_secs(120), &[]);
        if !ok {
            return Err(format!("Failed to create genenv: {err}"));
        }
        logs.push(format!("Created isolated genenv at {vd}"));
        if !out.is_empty() {
            logs.push(out);
        }
    }

    let target_py = if action == "chromium" {
        super::native_zai_generator::resolve_python_exe(state_dir, &settings)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| base_py.clone())
    } else {
        venv_py.to_string_lossy().into_owned()
    };

    if action != "chromium" && !venv_py.exists() {
        return Err("Could not find the isolated Python environment after creating it".into());
    }

    if matches!(action, "deps" | "all") {
        let Some(rp) = req_path.filter(|p| p.is_file()) else {
            return Err("generator/requirements.txt not found".into());
        };
        let rp_s = rp.to_string_lossy().into_owned();
        let (ok, out, err) = run_quiet_with_timeout(
            &target_py,
            &["-m", "pip", "install", "-r", &rp_s],
            Duration::from_secs(300),
            &[],
        );
        if !ok {
            return Err(format!("pip install failed: {err}"));
        }
        logs.push("Installed generator Python dependencies".to_owned());
        if !out.is_empty() {
            logs.push(redact_tail(&out, 1500));
        }
    }

    if matches!(action, "chromium" | "all") {
        let bw_dir = std::env::var("PLAYWRIGHT_BROWSERS_PATH")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| writable_playwright_browsers_dir(state_dir).to_string_lossy().into_owned());
        std::fs::create_dir_all(&bw_dir).map_err(|e| e.to_string())?;
        let envs = [("PLAYWRIGHT_BROWSERS_PATH", bw_dir.as_str())];
        let (ok, out, err) = run_quiet_with_timeout(
            &target_py,
            &["-m", "playwright", "install", "chromium"],
            Duration::from_secs(300),
            &envs,
        );
        if !ok {
            return Err(format!("Playwright Chromium install failed: {err}"));
        }
        logs.push(format!("Installed Playwright Chromium to {bw_dir}"));
        if !out.is_empty() {
            logs.push(redact_tail(&out, 1500));
        }
        let probe = "from playwright.sync_api import sync_playwright\nwith sync_playwright() as p:\n b=p.chromium.launch(headless=True,timeout=15000)\n b.close()";
        let (mut lok, _, _) =
            run_quiet_with_timeout(&target_py, &["-c", probe], Duration::from_secs(25), &envs);
        if !lok {
            logs.push("Chromium failed to launch — reinstalling with --force…".to_owned());
            let (fok, fout, ferr) = run_quiet_with_timeout(
                &target_py,
                &["-m", "playwright", "install", "--force", "chromium"],
                Duration::from_secs(300),
                &envs,
            );
            if !fok {
                return Err(format!("Chromium --force reinstall failed: {ferr}"));
            }
            if !fout.is_empty() {
                logs.push(redact_tail(&fout, 1500));
            }
            (lok, _, _) =
                run_quiet_with_timeout(&target_py, &["-c", probe], Duration::from_secs(25), &envs);
        }
        if !lok {
            return Err("Chromium was installed but could not start. Check system libraries or security software.".into());
        }
    }

    if matches!(action, "deps" | "all")
        && configured.as_deref().is_some_and(|c| c != target_py)
        && let Some(mut s) = crate::storage::load_settings(state_dir)
        && let Some(g) = s
            .as_object_mut()
            .and_then(|r| r.entry("zai").or_insert_with(|| json!({})).as_object_mut())
            .and_then(|z| z.entry("generator").or_insert_with(|| json!({})).as_object_mut())
    {
        g.insert("pythonExe".into(), json!(target_py));
        let _ = crate::storage::save_settings(state_dir, s);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_python_version_range() {
        assert!(version_supported("3.9.18"));
        assert!(version_supported("3.12.4"));
        assert!(version_supported("3.14.0"));
        assert!(!version_supported("3.8.10"));
        assert!(!version_supported("3.15.0"));
        assert!(!version_supported("2.7.18"));
    }

    #[test]
    fn playwright_browsers_dir_falls_back_when_state_dir_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        if std::env::var("PLAYWRIGHT_BROWSERS_PATH").ok().is_none_or(|v| v.trim().is_empty())
            && !cfg!(target_os = "linux")
            && find_bundled_playwright_browsers_dir().is_none()
        {
            assert_eq!(playwright_browsers_dir(dir.path()), None);
        }
        let exe_dir = writable_playwright_browsers_dir(dir.path())
            .join("chromium_headless_shell-1234")
            .join("chrome-headless-shell-win64");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::write(exe_dir.join("chrome-headless-shell.exe"), b"").unwrap();
        assert!(has_runnable_playwright_chromium(&writable_playwright_browsers_dir(dir.path())));
        if std::env::var("PLAYWRIGHT_BROWSERS_PATH").ok().is_none_or(|v| v.trim().is_empty()) {
            assert_eq!(
                playwright_browsers_dir(dir.path()),
                Some(writable_playwright_browsers_dir(dir.path()))
            );
        }
    }
}
