//! Synchronisation of the data between the devices of one user.
//!
//! Every device keeps its own SQLite database (`db.rs`) and is its only writer. The
//! synchronisation copies it to a shared storage as one file per device
//! (`device-<install id>.db`) and downloads the other devices' files, which the app then
//! shows read-only next to its own receipts. Because every file has a single writer, two
//! devices can never overwrite each other's data.
//!
//! A device's file belongs to a register (its name is stored with the file). A register can
//! be *disconnected* from another device (lost phone): its file stays, everyone still sees its
//! receipts, and the device stops synchronising when it finds out. A device can then continue
//! *as* a disconnected register ([`switch`]): it takes that register's data and file over.
//! The installation writing a file is stored with it too, so the old device – if it shows up
//! again – never writes into a file someone else took over.
//!
//! The storage is behind [`SyncBackend`]; Google Drive (the app's hidden folder in the user's
//! own Drive) is the first one, iCloud and a server can follow. A run ([`run`]) is plain
//! blocking code meant for a background thread.

pub mod gdrive;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;

/// A file in the shared storage.
#[derive(Debug, Clone)]
pub struct RemoteFile {
    pub id: String,
    pub name: String,
    /// Content checksum; a file is downloaded again only when it changed.
    pub md5: Option<String>,
    /// Small key/value data stored with the file (device number, name…), listed without
    /// downloading the file.
    pub props: HashMap<String, String>,
}

/// A shared storage for the devices' database files.
pub trait SyncBackend {
    fn list(&mut self) -> Result<Vec<RemoteFile>, SyncError>;
    /// Creates the file (`existing` = `None`) or replaces its content and properties.
    fn upload(
        &mut self,
        existing: Option<&str>,
        name: &str,
        props: &HashMap<String, String>,
        data: &[u8],
    ) -> Result<RemoteFile, SyncError>;
    fn download(&mut self, id: &str) -> Result<Vec<u8>, SyncError>;
    fn delete(&mut self, id: &str) -> Result<(), SyncError>;
    /// Changes only the given properties of a file (others stay).
    fn set_props(&mut self, id: &str, props: &HashMap<String, String>) -> Result<(), SyncError>;
    /// The account the data belongs to (shown in the settings), if the storage tells.
    fn account(&mut self) -> Option<String>;
}

#[derive(Debug, Clone)]
pub enum SyncError {
    /// The sign-in is no longer valid (revoked, expired): sign in again.
    Auth(String),
    /// Anything else (network, storage full…): try again later.
    Other(String),
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncError::Auth(e) | SyncError::Other(e) => f.write_str(e),
        }
    }
}

/// One device taking part, as listed in the storage.
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub file_id: String,
    pub file_name: String,
    /// Its register ID (e.g. `Galaxy A51 7K3Q`).
    pub name: String,
    pub device_no: u32,
    /// When it last uploaded its data (RFC 3339).
    pub last_seen: Option<String>,
    pub own: bool,
    /// Disconnected: by which device and when (RFC 3339).
    pub disconnected: Option<(String, String)>,
}

/// What a run needs from the app.
pub struct Job {
    pub refresh_token: String,
    pub install_id: String,
    /// This installation (never handed over): the writer of the own file.
    pub instance: String,
    /// The user just signed in: a disconnected own register is connected again.
    pub claim: bool,
    pub register_id: String,
    /// When this device joined (RFC 3339) – decides who keeps a device number both claim.
    pub joined: String,
    pub device_no: u32,
    /// The own database (a consistent copy) and whether it has changes not uploaded yet.
    pub snapshot: Vec<u8>,
    pub pending: bool,
    /// Folder for the other devices' files.
    pub dir: PathBuf,
}

/// What a run found out.
pub struct Outcome {
    /// This device's number; differs from the job's when it had to change.
    pub device_no: u32,
    pub uploaded: bool,
    pub devices: Vec<Device>,
    pub account: Option<String>,
    /// The run stopped before touching anything: this device may not write its file.
    pub stopped: Option<Stop>,
    /// Another active (not disconnected) register has the same name as this one.
    pub name_clash: bool,
}

/// Why a device stops synchronising.
#[derive(Debug, Clone, PartialEq)]
pub enum Stop {
    /// Another device disconnected this register: by whom, when (RFC 3339).
    Disconnected { by: String, at: String },
    /// Another installation continues as this register.
    Taken,
}

const PROP_NO: &str = "device_no";
const PROP_NAME: &str = "name";
const PROP_JOINED: &str = "joined";
const PROP_SEEN: &str = "last_seen";
const PROP_SCHEMA: &str = "schema";
const PROP_STATE: &str = "state";
const PROP_BY: &str = "disconnected_by";
const PROP_AT: &str = "disconnected_at";
const PROP_INSTANCE: &str = "instance";
const STATE_DISCONNECTED: &str = "disconnected";

