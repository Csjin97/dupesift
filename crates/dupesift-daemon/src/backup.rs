use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use dupesift_core::{Error, Result};
use dupesift_db::map_err;
use rusqlite::OptionalExtension;

pub const KEEP_SNAPSHOTS: usize = 3;

/// The one backup folder of a database: `backups` beside it. Delete snapshots, update backups and
/// restores all use it, so a database at a chosen location keeps its backups with it.
#[must_use]
pub fn dir_for(db_path: &Path) -> PathBuf {
    db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("backups")
}

/// 마이그레이션이 없는 원시 읽기 전용 연결을 통해 `VACUUM INTO` 스냅샷을 생성하고,
/// `quick_check` 및 `schema_migrations` 이력을 검증한 뒤 원자적으로 발행한다.
pub(crate) fn snapshot_raw_readonly(
    source_db_path: &Path,
    backup_dir: &Path,
    now: i64,
) -> Result<crate::update_sidecar::ArtifactRef> {
    std::fs::create_dir_all(backup_dir).map_err(Error::Io)?;
    let dest = unique_dest(backup_dir, now);
    let partial = PartialSnapshot::reserve(&dest)?;

    // 1. 원시 읽기 전용 연결로 VACUUM INTO 실행 (어떠한 마이그레이션/쓰기도 없음)
    let conn = dupesift_db::open_raw_readonly(source_db_path)?;

    conn.execute(
        "VACUUM INTO ?1",
        rusqlite::params![partial.0.to_string_lossy().as_ref()],
    )
    .map_err(map_err)?;

    // 2. 생성된 스냅샷의 무결성 및 스키마 검증
    validate_raw_snapshot(&partial.0)?;

    // 3. 디스크 동기화
    std::fs::OpenOptions::new()
        .write(true)
        .open(&partial.0)
        .map_err(Error::Io)?
        .sync_all()
        .map_err(Error::Io)?;

    if dest.try_exists().map_err(Error::Io)? {
        return Err(Error::Database(format!(
            "Destination backup already exists: {}",
            crate::redact::redact_fs_path(&dest)
        )));
    }

    // 4. 원자적 발행
    crate::update_sidecar::publish_new(&partial.0, &dest).map_err(Error::Io)?;

    // 5. BLAKE3 해시 및 크기 계산
    let (digest, size_bytes) = crate::update_sidecar::hash_file_blake3_with_size(&dest)?;

    Ok(crate::update_sidecar::ArtifactRef {
        path: dest,
        digest,
        size_bytes,
    })
}

pub(crate) fn validate_raw_snapshot(path: &Path) -> Result<()> {
    let conn = dupesift_db::open_raw_readonly(path)?;

    if !dupesift_db::quick_check_ok(&conn)? {
        return Err(Error::Database("snapshot quick_check failed".into()));
    }

    dupesift_db::validate_migration_history(&conn)?;

    Ok(())
}

