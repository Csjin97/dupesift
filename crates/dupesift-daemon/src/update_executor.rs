use dupesift_core::{Error, Result};
use dupesift_db::LATEST_VERSION;
use dupesift_db::repo::{DaemonSettingsRepo, ReviewDecisionsRepo, SystemMetadataRepo};
use std::path::Path;

use crate::backup::snapshot_and_preserve;
use crate::update_sidecar::{
    PHASE_COMPLETED, PHASE_UPDATE_FAILED, SidecarLoadResult, SourceIdentity, TargetContract,
    load_sidecar, write_sidecar_atomic,
};

/// 업데이트 실행 옵션
#[derive(Debug, Clone)]
pub struct UpdateExecutionOptions {
    pub choice: String, // "migrate" | "rebuild"
    pub plan_id: String,
    pub operation_id: String,
}

/// 업데이트 오류 원문에서 데이터 폴더 경로를 가린다. 실행기가 만드는 경로(백업·임시 DB·sidecar)는
/// 모두 DB 폴더 아래이므로 그 접두어만 가리면 원인(예: 디스크 부족)은 남고 사용자 경로는 남지 않는다.
#[must_use]
pub fn public_reason(err: &Error, db_path: &Path) -> String {
    let text = err.to_string();
    match db_path.parent().map(|dir| dir.to_string_lossy()) {
        Some(dir) if !dir.is_empty() => text.replace(dir.as_ref(), "<data>"),
        _ => text,
    }
}

/// DB 변경 전 중단 또는 검증된 완료 발행 중단만 재시도한다. 나머지 부분 적용은 보존한다.
pub fn verify_retry(db_path: &Path) -> Result<crate::update_sidecar::UpdateSidecar> {
    // 거부 이유를 조건마다 구분해 복구 화면·로그에서 어느 검사에 걸렸는지 알 수 있게 한다.
    let reject_because = |why: &str| {
        Error::Database(format!(
            "Update cannot be safely retried ({why}); manual recovery required"
        ))
    };
    let reject = || reject_because("evidence mismatch");
    let SidecarLoadResult::Valid(sidecar) = load_sidecar(db_path)? else {
        return Err(reject_because("sidecar unreadable"));
    };
    if let Some(why) = retry_precondition_failure(&sidecar) {
        return Err(reject_because(why));
    }
    let finalizing = sidecar.apply_step.as_deref() == Some("Finalizing");
    let expected = if finalizing {
        sidecar
            .target_result_identity
            .as_ref()
            .ok_or_else(|| reject_because("missing result identity"))?
    } else {
        &sidecar.source_identity
    };
    let current = SourceIdentity::compute_stable(db_path)?;
    if current != *expected {
        return Err(reject_because(&format!(
            "database identity changed: {}",
            expected.differing_fields(&current)
        )));
    }

    if (finalizing || sidecar.apply_step.as_deref() == Some("BackupWritten"))
        && sidecar.backup_ref.is_none()
    {
        return Err(reject_because("missing backup reference"));
    }
    if let Some(artifact) = &sidecar.backup_ref {
        let VerifiedBackup {
            path: artifact_path,
            identity,
            settings,
            staging_decisions,
        } = verify_backup(db_path, artifact, reject)?;
        if finalizing {
            verify_result_payload(
                db_path,
                &sidecar,
                &crate::backup::PreservationResult {
                    backup_ref: artifact.clone(),
                    settings,
                    staging_decisions,
                },
            )?;
        }
        if SourceIdentity::compute_stable(&artifact_path)? != identity {
            return Err(reject());
        }
    }
    if SourceIdentity::compute_stable(db_path)? != *expected {
        return Err(reject());
    }
    Ok(*sidecar)
}

/// 원본을 읽기 전에 sidecar 기록만으로 판단할 수 있는 재시도 거부 이유.
/// Steps that change the live database or move it, and so cannot simply be retried.
const INTERRUPTED_APPLY_STEPS: [&str; 3] = ["Migrating", "Rebuilding", "Publishing"];

/// Whether the record shows an apply killed inside a step [`rewind_interrupted_apply`] handles.
#[must_use]
pub fn interrupted_apply(sidecar: &crate::update_sidecar::UpdateSidecar) -> bool {
    matches!(
        sidecar.phase.as_str(),
        crate::update_sidecar::PHASE_APPLYING_UPDATE | PHASE_UPDATE_FAILED
    ) && sidecar
        .apply_step
        .as_deref()
        .is_some_and(|step| INTERRUPTED_APPLY_STEPS.contains(&step))
}

/// Puts the database back to its pre-update content after an apply was killed inside Migrating,
/// Rebuilding or Publishing, and rewinds the record to `BackupWritten`, the last step before the
/// first database change. Startup then treats it like any update stopped before a change and asks
/// again. Nothing is deleted: a partly migrated or a published but unfinished database moves into
/// `backups/`. Every step can be repeated after another kill.
///
/// # Errors
///
/// Fails without touching the database when the record names no verifiable backup or the original
/// database cannot be identified; the caller keeps the manual recovery state.
pub fn rewind_interrupted_apply(db_path: &Path) -> Result<crate::update_sidecar::UpdateSidecar> {
    let reject = |why: &str| {
        Error::Database(format!(
            "Interrupted update cannot be rewound ({why}); manual recovery required"
        ))
    };
    let SidecarLoadResult::Valid(sidecar) = load_sidecar(db_path)? else {
        return Err(reject("sidecar unreadable"));
    };
    let mut sidecar = *sidecar;
    if !interrupted_apply(&sidecar) {
        return Err(reject("not an interrupted apply"));
    }
    let step = sidecar.apply_step.clone().unwrap_or_default();
    let artifact = sidecar
        .backup_ref
        .clone()
        .ok_or_else(|| reject("missing backup reference"))?;
    let backup = verify_backup(db_path, &artifact, || reject("backup evidence mismatch"))?;
    let backups = backup
        .path
        .parent()
        .ok_or_else(|| reject("backup folder"))?
        .to_path_buf();
    let tag = blake3::hash(
        sidecar
            .operation_id
            .as_deref()
            .unwrap_or_default()
            .as_bytes(),
    )
    .to_hex();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    if step == "Migrating" {
        // The live file was migrated in place. Set it aside and publish a copy of the snapshot; a
        // file already byte-identical to the snapshot is the copy from an earlier rewind.
        let current = if db_path.try_exists()? {
            Some(SourceIdentity::compute_stable(db_path)?)
        } else {
            None
        };
        let restored = current
            .as_ref()
            .is_some_and(|id| id.db_digest == backup.identity.db_digest && id.wal_digest.is_none());
        if !restored {
            // Named by the partial file's own digest: a rewind killed while setting it aside
            // finishes the same move (the main file moves last, so it is still here).
            let name = current
                .as_ref()
                .map_or_else(|| now.to_string(), |id| id.db_digest[..16].to_owned());
            let partial = backups.join(format!("pre-restore-{tag}-{name}.db"));
            move_database_files(db_path, &partial, current.is_some())?;
            let copy = appended_path(db_path, ".restore-tmp");
            if copy.try_exists()? {
                std::fs::remove_file(&copy)?;
            }
            std::fs::copy(&backup.path, &copy)?;
            std::fs::OpenOptions::new()
                .write(true)
                .open(&copy)?
                .sync_all()?;
            crate::update_sidecar::publish_new(&copy, db_path)?;
        }
        sidecar.source_identity = SourceIdentity::compute_stable(db_path)?;
    } else {
        // Rebuild works in a temporary folder until Publishing moves the original into
        // `pre-rebuild-<op>.db`. Put the original back if it was moved, after setting aside a
        // published replacement, then require the very file the update started from.
        let original = backups.join(format!("pre-rebuild-{tag}.db"));
        // Publishing moves the original's main file first, so while it is in `backups/` the
        // restore below is unfinished, however many times a rewind was killed.
        if original.try_exists()? {
            // The original moves completely before the new file is published, so a main file at
            // the live path here is the new database with its own side files. It is set aside
            // under its own digest with the main file last, so a killed set-aside resumes into
            // the same name and the live slot then holds only the original's side files.
            if db_path.try_exists()? {
                let digest = SourceIdentity::compute_stable(db_path)?.db_digest;
                let unfinished =
                    backups.join(format!("abandoned-rebuild-{tag}-{}.db", &digest[..16]));
                move_database_files(db_path, &unfinished, true)?;
            }
            // Side files before the main file, for the same reason.
            for suffix in ["-wal", "-shm", ""] {
                let moved = appended_path(&original, suffix);
                let live = appended_path(db_path, suffix);
                if moved.try_exists()? && !live.try_exists()? {
                    crate::update_sidecar::publish_new(&moved, &live)?;
                }
            }
        }
        if !db_path.try_exists()? {
            return Err(reject("original database missing"));
        }
        let current = SourceIdentity::compute_stable(db_path)?;
        if current != sidecar.source_identity {
            return Err(reject(&format!(
                "original database changed: {}",
                sidecar.source_identity.differing_fields(&current)
            )));
        }
        if let Some(operation) = sidecar.operation_id.as_deref() {
            remove_rebuild_folder(db_path, operation);
        }
    }

    sidecar.apply_step = Some("BackupWritten".to_owned());
    sidecar.target_result_identity = None;
    sidecar.failure_reason = Some(format!(
        "update interrupted during {step}; database returned to its pre-update state"
    ));
    write_sidecar_atomic(db_path, &sidecar)?;
    Ok(sidecar)
}

/// Moves the database file (when `main` is set) and its side files to `target` and its suffixes.
/// The main file moves last, so a main file still in place means the move is unfinished.
fn move_database_files(db_path: &Path, target: &Path, main: bool) -> Result<()> {
    for suffix in ["-wal", "-shm", ""] {
        if suffix.is_empty() && !main {
            continue;
        }
        let source = appended_path(db_path, suffix);
        if source.try_exists()? {
            crate::update_sidecar::publish_new(&source, &appended_path(target, suffix))?;
        }
    }
    Ok(())
}

