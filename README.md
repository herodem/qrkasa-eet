# QR Kasa EET (Rust + Slint)

Point-of-sale app for Czech sole traders: QR, cash payment, automatic **EET 2.0** reporting
and checking in the **Fio** bank account that a QR payment arrived.

Everything is Rust: the UI is written in [Slint](https://slint.dev), the logic is the
`qrkasa-core` crate in `crates/qrkasa-core` (verified by golden tests). Earlier variants kept
for comparison: `../qrkasa` (Flutter UI + Rust core) and `../qrkasa_dart` (pure Dart/Flutter).

## Layout

```
crates/qrkasa-core/   shared core: EET message + signature, .p12, SPAYD QR, Fio API, matching
src/controller.rs     app logic (receipts, EET queue, bank checks) – background threads for slow work
src/store.rs          settings/receipts JSON, certificate file, secrets (Credential Manager / Keychain / private file)
src/i18n.rs           Czech (default) + English texts, money and date formatting
src/qr.rs             QR code → image
ui/*.slint            the UI: home (keypad + today), payment (QR), settings, dialogs
ui/api.slint          the contract between UI and Rust (properties + callbacks)
project.yml           iOS project for XcodeGen (Mac only)
```

## Windows / Linux / macOS

```cmd
cargo run --release
cargo test
cargo test -p qrkasa-core
```

The release build is a single `target\release\qrkasa-eet.exe` (no DLLs needed besides the system
ones). Data: `%APPDATA%\qrkasa-eet` (Windows), `~/.local/share/qrkasa-eet` (Linux).

Linux needs the usual development packages, e.g. on Debian/Ubuntu:
`sudo apt install libfontconfig1-dev libxkbcommon-dev libdbus-1-dev`.

The widget style follows the platform (Fluent on Windows/Linux, Material on Android, Cupertino
on iOS). Try another one with e.g. `set SLINT_STYLE=material` before building.

## Android

1. Install Android Studio (SDK + NDK; in SDK Manager → SDK Tools tick *NDK (Side by side)*).
2. Set environment variables (cmd, adjust the paths and NDK version):
   ```cmd
   set ANDROID_HOME=%LOCALAPPDATA%\Android\Sdk
   set ANDROID_NDK_ROOT=%ANDROID_HOME%\ndk\27.0.12077973
   set JAVA_HOME=C:\Program Files\Android\Android Studio\jbr
   ```
3. ```cmd
   rustup target add aarch64-linux-android
   cargo install cargo-apk
   cargo apk run --target aarch64-linux-android --lib --release
   ```
   With the phone connected over USB (developer mode + USB debugging) this installs and starts
   the app; the APK is in `target\release\apk\qrkasa-eet.apk`.

Certificate on Android: connect the phone to the PC and copy the `.p12` file into
`Android/data/cz.qrkasaeet.app/files/`, then *Settings → Load certificate*.

## iOS (needs a Mac, or a cloud Mac such as Codemagic)

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
brew install xcodegen
chmod +x build_for_ios_with_cargo.bash
xcodegen                     # creates QRKasaEET.xcodeproj
open QRKasaEET.xcodeproj        # set your team under Signing & Capabilities, run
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
