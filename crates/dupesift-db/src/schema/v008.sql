-- A file rewritten in place with the same length and a restored mtime keeps its ID, size and
-- mtime, so size and mtime alone keep an old review decision in force over new content.
-- The tier-1 fingerprint is deterministic for the same bytes at the same format version, so a
-- different tier-1 blob at the same format version is content-change evidence. A format change
-- (rebuild) is not, and leaves decisions alone. A decision under recheck is not applied
-- (`VALID_JOIN`); the row is kept and a new decision on the pair clears it.
ALTER TABLE review_decisions ADD COLUMN recheck_since INTEGER;
ALTER TABLE review_decisions ADD COLUMN a_prior_tier1 BLOB;
ALTER TABLE review_decisions ADD COLUMN a_prior_format INTEGER;
ALTER TABLE review_decisions ADD COLUMN b_prior_tier1 BLOB;
ALTER TABLE review_decisions ADD COLUMN b_prior_format INTEGER;

-- Forced re-analysis deletes the fingerprint row before the new one is stored. Remember the old
-- tier-1 blob hash (the blob is still there: its collection runs after the delete). Keep the
-- first one if the row is deleted again before a new fingerprint arrives.
CREATE TRIGGER review_recheck_capture BEFORE DELETE ON fingerprint_refs BEGIN
 UPDATE review_decisions SET a_prior_tier1=(SELECT hash FROM fingerprint_blobs WHERE id=OLD.tier1_id),
  a_prior_format=OLD.format_version WHERE file_a=OLD.file_id AND a_prior_tier1 IS NULL;
 UPDATE review_decisions SET b_prior_tier1=(SELECT hash FROM fingerprint_blobs WHERE id=OLD.tier1_id),
  b_prior_format=OLD.format_version WHERE file_b=OLD.file_id AND b_prior_tier1 IS NULL;
END;

CREATE TRIGGER review_recheck_after_insert AFTER INSERT ON fingerprint_refs BEGIN
 UPDATE review_decisions SET recheck_since=COALESCE(recheck_since,CAST(strftime('%s','now') AS INTEGER))
  WHERE file_a=NEW.file_id AND a_prior_format=NEW.format_version
   AND a_prior_tier1 IS NOT (SELECT hash FROM fingerprint_blobs WHERE id=NEW.tier1_id);
 UPDATE review_decisions SET recheck_since=COALESCE(recheck_since,CAST(strftime('%s','now') AS INTEGER))
  WHERE file_b=NEW.file_id AND b_prior_format=NEW.format_version
   AND b_prior_tier1 IS NOT (SELECT hash FROM fingerprint_blobs WHERE id=NEW.tier1_id);
 UPDATE review_decisions SET a_prior_tier1=NULL,a_prior_format=NULL
  WHERE file_a=NEW.file_id AND a_prior_tier1 IS NOT NULL;
 UPDATE review_decisions SET b_prior_tier1=NULL,b_prior_format=NULL
  WHERE file_b=NEW.file_id AND b_prior_tier1 IS NOT NULL;
END;

-- An in-place upsert keeps the row. Blobs are shared by hash, so a different tier-1 blob ID
-- means different bytes.
CREATE TRIGGER review_recheck_after_update AFTER UPDATE OF tier1_id ON fingerprint_refs
 WHEN NEW.tier1_id IS NOT OLD.tier1_id AND NEW.format_version = OLD.format_version BEGIN
 UPDATE review_decisions SET recheck_since=COALESCE(recheck_since,CAST(strftime('%s','now') AS INTEGER))
  WHERE file_a=NEW.file_id OR file_b=NEW.file_id;
END;
