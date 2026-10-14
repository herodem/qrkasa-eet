//! EET 2.0 – Czech electronic sales reporting ("elektronická evidence tržeb").
//!
//! Implements interface version 4.1 as described in *"Formát a struktura údajů
//! o evidované tržbě a popis datového rozhraní"*, document version 1.2 (2026-08-25):
//!
//! * SOAP 1.1 over HTTPS (TLS ≥ 1.2, no client certificate),
//! * WS-Security 1.1 signature over exactly one element, `<soap:Body>`:
//!   Exclusive C14N, SHA-256 digest, RSA-SHA256 signature, certificate in a
//!   `BinarySecurityToken` (X509v3); no Timestamp / WS-Addressing headers,
//! * total message size ≤ 12 kB,
//! * new UUID for every send; `prvni_zaslani="false"` when re-sending the same sale.
//!
//! Field names inside the XML (`celk_trzba`, `porad_cis`, …) are defined by the
//! specification and therefore stay Czech.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chrono::{DateTime, TimeZone, Utc};
use chrono_tz::{Europe::Prague, Tz};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::amount::Amount;
use crate::error::{invalid, Error, Result};
use crate::p12::Certificate;
use crate::xml;

pub const NS_EET: &str = "http://fs.gov.cz/eet/schema/v4";
pub const SOAP_ACTION: &str = "http://fs.gov.cz/eet/OdeslaniTrzby";
pub const URL_PLAYGROUND: &str = "https://pg.trzbyeet.gov.cz/eet/services/EETServiceSOAP/v4";
pub const URL_PRODUCTION: &str = "https://trzbyeet.gov.cz/eet/services/EETServiceSOAP/v4";
pub const MAX_MESSAGE_BYTES: usize = 12 * 1024;

const NS_SOAP: &str = "http://schemas.xmlsoap.org/soap/envelope/";
const NS_WSSE: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd";
const NS_WSU: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd";
const NS_DS: &str = "http://www.w3.org/2000/09/xmldsig#";
const VT_X509: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-x509-token-profile-1.0#X509v3";
const ET_BASE64: &str =
    "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary";
const ALG_EXC_C14N: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
const ALG_RSA_SHA256: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
const ALG_SHA256: &str = "http://www.w3.org/2001/04/xmlenc#sha256";

/// Which EET environment to talk to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Environment {
    /// Developer sandbox; confirmation codes end with `-ff` and are not valid.
    Playground,
    Production,
    Custom(String),
}

impl Environment {
    pub fn url(&self) -> &str {
        match self {
            Environment::Playground => URL_PLAYGROUND,
            Environment::Production => URL_PRODUCTION,
            Environment::Custom(u) => u,
        }
    }
}

/// Static per-device settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterConfig {
    /// Taxpayer's EIČ, e.g. `CZ8551015704`.
    pub eic: String,
    /// Registration unit number assigned in the MOJE daně / DIS+ portal (`id_jednotky`).
    pub unit_id: u32,
    /// Cash-register (device) identifier chosen by the taxpayer (`id_pokl`), 1–20 chars.
    pub register_id: String,
}

/// One sale to report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sale {
    /// Sequential receipt number (`porad_cis`), 1–25 chars, unique per register.
    pub receipt_no: String,
    /// When the payment was received (`dat_trzby`).
    pub time: DateTime<Utc>,
    /// Total amount (`celk_trzba`).
    pub total: Amount,
}

/// Per-send flags.
#[derive(Debug, Clone, Copy, Default)]
pub struct SendOptions {
    /// `false` when re-sending a sale that may already have reached EET.
    pub first_attempt: bool,
    /// Verification mode (`overeni="true"`): checks the setup, nothing is recorded.
    pub verify_only: bool,
}

/// Signed, ready-to-send SOAP message.
#[derive(Debug, Clone)]
pub struct SignedMessage {
    pub uuid: String,
    pub xml: String,
}