pub fn own_file_name(install_id: &str) -> String {
    format!("device-{install_id}.db")
}

fn is_device_file(name: &str) -> bool {
    name.starts_with("device-") && name.ends_with(".db")
}

/// One synchronisation: upload the own database when it changed, download the others that
/// changed, drop local copies of devices that were removed.
pub fn run(backend: &mut dyn SyncBackend, job: &Job) -> Result<Outcome, SyncError> {
    let files: Vec<RemoteFile> = backend.list()?.into_iter().filter(|f| is_device_file(&f.name)).collect();
    let own_name = own_file_name(&job.install_id);
    let own = files.iter().find(|f| f.name == own_name);
    let others: Vec<&RemoteFile> = files.iter().filter(|f| f.name != own_name).collect();

    // may this installation write its file?
    if let Some(f) = own {
        let prop = |k: &str| f.props.get(k).cloned().unwrap_or_default();
        let writer = prop(PROP_INSTANCE);
        let stop = if !writer.is_empty() && writer != job.instance {
            Some(Stop::Taken)
        } else if prop(PROP_STATE) == STATE_DISCONNECTED && !job.claim {
            Some(Stop::Disconnected { by: prop(PROP_BY), at: prop(PROP_AT) })
        } else {
            None
        };
        if stop.is_some() {
            return Ok(Outcome {
                device_no: job.device_no,
                uploaded: false,
                devices: Vec::new(),
                account: None,
                stopped: stop,
                name_clash: false,
            });
        }
    }

    // the device number: keep it unless a device that joined earlier has it
    let number = |f: &RemoteFile| f.props.get(PROP_NO).and_then(|n| n.parse::<u32>().ok());
    let earlier = |f: &RemoteFile| {
        let joined = f.props.get(PROP_JOINED).map(String::as_str).unwrap_or("");
        (joined, f.name.as_str()) < (job.joined.as_str(), own_name.as_str())
    };
    let clash = others.iter().any(|&f| number(f) == Some(job.device_no) && earlier(f));
    let device_no = if clash {
        let used: Vec<u32> = others.iter().filter_map(|&f| number(f)).collect();
        (0..).find(|n| !used.contains(n)).unwrap_or(0)
    } else {
        job.device_no
    };

    let now = Utc::now().to_rfc3339();
    let reclaim = own.is_some_and(|f| {
        f.props.get(PROP_INSTANCE) != Some(&job.instance)
            || f.props.get(PROP_STATE).map(String::as_str) == Some(STATE_DISCONNECTED)
    });
    let needs_upload = job.pending || reclaim || own.is_none() || own.and_then(|f| number(f)) != Some(device_no);
    let mut own_entry = own.cloned();
    if needs_upload {
        let props = HashMap::from([
            (PROP_NO.to_string(), device_no.to_string()),
            (PROP_NAME.to_string(), job.register_id.clone()),
            (PROP_JOINED.to_string(), job.joined.clone()),
            (PROP_SEEN.to_string(), now.clone()),
            (PROP_SCHEMA.to_string(), crate::db::SCHEMA_VERSION.to_string()),
            (PROP_INSTANCE.to_string(), job.instance.clone()),
            (PROP_STATE.to_string(), String::new()),
            (PROP_BY.to_string(), String::new()),
            (PROP_AT.to_string(), String::new()),
        ]);
        own_entry = Some(backend.upload(own.map(|f| f.id.as_str()), &own_name, &props, &job.snapshot)?);
    }

    // the other devices' files: download the changed ones
    fs::create_dir_all(&job.dir).map_err(|e| SyncError::Other(e.to_string()))?;
    for f in &others {
        let path = job.dir.join(&f.name);
        let md5_path = job.dir.join(format!("{}.md5", f.name));
        let known = fs::read_to_string(&md5_path).ok();
        if path.exists() && f.md5.is_some() && known.as_deref() == f.md5.as_deref() {
            continue;
        }
        let data = backend.download(&f.id)?;
        write_file(&path, &data)?;
        write_file(&md5_path, f.md5.clone().unwrap_or_default().as_bytes())?;
    }
    remove_stale(&job.dir, &others);

    let mut devices: Vec<Device> = others
        .iter()
        .map(|&f| Device {
            file_id: f.id.clone(),
            file_name: f.name.clone(),
            name: f.props.get(PROP_NAME).cloned().unwrap_or_else(|| f.name.clone()),
            device_no: number(f).unwrap_or(0),
            last_seen: f.props.get(PROP_SEEN).cloned(),
            own: false,
            disconnected: disconnected(f),
        })
        .collect();
    if let Some(f) = &own_entry {
        devices.push(Device {
            file_id: f.id.clone(),
            file_name: f.name.clone(),
            name: job.register_id.clone(),
            device_no,
            last_seen: f.props.get(PROP_SEEN).cloned().or(Some(now)),
            own: true,
            disconnected: None,
        });
    }
    devices.sort_by_key(|d| d.device_no);
    let name_clash = devices.iter().any(|d| !d.own && d.disconnected.is_none() && d.name == job.register_id);
    Ok(Outcome { device_no, uploaded: needs_upload, devices, account: backend.account(), stopped: None, name_clash })
}

