# QR Kasa EET (Rust + Slint)

Point-of-sale app for Czech sole traders: QR, cash payment, automatic **EET 2.0** reporting
and checking in the **Fio** bank account that a QR payment arrived.

Everything is Rust: the UI is written in [Slint](https://slint.dev), the logic is the
`qrkasa-core` crate in `crates/qrkasa-core` (verified by golden tests). Earlier variants kept
for comparison: `../qrkasa` (Flutter UI + Rust core) and `../qrkasa_dart` (pure Dart/Flutter).

## Layout

```
src/                  the app (Rust): controller, store, i18n, QR; src/android.rs = Android glue
ui/*.slint            the UI: home (keypad + receipts), payment (QR), settings, dialogs
ui/api.slint          the contract between UI and Rust (properties + callbacks)
crates/qrkasa-core/   shared core: EET message + signature, .p12, SPAYD QR, Fio API, matching
android/              Android shell (Gradle): MainActivity.java, manifest, icons
project.yml           iOS shell (XcodeGen) + build_for_ios_with_cargo.bash
xtask/                `cargo xtask …` – one build command for all platforms
.github/workflows/    GitHub Actions: builds everything on each push
```

## Building

```sh
cargo run                         # run on this computer (fastest way to work on UI and logic)
cargo test --workspace            # all tests incl. the core's golden tests

cargo xtask build windows         # dist/qrkasa-eet-windows.exe     (on Windows)
cargo xtask build linux           # dist/qrkasa-eet-linux           (on Linux)
cargo xtask build android         # dist/qrkasa-eet.apk + .aab      (Linux/Windows/macOS)
cargo xtask build ios             # Xcode build                     (on a Mac)
cargo xtask build all             # everything this computer can build
cargo xtask install android       # debug build installed on the connected phone (adb)
```
Add `--debug` for a debug build. **Everything at once:** push to GitHub – the workflow in
`.github/workflows/build.yml` builds Windows, Linux, Android and iOS (on GitHub's Mac) and
offers the files under *Actions → the run → Artifacts*.

The widget style follows the platform (Fluent on Windows/Linux, Material on Android, Cupertino
on iOS). Try the phone look on the desktop with `SLINT_STYLE=material cargo run` and a narrow
window.

### Desktop

Release build is a single executable (no DLLs besides the system ones). Data:
`%APPDATA%\qrkasa-eet` (Windows), `~/.local/share/qrkasa-eet` (Linux). Linux needs
`sudo apt install libfontconfig1-dev libxkbcommon-dev libdbus-1-dev`.

### Android

How it fits together: the Rust library (`libqrkasa_app.so`, built by **cargo-ndk**) is packed
by **Gradle** with the small Java `MainActivity` (a `NativeActivity` subclass) into an APK/AAB.
`MainActivity` starts Rust (`android_main`) and adds what only an activity can do: the system
file picker and "Open with QR Kasa EET" for `.p12` files.

One-time setup (Ubuntu; the Android SDK + NDK as in the setup notes, then):
```sh
rustup target add aarch64-linux-android
cargo install cargo-ndk
# Gradle 8.10.2
curl -LO https://services.gradle.org/distributions/gradle-8.10.2-bin.zip
unzip -q gradle-8.10.2-bin.zip -d ~/tools && echo 'export PATH=$PATH:$HOME/tools/gradle-8.10.2/bin' >> ~/.bashrc
# optional, once: create the Gradle wrapper and commit it (then nobody needs Gradle installed)
cd android && gradle wrapper --gradle-version 8.10.2
```
Release signing: create a key once (`keytool -genkeypair -keystore ~/keys/qrkasa-eet-release.jks
-alias qrkasa-eet -keyalg RSA -keysize 4096 -validity 10000`) and export
`QRKASA_KEYSTORE`, `QRKASA_KEYSTORE_PASSWORD` before `cargo xtask build android`; on GitHub
store it as secrets (see the workflow file). Without a key the release is debug-signed.

### iOS (Mac or GitHub Actions)

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
brew install xcodegen
cargo xtask build ios        # or: xcodegen && open QRKasaEET.xcodeproj
```
Certificate on iOS: Files app → *On My iPhone → QR Kasa EET* → put the `.p12` there, then
*Settings → Load certificate*. iOS support in Slint is still a tech preview.

## Notes

* All data stays on the device; the certificate password and the Fio token are kept in the
  system's secure store: Windows Credential Manager, macOS/iOS Keychain, Linux Secret Service,
  Android Keystore (an encrypted file whose key never leaves the Keystore).
* Slow work (certificate decoding, signing, EET, Fio) runs on background threads, results come
  back via `slint::invoke_from_event_loop`.
* Adding a language: add a table to `src/i18n.rs` and an entry to `LANGUAGES`.
* Adding a bank: implement `BankProvider` in `qrkasa-core` (see its `bank.rs`).
