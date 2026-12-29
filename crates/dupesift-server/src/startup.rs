use dupesift_core::{Error, Result};
use dupesift_daemon::redact::redact_fs_path;
use dupesift_daemon::update_sidecar::{
    self, PHASE_APPLYING_UPDATE, PHASE_AWAITING_UPDATE_DECISION, PHASE_COMPLETED,
    PHASE_RECOVERY_REQUIRED, PHASE_UPDATE_FAILED, SidecarLoadResult, UpdateSidecar,
};
use std::path::Path;

use crate::bootstrap::BootstrapState;

pub fn acquire_update_lock(db_path: &Path) -> Result<Option<dupesift_daemon::UpdateLock>> {
    if db_path.exists()
        && let Err(error) = dupesift_db::inspect_compatibility(db_path)
    {
        tracing::warn!(
            error = %error,
            db = %redact_fs_path(db_path),
            "database compatibility recovery required; deferring lock creation to preserve bootstrap recovery"
        );
        return Ok(None);
    }
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).map_err(Error::Io)?;
    }
    dupesift_daemon::UpdateLock::acquire(db_path).map(Some)
}

/// 기동 때 호환성 복구로 미룬 잠금을, 게이트 통과 뒤 엔진에 DB를 넘기기 전에 잡는다.
pub fn ensure_update_lock(
    slot: &std::sync::Mutex<Option<dupesift_daemon::UpdateLock>>,
    db_path: &Path,
) -> Result<()> {
    let mut guard = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.is_none() {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).map_err(Error::Io)?;
        }
        let lock = dupesift_daemon::UpdateLock::acquire(db_path)?;
        tracing::info!(
            lock_path = %redact_fs_path(lock.path()),
            "acquired deferred database update lock"
        );
        *guard = Some(lock);
    }
    Ok(())
}

/// 결정 적용 후에도 같은 프로세스에서 재검사하고 엔진에 넘길 DB를 준비한다.
pub async fn wait_for_database(
    db_path: &Path,
    state: &BootstrapState,
) -> Result<
    Option<(
        dupesift_db::Database,
        dupesift_ipc::protocol::DaemonSettings,
    )>,
> {
    loop {
        if state.shutdown.is_triggered() {
            return Ok(None);
        }
        let checked = {
            // Not while a decision accepted meanwhile is still executing (see `settle_update`).
            let _settled = state.settle_update().await;
            run_startup_gate(db_path, state).await?
        };
        if let Some(pair) = checked {
            return Ok(Some(pair));
        }
        tokio::select! {
            () = state.wait_for_update() => {},
            () = state.shutdown.cancelled() => return Ok(None),
        }
    }
}

/// 제품 기동 시 DB 호환성 점검, 사이드카 검증, 사전 백업 및 DB 준비를 총괄하는 게이트웨이 함수.
/// - 정상 완료 시: DB와 설정 반환. handler 설치 뒤 호출자가 Running을 공개한다.
/// - 승인 대기 / 복구 요구 시: `Ok(None)` 반환 및 `set_awaiting_decision` 또는 `set_recovery_required` 전이 (DB 무쓰기 보장)
/// - 치명적 오류 시: `Err(...)` 반환
#[allow(clippy::too_many_lines)]
pub async fn run_startup_gate(
    db_path: &Path,
    bootstrap_state: &BootstrapState,
) -> Result<
    Option<(
        dupesift_db::Database,
        dupesift_ipc::protocol::DaemonSettings,
    )>,
