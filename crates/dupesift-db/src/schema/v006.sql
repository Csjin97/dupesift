ALTER TABLE delete_batch_files ADD COLUMN disposed_at INTEGER;
UPDATE delete_batch_files SET disposed_at = 0;
