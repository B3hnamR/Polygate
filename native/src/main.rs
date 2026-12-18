#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod analytics;
mod assets;
mod gateway;
mod window;
use gateway::{Gateway, ORIGIN};
use std::{path::PathBuf, sync::Mutex, time::Duration};
use tauri::{
    Manager, WebviewUrl, WebviewWindowBuilder,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
};
use window::{Prefs, Settings, desktop};
fn show(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}
fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let has = |s: &str| std::env::args().any(|a| a == s);
    let smoke = has("--smoke");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let fixture = cfg!(debug_assertions) && has("--fixture");
    let temp = if smoke || fixture {
        Some(tempfile::tempdir()?)
    } else {
        None
    };
    let profile = temp
        .as_ref()
        .map(|t| t.path().to_path_buf())
        .unwrap_or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .or_else(|| std::env::var_os("XDG_STATE_HOME"))
                .map(PathBuf::from)
                .unwrap_or_else(|| root.join(".state"))
                .join("PolyGate-v2")
        });
    std::fs::create_dir_all(&profile)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    if fixture {
        return rt.block_on(async {
            let mut g = Gateway::start(&root, &profile, true).await?;
            println!(r#"{{"polygateReady":true,"port":14317}}"#);
            let mut input = tokio::io::stdin();
            let _ = tokio::io::copy(&mut input, &mut tokio::io::sink()).await;
            g.stop().await;
            Ok(())
        });
    }
    if has("--headless") {
        return rt.block_on(async {
            let mut g = Gateway::start(&root, &profile, false).await?;
            println!("Serving {ORIGIN}/v1. Press Ctrl+C to stop.");
            tokio::signal::ctrl_c().await?;
            g.stop().await;
            Ok(())
        });
    }
    let prefs_path = profile.join("desktop.json");
    let prefs: Prefs = std::fs::read(&prefs_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut builder = tauri::Builder::default();
    if !smoke {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)));
    }
    let handle = rt.handle().clone();
    let app = builder
        .manage(Settings(prefs_path, Mutex::new(prefs.clone()), smoke))
        .invoke_handler(tauri::generate_handler![desktop])
        .setup(move |app| {
            let gateway = handle
                .block_on(Gateway::start(&root, &profile, smoke))
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            let url = format!("{ORIGIN}/#token={}", gateway.token);
            app.manage(Mutex::new(Some(gateway)));
            let menu = Menu::with_items(
                app,
                &[
                    &MenuItem::with_id(app, "show", "Show PolyGate", true, None::<&str>)?,
                    &MenuItem::with_id(app, "quit", "Exit", true, None::<&str>)?,
                ],
            )?;
            TrayIconBuilder::new()
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("PolyGate v2")
                .menu(&menu)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if matches!(event, tauri::tray::TrayIconEvent::DoubleClick { .. }) {
                        show(tray.app_handle())
                    }
                })
                .build(app)?;
            let mut win =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url.parse()?))
                    .title("Polygate")
                    .data_directory(profile.join("webview"))
                    .visible(false)
                    .disable_drag_drop_handler()
                    .initialization_script(include_str!("bridge.js"))
                    .on_navigation(|url| url.origin().ascii_serialization() == ORIGIN)
                    .on_new_window(|url, _| {
                        if url.scheme() == "https"
                            || (url.scheme() == "http"
                                && url.host_str() == Some("127.0.0.1")
                                && url.path().starts_with("/auth/login/launch/"))
                        {
                            let _ = open::that_detached(url.as_str());
                        }
                        tauri::webview::NewWindowResponse::Deny
                    });
            if smoke {
                let app_handle = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(40));
                    eprintln!("WebView smoke timed out");
                    app_handle.exit(2);
                });
                win = win.initialization_script(include_str!("smoke.js"));
            }
            let w = win.build()?;
            prefs.apply(&w)?;
            w.center()?;
            if !smoke && !std::env::args().any(|a| a == "--login-minimized") {
                w.show()?;
            }
            Ok(())
        })
        .on_window_event(|w, e| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = e {
                if w.state::<Settings>()
                    .1
                    .lock()
                    .is_ok_and(|prefs| prefs.close)
                    && w.hide().is_ok()
                {
                    api.prevent_close();
                }
            }
        })
        .build(tauri::generate_context!())?;
    app.run(move |app, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            if let Some(g) = app.try_state::<Mutex<Option<Gateway>>>() {
                if let Some(mut g) = g.lock().unwrap().take() {
                    rt.block_on(g.stop());
                }
            }
        }
    });
    if smoke && !VERIFIED.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Smoke failed".into());
    }
    Ok(())
}
static VERIFIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
