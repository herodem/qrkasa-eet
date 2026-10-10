//! Everything the app keeps on disk:
//!
//! * `settings.json`, `receipts.json` – plain JSON in the app's data folder,
//! * `certificate.p12` – the cash-register certificate as loaded,
//! * secrets (certificate password, bank token) – the system's secure store: Windows
//!   Credential Manager, macOS/iOS Keychain, Linux Secret Service (GNOME Keyring, KWallet),
//!   on Android a file encrypted with a key held by the Android Keystore. If the secure
//!   store is not available (e.g. Linux without a desktop session), a `secrets.json`
//!   readable only by the app is used instead.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::{EetState, Receipt, Settings};

pub const SECRET_CERT_PASSWORD: &str = "cert_password";
pub const SECRET_FIO_TOKEN: &str = "fio_token";

/// Where the app stores its data and (on phones) where the user drops the certificate.
pub struct Dirs {
    pub data: PathBuf,
    /// Folder the user can reach from outside the app (USB / Files app). `None` on desktop,
    /// where a file dialog is used instead.
    pub import: Option<PathBuf>,
}

impl Dirs {
    /// Data folder for desktop systems and iOS. Android gets its folders from the activity.
    pub fn for_platform() -> Dirs {
        let env_path = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let home = env_path("HOME").unwrap_or_else(|| PathBuf::from("."));
        if cfg!(target_os = "windows") {
            let base = env_path("APPDATA").unwrap_or_else(|| PathBuf::from("."));
            Dirs { data: base.join("qrkasa-eet"), import: None }
        } else if cfg!(target_os = "macos") {
            Dirs { data: home.join("Library/Application Support/qrkasa-eet"), import: None }
        } else if cfg!(target_os = "ios") {
            // $HOME is the app container; Documents is visible in the Files app
            // (UIFileSharingEnabled in project.yml)
            Dirs { data: home.join("Library/Application Support"), import: Some(home.join("Documents")) }
        } else {
            let base = env_path("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
            Dirs { data: base.join("qrkasa-eet"), import: None }
        }
    }
}

pub struct Store {
    dirs: Dirs,
}

impl Store {
    pub fn open(dirs: Dirs) -> Store {
        if let Err(e) = fs::create_dir_all(&dirs.data) {
            eprintln!("cannot create {}: {e}", dirs.data.display());
        }
        if let Some(import) = &dirs.import {
            let _ = fs::create_dir_all(import);
        }
        Store { dirs }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dirs.data.join(name)
    }

    // ------------------------------------------------------------ settings, receipts

    pub fn load_settings(&self) -> Settings {
        read_json(&self.path("settings.json")).unwrap_or_default()
    }

    pub fn save_settings(&self, s: &Settings) {
        log_err("settings", write_json(&self.path("settings.json"), s));
    }

    pub fn load_receipts(&self) -> Vec<Receipt> {
        let mut list: Vec<Receipt> = read_json(&self.path("receipts.json")).unwrap_or_default();
        // a send interrupted by closing the app is treated as not sent yet
        for r in &mut list {
            if r.eet == EetState::Sending {
                r.eet = EetState::Pending;
            }
        }
        list
    }

    pub fn save_receipts(&self, list: &[Receipt]) {
        log_err("receipts", write_json(&self.path("receipts.json"), &list));
    }

    /// Bank transactions hidden on the "Bank payments" screen.
    pub fn load_ignored(&self) -> HashSet<String> {
        read_json(&self.path("ignored.json")).unwrap_or_default()
    }

    pub fn save_ignored(&self, ids: &HashSet<String>) {
        log_err("ignored payments", write_json(&self.path("ignored.json"), ids));
    }

    // ------------------------------------------------------------ certificate

    pub fn load_cert(&self) -> Option<Vec<u8>> {
        fs::read(self.path("certificate.p12")).ok()
    }

    pub fn save_cert(&self, bytes: &[u8]) {
        log_err("certificate", write_atomic(&self.path("certificate.p12"), bytes));
    }

    pub fn delete_cert(&self) {
        let _ = fs::remove_file(self.path("certificate.p12"));
    }

