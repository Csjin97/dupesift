-- dupesift baseline schema (v001). Released in v0.3.0: immutable, every change is a new v002+
-- migration. Generated once from the final vidcull v042 chain.
-- dupesift_blob_hash is registered by Rust on every connection (connection.rs).

PRAGMA application_id = 1146114886; -- 'DPSF'

CREATE TABLE files (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    path          TEXT    NOT NULL UNIQUE,
    size_bytes    INTEGER NOT NULL,
    mtime_ns      INTEGER NOT NULL,
    inode         INTEGER,
    content_hash  BLOB,   -- 32-byte BLAKE3, NULL until Phase 3 hashes it
    codec         TEXT,
    container     TEXT,
    duration_ms   INTEGER,
    fps_x1000     INTEGER, -- fps * 1000 to keep integer-only storage
    bitrate_bps   INTEGER,
    width_px      INTEGER,
    height_px     INTEGER,
    first_seen_at INTEGER NOT NULL,
    last_seen_at  INTEGER NOT NULL,
    deleted_at    INTEGER
, laplacian_variance REAL, dct_energy REAL, bpp REAL, encoder_tags TEXT, quick_hash BLOB, quick_hash_version INTEGER, path_key TEXT) STRICT;

CREATE INDEX idx_files_content_hash ON files(content_hash) WHERE content_hash IS NOT NULL;

CREATE INDEX idx_files_last_seen ON files(last_seen_at);

CREATE TABLE duplicate_groups (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    trust_level  TEXT    NOT NULL CHECK (trust_level IN ('EXACT','VERY_LIKELY','POSSIBLE')),
    best_file_id INTEGER,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL, non_transitive INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY (best_file_id) REFERENCES files(id) ON DELETE SET NULL
) STRICT;

CREATE TABLE duplicate_group_members (
    group_id INTEGER NOT NULL,
    file_id  INTEGER NOT NULL,
    PRIMARY KEY (group_id, file_id),
    FOREIGN KEY (group_id) REFERENCES duplicate_groups(id) ON DELETE CASCADE,
    FOREIGN KEY (file_id)  REFERENCES files(id)            ON DELETE CASCADE
) STRICT;

CREATE INDEX idx_duplicate_group_members_file ON duplicate_group_members(file_id);

CREATE TABLE similarity_edges (
    group_id    INTEGER NOT NULL,
    file_a      INTEGER NOT NULL,
    file_b      INTEGER NOT NULL,
    score_x1000 INTEGER NOT NULL, clip_start_ms   INTEGER, clip_end_ms     INTEGER, source_start_ms INTEGER, source_end_ms   INTEGER, matched_scenes  INTEGER, clip_scenes     INTEGER, intro_outro INTEGER NOT NULL DEFAULT 0, -- similarity score * 1000, integer-only
    PRIMARY KEY (group_id, file_a, file_b),
    FOREIGN KEY (group_id) REFERENCES duplicate_groups(id) ON DELETE CASCADE,
    FOREIGN KEY (file_a)   REFERENCES files(id)            ON DELETE CASCADE,
    FOREIGN KEY (file_b)   REFERENCES files(id)            ON DELETE CASCADE,
    CHECK (file_a < file_b) -- canonicalize ordering to dedupe edges
) STRICT;

CREATE INDEX idx_similarity_edges_group ON similarity_edges(group_id);