/// The temporary folder one rebuild of one database works in. The name comes from the database
/// file name and the operation the sidecar records, so recovery can find the folder this
/// operation made and never mistakes another library's rebuild or a user's folder for it.
fn rebuild_folder(db_path: &Path, operation_id: &str) -> std::path::PathBuf {
    let mut hasher = blake3::Hasher::new();
    hasher.update(
        db_path
            .file_name()
            .map(std::ffi::OsStr::as_encoded_bytes)
            .unwrap_or_default(),
    );
    hasher.update(b"\0");
    hasher.update(operation_id.as_bytes());
    let tag = hasher.finalize().to_hex();
    db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("dupesift-rebuild-{}", &tag[..32]))
}

/// Files a rebuild writes into its folder: the new database and its side files.
const REBUILD_FOLDER_FILES: [&str; 4] = [
    "library.db",
    "library.db-wal",
    "library.db-shm",
    "library.db-journal",
];

/// Removes the folder a killed rebuild of `operation_id` left beside the database. Only a real
/// folder (not a link) holding nothing but the rebuild's own files is removed; anything else is
/// logged and left for the user.
fn remove_rebuild_folder(db_path: &Path, operation_id: &str) {
    let folder = rebuild_folder(db_path, operation_id);
    let Ok(meta) = std::fs::symlink_metadata(&folder) else {
        return;
    };
    let owned = meta.is_dir()
        && std::fs::read_dir(&folder).is_ok_and(|entries| {
            entries.into_iter().all(|entry| {
                entry.is_ok_and(|entry| {
                    entry.file_type().is_ok_and(|t| t.is_file())
                        && entry
                            .file_name()
                            .to_str()
                            .is_some_and(|name| REBUILD_FOLDER_FILES.contains(&name))
                })
            })
        });
    if !owned {
        tracing::warn!("interrupted rebuild folder holds unexpected entries; left in place");
        return;
    }
    if let Err(err) = std::fs::remove_dir_all(&folder) {
        tracing::warn!(error = %err, "could not remove an interrupted rebuild folder");
    }
}

struct VerifiedBackup {
    path: std::path::PathBuf,
    identity: SourceIdentity,
    settings: Option<dupesift_ipc::DaemonSettings>,
    staging_decisions: Vec<dupesift_db::repo::StagingReviewDecision>,
}

/// The pre-update snapshot the sidecar names: inside `<db dir>/backups`, byte-identical to the
/// recorded digest, a readable snapshot with strictly readable settings and decisions.
fn verify_backup(
    db_path: &Path,
    artifact: &crate::update_sidecar::ArtifactRef,
    reject: impl Fn() -> Error,
) -> Result<VerifiedBackup> {
    let expected_dir = crate::backup::dir_for(db_path).canonicalize()?;
    let path = artifact.path.canonicalize()?;
    if path.parent() != Some(expected_dir.as_path()) {
        return Err(reject());
    }
    let identity = SourceIdentity::compute_stable(&path)?;
    if identity.file_size != artifact.size_bytes
        || identity.db_digest != artifact.digest
        || identity.wal_digest.is_some()
    {
        return Err(reject());
    }
    crate::backup::validate_raw_snapshot(&path)?;
    let conn = dupesift_db::open_raw_readonly(&path).map_err(|err| match err {
        Error::Busy(_) => err,
        _ => reject(),
    })?;
    let settings = crate::backup::extract_settings_strict(&conn)?;
    let staging_decisions = crate::backup::extract_review_decisions_strict(&conn)?;
    drop(conn);
    Ok(VerifiedBackup {
        path,
        identity,
        settings,
        staging_decisions,
    })
}

fn retry_precondition_failure(
    sidecar: &crate::update_sidecar::UpdateSidecar,
) -> Option<&'static str> {
    if !matches!(
        sidecar.phase.as_str(),
        crate::update_sidecar::PHASE_APPLYING_UPDATE | PHASE_UPDATE_FAILED
    ) {
        Some("phase")
    } else if !matches!(sidecar.choice.as_deref(), Some("migrate" | "rebuild"))
        || sidecar.plan_id.as_ref().is_none_or(String::is_empty)
        || sidecar.operation_id.as_ref().is_none_or(String::is_empty)
    {
        Some("operation not accepted")
    } else if !sidecar
        .target_contract
        .as_ref()
        .is_some_and(|c| c.is_supported() && c.schema_version == LATEST_VERSION)
    {
        Some("target contract differs from this version")
    } else if !matches!(
        sidecar.apply_step.as_deref(),
        Some("Decided" | "BackupFailed" | "BackupWritten" | "Finalizing")
    ) {
        Some("database may be partially applied")
    } else if sidecar.settings_ref.is_some() || sidecar.decisions_ref.is_some() {
        Some("unexpected preservation refs")
    } else {
        None
    }
}

fn verify_result_payload(
    db_path: &Path,
    sidecar: &crate::update_sidecar::UpdateSidecar,
    preservation: &crate::backup::PreservationResult,
) -> Result<()> {
    let reject = || {
        Error::Database("Completed update evidence does not match; recovery required".to_owned())
    };
    if sidecar.target_contract.as_ref().is_none_or(|c| {
        !c.is_supported() || Some(c.plan_kind.as_str()) != sidecar.choice.as_deref()
    }) || dupesift_db::inspect_compatibility(db_path)?
        != dupesift_db::BootstrapCompatibility::Compatible
    {
        return Err(reject());
    }
    crate::backup::validate_raw_snapshot(db_path)?;
    let conn = dupesift_db::open_raw_readonly(db_path).map_err(|err| match err {
        Error::Busy(_) => err,
        _ => reject(),
    })?;
    let meta = SystemMetadataRepo::new(&conn);
    if crate::fingerprint_profile::requires_rebuild(&conn)?
        || crate::path_profile::requires_rebuild(&conn)?
        || meta
            .get(crate::fingerprint_profile::PROFILE_KEY)?
            .as_deref()
            != Some(
                TargetContract::current_fingerprint_format()
                    .to_string()
                    .as_str(),
            )
        || meta.get(crate::path_profile::PROFILE_KEY)?.as_deref()
            != Some(crate::path_profile::FORMAT_VERSION.to_string().as_str())
    {
        return Err(reject());
    }
    if meta.get("operation_id")? != sidecar.operation_id
        || meta.get("library_uuid")?.as_deref() != Some(sidecar.library_uuid.as_str())
        || meta.get("plan_kind")? != sidecar.choice
        || meta.get("schema_version")?.as_deref() != Some(LATEST_VERSION.to_string().as_str())
        || meta.get("apply_step")?.as_deref() != Some("Completed")
    {
        return Err(reject());
    }
    if crate::backup::extract_settings_strict(&conn)?.as_ref() != preservation.settings.as_ref() {
        return Err(reject());
    }
    if !ReviewDecisionsRepo::new(&conn)
        .contains_preserved_staging(&preservation.staging_decisions)?
    {
        return Err(reject());
    }
    if sidecar.choice.as_deref() == Some("rebuild") {
        let snapshot = dupesift_db::open_raw_readonly(&preservation.backup_ref.path)?;
        if !crate::rebuild_history::DeleteHistory::read(&snapshot)?.verify(&conn)? {
            return Err(reject());
        }
    }
    Ok(())
}

/// 이식 검증 뒤 결과를 묶어 기록한다. 이 기록 전의 중단은 자동 복구를 추측하지 않는다.
fn publish_completion(
    db_path: &Path,
    sidecar: &mut crate::update_sidecar::UpdateSidecar,
    preservation: &crate::backup::PreservationResult,
) -> Result<()> {
    verify_result_payload(db_path, sidecar, preservation)?;
    sidecar.target_result_identity = Some(SourceIdentity::compute_stable(db_path)?);
    sidecar.apply_step = Some("Finalizing".to_owned());
    write_sidecar_atomic(db_path, sidecar)?;
    // 테스트 바이너리에서만 기록 직후 프로세스를 종료한다. 제품 바이너리에는 포함하지 않는다.
    #[cfg(test)]
    if std::env::var("DUPESIFT_TEST_EXIT_AFTER_FINALIZING").as_deref() == Ok("1") {
        std::process::exit(77);
    }
    finish_completion(db_path)
}

fn finish_completion(db_path: &Path) -> Result<()> {
    let mut sidecar = verify_retry(db_path)?;
    PHASE_COMPLETED.clone_into(&mut sidecar.phase);
    sidecar.apply_step = Some("Completed".to_owned());
    write_sidecar_atomic(db_path, &sidecar)?;
    // 정리 기록 실패는 완료된 적용을 실패로 되돌리지 않는다. 기록 없는 자료는 목록에서 정리 불가로 남는다.
    if let Err(e) = crate::operation_artifacts::record_completed(db_path, &sidecar) {
        tracing::warn!(error = %e, "operation artifact record failed; artifacts stay protected");
    }
    Ok(())
}

