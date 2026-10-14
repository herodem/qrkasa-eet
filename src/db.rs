//! The local database (SQLite, `qrkasa.db` in the app's data folder): settings, receipts and
//! hidden bank payments. It works offline on every platform; synchronisation (Google Drive,
//! iCloud, a server) is built on top of it later.
//!
//! Each receipt is kept as a whole JSON document (`data`, the source of truth, so new fields
//! need no schema change) plus a few columns for sorting, filtering and inspecting it with any
//! SQLite browser. `updated_at` and `synced` prepare the ground for synchronisation.
//! The schema version lives in `PRAGMA user_version`; `migrate` brings older files up to date.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::Utc;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;

use crate::model::{Receipt, Settings};

/// Current schema version; raise it and add a step to `migrate` for every change.
pub const SCHEMA_VERSION: i32 = 3;

pub struct Db {
    conn: Connection,
    /// JSON of each receipt as last written – only receipts that changed are written again.
    saved: RefCell<HashMap<String, String>>,
}

impl Db {
    pub fn open(path: &Path) -> rusqlite::Result<Db> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        migrate(&conn)?;
        Ok(Db { conn, saved: RefCell::new(HashMap::new()) })
    }

    /// Nothing stored yet (a new installation, or the first start after the JSON files).
    pub fn is_empty(&self) -> rusqlite::Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT (SELECT COUNT(*) FROM settings) + (SELECT COUNT(*) FROM receipts)",
            [],
            |r| r.get(0),
        )?;
        Ok(n == 0)
    }

    // ------------------------------------------------------------ settings

    pub fn load_settings(&self) -> rusqlite::Result<Option<Settings>> {
        let data: Option<String> =
            self.conn.query_row("SELECT data FROM settings WHERE id = 1", [], |r| r.get(0)).optional()?;
        Ok(data.and_then(|d| parse("settings", &d)))
    }

    pub fn save_settings(&self, s: &Settings) -> rusqlite::Result<()> {
        let data = serde_json::to_string(s).unwrap_or_default();
        self.conn.execute(
            "INSERT INTO settings (id, data, updated_at) VALUES (1, ?1, ?2)
             ON CONFLICT (id) DO UPDATE SET data = excluded.data, updated_at = excluded.updated_at",
            params![data, now()],
        )?;
        Ok(())
    }

    // ------------------------------------------------------------ receipts

    /// All receipts, oldest first.
    pub fn load_receipts(&self) -> rusqlite::Result<Vec<Receipt>> {
        let mut stmt = self.conn.prepare("SELECT no, data FROM receipts ORDER BY created_at, no")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut saved = self.saved.borrow_mut();
        let mut list = Vec::new();
        for row in rows {
            let (no, data) = row?;
            if let Some(receipt) = parse::<Receipt>("receipt", &data) {
                saved.insert(no, data);
                list.push(receipt);
            }
        }
        Ok(list)
    }

    /// Writes the receipts that changed since they were loaded or last saved, in one
    /// transaction. Receipts are never deleted (a sale stays on record).
    pub fn save_receipts(&self, list: &[Receipt]) -> rusqlite::Result<()> {
        let mut saved = self.saved.borrow_mut();
        let changed: Vec<(&Receipt, String)> = list
            .iter()
            .filter_map(|r| {
                let data = serde_json::to_string(r).ok()?;
                (saved.get(&r.no) != Some(&data)).then_some((r, data))
            })
            .collect();
        if changed.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO receipts (no, register_id, created_at, amount, payment, eet, data, updated_at, synced, vs)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9)
                 ON CONFLICT (no) DO UPDATE SET
                    register_id = excluded.register_id, created_at = excluded.created_at,
                    amount = excluded.amount, payment = excluded.payment, eet = excluded.eet,
                    data = excluded.data, updated_at = excluded.updated_at, synced = 0, vs = excluded.vs",
            )?;
            let now = now();
            for (r, data) in &changed {
                stmt.execute(params![
                    r.no,
                    r.register_id,
                    r.created_at.to_rfc3339(),
                    r.amount,
                    tag(&r.payment),
                    tag(&r.eet),
                    data,
                    now,
                    r.vs(),
                ])?;
            }
        }
        tx.commit()?;
        for (r, data) in changed {
            saved.insert(r.no.clone(), data);
        }
        Ok(())
    }

    // ------------------------------------------------------------ synchronisation

    /// A consistent copy of the whole database in `path` (for uploading). Returns the time
    /// it was taken: changes up to then are in the copy (see [`Db::mark_synced`]).
    pub fn snapshot(&self, path: &Path) -> rusqlite::Result<String> {
        let taken = now();
        let _ = std::fs::remove_file(path);
        self.conn.execute("VACUUM INTO ?1", params![path.to_string_lossy()])?;
        Ok(taken)
    }

    /// Some receipt changed since the last upload.
    pub fn sync_pending(&self) -> rusqlite::Result<bool> {
        self.conn.query_row("SELECT EXISTS (SELECT 1 FROM receipts WHERE synced = 0)", [], |r| r.get(0))
    }

    /// The copy taken at `taken` was uploaded: what it contains is synchronised.
    pub fn mark_synced(&self, taken: &str) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE receipts SET synced = 1 WHERE synced = 0 AND updated_at <= ?1", params![taken])?;
        Ok(())
    }

    /// The receipts in another device's database file (read-only). A file written by a
    /// newer version of the app is skipped.
    pub fn read_foreign(path: &Path) -> rusqlite::Result<Vec<Receipt>> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            eprintln!("{} is from a newer version of the app, skipped", path.display());
            return Ok(Vec::new());
        }
        let mut stmt = conn.prepare("SELECT data FROM receipts ORDER BY created_at, no")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut list = Vec::new();
        for row in rows {
            if let Some(r) = parse::<Receipt>("receipt", &row?) {
                list.push(r);
            }
        }
        Ok(list)
    }

    /// Everything a backup file brings: receipts, hidden payments and the register ID of the
    /// device it came from (from its settings).
    pub fn read_backup(path: &Path) -> rusqlite::Result<(Vec<Receipt>, Vec<String>, Option<String>)> {
        let receipts = Db::read_foreign(path)?;
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        let mut stmt = conn.prepare("SELECT tx_id FROM hidden_payments")?;
        let ignored = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let settings: Option<String> =
            conn.query_row("SELECT data FROM settings WHERE id = 1", [], |r| r.get(0)).optional()?;
        let register = settings
            .and_then(|d| parse::<Settings>("settings", &d))
            .map(|s| s.register_id)
            .filter(|r| !r.is_empty());
        Ok((receipts, ignored, register))
    }

    /// Takes the receipts, hidden payments and history of another register's database file
    /// (`src`, downloaded) instead of the own ones – this device continues as that register.
    /// The settings stay this device's. Everything taken counts as not uploaded yet.
    pub fn replace_data_from(&self, src: &Path) -> rusqlite::Result<()> {
        // bring the file to the current schema first, so the tables match column by column
        drop(Db::open(src)?);
        self.conn.execute("ATTACH DATABASE ?1 AS src", params![src.to_string_lossy()])?;
        let result = (|| {
            let tx = self.conn.unchecked_transaction()?;
            for table in ["receipts", "hidden_payments", "register_log"] {
                tx.execute(&format!("DELETE FROM main.{table}"), [])?;
                tx.execute(&format!("INSERT INTO main.{table} SELECT * FROM src.{table}"), [])?;
            }
            tx.execute("UPDATE main.receipts SET synced = 0", [])?;
            tx.commit()
        })();
        let _ = self.conn.execute("DETACH DATABASE src", []);
        self.saved.borrow_mut().clear();
        result
    }

    /// Whether there is any receipt at all.
    pub fn has_receipts(&self) -> rusqlite::Result<bool> {
        self.conn.query_row("SELECT EXISTS (SELECT 1 FROM receipts)", [], |r| r.get(0))
    }

    // ------------------------------------------------------------ register history

    /// Notes an event of this register (connected on a device, disconnected…).
    pub fn add_log(&self, text: &str) -> rusqlite::Result<()> {
        self.conn.execute("INSERT INTO register_log (time, text) VALUES (?1, ?2)", params![now(), text])?;
        Ok(())
    }

    /// The last `n` events, newest first: (time RFC 3339, text).
    pub fn load_log(&self, n: usize) -> rusqlite::Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare("SELECT time, text FROM register_log ORDER BY id DESC LIMIT ?1")?;
        let rows = stmt.query_map(params![n as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }

    /// Developer mode only: removes a receipt for good (normally a sale stays on record).
    pub fn delete_receipt(&self, no: &str) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM receipts WHERE no = ?1", params![no])?;
        self.saved.borrow_mut().remove(no);
        Ok(())
    }

    /// Developer mode only: removes all receipts, hidden payments and the history (the
    /// settings stay).
    pub fn delete_all_data(&self) -> rusqlite::Result<()> {
        self.conn.execute_batch("DELETE FROM receipts; DELETE FROM hidden_payments; DELETE FROM register_log;")?;
        self.saved.borrow_mut().clear();
        Ok(())
    }

    // ------------------------------------------------------------ hidden bank payments

    pub fn load_hidden(&self) -> rusqlite::Result<HashSet<String>> {
        let mut stmt = self.conn.prepare("SELECT tx_id FROM hidden_payments")?;
        let ids = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<HashSet<_>>>()?;
        Ok(ids)
    }

    /// Makes the table match `ids`; payments hidden earlier keep their date.
    pub fn save_hidden(&self, ids: &HashSet<String>) -> rusqlite::Result<()> {
        let stored = self.load_hidden()?;
        let tx = self.conn.unchecked_transaction()?;
        for id in stored.difference(ids) {
            tx.execute("DELETE FROM hidden_payments WHERE tx_id = ?1", params![id])?;
        }
        let now = now();
        for id in ids.difference(&stored) {
            tx.execute("INSERT INTO hidden_payments (tx_id, hidden_at) VALUES (?1, ?2)", params![id, now])?;
        }
        tx.commit()
    }
}

fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > SCHEMA_VERSION {
        // written by a newer version of the app: do not touch it
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
            Some(format!("database schema {version} is newer than this app ({SCHEMA_VERSION}); update the app")),
        ));
    }
    if version < 1 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE settings (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 data TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE receipts (
                 no TEXT PRIMARY KEY,
                 register_id TEXT,
                 created_at TEXT NOT NULL,
                 amount INTEGER NOT NULL,
                 payment TEXT NOT NULL,
                 eet TEXT NOT NULL,
                 data TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 synced INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX receipts_created_at ON receipts (created_at);
             CREATE TABLE hidden_payments (
                 tx_id TEXT PRIMARY KEY,
                 hidden_at TEXT NOT NULL
             );
             PRAGMA user_version = 1;
             COMMIT;",
        )?;
    }
    if version < 2 {
        // the variable symbol, indexed: is a symbol still taken by a recent payment?
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE receipts ADD COLUMN vs TEXT;
             UPDATE receipts SET vs = json_extract(data, '$.vs');
             UPDATE receipts SET vs = no WHERE vs IS NULL;
             CREATE INDEX receipts_vs ON receipts (vs);
             PRAGMA user_version = 2;
             COMMIT;",
        )?;
    }
    if version < 3 {
        // history of the register: on which device it ran, who disconnected it
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE register_log (
                 id INTEGER PRIMARY KEY,
                 time TEXT NOT NULL,
                 text TEXT NOT NULL
             );
             PRAGMA user_version = 3;
             COMMIT;",
        )?;
    }
    // future changes: `if version < 4 { … PRAGMA user_version = 4; }`
    Ok(())
}