CREATE TABLE scan_state (
    root_path     TEXT PRIMARY KEY,
    last_scan_at  INTEGER NOT NULL,
    cursor        BLOB,             -- opaque resume cursor (postcard)
    files_seen    INTEGER NOT NULL DEFAULT 0,
    bytes_seen    INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE task_queue (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    kind          TEXT    NOT NULL,
    state         TEXT    NOT NULL CHECK (state IN ('PENDING','RUNNING','DONE','FAILED')),
    priority      INTEGER NOT NULL DEFAULT 0,
    payload       BLOB,
    attempts      INTEGER NOT NULL DEFAULT 0,
    enqueued_at   INTEGER NOT NULL,
    started_at    INTEGER,
    finished_at   INTEGER,
    last_error    TEXT
, size_bytes INTEGER NOT NULL DEFAULT 0, path TEXT) STRICT;

CREATE INDEX idx_task_queue_state ON task_queue(state, priority DESC, enqueued_at);

-- Directories listed as empty while active files are recorded under them. Removal waits for user confirmation.
CREATE TABLE missing_holds (
    dir_key        TEXT    PRIMARY KEY,
    dir_path       TEXT    NOT NULL,
    root_key       TEXT    NOT NULL,
    file_count     INTEGER NOT NULL,
    files_digest   BLOB    NOT NULL,
    revision       INTEGER NOT NULL,
    first_seen_at  INTEGER NOT NULL,
    last_seen_at   INTEGER NOT NULL,
    last_online_at INTEGER,
    dismissed_rev  INTEGER
) STRICT;

CREATE TABLE regroup_queue (
    file_id      INTEGER PRIMARY KEY,
    enqueued_at  INTEGER NOT NULL, revision INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY (file_id) REFERENCES files(id) ON DELETE CASCADE
) STRICT;

CREATE TABLE system_metadata (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

CREATE TABLE daemon_settings (
    id      INTEGER PRIMARY KEY CHECK (id = 1),
    payload BLOB    NOT NULL
) STRICT;

CREATE TABLE partial_index_files (
    file_id     INTEGER PRIMARY KEY,
    scene_count INTEGER NOT NULL,
    FOREIGN KEY (file_id) REFERENCES files(id) ON DELETE CASCADE
) STRICT;

CREATE TABLE delete_batches (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    group_id      INTEGER NOT NULL,  -- no FK: the batch may have dropped the group row itself
    trust_level   TEXT    NOT NULL CHECK (trust_level IN ('EXACT','VERY_LIKELY','POSSIBLE')),
    best_file_id  INTEGER,           -- the group's best pointer at delete time
    group_dropped INTEGER NOT NULL CHECK (group_dropped IN (0,1)),
    mode          TEXT    NOT NULL CHECK (mode IN ('TRASH','PERMANENT')),
    created_at    INTEGER NOT NULL
, status TEXT NOT NULL DEFAULT 'COMMITTED'
        CHECK (status IN ('PENDING', 'COMMITTED')), non_transitive INTEGER NOT NULL DEFAULT 0, batch_kind TEXT NOT NULL DEFAULT 'GROUP'
    CHECK (batch_kind IN ('GROUP', 'REDOWNLOAD')), link_kind TEXT
    CHECK (link_kind IN ('HARD', 'SYMBOLIC')), undone_at INTEGER) STRICT;

CREATE TABLE delete_batch_files (
    batch_id INTEGER NOT NULL,
    file_id  INTEGER NOT NULL,
    path     TEXT    NOT NULL,
    role     TEXT    NOT NULL CHECK (role IN ('DELETED','SURVIVOR')),
    PRIMARY KEY (batch_id, file_id),
    FOREIGN KEY (batch_id) REFERENCES delete_batches(id) ON DELETE CASCADE,
    FOREIGN KEY (file_id)  REFERENCES files(id)          ON DELETE CASCADE
) STRICT;

CREATE INDEX idx_task_queue_dequeue
    ON task_queue(state, kind, priority DESC, enqueued_at);

CREATE INDEX idx_task_queue_active_payload
    ON task_queue(kind, payload) WHERE state IN ('PENDING', 'RUNNING');

CREATE INDEX idx_dup_groups_trust
    ON duplicate_groups(trust_level, id);

CREATE INDEX idx_task_queue_failed_payload
    ON task_queue(payload, size_bytes) WHERE state = 'FAILED';

CREATE TABLE near_index_files (
    file_id INTEGER PRIMARY KEY,
    phash   INTEGER NOT NULL,
    FOREIGN KEY (file_id) REFERENCES files(id) ON DELETE CASCADE
) STRICT;

CREATE TABLE near_band_postings (
    band       INTEGER NOT NULL,
    band_value INTEGER NOT NULL,
    file_id    INTEGER NOT NULL,
    PRIMARY KEY (band, band_value, file_id),
    FOREIGN KEY (file_id) REFERENCES files(id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

CREATE INDEX idx_near_band_postings_file ON near_band_postings(file_id);

CREATE TABLE fingerprint_signals (
    file_id           INTEGER PRIMARY KEY,
    edge_hash         INTEGER NOT NULL,
    center_crop_phash INTEGER NOT NULL,
    audio_fingerprint BLOB,
    FOREIGN KEY (file_id) REFERENCES files(id) ON DELETE CASCADE
) STRICT;

CREATE TRIGGER regroup_revision_insert AFTER INSERT ON regroup_queue BEGIN
    UPDATE system_metadata SET value = CAST(CAST(value AS INTEGER) + 1 AS TEXT)
        WHERE key = 'regroup_revision';
    UPDATE regroup_queue SET revision = (
        SELECT CAST(value AS INTEGER) FROM system_metadata WHERE key = 'regroup_revision'
    ) WHERE file_id = NEW.file_id;
END;

CREATE TRIGGER regroup_revision_update AFTER UPDATE OF enqueued_at ON regroup_queue BEGIN
    UPDATE system_metadata SET value = CAST(CAST(value AS INTEGER) + 1 AS TEXT)
        WHERE key = 'regroup_revision';
    UPDATE regroup_queue SET revision = (
        SELECT CAST(value AS INTEGER) FROM system_metadata WHERE key = 'regroup_revision'
    ) WHERE file_id = NEW.file_id;
END;

CREATE INDEX idx_task_path_state ON task_queue(path, state, priority);

CREATE TABLE progress_paths (identity TEXT PRIMARY KEY, indexed INTEGER NOT NULL DEFAULT 0, size_bytes INTEGER NOT NULL DEFAULT 0, null_payload INTEGER NOT NULL DEFAULT 0, fg_pending INTEGER NOT NULL DEFAULT 0, fg_running INTEGER NOT NULL DEFAULT 0, part_pending INTEGER NOT NULL DEFAULT 0, part_running INTEGER NOT NULL DEFAULT 0, part_done INTEGER NOT NULL DEFAULT 0, partial_available INTEGER NOT NULL DEFAULT 0) STRICT;

CREATE TABLE progress_totals (id INTEGER PRIMARY KEY CHECK(id=1), pending INTEGER NOT NULL DEFAULT 0, running INTEGER NOT NULL DEFAULT 0, done INTEGER NOT NULL DEFAULT 0, partial_pending INTEGER NOT NULL DEFAULT 0, partial_running INTEGER NOT NULL DEFAULT 0, partial_done INTEGER NOT NULL DEFAULT 0, indexed_bytes INTEGER NOT NULL DEFAULT 0, pending_bytes INTEGER NOT NULL DEFAULT 0) STRICT;

CREATE TRIGGER progress_paths_insert AFTER INSERT ON progress_paths BEGIN
 UPDATE progress_totals SET pending = pending + (NEW.fg_pending > 0),
 running = running + (NEW.fg_running > 0),
 done = done + (NEW.indexed = 1 AND NEW.fg_pending = 0 AND NEW.fg_running = 0),
 partial_pending = partial_pending + (NEW.part_pending > 0 AND (NEW.indexed = 1 OR NEW.null_payload = 1)),
 partial_running = partial_running + (NEW.part_running > 0 AND (NEW.indexed = 1 OR NEW.null_payload = 1)),
 partial_done = partial_done + ((NEW.part_done > 0 OR NEW.partial_available = 1) AND (NEW.indexed = 1 OR NEW.null_payload = 1)),
 indexed_bytes = indexed_bytes + NEW.size_bytes WHERE id=1;
END;

CREATE TRIGGER progress_paths_update AFTER UPDATE ON progress_paths BEGIN
 UPDATE progress_totals SET pending = pending + (NEW.fg_pending > 0) - (OLD.fg_pending > 0),
 running = running + (NEW.fg_running > 0) - (OLD.fg_running > 0),
 done = done + (NEW.indexed = 1 AND NEW.fg_pending = 0 AND NEW.fg_running = 0) - (OLD.indexed = 1 AND OLD.fg_pending = 0 AND OLD.fg_running = 0),
 partial_pending = partial_pending + (NEW.part_pending > 0 AND (NEW.indexed = 1 OR NEW.null_payload = 1)) - (OLD.part_pending > 0 AND (OLD.indexed = 1 OR OLD.null_payload = 1)),
 partial_running = partial_running + (NEW.part_running > 0 AND (NEW.indexed = 1 OR NEW.null_payload = 1)) - (OLD.part_running > 0 AND (OLD.indexed = 1 OR OLD.null_payload = 1)),
 partial_done = partial_done + ((NEW.part_done > 0 OR NEW.partial_available = 1) AND (NEW.indexed = 1 OR NEW.null_payload = 1)) - ((OLD.part_done > 0 OR OLD.partial_available = 1) AND (OLD.indexed = 1 OR OLD.null_payload = 1)),
 indexed_bytes = indexed_bytes + NEW.size_bytes - OLD.size_bytes WHERE id=1;
END;

CREATE TRIGGER progress_paths_delete AFTER DELETE ON progress_paths BEGIN
 UPDATE progress_totals SET pending = pending - (OLD.fg_pending > 0),
 running = running - (OLD.fg_running > 0),
 done = done - (OLD.indexed = 1 AND OLD.fg_pending = 0 AND OLD.fg_running = 0),
 partial_pending = partial_pending - (OLD.part_pending > 0 AND (OLD.indexed = 1 OR OLD.null_payload = 1)),
 partial_running = partial_running - (OLD.part_running > 0 AND (OLD.indexed = 1 OR OLD.null_payload = 1)),
 partial_done = partial_done - ((OLD.part_done > 0 OR OLD.partial_available = 1) AND (OLD.indexed = 1 OR OLD.null_payload = 1)),
 indexed_bytes = indexed_bytes - OLD.size_bytes WHERE id=1;
END;

CREATE TRIGGER progress_task_insert AFTER INSERT ON task_queue BEGIN
 INSERT INTO progress_paths(identity, null_payload) VALUES(CASE WHEN NEW.path IS NOT NULL THEN 'p:' || NEW.path WHEN NEW.payload IS NOT NULL THEN 'b:' || hex(NEW.payload) ELSE 't:' || NEW.id END, NEW.payload IS NULL) ON CONFLICT(identity) DO NOTHING;
 UPDATE progress_paths SET fg_pending = fg_pending + (NEW.priority >= 0 AND NEW.state = 'PENDING'), fg_running = fg_running + (NEW.priority >= 0 AND NEW.state = 'RUNNING'), part_pending = part_pending + (NEW.priority = -200 AND NEW.state = 'PENDING'), part_running = part_running + (NEW.priority = -200 AND NEW.state = 'RUNNING'), part_done = part_done + (NEW.priority = -200 AND NEW.state = 'DONE') WHERE identity = CASE WHEN NEW.path IS NOT NULL THEN 'p:' || NEW.path WHEN NEW.payload IS NOT NULL THEN 'b:' || hex(NEW.payload) ELSE 't:' || NEW.id END;
 UPDATE progress_totals SET pending_bytes = pending_bytes + CASE WHEN NEW.state IN ('PENDING','RUNNING') THEN NEW.size_bytes ELSE 0 END WHERE id=1;
END;

CREATE TRIGGER progress_task_update AFTER UPDATE OF state, priority, payload, path, size_bytes ON task_queue BEGIN
 UPDATE progress_paths SET fg_pending = fg_pending - (OLD.priority >= 0 AND OLD.state = 'PENDING'), fg_running = fg_running - (OLD.priority >= 0 AND OLD.state = 'RUNNING'), part_pending = part_pending - (OLD.priority = -200 AND OLD.state = 'PENDING'), part_running = part_running - (OLD.priority = -200 AND OLD.state = 'RUNNING'), part_done = part_done - (OLD.priority = -200 AND OLD.state = 'DONE') WHERE identity = CASE WHEN OLD.path IS NOT NULL THEN 'p:' || OLD.path WHEN OLD.payload IS NOT NULL THEN 'b:' || hex(OLD.payload) ELSE 't:' || OLD.id END;
 UPDATE progress_totals SET pending_bytes = pending_bytes - CASE WHEN OLD.state IN ('PENDING','RUNNING') THEN OLD.size_bytes ELSE 0 END WHERE id=1;
 INSERT INTO progress_paths(identity, null_payload) VALUES(CASE WHEN NEW.path IS NOT NULL THEN 'p:' || NEW.path WHEN NEW.payload IS NOT NULL THEN 'b:' || hex(NEW.payload) ELSE 't:' || NEW.id END, NEW.payload IS NULL) ON CONFLICT(identity) DO NOTHING;
 UPDATE progress_paths SET fg_pending = fg_pending + (NEW.priority >= 0 AND NEW.state = 'PENDING'), fg_running = fg_running + (NEW.priority >= 0 AND NEW.state = 'RUNNING'), part_pending = part_pending + (NEW.priority = -200 AND NEW.state = 'PENDING'), part_running = part_running + (NEW.priority = -200 AND NEW.state = 'RUNNING'), part_done = part_done + (NEW.priority = -200 AND NEW.state = 'DONE') WHERE identity = CASE WHEN NEW.path IS NOT NULL THEN 'p:' || NEW.path WHEN NEW.payload IS NOT NULL THEN 'b:' || hex(NEW.payload) ELSE 't:' || NEW.id END;
 UPDATE progress_totals SET pending_bytes = pending_bytes + CASE WHEN NEW.state IN ('PENDING','RUNNING') THEN NEW.size_bytes ELSE 0 END WHERE id=1;
END;

CREATE TRIGGER progress_task_delete AFTER DELETE ON task_queue BEGIN
 UPDATE progress_paths SET fg_pending = fg_pending - (OLD.priority >= 0 AND OLD.state = 'PENDING'), fg_running = fg_running - (OLD.priority >= 0 AND OLD.state = 'RUNNING'), part_pending = part_pending - (OLD.priority = -200 AND OLD.state = 'PENDING'), part_running = part_running - (OLD.priority = -200 AND OLD.state = 'RUNNING'), part_done = part_done - (OLD.priority = -200 AND OLD.state = 'DONE') WHERE identity = CASE WHEN OLD.path IS NOT NULL THEN 'p:' || OLD.path WHEN OLD.payload IS NOT NULL THEN 'b:' || hex(OLD.payload) ELSE 't:' || OLD.id END;
 UPDATE progress_totals SET pending_bytes = pending_bytes - CASE WHEN OLD.state IN ('PENDING','RUNNING') THEN OLD.size_bytes ELSE 0 END WHERE id=1;
END;

CREATE TABLE matching_revision (id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL);

CREATE TRIGGER matching_revision_files_insert AFTER INSERT ON files BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_files_update AFTER UPDATE ON files WHEN OLD.path IS NOT NEW.path OR OLD.size_bytes IS NOT NEW.size_bytes OR OLD.mtime_ns IS NOT NEW.mtime_ns OR OLD.content_hash IS NOT NEW.content_hash OR OLD.deleted_at IS NOT NEW.deleted_at OR OLD.duration_ms IS NOT NEW.duration_ms OR OLD.width_px IS NOT NEW.width_px OR OLD.height_px IS NOT NEW.height_px OR OLD.bitrate_bps IS NOT NEW.bitrate_bps OR OLD.codec IS NOT NEW.codec OR OLD.fps_x1000 IS NOT NEW.fps_x1000 OR OLD.laplacian_variance IS NOT NEW.laplacian_variance OR OLD.dct_energy IS NOT NEW.dct_energy OR OLD.bpp IS NOT NEW.bpp OR OLD.encoder_tags IS NOT NEW.encoder_tags BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_files_delete AFTER DELETE ON files BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_fingerprint_signals_insert AFTER INSERT ON fingerprint_signals BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_fingerprint_signals_update AFTER UPDATE ON fingerprint_signals BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_fingerprint_signals_delete AFTER DELETE ON fingerprint_signals BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_duplicate_groups_insert AFTER INSERT ON duplicate_groups BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_duplicate_groups_update AFTER UPDATE ON duplicate_groups BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_duplicate_groups_delete AFTER DELETE ON duplicate_groups BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_duplicate_group_members_insert AFTER INSERT ON duplicate_group_members BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_duplicate_group_members_update AFTER UPDATE ON duplicate_group_members BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_duplicate_group_members_delete AFTER DELETE ON duplicate_group_members BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_similarity_edges_insert AFTER INSERT ON similarity_edges BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_similarity_edges_update AFTER UPDATE ON similarity_edges BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_similarity_edges_delete AFTER DELETE ON similarity_edges BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TABLE scan_runs (
    root TEXT PRIMARY KEY,
    rules BLOB NOT NULL,
    completed INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE scan_directories (
    root TEXT NOT NULL REFERENCES scan_runs(root) ON DELETE CASCADE,
    path TEXT NOT NULL,
    done INTEGER NOT NULL DEFAULT 0,
    files_seen INTEGER NOT NULL DEFAULT 0,
    bytes_seen INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(root,path)
) STRICT;

CREATE INDEX idx_scan_directories_pending ON scan_directories(root,done,path);

CREATE TABLE fingerprint_refs (
 file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
 tier1_id INTEGER NOT NULL REFERENCES fingerprint_blobs(id),
 tier2_id INTEGER REFERENCES fingerprint_blobs(id),
 partial_id INTEGER REFERENCES fingerprint_blobs(id),
 format_version INTEGER NOT NULL,
 created_at INTEGER NOT NULL,
 partial_skip_reason TEXT,
 partial_skip_size_bytes INTEGER,
 partial_skip_mtime_ns INTEGER
) STRICT;

CREATE TRIGGER matching_revision_fingerprint_refs_insert AFTER INSERT ON fingerprint_refs BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_fingerprint_refs_update AFTER UPDATE ON fingerprint_refs BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE TRIGGER matching_revision_fingerprint_refs_delete AFTER DELETE ON fingerprint_refs BEGIN UPDATE matching_revision SET revision=revision+1 WHERE id=1; END;

CREATE INDEX idx_fingerprint_refs_tier1_id ON fingerprint_refs(tier1_id);

CREATE INDEX idx_fingerprint_refs_tier2_id ON fingerprint_refs(tier2_id);

CREATE INDEX idx_fingerprint_refs_partial_id ON fingerprint_refs(partial_id);

CREATE INDEX idx_files_active_size ON files(size_bytes) WHERE deleted_at IS NULL;

CREATE UNIQUE INDEX idx_files_path_key ON files(path_key);

CREATE TABLE fingerprint_blobs (
 id INTEGER PRIMARY KEY,
 hash BLOB NOT NULL UNIQUE,
 data BLOB NOT NULL
) STRICT;

CREATE TRIGGER fingerprint_blob_gc_delete AFTER DELETE ON fingerprint_refs BEGIN
 DELETE FROM fingerprint_blobs WHERE id IN (OLD.tier1_id,OLD.tier2_id,OLD.partial_id) AND NOT EXISTS(SELECT 1 FROM fingerprint_refs WHERE tier1_id=fingerprint_blobs.id) AND NOT EXISTS(SELECT 1 FROM fingerprint_refs WHERE tier2_id=fingerprint_blobs.id) AND NOT EXISTS(SELECT 1 FROM fingerprint_refs WHERE partial_id=fingerprint_blobs.id);
END;

CREATE TRIGGER fingerprint_blob_gc_update AFTER UPDATE ON fingerprint_refs BEGIN
 DELETE FROM fingerprint_blobs WHERE id IN (OLD.tier1_id,OLD.tier2_id,OLD.partial_id) AND NOT EXISTS(SELECT 1 FROM fingerprint_refs WHERE tier1_id=fingerprint_blobs.id) AND NOT EXISTS(SELECT 1 FROM fingerprint_refs WHERE tier2_id=fingerprint_blobs.id) AND NOT EXISTS(SELECT 1 FROM fingerprint_refs WHERE partial_id=fingerprint_blobs.id);
END;

CREATE VIEW fingerprints AS
 SELECT r.file_id, t1.data AS tier1_global, t2.data AS tier2_temporal,
 r.format_version,r.created_at,p.data AS partial_temporal,
 r.partial_skip_reason,r.partial_skip_size_bytes,r.partial_skip_mtime_ns
 FROM fingerprint_refs r
 JOIN fingerprint_blobs t1 ON t1.id=r.tier1_id
 LEFT JOIN fingerprint_blobs t2 ON t2.id=r.tier2_id
 LEFT JOIN fingerprint_blobs p ON p.id=r.partial_id;

CREATE TRIGGER fingerprints_insert INSTEAD OF INSERT ON fingerprints BEGIN
 INSERT OR IGNORE INTO fingerprint_blobs(hash,data) SELECT dupesift_blob_hash(NEW.tier1_global),NEW.tier1_global WHERE NEW.tier1_global IS NOT NULL;
 INSERT OR IGNORE INTO fingerprint_blobs(hash,data) SELECT dupesift_blob_hash(NEW.tier2_temporal),NEW.tier2_temporal WHERE NEW.tier2_temporal IS NOT NULL;
 INSERT OR IGNORE INTO fingerprint_blobs(hash,data) SELECT dupesift_blob_hash(NEW.partial_temporal),NEW.partial_temporal WHERE NEW.partial_temporal IS NOT NULL;
 INSERT INTO fingerprint_refs(file_id,tier1_id,tier2_id,partial_id,format_version,created_at,partial_skip_reason,partial_skip_size_bytes,partial_skip_mtime_ns)
 VALUES(NEW.file_id,(SELECT id FROM fingerprint_blobs WHERE hash=dupesift_blob_hash(NEW.tier1_global)),
 (SELECT id FROM fingerprint_blobs WHERE hash=dupesift_blob_hash(NEW.tier2_temporal)),(SELECT id FROM fingerprint_blobs WHERE hash=dupesift_blob_hash(NEW.partial_temporal)),
 NEW.format_version,NEW.created_at,NEW.partial_skip_reason,NEW.partial_skip_size_bytes,NEW.partial_skip_mtime_ns)
 ON CONFLICT(file_id) DO UPDATE SET tier1_id=excluded.tier1_id,tier2_id=excluded.tier2_id,partial_id=excluded.partial_id,
 format_version=excluded.format_version,created_at=excluded.created_at,partial_skip_reason=excluded.partial_skip_reason,
 partial_skip_size_bytes=excluded.partial_skip_size_bytes,partial_skip_mtime_ns=excluded.partial_skip_mtime_ns;
END;

CREATE TRIGGER fingerprints_update INSTEAD OF UPDATE ON fingerprints BEGIN
 INSERT OR IGNORE INTO fingerprint_blobs(hash,data) SELECT dupesift_blob_hash(NEW.tier1_global),NEW.tier1_global WHERE NEW.tier1_global IS NOT NULL;
 INSERT OR IGNORE INTO fingerprint_blobs(hash,data) SELECT dupesift_blob_hash(NEW.tier2_temporal),NEW.tier2_temporal WHERE NEW.tier2_temporal IS NOT NULL;
 INSERT OR IGNORE INTO fingerprint_blobs(hash,data) SELECT dupesift_blob_hash(NEW.partial_temporal),NEW.partial_temporal WHERE NEW.partial_temporal IS NOT NULL;
 INSERT INTO fingerprint_refs(file_id,tier1_id,tier2_id,partial_id,format_version,created_at,partial_skip_reason,partial_skip_size_bytes,partial_skip_mtime_ns)
 VALUES(NEW.file_id,(SELECT id FROM fingerprint_blobs WHERE hash=dupesift_blob_hash(NEW.tier1_global)),
 (SELECT id FROM fingerprint_blobs WHERE hash=dupesift_blob_hash(NEW.tier2_temporal)),(SELECT id FROM fingerprint_blobs WHERE hash=dupesift_blob_hash(NEW.partial_temporal)),
 NEW.format_version,NEW.created_at,NEW.partial_skip_reason,NEW.partial_skip_size_bytes,NEW.partial_skip_mtime_ns)
 ON CONFLICT(file_id) DO UPDATE SET tier1_id=excluded.tier1_id,tier2_id=excluded.tier2_id,partial_id=excluded.partial_id,
 format_version=excluded.format_version,created_at=excluded.created_at,partial_skip_reason=excluded.partial_skip_reason,
 partial_skip_size_bytes=excluded.partial_skip_size_bytes,partial_skip_mtime_ns=excluded.partial_skip_mtime_ns;
END;

CREATE TABLE review_decisions (
    file_a INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    file_b INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    decision TEXT NOT NULL CHECK (decision IN ('not_duplicate', 'keep_both', 'hold')),
    a_size_bytes INTEGER NOT NULL,
    a_mtime_ns INTEGER NOT NULL,
    b_size_bytes INTEGER NOT NULL,
    b_mtime_ns INTEGER NOT NULL,
    decided_at INTEGER NOT NULL,
    PRIMARY KEY (file_a, file_b),
    CHECK (file_a < file_b)
) WITHOUT ROWID, STRICT;

CREATE INDEX review_decisions_by_file_b ON review_decisions(file_b);

CREATE TABLE staging_review_decisions (
    path_a TEXT NOT NULL,
    path_b TEXT NOT NULL,
    decision TEXT NOT NULL CHECK (decision IN ('not_duplicate', 'keep_both', 'hold')),
    a_size_bytes INTEGER NOT NULL,
    a_mtime_ns INTEGER NOT NULL,
    b_size_bytes INTEGER NOT NULL,
    b_mtime_ns INTEGER NOT NULL,
    a_hash BLOB,
    b_hash BLOB,
    decided_at INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'applied', 'invalidated', 'orphaned')),
    applied_at INTEGER,
    PRIMARY KEY (path_a, path_b),
    CHECK (path_a < path_b)
) WITHOUT ROWID, STRICT;

CREATE INDEX idx_staging_review_decisions_status ON staging_review_decisions(status);

CREATE TABLE file_analysis_state (
 file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
 hash_checked_size_bytes INTEGER NOT NULL,
 hash_checked_mtime_ns INTEGER NOT NULL,
 hash_policy_version INTEGER NOT NULL
) STRICT;

CREATE TABLE analysis_requirements (
 id INTEGER PRIMARY KEY CHECK(id=1),
 generation INTEGER NOT NULL DEFAULT 0,
 exact_enabled INTEGER NOT NULL CHECK(exact_enabled IN (0,1)),
 reencoded_enabled INTEGER NOT NULL CHECK(reencoded_enabled IN (0,1)),
 partial_enabled INTEGER NOT NULL CHECK(partial_enabled IN (0,1)),
 CHECK(exact_enabled OR reencoded_enabled OR partial_enabled)
) STRICT;

CREATE VIEW file_analysis_evidence AS
 SELECT f.id AS file_id, (s.hash_checked_size_bytes=f.size_bytes AND s.hash_checked_mtime_ns=f.mtime_ns
 AND s.hash_policy_version=1
 AND (NOT (a.reencoded_enabled OR a.partial_enabled) OR r.file_id IS NOT NULL)
 AND (NOT a.partial_enabled OR r.partial_id IS NOT NULL
 OR (r.partial_skip_size_bytes=f.size_bytes AND r.partial_skip_mtime_ns=f.mtime_ns
 AND r.partial_skip_reason IS NOT NULL AND r.partial_skip_reason NOT IN ('unsupported-codec','exact-full-dup'))
 OR (r.partial_skip_reason='exact-full-dup' AND r.partial_skip_size_bytes=f.size_bytes AND r.partial_skip_mtime_ns=f.mtime_ns AND f.content_hash IS NOT NULL AND EXISTS(
 SELECT 1 FROM files twin JOIN fingerprint_refs tr ON tr.file_id=twin.id
 JOIN file_analysis_state ts ON ts.file_id=twin.id AND ts.hash_checked_size_bytes=twin.size_bytes AND ts.hash_checked_mtime_ns=twin.mtime_ns AND ts.hash_policy_version=1
 WHERE twin.id<>f.id AND twin.deleted_at IS NULL AND twin.content_hash=f.content_hash AND tr.partial_id IS NOT NULL)))) IS TRUE AS satisfied
 FROM files f CROSS JOIN analysis_requirements a
 LEFT JOIN file_analysis_state s ON s.file_id=f.id LEFT JOIN fingerprint_refs r ON r.file_id=f.id;

CREATE VIEW file_analysis_completion AS
 SELECT e.file_id, (f.deleted_at IS NULL AND e.satisfied) AS indexed
 FROM file_analysis_evidence e JOIN files f ON f.id=e.file_id;

CREATE TRIGGER progress_file_insert AFTER INSERT ON files BEGIN
 INSERT INTO progress_paths(identity) VALUES('p:' || NEW.path_key) ON CONFLICT(identity) DO NOTHING;
UPDATE progress_paths SET
 indexed=COALESCE((SELECT indexed FROM file_analysis_completion WHERE file_id=NEW.id),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.id=NEW.id AND c.indexed),0),
 partial_available=EXISTS(SELECT 1 FROM fingerprint_refs WHERE file_id=NEW.id AND partial_id IS NOT NULL)
 WHERE identity=(SELECT 'p:' || path_key FROM files WHERE id=NEW.id);
END;

CREATE TRIGGER progress_file_update AFTER UPDATE OF path_key,deleted_at,size_bytes,mtime_ns,content_hash ON files BEGIN
 UPDATE progress_paths SET indexed=0,size_bytes=0,partial_available=0 WHERE identity='p:' || OLD.path_key;
 INSERT INTO progress_paths(identity) VALUES('p:' || NEW.path_key) ON CONFLICT(identity) DO NOTHING;
UPDATE progress_paths SET
 indexed=COALESCE((SELECT indexed FROM file_analysis_completion WHERE file_id=NEW.id),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.id=NEW.id AND c.indexed),0),
 partial_available=EXISTS(SELECT 1 FROM fingerprint_refs WHERE file_id=NEW.id AND partial_id IS NOT NULL)
 WHERE identity=(SELECT 'p:' || path_key FROM files WHERE id=NEW.id);
END;

CREATE TRIGGER progress_file_delete AFTER DELETE ON files BEGIN UPDATE progress_paths SET indexed=0,size_bytes=0,partial_available=0 WHERE identity='p:' || OLD.path_key; END;

CREATE TRIGGER progress_fingerprint_insert AFTER INSERT ON fingerprint_refs BEGIN
 INSERT INTO file_analysis_state SELECT id,size_bytes,mtime_ns,1 FROM files WHERE id=NEW.file_id
 ON CONFLICT(file_id) DO UPDATE SET hash_checked_size_bytes=excluded.hash_checked_size_bytes,hash_checked_mtime_ns=excluded.hash_checked_mtime_ns,hash_policy_version=1;
UPDATE progress_paths SET
 indexed=COALESCE((SELECT indexed FROM file_analysis_completion WHERE file_id=NEW.file_id),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.id=NEW.file_id AND c.indexed),0),
 partial_available=EXISTS(SELECT 1 FROM fingerprint_refs WHERE file_id=NEW.file_id AND partial_id IS NOT NULL)
 WHERE identity=(SELECT 'p:' || path_key FROM files WHERE id=NEW.file_id);
