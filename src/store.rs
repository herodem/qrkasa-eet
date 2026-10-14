//! Everything the app keeps on disk:
//!
//! * `qrkasa.db` – SQLite database with the settings, receipts and hidden bank payments
//!   (see `db.rs`). Older versions kept `settings.json`, `receipts.json` and `ignored.json`;
//!   they are imported on the first start and renamed to `*.migrated`. If the database cannot
//!   be opened, the app falls back to those JSON files so it keeps working.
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

use crate::db::Db;
use crate::model::{EetState, Receipt, Settings};

pub const SECRET_CERT_PASSWORD: &str = "cert_password";
pub const SECRET_FIO_TOKEN: &str = "fio_token";
/// Google sign-in for the synchronisation (refresh token).
pub const SECRET_GOOGLE_TOKEN: &str = "google_token";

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
    /// `None` only when the database cannot be opened (then the JSON files are used).
    db: Option<Db>,
}

impl Store {
    pub fn open(dirs: Dirs) -> Store {
        if let Err(e) = fs::create_dir_all(&dirs.data) {
            eprintln!("cannot create {}: {e}", dirs.data.display());
        }
        if let Some(import) = &dirs.import {
            let _ = fs::create_dir_all(import);
        }
        let db = match Db::open(&dirs.data.join("qrkasa.db")) {
            Ok(db) => Some(db),
            Err(e) => {
                eprintln!("cannot open the database, using the JSON files: {e}");
                None
            }
        };
        let store = Store { dirs, db };
        store.migrate_json();
        store
    }

    /// First start with the database: brings over the data of the JSON-based versions.
    fn migrate_json(&self) {
        let Some(db) = &self.db else { return };
        if !db.is_empty().unwrap_or(false) {
            return;
        }
        let files = ["settings.json", "receipts.json", "ignored.json"];
        if !files.iter().any(|f| self.path(f).exists()) {
            return;
        }
        let settings: Option<Settings> = read_json(&self.path("settings.json"));
        let receipts: Vec<Receipt> = read_json(&self.path("receipts.json")).unwrap_or_default();
        let hidden: HashSet<String> = read_json(&self.path("ignored.json")).unwrap_or_default();
        let result = (|| {
            if let Some(s) = &settings {
                db.save_settings(s)?;
            }
            db.save_receipts(&receipts)?;
            db.save_hidden(&hidden)
        })();
        match result {
            Ok(()) => {
                for f in files {
                    let path = self.path(f);
                    if path.exists() {
                        let _ = fs::rename(&path, path.with_extension("json.migrated"));
                    }
                }
                eprintln!("moved {} receipts from the JSON files into the database", receipts.len());
            }
            Err(e) => eprintln!("cannot move the JSON data into the database: {e}"),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dirs.data.join(name)
    }

    // ------------------------------------------------------------ settings, receipts

    pub fn load_settings(&self) -> Settings {
        match &self.db {
            Some(db) => db.load_settings().unwrap_or_else(|e| {
                eprintln!("cannot read the settings: {e}");
                None
            }),
            None => read_json(&self.path("settings.json")),
        }
        .unwrap_or_default()
    }

    pub fn save_settings(&self, s: &Settings) {
        match &self.db {
            Some(db) => log_db("settings", db.save_settings(s)),
            None => log_err("settings", write_json(&self.path("settings.json"), s)),
        }
    }

    pub fn load_receipts(&self) -> Vec<Receipt> {
        let mut list: Vec<Receipt> = match &self.db {
            Some(db) => db.load_receipts().unwrap_or_else(|e| {
                eprintln!("cannot read the receipts: {e}");
                Vec::new()
            }),
            None => read_json(&self.path("receipts.json")).unwrap_or_default(),
        };
        // a send interrupted by closing the app is treated as not sent yet
        for r in &mut list {
            if r.eet == EetState::Sending {
                r.eet = EetState::Pending;
            }
        }
        list
    }

    /// Writes what changed (the database) or everything (the JSON fallback).
    pub fn save_receipts(&self, list: &[Receipt]) {
        match &self.db {
            Some(db) => log_db("receipts", db.save_receipts(list)),
            None => log_err("receipts", write_json(&self.path("receipts.json"), &list)),
        }
    }

    /// Bank transactions hidden on the "Bank payments" screen.
    pub fn load_ignored(&self) -> HashSet<String> {
        match &self.db {
            Some(db) => db.load_hidden().unwrap_or_else(|e| {
                eprintln!("cannot read the hidden payments: {e}");
                HashSet::new()
            }),
            None => read_json(&self.path("ignored.json")).unwrap_or_default(),
        }
    }

    pub fn save_ignored(&self, ids: &HashSet<String>) {
        match &self.db {
            Some(db) => log_db("hidden payments", db.save_hidden(ids)),
            None => log_err("ignored payments", write_json(&self.path("ignored.json"), ids)),
        }
    }

    // ------------------------------------------------------------ synchronisation

    /// A scratch file in the data folder.
    pub fn temp_path(&self, name: &str) -> PathBuf {
        self.path(name)
    }

    /// Folder with the other devices' database files.
    pub fn sync_dir(&self) -> PathBuf {
        self.path("sync")
    }

    /// The own database as bytes for uploading, with the time the copy was taken.
    pub fn sync_snapshot(&self) -> Option<(Vec<u8>, String)> {
        let db = self.db.as_ref()?;
        let path = self.path("sync-upload.db");
        let result = db.snapshot(&path).ok().and_then(|taken| fs::read(&path).ok().map(|data| (data, taken)));
        let _ = fs::remove_file(&path);
        result
    }

    pub fn sync_pending(&self) -> bool {
        self.db.as_ref().is_some_and(|db| db.sync_pending().unwrap_or(true))
    }

    pub fn mark_synced(&self, taken: &str) {
        if let Some(db) = &self.db {
            log_db("sync state", db.mark_synced(taken));
        }
    }

    /// Receipts of the other devices, by the file they came from.
    pub fn foreign_receipts(&self) -> Vec<(String, Vec<Receipt>)> {
        let Ok(entries) = fs::read_dir(self.sync_dir()) else { return Vec::new() };
        let mut out = Vec::new();
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("db") {
                continue;
            }
            match Db::read_foreign(&path) {
                Ok(list) => out.push((e.file_name().to_string_lossy().into_owned(), list)),
                Err(e) => eprintln!("cannot read {}: {e}", path.display()),
            }
        }
        out
    }

