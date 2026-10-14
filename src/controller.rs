//! App logic behind the Slint UI (the counterpart of `app_state.dart` in the Flutter app).
//!
//! All state lives on the UI thread in [`Ctrl`]. Slow work – decoding the certificate,
//! signing and sending to EET, calling the bank – runs on a background thread via
//! [`background`]; its result comes back to the UI thread through
//! `slint::invoke_from_event_loop` and is applied there. The UI is refreshed from the
//! state after every change (`refresh_*`), Slint then redraws only what changed.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use chrono_tz::Europe::Prague;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel, Weak};

use qk::bank::{normalize_vs, BankConfig, BankProvider, Transaction};
use qk::eet::{self, Environment, RegisterConfig, Response, Sale, SendOptions};
use qk::matching::{self, MatchOptions, MatchReport, PendingPayment, Unmatched, UnmatchedReason};
use qk::p12::Certificate;
use qk::spayd::{CzechAccount, PaymentRequest};
use qk::Amount;
use qrkasa_core as qk;

use crate::calc::Calc;
use crate::i18n::{self, LANGUAGES};
use crate::model::{EetState, Method, PaymentState, Receipt, Settings};
use crate::store::{Store, SECRET_CERT_PASSWORD, SECRET_FIO_TOKEN, SECRET_GOOGLE_TOKEN};
use crate::sync::{self, gdrive::GoogleDrive, SyncError};
use crate::vs::{Template, TemplateError};
use crate::{qr, Api, AppWindow, DetailRow, IncomingRow, Page, ReceiptRow, SyncDeviceRow, Tr};

/// The payment screen checks the bank automatically once this long after showing the QR.
const AUTO_CHECK_AFTER: Duration = Duration::from_secs(20);
const EET_TIMEOUT: Duration = Duration::from_secs(10);
/// "Unmatched payments" screen: how far back to look for payments that belong to no receipt.
const INCOMING_DAYS: i64 = 89; // Fio: older than 90 days needs unlocking in internet banking
/// A variable symbol is not given out again while a payment for it may still arrive.
const VS_TAKEN_DAYS: i64 = 90;
/// Synchronisation: how often the timer looks, and the longest pause without a run.
const SYNC_TICK: Duration = Duration::from_secs(60);
const SYNC_EVERY: Duration = Duration::from_secs(5 * 60);

thread_local! {
    static CTRL: RefCell<Option<Rc<Ctrl>>> = const { RefCell::new(None) };
}

/// Runs `f` with the controller (UI thread only).
pub(crate) fn with_ctrl(f: impl FnOnce(&Rc<Ctrl>)) {
    let ctrl = CTRL.with(|c| c.borrow().clone());
    if let Some(c) = ctrl {
        f(&c);
    }
}

/// Runs `job` on a background thread, then `done` with its result on the UI thread.
fn background<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&Rc<Ctrl>, T) + Send + 'static,
) {
    std::thread::spawn(move || {
        let result = job();
        let _ = slint::invoke_from_event_loop(move || with_ctrl(|c| done(c, result)));
    });
}

/// Replaces the model's rows only when something changed. Resetting a model rebuilds its
/// list on screen and jumps back to the top, which must not happen on every refresh.
fn update_model<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    let same = model.row_count() == rows.len() && model.iter().zip(rows.iter()).all(|(a, b)| &a == b);
    if !same {
        model.set_vec(rows);
    }
}

/// Remembers who paid a receipt (name and account from the bank statement).
fn set_payer(r: &mut Receipt, tx: &Transaction) {
    if r.payer_name.is_none() {
        r.payer_name = tx.counterparty_name.clone().filter(|n| !n.trim().is_empty());
    }
    if r.payer_account.is_none() {
        r.payer_account = tx.counterparty_account.clone().filter(|a| !a.trim().is_empty());
    }
}

fn prague_date(t: DateTime<Utc>) -> NaiveDate {
    t.with_timezone(&Prague).date_naive()
}

/// `prefix-number/bank` or IBAN → validated IBAN.
fn account_to_iban(account: &str) -> qk::Result<String> {
    let a = account.trim();
    if a.contains('/') {
        return Ok(CzechAccount::parse(a)?.iban());
    }
    let iban: String = a.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_uppercase();
    if qk::spayd::iban_valid(&iban) {
        Ok(iban)
    } else {
        Err(qk::Error::InvalidValue { field: "account", reason: format!("`{a}` is not a valid IBAN") })
    }
}

/// What to do once an EET send has finished.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EetAfter {
    /// Show the result as a toast (cash payment).
    Toast,
    /// Nothing visible (background resends).
    Quiet,
    /// Close the payment screen with the "payment received" dialog.
    PaymentDone,
    /// Show the result in the open receipt detail.
    Detail,
}

/// Who asked for a bank check.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckFor {
    /// Home screen: all waiting receipts.
    All,
    /// Payment screen; `auto` = periodic check (no "not found" message).
    Payment { auto: bool },
    /// Receipt detail.
    Detail,
    /// "Unmatched payments" screen: also collect payments that belong to no receipt.
    Incoming,
}

struct BankConn {
    provider: Arc<Mutex<Box<dyn BankProvider>>>,
    /// The bank's rate limit (Fio: one request per 30 s). Tracked here as well, so the UI
    /// never has to lock the provider while a request is running.
    interval: Duration,
    last: Option<Instant>,
    running: bool,
}

impl BankConn {
    fn wait_secs(&self) -> u64 {
        match self.last {
            Some(t) => self.interval.saturating_sub(t.elapsed()).as_secs_f64().ceil() as u64,
            None => 0,
        }
    }
}

struct PayScreen {
    no: String,
    shown_at: Instant,
    checking: bool,
    finishing: bool,
    /// Payment finished or cancelled – no more automatic checks.
    done: bool,
    status: Option<String>,
    qr_error: Option<String>,
}

struct DetailScreen {
    no: String,
    busy: bool,
    message: Option<String>,
}

#[derive(Default)]
struct State {
    settings: Settings,
    receipts: Vec<Receipt>,
    cert: Option<Arc<Certificate>>,
    bank: Option<BankConn>,
    /// What is typed on the keypad (whole crowns, `+ − ×`).
    calc: Calc,
    /// Running settings jobs (certificate import, EET verification).
    jobs: u32,
    pay: Option<PayScreen>,
    detail: Option<DetailScreen>,
    /// Certificate file picked, waiting for its password.
    pending_p12: Option<(Vec<u8>, String)>,
    /// Closing the result dialog returns to the home screen.
    result_goes_home: bool,
    /// "Cash" pressed – waiting for the user to confirm the amount.
    cash_confirm: bool,
    /// "Unmatched payments" screen: incoming payments without a receipt.
    incoming: Vec<Unmatched>,
    incoming_open: bool,
    incoming_loading: bool,
    /// Loading / error message; `None` once loaded.
    incoming_status: Option<String>,
    incoming_loaded: bool,
    /// Also list the hidden payments (to bring one back).
    show_hidden: bool,
    /// Bank transaction IDs the user chose to hide (not sales, e.g. transfers from home).
    ignored: HashSet<String>,
    /// Receipts of the other devices (synchronised, read-only).
    foreign: Vec<Receipt>,
    sync_devices: Vec<sync::Device>,
    sync_running: bool,
    /// Error or progress text; `None` = show the normal state.
    sync_status: Option<String>,
    sync_account: Option<String>,
    last_sync: Option<(Instant, DateTime<Utc>)>,
    /// Own receipts changed since the last run.
    sync_dirty: bool,
    /// The "add Z to the variable symbol" warning was shown after a synchronisation.
    vs_warned: bool,
    /// Just signed in: the next run connects a disconnected own register again.
    sync_claim: bool,
    /// A question waiting for Yes / No (`ask_answered`).
    ask: Option<Ask>,
    /// The list of synchronised registers is current (a run succeeded since start / sign-in):
    /// only then can a new register name be checked against the others.
    devices_known: bool,
    /// The "another register has the same name" warning was shown.
    clash_warned: bool,
    /// Developer mode (debug builds with a PIN only): deleting receipts and all data.
    dev_mode: bool,
    /// The password dialog asks for the developer PIN.
    dev_pin_asked: bool,
    /// Taps on the title (phones: 7 quick taps open the developer PIN).
    title_taps: Vec<Instant>,
    /// Something was deleted: upload the database even without changed receipts.
    force_upload: bool,
}

/// The developer PIN, given when building a debug version (`QRKASA_DEV_PIN=… cargo run`).
/// Release builds never have it, so they have no developer mode at all.
fn dev_pin() -> Option<&'static str> {
    if cfg!(debug_assertions) {
        option_env!("QRKASA_DEV_PIN").filter(|p| !p.is_empty())
    } else {
        None
    }
}

/// Actions that need a confirmation.
#[derive(Clone)]
enum Ask {
    /// Disconnect another device's register (file ID, register name).
    Disconnect(String, String),
    /// Continue on this device as the disconnected register of this name.
    Switch(String),
    /// Leaving the settings with changes in the form: save them?
    UnsavedSettings,
    /// Developer mode: delete this own receipt.
    DeleteReceipt(String),
    /// Developer mode: delete all receipts and sign out of the synchronisation.
    DeleteAllData,
}


impl State {
    fn lang(&self) -> String {
        self.settings.language.clone()
    }

    /// An own receipt or one of another device.
    fn receipt(&self, no: &str) -> Option<&Receipt> {
        self.receipts.iter().find(|r| r.no == no).or_else(|| self.foreign.iter().find(|r| r.no == no))
    }

    fn is_own(&self, no: &str) -> bool {
        self.receipts.iter().any(|r| r.no == no)
    }

    fn receipt_mut(&mut self, no: &str) -> Option<&mut Receipt> {
        self.receipts.iter_mut().find(|r| r.no == no)
    }

    fn amount(&self) -> i64 {
        self.calc.crowns().unwrap_or(0) * 100
    }

    /// Next receipt number, unique for ever: `YYYYMMDD-device-sequence` (`20261012-000-0003`).
    fn next_receipt_no(&self) -> String {
        let prefix = format!("{}-{:03}-", prague_date(Utc::now()).format("%Y%m%d"), self.settings.device_no);
        let seq = self
            .receipts
            .iter()
            .filter_map(|r| r.no.strip_prefix(prefix.as_str()).and_then(|n| n.parse::<u32>().ok()))
            .max()
            .unwrap_or(0)
            + 1;
        format!("{prefix}{seq:04}")
    }

    /// Choices of the register filter: "" all, "self" this register, then the other
    /// synchronised registers. Empty with a single device (no filter shown).
    fn filter_keys(&self) -> Vec<String> {
        let others: Vec<String> =
            self.sync_devices.iter().filter(|d| !d.own && !d.name.is_empty()).map(|d| d.name.clone()).collect();
        if others.is_empty() {
            return Vec::new();
        }
        let mut keys = vec![String::new(), "self".to_string()];
        keys.extend(others);
        keys
    }

    /// How many devices share the receipts (synchronised devices, this one included).
    fn device_count(&self) -> u32 {
        if self.settings.sync.is_empty() {
            1
        } else {
            (self.sync_devices.len() as u32).max(1)
        }
    }

    /// The device number used in the variable symbol: its own one when the template has room
    /// for it, otherwise 0 – a series shared with the other devices (they avoid each other's
    /// symbols after every synchronisation, but may clash in between).
    fn vs_device(&self, t: &Template) -> u32 {
        if self.settings.device_no < t.max_devices() {
            self.settings.device_no
        } else {
            0
        }
    }

    /// Warning when the devices cannot have their own series of variable symbols.
    fn vs_warning(&self, t: &Template) -> Option<String> {
        let devices = self.device_count();
        let fits = devices <= t.max_devices() && self.settings.device_no < t.max_devices();
        (!fits).then(|| i18n::tf(&self.lang(), "vs.devices", &[("n", &devices.max(2).to_string())]))
    }

    /// A variable symbol for a new QR payment from the template in the settings: the first
    /// one that no receipt of the last 90 days (or one still waiting for its money) uses.
    /// Symbols are compared as the bank sees them (without leading zeros).
    fn next_vs(&self) -> Result<String, String> {
        let lang = self.lang();
        let template = &self.settings.vs_template;
        let t = Template::parse(template)
            .map_err(|e| i18n::tf(&lang, "home.vs_invalid", &[("error", &template_error(&lang, &e))]))?;
        let since = Utc::now() - chrono::Duration::days(VS_TAKEN_DAYS);
        let taken: HashSet<String> = self
            .receipts
            .iter()
            .chain(&self.foreign)
            .filter(|r| r.created_at >= since || r.awaits_bank())
            .filter_map(|r| normalize_vs(r.vs()))
            .collect();
        let today = prague_date(Utc::now());
        for seq in 1..=t.max_seq() {
            let Some(vs) = t.render(today, self.vs_device(&t), seq) else { break };
            if normalize_vs(&vs).is_some_and(|n| !taken.contains(&n)) {
                return Ok(vs);
            }
        }
        Err(i18n::tf(&lang, "home.vs_full", &[("template", template)]))
    }

    fn busy(&self) -> bool {
        self.jobs > 0 || self.bank.as_ref().is_some_and(|b| b.running)
    }
}

