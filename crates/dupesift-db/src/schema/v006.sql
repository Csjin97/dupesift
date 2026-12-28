-- v006: record when a pending delete actually disposed of a file (trash, permanent delete or
-- link replacement). Recovery only treats a vanished original as deleted when this is set: on a
-- pooled share (Unraid shfs) one offline disk hides both the original and its staged copy while
-- the parent folder still lists from another disk, so absence alone is not proof of deletion.
-- Rows written before v006 keep the old absence-based inference (disposed_at = 0).
ALTER TABLE delete_batch_files ADD COLUMN disposed_at INTEGER;
UPDATE delete_batch_files SET disposed_at = 0;
