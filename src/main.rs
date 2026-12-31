#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod timeline;
mod tools;

fn main() {
    pulse_ui::run("Wave", |_, shell| app::Wave::new(shell));
}
