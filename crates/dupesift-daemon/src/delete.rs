use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use dupesift_core::types::{FileId, NormalizedPath};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteMode {
    Trash,
    Permanent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveOutcome {
    Trashed,
    /// Moved to the fallback `.Recycle.Bin`. Undo reads only the OS trash, so this is not undoable.
    TrashedWithoutUndo,
    PermanentlyDeleted,
    AlreadyAbsent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteReject {
    NoneSelected,
    UnknownMember,
    DeleteAll,
    BestUnconfirmed,
    CrossVolume,
    SymlinkPrivilege,
    FsUnsupported,
}

impl DeleteReject {
    #[must_use]
    pub fn code_str(self) -> &'static str {
        match self {
            Self::NoneSelected => "NONE_SELECTED",
            Self::UnknownMember => "UNKNOWN_MEMBER",
            Self::DeleteAll => "DELETE_ALL",
            Self::BestUnconfirmed => "BEST_UNCONFIRMED",
            Self::CrossVolume => "CROSS_VOLUME",
            Self::SymlinkPrivilege => "SYMLINK_PRIVILEGE",
            Self::FsUnsupported => "FS_UNSUPPORTED",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreIdentity {
    pub deletion_started_at: i64,
    pub deletion_completed_at: i64,
    pub size_bytes: u64,
}

impl RestoreIdentity {
    #[must_use]
    pub fn for_batch(
        deletion_started_at: i64,
        deleted_at: i64,
        next_delete_started_at: Option<i64>,
        now: i64,
        size_bytes: i64,
    ) -> Option<Self> {
        let deletion_completed_at = if deleted_at > deletion_started_at {
            deleted_at
        } else {
            next_delete_started_at.map_or(now, |started_at| started_at.saturating_sub(1))
        };
        Self::new(deletion_started_at, deletion_completed_at, size_bytes)
    }

    #[must_use]
    pub fn new(
        deletion_started_at: i64,
        deletion_completed_at: i64,
        size_bytes: i64,
    ) -> Option<Self> {
        if deletion_completed_at < deletion_started_at {
            return None;
        }
        Some(Self {
            deletion_started_at,
            deletion_completed_at,
            size_bytes: u64::try_from(size_bytes).ok()?,
        })
    }
}

pub(crate) fn plan_deletion(
    members: &[FileId],
    best: Option<FileId>,
    selected: &[FileId],
    confirm_best: bool,
) -> Result<Vec<FileId>, DeleteReject> {
    if selected.is_empty() {
        return Err(DeleteReject::NoneSelected);
    }
    let member_set: BTreeSet<FileId> = members.iter().copied().collect();
    let mut seen: BTreeSet<FileId> = BTreeSet::new();
    let mut to_delete: Vec<FileId> = Vec::new();
    for &id in selected {
        if !member_set.contains(&id) {
            return Err(DeleteReject::UnknownMember);
        }
        if seen.insert(id) {
            to_delete.push(id);
        }
    }
    if to_delete.len() >= member_set.len() {
        return Err(DeleteReject::DeleteAll);
    }
    if let Some(best) = best
        && to_delete.contains(&best)
        && !confirm_best
    {
        return Err(DeleteReject::BestUnconfirmed);
    }
    Ok(to_delete)
}

pub trait FileRemover: Send + Sync {
    fn remove(&self, path: &Path, mode: DeleteMode) -> std::io::Result<RemoveOutcome>;

    fn stage_for_delete(&self, path: &Path, staged: &Path) -> io::Result<()> {
        rename_without_overwrite(path, staged)
    }

    fn remove_missing(&self, path: &Path, mode: DeleteMode) -> io::Result<RemoveOutcome> {
        self.remove(path, mode)
    }

    /// Whether a copy the delete keeps is a regular file of the indexed size on disk. A volume
    /// that missed watcher events can keep a vanished file active in the DB; an ordinary delete
    /// must not remove the last real copy on that belief. Any lookup error counts as absent.
    fn kept_copy_present(&self, path: &Path, expected_size: i64) -> bool {
        fs::metadata(path).is_ok_and(|meta| {
            meta.is_file() && i64::try_from(meta.len()).ok() == Some(expected_size)
        })
    }

    fn remove_verified(
        &self,
        path: &Path,
        staged: &Path,
        expected_size: i64,
        expected_mtime_ns: i64,
        allow_missing: bool,
        mode: DeleteMode,
    ) -> std::result::Result<RemoveOutcome, VerifiedRemoveError> {
        remove_verified_with(
            self,
            path,
            staged,
            expected_size,
            expected_mtime_ns,
            allow_missing,
            mode,
            false,
        )
    }

    fn begin_link_delete_batch(&self) -> io::Result<Option<Box<dyn FileRemover + '_>>> {
        Ok(None)
    }

    fn begin_restore_batch(&self) -> io::Result<Option<Box<dyn FileRemover + '_>>> {
        Ok(None)
    }

    fn trash_for_link(&self, path: &Path) -> io::Result<RemoveOutcome> {
        self.remove(path, DeleteMode::Trash)
    }

    fn trash_for_link_verified(
        &self,
        path: &Path,
        staged: &Path,
        expected_size: i64,
        expected_mtime_ns: i64,
    ) -> std::result::Result<RemoveOutcome, VerifiedRemoveError> {
        remove_verified_with(
            self,
            path,
            staged,
            expected_size,
            expected_mtime_ns,
            false,
            DeleteMode::Trash,
            true,
        )
    }

    fn restore(&self, _path: &Path) -> std::io::Result<bool> {
        Ok(false)
    }

    fn restore_identified(&self, path: &Path, _identity: RestoreIdentity) -> io::Result<bool> {
        self.restore(path)
    }

    fn restore_from(&self, source: &Path, destination: &Path) -> io::Result<bool> {
        if source != destination && source.exists() {
            restore_staged_without_overwrite(source, destination)?;
            return Ok(destination.exists());
        }
        if source == destination {
            return self.restore(destination);
        }
        if !self.restore(destination)? {
            return Ok(false);
        }
        Ok(destination.exists())
    }

    fn restore_from_identified(
        &self,
        source: &Path,
        destination: &Path,
        identity: RestoreIdentity,
    ) -> io::Result<bool> {
        if source != destination && source.exists() {
            restore_staged_without_overwrite(source, destination)?;
            return Ok(destination.exists());
        }
        if source == destination {
            return self.restore_identified(destination, identity);
        }
        if !self.restore_identified(destination, identity)? {
            return Ok(false);
        }
        Ok(destination.exists())
    }

    fn create_link(
        &self,
        path: &Path,
        survivor: &Path,
        kind: dupesift_ipc::LinkKind,
    ) -> io::Result<()> {
        create_file_link(path, survivor, kind)
    }

    fn create_link_verified(
        &self,
        path: &Path,
        survivor: &Path,
        kind: dupesift_ipc::LinkKind,
        expected_size: i64,
        expected_mtime_ns: i64,
    ) -> io::Result<()> {
        let identity = same_file::Handle::from_path(survivor)?;
        let metadata = fs::metadata(survivor)?;
        if i64::try_from(metadata.len()).unwrap_or(i64::MAX) != expected_size
            || metadata_mtime_ns(&metadata) != Some(expected_mtime_ns)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "link keeper changed before replacement",
            ));
        }
        self.create_link(path, survivor, kind)?;
        // On a mismatch, remove `path` only while it is still the link made here: an external
        // program may have put its own file there since, and that file must stay.
        let created = match same_file::Handle::from_path(path) {
            Ok(handle) => handle,
            Err(error) => {
                if created_link_is_ours(path, survivor, kind) {
                    let _ = fs::remove_file(path);
                }
                return Err(error);
            }
        };
        if identity != created {
            if !created_link_is_ours(path, survivor, kind) {
                return Err(io::Error::other(
                    "replacement path changed after linking; left in place",
                ));
            }
            if fs::remove_file(path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "link keeper changed during replacement",
                ));
            }
            return Err(io::Error::other(
                "changed link keeper; replacement cleanup failed",
            ));
        }
        Ok(())
    }

    fn stage_replacement_for_undo(&self, path: &Path, backup: &Path) -> io::Result<()> {
        fs::rename(path, backup)
    }

    fn rollback_replacement_backup(&self, backup: &Path, destination: &Path) -> io::Result<()> {
        restore_staged_without_overwrite(backup, destination)
    }

    fn restore_replacement(
        &self,
        path: &Path,
        survivor: &Path,
        kind: dupesift_ipc::LinkKind,
    ) -> io::Result<bool> {
        self.restore_replacement_from(path, path, survivor, kind)
    }

    fn restore_replacement_from(
        &self,
        recovery_source: &Path,
        path: &Path,
        survivor: &Path,
        kind: dupesift_ipc::LinkKind,
    ) -> io::Result<bool> {
        self.restore_replacement_from_impl(recovery_source, path, survivor, kind, None)
    }

    fn restore_replacement_from_identified(
        &self,
        recovery_source: &Path,
        path: &Path,
        survivor: &Path,
        kind: dupesift_ipc::LinkKind,
        identity: RestoreIdentity,
    ) -> io::Result<bool> {
        self.restore_replacement_from_impl(recovery_source, path, survivor, kind, Some(identity))
    }

    fn restore_replacement_from_impl(
        &self,
        recovery_source: &Path,
        path: &Path,
        survivor: &Path,
        kind: dupesift_ipc::LinkKind,
        identity: Option<RestoreIdentity>,
    ) -> io::Result<bool> {
        match fs::symlink_metadata(path) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return match identity {
                    Some(identity) => self.restore_from_identified(recovery_source, path, identity),
                    None => self.restore_from(recovery_source, path),
                };
            }
            Err(error) => return Err(error),
        }
        let Some(before_identity) = ReplacementIdentity::capture(path, survivor, kind)? else {
            return Ok(false);
        };
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        // Keep the actual link until trash restoration succeeds, including on unsupported platforms.
        let backup_dir = tempfile::tempdir_in(parent)?;
        let backup = backup_dir.path().join("replacement");
        self.stage_replacement_for_undo(path, &backup)?;

        let verified = before_identity.matches_moved(&backup, Some(parent), survivor, kind);
        // Release any OS file handle held by `before_identity` before rolling back or dropping `backup_dir`.
        drop(before_identity);
        match verified {
            Ok(true) => {}
            Ok(false) => {
                if let Err(rollback_err) = self.rollback_replacement_backup(&backup, path) {
                    let retained = backup_dir.keep();
                    tracing::warn!(
                        error = %rollback_err,
                        backup = %crate::redact::redact_fs_path(&retained),
                        "replacement identity mismatch and could not restore moved file without overwrite; backup retained"
                    );
                    return Err(if rollback_err.kind() == io::ErrorKind::AlreadyExists {
                        io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            "replacement target changed during undo and destination is occupied; moved file retained",
                        )
                    } else {
                        rollback_err
                    });
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "replacement target changed during undo; moved file restored",
                ));
            }
            Err(verify_err) => {
                if let Err(rollback_err) = self.rollback_replacement_backup(&backup, path) {
                    let retained = backup_dir.keep();
                    tracing::warn!(
                        verify_error = %verify_err,
                        rollback_error = %rollback_err,
                        backup = %crate::redact::redact_fs_path(&retained),
                        "could not verify moved replacement and could not restore it without overwrite; backup retained"
                    );
                    return Err(rollback_err);
                }
                return Err(verify_err);
            }
        }

        let restored = match identity {
            Some(identity) => self.restore_from_identified(recovery_source, path, identity),
            None => self.restore_from(recovery_source, path),
        };
        match restored {
            Ok(true) if path.exists() => Ok(true),
            result => {
                if let Err(error) = self.rollback_replacement_backup(&backup, path) {
                    let retained = backup_dir.keep();
                    tracing::warn!(
                        error = %error,
                        backup = %crate::redact::redact_fs_path(&retained),
                        "could not put replacement link back without overwrite; backup retained"
                    );
                    return Err(if error.kind() == io::ErrorKind::AlreadyExists {
                        io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            "restore destination is occupied; replacement backup retained",
                        )
                    } else {
                        error
                    });
                }
                result.map(|_| false)
            }
        }
    }
}

