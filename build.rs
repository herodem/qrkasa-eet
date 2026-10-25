//! Compiles the Slint UI into Rust code, finds out the version and build number from git
//! (src/version.rs) and, on Windows, puts the app icon and the file details into the .exe.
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
    #[cfg_attr(not(windows), allow(unused_variables))]
    let version = version_info();

    #[cfg(windows)]
    if target_os == "windows" {
        windows_resources(&version);
    }
}

/// Output of a git command (None = no git, not a repository, empty output).
fn git(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// The version from git (see src/version.rs): the number from the latest tag vX.Y.Z, the
/// build number = commits since the tag, the short hash and date of the commit, uncommitted
/// changes, released version (the commit is exactly the tag). Without git the version from
/// Cargo.toml stays. Returns the version for the .exe details.
fn version_info() -> String {
    // build again after a commit, a new tag or a change of the sources (uncommitted changes)
    for p in [".git/HEAD", ".git/index", ".git/refs", ".git/packed-refs", "src", "ui", "crates"] {
        if std::path::Path::new(p).exists() {
            println!("cargo:rerun-if-changed={p}");
        }
    }
    let tag = git(&["describe", "--tags", "--abbrev=0", "--match", "v[0-9]*"]);
    let version = tag
        .as_deref()
        .map(|t| t.trim_start_matches('v').to_string())
        .unwrap_or_else(|| env::var("CARGO_PKG_VERSION").unwrap_or_default());
    // build number = commits since the latest tag (starts again with a new version),
    // without a tag all commits
    let build = match &tag {
        Some(t) => git(&["rev-list", "--count", &format!("{t}..HEAD")]).unwrap_or_default(),
        None => git(&["rev-list", "--count", "HEAD"]).unwrap_or_default(),
    };
    let commit = git(&["rev-parse", "--short=7", "HEAD"]).unwrap_or_default();
    let date = git(&["log", "-1", "--format=%cs"]).unwrap_or_default();
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"]).is_some();
    let tagged = git(&["describe", "--tags", "--exact-match", "--match", "v[0-9]*", "HEAD"]).is_some();
    let released = tagged && !dirty;
    println!("cargo:rustc-env=QRKASA_VERSION={version}");
    println!("cargo:rustc-env=QRKASA_BUILD={build}");
    println!("cargo:rustc-env=QRKASA_COMMIT={commit}");
    println!("cargo:rustc-env=QRKASA_DATE={date}");
    println!("cargo:rustc-env=QRKASA_DIRTY={}", if dirty { "1" } else { "0" });
    println!("cargo:rustc-env=QRKASA_RELEASED={}", if released { "1" } else { "0" });
    if build.is_empty() || released {
        version
    } else {
        format!("{version}.{build}")
    }
}

/// Icon shown by Explorer and shortcuts (the window icon is set by Slint at run time) and
/// the details Windows shows in the file's Properties. The version comes from git.
#[cfg(windows)]
fn windows_resources(version: &str) {
    println!("cargo:rerun-if-changed=ui/icons/app.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("ui/icons/app.ico")
        .set("ProductName", "QR Kasa EET")
        .set("FileDescription", "QR Kasa EET")
        .set("LegalCopyright", "MIT License")
        .set("ProductVersion", version);
    res.compile().expect("cannot embed the Windows icon (needs the Windows SDK's rc.exe)");
}