/// Why a variable-symbol template is wrong, for the user.
fn template_error(lang: &str, e: &TemplateError) -> String {
    match e {
        TemplateError::TooLong(n) => i18n::tf(lang, "vs.too_long", &[("n", &n.to_string())]),
        TemplateError::NoSequence => i18n::t(lang, "vs.no_sequence"),
        TemplateError::Invalid(run) => i18n::tf(lang, "vs.invalid", &[("run", run)]),
    }
}

/// Localised error text: the translated message plus the technical detail.
fn error_text(lang: &str, e: &qk::Error) -> String {
    let key = format!("error.{}", e.code());
    let text = i18n::t(lang, &key);
    if text == key {
        e.to_string()
    } else {
        format!("{text}\n({e})")
    }
}

pub struct Ctrl {
    ui: Weak<AppWindow>,
    store: Store,
    s: RefCell<State>,
    today: Rc<VecModel<ReceiptRow>>,
    detail_rows: Rc<VecModel<DetailRow>>,
    incoming_rows: Rc<VecModel<IncomingRow>>,
    ticker: Timer,
    toast_timer: Timer,
    sync_timer: Timer,
    sync_rows: Rc<VecModel<SyncDeviceRow>>,
    filter_labels: Rc<VecModel<SharedString>>,
}

impl Ctrl {
    pub fn start(ui: &AppWindow, store: Store) -> Rc<Ctrl> {
        let mut settings = store.load_settings();
        if settings.register_id.trim().is_empty() {
            // first start on this device: a register ID of its own
            settings.register_id = crate::device::new_register_id();
            store.save_settings(&settings);
        }
        // restored from the system backup (new installation, maybe a new phone while the old
        // one still runs): the receipts are back, but this is a new device for the
        // synchronisation – two devices must never write the same file in the Drive
        #[cfg(target_os = "android")]
        {
            if settings.backup_marker && !crate::android::marker_existed() {
                log::info!("data restored from the system backup: new device for the synchronisation");
                settings.install_id.clear();
                settings.instance_id.clear();
                settings.device_no = 0;
                settings.sync.clear();
                settings.sync_joined.clear();
            }
            if !settings.backup_marker {
                settings.backup_marker = true;
                store.save_settings(&settings);
            }
        }
        if settings.install_id.is_empty() {
            settings.install_id = crate::device::new_install_id();
            store.save_settings(&settings);
        }
        if settings.instance_id.is_empty() {
            settings.instance_id = crate::device::new_install_id();
            store.save_settings(&settings);
        }
        let receipts = store.load_receipts();
        let foreign: Vec<Receipt> = store.foreign_receipts().into_iter().flat_map(|(_, list)| list).collect();
        let ignored = store.load_ignored();

        let tr = ui.global::<Tr>();
        tr.on_lookup(|lang, key| SharedString::from(i18n::t(&lang, &key)));
        tr.set_lang(settings.language.as_str().into());

        let ctrl = Rc::new(Ctrl {
            ui: ui.as_weak(),
            store,
            s: RefCell::new(State { settings, receipts, ignored, foreign, ..State::default() }),
            today: Rc::new(VecModel::default()),
            detail_rows: Rc::new(VecModel::default()),
            incoming_rows: Rc::new(VecModel::default()),
            ticker: Timer::default(),
            toast_timer: Timer::default(),
            sync_timer: Timer::default(),
            sync_rows: Rc::new(VecModel::default()),
            filter_labels: Rc::new(VecModel::default()),
        });
        CTRL.with(|c| *c.borrow_mut() = Some(ctrl.clone()));

        let api = ui.global::<Api>();
        api.set_today(ModelRc::from(ctrl.today.clone()));
        api.set_detail_rows(ModelRc::from(ctrl.detail_rows.clone()));
        api.set_incoming(ModelRc::from(ctrl.incoming_rows.clone()));
        api.set_sync_devices(ModelRc::from(ctrl.sync_rows.clone()));
        api.set_register_filters(ModelRc::from(ctrl.filter_labels.clone()));
        api.set_sync_available(cfg!(any(target_os = "windows", target_os = "linux", target_os = "macos", target_os = "android")));
        api.set_touch(cfg!(any(target_os = "android", target_os = "ios")));
        let names: Vec<SharedString> = LANGUAGES.iter().map(|(_, n)| SharedString::from(*n)).collect();
        api.set_languages(ModelRc::new(VecModel::from(names)));
        ctrl.bind(&api);

        if let Some(token) = ctrl.store.secret(SECRET_FIO_TOKEN) {
            ctrl.connect_fio(token);
        }
        // decoding the legacy .p12 takes a moment – do it off the UI thread
        if let (Some(bytes), Some(password)) = (ctrl.store.load_cert(), ctrl.store.secret(SECRET_CERT_PASSWORD)) {
            background(
                move || Certificate::from_p12(&bytes, &password),
                |c, result| {
                    match result {
                        Ok(cert) => c.s.borrow_mut().cert = Some(Arc::new(cert)),
                        Err(e) => eprintln!("cannot load the stored certificate: {e}"),
                    }
                    c.refresh_all();
                },
            );
        }
        ctrl.sync_timer.start(TimerMode::Repeated, SYNC_TICK, || with_ctrl(|c| c.sync_tick()));
        ctrl.sync_start(false);
        ctrl.refresh_all();
        ctrl
    }

    fn ui(&self) -> Option<AppWindow> {
        self.ui.upgrade()
    }

    /// Connects every UI callback to a controller method.
    fn bind(self: &Rc<Self>, api: &Api) {
        let c = self.clone();
        api.on_key(move |k| c.key(&k));
        let c = self.clone();
        api.on_register_filter(move |i| c.register_filter(i));
        let c = self.clone();
        api.on_pay_qr(move || c.pay_qr());
        let c = self.clone();
        api.on_pay_cash(move || c.pay_cash());
        let c = self.clone();
        api.on_cash_confirmed(move || c.cash_confirmed());
        let c = self.clone();
        api.on_cash_cancelled(move || c.cash_cancelled());
        let c = self.clone();
        api.on_detail_refund(move || c.detail_refund());
        let c = self.clone();
        api.on_vs_template_edited(move |text| c.vs_template_edited(&text));
        let c = self.clone();
        api.on_sync_sign_in(move || c.sync_sign_in());
        let c = self.clone();
        api.on_sync_now(move || c.sync_start(true));
        let c = self.clone();
        api.on_sync_sign_out(move || c.sync_sign_out());
        let c = self.clone();
        api.on_sync_remove(move |id| c.sync_disconnect(&id));
        let c = self.clone();
        api.on_ask_yes(move || c.ask_answered(true));
        let c = self.clone();
        api.on_ask_no(move || c.ask_answered(false));
        let c = self.clone();
        api.on_dev_shortcut(move || c.dev_shortcut());
        let c = self.clone();
        api.on_title_tapped(move || c.title_tapped());
        let c = self.clone();
        api.on_dev_exit(move || c.dev_exit());
        let c = self.clone();
        api.on_detail_delete(move || c.detail_delete());
        let c = self.clone();
        api.on_dev_delete_all(move || c.ask(Ask::DeleteAllData));
        let c = self.clone();
        api.on_backup_export(move || c.backup_export());
        let c = self.clone();
        api.on_backup_import(move || c.backup_import());
        let c = self.clone();
        api.on_check_all(move || c.check_payments(None, CheckFor::All));
        let c = self.clone();
        api.on_open_receipt(move |no| c.open_receipt(no.to_string()));
        let c = self.clone();
        api.on_open_settings(move || c.open_settings());

        let c = self.clone();
        api.on_open_incoming(move || c.open_incoming());
        let c = self.clone();
        api.on_close_incoming(move || c.close_incoming());
        let c = self.clone();
        api.on_incoming_load(move || c.check_payments(None, CheckFor::Incoming));
        let c = self.clone();
        api.on_incoming_register(move |id| c.incoming_register(&id));
        let c = self.clone();
        api.on_incoming_ignore(move |id| c.incoming_ignore(&id));
        let c = self.clone();
        api.on_incoming_unhide(move |id| c.incoming_unhide(&id));
        let c = self.clone();
        api.on_incoming_show_hidden_changed(move |on| c.incoming_show_hidden(on));

        let c = self.clone();
        api.on_pay_check(move || c.pay_check(false));
        let c = self.clone();
        api.on_pay_manual(move || c.pay_manual());
        let c = self.clone();
        api.on_pay_cancel(move || c.pay_cancel());

        let c = self.clone();
        api.on_detail_check(move || c.detail_check());
        let c = self.clone();
        api.on_detail_resend(move || c.detail_resend());
        let c = self.clone();
        api.on_detail_close(move || c.detail_close());

        let c = self.clone();
        api.on_result_closed(move || c.result_closed());
        let c = self.clone();
        api.on_password_entered(move |pw| c.password_entered(pw.to_string()));
        let c = self.clone();
        api.on_password_cancelled(move || c.password_cancelled());

        let c = self.clone();
        api.on_close_settings(move || c.close_settings());
        let c = self.clone();
        api.on_save_settings(move || {
            // saved → back to the home screen; a wrong value keeps the settings open
            if c.save_settings(true) {
                c.leave_settings();
            }
        });
        let c = self.clone();
        api.on_language_changed(move |i| c.language_changed(i));
        let c = self.clone();
        api.on_eet_toggled(move |v| c.eet_toggled(v));
        let c = self.clone();
        api.on_production_changed(move |v| c.production_changed(v));
        let c = self.clone();
        api.on_import_cert(move || c.import_cert());
        let c = self.clone();
        api.on_remove_cert(move || c.remove_cert());
        let c = self.clone();
        api.on_verify_eet(move || c.verify_eet());
        let c = self.clone();
        api.on_remove_token(move || c.remove_token());
    }

    // ================================================================ helpers

    fn lang(&self) -> String {
        self.s.borrow().lang()
    }

    fn t(&self, key: &str) -> String {
        i18n::t(&self.lang(), key)
    }

    fn tf(&self, key: &str, args: &[(&str, &str)]) -> String {
        i18n::tf(&self.lang(), key, args)
    }

    fn save_receipts(&self) {
        self.store.save_receipts(&self.s.borrow().receipts);
        self.s.borrow_mut().sync_dirty = true;
    }

    fn save_settings_file(&self) {
        self.store.save_settings(&self.s.borrow().settings);
    }

    pub fn toast(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let Some(ui) = self.ui() else { return };
        ui.global::<Api>().set_toast(text.into());
        self.toast_timer.start(TimerMode::SingleShot, Duration::from_millis(3500), || {
            with_ctrl(|c| {
                if let Some(ui) = c.ui() {
                    ui.global::<Api>().set_toast(SharedString::new());
                }
            })
        });
    }

    fn show_result(&self, ok: bool, title: &str, text: &str, goes_home: bool) {
        self.s.borrow_mut().result_goes_home = goes_home;
        let Some(ui) = self.ui() else { return };
        let api = ui.global::<Api>();
        api.set_result_ok(ok);
        api.set_result_title(title.into());
        api.set_result_text(text.into());
        api.set_result_visible(true);
    }

    fn result_closed(&self) {
        let goes_home = std::mem::take(&mut self.s.borrow_mut().result_goes_home);
        if let Some(ui) = self.ui() {
            ui.global::<Api>().set_result_visible(false);
        }
        if goes_home {
            self.close_payment();
        }
    }

    // ================================================================ home

    fn key(&self, k: &str) {
        {
            let mut s = self.s.borrow_mut();
            match k {
                "BS" => s.calc.backspace(),
                "C" => s.calc.clear(),
                k => s.calc.key(k),
            }
        }
        self.refresh_home();
    }

    /// A register chosen above the receipt list (index into `filter_keys`); remembered on
    /// this device.
    fn register_filter(&self, index: i32) {
        {
            let mut s = self.s.borrow_mut();
            let Some(key) = s.filter_keys().get(index as usize).cloned() else { return };
            s.settings.register_filter = key;
        }
        self.save_settings_file();
        self.refresh_home();
    }

    /// New receipt numbered `YYMMDD` + daily sequence (also the QR variable symbol).
    /// `time` is when the sale happened; `bank_tx` marks a payment already seen in the bank.
    fn create_receipt(
        &self,
        amount: i64,
        method: Method,
        time: DateTime<Utc>,
        bank_tx: Option<String>,
        vs: Option<String>,
    ) -> String {
        let no = {
            let mut s = self.s.borrow_mut();
            // numbered by the day it is issued
            let no = s.next_receipt_no();
            let paid = method == Method::Cash || bank_tx.is_some();
            let bank_tx_registered = bank_tx.as_ref().map(|_| Utc::now());
            let eet = if s.settings.eet_enabled { EetState::Pending } else { EetState::Off };
            if bank_tx.is_none() {
                s.calc.clear();
            }
            let register_id = s.settings.register_id.clone();
            s.receipts.push(Receipt {
                no: no.clone(),
                vs,
                amount,
                method,
                created_at: time,
                payment: if paid { PaymentState::Paid } else { PaymentState::Pending },
                received: if paid { amount } else { 0 },
                tip: 0,
                transaction_ids: bank_tx.into_iter().collect(),
                eet,
                pok: None,
                eet_test: false,
                eet_error: None,
                eet_attempted: false,
                registered_at: bank_tx_registered,
                payer_name: None,
                payer_account: None,
                refund_of: None,
                refunded_by: None,
                register_id: Some(register_id),
            });
            no
        };
        self.save_receipts();
        no
    }