#[derive(Debug)]
pub struct VerifiedRemoveError {
    pub kind: DeleteTargetError,
    pub recovered: bool,
    pub source: io::Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteTargetError {
    UnsupportedPath,
    Changed,
    Missing,
    CouldNotRead,
    MutationFailed,
}

impl DeleteTargetError {
    /// User-facing reason in delete and link-replacement failure lists (one text per kind).
    #[must_use]
    pub fn message(self) -> &'static str {
        match self {
            Self::Changed => "파일이 변경되어 삭제하지 않았습니다(다시 검사 필요)",
            Self::Missing => "파일이 없습니다",
            Self::CouldNotRead => "파일 정보를 확인하지 못했습니다",
            Self::UnsupportedPath => "지원하지 않는 경로입니다",
            Self::MutationFailed => "파일 삭제에 실패했습니다",
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn remove_verified_with<T: FileRemover + ?Sized>(
    remover: &T,
    path: &Path,
    staged: &Path,
    expected_size: i64,
    expected_mtime_ns: i64,
    allow_missing: bool,
    mode: DeleteMode,
    for_link: bool,
) -> std::result::Result<RemoveOutcome, VerifiedRemoveError> {
    let identity = match same_file::Handle::from_path(path) {
        Ok(identity) => identity,
        Err(error) if error.kind() == io::ErrorKind::NotFound && allow_missing => {
            return remover
                .remove_missing(path, mode)
                .map_err(|source| VerifiedRemoveError {
                    kind: DeleteTargetError::MutationFailed,
                    recovered: true,
                    source,
                });
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(VerifiedRemoveError {
                kind: DeleteTargetError::Missing,
                recovered: true,
                source: error,
            });
        }
        Err(error) => {
            return Err(VerifiedRemoveError {
                kind: DeleteTargetError::CouldNotRead,
                recovered: true,
                source: error,
            });
        }
    };
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => {
            return Err(VerifiedRemoveError {
                kind: if error.kind() == io::ErrorKind::NotFound {
                    DeleteTargetError::Missing
                } else {
                    DeleteTargetError::CouldNotRead
                },
                recovered: true,
                source: error,
            });
        }
    };
    if !metadata.is_file()
        || i64::try_from(metadata.len()).unwrap_or(i64::MAX) != expected_size
        || metadata_mtime_ns(&metadata) != Some(expected_mtime_ns)
    {
        return Err(VerifiedRemoveError {
            kind: DeleteTargetError::Changed,
            recovered: true,
            source: io::Error::new(io::ErrorKind::InvalidData, "delete target metadata changed"),
        });
    }

    if let Some(parent) = staged.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        return Err(VerifiedRemoveError {
            kind: DeleteTargetError::CouldNotRead,
            recovered: true,
            source: error,
        });
    }
    if let Err(error) = remover.stage_for_delete(path, staged) {
        return Err(VerifiedRemoveError {
            kind: DeleteTargetError::MutationFailed,
            recovered: true,
            source: error,
        });
    }

    let staged_identity = match same_file::Handle::from_path(staged) {
        Ok(identity) => identity,
        Err(error) => {
            let recovered = restore_staged_without_overwrite(staged, path).is_ok() && path.exists();
            return Err(VerifiedRemoveError {
                kind: DeleteTargetError::CouldNotRead,
                recovered,
                source: error,
            });
        }
    };
    let staged_metadata = match fs::metadata(staged) {
        Ok(metadata) => metadata,
        Err(error) => {
            let recovered = restore_staged_without_overwrite(staged, path).is_ok() && path.exists();
            return Err(VerifiedRemoveError {
                kind: DeleteTargetError::CouldNotRead,
                recovered,
                source: error,
            });
        }
    };
    if identity != staged_identity
        || i64::try_from(staged_metadata.len()).unwrap_or(i64::MAX) != expected_size
        || metadata_mtime_ns(&staged_metadata) != Some(expected_mtime_ns)
    {
        let recovered = restore_staged_without_overwrite(staged, path).is_ok();
        return Err(VerifiedRemoveError {
            kind: DeleteTargetError::Changed,
            recovered,
            source: io::Error::new(
                io::ErrorKind::InvalidData,
                "staged delete target does not match the opened file",
            ),
        });
    }

    let operation_path = if mode == DeleteMode::Trash {
        restore_staged_without_overwrite(staged, path).map_err(|source| VerifiedRemoveError {
            kind: DeleteTargetError::MutationFailed,
            recovered: false,
            source,
        })?;
        let restored =
            same_file::Handle::from_path(path).map_err(|source| VerifiedRemoveError {
                kind: DeleteTargetError::CouldNotRead,
                recovered: false,
                source,
            })?;
        if restored != identity {
            return Err(VerifiedRemoveError {
                kind: DeleteTargetError::Changed,
                recovered: false,
                source: io::Error::new(
                    io::ErrorKind::InvalidData,
                    "restored delete target does not match the opened file",
                ),
            });
        }
        path
    } else {
        staged
    };

    let mutation_started = std::time::Instant::now();
    let mutation = if for_link {
        remover.trash_for_link(operation_path)
    } else {
        remover.remove(operation_path, mode)
    };
    tracing::debug!(
        stage = "delete_mutation_timing",
        mode = ?mode,
        mutation_ms = mutation_started.elapsed().as_secs_f64() * 1e3,
        "delete mutation timing"
    );
    match mutation {
        Ok(outcome) => Ok(outcome),
        Err(error) => {
            let recovery_source = if operation_path == path { path } else { staged };
            let recovered = if recovery_source == path {
                path.exists()
                    && same_file::Handle::from_path(path).is_ok_and(|current| current == identity)
            } else if staged.exists() {
                restore_staged_without_overwrite(staged, path).is_ok() && path.exists()
            } else {
                false
            };
            Err(VerifiedRemoveError {
                kind: DeleteTargetError::MutationFailed,
                recovered,
                source: error,
            })
        }
    }
}

pub(crate) fn delete_stage_path(path: &Path, batch_id: i64) -> io::Result<PathBuf> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "delete target has no parent")
    })?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "delete target has no name"))?;
    Ok(parent
        .join(format!(".dupesift-delete-{batch_id}"))
        .join(name))
}

pub(crate) fn prepare_delete_stage(path: &Path, batch_id: i64) -> io::Result<PathBuf> {
    let staged = delete_stage_path(path, batch_id)?;
    let parent = staged.parent().expect("delete stage path has a parent");
    fs::create_dir_all(parent)?;
    if fs::symlink_metadata(&staged).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "delete stage target already exists",
        ));
    }
    Ok(staged)
}

pub(crate) fn cleanup_delete_stage(staged: &Path) {
    if staged.exists() {
        return;
    }
    if let Some(parent) = staged.parent()
        && let Err(error) = fs::remove_dir(parent)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::debug!(
            path = %crate::redact::redact_fs_path(parent),
            error = %error,
            "could not remove empty delete staging directory"
        );
    }
}

pub(crate) fn restore_staged_without_overwrite(
    source: &Path,
    destination: &Path,
) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        match rename_without_overwrite_linux(source, destination) {
            Ok(()) => return Ok(()),
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(code)
                        if code == libc::EINVAL || code == libc::ENOSYS || code == libc::EOPNOTSUPP
                ) =>
            {
                tracing::warn!(
                    error = %error,
                    source = %crate::redact::redact_fs_path(source),
                    destination = %crate::redact::redact_fs_path(destination),
                    "renameat2 RENAME_NOREPLACE unavailable; using no-overwrite restore fallback"
                );
            }
            Err(error) => return Err(error),
        }
    }

    #[cfg(windows)]
    {
        let is_symlink = fs::symlink_metadata(source)?.file_type().is_symlink();
        match move_file_without_overwrite_windows(source, destination) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error),
            Err(error) if is_symlink => {
                tracing::warn!(
                    error = %error,
                    source = %crate::redact::redact_fs_path(source),
                    destination = %crate::redact::redact_fs_path(destination),
                    "MoveFileEx no-overwrite restore failed for symbolic link"
                );
                return Err(error);
            }
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    source = %crate::redact::redact_fs_path(source),
                    destination = %crate::redact::redact_fs_path(destination),
                    "MoveFileEx no-overwrite restore failed; falling back to hard link"
                );
            }
        }
    }

    #[cfg(not(windows))]
    {
        if fs::symlink_metadata(source)?.file_type().is_symlink() {
            let target = fs::read_link(source)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, destination)?;
            #[cfg(not(unix))]
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "symbolic link restoration is unsupported on this platform",
            ));
            fs::remove_file(source)?;
            return Ok(());
        }
    }

    restore_by_hard_link_or_copy(source, destination)
}

/// Moves `source` to `destination`, a fresh name in dupesift's private delete staging directory,
/// without copying, so the moved file keeps its identity. The no-replace move is used where the
/// filesystem has one. Where it does not (FUSE such as Unraid shfs), a plain atomic rename takes
/// whatever is at `source` in one step: a link-then-unlink move could unlink a file an external
/// program swapped in at the user's path between the two calls. The plain rename can only replace
/// an entry that appeared in the private staging name after the existence check.
pub(crate) fn rename_without_overwrite(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        match rename_without_overwrite_linux(source, destination) {
            Ok(()) => return Ok(()),
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(code)
                        if code == libc::EINVAL || code == libc::ENOSYS || code == libc::EOPNOTSUPP
                ) =>
            {
                tracing::warn!(
                    error = %error,
                    source = %crate::redact::redact_fs_path(source),
                    destination = %crate::redact::redact_fs_path(destination),
                    "renameat2 RENAME_NOREPLACE unavailable; using a plain rename into staging"
                );
            }
            Err(error) => return Err(error),
        }
    }

    #[cfg(windows)]
    {
        match move_file_without_overwrite_windows(source, destination) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error),
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    source = %crate::redact::redact_fs_path(source),
                    destination = %crate::redact::redact_fs_path(destination),
                    "MoveFileEx no-overwrite move failed; using a plain rename into staging"
                );
            }
        }
    }

    plain_rename_into_staging(source, destination)
}

fn plain_rename_into_staging(source: &Path, destination: &Path) -> io::Result<()> {
    if fs::symlink_metadata(destination).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "delete stage target already exists",
        ));
    }
    fs::rename(source, destination)
}