/// Formats a timestamp in Czech local time with an explicit offset
/// (`2027-01-09T16:45:36+01:00`), as the specification requires.
pub fn format_time(t: DateTime<Utc>) -> String {
    t.with_timezone(&Prague).format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

/// Parses an EET timestamp (`…+01:00` / `…Z`) into UTC.
pub fn parse_time(s: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| Error::Response(format!("bad timestamp `{s}`: {e}")))
}

/// Convenience: build a UTC time from Czech local wall-clock time.
pub fn prague_time(y: i32, m: u32, d: u32, h: u32, min: u32, s: u32) -> Option<DateTime<Utc>> {
    Prague
        .with_ymd_and_hms(y, m, d, h, min, s)
        .single()
        .map(|t: DateTime<Tz>| t.with_timezone(&Utc))
}

fn check_id(field: &'static str, s: &str, max: usize) -> Result<()> {
    let ok_char = |c: char| c.is_ascii_alphanumeric() || ".,:;/#-_ ".contains(c);
    if s.is_empty() || s.len() > max || !s.chars().all(ok_char) {
        return Err(invalid(field, format!("1–{max} characters from [0-9a-zA-Z.,:;/#-_ ] expected")));
    }
    Ok(())
}

fn check_eic(field: &'static str, s: &str) -> Result<()> {
    let digits = s.strip_prefix("CZ").unwrap_or("");
    if !(8..=10).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid(field, "expected `CZ` followed by 8–10 digits"));
    }
    Ok(())
}

/// Checks a register ID (`id_pokl`) against the XSD mask: 1–20 characters from
/// `[0-9a-zA-Z.,:;/#-_ ]` (no diacritics).
pub fn check_register_id(s: &str) -> Result<()> {
    check_id("id_pokl", s, 20)
}

/// Checks a registration unit number (`id_jednotky`): 1–999999999. Returns `true` when
/// it also has the expected format (at least 2 digits, the last one 1–4) – otherwise EET
/// accepts it with warning 6.
pub fn check_unit_id(unit: u32) -> Result<bool> {
    if unit == 0 || unit > 999_999_999 {
        return Err(invalid("id_jednotky", "expected 1–999999999"));
    }
    Ok(unit >= 10 && (1..=4).contains(&(unit % 10)))
}

/// Validates the configuration and sale against the XSD masks.
pub fn validate(cfg: &RegisterConfig, sale: &Sale) -> Result<()> {
    check_eic("eic_popl", &cfg.eic)?;
    check_unit_id(cfg.unit_id)?;
    check_register_id(&cfg.register_id)?;
    check_id("porad_cis", &sale.receipt_no, 25)?;
    sale.total.check_eet_range()
}

/// The unique "sale key" string (section 4 of the spec). EET treats two messages with
/// the same key as the same sale; useful as a local de-duplication key.
pub fn sale_key(cfg: &RegisterConfig, sale: &Sale) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}",
        cfg.eic,
        cfg.unit_id,
        cfg.register_id,
        sale.receipt_no,
        format_time(sale.time),
        sale.total.to_decimal_string()
    )
}

/// The `<soap:Body>` element, written directly in exc-c14n form.
fn body_xml(cfg: &RegisterConfig, sale: &Sale, opts: SendOptions, uuid: &str, sent_at: DateTime<Utc>) -> String {
    let mut header = vec![
        ("uuid_zpravy", uuid.to_string()),
        ("dat_odesl", format_time(sent_at)),
        ("prvni_zaslani", opts.first_attempt.to_string()),
    ];
    if opts.verify_only {
        header.push(("overeni", "true".to_string()));
    }
    let data = [
        ("eic_popl", cfg.eic.clone()),
        ("id_jednotky", cfg.unit_id.to_string()),
        ("id_pokl", cfg.register_id.clone()),
        ("porad_cis", sale.receipt_no.clone()),
        ("dat_trzby", format_time(sale.time)),
        ("celk_trzba", sale.total.to_decimal_string()),
    ];
    format!(
        concat!(
            r#"<soap:Body xmlns:soap="{soap}" xmlns:wsu="{wsu}" wsu:Id="id-body">"#,
            r#"<eet:Trzba xmlns:eet="{eet}">"#,
            "<eet:Hlavicka{h}></eet:Hlavicka>",
            "<eet:Data{d}></eet:Data>",
            "</eet:Trzba></soap:Body>"
        ),
        soap = NS_SOAP,
        wsu = NS_WSU,
        eet = NS_EET,
        h = xml::attrs(&header),
        d = xml::attrs(&data),
    )
}

