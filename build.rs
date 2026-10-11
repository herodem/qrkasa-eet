//! Compiles the Slint UI into Rust code.
//!
//! The widget style follows the platform so the standard controls (text fields, switches,
//! combo boxes) look at home: Fluent on Windows/Linux, Material on Android, Cupertino on
//! iOS/macOS. Override with the `SLINT_STYLE` environment variable, e.g. `SLINT_STYLE=material`.

use std::env;

fn main() {
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let mut config = slint_build::CompilerConfiguration::new();
    if env::var_os("SLINT_STYLE").is_none() {
        let style = match target_os.as_str() {
            "android" => "material",
            "ios" | "macos" => "cupertino",
            _ => "fluent",
        };
        config = config.with_style(style.into());
    }
    println!("cargo:rerun-if-env-changed=SLINT_STYLE");
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI failed to compile");
}
