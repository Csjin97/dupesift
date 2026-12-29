use super::{
    BTreeSet, BatchFileRole, DaemonRequestHandler, Database, DeleteBatchMode, DeleteJournalRepo,
    DeleteMode, DeleteReject, DeleteRequest, DeleteResult, DuplicateGroupsRepo, FileId,
    FileRemover, FilesRepo, HashMap, NormalizedPath, ParamMap, RegroupQueueRepo, Reply, Response,
    Result, SNAPSHOT_EVERY_BATCHES, SystemMetadataRepo, UndoResult, assign_best_copies_for_changes,
    assign_best_copies_for_groups, fs_mtime_ns, internal, path_unsupported_for_delete,
    plan_deletion, unix_now,
};
use crate::delete::RestoreIdentity;

impl DaemonRequestHandler {
    #[allow(clippy::too_many_lines)]
    pub(super) fn delete_redownloaded(&self, ids: &[i64], mode: DeleteMode) -> Reply {
        let reject = || {
            Reply::single(Response::Delete(DeleteResult {
                ok: false,
                removed_file_ids: Vec::new(),
                reclaimed_bytes: 0,
                detail: "선택한 파일 중 다시 내려받은 영상이 아닌 항목이 있습니다.".to_owned(),
                batch_id: None,
                reject_code: Some("NOT_REDOWNLOADED".to_owned()),
                code: Some("NOT_REDOWNLOADED".to_owned()),
                params: ParamMap::new(),
            }))
        };
        if ids.is_empty() {
            return reject();
        }
        let selected: BTreeSet<FileId> = ids.iter().copied().map(FileId).collect();
        if selected.len() != ids.len() {
            return reject();
        }
        let prepared = self.with_db(|db| {
            let eligible: BTreeSet<FileId> = FilesRepo::new(db.conn())
                .list_redownloads_for_ids(&selected.iter().copied().collect::<Vec<_>>())?
                .into_iter()
                .map(|item| item.file_id)
                .collect();
            if !selected.is_subset(&eligible) {
                return Ok(None);
            }
            let files = FilesRepo::new(db.conn());
            let mut targets = Vec::with_capacity(selected.len());
            for id in &selected {
                if let Some(file) = files.get(*id)? {
                    targets.push(file);
                }
            }
            Ok(Some(targets))
        });
        let targets = match prepared {
            Ok(Some(rows)) => rows,
            Ok(None) => return reject(),
            Err(err) => return internal(&err),
        };
        let pending: Vec<_> = targets
            .iter()
            .map(|file| (file.id, file.path.as_str().to_owned()))
            .collect();
        let now = unix_now();
        // The journal must be on disk before any original is staged.
        let batch_id = match self.with_db_mut(|db| {
            db.durable_transaction(|conn| {
                DeleteJournalRepo::new(conn).record_redownload_pending(
                    journal_mode(mode),
                    &pending,
                    now,
                )
            })
        }) {
            Ok(id) => id,
            Err(err) => return internal(&err),
        };
        let mut removed = Vec::new();
        let mut removed_at = HashMap::new();
        let mut failures = Vec::new();
        let mut reclaimed = 0u64;
        let mut recovery_pending = false;
        let mut undoable = false;
        for file in &targets {
            let native = file.path.to_native_path();
            if path_unsupported_for_delete(file.path.as_str()) {
                failures.push(format!("{}: 지원하지 않는 경로입니다", file.path));
                continue;
            }
            let target_absent = matches!(
                std::fs::symlink_metadata(&native),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            );
            let staged = if target_absent {
                None
            } else {
                match crate::delete::prepare_delete_stage(&native, batch_id) {
                    Ok(path) => Some(path),
                    Err(error) => {
                        failures.push(format!("{}: 스테이징 실패: {error}", file.path));
                        continue;
                    }
                }
            };
            let removal = match staged.as_ref() {
                Some(staged) => self.remover.remove_verified(
                    &native,
                    staged,
                    file.size_bytes,
                    file.mtime_ns,
                    true,
                    mode,
                ),
                None => self
                    .remover
                    .remove_missing(&native, mode)
                    .map_err(|source| crate::delete::VerifiedRemoveError {
                        kind: crate::delete::DeleteTargetError::MutationFailed,
                        recovered: true,
                        source,
                    }),
            };
            match removal {
                Ok(outcome) => {
                    self.mark_disposed(batch_id, file.id);
                    if let Some(staged) = staged.as_ref() {
                        crate::delete::cleanup_delete_stage(staged);
                    }
                    tracing::info!(
                        stage = "delete_redownload",
                        file = %crate::redact::redact_path(file.path.as_str()),
                        mode = ?mode,
                        outcome = ?outcome,
                        size_bytes = file.size_bytes,
                        "file removed (audit)",
                    );
                    removed.push(file.id);
                    removed_at.insert(file.id, unix_now());
                    reclaimed += u64::try_from(file.size_bytes).unwrap_or(0);
                    undoable |= outcome == crate::delete::RemoveOutcome::Trashed;
                }
                Err(error) => {
                    recovery_pending |= !error.recovered;
                    if error.recovered
                        && let Some(staged) = staged.as_ref()
                    {
                        crate::delete::cleanup_delete_stage(staged);
                    }
                    failures.push(format!(
                        "{}: {}: {}",
                        file.path,
                        error.kind.message(),
                        error.source
                    ));
                }
            }
        }
        // As in a group delete: files that left disk are committed even when another file could
        // not be put back.
        if recovery_pending && removed.is_empty() {
            return delete_failed_with_code(
                format!(
                    "삭제 중 복구할 수 없는 오류가 발생했습니다. 저널을 보존했습니다: {}",
                    failures.join("; ")
                ),
                Some("DELETE_RECOVERY_PENDING".to_owned()),
                ParamMap::new(),
            );
        }
        if removed.is_empty() {
            if let Err(error) = self.with_db_mut(|db| {
                db.transaction(|conn| DeleteJournalRepo::new(conn).remove(batch_id))
            }) {
                tracing::warn!(%error, batch_id, "could not drop the journal of a failed delete");
            }
            let mut params = ParamMap::new();
            params.insert("error".to_owned(), failures.join("; "));
            return delete_failed_with_code(
                format!("삭제 실패: {}", failures.join("; ")),
                Some("DELETE_FAILED".to_owned()),
                params,
            );
        }
        let finalized = self.with_db_mut(|db| {
            db.transaction(|conn| {
                let files = FilesRepo::new(conn);
                let mut entries = Vec::new();
                let affected = remove_deleted_from_groups(conn, &removed, now)?;
                bump_revision_for_redownload_list(conn, &affected)?;
                for id in &removed {
                    files.mark_deleted(*id, removed_at.get(id).copied().unwrap_or(now))?;
                    if let Some(file) = files.get(*id)? {
                        entries.push((*id, file.path.as_str().to_owned(), BatchFileRole::Deleted));
                    }
                }
                let journal = DeleteJournalRepo::new(conn);
                let commit_batch_id = if recovery_pending {
                    let id = journal.record_redownload_pending(journal_mode(mode), &[], now)?;
                    journal.retain_unrestored(batch_id, &removed)?;
                    id
                } else {
                    batch_id
                };
                journal
                    .finalize_committed(commit_batch_id, true, &entries)
                    .map(|()| (commit_batch_id, affected))
            })
        });
        let (batch_id, affected) = match finalized {
            Ok(finalized) => finalized,
            Err(err) => return internal(&err),
        };
        self.refresh_best_copies_after_commit(now, &affected, batch_id);
        self.maybe_snapshot(batch_id);
        let (code, mut params) = if failures.is_empty() {
            let mut p = ParamMap::new();
            p.insert("count".to_owned(), removed.len().to_string());
            (Some("DELETE_SUCCESS".to_owned()), p)
        } else {
            let mut p = ParamMap::new();
            p.insert("count".to_owned(), removed.len().to_string());
            p.insert("error".to_owned(), failures.join("; "));
            (Some("DELETE_PARTIAL_FAILURE".to_owned()), p)
        };
        params.insert("undoable".to_owned(), undoable.to_string());
        Reply::single(Response::Delete(DeleteResult {
            ok: true,
            removed_file_ids: removed.iter().map(|id| id.0).collect(),
            reclaimed_bytes: reclaimed,
            detail: if failures.is_empty() {
                format!("{}개 영상을 삭제했습니다.", removed.len())
            } else {
                format!(
                    "{}개 영상 삭제, 일부 실패: {}",
                    removed.len(),
                    failures.join("; ")
                )
            },
            batch_id: Some(batch_id),
            reject_code: None,
            code,
            params,
        }))
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn delete_files(&self, req: &DeleteRequest, mode: DeleteMode) -> Reply {
        self.delete_files_with_link(req, mode, None)
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn delete_files_with_link(
        &self,
        req: &DeleteRequest,
        mode: DeleteMode,
        link_kind: Option<dupesift_ipc::LinkKind>,
    ) -> Reply {
        let group_id = req.group_id;
        let selected: Vec<FileId> = req.file_ids.iter().map(|&id| FileId(id)).collect();
        let started = std::time::Instant::now();

        let prepared = self.with_db(|db| {
            let groups = DuplicateGroupsRepo::new(db.conn());
            let files = FilesRepo::new(db.conn());
            let members = groups.list_members(group_id)?;
            let group = groups.get(group_id)?;
            let best = group.as_ref().and_then(|g| g.best_file_id);
            let to_delete = match plan_deletion(&members, best, &selected, req.confirm_best) {
                Ok(ids) => ids,
                Err(reject) => return Ok(Err(reject)),
            };
            // A file can be the kept copy of another group; the request's group alone cannot
            // tell, so check every group holding a target against the current DB.
            if !req.confirm_best {
                for &id in &to_delete {
                    if groups
                        .find_groups_containing(id)?
                        .iter()
                        .any(|g| g.best_file_id == Some(id))
                    {
                        return Ok(Err(DeleteReject::BestUnconfirmed));
                    }
                }
            }
            let Some(group) = group else {
                return Ok(Err(DeleteReject::UnknownMember));
            };
            let mut targets: Vec<(FileId, NormalizedPath, i64, i64)> = Vec::new();
            for id in &to_delete {
                if let Some(record) = files.get(*id)? {
                    targets.push((*id, record.path.clone(), record.size_bytes, record.mtime_ns));
                }
            }
            // Link mode verifies its keeper below; an ordinary delete needs at least one kept
            // member that is really on disk, or it would remove the last copy.
            if link_kind.is_none() {
                let mut kept_on_disk = false;
                for id in members.iter().filter(|id| !to_delete.contains(id)) {
                    if let Some(record) = files.get(*id)?
                        && self
                            .remover
                            .kept_copy_present(&record.path.to_native_path(), record.size_bytes)
                    {
                        kept_on_disk = true;
                        break;
                    }
                }
                if !kept_on_disk {
                    return Ok(Err(DeleteReject::DeleteAll));
                }
            }
            let keeper = if link_kind.is_some() {
                let keeper = best
                    .filter(|id| !to_delete.contains(id))
                    .or_else(|| members.iter().copied().find(|id| !to_delete.contains(id)));
                let Some(record) = keeper.map(|id| files.get(id)).transpose()?.flatten() else {
                    return Ok(Err(DeleteReject::UnknownMember));
                };
                let native = record.path.to_native_path();
                let metadata = std::fs::metadata(&native);
                if !metadata.is_ok_and(|meta| {
                    meta.is_file()
                        && i64::try_from(meta.len()).ok() == Some(record.size_bytes)
                        && fs_mtime_ns(&meta) == Some(record.mtime_ns)
                }) {
                    return Ok(Err(DeleteReject::FsUnsupported));
                }
                Some((record.id, native, record.size_bytes, record.mtime_ns))
            } else {
                None
            };
            Ok(Ok((
                targets,
                group.trust_level,
                group.non_transitive,
                best,
                keeper,
            )))
        });
        let (targets, trust, non_transitive, best, keeper) = match prepared {
            Ok(Ok(prepared)) => prepared,
            Ok(Err(reject)) => return delete_rejected(reject),
            Err(err) => return internal(&err),
        };

        if let (Some(kind), Some((_, keeper, _, _))) = (link_kind, keeper.as_ref()) {
            for (_, path, _, _) in &targets {
                let native = path.to_native_path();
                let probe = (|| {
                    let dir =
                        tempfile::tempdir_in(native.parent().unwrap_or(std::path::Path::new(".")))?;
                    self.remover
                        .create_link(&dir.path().join("probe"), keeper, kind)
                })();
                if let Err(error) = probe {
                    let reject = crate::delete::link_reject(&error, kind);
                    tracing::warn!(path = %crate::redact::redact_path(path.as_str()), error = %error, reject_code = reject.code_str(), "replacement link capability check failed before trashing");
                    return delete_rejected(reject);
                }
            }
        }

        let batch_remover = if link_kind.is_some() {
            match self.remover.begin_link_delete_batch() {
                Ok(remover) => remover,
                Err(error) => {
                    let mut params = ParamMap::new();
                    params.insert("error".to_owned(), error.to_string());
                    return delete_failed_with_code(
                        format!("휴지통 복구 준비 실패: {error}"),
                        Some("TRASH_PREPARE_FAILED".to_owned()),
                        params,
                    );
                }
            }
        } else {
            None
        };
        let file_ops: &dyn FileRemover = batch_remover.as_deref().unwrap_or(self.remover.as_ref());
        let prepared_at = started.elapsed();

        let now = unix_now();
        let pending_targets: Vec<(FileId, String)> = targets
            .iter()
            .map(|(id, path, _, _)| (*id, path.as_str().to_owned()))
            .collect();
        // The journal must be on disk before any original is staged.
        let pending = self.with_db_mut(|db| {
            db.durable_transaction(|conn| {
                let journal = DeleteJournalRepo::new(conn);
                let id = journal.record_pending(
                    group_id,
                    trust,
                    non_transitive,
                    keeper.as_ref().map(|(id, _, _, _)| *id).or(best),
                    journal_mode(mode),
                    &pending_targets,
                    now,
                )?;
                if let Some(kind) = link_kind {
                    journal.set_link_kind(id, journal_link_kind(kind))?;
                }
                Ok(id)
            })
        });
        let pending_batch_id = match pending {
            Ok(id) => id,
            Err(err) => return internal(&err),
        };
        let journaled_at = started.elapsed();

        let mut removed: Vec<FileId> = Vec::new();
        let mut removed_at = HashMap::new();
        let mut reclaimed: u64 = 0;
        let mut failures: Vec<String> = Vec::new();
        let mut trashed_count: usize = 0;
        let mut permanently_deleted_count: usize = 0;
        let mut already_absent_count: usize = 0;
        let mut link_failure = None;
        let mut recovery_pending = false;
        let mut undoable = false;
        for (id, path, size, mtime_ns) in &targets {
            if path_unsupported_for_delete(path.as_str()) {
                failures.push(format!(
                    "{path}: 지원하지 않는 경로(UNC/확장 경로)로 수동 확인이 필요합니다"
                ));
                continue;
            }
            let native = path.to_native_path();
            let target_absent = matches!(
                std::fs::symlink_metadata(&native),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            );
            let staged = if target_absent && link_kind.is_none() {
                None
            } else {
                match crate::delete::prepare_delete_stage(&native, pending_batch_id) {
                    Ok(path) => Some(path),
                    Err(error) => {
                        failures.push(format!("{path}: 삭제 스테이징 실패: {error}"));
                        continue;
                    }
                }
            };
            let removal = if let Some(staged) = staged.as_ref() {
                if link_kind.is_some() {
                    file_ops.trash_for_link_verified(&native, staged, *size, *mtime_ns)
                } else {
                    self.remover
                        .remove_verified(&native, staged, *size, *mtime_ns, true, mode)
                }
            } else {
                self.remover
                    .remove_missing(&native, mode)
                    .map_err(|source| crate::delete::VerifiedRemoveError {
                        kind: crate::delete::DeleteTargetError::MutationFailed,
                        recovered: true,
                        source,
                    })
            };
            match removal {
                Ok(outcome) => {
                    self.mark_disposed(pending_batch_id, *id);
                    if let Some(staged) = staged.as_ref() {
                        crate::delete::cleanup_delete_stage(staged);
                    }
                    if let (Some(kind), Some((_, keeper, keeper_size, keeper_mtime))) =
                        (link_kind, keeper.as_ref())
                    {
                        let link = if outcome == crate::delete::RemoveOutcome::Trashed {
                            file_ops.create_link_verified(
                                &native,
                                keeper,
                                kind,
                                *keeper_size,
                                *keeper_mtime,
                            )
                        } else {
                            Err(std::io::Error::other(
                                "replacement requires a recoverable trash item",
                            ))
                        };
                        if let Err(error) = link {
                            let reject = crate::delete::link_reject(&error, kind);
                            tracing::warn!(stage = "replace_with_link", path = %crate::redact::redact_path(path.as_str()), reject_code = reject.code_str(), error = %error, "link failed; restoring this file from trash");
                            link_failure = Some(reject);
                            let restore = RestoreIdentity::new(now, unix_now(), *size).map_or(
                                Ok(false),
                                |identity| {
                                    file_ops.restore_from_identified(&native, &native, identity)
                                },
                            );
                            match restore {
                                Ok(true) if native.exists() => {
                                    if let Some(staged) = staged.as_ref() {
                                        crate::delete::cleanup_delete_stage(staged);
                                    }
                                    failures.push(format!(
                                        "{path}: 링크 생성 실패, 원본을 복원했습니다"
                                    ));
                                    continue;
                                }
                                restored => {
                                    tracing::warn!(path = %crate::redact::redact_path(path.as_str()), result = ?restored, "trash restore failed; preserving recovery journal");
                                    failures.push(format!(
                                        "{path}: 링크 생성과 휴지통 복원 모두 실패했습니다. 실행 취소를 다시 시도하세요"
                                    ));
                                }
                            }
                        }
                    }
                    tracing::info!(
                        stage = "delete",
                        file = %crate::redact::redact_path(path.as_str()),
                        mode = ?mode,
                        outcome = ?outcome,
                        size_bytes = *size,
                        group_id = ?group_id,
                        "file removed (audit)",
                    );
                    match outcome {
                        crate::delete::RemoveOutcome::Trashed => {
                            trashed_count += 1;
                            undoable = true;
                        }
                        crate::delete::RemoveOutcome::TrashedWithoutUndo => trashed_count += 1,
                        crate::delete::RemoveOutcome::PermanentlyDeleted => {
                            permanently_deleted_count += 1;
                        }
                        crate::delete::RemoveOutcome::AlreadyAbsent => already_absent_count += 1,
                    }
                    removed.push(*id);
                    removed_at.insert(*id, unix_now());
                    reclaimed += u64::try_from(*size).unwrap_or(0);
                }
                Err(err) => {
                    recovery_pending |= !err.recovered;
                    if err.recovered
                        && let Some(staged) = staged.as_ref()
                    {
                        crate::delete::cleanup_delete_stage(staged);
                    }
                    if let Some(kind) = link_kind {
                        link_failure = Some(crate::delete::link_reject(&err.source, kind));
                        tracing::warn!(path = %crate::redact::redact_path(path.as_str()), error = %err.source, "native trash for link replacement failed; no fallback attempted");
                    }
                    failures.push(format!("{path}: {}: {}", err.kind.message(), err.source));
                }
            }
        }
        // Files that did leave disk are committed below even when another file could not be
        // put back; only a batch with nothing removed returns here with its journal intact.
        if recovery_pending && removed.is_empty() {
            return delete_failed_with_code(
                format!(
                    "삭제 중 복구할 수 없는 오류가 발생했습니다. 저널을 보존했습니다: {}",
                    failures.join("; ")
                ),
                Some("DELETE_RECOVERY_PENDING".to_owned()),
                ParamMap::new(),
            );
        }
        if removed.is_empty() {
            if let Err(error) = self.with_db_mut(|db| {
                db.transaction(|conn| DeleteJournalRepo::new(conn).remove(pending_batch_id))
            }) {
                tracing::warn!(
                    %error,
                    batch_id = pending_batch_id,
                    "could not drop the journal of a failed delete"
                );
            }
            if let Some(reject) = link_failure {
                return Reply::single(Response::Delete(DeleteResult {
                    ok: false,
                    removed_file_ids: Vec::new(),
                    reclaimed_bytes: 0,
                    detail: "링크 대체를 완료하지 못했습니다.".to_owned(),
                    batch_id: None,
                    reject_code: Some(reject.code_str().to_owned()),
                    code: Some("LINK_REPLACE_FAILED".to_owned()),
                    params: ParamMap::new(),
                }));
            }
            let mut params = ParamMap::new();
            params.insert("error".to_owned(), failures.join("; "));
            return delete_failed_with_code(
                format!("삭제 실패: {}", failures.join("; ")),
                Some("DELETE_FAILED".to_owned()),
                params,
            );
        }

        let removed_at_fs = started.elapsed();
        let removed_set: std::collections::BTreeSet<FileId> = removed.iter().copied().collect();
        let journaled = self.with_db_mut(|db| {
            db.transaction(|conn| {
                let files = FilesRepo::new(conn);
                let groups = DuplicateGroupsRepo::new(conn);
                let journal_files: Vec<(FileId, String, BatchFileRole)> = {
                    let mut out = Vec::new();
                    for id in groups.list_members(group_id)? {
                        if let Some(record) = files.get(id)? {
                            let role = if removed_set.contains(&id) {
                                BatchFileRole::Deleted
                            } else {
                                BatchFileRole::Survivor
                            };
                            let path = record.path.as_str().to_owned();
                            out.push((id, path, role));
                        }
                    }
                    out
                };
                for id in &removed {
                    files.mark_deleted(*id, removed_at.get(id).copied().unwrap_or(now))?;
                }
                let mut affected = remove_deleted_from_groups(conn, &removed, now)?;
                let groups_changed = !affected.is_empty();
                let survives = groups.has_at_least_two_members(group_id)?;
                if !survives && groups.get(group_id)?.is_some() {
                    groups.delete(group_id)?;
                    if !groups_changed {
                        SystemMetadataRepo::new(conn).bump_groups_revision()?;
                    }
                }
                affected.insert(group_id);
                let journal = DeleteJournalRepo::new(conn);
                // Unrecovered files keep the pending batch: their staged copies are keyed by
                // its id and the next reconcile settles them. The removed files commit as a
                // batch of their own.
                let commit_batch_id = if recovery_pending {
                    let id = journal.record_pending(
                        group_id,
                        trust,
                        non_transitive,
                        keeper.as_ref().map(|(id, _, _, _)| *id).or(best),
                        journal_mode(mode),
                        &[],
                        now,
                    )?;
                    if let Some(kind) = link_kind {
                        journal.set_link_kind(id, journal_link_kind(kind))?;
                    }
                    journal.retain_unrestored(pending_batch_id, &removed)?;
                    id
                } else {
                    pending_batch_id
                };
                journal
                    .finalize_committed(commit_batch_id, !survives, &journal_files)
                    .map(|()| (commit_batch_id, affected))
            })
        });
        let (batch_id, affected) = match journaled {
            Ok(journaled) => journaled,
            Err(err) => return internal(&err),
        };
        let committed_at = started.elapsed();

        self.refresh_best_copies_after_commit(now, &affected, batch_id);
        let best_at = started.elapsed();
        self.maybe_snapshot(batch_id);
        let span = |from: std::time::Duration, to: std::time::Duration| {
            to.saturating_sub(from).as_secs_f64() * 1e3
        };
        tracing::info!(
            stage = "delete_timing",
            group_id,
            files = targets.len(),
            affected_groups = affected.len(),
            prepare_ms = span(std::time::Duration::ZERO, prepared_at),
            journal_ms = span(prepared_at, journaled_at),
            fs_ms = span(journaled_at, removed_at_fs),
            commit_ms = span(removed_at_fs, committed_at),
            best_ms = span(committed_at, best_at),
            snapshot_ms = span(best_at, started.elapsed()),
            "delete timing"
        );

        // mode가 아니라 실제 RemoveOutcome 3종(Trashed/PermanentlyDeleted/
        // AlreadyAbsent)을 기준으로 문구를 만든다 — Trash 모드에서 파일이
        // 이미 없던 경우(AlreadyAbsent)를 "영구 삭제했습니다"로 오기술하면
        // 안 된다(실제로는 아무 삭제 동작도 하지 않았다).
        let mut parts: Vec<String> = Vec::new();
        if trashed_count > 0 {
            parts.push(format!("{trashed_count}개 파일을 휴지통으로 이동"));
        }
        if permanently_deleted_count > 0 {
            parts.push(format!("{permanently_deleted_count}개 파일을 영구 삭제"));
        }
        if already_absent_count > 0 {
            parts.push(format!(
                "{already_absent_count}개 파일은 이미 존재하지 않아 목록에서만 정리"
            ));
        }
        let mut base = format!("{}했습니다", parts.join(", "));
        if mode == DeleteMode::Trash && permanently_deleted_count > 0 {
            // 휴지통 이동을 요청했는데 remover가 실제로는 영구 삭제로
            // 처리한 경우(정상 경로에서는 발생하지 않지만, remover 구현이
            // 바뀌는 경우를 위해 방어) — 되돌릴 수 없었다는 걸 숨기지 않는다.
            base.push_str("(휴지통 이동 불가)");
        }
        base.push('.');
        if link_kind.is_some() && link_failure.is_none() {
            base.push_str(" 보존 파일을 가리키는 링크를 만들었습니다.");
        }
        let detail = if failures.is_empty() {
            base
        } else {
            format!("{base} ({}개 실패)", failures.len())
        };
        // 한국어 detail은 code를 모르는 클라이언트용 대체 문구다. 같은 사실을 params로 싣는다.
        let mut params = ParamMap::new();
        params.insert("undoable".to_owned(), undoable.to_string());
        let code = if link_failure.is_some() {
            "LINK_REPLACE_FAILED"
        } else {
            params.insert("trashed".to_owned(), trashed_count.to_string());
            params.insert(
                "permanently_deleted".to_owned(),
                permanently_deleted_count.to_string(),
            );
            params.insert(
                "already_absent".to_owned(),
                already_absent_count.to_string(),
            );
            params.insert("failed".to_owned(), failures.len().to_string());
            params.insert(
                "trash_unavailable".to_owned(),
                (mode == DeleteMode::Trash && permanently_deleted_count > 0).to_string(),
            );
            params.insert("link_created".to_owned(), link_kind.is_some().to_string());
            "DELETE_FILES_COMPLETED"
        };
        Reply::single(Response::Delete(DeleteResult {
            ok: link_failure.is_none(),
            removed_file_ids: removed.iter().map(|f| f.0).collect(),
            reclaimed_bytes: reclaimed,
            detail,
            batch_id: Some(batch_id),
            reject_code: link_failure.map(|reject| reject.code_str().to_owned()),
            code: Some(code.to_owned()),
            params,
        }))
    }

    pub(super) fn replace_with_link(
        &self,
        req: &DeleteRequest,
        kind: dupesift_ipc::LinkKind,
    ) -> Reply {
        self.delete_files_with_link(req, DeleteMode::Trash, Some(kind))
    }

    /// Re-picks best copies of the groups a committed delete touched. The files are already gone
    /// and the journal committed, so a failure here is logged and the delete result (removed files,
    /// batch id for undo) is still returned; an error reply would hide a delete that happened.
    fn refresh_best_copies_after_commit(&self, now: i64, affected: &BTreeSet<i64>, batch_id: i64) {
        if let Err(error) =
            self.with_db_mut(|db| assign_best_copies_for_groups(db, now, affected).map(|_| ()))
        {
            tracing::error!(%error, batch_id, "best-copy refresh after a committed delete failed");
        }
    }

    /// Records in the pending journal that `file_id` was disposed of, so a later reconcile may
    /// treat its vanished original as deleted. A failed write only leaves the file unsettled for
    /// reconcile (the safe side), so it is logged rather than failing the delete.
    fn mark_disposed(&self, batch_id: i64, file_id: FileId) {
        if let Err(error) = self.with_db_mut(|db| {
            db.transaction(|conn| {
                DeleteJournalRepo::new(conn).mark_disposed(batch_id, file_id, unix_now())
            })
        }) {
            tracing::warn!(%error, batch_id, file_id = file_id.0, "could not record a disposed delete target");
        }
    }

    /// Waits until no post-delete snapshot runs, at most `timeout`; true when idle.
    pub fn wait_post_delete_snapshots(&self, timeout: std::time::Duration) -> bool {
        self.snapshots.wait_idle(timeout)
    }

    /// Every `SNAPSHOT_EVERY_BATCHES` delete batches a snapshot of the index DB becomes due.
    /// A file DB is copied on a background thread through its own read-only connection, at most
    /// once per `min_interval` (default `SNAPSHOT_MIN_INTERVAL`); a due copy waits for the first
    /// delete after the interval and then holds every delete made meanwhile. The copy (VACUUM
    /// INTO) was 72% of a measured 257-group bulk delete, and on an HDD a background copy still
    /// competed with the trash moves, so the count of copies is what had to drop. The thread
    /// holds a work lease, so a reset waits for it.
    pub(super) fn maybe_snapshot(&self, batch_id: i64) {
        let Some(dir) = &self.backup_dir else {
            return;
        };
        let due_now = batch_id % SNAPSHOT_EVERY_BATCHES == 0;
        let begun = self.snapshots.try_begin(due_now);
        if !begun && !due_now {
            return;
        }
        let source = self.with_db(|db| {
            Ok(db
                .path()
                .map(std::path::Path::to_path_buf)
                .map(|path| (path, db.schema_version())))
        });
        if let Ok(Some((db_path, Ok(version)))) = source {
            if !begun {
                return;
            }
            let Some(lease) = self.throttle_control.work_barrier.enter() else {
                self.snapshots.finish_without_run();
                return;
            };
            BackgroundSnapshot::run(
                &self.snapshots,
                db_path,
                version,
                dir.clone(),
                lease,
                batch_id,
            );
            return;
        }
        if begun {
            self.snapshots.finish_without_run();
        }
        if !due_now {
            return;
        }
        let result = self.with_db(|db| crate::backup::snapshot_into(db, dir, unix_now()));
        match result {
            Ok(path) => {
                tracing::info!(path = %crate::redact::redact_fs_path(&path), batch_id, "post-delete index snapshot written");
            }
            Err(err) => {
                tracing::warn!(error = %err, batch_id, "post-delete index snapshot failed; continuing");
            }
        }
    }

    pub(super) fn undo_last_delete(&self, expected_batch_id: Option<i64>) -> Reply {
        self.undo_last_delete_with(expected_batch_id, &mut SharedRestore::default())
    }

    /// Undoes `batch_ids` newest first (the slice ends with the newest), stopping at the first
    /// reply that is not a successful undo. Each batch takes the same work barrier, journal lock
    /// and newest-batch check as a single undo; the native trash listing is read once and shared.
    pub(super) fn undo_batches(&self, batch_ids: &[i64]) -> Vec<Reply> {
        let mut shared = SharedRestore::default();
        let mut replies = Vec::new();
        for &batch_id in batch_ids.iter().rev() {
            let reply = {
                let Some(_work) = self.throttle_control.work_barrier.enter() else {
                    replies.push(super::reset_in_progress_reply());
                    break;
                };
                let mut journal = self
                    .journal_ops
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *journal = None;
                self.undo_last_delete_with(Some(batch_id), &mut shared)
            };
            let restored = matches!(&reply.0, Response::Undo(result) if result.ok);
            replies.push(reply);
            if !restored {
                break;
            }
        }
        replies
    }

    #[allow(clippy::too_many_lines)]
    fn undo_last_delete_with<'a>(
        &'a self,
        expected_batch_id: Option<i64>,
        shared: &mut SharedRestore<'a>,
    ) -> Reply {
        let now = unix_now();
        let batch = match self.with_db(|db| DeleteJournalRepo::new(db.conn()).last()) {
            // Undo is LIFO over one shared journal. A screen that names its batch must not
            // restore a newer delete made elsewhere, so refuse once its batch is no longer newest.
            Ok(Some(batch)) if expected_batch_id.is_some_and(|id| id != batch.id) => {
                return Reply::single(Response::Undo(UndoResult {
                    ok: false,
                    group_id: None,
                    restored_file_ids: Vec::new(),
                    missing_paths: Vec::new(),
                    detail: "이후에 다른 삭제가 있어 이 삭제를 되돌릴 수 없습니다.".to_owned(),
                    code: Some("UNDO_BATCH_SUPERSEDED".to_owned()),
                    params: ParamMap::new(),
                }));
            }
            Ok(Some(batch)) => batch,
            Ok(None) => {
                return Reply::single(Response::Undo(UndoResult {
                    ok: false,
                    group_id: None,
                    restored_file_ids: Vec::new(),
                    missing_paths: Vec::new(),
                    detail: "되돌릴 삭제 내역이 없습니다.".to_owned(),
                    code: Some("UNDO_NO_HISTORY".to_owned()),
                    params: ParamMap::new(),
                }));
            }
            Err(error) => return internal(&error),
        };

        if batch.mode == DeleteBatchMode::Permanent {
            return Reply::single(Response::Undo(UndoResult {
                ok: false,
                group_id: None,
                restored_file_ids: Vec::new(),
                missing_paths: Vec::new(),
                detail:
                    "가장 최근 삭제는 영구 삭제라 되돌릴 수 없습니다. 이전 삭제도 자동으로 되돌리지 않습니다."
                        .to_owned(),
                code: Some("UNDO_LATEST_IRREVERSIBLE".to_owned()),
                params: ParamMap::new(),
            }));
        }

        let list_started = std::time::Instant::now();
        let restore_batch = if batch.mode == DeleteBatchMode::Trash {
            if !shared.opened {
                match self.remover.begin_restore_batch() {
                    Ok(remover) => shared.batch = remover,
                    Err(error) => return internal(&error.into()),
                }
                shared.opened = true;
            }
            shared.batch.as_deref()
        } else {
            None
        };
        let timing = UndoTiming {
            batch_id: batch.id,
            started: list_started,
            list_ms: list_started.elapsed().as_secs_f64() * 1e3,
            files_done_ms: std::cell::Cell::new(0.0),
        };
        let file_ops: &dyn FileRemover = restore_batch.unwrap_or(self.remover.as_ref());
        let restore_group = match self.with_db(|db| {
            Ok(batch.kind == dupesift_db::repo::DeleteBatchKind::Group
                && !crate::rebuild_history::is_historic_group(db.conn(), batch.group_id)?)
        }) {
            Ok(value) => value,
            Err(error) => return internal(&error),
        };

        let mut restorable: Vec<FileId> = Vec::new();
        let mut missing: Vec<String> = Vec::new();
        let mut link_conflict = false;
        for file in &batch.files {
            if file.role != BatchFileRole::Deleted {
                continue;
            }
            let original = match self.with_db(|db| FilesRepo::new(db.conn()).get(file.file_id)) {
                Ok(Some(record)) => record,
                Ok(None) => {
                    missing.push(file.path.clone());
                    continue;
                }
                Err(error) => return internal(&error),
            };
            let native = original.path.to_native_path();
            let recovery_path =
                match crate::delete::delete_stage_path(&original.path.to_native_path(), batch.id) {
                    Ok(path) => path,
                    Err(error) => return internal(&error.into()),
                };
            let Some(deleted_at) = original.deleted_at else {
                missing.push(file.path.clone());
                continue;
            };
            let next_started_at = if deleted_at > batch.created_at {
                None
            } else {
                match self.with_db(|db| {
                    DeleteJournalRepo::new(db.conn())
                        .next_delete_started_at(batch.id, &original.path)
                }) {
                    Ok(value) => value,
                    Err(error) => return internal(&error),
                }
            };
            let Some(restore_identity) = RestoreIdentity::for_batch(
                batch.created_at,
                deleted_at,
                next_started_at,
                now,
                original.size_bytes,
            ) else {
                missing.push(file.path.clone());
                continue;
            };
            if let Some(link_kind) = batch.link_kind {
                let survivor = batch
                    .files
                    .iter()
                    .filter(|candidate| candidate.role == BatchFileRole::Survivor)
                    .min_by_key(|candidate| {
                        (
                            Some(candidate.file_id) != batch.best_file_id,
                            candidate.file_id,
                        )
                    });
                let Some(survivor) = survivor else {
                    missing.push(file.path.clone());
                    continue;
                };
                let survivor_path =
                    NormalizedPath::from_storage(survivor.path.clone()).to_native_path();
                let kind = ipc_link_kind(link_kind);
                match file_ops.restore_replacement_from_identified(
                    &recovery_path,
                    &native,
                    &survivor_path,
                    kind,
                    restore_identity,
                ) {
                    Ok(true) => {}
                    result => {
                        if let Err(ref error) = result
                            && matches!(
                                error.kind(),
                                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::InvalidData
                            )
                        {
                            link_conflict = true;
                        }
                        tracing::warn!(path = %crate::redact::redact_path(&file.path), result = ?result, "could not restore original; replacement preserved");
                        missing.push(file.path.clone());
                        continue;
                    }
                }
                crate::delete::cleanup_delete_stage(&recovery_path);
                restorable.push(file.file_id);
                continue;
            }
            // A file at the original path counts as the restored original only when its size and
            // mtime still match the record. A different file there must not inherit its groups.
            let original_matches =
                !recovery_path.exists() && file_matches_record(&native, &original);
            let restored_from_journal = if !original_matches && batch.mode == DeleteBatchMode::Trash
            {
                match file_ops.restore_from_identified(&recovery_path, &native, restore_identity) {
                    Ok(true) => true,
                    Ok(false) => false,
                    Err(error) => {
                        tracing::warn!(error = %error, path = %crate::redact::redact_path(original.path.as_str()), "could not restore delete target from trash");
                        false
                    }
                }
            } else {
                false
            };
            if original_matches || restored_from_journal {
                crate::delete::cleanup_delete_stage(&recovery_path);
                restorable.push(file.file_id);
            } else {
                missing.push(original.path.as_str().to_owned());
            }
        }

        timing
            .files_done_ms
            .set(list_started.elapsed().as_secs_f64() * 1e3);
        let undone = if restorable.is_empty() {
            Ok(Some((batch, Vec::new(), missing, restore_group)))
        } else {
            let restorable_set: std::collections::BTreeSet<FileId> =
                restorable.iter().copied().collect();
            self.with_db_mut(|db| {
                db.transaction(|conn| {
                    let files = FilesRepo::new(conn);
                    let groups = DuplicateGroupsRepo::new(conn);
                    if restore_group && groups.get(batch.group_id)?.is_none() {
                        groups.create_with_id(
                            batch.group_id,
                            batch.trust_level,
                            batch.non_transitive,
                            now,
                        )?;
                    }
                    for file in &batch.files {
                        match file.role {
                            BatchFileRole::Survivor if restore_group => {
                                groups.add_member_if_absent(batch.group_id, file.file_id)?;
                            }
                            BatchFileRole::Deleted if restorable_set.contains(&file.file_id) => {
                                files.clear_deleted(file.file_id)?;
                                if restore_group {
                                    groups.add_member_if_absent(batch.group_id, file.file_id)?;
                                }
                                RegroupQueueRepo::new(conn).mark(file.file_id, now)?;
                            }
                            BatchFileRole::Survivor | BatchFileRole::Deleted => {}
                        }
                    }
                    if batch.kind == dupesift_db::repo::DeleteBatchKind::Group
                        || batch.kind == dupesift_db::repo::DeleteBatchKind::Redownload
                    {
                        SystemMetadataRepo::new(conn).bump_groups_revision()?;
                    }
                    let journal = DeleteJournalRepo::new(conn);
                    if !missing.is_empty() {
                        journal.retain_unrestored(batch.id, &restorable)
                    } else if batch.kind == dupesift_db::repo::DeleteBatchKind::Redownload {
                        journal.mark_undone(batch.id, now)
                    } else {
                        journal.remove(batch.id)
                    }
                })?;
                // 복원 파일이 다시 들어간 그룹만 재선정한다(나머지 그룹은 구성원이 그대로다).
                assign_best_copies_for_changes(db, now, &restorable_set)?;
                Ok(Some((batch, restorable, missing, restore_group)))
            })
        };
        match undone {
            Err(err) => internal(&err),
            Ok(None) => Reply::single(Response::Undo(UndoResult {
                ok: false,
                group_id: None,
                restored_file_ids: Vec::new(),
                missing_paths: Vec::new(),
                detail: "되돌릴 삭제 내역이 없습니다.".to_owned(),
                code: Some("UNDO_NO_HISTORY".to_owned()),
                params: ParamMap::new(),
            })),
            Ok(Some((batch, restored, missing, restore_group))) if restored.is_empty() => {
                let code = if batch.link_kind.is_some() {
                    "UNDO_LINK_TRASH_UNRECOVERABLE"
                } else {
                    "UNDO_FILES_MISSING"
                };
                Reply::single(Response::Undo(UndoResult {
                    ok: false,
                    group_id: restore_group.then_some(batch.group_id),
                    restored_file_ids: Vec::new(),
                    missing_paths: missing,
                    detail: if batch.link_kind.is_some() {
                        if link_conflict {
                            "원래 경로가 변경되었거나 다른 파일이 있어 되돌리기에 실패했습니다. 기존 파일과 임시 백업을 보존했습니다."
                        } else {
                            "휴지통에서 원본을 복원할 수 없어 되돌리기를 거부했습니다. 원래 경로의 링크는 보존했습니다."
                        }
                    } else {
                        "복원할 파일이 디스크에 없습니다. 휴지통에서 파일을 먼저 복원한 뒤 다시 시도하세요."
                    }.to_owned(),
                    code: Some(code.to_owned()),
                    params: ParamMap::new(),
                }))
            }
            Ok(Some((batch, restored, missing, restore_group))) => {
                let (code, params) = if missing.is_empty() {
                    let mut p = ParamMap::new();
                    p.insert("count".to_owned(), restored.len().to_string());
                    (Some("UNDO_RESTORED_ALL".to_owned()), p)
                } else if batch.link_kind.is_some() {
                    let mut p = ParamMap::new();
                    p.insert("count".to_owned(), restored.len().to_string());
                    (Some("UNDO_RESTORED_SOME_LINK_KEPT".to_owned()), p)
                } else {
                    let mut p = ParamMap::new();
                    p.insert("restored".to_owned(), restored.len().to_string());
                    p.insert("skipped".to_owned(), missing.len().to_string());
                    (Some("UNDO_RESTORED_SOME_SKIPPED".to_owned()), p)
                };
                let detail = if missing.is_empty() {
                    format!("{}개 파일을 복원했습니다.", restored.len())
                } else if batch.link_kind.is_some() {
                    if link_conflict {
                        format!(
                            "{}개 파일을 복원했습니다. 일부 경로는 변경되었거나 다른 파일이 있어 되돌리지 않고 기존 파일과 임시 백업을 보존했습니다.",
                            restored.len()
                        )
                    } else {
                        format!(
                            "{}개 파일을 복원했습니다. 일부 원본은 휴지통에서 복원할 수 없어 해당 경로의 링크를 보존했습니다.",
                            restored.len()
                        )
                    }
                } else {
                    format!(
                        "{}개 파일을 복원했습니다. ({}개는 디스크에 없어 건너뜀)",
                        restored.len(),
                        missing.len()
                    )
                };
                Reply::single(Response::Undo(UndoResult {
                    ok: missing.is_empty(),
                    group_id: restore_group.then_some(batch.group_id),
                    restored_file_ids: restored.iter().map(|f| f.0).collect(),
                    missing_paths: missing,
                    detail,
                    code,
                    params,
                }))
            }
        }
    }
}

pub(super) fn journal_mode(mode: DeleteMode) -> DeleteBatchMode {
    match mode {
        DeleteMode::Trash => DeleteBatchMode::Trash,
        DeleteMode::Permanent => DeleteBatchMode::Permanent,
    }
}

/// Whether the file at the original path is the deleted original, put back outside dupesift.
/// Size and mtime are not enough: a different file can carry both. It must be a regular file
/// (a link is never followed), keep the recorded inode where one was recorded, and match a
/// recorded content hash: the sampled quick hash when its version is current, else the full hash.
/// With no hash on record there is no content evidence, and the journal keeps the entry.
fn file_matches_record(path: &std::path::Path, record: &dupesift_db::repo::FileRecord) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    let Ok(size) = u64::try_from(record.size_bytes) else {
        return false;
    };
    if !meta.is_file() || meta.len() != size || fs_mtime_ns(&meta) != Some(record.mtime_ns) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if record
            .inode
            .is_some_and(|inode| u64::try_from(inode).ok() != Some(meta.ino()))
        {
            return false;
        }
    }
    let quick = record
        .quick_hash
        .filter(|_| record.quick_hash_version == Some(dupesift_fingerprint::QUICK_HASH_VERSION));
    if let Some(expected) = quick {
        return dupesift_fingerprint::content_hash::quick_hash_file(path, size, || false, |_| {})
            .is_ok_and(|actual| actual == expected);
    }
    record.content_hash.is_some_and(|expected| {
        dupesift_fingerprint::content_hash::hash_file(path).is_ok_and(|actual| actual == expected)
    })
}

