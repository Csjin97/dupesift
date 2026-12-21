//! 적용 작업의 복구 자료를 명시적 확인과 영속 삭제 기록 아래 정리한다.

use dupesift_core::{Error, Result};
use dupesift_db::repo::SystemMetadataRepo;
use dupesift_ipc::protocol::{
    OperationArtifactCleanupEntry as CleanupEntry, OperationArtifactCleanupResult as CleanupResult,
    OperationArtifactCleanupStatus as Status, OperationArtifactKind as Kind,
    OperationArtifactPreview as Preview, OperationArtifactSummary as Summary,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

const FORMAT: u32 = 1;
const TTL_MS: u64 = 120_000;
const MAX_PREVIEWS: usize = 64;

fn reject(reason: &str) -> Error {
    Error::Database(format!("operation artifact cleanup: {reason}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileEvidence {
    exists: bool,
    size: u64,
    digest: Option<String>,
}

fn file_evidence(path: &Path) -> Result<FileEvidence> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(FileEvidence {
                exists: false,
                size: 0,
                digest: None,
            });
        }
        Err(error) => return Err(error.into()),
    };
    if !meta.is_file() || is_link(&meta) {
        return Err(reject("non-regular artifact"));
    }
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut bytes = vec![0; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut bytes)?;
        if n == 0 {
            break;
        }
        hasher.update(&bytes[..n]);
        size = size.saturating_add(n as u64);
    }
    if size != meta.len() {
        return Err(reject("artifact changed while reading"));
    }
    Ok(FileEvidence {
        exists: true,
        size,
        digest: Some(hasher.finalize().to_hex().to_string()),
    })
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_type().is_symlink() || meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn check_ancestors(path: &Path) -> Result<()> {
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        match fs::symlink_metadata(ancestor) {
            Ok(meta) if is_link(&meta) => return Err(reject("linked data path")),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn root(db: &Path) -> Result<PathBuf> {
    let parent = db
        .parent()
        .ok_or_else(|| reject("missing data directory"))?;
    check_ancestors(parent)?;
    Ok(parent.to_path_buf())
}

fn managed_path(root: &Path, relative: &str) -> Result<PathBuf> {
    let parts: Vec<_> = Path::new(relative).components().collect();
    if parts.len() != 2
        || !matches!(parts[0], Component::Normal(name) if name == "backups")
        || !matches!(parts[1], Component::Normal(_))
    {
        return Err(reject("artifact outside managed directory"));
    }
    let path = root.join(relative);
    check_ancestors(&path)?;
    Ok(path)
}

fn staging_path(root: &Path, name: &str) -> Result<PathBuf> {
    let Some(hex) = name
        .strip_prefix("staged-")
        .and_then(|name| name.strip_suffix(".bin"))
    else {
        return Err(reject("invalid staging name"));
    };
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(reject("invalid staging name"));
    }
    let path = root.join("operation-artifacts").join(name);
    check_ancestors(&path)?;
    Ok(path)
}

fn nonce() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| reject("random source unavailable"))?;
    Ok(blake3::Hash::from(bytes).to_hex().to_string())
}

