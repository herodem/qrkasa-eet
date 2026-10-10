//! Loading the cash-register certificate ("pokladní certifikát") from PKCS#12.
//!
//! The EET certification authority issues `.p12` files in the **legacy format**: the key
//! is encrypted with `pbeWithSHAAnd3-KeyTripleDES-CBC`, certificates with
//! `pbeWithSHAAnd40BitRC2-CBC`, MAC is HMAC-SHA1. Modern stacks (OpenSSL 3 without the
//! legacy provider, iOS/Android keystores in some versions) may refuse such files, so we
//! decode PKCS#12 ourselves on top of RustCrypto primitives. The modern format
//! (PBES2 + PBKDF2-HMAC-SHA256 + AES-256-CBC, HMAC-SHA256 MAC) is supported as well.

use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, InnerIvInit, KeyIvInit};
use hmac::{Hmac, Mac};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey};
use rsa::{Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey};
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::der::{self, Tlv};
use crate::error::{Error, Result};

const OID_DATA: &str = "1.2.840.113549.1.7.1";
const OID_ENCRYPTED_DATA: &str = "1.2.840.113549.1.7.6";
const OID_KEY_BAG: &str = "1.2.840.113549.1.12.10.1.1";
const OID_SHROUDED_KEY_BAG: &str = "1.2.840.113549.1.12.10.1.2";
const OID_CERT_BAG: &str = "1.2.840.113549.1.12.10.1.3";
const OID_X509: &str = "1.2.840.113549.1.9.22.1";
const OID_PBE_SHA1_3DES: &str = "1.2.840.113549.1.12.1.3";
const OID_PBE_SHA1_RC2_40: &str = "1.2.840.113549.1.12.1.6";
const OID_PBES2: &str = "1.2.840.113549.1.5.13";
const OID_PBKDF2: &str = "1.2.840.113549.1.5.12";
const OID_HMAC_SHA1: &str = "1.2.840.113549.2.7";
const OID_HMAC_SHA256: &str = "1.2.840.113549.2.9";
const OID_AES256_CBC: &str = "2.16.840.1.101.3.4.1.42";
const OID_SHA1: &str = "1.3.14.3.2.26";
const OID_SHA256: &str = "2.16.840.1.101.3.4.2.1";
const OID_CN: &str = "2.5.4.3";

/// Cash-register certificate with its private key, ready for signing.
#[derive(Clone)]
pub struct Certificate {
    key: RsaPrivateKey,
    /// Certificate in DER (goes into the `BinarySecurityToken`).
    pub cert_der: Vec<u8>,
    /// Subject CN = taxpayer's EIČ (e.g. `CZ8551015704`).
    pub eic: Option<String>,
    /// `notAfter` exactly as stored (`YYMMDDhhmmssZ` or `YYYYMMDDhhmmssZ`).
    pub not_after: Option<String>,
}

impl std::fmt::Debug for Certificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // never print the private key
        f.debug_struct("Certificate")
            .field("eic", &self.eic)
            .field("not_after", &self.not_after)
            .finish_non_exhaustive()
    }
}

impl Certificate {
    /// Loads a `.p12` (legacy or modern). The password is verified via the PKCS#12 MAC.
    pub fn from_p12(data: &[u8], password: &str) -> Result<Self> {
        let (key_der, certs) = decode_pfx(data, password)?;
        let key = RsaPrivateKey::from_pkcs8_der(&key_der)
            .map_err(|e| Error::Certificate(format!("private key: {e}")))?;
        let public = RsaPublicKey::from(&key);
        for cert in certs {
            let info = parse_certificate(&cert)?;
            let pk = RsaPublicKey::from_public_key_der(info.spki)
                .map_err(|e| Error::Certificate(format!("public key: {e}")))?;
            if pk == public {
                return Ok(Certificate { key, eic: info.cn, not_after: info.not_after, cert_der: cert });
            }
        }
        Err(Error::Certificate("no certificate matches the private key".into()))
    }

    /// RSA-SHA256 (PKCS#1 v1.5) signature.
    pub fn sign(&self, data: &[u8]) -> Result<Vec<u8>> {
        let hash = Sha256::digest(data);
        self.key
            .sign(Pkcs1v15Sign::new::<Sha256>(), &hash)
            .map_err(|e| Error::Signing(e.to_string()))
    }

