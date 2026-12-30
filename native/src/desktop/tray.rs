use super::{show, window::Settings};
use serde_json::{Value, json};
use std::time::Duration;
use tauri::{
    Manager,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
};

fn label(state: &Value) -> &'static str {
    match state["state"].as_str() {
        Some("ready") => "Ready",
        Some("starting") => "Starting",
        Some("attention") => "Needs attention",
        Some("paused") => "Paused",
        _ => "Unavailable",
    }
}
pub fn install(app: &tauri::App, token: String, address: String) -> tauri::Result<()> {
    let status = MenuItem::with_id(app, "health", "Gateway · Connecting", false, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Pause gateway", false, None::<&str>)?;
    let compact = MenuItem::with_id(app, "compact", "Compact view", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &status,
            &MenuItem::with_id(app, "show", "Open Polygate", true, None::<&str>)?,
            &toggle,
            &compact,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "quit", "Exit", true, None::<&str>)?,
        ],
    )?;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
    let tray=TrayIconBuilder::new().icon(app.default_window_icon().unwrap().clone()).tooltip("Polygate").menu(&menu)
 .on_menu_event(move|app,event|match event.id.as_ref(){
  "show"=>show(app),
  "toggle"=>{let _=tx.try_send(());},
  "compact"=>{
    show(app);
    if let Some(w)=app.get_webview_window("main"){let _=w.eval("window.polygateDesktop.getView().then(v=>window.polygateDesktop.setCompact(!v.compact))");}
  },
  "quit"=>app.exit(0),_=>{}
 }).on_tray_icon_event(|tray,event|if matches!(event,tauri::tray::TrayIconEvent::DoubleClick{..}){show(tray.app_handle())}).build(app)?;
    let handle = app.handle().clone();
    let origin = format!("http://{address}");
    tauri::async_runtime::spawn(async move {
        let Ok(client) = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(4))
            .build()
        else {
            return;
        };
        let mut previous = None;
        loop {
            let data = match client.get(format!("{origin}/readyz")).send().await {
                Ok(res) => res.json::<Value>().await.unwrap_or_default(),
                Err(_) => Value::Null,
            };
            let health = label(&data);
            let enabled = data["enabled"].as_bool();
            let mini = handle
                .state::<Settings>()
                .1
                .lock()
                .is_ok_and(|prefs| prefs.compact);
            let snapshot = (health, enabled, mini);
            if previous != Some(snapshot) {
                let _ = status.set_text(format!("Gateway · {health}"));
                let _ = tray.set_tooltip(Some(format!("Polygate · {health} · {address}")));
                let _ = toggle.set_text(if enabled == Some(false) {
                    "Resume gateway"
                } else {
                    "Pause gateway"
                });
                let _ = toggle.set_enabled(enabled.is_some());
                let _ = compact.set_text(if mini { "Full view" } else { "Compact view" });
                previous = Some(snapshot);
            }
            tokio::select! {
               _=tokio::time::sleep(Duration::from_secs(3))=>{},
               event=rx.recv()=>{
                 let Some(())=event else{break};
                 if let Some(on)=enabled{
                   let _=toggle.set_enabled(false);
                   let result=client.post(format!("{origin}/admin/settings")).bearer_auth(&token).json(&json!({"enabled":!on})).send().await;
                   if !result.is_ok_and(|r|r.status().is_success()){
                     show(&handle);
                     let _=status.set_text("Could not change gateway status");
                   }
                   previous=None;
                   while rx.try_recv().is_ok(){}
                 }
               }
            }
        }
    });
    Ok(())
}