    /// Android: a file the app was opened with ("Open with QR Kasa EET" on a `.p12`),
    /// taken once – as bytes and a display name.
    #[cfg(target_os = "android")]
    pub fn take_opened_file(&self) -> Option<(Vec<u8>, String)> {
        match opened_file::take() {
            Ok(file) => file,
            Err(e) => {
                eprintln!("cannot read the opened file: {e}");
                log_android(&format!("cannot read the opened file: {e}"));
                None
            }
        }
    }

    /// Phone only: folder the user copies the `.p12` file into.
    pub fn import_dir(&self) -> Option<&Path> {
        self.dirs.import.as_deref()
    }

    /// First `.p12` / `.pfx` file in the import folder.
    // used on phones only; desktop uses a file dialog
    #[cfg_attr(any(target_os = "windows", target_os = "linux", target_os = "macos"), allow(dead_code))]
    pub fn find_import_file(&self) -> Option<PathBuf> {
        let dir = self.import_dir()?;
        let mut files: Vec<PathBuf> = fs::read_dir(dir)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| x.eq_ignore_ascii_case("p12") || x.eq_ignore_ascii_case("pfx"))
            })
            .collect();
        files.sort();
        files.into_iter().next()
    }

    // ------------------------------------------------------------ secrets

    pub fn secret(&self, key: &str) -> Option<String> {
        secrets::get(&self.dirs.data, key).filter(|v| !v.is_empty())
    }

    pub fn set_secret(&self, key: &str, value: &str) {
        if let Err(e) = secrets::set(&self.dirs.data, key, value) {
            eprintln!("cannot store secret {key}: {e}");
        }
    }

    pub fn delete_secret(&self, key: &str) {
        secrets::delete(&self.dirs.data, key);
    }
}

fn log_err(what: &str, r: io::Result<()>) {
    if let Err(e) = r {
        eprintln!("cannot save {what}: {e}");
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let text = fs::read_to_string(path).ok()?;
    match serde_json::from_str(&text) {
        Ok(v) => Some(v),
        Err(e) => {
            eprintln!("cannot read {}: {e}", path.display());
            None
        }
    }
}

fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    write_atomic(path, text.as_bytes())
}

/// Write to a temporary file and rename, so a crash never leaves half a file.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    restrict(&tmp);
    fs::rename(&tmp, path)
}

/// Make a file readable by the owner only (Unix-like systems incl. Android and iOS).
fn restrict(_path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(_path, fs::Permissions::from_mode(0o600));
    }
}

// ---------------------------------------------------------------- secrets backends

/// Secure store first, private plain file as the fallback.
mod secrets {
    use std::path::Path;

    use super::{plain, secure};

    pub fn get(dir: &Path, key: &str) -> Option<String> {
        secure::get(dir, key).or_else(|| plain::get(dir, key))
    }

    pub fn set(dir: &Path, key: &str, value: &str) -> Result<(), String> {
        match secure::set(dir, key, value) {
            Ok(()) => {
                // a copy from the fallback (or an older version) must not stay behind
                plain::delete(dir, key);
                Ok(())
            }
            Err(e) => {
                eprintln!("secure store unavailable ({e}), using the app's private file");
                plain::set(dir, key, value)
            }
        }
    }

    pub fn delete(dir: &Path, key: &str) {
        secure::delete(dir, key);
        plain::delete(dir, key);
    }
}

/// `secrets.json` in the app's data folder, readable only by the user / the app.
mod plain {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn file(dir: &Path) -> PathBuf {
        dir.join("secrets.json")
    }

    fn load(dir: &Path) -> BTreeMap<String, String> {
        super::read_json(&file(dir)).unwrap_or_default()
    }

    pub fn get(dir: &Path, key: &str) -> Option<String> {
        load(dir).remove(key)
    }

    pub fn set(dir: &Path, key: &str, value: &str) -> Result<(), String> {
        let mut all = load(dir);
        all.insert(key.to_string(), value.to_string());
        super::write_json(&file(dir), &all).map_err(|e| e.to_string())
    }

