//! Account rows, catalog storage and the credential-store interface.

use super::{device::Credentials, library::LibraryItem, AudibleError};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::HashMap;

/// Where tokens and device keys live. The app uses the OS keychain; tests use
/// [`MemoryStore`]. Implementations may block; callers use `spawn_blocking`.
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>, AudibleError>;
    fn set(&self, key: &str, value: &str) -> Result<(), AudibleError>;
    fn delete(&self, key: &str) -> Result<(), AudibleError>;
}

#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, String>>);

impl SecretStore for MemoryStore {
    fn get(&self, key: &str) -> Result<Option<String>, AudibleError> {
        Ok(self.0.lock().get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), AudibleError> {
        self.0.lock().insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), AudibleError> {
        self.0.lock().remove(key);
        Ok(())
    }
}

pub fn secret_key(account_id: i64) -> String {
    format!("account/{account_id}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: i64,
    pub country_code: String,
    pub with_username: bool,
    pub display_name: Option<String>,
    pub device_name: Option<String>,
    /// `registered` or `needs_reauth`.
    pub state: String,
    pub created_at: i64,
    pub last_sync_at: Option<i64>,
    pub last_error: Option<String>,
    pub item_count: i64,
}

const ACCOUNT_COLS: &str = "a.id, a.country_code, a.with_username, a.display_name, a.device_name,
     a.state, a.created_at, a.last_sync_at, a.last_error,
     (SELECT COUNT(*) FROM audible_items i WHERE i.account_id = a.id AND i.removed_at IS NULL)";

fn account_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Account> {
    Ok(Account {
        id: r.get(0)?,
        country_code: r.get(1)?,
        with_username: r.get(2)?,
        display_name: r.get(3)?,
        device_name: r.get(4)?,
        state: r.get(5)?,
        created_at: r.get(6)?,
        last_sync_at: r.get(7)?,
        last_error: r.get(8)?,
        item_count: r.get(9)?,
    })
}

pub fn insert_account(c: &Connection, creds: &Credentials, now: i64) -> rusqlite::Result<i64> {
    c.execute(
        "INSERT INTO audible_accounts
           (country_code, with_username, display_name, customer_id, device_serial, device_name, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            creds.country_code,
            creds.with_username,
            creds.customer_name,
            creds.customer_id,
            creds.device_serial,
            creds.device_name,
            now
        ],
    )?;
    Ok(c.last_insert_rowid())
}

pub fn list_accounts(c: &Connection) -> rusqlite::Result<Vec<Account>> {
    let mut st = c.prepare(&format!(
        "SELECT {ACCOUNT_COLS} FROM audible_accounts a ORDER BY a.id"
    ))?;
    let rows = st.query_map([], account_row)?.collect();
    rows
}

pub fn get_account(c: &Connection, id: i64) -> rusqlite::Result<Option<Account>> {
    c.query_row(
        &format!("SELECT {ACCOUNT_COLS} FROM audible_accounts a WHERE a.id = ?1"),
        [id],
        account_row,
    )
    .optional()
}

pub fn set_state(
    c: &Connection,
    id: i64,
    state: &str,
    error: Option<&str>,
) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE audible_accounts SET state = ?2, last_error = ?3 WHERE id = ?1",
        params![id, state, error],
    )?;
    Ok(())
}

pub fn delete_account(c: &Connection, id: i64) -> rusqlite::Result<()> {
    c.execute("DELETE FROM audible_accounts WHERE id = ?1", [id])?;
    Ok(())
}

pub fn start_run(c: &Connection, account_id: i64, now: i64) -> rusqlite::Result<i64> {
    c.execute(
        "INSERT INTO audible_sync_runs (account_id, started_at) VALUES (?1, ?2)",
        params![account_id, now],
    )?;
    Ok(c.last_insert_rowid())
}

pub fn fail_run(
    c: &Connection,
    run_id: i64,
    account_id: i64,
    error: &str,
    now: i64,
) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE audible_sync_runs SET finished_at = ?2, error = ?3 WHERE id = ?1",
        params![run_id, now, error],
    )?;
    c.execute(
        "UPDATE audible_accounts SET last_error = ?2 WHERE id = ?1",
        params![account_id, error],
    )?;
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub pages: u32,
    pub items: usize,
    pub added: usize,
    pub removed: usize,
    pub retries: u32,
}

