//! Czech "QR Platba" – Short Payment Descriptor (SPAYD), version 1.0.
//!
//! The UI renders the returned string as a QR code; every Czech banking app can scan it.
//! Also contains Czech account number → IBAN conversion with checksum validation.

use crate::amount::Amount;
use crate::error::{invalid, Result};

/// A Czech domestic bank account (`prefix-number/bank`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CzechAccount {
    pub prefix: u64,
    pub number: u64,
    pub bank: u16,
}

/// Weights of the Czech account-number mod-11 check (Vyhláška ČNB č. 169/2011).
const WEIGHTS: [u64; 10] = [6, 3, 7, 9, 10, 5, 8, 4, 2, 1];

fn mod11_ok(n: u64, digits: usize) -> bool {
    let s = format!("{n:0digits$}");
    let w = &WEIGHTS[10 - digits..];
    s.bytes().zip(w).map(|(b, w)| (b - b'0') as u64 * w).sum::<u64>() % 11 == 0
}

impl CzechAccount {
    /// Parses `19-2000145399/0800`, `2000145399/0800` or `2000145399 / 2010`.
    pub fn parse(s: &str) -> Result<Self> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        let err = || invalid("account", format!("`{s}` is not a Czech account number (prefix-number/bank)"));
        let (acc, bank) = s.split_once('/').ok_or_else(err)?;
        let (prefix, number) = match acc.split_once('-') {
            Some((p, n)) => (p, n),
            None => ("0", acc),
        };
        let num = |x: &str, max: usize| -> Option<u64> {
            (!x.is_empty() && x.len() <= max && x.bytes().all(|b| b.is_ascii_digit())).then(|| x.parse().ok())?
        };
        let prefix = num(prefix, 6).ok_or_else(err)?;
        let number = num(number, 10).ok_or_else(err)?;
        let bank = num(bank, 4).filter(|_| bank.len() == 4).ok_or_else(err)? as u16;
        if number == 0 || !mod11_ok(prefix, 6) || !mod11_ok(number, 10) {
            return Err(invalid("account", format!("`{s}` fails the account-number checksum")));
        }
        Ok(CzechAccount { prefix, number, bank })
    }

    /// `CZkk BBBB PPPPPP NNNNNNNNNN` without spaces.
    pub fn iban(&self) -> String {
        let bban = format!("{:04}{:06}{:010}", self.bank, self.prefix, self.number);
        // check digits: move "CZ00" to the end, letters → numbers (C=12, Z=35), mod 97
        let numeric = format!("{bban}123500");
        let rem = numeric.bytes().fold(0u64, |acc, b| (acc * 10 + (b - b'0') as u64) % 97);
        format!("CZ{:02}{bban}", 98 - rem)
    }
}

/// Validates an IBAN checksum (any country).
pub fn iban_valid(iban: &str) -> bool {
    let s: String = iban.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_uppercase();
    if s.len() < 15 || s.len() > 34 || !s.chars().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let rearranged = format!("{}{}", &s[4..], &s[..4]);
    let mut rem: u64 = 0;
    for c in rearranged.chars() {
        let v = c.to_digit(36).unwrap() as u64;
        rem = if v >= 10 { (rem * 100 + v) % 97 } else { (rem * 10 + v) % 97 };
    }
    rem == 1
}

/// Payment request rendered into a QR code.
#[derive(Debug, Clone)]
pub struct PaymentRequest {
    pub iban: String,
    pub amount: Amount,
    /// Variable symbol, up to 10 digits – the key for matching the payment later.
    pub variable_symbol: String,
    /// Message for the recipient (shown in the payer's banking app), max 60 chars.
    pub message: Option<String>,
    /// Recipient name, max 35 chars.
    pub recipient: Option<String>,
    /// Ask the payer's bank for an instant payment (`PT:IP`).
    pub instant: bool,
}

