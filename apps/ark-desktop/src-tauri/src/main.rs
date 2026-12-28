// A release binary with the console subsystem gets a Windows console window;
// closing that window tears down the shell and its sidecar. Debug keeps the
// console so `tauri dev` can show logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![deny(clippy::all)]

fn main() {
    // Direct Cargo builds can precede the npm step that syncs tauri.conf.json.
    let mut context = tauri::generate_context!();
    context.package_info_mut().version = env!("ARK_PRODUCT_VERSION")
        .parse()
        .expect("invalid product version in package.json");
    ark_desktop::run(context);
}
