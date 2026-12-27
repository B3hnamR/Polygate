#![cfg_attr(all(windows, feature = "desktop", not(debug_assertions)), windows_subsystem = "windows")]
mod analytics;
#[cfg(test)]
#[path = "../bridge_lock.rs"]
mod bridge_lock;
#[cfg(feature = "desktop")]
mod desktop;
#[cfg(not(feature = "desktop"))]
mod desktop {
    pub(crate) mod chromium;
}
#[cfg(not(feature = "desktop"))]
mod cli;
mod gateway;
#[path = "mcp/program.rs"]
mod mcp_program;
mod protocol;
mod providers;
#[cfg(test)]
mod routing;
mod storage;

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if std::env::args_os().skip(1).any(|arg| arg == "--agent-capture" || arg == "--agent-git-inspect") {
        return Err("Workspace helper commands have been retired.".into());
    }
    if std::env::args_os()
        .skip(1)
        .eq([std::ffi::OsString::from("--mcp-stdio")])
    {
        mcp_program::run()?;
        return Ok(());
    }
    #[cfg(feature = "desktop")]
    { desktop::run() }
    #[cfg(not(feature = "desktop"))]
    cli::run()
}