fn journal_link_kind(kind: dupesift_ipc::LinkKind) -> dupesift_db::repo::DeleteBatchLinkKind {
    match kind {
        dupesift_ipc::LinkKind::Hard => dupesift_db::repo::DeleteBatchLinkKind::Hard,
        dupesift_ipc::LinkKind::Symbolic => dupesift_db::repo::DeleteBatchLinkKind::Symbolic,
    }
}

fn ipc_link_kind(kind: dupesift_db::repo::DeleteBatchLinkKind) -> dupesift_ipc::LinkKind {
    match kind {
        dupesift_db::repo::DeleteBatchLinkKind::Hard => dupesift_ipc::LinkKind::Hard,
        dupesift_db::repo::DeleteBatchLinkKind::Symbolic => dupesift_ipc::LinkKind::Symbolic,
    }
}

/// Settles every pending delete batch. A batch that cannot be settled now (offline volume,
/// occupied recovery path, unreadable link) keeps its journal and does not stop the others or
/// the best-copy reassignment; the first such error is returned after all batches ran.
pub fn reconcile_pending_deletes(db: &mut Database, now: i64) -> Result<usize> {
    let pending = DeleteJournalRepo::new(db.conn()).list_pending()?;
    let mut finalized = 0usize;
    let mut affected_groups = BTreeSet::new();
    let mut first_error = None;
    for batch in pending {
        match reconcile_pending_batch(db, &batch, now) {
            Ok(Some(batch_affected)) => {
                affected_groups.extend(batch_affected);
                finalized += 1;
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(batch_id = batch.id, %error, "pending delete batch left for a later reconcile");
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    if finalized > 0 {
        assign_best_copies_for_groups(db, now, &affected_groups)?;
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(finalized),
    }
}

/// Returns the groups a finalized batch changed, or `None` when the batch was rolled back.
#[allow(clippy::too_many_lines)]
fn reconcile_pending_batch(
    db: &mut Database,
    batch: &dupesift_db::repo::DeleteBatch,
    now: i64,
) -> Result<Option<BTreeSet<i64>>> {
    let keeper = if batch.link_kind.is_some() {
        let members = DuplicateGroupsRepo::new(db.conn()).list_members(batch.group_id)?;
        let selected: BTreeSet<_> = batch.files.iter().map(|file| file.file_id).collect();
        let keeper = batch
            .best_file_id
            .filter(|id| !selected.contains(id))
            .or_else(|| members.into_iter().find(|id| !selected.contains(id)));
        keeper
            .map(|id| FilesRepo::new(db.conn()).get(id))
            .transpose()?
            .flatten()
            .map(|file| file.path.to_native_path())
    } else {
        None
    };
    let disposed = DeleteJournalRepo::new(db.conn()).disposed_files(batch.id)?;
    let mut unsettled: Vec<FileId> = Vec::new();
    let mut absent = Vec::new();
    let mut stages = Vec::new();
    for file in batch
        .files
        .iter()
        .filter(|file| file.role == BatchFileRole::Deleted)
    {
        let Some(record) = FilesRepo::new(db.conn()).get(file.file_id)? else {
            continue;
        };
        let original = record.path.to_native_path();
        let recovery = crate::delete::delete_stage_path(&original, batch.id)?;
        let original_present = original.try_exists()?;
        if recovery != original && recovery.try_exists()? {
            if original_present {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "delete recovery target is occupied; preserving pending journal",
                )
                .into());
            }
            crate::delete::restore_staged_without_overwrite(&recovery, &original)?;
            crate::delete::cleanup_delete_stage(&recovery);
            continue;
        }
        // A present original may be the replacement link. A lookup that fails (or a keeper
        // that cannot be found) cannot tell the two apart, so the journal must survive it.
        let replacement_present = match (batch.link_kind, original_present) {
            (Some(kind), true) => {
                let keeper = keeper.as_ref().ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "link replacement keeper is unknown; preserving pending journal",
                    )
                })?;
                crate::delete::link_targets(&original, keeper, ipc_link_kind(kind))?
            }
            _ => false,
        };
        if !original_present {
            // A disconnected volume can hide both the original and the staged copy.
            // Only infer deletion while the containing directory is accessible.
            let parent = original.parent().ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing delete parent")
            })?;
            if !std::fs::metadata(parent)?.is_dir() {
                return Err(std::io::Error::from(std::io::ErrorKind::NotADirectory).into());
            }
            // A readable parent is still not proof: on a pooled share (Unraid shfs) the parent
            // lists from another disk while the disk holding the original and its staged copy
            // is offline. Without a recorded disposal the file stays pending.
            if !disposed.contains(&file.file_id) {
                unsettled.push(file.file_id);
                continue;
            }
        }
        if !original_present || replacement_present {
            absent.push((file.file_id, file.path.clone()));
        }
        stages.push(recovery);
    }
    // Files settled now leave this batch; unsettled ones keep its id (their staged copies are
    // keyed by it) and absent ones commit under a batch of their own.
    let settled: Vec<FileId> = batch
        .files
        .iter()
        .filter(|file| file.role == BatchFileRole::Deleted && !unsettled.contains(&file.file_id))
        .map(|file| file.file_id)
        .collect();
    if absent.is_empty() {
        db.transaction(|conn| {
            let journal = DeleteJournalRepo::new(conn);
            if unsettled.is_empty() {
                journal.remove(batch.id)
            } else {
                journal.retain_unrestored(batch.id, &settled)
            }
        })?;
        cleanup_delete_stages(&stages);
        if !unsettled.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "delete target vanished without a recorded disposal; preserving pending journal",
            )
            .into());
        }
        return Ok(None);
    }
    if !unsettled.is_empty() {
        tracing::warn!(
            batch_id = batch.id,
            unsettled = unsettled.len(),
            "delete targets vanished without a recorded disposal; keeping them pending"
        );
    }
    let deleted: Vec<_> = absent.iter().map(|(id, _)| *id).collect();
    let batch_affected = db.transaction(|conn| {
        let files = FilesRepo::new(conn);
        let journal = DeleteJournalRepo::new(conn);
        let commit_batch_id = if unsettled.is_empty() {
            batch.id
        } else {
            let id = if batch.kind == dupesift_db::repo::DeleteBatchKind::Redownload {
                journal.record_redownload_pending(batch.mode, &[], batch.created_at)?
            } else {
                journal.record_pending(
                    batch.group_id,
                    batch.trust_level,
                    batch.non_transitive,
                    batch.best_file_id,
                    batch.mode,
                    &[],
                    batch.created_at,
                )?
            };
            if let Some(kind) = batch.link_kind {
                journal.set_link_kind(id, kind)?;
            }
            journal.retain_unrestored(batch.id, &settled)?;
            id
        };
        if batch.kind == dupesift_db::repo::DeleteBatchKind::Redownload {
            let affected = remove_deleted_from_groups(conn, &deleted, now)?;
            bump_revision_for_redownload_list(conn, &affected)?;
            for &id in &deleted {
                files.mark_deleted(id, now)?;
            }
            let entries: Vec<_> = absent
                .iter()
                .map(|(id, path)| (*id, path.clone(), BatchFileRole::Deleted))
                .collect();
            return journal
                .finalize_committed(commit_batch_id, true, &entries)
                .map(|()| affected);
        }
        let groups = DuplicateGroupsRepo::new(conn);
        let absent_set: BTreeSet<_> = deleted.iter().copied().collect();
        let survivors: Vec<FileId> = groups
            .list_members(batch.group_id)?
            .into_iter()
            .filter(|id| !absent_set.contains(id))
            .collect();
        let mut journal_files: Vec<(FileId, String, BatchFileRole)> = absent
            .iter()
            .map(|(id, path)| (*id, path.clone(), BatchFileRole::Deleted))
            .collect();
        for id in &survivors {
            if let Some(record) = files.get(*id)? {
                journal_files.push((
                    *id,
                    record.path.as_str().to_owned(),
                    BatchFileRole::Survivor,
                ));
            }
        }
        for &id in &deleted {
            files.mark_deleted(id, now)?;
        }
        let mut affected = remove_deleted_from_groups(conn, &deleted, now)?;
        let groups_changed = !affected.is_empty();
        let group_dropped = survivors.len() < 2;
        if group_dropped && groups.get(batch.group_id)?.is_some() {
            groups.delete(batch.group_id)?;
            if !groups_changed {
                SystemMetadataRepo::new(conn).bump_groups_revision()?;
            }
        }
        affected.insert(batch.group_id);
        journal
            .finalize_committed(commit_batch_id, group_dropped, &journal_files)
            .map(|()| affected)
    })?;
    cleanup_delete_stages(&stages);
    Ok(Some(batch_affected))
}