    fn pay_qr(&self) {
        let (amount, has_account) = {
            let s = self.s.borrow();
            (s.amount(), !s.settings.account.trim().is_empty())
        };
        if amount <= 0 {
            return self.toast(&self.t("home.enter_amount"));
        }
        if !has_account {
            return self.toast(&self.t("home.setup_account"));
        }
        let next = self.s.borrow().next_vs();
        let vs = match next {
            Ok(vs) => vs,
            Err(msg) => return self.toast(&msg),
        };
        let no = self.create_receipt(amount, Method::Qr, Utc::now(), None, Some(vs));
        self.open_payment(no);
    }

    /// "Cash" pressed: asks to confirm the amount first (`cash_confirmed`).
    /// A negative amount is a payout to the customer (e.g. a returned deposit).
    fn pay_cash(&self) {
        let amount = self.s.borrow().amount();
        if amount == 0 {
            return self.toast(&self.t("home.enter_amount"));
        }
        self.s.borrow_mut().cash_confirm = true;
        self.refresh_home();
    }

    fn cash_confirmed(&self) {
        let amount = {
            let mut s = self.s.borrow_mut();
            s.cash_confirm = false;
            s.amount()
        };
        if amount == 0 {
            return self.refresh_home();
        }
        let no = self.create_receipt(amount, Method::Cash, Utc::now(), None, None);
        self.refresh_all();
        self.send_eet(&no, EetAfter::Toast);
    }

    fn cash_cancelled(&self) {
        self.s.borrow_mut().cash_confirm = false;
        self.refresh_home();
    }

    // ================================================================ payment screen

    fn open_payment(&self, no: String) {
        let (spayd, lang) = {
            let s = self.s.borrow();
            let r = s.receipt(&no).expect("receipt was just created");
            let recipient = s.settings.recipient.trim();
            let req = account_to_iban(&s.settings.account).map(|iban| PaymentRequest {
                iban,
                amount: Amount(r.amount),
                variable_symbol: r.vs().to_string(),
                message: None,
                recipient: (!recipient.is_empty()).then(|| recipient.to_string()),
                instant: true,
            });
            (req.and_then(|r| r.to_spayd()), s.lang())
        };
        let (image, qr_error) = match spayd {
            Ok(text) => match qr::render(&text) {
                Some(img) => (img, None),
                None => (Image::default(), Some(i18n::t(&lang, "error.unknown"))),
            },
            Err(e) => (Image::default(), Some(error_text(&lang, &e))),
        };
        self.s.borrow_mut().pay = Some(PayScreen {
            no,
            shown_at: Instant::now(),
            checking: false,
            finishing: false,
            done: false,
            status: None,
            qr_error,
        });
        if let Some(ui) = self.ui() {
            let api = ui.global::<Api>();
            api.set_qr(image);
            api.set_page(Page::Payment);
        }
        self.ticker.start(TimerMode::Repeated, Duration::from_secs(1), || with_ctrl(|c| c.tick()));
        self.refresh_all();
    }

    fn close_payment(&self) {
        self.ticker.stop();
        self.s.borrow_mut().pay = None;
        if let Some(ui) = self.ui() {
            let api = ui.global::<Api>();
            api.set_page(Page::Home);
            api.set_qr(Image::default());
        }
        self.refresh_all();
    }

    /// Every second while the payment screen is open: countdown + automatic bank check.
    fn tick(&self) {
        if self.s.borrow().incoming_open {
            return self.refresh_incoming(); // countdown of the bank's rate limit
        }
        let auto_check = {
            let s = self.s.borrow();
            let Some(p) = &s.pay else { return };
            if p.done || p.finishing {
                return;
            }
            match &s.bank {
                Some(b) => !p.checking && !b.running && b.wait_secs() == 0 && p.shown_at.elapsed() > AUTO_CHECK_AFTER,
                None => false,
            }
        };
        if auto_check {
            self.pay_check(true);
        } else {
            self.refresh_payment();
        }
    }

    fn pay_check(&self, auto: bool) {
        let no = {
            let mut s = self.s.borrow_mut();
            let lang = s.lang();
            let Some(p) = s.pay.as_mut() else { return };
            if p.checking || p.done {
                return;
            }
            p.checking = true;
            if !auto {
                p.status = Some(i18n::t(&lang, "pay.checking"));
            }
            p.no.clone()
        };
        self.check_payments(Some(no), CheckFor::Payment { auto });
    }

    /// "Paid" pressed and confirmed in the UI.
    fn pay_manual(&self) {
        let no = {
            let mut s = self.s.borrow_mut();
            let Some(no) = s.pay.as_ref().filter(|p| !p.done).map(|p| p.no.clone()) else { return };
            if let Some(r) = s.receipt_mut(&no) {
                // `received` stays bank-confirmed only; a later bank check upgrades this to Paid
                r.payment = PaymentState::Manual;
            }
            no
        };
        self.save_receipts();
        self.finish_payment(&no);
    }

    /// "Cancel" pressed and confirmed in the UI.
    fn pay_cancel(&self) {
        {
            let mut s = self.s.borrow_mut();
            let Some(no) = s.pay.as_ref().map(|p| p.no.clone()) else { return };
            if let Some(r) = s.receipt_mut(&no) {
                if !r.is_paid() {
                    r.payment = PaymentState::Cancelled;
                    r.eet = EetState::NotNeeded;
                }
            }
        }
        self.save_receipts();
        self.close_payment();
    }

    /// Payment done: report to EET, then show the result (see `eet_finished`).
    fn finish_payment(&self, no: &str) {
        {
            let mut s = self.s.borrow_mut();
            if let Some(p) = s.pay.as_mut() {
                p.done = true;
                p.finishing = true;
            }
        }
        self.ticker.stop();
        self.refresh_payment();
        self.send_eet(no, EetAfter::PaymentDone);
    }

    // ================================================================ bank

    fn connect_fio(&self, token: String) {
        let provider = BankConfig::Fio { token }.connect();
        let interval = provider.min_request_interval();
        self.s.borrow_mut().bank =
            Some(BankConn { provider: Arc::new(Mutex::new(provider)), interval, last: None, running: false });
    }

    /// Downloads recent bank movements and matches them to receipts waiting for money.
    /// `only` limits the check to one receipt.
    fn check_payments(&self, only: Option<String>, ctx: CheckFor) {
        enum Next {
            Nothing,
            Busy,
            NoCandidates,
            Request {
                provider: Arc<Mutex<Box<dyn BankProvider>>>,
                pending: Vec<PendingPayment>,
                used: HashSet<String>,
                from: NaiveDate,
                to: NaiveDate,
            },
        }
        let next = {
            let mut s = self.s.borrow_mut();
            let candidates: Vec<&Receipt> =
                s.receipts.iter().filter(|r| r.awaits_bank() && only.as_ref().is_none_or(|no| &r.no == no)).collect();
            let pending: Vec<PendingPayment> = candidates
                .iter()
                .map(|r| PendingPayment {
                    receipt_no: r.no.clone(),
                    variable_symbol: r.vs().to_string(),
                    amount: Amount(r.amount),
                    issued: prague_date(r.created_at),
                })
                .collect();
            let used: HashSet<String> = s.receipts.iter().flat_map(|r| r.transaction_ids.iter().cloned()).collect();
            let today = prague_date(Utc::now());
            let incoming = ctx == CheckFor::Incoming;
            let mut from = pending.iter().map(|p| p.issued).min().unwrap_or(today) - chrono::Duration::days(1);
            if incoming {
                from = from.min(today - chrono::Duration::days(INCOMING_DAYS));
            }
            match s.bank.as_mut() {
                None => Next::Nothing,
                Some(b) if b.running => Next::Busy,
                Some(_) if pending.is_empty() && !incoming => Next::NoCandidates,
                Some(b) => {
                    b.running = true;
                    b.last = Some(Instant::now());
                    Next::Request { provider: b.provider.clone(), pending, used, from, to: today }
                }
            }
        };
        match next {
            Next::Nothing => self.checked(Ok((MatchReport::default(), Vec::new())), ctx),
            Next::Busy => {
                // another check is running; its result updates the receipts anyway
                if let CheckFor::Payment { .. } = ctx {
                    if let Some(p) = self.s.borrow_mut().pay.as_mut() {
                        p.checking = false;
                    }
                }
                if ctx == CheckFor::Detail {
                    if let Some(d) = self.s.borrow_mut().detail.as_mut() {
                        d.busy = false;
                    }
                }
                self.refresh_all();
            }
            Next::NoCandidates => self.checked(Ok((MatchReport::default(), Vec::new())), ctx),
            Next::Request { provider, pending, used, from, to } => {
                if ctx == CheckFor::Incoming {
                    let mut s = self.s.borrow_mut();
                    s.incoming_loading = true;
                    s.incoming_status = Some(i18n::t(&s.lang(), "incoming.loading"));
                }
                self.refresh_all();
                background(
                    move || -> qk::Result<(MatchReport, Vec<Transaction>)> {
                        let txs = {
                            let mut bank = provider
                                .lock()
                                .map_err(|_| qk::Error::Bank { bank: "?", message: "bank session poisoned".into() })?;
                            bank.transactions(from, to)?
                        };
                        let report = matching::match_payments(&pending, &txs, &used, MatchOptions::default());
                        Ok((report, txs))
                    },
                    move |c, result| {
                        if let Some(b) = c.s.borrow_mut().bank.as_mut() {
                            b.running = false;
                        }
                        c.checked(result, ctx);
                    },
                );
            }
        }
    }

    /// Applies a bank check result and continues depending on who asked.
    fn checked(&self, result: qk::Result<(MatchReport, Vec<Transaction>)>, ctx: CheckFor) {
        let lang = self.lang();
        let (report, txs) = match result {
            Ok(r) => r,
            Err(e) => {
                let msg = error_text(&lang, &e);
                match ctx {
                    CheckFor::All => self.toast(&msg),
                    CheckFor::Payment { .. } => {
                        if let Some(p) = self.s.borrow_mut().pay.as_mut() {
                            p.checking = false;
                            p.status = Some(msg);
                        }
                    }
                    CheckFor::Detail => {
                        if let Some(d) = self.s.borrow_mut().detail.as_mut() {
                            d.busy = false;
                            d.message = Some(msg);
                        }
                    }
                    CheckFor::Incoming => {
                        let mut s = self.s.borrow_mut();
                        s.incoming_loading = false;
                        s.incoming_status = Some(msg);
                    }
                }
                self.refresh_all();
                return;
            }
        };

        // add what arrived to each matched receipt
        let mut changed = Vec::new();
        {
            let mut s = self.s.borrow_mut();
            for m in report.matched {
                if let Some(r) = s.receipt_mut(&m.receipt_no) {
                    r.received += m.received.hellers();
                    // who paid (first matching payment)
                    if let Some(tx) = txs.iter().find(|t| m.transaction_ids.contains(&t.id)) {
                        set_payer(r, tx);
                    }
                    r.transaction_ids.extend(m.transaction_ids);
                    r.tip = (r.received - r.amount).max(0);
                    r.payment = if r.received >= r.amount { PaymentState::Paid } else { PaymentState::Underpaid };
                    changed.push(r.no.clone());
                }
            }
        }
        // fill in the payer for receipts saved before the payer was recorded
        let backfilled = {
            let mut s = self.s.borrow_mut();
            let mut n = 0;
            for r in s.receipts.iter_mut().filter(|r| r.payer_name.is_none() && r.payer_account.is_none()) {
                if let Some(tx) = txs.iter().find(|t| r.transaction_ids.contains(&t.id)) {
                    set_payer(r, tx);
                    n += 1;
                }
            }
            n
        };
        if !changed.is_empty() || backfilled > 0 {
            self.save_receipts();
        }

        if ctx == CheckFor::Incoming {
            let mut s = self.s.borrow_mut();
            // hidden ones stay in the list; refresh_incoming filters them
            let mut list: Vec<Unmatched> =
                report.unmatched.into_iter().filter(|u| u.reason != UnmatchedReason::ForeignCurrency).collect();
            list.sort_by(|a, b| (b.transaction.date, &b.transaction.id).cmp(&(a.transaction.date, &a.transaction.id)));
            s.incoming_loading = false;
            s.incoming_status = None;
            s.incoming_loaded = true;
            s.incoming = list;
        }

        match ctx {
            CheckFor::All | CheckFor::Incoming => {
                let paid: Vec<String> = {
                    let s = self.s.borrow();
                    changed.iter().filter(|no| s.receipt(no).is_some_and(|r| r.is_paid())).cloned().collect()
                };
                for no in &paid {
                    self.send_eet(no, EetAfter::Quiet);
                }
                self.resend_failed();
                if ctx == CheckFor::All {
                    self.toast(&i18n::tf(&lang, "home.checked", &[("n", &changed.len().to_string())]));
                }
            }
            CheckFor::Payment { auto } => {
                let info = {
                    let mut s = self.s.borrow_mut();
                    let no = s.pay.as_mut().map(|p| {
                        p.checking = false;
                        p.no.clone()
                    });
                    no.and_then(|no| s.receipt(&no).map(|r| (r.no.clone(), r.payment, r.received, r.amount)))
                };
                let Some((no, state, received, amount)) = info else {
                    return self.refresh_all();
                };
                match state {
                    PaymentState::Paid => return self.finish_payment(&no),
                    PaymentState::Underpaid => {
                        let text = i18n::tf(
                            &lang,
                            "pay.underpaid",
                            &[
                                ("received", &i18n::money(&lang, received)),
                                ("missing", &i18n::money(&lang, amount - received)),
                            ],
                        );
                        if let Some(p) = self.s.borrow_mut().pay.as_mut() {
                            p.status = Some(text);
                        }
                    }
                    _ if !auto => {
                        if let Some(p) = self.s.borrow_mut().pay.as_mut() {
                            p.status = Some(i18n::t(&lang, "pay.not_found"));
                        }
                    }
                    _ => {}
                }
            }
            CheckFor::Detail => {
                let no = self.s.borrow().detail.as_ref().map(|d| d.no.clone());
                let Some(no) = no else {
                    return self.refresh_all();
                };
                let (paid_by_bank, is_paid) = {
                    let s = self.s.borrow();
                    let r = s.receipt(&no);
                    (r.is_some_and(|r| r.payment == PaymentState::Paid), r.is_some_and(|r| r.is_paid()))
                };
                if let Some(d) = self.s.borrow_mut().detail.as_mut() {
                    d.busy = false;
                    d.message = Some(i18n::t(&lang, if paid_by_bank { "pay.received" } else { "pay.not_found" }));
                }
                if is_paid {
                    self.send_eet(&no, EetAfter::Quiet);
                }
            }
        }
        self.refresh_all();
    }

