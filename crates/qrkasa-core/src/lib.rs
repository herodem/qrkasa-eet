//! # qrkasa-core
//!
//! UI-independent core of the **QR Kasa EET** point-of-sale app:
//!
//! * [`p12`] – loads the cash-register certificate from a `.p12` file, including the
//!   legacy 3DES/RC2 format issued by the Czech EET certification authority,
//! * [`eet`] – builds and signs EET 2.0 sales messages, sends them, parses responses,
//! * [`spayd`] – Czech "QR Platba" payment strings (SPAYD) and account → IBAN conversion,
//! * [`bank`] – bank-independent transaction model and the [`bank::BankProvider`] trait,
//! * [`fio`] – Fio bank implementation of `BankProvider`,
//! * [`matching`] – matches bank payments to receipts by variable symbol.
//!
//! The UIs (Flutter via `flutter_rust_bridge`, Slint directly) call into this crate.
//!
//! ## Localisation
//! All human-readable texts in this crate are English and meant for logs/developers.
//! Every [`Error`] also carries a stable machine-readable [`Error::code`] that the UI
//! maps to localised text (Czech by default).

pub mod amount;
pub mod bank;
mod der;
pub mod eet;
pub mod error;
pub mod fio;
pub mod matching;
pub mod p12;
pub mod spayd;
mod xml;

pub use amount::Amount;
pub use error::{Error, Result};