/// Removes the batch's staging directories once the journal no longer needs them. Only empty
/// directories go (`cleanup_delete_stage` keeps any that still hold a file).
fn cleanup_delete_stages(stages: &[std::path::PathBuf]) {
    for stage in stages {
        crate::delete::cleanup_delete_stage(stage);
    }
}

/// near(`VERY_LIKELY`, `non_transitive = 0`) 그룹에서 파일이 빠질 때 남은 구성원을 재매칭 큐에
/// 올린다. 다리 파일이 이 그룹에만 배정되어 있었더라도, 상대가 삭제·변경된 뒤 다음 증분 매칭에서
/// 기존 `near_index`와 지문만으로(새 디코드 없이) 다른 직접 일치 상대와 다시 묶일 수 있어야 한다.
pub(crate) fn queue_near_survivors_for_regroup(
    groups: &DuplicateGroupsRepo<'_>,
    regroup: &RegroupQueueRepo<'_>,
    group: &dupesift_db::repo::DuplicateGroup,
    removed: FileId,
    now: i64,
) -> Result<()> {
    if group.trust_level == dupesift_db::repo::TrustLevel::VeryLikely && !group.non_transitive {
        for survivor in groups.list_members(group.id)? {
            if survivor != removed {
                regroup.mark(survivor, now)?;
            }
        }
    }
    Ok(())
}

