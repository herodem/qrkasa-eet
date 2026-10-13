//! Android glue between the Java `MainActivity` (android/app/src/main/java/…) and the app.
//!
//! * Rust → Java: [`pick_file`] (system file picker), [`save_file`] (the user chooses where),
//!   [`device_name`], [`drive_token`] (Google sign-in, blocking).
//! * Java → Rust: `nativeAuthorized` answers `drive_token`.
//! * Java → Rust: `nativeFileReceived` / `nativeFileError` / `nativeFileSaved`, called when a
//!   file was picked, the app was opened with a file, or a file was saved. They run on Java's UI thread, so the event is
//!   queued and handed to the Slint event loop; events that arrive before the UI exists
//!   (app started by "Open with") wait in the queue until [`drain`] runs at start.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use jni::objects::{JByteArray, JClass, JObject, JString, JValue};
use jni::sys::jint;
use jni::JNIEnv;

use crate::controller;

/// What a picked file is for (`MainActivity.pickFile`); "Open with" is always a certificate.
pub const PICK_CERT: i32 = 0;
pub const PICK_BACKUP: i32 = 1;

enum Event {
    File(i32, Vec<u8>, String),
    Error(String),
    /// A file was saved (`None`) or saving failed.
    Saved(Option<String>),
}

static EVENTS: Mutex<VecDeque<Event>> = Mutex::new(VecDeque::new());

/// The `MainActivity` object (a global reference held by the activity glue). Note that
/// `ndk_context` holds the *Application* context, which has none of our methods.
static ACTIVITY: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Remembers the activity; called once from `android_main`.
pub fn set_activity(activity: *mut c_void) {
    ACTIVITY.store(activity, Ordering::Release);
}

fn push(event: Event) {
    if let Ok(mut q) = EVENTS.lock() {
        q.push_back(event);
    }
    // fails only before the UI exists – then `drain` picks it up at start
    let _ = slint::invoke_from_event_loop(drain);
}

/// Hands queued events to the controller (UI thread).
pub fn drain() {
    loop {
        let Some(event) = EVENTS.lock().ok().and_then(|mut q| q.pop_front()) else { break };
        controller::with_ctrl(|c| match event {
            Event::File(PICK_BACKUP, bytes, _) => c.restore_backup(&bytes),
            Event::File(_, bytes, name) => c.ask_cert_password(bytes, name),
            Event::Error(msg) => c.toast(&msg),
            Event::Saved(error) => c.backup_saved(error),
        });
    }
}

/// The activity object (owned by the glue, not a local reference of ours).
fn activity() -> jni::errors::Result<JObject<'static>> {
    let activity = unsafe { JObject::from_raw(ACTIVITY.load(Ordering::Acquire).cast()) };
    if activity.is_null() {
        return Err(jni::errors::Error::NullPtr("activity"));
    }
    Ok(activity)
}

/// Opens the system file picker; the result comes back through `nativeFileReceived`.
pub fn pick_file(purpose: i32) -> Result<(), String> {
    crate::store::with_jni(|env| {
        env.call_method(&activity()?, "pickFile", "(I)V", &[JValue::Int(purpose)])?;
        Ok(())
    })
}

/// Lets the user choose where to save `data`; the result comes back through `nativeFileSaved`.
pub fn save_file(name: &str, data: &[u8]) -> Result<(), String> {
    crate::store::with_jni(|env| {
        let name = env.new_string(name)?;
        let data = env.byte_array_from_slice(data)?;
        env.call_method(
            &activity()?,
            "saveFile",
            "(Ljava/lang/String;[B)V",
            &[(&name).into(), (&data).into()],
        )?;
        Ok(())
    })
}

/// Marker of this installation in `no_backup/`, a folder the system backup never copies.
/// Settings that say "this installation has a marker" (`Settings::backup_marker`) without the
/// marker being there came from the system backup – a new installation or a new phone.
/// Call once at start, with the app's `files` folder.
pub fn check_marker(data: &std::path::Path) {
    let Some(no_backup) = data.parent().map(|p| p.join("no_backup")) else { return };
    let marker = no_backup.join("installed");
    let existed = marker.exists();
    let _ = std::fs::create_dir_all(&no_backup);
    let _ = std::fs::write(&marker, b"");
    MARKER_EXISTED.store(existed, Ordering::Release);
}

static MARKER_EXISTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The installation marker was there at start (see `check_marker`).
pub fn marker_existed() -> bool {
    MARKER_EXISTED.load(Ordering::Acquire)
}

/// Start-up timing in the log (`adb logcat -s qrkasa-eet`): milliseconds since `android_main`.
pub fn startup(stage: &str) {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    log::info!("start-up {:>5} ms  {stage}", start.elapsed().as_millis());
}

