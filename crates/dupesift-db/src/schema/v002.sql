CREATE TABLE learned_embeddings (
    file_id      INTEGER NOT NULL,
    model_id     TEXT    NOT NULL,
    status       TEXT    NOT NULL CHECK (status IN ('DONE','FAILED')),

    content_hash BLOB,

    sample_count INTEGER NOT NULL DEFAULT 0 CHECK (sample_count >= 0),
    dims         INTEGER NOT NULL DEFAULT 0 CHECK (dims >= 0),
    scale        REAL    NOT NULL DEFAULT 0,
    blob         BLOB,

    reused       INTEGER NOT NULL DEFAULT 0,
    attempts     INTEGER NOT NULL DEFAULT 0,
    error        TEXT,
    created_at   INTEGER NOT NULL,
    PRIMARY KEY (file_id, model_id),
    FOREIGN KEY (file_id) REFERENCES files(id) ON DELETE CASCADE,
    CHECK ((status = 'DONE') = (blob IS NOT NULL)),
    CHECK (status = 'DONE' OR error IS NOT NULL),
    CHECK (blob IS NULL OR length(blob) = sample_count * dims)
) STRICT;

CREATE INDEX idx_learned_embeddings_content ON learned_embeddings(model_id, content_hash)
    WHERE status = 'DONE';

CREATE TRIGGER learned_embeddings_invalidate AFTER UPDATE OF size_bytes, mtime_ns, content_hash ON files
WHEN OLD.size_bytes IS NOT NEW.size_bytes OR OLD.mtime_ns IS NOT NEW.mtime_ns
  OR (OLD.content_hash IS NOT NULL AND OLD.content_hash IS NOT NEW.content_hash)
BEGIN
    DELETE FROM learned_embeddings WHERE file_id = NEW.id;
END;