/// 지운 파일을 모든 그룹에서 빼고, 구성원이 바뀐 그룹 ID를 돌려준다(보관 추천 재선정 대상).
pub(crate) fn remove_deleted_from_groups(
    conn: &rusqlite::Connection,
    ids: &[FileId],
    now: i64,
) -> Result<BTreeSet<i64>> {
    let groups = DuplicateGroupsRepo::new(conn);
    let regroup = RegroupQueueRepo::new(conn);
    let mut affected_groups = BTreeSet::new();
    for &id in ids {
        regroup.mark(id, now)?;
        for group in groups.find_groups_containing(id)? {
            queue_near_survivors_for_regroup(&groups, &regroup, &group, id, now)?;
            groups.remove_member(group.id, id)?;
            affected_groups.insert(group.id);
        }
    }
    for &group_id in &affected_groups {
        if !groups.has_at_least_two_members(group_id)? {
            groups.delete(group_id)?;
        }
    }
    if !affected_groups.is_empty() {
        SystemMetadataRepo::new(conn).bump_groups_revision()?;
    }
    Ok(affected_groups)
}

/// 재다운로드 목록(대시보드 배너·`/redownloads`)은 `groups_revision` 변화로 다시 읽는다. 그룹에 없는
/// 재다운로드 파일을 지우면 `remove_deleted_from_groups`가 올리지 않으므로 여기서 올린다(실행 취소와 같다).
fn bump_revision_for_redownload_list(
    conn: &rusqlite::Connection,
    affected_groups: &BTreeSet<i64>,
) -> Result<()> {
    if affected_groups.is_empty() {
        SystemMetadataRepo::new(conn).bump_groups_revision()?;
    }
    Ok(())
}

