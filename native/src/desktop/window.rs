use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Mutex};
use tauri::{LogicalSize, Manager, Theme, WebviewWindow};
#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Prefs {
    pub close: bool,
    pub compact: bool,
    pub pinned: bool,
    pub startup: bool,
    pub minimized: bool,
    pub width: f64,
    pub height: f64,
}
impl Default for Prefs {
    fn default() -> Self {
        Self {
            close: true,
            compact: false,
            pinned: true,
            startup: false,
            minimized: false,
            width: 1360.,
            height: 900.,
        }
    }
}
pub struct Settings(pub PathBuf, pub Mutex<Prefs>, pub bool);
impl Prefs {
    pub fn apply(&self, w: &WebviewWindow) -> tauri::Result<()> {
        if w.is_maximized()? {
            w.unmaximize()?;
        }
        w.set_min_size(Some(if self.compact {
            LogicalSize::new(340., 470.)
        } else {
            LogicalSize::new(640., 480.)
        }))?;
        w.set_size(if self.compact {
            LogicalSize::new(390., 710.)
        } else {
            LogicalSize::new(self.width, self.height)
        })?;
        w.set_always_on_top(self.compact && self.pinned)?;
        Ok(())
    }
}
#[cfg(windows)]
fn startup(enabled: bool, minimized: bool) -> std::io::Result<()> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")?;
    if enabled {
        let exe = std::env::current_exe()?;
        let args = if minimized { " --login-minimized" } else { "" };
        key.set_value("PolyGateV2", &format!("\"{}\"{}", exe.display(), args))
    } else {
        match key.delete_value("PolyGateV2") {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }
}
#[tauri::command]
pub async fn desktop(window: WebviewWindow, action: String, value: Value) -> Result<Value, String> {
    if window.label() != "main"
        || window.url().map_err(err)?.origin().ascii_serialization()
            != crate::gateway::origin(window.state::<Settings>().2)
    {
        return Err("Unexpected origin".into());
    }
    let settings = window.state::<Settings>();
    if action == "folder" {
        let path = tauri::async_runtime::spawn_blocking(|| rfd::FileDialog::new().pick_folder())
            .await
            .map_err(err)?;
        return Ok(json!(path.unwrap_or_default().to_string_lossy()));
    }
    if action == "appearance" {
        window
            .set_theme(match value.as_str() {
                Some("dark") => Some(Theme::Dark),
                Some("light") => Some(Theme::Light),
                _ => None,
            })
            .map_err(err)?;
        return Ok(Value::Null);
    }
    if action == "verified" && settings.2 {
        super::VERIFIED.store(true, std::sync::atomic::Ordering::SeqCst);
        println!("WebView login, state and compact round trip passed");
        window.app_handle().exit(0);
        return Ok(json!(true));
    }
    let mut guard = settings.1.lock().map_err(err)?;
    let mut p = guard.clone();
    let flag = || value.as_bool().ok_or("Expected boolean");
    match action.as_str() {
        "prefs" | "view" => {}
        "startup" => {
            if settings.2 {
                return Err("Test profile".into());
            }
            p.startup = value["enabled"].as_bool().ok_or("Expected enabled")?;
            p.minimized = value["minimized"].as_bool().ok_or("Expected minimized")?;
            #[cfg(windows)]
            startup(p.startup, p.minimized).map_err(err)?;
            #[cfg(not(windows))]
            return Err("Windows only".into());
        }
        "tray" => p.close = flag()?,
        "compact" => {
            if !p.compact && flag()? && !window.is_maximized().map_err(err)? {
                let size = window
                    .inner_size()
                    .map_err(err)?
                    .to_logical::<f64>(window.scale_factor().map_err(err)?);
                p.width = size.width;
                p.height = size.height;
            }
            p.compact = flag()?;
            p.apply(&window).map_err(err)?;
        }
        "pin" => {
            p.pinned = flag()?;
            window
                .set_always_on_top(p.compact && p.pinned)
                .map_err(err)?;
        }
        _ => return Err("Unknown desktop operation".into()),
    }
    if !matches!(action.as_str(), "view" | "prefs") {
        let mut file =
            tempfile::NamedTempFile::new_in(settings.0.parent().unwrap()).map_err(err)?;
        serde_json::to_writer(&mut file, &p).map_err(err)?;
        file.persist(&settings.0).map_err(err)?;
        *guard = p.clone();
    }
    Ok(if matches!(action.as_str(), "view" | "compact" | "pin") {
        json!({"compact":p.compact,"pinned":p.pinned})
    } else {
        json!({"closeToTray":p.close,"startup":{"available":cfg!(windows),"enabled":p.startup,"minimized":p.minimized}})
    })
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
