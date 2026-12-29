//! Restoring the library database from a backup in its backup folder.
//!
//! A restore is requested while the server runs and applied by the next start before anything
//! opens the database. The request names the backup by its file name and records the backup's
//! identity, so the file applied is the file the user previewed. At start the backup is copied
//! with `VACUUM INTO` into a staging file next to the database (which also reads a backup that
//! still has a `-wal` beside it), checked, and published in place of the live database. The live
//! database and its side files move to `before-restore-<time>.db` in the backup folder, untouched,
//! so a restore can itself be undone by restoring that file. The main file moves last, so a start
//! killed during the swap sees which half is done and finishes or reverses it.
//!
//! Nothing here migrates. A backup older than this build is published as it is and the normal
//! start then asks for the same update decision as any older library.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use dupesift_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::update_sidecar::{SourceIdentity, publish_new};

const REQUEST_FORMAT: u32 = 1;
const STEP_REQUESTED: &str = "Requested";
const STEP_PUBLISHING: &str = "Publishing";
const BEFORE_RESTORE_PREFIX: &str = "before-restore-";

pub const CODE_NOT_FOUND: &str = "restore.backup_not_found";
pub const CODE_UNREADABLE: &str = "restore.backup_unreadable";
pub const CODE_CHANGED: &str = "restore.backup_changed";
pub const CODE_PENDING_DELETES: &str = "restore.pending_deletes";
pub const CODE_UNDOABLE_DELETES: &str = "restore.undoable_deletes";
pub const CODE_FAILED: &str = "restore.failed";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupKind {
    /// A periodic snapshot taken after deletes.
    AfterDelete,
    /// The snapshot an update took before changing the database (pinned).
    BeforeUpdate,
    /// The original database a rebuild set aside.
    BeforeRebuild,
    /// The database a restore replaced.
    BeforeRestore,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackupEntry {
    pub name: String,
    pub kind: BackupKind,
    pub created_at: i64,
    pub size_bytes: u64,
    pub schema_version: Option<u32>,
    pub restorable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibrarySummary {
    pub schema_version: u32,
    pub files: u64,
    pub decisions: u64,
    pub folders: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub code: String,
    pub params: BTreeMap<String, String>,
}

impl Refusal {
    fn new(code: &str) -> Self {
        Self {
            code: code.to_owned(),
            params: BTreeMap::new(),
        }
    }

    fn with(mut self, key: &str, value: u64) -> Self {
        self.params.insert(key.to_owned(), value.to_string());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestorePreview {
    pub name: String,
    pub backup: LibrarySummary,
    /// `None` when the live database cannot be read (the case a restore usually repairs).
    pub current: Option<LibrarySummary>,
    pub folders_added: Vec<String>,
    pub folders_removed: Vec<String>,
    /// The backup is older than this build: the next start asks for the update decision.
    pub needs_update: bool,
    /// Committed deletes made after the backup that could still be undone in dupesift. Restoring
    /// drops their journal; the files stay wherever the delete put them (for example the trash).
    pub undoable_deletes: u64,
    pub refusal: Option<Refusal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreOutcome {
    pub name: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub finished_at: i64,
    /// The backup holding the database the restore replaced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_restore: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRestore {
    pub name: String,
    pub requested_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RestoreRequest {
    format_version: u32,
    name: String,
    source: SourceIdentity,
    requested_at: i64,
    accept_lost_undo: bool,
    step: String,
    #[serde(default)]
    before_restore: Option<String>,
}

fn appended(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

fn request_path(db_path: &Path) -> PathBuf {
    appended(db_path, ".restore-request.json")
}

fn outcome_path(db_path: &Path) -> PathBuf {
    appended(db_path, ".restore-result.json")
}

fn staging_path(db_path: &Path) -> PathBuf {
    appended(db_path, ".restore-tmp")
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| Error::Database(format!("restore record encode: {e}")))?;
    let tmp = appended(path, ".tmp");
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| Error::Database(format!("restore record unreadable: {e}"))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn classify(dir: &Path, name: &str) -> Option<(BackupKind, Option<i64>)> {
    let stem = name.strip_suffix(".db")?;
    let leading_secs = |rest: &str| rest.split('-').next().and_then(|s| s.parse::<i64>().ok());
    if let Some(rest) = stem.strip_prefix("index-") {
        let kind = if dir.join(format!("{name}.pin")).exists() {
            BackupKind::BeforeUpdate
        } else {
            BackupKind::AfterDelete
        };
        return Some((kind, leading_secs(rest)));
    }
    if stem.starts_with("pre-rebuild-") {
        return Some((BackupKind::BeforeRebuild, None));
    }
    if let Some(rest) = stem.strip_prefix(BEFORE_RESTORE_PREFIX) {
        return Some((BackupKind::BeforeRestore, leading_secs(rest)));
    }
    None
}

/// The schema version a backup's history records, read without a full check.
fn header_version(path: &Path) -> Option<u32> {
    use std::io::Read;
    let mut header = [0; 16];
    std::fs::File::open(path)
        .ok()?
        .read_exact(&mut header)
        .ok()?;
    if &header != b"SQLite format 3\0" {
        return None;
    }
    let conn = dupesift_db::open_raw_readonly(path).ok()?;
    conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
        r.get(0)
    })
    .ok()
}

/// Backups in `dir`, newest first. Partial snapshots and files a rewind set aside are left out.
///
/// # Errors
///
/// Fails only when the folder exists but cannot be listed.
pub fn list_backups(dir: &Path) -> Result<Vec<BackupEntry>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some((kind, named_at)) = classify(dir, &name) else {
            continue;
        };
        let meta = entry.metadata()?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        let schema_version = header_version(&entry.path());
        out.push(BackupEntry {
            name,
            kind,
            created_at: named_at.unwrap_or(modified),
            size_bytes: meta.len(),
            schema_version,
            restorable: schema_version.is_some_and(|v| v <= dupesift_db::LATEST_VERSION),
        });
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.name.cmp(&a.name)));
    Ok(out)
}

/// Resolves a listed backup name to its file. Only a plain file name of a listed kind inside
/// `dir` is accepted, so a request can never point outside the backup folder.
fn resolve(dir: &Path, name: &str) -> std::result::Result<PathBuf, Refusal> {
    let plain = !name.is_empty()
        && Path::new(name).file_name().and_then(|n| n.to_str()) == Some(name)
        && !name.contains(['/', '\\']);
    if !plain || classify(dir, name).is_none() {
        return Err(Refusal::new(CODE_NOT_FOUND));
    }
    let path = dir.join(name);
    if path.is_file() {
        Ok(path)
    } else {
        Err(Refusal::new(CODE_NOT_FOUND))
    }
}

fn summarize(conn: &rusqlite::Connection) -> Result<LibrarySummary> {
    let count = |table: &str| -> Result<u64> {
        if !dupesift_db::table_exists(conn, table)? {
            return Ok(0);
        }
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        })
        .map(|n| u64::try_from(n).unwrap_or(0))
        .map_err(dupesift_db::map_err)
    };
    let schema_version = dupesift_db::validate_migration_history(conn)?
        .ok_or_else(|| Error::Database("backup has no migration history".into()))?;
    let folders = crate::backup::extract_settings_strict(conn)?
        .map(|s| s.scan_folders)
        .unwrap_or_default();
    Ok(LibrarySummary {
        schema_version,
        files: count("files")?,
        decisions: count("review_decisions")?,
        folders,
    })
}