/// 생성된 일관 스냅샷에서 데몬 설정을 엄격하게 추출한다.
/// 표나 행이 없는 구버전은 Ok(None)을 반환하며, 손상된 blob은 에러를 반환한다(빈 기본값 대체 금지).
pub(crate) fn extract_settings_strict(
    conn: &rusqlite::Connection,
) -> Result<Option<dupesift_ipc::DaemonSettings>> {
    if !dupesift_db::table_exists(conn, "daemon_settings")? {
        return Ok(None);
    }

    let payload: Option<Vec<u8>> = conn
        .query_row(
            "SELECT payload FROM daemon_settings WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_err)?;

    let Some(bytes) = payload else {
        return Ok(None);
    };

    dupesift_ipc::DaemonSettings::from_blob(&bytes)
        .map(Some)
        .ok_or_else(|| {
            Error::Database(
                "corrupt or uninterpretable daemon_settings blob; holding for recovery".to_owned(),
            )
        })
}

/// 생성된 일관 스냅샷에서 리뷰 판단을 엄격하게 추출하여 staging 형태로 변환한다.
/// 표가 없는 구버전은 Ok(빈 목록)을 반환하며, 이미 무효화된 판단은 invalidated 상태로 보존한다.
pub(crate) fn extract_review_decisions_strict(
    conn: &rusqlite::Connection,
) -> Result<Vec<dupesift_db::repo::StagingReviewDecision>> {
    if !dupesift_db::table_exists(conn, "review_decisions")? {
        return Ok(Vec::new());
    }

    // v008 marks decisions whose file content changed at the same size and mtime. Older
    // snapshots have no such column and nothing under recheck.
    let has_recheck: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('review_decisions') WHERE name = 'recheck_since')",
            [],
            |row| row.get(0),
        )
        .map_err(map_err)?;
    let recheck = if has_recheck {
        "r.recheck_since"
    } else {
        "NULL"
    };
    let mut stmt = conn
        .prepare(&format!(
            "SELECT fa.path, fb.path, r.decision, \
                    r.a_size_bytes, r.a_mtime_ns, r.b_size_bytes, r.b_mtime_ns, \
                    fa.content_hash, fb.content_hash, r.decided_at, \
                    fa.size_bytes, fa.mtime_ns, fb.size_bytes, fb.mtime_ns, \
                    fa.deleted_at, fb.deleted_at, {recheck} \
             FROM review_decisions r \
             JOIN files fa ON fa.id = r.file_a \
             JOIN files fb ON fb.id = r.file_b \
             ORDER BY r.file_a, r.file_b"
        ))
        .map_err(map_err)?;

    let mut rows = stmt
        .query_map([], |row| {
            let path_a: String = row.get(0)?;
            let path_b: String = row.get(1)?;
            let decision_str: String = row.get(2)?;
            let a_size_bytes: i64 = row.get(3)?;
            let a_mtime_ns: i64 = row.get(4)?;
            let b_size_bytes: i64 = row.get(5)?;
            let b_mtime_ns: i64 = row.get(6)?;
            let a_hash: Option<Vec<u8>> = row.get(7)?;
            let b_hash: Option<Vec<u8>> = row.get(8)?;
            let decided_at: i64 = row.get(9)?;

            let (live_a_size, live_a_mtime): (i64, i64) = (row.get(10)?, row.get(11)?);
            let (target_b_size, target_b_mtime): (i64, i64) = (row.get(12)?, row.get(13)?);
            let a_deleted: Option<i64> = row.get(14)?;
            let b_deleted: Option<i64> = row.get(15)?;
            let recheck_since: Option<i64> = row.get(16)?;

            let is_valid = recheck_since.is_none()
                && a_deleted.is_none()
                && b_deleted.is_none()
                && live_a_size == a_size_bytes
                && live_a_mtime == a_mtime_ns
                && target_b_size == b_size_bytes
                && target_b_mtime == b_mtime_ns;

            let status = if is_valid { "pending" } else { "invalidated" }.to_owned();

            let decision =
                dupesift_db::repo::ReviewDecision::parse(&decision_str).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        2,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?;

            Ok(dupesift_db::repo::StagingReviewDecision {
                path_a,
                path_b,
                decision,
                a_size_bytes,
                a_mtime_ns,
                b_size_bytes,
                b_mtime_ns,
                a_hash,
                b_hash,
                decided_at,
                status,
                applied_at: None,
            })
        })
        .map_err(map_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(map_err)?;

    if dupesift_db::table_exists(conn, "staging_review_decisions")? {
        let key = |entry: &dupesift_db::repo::StagingReviewDecision| {
            let a = dupesift_core::path_compare_key(&entry.path_a);
            let b = dupesift_core::path_compare_key(&entry.path_b);
            if a < b { (a, b) } else { (b, a) }
        };
        let mut seen: std::collections::BTreeSet<_> = rows.iter().map(key).collect();
        for entry in dupesift_db::repo::ReviewDecisionsRepo::new(conn).list_preservable_staging()? {
            if seen.insert(key(&entry)) {
                rows.push(entry);
            }
        }
    }
    reencode_review_paths_if_legacy(conn, &mut rows)?;
    Ok(rows)
}

fn reencode_review_paths_if_legacy(
    conn: &rusqlite::Connection,
    rows: &mut [dupesift_db::repo::StagingReviewDecision],
) -> Result<()> {
    if !crate::path_profile::requires_rebuild(conn)? {
        return Ok(());
    }
    let encode = |path: &str| dupesift_core::NormalizedPath::new(path).as_str().to_owned();
    for entry in rows {
        entry.path_a = encode(&entry.path_a);
        entry.path_b = encode(&entry.path_b);
    }
    Ok(())
}

/// 백업 스냅샷 생성 및 동일 스냅샷 기반 보존 자료 추출 결과
#[derive(Debug, Clone)]
pub(crate) struct PreservationResult {
    pub backup_ref: crate::update_sidecar::ArtifactRef,
    pub settings: Option<dupesift_ipc::DaemonSettings>,
    pub staging_decisions: Vec<dupesift_db::repo::StagingReviewDecision>,
}