END;

CREATE TRIGGER progress_fingerprint_update AFTER UPDATE ON fingerprint_refs BEGIN
UPDATE progress_paths SET
 indexed=COALESCE((SELECT indexed FROM file_analysis_completion WHERE file_id=NEW.file_id),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.id=NEW.file_id AND c.indexed),0),
 partial_available=EXISTS(SELECT 1 FROM fingerprint_refs WHERE file_id=NEW.file_id AND partial_id IS NOT NULL)
 WHERE identity=(SELECT 'p:' || path_key FROM files WHERE id=NEW.file_id);
END;

CREATE TRIGGER progress_fingerprint_delete AFTER DELETE ON fingerprint_refs BEGIN
UPDATE progress_paths SET
 indexed=COALESCE((SELECT indexed FROM file_analysis_completion WHERE file_id=OLD.file_id),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.id=OLD.file_id AND c.indexed),0),
 partial_available=EXISTS(SELECT 1 FROM fingerprint_refs WHERE file_id=OLD.file_id AND partial_id IS NOT NULL)
 WHERE identity=(SELECT 'p:' || path_key FROM files WHERE id=OLD.file_id);
END;

CREATE TRIGGER analysis_state_insert AFTER INSERT ON file_analysis_state BEGIN
UPDATE progress_paths SET
 indexed=COALESCE((SELECT indexed FROM file_analysis_completion WHERE file_id=NEW.file_id),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.id=NEW.file_id AND c.indexed),0),
 partial_available=EXISTS(SELECT 1 FROM fingerprint_refs WHERE file_id=NEW.file_id AND partial_id IS NOT NULL)
 WHERE identity=(SELECT 'p:' || path_key FROM files WHERE id=NEW.file_id);
