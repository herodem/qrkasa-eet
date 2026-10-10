//! Minimal ASN.1 DER reader – exactly what PKCS#12 and X.509 parsing need.

use crate::error::Error;

pub const SEQUENCE: u8 = 0x30;
pub const INTEGER: u8 = 0x02;
pub const OCTET_STRING: u8 = 0x04;
pub const OID: u8 = 0x06;
/// `[0]` constructed (EXPLICIT tagging).
pub const CTX0: u8 = 0xA0;
/// `[0]` primitive (IMPLICIT OCTET STRING).
pub const CTX0_PRIM: u8 = 0x80;

#[derive(Debug, Clone, Copy)]
pub struct Tlv<'a> {
    pub tag: u8,
    pub value: &'a [u8],
    /// The whole element including tag and length (needed e.g. for a certificate's DER).
    pub raw: &'a [u8],
}

fn err(msg: &str) -> Error {
    Error::Certificate(format!("malformed DER ({msg})"))
}

/// Reads one element, returns it and the remaining input.
pub fn read(buf: &[u8]) -> Result<(Tlv<'_>, &[u8]), Error> {
    if buf.len() < 2 {
        return Err(err("truncated element"));
    }
    let tag = buf[0];
    let mut pos = 2;
    let mut len = buf[1] as usize;
    if len & 0x80 != 0 {
        let n = len & 0x7f;
        if n == 0 || n > 4 || buf.len() < 2 + n {
            return Err(err("invalid length"));
        }
        len = buf[2..2 + n].iter().fold(0usize, |acc, &b| (acc << 8) | b as usize);
        pos += n;
    }
    let end = pos.checked_add(len).ok_or_else(|| err("length overflow"))?;
    if end > buf.len() {
        return Err(err("element exceeds input"));
    }
    Ok((Tlv { tag, value: &buf[pos..end], raw: &buf[..end] }, &buf[end..]))
}

/// Reads one element and checks its tag.
pub fn expect(buf: &[u8], tag: u8) -> Result<Tlv<'_>, Error> {
    let (t, _) = read(buf)?;
    if t.tag != tag {
        return Err(err(&format!("expected tag {tag:#04x}, found {:#04x}", t.tag)));
    }
    Ok(t)
}

/// All direct children of a constructed element's value.
pub fn children(value: &[u8]) -> Result<Vec<Tlv<'_>>, Error> {
    let mut out = Vec::new();
    let mut rest = value;
    while !rest.is_empty() {
        let (t, r) = read(rest)?;
        out.push(t);
        rest = r;
    }
    Ok(out)
}

pub fn nth<'a>(items: &[Tlv<'a>], i: usize) -> Result<Tlv<'a>, Error> {
    items.get(i).copied().ok_or_else(|| err("missing expected element"))
}

/// Dotted-decimal OID string.
pub fn oid(t: &Tlv<'_>) -> Result<String, Error> {
    if t.tag != OID || t.value.is_empty() {
        return Err(err("expected OID"));
    }
    let first = t.value[0] as u64;
    let mut parts = vec![first / 40, first % 40];
    let mut n: u64 = 0;
    for &b in &t.value[1..] {
        n = (n << 7) | (b & 0x7f) as u64;
        if b & 0x80 == 0 {
            parts.push(n);
            n = 0;
        }
    }
    Ok(parts.iter().map(|p| p.to_string()).collect::<Vec<_>>().join("."))
}

pub fn uint32(t: &Tlv<'_>) -> Result<u32, Error> {
    if t.tag != INTEGER || t.value.is_empty() || t.value.len() > 5 {
        return Err(err("expected INTEGER"));
    }
    let n = t.value.iter().fold(0u64, |acc, &b| (acc << 8) | b as u64);
    u32::try_from(n).map_err(|_| err("INTEGER out of range"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_oid() {
        // 1.2.840.113549.1.12.1.3 = pbeWithSHAAnd3-KeyTripleDES-CBC
        let raw = [0x06, 0x0a, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x0c, 0x01, 0x03];
        let (t, rest) = read(&raw).unwrap();
        assert!(rest.is_empty());
        assert_eq!(oid(&t).unwrap(), "1.2.840.113549.1.12.1.3");
    }

    #[test]
    fn long_form_length() {
        let mut raw = vec![0x04, 0x81, 200];
        raw.extend(std::iter::repeat(7u8).take(200));
        let (t, _) = read(&raw).unwrap();
        assert_eq!(t.value.len(), 200);
    }

    #[test]
    fn rejects_truncated() {
        assert!(read(&[0x04, 0x05, 1, 2]).is_err());
    }
}