/// `<ds:SignedInfo>` in exc-c14n form.
fn signed_info_xml(digest_b64: &str) -> String {
    format!(
        concat!(
            r#"<ds:SignedInfo xmlns:ds="{ds}">"#,
            r#"<ds:CanonicalizationMethod Algorithm="{c14n}"></ds:CanonicalizationMethod>"#,
            r#"<ds:SignatureMethod Algorithm="{rsa}"></ds:SignatureMethod>"#,
            r##"<ds:Reference URI="#id-body">"##,
            r#"<ds:Transforms><ds:Transform Algorithm="{c14n}"></ds:Transform></ds:Transforms>"#,
            r#"<ds:DigestMethod Algorithm="{sha}"></ds:DigestMethod>"#,
            "<ds:DigestValue>{digest}</ds:DigestValue>",
            "</ds:Reference></ds:SignedInfo>"
        ),
        ds = NS_DS,
        c14n = ALG_EXC_C14N,
        rsa = ALG_RSA_SHA256,
        sha = ALG_SHA256,
        digest = digest_b64,
    )
}

/// Builds and signs the complete SOAP message with an explicit UUID and send time
/// (deterministic – used by tests). Most callers want [`sign`].
pub fn sign_with(
    cert: &Certificate,
    cfg: &RegisterConfig,
    sale: &Sale,
    opts: SendOptions,
    uuid: &str,
    sent_at: DateTime<Utc>,
) -> Result<SignedMessage> {
    validate(cfg, sale)?;
    let body = body_xml(cfg, sale, opts, uuid, sent_at);
    let digest = B64.encode(Sha256::digest(body.as_bytes()));
    let signed_info = signed_info_xml(&digest);
    let signature = B64.encode(cert.sign(signed_info.as_bytes())?);
    let cert_b64 = B64.encode(&cert.cert_der);

    let xml = format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<soap:Envelope xmlns:soap="{soap}">"#,
            "<soap:Header>",
            r#"<wsse:Security xmlns:wsse="{wsse}" xmlns:wsu="{wsu}" soap:mustUnderstand="1">"#,
            r#"<wsse:BinarySecurityToken EncodingType="{et}" ValueType="{vt}" wsu:Id="X509-cert">{cert}</wsse:BinarySecurityToken>"#,
            r#"<ds:Signature xmlns:ds="{ds}" Id="SIG-1">"#,
            "{si}",
            "<ds:SignatureValue>{sig}</ds:SignatureValue>",
            r#"<ds:KeyInfo Id="KI-1"><wsse:SecurityTokenReference wsu:Id="STR-1">"#,
            r##"<wsse:Reference URI="#X509-cert" ValueType="{vt}"></wsse:Reference>"##,
            "</wsse:SecurityTokenReference></ds:KeyInfo>",
            "</ds:Signature></wsse:Security></soap:Header>",
            "{body}</soap:Envelope>"
        ),
        soap = NS_SOAP,
        wsse = NS_WSSE,
        wsu = NS_WSU,
        ds = NS_DS,
        et = ET_BASE64,
        vt = VT_X509,
        cert = cert_b64,
        si = signed_info,
        sig = signature,
        body = body,
    );
    if xml.len() > MAX_MESSAGE_BYTES {
        return Err(invalid("message", format!("{} bytes exceeds the 12 kB limit", xml.len())));
    }
    Ok(SignedMessage { uuid: uuid.to_string(), xml })
}