fn disconnected(f: &RemoteFile) -> Option<(String, String)> {
    (f.props.get(PROP_STATE).map(String::as_str) == Some(STATE_DISCONNECTED)).then(|| {
        (f.props.get(PROP_BY).cloned().unwrap_or_default(), f.props.get(PROP_AT).cloned().unwrap_or_default())
    })
}

fn disconnect_props(by: &str) -> HashMap<String, String> {
    HashMap::from([
        (PROP_STATE.to_string(), STATE_DISCONNECTED.to_string()),
        (PROP_BY.to_string(), by.to_string()),
        (PROP_AT.to_string(), Utc::now().to_rfc3339()),
    ])
}

/// Disconnects another device's register (lost, broken): its file and receipts stay, the
/// device stops synchronising when it finds out. `by` = this device's name.
pub fn disconnect(backend: &mut dyn SyncBackend, file_id: &str, by: &str) -> Result<(), SyncError> {
    backend.set_props(file_id, &disconnect_props(by))
}

/// What continuing as another register brings: its file and its database.
pub struct Switched {
    pub file: RemoteFile,
    pub data: Vec<u8>,
    /// Who disconnected it and when.
    pub disconnected: Option<(String, String)>,
}

/// Continue as the disconnected register `target` (its name): downloads its database and
/// becomes its writer, and disconnects the own register – or deletes the own file when it
/// holds no receipts (a new installation). The caller then takes the data over and uploads as
/// that register.
pub fn switch(
    backend: &mut dyn SyncBackend,
    install_id: &str,
    instance: &str,
    own_empty: bool,
    target: &str,
    by: &str,
) -> Result<Switched, SyncError> {
    let files: Vec<RemoteFile> = backend.list()?.into_iter().filter(|f| is_device_file(&f.name)).collect();
    let own_name = own_file_name(install_id);
    let file = files
        .iter()
        .find(|f| f.name != own_name && f.props.get(PROP_NAME).map(String::as_str) == Some(target))
        .cloned()
        .ok_or_else(|| SyncError::Other(format!("{target}: not found")))?;
    let Some(disconnected) = disconnected(&file) else {
        return Err(SyncError::Other(format!("{target}: still active")));
    };
    let data = backend.download(&file.id)?;
    // from now on this installation is the register's writer (the old device stops for good)
    let claim = HashMap::from([
        (PROP_INSTANCE.to_string(), instance.to_string()),
        (PROP_STATE.to_string(), String::new()),
    ]);
    backend.set_props(&file.id, &claim)?;
    if let Some(own) = files.iter().find(|f| f.name == own_name) {
        if own_empty {
            backend.delete(&own.id)?;
        } else {
            backend.set_props(&own.id, &disconnect_props(by))?;
        }
    }
    Ok(Switched { file, data, disconnected: Some(disconnected) })
}

/// The install ID of a device file (`device-<id>.db`).
pub fn install_id_of(file_name: &str) -> Option<&str> {
    file_name.strip_prefix("device-")?.strip_suffix(".db")
}

/// The device number and join time stored with a file.
pub fn number_and_joined(f: &RemoteFile) -> (u32, String) {
    (
        f.props.get(PROP_NO).and_then(|n| n.parse().ok()).unwrap_or(0),
        f.props.get(PROP_JOINED).cloned().unwrap_or_default(),
    )
}

fn write_file(path: &Path, data: &[u8]) -> Result<(), SyncError> {
    let tmp = path.with_extension("part");
    fs::write(&tmp, data).and_then(|_| fs::rename(&tmp, path)).map_err(|e| SyncError::Other(e.to_string()))
}

