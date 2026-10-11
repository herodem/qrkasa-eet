//! Android glue between the Java `MainActivity` (android/app/src/main/java/…) and the app.
//!
//! * Rust → Java: [`pick_file`] calls `MainActivity.pickFile()` (system file picker).
//! * Java → Rust: `nativeFileReceived` / `nativeFileError`, called when a file was picked
//!   or the app was opened with a file. They run on Java's UI thread, so the event is
//!   queued and handed to the Slint event loop; events that arrive before the UI exists
//!   (app started by "Open with") wait in the queue until [`drain`] runs at start.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Mutex;

use jni::objects::{JByteArray, JClass, JObject, JString};
use jni::JNIEnv;

use crate::controller;

enum Event {
    File(Vec<u8>, String),
    Error(String),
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
            Event::File(bytes, name) => c.ask_cert_password(bytes, name),
            Event::Error(msg) => c.toast(&msg),
        });
    }
}

/// Opens the system file picker; the result comes back through `nativeFileReceived`.
pub fn pick_file() -> Result<(), String> {
    crate::store::with_jni(|env| {
        // owned by the glue, not a local reference of ours
        let activity = unsafe { JObject::from_raw(ACTIVITY.load(Ordering::Acquire).cast()) };
        if activity.is_null() {
            return Err(jni::errors::Error::NullPtr("activity"));
        }
        env.call_method(&activity, "pickFile", "()V", &[])?;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_cz_qrkasaeet_MainActivity_nativeFileReceived<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    data: JByteArray<'l>,
    name: JString<'l>,
) {
    let bytes = env.convert_byte_array(&data).unwrap_or_default();
    let name: String = env.get_string(&name).map(Into::into).unwrap_or_else(|_| "certificate.p12".into());
    push(Event::File(bytes, name));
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
