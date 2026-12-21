-- v004: the user keeps a re-downloaded file. Additive: one new table.

-- A file listed as re-downloaded that the user chose to keep. `batch_id` is the newest delete batch
-- the listing matched when the user kept it; only a newer batch for the same content lists the file
-- again. No foreign key on `batch_id`: delete_batches ids are AUTOINCREMENT (never reused), and
-- undoing that batch must not bring back a file the user already kept. Rows go with their file.
CREATE TABLE redownload_dismissals (
    file_id      INTEGER PRIMARY KEY,
    batch_id     INTEGER NOT NULL,
    dismissed_at INTEGER NOT NULL,
    FOREIGN KEY (file_id) REFERENCES files(id) ON DELETE CASCADE
) STRICT;