/// Saves a complete sync in one transaction: upserts every item, marks items
/// that are no longer listed as removed, and restores ones that came back.
pub fn save_sync(
    c: &mut Connection,
    account_id: i64,
    run_id: i64,
    items: &[LibraryItem],
    pages: u32,
    now: i64,
) -> rusqlite::Result<SyncReport> {
    let tx = c.transaction()?;
    let mut added = 0;
    {
        let mut exists =
            tx.prepare("SELECT 1 FROM audible_items WHERE account_id = ?1 AND asin = ?2")?;
        let mut up = tx.prepare(
            "INSERT INTO audible_items
               (account_id, asin, title, subtitle, authors, narrators, series_json, runtime_min,
                release_date, purchase_date, language, cover_url, pdf_url, is_finished,
                percent_complete, raw_json, first_seen_at, synced_at, removed_at, title_key, author_key)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?17, NULL, ?18, ?19)
             ON CONFLICT (account_id, asin) DO UPDATE SET
               title = excluded.title, subtitle = excluded.subtitle, authors = excluded.authors,
               narrators = excluded.narrators, series_json = excluded.series_json,
               runtime_min = excluded.runtime_min, release_date = excluded.release_date,
               purchase_date = excluded.purchase_date, language = excluded.language,
               cover_url = excluded.cover_url, pdf_url = excluded.pdf_url,
               is_finished = excluded.is_finished, percent_complete = excluded.percent_complete,
               raw_json = excluded.raw_json, synced_at = excluded.synced_at, removed_at = NULL,
               title_key = excluded.title_key, author_key = excluded.author_key",
        )?;
        for i in items {
            if !exists.exists(params![account_id, i.asin])? {
                added += 1;
            }
            up.execute(params![
                account_id,
                i.asin,
                i.title,
                i.subtitle,
                i.authors.join(", "),
                i.narrators.join(", "),
                serde_json::to_string(&i.series).unwrap_or_else(|_| "[]".into()),
                i.runtime_min,
                i.release_date,
                i.purchase_date,
                i.language,
                i.cover_url,
                i.pdf_url,
                i.is_finished,
                i.percent_complete,
                i.raw.to_string(),
                now,
                crate::matching::title_key(&i.title),
                crate::matching::author_key(&i.authors.join("; ")),
            ])?;
        }
    }
    let removed = tx.execute(
        "UPDATE audible_items SET removed_at = ?2
         WHERE account_id = ?1 AND removed_at IS NULL AND synced_at < ?2",
        params![account_id, now],
    )?;
    tx.execute(
        "UPDATE audible_sync_runs SET finished_at = ?2, pages = ?3, items = ?4, added = ?5, removed = ?6
         WHERE id = ?1",
        params![run_id, now, pages, items.len(), added, removed],
    )?;
    tx.execute(
        "UPDATE audible_accounts SET last_sync_at = ?2, last_error = NULL, state = 'registered'
         WHERE id = ?1",
        params![account_id, now],
    )?;
    tx.commit()?;
    Ok(SyncReport {
        pages,
        items: items.len(),
        added,
        removed,
        retries: 0,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogItem {
    pub account_id: i64,
    pub asin: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub authors: String,
    pub narrators: String,
    pub series: serde_json::Value,
    pub runtime_min: Option<i64>,
    pub release_date: Option<String>,
    pub purchase_date: Option<String>,
    pub cover_url: Option<String>,
    pub has_pdf: bool,
    pub is_finished: Option<bool>,
    pub percent_complete: Option<f64>,
    pub removed: bool,
    /// A local DRM-free book with the same title and author, if one was scanned.
    pub local_book_id: Option<i64>,
    /// Downloaded copy of the cover, if cached.
    pub cover_path: Option<String>,
    /// How `local_book_id` was found: "asin" (same ASIN in the file's tags or
    /// name) or "title" (same title and author keys).
    pub match_kind: Option<String>,
}

/// A cover that has no local copy, or whose URL changed since it was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCover {
    pub asin: String,
    pub url: String,
}

pub fn pending_covers(c: &Connection, account_id: i64) -> rusqlite::Result<Vec<PendingCover>> {
    let mut st = c.prepare(
        "SELECT asin, cover_url FROM audible_items
         WHERE account_id = ?1 AND removed_at IS NULL AND cover_url IS NOT NULL
           AND (cover_path IS NULL OR cover_source IS NOT cover_url)
         ORDER BY purchase_date DESC",
    )?;
    let rows = st
        .query_map([account_id], |r| {
            Ok(PendingCover {
                asin: r.get(0)?,
                url: r.get(1)?,
            })
        })?
        .collect();
    rows
}

pub fn set_cover(
    c: &Connection,
    account_id: i64,
    asin: &str,
    path: &str,
    source: &str,
) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE audible_items SET cover_path = ?3, cover_source = ?4
         WHERE account_id = ?1 AND asin = ?2",
        params![account_id, asin, path, source],
    )?;
    Ok(())
}