    /// SHA-256 of the certificate DER (the `x5t#S256` value used by the CA EET renewal API).
    pub fn sha256_thumbprint(&self) -> [u8; 32] {
        Sha256::digest(&self.cert_der).into()
    }
}

// ------------------------------------------------------------------ PKCS#12 KDF

/// Key derivation from RFC 7292, appendix B.2. `id`: 1 = key, 2 = IV, 3 = MAC key.
fn pkcs12_kdf<D: Digest>(password: &str, salt: &[u8], iterations: u32, id: u8, size: usize) -> Vec<u8> {
    const V: usize = 64; // block size of both SHA-1 and SHA-256
    let u = <D as Digest>::output_size();

    // password as BMPString (UTF-16BE) plus two terminating zero bytes
    let mut pw: Vec<u8> = password.encode_utf16().flat_map(|c| c.to_be_bytes()).collect();
    pw.extend_from_slice(&[0, 0]);

    let fill = |x: &[u8]| -> Vec<u8> {
        if x.is_empty() {
            return Vec::new();
        }
        let n = V * x.len().div_ceil(V);
        x.iter().copied().cycle().take(n).collect()
    };
    let d = vec![id; V];
    let mut i = fill(salt);
    i.extend(fill(&pw));

    let mut out = Vec::with_capacity(size + u);
    while out.len() < size {
        let mut h = D::new();
        h.update(&d);
        h.update(&i);
        let mut a = h.finalize().to_vec();
        for _ in 1..iterations {
            a = D::digest(&a).to_vec();
        }
        out.extend_from_slice(&a);
        let b: Vec<u8> = a.iter().copied().cycle().take(V).collect();
        for block in i.chunks_mut(V) {
            // block = (block + b + 1) mod 2^(8V)
            let mut carry: u16 = 1;
            for k in (0..V).rev() {
                let s = block[k] as u16 + b[k] as u16 + carry;
                block[k] = s as u8;
                carry = s >> 8;
            }
        }
    }
    out.truncate(size);
    out
}

// ------------------------------------------------------------------ decryption

fn decrypt(alg: &Tlv<'_>, password: &str, data: &[u8]) -> Result<Vec<u8>> {
    let parts = der::children(alg.value)?;
    let oid = der::oid(&der::nth(&parts, 0)?)?;
    // bad padding after decryption almost certainly means a wrong password
    let bad_pw = |_| Error::WrongPassword;
    let mut buf = data.to_vec();

    match oid.as_str() {
        OID_PBE_SHA1_3DES | OID_PBE_SHA1_RC2_40 => {
            let params = der::children(der::nth(&parts, 1)?.value)?;
            let salt = der::nth(&params, 0)?.value;
            let iterations = der::uint32(&der::nth(&params, 1)?)?;
            let iv = pkcs12_kdf::<Sha1>(password, salt, iterations, 2, 8);
            if oid == OID_PBE_SHA1_3DES {
                let key = pkcs12_kdf::<Sha1>(password, salt, iterations, 1, 24);
                let dec = cbc::Decryptor::<des::TdesEde3>::new_from_slices(&key, &iv)
                    .map_err(|e| Error::Certificate(e.to_string()))?;
                Ok(dec.decrypt_padded_mut::<Pkcs7>(&mut buf).map_err(bad_pw)?.to_vec())
            } else {
                let key = pkcs12_kdf::<Sha1>(password, salt, iterations, 1, 5);
                let cipher = rc2::Rc2::new_with_eff_key_len(&key, 40);
                let dec = cbc::Decryptor::<rc2::Rc2>::inner_iv_slice_init(cipher, &iv)
                    .map_err(|e| Error::Certificate(e.to_string()))?;
                Ok(dec.decrypt_padded_mut::<Pkcs7>(&mut buf).map_err(bad_pw)?.to_vec())
            }
        }
        OID_PBES2 => {
            let params = der::children(der::nth(&parts, 1)?.value)?;
            let kdf = der::children(der::nth(&params, 0)?.value)?;
            let enc = der::children(der::nth(&params, 1)?.value)?;
            if der::oid(&der::nth(&kdf, 0)?)? != OID_PBKDF2 {
                return Err(Error::Certificate("PBES2: only PBKDF2 is supported".into()));
            }
            let kp = der::children(der::nth(&kdf, 1)?.value)?;
            let salt = der::nth(&kp, 0)?.value;
            let iterations = der::uint32(&der::nth(&kp, 1)?)?;
            // optional keyLength (INTEGER) and prf (SEQUENCE); default PRF is HMAC-SHA1
            let mut prf = OID_HMAC_SHA1.to_string();
            for t in kp.iter().skip(2) {
                if t.tag == der::SEQUENCE {
                    prf = der::oid(&der::nth(&der::children(t.value)?, 0)?)?;
                }
            }
            if prf != OID_HMAC_SHA256 {
                return Err(Error::Certificate(format!("PBES2: unsupported PRF {prf}")));
            }
            if der::oid(&der::nth(&enc, 0)?)? != OID_AES256_CBC {
                return Err(Error::Certificate("PBES2: only AES-256-CBC is supported".into()));
            }
            let iv = der::nth(&enc, 1)?.value;
            let mut key = [0u8; 32];
            pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, iterations, &mut key);
            let dec = cbc::Decryptor::<aes::Aes256>::new_from_slices(&key, iv)
                .map_err(|e| Error::Certificate(e.to_string()))?;
            Ok(dec.decrypt_padded_mut::<Pkcs7>(&mut buf).map_err(bad_pw)?.to_vec())
        }
        other => Err(Error::Certificate(format!("unsupported encryption {other}"))),
    }
}

