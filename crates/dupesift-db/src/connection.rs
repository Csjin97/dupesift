use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use dupesift_core::{BusyKind, Error, Result};
use rusqlite::{Connection, params};

use crate::migrations::{LATEST_VERSION, run_pending_migrations};

// 느린 Windows CI에서도 짧은 WAL 쓰기가 writer starvation으로 실패하지 않게 충분히 기다린다.
const BUSY_TIMEOUT_MS: i64 = 30_000;

const CACHE_SIZE_KIB: i64 = -65_536;

const MMAP_SIZE_BYTES: i64 = 1024 * 1024 * 1024;

const SLOW_TX_MS: u64 = 500;
const LONG_TX_WARN_MS: u64 = 5_000;

/// 준비가 끝난 DB 연결의 사용 목적. 조회 역할은 `SQLite` 자체에서 쓰기를 거부한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionRole {
    Query,
    Index,
    Match,
    VersionProbe,
    Maintenance,
}

impl ConnectionRole {
    fn readonly(self) -> bool {
        matches!(self, Self::Query | Self::VersionProbe)
    }

    fn open_count(self) -> &'static AtomicUsize {
        // DB를 공유하거나 연결을 보관하지 않는 프로세스 단위 계측 카운터다.
        static COUNTS: [AtomicUsize; 5] = [const { AtomicUsize::new(0) }; 5];
        &COUNTS[match self {
            Self::Query => 0,
            Self::Index => 1,
            Self::Match => 2,
            Self::VersionProbe => 3,
            Self::Maintenance => 4,
        }]
    }
}

struct ConnectionMetrics(ConnectionRole);

impl ConnectionMetrics {
    fn opened(role: ConnectionRole, preparation: std::time::Duration) -> Self {
        let count = role.open_count().fetch_add(1, Ordering::Relaxed) + 1;
        tracing::debug!(
            connection_event = "opened",
            connection_role = ?role,
            connection_prepare_us = %preparation.as_micros(),
            role_open_connections = count,
            "database connection ready",
        );
        Self(role)
    }
}

impl Drop for ConnectionMetrics {
    fn drop(&mut self) {
        let count = self.0.open_count().fetch_sub(1, Ordering::Relaxed) - 1;
        tracing::debug!(
            connection_event = "closed",
            connection_role = ?self.0,
            role_open_connections = count,
            "database connection closed",
        );
    }
}

/// 역할별 정책의 단일 진입점. 예산을 측정하기 전에는 모든 역할에 기존 값을 적용한다.
struct ConnectionPolicy {
    cache_size_kib: i64,
    mmap_size_bytes: i64,
    threads: i64,
}

fn policy_for(role: ConnectionRole) -> ConnectionPolicy {
    match role {
        ConnectionRole::Query
        | ConnectionRole::Index
        | ConnectionRole::Match
        | ConnectionRole::VersionProbe
        | ConnectionRole::Maintenance => ConnectionPolicy {
            cache_size_kib: CACHE_SIZE_KIB,
            mmap_size_bytes: MMAP_SIZE_BYTES,
            threads: 4,
        },
    }
}

/// 승인·백업을 마친 시작 준비와 달리 migration 및 OS 기록을 수행하지 않는다.
/// 파일 소실이나 구버전·손상된 이력은 새 DB 생성/승격 없이 거부한다.
pub fn open_runtime(path: &Path, role: ConnectionRole) -> Result<Database> {
    let started = Instant::now();
    // Cheap raw-header check so a foreign file is never opened (no -wal/-shm side effects).
    if !header_has_identity(path)? {
        return Err(Error::ForeignDatabase);
    }
    let access = if role.readonly() {
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
    } else {
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
    };
    let conn =
        Connection::open_with_flags(path, access | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .map_err(map_err)?;
    conn.busy_timeout(std::time::Duration::from_millis(
        BUSY_TIMEOUT_MS.unsigned_abs(),
    ))
    .map_err(map_err)?;
    if validate_migration_history(&conn)? != Some(LATEST_VERSION) {
        return Err(Error::Database(
            "database requires startup preparation".into(),
        ));
    }
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(map_err)?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(Error::Database(
            "database requires startup WAL preparation".into(),
        ));
    }
    apply_connection_policy(&conn, false, role)?;
    Ok(Database {
        conn,
        path: Some(path.to_path_buf()),
        matching_revision: None,
        _metrics: Some(ConnectionMetrics::opened(role, started.elapsed())),
    })
}

