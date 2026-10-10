// Desktop (Windows, Linux, macOS) and iOS entry point. Android starts in `android_main`
// in lib.rs instead.

// no console window behind the app in Windows release builds
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    qrkasa_app::run();
}