pub(super) fn delete_rejected(reject: DeleteReject) -> Reply {
    Reply::single(Response::Delete(DeleteResult {
        ok: false,
        removed_file_ids: Vec::new(),
        reclaimed_bytes: 0,
        detail: String::new(),
        batch_id: None,
        reject_code: Some(reject.code_str().to_owned()),
        code: Some(reject.code_str().to_owned()),
        params: ParamMap::new(),
    }))
}

pub(super) fn delete_failed_with_code(
    detail: String,
    code: Option<String>,
    params: ParamMap,
) -> Reply {
    Reply::single(Response::Delete(DeleteResult {
        ok: false,
        removed_file_ids: Vec::new(),
        reclaimed_bytes: 0,
        detail,
        batch_id: None,
        reject_code: None,
        code,
        params,
    }))
}

/// The restore remover of one undo call, opened (and the native trash listed) on the first
/// trash batch and reused by the later batches of the same call.
#[derive(Default)]
pub(super) struct SharedRestore<'a> {
    opened: bool,
    batch: Option<Box<dyn FileRemover + 'a>>,
}

/// Logs how one undo split between loading the native trash listing and the rest.
struct UndoTiming {
    batch_id: i64,
    started: std::time::Instant,
    list_ms: f64,
    files_done_ms: std::cell::Cell<f64>,
}