    // ================================================================ EET

    /// Sends a paid receipt to EET. Failures keep it queued (`resend_failed`).
    fn send_eet(&self, no: &str, after: EetAfter) {
        enum Next {
            /// Nothing to send (EET off, already reported, cancelled).
            Skip,
            /// Already being sent.
            InFlight,
            Fail(String),
            Send(Arc<Certificate>, RegisterConfig, Sale, SendOptions, Environment),
        }
        let next = {
            let mut s = self.s.borrow_mut();
            let lang = s.lang();
            let eet_enabled = s.settings.eet_enabled;
            let cert = s.cert.clone();
            let cfg = RegisterConfig {
                eic: s.settings.eic.clone(),
                unit_id: s.settings.unit_id,
                register_id: s.settings.register_id.clone(),
            };
            let env = if s.settings.production { Environment::Production } else { Environment::Playground };
            match s.receipt_mut(no) {
                None => Next::Skip,
                Some(r) if !eet_enabled || matches!(r.eet, EetState::Ok | EetState::NotNeeded) => Next::Skip,
                Some(r) if r.eet == EetState::Sending => Next::InFlight,
                Some(r) if cfg.unit_id == 0 => {
                    let msg = i18n::t(&lang, "settings.unit_missing");
                    r.eet = EetState::Error;
                    r.eet_error = Some(msg.clone());
                    Next::Fail(msg)
                }
                Some(r) => match cert {
                    None => {
                        let msg = i18n::t(&lang, "settings.cert_none");
                        r.eet = EetState::Error;
                        r.eet_error = Some(msg.clone());
                        Next::Fail(msg)
                    }
                    Some(cert) => {
                        // a receipt is reported under the register that issued it
                        let cfg = RegisterConfig {
                            register_id: r.register_id.clone().unwrap_or_else(|| cfg.register_id.clone()),
                            ..cfg.clone()
                        };
                        r.eet = EetState::Sending;
                        let sale = Sale { receipt_no: r.no.clone(), time: r.created_at, total: Amount(r.amount) };
                        let opts = SendOptions { first_attempt: !r.eet_attempted, verify_only: false };
                        Next::Send(cert, cfg, sale, opts, env)
                    }
                },
            }
        };
        match next {
            Next::Skip => self.eet_finished(no, true, String::new(), after),
            // already being sent by someone else: just let the caller continue
            Next::InFlight => self.eet_finished(no, true, String::new(), after),
            Next::Fail(msg) => {
                self.save_receipts();
                self.eet_finished(no, false, msg, after);
            }
            Next::Send(cert, cfg, sale, opts, env) => {
                self.refresh_all();
                let no = no.to_string();
                background(
                    move || {
                        let msg = eet::sign(&cert, &cfg, &sale, opts)?;
                        eet::send(&env, &msg, EET_TIMEOUT)
                    },
                    move |c, result| c.eet_sent(&no, result, after),
                );
            }
        }
    }

    fn eet_sent(&self, no: &str, result: qk::Result<(Response, Option<String>)>, after: EetAfter) {
        let lang = self.lang();
        let (ok, message) = {
            let mut s = self.s.borrow_mut();
            let Some(r) = s.receipt_mut(no) else { return };
            match result {
                Ok((Response::Confirmed { pok, test, .. }, _)) => {
                    r.eet_attempted = true;
                    r.eet = EetState::Ok;
                    r.eet_test = test;
                    r.eet_error = None;
                    let msg = i18n::tf(&lang, "eet.sent_ok", &[("pok", &pok)]);
                    r.pok = Some(pok);
                    (true, msg)
                }
                Ok((Response::Error { code, text, .. }, _)) => {
                    r.eet_attempted = true;
                    r.eet = EetState::Error;
                    let err = format!("{code}: {text}");
                    r.eet_error = Some(err.clone());
                    // negative code = temporary EET outage, the sale stays queued
                    (false, if code < 0 { i18n::t(&lang, "eet.queued") } else { err })
                }
                Err(e) => {
                    // a network error may mean the message did arrive – the next send is a repeat
                    let network = e.code() == "net.error";
                    r.eet_attempted |= network;
                    r.eet = EetState::Error;
                    let err = error_text(&lang, &e);
                    r.eet_error = Some(err.clone());
                    (false, if network { i18n::t(&lang, "eet.queued") } else { err })
                }
            }
        };
        self.save_receipts();
        self.eet_finished(no, ok, message, after);
    }

    fn eet_finished(&self, no: &str, _ok: bool, message: String, after: EetAfter) {
        match after {
            EetAfter::Quiet => {}
            EetAfter::Toast => self.toast(&message),
            EetAfter::Detail => {
                if let Some(d) = self.s.borrow_mut().detail.as_mut().filter(|d| d.no == no) {
                    d.busy = false;
                    if !message.is_empty() {
                        d.message = Some(message);
                    }
                }
            }
            EetAfter::PaymentDone => {
                let lang = self.lang();
                let (amount, tip) = self.s.borrow().receipt(no).map(|r| (r.amount, r.tip)).unwrap_or_default();
                let mut text = i18n::money(&lang, amount);
                if tip > 0 {
                    text += &format!("\n{}", i18n::tf(&lang, "pay.tip", &[("tip", &i18n::money(&lang, tip))]));
                }
                if !message.is_empty() {
                    text += &format!("\n\n{message}");
                }
                if let Some(p) = self.s.borrow_mut().pay.as_mut() {
                    p.finishing = false;
                }
                self.show_result(true, &i18n::t(&lang, "pay.received"), &text, true);
            }
        }
        self.refresh_all();
    }

    /// Re-sends all paid receipts that are not reported yet.
    fn resend_failed(&self) {
        let nos: Vec<String> =
            self.s.borrow().receipts.iter().filter(|r| r.can_resend()).map(|r| r.no.clone()).collect();
        for no in nos {
            self.send_eet(&no, EetAfter::Quiet);
        }
    }

    // ================================================================ receipt detail

    fn open_receipt(&self, no: String) {
        self.s.borrow_mut().detail = Some(DetailScreen { no, busy: false, message: None });
        self.refresh_detail();
    }

    fn detail_close(&self) {
        self.s.borrow_mut().detail = None;
        self.refresh_detail();
    }

    fn detail_check(&self) {
        let no = {
            let mut s = self.s.borrow_mut();
            let Some(d) = s.detail.as_mut() else { return };
            d.busy = true;
            d.message = None;
            d.no.clone()
        };
        self.refresh_detail();
        self.check_payments(Some(no), CheckFor::Detail);
    }

    /// "Refund" pressed and confirmed in the UI: a new receipt with the negative amount,
    /// reported to EET; the detail then shows that refund receipt.
    fn detail_refund(&self) {
        let no = {
            let mut s = self.s.borrow_mut();
            let Some(orig_no) = s.detail.as_ref().map(|d| d.no.clone()) else { return };
            let Some(orig) = s.receipt(&orig_no).filter(|r| r.can_refund()).cloned() else { return };
            let no = s.next_receipt_no();
            let eet = if s.settings.eet_enabled { EetState::Pending } else { EetState::Off };
            let register_id = s.settings.register_id.clone();
            s.receipts.push(Receipt {
                no: no.clone(),
                vs: None,
                amount: -orig.amount,
                method: orig.method,
                created_at: Utc::now(),
                payment: PaymentState::Paid,
                received: -orig.amount,
                tip: 0,
                transaction_ids: Vec::new(),
                eet,
                pok: None,
                eet_test: false,
                eet_error: None,
                eet_attempted: false,
                registered_at: None,
                payer_name: orig.payer_name.clone(),
                payer_account: orig.payer_account.clone(),
                refund_of: Some(orig.no.clone()),
                refunded_by: None,
                register_id: Some(register_id),
            });
            if let Some(r) = s.receipt_mut(&orig.no) {
                r.refunded_by = Some(no.clone());
            }
            s.detail = Some(DetailScreen { no: no.clone(), busy: true, message: None });
            no
        };
        self.save_receipts();
        self.refresh_all();
        self.send_eet(&no, EetAfter::Detail);
    }

    fn detail_resend(&self) {
        let no = {
            let mut s = self.s.borrow_mut();
            let Some(d) = s.detail.as_mut() else { return };
            d.busy = true;
            d.message = None;
            d.no.clone()
        };
        self.send_eet(&no, EetAfter::Detail);
    }

    // ================================================================ bank payments screen

    fn open_incoming(&self) {
        let can_load = {
            let mut s = self.s.borrow_mut();
            s.incoming_open = true;
            s.bank.as_ref().is_some_and(|b| !b.running && b.wait_secs() == 0)
        };
        if let Some(ui) = self.ui() {
            ui.global::<Api>().set_page(Page::Incoming);
        }
        self.ticker.start(TimerMode::Repeated, Duration::from_secs(1), || with_ctrl(|c| c.tick()));
        if can_load {
            self.check_payments(None, CheckFor::Incoming);
        } else {
            self.refresh_all();
        }
    }

    fn close_incoming(&self) {
        self.ticker.stop();
        self.s.borrow_mut().incoming_open = false;
        if let Some(ui) = self.ui() {
            ui.global::<Api>().set_page(Page::Home);
        }
        self.refresh_all();
    }

    fn take_incoming(&self, id: &str) -> Option<Unmatched> {
        let mut s = self.s.borrow_mut();
        let pos = s.incoming.iter().position(|u| u.transaction.id == id)?;
        Some(s.incoming.remove(pos))
    }

    /// An unmatched bank payment: make it a receipt
    /// dated when the money arrived and report it to EET.
    fn incoming_register(&self, id: &str) {
        let Some(u) = self.take_incoming(id) else { return };
        let tx = u.transaction;
        let time = if tx.date >= prague_date(Utc::now()) {
            Utc::now()
        } else {
            // the bank only gives the booking date – take noon of that day
            tx.date
                .and_hms_opt(12, 0, 0)
                .and_then(|t| Prague.from_local_datetime(&t).single())
                .map(|t| t.with_timezone(&Utc))
                .unwrap_or_else(Utc::now)
        };
        let no = self.create_receipt(tx.amount.hellers(), Method::Qr, time, Some(tx.id.clone()), None);
        if let Some(r) = self.s.borrow_mut().receipt_mut(&no) {
            set_payer(r, &tx);
        }
        self.save_receipts();
        self.refresh_all();
        self.send_eet(&no, EetAfter::Toast);
    }

    /// Not a sale (e.g. paid later from home): hide it for good.
    fn incoming_ignore(&self, id: &str) {
        self.s.borrow_mut().ignored.insert(id.to_string());
        self.store.save_ignored(&self.s.borrow().ignored);
        self.refresh_incoming();
    }

    /// Undo "hide".
    fn incoming_unhide(&self, id: &str) {
        self.s.borrow_mut().ignored.remove(id);
        self.store.save_ignored(&self.s.borrow().ignored);
        self.refresh_incoming();
    }

    fn incoming_show_hidden(&self, on: bool) {
        self.s.borrow_mut().show_hidden = on;
        self.refresh_incoming();
    }

    // ================================================================ settings

