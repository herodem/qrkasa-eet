//! Czech (default) and English texts, money and date formatting.
//!
//! Keys are shared with the Slint UI (`Tr.t("home.cash")`). Add a language by adding a
//! table with the same keys and an entry in [`LANGUAGES`]. Placeholders: `{name}`.

use chrono::{DateTime, Utc};
use chrono_tz::Europe::Prague;

/// Language code and its name in that language (shown in the settings).
pub const LANGUAGES: &[(&str, &str)] = &[("cs", "Čeština"), ("en", "English")];

fn table(lang: &str) -> &'static [(&'static str, &'static str)] {
    match lang {
        "en" => EN,
        _ => CS,
    }
}

fn find(table: &[(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// Translated text; falls back to Czech, then to the key itself.
pub fn t(lang: &str, key: &str) -> String {
    find(table(lang), key).or_else(|| find(CS, key)).unwrap_or(key).to_string()
}

/// Translated text with `{name}` placeholders replaced.
pub fn tf(lang: &str, key: &str, args: &[(&str, &str)]) -> String {
    let mut s = t(lang, key);
    for (k, v) in args {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

/// Money: `1 234 Kč` / `1 234,50 Kč` (cs), `CZK 1,234.50` (en).
pub fn money(lang: &str, hellers: i64) -> String {
    let cs = lang != "en";
    let whole = (hellers.unsigned_abs() / 100).to_string();
    let cents = hellers.unsigned_abs() % 100;
    let sep = if cs { '\u{a0}' } else { ',' };
    let mut num = String::new();
    for (i, ch) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            num.push(sep);
        }
        num.push(ch);
    }
    if cents != 0 {
        num.push(if cs { ',' } else { '.' });
        num.push_str(&format!("{cents:02}"));
    }
    let sign = if hellers < 0 { "-" } else { "" };
    if cs {
        format!("{sign}{num}\u{a0}Kč")
    } else {
        format!("{sign}CZK\u{a0}{num}")
    }
}

/// `14:05` in Czech time.
pub fn time(t: DateTime<Utc>) -> String {
    t.with_timezone(&Prague).format("%H:%M").to_string()
}

/// `9. 1. 2027` (cs) / `2027-01-09` (en).
pub fn date(lang: &str, d: chrono::NaiveDate) -> String {
    if lang == "en" {
        d.format("%Y-%m-%d").to_string()
    } else {
        d.format("%-d. %-m. %Y").to_string()
    }
}

/// List header: "Dnes", "Včera", or "pátek 9. 10. 2026".
pub fn day_label(lang: &str, d: chrono::NaiveDate, today: chrono::NaiveDate) -> String {
    use chrono::Datelike;
    if d == today {
        return t(lang, "home.today");
    }
    if d.succ_opt() == Some(today) {
        return t(lang, "home.yesterday");
    }
    const CS: [&str; 7] = ["pondělí", "úterý", "středa", "čtvrtek", "pátek", "sobota", "neděle"];
    const EN: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    let wd = d.weekday().num_days_from_monday() as usize;
    if lang == "en" {
        format!("{} {}", EN[wd], date(lang, d))
    } else {
        format!("{} {}", CS[wd], date(lang, d))
    }
}

/// "1 účtenka", "3 účtenky", "5 účtenek" / "1 receipt", "3 receipts".
pub fn receipts_count(lang: &str, n: usize) -> String {
    let key = if lang == "en" {
        if n == 1 {
            "home.receipts_one"
        } else {
            "home.receipts_many"
        }
    } else {
        match n {
            1 => "home.receipts_one",
            2..=4 => "home.receipts_few",
            _ => "home.receipts_many",
        }
    };
    tf(lang, key, &[("n", &n.to_string())])
}

/// `9. 1. 2027 14:05` (cs) / `2027-01-09 14:05` (en), Czech time.
pub fn date_time(lang: &str, t: DateTime<Utc>) -> String {
    let p = t.with_timezone(&Prague);
    if lang == "en" {
        p.format("%Y-%m-%d %H:%M").to_string()
    } else {
        p.format("%-d. %-m. %Y %H:%M").to_string()
    }
}

/// Certificate `notAfter` (`270514094519Z` or `20270514094519Z`) → `14. 5. 2027` / `2027-05-14`.
pub fn cert_date(lang: &str, not_after: Option<&str>) -> String {
    let Some(s) = not_after.filter(|s| s.is_ascii() && s.len() >= 13) else {
        return "?".into();
    };
    let long = s.len() >= 15;
    let (y, o) = if long { (s[0..4].to_string(), 4) } else { (format!("20{}", &s[0..2]), 2) };
    let (Ok(m), Ok(d)) = (s[o..o + 2].parse::<u32>(), s[o + 2..o + 4].parse::<u32>()) else {
        return "?".into();
    };
    if lang == "en" {
        format!("{y}-{m:02}-{d:02}")
    } else {
        format!("{d}. {m}. {y}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_formats() {
        assert_eq!(money("cs", 123450), "1\u{a0}234,50\u{a0}Kč");
        assert_eq!(money("cs", 80000), "800\u{a0}Kč");
        assert_eq!(money("en", 123450), "CZK\u{a0}1,234.50");
        assert_eq!(money("cs", 0), "0\u{a0}Kč");
    }

    #[test]
    fn fallback_and_placeholders() {
        assert_eq!(t("xx", "home.cash"), "Hotově");
        assert_eq!(t("en", "no.such.key"), "no.such.key");
        assert_eq!(tf("en", "pay.check_in", &[("s", "12")]), "Check in 12 s");
    }

    #[test]
    fn same_keys_in_all_languages() {
        for (k, _) in CS {
            assert!(find(EN, k).is_some(), "missing in EN: {k}");
        }
        for (k, _) in EN {
            assert!(find(CS, k).is_some(), "missing in CS: {k}");
        }
    }

    #[test]
    fn cert_dates() {
        assert_eq!(cert_date("cs", Some("270514094519Z")), "14. 5. 2027");
        assert_eq!(cert_date("en", Some("20270514094519Z")), "2027-05-14");
        assert_eq!(cert_date("cs", None), "?");
    }
}

// ---------------------------------------------------------------------------- texts

const CS: &[(&str, &str)] = &[
    ("app.title", "QR Kasa EET"),
    ("home.qr", "QR platba"),
    ("home.cash", "Hotově"),
    ("home.today", "Dnes"),
    ("home.today_summary", "{count} účtenek · {total}"),
    ("home.no_receipts", "Zatím žádné účtenky"),
    ("home.no_receipts_day", "Žádné účtenky"),
    ("home.yesterday", "Včera"),
    ("home.end", "Starší účtenky nejsou"),
    ("home.receipts_one", "{n} účtenka"),
    ("home.receipts_few", "{n} účtenky"),
    ("home.receipts_many", "{n} účtenek"),
    ("incoming.show_hidden", "Zobrazit skryté ({n})"),
    ("incoming.unhide", "Obnovit"),
    ("incoming.hidden", "Skryto"),
    ("home.registered", "zaevidováno {date}"),
    ("receipt.registered", "Zaevidováno"),
    ("receipt.payer", "Plátce"),
    ("receipt.payer_account", "Účet plátce"),
    ("receipt.register", "Pokladna"),
    ("home.filter_all", "Všechny pokladny"),
    ("home.filter_self", "Tato pokladna"),
    ("receipt.other_device", "jiné zařízení"),
    ("home.prev_day", "Předchozí den"),
    ("home.next_day", "Další den"),
    ("home.check_payments", "Zkontrolovat došlé platby"),
    ("home.enter_amount", "Zadejte částku"),
    ("home.setup_account", "Pro QR platby nejdřív nastavte číslo účtu"),
    ("pay.title", "QR platba"),
    ("pay.scan", "Naskenujte kód v bankovní aplikaci"),
    ("pay.vs", "Variabilní symbol"),
    ("pay.account", "Účet"),
    ("pay.waiting", "Čekám na platbu…"),
    ("pay.check", "Ověřit v bance"),
    ("pay.check_in", "Ověřit za {s} s"),
    ("pay.checking", "Ověřuji…"),
    ("pay.not_found", "Platba zatím nedorazila"),
    ("pay.paid_manual", "Zaplaceno"),
    ("pay.paid_manual_confirm", "Opravdu potvrdit platbu bez ověření v bance?"),
    ("pay.cancel", "Zrušit"),
    ("pay.cancel_confirm", "Zrušit tuto platbu?"),
    ("pay.received", "Platba přijata"),
    ("pay.tip", "včetně dýška {tip}"),
    ("pay.underpaid", "Přišlo jen {received}, chybí {missing}"),
    ("pay.no_bank", "Banka není nastavená – potvrďte platbu ručně"),
    ("pay.auto_check", "Kontroluji automaticky každých 30 s"),
    ("receipt.title", "Účtenka {no}"),
    ("receipt.amount", "Částka"),
    ("receipt.method", "Způsob platby"),
    ("receipt.time", "Čas"),
    ("receipt.payment", "Platba"),
    ("receipt.eet", "EET"),
    ("receipt.pok", "Potvrzovací kód (POK)"),
    ("receipt.resend", "Odeslat znovu do EET"),
    ("receipt.check", "Ověřit platbu v bance"),
    ("method.qr", "QR platba"),
    ("method.cash", "Hotově"),
    ("payment.pending", "Čeká na platbu"),
    ("payment.paid", "Ověřeno v bance"),
    ("payment.cash", "Zaplaceno hotově"),
    ("payment.refund", "Vrácení platby"),
    ("payment.refunded", "Vráceno"),
    ("home.cash_confirm", "Zaplaceno hotově {amount}?"),
    ("home.cash_confirm_eet", "Zaplaceno hotově {amount}?\nTržba se odešle do EET."),
    ("home.payout", "Vyplatit hotově"),
    ("home.payout_confirm", "Vyplatit zákazníkovi hotově {amount}?"),
    ("home.payout_confirm_eet", "Vyplatit zákazníkovi hotově {amount}?\nOdešle se do EET jako záporná tržba."),
    ("home.too_large", "Příliš velká částka"),
    ("payment.payout", "Vyplaceno hotově"),
    ("receipt.refund", "Vrátit platbu"),
    ("receipt.refund_confirm", "Vrátit platbu {amount}?\nPeníze vraťte zákazníkovi sami (hotově nebo převodem)."),
    ("receipt.refund_confirm_eet", "Vrátit platbu {amount}?\nDo EET se zaeviduje záporná tržba. Peníze vraťte zákazníkovi sami (hotově nebo převodem)."),
    ("receipt.refund_of", "Vrácení účtenky"),
    ("receipt.refunded_by", "Vráceno účtenkou"),
    ("payment.manual", "Potvrzeno ručně"),
    ("payment.underpaid", "Nedoplatek"),
    ("payment.cancelled", "Zrušeno"),
    ("eet.ok", "Zaevidováno"),
    ("eet.ok_test", "Zaevidováno (testovací prostředí)"),
    ("eet.pending", "Čeká na odeslání"),
    ("eet.sending", "Odesílám…"),
    ("eet.error", "Chyba – odešlete znovu"),
    ("eet.off", "Neevidováno (EET vypnuto)"),
    ("eet.not_needed", "—"),
    ("eet.sent_ok", "Tržba zaevidována, POK {pok}"),
    ("eet.queued", "EET nedostupné, tržba čeká na odeslání"),
    ("settings.title", "Nastavení"),
    ("settings.language", "Jazyk"),
    ("settings.eet", "EET"),
    ("settings.eet_enabled", "Evidovat tržby (EET)"),
    ("settings.cert", "Pokladní certifikát"),
    ("settings.cert_none", "Certifikát není nahraný"),
    ("settings.cert_import", "Nahrát certifikát (.p12)"),
    ("settings.cert_remove", "Odebrat certifikát"),
    ("settings.cert_password", "Heslo k certifikátu"),
    ("settings.cert_loaded", "EIČ {eic}, platný do {date}"),
    ("settings.unit", "Číslo evidenční jednotky"),
    ("settings.unit_hint", "Přidělené finanční správou při registraci místa podnikání"),
    ("settings.unit_invalid", "Zadejte číslo 1–999999999"),
    ("settings.unit_unusual", "Upozornění: číslo provozovny má obvykle aspoň 2 číslice a končí na 1–4. Zkontrolujte ho – EET účtenky přijme, ale s varováním."),
    ("settings.unit_missing", "Vyplňte v nastavení číslo evidenční jednotky."),
    ("settings.vs", "Tvar variabilního symbolu"),
    ("settings.vs_preview", "Dnes např. {example} · zařízení: až {devices} · pořadí: až {max}"),
    ("settings.vs_help", "R / RR / RRRR rok, MM měsíc, DD den, DDD den v roce, Z zařízení, P pořadí, číslice; nejvýš 10 číslic."),
    ("vs.too_long", "Má {n} číslic, variabilní symbol může mít nejvýš 10."),
    ("vs.no_sequence", "Chybí pořadí (P)."),
    ("vs.invalid", "Neznámá část „{run}“ – povoleno: R, RR, RRRR, MM, DD, DDD, Z…, P…, číslice."),
    ("vs.devices", "Synchronizuje se více zařízení ({n}) – přidejte do tvaru Z, aby se variabilní symboly nepřekrývaly."),
    ("home.vs_invalid", "Tvar variabilního symbolu v nastavení je chybný: {error}"),
    ("home.vs_full", "Podle tvaru „{template}“ už není volný variabilní symbol. Rozšiřte ho v nastavení (více P)."),
    ("receipt.vs", "Variabilní symbol"),
    ("settings.sync", "Synchronizace"),
    ("sync.hint", "Účtenky všech pokladen se ukládají do skryté složky aplikace na Google Disku přihlášeného účtu. Pro pokladny založte samostatný Google účet, ne svůj osobní – kdo má účet v zařízení, vidí i jeho poštu a Disk. Nastavení, certifikát a přístup k bance si každé zařízení nastavuje samo."),
    ("sync.off", "Vypnuto"),
    ("sync.sign_in", "Přihlásit přes Google Disk"),
    ("sync.not_available", "Přihlášení na tomto zařízení přijde v další verzi."),
    ("sync.now", "Synchronizovat nyní"),
    ("sync.sign_out", "Odhlásit"),
    ("sync.signing_in", "Dokončete přihlášení v prohlížeči…"),
    ("sync.running", "Synchronizuji…"),
    ("sync.state", "Google Disk · {account} · naposledy {time}"),
    ("sync.never", "zatím ne"),
    ("sync.auth", "Přihlášení ke Google Disku vypršelo – odhlaste se a přihlaste znovu."),
    ("sync.error", "Synchronizace se nezdařila: {error}"),
    ("sync.sign_in_failed", "Přihlášení se nezdařilo: {error}"),
    ("sync.done", "Synchronizováno"),
    ("sync.devices", "Zařízení"),
    ("sync.this_device", "toto zařízení"),
    ("sync.device_info", "č. {no} · naposledy {time}"),
    ("sync.remove", "Odebrat"),
    ("sync.remove_confirm", "Odebrat zařízení?"),
    ("sync.remove_detail", "Jeho účtenky převezme toto zařízení a jeho soubor se smaže z Google Disku. Použijte pro ztracené nebo vyřazené zařízení."),
    ("sync.removed", "Zařízení {name} odebráno"),
    ("settings.unsaved", "Uložit změny v nastavení?"),
    ("dev.title", "Vývojář"),
    ("dev.pin", "Zadejte PIN vývojáře."),
    ("dev.wrong_pin", "Nesprávný PIN"),
    ("dev.on", "Vývojářský režim zapnut"),
    ("dev.off", "Vývojářský režim vypnut"),
    ("dev.exit", "Ukončit vývojáře"),
    ("dev.delete", "Smazat (vývojář)"),
    ("dev.delete_confirm", "Trvale smazat účtenku {no}?\nSmaže se jen z tohoto zařízení a jeho souboru na Disku, ne z EET."),
    ("dev.deleted", "Účtenka {no} smazána"),
    ("dev.delete_all", "Smazat všechna data (vývojář)"),
    ("dev.delete_all_confirm", "Trvale smazat všechny účtenky, skryté platby a historii pokladny v tomto zařízení a odhlásit synchronizaci?\nNastavení zůstane."),
    ("dev.deleted_all", "Všechna data smazána"),
    ("settings.register_wait", "Označení pokladny jde změnit až po synchronizaci – musí se ověřit, že ho nepoužívá jiná pokladna."),
    ("settings.register_locked", "Označení pokladny už nejde změnit – pokladna má účtenky a označení je v každé z nich."),
    ("sync.register_taken", "Označení {name} už používá jiná pokladna. Zvolte jiné."),
    ("sync.name_clash", "Pokladnu „{name}“ používá i jiné připojené zařízení. Názvy pokladen musí být jedinečné – změňte označení v nastavení."),
    ("sync.disconnect", "Odpojit"),
    ("sync.disconnect_confirm", "Odpojit pokladnu {name}?\n\nJejí účtenky zůstanou na Google Disku a dál je uvidíte. Zařízení s touto pokladnou při příští synchronizaci synchronizaci vypne; po novém přihlášení na tomtéž zařízení se pokladna zase připojí. Použijte pro ztracené nebo vyřazené zařízení."),
    ("sync.disconnect_open", "Pokladna má nedořešené účtenky ({n}: nezaplacené nebo neodeslané do EET). Po odpojení je dořešit jen původní zařízení, až se znovu připojí."),
    ("sync.disconnected", "Pokladna {name} odpojena"),
    ("sync.device_disconnected", "odpojeno pokladnou {by} · {time}"),
    ("sync.device_open", "Nedořešené účtenky: {n}"),
    ("sync.stopped_disconnected", "Tuto pokladnu odpojila pokladna {by} ({time}). Synchronizace je vypnutá, data v zařízení zůstala."),
    ("sync.stopped_taken", "Pod názvem této pokladny teď pracuje jiné zařízení. Synchronizace je vypnutá, data v zařízení zůstala."),
    ("sync.history", "Historie pokladny"),
    ("log.new_device", "Připojeno jako nová pokladna (původní převzalo jiné zařízení)"),
    ("settings.backup", "Záloha dat"),
    ("settings.backup_hint", "Kopie dat (databáze s účtenkami a nastavením) pro archiv nebo účetní. Certifikát a hesla v ní nejsou. Zálohu jedné pokladny lze ručně vrátit nahrazením souboru qrkasa.db v datové složce aplikace (při zavřené aplikaci) – zařízení pak pokračuje jako tato pokladna se stejným číslem. Jen pokud je jisté, že se původní zařízení už nevrátí (ztracené, rozbité): obě by zapisovala do stejných dat."),
    ("settings.backup_show", "Záloha dat…"),
    ("backup.file_type", "Data QR Kasa EET"),
    ("settings.backup_export", "Zálohovat"),
    ("settings.backup_all", "Zálohovat všechny pokladny"),
    ("settings.backup_one", "Zálohovat"),
    ("settings.version", "Verze"),
    ("version.dirty", "necommitnuté změny"),
    ("version.debug", "ladicí překlad (debug)"),
    ("backup.saved", "Záloha uložena"),
    ("backup.saved_to", "Záloha uložena: {path}"),
    ("backup.failed", "Zálohu se nepodařilo uložit: {error}"),
    ("backup.missing", "data pokladny {name} ještě nejsou stažená – spusťte synchronizaci"),
    ("settings.register", "Označení pokladny"),
    ("settings.register_invalid", "Nejvýše 20 znaků bez diakritiky: písmena, číslice, mezera a . , : ; / # - _"),
    ("settings.environment", "Prostředí"),
    ("settings.env_test", "Testovací (Playground)"),
    ("settings.env_prod", "Ostré"),
    (
        "settings.env_prod_warning",
        "Ostré prostředí: tržby se skutečně evidují. Používejte jen s vlastním certifikátem.",
    ),
    ("settings.verify", "Ověřit spojení s EET"),
    ("settings.verify_ok", "Spojení s EET funguje"),
    ("settings.qr", "QR platby"),
    ("settings.account", "Číslo účtu"),
    ("settings.account_hint", "např. 2000145399/2010 nebo IBAN"),
    ("settings.recipient", "Jméno příjemce (nepovinné)"),
    ("settings.bank", "Ověřování plateb (Fio banka)"),
    ("settings.fio_token", "Token Fio API (jen pro čtení)"),
    ("settings.fio_token_set", "Token je uložen"),
    ("settings.fio_token_remove", "Odebrat token"),
    ("common.save", "Uložit"),
    ("common.saved", "Uloženo"),
    ("common.cancel", "Zrušit"),
    ("common.ok", "OK"),
    ("common.yes", "Ano"),
    ("common.no", "Ne"),
    ("common.close", "Zavřít"),
    ("error.cert.invalid", "Neplatný soubor certifikátu"),
    ("error.cert.wrong_password", "Špatné heslo k certifikátu"),
    ("error.input.invalid", "Neplatný údaj"),
    ("error.eet.signing", "Tržbu se nepodařilo podepsat"),
    ("error.eet.bad_response", "EET vrátilo nesrozumitelnou odpověď"),
    ("error.net.error", "Chyba sítě – zkontrolujte připojení"),
    ("error.bank.error", "Chyba při komunikaci s bankou"),
    ("error.bank.rate_limited", "Banka povoluje jeden dotaz za 30 s"),
    ("error.unknown", "Neočekávaná chyba"),
    ("home.checked", "Platby zkontrolovány, nově spárováno: {n}"),
    ("settings.cert_folder", "Na telefonu zkopírujte soubor .p12 do složky aplikace:\n{path}"),
    ("settings.cert_not_found", "Ve složce aplikace není žádný soubor .p12 ani .pfx:\n{path}"),
    ("settings.cert_file", "Soubor {name}"),
    ("settings.cert_open_with", "Certifikát lze nahrát i klepnutím na soubor .p12 v e-mailu nebo na Disku a volbou Otevřít v QR Kasa EET."),
    ("settings.back", "Zpět"),
    ("common.error", "Chyba"),
    ("incoming.title", "Nespárované platby"),
    ("incoming.hint", "Příchozí platby za posledních 90 dní, které nepatří k žádné účtence. Platbu za službu zaevidujte, ostatní skryjte."),
    ("incoming.load", "Načíst z banky"),
    ("incoming.load_in", "Načíst za {s} s"),
    ("incoming.loading", "Načítám platby z banky…"),
    ("incoming.empty", "Žádné nespárované platby"),
    ("incoming.register", "Zaevidovat"),
    ("incoming.ignore", "Skrýt"),
    ("incoming.confirm", "Zaevidovat platbu {amount} ({who}) jako tržbu a odeslat do EET?"),
    ("incoming.no_vs", "Bez variabilního symbolu"),
    ("incoming.unknown_vs", "Neznámý variabilní symbol {vs}"),
    ("incoming.outside_window", "VS {vs} patří ke starší účtence"),
    ("incoming.duplicate", "Možná dvojitá platba (VS {vs})"),
];

const EN: &[(&str, &str)] = &[
    ("app.title", "QR Kasa EET"),
    ("home.qr", "QR payment"),
    ("home.cash", "Cash"),
    ("home.today", "Today"),
    ("home.today_summary", "{count} receipts · {total}"),
    ("home.no_receipts", "No receipts yet"),
    ("home.no_receipts_day", "No receipts"),
    ("home.yesterday", "Yesterday"),
    ("home.end", "No older receipts"),
    ("home.receipts_one", "{n} receipt"),
    ("home.receipts_few", "{n} receipts"),
    ("home.receipts_many", "{n} receipts"),
    ("incoming.show_hidden", "Show hidden ({n})"),
    ("incoming.unhide", "Restore"),
    ("incoming.hidden", "Hidden"),
    ("home.registered", "registered {date}"),
    ("receipt.registered", "Registered"),
    ("receipt.payer", "Payer"),
    ("receipt.payer_account", "Payer's account"),
    ("receipt.register", "Register"),
    ("home.filter_all", "All registers"),
    ("home.filter_self", "This register"),
    ("receipt.other_device", "another device"),
    ("home.prev_day", "Previous day"),
    ("home.next_day", "Next day"),
    ("home.check_payments", "Check incoming payments"),
    ("home.enter_amount", "Enter an amount"),
    ("home.setup_account", "Set up your account number first"),
    ("pay.title", "QR payment"),
    ("pay.scan", "Scan the code in a banking app"),
    ("pay.vs", "Variable symbol"),
    ("pay.account", "Account"),
    ("pay.waiting", "Waiting for payment…"),
    ("pay.check", "Check with bank"),
    ("pay.check_in", "Check in {s} s"),
    ("pay.checking", "Checking…"),
    ("pay.not_found", "Payment has not arrived yet"),
    ("pay.paid_manual", "Paid"),
    ("pay.paid_manual_confirm", "Confirm the payment without checking with the bank?"),
    ("pay.cancel", "Cancel"),
    ("pay.cancel_confirm", "Cancel this payment?"),
    ("pay.received", "Payment received"),
    ("pay.tip", "including a {tip} tip"),
    ("pay.underpaid", "Only {received} received, {missing} missing"),
    ("pay.no_bank", "No bank set up – confirm the payment manually"),
    ("pay.auto_check", "Checking automatically every 30 s"),
    ("receipt.title", "Receipt {no}"),
    ("receipt.amount", "Amount"),
    ("receipt.method", "Payment method"),
    ("receipt.time", "Time"),
    ("receipt.payment", "Payment"),
    ("receipt.eet", "EET"),
    ("receipt.pok", "Confirmation code (POK)"),
    ("receipt.resend", "Send to EET again"),
    ("receipt.check", "Check payment with bank"),
    ("method.qr", "QR payment"),
    ("method.cash", "Cash"),
    ("payment.pending", "Awaiting payment"),
    ("payment.paid", "Confirmed by bank"),
    ("payment.cash", "Paid in cash"),
    ("payment.refund", "Refund"),
    ("payment.refunded", "Refunded"),
    ("home.cash_confirm", "Paid {amount} in cash?"),
    ("home.cash_confirm_eet", "Paid {amount} in cash?\nThe sale will be sent to EET."),
    ("home.payout", "Pay out cash"),
    ("home.payout_confirm", "Pay {amount} in cash to the customer?"),
    ("home.payout_confirm_eet", "Pay {amount} in cash to the customer?\nIt will be sent to EET as a negative sale."),
    ("home.too_large", "Amount too large"),
    ("payment.payout", "Paid out in cash"),
    ("receipt.refund", "Refund payment"),
    ("receipt.refund_confirm", "Refund {amount}?\nReturn the money to the customer yourself (cash or transfer)."),
    ("receipt.refund_confirm_eet", "Refund {amount}?\nA negative sale will be reported to EET. Return the money to the customer yourself (cash or transfer)."),
    ("receipt.refund_of", "Refund of receipt"),
    ("receipt.refunded_by", "Refunded by receipt"),
    ("payment.manual", "Confirmed manually"),
    ("payment.underpaid", "Underpaid"),
    ("payment.cancelled", "Cancelled"),
    ("eet.ok", "Reported"),
    ("eet.ok_test", "Reported (test environment)"),
    ("eet.pending", "Waiting to be sent"),
    ("eet.sending", "Sending…"),
    ("eet.error", "Error – send again"),
    ("eet.off", "Not reported (EET off)"),
    ("eet.not_needed", "—"),
    ("eet.sent_ok", "Sale reported, POK {pok}"),
    ("eet.queued", "EET unavailable, sale queued"),
    ("settings.title", "Settings"),
    ("settings.language", "Language"),
    ("settings.eet", "EET"),
    ("settings.eet_enabled", "Report sales (EET)"),
    ("settings.cert", "Cash-register certificate"),
    ("settings.cert_none", "No certificate loaded"),
    ("settings.cert_import", "Load certificate (.p12)"),
    ("settings.cert_remove", "Remove certificate"),
    ("settings.cert_password", "Certificate password"),
    ("settings.cert_loaded", "EIČ {eic}, valid until {date}"),
    ("settings.unit", "Registration unit number"),
    ("settings.unit_hint", "Assigned by the tax office when registering the place of business"),
    ("settings.unit_invalid", "Enter a number 1–999999999"),
    ("settings.unit_unusual", "Note: the unit number usually has at least 2 digits and ends with 1–4. Check it – EET accepts the receipts, but with a warning."),
    ("settings.unit_missing", "Fill in the registration unit number in the settings."),
    ("settings.vs", "Variable symbol format"),
    ("settings.vs_preview", "Today e.g. {example} · devices: up to {devices} · sequence: up to {max}"),
    ("settings.vs_help", "R / RR / RRRR year, MM month, DD day, DDD day of the year, Z device, P sequence, digits; at most 10 digits."),
    ("vs.too_long", "It has {n} digits, a variable symbol can have at most 10."),
    ("vs.no_sequence", "The sequence (P) is missing."),
    ("vs.invalid", "Unknown part \"{run}\" – allowed: R, RR, RRRR, MM, DD, DDD, Z…, P…, digits."),
    ("vs.devices", "Several devices are synchronised ({n}) – add Z to the format so the variable symbols do not overlap."),
    ("home.vs_invalid", "The variable symbol format in the settings is wrong: {error}"),
    ("home.vs_full", "No free variable symbol left for the format \"{template}\". Extend it in the settings (more P)."),
    ("receipt.vs", "Variable symbol"),
    ("settings.sync", "Synchronisation"),
    ("sync.hint", "The receipts of all registers are kept in the app's hidden folder in the signed-in account's Google Drive. Create a separate Google account for the registers, not your personal one – whoever has the account on a device also sees its mail and Drive. Settings, the certificate and the bank access are set up on each device."),
    ("sync.off", "Off"),
    ("sync.sign_in", "Sign in with Google Drive"),
    ("sync.not_available", "Signing in on this device comes with the next version."),
    ("sync.now", "Synchronise now"),
    ("sync.sign_out", "Sign out"),
    ("sync.signing_in", "Finish signing in in the browser…"),
    ("sync.running", "Synchronising…"),
    ("sync.state", "Google Drive · {account} · last {time}"),
    ("sync.never", "not yet"),
    ("sync.auth", "The Google Drive sign-in expired – sign out and sign in again."),
    ("sync.error", "Synchronisation failed: {error}"),
    ("sync.sign_in_failed", "Sign-in failed: {error}"),
    ("sync.done", "Synchronised"),
    ("sync.devices", "Devices"),
    ("sync.this_device", "this device"),
    ("sync.device_info", "no. {no} · last {time}"),
    ("sync.remove", "Remove"),
    ("sync.remove_confirm", "Remove the device?"),
    ("sync.remove_detail", "This device takes over its receipts and its file is deleted from Google Drive. Use it for a lost or retired device."),
    ("sync.removed", "Device {name} removed"),
    ("settings.unsaved", "Save the changes to the settings?"),
    ("dev.title", "Developer"),
    ("dev.pin", "Enter the developer PIN."),
    ("dev.wrong_pin", "Wrong PIN"),
    ("dev.on", "Developer mode on"),
    ("dev.off", "Developer mode off"),
    ("dev.exit", "Leave developer mode"),
    ("dev.delete", "Delete (developer)"),
    ("dev.delete_confirm", "Delete receipt {no} for good?\nIt is removed from this device and its file in the Drive only, not from EET."),
    ("dev.deleted", "Receipt {no} deleted"),
    ("dev.delete_all", "Delete all data (developer)"),
    ("dev.delete_all_confirm", "Delete all receipts, hidden payments and the register history on this device for good and sign out of the synchronisation?\nThe settings stay."),
    ("dev.deleted_all", "All data deleted"),
    ("settings.register_wait", "The register name can be changed only after a synchronisation – it must be checked that no other register uses it."),
    ("settings.register_locked", "The register ID can no longer be changed – the register has receipts and the ID is in each of them."),
    ("sync.register_taken", "The register ID {name} is already used by another register. Choose another one."),
    ("sync.name_clash", "Another connected device also uses the register \"{name}\". Register names must be unique – change the name in the settings."),
    ("sync.disconnect", "Disconnect"),
    ("sync.disconnect_confirm", "Disconnect the register {name}?\n\nIts receipts stay in Google Drive and you keep seeing them. The device with this register stops synchronising at its next run; signing in again on that same device connects the register again. Use it for a lost or retired device."),
    ("sync.disconnect_open", "The register has unresolved receipts ({n}: not paid or not reported to EET). After disconnecting, only the original device can resolve them, once it is connected again."),
    ("sync.disconnected", "Register {name} disconnected"),
    ("sync.device_disconnected", "disconnected by {by} · {time}"),
    ("sync.device_open", "Unresolved receipts: {n}"),
    ("sync.stopped_disconnected", "This register was disconnected by {by} ({time}). Synchronisation is off, the data on this device stays."),
    ("sync.stopped_taken", "Another device now works under this register's name. Synchronisation is off, the data on this device stays."),
    ("sync.history", "Register history"),
    ("log.new_device", "Connected as a new register (the original was taken over by another device)"),
    ("settings.backup", "Backup"),
    ("settings.backup_hint", "A copy of the data (database with the receipts and settings) for an archive or the accountant. The certificate and passwords are not in it. A backup of one register can be put back by hand by replacing the file qrkasa.db in the app's data folder (with the app closed) – the device then continues as that register with the same number. Only when the original device is sure not to come back (lost, broken): both would write the same data."),
    ("settings.backup_show", "Backup…"),
    ("backup.file_type", "QR Kasa EET data"),
    ("settings.backup_export", "Back up"),
    ("settings.backup_all", "Back up all registers"),
    ("settings.backup_one", "Back up"),
    ("settings.version", "Version"),
    ("version.dirty", "uncommitted changes"),
    ("version.debug", "debug build"),
    ("backup.saved", "Backup saved"),
    ("backup.saved_to", "Backup saved: {path}"),
    ("backup.failed", "The backup could not be saved: {error}"),
    ("backup.missing", "the data of the register {name} is not downloaded yet – synchronise first"),
    ("settings.register", "Register ID"),
    ("settings.register_invalid", "At most 20 characters without diacritics: letters, digits, space and . , : ; / # - _"),
    ("settings.environment", "Environment"),
    ("settings.env_test", "Test (Playground)"),
    ("settings.env_prod", "Production"),
    ("settings.env_prod_warning", "Production: sales are really reported. Use only with your own certificate."),
    ("settings.verify", "Verify EET connection"),
    ("settings.verify_ok", "EET connection works"),
    ("settings.qr", "QR payments"),
    ("settings.account", "Account number"),
    ("settings.account_hint", "e.g. 2000145399/2010 or IBAN"),
    ("settings.recipient", "Recipient name (optional)"),
    ("settings.bank", "Payment checking (Fio banka)"),
    ("settings.fio_token", "Fio API token (read-only)"),
    ("settings.fio_token_set", "Token saved"),
    ("settings.fio_token_remove", "Remove token"),
    ("common.save", "Save"),
    ("common.saved", "Saved"),
    ("common.cancel", "Cancel"),
    ("common.ok", "OK"),
    ("common.yes", "Yes"),
    ("common.no", "No"),
    ("common.close", "Close"),
    ("error.cert.invalid", "Invalid certificate file"),
    ("error.cert.wrong_password", "Wrong certificate password"),
    ("error.input.invalid", "Invalid value"),
    ("error.eet.signing", "Could not sign the sale"),
    ("error.eet.bad_response", "Unexpected response from EET"),
    ("error.net.error", "Network error – check the connection"),
    ("error.bank.error", "Bank communication error"),
    ("error.bank.rate_limited", "The bank allows one request per 30 s"),
    ("error.unknown", "Unexpected error"),
    ("home.checked", "Payments checked, newly matched: {n}"),
    ("settings.cert_folder", "On a phone, copy the .p12 file into the app folder:\n{path}"),
    ("settings.cert_not_found", "No .p12 or .pfx file in the app folder:\n{path}"),
    ("settings.cert_file", "File {name}"),
    ("settings.cert_open_with", "You can also tap the .p12 file in an e-mail or on Drive and choose Open with QR Kasa EET."),
    ("settings.back", "Back"),
    ("common.error", "Error"),
    ("incoming.title", "Unmatched payments"),
    ("incoming.hint", "Incoming payments of the last 90 days that belong to no receipt. Register payments for services, hide the others."),
    ("incoming.load", "Load from bank"),
    ("incoming.load_in", "Load in {s} s"),
    ("incoming.loading", "Loading payments from the bank…"),
    ("incoming.empty", "No unmatched payments"),
    ("incoming.register", "Register"),
    ("incoming.ignore", "Hide"),
    ("incoming.confirm", "Register the payment {amount} ({who}) as a sale and send it to EET?"),
    ("incoming.no_vs", "No variable symbol"),
    ("incoming.unknown_vs", "Unknown variable symbol {vs}"),
    ("incoming.outside_window", "VS {vs} belongs to an older receipt"),
    ("incoming.duplicate", "Possible double payment (VS {vs})"),
];
