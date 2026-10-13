//! Export and import of the app's data as one file: a copy of the database (`db.rs`) with
//! the receipts, the hidden bank payments and the settings. The certificate and the secrets
//! are not in it – they are set up again on another device, which also gets its own
//! register ID. Older versions exported JSON; such files can still be imported.

use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::model::Receipt;

const APP: &str = "qrkasa-eet";
const JSON_VERSION: u32 = 1;
const SQLITE_HEADER: &[u8] = b"SQLite format 3\0";

/// `qrkasa-eet-backup-2026-10-13.db`
pub fn file_name(now: DateTime<Utc>) -> String {
    format!("{APP}-backup-{}.db", now.with_timezone(&chrono_tz::Europe::Prague).format("%Y-%m-%d"))
}

/// What a backup file holds.
pub struct Restored {
    pub receipts: Vec<Receipt>,
    pub ignored: Vec<String>,
}

/// Reads a backup: a database copy, or the JSON of older versions. `tmp` is a scratch path
/// (the database is read from a file). Receipts without a register get the one the backup's
/// settings name, so a restored receipt that still has to be reported keeps its register.
pub fn read(bytes: &[u8], tmp: &Path) -> Result<Restored, String> {
    if bytes.starts_with(SQLITE_HEADER) {
        std::fs::write(tmp, bytes).map_err(|e| e.to_string())?;
        let result = Db::read_backup(tmp).map_err(|e| e.to_string());
        let _ = std::fs::remove_file(tmp);
        let (mut receipts, ignored, register) = result?;
        if let Some(register) = register {
            for r in &mut receipts {
                r.register_id.get_or_insert_with(|| register.clone());
            }
        }
        return Ok(Restored { receipts, ignored });
    }
    let backup = parse_json(bytes)?;
    Ok(Restored { receipts: backup.receipts, ignored: backup.ignored })
}

#[derive(Serialize, Deserialize)]
struct JsonBackup {
    app: String,
    version: u32,
    created_at: DateTime<Utc>,
    receipts: Vec<Receipt>,
    #[serde(default)]
    ignored: Vec<String>,
}

fn parse_json(bytes: &[u8]) -> Result<JsonBackup, String> {
    let backup: JsonBackup = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if backup.app != APP {
        return Err(format!("app `{}`", backup.app));
    }
    if backup.version > JSON_VERSION {
        return Err(format!("version {} (update the app)", backup.version));
    }
    Ok(backup)
}