pub(crate) fn matching_revision(conn: &Connection) -> Result<i64> {
    conn.query_row(
        "SELECT revision FROM matching_revision WHERE id=1",
        [],
        |row| row.get(0),
    )
    .map_err(map_err)
}

pub struct Database {
    conn: Connection,
    path: Option<PathBuf>,
    matching_revision: Option<i64>,
    // 필드가 선언 순서로 해제되므로 SQLite 연결을 닫은 뒤 계수를 내린다.
    _metrics: Option<ConnectionMetrics>,
}

impl Database {
    /// 계산 동안 writer를 막지 않고 결과 반영 직전에 입력·그룹 세대를 검증한다.
    pub fn begin_matching_snapshot(&mut self) -> Result<()> {
        self.matching_revision = Some(matching_revision(&self.conn)?);
        Ok(())
    }

    pub fn end_matching_snapshot(&mut self) {
        self.matching_revision = None;
    }

    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    #[must_use]
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Bypasses [`Database::transaction`]'s snapshot checks; only the test-support migration hooks use it.
    #[cfg(feature = "test-support")]
    pub(crate) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    pub fn schema_version(&self) -> Result<u32> {
        if !table_exists(&self.conn, "schema_migrations")? {
            return Ok(0);
        }

        let version: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                [],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        u32::try_from(version)
            .map_err(|_| Error::Database(format!("schema version {version} out of range")))
    }

    /// `PRAGMA data_version`: changes when another connection commits to the file.
    pub fn data_version(&self) -> Result<i64> {
        self.conn
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .map_err(map_err)
    }

    pub fn run_migrations(&mut self) -> Result<usize> {
        run_pending_migrations(&mut self.conn, crate::migrations::MIGRATIONS)
    }

    pub fn vacuum_into(&self, dest: &Path) -> Result<()> {
        self.conn
            .execute("VACUUM INTO ?1", params![dest.to_string_lossy().as_ref()])
            .map(|_| ())
            .map_err(map_err)
    }

    /// 빈 페이지가 `min_free_bytes` 이상이고 전체의 `min_free_ratio` 이상이면 `VACUUM`으로 파일을 다시 써서
    /// 줄인다. 큰 표를 다시 만드는 마이그레이션이나 부분 클립 끄기처럼 행을 대량으로 지운 뒤에는 `SQLite`가
    /// 파일을 줄이지 않는다. 줄였으면 (전, 후) 바이트, 조건이 안 되면 `None`.
    /// `VACUUM`은 DB 크기만큼 임시 공간을 쓰고 끝날 때까지 쓰기를 막으므로 유휴 때만 부른다.
    pub fn compact_if_fragmented(
        &self,
        min_free_bytes: u64,
        min_free_ratio: f64,
    ) -> Result<Option<(u64, u64)>> {
        let pragma = |name: &str| -> Result<u64> {
            self.conn
                .query_row(&format!("PRAGMA {name}"), [], |row| row.get::<_, i64>(0))
                .map(|v| v.max(0).unsigned_abs())
                .map_err(map_err)
        };
        let page_size = pragma("page_size")?;
        let pages = pragma("page_count")?;
        let free = pragma("freelist_count")?;
        #[allow(clippy::cast_precision_loss)]
        let ratio = if pages == 0 {
            0.0
        } else {
            free as f64 / pages as f64
        };
        if free * page_size < min_free_bytes || ratio < min_free_ratio {
            return Ok(None);
        }
        let before = pages * page_size;
        self.conn.execute_batch("VACUUM").map_err(map_err)?;
        // WAL 모드에서는 VACUUM 결과가 WAL에 쌓이므로 본 파일에 반영하고 WAL을 비운다.
        self.conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .map_err(map_err)?;
        Ok(Some((before, pragma("page_count")? * page_size)))
    }