END;

CREATE TRIGGER analysis_state_update AFTER UPDATE ON file_analysis_state BEGIN
UPDATE progress_paths SET
 indexed=COALESCE((SELECT indexed FROM file_analysis_completion WHERE file_id=NEW.file_id),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.id=NEW.file_id AND c.indexed),0),
 partial_available=EXISTS(SELECT 1 FROM fingerprint_refs WHERE file_id=NEW.file_id AND partial_id IS NOT NULL)
 WHERE identity=(SELECT 'p:' || path_key FROM files WHERE id=NEW.file_id);
END;

CREATE TRIGGER analysis_state_delete AFTER DELETE ON file_analysis_state BEGIN
UPDATE progress_paths SET
 indexed=COALESCE((SELECT indexed FROM file_analysis_completion WHERE file_id=OLD.file_id),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.id=OLD.file_id AND c.indexed),0),
 partial_available=EXISTS(SELECT 1 FROM fingerprint_refs WHERE file_id=OLD.file_id AND partial_id IS NOT NULL)
 WHERE identity=(SELECT 'p:' || path_key FROM files WHERE id=OLD.file_id);
END;

CREATE TRIGGER analysis_requirements_update AFTER UPDATE ON analysis_requirements BEGIN
 UPDATE progress_paths SET
 indexed=COALESCE((SELECT c.indexed FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3) AND substr(identity,1,2)='p:'),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3) AND substr(identity,1,2)='p:' AND c.indexed),0);