    pub fn delete(dir: &Path, key: &str) {
        let mut all = load(dir);
        if all.remove(key).is_some() {
            if all.is_empty() {
                let _ = std::fs::remove_file(file(dir));
            } else {
                let _ = super::write_json(&file(dir), &all);
            }
        }
    }
}

/// Windows Credential Manager, macOS / iOS Keychain, Linux Secret Service.
#[cfg(not(target_os = "android"))]
mod secure {
    use std::path::Path;

    const SERVICE: &str = "qrkasa-eet";

    pub fn get(_dir: &Path, key: &str) -> Option<String> {
        keyring::Entry::new(SERVICE, key).ok()?.get_password().ok()
    }

    pub fn set(_dir: &Path, key: &str, value: &str) -> Result<(), String> {
        keyring::Entry::new(SERVICE, key).and_then(|e| e.set_password(value)).map_err(|e| e.to_string())
    }

    pub fn delete(_dir: &Path, key: &str) {
        if let Ok(e) = keyring::Entry::new(SERVICE, key) {
            let _ = e.delete_credential();
        }
    }
}

/// Android: `secrets.enc` encrypted with an AES key that lives in the Android Keystore
/// (hardware-backed where the phone supports it) and never leaves it.
#[cfg(target_os = "android")]
mod secure {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn file(dir: &Path) -> PathBuf {
        dir.join("secrets.enc")
    }

    fn load(dir: &Path) -> Result<BTreeMap<String, String>, String> {
        let data = match std::fs::read(file(dir)) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(e.to_string()),
        };
        let plain = super::keystore::decrypt(&data)?;
        serde_json::from_slice(&plain).map_err(|e| e.to_string())
    }

    fn save(dir: &Path, all: &BTreeMap<String, String>) -> Result<(), String> {
        let json = serde_json::to_vec(all).map_err(|e| e.to_string())?;
        let data = super::keystore::encrypt(&json)?;
        super::write_atomic(&file(dir), &data).map_err(|e| e.to_string())
    }

    pub fn get(dir: &Path, key: &str) -> Option<String> {
        match load(dir) {
            Ok(mut all) => all.remove(key),
            Err(e) => {
                eprintln!("cannot read secrets: {e}");
                None
            }
        }
    }

    pub fn set(dir: &Path, key: &str, value: &str) -> Result<(), String> {
        let mut all = load(dir)?;
        all.insert(key.to_string(), value.to_string());
        save(dir, &all)
    }

    pub fn delete(dir: &Path, key: &str) {
        if let Ok(mut all) = load(dir) {
            if all.remove(key).is_some() {
                let _ = save(dir, &all);
            }
        }
    }
}

/// AES-256-GCM through the Android Keystore, called over JNI.
#[cfg(target_os = "android")]
mod keystore {
    use jni::objects::{JByteArray, JObject, JValue};
    use jni::{JNIEnv, JavaVM};

    const ALIAS: &str = "qrkasa-eet-secrets";
    const ENCRYPT_MODE: i32 = 1;
    const DECRYPT_MODE: i32 = 2;
    /// KeyProperties.PURPOSE_ENCRYPT | PURPOSE_DECRYPT
    const PURPOSES: i32 = 3;