// ------------------------------------------------------------------ PFX structure

fn verify_mac(mac_data: &Tlv<'_>, password: &str, auth_safe: &[u8]) -> Result<()> {
    let md = der::children(mac_data.value)?;
    let digest_info = der::children(der::nth(&md, 0)?.value)?;
    let alg = der::oid(&der::nth(&der::children(der::nth(&digest_info, 0)?.value)?, 0)?)?;
    let expected = der::nth(&digest_info, 1)?.value;
    let salt = der::nth(&md, 1)?.value;
    let iterations = match md.get(2) {
        Some(t) => der::uint32(t)?,
        None => 1,
    };
    let ok = match alg.as_str() {
        OID_SHA1 => {
            let k = pkcs12_kdf::<Sha1>(password, salt, iterations, 3, 20);
            let mut m = Hmac::<Sha1>::new_from_slice(&k).expect("HMAC accepts any key length");
            m.update(auth_safe);
            m.verify_slice(expected).is_ok()
        }
        OID_SHA256 => {
            let k = pkcs12_kdf::<Sha256>(password, salt, iterations, 3, 32);
            let mut m = Hmac::<Sha256>::new_from_slice(&k).expect("HMAC accepts any key length");
            m.update(auth_safe);
            m.verify_slice(expected).is_ok()
        }
        other => return Err(Error::Certificate(format!("unsupported MAC {other}"))),
    };
    if ok {
        Ok(())
    } else {
        Err(Error::WrongPassword)
    }
}

fn read_safe_contents(
    data: &[u8],
    password: &str,
    keys: &mut Vec<Vec<u8>>,
    certs: &mut Vec<Vec<u8>>,
) -> Result<()> {
    let seq = der::expect(data, der::SEQUENCE)?;
    for bag in der::children(seq.value)? {
        let parts = der::children(bag.value)?;
        let bag_type = der::oid(&der::nth(&parts, 0)?)?;
        let value = der::nth(&parts, 1)?; // [0] EXPLICIT
        match bag_type.as_str() {
            OID_CERT_BAG => {
                let cb = der::expect(value.value, der::SEQUENCE)?;
                let cb = der::children(cb.value)?;
                if der::oid(&der::nth(&cb, 0)?)? == OID_X509 {
                    let oct = der::expect(der::nth(&cb, 1)?.value, der::OCTET_STRING)?;
                    certs.push(oct.value.to_vec());
                }
            }
            OID_SHROUDED_KEY_BAG => {
                let epki = der::expect(value.value, der::SEQUENCE)?;
                let e = der::children(epki.value)?;
                keys.push(decrypt(&der::nth(&e, 0)?, password, der::nth(&e, 1)?.value)?);
            }
            OID_KEY_BAG => {
                let k = der::expect(value.value, der::SEQUENCE)?;
                keys.push(k.raw.to_vec());
            }
            _ => {} // CRL, secret and other bags are ignored
        }
    }
    Ok(())
}