fn restore_by_hard_link_or_copy(source: &Path, destination: &Path) -> io::Result<()> {
    match fs::hard_link(source, destination) {
        Ok(()) => {
            fs::remove_file(source)?;
            return Ok(());
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error),
        Err(error) => {
            tracing::warn!(
                error = %error,
                source = %crate::redact::redact_fs_path(source),
                destination = %crate::redact::redact_fs_path(destination),
                "hard-link no-overwrite restore failed; falling back to file copy"
            );
        }
    }

    restore_by_copy_with(
        source,
        destination,
        fs::File::sync_all,
        place_temp_without_overwrite,
    )
}

fn create_restore_temp_file(destination: &Path) -> io::Result<(PathBuf, fs::File)> {
    static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let parent = destination.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "restore destination has no parent",
        )
    })?;
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp_path = parent.join(format!(".dupesift-restore-{pid}-{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => return Ok((temp_path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique temp file for copy restore",
    ))
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn rename_without_overwrite_linux(source: &Path, destination: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let source_c = CString::new(source.as_os_str().as_bytes())?;
    let destination_c = CString::new(destination.as_os_str().as_bytes())?;
    // SAFETY: both NUL-terminated CStrings stay alive across the syscall.
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            source_c.as_ptr(),
            libc::AT_FDCWD,
            destination_c.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        return Ok(());
    }
    Err(io::Error::last_os_error())
}

fn place_temp_without_overwrite(temp_path: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        match rename_without_overwrite_linux(temp_path, destination) {
            Ok(()) => return Ok(()),
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(code)
                        if code == libc::EINVAL || code == libc::ENOSYS || code == libc::EOPNOTSUPP
                ) =>
            {
                tracing::warn!(
                    error = %error,
                    source = %crate::redact::redact_fs_path(temp_path),
                    destination = %crate::redact::redact_fs_path(destination),
                    "renameat2 RENAME_NOREPLACE unavailable for copy-restore temp; using fallback"
                );
            }
            Err(error) => return Err(error),
        }
    }

    #[cfg(windows)]
    {
        match move_file_without_overwrite_windows(temp_path, destination) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error),
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    source = %crate::redact::redact_fs_path(temp_path),
                    destination = %crate::redact::redact_fs_path(destination),
                    "MoveFileEx no-overwrite failed for copy-restore temp; falling back"
                );
            }
        }
    }

    match fs::hard_link(temp_path, destination) {
        Ok(()) => {
            if let Err(error) = fs::remove_file(temp_path) {
                tracing::warn!(
                    error = %error,
                    path = %crate::redact::redact_fs_path(temp_path),
                    "could not remove copy-restore temp file after hard-link placement"
                );
            }
            return Ok(());
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error),
        Err(error) => {
            tracing::warn!(
                error = %error,
                source = %crate::redact::redact_fs_path(temp_path),
                destination = %crate::redact::redact_fs_path(destination),
                "hard-link placement failed for copy-restore temp; falling back to exclusive copy"
            );
        }
    }

    // A plain rename may replace a file created after any existence check, so the last resort
    // is an exclusive create that fails instead of overwriting.
    move_by_exclusive_copy(temp_path, destination)
}

#[cfg(unix)]
fn sync_parent_dir(destination: &Path) {
    if let Some(parent) = destination.parent() {
        match fs::File::open(parent).and_then(|dir| dir.sync_all()) {
            Ok(()) => {}
            Err(error) => {
                tracing::debug!(
                    error = %error,
                    path = %crate::redact::redact_fs_path(parent),
                    "parent directory sync_all after copy-restore skipped"
                );
            }
        }
    }
}

fn restore_by_copy_with(
    source: &Path,
    destination: &Path,
    sync_file: impl FnOnce(&fs::File) -> io::Result<()>,
    place_temp: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    if fs::symlink_metadata(destination).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "delete restore destination already exists",
        ));
    }

    let source_file = fs::File::open(source)?;
    let metadata = source_file.metadata()?;
    let permissions = metadata.permissions();
    let modified = metadata.modified().ok();
    let (temp_path, mut temp_file) = create_restore_temp_file(destination)?;
    let write_and_sync = (|| {
        io::copy(&mut &source_file, &mut temp_file)?;
        temp_file.set_permissions(permissions)?;
        if let Some(modified) = modified {
            temp_file.set_times(std::fs::FileTimes::new().set_modified(modified))?;
        }
        sync_file(&temp_file)?;
        Ok::<(), io::Error>(())
    })();
    drop(temp_file);
    drop(source_file);
    if let Err(error) = write_and_sync {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    if let Err(error) = place_temp(&temp_path, destination) {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    #[cfg(unix)]
    sync_parent_dir(destination);
    fs::remove_file(source)?;
    Ok(())
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn move_file_without_overwrite_windows(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, GetLastError};
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};

    let source_wide: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination_wide: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    // SAFETY: both wide paths are NUL-terminated buffers that remain alive for the call.
    if unsafe {
        MoveFileExW(
            source_wide.as_ptr(),
            destination_wide.as_ptr(),
            MOVEFILE_WRITE_THROUGH,
        )
    } != 0
    {
        return Ok(());
    }

    // SAFETY: GetLastError reads this thread's Win32 error immediately after MoveFileExW.
    let error = unsafe { GetLastError() };
    if error == ERROR_FILE_EXISTS || error == ERROR_ALREADY_EXISTS {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "delete restore destination already exists",
        ));
    }
    Err(io::Error::from_raw_os_error(
        i32::try_from(error).unwrap_or(i32::MAX),
    ))
}

fn metadata_mtime_ns(metadata: &fs::Metadata) -> Option<i64> {
    dupesift_core::metadata_mtime_nanos(metadata)
}

/// Whether `path` is still the link [`create_file_link`] made to `survivor`: a symbolic link whose
/// target is `survivor`, or a hard link to the file now at `survivor` (which may itself have been
/// replaced). Any lookup error counts as not ours, so the caller leaves the path alone.
fn created_link_is_ours(path: &Path, survivor: &Path, kind: dupesift_ipc::LinkKind) -> bool {
    match kind {
        dupesift_ipc::LinkKind::Symbolic => {
            fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
                && fs::read_link(path).is_ok_and(|target| target == survivor)
        }
        dupesift_ipc::LinkKind::Hard => {
            match (
                same_file::Handle::from_path(path),
                same_file::Handle::from_path(survivor),
            ) {
                (Ok(created), Ok(current)) => created == current,
                _ => false,
            }
        }
    }
}

fn create_file_link(path: &Path, survivor: &Path, kind: dupesift_ipc::LinkKind) -> io::Result<()> {
    match kind {
        dupesift_ipc::LinkKind::Hard => fs::hard_link(survivor, path),
        dupesift_ipc::LinkKind::Symbolic => {
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_file(survivor, path)
            }
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(survivor, path)
            }
            #[cfg(not(any(windows, unix)))]
            {
                let _ = (path, survivor);
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "symbolic links are unsupported on this platform",
                ))
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum LinkObjectId {
    #[cfg(unix)]
    Unix { dev: u64, ino: u64 },
    #[cfg(not(unix))]
    Handle(same_file::Handle),
}

fn link_object_id(path: &Path) -> io::Result<LinkObjectId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path)?;
        Ok(LinkObjectId::Unix {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        let file = OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        Ok(LinkObjectId::Handle(same_file::Handle::from_file(file)?))
    }
    #[cfg(not(any(unix, windows)))]
    {
        Ok(LinkObjectId::Handle(same_file::Handle::from_path(path)?))
    }
}

struct ReplacementIdentity {
    object_id: LinkObjectId,
    symlink_target: Option<PathBuf>,
}

impl ReplacementIdentity {
    fn capture(
        path: &Path,
        survivor: &Path,
        kind: dupesift_ipc::LinkKind,
    ) -> io::Result<Option<Self>> {
        let metadata = fs::symlink_metadata(path)?;
        match kind {
            dupesift_ipc::LinkKind::Hard => {
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return Ok(None);
                }
                let object_id = link_object_id(path)?;
                if !same_file(path, survivor)? {
                    return Ok(None);
                }
                Ok(Some(Self {
                    object_id,
                    symlink_target: None,
                }))
            }
            dupesift_ipc::LinkKind::Symbolic => {
                if !metadata.file_type().is_symlink() {
                    return Ok(None);
                }
                let Ok(raw_target) = fs::read_link(path) else {
                    return Ok(None);
                };
                if !symlink_target_matches(&raw_target, path.parent(), survivor) {
                    return Ok(None);
                }
                let object_id = link_object_id(path)?;
                Ok(Some(Self {
                    object_id,
                    symlink_target: Some(raw_target),
                }))
            }
        }
    }

    fn matches_moved(
        &self,
        moved: &Path,
        original_parent: Option<&Path>,
        survivor: &Path,
        kind: dupesift_ipc::LinkKind,
    ) -> io::Result<bool> {
        let metadata = fs::symlink_metadata(moved)?;
        match kind {
            dupesift_ipc::LinkKind::Hard => {
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return Ok(false);
                }
                let moved_id = link_object_id(moved)?;
                Ok(moved_id == self.object_id && same_file(moved, survivor)?)
            }
            dupesift_ipc::LinkKind::Symbolic => {
                if !metadata.file_type().is_symlink() {
                    return Ok(false);
                }
                let moved_id = link_object_id(moved)?;
                if moved_id != self.object_id {
                    return Ok(false);
                }
                let Ok(moved_target) = fs::read_link(moved) else {
                    return Ok(false);
                };
                Ok(
                    self.symlink_target.as_deref() == Some(moved_target.as_path())
                        && symlink_target_matches(&moved_target, original_parent, survivor),
                )
            }
        }
    }
}

fn symlink_target_matches(raw_target: &Path, link_parent: Option<&Path>, survivor: &Path) -> bool {
    let resolved = if raw_target.is_absolute() {
        raw_target.to_path_buf()
    } else {
        link_parent
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .join(raw_target)
    };
    NormalizedPath::new(resolved).compare_key() == NormalizedPath::new(survivor).compare_key()
}

pub(crate) fn link_targets(
    path: &Path,
    survivor: &Path,
    kind: dupesift_ipc::LinkKind,
) -> io::Result<bool> {
    let is_target = match kind {
        dupesift_ipc::LinkKind::Symbolic => {
            let Ok(target) = fs::read_link(path) else {
                return Ok(false);
            };
            symlink_target_matches(&target, path.parent(), survivor)
        }
        dupesift_ipc::LinkKind::Hard => {
            !fs::symlink_metadata(path)?.file_type().is_symlink() && same_file(path, survivor)?
        }
    };
    Ok(is_target)
}

fn same_file(left: &Path, right: &Path) -> io::Result<bool> {
    same_file::is_same_file(left, right)
}

#[must_use]
pub(crate) fn link_reject(error: &io::Error, kind: dupesift_ipc::LinkKind) -> DeleteReject {
    if kind == dupesift_ipc::LinkKind::Hard && error.kind() == io::ErrorKind::CrossesDevices {
        return DeleteReject::CrossVolume;
    }
    if kind == dupesift_ipc::LinkKind::Symbolic && error.raw_os_error() == Some(1314) {
        return DeleteReject::SymlinkPrivilege;
    }
    DeleteReject::FsUnsupported
}

pub struct OsFileRemover;