/// Builds and signs a message with a fresh UUID v4 and the current time.
pub fn sign(cert: &Certificate, cfg: &RegisterConfig, sale: &Sale, opts: SendOptions) -> Result<SignedMessage> {
    sign_with(cert, cfg, sale, opts, &uuid::Uuid::new_v4().to_string(), Utc::now())
}

// ------------------------------------------------------------------ responses

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    pub code: u16,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
    /// Sale accepted; `pok` is the confirmation code ("potvrzovací kód").
    Confirmed {
        uuid: String,
        received_at: Option<String>,
        pok: String,
        /// `true` when the message went to the non-production playground.
        test: bool,
        warnings: Vec<Warning>,
    },
    /// Rejected or verification-mode result. Code 0 = verification OK, -1 = temporary
    /// server error (send again later), positive = message error.
    Error {
        uuid: Option<String>,
        code: i32,
        text: String,
        test: bool,
        warnings: Vec<Warning>,
    },
}

impl Response {
    /// Temporary failure – keep the sale in the queue and retry.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Response::Error { code, .. } if *code < 0)
    }

    pub fn pok(&self) -> Option<&str> {
        match self {
            Response::Confirmed { pok, .. } => Some(pok),
            _ => None,
        }
    }
}

fn is_true(v: Option<&str>) -> bool {
    matches!(v, Some("true") | Some("1"))
}

/// Parses the `<Odpoved>` returned by EET (confirmation or error message).
pub fn parse_response(body: &str) -> Result<Response> {
    let warnings = xml::find_all(body, "Varovani")
        .into_iter()
        .filter_map(|w| Some(Warning { code: w.attr("kod_varov")?.parse().ok()?, text: w.text.clone() }))
        .collect::<Vec<_>>();
    let header = xml::find(body, "Hlavicka");
    let uuid = header.as_ref().and_then(|h| h.attr("uuid_zpravy")).map(str::to_string);

    if let Some(p) = xml::find(body, "Potvrzeni") {
        let pok = p.attr("pok").ok_or_else(|| Error::Response("missing `pok`".into()))?;
        return Ok(Response::Confirmed {
            uuid: uuid.ok_or_else(|| Error::Response("missing `uuid_zpravy`".into()))?,
            received_at: header.as_ref().and_then(|h| h.attr("dat_prij")).map(str::to_string),
            pok: pok.to_string(),
            test: is_true(p.attr("test")),
            warnings,
        });
    }
    if let Some(c) = xml::find(body, "Chyba") {
        let code = c
            .attr("kod")
            .and_then(|k| k.parse().ok())
            .ok_or_else(|| Error::Response("missing error code".into()))?;
        let test = is_true(c.attr("test"));
        return Ok(Response::Error { uuid, code, text: c.text, test, warnings });
    }
    if let Some(f) = xml::find(body, "faultstring") {
        return Err(Error::Response(format!("SOAP fault: {}", f.text)));
    }
    Err(Error::Response("neither confirmation nor error found".into()))
}