/// After the first drawn frame (once): log it and take away the start cover with the logo
/// (`MainActivity.appReady`). Without a rendering notifier the cover goes after its timeout.
pub fn after_first_frame(window: &slint::Window) {
    use std::sync::atomic::AtomicBool;
    static DONE: AtomicBool = AtomicBool::new(false);
    let notifier = window.set_rendering_notifier(|state, _| {
        if matches!(state, slint::RenderingState::AfterRendering) && !DONE.swap(true, Ordering::AcqRel) {
            startup("first frame drawn");
            let _ = crate::store::with_jni(|env| {
                env.call_method(&activity()?, "appReady", "()V", &[])?;
                Ok(())
            });
        }
    });
    if let Err(e) = notifier {
        log::info!("start-up: no rendering notifier ({e:?})");
    }
}

/// The device name from the system settings ("Galaxy A51"), else the model ("SM-A515F").
pub fn device_name() -> Option<String> {
    crate::store::with_jni(|env| {
        let name = env.call_method(&activity()?, "deviceName", "()Ljava/lang/String;", &[])?.l()?;
        if name.is_null() {
            return Ok(None);
        }
        let name: String = env.get_string(&JString::from(name))?.into();
        Ok(Some(name))
    })
    .ok()
    .flatten()
}

// ---------------------------------------------------------------- Google sign-in

/// The answer to the running `drive_token` call (Java → Rust).
static AUTH: Mutex<Option<Result<String, String>>> = Mutex::new(None);
static AUTH_DONE: Condvar = Condvar::new();
/// One request at a time (a sync and the sign-in must not take each other's answer).
static AUTH_ONE: Mutex<()> = Mutex::new(());

/// A Google access token for the Drive (`MainActivity.authorizeDrive`). Blocks until Java
/// answers – call it on a background thread. `interactive` = signing in: the account picker
/// and the consent screen may show; otherwise a missing consent is the error `"consent"`.
pub fn drive_token(interactive: bool) -> Result<String, String> {
    let _one = AUTH_ONE.lock().map_err(|e| e.to_string())?;
    *AUTH.lock().map_err(|e| e.to_string())? = None;
    crate::store::with_jni(|env| {
        env.call_method(&activity()?, "authorizeDrive", "(Z)V", &[JValue::Bool(interactive as u8)])?;
        Ok(())
    })?;
    // the user may take a while in the sign-in screens
    let wait = Duration::from_secs(if interactive { 300 } else { 60 });
    let guard = AUTH.lock().map_err(|e| e.to_string())?;
    let (mut guard, _) = AUTH_DONE.wait_timeout_while(guard, wait, |r| r.is_none()).map_err(|e| e.to_string())?;
    guard.take().unwrap_or_else(|| Err("timeout".into()))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_cz_qrkasaeet_MainActivity_nativeAuthorized<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    token: JString<'l>,
    error: JString<'l>,
) {
    let text = |env: &mut JNIEnv<'l>, s: &JString<'l>| -> Option<String> {
        if s.is_null() {
            None
        } else {
            env.get_string(s).ok().map(Into::into)
        }
    };
    let result = match (text(&mut env, &token), text(&mut env, &error)) {
        (Some(token), _) if !token.is_empty() => Ok(token),
        (_, Some(error)) => Err(error),
        _ => Err("no access token".into()),
    };
    if let Err(e) = &result {
        log::warn!("Google sign-in: {e}");
    }
    if let Ok(mut answer) = AUTH.lock() {
        *answer = Some(result);
    }
    AUTH_DONE.notify_all();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_cz_qrkasaeet_MainActivity_nativeFileReceived<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    purpose: jint,
    data: JByteArray<'l>,
    name: JString<'l>,
) {
    let bytes = env.convert_byte_array(&data).unwrap_or_default();
    let name: String = env.get_string(&name).map(Into::into).unwrap_or_else(|_| "certificate.p12".into());
    push(Event::File(purpose, bytes, name));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_cz_qrkasaeet_MainActivity_nativeFileSaved<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    error: JString<'l>,
) {
    let error = if error.is_null() {
        None
    } else {
        Some(env.get_string(&error).map(Into::into).unwrap_or_else(|_| "?".into()))
    };
    push(Event::Saved(error));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_cz_qrkasaeet_MainActivity_nativeFileError<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    message: JString<'l>,
) {
    let message: String = env.get_string(&message).map(Into::into).unwrap_or_else(|_| "?".into());
    log::warn!("file error: {message}");
    push(Event::Error(message));
}