/// 적용·수동 복구에서 참조하는 백업은 일반 보관 개수 정리 대상에서 제외한다.
pub(crate) fn pin_operation_backup(artifact: &crate::update_sidecar::ArtifactRef) -> Result<()> {
    let pin_path = artifact.path.with_extension("db.pin");
    let partial = PartialSnapshot::reserve(&pin_path)?;
    let mut file = std::fs::OpenOptions::new().write(true).open(&partial.0)?;
    file.write_all(artifact.digest.as_bytes())?;
    file.sync_all()?;
    drop(file);
    crate::update_sidecar::publish_new(&partial.0, &pin_path)?;
    Ok(())
}

/// Removes the pin of a backup the sidecar no longer references, so normal retention can prune it.
pub(crate) fn unpin_operation_backup(artifact: &crate::update_sidecar::ArtifactRef) {
    let pin_path = artifact.path.with_extension("db.pin");
    match std::fs::remove_file(&pin_path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => tracing::warn!(
            error = %err,
            pin = %crate::redact::redact_fs_path(&pin_path),
            "could not unpin superseded update backup"
        ),
    }
}

/// 원시 읽기 전용 스냅샷을 생성하고 같은 스냅샷에서 설정 및 판단을 추출하여 보존한다.
pub(crate) fn snapshot_and_preserve(
    source_db_path: &Path,
    backup_dir: &Path,
    now: i64,
) -> Result<PreservationResult> {
    let backup_ref = snapshot_raw_readonly(source_db_path, backup_dir, now)?;

    let snap_conn = dupesift_db::open_raw_readonly(&backup_ref.path)?;

    let settings = extract_settings_strict(&snap_conn)?;
    let staging_decisions = extract_review_decisions_strict(&snap_conn)?;

    Ok(PreservationResult {
        backup_ref,
        settings,
        staging_decisions,
    })
}

pub fn snapshot_into(db: &dupesift_db::Database, dir: &Path, now: i64) -> Result<PathBuf> {
    snapshot_into_with(db.schema_version()?, dir, now, |path| db.vacuum_into(path))
}

/// Same snapshot as [`snapshot_into`], read through its own read-only connection to the WAL
/// database file, so it can run beside the writer instead of holding the shared connection.
pub fn snapshot_file_into(
    db_path: &Path,
    expected_version: u32,
    dir: &Path,
    now: i64,
) -> Result<PathBuf> {
    snapshot_into_with(expected_version, dir, now, |path| {
        let conn = dupesift_db::open_raw_readonly(db_path)?;
        conn.execute("VACUUM INTO ?1", [path.to_string_lossy().as_ref()])
            .map(|_| ())
            .map_err(map_err)
    })
}

fn snapshot_into_with(
    expected: u32,
    dir: &Path,
    now: i64,
    write_snapshot: impl FnOnce(&Path) -> Result<()>,
) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).map_err(dupesift_core::Error::Io)?;
    let dest = unique_dest(dir, now);
    let partial = PartialSnapshot::reserve(&dest)?;
    write_snapshot(&partial.0)?;
    if validated_version(&partial.0)? != expected {
        return Err(Error::Database("backup schema version mismatch".into()));
    }
    std::fs::OpenOptions::new()
        .write(true)
        .open(&partial.0)?
        .sync_all()?;
    // 정상 백업을 덮어쓰지 않는다. 삭제 뒤 백그라운드 백업은 한 번에 하나만 돌고(bridge
    // `BackgroundSnapshot`), 다른 호출자와 겹쳐도 이름 예약(`PartialSnapshot`)과 이 검사가 막는다.
    if dest.try_exists()? {
        return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists).into());
    }
    crate::update_sidecar::publish_new(&partial.0, &dest)?;
    prune(dir);
    Ok(dest)
}

struct PartialSnapshot(PathBuf);

