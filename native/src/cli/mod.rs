//! Headless entry point. Desktop builds keep the existing Tauri lifecycle.
#[cfg(unix)]
mod commands;
#[cfg(unix)]
mod control;
use crate::gateway::Gateway;
use std::path::PathBuf;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub fn run() -> Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let profile = std::env::var_os("POLYGATE_PROFILE")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .ok_or("Set POLYGATE_PROFILE to an absolute service profile path")?;
            #[cfg(unix)]
            control::private_profile(&profile)?;
            let args: Vec<_> = std::env::args().skip(1).collect();
            if !matches!(
                args.first().map(String::as_str),
                Some("serve" | "--headless")
            ) {
                #[cfg(unix)]
                return commands::run(&profile, &args).await;
                #[cfg(not(unix))]
                return Err("Usage: polygate-v2 serve".into());
            }
            #[cfg(unix)]
            let _lock = control::exclusive(&profile)?;
            let exe = std::env::current_exe()?;
            std::fs::create_dir_all(&profile)?;
            let mut gateway = Gateway::start(
                exe.parent().ok_or("Missing executable directory")?,
                &profile,
                false,
            )
            .await?;
            println!("Serving {}/v1", crate::gateway::ORIGIN);
            #[cfg(unix)]
            {
                let control = control::serve(&profile, &mut gateway)?;
                use tokio::signal::unix::{SignalKind, signal};
                let mut term = signal(SignalKind::terminate())?;
                tokio::select! {
                    result = tokio::signal::ctrl_c() => result?,
                    _ = term.recv() => {},
                    result = control => result??,
                }
            }
            #[cfg(not(unix))]
            tokio::signal::ctrl_c().await?;
            gateway.stop().await;
            Ok(())
        })
}
