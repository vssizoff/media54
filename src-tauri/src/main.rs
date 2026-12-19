//! Исполняемый файл Tauri-приложения Media54 (делегирует в `media54_lib`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    media54_lib::run()
}
