-- v002: learned (SSCD) per-second embeddings for precise scan. Additive: no existing table changes and
-- the pHash fingerprint format is untouched. One row per (file, model); a model change leaves old rows
-- to be cleaned by model_id. A row is either DONE (blob present) or FAILED (error present).

CREATE TABLE learned_embeddings (
    file_id      INTEGER NOT NULL,
    model_id     TEXT    NOT NULL,
    status       TEXT    NOT NULL CHECK (status IN ('DONE','FAILED')),
    -- files.content_hash when the row was written; a row whose hash differs from the file is stale.
    content_hash BLOB,
    -- 1 fps samples; blob holds sample_count * dims int8 values, value = int8 * scale.
    sample_count INTEGER NOT NULL DEFAULT 0 CHECK (sample_count >= 0),
    dims         INTEGER NOT NULL DEFAULT 0 CHECK (dims >= 0),
    scale        REAL    NOT NULL DEFAULT 0,
    blob         BLOB,
    -- Samples whose embedding was copied from the previous sample (same pHash), for telemetry.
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

-- The same content always gives the same embedding: lookups by content let an exact copy reuse a row.
CREATE INDEX idx_learned_embeddings_content ON learned_embeddings(model_id, content_hash)
    WHERE status = 'DONE';

-- A file whose content changes gets extracted again. Indexing hashes a file only once another file
-- shares its size, so a first hash (NULL -> value) of unchanged content keeps the row.
CREATE TRIGGER learned_embeddings_invalidate AFTER UPDATE OF size_bytes, mtime_ns, content_hash ON files
WHEN OLD.size_bytes IS NOT NEW.size_bytes OR OLD.mtime_ns IS NOT NEW.mtime_ns
  OR (OLD.content_hash IS NOT NULL AND OLD.content_hash IS NOT NEW.content_hash)
BEGIN
    DELETE FROM learned_embeddings WHERE file_id = NEW.id;
END;