impl Drop for UndoTiming {
    fn drop(&mut self) {
        tracing::info!(
            stage = "undo_timing",
            batch_id = self.batch_id,
            list_ms = self.list_ms,
            files_ms = self.files_done_ms.get() - self.list_ms,
            total_ms = self.started.elapsed().as_secs_f64() * 1e3,
            "undo timing"
        );
    }
}

/// Minimum time between two post-delete snapshot starts. One bulk delete of hundreds of groups
/// then makes one copy instead of one per ten groups.
pub(crate) const SNAPSHOT_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_secs(300);

/// One background post-delete snapshot at a time, started at most once per `min_interval`.
/// A snapshot that falls due meanwhile stays due and is taken by a later delete, or by the
/// running thread when it finishes after the interval; that copy holds the newer state.
pub(crate) struct BackgroundSnapshot {
    state: std::sync::Mutex<SnapshotState>,
    idle: std::sync::Condvar,
}

#[derive(Default)]
struct SnapshotState {
    running: bool,
    due: bool,
    last_started: Option<std::time::Instant>,
    previous_started: Option<std::time::Instant>,
    min_interval: std::time::Duration,
}

impl Default for BackgroundSnapshot {
    fn default() -> Self {
        Self::with_min_interval(SNAPSHOT_MIN_INTERVAL)
    }
}

