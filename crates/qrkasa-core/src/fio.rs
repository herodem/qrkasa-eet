//! Fio banka REST API – reading account movements with a read-only token.
//!
//! The account owner creates a token in Fio internet banking
//! (Settings → API → Add new token, "read only"). Limits: **one request per token per
//! 30 seconds** (HTTP 409 otherwise). The token is part of the URL, so it must never be
//! logged – errors produced here never contain the URL.

use std::time::Duration;

use chrono::NaiveDate;
use serde_json::Value;

use crate::amount::Amount;
use crate::bank::{normalize_vs, BankProvider, RateLimit, Transaction};
use crate::error::{Error, Result};

pub const DEFAULT_BASE_URL: &str = "https://fioapi.fio.cz/v1/rest";
pub const MIN_INTERVAL: Duration = Duration::from_secs(30);
const BANK: &str = "fio";

fn err(msg: impl Into<String>) -> Error {
    Error::Bank { bank: BANK, message: msg.into() }
}

fn column(tx: &Value, id: u32) -> Option<&Value> {
    tx.get(format!("column{id}"))?.get("value").filter(|v| !v.is_null())
}

fn column_str(tx: &Value, id: u32) -> Option<String> {
    match column(tx, id)? {
        Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Parses the `transactions.json` document returned by the Fio API.
///
/// Column IDs: 22 movement ID, 0 date (`2027-01-09+0100`), 1 amount, 14 currency,
/// 2/3 counterparty account/bank, 10 counterparty name, 5 VS, 16 message, 8 type.
pub fn parse_statement(json: &str) -> Result<Vec<Transaction>> {
    let doc: Value = serde_json::from_str(json).map_err(|e| err(format!("invalid JSON: {e}")))?;
    let list = doc
        .pointer("/accountStatement/transactionList/transaction")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default(); // an empty statement may have `transactionList: null`
    let mut out = Vec::with_capacity(list.len());
    for tx in &list {
        let id = column(tx, 22)
            .and_then(Value::as_u64)
            .ok_or_else(|| err("transaction without ID (column22)"))?;
        let date_raw = column_str(tx, 0).ok_or_else(|| err(format!("transaction {id} without date")))?;
        let date = NaiveDate::parse_from_str(date_raw.get(..10).unwrap_or(""), "%Y-%m-%d")
            .map_err(|_| err(format!("transaction {id}: bad date `{date_raw}`")))?;
        let amount = column(tx, 1)
            .and_then(Value::as_f64)
            .map(|f| Amount((f * 100.0).round() as i64))
            .ok_or_else(|| err(format!("transaction {id} without amount")))?;
        let counterparty_account = match (column_str(tx, 2), column_str(tx, 3)) {
            (Some(a), Some(b)) => Some(format!("{a}/{b}")),
            (a, _) => a,
        };
        out.push(Transaction {
            id: id.to_string(),
            date,
            amount,
            currency: column_str(tx, 14).unwrap_or_else(|| "CZK".into()),
            variable_symbol: column_str(tx, 5).as_deref().and_then(normalize_vs),
            counterparty_account,
            counterparty_name: column_str(tx, 10),
            message: column_str(tx, 16),
            kind: column_str(tx, 8),
        });
    }
    Ok(out)
}

/// Fio API client.
pub struct FioClient {
    token: String,
    base_url: String,
    rate: RateLimit,
}

impl std::fmt::Debug for FioClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FioClient").field("base_url", &self.base_url).finish_non_exhaustive()
    }
}

