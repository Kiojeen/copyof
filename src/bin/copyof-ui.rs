//! The window.
// Without this Windows would open a console next to it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use slint::ComponentHandle;

fn main() -> anyhow::Result<()> {
    copyof::gui::Gui::new()?.window.run()?;
    Ok(())
}