/// 백그라운드에서 Migrate 또는 Rebuild 실행
#[allow(clippy::too_many_lines)] // Keep approval and source-identity checks in execution order.
pub fn execute_update(db_path: &Path, options: &UpdateExecutionOptions) -> Result<()> {
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| Error::Database(format!("SystemTime error: {e}")))?
            .as_secs(),
    )
    .unwrap_or(0);

    // 1. 사이드카 상태 로드
    let sidecar_res = load_sidecar(db_path)?;
    let mut sidecar = match sidecar_res {
        SidecarLoadResult::Valid(s) => *s,
        _ => {
            return Err(Error::Database(
                "Invalid sidecar state before update execution".to_owned(),
            ));
        }
    };

    if sidecar.phase != crate::update_sidecar::PHASE_APPLYING_UPDATE
        || sidecar.plan_id.as_deref() != Some(options.plan_id.as_str())
        || sidecar.choice.as_deref() != Some(options.choice.as_str())
        || sidecar.operation_id.as_deref() != Some(options.operation_id.as_str())
        || options.operation_id.is_empty()
        || !matches!(
            sidecar.apply_step.as_deref(),
            Some("Decided" | "BackupFailed" | "BackupWritten" | "Finalizing")
        )
    {
        return Err(Error::Database(
            "Update operation was not durably accepted".to_owned(),
        ));
    }

    if sidecar
        .target_contract
        .as_ref()
        .is_none_or(|contract| !contract.is_supported() || contract.plan_kind != options.choice)
    {
        return Err(Error::Unsupported(
            "Accepted update contract differs from this build or choice".into(),
        ));
    }

    // 명시적 재시도의 완료 발행 단계는 DB 적용·백업을 반복하지 않는다.
    if sidecar.apply_step.as_deref() == Some("Finalizing") {
        return finish_completion(db_path);
    }
    if options.choice == "migrate" {
        let conn = dupesift_db::open_raw_readonly(db_path)?;
        if options
            .plan_id
            .starts_with(crate::fingerprint_profile::PLAN_PREFIX)
            || crate::path_profile::is_rebuild_plan(&options.plan_id)
            || crate::fingerprint_profile::requires_rebuild(&conn)?
            || crate::path_profile::requires_rebuild(&conn)?
        {
            return Err(Error::Unsupported(
                "Library profile changes require an explicitly approved rebuild".into(),
            ));
        }
    }

    // 2. 첫 DB 쓰기 직전 원본 불변식 확인
    let current_source_id = SourceIdentity::compute_stable(db_path)?;
    if current_source_id != sidecar.source_identity {
        return Err(Error::Database(format!(
            "Source database modified externally before update start ({}); aborting",
            sidecar.source_identity.differing_fields(&current_source_id)
        )));
    }

    // 3. 쓰기 전 보존 (스냅샷 + 설정 + 판단 추출)
    let backup_dir = crate::backup::dir_for(db_path);
    let preservation_res = snapshot_and_preserve(db_path, &backup_dir, now);

    let preservation = match preservation_res {
        Ok(res) => {
            let superseded = sidecar.backup_ref.clone();
            crate::backup::pin_operation_backup(&res.backup_ref)?;
            sidecar.apply_step = Some("BackupWritten".to_owned());
            sidecar.backup_ref = Some(res.backup_ref.clone());
            write_sidecar_atomic(db_path, &sidecar)?;
            // A retry from BackupWritten writes a new backup; the sidecar no longer names the old one,
            // so its pin would keep it from pruning forever.
            if let Some(old) = superseded.filter(|old| old.path != res.backup_ref.path) {
                crate::backup::unpin_operation_backup(&old);
            }
            res
        }
        Err(err) => {
            PHASE_UPDATE_FAILED.clone_into(&mut sidecar.phase);
            sidecar.apply_step = Some("BackupFailed".to_owned());
            sidecar.failure_reason = Some(public_reason(&err, db_path));
            let _ = write_sidecar_atomic(db_path, &sidecar);
            return Err(Error::Database(format!(
                "Pre-update backup failed: {err}; aborting without database mutation"
            )));
        }
    };

    // 백업 동안 원본이 바뀔 수 있다. 원본의 첫 변경 직전에 다시 확인한다.
    if SourceIdentity::compute_stable(db_path)? != sidecar.source_identity {
        return Err(Error::Database(
            "Source database changed during preservation; recovery required".to_owned(),
        ));
    }

    // 4. 선택에 따른 적용 실행
    match options.choice.as_str() {
        "migrate" => {
            execute_migrate(db_path, &mut sidecar, &preservation, options, now)?;
        }
        "rebuild" => {
            execute_rebuild(db_path, &mut sidecar, &preservation, options, &backup_dir)?;
        }
        other => {
            return Err(Error::Unsupported(format!(
                "Unsupported update choice: {other}"
            )));
        }
    }

    Ok(())
}

fn execute_migrate(
    db_path: &Path,
    sidecar: &mut crate::update_sidecar::UpdateSidecar,
    preservation: &crate::backup::PreservationResult,
    options: &UpdateExecutionOptions,
    now: i64,
) -> Result<()> {
    sidecar.apply_step = Some("Migrating".to_owned());
    write_sidecar_atomic(db_path, sidecar)?;

    // 승인·백업 뒤 시작 준비에서 최신 스키마로 승격한다.
    let mut db = dupesift_db::prepare_file(db_path)?;

    // system_metadata에 작업 마커 및 계약 기록
    {
        let meta_repo = SystemMetadataRepo::new(db.conn());
        meta_repo.set("operation_id", &options.operation_id)?;
        meta_repo.set("library_uuid", &sidecar.library_uuid)?;
        meta_repo.set("plan_kind", "migrate")?;
        meta_repo.set("schema_version", &LATEST_VERSION.to_string())?;
        meta_repo.set(
            crate::fingerprint_profile::PROFILE_KEY,
            &TargetContract::current_fingerprint_format().to_string(),
        )?;
        meta_repo.set(
            crate::path_profile::PROFILE_KEY,
            &crate::path_profile::FORMAT_VERSION.to_string(),
        )?;
    }

    // 삭제 저널 복구 (존재하는 경우)
    if let Err(e) = crate::bridge::reconcile_pending_deletes(&mut db, now) {
        tracing::warn!(error = %e, "reconcile_pending_deletes error during migration; continuing");
    }

    // 판단 staging 이식 및 유효 항목 승격
    if !preservation.staging_decisions.is_empty() {
        let review_repo = ReviewDecisionsRepo::new(db.conn());
        review_repo.insert_staging(&preservation.staging_decisions)?;
        review_repo.promote_pending_staging(now)?;
    }

    // 설정 이식
    if let Some(ref settings) = preservation.settings {
        let bytes = settings
            .to_blob()
            .map_err(|e| Error::Database(format!("postcard settings encode: {e}")))?;
        DaemonSettingsRepo::new(db.conn()).save_with_roots(&bytes, &settings.scan_folders)?;
    }

    SystemMetadataRepo::new(db.conn()).set("apply_step", "Completed")?;

    // DB 연결 닫고 결과 identity 계산
    drop(db);

    sidecar.target_contract = Some(TargetContract::for_migrate(LATEST_VERSION));
    publish_completion(db_path, sidecar, preservation)
}

fn execute_rebuild(
    db_path: &Path,
    sidecar: &mut crate::update_sidecar::UpdateSidecar,
    preservation: &crate::backup::PreservationResult,
    options: &UpdateExecutionOptions,
    backup_dir: &Path,
) -> Result<()> {
    let snapshot = dupesift_db::open_raw_readonly(&preservation.backup_ref.path)?;
    let history = crate::rebuild_history::DeleteHistory::read(&snapshot)?;
    drop(snapshot);
    sidecar.apply_step = Some("Rebuilding".to_owned());
    write_sidecar_atomic(db_path, sidecar)?;

    // Own the directory while leaving the new database destination genuinely absent. Its name is
    // fixed by this operation so a later rewind removes this folder and no other.
    remove_rebuild_folder(db_path, &options.operation_id);
    let folder = rebuild_folder(db_path, &options.operation_id);
    let folder_name = folder
        .file_name()
        .ok_or_else(|| Error::Database("rebuild folder name".to_owned()))?;
    let rebuild_dir = tempfile::Builder::new()
        .prefix(folder_name)
        .rand_bytes(0)
        .tempdir_in(folder.parent().unwrap_or_else(|| Path::new(".")))?;
    let tmp_path = rebuild_dir.path().join("library.db");

    // 새 빈 DB를 최신 스키마로 준비한다.
    let new_library_uuid = crate::update_sidecar::generate_library_uuid();
    let mut db = dupesift_db::prepare_file(&tmp_path)?;
    db.transaction(|conn| history.restore(conn))?;

    let meta_repo = SystemMetadataRepo::new(db.conn());
    meta_repo.set("operation_id", &options.operation_id)?;
    meta_repo.set("library_uuid", &new_library_uuid)?;
    meta_repo.set("plan_kind", "rebuild")?;
    meta_repo.set("schema_version", &LATEST_VERSION.to_string())?;
    meta_repo.set(
        crate::fingerprint_profile::PROFILE_KEY,
        &TargetContract::current_fingerprint_format().to_string(),
    )?;
    meta_repo.set(
        crate::path_profile::PROFILE_KEY,
        &crate::path_profile::FORMAT_VERSION.to_string(),
    )?;

    // 판단은 staging으로만 옮긴다. 이력용 file identity를 새 분석의 증거로 오인하지 않는다.
    let review_repo = ReviewDecisionsRepo::new(db.conn());
    if !preservation.staging_decisions.is_empty() {
        review_repo.insert_staging(&preservation.staging_decisions)?;
    }

    // 설정 이식
    if let Some(ref settings) = preservation.settings {
        let bytes = settings
            .to_blob()
            .map_err(|e| Error::Database(format!("postcard settings encode: {e}")))?;
        DaemonSettingsRepo::new(db.conn()).save_with_roots(&bytes, &settings.scan_folders)?;
    }

    meta_repo.set("apply_step", "Completed")?;

    drop(db);

    std::fs::OpenOptions::new()
        .write(true)
        .open(&tmp_path)?
        .sync_all()?;
    if SourceIdentity::compute_stable(db_path)? != sidecar.source_identity {
        return Err(Error::Database(
            "Source database changed before rebuild publication; recovery required".to_owned(),
        ));
    }
    let orig_archive = backup_dir.join(format!(
        "pre-rebuild-{}.db",
        blake3::hash(options.operation_id.as_bytes()).to_hex()
    ));
    for suffix in ["", "-wal", "-shm"] {
        if appended_path(&orig_archive, suffix).try_exists()? {
            return Err(Error::Database(
                "Original archive already exists; manual recovery required".to_owned(),
            ));
        }
    }
    // 원본과 부속 파일을 보존 위치로 옮긴 뒤 새 DB를 발행한다. 실패 시 자동 복원하지 않는다.
    sidecar.apply_step = Some("Publishing".to_owned());
    write_sidecar_atomic(db_path, sidecar)?;
    for suffix in ["", "-wal", "-shm"] {
        let source = appended_path(db_path, suffix);
        if source.try_exists()? {
            crate::update_sidecar::publish_new(&source, &appended_path(&orig_archive, suffix))?;
        }
    }
    if db_path.try_exists()? {
        return Err(Error::Database(
            "Database appeared during publication; manual recovery required".to_owned(),
        ));
    }
    crate::update_sidecar::publish_new(&tmp_path, db_path).map_err(Error::Io)?;

    sidecar.library_uuid = new_library_uuid;
    sidecar.target_contract = Some(TargetContract::for_rebuild(LATEST_VERSION));
    publish_completion(db_path, sidecar, preservation)
}