END;

CREATE TRIGGER analysis_peer_file_update AFTER UPDATE OF deleted_at,size_bytes,mtime_ns,content_hash ON files WHEN OLD.deleted_at IS NOT NEW.deleted_at OR OLD.size_bytes IS NOT NEW.size_bytes OR OLD.mtime_ns IS NOT NEW.mtime_ns OR OLD.content_hash IS NOT NEW.content_hash BEGIN
 UPDATE progress_paths SET
 indexed=COALESCE((SELECT c.indexed FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3)),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3) AND c.indexed),0)
 WHERE identity IN (SELECT 'p:' || path_key FROM files WHERE content_hash IN (OLD.content_hash,NEW.content_hash));
END;

CREATE TRIGGER analysis_peer_file_delete AFTER DELETE ON files BEGIN
 UPDATE progress_paths SET
 indexed=COALESCE((SELECT c.indexed FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3)),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3) AND c.indexed),0)
 WHERE identity IN (SELECT 'p:' || path_key FROM files WHERE content_hash IN (OLD.content_hash));
END;

CREATE TRIGGER analysis_peer_fingerprint_insert AFTER INSERT ON fingerprint_refs BEGIN
 UPDATE progress_paths SET
 indexed=COALESCE((SELECT c.indexed FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3)),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3) AND c.indexed),0)
 WHERE identity IN (SELECT 'p:' || path_key FROM files WHERE content_hash IN (SELECT content_hash FROM files WHERE id=NEW.file_id));