impl SnapshotState {
    fn take_due(&mut self) -> bool {
        let interval_passed = self
            .last_started
            .is_none_or(|started| started.elapsed() >= self.min_interval);
        if !self.due || !interval_passed {
            return false;
        }
        self.due = false;
        self.previous_started = self.last_started;
        self.last_started = Some(std::time::Instant::now());
        true
    }
}

impl BackgroundSnapshot {
    pub(crate) fn with_min_interval(min_interval: std::time::Duration) -> Self {
        Self {
            state: std::sync::Mutex::new(SnapshotState {
                min_interval,
                ..SnapshotState::default()
            }),
            idle: std::sync::Condvar::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SnapshotState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Records a due snapshot and claims the runner when one may start now.
    fn try_begin(&self, due_now: bool) -> bool {
        let mut state = self.lock();
        state.due |= due_now;
        if state.running || !state.take_due() {
            return false;
        }
        state.running = true;
        true
    }

    /// Releases a claim that could not run; the snapshot stays due.
    fn finish_without_run(&self) {
        let mut state = self.lock();
        state.running = false;
        state.due = true;
        state.last_started = state.previous_started;
        self.idle.notify_all();
    }

    fn run(
        this: &std::sync::Arc<Self>,
        db_path: std::path::PathBuf,
        version: u32,
        dir: std::path::PathBuf,
        lease: crate::work_barrier::WorkLease,
        batch_id: i64,
    ) {
        let runner = std::sync::Arc::clone(this);
        let spawned = std::thread::Builder::new()
            .name("post-delete-snapshot".to_owned())
            .spawn(move || {
                let _lease = lease;
                loop {
                    match crate::backup::snapshot_file_into(&db_path, version, &dir, unix_now()) {
                        Ok(path) => tracing::info!(path = %crate::redact::redact_fs_path(&path), batch_id, "post-delete index snapshot written"),
                        Err(err) => tracing::warn!(error = %err, batch_id, "post-delete index snapshot failed; continuing"),
                    }
                    let mut state = runner.lock();
                    if state.take_due() {
                        continue;
                    }
                    state.running = false;
                    runner.idle.notify_all();
                    break;
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, batch_id, "could not start the post-delete snapshot thread");
            this.finish_without_run();
        }
    }

    /// Blocks until no snapshot runs, at most `timeout`. Returns whether it became idle.
    pub(crate) fn wait_idle(&self, timeout: std::time::Duration) -> bool {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (state, _) = self
            .idle
            .wait_timeout_while(state, timeout, |state| state.running)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !state.running
    }
}