trait NativeTrash: Send + Sync {
    fn list(&self) -> io::Result<Vec<trash::TrashItem>>;
    /// Checks that the trash can be read, without listing all of it.
    fn probe(&self) -> io::Result<()> {
        self.list().map(drop)
    }
    fn metadata(&self, item: &trash::TrashItem) -> io::Result<trash::TrashItemMetadata>;
    fn delete(&self, path: &Path) -> io::Result<()>;
    fn restore(&self, item: trash::TrashItem) -> io::Result<()>;
}

struct NativeTrashBatch<T> {
    native: T,
    items: std::sync::Mutex<Option<Vec<trash::TrashItem>>>,
}

impl<T: NativeTrash> NativeTrashBatch<T> {
    fn for_links(native: T) -> io::Result<Self> {
        // Probe restoration before deleting anything; rollback must load the new trash entries.
        native.probe()?;
        Ok(Self {
            native,
            items: std::sync::Mutex::new(None),
        })
    }

    fn for_restore(native: T) -> io::Result<Self> {
        let items = native.list()?;
        Ok(Self {
            native,
            items: std::sync::Mutex::new(Some(items)),
        })
    }
}

impl<T: NativeTrash> FileRemover for NativeTrashBatch<T> {
    fn remove(&self, path: &Path, mode: DeleteMode) -> io::Result<RemoveOutcome> {
        OsFileRemover.remove(path, mode)
    }

    fn trash_for_link(&self, path: &Path) -> io::Result<RemoveOutcome> {
        let mut items = self
            .items
            .lock()
            .map_err(|_| io::Error::other("native trash batch lock poisoned"))?;
        *items = None;
        self.native.delete(path)?;
        Ok(RemoveOutcome::Trashed)
    }

    fn restore(&self, path: &Path) -> io::Result<bool> {
        let _ = path;
        // A native trash entry must be identified against the delete journal, not guessed by path.
        Ok(false)
    }

    fn restore_identified(&self, path: &Path, identity: RestoreIdentity) -> io::Result<bool> {
        let mut cached = self
            .items
            .lock()
            .map_err(|_| io::Error::other("native trash batch lock poisoned"))?;
        if cached.is_none() {
            *cached = Some(self.native.list()?);
        }
        let Some(items) = cached.as_mut() else {
            return Ok(false);
        };
        let wanted = NormalizedPath::new(path).compare_key();
        let mut matched = None;
        for (index, item) in items.iter().enumerate() {
            if item.time_deleted < identity.deletion_started_at
                || item.time_deleted > identity.deletion_completed_at
                || NormalizedPath::new(item.original_path()).compare_key() != wanted
            {
                continue;
            }
            if self.native.metadata(item)?.size.size() != Some(identity.size_bytes) {
                continue;
            }
            if matched.replace(index).is_some() {
                return Ok(false);
            }
        }
        let Some(index) = matched else {
            return Ok(false);
        };
        self.native.restore(items[index].clone())?;
        items.swap_remove(index);
        Ok(path.exists())
    }
}

/// `trash::Error`'s Display prints its Debug form: original paths and whole trash item lists.
/// These errors reach logs and replies, so keep only the kind (and the OS code and message).
#[allow(clippy::needless_pass_by_value)] // the `map_err` adapter receives the error by value
fn trash_io_error(error: trash::Error) -> io::Error {
    match error {
        trash::Error::Os { code, description } => {
            io::Error::other(format!("trash OS error {code}: {description}"))
        }
        trash::Error::TargetedRoot => {
            io::Error::new(io::ErrorKind::InvalidInput, "trash target is a root folder")
        }
        trash::Error::CouldNotAccess { .. } => {
            io::Error::other("trash could not access the target")
        }
        trash::Error::CanonicalizePath { .. } => {
            io::Error::other("trash could not canonicalize the target path")
        }
        trash::Error::RestoreCollision { .. } => io::Error::new(
            io::ErrorKind::AlreadyExists,
            "trash restore destination is occupied",
        ),
        trash::Error::RestoreTwins { .. } => {
            io::Error::other("trash holds several items for one original path")
        }
        _ => io::Error::other("trash operation failed"),
    }
}

struct OsNativeTrash;

impl NativeTrash for OsNativeTrash {
    /// One enumeration step instead of the whole bin: a link replacement probed with a full
    /// listing per group, which grows with everything the user has ever trashed.
    fn probe(&self) -> io::Result<()> {
        #[cfg(any(
            target_os = "windows",
            all(
                unix,
                not(target_os = "macos"),
                not(target_os = "ios"),
                not(target_os = "android")
            )
        ))]
        {
            trash::os_limited::is_empty()
                .map(drop)
                .map_err(trash_io_error)
        }
        #[cfg(not(any(
            target_os = "windows",
            all(
                unix,
                not(target_os = "macos"),
                not(target_os = "ios"),
                not(target_os = "android")
            )
        )))]
        {
            self.list().map(drop)
        }
    }

    fn list(&self) -> io::Result<Vec<trash::TrashItem>> {
        #[cfg(any(
            target_os = "windows",
            all(
                unix,
                not(target_os = "macos"),
                not(target_os = "ios"),
                not(target_os = "android")
            )
        ))]
        {
            trash::os_limited::list().map_err(trash_io_error)
        }
        #[cfg(not(any(
            target_os = "windows",
            all(
                unix,
                not(target_os = "macos"),
                not(target_os = "ios"),
                not(target_os = "android")
            )
        )))]
        {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "native trash restoration is unsupported",
            ))
        }
    }

    fn metadata(&self, item: &trash::TrashItem) -> io::Result<trash::TrashItemMetadata> {
        #[cfg(any(
            target_os = "windows",
            all(
                unix,
                not(target_os = "macos"),
                not(target_os = "ios"),
                not(target_os = "android")
            )
        ))]
        {
            #[cfg(windows)]
            if let Some(recycled) = WindowsRecycled::of(item) {
                return Ok(trash::TrashItemMetadata {
                    size: trash::TrashItemSize::Bytes(fs::metadata(&recycled.data)?.len()),
                });
            }
            trash::os_limited::metadata(item).map_err(trash_io_error)
        }
        #[cfg(not(any(
            target_os = "windows",
            all(
                unix,
                not(target_os = "macos"),
                not(target_os = "ios"),
                not(target_os = "android")
            )
        )))]
        {
            let _ = item;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "native trash metadata is unsupported",
            ))
        }
    }

    fn delete(&self, path: &Path) -> io::Result<()> {
        trash::delete(path).map_err(trash_io_error)
    }

    fn restore(&self, item: trash::TrashItem) -> io::Result<()> {
        #[cfg(any(
            target_os = "windows",
            all(
                unix,
                not(target_os = "macos"),
                not(target_os = "ios"),
                not(target_os = "android")
            )
        ))]
        {
            #[cfg(windows)]
            if let Some(recycled) = WindowsRecycled::of(&item)
                && recycled.restore_directly(&item.original_path())
            {
                return Ok(());
            }
            trash::os_limited::restore_all([item]).map_err(trash_io_error)
        }
        #[cfg(not(any(
            target_os = "windows",
            all(
                unix,
                not(target_os = "macos"),
                not(target_os = "ios"),
                not(target_os = "android")
            )
        )))]
        {
            let _ = item;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "native trash restoration is unsupported",
            ))
        }
    }
}

/// A file in a Windows Recycle Bin: `<volume>\$Recycle.Bin\<SID>\$R<id><ext>` holds the data
/// and `$I<id><ext>` beside it the original path and deletion time (the layout since Vista).
///
/// Restoring through the Shell (`IFileOperation`) took about 48 ms a file and left the `$I`
/// record behind; a no-overwrite move of `$R` back plus removing `$I` is one rename on the
/// same volume. Anything else (folders, a missing record, any move error) goes to the Shell.
#[cfg(windows)]
struct WindowsRecycled {
    data: PathBuf,
    record: PathBuf,
}

#[cfg(windows)]
impl WindowsRecycled {
    fn of(item: &trash::TrashItem) -> Option<Self> {
        let data = PathBuf::from(&item.id);
        let name = data.file_name()?.to_str()?;
        let suffix = name.strip_prefix("$R")?;
        let sid_dir = data.parent()?;
        let bin = sid_dir.parent()?.file_name()?.to_str()?;
        if !bin.eq_ignore_ascii_case("$Recycle.Bin") || !data.is_file() {
            return None;
        }
        let record = sid_dir.join(format!("$I{suffix}"));
        record.is_file().then_some(Self { data, record })
    }

    fn restore_directly(&self, original: &Path) -> bool {
        if let Err(error) = move_file_without_overwrite_windows(&self.data, original) {
            tracing::debug!(%error, "direct recycle-bin restore failed; using the Shell");
            return false;
        }
        if let Err(error) = fs::remove_file(&self.record) {
            tracing::debug!(%error, "recycle-bin record left after restore");
        }
        true
    }
}

#[cfg(all(test, windows))]
mod windows_recycled_tests {
    use super::*;

    fn fake_bin(root: &Path) -> (trash::TrashItem, PathBuf, PathBuf, PathBuf) {
        let sid = root.join("$Recycle.Bin").join("S-1-5-21-0-0-0-1001");
        fs::create_dir_all(&sid).unwrap();
        let data = sid.join("$RAB12CD.mp4");
        let record = sid.join("$IAB12CD.mp4");
        fs::write(&data, b"video bytes").unwrap();
        fs::write(&record, b"record").unwrap();
        let library = root.join("library");
        fs::create_dir_all(&library).unwrap();
        let item = trash::TrashItem {
            id: data.clone().into_os_string(),
            name: "clip.mp4".into(),
            original_parent: library.clone(),
            time_deleted: 0,
        };
        (item, data, record, library.join("clip.mp4"))
    }

    #[test]
    fn restores_by_moving_the_data_file_back_and_drops_the_record() {
        let root = tempfile::tempdir().unwrap();
        let (item, data, record, original) = fake_bin(root.path());
        let size = OsNativeTrash.metadata(&item).unwrap().size;
        assert!(matches!(size, trash::TrashItemSize::Bytes(11)));

        OsNativeTrash.restore(item).unwrap();
        assert_eq!(fs::read(&original).unwrap(), b"video bytes");
        assert!(!data.exists() && !record.exists());
    }

    #[test]
    fn an_occupied_original_path_is_never_overwritten() {
        let root = tempfile::tempdir().unwrap();
        let (item, data, record, original) = fake_bin(root.path());
        fs::write(&original, b"newer file").unwrap();

        assert!(OsNativeTrash.restore(item).is_err());
        assert_eq!(fs::read(&original).unwrap(), b"newer file");
        assert!(
            data.exists() && record.exists(),
            "the trashed copy stays in the bin"
        );
    }

    #[test]
    fn paths_outside_a_recycle_bin_are_not_taken_for_one() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("$RAB12CD.mp4");
        fs::write(&data, b"x").unwrap();
        fs::write(root.path().join("$IAB12CD.mp4"), b"x").unwrap();
        let item = trash::TrashItem {
            id: data.into_os_string(),
            name: "clip.mp4".into(),
            original_parent: root.path().to_path_buf(),
            time_deleted: 0,
        };
        assert!(WindowsRecycled::of(&item).is_none());
    }
}

#[cfg(test)]
mod replacement_tests {
    use super::*;

