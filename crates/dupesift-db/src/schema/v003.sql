ALTER TABLE learned_embeddings ADD COLUMN phashes BLOB;

ALTER TABLE duplicate_groups ADD COLUMN origin TEXT NOT NULL DEFAULT 'phash'
    CHECK (origin IN ('phash', 'learned'));

CREATE INDEX idx_duplicate_groups_origin ON duplicate_groups(origin);

CREATE TABLE learned_relations (
    file_a          INTEGER NOT NULL,
    file_b          INTEGER NOT NULL,
    version         TEXT    NOT NULL,

    matched         INTEGER NOT NULL CHECK (matched IN (0, 1)),

    veto_hit        INTEGER NOT NULL DEFAULT 0 CHECK (veto_hit IN (0, 1)),

    phash_found     INTEGER NOT NULL DEFAULT 0 CHECK (phash_found IN (0, 1)),

    grade           TEXT CHECK (grade IS NULL OR grade IN ('CONFIRMED', 'NEEDS_REVIEW')),
    clip_file       INTEGER,
    score_x1000     INTEGER NOT NULL DEFAULT 0,
    explained_x1000 INTEGER NOT NULL DEFAULT 0,
    clip_start_ms   INTEGER,
    clip_end_ms     INTEGER,
    source_start_ms INTEGER,
    source_end_ms   INTEGER,
    matched_scenes  INTEGER,
    clip_scenes     INTEGER,
    created_at      INTEGER NOT NULL,
    PRIMARY KEY (file_a, file_b),
    FOREIGN KEY (file_a) REFERENCES files(id) ON DELETE CASCADE,
    FOREIGN KEY (file_b) REFERENCES files(id) ON DELETE CASCADE,
    CHECK (file_a < file_b)
) STRICT;

CREATE INDEX idx_learned_relations_b ON learned_relations(file_b);

CREATE TABLE learned_verified (
    file_id              INTEGER PRIMARY KEY,
    version              TEXT    NOT NULL,
    embedding_created_at INTEGER NOT NULL,
    FOREIGN KEY (file_id) REFERENCES files(id) ON DELETE CASCADE
) STRICT;

CREATE TRIGGER learned_relations_invalidate_delete AFTER DELETE ON learned_embeddings
BEGIN
    DELETE FROM learned_relations WHERE file_a = OLD.file_id OR file_b = OLD.file_id;
    DELETE FROM learned_verified WHERE file_id = OLD.file_id;
END;

CREATE TRIGGER learned_relations_invalidate_update AFTER UPDATE OF blob, content_hash, phashes ON learned_embeddings
WHEN OLD.blob IS NOT NEW.blob OR OLD.content_hash IS NOT NEW.content_hash OR OLD.phashes IS NOT NEW.phashes
BEGIN
    DELETE FROM learned_relations WHERE file_a = NEW.file_id OR file_b = NEW.file_id;
    DELETE FROM learned_verified WHERE file_id = NEW.file_id;
END;
