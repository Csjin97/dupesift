use dupesift_core::{Error, Result};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(crate) const SIDECAR_FORMAT_VERSION: u32 = 1;

pub const PHASE_AWAITING_UPDATE_DECISION: &str = "awaiting_update_decision";
pub const PHASE_APPLYING_UPDATE: &str = "applying_update";
pub const PHASE_UPDATE_FAILED: &str = "update_failed";
pub const PHASE_RECOVERY_REQUIRED: &str = "update_decision_recovery_required";
pub const PHASE_COMPLETED: &str = "completed";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceIdentity {
    pub file_size: u64,
    pub mtime_secs: u64,
    pub mtime_nanos: u32,
    pub db_digest: String,
    pub wal_digest: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
    #[serde(default)]
    pub wal_file_id: Option<String>,
    #[serde(default)]
    pub location_digest: Option<String>,
}

impl SourceIdentity {

    #[must_use]
    pub fn differing_fields(&self, other: &Self) -> String {
        [
            ("file_size", self.file_size != other.file_size),
            (
                "mtime",
                (self.mtime_secs, self.mtime_nanos) != (other.mtime_secs, other.mtime_nanos),
            ),
            ("db_digest", self.db_digest != other.db_digest),
            ("wal_digest", self.wal_digest != other.wal_digest),
            ("file_id", self.file_id != other.file_id),
            ("wal_file_id", self.wal_file_id != other.wal_file_id),
            ("location", self.location_digest != other.location_digest),
        ]
        .into_iter()
        .filter_map(|(name, differs)| differs.then_some(name))
        .collect::<Vec<_>>()
        .join(",")
    }

    pub fn compute_stable(db_path: &Path) -> Result<Self> {
        Self::compute_stable_internal(db_path, || ())
    }

    pub(crate) fn compute_stable_internal<F: FnOnce()>(
        db_path: &Path,
        hook_during_hash: F,
    ) -> Result<Self> {
        let meta_before = std::fs::metadata(db_path).map_err(Error::Io)?;
        let size_before = meta_before.len();
        let mtime_before = meta_before.modified().map_err(Error::Io)?;
        let file_id = platform_file_id(db_path)?;
        let location = location_digest(db_path)?;

        let wal_path = wal_path_for(db_path);
        let wal_before = if wal_path.exists() {
            let meta = std::fs::metadata(&wal_path).map_err(Error::Io)?;
            Some((
                meta.len(),
                meta.modified().map_err(Error::Io)?,
                platform_file_id(&wal_path)?,
            ))
        } else {
            None
        };

        let db_digest = hash_file_blake3(db_path)?;

        hook_during_hash();

        let wal_digest = if wal_before.is_some() {
            Some(hash_file_blake3(&wal_path)?)
        } else {
            None
        };

        let meta_after = std::fs::metadata(db_path).map_err(Error::Io)?;
        let size_after = meta_after.len();
        let mtime_after = meta_after.modified().map_err(Error::Io)?;

        let wal_after = if wal_path.exists() {
            let meta = std::fs::metadata(&wal_path).map_err(Error::Io)?;
            Some((
                meta.len(),
                meta.modified().map_err(Error::Io)?,
                platform_file_id(&wal_path)?,
            ))
        } else {
            None
        };

        if size_before != size_after
            || mtime_before != mtime_after
            || wal_before != wal_after
            || file_id != platform_file_id(db_path)?
            || location != location_digest(db_path)?
        {
            return Err(Error::Busy(dupesift_core::BusyKind::SourceIdentityChanged(
                crate::redact::redact_fs_path(db_path),
            )));
        }

        let (mtime_secs, mtime_nanos) = system_time_to_unix(mtime_after);

        Ok(Self {
            file_size: size_after,
            mtime_secs,
            mtime_nanos,
            db_digest,
            wal_digest,
            file_id: Some(file_id),
            wal_file_id: wal_after.map(|(_, _, id)| id),
            location_digest: Some(location),
        })
    }
}

fn location_digest(path: &Path) -> Result<String> {
    let normalized = dupesift_core::types::NormalizedPath::new(std::fs::canonicalize(path)?);
    Ok(blake3::hash(normalized.compare_key().as_bytes())
        .to_hex()
        .to_string())
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn platform_file_id(path: &Path) -> Result<String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let file = File::open(path)?;
    // SAFETY: 출력 구조체는 정수 필드로 구성되며 핸들은 호출 동안 열려 있다.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &raw mut info) } == 0 {
        return Err(Error::Io(std::io::Error::last_os_error()));
    }
    Ok(format!(
        "{:x}-{:x}-{:x}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    ))
}

#[cfg(unix)]
fn platform_file_id(path: &Path) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    Ok(format!("{:x}-{:x}", meta.dev(), meta.ino()))
}

