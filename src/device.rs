//! The cash-register ID (`id_pokl`) of this installation: the device name and four random
//! characters, e.g. `Galaxy A51 7K3Q`. Every new installation gets its own, so receipt
//! numbers (unique per register) never clash with those of an old phone.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

/// EET allows 1–20 characters from `[0-9a-zA-Z.,:;/#-_ ]`.
const MAX_LEN: usize = 20;
/// No 0/O, 1/I – easy to read and to type.
const CHARS: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

/// A random ID for this installation (8 characters), e.g. `K7Q2M9XA`.
pub fn new_install_id() -> String {
    let mut buf = [0u8; 8];
    if getrandom::getrandom(&mut buf).is_err() {
        // practically never; the time-seeded suffix is still unique enough
        return format!("{}{}", random_suffix(), random_suffix());
    }
    buf.iter().map(|b| CHARS[(*b as usize) % CHARS.len()] as char).collect()
}

/// A new register ID for this device.
/// The device's name (system settings), e.g. for the register history.
pub fn label() -> String {
    device_name()
}

pub fn new_register_id() -> String {
    let suffix = random_suffix();
    let name = sanitize(&device_name());
    let name = if name.is_empty() { "QR Kasa".to_string() } else { name };
    let room = MAX_LEN - 1 - suffix.len();
    let name: String = name.chars().take(room).collect();
    format!("{} {suffix}", name.trim_end())
}

fn random_suffix() -> String {
    // RandomState is seeded randomly by the system; mixed with the time for good measure
    let mut h = RandomState::new().build_hasher();
    h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    let mut v = h.finish();
    (0..4)
        .map(|_| {
            let c = CHARS[(v % CHARS.len() as u64) as usize] as char;
            v /= CHARS.len() as u64;
            c
        })
        .collect()
}

/// Keeps the characters EET accepts: accents are dropped to the base letter where simple,
/// anything else becomes a space; repeated spaces are collapsed.
fn sanitize(name: &str) -> String {
    let mapped: String = name
        .chars()
        .map(|c| match c {
            'á' | 'ä' => 'a',
            'č' => 'c',
            'ď' => 'd',
            'é' | 'ě' => 'e',
            'í' => 'i',
            'ň' => 'n',
            'ó' | 'ö' => 'o',
            'ř' => 'r',
            'š' => 's',
            'ť' => 't',
            'ú' | 'ů' | 'ü' => 'u',
            'ý' => 'y',
            'ž' => 'z',
            'Á' | 'Ä' => 'A',
            'Č' => 'C',
            'Ď' => 'D',
            'É' | 'Ě' => 'E',
            'Í' => 'I',
            'Ň' => 'N',
            'Ó' | 'Ö' => 'O',
            'Ř' => 'R',
            'Š' => 'S',
            'Ť' => 'T',
            'Ú' | 'Ů' | 'Ü' => 'U',
            'Ý' => 'Y',
            'Ž' => 'Z',
            c if c.is_ascii_alphanumeric() || ".,:;/#-_".contains(c) => c,
            _ => ' ',
        })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(target_os = "android")]
fn device_name() -> String {
    crate::android::device_name().unwrap_or_default()
}

/// Apple does not tell apps the device name (since iOS 16), only the kind of device.
#[cfg(target_os = "ios")]
fn device_name() -> String {
    "iPhone".into()
}

#[cfg(target_os = "windows")]
fn device_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn device_name() -> String {
    std::process::Command::new("scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_os = "windows", target_os = "macos")))]
fn device_name() -> String {
    std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_id_fits_eet() {
        let id = new_register_id();
        assert!(!id.is_empty() && id.len() <= MAX_LEN, "{id}");
        assert!(id.chars().all(|c| c.is_ascii_alphanumeric() || ".,:;/#-_ ".contains(c)), "{id}");
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(sanitize("Mířin  telefon ✨"), "Mirin telefon");
        assert_eq!(sanitize("SM-A515F"), "SM-A515F");
    }
}
