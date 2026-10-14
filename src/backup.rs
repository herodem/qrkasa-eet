//! Backup of the app's data into a file the user keeps.
//!
//! * One register: a copy of its database (`db.rs`) – the same file the app uses, so it can be
//!   put back by hand (replace `qrkasa.db` while the app is closed).
//! * All registers (with synchronisation): one SQLite file with a table of the registers – each
//!   with its complete database as a blob – and a readable table of all receipts, for an
//!   archive or the accountant. The receipts of the registers stay apart (column `register`).
//!
//! The certificate and the secrets are never in a backup. There is no import in the app:
//! restoring is a deliberate step done by hand, so nobody overwrites the data by mistake.

use std::path::Path;

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use serde::Serialize;

use crate::model::Receipt;

const APP: &str = "qrkasa-eet";

fn date(now: DateTime<Utc>) -> String {
    now.with_timezone(&chrono_tz::Europe::Prague).format("%Y-%m-%d").to_string()
}

/// `qrkasa-eet-backup-2026-10-14.db`
pub fn file_name(now: DateTime<Utc>) -> String {
    format!("{APP}-backup-{}.db", date(now))
}

/// `qrkasa-eet-Galaxy-A51-7K3Q-2026-10-14.db`
pub fn register_file_name(register: &str, now: DateTime<Utc>) -> String {
    let name: String =
        register.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    let name = name.trim_matches('-');
    let name = if name.is_empty() { "register" } else { name };
    format!("{APP}-{name}-{}.db", date(now))
}

/// One register in a backup of all registers.
pub struct Register {
    pub name: String,
    pub device_no: u32,
    pub own: bool,
    pub disconnected: bool,
    /// When it last synchronised (RFC 3339).
    pub last_seen: Option<String>,
    /// Its complete database file.
    pub data: Vec<u8>,
    pub receipts: Vec<Receipt>,
}

/// An enum as its serialised name (`"Paid"`, `"Qr"`…).
fn tag<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

/// The backup of all registers as file bytes; `tmp` is a scratch path (SQLite writes a file).
pub fn all_registers(registers: &[Register], tmp: &Path) -> Result<Vec<u8>, String> {
    let _ = std::fs::remove_file(tmp);
    let result = write_all(registers, tmp)
        .map_err(|e| e.to_string())
        .and_then(|()| std::fs::read(tmp).map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(tmp);
    result
}

fn write_all(registers: &[Register], path: &Path) -> rusqlite::Result<()> {
    let mut conn = Connection::open(path)?;
    conn.execute_batch(
        "CREATE TABLE registers (
            name TEXT NOT NULL,
            device_no INTEGER NOT NULL,
            this_device INTEGER NOT NULL,
            state TEXT NOT NULL,
            last_seen TEXT,
            database BLOB NOT NULL
        );
        CREATE TABLE receipts (
            register TEXT NOT NULL,
            no TEXT NOT NULL,
            created_at TEXT NOT NULL,
            amount_czk REAL NOT NULL,
            method TEXT NOT NULL,
            payment TEXT NOT NULL,
            eet TEXT NOT NULL,
            vs TEXT,
            data TEXT NOT NULL
        );",
    )?;
    let tx = conn.transaction()?;
    {
        let mut reg = tx.prepare("INSERT INTO registers VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
        let mut rec = tx.prepare("INSERT INTO receipts VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)")?;
        for r in registers {
            let state = if r.disconnected { "disconnected" } else { "active" };
            reg.execute(params![r.name, r.device_no, r.own, state, r.last_seen, r.data])?;
            for receipt in &r.receipts {
                rec.execute(params![
                    r.name,
                    receipt.no,
                    receipt.created_at.to_rfc3339(),
                    receipt.amount as f64 / 100.0,
                    tag(&receipt.method),
                    tag(&receipt.payment),
                    tag(&receipt.eet),
                    receipt.vs,
                    serde_json::to_string(receipt).unwrap_or_default(),
                ])?;
            }
        }
    }
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_file_names() {
        let now = DateTime::parse_from_rfc3339("2026-10-14T10:00:00Z").unwrap().with_timezone(&Utc);
        assert_eq!(register_file_name("Galaxy A51 7K3Q", now), "qrkasa-eet-Galaxy-A51-7K3Q-2026-10-14.db");
        assert_eq!(register_file_name("Pokladna č. 1", now), "qrkasa-eet-Pokladna-č--1-2026-10-14.db");
        assert_eq!(register_file_name("///", now), "qrkasa-eet-register-2026-10-14.db");
    }
}
