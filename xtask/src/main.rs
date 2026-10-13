//! One command to build QR Kasa EET for any platform:
//!
//! ```text
//! cargo xtask build windows        target/release/qrkasa-eet.exe       → dist/
//! cargo xtask build linux          target/release/qrkasa-eet           → dist/
//! cargo xtask build macos          target/release/qrkasa-eet           → dist/
//! cargo xtask build android        APK (+ AAB for Google Play)         → dist/
//! cargo xtask build ios            Xcode build (macOS only)
//! cargo xtask build all            everything this computer can build
//! cargo xtask install android      build a debug APK and install it on the connected phone
//!                                  (`--release`: an optimised build, as users get it)
//! ```
//! Add `--debug` for a debug build. Android needs cargo-ndk, the Android SDK/NDK and Gradle
//! (`gradle` on PATH or `android/gradlew`); iOS needs a Mac with Xcode and XcodeGen.

use std::path::{Path, PathBuf};
use std::process::{exit, Command};
use std::{env, fs};

const APP: &str = "qrkasa-eet";

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let debug = args.iter().any(|a| a == "--debug");
    let words: Vec<&str> = args.iter().map(String::as_str).filter(|a| !a.starts_with("--")).collect();
    match words.as_slice() {
        ["build", "all"] => {
            for p in buildable_here() {
                build(p, debug);
            }
        }
        ["build", platform] => build(platform, debug),
        ["install", "android"] if args.iter().any(|a| a == "--release") => gradle(&["installRelease"]),
        ["install", "android"] => gradle(&["installDebug"]),
        _ => usage(),
    }
}

fn usage() -> ! {
    eprintln!("usage: cargo xtask build <windows|linux|macos|android|ios|all> [--debug]");
    eprintln!("       cargo xtask install android [--release]");
    exit(2)
}

/// Platforms this computer can build.
fn buildable_here() -> Vec<&'static str> {
    let mut list = vec![if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }];
    list.push("android");
    if cfg!(target_os = "macos") {
        list.push("ios");
    }
    list
}

fn build(platform: &str, debug: bool) {
    println!("==> {platform}");
    match platform {
        "windows" | "linux" | "macos" => {
            if !matches!((platform, env::consts::OS), ("windows", "windows") | ("linux", "linux") | ("macos", "macos")) {
                eprintln!("{platform} builds only on {platform} (this is {}); use GitHub Actions", env::consts::OS);
                exit(1);
            }
            let mut cmd = Command::new("cargo");
            cmd.args(["build", "--bin", APP]);
            if !debug {
                cmd.arg("--release");
            }
            run(&mut cmd, &root());
            let exe = format!("{APP}{}", env::consts::EXE_SUFFIX);
            let profile = if debug { "debug" } else { "release" };
            copy_to_dist(&root().join("target").join(profile).join(&exe), &format!("{APP}-{platform}{}", env::consts::EXE_SUFFIX));
        }
        "android" => {
            rust_targets(&["aarch64-linux-android"]);
            if debug {
                gradle(&["assembleDebug"]);
                copy_to_dist(&android().join("app/build/outputs/apk/debug/app-debug.apk"), &format!("{APP}-debug.apk"));
            } else {
                gradle(&["assembleRelease", "bundleRelease"]);
                copy_to_dist(&android().join("app/build/outputs/apk/release/app-release.apk"), &format!("{APP}.apk"));
                copy_to_dist(&android().join("app/build/outputs/bundle/release/app-release.aab"), &format!("{APP}.aab"));
            }
        }
        "ios" => {
            if env::consts::OS != "macos" {
                eprintln!("iOS builds only on a Mac; use GitHub Actions (macos runner)");
                exit(1);
            }
            rust_targets(&["aarch64-apple-ios", "aarch64-apple-ios-sim"]);
            run(&mut Command::new("xcodegen"), &root());
            let config = if debug { "Debug" } else { "Release" };
            run(
                Command::new("xcodebuild").args([
                    "-project", "QRKasaEET.xcodeproj",
                    "-scheme", "QRKasaEET",
                    "-configuration", config,
                    "-destination", "generic/platform=iOS",
                    "-derivedDataPath", "target/xcode",
                    "build",
                ]),
                &root(),
            );
        }
        _ => usage(),
    }
}

/// Installs the Rust targets a platform needs; a no-op when already present.
fn rust_targets(targets: &[&str]) {
    let mut cmd = Command::new("rustup");
    cmd.args(["target", "add"]).args(targets);
    run(&mut cmd, &root());
}

/// Runs Gradle in android/: the wrapper if present, else `gradle` from PATH.
fn gradle(tasks: &[&str]) {
    let wrapper = android().join(if cfg!(windows) { "gradlew.bat" } else { "gradlew" });
    let mut cmd = if wrapper.exists() { Command::new(wrapper) } else { Command::new(if cfg!(windows) { "gradle.bat" } else { "gradle" }) };
    cmd.args(tasks);
    run(&mut cmd, &android());
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn android() -> PathBuf {
    root().join("android")
}

fn run(cmd: &mut Command, dir: &Path) {
    cmd.current_dir(dir);
    let status = cmd.status().unwrap_or_else(|e| {
        eprintln!("cannot run {cmd:?}: {e}");
        exit(1)
    });
    if !status.success() {
        eprintln!("failed: {cmd:?}");
        exit(1);
    }
}

fn copy_to_dist(from: &Path, name: &str) {
    let dist = root().join("dist");
    fs::create_dir_all(&dist).unwrap();
    let to = dist.join(name);
    match fs::copy(from, &to) {
        Ok(_) => println!("    {}", to.display()),
        Err(e) => eprintln!("    cannot copy {}: {e}", from.display()),
    }
}