    /// Runs `f` with a JNI environment of the app's Java VM; local references are freed afterwards.
    pub(super) fn with_env<T>(f: impl FnOnce(&mut JNIEnv) -> jni::errors::Result<T>) -> Result<T, String> {
        let ctx = ndk_context::android_context();
        let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
        let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
        let result = env.with_local_frame(32, |env| f(env));
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_describe();
            let _ = env.exception_clear();
        }
        result.map_err(|e| format!("Android Keystore: {e}"))
    }

    /// The app's AES key, created on first use.
    fn key<'l>(env: &mut JNIEnv<'l>) -> jni::errors::Result<JObject<'l>> {
        let provider = env.new_string("AndroidKeyStore")?;
        let ks = env
            .call_static_method(
                "java/security/KeyStore",
                "getInstance",
                "(Ljava/lang/String;)Ljava/security/KeyStore;",
                &[(&provider).into()],
            )?
            .l()?;
        env.call_method(
            &ks,
            "load",
            "(Ljava/security/KeyStore$LoadStoreParameter;)V",
            &[JValue::Object(&JObject::null())],
        )?;
        let alias = env.new_string(ALIAS)?;
        let exists = env.call_method(&ks, "containsAlias", "(Ljava/lang/String;)Z", &[(&alias).into()])?.z()?;
        if !exists {
            let builder = env.new_object(
                "android/security/keystore/KeyGenParameterSpec$Builder",
                "(Ljava/lang/String;I)V",
                &[(&alias).into(), JValue::Int(PURPOSES)],
            )?;
            let gcm = env.new_string("GCM")?;
            let modes = env.new_object_array(1, "java/lang/String", &gcm)?;
            env.call_method(
                &builder,
                "setBlockModes",
                "([Ljava/lang/String;)Landroid/security/keystore/KeyGenParameterSpec$Builder;",
                &[(&modes).into()],
            )?;
            let no_padding = env.new_string("NoPadding")?;
            let paddings = env.new_object_array(1, "java/lang/String", &no_padding)?;
            env.call_method(
                &builder,
                "setEncryptionPaddings",
                "([Ljava/lang/String;)Landroid/security/keystore/KeyGenParameterSpec$Builder;",
                &[(&paddings).into()],
            )?;
            env.call_method(
                &builder,
                "setKeySize",
                "(I)Landroid/security/keystore/KeyGenParameterSpec$Builder;",
                &[JValue::Int(256)],
            )?;
            let spec =
                env.call_method(&builder, "build", "()Landroid/security/keystore/KeyGenParameterSpec;", &[])?.l()?;
            let aes = env.new_string("AES")?;
            let generator = env
                .call_static_method(
                    "javax/crypto/KeyGenerator",
                    "getInstance",
                    "(Ljava/lang/String;Ljava/lang/String;)Ljavax/crypto/KeyGenerator;",
                    &[(&aes).into(), (&provider).into()],
                )?
                .l()?;
            env.call_method(&generator, "init", "(Ljava/security/spec/AlgorithmParameterSpec;)V", &[(&spec).into()])?;
            env.call_method(&generator, "generateKey", "()Ljavax/crypto/SecretKey;", &[])?;
        }
        env.call_method(
            &ks,
            "getKey",
            "(Ljava/lang/String;[C)Ljava/security/Key;",
            &[(&alias).into(), JValue::Object(&JObject::null())],
        )?
        .l()
    }

    fn cipher<'l>(env: &mut JNIEnv<'l>) -> jni::errors::Result<JObject<'l>> {
        let transformation = env.new_string("AES/GCM/NoPadding")?;
        env.call_static_method(
            "javax/crypto/Cipher",
            "getInstance",
            "(Ljava/lang/String;)Ljavax/crypto/Cipher;",
            &[(&transformation).into()],
        )?
        .l()
    }

    fn do_final(env: &mut JNIEnv, cipher: &JObject, input: &[u8]) -> jni::errors::Result<Vec<u8>> {
        let input = env.byte_array_from_slice(input)?;
        let output = JByteArray::from(env.call_method(cipher, "doFinal", "([B)[B", &[(&input).into()])?.l()?);
        env.convert_byte_array(&output)
    }

    /// Result: IV length (1 byte), IV, ciphertext with the GCM tag.
    pub fn encrypt(plain: &[u8]) -> Result<Vec<u8>, String> {
        with_env(|env| {
            let key = key(env)?;
            let cipher = cipher(env)?;
            env.call_method(&cipher, "init", "(ILjava/security/Key;)V", &[JValue::Int(ENCRYPT_MODE), (&key).into()])?;
            let iv = JByteArray::from(env.call_method(&cipher, "getIV", "()[B", &[])?.l()?);
            let iv = env.convert_byte_array(&iv)?;
            let ciphertext = do_final(env, &cipher, plain)?;
            let mut out = Vec::with_capacity(1 + iv.len() + ciphertext.len());
            out.push(iv.len() as u8);
            out.extend_from_slice(&iv);
            out.extend_from_slice(&ciphertext);
            Ok(out)
        })
    }

    pub fn decrypt(data: &[u8]) -> Result<Vec<u8>, String> {
        let iv_len = *data.first().ok_or("empty secrets file")? as usize;
        if data.len() < 1 + iv_len {
            return Err("damaged secrets file".into());
        }
        let (iv, ciphertext) = data[1..].split_at(iv_len);
        with_env(|env| {
            let key = key(env)?;
            let cipher = cipher(env)?;
            let iv = env.byte_array_from_slice(iv)?;
            let spec =
                env.new_object("javax/crypto/spec/GCMParameterSpec", "(I[B)V", &[JValue::Int(128), (&iv).into()])?;
            env.call_method(
                &cipher,
                "init",
                "(ILjava/security/Key;Ljava/security/spec/AlgorithmParameterSpec;)V",
                &[JValue::Int(DECRYPT_MODE), (&key).into(), (&spec).into()],
            )?;
            do_final(env, &cipher, ciphertext)
        })
    }
}

