-- Keys that link Audible catalog items to local books (see src/matching.rs).
-- Filled by the scanner and the catalog sync; older rows are backfilled on open.
BEGIN;

ALTER TABLE books ADD COLUMN title_key TEXT NOT NULL DEFAULT '';
ALTER TABLE books ADD COLUMN author_key TEXT NOT NULL DEFAULT '';
CREATE INDEX books_title_key ON books(title_key);

ALTER TABLE audible_items ADD COLUMN title_key TEXT NOT NULL DEFAULT '';
ALTER TABLE audible_items ADD COLUMN author_key TEXT NOT NULL DEFAULT '';
CREATE INDEX audible_items_title_key ON audible_items(title_key);

COMMIT;