    /// Continue as another register: its downloaded database file replaces the own receipts,
    /// hidden payments and history (the settings stay).
    pub fn replace_data_from(&self, src: &Path) -> Result<(), String> {
        let db = self.db.as_ref().ok_or("database")?;
        db.replace_data_from(src).map_err(|e| e.to_string())
    }

    /// Developer mode only.
    pub fn delete_receipt(&self, no: &str) {
        if let Some(db) = &self.db {
            log_db("receipt", db.delete_receipt(no));
        }
    }

    /// Developer mode only.
    pub fn delete_all_data(&self) {
        if let Some(db) = &self.db {
            log_db("all data", db.delete_all_data());
        }
    }

    pub fn has_receipts(&self) -> bool {
        self.db.as_ref().is_some_and(|db| db.has_receipts().unwrap_or(true))
    }

    pub fn add_log(&self, text: &str) {
        if let Some(db) = &self.db {
            log_db("register history", db.add_log(text));
        }
    }

    pub fn load_log(&self, n: usize) -> Vec<(String, String)> {
        self.db.as_ref().and_then(|db| db.load_log(n).ok()).unwrap_or_default()
    }

    /// Forgets the other devices' data (sign-out).
    pub fn clear_sync_dir(&self) {
        let _ = fs::remove_dir_all(self.sync_dir());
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

    /// Phone only: folder the user copies the `.p12` file into.
    pub fn import_dir(&self) -> Option<&Path> {
        self.dirs.import.as_deref()
    }

    /// First `.p12` / `.pfx` file in the import folder.
    // used on iOS only; desktop uses a file dialog, Android the system picker
    #[cfg_attr(not(target_os = "ios"), allow(dead_code))]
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

    /// iOS: the newest backup (`qrkasa-eet-backup-*.json`) in the import folder.
    #[cfg_attr(not(target_os = "ios"), allow(dead_code))]
    pub fn find_backup_file(&self) -> Option<PathBuf> {
        let dir = self.import_dir()?;
        let mut files: Vec<PathBuf> = fs::read_dir(dir)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("qrkasa-eet-backup") && (n.ends_with(".db") || n.ends_with(".json")))
            })
            .collect();
        files.sort();
        files.pop()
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

fn log_db(what: &str, r: rusqlite::Result<()>) {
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
    use jni::objects::{JByteArray, JObject, JString, JValue};
    use jni::{JNIEnv, JavaVM};

    const ALIAS: &str = "qrkasa-eet-secrets";
    const ENCRYPT_MODE: i32 = 1;
    const DECRYPT_MODE: i32 = 2;
    /// KeyProperties.PURPOSE_ENCRYPT | PURPOSE_DECRYPT
    const PURPOSES: i32 = 3;

    /// Runs `f` with a JNI environment of the app's Java VM; local references are freed afterwards.
    pub(crate) fn with_env<T>(f: impl FnOnce(&mut JNIEnv) -> jni::errors::Result<T>) -> Result<T, String> {
        let ctx = ndk_context::android_context();
        let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
        let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
        let result = env.with_local_frame(32, |env| f(env));
        // a Java exception would otherwise surface only as "Java exception was thrown":
        // take its text (class and message) into the error and the log
        let java = pending_exception(&mut env);
        result.map_err(|e| {
            let msg = match java {
                Some(java) => java,
                None => e.to_string(),
            };
            log::error!("JNI: {msg}");
            msg
        })
    }

    /// Clears a pending Java exception and returns its `toString()`.
    fn pending_exception(env: &mut JNIEnv) -> Option<String> {
        if !env.exception_check().unwrap_or(false) {
            return None;
        }
        let throwable = env.exception_occurred().ok();
        let _ = env.exception_clear();
        let throwable = throwable?;
        let text = env.call_method(&throwable, "toString", "()Ljava/lang/String;", &[]).ok()?.l().ok()?;
        let text: String = env.get_string(&JString::from(text)).ok()?.into();
        Some(text)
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

/// JNI access for other Android glue (src/android.rs).
#[cfg(target_os = "android")]
pub(crate) use keystore::with_env as with_jni;
