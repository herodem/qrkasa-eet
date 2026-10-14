# Zásady ochrany osobních údajů – QR Kasa EET

Autor: Miroslav Rode · platné od 14. 10. 2026

## Kdo data zpracovává

Aplikaci QR Kasa EET vytvořil Miroslav Rode. Autor neprovozuje žádný server a k datům
uživatelů nemá přístup.

## Data v zařízení

Aplikace ukládá do zařízení účtenky, nastavení, pokladní certifikát EET a přístupové údaje
(token banky, přihlášení ke Google). Hesla a tokeny jsou v zabezpečeném úložišti systému.

## Údaje plátců

Při kontrole QR plateb aplikace načítá z bankovního účtu uživatele příchozí platby a ke
spárovaným účtenkám ukládá jméno a číslo účtu plátce. Tyto údaje zůstávají jen v datech
uživatele.

## Kam se data posílají

Jen tam, kam je uživatel sám nasměruje:

- **Finanční správa ČR (EET)** – údaje o tržbě (DIČ, provozovna, označení pokladny, číslo
  účtenky, datum a částka), jak ukládá zákon o evidenci tržeb.
- **Banka (Fio banka, a.s.)** – načtení pohybů na účtu, pokud uživatel zadá token.
- **Google Disk uživatele** – při zapnuté synchronizaci se data pokladny ukládají do skryté
  složky aplikace na Disku uživatele. Aplikace má přístup jen do této složky, ostatní soubory
  na Disku nevidí.
- **Záloha systému Android** – pokud ji má uživatel zapnutou, systém zálohuje databázi
  aplikace na účet Google uživatele. Certifikát a hesla se nezálohují.

## Co aplikace nedělá

Nepoužívá reklamu ani analytiku, nesleduje uživatele a data neprodává ani nesdílí s nikým
dalším.

## Smazání dat

Data v zařízení smažete odinstalací aplikace nebo vymazáním jejích dat. Data na Google Disku
smažete v nastavení Disku: Správa aplikací → QR Kasa EET → Smazat skrytá data aplikace.

## Kontakt

rodeforge@gmail.com

---

# Privacy Policy – QR Kasa EET

Author: Miroslav Rode · effective from 14 October 2026

## Who processes the data

The QR Kasa EET app was created by Miroslav Rode. The author runs no server and has no access
to the users' data.

## Data on the device

The app stores receipts, settings, the EET register certificate and access data (bank token,
Google sign-in) on the device. Passwords and tokens are kept in the system's secure storage.

## Payers' data

When checking QR payments, the app reads incoming payments from the user's bank account and
stores the payer's name and account number with the matched receipts. This data stays only in
the user's data.

## Where data is sent

Only where the user directs it:

- **Financial Administration of the Czech Republic (EET)** – sales data (tax ID, business
  premises, register ID, receipt number, date and amount), as required by the Czech act on the
  registration of sales.
- **Bank (Fio banka, a.s.)** – reading account transactions, if the user enters a token.
- **The user's Google Drive** – with synchronisation on, the register's data is stored in the
  app's hidden folder in the user's Drive. The app can access only this folder and cannot see
  any other files in the Drive.
- **Android system backup** – if the user has it on, the system backs up the app's database to
  the user's Google account. The certificate and passwords are not backed up.

## What the app does not do

It uses no advertising or analytics, does not track users, and does not sell or share data
with anyone else.

## Deleting data

Delete the data on the device by uninstalling the app or clearing its data. Delete the data in
Google Drive in the Drive settings: Manage apps → QR Kasa EET → Delete hidden app data.

## Contact

rodeforge@gmail.com
