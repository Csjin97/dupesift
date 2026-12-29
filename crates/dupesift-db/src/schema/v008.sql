ALTER TABLE review_decisions ADD COLUMN recheck_since INTEGER;
ALTER TABLE review_decisions ADD COLUMN a_prior_tier1 BLOB;
ALTER TABLE review_decisions ADD COLUMN a_prior_format INTEGER;
ALTER TABLE review_decisions ADD COLUMN b_prior_tier1 BLOB;
ALTER TABLE review_decisions ADD COLUMN b_prior_format INTEGER;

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

CREATE TRIGGER review_recheck_after_update AFTER UPDATE OF tier1_id ON fingerprint_refs
 WHEN NEW.tier1_id IS NOT OLD.tier1_id AND NEW.format_version = OLD.format_version BEGIN
 UPDATE review_decisions SET recheck_since=COALESCE(recheck_since,CAST(strftime('%s','now') AS INTEGER))
  WHERE file_a=NEW.file_id OR file_b=NEW.file_id;
END;