fn decode_pfx(data: &[u8], password: &str) -> Result<(Vec<u8>, Vec<Vec<u8>>)> {
    let pfx = der::expect(data, der::SEQUENCE)?;
    let items = der::children(pfx.value)?;
    let auth = der::children(der::nth(&items, 1)?.value)?;
    if der::oid(&der::nth(&auth, 0)?)? != OID_DATA {
        return Err(Error::Certificate("public-key protected PFX is not supported".into()));
    }
    let auth_octets = der::expect(der::nth(&auth, 1)?.value, der::OCTET_STRING)?.value;
    if let Some(mac) = items.get(2) {
        verify_mac(mac, password, auth_octets)?;
    }

    let mut keys = Vec::new();
    let mut certs = Vec::new();
    let seq = der::expect(auth_octets, der::SEQUENCE)?;
    for ci in der::children(seq.value)? {
        let c = der::children(ci.value)?;
        let content_type = der::oid(&der::nth(&c, 0)?)?;
        let content = der::nth(&c, 1)?; // [0] EXPLICIT
        match content_type.as_str() {
            OID_DATA => {
                let oct = der::expect(content.value, der::OCTET_STRING)?;
                read_safe_contents(oct.value, password, &mut keys, &mut certs)?;
            }
            OID_ENCRYPTED_DATA => {
                let ed = der::expect(content.value, der::SEQUENCE)?;
                let ed = der::children(ed.value)?;
                let eci = der::children(der::nth(&ed, 1)?.value)?;
                let alg = der::nth(&eci, 1)?;
                let enc = der::nth(&eci, 2)?;
                let ciphertext: Vec<u8> = match enc.tag {
                    der::CTX0_PRIM => enc.value.to_vec(),
                    // BER-style constructed [0] with nested OCTET STRING chunks
                    der::CTX0 => der::children(enc.value)?.iter().flat_map(|t| t.value.to_vec()).collect(),
                    t => return Err(Error::Certificate(format!("unexpected tag {t:#04x}"))),
                };
                let plain = decrypt(&alg, password, &ciphertext)?;
                read_safe_contents(&plain, password, &mut keys, &mut certs)?;
            }
            _ => {}
        }
    }
    match keys.len() {
        1 => Ok((keys.remove(0), certs)),
        0 => Err(Error::Certificate("file contains no private key".into())),
        n => Err(Error::Certificate(format!("file contains {n} private keys, expected one"))),
    }
}

// ------------------------------------------------------------------ X.509

struct CertInfo<'a> {
    spki: &'a [u8],
    cn: Option<String>,
    not_after: Option<String>,
}

fn parse_certificate(cert: &[u8]) -> Result<CertInfo<'_>> {
    let c = der::expect(cert, der::SEQUENCE)?;
    let tbs = der::expect(c.value, der::SEQUENCE)?;
    let mut fields = der::children(tbs.value)?;
    if fields.first().map(|t| t.tag) == Some(der::CTX0) {
        fields.remove(0); // [0] version
    }
    // serialNumber, signature, issuer, validity, subject, subjectPublicKeyInfo
    let validity = der::children(der::nth(&fields, 3)?.value)?;
    let not_after = validity.get(1).map(|t| String::from_utf8_lossy(t.value).into_owned());
    let subject = der::nth(&fields, 4)?;
    let mut cn = None;
    for rdn in der::children(subject.value)? {
        for atv in der::children(rdn.value)? {
            let a = der::children(atv.value)?;
            if der::oid(&der::nth(&a, 0)?)? == OID_CN {
                cn = Some(String::from_utf8_lossy(der::nth(&a, 1)?.value).into_owned());
            }
        }
    }
    Ok(CertInfo { spki: der::nth(&fields, 5)?.raw, cn, not_after })
}