    fn open_settings(&self) {
        if let Some(ui) = self.ui() {
            let api = ui.global::<Api>();
            let s = self.s.borrow();
            let st = &s.settings;
            let idx = LANGUAGES.iter().position(|(code, _)| *code == st.language).unwrap_or(0);
            api.set_language_index(idx as i32);
            api.set_eet_enabled(st.eet_enabled);
            api.set_production(st.production);
            api.set_unit_id(if st.unit_id == 0 { String::new() } else { st.unit_id.to_string() }.into());
            api.set_register_id(st.register_id.as_str().into());
            api.set_vs_template(st.vs_template.as_str().into());
            api.set_account(st.account.as_str().into());
            api.set_recipient(st.recipient.as_str().into());
            api.set_fio_token(SharedString::new());
            api.set_account_error(SharedString::new());
            api.set_page(Page::Settings);
        }
        self.refresh_settings();
        let template = self.s.borrow().settings.vs_template.clone();
        self.vs_template_edited(&template);
    }

    /// Checks a variable-symbol template: `Ok` = example and capacity, `Err` = what is wrong.
    /// The example for the settings and a warning (the template is usable but the devices
    /// share one series), or the error when the template is wrong.
    fn check_vs_template(&self, template: &str) -> Result<(String, Option<String>), String> {
        let lang = self.lang();
        let s = self.s.borrow();
        let t = Template::parse(template).map_err(|e| template_error(&lang, &e))?;
        let example = t.render(prague_date(Utc::now()), s.vs_device(&t), 1).unwrap_or_default();
        let preview = i18n::tf(
            &lang,
            "settings.vs_preview",
            &[("example", &example), ("devices", &t.max_devices().to_string()), ("max", &t.max_seq().to_string())],
        );
        Ok((preview, s.vs_warning(&t)))
    }

    /// Typing in the template field: show the example or the error right away.
    fn vs_template_edited(&self, text: &str) {
        let Some(ui) = self.ui() else { return };
        let api = ui.global::<Api>();
        match self.check_vs_template(text) {
            Ok((preview, warning)) => {
                api.set_vs_preview(preview.into());
                api.set_vs_error(warning.unwrap_or_default().into());
            }
            Err(e) => api.set_vs_error(e.into()),
        }
    }

    /// Back from the settings: unsaved changes in the form are offered for saving first.
    fn close_settings(&self) {
        if self.settings_form_changed() {
            self.ask(Ask::UnsavedSettings);
        } else {
            self.leave_settings();
        }
    }

    /// A value in the settings form differs from the saved settings (the switches and
    /// buttons that take effect at once do not count).
    fn settings_form_changed(&self) -> bool {
        let Some(ui) = self.ui() else { return false };
        let api = ui.global::<Api>();
        let s = self.s.borrow();
        let st = &s.settings;
        let unit = if st.unit_id == 0 { String::new() } else { st.unit_id.to_string() };
        api.get_unit_id().trim() != unit
            || api.get_register_id().trim() != st.register_id
            || api.get_vs_template().trim().to_ascii_uppercase() != st.vs_template
            || api.get_account().trim() != st.account
            || api.get_recipient().trim() != st.recipient
            || !api.get_fio_token().trim().is_empty()
    }

    fn leave_settings(&self) {
        if let Some(ui) = self.ui() {
            ui.global::<Api>().set_page(Page::Home);
        }
        self.refresh_all();
    }

    /// Reads the form into the settings. Returns `false` when a value is invalid.
    fn save_settings(&self, show_saved: bool) -> bool {
        let Some(ui) = self.ui() else { return false };
        let api = ui.global::<Api>();
        let lang = self.lang();
        let account = api.get_account().trim().to_string();
        if !account.is_empty() {
            if let Err(e) = account_to_iban(&account) {
                api.set_account_error(error_text(&lang, &e).into());
                return false;
            }
        }
        api.set_account_error(SharedString::new());
        let vs_template = api.get_vs_template().trim().to_ascii_uppercase();
        if let Err(e) = self.check_vs_template(&vs_template) {
            api.set_vs_error(e.into());
            return false;
        }
        // the name of another synchronised register: active → refused, disconnected → this
        // device may continue as it (asked below, the rest is saved now)
        let mut switch_to = None;
        let mut register = api.get_register_id().trim().to_string();
        let unchecked = {
            let s = self.s.borrow();
            let changed = !register.is_empty() && register != s.settings.register_id;
            changed && !s.settings.sync.is_empty() && !s.devices_known
        };
        if unchecked {
            // the other registers are not known yet (just signed in, offline…): a name could
            // clash with one of them
            let current = self.s.borrow().settings.register_id.clone();
            api.set_register_id(current.into());
            self.toast(&i18n::t(&lang, "settings.register_wait"));
            return false;
        }
        // Some(true) = another active register has this name, Some(false) = a disconnected one
        let (current, other_active) = {
            let s = self.s.borrow();
            let current = s.settings.register_id.clone();
            let other = (!register.is_empty() && register != current && !s.settings.sync.is_empty())
                .then(|| s.sync_devices.iter().find(|d| !d.own && d.name == register).map(|d| d.disconnected.is_none()))
                .flatten();
            (current, other)
        };
        match other_active {
            Some(true) => {
                api.set_register_id(current.as_str().into());
                self.toast(&self.tf("sync.register_active", &[("name", &register)]));
                return false;
            }
            Some(false) => {
                switch_to = Some(register.clone());
                register = current;
            }
            None => {}
        }
        {
            let mut s = self.s.borrow_mut();
            let st = &mut s.settings;
            st.vs_template = vs_template;
            let unit = api.get_unit_id().trim().to_string();
            if unit.is_empty() {
                st.unit_id = 0;
            } else if let Ok(unit) = unit.parse::<u32>() {
                st.unit_id = unit;
            }
            st.register_id = if register.is_empty() { crate::device::new_register_id() } else { register };
            st.account = account;
            st.recipient = api.get_recipient().trim().to_string();
            st.eet_enabled = api.get_eet_enabled();
            st.production = api.get_production();
        }
        {
            let s = self.s.borrow();
            let st = &s.settings;
            api.set_unit_id(if st.unit_id == 0 { String::new() } else { st.unit_id.to_string() }.into());
            api.set_register_id(st.register_id.as_str().into());
            api.set_vs_template(st.vs_template.as_str().into());
        }
        self.save_settings_file();

        let token = api.get_fio_token().trim().to_string();
        if !token.is_empty() {
            self.store.set_secret(SECRET_FIO_TOKEN, &token);
            self.connect_fio(token);
            api.set_fio_token(SharedString::new());
        }
        if show_saved && switch_to.is_none() {
            self.toast(&i18n::t(&lang, "common.saved"));
        }
        self.refresh_all();
        if let Some(name) = switch_to {
            self.ask(Ask::Switch(name));
        }
        true
    }

    fn language_changed(&self, index: i32) {
        let code = LANGUAGES.get(index.max(0) as usize).map_or("cs", |(c, _)| *c);
        self.s.borrow_mut().settings.language = code.to_string();
        self.save_settings_file();
        if let Some(ui) = self.ui() {
            ui.global::<Tr>().set_lang(code.into());
        }
        self.refresh_all();
    }

    fn eet_toggled(&self, on: bool) {
        self.s.borrow_mut().settings.eet_enabled = on;
        self.save_settings_file();
    }

    fn production_changed(&self, on: bool) {
        self.s.borrow_mut().settings.production = on;
        self.save_settings_file();
        self.refresh_settings();
    }

    /// Desktop: file dialog. Phone: first `.p12` in the app's folder.
    fn import_cert(&self) {
        match self.pick_cert_file() {
            Ok(Some((bytes, name))) => self.ask_cert_password(bytes, name),
            Ok(None) => {}
            Err(msg) => self.toast(&msg),
        }
    }