impl PartialSnapshot {
    fn reserve(dest: &Path) -> Result<Self> {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        loop {
            let mut name = dest.as_os_str().to_os_string();
            name.push(format!(
                ".{}.{}.partial",
                std::process::id(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            let path = PathBuf::from(name);
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => return Ok(Self(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

impl Drop for PartialSnapshot {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.0)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                path = %crate::redact::redact_fs_path(&self.0),
                kind = ?error.kind(),
                "failed to clean up incomplete backup"
            );
        }
    }
}

#[cfg(test)]
thread_local! { static QUICK_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

fn validated_version(path: &Path) -> Result<u32> {
    #[cfg(test)]
    QUICK_CHECKS.with(|count| count.set(count.get() + 1));
    let conn = dupesift_db::open_raw_readonly(path)?;
    if !dupesift_db::quick_check_ok(&conn)? {
        return Err(Error::Database("backup quick_check failed".into()));
    }
    conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
        r.get(0)
    })
    .map_err(map_err)
}

/// 엔진을 시작하기 전, 이전 실행에서 남은 미완료 백업만 정리한다.
pub(crate) fn cleanup_incomplete_snapshots(dir: &Path) -> Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("index-") && name.ends_with(".partial"))
        {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

pub fn prune(dir: &Path) {
    let entries: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(is_snapshot_name)
            })
            .filter(|p| !p.with_extension("db.pin").exists())
            .collect(),
        Err(err) => {
            tracing::warn!(error = %err, dir = %crate::redact::redact_fs_path(dir), "backup prune: could not read dir");
            return;
        }
    };

    let (mut valid, mut invalid): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|p| snapshot_header_version(p).is_ok());
    for entries in [&mut valid, &mut invalid] {
        entries.sort_by_key(|p| std::cmp::Reverse(snapshot_order(p)));
        for stale in entries.iter().skip(KEEP_SNAPSHOTS) {
            if let Err(err) = std::fs::remove_file(stale) {
                tracing::warn!(
                    error = %err,
                    path = %crate::redact::redact_fs_path(stale),
                    "backup prune: could not delete old snapshot (best-effort; ignoring)",
                );
            }
        }
    }
}

/// 발행 시 전체 검증을 했으므로 정리에서는 헤더와 스키마만 읽는다.
fn snapshot_header_version(path: &Path) -> Result<u32> {
    use std::io::Read;
    let mut header = [0; 16];
    std::fs::File::open(path)?.read_exact(&mut header)?;
    if &header != b"SQLite format 3\0" {
        return Err(Error::Database("invalid backup header".into()));
    }
    let conn = dupesift_db::open_raw_readonly(path)?;
    let version: u32 = conn
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
            r.get(0)
        })
        .map_err(|e| Error::Database(e.to_string()))?;
    if version == 0 || version > dupesift_db::LATEST_VERSION {
        return Err(Error::Database("unsupported backup schema".into()));
    }
    Ok(version)
}

fn is_snapshot_name(name: &str) -> bool {
    name.starts_with("index-")
        && Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("db"))
}

/// 같은 초의 기존 스냅샷보다 뒤 순번을 쓴다. 정리로 비워진 이름을 다시 쓰면 새 스냅샷이
/// 정렬상 가장 오래된 것으로 보여 만들자마자 정리된다.
fn unique_dest(dir: &Path, now: i64) -> PathBuf {
    let last_seq = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(std::result::Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(is_snapshot_name)
        })
        .map(|p| snapshot_order(&p))
        .filter(|&(secs, _)| secs == now)
        .map(|(_, seq)| seq)
        .max();
    match last_seq {
        None => dir.join(format!("index-{now}.db")),
        Some(seq) => dir.join(format!("index-{now}-{}.db", seq + 1)),
    }
}