fn now() -> String {
    Utc::now().to_rfc3339()
}

/// An enum's serde name (`"paid"`, `"ok"`…), for the readable columns.
fn tag<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

fn parse<T: serde::de::DeserializeOwned>(what: &str, data: &str) -> Option<T> {
    match serde_json::from_str(data) {
        Ok(v) => Some(v),
        Err(e) => {
            eprintln!("cannot read a stored {what}: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EetState, Method, PaymentState};

    fn receipt(no: &str) -> Receipt {
        serde_json::from_value(serde_json::json!({
            "no": no, "amount": 80000, "method": "cash", "created_at": "2026-10-12T10:00:00Z",
            "payment": "paid", "eet": "pending"
        }))
        .unwrap()
    }

    #[test]
    fn receipts_round_trip_and_only_changes_are_written() {
        let dir = std::env::temp_dir().join(format!("qrkasa-db-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        let _ = std::fs::remove_file(&path);

        let db = Db::open(&path).unwrap();
        assert!(db.is_empty().unwrap());
        let mut list = vec![receipt("2610120001"), receipt("2610120002")];
        db.save_receipts(&list).unwrap();

        list[1].eet = EetState::Ok;
        db.save_receipts(&list).unwrap();
        let changed: i64 =
            db.conn.query_row("SELECT COUNT(*) FROM receipts WHERE eet = 'ok'", [], |r| r.get(0)).unwrap();
        assert_eq!(changed, 1);

        let again = Db::open(&path).unwrap().load_receipts().unwrap();
        assert_eq!(again.len(), 2);
        assert_eq!(again[1].eet, EetState::Ok);
        assert_eq!(again[0].method, Method::Cash);
        assert_eq!(again[0].payment, PaymentState::Paid);

        let mut hidden: HashSet<String> = ["a".to_string(), "b".to_string()].into();
        db.save_hidden(&hidden).unwrap();
        hidden.remove("a");
        db.save_hidden(&hidden).unwrap();
        assert_eq!(db.load_hidden().unwrap(), hidden);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
