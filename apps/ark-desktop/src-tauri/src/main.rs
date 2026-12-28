// A release binary with the console subsystem gets a Windows console window;
// closing that window tears down the shell and its sidecar. Debug keeps the
// console so `tauri dev` can show logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![deny(clippy::all)]

fn main() {
    // Only this binary needs to be rebuilt when embedded Web assets change.
    ark_desktop::run(tauri::generate_context!());
}
