CREATE TABLE redownload_dismissals (
    file_id      INTEGER PRIMARY KEY,
    batch_id     INTEGER NOT NULL,
    dismissed_at INTEGER NOT NULL,
    FOREIGN KEY (file_id) REFERENCES files(id) ON DELETE CASCADE
) STRICT;