    /// 쓰기 트랜잭션(IMMEDIATE). 오래 걸리면 다른 쓰기가 `busy_timeout`을 넘겨 실패하므로, 5초를 넘긴
    /// 트랜잭션은 시작한 소스 위치와 함께 경고로 남긴다(누가 쓰기 잠금을 오래 쥐었는지 운영 로그로 찾는다).
    #[track_caller]
    pub fn transaction<T, F>(&mut self, f: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T>,
    {
        let caller = std::panic::Location::caller();
        let start = std::time::Instant::now();
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        if let Some(expected) = self.matching_revision
            && matching_revision(&tx)? != expected
        {
            return Err(Error::Busy(
                dupesift_core::BusyKind::MatchingSnapshotChanged,
            ));
        }
        let outcome = f(&tx)?;
        let next_revision = self
            .matching_revision
            .map(|_| matching_revision(&tx))
            .transpose()?;
        tx.commit().map_err(map_err)?;
        self.matching_revision = next_revision;
        let elapsed = start.elapsed();
        if elapsed >= std::time::Duration::from_millis(LONG_TX_WARN_MS) {
            tracing::warn!(
                elapsed_ms = %elapsed.as_millis(),
                caller = %caller,
                "long DB write transaction held lock",
            );
        } else if elapsed >= std::time::Duration::from_millis(SLOW_TX_MS) {
            tracing::debug!(elapsed_ms = %elapsed.as_millis(), caller = %caller, "slow database transaction");
        }
        Ok(outcome)
    }

    /// `transaction`과 같지만 커밋이 디스크에 닿은 뒤에 돌아온다. 연결 기본값
    /// `synchronous=NORMAL`의 WAL 커밋은 프로세스 종료에는 살아남지만 정전·OS 중단에는
    /// 잃을 수 있다. 커밋 직후 파일 시스템을 바꾸는 쓰기(예: 원본을 스테이징으로 옮기기 전의
    /// 삭제 journal)는 이 경로로 커밋해야 복구가 journal을 찾는다.
    #[track_caller]
    pub fn durable_transaction<T, F>(&mut self, f: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T>,
    {
        self.conn
            .pragma_update(None, "synchronous", "FULL")
            .map_err(map_err)?;
        let outcome = self.transaction(f);
        let restored = self
            .conn
            .pragma_update(None, "synchronous", "NORMAL")
            .map_err(map_err);
        let outcome = outcome?;
        restored?;
        Ok(outcome)
    }

    /// 여러 SQL문에 걸친 읽기를 하나의 일관된 스냅샷으로 묶는다. 명시적 트랜잭션
    /// 없이 개별 문을 그대로 실행하면 WAL 모드의 statement-단위 autocommit
    /// 경계마다 새 스냅샷을 잡기 때문에, 두 문 사이에 라이터가 커밋하면 찢어진
    /// 상태를 볼 수 있다(예: 그룹의 멤버 목록을 읽은 뒤 각 파일을 조회하는 동안
    /// 그중 하나가 삭제되는 경우). `&mut` 없이 걸 수 있는 건, 읽기 전용 커넥션
    /// 풀(`ReadPool`)이 라이터와 별도 커넥션이라 `Database::transaction`의
    /// Immediate 동작(쓰기 의도 선점)이 필요 없기 때문이다.
    pub fn read_transaction<T>(&self, f: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let tx = self.conn.unchecked_transaction().map_err(map_err)?;
        let result = f(self);
        if result.is_ok() {
            tx.commit().map_err(map_err)?;
        }
        result
    }
}

/// 승인·필수 백업 뒤 한 번 수행하는 시작 준비. migration과 OS 기록을 포함한다.
/// 테스트·측정 도구의 기존 진입점도 유지하며 제품 runtime은 `open_runtime`을 사용한다.
pub fn prepare_file(path: &Path) -> Result<Database> {
    let started = Instant::now();
    let created = match inspect_compatibility(path)? {
        BootstrapCompatibility::DbNotFound => {
            // Reserve only an absent destination; never reinterpret an existing empty file.
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)?;
            true
        }
        BootstrapCompatibility::Compatible | BootstrapCompatibility::RequiresDecision { .. } => {
            false
        }
        BootstrapCompatibility::IncompatibleNewer { .. } => {
            return Err(Error::Database(
                "database schema is newer than this binary".into(),
            ));
        }
    };
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(map_err)?;
    if created {
        // Write identity straight into the main-file header before WAL mode, so raw-header
        // identification never depends on an uncheckpointed WAL.
        conn.pragma_update(None, "application_id", APPLICATION_ID)
            .map_err(map_err)?;
    }
    apply_pragmas(&conn, false)?;
    let preparation = started.elapsed();
    let mut db = Database {
        conn,
        path: Some(path.to_path_buf()),
        matching_revision: None,
        _metrics: None,
    };
    db.run_migrations()?;
    record_target_os(&db.conn)?;
    debug_assert_eq!(db.schema_version()?, LATEST_VERSION);
    tracing::info!(
        schema_version = LATEST_VERSION,
        journal_mode = "WAL",
        busy_timeout_ms = BUSY_TIMEOUT_MS,
        "index database opened",
    );
    Ok(Database {
        _metrics: Some(ConnectionMetrics::opened(
            ConnectionRole::Maintenance,
            preparation,
        )),
        ..db
    })
}

pub fn open_in_memory() -> Result<Database> {
    let conn = Connection::open_in_memory().map_err(map_err)?;
    apply_pragmas(&conn, true)?;
    let mut db = Database {
        conn,
        path: None,
        matching_revision: None,
        _metrics: None,
    };
    db.run_migrations()?;
    record_target_os(&db.conn)?;
    debug_assert_eq!(db.schema_version()?, LATEST_VERSION);
    Ok(db)
}

/// 부트스트랩 호환성 판정 결과
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootstrapCompatibility {
    /// 대상 경로에 DB 파일이 존재하지 않음 (신규 생성 대상)
    DbNotFound,
    /// 현재 바이너리와 완전히 호환됨 (`schema_version` == `LATEST_VERSION` 및 이력 일치)
    Compatible,
    /// 마이그레이션 또는 사용자 승인이 필요한 구버전 DB
    RequiresDecision {
        current_version: u32,
        target_version: u32,
    },
    /// 현재 바이너리보다 최신인 미지원 스키마 DB
    IncompatibleNewer {
        current_version: u32,
        target_version: u32,
    },
}

/// DB 파일을 전혀 변경하지 않고(읽기 전용 모드) 스키마 호환성을 점검한다.
/// PRAGMA `schema_version` 대신 `schema_migrations` 표의 실제 이력을 대조하며,
/// 어떠한 DDL/DML, WAL 체크포인트, 마이그레이션도 일으키지 않는다.
pub fn inspect_compatibility(path: &Path) -> Result<BootstrapCompatibility> {
    if !path.try_exists()? {
        if companion(path, "-wal").try_exists()? || companion(path, "-shm").try_exists()? {
            return Err(Error::Database(
                "Orphan WAL file exists without main database; manual recovery required".to_owned(),
            ));
        }
        return Ok(BootstrapCompatibility::DbNotFound);
    }

    let conn = open_raw_readonly(path)?;
    let current_version = validate_migration_history(&conn)?
        .ok_or_else(|| Error::Database("recognized database has no baseline history".into()))?;

    match current_version.cmp(&LATEST_VERSION) {
        std::cmp::Ordering::Equal => Ok(BootstrapCompatibility::Compatible),
        std::cmp::Ordering::Less => Ok(BootstrapCompatibility::RequiresDecision {
            current_version,
            target_version: LATEST_VERSION,
        }),
        std::cmp::Ordering::Greater => Ok(BootstrapCompatibility::IncompatibleNewer {
            current_version,
            target_version: LATEST_VERSION,
        }),
    }
}

/// `schema_migrations` 표의 전체 이력을 검증한다.
/// Recognized identity, a nonempty dense history and all known names are required.
/// Missing/invalid history is corruption, never an uninitialized database.
pub fn validate_migration_history(conn: &Connection) -> Result<Option<u32>> {
    validate_identity(conn)?;
    if !table_exists(conn, "schema_migrations")? {
        return Err(Error::Database(
            "recognized database has no migration history table".into(),
        ));
    }

    let mut stmt = conn
        .prepare("SELECT version, name FROM schema_migrations ORDER BY version ASC")
        .map_err(map_err)?;
    let applied_versions: Vec<(u32, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(map_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(map_err)?;

    if applied_versions.is_empty() {
        return Err(Error::Database(
            "recognized database has empty migration history".into(),
        ));
    }

    for (idx, (v, name)) in applied_versions.iter().enumerate() {
        let expected =
            u32::try_from(idx).map_err(|_| Error::Database("migration index overflow".into()))? + 1;
        if *v != expected {
            return Err(Error::Database(format!(
                "Discontinuous schema migration history: expected version {expected} at index {idx}, found {v}"
            )));
        }
        if let Some(migration) = crate::MIGRATIONS.get(idx)
            && name != migration.name
        {
            return Err(Error::Database(format!(
                "Migration name mismatch at version {v}"
            )));
        }
    }

    Ok(applied_versions.last().map(|(version, _)| *version))
}

fn validate_identity(conn: &Connection) -> Result<()> {
    let id: i64 = conn
        .pragma_query_value(None, "application_id", |row| row.get(0))
        .map_err(map_err)?;
    if id != i64::from(APPLICATION_ID) {
        return Err(Error::ForeignDatabase);
    }
    Ok(())
}

/// `SQLite` file header: 16-byte magic, `application_id` big-endian at offset 68.
fn header_has_identity(path: &Path) -> Result<bool> {
    use std::io::Read;
    let mut header = [0u8; 100];
    let mut file = std::fs::File::open(path)?;
    let mut read = 0;
    while read < header.len() {
        match file.read(&mut header[read..])? {
            0 => return Ok(false),
            n => read += n,
        }
    }
    Ok(header.starts_with(b"SQLite format 3\0")
        && u32::from_be_bytes([header[68], header[69], header[70], header[71]]) == APPLICATION_ID)
}

const APPLICATION_ID: u32 = 0x4450_5346; // 'DPSF'

fn companion(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Read-only connection to a database with a verified dupesift header.
pub struct ReadonlyConnection {
    conn: Connection,
}

impl std::ops::Deref for ReadonlyConnection {
    type Target = Connection;
    fn deref(&self) -> &Self::Target {
        &self.conn
    }
}

/// 자동 마이그레이션 없이 순수 원시 DB를 읽기 전용으로 연다. (백업 스냅샷 생성 전용)
/// Result of [`checkpoint_on_exit`]: whether a reader blocked the checkpoint, the WAL frames,
/// the frames written back, and whether the WAL file is gone after this connection closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitCheckpoint {
    pub busy: bool,
    pub wal_frames: i64,
    pub checkpointed: i64,
    pub wal_removed: bool,
}

/// Writes the whole WAL back into the database file and truncates it, through a connection of
/// its own, after the server released its connections. When this is the last connection, closing
/// it also removes the WAL, so the database file alone is the library. Skips a missing WAL.
///
/// # Errors
///
/// Fails when the database cannot be opened or the checkpoint statement fails.
pub fn checkpoint_on_exit(path: &Path) -> Result<Option<ExitCheckpoint>> {
    let wal = companion(path, "-wal");
    if !wal.try_exists()? {
        return Ok(None);
    }
    if !header_has_identity(path)? {
        return Err(Error::ForeignDatabase);
    }
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(map_err)?;
    let _ = conn.busy_timeout(std::time::Duration::from_millis(
        BUSY_TIMEOUT_MS.unsigned_abs(),
    ));
    validate_identity(&conn)?;
    let (busy, wal_frames, checkpointed): (i64, i64, i64) = conn
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(map_err)?;
    drop(conn);
    Ok(Some(ExitCheckpoint {
        busy: busy != 0,
        wal_frames,
        checkpointed,
        wal_removed: !wal.try_exists()?,
    }))
}

pub fn open_raw_readonly(path: &Path) -> Result<ReadonlyConnection> {
    // prepare_file writes identity into the main header before enabling WAL.
    if !header_has_identity(path)? {
        return Err(Error::ForeignDatabase);
    }
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = if companion(path, "-wal").try_exists()? {
        Connection::open_with_flags(path, flags).map_err(map_err)?
    } else {
        // Immutable mode prevents SQLite from creating companions even for a WAL-mode header.
        let absolute = std::path::absolute(path)?;
        let path_text = absolute
            .to_str()
            .ok_or_else(|| Error::Database("database path is not UTF-8".into()))?;
        let path_text = if cfg!(windows) {
            let normalized = path_text.replace('\\', "/");
            if let Some(unc) = normalized.strip_prefix("//?/UNC/") {
                format!("//{unc}")
            } else {
                normalized
                    .strip_prefix("//?/")
                    .unwrap_or(&normalized)
                    .to_owned()
            }
        } else {
            path_text.to_owned()
        };
        let encoded: String = path_text
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b"/:._-".contains(&b) {
                    char::from(b).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect();
        let prefix = if encoded.starts_with("//") {
            "file://"
        } else {
            "file:"
        };
        Connection::open_with_flags(
            format!("{prefix}{encoded}?immutable=1"),
            flags | rusqlite::OpenFlags::SQLITE_OPEN_URI,
        )
        .map_err(map_err)?
    };
    let _ = conn.busy_timeout(std::time::Duration::from_millis(
        BUSY_TIMEOUT_MS.unsigned_abs(),
    ));
    validate_identity(&conn)?;
    validate_migration_history(&conn)?;
    Ok(ReadonlyConnection { conn })
}

fn record_target_os(conn: &Connection) -> Result<()> {
    let current_os = std::env::consts::OS;

    if !table_exists(conn, "system_metadata")? {
        return Ok(());
    }

    let saved_os: Option<String> = conn
        .query_row(
            "SELECT value FROM system_metadata WHERE key = 'target_os'",
            [],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|err| match err {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(other),
        })
        .map_err(map_err)?;

    match saved_os {
        None => {
            conn.execute(
                "INSERT INTO system_metadata (key, value) VALUES ('target_os', ?1)",
                [current_os],
            )
            .map_err(map_err)?;
        }
        Some(os) if os != current_os => {
            tracing::warn!(
                previous_os = %os,
                current_os,
                "DB indexed on different OS; keeping fingerprints (re-index if exact bit match needed)"
            );
            conn.execute(
                "UPDATE system_metadata SET value = ?1 WHERE key = 'target_os'",
                [current_os],
            )
            .map_err(map_err)?;
        }
        _ => {}
    }

    Ok(())
}

/// 지문 blob의 고유 키(BLAKE3 32바이트). 저장소 코드가 같은 값을 Rust에서 계산하고, 마이그레이션과
/// `fingerprints` 호환 뷰의 트리거가 SQL에서 이 함수를 부른다. 연결마다 등록해야 한다.
pub(crate) fn register_functions(conn: &Connection) -> Result<()> {
    conn.create_scalar_function(
        "dupesift_blob_hash",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let data: Option<Vec<u8>> = ctx.get(0)?;
            Ok(data.map(|bytes| blob_hash(&bytes).to_vec()))
        },
    )
    .map_err(map_err)
}

/// 지문 blob의 고유 키.
pub(crate) fn blob_hash(bytes: &[u8]) -> [u8; 32] {
    *blake3::hash(bytes).as_bytes()
}

fn apply_pragmas(conn: &Connection, in_memory: bool) -> Result<()> {
    if !in_memory {
        let mode: String = conn
            .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
            .map_err(map_err)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(Error::Database(format!(
                "failed to enable WAL mode (got `{mode}`)",
            )));
        }
    }
    apply_connection_policy(conn, in_memory, ConnectionRole::Maintenance)
}

fn apply_connection_policy(conn: &Connection, in_memory: bool, role: ConnectionRole) -> Result<()> {
    register_functions(conn)?;
    let policy = policy_for(role);
    conn.pragma_update(None, "synchronous", "NORMAL")
        .map_err(map_err)?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(map_err)?;
    conn.pragma_update(None, "busy_timeout", BUSY_TIMEOUT_MS)
        .map_err(map_err)?;
    conn.pragma_update(None, "cache_size", policy.cache_size_kib)
        .map_err(map_err)?;
    conn.pragma_update(None, "temp_store", "MEMORY")
        .map_err(map_err)?;
    let _ = conn.pragma_update(None, "threads", policy.threads);
    if !in_memory {
        conn.pragma_update(None, "mmap_size", policy.mmap_size_bytes)
            .map_err(map_err)?;
        conn.pragma_update(None, "wal_autocheckpoint", 4000)
            .map_err(map_err)?;
    }
    Ok(())
}

/// Whether the table `name` exists.
pub fn table_exists(conn: &Connection, name: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
    .map_err(map_err)
}

/// Whether `PRAGMA quick_check` reports exactly `ok`.
pub fn quick_check_ok(conn: &Connection) -> Result<bool> {
    let mut check = conn.prepare("PRAGMA quick_check").map_err(map_err)?;
    let checks: Vec<String> = check
        .query_map([], |r| r.get(0))
        .map_err(map_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(map_err)?;
    Ok(checks == ["ok"])
}

/// Runs `f` inside `SAVEPOINT <name>` on a connection that is already in a transaction. When `f`
/// fails, the savepoint is rolled back and released and `f`'s error is returned as `Ok(Err(..))`, so
/// the caller can keep the rest of its transaction. The outer `Err` is a savepoint statement error.
pub fn with_savepoint<T>(
    conn: &Connection,
    name: &str,
    f: impl FnOnce(&Connection) -> Result<T>,
) -> Result<Result<T>> {
    conn.execute_batch(&format!("SAVEPOINT {name}"))
        .map_err(map_err)?;
    match f(conn) {
        Ok(value) => {
            conn.execute_batch(&format!("RELEASE {name}"))
                .map_err(map_err)?;
            Ok(Ok(value))
        }
        Err(error) => {
            conn.execute_batch(&format!("ROLLBACK TO {name}; RELEASE {name}"))
                .map_err(map_err)?;
            Ok(Err(error))
        }
    }
}

// By value so it fits `Result::map_err(map_err)` at every call site.
#[allow(clippy::needless_pass_by_value)]
pub fn map_err(err: rusqlite::Error) -> Error {
    if let rusqlite::Error::SqliteFailure(ffi, _) = &err
        && matches!(
            ffi.code,
            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
        )
    {
        tracing::warn!(
            code = ?ffi.code,
            extended_code = ffi.extended_code,
            busy_timeout_ms = BUSY_TIMEOUT_MS,
            "SQLite busy/locked; operation failed",
        );
        return Error::Busy(BusyKind::DatabaseLocked);
    }
    Error::Database(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_file;

    #[test]
    fn exit_checkpoint_writes_the_wal_back_and_removes_it_when_last() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("exit.db");
        let db = prepare_file(&path).unwrap();
        crate::repo::SystemMetadataRepo::new(db.conn())
            .set("exit", "1")
            .unwrap();
        // Another connection is still open: the WAL is written back and truncated, but stays.
        let done = checkpoint_on_exit(&path).unwrap().unwrap();
        assert!(!done.busy && !done.wal_removed);
        assert_eq!(done.checkpointed, done.wal_frames);
        assert_eq!(
            std::fs::metadata(companion(&path, "-wal")).unwrap().len(),
            0
        );
        drop(db);
        assert_eq!(
            checkpoint_on_exit(&path).unwrap(),
            None,
            "closing the last connection removed it"
        );
        let reopened = open_raw_readonly(&path).unwrap();
        assert_eq!(
            crate::repo::SystemMetadataRepo::new(&reopened)
                .get("exit")
                .unwrap()
                .as_deref(),
            Some("1")
        );
    }

    #[test]
    fn durable_transaction_commits_with_full_sync_and_restores_normal() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open_file(&dir.path().join("durable.db")).unwrap();
        let sync = |conn: &Connection| -> i64 {
            conn.pragma_query_value(None, "synchronous", |row| row.get(0))
                .unwrap()
        };
        assert_eq!(sync(db.conn()), 1, "connections default to NORMAL");
        db.durable_transaction(|conn| {
            crate::repo::SystemMetadataRepo::new(conn).set("durable", "1")
        })
        .unwrap();
        assert_eq!(sync(db.conn()), 1, "NORMAL is restored after the commit");
        let failed =
            db.durable_transaction(|_| Err::<(), _>(Error::Database("synthetic failure".into())));
        assert!(failed.is_err());
        assert_eq!(sync(db.conn()), 1, "NORMAL is restored after a failure");
        assert_eq!(
            crate::repo::SystemMetadataRepo::new(db.conn())
                .get("durable")
                .unwrap()
                .as_deref(),
            Some("1")
        );
    }

    #[test]
    fn savepoint_rolls_back_only_the_failed_step() {
        let mut db = open_in_memory().unwrap();
        let meta = |conn: &Connection, key: &str| {
            crate::repo::SystemMetadataRepo::new(conn).get(key).unwrap()
        };
        db.transaction(|conn| {
            let ok = with_savepoint(conn, "step", |conn| {
                crate::repo::SystemMetadataRepo::new(conn).set("kept", "1")
            })?;
            assert!(ok.is_ok());
            let failed = with_savepoint(conn, "step", |conn| {
                crate::repo::SystemMetadataRepo::new(conn).set("dropped", "1")?;
                Err::<(), _>(Error::Database("synthetic failure".into()))
            })?;
            assert!(failed.is_err());
            Ok(())
        })
        .unwrap();
        assert_eq!(meta(db.conn(), "kept").as_deref(), Some("1"));
        assert_eq!(meta(db.conn(), "dropped"), None);
    }

    #[test]
    fn matching_snapshot_rejects_concurrent_input_and_accepts_own_group_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("snapshot.db");
        let mut matcher = open_file(&path).unwrap();
        let mut writer = open_file(&path).unwrap();
        matcher.begin_matching_snapshot().unwrap();
        writer
            .transaction(|conn| {
                crate::repo::FilesRepo::new(conn).insert(&crate::repo::NewFile {
                    path: dupesift_core::NormalizedPath::new("/synthetic/a.mp4"),
                    ..Default::default()
                })?;
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            matcher.transaction(|_| Ok(())),
            Err(Error::Busy(_))
        ));
        matcher.end_matching_snapshot();
        matcher.begin_matching_snapshot().unwrap();
        for _ in 0..2 {
            matcher
                .transaction(|conn| {
                    crate::repo::DuplicateGroupsRepo::new(conn)
                        .create(crate::repo::TrustLevel::Exact, 1)?;
                    Ok(())
                })
                .unwrap();
        }
        matcher.end_matching_snapshot();
    }

    fn sqlite_failure(code: i32) -> rusqlite::Error {
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None)
    }

    #[test]
    fn map_err_classifies_busy_and_locked_as_retryable_busy() {
        for code in [rusqlite::ffi::SQLITE_BUSY, rusqlite::ffi::SQLITE_LOCKED] {
            let mapped = map_err(sqlite_failure(code));
            assert!(
                matches!(mapped, Error::Busy(BusyKind::DatabaseLocked)),
                "{code:?} must map to BusyKind::DatabaseLocked, got {mapped:?}"
            );
        }
    }

    #[test]
    fn map_err_leaves_other_sqlite_failures_as_database_errors() {
        let mapped = map_err(sqlite_failure(rusqlite::ffi::SQLITE_CONSTRAINT));
        assert!(
            matches!(mapped, Error::Database(_)),
            "non-busy/locked failures must stay Error::Database, got {mapped:?}"
        );
    }

    #[test]
    fn map_err_leaves_non_sqlite_failure_variants_as_database_errors() {
        let mapped = map_err(rusqlite::Error::QueryReturnedNoRows);
        assert!(
            matches!(mapped, Error::Database(_)),
            "non-SqliteFailure variants must stay Error::Database, got {mapped:?}"
        );
    }
}
