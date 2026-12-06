// A GUI executable on Windows: no console window from the Start Menu.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    acari::application::commands::require_unprivileged_user()?;
    acari::ui::desktop::run_desktop()
}