/// Removes Czech diacritics and characters not allowed in SPAYD values.
fn sanitize(s: &str, max: usize) -> String {
    const FROM: &str = "áčďéěíňóřšťúůýžÁČĎÉĚÍŇÓŘŠŤÚŮÝŽäöüÄÖÜ";
    const TO: &str = "acdeeinorstuuyzACDEEINORSTUUYZaouAOU";
    s.chars()
        .map(|c| FROM.chars().position(|f| f == c).and_then(|i| TO.chars().nth(i)).unwrap_or(c))
        .filter(|c| c.is_ascii() && !c.is_ascii_control())
        .collect::<String>()
        .replace('*', "%2A")
        .chars()
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

impl PaymentRequest {
    /// Builds the SPAYD string, e.g.
    /// `SPD*1.0*ACC:CZ6508000000192000145399*AM:800.00*CC:CZK*X-VS:2701090157*PT:IP*MSG:Masaz`.
    pub fn to_spayd(&self) -> Result<String> {
        let iban: String = self.iban.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_uppercase();
        if !iban_valid(&iban) {
            return Err(invalid("iban", format!("`{}` is not a valid IBAN", self.iban)));
        }
        if self.amount.hellers() <= 0 || self.amount.hellers() > 999_999_999 {
            return Err(invalid("amount", "must be between 0.01 and 9 999 999.99"));
        }
        let vs = &self.variable_symbol;
        if vs.is_empty() || vs.len() > 10 || !vs.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid("variable_symbol", "1–10 digits expected"));
        }
        let mut out = format!("SPD*1.0*ACC:{iban}*AM:{}*CC:CZK*X-VS:{vs}", self.amount.to_decimal_string());
        if self.instant {
            out.push_str("*PT:IP");
        }
        if let Some(rn) = self.recipient.as_deref().map(|r| sanitize(r, 35)).filter(|r| !r.is_empty()) {
            out.push_str(&format!("*RN:{rn}"));
        }
        if let Some(msg) = self.message.as_deref().map(|m| sanitize(m, 60)).filter(|m| !m.is_empty()) {
            out.push_str(&format!("*MSG:{msg}"));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_to_iban() {
        // well-known example from the Czech IBAN documentation
        let a = CzechAccount::parse("19-2000145399/0800").unwrap();
        assert_eq!(a.iban(), "CZ6508000000192000145399");
        assert!(iban_valid(&a.iban()));
        let b = CzechAccount::parse("178124-4159/0710").unwrap();
        assert_eq!(b.iban(), "CZ6907101781240000004159");
    }

    #[test]
    fn rejects_bad_accounts() {
        assert!(CzechAccount::parse("19-2000145398/0800").is_err()); // checksum
        assert!(CzechAccount::parse("2000145399").is_err()); // no bank code
        assert!(CzechAccount::parse("19-2000145399/80").is_err()); // short bank code
        assert!(!iban_valid("CZ6508000000192000145398"));
    }

    #[test]
    fn builds_spayd() {
        let r = PaymentRequest {
            iban: "CZ65 0800 0000 1920 0014 5399".into(),
            amount: Amount(80000),
            variable_symbol: "2701090157".into(),
            message: Some("Masáž *60 min*".into()),
            recipient: Some("Jana Nováková".into()),
            instant: true,
        };
        assert_eq!(
            r.to_spayd().unwrap(),
            "SPD*1.0*ACC:CZ6508000000192000145399*AM:800.00*CC:CZK*X-VS:2701090157*PT:IP*RN:Jana Novakova*MSG:Masaz %2A60 min%2A"
        );
    }

    #[test]
    fn spayd_validation() {
        let mut r = PaymentRequest {
            iban: "CZ6508000000192000145399".into(),
            amount: Amount(0),
            variable_symbol: "1".into(),
            message: None,
            recipient: None,
            instant: false,
        };
        assert!(r.to_spayd().is_err());
        r.amount = Amount(100);
        r.variable_symbol = "12345678901".into();
        assert!(r.to_spayd().is_err());
    }
}
