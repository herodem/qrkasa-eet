//! Bank-independent layer: a common transaction model and the [`BankProvider`] trait.
//!
//! Each bank lives in its own module (currently [`crate::fio`]) and converts its API
//! response into [`Transaction`]. Payment matching and the UI only work with this module,
//! so adding a bank means: implement `BankProvider`, add a [`BankConfig`] variant.
//!
//! Candidates with a simple per-customer token API: Moneta (token from internet
//! banking), Air Bank (OAuth2), KB / Raiffeisen / Česká spořitelna (business APIs), or
//! any bank through a PSD2 aggregator.

use std::time::Duration;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::amount::Amount;
use crate::error::Result;

/// One account movement, in a bank-independent shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transaction {
    /// Identifier unique within the bank account (bank-specific format, kept as text).
    pub id: String,
    /// Booking date.
    pub date: NaiveDate,
    /// Positive = incoming.
    pub amount: Amount,
    pub currency: String,
    /// Variable symbol without leading zeros, if any (see [`normalize_vs`]).
    pub variable_symbol: Option<String>,
    pub counterparty_account: Option<String>,
    pub counterparty_name: Option<String>,
    pub message: Option<String>,
    /// Bank's own description of the movement type, for display only.
    pub kind: Option<String>,
}

/// Strips leading zeros so that `0157` and `157` compare equal; empty or non-numeric → `None`.
pub fn normalize_vs(vs: &str) -> Option<String> {
    let t = vs.trim().trim_start_matches('0');
    (!t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())).then(|| t.to_string())
}

/// A connection to one bank account that can list movements.
pub trait BankProvider: Send {
    /// Stable identifier, e.g. `"fio"` (used in settings and for localisation keys).
    fn id(&self) -> &'static str;

    /// Minimum delay between two requests imposed by the bank.
    fn min_request_interval(&self) -> Duration;

    /// Seconds until the next request is allowed (0 = now). The UI shows a countdown.
    fn wait_secs(&self) -> u64;

    /// Movements booked between two dates, inclusive.
    fn transactions(&mut self, from: NaiveDate, to: NaiveDate) -> Result<Vec<Transaction>>;
}

/// Persistable bank settings. Secrets (tokens) should be stored in the platform keystore;
/// this type is what the app reads back from it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "bank", rename_all = "snake_case")]
pub enum BankConfig {
    Fio { token: String },
}

impl std::fmt::Debug for BankConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BankConfig::Fio { .. } => f.write_str("Fio { token: <hidden> }"),
        }
    }
}

impl BankConfig {
    /// Creates a provider for these settings.
    pub fn connect(&self) -> Box<dyn BankProvider> {
        match self {
            BankConfig::Fio { token } => Box::new(crate::fio::FioClient::new(token.clone())),
        }
    }

    /// Identifiers of all supported banks (for the settings screen).
    pub fn supported() -> &'static [&'static str] {
        &["fio"]
    }
}

/// Simple rate-limit bookkeeping shared by providers.
#[derive(Debug, Default)]
pub(crate) struct RateLimit {
    last: Option<std::time::Instant>,
}

impl RateLimit {
    pub fn wait_secs(&self, interval: Duration) -> u64 {
        match self.last {
            Some(t) => interval.saturating_sub(t.elapsed()).as_secs_f64().ceil() as u64,
            None => 0,
        }
    }

    pub fn mark(&mut self) {
        self.last = Some(std::time::Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vs_normalisation() {
        assert_eq!(normalize_vs("000157").as_deref(), Some("157"));
        assert_eq!(normalize_vs("0"), None);
        assert_eq!(normalize_vs(" "), None);
        assert_eq!(normalize_vs("12a"), None);
    }

    #[test]
    fn config_roundtrip_and_hidden_token() {
        let c = BankConfig::Fio { token: "SECRET".into() };
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(json, r#"{"bank":"fio","token":"SECRET"}"#);
        assert!(!format!("{c:?}").contains("SECRET"));
        let back: BankConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.connect().id(), "fio");
    }

    #[test]
    fn rate_limit() {
        let mut r = RateLimit::default();
        assert_eq!(r.wait_secs(Duration::from_secs(30)), 0);
        r.mark();
        assert_eq!(r.wait_secs(Duration::from_secs(30)), 30);
    }
}