/// Delete batches in the live database that the backup does not have: `(pending, undoable)`.
/// Pending batches still have originals staged for recovery; the start after a restore would no
/// longer know about them. Undoable ones are committed, not undone and not permanent.
fn newer_deletes(
    current: &rusqlite::Connection,
    backup: &rusqlite::Connection,
) -> Result<(u64, u64)> {
    let mut stmt = current
        .prepare(
            "SELECT id, created_at, status = 'PENDING' FROM delete_batches \
             WHERE status = 'PENDING' OR (undone_at IS NULL AND mode <> 'PERMANENT')",
        )
        .map_err(dupesift_db::map_err)?;
    let rows: Vec<(i64, i64, bool)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(dupesift_db::map_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(dupesift_db::map_err)?;
    let mut known = backup
        .prepare("SELECT 1 FROM delete_batches WHERE id = ?1 AND created_at = ?2")
        .map_err(dupesift_db::map_err)?;
    let (mut pending, mut undoable) = (0, 0);
    for (id, created_at, is_pending) in rows {
        if known
            .exists([id, created_at])
            .map_err(dupesift_db::map_err)?
        {
            continue;
        }
        if is_pending {
            pending += 1;
        } else {
            undoable += 1;
        }
    }
    Ok((pending, undoable))
}

/// What restoring `name` would bring back, and why it would be refused. Reads only.
///
/// # Errors
///
/// Returns `Err` only for I/O on the backup folder; unreadable backups are a refusal.
pub fn preview(db_path: &Path, dir: &Path, name: &str) -> Result<RestorePreview> {
    let empty = |refusal: Refusal| RestorePreview {
        name: name.to_owned(),
        backup: LibrarySummary {
            schema_version: 0,
            files: 0,
            decisions: 0,
            folders: Vec::new(),
        },
        current: None,
        folders_added: Vec::new(),
        folders_removed: Vec::new(),
        needs_update: false,
        undoable_deletes: 0,
        refusal: Some(refusal),
    };
    let path = match resolve(dir, name) {
        Ok(path) => path,
        Err(refusal) => return Ok(empty(refusal)),
    };
    let checked = (|| -> Result<(dupesift_db::ReadonlyConnection, LibrarySummary, bool)> {
        let conn = dupesift_db::open_raw_readonly(&path)?;
        if !dupesift_db::quick_check_ok(&conn)? {
            return Err(Error::Database("backup quick_check failed".into()));
        }
        let summary = summarize(&conn)?;
        if summary.schema_version > dupesift_db::LATEST_VERSION {
            return Err(Error::Database("backup is newer than this build".into()));
        }
        let needs_update = summary.schema_version < dupesift_db::LATEST_VERSION
            || crate::fingerprint_profile::requires_rebuild(&conn)?
            || crate::path_profile::requires_rebuild(&conn)?;
        Ok((conn, summary, needs_update))
    })();
    let (backup_conn, backup, needs_update) = match checked {
        Ok(checked) => checked,
        Err(err) => {
            tracing::warn!(error = %err, "backup cannot be restored");
            return Ok(empty(Refusal::new(CODE_UNREADABLE)));
        }
    };
    let live = dupesift_db::open_raw_readonly(db_path)
        .and_then(|conn| summarize(&conn).map(|summary| (conn, summary)));
    let (current, pending, undoable) = match live {
        Ok((conn, summary)) => {
            let (pending, undoable) = newer_deletes(&conn, &backup_conn)?;
            (Some(summary), pending, undoable)
        }
        Err(err) => {
            tracing::warn!(error = %err, "live database unreadable; previewing restore without it");
            (None, 0, 0)
        }
    };
    let (folders_added, folders_removed) = match &current {
        Some(current) => (
            folder_difference(&backup.folders, &current.folders),
            folder_difference(&current.folders, &backup.folders),
        ),
        None => (backup.folders.clone(), Vec::new()),
    };
    let refusal = (pending > 0).then(|| Refusal::new(CODE_PENDING_DELETES).with("count", pending));
    Ok(RestorePreview {
        name: name.to_owned(),
        backup,
        current,
        folders_added,
        folders_removed,
        needs_update,
        undoable_deletes: undoable,
        refusal,
    })
}

fn folder_difference(from: &[String], minus: &[String]) -> Vec<String> {
    let key = |p: &String| dupesift_core::NormalizedPath::new(p.clone()).compare_key();
    let minus: std::collections::HashSet<_> = minus.iter().map(key).collect();
    from.iter()
        .filter(|p| !minus.contains(&key(p)))
        .cloned()
        .collect()
}

/// Records a restore of `name` for the next start, after the same checks as [`preview`].
/// Committed deletes the restore would make un-undoable are refused unless `accept_lost_undo`.
///
/// # Errors
///
/// `Ok(Err(refusal))` when the restore is refused; `Err` when the request cannot be written.
pub fn request(
    db_path: &Path,
    dir: &Path,
    name: &str,
    accept_lost_undo: bool,
) -> Result<std::result::Result<RestorePreview, Refusal>> {
    let preview = preview(db_path, dir, name)?;
    if let Some(refusal) = preview.refusal.clone() {
        return Ok(Err(refusal));
    }
    if preview.undoable_deletes > 0 && !accept_lost_undo {
        return Ok(Err(
            Refusal::new(CODE_UNDOABLE_DELETES).with("count", preview.undoable_deletes)
        ));
    }
    let path = dir.join(name);
    let source = SourceIdentity::compute_stable(&path)?;
    write_json_atomic(
        &request_path(db_path),
        &RestoreRequest {
            format_version: REQUEST_FORMAT,
            name: name.to_owned(),
            source,
            requested_at: now_secs(),
            accept_lost_undo,
            step: STEP_REQUESTED.to_owned(),
            before_restore: None,
        },
    )?;
    Ok(Ok(preview))
}

/// Cancels a restore that has not started. Returns whether one was pending.
///
/// # Errors
///
/// Fails when the request is already being applied or cannot be removed.
pub fn cancel(db_path: &Path) -> Result<bool> {
    let path = request_path(db_path);
    match read_json::<RestoreRequest>(&path)? {
        None => Ok(false),
        Some(req) if req.step == STEP_REQUESTED => {
            remove_if_exists(&path)?;
            Ok(true)
        }
        Some(_) => Err(Error::Database(
            "restore is already being applied".to_owned(),
        )),
    }
}

/// The restore waiting for the next start, if any.
///
/// # Errors
///
/// Fails when the request file exists but cannot be read.
pub fn pending(db_path: &Path) -> Result<Option<PendingRestore>> {
    Ok(
        read_json::<RestoreRequest>(&request_path(db_path))?.map(|req| PendingRestore {
            name: req.name,
            requested_at: req.requested_at,
        }),
    )
}

/// The result of the last restore a start applied or refused.
///
/// # Errors
///
/// Fails when the result file exists but cannot be read.
pub fn last_outcome(db_path: &Path) -> Result<Option<RestoreOutcome>> {
    read_json(&outcome_path(db_path))
}

/// Whether a restore request waits for this start (the caller then takes the instance lock).
#[must_use]
pub fn has_request(db_path: &Path) -> bool {
    request_path(db_path).exists()
}

fn unique_before_restore(dir: &Path, now: i64) -> String {
    let mut name = format!("{BEFORE_RESTORE_PREFIX}{now}.db");
    let mut seq = 1;
    while ["", "-wal", "-shm"]
        .iter()
        .any(|suffix| appended(&dir.join(&name), suffix).exists())
    {
        name = format!("{BEFORE_RESTORE_PREFIX}{now}-{seq}.db");
        seq += 1;
    }
    name
}

/// Moves the live database's side files and then its main file to `target`. The main file moves
/// last, so a main file still at `db_path` means the move is unfinished.
fn move_live(db_path: &Path, target: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm", ""] {
        let source = appended(db_path, suffix);
        if source.try_exists()? {
            publish_new(&source, &appended(target, suffix))?;
        }
    }
    Ok(())
}

