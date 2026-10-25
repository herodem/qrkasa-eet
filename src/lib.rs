//! QR Kasa EET with a Slint UI.
//!
//! * `ui/*.slint` – the user interface (compiled to Rust by build.rs),
//! * [`controller`] – app logic: receipts, EET sending, bank checks (runs on the UI thread,
//!   slow work goes to background threads),
//! * [`store`] – settings, receipts, certificate and secrets on disk,
//! * [`i18n`] – Czech (default) and English texts,
//! * `qrkasa-core` – the shared core (EET, QR, Fio, payment matching).

slint::include_modules!();

#[cfg(target_os = "android")]
mod android;
mod backup;
mod calc;
mod controller;
mod db;
mod device;
mod i18n;
mod model;
mod qr;
mod store;
mod sync;
mod version;
mod vs;

use store::{Dirs, Store};

/// Desktop and iOS entry point.
pub fn run() {
    // Windows: OpenGL (Slint's default renderer) freezes the window for seconds when it is
    // maximised – use the software renderer. SLINT_BACKEND set by the user still wins.
    #[cfg(target_os = "windows")]
    if std::env::var_os("SLINT_BACKEND").is_none() {
        std::env::set_var("SLINT_BACKEND", "winit-software");
    }
    run_with(Dirs::for_platform());
}

fn run_with(dirs: Dirs) {
    let ui = AppWindow::new().expect("cannot create the main window");
    #[cfg(target_os = "android")]
    {
        android::startup("window created");
        android::after_first_frame(ui.window());
    }
    let store = Store::open(dirs);
    #[cfg(target_os = "android")]
    android::startup("data opened");
    let ctrl = controller::Ctrl::start(&ui, store);
    #[cfg(target_os = "android")]
    android::startup("controller started");
    // Android: a file that arrived before the UI existed (app started by "Open with")
    #[cfg(target_os = "android")]
    android::drain();
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
    repaint_when_restored(&ui);
    // The native window is created only after the event loop starts – poll briefly until it
    // exists and has its size, then center it once.
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
    let _center_timer = {
        let weak = ui.as_weak();
        let tries = std::cell::Cell::new(0u32);
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(15), move || {
            if tries.get() >= 40 {
                if tries.get() == 40 {
                    eprintln!("could not center the window (native window not available)");
                    tries.set(41);
                }
                return;
            }
            tries.set(tries.get() + 1);
            if weak.upgrade().is_some_and(|ui| center_on_screen(&ui)) {
                tries.set(u32::MAX);
            }
        });
        timer
    };
    ui.run().expect("UI event loop failed");
    drop(ctrl);
}

/// Desktop: the software renderer repaints only what changed, but a window coming back from
/// minimised (or uncovered) may have lost its picture – the user then sees the desktop or old
/// content until the mouse moves over parts of it. Repaint the whole window then: toggling
/// a full-window overlay (`Api.repaint`) marks everything dirty.
#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
fn repaint_when_restored(ui: &AppWindow) {
    use slint::winit_030::winit::event::WindowEvent;
    use slint::winit_030::{WinitWindowAccessor, EventResult};

    let weak = ui.as_weak();
    ui.window().on_winit_window_event(move |_, event| {
        let restored = match event {
            WindowEvent::Resized(size) => size.width > 0 && size.height > 0,
            WindowEvent::Focused(true) | WindowEvent::Occluded(false) => true,
            _ => false,
        };
        if restored {
            if let Some(ui) = weak.upgrade() {
                let api = ui.global::<Api>();
                api.set_repaint(!api.get_repaint());
                ui.window().request_redraw();
            }
        }
        EventResult::Propagate
    });
}

/// Desktop: put the window in the middle of the screen it opened on. `false` while the
/// native window does not exist yet.
#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
fn center_on_screen(ui: &AppWindow) -> bool {
    use slint::winit_030::winit::dpi::PhysicalPosition;
    use slint::winit_030::WinitWindowAccessor;

    ui.window()
        .with_winit_window(|w| {
            let window = w.outer_size();
            if window.width == 0 || window.height == 0 {
                return false;
            }
            let Some(monitor) = w.current_monitor().or_else(|| w.primary_monitor()) else { return true };
            let (screen, origin) = (monitor.size(), monitor.position());
            let x = origin.x + (screen.width as i32 - window.width as i32).max(0) / 2;
            let y = origin.y + (screen.height as i32 - window.height as i32).max(0) / 2;
            w.set_outer_position(PhysicalPosition::new(x, y));
            eprintln!(
                "window centered at {x},{y} (screen {}x{}, window {}x{})",
                screen.width, screen.height, window.width, window.height
            );
            true
        })
        .unwrap_or(false)
}

/// Android entry point, called by the activity glue when the app starts.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    // `adb logcat -s qrkasa-eet` shows these; a panic would otherwise vanish without a trace
    android::startup("android_main");
    android_logger::init_once(
        android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("qrkasa-eet"),
    );
    std::panic::set_hook(Box::new(|info| {
        log::error!("PANIC: {info}\n{}", std::backtrace::Backtrace::force_capture());
    }));
    log::info!("starting, data dir {:?}", app.internal_data_path());

    let dirs = Dirs {
        // private app storage, e.g. /data/data/cz.qrkasaeet.app/files
        data: app.internal_data_path().unwrap_or_else(|| std::path::PathBuf::from(".")),
        // reachable over USB: Android/data/cz.qrkasaeet.app/files – the certificate goes here
        import: app.external_data_path(),
    };
    android::check_marker(&dirs.data);
    android::set_activity(app.activity_as_ptr());
    slint::android::init(app).expect("cannot initialise the Android backend");
    android::startup("backend ready");
    run_with(dirs);
}