#[cfg(not(any(windows, unix)))]
fn platform_file_id(_path: &Path) -> Result<String> {
    Err(Error::Unsupported(
        "Stable file identity is not supported on this platform".to_owned(),
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub path: PathBuf,
    pub digest: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetContract {
    pub schema_version: u32,
    pub fingerprint_format: u32,
    pub plan_kind: String,
}

impl TargetContract {
    #[must_use]
    pub fn current_fingerprint_format() -> u32 {
        u32::from(dupesift_fingerprint::FORMAT_VERSION)
    }

    #[must_use]
    pub fn is_supported(&self) -> bool {
        self.schema_version == dupesift_db::LATEST_VERSION
            && self.fingerprint_format == Self::current_fingerprint_format()
            && (self.plan_kind == "migrate" || self.plan_kind == "rebuild")
    }

    #[must_use]
    pub fn for_migrate(schema_version: u32) -> Self {
        Self {
            schema_version,
            fingerprint_format: Self::current_fingerprint_format(),
            plan_kind: "migrate".to_owned(),
        }
    }

    #[must_use]
    pub fn for_rebuild(schema_version: u32) -> Self {
        Self {
            schema_version,
            fingerprint_format: Self::current_fingerprint_format(),
            plan_kind: "rebuild".to_owned(),
        }
    }
}

pub(crate) fn try_generate_library_uuid() -> Result<String> {
    let mut buf = [0u8; 16];
    getrandom::fill(&mut buf).map_err(|e| Error::Database(format!("RNG error: {e}")))?;
    Ok(format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]),
        u16::from_be_bytes([buf[4], buf[5]]),
        u16::from_be_bytes([buf[6] & 0x0f, buf[7]]),
        u16::from_be_bytes([(buf[8] & 0x3f) | 0x80, buf[9]]),
        u64::from_be_bytes([0, 0, buf[10], buf[11], buf[12], buf[13], buf[14], buf[15]])
    ))
}

#[must_use]
pub fn generate_library_uuid() -> String {
    try_generate_library_uuid().expect("OS RNG must be available for UUID generation")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSidecar {
    pub format_version: u32,
    pub library_uuid: String,
    pub source_identity: SourceIdentity,
    pub plan_id: Option<String>,
    pub choice: Option<String>,
    pub phase: String,
    pub operation_id: Option<String>,
    pub apply_step: Option<String>,
    pub backup_ref: Option<ArtifactRef>,
    pub settings_ref: Option<ArtifactRef>,
    pub decisions_ref: Option<ArtifactRef>,
    pub target_contract: Option<TargetContract>,
    pub target_result_identity: Option<SourceIdentity>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<String>,
}

impl UpdateSidecar {

    #[must_use]
    pub fn stopped_before_database_change(&self) -> bool {
        matches!(
            self.phase.as_str(),
            PHASE_APPLYING_UPDATE | PHASE_UPDATE_FAILED
        ) && matches!(
            self.apply_step.as_deref(),
            Some("Decided" | "BackupFailed" | "BackupWritten")
        )
    }

    #[must_use]
    pub fn new_plan(
        library_uuid: String,
        source_identity: SourceIdentity,
        plan_id: String,
        target_contract: TargetContract,
    ) -> Self {
        Self {
            format_version: SIDECAR_FORMAT_VERSION,
            library_uuid,
            source_identity,
            plan_id: Some(plan_id),
            choice: None,
            phase: "awaiting_update_decision".to_owned(),
            operation_id: None,
            apply_step: None,
            backup_ref: None,
            settings_ref: None,
            decisions_ref: None,
            target_contract: Some(target_contract),
            target_result_identity: None,
            failure_reason: None,
        }
    }
}

#[derive(Debug)]
pub enum SidecarLoadResult {
    NotFound,
    Valid(Box<UpdateSidecar>),
    Corrupt { raw_path: PathBuf, reason: String },
}

#[must_use]
pub fn sidecar_path_for(db_path: &Path) -> PathBuf {
    let mut s = db_path.as_os_str().to_os_string();
    s.push(".update-state.json");
    PathBuf::from(s)
}

#[must_use]
pub(crate) fn wal_path_for(db_path: &Path) -> PathBuf {
    let mut s = db_path.as_os_str().to_os_string();
    s.push("-wal");
    PathBuf::from(s)
}

pub fn load_sidecar(db_path: &Path) -> Result<SidecarLoadResult> {
    let path = sidecar_path_for(db_path);
    if !path.exists() {
        return Ok(SidecarLoadResult::NotFound);
    }

    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            return Ok(SidecarLoadResult::Corrupt {
                raw_path: path,
                reason: format!("I/O read error: {e}"),
            });
        }
    };

    let sidecar: UpdateSidecar = match serde_json::from_slice(&bytes) {
        Ok(s) => s,
        Err(e) => {
            return Ok(SidecarLoadResult::Corrupt {
                raw_path: path,
                reason: format!("JSON parse error: {e}"),
            });
        }
    };

    if sidecar.format_version != SIDECAR_FORMAT_VERSION {
        return Ok(SidecarLoadResult::Corrupt {
            raw_path: path,
            reason: format!(
                "Unsupported format_version: expected {}, got {}",
                SIDECAR_FORMAT_VERSION, sidecar.format_version
            ),
        });
    }

    if sidecar.library_uuid.is_empty() {
        return Ok(SidecarLoadResult::Corrupt {
            raw_path: path,
            reason: "Missing or empty library_uuid".to_owned(),
        });
    }

    Ok(SidecarLoadResult::Valid(Box::new(sidecar)))
}

