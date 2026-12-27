//! Headless entry point. Desktop builds keep the existing Tauri lifecycle.
use crate::gateway::Gateway;
use std::path::PathBuf;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub fn run() -> Result<()> {
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(async {
        let profile = std::env::var_os("POLYGATE_PROFILE").map(PathBuf::from)
            .filter(|p| p.is_absolute()).ok_or("Set POLYGATE_PROFILE to an absolute service profile path")?;
        if !matches!(std::env::args().nth(1).as_deref(), Some("serve" | "--headless")) {
            return Err("Usage: polygate-v2 serve".into());
        }
        let exe = std::env::current_exe()?;
        std::fs::create_dir_all(&profile)?;
        let mut gateway = Gateway::start(exe.parent().ok_or("Missing executable directory")?, &profile, false).await?;
        println!("Serving {}/v1", crate::gateway::ORIGIN);
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut term = signal(SignalKind::terminate())?;
            tokio::select! {
                result = tokio::signal::ctrl_c() => result?,
                _ = term.recv() => {}
            }
        }
        #[cfg(not(unix))]
        tokio::signal::ctrl_c().await?;
        gateway.stop().await;
        Ok(())
    })
}
