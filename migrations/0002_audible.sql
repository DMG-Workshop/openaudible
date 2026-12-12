-- Audible accounts and their library catalog.
-- Tokens and device keys are NOT stored here; they live in the OS credential
-- store under "account/{id}".

BEGIN;

CREATE TABLE audible_accounts (
  id            INTEGER PRIMARY KEY,
  country_code  TEXT    NOT NULL,
  with_username INTEGER NOT NULL DEFAULT 0,
  display_name  TEXT,
  customer_id   TEXT,
  device_serial TEXT    NOT NULL,
  device_name   TEXT,
  state         TEXT    NOT NULL DEFAULT 'registered'
                CHECK (state IN ('registered', 'needs_reauth')),
  created_at    INTEGER NOT NULL,
  last_sync_at  INTEGER,
  last_error    TEXT
);

CREATE TABLE audible_items (
  account_id       INTEGER NOT NULL REFERENCES audible_accounts(id) ON DELETE CASCADE,
  asin             TEXT    NOT NULL,
  title            TEXT    NOT NULL,
  subtitle         TEXT,
  authors          TEXT    NOT NULL DEFAULT '',
  narrators        TEXT    NOT NULL DEFAULT '',
  series_json      TEXT    NOT NULL DEFAULT '[]',
  runtime_min      INTEGER,
  release_date     TEXT,
  purchase_date    TEXT,
  language         TEXT,
  cover_url        TEXT,
  pdf_url          TEXT,
  is_finished      INTEGER,
  percent_complete REAL,
  raw_json         TEXT    NOT NULL,
  first_seen_at    INTEGER NOT NULL,
  synced_at        INTEGER NOT NULL,
  -- Set when a sync no longer lists the item (returned or refunded). Never deleted.
  removed_at       INTEGER,
  PRIMARY KEY (account_id, asin)
);

CREATE INDEX audible_items_title ON audible_items(title COLLATE NOCASE);

CREATE TABLE audible_sync_runs (
  id          INTEGER PRIMARY KEY,
  account_id  INTEGER NOT NULL REFERENCES audible_accounts(id) ON DELETE CASCADE,
  started_at  INTEGER NOT NULL,
  finished_at INTEGER,
  pages       INTEGER NOT NULL DEFAULT 0,
  items       INTEGER NOT NULL DEFAULT 0,
  added       INTEGER NOT NULL DEFAULT 0,
  removed     INTEGER NOT NULL DEFAULT 0,
  error       TEXT
);

COMMIT;