END;

CREATE TRIGGER analysis_peer_fingerprint_update AFTER UPDATE ON fingerprint_refs BEGIN
 UPDATE progress_paths SET
 indexed=COALESCE((SELECT c.indexed FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3)),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3) AND c.indexed),0)
 WHERE identity IN (SELECT 'p:' || path_key FROM files WHERE content_hash IN (SELECT content_hash FROM files WHERE id=NEW.file_id));
END;

CREATE TRIGGER analysis_peer_fingerprint_delete AFTER DELETE ON fingerprint_refs BEGIN
 UPDATE progress_paths SET
 indexed=COALESCE((SELECT c.indexed FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3)),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3) AND c.indexed),0)
 WHERE identity IN (SELECT 'p:' || path_key FROM files WHERE content_hash IN (SELECT content_hash FROM files WHERE id=OLD.file_id));
END;

CREATE TRIGGER analysis_peer_state_insert AFTER INSERT ON file_analysis_state BEGIN
 UPDATE progress_paths SET
 indexed=COALESCE((SELECT c.indexed FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3)),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3) AND c.indexed),0)
 WHERE identity IN (SELECT 'p:' || path_key FROM files WHERE content_hash IN (SELECT content_hash FROM files WHERE id=NEW.file_id));
END;

CREATE TRIGGER analysis_peer_state_update AFTER UPDATE ON file_analysis_state BEGIN
 UPDATE progress_paths SET
 indexed=COALESCE((SELECT c.indexed FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3)),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3) AND c.indexed),0)
 WHERE identity IN (SELECT 'p:' || path_key FROM files WHERE content_hash IN (SELECT content_hash FROM files WHERE id=NEW.file_id));
