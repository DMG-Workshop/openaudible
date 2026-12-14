-- Local copies of Audible cover images (see src/audible/covers.rs).
-- cover_source is the URL cover_path was downloaded from; a changed URL is fetched again.
BEGIN;

ALTER TABLE audible_items ADD COLUMN cover_path TEXT;
ALTER TABLE audible_items ADD COLUMN cover_source TEXT;

COMMIT;
