//! Matching incoming bank payments to receipts paid by QR code.
//!
//! The variable symbol (VS) is the only reliable key: the amount may differ (tip,
//! partial payment) and the booking date may be days later (non-instant payment,
//! weekend). To keep collisions with unrelated payments on a shared account unlikely,
//! VS values are generated as `YYMMDD` + 4-digit daily counter (10 digits) and a
//! payment is only accepted within a date window around the receipt.

use std::collections::{BTreeMap, HashSet};

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::amount::Amount;
use crate::bank::{normalize_vs, Transaction};

/// `YYMMDD` + 4-digit sequence number of the receipt within that day, e.g. `2701090157`.
pub fn variable_symbol(date: NaiveDate, daily_seq: u32) -> String {
    format!("{:02}{:02}{:02}{:04}", date.year() % 100, date.month(), date.day(), daily_seq % 10_000)
}

/// A receipt waiting for its QR payment to arrive.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingPayment {
    pub receipt_no: String,
    pub variable_symbol: String,
    pub amount: Amount,
    pub issued: NaiveDate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaymentStatus {
    /// Fully paid; `tip` is the overpayment (0 when exact).
    Paid { tip: Amount },
    /// Something arrived but less than expected.
    Underpaid { missing: Amount },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptMatch {
    pub receipt_no: String,
    pub status: PaymentStatus,
    pub received: Amount,
    pub transaction_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnmatchedReason {
    /// Incoming payment without a variable symbol.
    NoVariableSymbol,
    /// VS does not belong to any pending receipt.
    UnknownVariableSymbol,
    /// VS matches but the date is outside the accepted window.
    OutsideDateWindow,
    /// The receipt was already fully paid – likely a double payment, refund it.
    Duplicate,
    /// Not in CZK.
    ForeignCurrency,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unmatched {
    pub transaction: Transaction,
    pub reason: UnmatchedReason,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MatchReport {
    pub matched: Vec<ReceiptMatch>,
    pub unmatched: Vec<Unmatched>,
}

#[derive(Debug, Clone, Copy)]
pub struct MatchOptions {
    /// Accept payments booked up to this many days before the receipt date
    /// (clock/time-zone differences).
    pub days_before: i64,
    /// … and up to this many days after it (slow transfers, weekends, holidays).
    pub days_after: i64,
}

impl Default for MatchOptions {
    fn default() -> Self {
        MatchOptions { days_before: 1, days_after: 14 }
    }
}

/// Matches `transactions` to `pending` receipts. Transactions whose IDs are in
/// `already_used` (matched in an earlier run) and outgoing payments are skipped.
pub fn match_payments(
    pending: &[PendingPayment],
    transactions: &[Transaction],
    already_used: &HashSet<String>,
    opts: MatchOptions,
) -> MatchReport {
    let by_vs: BTreeMap<String, &PendingPayment> = pending
        .iter()
        .filter_map(|p| Some((normalize_vs(&p.variable_symbol)?, p)))
        .collect();

    let mut txs: Vec<&Transaction> = transactions
        .iter()
        .filter(|t| t.amount.hellers() > 0 && !already_used.contains(&t.id))
        .collect();
    txs.sort_by(|a, b| (a.date, &a.id).cmp(&(b.date, &b.id))); // deterministic: earliest payment wins

    let mut received: BTreeMap<&str, (Amount, Vec<String>)> = BTreeMap::new();
    let mut report = MatchReport::default();
    let mut reject = |t: &Transaction, reason| {
        report.unmatched.push(Unmatched { transaction: t.clone(), reason });
    };

    for t in txs {
        if !t.currency.eq_ignore_ascii_case("CZK") {
            reject(t, UnmatchedReason::ForeignCurrency);
            continue;
        }
        let Some(vs) = t.variable_symbol.as_deref() else {
            reject(t, UnmatchedReason::NoVariableSymbol);
            continue;
        };
        let Some(p) = by_vs.get(vs) else {
            reject(t, UnmatchedReason::UnknownVariableSymbol);
            continue;
        };
        let days = (t.date - p.issued).num_days();
        if days < -opts.days_before || days > opts.days_after {
            reject(t, UnmatchedReason::OutsideDateWindow);
            continue;
        }
        let entry = received.entry(p.receipt_no.as_str()).or_insert((Amount::ZERO, Vec::new()));
        if entry.0 >= p.amount {
            reject(t, UnmatchedReason::Duplicate);
            continue;
        }
        entry.0 = entry.0 + t.amount;
        entry.1.push(t.id.clone());
    }

    for p in pending {
        if let Some((sum, ids)) = received.remove(p.receipt_no.as_str()) {
            let status = if sum >= p.amount {
                PaymentStatus::Paid { tip: sum - p.amount }
            } else {
                PaymentStatus::Underpaid { missing: p.amount - sum }
            };
            report.matched.push(ReceiptMatch {
                receipt_no: p.receipt_no.clone(),
                status,
                received: sum,
                transaction_ids: ids,
            });
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2027, 1, day).unwrap()
    }

    fn tx(id: u64, day: u32, czk: i64, vs: Option<&str>) -> Transaction {
        Transaction {
            id: id.to_string(),
            date: d(day),
            amount: Amount::from_czk(czk),
            currency: "CZK".into(),
            variable_symbol: vs.and_then(normalize_vs),
            counterparty_account: None,
            counterparty_name: None,
            message: None,
            kind: None,
        }
    }

    fn pending(no: &str, day: u32, seq: u32, czk: i64) -> PendingPayment {
        PendingPayment {
            receipt_no: no.into(),
            variable_symbol: variable_symbol(d(day), seq),
            amount: Amount::from_czk(czk),
            issued: d(day),
        }
    }

    #[test]
    fn vs_format() {
        assert_eq!(variable_symbol(d(9), 157), "2701090157");
        assert_eq!(variable_symbol(d(9), 1), "2701090001");
    }

    #[test]
    fn exact_tip_partial_duplicate_and_late() {
        let p = vec![
            pending("A", 9, 1, 800),  // exact
            pending("B", 9, 2, 800),  // tip
            pending("C", 9, 3, 800),  // partial
            pending("D", 9, 4, 800),  // paid twice
            pending("E", 9, 5, 800),  // arrives after the weekend
        ];
        let t = vec![
            tx(1, 9, 800, Some("2701090001")),
            tx(2, 9, 900, Some("2701090002")),
            tx(3, 9, 500, Some("2701090003")),
            tx(4, 9, 800, Some("2701090004")),
            tx(5, 9, 800, Some("2701090004")),
            tx(6, 12, 800, Some("2701090005")),
            tx(7, 9, 300, None),                // friend paying back dinner
            tx(8, 9, 800, Some("123")),         // unrelated payment
            tx(9, 9, -800, Some("2701090001")), // outgoing – ignored
        ];
        let r = match_payments(&p, &t, &HashSet::new(), MatchOptions::default());
        let status = |no: &str| r.matched.iter().find(|m| m.receipt_no == no).map(|m| m.status.clone());
        assert_eq!(status("A"), Some(PaymentStatus::Paid { tip: Amount::ZERO }));
        assert_eq!(status("B"), Some(PaymentStatus::Paid { tip: Amount::from_czk(100) }));
        assert_eq!(status("C"), Some(PaymentStatus::Underpaid { missing: Amount::from_czk(300) }));
        assert_eq!(status("D"), Some(PaymentStatus::Paid { tip: Amount::ZERO }));
        assert_eq!(status("E"), Some(PaymentStatus::Paid { tip: Amount::ZERO }));

        let reason = |id: &str| r.unmatched.iter().find(|u| u.transaction.id == id).map(|u| u.reason);
        assert_eq!(reason("5"), Some(UnmatchedReason::Duplicate));
        assert_eq!(reason("7"), Some(UnmatchedReason::NoVariableSymbol));
        assert_eq!(reason("8"), Some(UnmatchedReason::UnknownVariableSymbol));
        assert_eq!(reason("9"), None);
    }

    #[test]
    fn partial_payments_add_up() {
        let p = vec![pending("A", 9, 1, 800)];
        let t = vec![tx(1, 9, 500, Some("2701090001")), tx(2, 10, 300, Some("2701090001"))];
        let r = match_payments(&p, &t, &HashSet::new(), MatchOptions::default());
        assert_eq!(r.matched[0].status, PaymentStatus::Paid { tip: Amount::ZERO });
        assert_eq!(r.matched[0].transaction_ids, vec!["1", "2"]);
    }

    #[test]
    fn date_window_and_already_used() {
        let p = vec![pending("A", 9, 1, 800)];
        let t = vec![tx(1, 30, 800, Some("2701090001")), tx(2, 9, 800, Some("2701090001"))];
        let used: HashSet<String> = ["2".to_string()].into();
        let r = match_payments(&p, &t, &used, MatchOptions::default());
        assert!(r.matched.is_empty());
        assert_eq!(r.unmatched[0].reason, UnmatchedReason::OutsideDateWindow);
    }
}