END;

CREATE TRIGGER analysis_peer_state_delete AFTER DELETE ON file_analysis_state BEGIN
 UPDATE progress_paths SET
 indexed=COALESCE((SELECT c.indexed FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3)),0),
 size_bytes=COALESCE((SELECT f.size_bytes FROM files f JOIN file_analysis_completion c ON c.file_id=f.id WHERE f.path_key=substr(identity,3) AND c.indexed),0)
 WHERE identity IN (SELECT 'p:' || path_key FROM files WHERE content_hash IN (SELECT content_hash FROM files WHERE id=OLD.file_id));
END;

CREATE TRIGGER analysis_fingerprint_refresh AFTER UPDATE OF tier1_id,tier2_id,format_version,created_at ON fingerprint_refs BEGIN
 INSERT INTO file_analysis_state SELECT id,size_bytes,mtime_ns,1 FROM files WHERE id=NEW.file_id
 ON CONFLICT(file_id) DO UPDATE SET hash_checked_size_bytes=excluded.hash_checked_size_bytes,hash_checked_mtime_ns=excluded.hash_checked_mtime_ns,hash_policy_version=1;
END;

CREATE TRIGGER progress_revision_insert AFTER INSERT ON progress_paths BEGIN
 UPDATE system_metadata SET value=CAST(CAST(value AS INTEGER)+1 AS TEXT) WHERE key='progress_revision';