fn appended_path(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut result = path.as_os_str().to_os_string();
    result.push(suffix);
    result.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dupesift_db::repo::{FilesRepo, NewFile, ReviewDecision, ReviewDecisionsRepo};
    use tempfile::tempdir;

    #[test]
    #[allow(clippy::too_many_lines)] // Keep the rebuild's preservation and rejection checks on one fixture.
    fn profile_v1_to_v2_rebuild_preserves_active_delete_history_and_rejects_pending() {
        use dupesift_db::repo::{BatchFileRole, DeleteBatchMode, DeleteJournalRepo};
        for (pending, group_history) in [(false, false), (true, false), (false, true)] {
            let dir = tempdir().unwrap();
            let path = dir.path().join("history.db");
            make_test_v001_db(&path);
            let deleted;
            {
                let db = dupesift_db::prepare_file(&path).unwrap();
                deleted = FilesRepo::new(db.conn())
                    .insert(&NewFile {
                        path: dupesift_core::NormalizedPath::new("/synthetic/deleted.mp4"),
                        size_bytes: 42,
                        mtime_ns: 7,
                        ..Default::default()
                    })
                    .unwrap();
                let repo = DeleteJournalRepo::new(db.conn());
                let batch = if group_history {
                    repo.record_pending(
                        77,
                        dupesift_db::repo::TrustLevel::Possible,
                        true,
                        Some(dupesift_core::FileId(1)),
                        DeleteBatchMode::Trash,
                        &[(deleted, "/synthetic/deleted.mp4".into())],
                        10,
                    )
                } else {
                    repo.record_redownload_pending(
                        DeleteBatchMode::Trash,
                        &[(deleted, "/synthetic/deleted.mp4".into())],
                        10,
                    )
                }
                .unwrap();
                if !pending {
                    FilesRepo::new(db.conn()).mark_deleted(deleted, 11).unwrap();
                    let mut members = vec![(
                        deleted,
                        "/synthetic/deleted.mp4".into(),
                        BatchFileRole::Deleted,
                    )];
                    if group_history {
                        members.extend([
                            (
                                dupesift_core::FileId(1),
                                "/media/a.mp4".into(),
                                BatchFileRole::Survivor,
                            ),
                            (
                                dupesift_core::FileId(2),
                                "/media/b.mp4".into(),
                                BatchFileRole::Survivor,
                            ),
                        ]);
                    }
                    repo.finalize_committed(batch, true, &members).unwrap();
                    let meta = SystemMetadataRepo::new(db.conn());
                    for key in [
                        "partial_cold_checkpoint",
                        "partial_index_params_fp",
                        "near_index_params_v1",
                        "whole_file_index_params_v1",
                    ] {
                        meta.set(key, "old-profile-same-file-count").unwrap();
                    }
                    let t1 = dupesift_fingerprint::build_tier1(
                        dupesift_core::VideoDuration::ZERO,
                        dupesift_core::Codec::H264,
                        &[],
                        &[],
                    );
                    let mut base =
                        dupesift_fingerprint::format::encode_tier1_with_crops(&t1, None).unwrap();
                    let mut partial = dupesift_fingerprint::format::encode_tier2(
                        &dupesift_fingerprint::Tier2Fingerprint::default(),
                    )
                    .unwrap();
                    base[4] = 1;
                    partial[4] = 1;
                    for id in [dupesift_core::FileId(1), dupesift_core::FileId(2), deleted] {
                        dupesift_db::repo::FingerprintsRepo::new(db.conn())
                            .upsert(&dupesift_db::repo::Fingerprint {
                                file_id: id,
                                tier1_global: base.clone(),
                                tier2_temporal: Some(partial.clone()),
                                format_version: 1,
                                created_at: 0,
                            })
                            .unwrap();
                        dupesift_db::repo::FingerprintsRepo::new(db.conn())
                            .set_partial(id, &partial)
                            .unwrap();
                        dupesift_db::repo::PartialMihRepo::new(db.conn())
                            .set_scene_count(id, 10)
                            .unwrap();
                    }
                    let groups = dupesift_db::repo::DuplicateGroupsRepo::new(db.conn());
                    let group = groups
                        .create(dupesift_db::repo::TrustLevel::Possible, 0)
                        .unwrap();
                    groups.add_member(group, dupesift_core::FileId(1)).unwrap();
                    groups.add_member(group, dupesift_core::FileId(2)).unwrap();
                    for (id, hash) in [(1, vec![1u8; 32]), (2, vec![2u8; 32])] {
                        db.conn()
                            .execute(
                                "UPDATE files SET content_hash=?1 WHERE id=?2",
                                rusqlite::params![hash, id],
                            )
                            .unwrap();
                    }
                }
            }
            // Match startup's readonly inspection before recording the source identity.
            dupesift_db::inspect_compatibility(&path).unwrap();
            let opts = UpdateExecutionOptions {
                choice: "rebuild".into(),
                plan_id: "profile-history".into(),
                operation_id: "history-op".into(),
            };
            let sidecar = crate::update_sidecar::UpdateSidecar::new_plan(
                "old-lib".into(),
                SourceIdentity::compute_stable(&path).unwrap(),
                opts.plan_id.clone(),
                TargetContract::for_rebuild(LATEST_VERSION),
            );
            write_sidecar_atomic(&path, &sidecar).unwrap();
            accept_plan(&path, &opts);
            let before = std::fs::read(&path).unwrap();
            let result = execute_update(&path, &opts);
            if pending {
                assert!(result.is_err(), "unresolved deletion must not be discarded");
                assert_eq!(before, std::fs::read(&path).unwrap());
            } else {
                result.unwrap();
                let db = dupesift_db::open_file(&path).unwrap();
                let settings = dupesift_ipc::DaemonSettings::from_blob(
                    &DaemonSettingsRepo::new(db.conn()).load().unwrap().unwrap(),
                )
                .unwrap();
                assert_eq!(settings.scan_folders, vec!["/test/scan".to_owned()]);
                assert_eq!(
                    dupesift_db::repo::ProgressRepo::new(db.conn())
                        .roots(&settings.scan_folders, &[])
                        .unwrap()
                        .len(),
                    1,
                    "registered folders must also be restored to progress roots"
                );
                assert_eq!(
                    SystemMetadataRepo::new(db.conn())
                        .get(crate::fingerprint_profile::PROFILE_KEY)
                        .unwrap()
                        .as_deref(),
                    Some(
                        TargetContract::current_fingerprint_format()
                            .to_string()
                            .as_str()
                    ),
                    "approved rebuild must publish current FORMAT_VERSION"
                );
                assert_eq!(
                    SystemMetadataRepo::new(db.conn())
                        .get(crate::path_profile::PROFILE_KEY)
                        .unwrap()
                        .as_deref(),
                    Some(crate::path_profile::FORMAT_VERSION.to_string().as_str()),
                    "approved rebuild must publish current path identity format"
                );
                assert!(!crate::fingerprint_profile::requires_rebuild(db.conn()).unwrap());
                assert!(!crate::path_profile::requires_rebuild(db.conn()).unwrap());
                let history = DeleteJournalRepo::new(db.conn())
                    .last()
                    .unwrap()
                    .expect("history in active DB");
                let deleted_entry = history
                    .files
                    .iter()
                    .find(|f| f.role == BatchFileRole::Deleted)
                    .unwrap();
                assert_eq!(deleted_entry.path, "/synthetic/deleted.mp4");
                assert!(
                    FilesRepo::new(db.conn())
                        .get(deleted_entry.file_id)
                        .unwrap()
                        .unwrap()
                        .deleted_at
                        .is_some()
                );
                for table in [
                    "fingerprint_refs",
                    "duplicate_groups",
                    "partial_index_files",
                ] {
                    assert_eq!(
                        db.conn()
                            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r
                                .get::<_, i64>(0))
                            .unwrap(),
                        0,
                        "{table}"
                    );
                }
                for key in [
                    "partial_cold_checkpoint",
                    "partial_index_params_fp",
                    "near_index_params_v1",
                    "whole_file_index_params_v1",
                ] {
                    assert!(
                        SystemMetadataRepo::new(db.conn())
                            .get(key)
                            .unwrap()
                            .is_none(),
                        "{key} must not be imported"
                    );
                }
                for (name, size, mtime) in [("/media/a.mp4", 500, 10), ("/media/b.mp4", 600, 20)] {
                    if FilesRepo::new(db.conn())
                        .find_by_path(&dupesift_core::NormalizedPath::new(name))
                        .unwrap()
                        .is_some()
                    {
                        continue;
                    }
                    FilesRepo::new(db.conn())
                        .insert(&NewFile {
                            path: dupesift_core::NormalizedPath::new(name),
                            size_bytes: size,
                            mtime_ns: mtime,
                            ..Default::default()
                        })
                        .unwrap();
                }
                let key_a = dupesift_core::NormalizedPath::new("/media/a.mp4").compare_key();
                let key_b = dupesift_core::NormalizedPath::new("/media/b.mp4").compare_key();
                db.conn()
                    .execute(
                        "UPDATE files SET content_hash=?1 WHERE path_key=?2",
                        rusqlite::params![vec![1u8; 32], key_a],
                    )
                    .unwrap();
                db.conn()
                    .execute(
                        "UPDATE files SET content_hash=?1 WHERE path_key=?2",
                        rusqlite::params![vec![9u8; 32], key_b],
                    )
                    .unwrap();
                assert_eq!(
                    ReviewDecisionsRepo::new(db.conn())
                        .promote_pending_staging(19)
                        .unwrap(),
                    0,
                    "a changed hash must not restore the old decision"
                );
                db.conn()
                    .execute(
                        "UPDATE files SET content_hash=?1 WHERE path_key=?2",
                        rusqlite::params![vec![2u8; 32], key_b],
                    )
                    .unwrap();
                assert_eq!(
                    ReviewDecisionsRepo::new(db.conn())
                        .promote_pending_staging(20)
                        .unwrap(),
                    1
                );
                let restored = ReviewDecisionsRepo::new(db.conn()).list_valid().unwrap();
                assert_eq!(restored[0].decision, ReviewDecision::KeepBoth);
                if !group_history {
                    assert!(
                        restored[0].a.0 > 2 && restored[0].b.0 > 2,
                        "restore uses paths/hashes, not old IDs"
                    );
                }
                if group_history {
                    let new_group = dupesift_db::repo::DuplicateGroupsRepo::new(db.conn())
                        .create(dupesift_db::repo::TrustLevel::Possible, 20)
                        .unwrap();
                    assert!(
                        new_group > 77,
                        "new groups must not collide with historic undo identity"
                    );
                }
                assert!(
                    execute_update(&path, &opts).is_err(),
                    "completed update cannot apply twice"
                );
            }
        }
    }

    #[test]
    fn finalizing_crash_child() {
        let Some(path) = std::env::var_os("DUPESIFT_TEST_FINALIZING_DB") else {
            return;
        };
        let choice = std::env::var("DUPESIFT_TEST_FINALIZING_CHOICE").unwrap();
        execute_update(
            Path::new(&path),
            &UpdateExecutionOptions {
                choice,
                plan_id: "crash-plan".to_owned(),
                operation_id: "crash-operation".to_owned(),
            },
        )
        .unwrap();
    }

    #[test]
    fn finalizing_process_exit_resumes_without_database_or_backup_reapplication() {
        for choice in ["migrate", "rebuild"] {
            let dir = tempdir().unwrap();
            let path = dir.path().join("synthetic.db");
            make_test_v001_db(&path);
            dupesift_db::inspect_compatibility(&path).unwrap();
            let options = UpdateExecutionOptions {
                choice: choice.to_owned(),
                plan_id: "crash-plan".to_owned(),
                operation_id: "crash-operation".to_owned(),
            };
            let sidecar = crate::update_sidecar::UpdateSidecar::new_plan(
                "crash-library".to_owned(),
                SourceIdentity::compute_stable(&path).unwrap(),
                options.plan_id.clone(),
                if choice == "rebuild" {
                    TargetContract::for_rebuild(LATEST_VERSION)
                } else {
                    TargetContract::for_migrate(LATEST_VERSION)
                },
            );
            write_sidecar_atomic(&path, &sidecar).unwrap();
            accept_plan(&path, &options);
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "update_executor::tests::finalizing_crash_child",
                    "--nocapture",
                ])
                .env("DUPESIFT_TEST_FINALIZING_DB", &path)
                .env("DUPESIFT_TEST_FINALIZING_CHOICE", choice)
                .env("DUPESIFT_TEST_EXIT_AFTER_FINALIZING", "1")
                .output()
                .unwrap();
            assert_eq!(
                child.status.code(),
                Some(77),
                "child output: {} {}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr)
            );
            let SidecarLoadResult::Valid(interrupted) = load_sidecar(&path).unwrap() else {
                panic!("sidecar")
            };
            assert_eq!(interrupted.apply_step.as_deref(), Some("Finalizing"));
            let identity = SourceIdentity::compute_stable(&path).unwrap();
            let files = std::fs::read_dir(dir.path().join("backups"))
                .unwrap()
                .count();
            execute_update(&path, &options).unwrap();
            assert_eq!(identity, SourceIdentity::compute_stable(&path).unwrap());
            assert_eq!(
                files,
                std::fs::read_dir(dir.path().join("backups"))
                    .unwrap()
                    .count()
            );
            let SidecarLoadResult::Valid(completed) = load_sidecar(&path).unwrap() else {
                panic!("sidecar")
            };
            assert_eq!(completed.phase, PHASE_COMPLETED);
            assert_eq!(completed.library_uuid, interrupted.library_uuid);
        }
    }

    #[test]
    fn finalizing_rejects_missing_or_changed_completion_evidence() {
        for damage in [
            "identity",
            "contract",
            "choice",
            "backup",
            "operation",
            "settings",
            "staging",
            "replacement",
        ] {
            let dir = tempdir().unwrap();
            let path = dir.path().join("synthetic.db");
            make_test_v001_db(&path);
            dupesift_db::inspect_compatibility(&path).unwrap();
            let options = UpdateExecutionOptions {
                choice: "rebuild".to_owned(),
                plan_id: "proof-plan".to_owned(),
                operation_id: "proof-operation".to_owned(),
            };
            let sidecar = crate::update_sidecar::UpdateSidecar::new_plan(
                "source-library".to_owned(),
                SourceIdentity::compute_stable(&path).unwrap(),
                options.plan_id.clone(),
                TargetContract::for_rebuild(LATEST_VERSION),
            );
            write_sidecar_atomic(&path, &sidecar).unwrap();
            accept_plan(&path, &options);
            execute_update(&path, &options).unwrap();
            let SidecarLoadResult::Valid(mut candidate) = load_sidecar(&path).unwrap() else {
                panic!("sidecar")
            };
            candidate.phase = crate::update_sidecar::PHASE_APPLYING_UPDATE.to_owned();
            candidate.apply_step = Some("Finalizing".to_owned());
            match damage {
                "identity" => candidate.target_result_identity = None,
                "contract" => {
                    candidate
                        .target_contract
                        .as_mut()
                        .unwrap()
                        .fingerprint_format += 1;
                }
                "choice" => candidate.choice = Some("migrate".to_owned()),
                "backup" => {
                    std::fs::write(
                        &candidate.backup_ref.as_ref().unwrap().path,
                        b"synthetic damaged backup",
                    )
                    .unwrap();
                }
                "replacement" => {
                    let bytes = std::fs::read(&path).unwrap();
                    std::fs::rename(&path, path.with_extension("original")).unwrap();
                    std::fs::write(&path, bytes).unwrap();
                }
                "operation" | "settings" | "staging" => {
                    let conn = rusqlite::Connection::open(&path).unwrap();
                    let sql = match damage {
                        "operation" => {
                            "UPDATE system_metadata SET value='foreign-operation' WHERE key='operation_id'"
                        }
                        "settings" => "DELETE FROM daemon_settings",
                        _ => "DELETE FROM staging_review_decisions",
                    };
                    conn.execute_batch(sql).unwrap();
                    drop(conn);
                    dupesift_db::inspect_compatibility(&path).unwrap();
                    // digest가 맞아도 실제 완료 계약·이식 내용이 다르면 거부해야 한다.
                    candidate.target_result_identity =
                        Some(SourceIdentity::compute_stable(&path).unwrap());
                }
                _ => unreachable!(),
            }
            write_sidecar_atomic(&path, &candidate).unwrap();
            let before = std::fs::read(&path).unwrap();
            assert!(verify_retry(&path).is_err(), "{damage}");
            assert!(execute_update(&path, &options).is_err(), "{damage}");
            assert_eq!(before, std::fs::read(&path).unwrap(), "{damage}");
            let SidecarLoadResult::Valid(preserved) = load_sidecar(&path).unwrap() else {
                panic!("sidecar")
            };
            assert_eq!(*preserved, *candidate, "{damage}");
        }
    }

    #[test]
    fn finalizing_rejects_unexpected_settings_when_source_had_none() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("synthetic.db");
        make_test_v001_db(&path);
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute("DELETE FROM daemon_settings", [])
            .unwrap();
        dupesift_db::inspect_compatibility(&path).unwrap();
        let options = UpdateExecutionOptions {
            choice: "rebuild".to_owned(),
            plan_id: "no-settings-plan".to_owned(),
            operation_id: "no-settings-operation".to_owned(),
        };
        let sidecar = crate::update_sidecar::UpdateSidecar::new_plan(
            "source-library".to_owned(),
            SourceIdentity::compute_stable(&path).unwrap(),
            options.plan_id.clone(),
            TargetContract::for_rebuild(LATEST_VERSION),
        );
        write_sidecar_atomic(&path, &sidecar).unwrap();
        accept_plan(&path, &options);
        execute_update(&path, &options).unwrap();
        let SidecarLoadResult::Valid(mut candidate) = load_sidecar(&path).unwrap() else {
            panic!("sidecar")
        };
        let backup_path = candidate.backup_ref.as_ref().unwrap().path.clone();
        let backup = rusqlite::Connection::open_with_flags(
            &backup_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert!(
            crate::backup::extract_settings_strict(&backup)
                .unwrap()
                .is_none()
        );
        drop(backup);
        candidate.phase = crate::update_sidecar::PHASE_APPLYING_UPDATE.to_owned();
        candidate.apply_step = Some("Finalizing".to_owned());
        let conn = rusqlite::Connection::open(&path).unwrap();
        let foreign = dupesift_ipc::DaemonSettings {
            scan_folders: vec!["/synthetic/foreign".to_owned()],
            ..Default::default()
        };
        let payload = foreign.to_blob().unwrap();
        DaemonSettingsRepo::new(&conn).save(&payload).unwrap();
        drop(conn);
        candidate.target_result_identity = Some(SourceIdentity::compute_stable(&path).unwrap());
        write_sidecar_atomic(&path, &candidate).unwrap();
        let backup = rusqlite::Connection::open_with_flags(
            &backup_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let preservation = crate::backup::PreservationResult {
            backup_ref: candidate.backup_ref.clone().unwrap(),
            settings: crate::backup::extract_settings_strict(&backup).unwrap(),
            staging_decisions: crate::backup::extract_review_decisions_strict(&backup).unwrap(),
        };
        drop(backup);
        assert!(verify_result_payload(&path, &candidate, &preservation).is_err());
        candidate.target_result_identity = Some(SourceIdentity::compute_stable(&path).unwrap());
        write_sidecar_atomic(&path, &candidate).unwrap();
        let retry = verify_retry(&path);
        assert!(retry.is_err(), "unexpected acceptance: {retry:?}");
    }

    fn accept_plan(path: &Path, options: &UpdateExecutionOptions) {
        let SidecarLoadResult::Valid(mut sidecar) = load_sidecar(path).unwrap() else {
            panic!("sidecar");
        };
        sidecar.phase = crate::update_sidecar::PHASE_APPLYING_UPDATE.to_owned();
        sidecar.choice = Some(options.choice.clone());
        sidecar.operation_id = Some(options.operation_id.clone());
        sidecar.apply_step = Some("Decided".to_owned());
        write_sidecar_atomic(path, &sidecar).unwrap();
    }

    #[test]
    fn profile_v5_rebuild_rejects_changed_source_or_unsupported_target_before_mutation() {
        for damage in ["source", "contract"] {
            let dir = tempdir().unwrap();
            let path = dir.path().join("library.db");
            make_test_v001_db(&path);
            let options = UpdateExecutionOptions {
                choice: "rebuild".into(),
                plan_id: "guard-plan".into(),
                operation_id: "guard-op".into(),
            };
            let plan = crate::update_sidecar::UpdateSidecar::new_plan(
                "old-lib".into(),
                SourceIdentity::compute_stable(&path).unwrap(),
                options.plan_id.clone(),
                TargetContract::for_rebuild(LATEST_VERSION),
            );
            write_sidecar_atomic(&path, &plan).unwrap();
            accept_plan(&path, &options);
            if damage == "source" {
                rusqlite::Connection::open(&path)
                    .unwrap()
                    .execute_batch("CREATE TABLE external_change(id INTEGER)")
                    .unwrap();
            } else {
                let SidecarLoadResult::Valid(mut plan) = load_sidecar(&path).unwrap() else {
                    panic!("sidecar")
                };
                plan.target_contract.as_mut().unwrap().fingerprint_format =
                    u32::from(dupesift_fingerprint::format::FORMAT_VERSION) + 1;
                write_sidecar_atomic(&path, &plan).unwrap();
            }
            let before = std::fs::read(&path).unwrap();
            assert!(execute_update(&path, &options).is_err(), "{damage}");
            assert_eq!(std::fs::read(&path).unwrap(), before, "{damage}");
        }
    }

    #[test]
    fn profile_v5_rebuild_publication_collision_preserves_source_and_archive() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("library.db");
        make_test_v001_db(&path);
        let opts = UpdateExecutionOptions {
            choice: "rebuild".into(),
            plan_id: "collision".into(),
            operation_id: "collision-op".into(),
        };
        let sidecar = crate::update_sidecar::UpdateSidecar::new_plan(
            "old-lib".into(),
            SourceIdentity::compute_stable(&path).unwrap(),
            opts.plan_id.clone(),
            TargetContract::for_rebuild(LATEST_VERSION),
        );
        write_sidecar_atomic(&path, &sidecar).unwrap();
        accept_plan(&path, &opts);
        let archive = dir.path().join("backups").join(format!(
            "pre-rebuild-{}.db",
            blake3::hash(opts.operation_id.as_bytes()).to_hex()
        ));
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        std::fs::write(&archive, b"preserve existing archive").unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(execute_update(&path, &opts).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(
            std::fs::read(&archive).unwrap(),
            b"preserve existing archive"
        );
        assert!(
            verify_retry(&path).is_err(),
            "partial publication is never blindly retried"
        );
    }

    fn make_test_v001_db(path: &Path) {
        let mut conn = rusqlite::Connection::open(path).unwrap();
        let set = &dupesift_db::MIGRATIONS[..1];
        dupesift_db::test_support::run_migrations_set(&mut conn, set).unwrap();

        // 더미 파일과 판단 저장
        let id_a = FilesRepo::new(&conn)
            .insert(&NewFile {
                path: dupesift_core::types::NormalizedPath::new("/media/a.mp4"),
                size_bytes: 500,
                mtime_ns: 10,
                ..Default::default()
            })
            .unwrap();
        let id_b = FilesRepo::new(&conn)
            .insert(&NewFile {
                path: dupesift_core::types::NormalizedPath::new("/media/b.mp4"),
                size_bytes: 600,
                mtime_ns: 20,
                ..Default::default()
            })
            .unwrap();
        // v001 형태 그대로 쓴다(최신 저장소 코드는 최신 스키마를 전제한다).
        conn.execute(
            "INSERT INTO review_decisions(file_a,file_b,decision,a_size_bytes,a_mtime_ns,b_size_bytes,b_mtime_ns,decided_at) \
             VALUES(?1,?2,'keep_both',500,10,600,20,100)",
            [id_a.0, id_b.0],
        )
        .unwrap();

        // 더미 설정 저장
        let settings = dupesift_ipc::DaemonSettings {
            scan_folders: vec!["/test/scan".to_string()],
            ..Default::default()
        };
        let bytes = settings.to_blob().unwrap();
        DaemonSettingsRepo::new(&conn).save(&bytes).unwrap();
        SystemMetadataRepo::new(&conn)
            .set(
                crate::path_profile::PROFILE_KEY,
                &crate::path_profile::FORMAT_VERSION.to_string(),
            )
            .unwrap();
    }

    #[test]
    fn retry_rejection_names_the_failed_check() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("synthetic.db");
        make_test_v001_db(&path);
        let options = UpdateExecutionOptions {
            choice: "migrate".to_owned(),
            plan_id: "reason-plan".to_owned(),
            operation_id: "reason-op".to_owned(),
        };
        let sidecar = crate::update_sidecar::UpdateSidecar::new_plan(
            "synthetic-library".to_owned(),
            SourceIdentity::compute_stable(&path).unwrap(),
            options.plan_id.clone(),
            TargetContract::for_migrate(LATEST_VERSION),
        );
        write_sidecar_atomic(&path, &sidecar).unwrap();
        let unaccepted = verify_retry(&path).unwrap_err().to_string();
        assert!(unaccepted.contains("(phase)"), "{unaccepted}");

        accept_plan(&path, &options);
        verify_retry(&path).unwrap();
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA journal_mode=DELETE; PRAGMA user_version=7;")
            .unwrap();
        let changed = verify_retry(&path).unwrap_err().to_string();
        assert!(changed.contains("database identity changed"), "{changed}");
        assert!(changed.contains("db_digest"), "{changed}");
    }

    #[test]
    fn review_executor_rejects_unaccepted_operation_before_writes() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("library.db");
        make_test_v001_db(&path);
        let before = std::fs::read(&path).unwrap();
        let sidecar = crate::update_sidecar::UpdateSidecar::new_plan(
            "synthetic-library".to_owned(),
            SourceIdentity::compute_stable(&path).unwrap(),
            "review-plan".to_owned(),
            TargetContract::for_migrate(LATEST_VERSION),
        );
        write_sidecar_atomic(&path, &sidecar).unwrap();
        let options = UpdateExecutionOptions {
            choice: "migrate".to_owned(),
            plan_id: "wrong-plan".to_owned(),
            operation_id: "unaccepted-op".to_owned(),
        };
        assert!(
            execute_update(&path, &options).is_err(),
            "접수되지 않은 operation은 실행하지 않는다"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn executor_rejects_uncertain_apply_steps_before_any_writes() {
        for choice in ["migrate", "rebuild"] {
            for step in [
                Some("Migrating"),
                Some("Rebuilding"),
                Some("Publishing"),
                Some("Unknown"),
                Some(""),
                None,
            ] {
                let dir = tempdir().unwrap();
                let path = dir.path().join("synthetic.db");
                make_test_v001_db(&path);
                let options = UpdateExecutionOptions {
                    choice: choice.to_owned(),
                    plan_id: "interrupted-plan".to_owned(),
                    operation_id: "interrupted-operation".to_owned(),
                };
                let mut sidecar = crate::update_sidecar::UpdateSidecar::new_plan(
                    "synthetic-library".to_owned(),
                    SourceIdentity::compute_stable(&path).unwrap(),
                    options.plan_id.clone(),
                    if choice == "rebuild" {
                        TargetContract::for_rebuild(LATEST_VERSION)
                    } else {
                        TargetContract::for_migrate(LATEST_VERSION)
                    },
                );
                sidecar.phase = crate::update_sidecar::PHASE_APPLYING_UPDATE.to_owned();
                sidecar.choice = Some(choice.to_owned());
                sidecar.operation_id = Some(options.operation_id.clone());
                sidecar.apply_step = step.map(str::to_owned);
                write_sidecar_atomic(&path, &sidecar).unwrap();
                let original = SourceIdentity::compute_stable(&path).unwrap();
                let record = std::fs::read(crate::update_sidecar::sidecar_path_for(&path)).unwrap();
                let names = || {
                    let mut names: Vec<_> = std::fs::read_dir(dir.path())
                        .unwrap()
                        .map(|entry| entry.unwrap().file_name())
                        .collect();
                    names.sort();
                    names
                };
                let before = names();
                assert!(
                    execute_update(&path, &options).is_err(),
                    "{choice} {step:?}"
                );
                assert_eq!(SourceIdentity::compute_stable(&path).unwrap(), original);
                assert_eq!(
                    std::fs::read(crate::update_sidecar::sidecar_path_for(&path)).unwrap(),
                    record
                );
                assert_eq!(names(), before);
            }
        }
    }

    /// An accepted update with its pre-update backup written, then killed inside `step`.
    fn interrupted_update(
        path: &Path,
        choice: &str,
        step: &str,
    ) -> (UpdateExecutionOptions, SourceIdentity) {
        make_test_v001_db(path);
        let original = SourceIdentity::compute_stable(path).unwrap();
        let options = UpdateExecutionOptions {
            choice: choice.to_owned(),
            plan_id: "interrupted-plan".to_owned(),
            operation_id: "interrupted-op".to_owned(),
        };
        let mut sidecar = crate::update_sidecar::UpdateSidecar::new_plan(
            "synthetic-library".to_owned(),
            original.clone(),
            options.plan_id.clone(),
            if choice == "rebuild" {
                TargetContract::for_rebuild(LATEST_VERSION)
            } else {
                TargetContract::for_migrate(LATEST_VERSION)
            },
        );
        sidecar.phase = crate::update_sidecar::PHASE_APPLYING_UPDATE.to_owned();
        sidecar.choice = Some(choice.to_owned());
        sidecar.operation_id = Some(options.operation_id.clone());
        let backups = path.parent().unwrap().join("backups");
        let preserved = crate::backup::snapshot_and_preserve(path, &backups, 1).unwrap();
        sidecar.backup_ref = Some(preserved.backup_ref);
        sidecar.apply_step = Some(step.to_owned());
        write_sidecar_atomic(path, &sidecar).unwrap();
        (options, original)
    }

    fn backup_names(path: &Path, prefix: &str) -> Vec<String> {
        std::fs::read_dir(path.parent().unwrap().join("backups"))
            .unwrap()
            .filter_map(|e| e.unwrap().file_name().into_string().ok())
            .filter(|name| name.starts_with(prefix))
            .collect()
    }

    fn rewound_and_retried(path: &Path, options: &UpdateExecutionOptions) {
        let SidecarLoadResult::Valid(sidecar) = load_sidecar(path).unwrap() else {
            panic!("sidecar");
        };
        assert_eq!(sidecar.apply_step.as_deref(), Some("BackupWritten"));
        assert!(sidecar.stopped_before_database_change());
        assert!(!interrupted_apply(&sidecar));
        verify_retry(path).unwrap();
        execute_update(path, options).unwrap();
        let SidecarLoadResult::Valid(done) = load_sidecar(path).unwrap() else {
            panic!("sidecar");
        };
        assert_eq!(done.phase, PHASE_COMPLETED);
    }

    #[test]
    fn killed_migration_restores_the_backup_and_keeps_the_partial_database() {
        // Killed mid-migration, and killed again after the partial file moved aside.
        for kill_after_set_aside in [false, true] {
            let dir = tempdir().unwrap();
            let path = dir.path().join("library.db");
            let (options, _) = interrupted_update(&path, "migrate", "Migrating");
            drop(dupesift_db::prepare_file(&path).unwrap());
            let partial = SourceIdentity::compute_stable(&path).unwrap();
            if kill_after_set_aside {
                let aside = dir.path().join("backups").join("pre-restore-earlier.db");
                move_database_files(&path, &aside, true).unwrap();
            }

            rewind_interrupted_apply(&path).unwrap();

            let SidecarLoadResult::Valid(sidecar) = load_sidecar(&path).unwrap() else {
                panic!("sidecar");
            };
            let backup = sidecar.backup_ref.clone().unwrap();
            let live = SourceIdentity::compute_stable(&path).unwrap();
            assert_eq!(live.db_digest, backup.digest, "live file is the snapshot");
            assert_eq!(sidecar.source_identity, live);
            let kept = backup_names(&path, "pre-restore-");
            assert_eq!(kept.len(), 1, "{kept:?}");
            let kept_path = dir.path().join("backups").join(&kept[0]);
            assert_eq!(
                SourceIdentity::compute_stable(&kept_path)
                    .unwrap()
                    .db_digest,
                partial.db_digest,
                "partial database kept, not deleted"
            );
            assert!(!appended_path(&path, ".restore-tmp").exists());
            rewound_and_retried(&path, &options);
        }
    }

    #[test]
    fn killed_publication_returns_the_original_and_sets_the_new_file_aside() {
        // Killed after moving the original away, before and after publishing the new file.
        for published in [false, true] {
            let dir = tempdir().unwrap();
            let path = dir.path().join("library.db");
            let (options, original) = interrupted_update(&path, "rebuild", "Publishing");
            let tag = blake3::hash(b"interrupted-op").to_hex();
            let archive = dir
                .path()
                .join("backups")
                .join(format!("pre-rebuild-{tag}.db"));
            move_database_files(&path, &archive, true).unwrap();
            if published {
                std::fs::write(&path, b"unfinished new database").unwrap();
            }
            let leftover = rebuild_folder(&path, "interrupted-op");
            std::fs::create_dir(&leftover).unwrap();
            std::fs::write(leftover.join("library.db"), b"partial").unwrap();
            std::fs::write(leftover.join("library.db-wal"), b"partial").unwrap();
            // Neighbours with the same prefix: a user's folder and another library's rebuild.
            let neighbours = [
                dir.path().join("dupesift-rebuild-synthetic"),
                rebuild_folder(&dir.path().join("other.db"), "interrupted-op"),
                rebuild_folder(&path, "other-op"),
            ];
            for neighbour in &neighbours {
                std::fs::create_dir(neighbour).unwrap();
                std::fs::write(neighbour.join("library.db"), b"not ours").unwrap();
            }

            rewind_interrupted_apply(&path).unwrap();

            assert_eq!(SourceIdentity::compute_stable(&path).unwrap(), original);
            assert!(!archive.exists());
            assert!(!leftover.exists());
            for neighbour in &neighbours {
                assert!(neighbour.join("library.db").exists(), "{neighbour:?} kept");
            }
            let aside = backup_names(&path, "abandoned-rebuild-");
            assert_eq!(aside.len(), usize::from(published), "{aside:?}");
            rewound_and_retried(&path, &options);
        }
    }

    #[test]
    fn rewind_killed_again_mid_restore_still_returns_the_original_with_its_wal() {
        // The original had a WAL. Kill the rewind after each file move it makes, then rerun.
        for kills in 1..=4 {
            let dir = tempdir().unwrap();
            let path = dir.path().join("library.db");
            interrupted_update(&path, "rebuild", "Publishing");
            std::fs::write(appended_path(&path, "-wal"), b"synthetic committed wal").unwrap();
            let original = SourceIdentity::compute_stable(&path).unwrap();
            let SidecarLoadResult::Valid(sidecar) = load_sidecar(&path).unwrap() else {
                panic!("sidecar");
            };
            let mut sidecar = *sidecar;
            sidecar.source_identity = original.clone();
            write_sidecar_atomic(&path, &sidecar).unwrap();

            let tag = blake3::hash(b"interrupted-op").to_hex();
            let backups = dir.path().join("backups");
            let archive = backups.join(format!("pre-rebuild-{tag}.db"));
            // Publishing moves the main file first, then the WAL; the new database then appears.
            for suffix in ["", "-wal"] {
                crate::update_sidecar::publish_new(
                    &appended_path(&path, suffix),
                    &appended_path(&archive, suffix),
                )
                .unwrap();
            }
            std::fs::write(appended_path(&path, "-wal"), b"new wal").unwrap();
            std::fs::write(&path, b"unfinished new database").unwrap();
            let new_digest = SourceIdentity::compute_stable(&path).unwrap().db_digest;
            let aside = backups.join(format!("abandoned-rebuild-{tag}-{}.db", &new_digest[..16]));

            // Replay the rewind's moves in its order and stop after `kills` of them.
            let moves = [
                (appended_path(&path, "-wal"), appended_path(&aside, "-wal")),
                (path.clone(), aside.clone()),
                (
                    appended_path(&archive, "-wal"),
                    appended_path(&path, "-wal"),
                ),
                (archive.clone(), path.clone()),
            ];
            for (from, to) in moves.iter().take(kills) {
                crate::update_sidecar::publish_new(from, to).unwrap();
            }

            rewind_interrupted_apply(&path).unwrap();

            assert_eq!(
                SourceIdentity::compute_stable(&path).unwrap(),
                original,
                "kills={kills}"
            );
            assert_eq!(
                std::fs::read(appended_path(&aside, "-wal")).unwrap(),
                b"new wal"
            );
            assert_eq!(
                backup_names(&path, "abandoned-rebuild-").len(),
                2,
                "kills={kills}"
            );
            assert!(!archive.exists() && !appended_path(&archive, "-wal").exists());
        }
    }

    #[test]
    fn rebuild_folder_with_foreign_entries_is_left_in_place() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("library.db");
        let folder = rebuild_folder(&path, "op");
        std::fs::create_dir_all(folder.join("nested")).unwrap();
        std::fs::write(folder.join("library.db"), b"partial").unwrap();
        remove_rebuild_folder(&path, "op");
        assert!(folder.join("library.db").exists());

        std::fs::remove_dir(folder.join("nested")).unwrap();
        std::fs::write(folder.join("notes.txt"), b"user file").unwrap();
        remove_rebuild_folder(&path, "op");
        assert!(folder.join("notes.txt").exists());

        std::fs::remove_file(folder.join("notes.txt")).unwrap();
        remove_rebuild_folder(&path, "op");
        assert!(!folder.exists(), "only the rebuild's own files: removed");
    }

    #[test]
    fn killed_rebuild_keeps_the_untouched_original() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("library.db");
        let (options, original) = interrupted_update(&path, "rebuild", "Rebuilding");
        rewind_interrupted_apply(&path).unwrap();
        assert_eq!(SourceIdentity::compute_stable(&path).unwrap(), original);
        rewound_and_retried(&path, &options);
    }

    #[test]
    fn rewind_refuses_without_trustworthy_evidence_and_changes_nothing() {
        for damage in ["backup", "original"] {
            let dir = tempdir().unwrap();
            let path = dir.path().join("library.db");
            let step = if damage == "backup" {
                "Migrating"
            } else {
                "Rebuilding"
            };
            interrupted_update(&path, "rebuild", step);
            if damage == "backup" {
                let SidecarLoadResult::Valid(sidecar) = load_sidecar(&path).unwrap() else {
                    panic!("sidecar");
                };
                std::fs::write(&sidecar.backup_ref.unwrap().path, b"damaged").unwrap();
            } else {
                rusqlite::Connection::open(&path)
                    .unwrap()
                    .execute_batch("PRAGMA journal_mode=DELETE; PRAGMA user_version=7;")
                    .unwrap();
            }
            let before = std::fs::read(&path).unwrap();
            let record = std::fs::read(crate::update_sidecar::sidecar_path_for(&path)).unwrap();
            let err = rewind_interrupted_apply(&path).unwrap_err().to_string();
            assert!(err.contains("manual recovery required"), "{damage}: {err}");
            assert_eq!(std::fs::read(&path).unwrap(), before, "{damage}");
            assert_eq!(
                std::fs::read(crate::update_sidecar::sidecar_path_for(&path)).unwrap(),
                record,
                "{damage}"
            );
        }
    }

    #[test]
    fn review_rebuild_preserves_existing_temporary_database() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        make_test_v001_db(&path);
        let pending_tmp = path.with_extension("rebuild-tmp.db");
        std::fs::write(&pending_tmp, b"unresolved previous operation").unwrap();
        let mut sidecar = crate::update_sidecar::UpdateSidecar::new_plan(
            "synthetic-library".to_owned(),
            SourceIdentity::compute_stable(&path).unwrap(),
            "review-plan".to_owned(),
            TargetContract::for_rebuild(LATEST_VERSION),
        );
        sidecar.phase = crate::update_sidecar::PHASE_APPLYING_UPDATE.to_owned();
        sidecar.choice = Some("rebuild".to_owned());
        sidecar.operation_id = Some("accepted-op".to_owned());
        sidecar.apply_step = Some("Decided".to_owned());
        write_sidecar_atomic(&path, &sidecar).unwrap();
        let options = UpdateExecutionOptions {
            choice: "rebuild".to_owned(),
            plan_id: "review-plan".to_owned(),
            operation_id: "accepted-op".to_owned(),
        };
        execute_update(&path, &options).unwrap();
        assert_eq!(
            std::fs::read(&pending_tmp).unwrap(),
            b"unresolved previous operation",
            "이전 operation의 파일은 임의로 지우지 않는다"
        );
    }

    #[test]
    fn test_execute_migrate_preserves_and_updates_to_completed() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("dupesift.db");
        make_test_v001_db(&db_path);

        let source_id = SourceIdentity::compute_stable(&db_path).unwrap();
        let sidecar = crate::update_sidecar::UpdateSidecar::new_plan(
            "test-library-uuid".to_owned(),
            source_id,
            "plan-v35-to-v37".to_owned(),
            TargetContract::for_migrate(LATEST_VERSION),
        );
        write_sidecar_atomic(&db_path, &sidecar).unwrap();

        let opts = UpdateExecutionOptions {
            choice: "migrate".to_owned(),
            plan_id: "plan-v35-to-v37".to_owned(),
            operation_id: "op-test-1".to_owned(),
        };

        accept_plan(&db_path, &opts);
        execute_update(&db_path, &opts).expect("execute migrate");

        // 완료 후 검증
        let loaded = match load_sidecar(&db_path).unwrap() {
            SidecarLoadResult::Valid(s) => s,
            other => panic!("expected valid sidecar, got {other:?}"),
        };
        assert_eq!(loaded.phase, PHASE_COMPLETED);
        assert_eq!(loaded.apply_step.as_deref(), Some("Completed"));
        assert!(loaded.backup_ref.is_some());
        assert!(loaded.backup_ref.as_ref().unwrap().path.exists());
        assert!(loaded.target_result_identity.is_some());

        // DB 스키마 및 이식 데이터 검증
        let db = dupesift_db::open_file(&db_path).unwrap();
        assert_eq!(db.schema_version().unwrap(), LATEST_VERSION);

        let meta = SystemMetadataRepo::new(db.conn());
        assert_eq!(
            meta.get("operation_id").unwrap().as_deref(),
            Some("op-test-1")
        );
        assert_eq!(meta.get("plan_kind").unwrap().as_deref(), Some("migrate"));

        let settings = DaemonSettingsRepo::new(db.conn()).load().unwrap();
        assert!(settings.is_some());

        let review_repo = ReviewDecisionsRepo::new(db.conn());
        let valid_decisions = review_repo.list_valid().unwrap();
        assert_eq!(valid_decisions.len(), 1);
        assert_eq!(valid_decisions[0].decision, ReviewDecision::KeepBoth);
    }

    #[test]
    fn test_execute_rebuild_creates_fresh_db_with_new_uuid_and_preserves_data() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("dupesift.db");
        make_test_v001_db(&db_path);
        rusqlite::Connection::open(&db_path)
            .unwrap()
            .execute(
                "DELETE FROM system_metadata WHERE key=?1",
                [crate::path_profile::PROFILE_KEY],
            )
            .unwrap();

        let source_id = SourceIdentity::compute_stable(&db_path).unwrap();
        let sidecar = crate::update_sidecar::UpdateSidecar::new_plan(
            "old-library-uuid".to_owned(),
            source_id,
            "plan-path-rebuild-v1-schema".to_owned(),
            TargetContract::for_rebuild(LATEST_VERSION),
        );
        write_sidecar_atomic(&db_path, &sidecar).unwrap();

        let opts = UpdateExecutionOptions {
            choice: "rebuild".to_owned(),
            plan_id: "plan-path-rebuild-v1-schema".to_owned(),
            operation_id: "op-test-rebuild-1".to_owned(),
        };

        accept_plan(&db_path, &opts);
        execute_update(&db_path, &opts).expect("execute rebuild");

        let loaded = match load_sidecar(&db_path).unwrap() {
            SidecarLoadResult::Valid(s) => s,
            other => panic!("expected valid sidecar, got {other:?}"),
        };
        assert_eq!(loaded.phase, PHASE_COMPLETED);
        assert_ne!(
            loaded.library_uuid, "old-library-uuid",
            "rebuild must generate fresh library UUID"
        );
        assert!(loaded.backup_ref.is_some());

        let db = dupesift_db::open_file(&db_path).unwrap();
        assert_eq!(db.schema_version().unwrap(), LATEST_VERSION);

        let meta = SystemMetadataRepo::new(db.conn());
        assert_eq!(
            meta.get("operation_id").unwrap().as_deref(),
            Some("op-test-rebuild-1")
        );
        assert_eq!(meta.get("plan_kind").unwrap().as_deref(), Some("rebuild"));
        assert_eq!(
            meta.get(crate::path_profile::PROFILE_KEY)
                .unwrap()
                .as_deref(),
            Some(crate::path_profile::FORMAT_VERSION.to_string().as_str()),
            "path rebuild publishes the current storage marker"
        );

        // 설정과 staging 판단이 이식되어 있는지 확인
        let settings = DaemonSettingsRepo::new(db.conn()).load().unwrap();
        assert!(settings.is_some());

        let review_repo = ReviewDecisionsRepo::new(db.conn());
        let pending = review_repo.list_pending_staging().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].path_a,
            dupesift_core::types::NormalizedPath::new("/media/a.mp4").compare_key()
        );
        assert_eq!(
            pending[0].path_b,
            dupesift_core::types::NormalizedPath::new("/media/b.mp4").compare_key()
        );
    }

    #[test]
    fn test_execute_update_fails_safely_when_backup_fails() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("dupesift.db");
        make_test_v001_db(&db_path);

        let orig_bytes = std::fs::read(&db_path).unwrap();

        // backups를 파일로 만들어 디렉터리 생성 및 백업 실패 유도
        let backup_blocking = dir.path().join("backups");
        std::fs::write(&backup_blocking, b"blocking file").unwrap();

        let source_id = SourceIdentity::compute_stable(&db_path).unwrap();
        let sidecar = crate::update_sidecar::UpdateSidecar::new_plan(
            "test-library-uuid".to_owned(),
            source_id,
            "plan-v35-to-v37".to_owned(),
            TargetContract::for_migrate(LATEST_VERSION),
        );
        write_sidecar_atomic(&db_path, &sidecar).unwrap();

        let opts = UpdateExecutionOptions {
            choice: "migrate".to_owned(),
            plan_id: "plan-v35-to-v37".to_owned(),
            operation_id: "op-test-fail".to_owned(),
        };

        accept_plan(&db_path, &opts);
        let res = execute_update(&db_path, &opts);
        assert!(res.is_err(), "backup failure must fail update execution");

        // 원본 DB에 어떠한 쓰기도 없었음을 확인
        let current_bytes = std::fs::read(&db_path).unwrap();
        assert_eq!(
            orig_bytes, current_bytes,
            "source DB must be completely untouched on backup failure"
        );

        let loaded = match load_sidecar(&db_path).unwrap() {
            SidecarLoadResult::Valid(s) => s,
            other => panic!("expected valid sidecar, got {other:?}"),
        };
        assert_eq!(loaded.phase, PHASE_UPDATE_FAILED);
        assert_eq!(loaded.apply_step.as_deref(), Some("BackupFailed"));
        // 재시작 뒤에도 원인을 보이도록 경로를 가린 원인이 남는다.
        let reason = loaded.failure_reason.expect("failure reason");
        assert!(!reason.is_empty());
        assert!(!reason.contains(&*dir.path().to_string_lossy()), "{reason}");
    }
}