/// Puts files [`move_live`] moved back, side files before the main file.
fn move_back(aside: &Path, db_path: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm", ""] {
        let moved = appended(aside, suffix);
        let live = appended(db_path, suffix);
        if moved.try_exists()? && !live.try_exists()? {
            publish_new(&moved, &live)?;
        }
    }
    Ok(())
}

/// Applies a requested restore before the database is opened. Returns `None` without a request.
///
/// A refused or failed restore leaves the live database as it was and reports why in the
/// outcome. `Err` means the swap stopped half way and could not be reversed: the request stays
/// so the next start resumes it, and the caller holds the server in manual recovery.
///
/// # Errors
///
/// See above.
pub fn apply_pending(db_path: &Path, dir: &Path) -> Result<Option<RestoreOutcome>> {
    let req_path = request_path(db_path);
    let mut req = match read_json::<RestoreRequest>(&req_path) {
        Ok(Some(req)) => req,
        Ok(None) => return Ok(None),
        Err(err) => {
            tracing::error!(error = %err, "restore request unreadable; discarding it");
            let outcome = RestoreOutcome {
                name: String::new(),
                ok: false,
                code: Some(CODE_FAILED.to_owned()),
                reason: Some(err.to_string()),
                finished_at: now_secs(),
                before_restore: None,
            };
            finish(db_path, &outcome)?;
            return Ok(Some(outcome));
        }
    };
    let staging = staging_path(db_path);
    if req.step == STEP_PUBLISHING {
        return resume_publishing(db_path, dir, &req, &staging).map(Some);
    }
    let fail = |code: &str, reason: String| -> Result<Option<RestoreOutcome>> {
        let _ = remove_if_exists(&staging);
        let outcome = RestoreOutcome {
            name: req.name.clone(),
            ok: false,
            code: Some(code.to_owned()),
            reason: Some(reason),
            finished_at: now_secs(),
            before_restore: None,
        };
        tracing::warn!(code, reason = ?outcome.reason, "restore not applied; keeping the current database");
        finish(db_path, &outcome)?;
        Ok(Some(outcome))
    };

    // The same checks as the request: deletes may have happened since.
    let preview = preview(db_path, dir, &req.name)?;
    if let Some(refusal) = preview.refusal {
        return fail(&refusal.code, format!("refused at start: {}", refusal.code));
    }
    if preview.undoable_deletes > 0 && !req.accept_lost_undo {
        return fail(
            CODE_UNDOABLE_DELETES,
            format!(
                "{} deletes made after the request could no longer be undone",
                preview.undoable_deletes
            ),
        );
    }
    let backup = dir.join(&req.name);
    match SourceIdentity::compute_stable(&backup) {
        Ok(id)
            if id.db_digest == req.source.db_digest && id.wal_digest == req.source.wal_digest => {}
        Ok(_) => return fail(CODE_CHANGED, "backup changed after the request".to_owned()),
        Err(err) => return fail(CODE_UNREADABLE, err.to_string()),
    }

    if let Err(err) = stage(&backup, &staging) {
        return fail(CODE_UNREADABLE, format!("staging failed: {err}"));
    }

    req.before_restore = Some(unique_before_restore(dir, now_secs()));
    STEP_PUBLISHING.clone_into(&mut req.step);
    write_json_atomic(&req_path, &req)?;
    resume_publishing(db_path, dir, &req, &staging).map(Some)
}