    /// A certificate file is at hand (picked, or the app was opened with it): ask for its
    /// password; `password_entered` then decodes and stores it.
    pub fn ask_cert_password(&self, bytes: Vec<u8>, name: String) {
        let subtitle = self.tf("settings.cert_file", &[("name", &name)]);
        self.s.borrow_mut().pending_p12 = Some((bytes, name));
        if let Some(ui) = self.ui() {
            let api = ui.global::<Api>();
            api.set_password_title(self.t("settings.cert_password").into());
            api.set_password_subtitle(subtitle.into());
            api.set_password_visible(true);
        }
    }

    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
    fn pick_cert_file(&self) -> Result<Option<(Vec<u8>, String)>, String> {
        let Some(path) = rfd::FileDialog::new()
            .set_title(self.t("settings.cert_import"))
            .add_filter("PKCS#12", &["p12", "pfx"])
            .pick_file()
        else {
            return Ok(None);
        };
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        std::fs::read(&path).map(|b| Some((b, name))).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Android: system file picker in MainActivity; the file arrives later through
    /// `android::drain` → `ask_cert_password`.
    #[cfg(target_os = "android")]
    fn pick_cert_file(&self) -> Result<Option<(Vec<u8>, String)>, String> {
        crate::android::pick_file(crate::android::PICK_CERT)?;
        Ok(None)
    }

    /// iOS: the first `.p12` in the app's Documents folder (Files app).
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos", target_os = "android")))]
    fn pick_cert_file(&self) -> Result<Option<(Vec<u8>, String)>, String> {
        let folder = self.store.import_dir().map(|d| d.display().to_string()).unwrap_or_default();
        let Some(path) = self.store.find_import_file() else {
            return Err(self.tf("settings.cert_not_found", &[("path", &folder)]));
        };
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        std::fs::read(&path).map(|b| Some((b, name))).map_err(|e| format!("{}: {e}", path.display()))
    }

    // ================================================================ synchronisation

    fn sync_on(&self) -> bool {
        !self.s.borrow().settings.sync.is_empty()
    }

    /// Every minute: run when own receipts changed, or at least every few minutes to see the
    /// other devices' sales.
    fn sync_tick(&self) {
        let due = {
            let s = self.s.borrow();
            !s.sync_running && (s.sync_dirty || s.last_sync.is_none_or(|(at, _)| at.elapsed() >= SYNC_EVERY))
        };
        if due && self.sync_on() {
            self.sync_start(false);
        }
    }

    /// One synchronisation on a background thread; `manual` = the user asked (show the result).
    fn sync_start(&self, manual: bool) {
        if !self.sync_on() || self.s.borrow().sync_running {
            return;
        }
        let lang = self.lang();
        let Some(refresh_token) = self.store.secret(SECRET_GOOGLE_TOKEN) else {
            self.s.borrow_mut().sync_status = Some(i18n::t(&lang, "sync.auth"));
            return self.refresh_settings();
        };
        let pending = self.store.sync_pending() || std::mem::take(&mut self.s.borrow_mut().force_upload);
        let Some((snapshot, taken)) = self.store.sync_snapshot() else {
            self.s.borrow_mut().sync_status = Some(i18n::tf(&lang, "sync.error", &[("error", "database")]));
            return self.refresh_settings();
        };
        let job = {
            let mut s = self.s.borrow_mut();
            s.sync_running = true;
            s.sync_dirty = false;
            sync::Job {
                refresh_token,
                install_id: s.settings.install_id.clone(),
                instance: s.settings.instance_id.clone(),
                claim: s.sync_claim,
                register_id: s.settings.register_id.clone(),
                joined: s.settings.sync_joined.clone(),
                device_no: s.settings.device_no,
                snapshot,
                pending,
                dir: self.store.sync_dir(),
            }
        };
        self.refresh_settings();
        background(
            move || GoogleDrive::connect(&job.refresh_token).and_then(|mut drive| sync::run(&mut drive, &job)),
            move |c, result| c.sync_finished(result, &taken, manual),
        );
    }

    fn sync_finished(&self, result: Result<sync::Outcome, SyncError>, taken: &str, manual: bool) {
        let lang = self.lang();
        match result {
            Ok(outcome) => {
                if let Some(stop) = outcome.stopped {
                    return self.sync_stopped(stop);
                }
                {
                    let mut s = self.s.borrow_mut();
                    s.sync_claim = false;
                    s.devices_known = true;
                }
                if outcome.name_clash && !std::mem::replace(&mut self.s.borrow_mut().clash_warned, true) {
                    let name = self.s.borrow().settings.register_id.clone();
                    self.toast(&i18n::tf(&lang, "sync.name_clash", &[("name", &name)]));
                }
                if outcome.uploaded {
                    self.store.mark_synced(taken);
                }
                let renumbered = {
                    let mut s = self.s.borrow_mut();
                    s.sync_running = false;
                    s.sync_status = None;
                    s.last_sync = Some((Instant::now(), Utc::now()));
                    if outcome.account.is_some() {
                        s.sync_account = outcome.account;
                    }
                    s.sync_devices = outcome.devices;
                    let renumbered = s.settings.device_no != outcome.device_no;
                    if renumbered {
                        // another device has this number: take the one the run picked
                        s.settings.device_no = outcome.device_no;
                        s.sync_dirty = true;
                    }
                    renumbered
                };
                if renumbered {
                    self.save_settings_file();
                }
                self.load_foreign();
                let warning = {
                    let mut s = self.s.borrow_mut();
                    let warning = Template::parse(&s.settings.vs_template).ok().and_then(|t| s.vs_warning(&t));
                    if warning.is_some() && !s.vs_warned {
                        s.vs_warned = true;
                        warning
                    } else {
                        None
                    }
                };
                if let Some(w) = warning {
                    self.toast(&w);
                } else if manual {
                    self.toast(&i18n::t(&lang, "sync.done"));
                }
            }
            Err(e) => {
                let text = match &e {
                    SyncError::Auth(_) => i18n::t(&lang, "sync.auth"),
                    SyncError::Other(err) => i18n::tf(&lang, "sync.error", &[("error", err)]),
                };
                {
                    let mut s = self.s.borrow_mut();
                    s.sync_running = false;
                    s.sync_dirty = true;
                    s.sync_status = Some(text.clone());
                    // try again at the next regular run, not every minute
                    s.last_sync = Some((Instant::now(), s.last_sync.map_or_else(Utc::now, |(_, t)| t)));
                }
                if manual {
                    self.toast(&text);
                }
            }
        }
        self.refresh_all();
    }

    /// Reads the other devices' downloaded files.
    fn load_foreign(&self) {
        let mut s = self.s.borrow_mut();
        // a receipt number shows once: an own receipt wins over another device's copy
        let mut seen: HashSet<String> = s.receipts.iter().map(|r| r.no.clone()).collect();
        let foreign: Vec<Receipt> = self
            .store
            .foreign_receipts()
            .into_iter()
            .flat_map(|(_, list)| list)
            .filter(|r| seen.insert(r.no.clone()))
            .collect();
        s.foreign = foreign;
    }

    /// "Sign in with Google Drive": the browser opens; the rest happens on a background thread.
    fn sync_sign_in(&self) {
        {
            let mut s = self.s.borrow_mut();
            if s.sync_running {
                return;
            }
            s.sync_running = true;
            s.sync_status = Some(i18n::t(&s.lang(), "sync.signing_in"));
        }
        self.refresh_settings();
        background(sync::gdrive::sign_in, |c, result| c.signed_in(result));
    }

    fn signed_in(&self, result: Result<String, SyncError>) {
        let lang = self.lang();
        match result {
            Ok(token) => {
                self.store.set_secret(SECRET_GOOGLE_TOKEN, &token);
                {
                    let mut s = self.s.borrow_mut();
                    s.sync_running = false;
                    s.sync_status = None;
                    s.settings.sync = "gdrive".into();
                    s.sync_claim = true;
                    if s.settings.sync_joined.is_empty() {
                        s.settings.sync_joined = Utc::now().to_rfc3339();
                    }
                }
                self.save_settings_file();
                self.sync_start(true);
            }
            Err(e) => {
                let mut s = self.s.borrow_mut();
                s.sync_running = false;
                s.sync_status = Some(i18n::tf(&lang, "sync.sign_in_failed", &[("error", &e.to_string())]));
            }
        }
        self.refresh_settings();
    }

    /// Stops synchronising on this device. The data in the Drive stays (other devices, or a
    /// later sign-in); the local copies of the other devices are dropped.
    fn sync_sign_out(&self) {
        self.store.delete_secret(SECRET_GOOGLE_TOKEN);
        self.store.clear_sync_dir();
        {
            let mut s = self.s.borrow_mut();
            s.settings.sync.clear();
            s.foreign.clear();
            s.sync_devices.clear();
            s.devices_known = false;
            s.sync_account = None;
            s.sync_status = None;
            s.last_sync = None;
        }
        self.save_settings_file();
        self.refresh_all();
    }

    /// This device may no longer write its register (disconnected or taken over elsewhere):
    /// synchronisation off as after signing out – the own data stays – with the reason shown.
    /// Right after signing in, a register taken over elsewhere makes this a new device instead.
    fn sync_stopped(&self, stop: sync::Stop) {
        let lang = self.lang();
        let claim = std::mem::take(&mut self.s.borrow_mut().sync_claim);
        if claim && stop == sync::Stop::Taken {
            {
                let mut s = self.s.borrow_mut();
                s.sync_running = false;
                s.settings.install_id = crate::device::new_install_id();
                s.settings.device_no = 0;
                s.settings.sync_joined = Utc::now().to_rfc3339();
            }
            self.save_settings_file();
            self.store.add_log(&i18n::t(&lang, "log.new_device"));
            return self.sync_start(true);
        }
        let text = match &stop {
            sync::Stop::Disconnected { by, at } => {
                let when = DateTime::parse_from_rfc3339(at)
                    .map(|t| i18n::date_time(&lang, t.with_timezone(&Utc)))
                    .unwrap_or_default();
                i18n::tf(&lang, "sync.stopped_disconnected", &[("by", by), ("time", &when)])
            }
            sync::Stop::Taken => i18n::t(&lang, "sync.stopped_taken"),
        };
        self.sync_sign_out();
        {
            let mut s = self.s.borrow_mut();
            s.sync_running = false;
            s.sync_status = Some(text.clone());
        }
        self.toast(&text);
        self.refresh_all();
    }

    /// "Disconnect" at another device (lost, broken): confirmation, then `do_disconnect`.
    fn sync_disconnect(&self, file_id: &str) {
        let device = self.s.borrow().sync_devices.iter().find(|d| d.file_id == file_id && !d.own).cloned();
        if let Some(d) = device {
            self.ask(Ask::Disconnect(d.file_id, d.name));
        }
    }

    fn do_disconnect(&self, file_id: String, name: String) {
        let lang = self.lang();
        let Some(token) = self.store.secret(SECRET_GOOGLE_TOKEN) else {
            return self.toast(&i18n::t(&lang, "sync.auth"));
        };
        let by = self.s.borrow().settings.register_id.clone();
        self.s.borrow_mut().sync_running = true;
        self.refresh_settings();
        background(
            move || GoogleDrive::connect(&token).and_then(|mut drive| sync::disconnect(&mut drive, &file_id, &by)),
            move |c, result| {
                let lang = c.lang();
                c.s.borrow_mut().sync_running = false;
                match result {
                    Ok(()) => {
                        c.toast(&i18n::tf(&lang, "sync.disconnected", &[("name", &name)]));
                        c.sync_start(false);
                    }
                    Err(e) => c.toast(&i18n::tf(&lang, "sync.error", &[("error", &e.to_string())])),
                }
                c.refresh_all();
            },
        );
    }

    /// Continue on this device as the disconnected register `name`: upload the own data,
    /// download that register's, disconnect the own register, then take the data over.
    fn do_switch(&self, name: String) {
        let lang = self.lang();
        let Some(token) = self.store.secret(SECRET_GOOGLE_TOKEN) else {
            return self.toast(&i18n::t(&lang, "sync.auth"));
        };
        if self.s.borrow().sync_running {
            return self.toast(&i18n::t(&lang, "sync.running"));
        }
        let Some((snapshot, _)) = self.store.sync_snapshot() else {
            return self.toast(&i18n::tf(&lang, "sync.error", &[("error", "database")]));
        };
        let own_empty = !self.store.has_receipts();
        let job = {
            let mut s = self.s.borrow_mut();
            s.sync_running = true;
            s.sync_status = Some(i18n::tf(&lang, "sync.switch_running", &[("name", &name)]));
            sync::Job {
                refresh_token: token,
                install_id: s.settings.install_id.clone(),
                instance: s.settings.instance_id.clone(),
                claim: false,
                register_id: s.settings.register_id.clone(),
                joined: s.settings.sync_joined.clone(),
                device_no: s.settings.device_no,
                snapshot,
                pending: true,
                dir: self.store.sync_dir(),
            }
        };
        self.refresh_settings();
        let target = name.clone();
        background(
            move || {
                let mut drive = GoogleDrive::connect(&job.refresh_token)?;
                // the own data first, so nothing of this register is missing in the Drive
                let outcome = sync::run(&mut drive, &job)?;
                if outcome.stopped.is_some() {
                    return Err(SyncError::Other("this register may not write".into()));
                }
                sync::switch(&mut drive, &job.install_id, &job.instance, own_empty, &target, &job.register_id)
            },
            move |c, result| c.switched(result, name),
        );
    }

    fn switched(&self, result: Result<sync::Switched, SyncError>, name: String) {
        let lang = self.lang();
        {
            let mut s = self.s.borrow_mut();
            s.sync_running = false;
            s.sync_status = None;
        }
        let sw = match result {
            Ok(sw) => sw,
            Err(e) => {
                self.toast(&i18n::tf(&lang, "sync.switch_failed", &[("error", &e.to_string())]));
                return self.refresh_all();
            }
        };
        let path = self.store.temp_path("switch.db");
        let taken = std::fs::write(&path, &sw.data).map_err(|e| e.to_string()).and_then(|_| self.store.replace_data_from(&path));
        let _ = std::fs::remove_file(&path);
        if let Err(e) = taken {
            // the Drive already has this device's data and the other register's file: signing
            // in again on either device brings everything back
            self.toast(&i18n::tf(&lang, "sync.switch_failed", &[("error", &e)]));
            return self.sync_sign_out();
        }
        // this device is now that register
        let (device_no, joined) = sync::number_and_joined(&sw.file);
        {
            let mut s = self.s.borrow_mut();
            if let Some(id) = sync::install_id_of(&sw.file.name) {
                s.settings.install_id = id.to_string();
            }
            s.settings.device_no = device_no;
            s.settings.sync_joined = joined;
            s.settings.register_id = name.clone();
            s.sync_dirty = true;
            // the list of registers changed: wait for the next run before another rename
            s.devices_known = false;
        }
        self.save_settings_file();
        if let Some((by, at)) = &sw.disconnected {
            let when = DateTime::parse_from_rfc3339(at)
                .map(|t| i18n::date_time(&lang, t.with_timezone(&Utc)))
                .unwrap_or_default();
            self.store.add_log(&i18n::tf(&lang, "log.disconnected", &[("by", by), ("time", &when)]));
        }
        self.store.add_log(&i18n::tf(&lang, "log.connected", &[("device", &crate::device::label())]));
        let _ = std::fs::remove_file(self.store.sync_dir().join(&sw.file.name));
        {
            let receipts = self.store.load_receipts();
            let ignored = self.store.load_ignored();
            let mut s = self.s.borrow_mut();
            s.receipts = receipts;
            s.ignored = ignored;
        }
        self.load_foreign();
        if let Some(ui) = self.ui() {
            ui.global::<Api>().set_register_id(name.as_str().into());
        }
        self.toast(&i18n::tf(&lang, "sync.switched", &[("name", &name)]));
        self.refresh_all();
        self.sync_start(false);
    }

    // ---------------------------------------------------------------- questions

    /// Shows the Yes / No question for `ask`.
    fn ask(&self, ask: Ask) {
        let text = match &ask {
            Ask::Disconnect(_, name) => self.tf("sync.disconnect_confirm", &[("name", name)]),
            Ask::Switch(name) => {
                let own = self.s.borrow().settings.register_id.clone();
                self.tf("sync.switch_confirm", &[("name", name), ("own", &own)])
            }
            Ask::UnsavedSettings => self.t("settings.unsaved"),
            Ask::DeleteReceipt(no) => self.tf("dev.delete_confirm", &[("no", no)]),
            Ask::DeleteAllData => self.t("dev.delete_all_confirm"),
        };
        self.s.borrow_mut().ask = Some(ask);
        if let Some(ui) = self.ui() {
            ui.global::<Api>().set_ask_text(text.into());
        }
    }

    fn ask_answered(&self, yes: bool) {
        let ask = self.s.borrow_mut().ask.take();
        if let Some(ui) = self.ui() {
            ui.global::<Api>().set_ask_text(SharedString::new());
        }
        match (yes, ask) {
            // "No" = discard the changes and leave
            (false, Some(Ask::UnsavedSettings)) => self.leave_settings(),
            (true, Some(ask)) => self.run_ask(ask),
            _ => {}
        }
    }

    fn run_ask(&self, ask: Ask) {
        match ask {
            Ask::Disconnect(id, name) => self.do_disconnect(id, name),
            Ask::Switch(name) => self.do_switch(name),
            Ask::UnsavedSettings => {
                if self.save_settings(true) {
                    self.leave_settings();
                }
            }
            Ask::DeleteReceipt(no) => self.dev_delete_receipt(&no),
            Ask::DeleteAllData => self.dev_delete_all(),
        }
    }

    // ================================================================ developer mode

    /// Ctrl+Shift+D (desktop) or 7 quick taps on the title (phones): asks for the developer
    /// PIN. Does nothing in release builds or without a PIN given at build time.
    fn dev_shortcut(&self) {
        if dev_pin().is_none() || self.s.borrow().dev_mode {
            return;
        }
        self.s.borrow_mut().dev_pin_asked = true;
        if let Some(ui) = self.ui() {
            let api = ui.global::<Api>();
            api.set_password_title(self.t("dev.title").into());
            api.set_password_subtitle(self.t("dev.pin").into());
            api.set_password_visible(true);
        }
    }

    fn title_tapped(&self) {
        let open = {
            let mut s = self.s.borrow_mut();
            let now = Instant::now();
            s.title_taps.retain(|t| now.duration_since(*t) < Duration::from_secs(3));
            s.title_taps.push(now);
            let open = s.title_taps.len() >= 7;
            if open {
                s.title_taps.clear();
            }
            open
        };
        if open {
            self.dev_shortcut();
        }
    }

    fn dev_pin_entered(&self, pin: &str) {
        if dev_pin() != Some(pin) {
            return self.toast(&self.t("dev.wrong_pin"));
        }
        self.s.borrow_mut().dev_mode = true;
        self.toast(&self.t("dev.on"));
        self.refresh_all();
    }

    fn dev_exit(&self) {
        self.s.borrow_mut().dev_mode = false;
        self.toast(&self.t("dev.off"));
        self.refresh_all();
    }

    fn detail_delete(&self) {
        let no = {
            let s = self.s.borrow();
            match &s.detail {
                Some(d) if s.dev_mode && s.is_own(&d.no) => d.no.clone(),
                _ => return,
            }
        };
        self.ask(Ask::DeleteReceipt(no));
    }

    fn dev_delete_receipt(&self, no: &str) {
        if !self.s.borrow().dev_mode {
            return;
        }
        self.store.delete_receipt(no);
        {
            let mut s = self.s.borrow_mut();
            s.receipts.retain(|r| r.no != no);
            s.detail = None;
            s.force_upload = true;
            s.sync_dirty = true;
        }
        self.toast(&self.tf("dev.deleted", &[("no", no)]));
        self.refresh_all();
    }

    fn dev_delete_all(&self) {
        if !self.s.borrow().dev_mode {
            return;
        }
        self.store.delete_all_data();
        self.sync_sign_out();
        {
            let mut s = self.s.borrow_mut();
            s.receipts.clear();
            s.ignored.clear();
            s.detail = None;
        }
        self.toast(&self.t("dev.deleted_all"));
        self.refresh_all();
    }

    // ================================================================ backup

    /// Saves the receipts (and hidden bank payments) into one file the user keeps.
    fn backup_export(&self) {
        let Some((bytes, _)) = self.store.sync_snapshot() else {
            return self.backup_saved(Some("database".into()));
        };
        self.save_backup_file(&crate::backup::file_name(Utc::now()), &bytes);
    }

    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
    fn save_backup_file(&self, name: &str, bytes: &[u8]) {
        let Some(path) = rfd::FileDialog::new()
            .set_title(self.t("settings.backup_export"))
            .set_file_name(name)
            .add_filter(self.t("backup.file_type"), &["db"])
            .save_file()
        else {
            return;
        };
        self.backup_saved(std::fs::write(&path, bytes).err().map(|e| format!("{}: {e}", path.display())));
    }

    /// Android: the user chooses where (Drive, Downloads…); the result comes back through
    /// `android::drain` → `backup_saved`.
    #[cfg(target_os = "android")]
    fn save_backup_file(&self, name: &str, bytes: &[u8]) {
        if let Err(e) = crate::android::save_file(name, bytes) {
            self.backup_saved(Some(e));
        }
    }

    /// iOS: into the app's Documents folder (Files app), where it can be shared or moved.
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos", target_os = "android")))]
    fn save_backup_file(&self, name: &str, bytes: &[u8]) {
        let Some(dir) = self.store.import_dir() else { return };
        let path = dir.join(name);
        match std::fs::write(&path, bytes) {
            Ok(()) => self.toast(&self.tf("backup.saved_to", &[("path", &path.display().to_string())])),
            Err(e) => self.backup_saved(Some(format!("{}: {e}", path.display()))),
        }
    }

    pub fn backup_saved(&self, error: Option<String>) {
        match error {
            None => self.toast(&self.t("backup.saved")),
            Some(e) => self.toast(&self.tf("backup.failed", &[("error", &e)])),
        }
    }

    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
    fn backup_import(&self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title(self.t("settings.backup_import"))
            .add_filter(self.t("backup.file_type"), &["db", "json"])
            .pick_file()
        else {
            return;
        };
        match std::fs::read(&path) {
            Ok(bytes) => self.restore_backup(&bytes),
            Err(e) => self.toast(&format!("{}: {e}", path.display())),
        }
    }

    /// Android: system file picker; the file arrives through `android::drain` → `restore_backup`.
    #[cfg(target_os = "android")]
    fn backup_import(&self) {
        if let Err(e) = crate::android::pick_file(crate::android::PICK_BACKUP) {
            self.toast(&e);
        }
    }

    /// iOS: the newest backup in the app's Documents folder (Files app).
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos", target_os = "android")))]
    fn backup_import(&self) {
        let folder = self.store.import_dir().map(|d| d.display().to_string()).unwrap_or_default();
        let Some(path) = self.store.find_backup_file() else {
            return self.toast(&self.tf("backup.not_found", &[("path", &folder)]));
        };
        match std::fs::read(&path) {
            Ok(bytes) => self.restore_backup(&bytes),
            Err(e) => self.toast(&format!("{}: {e}", path.display())),
        }
    }

    /// Adds the receipts from a backup that are not here yet. Receipts not reported to EET
    /// stay queued and are sent under the register that issued them, as a repeated send
    /// (the old device may have sent them after the backup; EET counts a sale once).
    pub fn restore_backup(&self, bytes: &[u8]) {
        let backup = match crate::backup::read(bytes, &self.store.temp_path("import.db")) {
            Ok(b) => b,
            Err(e) => return self.toast(&self.tf("backup.invalid", &[("error", &e)])),
        };
        let added = {
            let mut s = self.s.borrow_mut();
            let mut added = 0;
            for mut r in backup.receipts {
                if s.receipt(&r.no).is_some() {
                    continue;
                }
                if matches!(r.eet, EetState::Pending | EetState::Sending | EetState::Error) {
                    r.eet = EetState::Pending;
                    r.eet_attempted = true;
                }
                s.receipts.push(r);
                added += 1;
            }
            s.ignored.extend(backup.ignored);
            added
        };
        self.save_receipts();
        self.store.save_ignored(&self.s.borrow().ignored);
        self.refresh_all();
        self.toast(&self.tf("backup.restored", &[("n", &added.to_string())]));
        self.resend_failed();
    }

    fn password_cancelled(&self) {
        self.s.borrow_mut().pending_p12 = None;
        self.s.borrow_mut().dev_pin_asked = false;
        if let Some(ui) = self.ui() {
            ui.global::<Api>().set_password_visible(false);
        }
    }

    /// Decodes the picked file with the password (fails on a wrong one), then stores it.
    fn password_entered(&self, password: String) {
        if let Some(ui) = self.ui() {
            ui.global::<Api>().set_password_visible(false);
        }
        if std::mem::take(&mut self.s.borrow_mut().dev_pin_asked) {
            return self.dev_pin_entered(password.trim());
        }
        let Some((bytes, _name)) = self.s.borrow_mut().pending_p12.take() else { return };
        self.s.borrow_mut().jobs += 1;
        self.refresh_settings();
        background(
            move || {
                let result = Certificate::from_p12(&bytes, &password);
                (result, bytes, password)
            },
            |c, (result, bytes, password)| {
                c.s.borrow_mut().jobs -= 1;
                let lang = c.lang();
                match result {
                    Ok(cert) => {
                        c.store.save_cert(&bytes);
                        c.store.set_secret(SECRET_CERT_PASSWORD, &password);
                        let msg = {
                            let mut s = c.s.borrow_mut();
                            if let Some(eic) = &cert.eic {
                                s.settings.eic = eic.clone();
                            }
                            s.settings.cert_not_after = cert.not_after.clone();
                            let msg = i18n::tf(
                                &lang,
                                "settings.cert_loaded",
                                &[
                                    ("eic", cert.eic.as_deref().unwrap_or("?")),
                                    ("date", &i18n::cert_date(&lang, cert.not_after.as_deref())),
                                ],
                            );
                            s.cert = Some(Arc::new(cert));
                            msg
                        };
                        c.save_settings_file();
                        c.toast(&msg);
                    }
                    Err(e) => c.toast(&error_text(&lang, &e)),
                }
                c.refresh_all();
            },
        );
    }

    fn remove_cert(&self) {
        self.store.delete_cert();
        self.store.delete_secret(SECRET_CERT_PASSWORD);
        {
            let mut s = self.s.borrow_mut();
            s.cert = None;
            s.settings.cert_not_after = None;
        }
        self.save_settings_file();
        self.refresh_all();
    }

    fn remove_token(&self) {
        self.store.delete_secret(SECRET_FIO_TOKEN);
        self.s.borrow_mut().bank = None;
        self.refresh_all();
    }

    /// Verification-mode send: checks certificate, settings and connection; records nothing.
    fn verify_eet(&self) {
        if !self.save_settings(false) {
            return;
        }
        let (cert, cfg, env) = {
            let s = self.s.borrow();
            let Some(cert) = s.cert.clone() else { return };
            let cfg = RegisterConfig {
                eic: s.settings.eic.clone(),
                unit_id: s.settings.unit_id,
                register_id: s.settings.register_id.clone(),
            };
            let env = if s.settings.production { Environment::Production } else { Environment::Playground };
            (cert, cfg, env)
        };
        self.s.borrow_mut().jobs += 1;
        self.refresh_settings();
        background(
            move || {
                let sale = Sale { receipt_no: "1".into(), time: Utc::now(), total: Amount(100) };
                let msg = eet::sign(&cert, &cfg, &sale, SendOptions { first_attempt: true, verify_only: true })?;
                eet::send(&env, &msg, EET_TIMEOUT)
            },
            |c, result| {
                c.s.borrow_mut().jobs -= 1;
                let lang = c.lang();
                let (ok, text) = match result {
                    Ok((Response::Error { code: 0, warnings, .. }, _)) => {
                        let mut text = i18n::t(&lang, "settings.verify_ok");
                        for w in warnings {
                            text += &format!("\n{}: {}", w.code, w.text);
                        }
                        (true, text)
                    }
                    Ok((Response::Error { code, text, .. }, _)) => (false, format!("{code}: {text}")),
                    // should not happen in verification mode, but it means the setup works
                    Ok((Response::Confirmed { .. }, _)) => (true, i18n::t(&lang, "settings.verify_ok")),
                    Err(e) => (false, error_text(&lang, &e)),
                };
                let title = i18n::t(&lang, if ok { "settings.verify" } else { "common.error" });
                c.show_result(ok, &title, &text, false);
                c.refresh_all();
            },
        );
    }

    // ================================================================ UI refresh

    fn refresh_all(&self) {
        self.refresh_home();
        self.refresh_payment();
        self.refresh_detail();
        self.refresh_settings();
        self.refresh_incoming();
    }

    /// Receipt list: all days, newest first, each day starting with a header row
    /// (date, number of sales, total), ending with an "end of list" row.
    fn refresh_home(&self) {
        let Some(ui) = self.ui() else { return };
        let api = ui.global::<Api>();
        let s = self.s.borrow();
        let lang = s.lang();
        let today = prague_date(Utc::now());

        // by the date of payment (a bank payment registered later shows on the day it arrived)
        let own = s.receipts.as_ptr_range();

        // register filter: only with several synchronised devices
        let keys = s.filter_keys();
        let index = keys.iter().position(|k| *k == s.settings.register_filter).unwrap_or(0);
        let filter = keys.get(index).map(String::as_str).unwrap_or("");
        let labels: Vec<SharedString> = keys
            .iter()
            .map(|k| match k.as_str() {
                "" => i18n::t(&lang, "home.filter_all").into(),
                "self" => i18n::t(&lang, "home.filter_self").into(),
                name => name.into(),
            })
            .collect();
        update_model(&self.filter_labels, labels);
        api.set_register_filter_index(index as i32);

        let mut list: Vec<&Receipt> = s
            .receipts
            .iter()
            .chain(&s.foreign)
            .filter(|r| match filter {
                "" => true,
                "self" => own.contains(&(*r as *const Receipt)),
                name => !own.contains(&(*r as *const Receipt)) && r.register_id.as_deref() == Some(name),
            })
            .collect();
        list.sort_by(|a, b| b.created_at.cmp(&a.created_at));

        let header = |day: NaiveDate| {
            let paid: Vec<&&Receipt> =
                list.iter().filter(|r| prague_date(r.created_at) == day && r.is_paid()).collect();
            let total: i64 = paid.iter().map(|r| r.amount).sum();
            ReceiptRow {
                kind: 1,
                amount: i18n::day_label(&lang, day, today).into(),
                subtitle: format!("{} · {}", i18n::receipts_count(&lang, paid.len()), i18n::money(&lang, total)).into(),
                ..ReceiptRow::default()
            }
        };

        let mut rows: Vec<ReceiptRow> = vec![header(today)];
        let mut current = today;
        for r in &list {
            let day = prague_date(r.created_at);
            if day != current {
                rows.push(header(day));
                current = day;
            }
            let mut subtitle = i18n::time(r.created_at);
            // another device's receipt: say which register issued it
            if !own.contains(&(*r as *const Receipt)) {
                if let Some(reg) = r.register_id.as_deref().filter(|reg| !reg.is_empty()) {
                    subtitle += &format!(" · {reg}");
                }
            }
            if let Some(name) = r.payer_name.as_deref().or(r.payer_account.as_deref()) {
                subtitle += &format!(" · {name}");
            }
            subtitle += &format!(" · {} · {}", r.no, i18n::t(&lang, r.payment_key()));
            if let Some(reg) = r.registered_later() {
                subtitle += &format!(
                    " · {}",
                    i18n::tf(&lang, "home.registered", &[("date", &i18n::date(&lang, prague_date(reg)))])
                );
            }
            rows.push(ReceiptRow {
                kind: 0,
                no: r.no.as_str().into(),
                amount: i18n::money(&lang, r.amount).into(),
                subtitle: subtitle.into(),
                qr: r.method == Method::Qr,
                cancelled: r.payment == PaymentState::Cancelled,
                negative: r.amount < 0,
                eet: match r.eet {
                    EetState::Ok => 1,
                    EetState::Sending => 2,
                    EetState::Error => 3,
                    EetState::Pending => 4,
                    EetState::Off | EetState::NotNeeded => 0,
                },
            });
        }
        rows.push(ReceiptRow {
            kind: 2,
            amount: i18n::t(&lang, if list.is_empty() { "home.no_receipts" } else { "home.end" }).into(),
            ..ReceiptRow::default()
        });

        let crowns = s.calc.crowns();
        api.set_amount_text(match crowns {
            Some(c) => i18n::money(&lang, c * 100),
            None => i18n::t(&lang, "home.too_large"),
        }
        .into());
        api.set_amount_expr(s.calc.display().into());
        api.set_amount_negative(crowns.is_some_and(|c| c < 0));
        api.set_has_unsent(s.receipts.iter().any(|r| r.can_resend()));
        api.set_dev_mode(s.dev_mode);
        api.set_cash_confirm(
            if s.cash_confirm {
                let amount = s.amount();
                let key = match (amount < 0, s.settings.eet_enabled) {
                    (false, false) => "home.cash_confirm",
                    (false, true) => "home.cash_confirm_eet",
                    (true, false) => "home.payout_confirm",
                    (true, true) => "home.payout_confirm_eet",
                };
                i18n::tf(&lang, key, &[("amount", &i18n::money(&lang, amount.abs()))])
            } else {
                String::new()
            }
            .into(),
        );
        api.set_has_bank(s.bank.is_some());
        api.set_busy(s.busy());
        update_model(&self.today, rows);
    }

    fn refresh_payment(&self) {
        let Some(ui) = self.ui() else { return };
        let api = ui.global::<Api>();
        let s = self.s.borrow();
        let Some(p) = &s.pay else { return };
        let Some(r) = s.receipt(&p.no) else { return };
        let lang = s.lang();
        let wait = s.bank.as_ref().map_or(0, |b| b.wait_secs());
        let running = s.bank.as_ref().is_some_and(|b| b.running);

        api.set_pay_amount(i18n::money(&lang, r.amount).into());
        api.set_pay_vs(r.vs().into());
        api.set_pay_error(p.qr_error.clone().unwrap_or_default().into());
        let status = p
            .status
            .clone()
            .unwrap_or_else(|| i18n::t(&lang, if s.bank.is_some() { "pay.auto_check" } else { "pay.no_bank" }));
        api.set_pay_status(status.into());
        api.set_pay_check_label(
            if wait > 0 {
                i18n::tf(&lang, "pay.check_in", &[("s", &wait.to_string())])
            } else {
                i18n::t(&lang, "pay.check")
            }
            .into(),
        );
        api.set_pay_check_enabled(!p.checking && !running && wait == 0 && !p.done);
        api.set_pay_checking(p.checking);
        api.set_pay_finishing(p.finishing);
    }

    fn refresh_detail(&self) {
        let Some(ui) = self.ui() else { return };
        let api = ui.global::<Api>();
        let s = self.s.borrow();
        let Some(d) = &s.detail else {
            api.set_detail_visible(false);
            return;
        };
        let Some(r) = s.receipt(&d.no) else {
            api.set_detail_visible(false);
            return;
        };
        let lang = s.lang();
        let t = |k: &str| i18n::t(&lang, k);

        let mut payment = t(r.payment_key());
        if r.tip > 0 {
            payment += &format!(" ({})", i18n::tf(&lang, "pay.tip", &[("tip", &i18n::money(&lang, r.tip))]));
        }
        let eet = match r.eet {
            EetState::Ok => t(if r.eet_test { "eet.ok_test" } else { "eet.ok" }),
            EetState::Sending => t("eet.sending"),
            EetState::Pending => t("eet.pending"),
            EetState::Error => format!("{}\n{}", t("eet.error"), r.eet_error.clone().unwrap_or_default()),
            EetState::Off => t("eet.off"),
            EetState::NotNeeded => t("eet.not_needed"),
        };
        let row = |label: &str, value: String| DetailRow { label: t(label).into(), value: value.into() };
        let mut rows = vec![
            row("receipt.amount", i18n::money(&lang, r.amount)),
            row("receipt.method", t(r.method.key())),
            row("receipt.time", i18n::date_time(&lang, r.created_at)),
        ];
        if r.method == Method::Qr {
            rows.push(row("receipt.vs", r.vs().to_string()));
        }
        if let Some(reg) = r.registered_later() {
            rows.push(row("receipt.registered", i18n::date_time(&lang, reg)));
        }
        if let Some(name) = &r.payer_name {
            rows.push(row("receipt.payer", name.clone()));
        }
        if let Some(account) = &r.payer_account {
            rows.push(row("receipt.payer_account", account.clone()));
        }
        let own = s.is_own(&r.no);
        let mut register = r.register_id.clone().unwrap_or_else(|| s.settings.register_id.clone());
        if !own {
            register += &format!(" ({})", t("receipt.other_device"));
        }
        rows.push(row("receipt.register", register));
        if let Some(orig) = &r.refund_of {
            rows.push(row("receipt.refund_of", orig.clone()));
        }
        if let Some(refund) = &r.refunded_by {
            rows.push(row("receipt.refunded_by", refund.clone()));
        }
        rows.push(row("receipt.payment", payment));
        rows.push(row("receipt.eet", eet));
        update_model(&self.detail_rows, rows);

        api.set_detail_title(i18n::tf(&lang, "receipt.title", &[("no", &r.no)]).into());
        api.set_detail_pok(r.pok.clone().unwrap_or_default().into());
        api.set_detail_message(d.message.clone().unwrap_or_default().into());
        api.set_detail_busy(d.busy || r.eet == EetState::Sending);
        // receipts of other devices are only shown; that device takes care of them
        api.set_detail_can_check(own && s.bank.is_some() && r.awaits_bank());
        api.set_detail_can_resend(own && r.can_resend());
        api.set_detail_can_refund(own && r.can_refund());
        api.set_detail_can_delete(s.dev_mode && own);
        let key = if s.settings.eet_enabled { "receipt.refund_confirm_eet" } else { "receipt.refund_confirm" };
        api.set_detail_refund_confirm(i18n::tf(&lang, key, &[("amount", &i18n::money(&lang, r.amount))]).into());
        api.set_detail_visible(true);
    }

    fn refresh_settings(&self) {
        let Some(ui) = self.ui() else { return };
        let api = ui.global::<Api>();
        let s = self.s.borrow();
        let lang = s.lang();
        api.set_busy(s.busy());
        api.set_has_cert(s.cert.is_some());
        api.set_cert_text(
            if s.cert.is_some() {
                i18n::tf(
                    &lang,
                    "settings.cert_loaded",
                    &[
                        ("eic", &s.settings.eic),
                        ("date", &i18n::cert_date(&lang, s.settings.cert_not_after.as_deref())),
                    ],
                )
            } else {
                i18n::t(&lang, "settings.cert_none")
            }
            .into(),
        );
        api.set_has_bank(s.bank.is_some());
        let mut hint = match self.store.import_dir() {
            Some(dir) => i18n::tf(&lang, "settings.cert_folder", &[("path", &dir.display().to_string())]),
            None => String::new(),
        };
        if cfg!(target_os = "android") {
            // the button opens the system picker; no folder to copy into
            hint = i18n::t(&lang, "settings.cert_open_with");
        }
        api.set_import_hint(hint.into());

        // synchronisation
        let on = !s.settings.sync.is_empty();
        api.set_sync_on(on);
        api.set_sync_busy(s.sync_running);
        api.set_sync_error(on && !s.sync_running && s.sync_status.is_some());
        let status = if let Some(text) = &s.sync_status {
            text.clone()
        } else if s.sync_running {
            i18n::t(&lang, "sync.running")
        } else if on {
            let when = s.last_sync.map(|(_, t)| i18n::date_time(&lang, t)).unwrap_or_else(|| i18n::t(&lang, "sync.never"));
            let account = s.sync_account.clone().unwrap_or_else(|| "Google".into());
            i18n::tf(&lang, "sync.state", &[("account", &account), ("time", &when)])
        } else {
            i18n::t(&lang, "sync.off")
        };
        api.set_sync_status(status.into());
        let rows: Vec<SyncDeviceRow> = s
            .sync_devices
            .iter()
            .map(|d| {
                let when = d
                    .last_seen
                    .as_deref()
                    .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                    .map(|t| i18n::date_time(&lang, t.with_timezone(&Utc)))
                    .unwrap_or_else(|| i18n::t(&lang, "sync.never"));
                let mut name = d.name.clone();
                if d.own {
                    name += &format!(" ({})", i18n::t(&lang, "sync.this_device"));
                }
                let info = match &d.disconnected {
                    Some((by, at)) => {
                        let at = DateTime::parse_from_rfc3339(at)
                            .map(|t| i18n::date_time(&lang, t.with_timezone(&Utc)))
                            .unwrap_or_default();
                        i18n::tf(&lang, "sync.device_disconnected", &[("by", by), ("time", &at)])
                    }
                    None => i18n::tf(&lang, "sync.device_info", &[("no", &d.device_no.to_string()), ("time", &when)]),
                };
                SyncDeviceRow {
                    id: d.file_id.as_str().into(),
                    name: name.into(),
                    info: info.into(),
                    own: d.own,
                    active: d.disconnected.is_none(),
                }
            })
            .collect();
        update_model(&self.sync_rows, rows);
        let log: Vec<String> = self
            .store
            .load_log(5)
            .into_iter()
            .map(|(time, text)| {
                let when = DateTime::parse_from_rfc3339(&time)
                    .map(|t| i18n::date_time(&lang, t.with_timezone(&Utc)))
                    .unwrap_or(time);
                format!("{when} · {text}")
            })
            .collect();
        api.set_sync_log(log.join("\n").into());
    }

    fn refresh_incoming(&self) {
        let Some(ui) = self.ui() else { return };
        let api = ui.global::<Api>();
        let s = self.s.borrow();
        if !s.incoming_open {
            return;
        }
        let lang = s.lang();
        let hidden_count = s.incoming.iter().filter(|u| s.ignored.contains(&u.transaction.id)).count();
        let rows: Vec<IncomingRow> = s
            .incoming
            .iter()
            .filter(|u| s.show_hidden || !s.ignored.contains(&u.transaction.id))
            .map(|u| {
                let tx = &u.transaction;
                let amount = i18n::money(&lang, tx.amount.hellers());
                let who = tx
                    .counterparty_name
                    .clone()
                    .or_else(|| tx.counterparty_account.clone())
                    .unwrap_or_else(|| "—".into());
                let vs = tx.variable_symbol.clone().unwrap_or_default();
                let reason = match u.reason {
                    UnmatchedReason::NoVariableSymbol => i18n::t(&lang, "incoming.no_vs"),
                    UnmatchedReason::UnknownVariableSymbol => i18n::tf(&lang, "incoming.unknown_vs", &[("vs", &vs)]),
                    UnmatchedReason::OutsideDateWindow => i18n::tf(&lang, "incoming.outside_window", &[("vs", &vs)]),
                    UnmatchedReason::Duplicate => i18n::tf(&lang, "incoming.duplicate", &[("vs", &vs)]),
                    UnmatchedReason::ForeignCurrency => String::new(),
                };
                IncomingRow {
                    id: tx.id.as_str().into(),
                    date: i18n::date(&lang, tx.date).into(),
                    confirm: i18n::tf(&lang, "incoming.confirm", &[("amount", &amount), ("who", &who)]).into(),
                    amount: amount.into(),
                    who: who.into(),
                    note: tx.message.clone().unwrap_or_default().into(),
                    reason: reason.into(),
                    hidden: s.ignored.contains(&tx.id),
                }
            })
            .collect();
        let status = match &s.incoming_status {
            Some(msg) => msg.clone(),
            None if s.incoming_loaded && rows.is_empty() => i18n::t(&lang, "incoming.empty"),
            None => String::new(),
        };
        update_model(&self.incoming_rows, rows);
        api.set_incoming_hidden_label(
            i18n::tf(&lang, "incoming.show_hidden", &[("n", &hidden_count.to_string())]).into(),
        );
        api.set_incoming_show_hidden(s.show_hidden);

        let wait = s.bank.as_ref().map_or(0, |b| b.wait_secs());
        let running = s.bank.as_ref().is_some_and(|b| b.running);
        api.set_incoming_status(status.into());
        api.set_incoming_loading(s.incoming_loading);
        api.set_incoming_load_enabled(!running && wait == 0);
        api.set_incoming_load_label(
            if wait > 0 {
                i18n::tf(&lang, "incoming.load_in", &[("s", &wait.to_string())])
            } else {
                i18n::t(&lang, "incoming.load")
            }
            .into(),
        );
    }
}