#[cfg(target_os = "android")]
fn log_android(msg: &str) {
    log::warn!("{msg}");
}

/// Android: reads the file from the VIEW intent the activity was started with
/// (`content://…` from Files, Gmail, Drive, …) through the ContentResolver.
#[cfg(target_os = "android")]
mod opened_file {
    use jni::objects::{JObject, JString, JValue};

    /// Certificates are a few kB; refuse anything absurdly large.
    const MAX_SIZE: usize = 1 << 20;

    pub fn take() -> Result<Option<(Vec<u8>, String)>, String> {
        super::keystore::with_env(|env| {
            let ctx = ndk_context::android_context();
            // the activity object; owned by the glue, not a local reference of ours
            let activity = unsafe { JObject::from_raw(ctx.context().cast()) };
            let intent = env.call_method(&activity, "getIntent", "()Landroid/content/Intent;", &[])?.l()?;
            if intent.is_null() {
                return Ok(None);
            }
            let action = env.call_method(&intent, "getAction", "()Ljava/lang/String;", &[])?.l()?;
            if action.is_null() {
                return Ok(None);
            }
            let action: String = env.get_string(&JString::from(action))?.into();
            if action != "android.intent.action.VIEW" {
                return Ok(None);
            }
            let uri = env.call_method(&intent, "getData", "()Landroid/net/Uri;", &[])?.l()?;
            if uri.is_null() {
                return Ok(None);
            }
            // handled – do not import it again when the activity is recreated
            env.call_method(
                &intent,
                "setAction",
                "(Ljava/lang/String;)Landroid/content/Intent;",
                &[JValue::Object(&JObject::null())],
            )?;

            let name_obj = env.call_method(&uri, "getLastPathSegment", "()Ljava/lang/String;", &[])?.l()?;
            let name: String = if name_obj.is_null() {
                "certificate.p12".into()
            } else {
                let full: String = env.get_string(&JString::from(name_obj))?.into();
                // content URIs often look like "primary:Download/cert.p12" – keep the file name
                full.rsplit(['/', ':']).next().unwrap_or(&full).to_string()
            };

            let resolver =
                env.call_method(&activity, "getContentResolver", "()Landroid/content/ContentResolver;", &[])?.l()?;
            let stream = env
                .call_method(&resolver, "openInputStream", "(Landroid/net/Uri;)Ljava/io/InputStream;", &[(&uri).into()])?
                .l()?;
            let buf = env.new_byte_array(8192)?;
            let mut data = Vec::new();
            loop {
                let n = env.call_method(&stream, "read", "([B)I", &[(&buf).into()])?.i()?;
                if n < 0 {
                    break;
                }
                let chunk = env.convert_byte_array(&buf)?;
                data.extend_from_slice(&chunk[..n as usize]);
                if data.len() > MAX_SIZE {
                    break;
                }
            }
            env.call_method(&stream, "close", "()V", &[])?;
            if data.len() > MAX_SIZE {
                return Ok(None);
            }
            Ok(Some((data, name)))
        })
    }
}