> {
    bootstrap_state.set_db_path(db_path.to_path_buf()).await;

    // A restore recorded before the last stop replaces the database before anything opens it.
    if dupesift_daemon::restore::has_request(db_path) {
        ensure_update_lock(&bootstrap_state.update_lock, db_path)?;
        let p = db_path.to_path_buf();
        let applied = tokio::task::spawn_blocking(move || {
            dupesift_daemon::restore::apply_pending(&p, &dupesift_daemon::backup::dir_for(&p))
        })
        .await
        .map_err(join_error("Restore"))?;
        if let Err(err) = applied {
            tracing::error!(error = %err, "restore stopped half way");
            bootstrap_state
                .set_recovery_required_with_code(
                    format!("Restore from backup stopped half way: {err}"),
                    Some("restore.interrupted".to_owned()),
                    std::collections::BTreeMap::new(),
                )
                .await;
            return Ok(None);
        }
    }

    // Establish ownership before processing any update/recovery record.
    let inspect_res = {
        let p = db_path.to_path_buf();
        tokio::task::spawn_blocking(move || dupesift_db::inspect_compatibility(&p))
            .await
            .map_err(join_error("Inspect check"))?
    };
    let mut compat = match inspect_res {
        Ok(c) => c,
        Err(err) => {
            let code = matches!(err, Error::ForeignDatabase)
                .then(|| "storage.foreign_database".to_owned());
            tracing::error!(error = %err, "Database compatibility check failed");
            bootstrap_state
                .set_recovery_required_with_code(
                    format!("Database inspection error: {err}"),
                    code,
                    std::collections::BTreeMap::new(),
                )
                .await;
            return Ok(None);
        }
    };

    // 1. 사이드카 상태 로드 및 검증
    let sidecar_res = {
        let p = db_path.to_path_buf();
        tokio::task::spawn_blocking(move || update_sidecar::load_sidecar(&p))
            .await
            .map_err(join_error("Sidecar task"))?
    };

    let existing_sidecar = match sidecar_res {
        Ok(SidecarLoadResult::Corrupt { raw_path, reason }) => {
            tracing::error!(
                sidecar = %redact_fs_path(&raw_path),
                reason = %reason,
                "Corrupt update sidecar detected; holding in RecoveryRequired"
            );
            bootstrap_state
                .set_recovery_required(format!(
                    "Corrupt update sidecar detected ({reason}); manual recovery required"
                ))
                .await;
            return Ok(None);
        }
        Ok(SidecarLoadResult::Valid(s)) => Some(*s),
        Ok(SidecarLoadResult::NotFound) => None,
        Err(err) => {
            tracing::error!(error = %err, "Failed to inspect update sidecar");
            bootstrap_state
                .set_recovery_required(format!("Sidecar read error: {err}"))
                .await;
            return Ok(None);
        }
    };

    // 1-1. 원본을 바꾸거나 옮기는 단계에서 끊긴 적용은 업데이트 전 상태로 되돌린 뒤
    // "DB 변경 전에 멈춘 작업"으로 처리한다. 되돌릴 수 없으면 기록을 그대로 두고 복구 대기로 간다.
    let existing_sidecar = match existing_sidecar {
        Some(sidecar) if dupesift_daemon::update_executor::interrupted_apply(&sidecar) => {
            let p = db_path.to_path_buf();
            let rewound = tokio::task::spawn_blocking(move || {
                dupesift_daemon::update_executor::rewind_interrupted_apply(&p)
            })
            .await
            .map_err(join_error("Interrupted update rewind"))?;
            match rewound {
                Ok(rewound) => {
                    tracing::warn!(
                        apply_step = ?sidecar.apply_step,
                        "interrupted update returned the database to its pre-update state"
                    );
                    Some(rewound)
                }
                Err(err) => {
                    tracing::error!(error = %err, "interrupted update could not be rewound");
                    Some(sidecar)
                }
            }
        }
        other => other,
    };

    // 2. 사이드카 phase 및 identity 대조 (P1: Applying/Failed 차단 및 Completed 완전 검증)
    let mut previous_failure = None;
    let mut previous_profile = false;
    if let Some(ref sidecar) = existing_sidecar {
        match sidecar.phase.as_str() {
            // DB를 바꾸기 전에 멈춘 작업은 지킬 부분 적용이 없다. 이미지 버전이나 파일 식별이 바뀌어
            // 재시도할 수 없게 돼도 갇히지 않도록 기록을 보관 이름으로 옮기고 지금 상태로 다시 묻는다.
            PHASE_APPLYING_UPDATE | PHASE_UPDATE_FAILED
                if sidecar.stopped_before_database_change() =>
            {
                let p = db_path.to_path_buf();
                let operation = sidecar.operation_id.clone().unwrap_or_default();
                let archived = tokio::task::spawn_blocking(move || {
                    let current = update_sidecar::sidecar_path_for(&p);
                    let mut archive = current.clone().into_os_string();
                    archive.push(format!(".abandoned-{operation}.json"));
                    std::fs::rename(&current, archive)
                })
                .await
                .map_err(join_error("Sidecar archive"))?;
                if let Err(err) = archived {
                    tracing::error!(error = %err, "Failed to archive unapplied update sidecar");
                    bootstrap_state
                        .set_recovery_required(format!(
                            "Failed to archive unapplied update record: {err}"
                        ))
                        .await;
                    return Ok(None);
                }
                tracing::warn!(
                    phase = %sidecar.phase,
                    apply_step = ?sidecar.apply_step,
                    reason = ?sidecar.failure_reason,
                    "update stopped before DB change; archived sidecar"
                );
                previous_failure = Some(
                    sidecar
                        .failure_reason
                        .clone()
                        .unwrap_or_else(|| "원인 기록 없음".to_owned()),
                );
            }
            PHASE_APPLYING_UPDATE | PHASE_UPDATE_FAILED | PHASE_RECOVERY_REQUIRED => {
                tracing::error!(
                    phase = %sidecar.phase,
                    plan_id = ?sidecar.plan_id,
                    "incomplete/failed update sidecar; entering RecoveryRequired"
                );
                bootstrap_state
                    .set_recovery_required(format!(
                        "Incomplete update operation detected (phase: {}); manual recovery required",
                        sidecar.phase
                    ))
                    .await;
                bootstrap_state.assess_recovery(db_path.to_path_buf()).await;
                return Ok(None);
            }
            PHASE_AWAITING_UPDATE_DECISION => {
                let p = db_path.to_path_buf();
                let expected_id = sidecar.source_identity.clone();
                let id_res = tokio::task::spawn_blocking(move || {
                    update_sidecar::SourceIdentity::compute_stable(&p)
                })
                .await
                .map_err(join_error("Identity check"))?;

                match id_res {
                    Ok(curr) if curr != expected_id => {
                        tracing::error!(
                            "Database file changed externally while awaiting update decision"
                        );
                        bootstrap_state
                            .set_recovery_required(
                                "Database changed externally while awaiting decision; recovery required"
                                    .to_owned(),
                            )
                            .await;
                        return Ok(None);
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "Failed to compute stable identity for database check");
                        bootstrap_state
                            .set_recovery_required(format!(
                                "Failed to verify database identity: {err}"
                            ))
                            .await;
                        return Ok(None);
                    }
                    _ => {}
                }
            }
            PHASE_COMPLETED => {
                // Completed 판정 (설계 3.5 & 검증 계약)
                let Some(ref contract) = sidecar.target_contract else {
                    tracing::error!(
                        "Completed sidecar missing target contract; holding in RecoveryRequired"
                    );
                    bootstrap_state
                        .set_recovery_required(
                            "Completed sidecar missing target contract; manual recovery required"
                                .to_owned(),
                        )
                        .await;
                    return Ok(None);
                };

                previous_profile = contract.schema_version > 0
                    && contract.schema_version <= dupesift_db::LATEST_VERSION
                    && contract.fingerprint_format > 0
                    && contract.fingerprint_format
                        < update_sidecar::TargetContract::current_fingerprint_format()
                    && matches!(contract.plan_kind.as_str(), "migrate" | "rebuild");
                if !contract.is_supported() && !previous_profile {
                    tracing::error!(
                        contract_schema = contract.schema_version,
                        latest_schema = dupesift_db::LATEST_VERSION,
                        contract_fp = contract.fingerprint_format,
                        expected_fp = update_sidecar::TargetContract::current_fingerprint_format(),
                        plan_kind = %contract.plan_kind,
                        "Completed sidecar contract mismatch"
                    );
                    bootstrap_state
                        .set_recovery_required(format!(
                            "Completed sidecar contract mismatch (schema: v{}, fp: v{}, kind: {}); manual recovery required",
                            contract.schema_version,
                            contract.fingerprint_format,
                            contract.plan_kind
                        ))
                        .await;
                    return Ok(None);
                }

                if sidecar.target_result_identity.is_none() {
                    tracing::error!(
                        "completed sidecar missing result identity; entering RecoveryRequired"
                    );
                    bootstrap_state
                        .set_recovery_required(
                            "Completed sidecar missing target result identity; manual recovery required"
                                .to_owned(),
                        )
                        .await;
                    return Ok(None);
                }

                // 2. 실제 DB 파일 존재 확인 (소실 시 새 DB 생성 없이 복구 대기)
                if !db_path.exists() {
                    tracing::error!(
                        "completed sidecar found but DB missing; entering RecoveryRequired"
                    );
                    bootstrap_state
                        .set_recovery_required(
                            "Completed sidecar detected but database file is missing; manual recovery required"
                                .to_owned(),
                        )
                        .await;
                    return Ok(None);
                }

                // 3. 실제 DB의 library 식별 및 완료 operation 대조
                let p = db_path.to_path_buf();
                let exp_op = sidecar.operation_id.clone();
                let exp_lib = sidecar.library_uuid.clone();
                let db_check_res = tokio::task::spawn_blocking(move || -> Result<()> {
                    let conn = dupesift_db::open_raw_readonly(&p)?;
                    let meta = dupesift_db::repo::SystemMetadataRepo::new(&conn);
                    let op = meta.get("operation_id")?;
                    let lib = meta.get("library_uuid")?;
                    let step = meta.get("apply_step")?;

                    if op != exp_op
                        || lib.as_deref() != Some(&exp_lib)
                        || step.as_deref() != Some("Completed")
                    {
                        return Err(Error::Database(
                            "Database metadata does not match completed sidecar; recovery required"
                                .to_owned(),
                        ));
                    }
                    Ok(())
                })
                .await
                .map_err(join_error("Completed"))?;

                if let Err(err) = db_check_res {
                    tracing::error!(error = %err, "Database failed completed sidecar contract verification");
                    bootstrap_state
                        .set_recovery_required(format!(
                            "Completed database verification failed: {err}"
                        ))
                        .await;
                    return Ok(None);
                }
            }
            other => {
                tracing::warn!(phase = %other, "Unknown sidecar phase; holding in RecoveryRequired");
                bootstrap_state
                    .set_recovery_required(format!(
                        "Unknown sidecar phase: {other}; recovery required"
                    ))
                    .await;
                return Ok(None);
            }
        }
    }

    let (profile_rebuild, path_profile_rebuild) = if matches!(
        &compat,
        dupesift_db::BootstrapCompatibility::Compatible
            | dupesift_db::BootstrapCompatibility::RequiresDecision { .. }
    ) {
        let p = db_path.to_path_buf();
        let inspection = tokio::task::spawn_blocking(move || {
            let conn = dupesift_db::open_raw_readonly(&p)?;
            Ok::<_, dupesift_core::Error>((
                dupesift_daemon::fingerprint_profile::requires_rebuild(&conn)?,
                dupesift_daemon::path_profile::requires_rebuild(&conn)?,
            ))
        })
        .await
        .map_err(join_error("Profile inspection"))?;
        match inspection {
            Ok((fingerprint_old, path_old)) => {
                (previous_profile || fingerprint_old || path_old, path_old)
            }
            Err(error) => {
                bootstrap_state
                    .set_recovery_required(format!("Library profile inspection failed: {error}"))
                    .await;
                return Ok(None);
            }
        }
    } else {
        (false, false)
    };
    if profile_rebuild && matches!(&compat, dupesift_db::BootstrapCompatibility::Compatible) {
        compat = dupesift_db::BootstrapCompatibility::RequiresDecision {
            current_version: dupesift_db::LATEST_VERSION,
            target_version: dupesift_db::LATEST_VERSION,
        };
    }

    match compat {
        dupesift_db::BootstrapCompatibility::Compatible => {
            // No snapshot on every start: updates back up first (update_executor) and deletes
            // snapshot every SNAPSHOT_EVERY_BATCHES batches (bridge/delete.rs).
            // The first write needs the instance lock (deferred when recovery was needed at launch).
            ensure_update_lock(&bootstrap_state.update_lock, db_path)?;
            let (db, settings) = open_and_prepare(db_path).await?;
            Ok(Some((db, settings)))
        }
        dupesift_db::BootstrapCompatibility::DbNotFound => {
            tracing::info!("Database does not exist; creating fresh database");
            ensure_update_lock(&bootstrap_state.update_lock, db_path)?;
            let (db, settings) = open_and_prepare(db_path).await?;
            Ok(Some((db, settings)))
        }
        dupesift_db::BootstrapCompatibility::RequiresDecision {
            current_version,
            target_version,
        } => {
            tracing::info!(
                current = current_version,
                target = target_version,
                "Database schema requires update decision"
            );
            let p = db_path.to_path_buf();
            let source_id = tokio::task::spawn_blocking(move || {
                update_sidecar::SourceIdentity::compute_stable(&p)
            })
            .await
            .map_err(join_error("Identity check"))?
            .map_err(|err| {
                Error::Database(format!("Failed to compute stable source identity: {err}"))
            })?;

            let plan_id = if path_profile_rebuild {
                format!(
                    "{}v{}-schema{target_version}",
                    dupesift_daemon::path_profile::PLAN_PREFIX,
                    dupesift_daemon::path_profile::FORMAT_VERSION
                )
            } else if profile_rebuild {
                format!(
                    "{}v{}-schema{target_version}",
                    dupesift_daemon::fingerprint_profile::PLAN_PREFIX,
                    update_sidecar::TargetContract::current_fingerprint_format()
                )
            } else {
                format!("plan-v{current_version}-to-v{target_version}")
            };
            let should_write = previous_failure.is_some()
                || !matches!(
                    existing_sidecar.as_ref(),
                    Some(s) if s.plan_id.as_deref() == Some(&plan_id)
                        && s.source_identity == source_id
                        && s.phase == PHASE_AWAITING_UPDATE_DECISION
                );

            if should_write {
                let library_uuid = existing_sidecar
                    .as_ref()
                    .map_or_else(update_sidecar::generate_library_uuid, |sidecar| {
                        sidecar.library_uuid.clone()
                    });

                let sidecar = UpdateSidecar::new_plan(
                    library_uuid,
                    source_id,
                    plan_id.clone(),
                    if profile_rebuild {
                        update_sidecar::TargetContract::for_rebuild(target_version)
                    } else {
                        update_sidecar::TargetContract::for_migrate(target_version)
                    },
                );

                let p = db_path.to_path_buf();
                tokio::task::spawn_blocking(move || {
                    update_sidecar::write_sidecar_atomic(&p, &sidecar)
                })
                .await
                .map_err(join_error("Sidecar write"))?
                .map_err(|err| Error::Database(format!("Failed to write update sidecar: {err}")))?;
            }

            let mut message = format!(
                "라이브러리 DB를 v{current_version}에서 v{target_version}로 업데이트합니다."
            );
            let mut params = std::collections::BTreeMap::new();
            params.insert("current".to_owned(), current_version.to_string());
            params.insert("target".to_owned(), target_version.to_string());
            let (code, final_params) = if let Some(reason) = previous_failure {
                message = format!(
                    "이전 업데이트가 DB를 바꾸기 전에 실패해 다시 선택해야 합니다. 원인: {reason}"
                );
                let mut prev_params = std::collections::BTreeMap::new();
                prev_params.insert("reason".to_owned(), reason);
                (
                    Some("bootstrap.db_update_previous_failed".to_owned()),
                    prev_params,
                )
            } else if profile_rebuild {
                message = if path_profile_rebuild {
                    "경로 식별 방식 업데이트로 전체 재구축이 필요합니다. 백업 후 설정·판단·삭제 이력을 보존해 라이브러리를 다시 스캔합니다.".to_owned()
                } else {
                    "분석 방식 업데이트로 전체 재분석이 필요합니다. 백업 후 설정·판단·삭제 이력을 보존해 새 라이브러리를 만듭니다.".to_owned()
                };
                let code = if path_profile_rebuild {
                    "bootstrap.path_rebuild_required"
                } else {
                    "bootstrap.fp_rebuild_required"
                };
                (Some(code.to_owned()), params)
            } else {
                (Some("bootstrap.db_update_required".to_owned()), params)
            };
            bootstrap_state
                .set_awaiting_decision_with_code(plan_id, message, code, final_params)
                .await;
            Ok(None)
        }
        dupesift_db::BootstrapCompatibility::IncompatibleNewer {
            current_version,
            target_version,
        } => {
            tracing::error!(
                current = current_version,
                target = target_version,
                "Database schema is newer than server; cannot open"
            );
            let mut params = std::collections::BTreeMap::new();
            params.insert("current".to_owned(), current_version.to_string());
            params.insert("target".to_owned(), target_version.to_string());
            bootstrap_state
                .set_recovery_required_with_code(
                    format!(
                        "Database version v{current_version} is newer than server supported version v{target_version}"
                    ),
                    Some("bootstrap.db_version_newer".to_owned()),
                    params,
                )
                .await;
            Ok(None)
        }
    }
}

async fn open_and_prepare(
    db_path: &Path,
) -> Result<(
    dupesift_db::Database,
    dupesift_ipc::protocol::DaemonSettings,
)> {
    let p = db_path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut db = dupesift_db::prepare_file(&p)?;
        let settings = dupesift_daemon::startup::prepare_database(&mut db)?;
        Ok((db, settings))
    })
    .await
    .map_err(join_error("DB open task"))?
}

/// Maps a `spawn_blocking` join failure (panic or runtime shutdown) to a database error.
fn join_error(what: &'static str) -> impl FnOnce(tokio::task::JoinError) -> Error {
    move |e| Error::Database(format!("{what} join error: {e}"))
}