// Windows에서는 디렉터리 sync가 없어 항상 Ok지만, 호출부는 Unix와 같은 오류 경로를 쓴다.
#[cfg_attr(not(unix), allow(clippy::unnecessary_wraps))]
fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn delete_verified(path: &Path, expected: &FileEvidence) -> Result<()> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        FileDispositionInfo, SetFileInformationByHandle,
    };
    let mut file = OpenOptions::new()
        .access_mode(0x8000_0000 | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || is_link(&meta) {
        return Err(reject("non-regular staged artifact"));
    }
    let mut hash = blake3::Hasher::new();
    hash.update_reader(&mut file)?;
    if meta.len() != expected.size
        || expected.digest.as_deref() != Some(hash.finalize().to_hex().as_str())
    {
        return Err(reject("staged artifact changed"));
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    let disposition_size = u32::try_from(std::mem::size_of::<FILE_DISPOSITION_INFO>())
        .map_err(|_| reject("disposition size"))?;
    // SAFETY: 잠근 동일 파일 핸들의 바이트를 검증했으며 구조체는 호출 동안 유효하다.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&disposition).cast(),
            disposition_size,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    drop(file);
    Ok(())
}

#[cfg(not(windows))]
fn delete_verified(path: &Path, expected: &FileEvidence) -> Result<()> {
    if file_evidence(path)? != *expected {
        return Err(reject("staged artifact changed"));
    }
    fs::remove_file(path)?;
    Ok(())
}

// 교체 rename에 의존하지 않는 불변 revision 발행이다. publish_new의 FUSE 대체 경로를 공유한다.
fn publish<T: Serialize>(directory: &Path, name: &str, value: &T) -> Result<()> {
    check_ancestors(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
        if fs::metadata(directory)?.permissions().mode() & 0o022 != 0 {
            return Err(reject("journal directory writable by others"));
        }
    }
    #[cfg(not(unix))]
    fs::create_dir_all(directory)?;
    let temporary = directory.join(format!(".{}.tmp", nonce()?));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(&serde_json::to_vec(value).map_err(|_| reject("journal encoding"))?)?;
        file.sync_all()?;
        drop(file);
        crate::update_sidecar::publish_new(&temporary, &directory.join(name))?;
        sync_directory(directory)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentEvidence {
    operation: Option<String>,
    library: Option<String>,
    step: Option<String>,
}
impl CurrentEvidence {
    pub fn read(db: &dupesift_db::Database) -> Result<Self> {
        let meta = SystemMetadataRepo::new(db.conn());
        Ok(Self {
            operation: meta.get("operation_id")?,
            library: meta.get("library_uuid")?,
            step: meta.get("apply_step")?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ArtifactFile {
    #[serde(default)]
    staging: Option<String>,
    relative: String,
    evidence: FileEvidence,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Bundle {
    id: String,
    operation: String,
    kind: Kind,
    files: Vec<ArtifactFile>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    format: u32,
    revision: u64,
    scope: String,
    operation: String,
    library: String,
    contract: crate::update_sidecar::TargetContract,
    result_digest: String,
    bundles: Vec<Bundle>,
}

fn scope(db: &Path) -> String {
    blake3::hash(
        dupesift_core::types::NormalizedPath::new(db)
            .compare_key()
            .as_bytes(),
    )
    .to_hex()
    .to_string()
}

#[allow(clippy::too_many_lines)]
pub fn record_completed(db: &Path, sidecar: &crate::update_sidecar::UpdateSidecar) -> Result<()> {
    if sidecar.phase != "completed" || sidecar.apply_step.as_deref() != Some("Completed") {
        return Err(reject("operation incomplete"));
    }
    let operation = sidecar
        .operation_id
        .clone()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| reject("missing operation"))?;
    let contract = sidecar
        .target_contract
        .clone()
        .filter(crate::update_sidecar::TargetContract::is_supported)
        .ok_or_else(|| reject("unverified target"))?;
    let result_digest = sidecar
        .target_result_identity
        .as_ref()
        .ok_or_else(|| reject("missing completion proof"))?
        .db_digest
        .clone();
    let root = root(db)?;
    let hash = blake3::hash(operation.as_bytes()).to_hex().to_string();
    let mut bundles = Vec::new();
    if let Some(backup) = &sidecar.backup_ref {
        check_ancestors(&backup.path)?;
        if backup
            .path
            .parent()
            .map(|path| dupesift_core::types::NormalizedPath::new(path).compare_key())
            != Some(dupesift_core::types::NormalizedPath::new(root.join("backups")).compare_key())
        {
            return Err(reject("backup outside data directory"));
        }
        let name = backup
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| reject("invalid backup name"))?;
        let mut files = Vec::new();
        for suffix in ["", "-wal", "-shm", ".pin"] {
            let relative = format!("backups/{name}{suffix}");
            files.push(ArtifactFile {
                staging: None,
                evidence: file_evidence(&managed_path(&root, &relative)?)?,
                relative,
            });
        }
        if files[0].evidence.digest.as_deref() != Some(&backup.digest)
            || files[0].evidence.size != backup.size_bytes
        {
            return Err(reject("backup proof differs"));
        }
        if fs::read(backup.path.with_extension("db.pin"))? != backup.digest.as_bytes() {
            return Err(reject("pin proof differs"));
        }
        bundles.push(Bundle {
            id: format!("{hash}:backup"),
            operation: operation.clone(),
            kind: Kind::Backup,
            files,
        });
    }
    if sidecar.choice.as_deref() == Some("rebuild") {
        let mut files = Vec::new();
        for suffix in ["", "-wal", "-shm"] {
            let relative = format!("backups/pre-rebuild-{hash}.db{suffix}");
            files.push(ArtifactFile {
                staging: None,
                evidence: file_evidence(&managed_path(&root, &relative)?)?,
                relative,
            });
        }
        if !files[0].evidence.exists {
            return Err(reject("missing original archive"));
        }
        bundles.push(Bundle {
            id: format!("{hash}:original"),
            operation: operation.clone(),
            kind: Kind::OriginalArchive,
            files,
        });
    }
    let record = Record {
        format: FORMAT,
        revision: 1,
        scope: scope(db),
        operation,
        library: sidecar.library_uuid.clone(),
        contract,
        result_digest,
        bundles,
    };
    let directory = root.join("operation-artifacts");
    let name = format!("operation-{hash}.json");
    if directory.join(&name).try_exists()? {
        let existing: Record = read_json(&directory.join(&name))?;
        if existing == record {
            return Ok(());
        }
        return Err(reject("completion record already differs"));
    }
    publish(&directory, &name, &record)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    check_ancestors(path)?;
    if fs::metadata(path)?.len() > 8 * 1024 * 1024 {
        return Err(reject("oversized record"));
    }
    serde_json::from_reader(File::open(path)?).map_err(|_| reject("invalid durable record"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DeleteFile {
    bundle: String,
    file: ArtifactFile,
    deleted: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Journal {
    format: u32,
    scope: String,
    attempt: String,
    sequence: u32,
    complete: bool,
    files: Vec<DeleteFile>,
}
fn write_journal(root: &Path, journal: &Journal) -> Result<()> {
    publish(
        &root.join("operation-artifacts"),
        &format!("cleanup-{}-{:06}.json", journal.attempt, journal.sequence),
        journal,
    )
}

#[derive(Default)]
struct History {
    intended: BTreeMap<String, FileEvidence>,
    deleted: BTreeSet<String>,
    staging: BTreeMap<String, BTreeSet<String>>,
}
// 기록 파일 이름은 이 모듈이 만든 것이라 대소문자까지 정확히 비교한다.
#[allow(clippy::case_sensitive_file_extension_comparisons)]
fn records(db: &Path) -> Result<(Vec<Record>, History)> {
    let root = root(db)?;
    let directory = root.join("operation-artifacts");
    check_ancestors(&directory)?;
    let mut records = Vec::new();
    let mut history = History::default();
    if !directory.try_exists()? {
        return Ok((records, history));
    }
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Err(reject("invalid record filename"));
        };
        if name.starts_with("operation-") && name.ends_with(".json") {
            let record: Record = read_json(&entry.path())?;
            if record.format != FORMAT
                || record.scope != scope(db)
                || record.result_digest.is_empty()
                || record.library.is_empty()
            {
                return Err(reject("unverified completion record"));
            }
            records.push(record);
        } else if name.starts_with("cleanup-") && name.ends_with(".json") {
            let journal: Journal = read_json(&entry.path())?;
            if journal.format != FORMAT || journal.scope != scope(db) {
                return Err(reject("unverified cleanup record"));
            }
            for entry in journal.files {
                managed_path(&root, &entry.file.relative)?;
                if let Some(staging) = &entry.file.staging {
                    staging_path(&root, staging)?;
                    history
                        .staging
                        .entry(entry.file.relative.clone())
                        .or_default()
                        .insert(staging.clone());
                }
                history
                    .intended
                    .insert(entry.file.relative.clone(), entry.file.evidence);
                if entry.deleted {
                    history.deleted.insert(entry.file.relative);
                }
            }
        }
    }
    Ok((records, history))
}

fn validate_bundle(root: &Path, bundle: &Bundle, history: &History) -> Result<Vec<ArtifactFile>> {
    let mut remaining = Vec::new();
    for file in &bundle.files {
        let actual = file_evidence(&managed_path(root, &file.relative)?)?;
        let mut staged = None;
        for name in history.staging.get(&file.relative).into_iter().flatten() {
            let evidence = file_evidence(&staging_path(root, name)?)?;
            if evidence.exists {
                if staged.is_some() || evidence != file.evidence || actual.exists {
                    return Err(reject("ambiguous or changed staging artifact"));
                }
                staged = Some(name.clone());
            }
        }
        if let Some(staging) = staged {
            let mut file = file.clone();
            file.staging = Some(staging);
            remaining.push(file);
            continue;
        }
        if history.deleted.contains(&file.relative) && actual.exists {
            return Err(reject("deleted artifact reappeared"));
        }
        if actual != file.evidence {
            if !actual.exists && history.intended.get(&file.relative) == Some(&file.evidence) {
                continue;
            }
            return Err(reject("artifact changed"));
        }
        if actual.exists {
            remaining.push(file.clone());
        }
    }
    Ok(remaining)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Selection {
    current: CurrentEvidence,
    sidecar: FileEvidence,
    bundles: Vec<Bundle>,
}
struct Pending {
    expires: u64,
    selection: Selection,
}
#[derive(Default)]
pub struct CleanupManager {
    pending: BTreeMap<String, Pending>,
}

impl CleanupManager {
    // 백업 파일 이름은 제품이 만든 것이라 대소문자까지 정확히 비교한다.
    // `list` stays a method so callers reach every cleanup step through the same manager lock.
    #[allow(clippy::case_sensitive_file_extension_comparisons, clippy::unused_self)]
    pub fn list(&self, db: &Path, current: &CurrentEvidence) -> Result<Vec<Summary>> {
        let root = root(db)?;
        let (records, history) = records(db)?;
        let sidecar = crate::update_sidecar::load_sidecar(db)?;
        let mut summaries = Vec::new();
        let mut known = BTreeSet::new();
        for record in records {
            for bundle in record.bundles {
                known.extend(bundle.files.iter().map(|file| file.relative.clone()));
                let validation = validate_bundle(&root, &bundle, &history);
                let remaining = validation.as_ref().map_or(0, Vec::len);
                if validation.is_ok() && remaining == 0 {
                    continue;
                }
                let blocked = if current.operation.is_none()
                    || current.library.is_none()
                    || current.step.as_deref() != Some("Completed")
                {
                    Some("unverified_current_database")
                } else if current.operation.as_deref() == Some(&bundle.operation) {
                    Some("current_reference")
                } else if match &sidecar {
                    crate::update_sidecar::SidecarLoadResult::Valid(sidecar) => {
                        sidecar.phase != "completed"
                            || sidecar.operation_id.as_deref() == Some(&bundle.operation)
                            || sidecar.backup_ref.as_ref().is_some_and(|reference| {
                                bundle
                                    .files
                                    .iter()
                                    .any(|file| root.join(&file.relative) == reference.path)
                            })
                    }
                    crate::update_sidecar::SidecarLoadResult::NotFound => false,
                    crate::update_sidecar::SidecarLoadResult::Corrupt { .. } => true,
                } {
                    Some("recovery_reference")
                } else if validation.is_err() {
                    Some("changed_or_missing_evidence")
                } else {
                    None
                };
                summaries.push(Summary {
                    artifact_id: bundle.id,
                    operation_id: Some(bundle.operation),
                    kind: bundle.kind,
                    size_bytes: validation
                        .as_ref()
                        .map_or(0, |files| files.iter().map(|file| file.evidence.size).sum()),
                    cleanup_allowed: blocked.is_none(),
                    blocked_reason: blocked.map(str::to_owned),
                });
            }
        }
        let backups = root.join("backups");
        check_ancestors(&backups)?;
        if backups.try_exists()? {
            for entry in fs::read_dir(backups)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let relative = format!("backups/{name}");
                if !known.contains(&relative)
                    && (name.ends_with(".pin") || name.starts_with("pre-rebuild-"))
                {
                    summaries.push(Summary {
                        artifact_id: format!(
                            "unverified:{}",
                            blake3::hash(name.as_bytes()).to_hex()
                        ),
                        operation_id: None,
                        kind: Kind::Unverified,
                        size_bytes: 0,
                        cleanup_allowed: false,
                        blocked_reason: Some("unverified_legacy_artifact".into()),
                    });
                }
            }
        }
        summaries.sort_by(|a, b| a.artifact_id.cmp(&b.artifact_id));
        Ok(summaries)
    }

    fn selection(&self, db: &Path, current: &CurrentEvidence, ids: &[String]) -> Result<Selection> {
        if ids.is_empty() || ids.len() > 64 {
            return Err(reject("invalid selection size"));
        }
        let ids: BTreeSet<_> = ids.iter().collect();
        let list = self.list(db, current)?;
        if ids.iter().any(|id| {
            !list
                .iter()
                .any(|item| &item.artifact_id == *id && item.cleanup_allowed)
        }) {
            return Err(reject("selection is protected or unknown"));
        }
        let (records, history) = records(db)?;
        let root = root(db)?;
        let mut bundles = Vec::new();
        for record in records {
            for mut bundle in record.bundles {
                if ids.contains(&bundle.id) {
                    bundle.files = validate_bundle(&root, &bundle, &history)?;
                    bundles.push(bundle);
                }
            }
        }
        bundles.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(Selection {
            current: current.clone(),
            sidecar: file_evidence(&crate::update_sidecar::sidecar_path_for(db))?,
            bundles,
        })
    }

    pub fn preview(
        &mut self,
        db: &Path,
        current: &CurrentEvidence,
        ids: &[String],
        now_ms: u64,
    ) -> Result<Preview> {
        self.pending.retain(|_, pending| pending.expires > now_ms);
        if self.pending.len() >= MAX_PREVIEWS {
            return Err(reject("too many previews"));
        }
        let selection = self.selection(db, current, ids)?;
        let token = nonce()?;
        let expires = now_ms.saturating_add(TTL_MS);
        let artifacts: Vec<_> = self
            .list(db, current)?
            .into_iter()
            .filter(|item| ids.contains(&item.artifact_id))
            .collect();
        let total_bytes = artifacts.iter().map(|item| item.size_bytes).sum();
        self.pending
            .insert(token.clone(), Pending { expires, selection });
        Ok(Preview {
            preview_token: token,
            expires_at_unix_ms: expires,
            total_bytes,
            artifacts,
        })
    }

    #[allow(clippy::too_many_lines)]
    pub fn execute(
        &mut self,
        db: &Path,
        current: &CurrentEvidence,
        token: &str,
        confirmed: bool,
        now_ms: u64,
    ) -> Result<CleanupResult> {
        let pending = self
            .pending
            .remove(token)
            .ok_or_else(|| reject("unknown or consumed preview"))?;
        if !confirmed || pending.expires <= now_ms {
            return Err(reject("confirmation missing or expired"));
        }
        let ids: Vec<_> = pending
            .selection
            .bundles
            .iter()
            .map(|bundle| bundle.id.clone())
            .collect();
        if self.selection(db, current, &ids)? != pending.selection {
            return Err(reject("preview changed"));
        }
        let root = root(db)?;
        let attempt = nonce()?;
        let mut files: Vec<DeleteFile> = pending
            .selection
            .bundles
            .iter()
            .flat_map(|bundle| {
                bundle.files.iter().map(|file| DeleteFile {
                    bundle: bundle.id.clone(),
                    file: file.clone(),
                    deleted: false,
                })
            })
            .collect();
        for entry in &mut files {
            if entry.file.staging.is_none() {
                entry.file.staging = Some(format!("staged-{}.bin", nonce()?));
            }
        }
        let mut journal = Journal {
            format: FORMAT,
            scope: scope(db),
            attempt: attempt.clone(),
            sequence: 0,
            complete: false,
            files,
        };
        write_journal(&root, &journal)?;
        let mut failure = None;
        for index in 0..journal.files.len() {
            let entry = &journal.files[index];
            let result = (|| {
                let path = managed_path(&root, &entry.file.relative)?;
                let staged = staging_path(
                    &root,
                    entry
                        .file
                        .staging
                        .as_deref()
                        .ok_or_else(|| reject("missing staging name"))?,
                )?;
                if !staged.try_exists()? {
                    if file_evidence(&path)? != entry.file.evidence {
                        return Err(reject("artifact changed before staging"));
                    }
                    crate::update_sidecar::publish_new(&path, &staged)?;
                }
                #[cfg(test)]
                if std::env::var_os("DUPESIFT_TEST_CLEANUP_CRASH_AFTER_STAGE").is_some() {
                    std::process::exit(77);
                }
                if file_evidence(&staged)? != entry.file.evidence {
                    return Err(reject("artifact changed after staging"));
                }
                delete_verified(&staged, &entry.file.evidence)?;
                #[cfg(test)]
                if std::env::var_os("DUPESIFT_TEST_CLEANUP_CRASH_AFTER_UNLINK").is_some() {
                    std::process::exit(77);
                }
                sync_directory(
                    staged
                        .parent()
                        .ok_or_else(|| reject("missing staging parent"))?,
                )
            })();
            if let Err(error) = result {
                tracing::warn!(%error, index, "artifact cleanup: delete failed");
                failure = Some("artifact_delete_failed".to_owned());
                break;
            }
            journal.files[index].deleted = true;
            journal.sequence += 1;
            if let Err(error) = write_journal(&root, &journal) {
                tracing::warn!(%error, "artifact cleanup: journal write failed");
                failure = Some("journal_write_failed".to_owned());
                break;
            }
        }
        if failure.is_none() {
            journal.complete = true;
            journal.sequence += 1;
            if write_journal(&root, &journal).is_err() {
                failure = Some("journal_write_failed".to_owned());
            }
        }
        let entries = ids
            .iter()
            .map(|id| {
                let files: Vec<_> = journal
                    .files
                    .iter()
                    .filter(|file| &file.bundle == id)
                    .collect();
                CleanupEntry {
                    artifact_id: id.clone(),
                    deleted_files: files.iter().filter(|file| file.deleted).count() as u64,
                    remaining_files: files.iter().filter(|file| !file.deleted).count() as u64,
                    error_code: failure.clone(),
                }
            })
            .collect();
        Ok(CleanupResult {
            attempt_id: attempt,
            status: if failure.is_some() {
                Status::Partial
            } else {
                Status::Completed
            },
            entries,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dupesift_db::repo::SystemMetadataRepo;

    fn fixture() -> (tempfile::TempDir, dupesift_db::Database, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let db = dupesift_db::open_file(&path).unwrap();
        let meta = SystemMetadataRepo::new(db.conn());
        for (key, value) in [
            ("operation_id", "old"),
            ("library_uuid", "library"),
            ("apply_step", "Completed"),
        ] {
            meta.set(key, value).unwrap();
        }
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).unwrap();
        let backup = backups.join("snapshot.db");
        std::fs::write(&backup, b"synthetic backup").unwrap();
        let evidence = file_evidence(&backup).unwrap();
        let identity = crate::update_sidecar::SourceIdentity::compute_stable(&path).unwrap();
        let sidecar = crate::update_sidecar::UpdateSidecar {
            format_version: 1,
            library_uuid: "library".into(),
            source_identity: identity.clone(),
            plan_id: Some("plan".into()),
            choice: Some("migrate".into()),
            phase: "completed".into(),
            operation_id: Some("old".into()),
            apply_step: Some("Completed".into()),
            backup_ref: Some(crate::update_sidecar::ArtifactRef {
                path: backup.clone(),
                digest: evidence.digest.clone().unwrap(),
                size_bytes: evidence.size,
            }),
            settings_ref: None,
            decisions_ref: None,
            target_contract: Some(crate::update_sidecar::TargetContract::for_migrate(
                dupesift_db::LATEST_VERSION,
            )),
            target_result_identity: Some(identity),
            failure_reason: None,
        };
        std::fs::write(
            backup.with_extension("db.pin"),
            evidence.digest.as_ref().unwrap(),
        )
        .unwrap();
        crate::update_sidecar::write_sidecar_atomic(&path, &sidecar).unwrap();
        record_completed(&path, &sidecar).unwrap();
        (dir, db, path, backup)
    }

    fn retire(db: &dupesift_db::Database, path: &Path) {
        SystemMetadataRepo::new(db.conn())
            .set("operation_id", "new")
            .unwrap();
        let crate::update_sidecar::SidecarLoadResult::Valid(mut sidecar) =
            crate::update_sidecar::load_sidecar(path).unwrap()
        else {
            panic!("sidecar")
        };
        sidecar.operation_id = Some("new".into());
        sidecar.backup_ref = None;
        crate::update_sidecar::write_sidecar_atomic(path, &sidecar).unwrap();
    }

    #[test]
    fn completed_artifacts_require_a_fresh_confirmed_preview_and_keep_current_references() {
        let (_dir, db, path, backup) = fixture();
        let mut manager = CleanupManager::default();
        let current = CurrentEvidence::read(&db).unwrap();
        let list = manager.list(&path, &current).unwrap();
        assert!(!list[0].cleanup_allowed);
        retire(&db, &path);
        let current = CurrentEvidence::read(&db).unwrap();
        let ids = vec![list[0].artifact_id.clone()];
        let preview = manager.preview(&path, &current, &ids, 1000).unwrap();
        assert!(
            manager
                .execute(&path, &current, &preview.preview_token, false, 1001)
                .is_err()
        );
        assert!(backup.exists());
        let preview = manager.preview(&path, &current, &ids, 1000).unwrap();
        let result = manager
            .execute(&path, &current, &preview.preview_token, true, 1001)
            .unwrap();
        assert_eq!(
            result.status,
            dupesift_ipc::protocol::OperationArtifactCleanupStatus::Completed
        );
        assert!(!backup.exists());
        assert!(!backup.with_extension("db.pin").exists());
        assert!(
            manager
                .execute(&path, &current, &preview.preview_token, true, 1002)
                .is_err()
        );
        assert!(path.exists());
    }

    #[test]
    fn previews_reject_expiration_another_manager_and_replacement_without_deleting_files() {
        let (_dir, db, path, backup) = fixture();
        retire(&db, &path);
        let current = CurrentEvidence::read(&db).unwrap();
        let mut manager = CleanupManager::default();
        let ids = vec![
            manager.list(&path, &current).unwrap()[0]
                .artifact_id
                .clone(),
        ];
        let preview = manager.preview(&path, &current, &ids, 1000).unwrap();
        assert!(
            CleanupManager::default()
                .execute(&path, &current, &preview.preview_token, true, 1001)
                .is_err()
        );
        assert!(
            manager
                .execute(&path, &current, &preview.preview_token, true, 121_000)
                .is_err()
        );
        let preview = manager.preview(&path, &current, &ids, 122_000).unwrap();
        fs::write(&backup, b"different backup").unwrap();
        assert!(
            manager
                .execute(&path, &current, &preview.preview_token, true, 122_001)
                .is_err()
        );
        assert_eq!(fs::read(&backup).unwrap(), b"different backup");
        assert!(backup.with_extension("db.pin").exists());
    }

    #[test]
    fn crash_after_staging_or_unlink_requires_a_new_preview_and_finishes_only_remaining_files() {
        for flag in [
            "DUPESIFT_TEST_CLEANUP_CRASH_AFTER_STAGE",
            "DUPESIFT_TEST_CLEANUP_CRASH_AFTER_UNLINK",
        ] {
            let (_dir, db, path, backup) = fixture();
            retire(&db, &path);
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "operation_artifacts::tests::cleanup_crash_child",
                    "--ignored",
                ])
                .env("DUPESIFT_TEST_CLEANUP_DB", &path)
                .env(flag, "1")
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(77));
            assert!(backup.with_extension("db.pin").exists());
            let current = CurrentEvidence::read(&db).unwrap();
            let mut manager = CleanupManager::default();
            let ids = vec![
                manager.list(&path, &current).unwrap()[0]
                    .artifact_id
                    .clone(),
            ];
            let preview = manager.preview(&path, &current, &ids, 1000).unwrap();
            assert_eq!(
                manager
                    .execute(&path, &current, &preview.preview_token, true, 1001)
                    .unwrap()
                    .status,
                Status::Completed
            );
            assert!(!backup.exists());
            assert!(!backup.with_extension("db.pin").exists());
            assert!(manager.list(&path, &current).unwrap().is_empty());
            assert!(path.exists());
        }
    }

    #[test]
    #[ignore = "부모 테스트가 전용 자식 프로세스에서 실행한다"]
    fn cleanup_crash_child() {
        let path =
            PathBuf::from(std::env::var_os("DUPESIFT_TEST_CLEANUP_DB").expect("child database"));
        let db = dupesift_db::open_file(&path).unwrap();
        let current = CurrentEvidence::read(&db).unwrap();
        let mut manager = CleanupManager::default();
        let ids = vec![
            manager.list(&path, &current).unwrap()[0]
                .artifact_id
                .clone(),
        ];
        let preview = manager.preview(&path, &current, &ids, 1000).unwrap();
        let _ = manager.execute(&path, &current, &preview.preview_token, true, 1001);
        panic!("crash point not reached");
    }
}