END;

CREATE TRIGGER progress_revision_update AFTER UPDATE ON progress_paths BEGIN
 UPDATE system_metadata SET value=CAST(CAST(value AS INTEGER)+1 AS TEXT) WHERE key='progress_revision';
END;

CREATE TRIGGER progress_revision_delete AFTER DELETE ON progress_paths BEGIN
 UPDATE system_metadata SET value=CAST(CAST(value AS INTEGER)+1 AS TEXT) WHERE key='progress_revision';
END;

CREATE TABLE progress_root_totals (
 root TEXT PRIMARY KEY,
 lower_bound TEXT NOT NULL,
 upper_bound TEXT NOT NULL,
 pending INTEGER NOT NULL DEFAULT 0,
 done INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TRIGGER progress_root_initialize AFTER INSERT ON progress_root_totals BEGIN
 UPDATE progress_root_totals SET
  pending=(SELECT COALESCE(SUM(fg_pending>0),0) FROM progress_paths
   WHERE identity='p:' || NEW.root OR (identity>=NEW.lower_bound AND identity<NEW.upper_bound)),
  done=(SELECT COALESCE(SUM(indexed=1 AND fg_pending=0 AND fg_running=0),0) FROM progress_paths
   WHERE identity='p:' || NEW.root OR (identity>=NEW.lower_bound AND identity<NEW.upper_bound))
 WHERE root=NEW.root;
END;

CREATE TRIGGER progress_root_insert AFTER INSERT ON progress_paths
 WHEN NEW.fg_pending>0 OR (NEW.indexed=1 AND NEW.fg_pending=0 AND NEW.fg_running=0) BEGIN
 UPDATE progress_root_totals SET pending=pending+(NEW.fg_pending>0),
  done=done+(NEW.indexed=1 AND NEW.fg_pending=0 AND NEW.fg_running=0)
 WHERE NEW.identity='p:' || root OR (NEW.identity>=lower_bound AND NEW.identity<upper_bound);
END;

CREATE TRIGGER progress_root_update AFTER UPDATE ON progress_paths
 WHEN OLD.identity=NEW.identity AND
 ((NEW.fg_pending>0)!=(OLD.fg_pending>0) OR
  (NEW.indexed=1 AND NEW.fg_pending=0 AND NEW.fg_running=0)!=(OLD.indexed=1 AND OLD.fg_pending=0 AND OLD.fg_running=0)) BEGIN
 UPDATE progress_root_totals SET pending=pending+(NEW.fg_pending>0)-(OLD.fg_pending>0),
  done=done+(NEW.indexed=1 AND NEW.fg_pending=0 AND NEW.fg_running=0)-(OLD.indexed=1 AND OLD.fg_pending=0 AND OLD.fg_running=0)
 WHERE NEW.identity='p:' || root OR (NEW.identity>=lower_bound AND NEW.identity<upper_bound);
END;

CREATE TRIGGER progress_root_move AFTER UPDATE OF identity ON progress_paths
 WHEN OLD.identity!=NEW.identity BEGIN
 UPDATE progress_root_totals SET pending=pending-(OLD.fg_pending>0),
  done=done-(OLD.indexed=1 AND OLD.fg_pending=0 AND OLD.fg_running=0)
 WHERE OLD.identity='p:' || root OR (OLD.identity>=lower_bound AND OLD.identity<upper_bound);
 UPDATE progress_root_totals SET pending=pending+(NEW.fg_pending>0),
  done=done+(NEW.indexed=1 AND NEW.fg_pending=0 AND NEW.fg_running=0)
 WHERE NEW.identity='p:' || root OR (NEW.identity>=lower_bound AND NEW.identity<upper_bound);
END;

CREATE TRIGGER progress_root_delete AFTER DELETE ON progress_paths
 WHEN OLD.fg_pending>0 OR (OLD.indexed=1 AND OLD.fg_pending=0 AND OLD.fg_running=0) BEGIN
 UPDATE progress_root_totals SET pending=pending-(OLD.fg_pending>0),
  done=done-(OLD.indexed=1 AND OLD.fg_pending=0 AND OLD.fg_running=0)
 WHERE OLD.identity='p:' || root OR (OLD.identity>=lower_bound AND OLD.identity<upper_bound);
END;

CREATE TABLE whole_index_files (
    file_id INTEGER PRIMARY KEY,
    FOREIGN KEY (file_id) REFERENCES files(id) ON DELETE CASCADE
) STRICT;

INSERT INTO system_metadata(key, value) VALUES ('regroup_revision', '0'), ('progress_revision', '1');
INSERT INTO progress_totals VALUES (1, 0, 0, 0, 0, 0, 0, 0, 0);
INSERT INTO matching_revision VALUES (1, 0);
INSERT INTO analysis_requirements VALUES (1, 0, 1, 1, 0);