/// 파일 이름에 든 `(시각, 같은 초 안 순번)`. `unique_dest`가 만든 순서와 같다.
/// mtime은 초 단위라 같은 초에 만든 스냅샷끼리 구분하지 못하고, 이름의 문자열 순서는
/// `index-N.db`가 `index-N-1.db`보다, `-9`가 `-10`보다 뒤로 와 가장 새 것을 지울 수 있다.
fn snapshot_order(path: &Path) -> (i64, u32) {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("index-"))
        .unwrap_or("");
    let (secs, seq) = stem.split_once('-').unwrap_or((stem, "0"));
    (secs.parse().unwrap_or(i64::MIN), seq.parse().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_v5_preservation_keeps_pending_and_invalidated_staging() {
        use dupesift_db::repo::{ReviewDecision, ReviewDecisionsRepo, StagingReviewDecision};
        let db = make_db();
        let entries: Vec<_> = [
            ReviewDecision::NotDuplicate,
            ReviewDecision::KeepBoth,
            ReviewDecision::Hold,
            ReviewDecision::Hold,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, decision)| StagingReviewDecision {
            path_a: dupesift_core::NormalizedPath::new(format!("/synthetic/a{i}.mp4"))
                .compare_key(),
            path_b: dupesift_core::NormalizedPath::new(format!("/synthetic/b{i}.mp4"))
                .compare_key(),
            decision,
            a_size_bytes: 42,
            a_mtime_ns: 1,
            b_size_bytes: 43,
            b_mtime_ns: 2,
            a_hash: Some(vec![1; 32]),
            b_hash: Some(vec![2; 32]),
            decided_at: 10,
            status: if i == 3 { "invalidated" } else { "pending" }.into(),
            applied_at: None,
        })
        .collect();
        ReviewDecisionsRepo::new(db.conn())
            .insert_staging(&entries)
            .unwrap();
        assert_eq!(
            extract_review_decisions_strict(db.conn()).unwrap(),
            entries,
            "another rebuild must not erase decisions awaiting reanalysis"
        );
    }

    fn make_db() -> dupesift_db::Database {
        dupesift_db::open_in_memory().expect("open in-memory db")
    }

    #[test]
    fn pinned_operation_backup_survives_regular_pruning() {
        let dir = tempfile::tempdir().unwrap();
        let db = make_db();
        let required = snapshot_into(&db, dir.path(), 1).unwrap();
        std::fs::write(required.with_extension("db.pin"), b"synthetic-operation").unwrap();
        for now in 2..=6 {
            snapshot_into(&db, dir.path(), now).unwrap();
        }
        assert!(
            required.exists(),
            "참조 중인 복원 백업은 일반 보관 개수 제한으로 지우지 않는다"
        );
    }

    #[test]
    fn prune_does_not_repeat_quick_check() {
        let dir = tempfile::tempdir().unwrap();
        let db = make_db();
        snapshot_into(&db, dir.path(), 1_700_000_000).unwrap();
        QUICK_CHECKS.with(|count| count.set(0));
        prune(dir.path());
        assert_eq!(QUICK_CHECKS.with(std::cell::Cell::get), 0);
    }

    #[test]
    fn invalid_backups_are_bounded_separately() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..5 {
            std::fs::write(
                dir.path().join(format!("index-{}.db", 1_700_000_000 + n)),
                b"invalid",
            )
            .unwrap();
        }
        prune(dir.path());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
        assert!(!dir.path().join("index-1700000000.db").exists());
        assert!(dir.path().join("index-1700000004.db").exists());
    }

    #[test]
    fn published_snapshot_is_readable_without_migration() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = make_db();
        let expected_version = db.schema_version().expect("schema_version");

        let dest = snapshot_into(&db, dir.path(), 1_700_000_000).expect("snapshot");

        assert!(dest.exists(), "snapshot file must exist");
        let before = std::fs::read(&dest).unwrap();
        let snap = rusqlite::Connection::open_with_flags(
            &dest,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert_eq!(
            snap.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| r
                .get::<_, u32>(0))
                .unwrap(),
            expected_version,
            "snapshot schema version must match source",
        );
        assert_eq!(
            snap.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
        drop(snap);
        assert_eq!(std::fs::read(&dest).unwrap(), before);
        let old = dir.path().join("legacy.db");
        let conn = rusqlite::Connection::open(&old).unwrap();
        conn.execute_batch("CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY); INSERT INTO schema_migrations VALUES(1);").unwrap();
        drop(conn);
        let before = std::fs::read(&old).unwrap();
        assert!(matches!(
            validated_version(&old),
            Err(Error::ForeignDatabase)
        ));
        assert_eq!(std::fs::read(&old).unwrap(), before);
    }

    #[test]
    fn interrupted_snapshot_is_not_published() {
        let dir = tempfile::tempdir().unwrap();
        let partial = dir.path().join("index-1700000000.db.partial");
        std::fs::write(&partial, b"interrupted output").unwrap();
        cleanup_incomplete_snapshots(dir.path()).unwrap();
        let dest = snapshot_into(&make_db(), dir.path(), 1_700_000_001).unwrap();
        assert!(!partial.exists(), "이전 시작의 미완료 백업을 정리해야 한다");
        assert!(dest.exists());
        for stage in 0..3 {
            let result = snapshot_into_with(
                make_db().schema_version().unwrap(),
                dir.path(),
                1_700_000_002 + stage,
                |path| {
                    assert_eq!(path.extension().unwrap(), "partial");
                    assert!(
                        !dir.path()
                            .join(format!("index-{}.db", 1_700_000_002 + stage))
                            .exists()
                    );
                    if stage == 2 {
                        make_db().vacuum_into(path)?;
                    } else if stage > 0 {
                        std::fs::write(path, b"interrupted write")?;
                    }
                    Err(Error::Cancelled)
                },
            );
            assert!(result.is_err());
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn failed_snapshot_keeps_good_backups() {
        let dir = tempfile::tempdir().unwrap();
        let db = make_db();
        let good: Vec<_> = (0..3)
            .map(|n| snapshot_into(&db, dir.path(), 1_700_000_000 + n).unwrap())
            .collect();
        std::fs::write(
            dir.path().join("index-1800000000.db"),
            b"legacy incomplete backup",
        )
        .unwrap();
        snapshot_into(&db, dir.path(), 1_700_000_003).unwrap();
        assert!(
            good[1].exists(),
            "손상된 과거 출력은 정상 백업의 보관 슬롯을 차지하지 않는다"
        );
        assert!(good[2].exists());
        let before: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        for wrong_version in [false, true] {
            assert!(snapshot_into_with(db.schema_version().unwrap(), dir.path(), 1_700_000_004, |path| {
                if wrong_version {
                    db.vacuum_into(path)?;
                    let conn = rusqlite::Connection::open(path).unwrap();
                    conn.execute("DELETE FROM schema_migrations WHERE version=(SELECT MAX(version) FROM schema_migrations)", []).unwrap();
                } else { std::fs::write(path, b"invalid database")?; }
                Ok(())
            }).is_err());
        }
        assert!(!dir.path().join("index-1700000004.db").exists());
        assert!(before.iter().all(|p| p.exists()));
    }

    #[test]
    fn publication_collision_keeps_good_backups() {
        let dir = tempfile::tempdir().unwrap();
        let db = make_db();
        let good: Vec<_> = (0..3)
            .map(|n| snapshot_into(&db, dir.path(), 1_700_000_000 + n).unwrap())
            .collect();
        let dest = dir.path().join("index-1700000003.db");
        assert!(
            snapshot_into_with(
                db.schema_version().unwrap(),
                dir.path(),
                1_700_000_003,
                |path| {
                    db.vacuum_into(path)?;
                    std::fs::write(&dest, b"reserved by another caller")?;
                    Ok(())
                }
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&dest).unwrap(), b"reserved by another caller");
        assert!(good.iter().all(|p| p.exists()));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4);
    }

    #[cfg(windows)]
    #[test]
    fn rename_failure_keeps_good_backups() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let db = make_db();
        let good: Vec<_> = (0..3)
            .map(|n| snapshot_into(&db, dir.path(), 1_700_000_000 + n).unwrap())
            .collect();
        let mut blocker = None;
        let result = snapshot_into_with(
            db.schema_version().unwrap(),
            dir.path(),
            1_700_000_003,
            |path| {
                db.vacuum_into(path)?;
                // 읽기·쓰기는 허용하고 rename/delete만 막아 실제 발행 실패를 재현한다.
                blocker = Some(
                    std::fs::OpenOptions::new()
                        .read(true)
                        .share_mode(3)
                        .open(path)?,
                );
                Ok(())
            },
        );
        assert!(matches!(result, Err(Error::Io(_))));
        assert!(!dir.path().join("index-1700000003.db").exists());
        assert!(good.iter().all(|p| p.exists()));
        drop(blocker);
        cleanup_incomplete_snapshots(dir.path()).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[test]
    fn prune_keeps_only_newest_three() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = make_db();

        for i in 0..4_i64 {
            snapshot_into(&db, dir.path(), 1_700_000_000 + i).expect("snapshot");
        }

        let remaining: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read_dir")
            .filter_map(std::result::Result::ok)
            .filter(|e| e.file_name().to_str().is_some_and(is_snapshot_name))
            .collect();

        assert_eq!(
            remaining.len(),
            KEEP_SNAPSHOTS,
            "expected exactly {KEEP_SNAPSHOTS} snapshots after prune, got {}",
            remaining.len(),
        );
        assert!(
            !dir.path().join("index-1700000000.db").exists(),
            "the oldest snapshot is the one pruned"
        );
    }

    #[test]
    fn prune_keeps_the_newest_snapshots_taken_within_the_same_second() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = make_db();
        for _ in 0..11 {
            snapshot_into(&db, dir.path(), 1_700_000_000).expect("snapshot");
        }

        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .expect("read_dir")
            .filter_map(std::result::Result::ok)
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| is_snapshot_name(n))
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "index-1700000000-10.db",
                "index-1700000000-8.db",
                "index-1700000000-9.db",
            ],
            "the three snapshots created last must survive"
        );
    }

    #[test]
    fn collision_avoidance_appends_suffix() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = make_db();
        let now = 1_700_000_000_i64;

        let first = snapshot_into(&db, dir.path(), now).expect("first snapshot");
        let second = snapshot_into(&db, dir.path(), now).expect("second snapshot");

        assert_ne!(first, second, "collision must produce distinct paths");
        assert!(first.exists(), "first snapshot must exist");
        assert!(second.exists(), "second snapshot must exist");
        assert!(
            second
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .contains("-1."),
            "second file should have -1 suffix, got {:?}",
            second.file_name(),
        );
    }

    #[test]
    fn test_snapshot_raw_readonly() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("source.db");
        let backup_dir = temp.path().join("backups");

        // A recognized dupesift baseline DB plus extra synthetic content.
        dupesift_db::test_support::create_file_with_migrations(
            &db_path,
            &dupesift_db::MIGRATIONS[..1],
        )
        .expect("create test db");
        rusqlite::Connection::open(&db_path)
            .expect("open test db")
            .execute_batch(
                "CREATE TABLE test_data (id INTEGER PRIMARY KEY, content TEXT);
                 INSERT INTO test_data (content) VALUES ('hello raw vacuum');",
            )
            .expect("init schema");

        let now = 1_700_000_123_i64;
        let artifact = snapshot_raw_readonly(&db_path, &backup_dir, now).expect("raw snapshot");

        assert!(artifact.path.exists());
        assert!(artifact.size_bytes > 0);
        assert!(!artifact.digest.is_empty());

        // 백업된 DB의 quick_check 및 내용 검증
        let check_conn = rusqlite::Connection::open_with_flags(
            &artifact.path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("open backup");

        let text: String = check_conn
            .query_row("SELECT content FROM test_data WHERE id=1", [], |r| r.get(0))
            .expect("read content");
        assert_eq!(text, "hello raw vacuum");
    }

    #[test]
    fn test_extract_settings_strict_handles_missing_table_and_valid_and_corrupt() {
        // 1. 테이블이 없는 구버전 DB -> Ok(None)
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let extracted = extract_settings_strict(&conn).unwrap();
        assert!(extracted.is_none());

        // 2. 정상 세팅 blob 저장 -> Ok(Some(settings))
        conn.execute_batch(
            "CREATE TABLE daemon_settings (id INTEGER PRIMARY KEY, payload BLOB NOT NULL);",
        )
        .unwrap();
        let settings = dupesift_ipc::DaemonSettings {
            scan_folders: vec!["/test/videos".to_string()],
            ..Default::default()
        };
        let bytes = settings.to_blob().unwrap();
        conn.execute(
            "INSERT INTO daemon_settings (id, payload) VALUES (1, ?1)",
            [&bytes],
        )
        .unwrap();

        let extracted = extract_settings_strict(&conn).unwrap();
        assert_eq!(
            extracted.unwrap().scan_folders,
            vec!["/test/videos".to_string()]
        );

        // 3. 깨진 세팅 blob -> Err (빈 기본값으로 덮어쓰지 않고 에러 반환)
        conn.execute(
            "UPDATE daemon_settings SET payload = ?1 WHERE id = 1",
            [&b"corrupt garbage bytes"[..]],
        )
        .unwrap();
        let err = extract_settings_strict(&conn).unwrap_err();
        assert!(err.to_string().contains("corrupt or uninterpretable"));
    }

    #[test]
    fn test_extract_review_decisions_strict_handles_missing_table_and_valid_and_invalid() {
        // 1. 테이블 없는 구버전 DB -> Ok(empty)
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let extracted = extract_review_decisions_strict(&conn).unwrap();
        assert!(extracted.is_empty());

        // 2. 테이블 및 파일 행 생성
        conn.execute_batch(
            "CREATE TABLE files (
                id INTEGER PRIMARY KEY,
                path TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                mtime_ns INTEGER NOT NULL,
                content_hash BLOB,
                deleted_at INTEGER
            );
            CREATE TABLE review_decisions (
                file_a INTEGER NOT NULL,
                file_b INTEGER NOT NULL,
                decision TEXT NOT NULL,
                a_size_bytes INTEGER NOT NULL,
                a_mtime_ns INTEGER NOT NULL,
                b_size_bytes INTEGER NOT NULL,
                b_mtime_ns INTEGER NOT NULL,
                decided_at INTEGER NOT NULL,
                PRIMARY KEY (file_a, file_b)
            );
            INSERT INTO files VALUES (1, '/path/a.mp4', 100, 10, X'010203', NULL);
            INSERT INTO files VALUES (2, '/path/b.mp4', 200, 20, X'040506', NULL);
            INSERT INTO files VALUES (3, '/path/c.mp4', 300, 30, NULL, NULL);

            -- 쌍 (1, 2): 당시 메타데이터와 파일 메타데이터 일치 (유효)
            INSERT INTO review_decisions VALUES (1, 2, 'keep_both', 100, 10, 200, 20, 1000);
            -- 쌍 (1, 3): 파일 3의 mtime이 당시(99)와 불일치 (이미 무효)
            INSERT INTO review_decisions VALUES (1, 3, 'not_duplicate', 100, 10, 300, 99, 1000);",
        )
        .unwrap();

        let decisions = extract_review_decisions_strict(&conn).unwrap();
        assert_eq!(decisions.len(), 2);

        let valid_item = decisions
            .iter()
            .find(|d| d.path_a == "/path/a.mp4" && d.path_b == "/path/b.mp4")
            .unwrap();
        assert_eq!(valid_item.status, "pending");
        assert_eq!(valid_item.decision.as_str(), "keep_both");
        assert_eq!(valid_item.a_hash, Some(vec![1, 2, 3]));
        assert_eq!(valid_item.b_hash, Some(vec![4, 5, 6]));

        let invalid_item = decisions
            .iter()
            .find(|d| d.path_a == "/path/a.mp4" && d.path_b == "/path/c.mp4")
            .unwrap();
        assert_eq!(invalid_item.status, "invalidated");

        // 3. v008: 같은 크기·mtime이어도 내용 변경으로 재확인 중인 판단은 무효로 보존한다.
        conn.execute_batch(
            "ALTER TABLE review_decisions ADD COLUMN recheck_since INTEGER;
             UPDATE review_decisions SET recheck_since = 2000 WHERE file_b = 2;",
        )
        .unwrap();
        let decisions = extract_review_decisions_strict(&conn).unwrap();
        let rechecked = decisions
            .iter()
            .find(|d| d.path_a == "/path/a.mp4" && d.path_b == "/path/b.mp4")
            .unwrap();
        assert_eq!(rechecked.status, "invalidated");
    }

    #[test]
    fn test_snapshot_and_preserve_end_to_end() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("source.db");
        let backup_dir = temp.path().join("backups");

        // A recognized dupesift baseline DB with files, one review and settings.
        dupesift_db::test_support::create_file_with_migrations(
            &db_path,
            &dupesift_db::MIGRATIONS[..1],
        )
        .unwrap();
        {
            use dupesift_db::repo::{DaemonSettingsRepo, FilesRepo, NewFile};
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            let file = |path: &str, size_bytes, mtime_ns| {
                FilesRepo::new(&conn)
                    .insert(&NewFile {
                        path: dupesift_core::types::NormalizedPath::new(path),
                        size_bytes,
                        mtime_ns,
                        ..Default::default()
                    })
                    .unwrap()
            };
            let a = file("/vid/1.mp4", 1000, 10);
            let b = file("/vid/2.mp4", 2000, 20);
            // v001 형태 그대로 쓴다(최신 저장소 코드는 최신 스키마를 전제한다).
            conn.execute(
                "INSERT INTO review_decisions(file_a,file_b,decision,a_size_bytes,a_mtime_ns,b_size_bytes,b_mtime_ns,decided_at) \
                 VALUES(?1,?2,'not_duplicate',1000,10,2000,20,500)",
                [a.0, b.0],
            )
            .unwrap();
            let settings = dupesift_ipc::DaemonSettings {
                scan_folders: vec!["/movies".to_string()],
                ..Default::default()
            };
            DaemonSettingsRepo::new(&conn)
                .save(&settings.to_blob().unwrap())
                .unwrap();
        }

        let now = 1_700_000_777_i64;
        let res = snapshot_and_preserve(&db_path, &backup_dir, now).expect("preserve");
        assert!(res.backup_ref.path.exists());
        assert_eq!(
            res.settings.unwrap().scan_folders,
            vec!["/movies".to_string()]
        );
        assert_eq!(res.staging_decisions.len(), 1);
        assert_eq!(res.staging_decisions[0].path_a, "/vid/1.mp4");
        assert_eq!(res.staging_decisions[0].path_b, "/vid/2.mp4");
        assert_eq!(res.staging_decisions[0].decision.as_str(), "not_duplicate");
        assert_eq!(res.staging_decisions[0].status, "pending");
    }
}
