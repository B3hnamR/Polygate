#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod analytics;
mod desktop;
mod gateway;
mod protocol;
mod providers;
mod routing;
mod storage;

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    desktop::run()
}
