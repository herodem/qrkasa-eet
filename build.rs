//! Compiles the Slint UI into Rust code and, on Windows, puts the app icon and the file
//! details into the .exe.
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
    // developer mode PIN of debug builds (src/controller.rs, `dev_pin`)
    println!("cargo:rerun-if-env-changed=QRKASA_DEV_PIN");
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI failed to compile");

    #[cfg(windows)]
    if target_os == "windows" {
        windows_resources();
    }
}

/// Icon shown by Explorer and shortcuts (the window icon is set by Slint at run time) and
/// the details Windows shows in the file's Properties. The version comes from Cargo.toml.
#[cfg(windows)]
fn windows_resources() {
    println!("cargo:rerun-if-changed=ui/icons/app.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("ui/icons/app.ico")
        .set("ProductName", "QR Kasa EET")
        .set("FileDescription", "QR Kasa EET")
        .set("LegalCopyright", "MIT License");
    res.compile().expect("cannot embed the Windows icon (needs the Windows SDK's rc.exe)");
}