/// Sends a signed message and parses the reply. Returns the response and the server's
/// `X-Global-Transaction-Id` (worth logging for support requests).
#[cfg(feature = "net")]
pub fn send(env: &Environment, msg: &SignedMessage, timeout: std::time::Duration) -> Result<(Response, Option<String>)> {
    let agent = ureq::AgentBuilder::new().timeout(timeout).build();
    let res = agent
        .post(env.url())
        .set("Content-Type", "text/xml; charset=utf-8")
        .set("SOAPAction", SOAP_ACTION)
        .send_string(&msg.xml);
    // EET returns error messages with HTTP 200 as well, but a SOAP fault may come as 500.
    let resp = match res {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(e) => return Err(Error::Network(e.to_string())),
    };
    let tx_id = resp.header("X-Global-Transaction-Id").map(str::to_string);
    let text = resp.into_string().map_err(|e| Error::Network(e.to_string()))?;
    Ok((parse_response(&text)?, tx_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_has_czech_offset() {
        let winter = prague_time(2027, 1, 9, 16, 45, 36).unwrap();
        assert_eq!(format_time(winter), "2027-01-09T16:45:36+01:00");
        let summer = prague_time(2027, 6, 9, 5, 25, 28).unwrap();
        assert_eq!(format_time(summer), "2027-06-09T05:25:28+02:00");
    }

    #[test]
    fn sale_key_matches_spec_example() {
        let cfg = RegisterConfig { eic: "CZ00000019".into(), unit_id: 243, register_id: "24/A-6/Brno_2".into() };
        let sale = Sale {
            receipt_no: "#135433c/11/2027".into(),
            time: prague_time(2027, 1, 9, 16, 45, 36).unwrap(),
            total: Amount(326450),
        };
        assert_eq!(
            sale_key(&cfg, &sale),
            "CZ00000019|243|24/A-6/Brno_2|#135433c/11/2027|2027-01-09T16:45:36+01:00|3264.50"
        );
    }

    #[test]
    fn validation() {
        let mut cfg = RegisterConfig { eic: "CZ00000019".into(), unit_id: 243, register_id: "pokl-1".into() };
        let sale = Sale { receipt_no: "157".into(), time: Utc::now(), total: Amount(80000) };
        assert!(validate(&cfg, &sale).is_ok());
        cfg.eic = "00000019".into();
        assert!(validate(&cfg, &sale).is_err());
        cfg.eic = "CZ00000019".into();
        cfg.register_id = "ü".into();
        assert!(validate(&cfg, &sale).is_err());
        assert!(check_register_id("Galaxy A51 7K3Q").is_ok());
        assert!(check_register_id("Pokladna č. 1").is_err());
        assert!(check_register_id("123456789012345678901").is_err());
        assert_eq!(check_unit_id(243).ok(), Some(true));
        assert_eq!(check_unit_id(5).ok(), Some(false));
        assert_eq!(check_unit_id(245).ok(), Some(false));
        assert!(check_unit_id(0).is_err());
    }

    #[test]
    fn parses_confirmation_from_spec() {
        let x = r#"<soap:Envelope xmlns:soap="s"><soap:Body><tns:Odpoved xmlns:tns="http://fs.gov.cz/eet/schema/v4">
            <tns:Hlavicka uuid_zpravy="123e4567-e89b-42d3-a456-426655440000" dat_prij="2027-03-04T18:25:21+01:00" />
            <tns:Potvrzeni pok="987a6be5-6af5-44f3-b4fc-987654321000-ff" test="true" />
            <tns:Varovani kod_varov="1">EIC poplatnika v datove zprave se neshoduje s EIC v certifikatu</tns:Varovani>
            </tns:Odpoved></soap:Body></soap:Envelope>"#;
        let r = parse_response(x).unwrap();
        match r {
            Response::Confirmed { pok, test, warnings, .. } => {
                assert!(pok.ends_with("-ff"));
                assert!(test);
                assert_eq!(warnings.len(), 1);
                assert_eq!(warnings[0].code, 1);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_errors_from_spec() {
        let x = r#"<tns:Odpoved><tns:Hlavicka dat_odmit="2027-03-04T18:25:21+01:00" />
            <tns:Chyba kod="-1">Docasna technicka chyba zpracovani</tns:Chyba></tns:Odpoved>"#;
        let r = parse_response(x).unwrap();
        assert!(r.is_retryable());
        let x = r#"<tns:Odpoved><tns:Hlavicka uuid_zpravy="u"/><tns:Chyba kod="0" test="true">OK</tns:Chyba></tns:Odpoved>"#;
        assert!(matches!(parse_response(x).unwrap(), Response::Error { code: 0, test: true, .. }));
    }
}