/// Copies `backup` into `staging` through a read-only connection and checks the copy.
fn stage(backup: &Path, staging: &Path) -> Result<()> {
    remove_if_exists(staging)?;
    let conn = dupesift_db::open_raw_readonly(backup)?;
    conn.execute(
        "VACUUM INTO ?1",
        rusqlite::params![staging.to_string_lossy().as_ref()],
    )
    .map_err(dupesift_db::map_err)?;
    drop(conn);
    crate::backup::validate_raw_snapshot(staging)?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(staging)?
        .sync_all()?;
    Ok(())
}

/// The swap: live files aside, staged copy in place. Each move can be repeated after a kill.
fn resume_publishing(
    db_path: &Path,
    dir: &Path,
    req: &RestoreRequest,
    staging: &Path,
) -> Result<RestoreOutcome> {
    let aside_name = req
        .before_restore
        .clone()
        .ok_or_else(|| Error::Database("restore record names no set-aside file".into()))?;
    let aside = dir.join(&aside_name);
    std::fs::create_dir_all(dir)?;
    let published = !staging.try_exists()? && db_path.try_exists()? && aside.try_exists()?;
    if !published {
        let swap = (|| -> Result<()> {
            if !staging.try_exists()? {
                return Err(Error::Database("staged restore copy missing".into()));
            }
            move_live(db_path, &aside)?;
            if db_path.try_exists()? {
                return Err(Error::Database(
                    "database still present after set-aside".into(),
                ));
            }
            publish_new(staging, db_path)?;
            Ok(())
        })();
        if let Err(err) = swap {
            tracing::error!(error = %err, "restore swap failed; putting the database back");
            let reversed = (|| -> Result<()> {
                if !db_path.try_exists()? {
                    move_back(&aside, db_path)?;
                }
                if !db_path.try_exists()? {
                    return Err(Error::Database(
                        "original database could not be put back".into(),
                    ));
                }
                remove_if_exists(staging)
            })();
            if let Err(rev) = reversed {
                return Err(Error::Database(format!(
                    "restore swap failed ({err}) and could not be reversed ({rev}); manual recovery required"
                )));
            }
            let outcome = RestoreOutcome {
                name: req.name.clone(),
                ok: false,
                code: Some(CODE_FAILED.to_owned()),
                reason: Some(err.to_string()),
                finished_at: now_secs(),
                before_restore: None,
            };
            finish(db_path, &outcome)?;
            return Ok(outcome);
        }
    }

    // An update record describes the database that was replaced; keep it under another name so
    // the start judges the restored database on its own.
    let sidecar = crate::update_sidecar::sidecar_path_for(db_path);
    if sidecar.try_exists()? {
        let archived = appended(&sidecar, &format!(".replaced-by-restore-{aside_name}.json"));
        std::fs::rename(&sidecar, archived)?;
    }
    let outcome = RestoreOutcome {
        name: req.name.clone(),
        ok: true,
        code: None,
        reason: None,
        finished_at: now_secs(),
        before_restore: Some(aside_name),
    };
    tracing::info!(backup = %outcome.name, before_restore = ?outcome.before_restore, "database restored from backup");
    finish(db_path, &outcome)?;
    prune_before_restore(dir);
    Ok(outcome)
}