/// Local copies of devices no longer in the storage.
fn remove_stale(dir: &Path, others: &[&RemoteFile]) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let base = name.trim_end_matches(".md5");
        if is_device_file(base) && !others.iter().any(|f| f.name == base) {
            let _ = fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The storage in memory.
    #[derive(Default)]
    struct Memory {
        files: Vec<(RemoteFile, Vec<u8>)>,
        downloads: usize,
    }

    impl SyncBackend for Memory {
        fn list(&mut self) -> Result<Vec<RemoteFile>, SyncError> {
            Ok(self.files.iter().map(|(f, _)| f.clone()).collect())
        }
        fn upload(
            &mut self,
            existing: Option<&str>,
            name: &str,
            props: &HashMap<String, String>,
            data: &[u8],
        ) -> Result<RemoteFile, SyncError> {
            let md5 = Some(format!("{}-{}", data.len(), data.first().copied().unwrap_or(0)));
            let id = existing.map(str::to_string).unwrap_or_else(|| format!("id{}", self.files.len()));
            self.files.retain(|(f, _)| f.id != id);
            let f = RemoteFile { id, name: name.into(), md5, props: props.clone() };
            self.files.push((f.clone(), data.to_vec()));
            Ok(f)
        }
        fn download(&mut self, id: &str) -> Result<Vec<u8>, SyncError> {
            self.downloads += 1;
            Ok(self.files.iter().find(|(f, _)| f.id == id).map(|(_, d)| d.clone()).unwrap_or_default())
        }
        fn delete(&mut self, id: &str) -> Result<(), SyncError> {
            self.files.retain(|(f, _)| f.id != id);
            Ok(())
        }
        fn set_props(&mut self, id: &str, props: &HashMap<String, String>) -> Result<(), SyncError> {
            for (f, _) in &mut self.files {
                if f.id == id {
                    f.props.extend(props.clone());
                }
            }
            Ok(())
        }
        fn account(&mut self) -> Option<String> {
            None
        }
    }

    fn job(id: &str, joined: &str, no: u32, dir: &Path) -> Job {
        Job {
            refresh_token: String::new(),
            install_id: id.into(),
            instance: format!("inst-{id}"),
            claim: false,
            register_id: format!("Phone {id}"),
            joined: joined.into(),
            device_no: no,
            snapshot: vec![1, 2, 3],
            pending: true,
            dir: dir.join(id),
        }
    }

    #[test]
    fn devices_get_numbers_and_see_each_other() {
        let dir = std::env::temp_dir().join(format!("qrkasa-sync-test-{}", std::process::id()));
        let mut store = Memory::default();

        let a = run(&mut store, &job("A", "2026-01-01", 0, &dir)).unwrap();
        assert_eq!(a.device_no, 0);
        // B also starts as 0 but joined later: it moves to 1
        let b = run(&mut store, &job("B", "2026-02-01", 0, &dir)).unwrap();
        assert_eq!(b.device_no, 1);
        assert_eq!(b.devices.len(), 2);
        assert!(dir.join("B").join("device-A.db").exists());

        // nothing changed on A's side: B does not download it again
        let before = store.downloads;
        let mut j = job("B", "2026-02-01", 1, &dir);
        j.pending = false;
        let again = run(&mut store, &j).unwrap();
        assert!(!again.uploaded);
        assert_eq!(store.downloads, before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disconnect_and_continue_as_another_register() {
        let dir = std::env::temp_dir().join(format!("qrkasa-sync-test2-{}", std::process::id()));
        let mut store = Memory::default();
        let a = run(&mut store, &job("A", "2026-01-01", 0, &dir)).unwrap();
        let b = run(&mut store, &job("B", "2026-02-01", 0, &dir)).unwrap();
        let a_file = b.devices.iter().find(|d| d.name == "Phone A").unwrap().file_id.clone();
        assert_eq!(a.devices.len(), 1);

        // B disconnects A: A stops, its file stays
        disconnect(&mut store, &a_file, "B's phone").unwrap();
        let stopped = run(&mut store, &job("A", "2026-01-01", 0, &dir)).unwrap();
        assert!(matches!(stopped.stopped, Some(Stop::Disconnected { .. })));
        assert_eq!(store.files.len(), 2);

        // a new installation C continues as A
        run(&mut store, &job("C", "2026-03-01", 0, &dir)).unwrap();
        let sw = switch(&mut store, "C", "inst-C", true, "Phone A", "C's phone").unwrap();
        assert_eq!(sw.file.id, a_file);
        assert_eq!(store.files.len(), 2); // C's empty file is gone
        let mut as_a = job("A", "2026-01-01", 0, &dir);
        as_a.instance = "inst-C".into();
        let ok = run(&mut store, &as_a).unwrap();
        assert!(ok.stopped.is_none() && ok.uploaded);

        // the old A shows up again: someone else writes its file now
        let mut old = job("A", "2026-01-01", 0, &dir);
        old.claim = true;
        assert_eq!(run(&mut store, &old).unwrap().stopped, Some(Stop::Taken));
        let _ = fs::remove_dir_all(&dir);
    }
}