pub fn write_sidecar_atomic(db_path: &Path, sidecar: &UpdateSidecar) -> Result<()> {
    let target_path = sidecar_path_for(db_path);
    let parent = target_path.parent().ok_or_else(|| {
        Error::Database(format!(
            "Invalid path: {}",
            crate::redact::redact_fs_path(&target_path)
        ))
    })?;

    let nonce: u64 = {
        let mut buf = [0u8; 8];
        getrandom::fill(&mut buf).map_err(|e| Error::Database(format!("RNG error: {e}")))?;
        u64::from_le_bytes(buf)
    };
    let tmp_path = parent.join(format!(
        "{}.tmp.{}.{:x}",
        target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("sidecar"),
        std::process::id(),
        nonce
    ));

    let json_bytes =
        serde_json::to_vec_pretty(sidecar).map_err(|e| Error::Serialization(e.to_string()))?;

    {
        let mut file = File::create(&tmp_path).map_err(Error::Io)?;
        file.write_all(&json_bytes).map_err(Error::Io)?;
        file.sync_all().map_err(Error::Io)?;
    }

    if let Err(e) = durable_rename(&tmp_path, &target_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(Error::Io(e));
    }

    Ok(())
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn publish_new(source: &Path, target: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let target: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: 경로는 호출 동안 유효한 NUL 종료 버퍼다. REPLACE_EXISTING을 사용하지 않는다.
    if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub(crate) fn publish_new(source: &Path, target: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let source_c = std::ffi::CString::new(source.as_os_str().as_bytes())?;
    let target_c = std::ffi::CString::new(target.as_os_str().as_bytes())?;
    // SAFETY: 두 경로는 유효한 C 문자열이고 renameat2는 버퍼를 보관하지 않는다.
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            source_c.as_ptr(),
            libc::AT_FDCWD,
            target_c.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        let error = std::io::Error::last_os_error();

        if !rename_flag_unsupported(&error) {
            return Err(error);
        }
        publish_by_link(source, target)?;
    }
    for path in [source, target] {
        File::open(path.parent().unwrap_or_else(|| Path::new(".")))?.sync_all()?;
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn publish_new(_source: &Path, _target: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "Atomic no-replace publication is unsupported",
    ))
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn durable_rename(source: &Path, target: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let target: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: 두 경로는 종료 NUL을 가진 UTF-16 버퍼이며 호출 동안 유효하다.
    if unsafe {
        MoveFileExW(
            source.as_ptr(),
            target.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn rename_flag_unsupported(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::InvalidInput | std::io::ErrorKind::Unsupported
    )
}

#[cfg(any(target_os = "linux", test))]
fn publish_by_link(source: &Path, target: &Path) -> std::io::Result<()> {
    std::fs::hard_link(source, target)?;
    std::fs::remove_file(source)
}

#[cfg(not(windows))]
pub(crate) fn durable_rename(source: &Path, target: &Path) -> std::io::Result<()> {
    std::fs::rename(source, target)?;
    for path in [source, target] {
        File::open(path.parent().unwrap_or_else(|| Path::new(".")))?.sync_all()?;
    }
    Ok(())
}

pub(crate) fn hash_file_blake3_with_size(path: &Path) -> Result<(String, u64)> {
    let mut file = File::open(path).map_err(Error::Io)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0u8; 16 * 1024];
    let mut size_bytes = 0u64;

    loop {
        let read = file.read(&mut buffer).map_err(Error::Io)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size_bytes += read as u64;
    }

    Ok((hasher.finalize().to_hex().to_string(), size_bytes))
}

fn hash_file_blake3(path: &Path) -> Result<String> {
    hash_file_blake3_with_size(path).map(|(digest, _)| digest)
}

fn system_time_to_unix(time: SystemTime) -> (u64, u32) {
    match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(dur) => (dur.as_secs(), dur.subsec_nanos()),
        Err(_) => (0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_fallback_publishes_without_replacing_existing_target() {
        assert!(rename_flag_unsupported(&std::io::Error::from(
            std::io::ErrorKind::InvalidInput
        )));
        assert!(!rename_flag_unsupported(&std::io::Error::from(
            std::io::ErrorKind::AlreadyExists
        )));
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("snapshot.partial");
        let target = dir.path().join("index.db");
        std::fs::write(&source, b"snapshot").unwrap();
        publish_by_link(&source, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"snapshot");
        assert!(!source.exists());

        std::fs::write(&source, b"newer").unwrap();
        assert!(publish_by_link(&source, &target).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"snapshot");
        assert_eq!(std::fs::read(&source).unwrap(), b"newer");
    }

    #[test]
    fn publication_never_replaces_an_existing_external_database() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("generated.db");
        let target = dir.path().join("external.db");
        std::fs::write(&source, b"new library").unwrap();
        std::fs::write(&target, b"external library").unwrap();
        assert!(publish_new(&source, &target).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"external library");
        assert_eq!(std::fs::read(&source).unwrap(), b"new library");
    }

    #[test]
    fn source_identity_detects_replacement_with_identical_bytes_and_mtime() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("source.db");
        let replacement = temp.path().join("replacement.db");
        std::fs::write(&path, b"same synthetic bytes").unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::write(&replacement, b"same synthetic bytes").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        let result = SourceIdentity::compute_stable_internal(&path, || {
            std::fs::rename(&replacement, &path).unwrap();
        });
        assert!(
            result.is_err(),
            "내용·크기·mtime이 같아도 파일 교체를 검출해야 한다"
        );
    }

    #[test]
    fn sidecar_atomic_write_and_load_roundtrip() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("dupesift.db");
        std::fs::write(&db_path, b"dummy sqlite db content").expect("write db");

        let identity = SourceIdentity::compute_stable(&db_path).expect("compute stable identity");
        assert_eq!(identity.file_size, 23);
        assert!(identity.wal_digest.is_none());

        let contract = TargetContract {
            schema_version: 42,
            fingerprint_format: 4,
            plan_kind: "migrate".to_owned(),
        };

        let sidecar = UpdateSidecar::new_plan(
            "uuid-1234-abcd".to_owned(),
            identity.clone(),
            "plan-v41-v42".to_owned(),
            contract,
        );

        write_sidecar_atomic(&db_path, &sidecar).expect("atomic write");

        let loaded = load_sidecar(&db_path).expect("load sidecar");
        match loaded {
            SidecarLoadResult::Valid(loaded_sidecar) => {
                assert_eq!(loaded_sidecar.library_uuid, "uuid-1234-abcd");
                assert_eq!(loaded_sidecar.plan_id.as_deref(), Some("plan-v41-v42"));
                assert_eq!(loaded_sidecar.source_identity, identity);
            }
            other => panic!("expected Valid sidecar, got {other:?}"),
        }
    }

    #[test]
    fn corrupt_sidecar_is_preserved_and_reported() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("dupesift.db");
        let sidecar_path = sidecar_path_for(&db_path);

        std::fs::write(&sidecar_path, b"{ broken json").expect("write corrupt");

        let loaded = load_sidecar(&db_path).expect("load sidecar");
        match loaded {
            SidecarLoadResult::Corrupt { raw_path, reason } => {
                assert_eq!(raw_path, sidecar_path);
                assert!(reason.contains("JSON parse error"));
            }
            other => panic!("expected Corrupt sidecar, got {other:?}"),
        }

        assert!(
            sidecar_path.exists(),
            "corrupt sidecar file must be preserved"
        );
    }

    #[test]
    fn wal_presence_and_mutation_during_identity_computation() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db_path = temp.path().join("dupesift.db");
        let wal_path = temp.path().join("dupesift.db-wal");
        std::fs::write(&db_path, b"sqlite db content").expect("write db");
        std::fs::write(&wal_path, b"wal frame initial").expect("write wal");

        let identity = SourceIdentity::compute_stable(&db_path).expect("compute stable with wal");
        assert!(identity.wal_digest.is_some());

        let wal_clone = wal_path.clone();
        let res_busy = SourceIdentity::compute_stable_internal(&db_path, move || {
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&wal_clone)
                .expect("open wal");
            f.write_all(b"new frame appended during computation")
                .expect("write wal");
        });

        match res_busy {
            Err(Error::Busy(msg)) => {
                let msg = msg.to_string();

                let raw_str = db_path.to_string_lossy();
                assert!(
                    !msg.contains(&*raw_str),
                    "error message must not contain raw database path: {msg}"
                );
                assert!(
                    msg.contains("changed during identity computation"),
                    "expected identity change message: {msg}"
                );
            }
            other => panic!("expected Error::Busy, got {other:?}"),
        }
    }
}
