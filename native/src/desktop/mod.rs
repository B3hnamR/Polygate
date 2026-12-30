pub(crate) mod chromium;
mod profile;
mod tray;
mod window;
use crate::gateway::{Gateway, ORIGIN};
use std::{path::PathBuf, sync::Mutex, time::Duration};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
use window::{Prefs, Settings};
fn show(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}
pub fn run() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let has = |s: &str| std::env::args().any(|a| a == s);
    let smoke = has("--smoke");
    let root = if cfg!(debug_assertions) {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf()
    } else {
        std::env::current_exe()?
            .parent()
            .ok_or("Missing program directory")?
            .to_path_buf()
    };
    let fixture = cfg!(debug_assertions) && has("--fixture");
    let temp = if smoke || fixture {
        Some(tempfile::tempdir()?)
    } else {
        None
    };
    let production = profile::production(smoke || fixture);
    let profile = match &temp {
        Some(t) => t.path().to_path_buf(),
        None => profile::location(&root,production)?,
    };
    std::fs::create_dir_all(&profile)?;
    if smoke && !fixture {
        crate::storage::vault_smoke::prepare(&profile)?;
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    if fixture {
        return rt.block_on(async {
            let g = Gateway::start(&profile, true).await?;
            println!(r#"{{"polygateReady":true,"port":14318}}"#);
            let mut input = tokio::io::stdin();
            let _ = tokio::io::copy(&mut input, &mut tokio::io::sink()).await;
            drop(g);
            Ok(())
        });
    }
    let prefs_path = profile.join("desktop.json");
    let prefs: Prefs = match std::fs::read(&prefs_path) {
        Ok(b) if production => serde_json::from_slice(&b)?,
        Ok(b) => serde_json::from_slice(&b).unwrap_or_default(),
        Err(e) if e.kind()==std::io::ErrorKind::NotFound || !production => Prefs::default(),
        Err(e) => return Err(e.into()),
    };
    let address = profile::address(production,smoke,&prefs);
    let origin = format!("http://{address}");
    if has("--headless") {
        return rt.block_on(async {
            let g = Gateway::start_on(&profile, smoke, &address, production).await?;
            println!("Serving {origin}/v1. Press Ctrl+C to stop.");
            tokio::signal::ctrl_c().await?;
            drop(g);
            Ok(())
        });
    }
    let mut builder = tauri::Builder::default();
    if !smoke {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)));
    }
    let handle = rt.handle().clone();
    let app = builder
        .manage(Settings(prefs_path, Mutex::new(prefs.clone()), smoke, origin.clone()))
        .invoke_handler(tauri::generate_handler![window::desktop])
        .setup(move |app| {
            let gateway = handle
                .block_on(Gateway::start_on(&profile, smoke, &address, production))
                .map_err(|e| {
                    if !smoke {
                        rfd::MessageDialog::new()
                            .set_title("Polygate could not start")
                            .set_level(rfd::MessageLevel::Error)
                            .set_description(format!("{e}\n\nProfile: {}", profile.display()))
                            .show();
                    }
                    std::io::Error::other(e.to_string())
                })?;
            if production {
                app.add_capability(tauri::ipc::CapabilityBuilder::new("production-dashboard")
                    .window("main").local(false).remote(format!("{origin}/*")).permission("allow-desktop"))?;
            }
            let url = format!("{origin}/#token={}", gateway.token);
            if !smoke {
                tray::install(app, gateway.token.clone(), address)?;
            }
            app.manage(Mutex::new(Some(gateway)));
            let mut win =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url.parse()?))
                    .title("Polygate")
                    .data_directory(profile.join("webview"))
                    .visible(false)
                    .disable_drag_drop_handler()
                    .initialization_script(include_str!("bridge.js").replace(ORIGIN, &origin))
                    .on_navigation(move |url| url.origin().ascii_serialization() == origin)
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
            if let tauri::WindowEvent::CloseRequested { api, .. } = e
                && w.state::<Settings>()
                    .1
                    .lock()
                    .is_ok_and(|prefs| prefs.close)
                && w.hide().is_ok()
            {
                api.prevent_close();
            }
        })
        .build(tauri::generate_context!())?;
    let code = app.run_return(move |app, event| {
        if matches!(event, tauri::RunEvent::Exit)
            && let Some(g) = app.try_state::<Mutex<Option<Gateway>>>()
            && let Some(g) = g.lock().unwrap().take()
        {
            let _runtime = rt.enter();
            drop(g);
        }
    });
    if code != 0 {
        return Err(format!("Desktop exited with code {code}").into());
    }
    if smoke && !VERIFIED.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Smoke failed".into());
    }
    Ok(())
}
static VERIFIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
