//! Compares our output byte-for-byte with golden vectors produced by the independent
//! Python reference (`tools/reference.py`), whose signature was verified with lxml's
//! exclusive canonicalisation. RSA PKCS#1 v1.5 is deterministic, so the whole signed
//! message must match exactly.
//!
//! Fixtures: a self-signed test certificate exported by OpenSSL in the same legacy
//! PKCS#12 format the EET CA issues (3DES key bag, RC2-40 cert bag, SHA-1 MAC), and the
//! same key/cert in modern format (AES-256 + PBKDF2, SHA-256 MAC). Password `Ab12Cd34`.

use qrkasa_core::eet::{self, RegisterConfig, Sale, SendOptions};
use qrkasa_core::p12::Certificate;
use qrkasa_core::{Amount, Error};

const PASSWORD: &str = "Ab12Cd34";
const LEGACY: &[u8] = include_bytes!("fixtures/test_legacy.p12");
const MODERN: &[u8] = include_bytes!("fixtures/test_modern.p12");
const EXPECTED_MESSAGE: &str = include_str!("fixtures/expected_message.xml");
const EXPECTED_JSON: &str = include_str!("fixtures/expected.json");

fn expected_cert_sha256() -> String {
    let v: serde_json::Value = serde_json::from_str(EXPECTED_JSON).unwrap();
    v["cert_sha256_hex"].as_str().unwrap().to_string()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn loads_legacy_p12() {
    let c = Certificate::from_p12(LEGACY, PASSWORD).unwrap();
    assert_eq!(c.eic.as_deref(), Some("CZ00000019"));
    assert_eq!(hex(&c.sha256_thumbprint()), expected_cert_sha256());
}

#[test]
fn loads_modern_p12() {
    let c = Certificate::from_p12(MODERN, PASSWORD).unwrap();
    assert_eq!(hex(&c.sha256_thumbprint()), expected_cert_sha256());
}

#[test]
fn wrong_password_is_reported() {
    assert!(matches!(Certificate::from_p12(LEGACY, "wrong"), Err(Error::WrongPassword)));
    assert!(matches!(Certificate::from_p12(MODERN, "wrong"), Err(Error::WrongPassword)));
}

#[test]
fn signed_message_matches_reference_exactly() {
    let cert = Certificate::from_p12(LEGACY, PASSWORD).unwrap();
    let cfg = RegisterConfig { eic: "CZ00000019".into(), unit_id: 243, register_id: "qrkasa-1".into() };
    let sale = Sale {
        receipt_no: "2701090157".into(),
        time: eet::prague_time(2027, 1, 9, 16, 45, 36).unwrap(),
        total: "800".parse::<Amount>().unwrap(),
    };
    let opts = SendOptions { first_attempt: true, verify_only: true };
    let sent_at = eet::prague_time(2027, 1, 9, 16, 45, 40).unwrap();
    let msg = eet::sign_with(&cert, &cfg, &sale, opts, "b3a09b52-7c87-4014-a496-4c7a53cf9125", sent_at).unwrap();

    if msg.xml != EXPECTED_MESSAGE {
        // print the first difference to make debugging easy
        let pos = msg.xml.bytes().zip(EXPECTED_MESSAGE.bytes()).position(|(a, b)| a != b).unwrap_or(0);
        let from = pos.saturating_sub(80);
        panic!(
            "message differs at byte {pos}\n ours: …{}\n want: …{}",
            &msg.xml[from..(pos + 80).min(msg.xml.len())],
            &EXPECTED_MESSAGE[from..(pos + 80).min(EXPECTED_MESSAGE.len())]
        );
    }
    assert!(msg.xml.len() <= eet::MAX_MESSAGE_BYTES);
}
