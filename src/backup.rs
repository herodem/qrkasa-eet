//! Backup of the app's data: the receipts and the hidden bank payments, as one JSON file.
//! Settings, the certificate and the secrets are not part of it – they are entered again
//! on the new device, which also gets its own register ID.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::Receipt;

const APP: &str = "qrkasa-eet";
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
pub struct Backup {
    pub app: String,
    pub version: u32,
    pub created_at: DateTime<Utc>,
    pub receipts: Vec<Receipt>,
    #[serde(default)]
    pub ignored: Vec<String>,
}

/// `qrkasa-eet-backup-2026-10-11.json`
pub fn file_name(now: DateTime<Utc>) -> String {
    format!("{APP}-backup-{}.json", now.with_timezone(&chrono_tz::Europe::Prague).format("%Y-%m-%d"))
}

/// Every receipt carries the register it was issued by, so a restored one that still has
/// to be reported goes to EET under its own register.
pub fn export(receipts: &[Receipt], ignored: Vec<String>, register_id: &str) -> Vec<u8> {
    let receipts = receipts
        .iter()
        .cloned()
        .map(|mut r| {
            r.register_id.get_or_insert_with(|| register_id.to_string());
            r
        })
        .collect();
    let backup = Backup { app: APP.into(), version: VERSION, created_at: Utc::now(), receipts, ignored };
    serde_json::to_vec_pretty(&backup).unwrap_or_default()
}

pub fn parse(bytes: &[u8]) -> Result<Backup, String> {
    let backup: Backup = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if backup.app != APP {
        return Err(format!("app `{}`", backup.app));
    }
    if backup.version > VERSION {
        return Err(format!("version {} (update the app)", backup.version));
    }
    Ok(backup)
}