    struct FakeNativeTrash {
        lists: std::sync::atomic::AtomicUsize,
        deletes: std::sync::atomic::AtomicUsize,
        restores: std::sync::Mutex<Vec<std::ffi::OsString>>,
        item_times: (i64, i64),
        item_sizes: (u64, u64),
        fail_list: bool,
        fail_restore: bool,
    }

    impl Default for FakeNativeTrash {
        fn default() -> Self {
            Self {
                lists: std::sync::atomic::AtomicUsize::new(0),
                deletes: std::sync::atomic::AtomicUsize::new(0),
                restores: std::sync::Mutex::new(Vec::new()),
                item_times: (1, 2),
                item_sizes: (11, 22),
                fail_list: false,
                fail_restore: false,
            }
        }
    }

    impl NativeTrash for FakeNativeTrash {
        fn list(&self) -> io::Result<Vec<trash::TrashItem>> {
            self.lists
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if self.fail_list {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "synthetic list error",
                ));
            }
            Ok(vec![
                trash::TrashItem {
                    id: "old".into(),
                    name: "duplicate.mp4".into(),
                    original_parent: PathBuf::from("synthetic"),
                    time_deleted: self.item_times.0,
                },
                trash::TrashItem {
                    id: "new".into(),
                    name: "duplicate.mp4".into(),
                    original_parent: PathBuf::from("synthetic"),
                    time_deleted: self.item_times.1,
                },
            ])
        }

        fn metadata(&self, item: &trash::TrashItem) -> io::Result<trash::TrashItemMetadata> {
            let size = if item.id == std::ffi::OsStr::new("old") {
                self.item_sizes.0
            } else if item.id == std::ffi::OsStr::new("new") {
                self.item_sizes.1
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "synthetic trash item metadata is missing",
                ));
            };
            Ok(trash::TrashItemMetadata {
                size: trash::TrashItemSize::Bytes(size),
            })
        }

        fn delete(&self, _: &Path) -> io::Result<()> {
            self.deletes
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(())
        }

        fn restore(&self, item: trash::TrashItem) -> io::Result<()> {
            if self.fail_restore {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "synthetic restore error",
                ));
            }
            self.restores.lock().unwrap().push(item.id);
            Ok(())
        }
    }

    #[test]
    fn native_link_batch_probes_once_before_multiple_deletions() {
        let batch = NativeTrashBatch::for_links(FakeNativeTrash::default()).unwrap();
        for name in ["first.mp4", "second.mp4"] {
            assert_eq!(
                batch.trash_for_link(Path::new(name)).unwrap(),
                RemoveOutcome::Trashed
            );
        }
        assert_eq!(
            batch
                .native
                .lists
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        assert_eq!(
            batch
                .native
                .deletes
                .load(std::sync::atomic::Ordering::Relaxed),
            2
        );
    }

    #[test]
    fn native_restore_without_batch_identity_never_guesses() {
        let batch = NativeTrashBatch::for_restore(FakeNativeTrash::default()).unwrap();
        let path = Path::new("synthetic/duplicate.mp4");
        assert!(!batch.restore(path).unwrap());
        assert!(!batch.restore(path).unwrap());
        assert!(!batch.restore(path).unwrap());
        assert_eq!(
            batch
                .native
                .lists
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        assert!(batch.native.restores.lock().unwrap().is_empty());
    }

    #[test]
    fn native_restore_selects_older_item_by_batch_identity() {
        let batch = NativeTrashBatch::for_restore(FakeNativeTrash::default()).unwrap();
        let path = Path::new("synthetic/duplicate.mp4");

        batch
            .restore_identified(path, RestoreIdentity::new(1, 1, 11).unwrap())
            .unwrap();

        assert_eq!(
            *batch.native.restores.lock().unwrap(),
            vec![std::ffi::OsString::from("old")]
        );
    }

    #[test]
    fn native_restore_accepts_legacy_deleted_at_before_later_trash_time() {
        let batch = NativeTrashBatch::for_restore(FakeNativeTrash {
            item_times: (5, 20),
            item_sizes: (11, 22),
            ..Default::default()
        })
        .unwrap();
        let identity = RestoreIdentity::for_batch(1, 1, None, 10, 11).unwrap();

        batch
            .restore_identified(Path::new("synthetic/duplicate.mp4"), identity)
            .unwrap();

        assert_eq!(
            *batch.native.restores.lock().unwrap(),
            vec![std::ffi::OsString::from("old")]
        );
    }

    #[test]
    fn native_restore_stops_legacy_window_before_later_same_path_batch() {
        let batch = NativeTrashBatch::for_restore(FakeNativeTrash {
            item_times: (5, 10),
            item_sizes: (11, 11),
            ..Default::default()
        })
        .unwrap();
        let identity = RestoreIdentity::for_batch(1, 1, Some(10), 20, 11).unwrap();

        batch
            .restore_identified(Path::new("synthetic/duplicate.mp4"), identity)
            .unwrap();

        assert_eq!(
            *batch.native.restores.lock().unwrap(),
            vec![std::ffi::OsString::from("old")]
        );
    }

    #[test]
    fn native_restore_rejects_ambiguous_batch_identity() {
        let batch = NativeTrashBatch::for_restore(FakeNativeTrash {
            item_times: (7, 7),
            item_sizes: (11, 11),
            ..Default::default()
        })
        .unwrap();
        let path = Path::new("synthetic/duplicate.mp4");

        assert!(
            !batch
                .restore_identified(path, RestoreIdentity::new(7, 7, 11).unwrap())
                .unwrap()
        );
        assert!(batch.native.restores.lock().unwrap().is_empty());
    }

    #[test]
    fn native_batch_initialization_propagates_list_failure() {
        for restore in [false, true] {
            let native = FakeNativeTrash {
                fail_list: true,
                ..Default::default()
            };
            let result = if restore {
                NativeTrashBatch::for_restore(native)
            } else {
                NativeTrashBatch::for_links(native)
            };
            assert!(
                matches!(result, Err(error) if error.kind() == io::ErrorKind::PermissionDenied)
            );
        }
    }

    #[test]
    fn native_link_batch_loads_rollback_items_after_deletion() {
        let batch = NativeTrashBatch::for_links(FakeNativeTrash::default()).unwrap();
        let path = Path::new("synthetic/duplicate.mp4");
        let identity = RestoreIdentity::new(2, 2, 22).unwrap();
        batch.trash_for_link(path).unwrap();
        batch.restore_identified(path, identity).unwrap();
        batch.trash_for_link(path).unwrap();
        batch.restore_identified(path, identity).unwrap();
        assert_eq!(
            batch
                .native
                .lists
                .load(std::sync::atomic::Ordering::Relaxed),
            3
        );
        assert_eq!(
            *batch.native.restores.lock().unwrap(),
            vec![
                std::ffi::OsString::from("new"),
                std::ffi::OsString::from("new")
            ]
        );
    }

    #[test]
    fn native_link_rollback_propagates_list_failure() {
        let mut batch = NativeTrashBatch::for_links(FakeNativeTrash::default()).unwrap();
        batch
            .trash_for_link(Path::new("synthetic/duplicate.mp4"))
            .unwrap();
        batch.native.fail_list = true;
        assert_eq!(
            batch
                .restore_identified(
                    Path::new("synthetic/duplicate.mp4"),
                    RestoreIdentity::new(2, 2, 22).unwrap(),
                )
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn native_restore_failure_keeps_item_for_retry() {
        let mut batch = NativeTrashBatch::for_restore(FakeNativeTrash {
            fail_restore: true,
            ..Default::default()
        })
        .unwrap();
        let path = Path::new("synthetic/duplicate.mp4");
        let identity = RestoreIdentity::new(2, 2, 22).unwrap();
        assert_eq!(
            batch.restore_identified(path, identity).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        batch.native.fail_restore = false;
        batch.restore_identified(path, identity).unwrap();
        assert_eq!(
            *batch.native.restores.lock().unwrap(),
            vec![std::ffi::OsString::from("new")]
        );
    }

    #[test]
    fn hard_link_cross_device_error_is_rejected_as_cross_volume() {
        assert_eq!(
            link_reject(
                &io::Error::from(io::ErrorKind::CrossesDevices),
                dupesift_ipc::LinkKind::Hard,
            ),
            DeleteReject::CrossVolume,
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_no_more_files_is_not_a_cross_volume_error() {
        assert_eq!(
            link_reject(
                &io::Error::from_raw_os_error(18),
                dupesift_ipc::LinkKind::Hard
            ),
            DeleteReject::FsUnsupported,
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_already_exists_is_not_a_cross_volume_error() {
        assert_eq!(
            link_reject(
                &io::Error::from_raw_os_error(17),
                dupesift_ipc::LinkKind::Hard
            ),
            DeleteReject::FsUnsupported,
        );
    }

    struct NoRestore;
    impl FileRemover for NoRestore {
        fn remove(&self, _: &Path, _: DeleteMode) -> io::Result<RemoveOutcome> {
            unreachable!()
        }
    }

    #[test]
    fn unsupported_trash_restore_preserves_hard_link() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = dir.path().join("keeper.mp4");
        let link = dir.path().join("duplicate.mp4");
        fs::write(&keeper, b"keeper").unwrap();
        fs::hard_link(&keeper, &link).unwrap();
        assert!(
            !NoRestore
                .restore_replacement(&link, &keeper, dupesift_ipc::LinkKind::Hard)
                .unwrap()
        );
        assert!(same_file(&keeper, &link).unwrap());
    }

    #[test]
    fn undo_does_not_remove_a_replaced_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = dir.path().join("keeper.mp4");
        let original = dir.path().join("duplicate.mp4");
        fs::write(&keeper, b"keeper").unwrap();
        fs::write(&original, b"new user data").unwrap();
        assert!(
            !NoRestore
                .restore_replacement(&original, &keeper, dupesift_ipc::LinkKind::Hard)
                .unwrap()
        );
        assert_eq!(fs::read(original).unwrap(), b"new user data");
    }

    struct RaceBeforeMoveRemover {
        new_file_bytes: Vec<u8>,
        conflict_on_rollback_bytes: Option<Vec<u8>>,
        restore_calls: std::sync::atomic::AtomicUsize,
        backup_path: std::sync::Mutex<Option<PathBuf>>,
    }

    impl FileRemover for RaceBeforeMoveRemover {
        fn remove(&self, _: &Path, _: DeleteMode) -> io::Result<RemoveOutcome> {
            unreachable!()
        }

        fn stage_replacement_for_undo(&self, path: &Path, backup: &Path) -> io::Result<()> {
            *self.backup_path.lock().unwrap() = Some(backup.to_path_buf());
            // Window 1: another program replaces the verified link with a brand-new user file
            // right before the link is moved to the temporary backup directory.
            fs::remove_file(path)?;
            fs::write(path, &self.new_file_bytes)?;
            fs::rename(path, backup)
        }

        fn rollback_replacement_backup(&self, backup: &Path, destination: &Path) -> io::Result<()> {
            if let Some(bytes) = &self.conflict_on_rollback_bytes {
                fs::write(destination, bytes)?;
            }
            OsFileRemover.rollback_replacement_backup(backup, destination)
        }

        fn restore(&self, path: &Path) -> io::Result<bool> {
            self.restore_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            fs::write(path, b"trashed original")?;
            Ok(true)
        }
    }

    struct RaceBeforeRollbackRemover {
        concurrent_bytes: Vec<u8>,
        backup_path: std::sync::Mutex<Option<PathBuf>>,
    }

    impl FileRemover for RaceBeforeRollbackRemover {
        fn remove(&self, _: &Path, _: DeleteMode) -> io::Result<RemoveOutcome> {
            unreachable!()
        }

        fn stage_replacement_for_undo(&self, path: &Path, backup: &Path) -> io::Result<()> {
            *self.backup_path.lock().unwrap() = Some(backup.to_path_buf());
            fs::rename(path, backup)
        }

        fn rollback_replacement_backup(&self, backup: &Path, destination: &Path) -> io::Result<()> {
            // Window 2: another program creates a new user file at the destination right before
            // the failed undo rolls the replacement link back from the temporary directory.
            fs::write(destination, &self.concurrent_bytes)?;
            OsFileRemover.rollback_replacement_backup(backup, destination)
        }
    }

    #[test]
    fn undo_window1_preserves_new_user_file_instead_of_deleting_it_with_backup_dir() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = dir.path().join("keeper.mp4");
        let link = dir.path().join("duplicate.mp4");
        fs::write(&keeper, b"keeper payload").unwrap();
        fs::hard_link(&keeper, &link).unwrap();

        let remover = RaceBeforeMoveRemover {
            new_file_bytes: b"brand new user file".to_vec(),
            conflict_on_rollback_bytes: None,
            restore_calls: std::sync::atomic::AtomicUsize::new(0),
            backup_path: std::sync::Mutex::new(None),
        };
        let error = remover
            .restore_replacement(&link, &keeper, dupesift_ipc::LinkKind::Hard)
            .expect_err("identity mismatch after move must fail undo");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            remover
                .restore_calls
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "trash restore must not run once moved object identity fails verification"
        );
        assert_eq!(
            fs::read(&link).unwrap(),
            b"brand new user file",
            "new user file must be returned to its original path intact"
        );
        assert!(
            !same_file(&link, &keeper).unwrap(),
            "returned user file must remain distinct from keeper"
        );
    }

    #[test]
    fn undo_window1_conflict_during_put_back_preserves_both_user_files() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = dir.path().join("keeper.mp4");
        let link = dir.path().join("duplicate.mp4");
        fs::write(&keeper, b"keeper payload").unwrap();
        fs::hard_link(&keeper, &link).unwrap();

        let remover = RaceBeforeMoveRemover {
            new_file_bytes: b"first user file".to_vec(),
            conflict_on_rollback_bytes: Some(b"second user file".to_vec()),
            restore_calls: std::sync::atomic::AtomicUsize::new(0),
            backup_path: std::sync::Mutex::new(None),
        };
        let error = remover
            .restore_replacement(&link, &keeper, dupesift_ipc::LinkKind::Hard)
            .expect_err("occupied destination on put-back must fail undo");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read(&link).unwrap(),
            b"second user file",
            "destination file must not be overwritten"
        );
        let retained_backup = remover
            .backup_path
            .lock()
            .unwrap()
            .clone()
            .expect("backup path recorded");
        assert_eq!(
            fs::read(&retained_backup).unwrap(),
            b"first user file",
            "moved user file must be preserved in the retained temp dir"
        );
    }

    #[test]
    fn undo_window2_conflict_preserves_new_file_and_temp_link() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = dir.path().join("keeper.mp4");
        let link = dir.path().join("duplicate.mp4");
        fs::write(&keeper, b"keeper payload").unwrap();
        fs::hard_link(&keeper, &link).unwrap();

        let remover = RaceBeforeRollbackRemover {
            concurrent_bytes: b"concurrent user file".to_vec(),
            backup_path: std::sync::Mutex::new(None),
        };
        let error = remover
            .restore_replacement(&link, &keeper, dupesift_ipc::LinkKind::Hard)
            .expect_err("occupied destination on rollback must fail undo");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read(&link).unwrap(),
            b"concurrent user file",
            "new user file created during rollback window must survive"
        );
        let retained_backup = remover
            .backup_path
            .lock()
            .unwrap()
            .clone()
            .expect("backup path recorded");
        assert!(
            retained_backup.exists(),
            "temp link must be preserved when rollback hits a conflict"
        );
        assert!(
            same_file(&retained_backup, &keeper).unwrap(),
            "preserved temp backup must still be the hard link to keeper"
        );
    }

    #[test]
    fn hard_link_or_copy_fallback_refuses_to_overwrite_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("backup-link.mp4");
        let destination = dir.path().join("duplicate.mp4");
        fs::write(&source, b"temp backup").unwrap();
        fs::write(&destination, b"concurrent user file").unwrap();

        let error = restore_by_hard_link_or_copy(&source, &destination)
            .expect_err("fallback must not overwrite an existing destination");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&destination).unwrap(), b"concurrent user file");
        assert_eq!(fs::read(&source).unwrap(), b"temp backup");
    }

    #[test]
    fn copy_restore_syncs_temp_and_places_before_removing_source() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("staged.mp4");
        let destination = dir.path().join("restored.mp4");
        fs::write(&source, b"video payload").unwrap();

        let synced = std::cell::Cell::new(false);
        let placed_from_temp = std::cell::Cell::new(false);
        restore_by_copy_with(
            &source,
            &destination,
            |file| {
                assert!(source.exists(), "source must stay until sync completes");
                assert!(
                    !destination.exists(),
                    "destination must not appear before temp file is synced"
                );
                file.sync_all()?;
                synced.set(true);
                Ok(())
            },
            |temp_path, dest| {
                assert!(
                    synced.get(),
                    "sync_all must run before renaming temp into place"
                );
                assert_ne!(temp_path, dest, "copy must stage into a temp file first");
                assert_eq!(temp_path.parent(), dest.parent());
                assert_eq!(fs::read(temp_path).unwrap(), b"video payload");
                assert!(
                    source.exists(),
                    "source must stay until placement completes"
                );
                placed_from_temp.set(true);
                place_temp_without_overwrite(temp_path, dest)
            },
        )
        .unwrap();

        assert!(synced.get());
        assert!(placed_from_temp.get());
        assert!(!source.exists(), "source must be removed after placement");
        assert_eq!(fs::read(&destination).unwrap(), b"video payload");
        let leftover: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftover, vec![std::ffi::OsString::from("restored.mp4")]);
    }

    #[test]
    fn copy_restore_preserves_source_and_cleans_temp_when_sync_fails() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("staged.mp4");
        let destination = dir.path().join("restored.mp4");
        fs::write(&source, b"precious bytes").unwrap();

        let err = restore_by_copy_with(
            &source,
            &destination,
            |_| Err(io::Error::other("simulated sync_all failure")),
            place_temp_without_overwrite,
        )
        .expect_err("sync failure must abort copy restore");

        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert_eq!(fs::read(&source).unwrap(), b"precious bytes");
        assert!(!destination.exists());
        let leftover: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftover, vec![std::ffi::OsString::from("staged.mp4")]);
    }

    #[test]
    fn copy_restore_refuses_concurrent_overwrite_and_cleans_temp() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("staged.mp4");
        let destination = dir.path().join("restored.mp4");
        fs::write(&source, b"backup bytes").unwrap();

        let err = restore_by_copy_with(
            &source,
            &destination,
            fs::File::sync_all,
            |temp_path, dest| {
                fs::write(dest, b"concurrent new file").unwrap();
                place_temp_without_overwrite(temp_path, dest)
            },
        )
        .expect_err("concurrent destination must fail with AlreadyExists");

        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&destination).unwrap(), b"concurrent new file");
        assert_eq!(fs::read(&source).unwrap(), b"backup bytes");
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["restored.mp4", "staged.mp4"]);
    }

    /// Last-resort placement when neither a no-replace rename nor a hard link works: an occupied
    /// destination must fail, not be replaced by a plain rename.
    #[test]
    fn exclusive_copy_fallback_never_replaces_an_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let temp = dir.path().join("restore.tmp");
        let destination = dir.path().join("restored.mp4");
        fs::write(&temp, b"backup bytes").unwrap();
        fs::write(&destination, b"concurrent new file").unwrap();

        let err = move_by_exclusive_copy(&temp, &destination).expect_err("occupied destination");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&destination).unwrap(), b"concurrent new file");
        assert_eq!(fs::read(&temp).unwrap(), b"backup bytes");

        fs::remove_file(&destination).unwrap();
        move_by_exclusive_copy(&temp, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"backup bytes");
        assert!(!temp.exists());
    }

    /// Delete staging must not replace an entry that appears in the staging directory.
    #[test]
    fn delete_staging_never_replaces_an_existing_staged_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mp4");
        fs::write(&path, b"original").unwrap();
        let staged = prepare_delete_stage(&path, 7).unwrap();
        fs::write(&staged, b"appeared after prepare").unwrap();

        let err = OsFileRemover
            .stage_for_delete(&path, &staged)
            .expect_err("occupied staging entry");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read(&staged).unwrap(), b"appeared after prepare");

        fs::remove_file(&staged).unwrap();
        OsFileRemover.stage_for_delete(&path, &staged).unwrap();
        assert_eq!(fs::read(&staged).unwrap(), b"original");
        assert!(!path.exists());
    }

    /// The fallback where no no-replace move exists is one atomic rename, so it cannot unlink a
    /// file swapped in at the user's path; it still refuses an occupied staging name.
    #[test]
    fn plain_rename_into_staging_moves_in_one_step_and_refuses_an_occupied_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mp4");
        fs::write(&path, b"original").unwrap();
        let staged = prepare_delete_stage(&path, 8).unwrap();
        fs::write(&staged, b"occupied").unwrap();
        let err = plain_rename_into_staging(&path, &staged).expect_err("occupied staging name");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"original");

        fs::remove_file(&staged).unwrap();
        plain_rename_into_staging(&path, &staged).unwrap();
        assert_eq!(fs::read(&staged).unwrap(), b"original");
        assert!(!path.exists());
    }

    /// Makes the hard link, then lets a test step change the files the way an external program
    /// could between linking and the identity check.
    struct RaceAfterLink<F: Fn(&Path, &Path) + Send + Sync> {
        before_link: bool,
        race: F,
    }

    impl<F: Fn(&Path, &Path) + Send + Sync> FileRemover for RaceAfterLink<F> {
        fn remove(&self, _path: &Path, _mode: DeleteMode) -> io::Result<RemoveOutcome> {
            unreachable!("link tests do not remove")
        }

        fn create_link(
            &self,
            path: &Path,
            survivor: &Path,
            kind: dupesift_ipc::LinkKind,
        ) -> io::Result<()> {
            if self.before_link {
                (self.race)(path, survivor);
            }
            create_file_link(path, survivor, kind)?;
            if !self.before_link {
                (self.race)(path, survivor);
            }
            Ok(())
        }
    }

    fn keeper_stamp(path: &Path) -> (i64, i64) {
        let meta = fs::metadata(path).unwrap();
        (
            i64::try_from(meta.len()).unwrap(),
            metadata_mtime_ns(&meta).unwrap(),
        )
    }

    #[test]
    fn failed_link_check_keeps_a_file_an_external_program_put_at_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = dir.path().join("keeper.mp4");
        let path = dir.path().join("removed.mp4");
        fs::write(&keeper, b"keeper").unwrap();
        let (size, mtime) = keeper_stamp(&keeper);
        let remover = RaceAfterLink {
            before_link: false,
            race: |path: &Path, _: &Path| {
                fs::remove_file(path).unwrap();
                fs::write(path, b"someone else's file").unwrap();
            },
        };

        remover
            .create_link_verified(&path, &keeper, dupesift_ipc::LinkKind::Hard, size, mtime)
            .expect_err("the path no longer holds the link");
        assert_eq!(fs::read(&path).unwrap(), b"someone else's file");
        assert_eq!(fs::read(&keeper).unwrap(), b"keeper");
    }

    #[test]
    fn failed_link_check_still_removes_its_own_link_when_the_keeper_was_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = dir.path().join("keeper.mp4");
        let path = dir.path().join("removed.mp4");
        fs::write(&keeper, b"keeper").unwrap();
        let (size, mtime) = keeper_stamp(&keeper);
        let remover = RaceAfterLink {
            before_link: true,
            race: |_: &Path, survivor: &Path| {
                let replacement = survivor.with_extension("new");
                fs::write(&replacement, b"replaced keeper").unwrap();
                fs::rename(&replacement, survivor).unwrap();
            },
        };

        remover
            .create_link_verified(&path, &keeper, dupesift_ipc::LinkKind::Hard, size, mtime)
            .expect_err("the keeper changed during replacement");
        assert!(!path.exists(), "the link made here must be cleaned up");
        assert_eq!(fs::read(&keeper).unwrap(), b"replaced keeper");
    }

    #[test]
    fn undo_symlink_windows_and_unix_handle_both_race_windows() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = dir.path().join("keeper.mp4");
        fs::write(&keeper, b"keeper payload").unwrap();

        // Window 1 with symbolic link: replaced with a regular file before move.
        let link1 = dir.path().join("sym1.mp4");
        if let Err(error) = create_file_link(&link1, &keeper, dupesift_ipc::LinkKind::Symbolic) {
            if cfg!(windows) && error.raw_os_error() == Some(1314) {
                return;
            }
            panic!("failed to create test symlink: {error}");
        }
        let remover1 = RaceBeforeMoveRemover {
            new_file_bytes: b"symlink window1 user file".to_vec(),
            conflict_on_rollback_bytes: None,
            restore_calls: std::sync::atomic::AtomicUsize::new(0),
            backup_path: std::sync::Mutex::new(None),
        };
        let err1 = remover1
            .restore_replacement(&link1, &keeper, dupesift_ipc::LinkKind::Symbolic)
            .expect_err("symlink window 1 mismatch must fail undo");
        assert_eq!(err1.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            remover1
                .restore_calls
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert_eq!(fs::read(&link1).unwrap(), b"symlink window1 user file");

        // Window 2 with symbolic link: new file created before rollback move.
        let link2 = dir.path().join("sym2.mp4");
        create_file_link(&link2, &keeper, dupesift_ipc::LinkKind::Symbolic)
            .expect("create second test symlink");
        let remover2 = RaceBeforeRollbackRemover {
            concurrent_bytes: b"symlink window2 user file".to_vec(),
            backup_path: std::sync::Mutex::new(None),
        };
        let err2 = remover2
            .restore_replacement(&link2, &keeper, dupesift_ipc::LinkKind::Symbolic)
            .expect_err("symlink window 2 conflict must fail undo");
        assert_eq!(err2.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&link2).unwrap(), b"symlink window2 user file");
        let retained_backup = remover2
            .backup_path
            .lock()
            .unwrap()
            .clone()
            .expect("backup path recorded");
        assert!(
            fs::symlink_metadata(&retained_backup)
                .unwrap()
                .file_type()
                .is_symlink(),
            "retained temp backup must still be the symbolic link"
        );
        assert_eq!(fs::read_link(&retained_backup).unwrap(), keeper);
    }
}

