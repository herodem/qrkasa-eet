//! Persistent data (stored as JSON in the app's data folder).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Qr,
    Cash,
}

impl Method {
    pub fn key(self) -> &'static str {
        match self {
            Method::Qr => "method.qr",
            Method::Cash => "method.cash",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentState {
    /// QR shown, money not seen yet.
    Pending,
    /// Confirmed by the bank (or cash).
    Paid,
    /// Confirmed by hand without the bank; a later bank check upgrades it to `Paid`.
    Manual,
    Underpaid,
    Cancelled,
}

impl PaymentState {
    pub fn key(self) -> &'static str {
        match self {
            PaymentState::Pending => "payment.pending",
            PaymentState::Paid => "payment.paid",
            PaymentState::Manual => "payment.manual",
            PaymentState::Underpaid => "payment.underpaid",
            PaymentState::Cancelled => "payment.cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EetState {
    Pending,
    Sending,
    Ok,
    Error,
    /// EET switched off in the settings when the receipt was created.
    Off,
    /// Cancelled receipt – nothing to report.
    NotNeeded,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Receipt {
    /// Receipt number, reported to EET; unique for ever: `YYYYMMDD-device-sequence`
    /// (`20261012-000-0003`). Receipts of older versions have `YYMMDD` + sequence.
    pub no: String,
    /// Variable symbol of the QR payment (see `vs.rs`); `None` for older receipts, whose
    /// number was the symbol, and for receipts without a QR code.
    #[serde(default)]
    pub vs: Option<String>,
    /// Hellers.
    pub amount: i64,
    pub method: Method,
    pub created_at: DateTime<Utc>,
    pub payment: PaymentState,
    /// Hellers confirmed by the bank (cash: the amount).
    #[serde(default)]
    pub received: i64,
    #[serde(default)]
    pub tip: i64,
    #[serde(default)]
    pub transaction_ids: Vec<String>,
    pub eet: EetState,
    #[serde(default)]
    pub pok: Option<String>,
    #[serde(default)]
    pub eet_test: bool,
    #[serde(default)]
    pub eet_error: Option<String>,
    /// At least one send was attempted – later sends use `prvni_zaslani=false`.
    #[serde(default)]
    pub eet_attempted: bool,
    /// When a bank payment was registered as this receipt (it may be days after `created_at`,
    /// which is when the money arrived).
    #[serde(default)]
    pub registered_at: Option<DateTime<Utc>>,
    /// Who paid, from the bank statement (QR payments confirmed by the bank).
    #[serde(default)]
    pub payer_name: Option<String>,
    #[serde(default)]
    pub payer_account: Option<String>,
    /// This receipt returns the money of receipt `refund_of` (negative amount).
    #[serde(default)]
    pub refund_of: Option<String>,
    /// The money of this receipt was returned by receipt `refunded_by`.
    #[serde(default)]
    pub refunded_by: Option<String>,
    /// Register (`id_pokl`) that issued the receipt; `None` = the current one (older data).
    #[serde(default)]
    pub register_id: Option<String>,
}

impl Receipt {
    /// Registered later than the day of the payment.
    pub fn registered_later(&self) -> Option<DateTime<Utc>> {
        let tz = chrono_tz::Europe::Prague;
        self.registered_at
            .filter(|r| r.with_timezone(&tz).date_naive() != self.created_at.with_timezone(&tz).date_naive())
    }
}

impl Receipt {
    /// The variable symbol the payment carries.
    pub fn vs(&self) -> &str {
        self.vs.as_deref().unwrap_or(&self.no)
    }

    pub fn is_paid(&self) -> bool {
        matches!(self.payment, PaymentState::Paid | PaymentState::Manual)
    }

    /// QR receipt whose money the bank has not fully confirmed yet.
    pub fn awaits_bank(&self) -> bool {
        self.method == Method::Qr
            && matches!(self.payment, PaymentState::Pending | PaymentState::Manual | PaymentState::Underpaid)
    }

    /// A paid sale whose money has not been returned yet.
    pub fn can_refund(&self) -> bool {
        self.is_paid() && self.amount > 0 && self.refund_of.is_none() && self.refunded_by.is_none()
    }

    /// Text key for the payment state; cash is "paid in cash", not "confirmed by bank".
    pub fn payment_key(&self) -> &'static str {
        if self.refund_of.is_some() {
            "payment.refund"
        } else if self.refunded_by.is_some() {
            "payment.refunded"
        } else if self.method == Method::Cash && self.payment == PaymentState::Paid && self.amount < 0 {
            "payment.payout"
        } else if self.method == Method::Cash && self.payment == PaymentState::Paid {
            "payment.cash"
        } else {
            self.payment.key()
        }
    }

    pub fn can_resend(&self) -> bool {
        self.is_paid() && matches!(self.eet, EetState::Error | EetState::Pending)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: String,
    pub eet_enabled: bool,
    pub eic: String,
    /// Registration unit (`id_jednotky`) assigned by the tax office; 0 = not filled in yet.
    pub unit_id: u32,
    /// This device's register ID; generated on the first start (see `device.rs`).
    pub register_id: String,
    /// Template of the QR payments' variable symbol (see `vs.rs`).
    pub vs_template: String,
    /// This device's number among the devices sharing the data (`Z` in the template).
    pub device_no: u32,
    /// Stable random ID of this installation (names its file in the shared storage).
    pub install_id: String,
    /// Where the data is synchronised: "" (nowhere) or "gdrive".
    pub sync: String,
    /// When this device joined the synchronisation (RFC 3339).
    pub sync_joined: String,
    /// Home list filter: "" all registers, "self" this one, otherwise another register's ID.
    pub register_filter: String,
    /// Android: this installation has its marker outside the system backup (see
    /// `android::check_marker`); settings with it but no marker were restored from a backup.
    pub backup_marker: bool,
    /// This installation, never handed over (unlike `install_id`, which moves with the
    /// register): marks it as the writer of its file in the synchronisation.
    pub instance_id: String,
    pub production: bool,
    /// `prefix-number/bank` or IBAN.
    pub account: String,
    pub recipient: String,
    /// Certificate expiry as stored in it (`YYMMDDhhmmssZ`).
    pub cert_not_after: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: "cs".into(),
            eet_enabled: true,
            eic: String::new(),
            unit_id: 0,
            register_id: String::new(),
            vs_template: "RRMMDDPPPP".into(),
            device_no: 0,
            install_id: String::new(),
            sync: String::new(),
            sync_joined: String::new(),
            register_filter: String::new(),
            backup_marker: false,
            instance_id: String::new(),
            production: false,
            account: String::new(),
            recipient: String::new(),
            cert_not_after: None,
        }
    }
}