/// Catalog search over title, subtitle, authors, narrators and series.
/// Removed items are listed only when `include_removed` is set.
/// Catalog search parameters (also the shape the UI sends).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CatalogQuery {
    pub account_id: Option<i64>,
    pub query: String,
    pub include_removed: bool,
    /// Only items with no matching local book.
    pub not_on_disk: bool,
    pub offset: i64,
    pub limit: i64,
}

pub fn search_items(c: &Connection, q: &CatalogQuery) -> rusqlite::Result<Vec<CatalogItem>> {
    let like = format!(
        "%{}%",
        q.query
            .trim()
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    );
    let mut st = c.prepare(
        "SELECT * FROM (
           SELECT account_id, asin, title, subtitle, authors, narrators, series_json, runtime_min,
                  release_date, purchase_date, cover_url, pdf_url IS NOT NULL, is_finished,
                  percent_complete, removed_at IS NOT NULL,
                  COALESCE(asin_book, title_book) AS local_book_id,
                  cover_path,
                  CASE WHEN asin_book IS NOT NULL THEN 'asin'
                       WHEN title_book IS NOT NULL THEN 'title' END
           FROM (SELECT i.*,
                   (SELECT b.id FROM books b
                     WHERE b.asin = i.asin AND b.missing = 0
                     ORDER BY b.id LIMIT 1) AS asin_book,
                   -- A book whose ASIN belongs to another item in this account's
                   -- catalog is that item's copy, not this one's (editions share titles).
                   (SELECT b.id FROM books b
                     WHERE i.title_key <> '' AND b.title_key = i.title_key AND b.missing = 0
                       AND (b.author_key = '' OR i.author_key = '' OR b.author_key = i.author_key)
                       AND (b.asin = '' OR NOT EXISTS (
                             SELECT 1 FROM audible_items j
                              WHERE j.account_id = i.account_id AND j.asin = b.asin))
                     ORDER BY b.id LIMIT 1) AS title_book
                 FROM audible_items i) i
           WHERE (?1 IS NULL OR account_id = ?1)
             AND (?2 OR removed_at IS NULL)
             AND (title LIKE ?3 ESCAPE '\\' OR subtitle LIKE ?3 ESCAPE '\\'
                  OR authors LIKE ?3 ESCAPE '\\' OR narrators LIKE ?3 ESCAPE '\\'
                  OR series_json LIKE ?3 ESCAPE '\\'))
         WHERE (NOT ?6 OR local_book_id IS NULL)
         ORDER BY purchase_date DESC, title COLLATE NOCASE
         LIMIT ?4 OFFSET ?5",
    )?;
    let rows = st
        .query_map(
            params![
                q.account_id,
                q.include_removed,
                like,
                if q.limit <= 0 { 200 } else { q.limit.min(500) },
                q.offset.max(0),
                q.not_on_disk
            ],
            |r| {
                let series: String = r.get(6)?;
                Ok(CatalogItem {
                    account_id: r.get(0)?,
                    asin: r.get(1)?,
                    title: r.get(2)?,
                    subtitle: r.get(3)?,
                    authors: r.get(4)?,
                    narrators: r.get(5)?,
                    series: serde_json::from_str(&series).unwrap_or_default(),
                    runtime_min: r.get(7)?,
                    release_date: r.get(8)?,
                    purchase_date: r.get(9)?,
                    cover_url: r.get(10)?,
                    has_pdf: r.get(11)?,
                    is_finished: r.get(12)?,
                    percent_complete: r.get(13)?,
                    removed: r.get(14)?,
                    local_book_id: r.get(15)?,
                    cover_path: r.get(16)?,
                    match_kind: r.get(17)?,
                })
            },
        )?
        .collect();
    rows
}
