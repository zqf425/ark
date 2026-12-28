#![deny(clippy::all)]

mod dictation;
mod host;
mod runtime;

pub use host::run;

// Tauri links its resource only to binaries. The library test executable also
// imports TaskDialogIndirect, which requires the Common Controls v6 manifest.
#[cfg(all(windows, test))]
#[link(name = "resource", kind = "static", modifiers = "-bundle")]
extern "C" {}
