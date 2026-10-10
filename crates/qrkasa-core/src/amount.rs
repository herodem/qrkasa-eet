//! Money amount stored as integer hellers (1/100 CZK) – no floating point anywhere.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{invalid, Error};

/// Amount in hellers (1 CZK = 100).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Amount(pub i64);

/// EET: absolute value must be below 100 million CZK.
const EET_LIMIT: i64 = 100_000_000 * 100;

impl Amount {
    pub const ZERO: Amount = Amount(0);

    pub fn from_czk(czk: i64) -> Self {
        Amount(czk * 100)
    }

    pub fn hellers(self) -> i64 {
        self.0
    }

    /// Format required by EET and SPAYD: exactly two decimals, dot separator,
    /// no leading zeros, zero never negative (`0.00`, `-0.01`, `800.00`).
    pub fn to_decimal_string(self) -> String {
        let neg = self.0 < 0;
        let abs = self.0.unsigned_abs();
        format!("{}{}.{:02}", if neg { "-" } else { "" }, abs / 100, abs % 100)
    }

    pub fn check_eet_range(self) -> Result<(), Error> {
        if self.0.abs() >= EET_LIMIT {
            return Err(invalid("celk_trzba", "amount must be below 100 000 000 CZK"));
        }
        Ok(())
    }
}

impl fmt::Display for Amount {
    /// Plain machine format, same as [`Amount::to_decimal_string`]. Locale-aware
    /// formatting (`1 234,50 Kč`) is the UI's job.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.to_decimal_string())
    }
}

impl FromStr for Amount {
    type Err = Error;

    /// Accepts `800`, `800.5`, `800,50`, `-12.30`, `1 234,5`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let t: String = s.chars().filter(|c| !c.is_whitespace() && *c != '\u{a0}').collect();
        let t = t.replace(',', ".");
        let (neg, t) = match t.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, t.as_str()),
        };
        let (int_part, frac) = t.split_once('.').unwrap_or((t, ""));
        let err = || invalid("amount", format!("`{s}` is not a valid amount"));
        if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(err());
        }
        if frac.len() > 2 || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return Err(err());
        }
        let czk: i64 = int_part.parse().map_err(|_| err())?;
        let hellers: i64 = match frac.len() {
            0 => 0,
            1 => frac.parse::<i64>().map_err(|_| err())? * 10,
            _ => frac.parse().map_err(|_| err())?,
        };
        let v = czk.checked_mul(100).and_then(|x| x.checked_add(hellers)).ok_or_else(err)?;
        Ok(Amount(if neg { -v } else { v }))
    }
}

impl std::ops::Add for Amount {
    type Output = Amount;
    fn add(self, o: Amount) -> Amount {
        Amount(self.0 + o.0)
    }
}

impl std::ops::Sub for Amount {
    type Output = Amount;
    fn sub(self, o: Amount) -> Amount {
        Amount(self.0 - o.0)
    }
}

impl std::iter::Sum for Amount {
    fn sum<I: Iterator<Item = Amount>>(iter: I) -> Amount {
        Amount(iter.map(|a| a.0).sum())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Examples taken from the EET 2.0 interface specification, section 3.3.3.12.
    #[test]
    fn decimal_format_per_spec() {
        assert_eq!(Amount(80000).to_decimal_string(), "800.00");
        assert_eq!(Amount(2045).to_decimal_string(), "20.45");
        assert_eq!(Amount(1025).to_decimal_string(), "10.25");
        assert_eq!(Amount(0).to_decimal_string(), "0.00");
        assert_eq!(Amount(20).to_decimal_string(), "0.20");
        assert_eq!(Amount(56).to_decimal_string(), "0.56");
        assert_eq!(Amount(-1).to_decimal_string(), "-0.01");
        assert_eq!(Amount(-10000).to_decimal_string(), "-100.00");
        assert_eq!(Amount(-18720).to_decimal_string(), "-187.20");
    }

    #[test]
    fn parsing() {
        assert_eq!("800".parse::<Amount>().unwrap(), Amount(80000));
        assert_eq!("800,5".parse::<Amount>().unwrap(), Amount(80050));
        assert_eq!("1 234,56".parse::<Amount>().unwrap(), Amount(123456));
        assert_eq!("-12.30".parse::<Amount>().unwrap(), Amount(-1230));
        assert!("12.345".parse::<Amount>().is_err());
        assert!("abc".parse::<Amount>().is_err());
        assert!(",5".parse::<Amount>().is_err());
        assert!("".parse::<Amount>().is_err());
    }

    #[test]
    fn eet_range() {
        assert!(Amount(9_999_999_999).check_eet_range().is_ok());
        assert!(Amount(10_000_000_000).check_eet_range().is_err());
    }
}