impl FioClient {
    pub fn new(token: impl Into<String>) -> Self {
        FioClient { token: token.into().trim().to_string(), base_url: DEFAULT_BASE_URL.into(), rate: RateLimit::default() }
    }

    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into().trim_end_matches('/').to_string();
        self
    }

    #[cfg(feature = "net")]
    fn fetch(&mut self, from: NaiveDate, to: NaiveDate) -> Result<String> {
        let url = format!(
            "{}/periods/{}/{}/{}/transactions.json",
            self.base_url,
            self.token,
            from.format("%Y-%m-%d"),
            to.format("%Y-%m-%d")
        );
        self.rate.mark();
        let res = ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build().get(&url).call();
        match res {
            Ok(r) => r.into_string().map_err(|e| Error::Network(e.kind().to_string())),
            Err(ureq::Error::Status(409, _)) => Err(Error::BankRateLimited(MIN_INTERVAL.as_secs())),
            Err(ureq::Error::Status(code, _)) => Err(err(match code {
                401 | 403 | 500 => format!("HTTP {code} – the token is probably invalid or expired"),
                _ => format!("HTTP {code}"),
            })),
            // the ureq error text contains the URL with the token – hide it
            Err(ureq::Error::Transport(t)) => Err(Error::Network(t.to_string().replace(&self.token, "***"))),
        }
    }

    #[cfg(not(feature = "net"))]
    fn fetch(&mut self, _from: NaiveDate, _to: NaiveDate) -> Result<String> {
        Err(Error::Network("built without the `net` feature".into()))
    }
}

impl BankProvider for FioClient {
    fn id(&self) -> &'static str {
        BANK
    }

    fn min_request_interval(&self) -> Duration {
        MIN_INTERVAL
    }

    fn wait_secs(&self) -> u64 {
        self.rate.wait_secs(MIN_INTERVAL)
    }

    fn transactions(&mut self, from: NaiveDate, to: NaiveDate) -> Result<Vec<Transaction>> {
        let wait = self.wait_secs();
        if wait > 0 {
            return Err(Error::BankRateLimited(wait));
        }
        parse_statement(&self.fetch(from, to)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"accountStatement":{"info":{"accountId":"2000145399","bankId":"2010","currency":"CZK"},
      "transactionList":{"transaction":[
        {"column22":{"value":26962199069,"name":"ID pohybu","id":22},
         "column0":{"value":"2027-01-09+0100","name":"Datum","id":0},
         "column1":{"value":850.0,"name":"Objem","id":1},
         "column14":{"value":"CZK","name":"Měna","id":14},
         "column2":{"value":"2900012345","name":"Protiúčet","id":2},
         "column3":{"value":"2010","name":"Kód banky","id":3},
         "column10":{"value":"Novakova Jana","name":"Název protiúčtu","id":10},
         "column5":{"value":"2701090157","name":"VS","id":5},
         "column16":{"value":"Masaz","name":"Zpráva pro příjemce","id":16},
         "column8":{"value":"Okamžitá příchozí platba","name":"Typ","id":8},
         "column7":null},
        {"column22":{"value":26962199070,"name":"ID pohybu","id":22},
         "column0":{"value":"2027-01-10+0100","name":"Datum","id":0},
         "column1":{"value":-120.5,"name":"Objem","id":1},
         "column5":null}
      ]}}}"#;

    #[test]
    fn parses_statement() {
        let txs = parse_statement(SAMPLE).unwrap();
        assert_eq!(txs.len(), 2);
        assert_eq!(txs[0].id, "26962199069");
        assert_eq!(txs[0].date, NaiveDate::from_ymd_opt(2027, 1, 9).unwrap());
        assert_eq!(txs[0].amount, Amount(85000));
        assert_eq!(txs[0].variable_symbol.as_deref(), Some("2701090157"));
        assert_eq!(txs[0].counterparty_account.as_deref(), Some("2900012345/2010"));
        assert_eq!(txs[1].amount, Amount(-12050));
        assert_eq!(txs[1].variable_symbol, None);
    }

    #[test]
    fn empty_statement() {
        let j = r#"{"accountStatement":{"info":{},"transactionList":{"transaction":[]}}}"#;
        assert!(parse_statement(j).unwrap().is_empty());
        let j = r#"{"accountStatement":{"info":{},"transactionList":null}}"#;
        assert!(parse_statement(j).unwrap().is_empty());
    }

    #[test]
    fn debug_hides_token() {
        let c = FioClient::new("SECRET-TOKEN");
        assert!(!format!("{c:?}").contains("SECRET"));
    }
}