/// Keeps the newest [`crate::backup::KEEP_SNAPSHOTS`] databases earlier restores replaced, with
/// their side files, so repeated restores do not fill the backup folder. Best effort.
fn prune_before_restore(dir: &Path) {
    // Ordered by (time, same-second sequence) as `unique_before_restore` names them.
    let mut sets: Vec<((i64, u32), String)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|name| match classify(dir, &name) {
            Some((BackupKind::BeforeRestore, at)) => {
                let seq = name
                    .strip_suffix(".db")
                    .and_then(|s| s.strip_prefix(BEFORE_RESTORE_PREFIX))
                    .and_then(|s| s.split('-').nth(1))
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                Some(((at.unwrap_or(0), seq), name))
            }
            _ => None,
        })
        .collect();
    sets.sort_by(|a, b| b.cmp(a));
    for (_, name) in sets.iter().skip(crate::backup::KEEP_SNAPSHOTS) {
        for suffix in ["-wal", "-shm", ""] {
            let path = appended(&dir.join(name), suffix);
            if let Err(err) = remove_if_exists(&path) {
                tracing::warn!(error = %err, backup = %name, "could not prune an old before-restore backup");
            }
        }
    }
}

fn finish(db_path: &Path, outcome: &RestoreOutcome) -> Result<()> {
    write_json_atomic(&outcome_path(db_path), outcome)?;
    remove_if_exists(&request_path(db_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Lib {
        _tmp: tempfile::TempDir,
        db: PathBuf,
        dir: PathBuf,
    }

    fn lib() -> Lib {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("library.db");
        let dir = tmp.path().join("backups");
        let database = dupesift_db::prepare_file(&db).unwrap();
        save_folders(&database, &["a"]);
        Lib { _tmp: tmp, db, dir }
    }

    /// A synthetic absolute folder path on this platform (never created).
    fn root(name: &str) -> String {
        if cfg!(windows) {
            format!("C:\\synthetic\\{name}")
        } else {
            format!("/synthetic/{name}")
        }
    }

    fn save_folders(db: &dupesift_db::Database, names: &[&str]) {
        let settings = dupesift_ipc::DaemonSettings {
            scan_folders: names.iter().map(|name| root(name)).collect(),
            ..Default::default()
        };
        crate::settings::save(db, &settings).unwrap();
    }

    fn snapshot(lib: &Lib, at: i64) -> String {
        let path =
            crate::backup::snapshot_file_into(&lib.db, dupesift_db::LATEST_VERSION, &lib.dir, at)
                .unwrap();
        path.file_name().unwrap().to_str().unwrap().to_owned()
    }

    fn add_batch(db: &Path, id: i64, mode: &str, status: &str) {
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.execute(
            "INSERT INTO delete_batches (id, group_id, trust_level, group_dropped, mode, created_at, status) \
             VALUES (?1, 1, 'EXACT', 0, ?2, ?1, ?3)",
            rusqlite::params![id, mode, status],
        )
        .unwrap();
    }

    fn folders(db: &Path) -> Vec<String> {
        let conn = dupesift_db::open_raw_readonly(db).unwrap();
        summarize(&conn).unwrap().folders
    }

    #[test]
    fn lists_backups_newest_first_with_their_kind() {
        let lib = lib();
        let older = snapshot(&lib, 1_700_000_000);
        let newer = snapshot(&lib, 1_700_000_100);
        std::fs::write(lib.dir.join(format!("{newer}.pin")), b"x").unwrap();
        std::fs::write(lib.dir.join("index-1.db.partial"), b"x").unwrap();
        std::fs::write(lib.dir.join("pre-restore-abc-def.db"), b"x").unwrap();
        let list = list_backups(&lib.dir).unwrap();
        let names: Vec<_> = list.iter().map(|e| (e.name.as_str(), e.kind)).collect();
        assert_eq!(
            names,
            vec![
                (newer.as_str(), BackupKind::BeforeUpdate),
                (older.as_str(), BackupKind::AfterDelete)
            ]
        );
        assert!(
            list.iter()
                .all(|e| e.restorable && e.created_at >= 1_700_000_000)
        );
    }

    #[test]
    fn names_outside_the_listed_kinds_or_folder_are_not_found() {
        let lib = lib();
        snapshot(&lib, 1_700_000_000);
        for name in [
            "../library.db",
            "library.db",
            "index-1700000000.db.pin",
            "",
            "x/index-1.db",
        ] {
            let p = preview(&lib.db, &lib.dir, name).unwrap();
            assert_eq!(p.refusal.unwrap().code, CODE_NOT_FOUND, "{name}");
        }
    }

    #[test]
    fn corrupt_backup_is_refused() {
        let lib = lib();
        std::fs::create_dir_all(&lib.dir).unwrap();
        std::fs::write(lib.dir.join("index-1700000000.db"), b"not a database").unwrap();
        let p = preview(&lib.db, &lib.dir, "index-1700000000.db").unwrap();
        assert_eq!(p.refusal.unwrap().code, CODE_UNREADABLE);
        assert!(!list_backups(&lib.dir).unwrap()[0].restorable);
    }

    #[test]
    fn restore_swaps_in_the_backup_and_keeps_the_replaced_database() {
        let lib = lib();
        let name = snapshot(&lib, 1_700_000_000);
        {
            let db = dupesift_db::prepare_file(&lib.db).unwrap();
            save_folders(&db, &["a", "b"]);
        }
        let p = preview(&lib.db, &lib.dir, &name).unwrap();
        assert_eq!(p.refusal, None);
        assert_eq!(p.folders_removed, vec![root("b")]);
        assert!(!p.needs_update);

        request(&lib.db, &lib.dir, &name, false).unwrap().unwrap();
        assert_eq!(pending(&lib.db).unwrap().unwrap().name, name);
        let outcome = apply_pending(&lib.db, &lib.dir).unwrap().unwrap();
        assert!(outcome.ok, "{outcome:?}");
        assert_eq!(folders(&lib.db), vec![root("a")]);
        let aside = outcome.before_restore.clone().unwrap();
        assert_eq!(folders(&lib.dir.join(&aside)), vec![root("a"), root("b")]);
        assert_eq!(pending(&lib.db).unwrap(), None);
        assert_eq!(last_outcome(&lib.db).unwrap(), Some(outcome));
        assert!(!staging_path(&lib.db).exists());
        assert_eq!(
            apply_pending(&lib.db, &lib.dir).unwrap(),
            None,
            "applied once"
        );

        // The replaced database is listed and restores the same way.
        let listed = list_backups(&lib.dir).unwrap();
        assert!(
            listed
                .iter()
                .any(|e| e.name == aside && e.kind == BackupKind::BeforeRestore && e.restorable)
        );
        request(&lib.db, &lib.dir, &aside, false).unwrap().unwrap();
        assert!(apply_pending(&lib.db, &lib.dir).unwrap().unwrap().ok);
        assert_eq!(folders(&lib.db).len(), 2);
    }

    #[test]
    fn pending_deletes_newer_than_the_backup_refuse_and_undoable_ones_need_consent() {
        let lib = lib();
        add_batch(&lib.db, 1, "TRASH", "COMMITTED");
        let name = snapshot(&lib, 1_700_000_000);
        add_batch(&lib.db, 2, "PERMANENT", "COMMITTED");
        let p = preview(&lib.db, &lib.dir, &name).unwrap();
        assert_eq!(
            (p.undoable_deletes, p.refusal),
            (0, None),
            "older and permanent ones do not count"
        );

        add_batch(&lib.db, 3, "TRASH", "COMMITTED");
        let refused = request(&lib.db, &lib.dir, &name, false)
            .unwrap()
            .unwrap_err();
        assert_eq!(refused.code, CODE_UNDOABLE_DELETES);
        assert_eq!(refused.params["count"], "1");
        assert!(request(&lib.db, &lib.dir, &name, true).unwrap().is_ok());
        cancel(&lib.db).unwrap();

        add_batch(&lib.db, 4, "TRASH", "PENDING");
        let refused = request(&lib.db, &lib.dir, &name, true)
            .unwrap()
            .unwrap_err();
        assert_eq!(refused.code, CODE_PENDING_DELETES);
    }

    #[test]
    fn a_delete_after_the_request_is_checked_again_at_start() {
        let lib = lib();
        let name = snapshot(&lib, 1_700_000_000);
        request(&lib.db, &lib.dir, &name, false).unwrap().unwrap();
        add_batch(&lib.db, 7, "TRASH", "COMMITTED");
        let before = SourceIdentity::compute_stable(&lib.db).unwrap();
        let outcome = apply_pending(&lib.db, &lib.dir).unwrap().unwrap();
        assert!(!outcome.ok);
        assert_eq!(outcome.code.as_deref(), Some(CODE_UNDOABLE_DELETES));
        assert_eq!(
            SourceIdentity::compute_stable(&lib.db).unwrap().db_digest,
            before.db_digest
        );
        assert_eq!(pending(&lib.db).unwrap(), None);
    }

    #[test]
    fn a_backup_changed_after_the_request_is_not_applied() {
        let lib = lib();
        let name = snapshot(&lib, 1_700_000_000);
        request(&lib.db, &lib.dir, &name, false).unwrap().unwrap();
        {
            let other = dupesift_db::prepare_file(&lib.dir.join(&name)).unwrap();
            save_folders(&other, &["z"]);
        }
        let outcome = apply_pending(&lib.db, &lib.dir).unwrap().unwrap();
        assert_eq!(outcome.code.as_deref(), Some(CODE_CHANGED));
        assert_eq!(folders(&lib.db), vec![root("a")]);
    }

    #[test]
    fn only_the_newest_replaced_databases_are_kept() {
        let lib = lib();
        std::fs::create_dir_all(&lib.dir).unwrap();
        for name in [
            "before-restore-100.db",
            "before-restore-200.db",
            "before-restore-200-1.db",
            "before-restore-200-2.db",
            "before-restore-300.db",
        ] {
            std::fs::write(lib.dir.join(name), b"x").unwrap();
        }
        std::fs::write(lib.dir.join("before-restore-100.db-wal"), b"x").unwrap();
        std::fs::write(lib.dir.join("index-50.db"), b"x").unwrap();
        prune_before_restore(&lib.dir);
        let mut left: Vec<String> = std::fs::read_dir(&lib.dir)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        left.sort();
        assert_eq!(
            left,
            vec![
                "before-restore-200-1.db",
                "before-restore-200-2.db",
                "before-restore-300.db",
                "index-50.db"
            ]
        );
    }

    #[test]
    fn cancel_removes_a_request_that_has_not_started() {
        let lib = lib();
        let name = snapshot(&lib, 1_700_000_000);
        assert!(!cancel(&lib.db).unwrap());
        request(&lib.db, &lib.dir, &name, false).unwrap().unwrap();
        assert!(cancel(&lib.db).unwrap());
        assert_eq!(apply_pending(&lib.db, &lib.dir).unwrap(), None);
    }

    /// A start killed inside the swap finishes it next time, whichever half was done.
    #[test]
    fn a_swap_killed_half_way_is_finished_by_the_next_start() {
        for kill_after_set_aside in [false, true] {
            let lib = lib();
            let name = snapshot(&lib, 1_700_000_000);
            {
                let db = dupesift_db::prepare_file(&lib.db).unwrap();
                save_folders(&db, &["live"]);
            }
            request(&lib.db, &lib.dir, &name, false).unwrap().unwrap();
            // Reproduce the state a kill leaves: the copy staged and the step recorded, then
            // (second case) the live files already moved aside.
            let staging = staging_path(&lib.db);
            stage(&lib.dir.join(&name), &staging).unwrap();
            let mut req: RestoreRequest = read_json(&request_path(&lib.db)).unwrap().unwrap();
            req.before_restore = Some(unique_before_restore(&lib.dir, 1_700_000_500));
            STEP_PUBLISHING.clone_into(&mut req.step);
            write_json_atomic(&request_path(&lib.db), &req).unwrap();
            let aside = lib.dir.join(req.before_restore.as_ref().unwrap());
            if kill_after_set_aside {
                move_live(&lib.db, &aside).unwrap();
            }
            let outcome = apply_pending(&lib.db, &lib.dir).unwrap().unwrap();
            assert!(outcome.ok, "{kill_after_set_aside}: {outcome:?}");
            assert_eq!(folders(&lib.db), vec![root("a")]);
            assert_eq!(folders(&aside), vec![root("live")]);
        }
    }

    #[test]
    fn a_completed_update_record_is_kept_aside_after_a_restore() {
        let lib = lib();
        let name = snapshot(&lib, 1_700_000_000);
        let sidecar = crate::update_sidecar::sidecar_path_for(&lib.db);
        std::fs::write(&sidecar, b"{}").unwrap();
        request(&lib.db, &lib.dir, &name, false).unwrap().unwrap();
        assert!(apply_pending(&lib.db, &lib.dir).unwrap().unwrap().ok);
        assert!(!sidecar.exists());
        let kept = std::fs::read_dir(lib.db.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.contains(".replaced-by-restore-"))
            .count();
        assert_eq!(kept, 1);
    }

    #[test]
    fn unreadable_live_database_still_previews_and_restores() {
        let lib = lib();
        let name = snapshot(&lib, 1_700_000_000);
        std::fs::write(&lib.db, b"damaged").unwrap();
        let p = preview(&lib.db, &lib.dir, &name).unwrap();
        assert_eq!((p.current, p.refusal), (None, None));
        request(&lib.db, &lib.dir, &name, false).unwrap().unwrap();
        assert!(apply_pending(&lib.db, &lib.dir).unwrap().unwrap().ok);
        assert_eq!(folders(&lib.db), vec![root("a")]);
    }
}