impl FileRemover for OsFileRemover {
    fn remove_missing(&self, _path: &Path, _mode: DeleteMode) -> io::Result<RemoveOutcome> {
        Ok(RemoveOutcome::AlreadyAbsent)
    }

    fn begin_link_delete_batch(&self) -> io::Result<Option<Box<dyn FileRemover + '_>>> {
        Ok(Some(Box::new(NativeTrashBatch::for_links(OsNativeTrash)?)))
    }

    fn begin_restore_batch(&self) -> io::Result<Option<Box<dyn FileRemover + '_>>> {
        match NativeTrashBatch::for_restore(OsNativeTrash) {
            Ok(batch) => Ok(Some(Box::new(batch))),
            Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn trash_for_link(&self, path: &Path) -> io::Result<RemoveOutcome> {
        NativeTrashBatch::for_links(OsNativeTrash)?.trash_for_link(path)
    }

    fn remove(&self, path: &Path, mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        let absent_before = path_is_absent(path);
        let result = match mode {
            DeleteMode::Trash => {
                // 1. 데스크톱 환경(Windows, macOS, Desktop Linux)의 네이티브 휴지통 먼저 시도
                match trash::delete(path).map_err(trash_io_error) {
                    Ok(()) => Ok(RemoveOutcome::Trashed),
                    Err(trash_err) => {
                        // 2. 데스크톱 휴지통이 실패하는 환경(Docker / Linux headless / Unraid NAS 등)에서는
                        // 공유 폴더 또는 볼륨 루트의 .Recycle.Bin으로 안전하게 이동
                        match move_to_recycle_bin(path) {
                            Ok(()) => {
                                tracing::info!(
                                    path = %crate::redact::redact_fs_path(path),
                                    trash_error = %trash_err,
                                    "trash::delete 실패 후 .Recycle.Bin으로 대체 이동 성공"
                                );
                                Ok(RemoveOutcome::TrashedWithoutUndo)
                            }
                            Err(recycle_err) => Err(std::io::Error::other(format!(
                                "휴지통 이동 실패: {trash_err}; .Recycle.Bin 이동 실패: {recycle_err}"
                            ))),
                        }
                    }
                }
            }
            DeleteMode::Permanent => {
                std::fs::remove_file(path).map(|()| RemoveOutcome::PermanentlyDeleted)
            }
        };
        match result {
            Ok(_) if absent_before => Ok(RemoveOutcome::AlreadyAbsent),
            Ok(outcome) => Ok(outcome),
            Err(err) if path_is_absent(path) => {
                let _ = err;
                Ok(RemoveOutcome::AlreadyAbsent)
            }
            Err(err) => Err(err),
        }
    }

    fn restore(&self, path: &Path) -> std::io::Result<bool> {
        match self.begin_restore_batch()? {
            Some(batch) => batch.restore(path),
            None => Ok(false),
        }
    }

    fn restore_identified(&self, path: &Path, identity: RestoreIdentity) -> io::Result<bool> {
        match self.begin_restore_batch()? {
            Some(batch) => batch.restore_identified(path, identity),
            None => Ok(false),
        }
    }
}

