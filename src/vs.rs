//! The variable symbol (VS) of QR payments, built from a template the user chooses in the
//! settings, e.g. `RRMMDDPPPP` → `2610120003`.
//!
//! A template is a run of letters and digits (spaces are ignored), at most 10 digits long:
//!
//! | run    | meaning                              | example (12 Oct 2026) |
//! |--------|--------------------------------------|-----------------------|
//! | `R`    | last digit of the year               | `6`                   |
//! | `RR`   | year, two digits                     | `26`                  |
//! | `RRRR` | year, four digits                    | `2026`                |
//! | `MM`   | month                                | `10`                  |
//! | `DD`   | day of the month                     | `12`                  |
//! | `DDD`  | day of the year                      | `285`                 |
//! | `Z…`   | this device's number (one per digit) | `0`, `01`, `001`      |
//! | `P…`   | sequence number (one per digit)      | `0003`                |
//! | `0`–`9`| the digit itself                     |                       |
//!
//! At least one `P` is required. The receipt number reported to EET is separate (see
//! `controller.rs`) and unique for ever; a VS only has to be unique while its payment may
//! still arrive, which the controller checks when it picks one.

use chrono::{Datelike, NaiveDate};

pub const MAX_DIGITS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Year(u8),
    Month,
    Day,
    DayOfYear,
    Device(u8),
    Seq(u8),
    Digit(char),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    parts: Vec<Part>,
}

/// Why a template cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateError {
    /// More than 10 digits (the number of digits it would have).
    TooLong(usize),
    /// No `P`: every payment would get the same symbol.
    NoSequence,
    /// A letter that means nothing (`X`) or a run of a wrong length (`M`, `DDDD`).
    Invalid(String),
}

impl Template {
    pub fn parse(text: &str) -> Result<Template, TemplateError> {
        let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).map(|c| c.to_ascii_uppercase()).collect();
        let mut parts = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let mut n = 1;
            while i + n < chars.len() && chars[i + n] == c && !c.is_ascii_digit() {
                n += 1;
            }
            let run: String = std::iter::repeat_n(c, n).collect();
            let part = match (c, n) {
                ('R', 1 | 2 | 4) => Part::Year(n as u8),
                ('M', 2) => Part::Month,
                ('D', 2) => Part::Day,
                ('D', 3) => Part::DayOfYear,
                ('Z', _) => Part::Device(n as u8),
                ('P', _) => Part::Seq(n as u8),
                (d, 1) if d.is_ascii_digit() => Part::Digit(d),
                _ => return Err(TemplateError::Invalid(run)),
            };
            parts.push(part);
            i += n;
        }
        let t = Template { parts };
        if t.digits() > MAX_DIGITS {
            return Err(TemplateError::TooLong(t.digits()));
        }
        if t.seq_digits() == 0 {
            return Err(TemplateError::NoSequence);
        }
        Ok(t)
    }

    pub fn digits(&self) -> usize {
        self.parts
            .iter()
            .map(|p| match p {
                Part::Year(n) | Part::Device(n) | Part::Seq(n) => *n as usize,
                Part::Month | Part::Day => 2,
                Part::DayOfYear => 3,
                Part::Digit(_) => 1,
            })
            .sum()
    }

    fn seq_digits(&self) -> u32 {
        self.parts.iter().map(|p| if let Part::Seq(n) = p { *n as u32 } else { 0 }).sum()
    }

    fn device_digits(&self) -> u32 {
        self.parts.iter().map(|p| if let Part::Device(n) = p { *n as u32 } else { 0 }).sum()
    }

    /// Highest sequence number (`PPP` → 999).
    pub fn max_seq(&self) -> u32 {
        10u32.saturating_pow(self.seq_digits()).saturating_sub(1)
    }

    /// How many devices can share the template (no `Z` → 1).
    pub fn max_devices(&self) -> u32 {
        10u32.saturating_pow(self.device_digits())
    }

    /// The symbol for `date`, device `device` and sequence `seq` (1-based); `None` when the
    /// device or the sequence number does not fit.
    pub fn render(&self, date: NaiveDate, device: u32, seq: u32) -> Option<String> {
        if device >= self.max_devices() || seq == 0 || seq > self.max_seq() {
            return None;
        }
        // several `P` / `Z` runs share one number, split over them from the left
        let mut seq_left = format!("{:0w$}", seq, w = self.seq_digits() as usize);
        let mut dev_left = format!("{:0w$}", device, w = self.device_digits() as usize);
        let mut out = String::new();
        for p in &self.parts {
            match p {
                Part::Year(1) => out += &format!("{}", date.year().rem_euclid(10)),
                Part::Year(2) => out += &format!("{:02}", date.year().rem_euclid(100)),
                Part::Year(_) => out += &format!("{:04}", date.year()),
                Part::Month => out += &format!("{:02}", date.month()),
                Part::Day => out += &format!("{:02}", date.day()),
                Part::DayOfYear => out += &format!("{:03}", date.ordinal()),
                Part::Device(n) => out.extend(dev_left.drain(..*n as usize)),
                Part::Seq(n) => out.extend(seq_left.drain(..*n as usize)),
                Part::Digit(d) => out.push(*d),
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 10, 12).unwrap()
    }

    #[test]
    fn templates_render() {
        let t = Template::parse("RRMMDDPPPP").unwrap();
        assert_eq!(t.render(d(), 0, 3).as_deref(), Some("2610120003"));
        let t = Template::parse("R DDD ZZ PPPP").unwrap();
        assert_eq!(t.render(d(), 1, 3).as_deref(), Some("6285010003"));
        assert_eq!(t.max_devices(), 100);
        assert_eq!(t.max_seq(), 9999);
        let t = Template::parse("rmmddzpppp").unwrap();
        assert_eq!(t.render(d(), 7, 42).as_deref(), Some("6101270042"));
        let t = Template::parse("9MMDDZZPPP").unwrap();
        assert_eq!(t.render(d(), 3, 5).as_deref(), Some("9101203005"));
    }

    #[test]
    fn limits() {
        let t = Template::parse("DDZPP").unwrap();
        assert_eq!(t.render(d(), 10, 1), None); // only devices 0–9
        assert_eq!(t.render(d(), 0, 100), None); // only 99 a day
    }

    #[test]
    fn invalid_templates() {
        assert_eq!(Template::parse("RRMMDDZZPPPP"), Err(TemplateError::TooLong(12)));
        assert_eq!(Template::parse("RRMMDD"), Err(TemplateError::NoSequence));
        assert_eq!(Template::parse("MPPP"), Err(TemplateError::Invalid("M".into())));
        assert_eq!(Template::parse("XPPP"), Err(TemplateError::Invalid("X".into())));
    }
}
