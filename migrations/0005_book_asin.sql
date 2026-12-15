-- Audible ASIN read from a local file's tags or file name (see src/matching.rs).
-- A catalog item matches a local book with the same ASIN before any title match.
BEGIN;

ALTER TABLE books ADD COLUMN asin TEXT NOT NULL DEFAULT '';
CREATE INDEX books_asin ON books(asin) WHERE asin <> '';

-- Existing books have no ASIN yet: mark every file changed so the next scan
-- probes them again. Nothing else about the files is touched.
UPDATE book_files SET mtime_ms = -1;

COMMIT;