/// NAS / Unraid / Docker 환경에서 데스크톱 휴지통(XDG Trash)이 동작하지 않을 때,
/// 파일이 위치한 공유 폴더 또는 볼륨 루트의 `.Recycle.Bin` 디렉토리로 안전하게 이동시킵니다.
pub(crate) fn move_to_recycle_bin(path: &Path) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "상위 디렉토리가 없습니다")
    })?;

    // 1. 조상 디렉토리 중 이미 `.Recycle.Bin` 폴더가 존재하는 공유 루트 탐색
    let mut found_ancestor = None;
    for ancestor in parent.ancestors() {
        if ancestor.join(".Recycle.Bin").is_dir() {
            found_ancestor = Some(ancestor.to_path_buf());
            break;
        }
    }

    // 2. 기존 `.Recycle.Bin`이 없다면 기준 디렉토리(base_dir) 결정
    let base_dir = if let Some(ancestor) = found_ancestor {
        ancestor
    } else if let Some(media_path) = crate::settings::media_dir_env() {
        if path.starts_with(&media_path) {
            media_path
        } else {
            determine_fallback_base(parent)
        }
    } else {
        determine_fallback_base(parent)
    };

    let recycle_root = base_dir.join(".Recycle.Bin");
    if !recycle_root.exists() {
        std::fs::create_dir_all(&recycle_root)?;
    }

    // 3. 상대 경로를 보존하여 대상 경로 구성
    let relative_path = path
        .strip_prefix(&base_dir)
        .unwrap_or_else(|_| Path::new(path.file_name().unwrap_or_default()));

    let target_dest = recycle_root.join(relative_path);
    if let Some(target_parent) = target_dest.parent()
        && !target_parent.exists()
    {
        std::fs::create_dir_all(target_parent)?;
    }

    // 파일명 충돌과 동시 삭제가 기존 휴지통 파일을 덮어쓰지 않도록
    // 파일시스템 수준의 no-clobber 생성/하드링크를 사용한다.
    let stem = target_dest
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = target_dest
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for suffix in 0..u32::MAX {
        let final_dest = if suffix == 0 && !target_dest.exists() {
            target_dest.clone()
        } else {
            target_dest.with_file_name(format!("{stem}_{timestamp}_{suffix}{ext}"))
        };
        match move_file_without_overwrite(path, &final_dest) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "휴지통에서 사용 가능한 파일명을 찾지 못했습니다",
    ))
}

