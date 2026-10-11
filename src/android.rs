//! Android glue between the Java `MainActivity` (android/app/src/main/java/…) and the app.
//!
//! * Rust → Java: [`pick_file`] (system file picker), [`save_file`] (the user chooses where),
//!   [`device_name`].
//! * Java → Rust: `nativeFileReceived` / `nativeFileError` / `nativeFileSaved`, called when a
//!   file was picked, the app was opened with a file, or a file was saved. They run on Java's UI thread, so the event is
//!   queued and handed to the Slint event loop; events that arrive before the UI exists
//!   (app started by "Open with") wait in the queue until [`drain`] runs at start.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Mutex;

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
