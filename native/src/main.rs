#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#[path = "agent/capture/mod.rs"]
mod agent_capture;
mod analytics;
#[cfg(test)]
#[path = "../bridge_lock.rs"]
mod bridge_lock;
mod desktop;
mod gateway;
#[path = "agent/inspect.rs"]
mod git_inspection;
#[path = "mcp/program.rs"]
mod mcp_program;
mod protocol;
mod providers;
mod routing;
mod storage;

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if std::env::args_os()
        .skip(1)
        .eq([std::ffi::OsString::from("--agent-git-inspect")])
    {
        git_inspection::run()?;
        return Ok(());
    }
    if std::env::args_os()
        .skip(1)
        .eq([std::ffi::OsString::from("--agent-capture")])
    {
        agent_capture::run()?;
        return Ok(());
    }
    if std::env::args_os()
        .skip(1)
        .eq([std::ffi::OsString::from("--mcp-stdio")])
    {
        mcp_program::run()?;
        return Ok(());
    }
    desktop::run()
}