fn move_file_without_overwrite(source: &Path, destination: &Path) -> io::Result<()> {
    match fs::hard_link(source, destination) {
        Ok(()) => {
            if let Err(err) = fs::remove_file(source) {
                let _ = fs::remove_file(destination);
                return Err(err);
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(err),
        Err(_) => move_by_exclusive_copy(source, destination),
    }
}

/// Copies `source` into a destination created with `create_new`, then removes `source`.
/// The exclusive create is the no-overwrite guarantee, so there is no check-then-rename window.
fn move_by_exclusive_copy(source: &Path, destination: &Path) -> io::Result<()> {
    let mut target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    // Same durability as `restore_by_copy_with`: the copy is on disk before the source goes.
    let copy_result = (|| {
        let mut input = fs::File::open(source)?;
        let metadata = input.metadata()?;
        io::copy(&mut input, &mut target)?;
        target.set_permissions(metadata.permissions())?;
        if let Ok(modified) = metadata.modified() {
            target.set_times(std::fs::FileTimes::new().set_modified(modified))?;
        }
        target.sync_all()
    })();
    if let Err(err) = copy_result {
        drop(target);
        let _ = fs::remove_file(destination);
        return Err(err);
    }
    drop(target);
    #[cfg(unix)]
    sync_parent_dir(destination);
    if let Err(err) = fs::remove_file(source) {
        let _ = fs::remove_file(destination);
        return Err(err);
    }
    Ok(())
}

fn determine_fallback_base(parent: &Path) -> PathBuf {
    // Linux 환경(예: /media/... 또는 /mnt/user/... 등)에서 공유 루트 추정
    let components: Vec<_> = parent.components().collect();
    if components.len() >= 2 {
        let first = components[0].as_os_str();
        let second = components[1].as_os_str();
        if first == "/" && second == "media" {
            return PathBuf::from("/media");
        }
        if components.len() >= 4 && second == "mnt" {
            let mut p = PathBuf::new();
            for c in components.iter().take(4) {
                p.push(c);
            }
            return p;
        }
    }
    parent.to_path_buf()
}

fn path_is_absent(path: &Path) -> bool {
    matches!(
        std::fs::symlink_metadata(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[i64]) -> Vec<FileId> {
        v.iter().map(|&i| FileId(i)).collect()
    }

    #[test]
    fn deletes_the_selected_non_best_members() {
        let members = ids(&[1, 2, 3]);
        let got = plan_deletion(&members, Some(FileId(1)), &ids(&[2, 3]), false)
            .expect("non-best selection is allowed");
        assert_eq!(got, ids(&[2, 3]));
    }

    #[test]
    fn empty_selection_is_rejected() {
        assert_eq!(
            plan_deletion(&ids(&[1, 2]), None, &[], false),
            Err(DeleteReject::NoneSelected)
        );
    }

    #[test]
    fn member_outside_the_group_is_rejected() {
        assert_eq!(
            plan_deletion(&ids(&[1, 2]), None, &ids(&[2, 9]), false),
            Err(DeleteReject::UnknownMember)
        );
    }

    #[test]
    fn deleting_every_member_is_rejected() {
        assert_eq!(
            plan_deletion(&ids(&[1, 2]), None, &ids(&[1, 2]), true),
            Err(DeleteReject::DeleteAll)
        );
        assert_eq!(
            plan_deletion(&ids(&[1, 2]), None, &ids(&[1, 1, 2]), true),
            Err(DeleteReject::DeleteAll)
        );
    }

    #[test]
    fn deleting_best_without_confirmation_is_rejected() {
        assert_eq!(
            plan_deletion(&ids(&[1, 2, 3]), Some(FileId(1)), &ids(&[1, 2]), false),
            Err(DeleteReject::BestUnconfirmed)
        );
    }

    #[test]
    fn deleting_best_with_confirmation_is_allowed() {
        let got = plan_deletion(&ids(&[1, 2, 3]), Some(FileId(1)), &ids(&[1, 2]), true)
            .expect("acknowledged best deletion proceeds");
        assert_eq!(got, ids(&[1, 2]));
    }

    #[test]
    fn duplicate_selection_is_de_duplicated() {
        let got = plan_deletion(&ids(&[1, 2, 3]), None, &ids(&[2, 2, 3]), false)
            .expect("dedup keeps first-seen order");
        assert_eq!(got, ids(&[2, 3]));
    }

    #[cfg(windows)]
    #[test]
    fn windows_restore_rename_preserves_file_identity_without_copy() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("staged.mp4");
        let destination = dir.path().join("original.mp4");
        fs::write(&source, b"video payload").expect("write staged file");
        let before = same_file::Handle::from_path(&source).expect("source identity");

        restore_staged_without_overwrite(&source, &destination).expect("restore without overwrite");

        let after = same_file::Handle::from_path(&destination).expect("destination identity");
        assert_eq!(before, after, "MoveFileEx must preserve the file identity");
        assert!(!source.exists(), "the staged source must move, not copy");
        assert_eq!(
            fs::read(destination).expect("read restored"),
            b"video payload"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_restore_rename_refuses_to_overwrite_an_existing_destination() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("staged.mp4");
        let destination = dir.path().join("original.mp4");
        fs::write(&source, b"staged").expect("write staged");
        fs::write(&destination, b"external replacement").expect("write destination");

        let error = restore_staged_without_overwrite(&source, &destination)
            .expect_err("occupied destination must fail");

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(source).expect("source retained"), b"staged");
        assert_eq!(
            fs::read(destination).expect("destination retained"),
            b"external replacement"
        );
    }

    #[test]
    fn os_remover_is_idempotent_when_the_file_is_already_gone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("already-deleted.mp4");
        assert!(!missing.exists());
        assert_eq!(
            OsFileRemover
                .remove(&missing, DeleteMode::Permanent)
                .expect("removing an absent path is idempotent success"),
            RemoveOutcome::AlreadyAbsent,
        );
        assert_eq!(
            OsFileRemover
                .remove(&missing, DeleteMode::Trash)
                .expect("trashing an absent path is idempotent success"),
            RemoveOutcome::AlreadyAbsent,
            "an already-gone path is not a successful trash (W1-5)",
        );
    }

    #[test]
    fn os_remover_permanently_deletes_a_real_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let victim = dir.path().join("dupe.mp4");
        std::fs::write(&victim, b"payload").expect("write file");
        assert!(victim.exists());
        assert_eq!(
            OsFileRemover
                .remove(&victim, DeleteMode::Permanent)
                .expect("a present file is removed"),
            RemoveOutcome::PermanentlyDeleted,
        );
        assert!(!victim.exists(), "the file is gone from disk");
    }

    #[test]
    #[cfg_attr(
        not(feature = "os-tests"),
        ignore = "실제 휴지통에 파일을 보낸다(--features os-tests)"
    )]
    fn os_remover_reports_a_real_trash_landing_as_trashed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let victim = dir.path().join("trash-me.mp4");
        std::fs::write(&victim, b"payload").expect("write file");
        assert!(victim.exists());
        assert_eq!(
            OsFileRemover
                .remove(&victim, DeleteMode::Trash)
                .expect("a present file is trashed"),
            RemoveOutcome::Trashed,
        );
        assert!(!victim.exists(), "the file left its original location");
    }

    #[cfg(windows)]
    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn os_remover_handles_a_readonly_file_without_panic() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ro = dir.path().join("readonly.mp4");
        std::fs::write(&ro, b"payload").expect("write file");
        let mut perms = std::fs::metadata(&ro).expect("meta").permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&ro, perms).expect("set readonly");

        match OsFileRemover.remove(&ro, DeleteMode::Permanent) {
            Ok(_) => assert!(!ro.exists(), "a 'successful' removal really deleted it"),
            Err(err) => {
                assert_ne!(
                    err.kind(),
                    std::io::ErrorKind::NotFound,
                    "a present-but-unremovable file must not look vanished: {err:?}"
                );
                assert!(ro.exists(), "an errored removal left the file in place");
                let mut perms = std::fs::metadata(&ro).expect("meta").permissions();
                perms.set_readonly(false);
                std::fs::set_permissions(&ro, perms).expect("clear readonly");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn os_remover_errs_without_panic_on_a_locked_file() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let locked = dir.path().join("locked.mp4");
        std::fs::write(&locked, b"payload").expect("write file");
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked)
            .expect("hold an exclusive handle");

        let err = OsFileRemover
            .remove(&locked, DeleteMode::Permanent)
            .expect_err("a locked file cannot be removed");
        assert_ne!(
            err.kind(),
            std::io::ErrorKind::NotFound,
            "a locked-but-present file must not look like a vanished one: {err:?}"
        );
        drop(handle);
    }

    #[test]
    fn move_to_recycle_bin_moves_file_into_recycle_bin() {
        let dir = tempfile::tempdir().expect("tempdir");
        let share_dir = dir.path().join("media");
        std::fs::create_dir_all(&share_dir).expect("create media");
        let victim = share_dir.join("test_video.mp4");
        std::fs::write(&victim, b"dummy content").expect("write file");
        assert!(victim.exists());

        move_to_recycle_bin(&victim).expect("move_to_recycle_bin should succeed");
        assert!(!victim.exists(), "original file must be gone");

        let recycle_file = share_dir.join(".Recycle.Bin").join("test_video.mp4");
        assert!(recycle_file.exists(), "file should exist in .Recycle.Bin");
        let content = std::fs::read(&recycle_file).expect("read file");
        assert_eq!(content, b"dummy content");
    }

    #[test]
    fn move_to_recycle_bin_handles_file_name_collision() {
        let dir = tempfile::tempdir().expect("tempdir");
        let share_dir = dir.path().join("media");
        let recycle_dir = share_dir.join(".Recycle.Bin");
        std::fs::create_dir_all(&recycle_dir).expect("create recycle bin");

        // 미리 동일 이름의 파일 생성
        let existing = recycle_dir.join("dup.mp4");
        std::fs::write(&existing, b"old content").expect("write existing");

        let victim = share_dir.join("dup.mp4");
        std::fs::write(&victim, b"new content").expect("write victim");

        move_to_recycle_bin(&victim).expect("move_to_recycle_bin should succeed with collision");
        assert!(!victim.exists(), "victim must be moved");
        assert!(existing.exists(), "existing file must remain");
        assert_eq!(std::fs::read(&existing).expect("read"), b"old content");

        // 충돌 회피용 타임스탬프 파일이 생성되었는지 확인
        let entries: Vec<_> = std::fs::read_dir(&recycle_dir)
            .expect("read dir")
            .filter_map(std::result::Result::ok)
            .collect();
        assert_eq!(entries.len(), 2, "must have 2 files in .Recycle.Bin");
    }

    #[cfg(unix)]
    #[test]
    fn move_to_recycle_bin_preserves_restrictive_file_permissions() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let dir = tempfile::tempdir().expect("tempdir");
        let share_dir = dir.path().join("media");
        std::fs::create_dir_all(&share_dir).expect("create media");
        let victim = share_dir.join("private.mp4");
        std::fs::write(&victim, b"private content").expect("write file");
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o600))
            .expect("restrict file permissions");

        move_to_recycle_bin(&victim).expect("move file");

        let moved = share_dir.join(".Recycle.Bin").join("private.mp4");
        let mode = std::fs::metadata(moved).expect("stat moved file").mode() & 0o777;
        assert_eq!(mode, 0o600, "trash must not make private media readable");
    }

    #[test]
    fn metadata_mtime_ns_matches_indexer_for_pre_epoch_file() {
        use std::time::{Duration, UNIX_EPOCH};

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pre-1970.mp4");
        let file = fs::File::create(&path).expect("create file");
        let pre_epoch = UNIX_EPOCH - Duration::from_secs(3_600);
        file.set_times(fs::FileTimes::new().set_modified(pre_epoch))
            .expect("set pre-1970 mtime");
        drop(file);

        let meta = fs::metadata(&path).expect("stat pre-1970 file");
        let expected = crate::indexing::mtime_nanos(&meta);
        assert_eq!(expected, -3_600_000_000_000);
        assert_eq!(
            metadata_mtime_ns(&meta),
            Some(expected),
            "delete::metadata_mtime_ns must agree with indexing::mtime_nanos for pre-1970 files"
        );
    }

    #[test]
    fn trash_errors_reach_logs_without_paths() {
        let secret = "/synthetic/private-folder/secret-title.mp4";
        for error in [
            trash::Error::CouldNotAccess {
                target: secret.to_owned(),
            },
            trash::Error::CanonicalizePath {
                original: PathBuf::from(secret),
            },
            trash::Error::RestoreCollision {
                path: PathBuf::from(secret),
                remaining_items: Vec::new(),
            },
            trash::Error::Unknown {
                description: format!("failed on {secret}"),
            },
        ] {
            let text = trash_io_error(error).to_string();
            assert!(!text.contains("secret-title"), "{text}");
        }
        let collision = trash_io_error(trash::Error::RestoreCollision {
            path: PathBuf::from(secret),
            remaining_items: Vec::new(),
        });
        assert_eq!(collision.kind(), io::ErrorKind::AlreadyExists);
    }
}
