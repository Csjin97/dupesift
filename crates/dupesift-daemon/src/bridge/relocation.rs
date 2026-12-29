//! Moving a registered folder to the path it now lives at, on the user's confirmation.
//!
//! The index rows move with their IDs, so review decisions, groups and fingerprints follow the
//! files. A full scan of the new path then checks every file again: one whose size or mtime
//! differs is re-analysed by the ordinary change path, and one that is gone follows the missing
//! rule. Nothing here switches a folder on its own: matching relative paths, sizes and mtimes is
//! not enough evidence that a folder moved rather than was copied, and none of the photo and
//! media managers surveyed switch a library path silently either.
//! Deleted rows keep their old path so undo still points at where the file was.

use super::{DaemonRequestHandler, DaemonSettings, NormalizedPath, unix_now};
use dupesift_db::repo::{RelocationOutcome, RelocationRefusal, RelocationRepo};

/// Why a relocation was not applied. Nothing changed in any of these cases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelocateRefusal {
    /// The old path is not a registered folder.
    NotRegistered,
    /// The new path is not absolute.
    NotAbsolute,
    /// The old folder can still be listed, so the new one is a copy, not a move.
    SourceOnline,
    /// The new folder cannot be listed; a permission error is no evidence of a move.
    TargetUnreadable,
    /// The new folder is, contains or lies inside another registered folder.
    OverlapsRegistered,
    /// The index refused (overlap, rows already under the new path, running work, a delete
    /// batch in flight, a decision conflict).
    Index(RelocationRefusal),
}

impl RelocateRefusal {
    /// Stable code and an English detail for the action reply; the UI shows its own text.
    #[must_use]
    pub fn code(&self) -> (&'static str, &'static str) {
        match self {
            Self::NotRegistered => ("RELOCATE_NOT_REGISTERED", "not a registered folder"),
            Self::NotAbsolute => ("RELOCATE_NOT_ABSOLUTE", "the new path is not absolute"),
            Self::SourceOnline => (
                "RELOCATE_SOURCE_ONLINE",
                "the old folder is still reachable; the new one is a copy",
            ),
            Self::TargetUnreadable => (
                "RELOCATE_TARGET_UNREADABLE",
                "the new folder cannot be read",
            ),
            Self::OverlapsRegistered => (
                "RELOCATE_OVERLAPS_REGISTERED",
                "the new folder overlaps another registered folder",
            ),
            Self::Index(RelocationRefusal::Overlapping) => {
                ("RELOCATE_OVERLAPPING", "the old and new folders overlap")
            }
            Self::Index(RelocationRefusal::TargetInUse { .. }) => (
                "RELOCATE_TARGET_IN_USE",
                "files under the new folder are already indexed",
            ),
            Self::Index(RelocationRefusal::TaskRunning) => (
                "RELOCATE_TASK_RUNNING",
                "work under the old folder is running; try again shortly",
            ),
            Self::Index(RelocationRefusal::DeletePending) => (
                "RELOCATE_DELETE_PENDING",
                "a delete under the old folder has not finished",
            ),
            Self::Index(RelocationRefusal::StagingConflict) => (
                "RELOCATE_STAGING_CONFLICT",
                "saved decisions conflict at the new paths",
            ),
        }
    }
}

/// Result of [`DaemonRequestHandler::relocate_folder`].
pub type RelocateResult =
    dupesift_core::Result<std::result::Result<RelocationOutcome, RelocateRefusal>>;

/// Rows sampled from the offline folder when suggesting a relocation.
pub const SUGGEST_SAMPLE: usize = 64;
/// Share of sampled rows that must be found unchanged under the new folder.
pub const SUGGEST_MIN_PERCENT: usize = 90;

/// A registered folder the newly added folder looks like the moved copy of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub old: String,
    pub matched: usize,
    pub sampled: usize,
}

fn overlaps(a: &NormalizedPath, b: &NormalizedPath) -> bool {
    let (a, b) = (a.compare_key(), b.compare_key());
    let (a, b) = (a.trim_end_matches('/'), b.trim_end_matches('/'));
    a == b
        || b.strip_prefix(a).is_some_and(|rest| rest.starts_with('/'))
        || a.strip_prefix(b).is_some_and(|rest| rest.starts_with('/'))
}

impl DaemonRequestHandler {
    /// Replaces registered folder `old` with `new` and moves the index rows under it, then scans
    /// `new` in full. Refuses, changing nothing, when the evidence does not show a move.
    ///
    /// Holds the settings write lock for the whole check-and-apply, so no settings save can
    /// interleave with it. The action dispatcher already holds the work lease (refused while a
    /// reset runs), the same order a settings save uses. With `apply` false the whole change runs
    /// and is rolled back: the outcome is a preview and nothing changes.
    ///
    /// # Errors
    ///
    /// Fails on a database error; the transaction is rolled back and nothing changed.
    pub fn relocate_folder(&self, old: &str, new: &str, apply: bool) -> RelocateResult {
        let _write = self.settings_write.blocking_lock();
        self.relocate_folder_locked(old, new, apply)
    }

    /// The action reply: accepted with the moved row counts, or refused with a stable code.
    pub(super) fn relocate_folder_reply(&self, old: &str, new: &str, apply: bool) -> super::Reply {
        use dupesift_ipc::protocol::ActionResult;
        let result = match self.relocate_folder(old, new, apply) {
            Ok(result) => result,
            Err(err) => return super::internal(&err),
        };
        let (accepted, code, detail, params) = match result {
            Ok(outcome) => (
                true,
                if apply {
                    "RELOCATE_APPLIED"
                } else {
                    "RELOCATE_PREVIEW"
                },
                String::new(),
                super::ParamMap::from([
                    ("files".to_owned(), outcome.files.to_string()),
                    ("staging".to_owned(), outcome.staging.to_string()),
                ]),
            ),
            Err(refusal) => {
                let (code, detail) = refusal.code();
                (false, code, detail.to_owned(), super::ParamMap::new())
            }
        };
        super::Reply::single(super::Response::Action(ActionResult {
            accepted,
            detail,
            code: Some(code.to_owned()),
            params,
        }))
    }

    /// A registered folder that `new` looks like the moved copy of, for the add-folder dialog to
    /// ask about: the only registered folder that cannot be listed, whose sampled files are at
    /// the same relative paths under `new` with the same size and mtime in at least
    /// [`SUGGEST_MIN_PERCENT`] of the sample. It only suggests; [`Self::relocate_folder`] still
    /// checks everything when the user confirms.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub fn suggest_relocation(&self, new: &str) -> dupesift_core::Result<Option<Suggestion>> {
        let settings = self.with_db(|db| {
            crate::settings::try_load(db)
                .map_err(|err| dupesift_core::Error::Database(err.to_string()))
        })?;
        let new_path = NormalizedPath::new(new);
        let new_native = crate::scan_root_path(new_path.as_str());
        if !new_native.is_absolute() || std::fs::read_dir(&new_native).is_err() {
            return Ok(None);
        }
        let folders: Vec<NormalizedPath> = settings
            .scan_folders
            .iter()
            .map(|f| NormalizedPath::from_storage(f.clone()))
            .collect();
        if folders.iter().any(|f| overlaps(f, &new_path)) {
            return Ok(None);
        }
        let mut offline = folders
            .iter()
            .filter(|f| std::fs::read_dir(crate::scan_root_path(f.as_str())).is_err());
        let (Some(old), None) = (offline.next(), offline.next()) else {
            return Ok(None);
        };
        let (_, sample) = self.with_db(|db| {
            dupesift_db::repo::RelocationRepo::new(db.conn()).sample(old, SUGGEST_SAMPLE)
        })?;
        if sample.is_empty() {
            return Ok(None);
        }
        let matched = sample
            .iter()
            .filter(|(path, size, mtime_ns)| {
                dupesift_db::repo::rebase_storage(path, old.as_str(), new_path.as_str())
                    .and_then(|moved| std::fs::metadata(crate::scan_root_path(&moved)).ok())
                    .is_some_and(|meta| {
                        meta.is_file()
                            && i64::try_from(meta.len()).ok() == Some(*size)
                            && crate::indexing::mtime_nanos(&meta) == *mtime_ns
                    })
            })
            .count();
        let sampled = sample.len();
        Ok(
            (matched * 100 >= sampled * SUGGEST_MIN_PERCENT).then(|| Suggestion {
                old: old.as_str().to_owned(),
                matched,
                sampled,
            }),
        )
    }

    /// The action reply for [`Self::suggest_relocation`].
    pub(super) fn suggest_relocation_reply(&self, new: &str) -> super::Reply {
        use dupesift_ipc::protocol::ActionResult;
        let (code, params) = match self.suggest_relocation(new) {
            Ok(Some(s)) => (
                "RELOCATE_SUGGESTED",
                super::ParamMap::from([
                    ("old".to_owned(), s.old),
                    ("matched".to_owned(), s.matched.to_string()),
                    ("sampled".to_owned(), s.sampled.to_string()),
                ]),
            ),
            Ok(None) => ("RELOCATE_NO_SUGGESTION", super::ParamMap::new()),
            Err(err) => return super::internal(&err),
        };
        super::Reply::single(super::Response::Action(ActionResult {
            accepted: true,
            detail: String::new(),
            code: Some(code.to_owned()),
            params,
        }))
    }

    fn relocate_folder_locked(&self, old: &str, new: &str, apply: bool) -> RelocateResult {
        let previous = self.with_db(|db| {
            crate::settings::try_load(db)
                .map_err(|err| dupesift_core::Error::Database(err.to_string()))
        })?;
        let old_path = NormalizedPath::new(old);
        let new_path = NormalizedPath::new(new);
        let Some(index) = previous
            .scan_folders
            .iter()
            .position(|folder| NormalizedPath::new(folder).compare_key() == old_path.compare_key())
        else {
            return Ok(Err(RelocateRefusal::NotRegistered));
        };
        let new_native = crate::scan_root_path(new_path.as_str());
        if !new_native.is_absolute() {
            return Ok(Err(RelocateRefusal::NotAbsolute));
        }
        if previous
            .scan_folders
            .iter()
            .enumerate()
            .any(|(i, folder)| i != index && overlaps(&NormalizedPath::new(folder), &new_path))
        {
            return Ok(Err(RelocateRefusal::OverlapsRegistered));
        }
        let registered = NormalizedPath::from_storage(previous.scan_folders[index].clone());
        if std::fs::read_dir(crate::scan_root_path(registered.as_str())).is_ok() {
            return Ok(Err(RelocateRefusal::SourceOnline));
        }
        if std::fs::read_dir(&new_native).is_err() {
            return Ok(Err(RelocateRefusal::TargetUnreadable));
        }

        let mut next = previous.clone();
        new_path.as_str().clone_into(&mut next.scan_folders[index]);
        let blob = next
            .to_blob()
            .map_err(|e| dupesift_core::Error::Database(format!("settings encode error: {e}")))?;
        let mut preview = None;
        let applied = self.with_db_mut(|db| {
            let committed = db.transaction(|conn| {
                let outcome = match RelocationRepo::new(conn).relocate(&registered, &new_path)? {
                    Ok(outcome) => outcome,
                    Err(refusal) => return Ok(Err(refusal)),
                };
                if !apply {
                    // Roll the whole change back: a preview reports what would move.
                    preview = Some(outcome);
                    return Err(dupesift_core::Error::Cancelled);
                }
                dupesift_db::repo::DaemonSettingsRepo::new(conn)
                    .save_with_roots(&blob, &next.scan_folders)?;
                Ok(Ok(outcome))
            });
            match (committed, preview.take()) {
                (Err(dupesift_core::Error::Cancelled), Some(outcome)) => Ok(Ok(outcome)),
                (committed, _) => committed,
            }
        })?;
        let outcome = match applied {
            Ok(outcome) => outcome,
            Err(refusal) => return Ok(Err(RelocateRefusal::Index(refusal))),
        };
        if !apply {
            return Ok(Ok(outcome));
        }
        tracing::info!(
            files = outcome.files,
            staging = outcome.staging,
            "relocated a registered folder"
        );
        self.after_relocation(&previous, &next, &registered, &new_path);
        Ok(Ok(outcome))
    }

    /// Runtime side of a committed relocation. A kill before this point is covered by startup,
    /// which scans every registered folder; the new one has no checkpoint and is scanned in full.
    fn after_relocation(
        &self,
        previous: &DaemonSettings,
        next: &DaemonSettings,
        old: &NormalizedPath,
        new: &NormalizedPath,
    ) {
        let generation = self.throttle_control.queue_settings(next.clone());
        self.throttle_control.clear_removed_root_overlap(new);
        if let Some(executor) = &self.scan_executor {
            executor.remove(&[crate::scan_root_path(old.as_str())]);
            executor.submit(
                vec![crate::scan_root_path(new.as_str())],
                next.exclude_rules.clone(),
            );
            self.start_for_scan_request();
        } else {
            let kind = self.task_kind.clone();
            let root = [crate::scan_root_path(new.as_str())];
            if let Err(err) = self.with_db_mut(|db| {
                crate::watcher::enqueue_initial_scan(
                    db,
                    &root,
                    &kind,
                    unix_now(),
                    &next.exclude_rules,
                )
            }) {
                tracing::warn!(error = %err, "could not enqueue the scan of a relocated folder");
            }
        }
        debug_assert_ne!(previous.scan_folders, next.scan_folders);
        tracing::info!(generation, "relocation applied; settings queued");
        self.invalidate_progress_cache();
        self.publish_after_action();
    }
}

#[cfg(test)]
mod tests {
    use super::{RelocateRefusal, overlaps};
    use crate::ShutdownToken;
    use crate::bridge::DaemonRequestHandler;
    use crate::delete::OsFileRemover;
    use dupesift_core::{FileId, NormalizedPath};
    use dupesift_db::repo::{
        FilesRepo, NewFile, RelocationRefusal, ReviewDecision, ReviewDecisionsRepo,
    };
    use dupesift_ipc::DaemonSettings;
    use std::sync::{Arc, Mutex};

    struct Fixture {
        _dir: tempfile::TempDir,
        handler: DaemonRequestHandler,
        old: String,
        new: String,
        ids: [FileId; 2],
    }

    /// Registered folder `old` (missing on disk) with two files and a decision between them;
    /// `new` exists on disk. A second registered folder `other` sits beside them.
    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let slash = |p: std::path::PathBuf| p.to_string_lossy().replace('\\', "/");
        let old = slash(dir.path().join("gone"));
        let new = slash(dir.path().join("moved"));
        let other = slash(dir.path().join("other"));
        std::fs::create_dir(dir.path().join("moved")).unwrap();
        std::fs::create_dir(dir.path().join("other")).unwrap();
        let db = dupesift_db::open_in_memory().unwrap();
        crate::settings::save(
            &db,
            &DaemonSettings {
                scan_folders: vec![old.clone(), other],
                ..Default::default()
            },
        )
        .unwrap();
        let files = FilesRepo::new(db.conn());
        let insert = |name: &str| {
            files
                .insert(&NewFile {
                    path: NormalizedPath::new(format!("{old}/{name}")),
                    size_bytes: 10,
                    mtime_ns: 5,
                    ..Default::default()
                })
                .unwrap()
        };
        let ids = [insert("a.mp4"), insert("b.mp4")];
        ReviewDecisionsRepo::new(db.conn())
            .set_for_files(&ids, ReviewDecision::NotDuplicate, 1)
            .unwrap();
        let handler = DaemonRequestHandler::new(
            Arc::new(Mutex::new(db)),
            ShutdownToken::new(),
            "scan".to_owned(),
            Arc::new(OsFileRemover),
        );
        Fixture {
            _dir: dir,
            handler,
            old,
            new,
            ids,
        }
    }

    fn folders(handler: &DaemonRequestHandler) -> Vec<String> {
        handler
            .with_db(|db| Ok(crate::settings::load(db)))
            .unwrap()
            .scan_folders
    }

    /// Writes `name` under the new folder and makes its index row (under the old folder) carry
    /// the same size and mtime, as a moved file would.
    fn place_moved(f: &Fixture, name: &str, bytes: &[u8]) {
        let path = std::path::Path::new(&f.new).join(name);
        std::fs::write(&path, bytes).unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        let (size, mtime) = (
            i64::try_from(meta.len()).unwrap(),
            crate::indexing::mtime_nanos(&meta),
        );
        f.handler
            .with_db(|db| {
                db.conn()
                    .execute(
                        "UPDATE files SET size_bytes = ?1, mtime_ns = ?2 WHERE path = ?3",
                        rusqlite::params![size, mtime, format!("{}/{name}", f.old)],
                    )
                    .map_err(dupesift_db::map_err)
            })
            .unwrap();
    }

    #[test]
    fn a_folder_holding_the_offline_folders_files_is_suggested_as_its_move() {
        let f = fixture();
        assert_eq!(f.handler.suggest_relocation(&f.new).unwrap(), None);
        place_moved(&f, "a.mp4", b"synthetic-a");
        place_moved(&f, "b.mp4", b"synthetic-b");
        let suggestion = f.handler.suggest_relocation(&f.new).unwrap().unwrap();
        assert_eq!(
            (
                suggestion.old.as_str(),
                suggestion.matched,
                suggestion.sampled
            ),
            (f.old.as_str(), 2, 2)
        );
        assert_eq!(
            folders(&f.handler)[0],
            f.old,
            "a suggestion changes nothing"
        );

        // One of two files changed: below the share a move needs.
        std::fs::write(
            std::path::Path::new(&f.new).join("b.mp4"),
            b"different size",
        )
        .unwrap();
        assert_eq!(f.handler.suggest_relocation(&f.new).unwrap(), None);
    }

    #[test]
    fn no_suggestion_without_exactly_one_offline_folder_or_a_readable_new_folder() {
        let f = fixture();
        place_moved(&f, "a.mp4", b"synthetic-a");
        place_moved(&f, "b.mp4", b"synthetic-b");
        let missing = format!("{}/not-there", f.new);
        assert_eq!(f.handler.suggest_relocation(&missing).unwrap(), None);
        assert_eq!(f.handler.suggest_relocation("relative/path").unwrap(), None);
        // A second registered folder goes offline: which one moved is ambiguous.
        let other = folders(&f.handler)[1].clone();
        std::fs::remove_dir(&other).unwrap();
        assert_eq!(f.handler.suggest_relocation(&f.new).unwrap(), None);
    }

    #[test]
    fn relocation_moves_rows_keeps_decisions_and_replaces_the_folder() {
        let f = fixture();
        // A preview reports the same counts and changes nothing.
        let preview = f
            .handler
            .relocate_folder(&f.old, &f.new, false)
            .unwrap()
            .unwrap();
        assert_eq!(preview.files, 2);
        assert_eq!(folders(&f.handler)[0], f.old);
        let row = f
            .handler
            .with_db(|db| FilesRepo::new(db.conn()).get(f.ids[0]))
            .unwrap()
            .unwrap();
        assert!(row.path.as_str().starts_with(&f.old));

        let outcome = f
            .handler
            .relocate_folder(&f.old, &f.new, true)
            .unwrap()
            .unwrap();
        assert_eq!(outcome, preview);
        // Read settings before taking the database lock below: `with_db` does not nest.
        let roots = folders(&f.handler);
        assert_eq!(roots[0], f.new);
        f.handler
            .with_db(|db| {
                let files = FilesRepo::new(db.conn());
                for (id, name) in f.ids.iter().zip(["a.mp4", "b.mp4"]) {
                    let row = files.get(*id)?.unwrap();
                    assert_eq!(row.path.as_str(), format!("{}/{name}", f.new));
                }
                assert_eq!(
                    ReviewDecisionsRepo::new(db.conn()).get_valid_for_pair(f.ids[0], f.ids[1])?,
                    Some(ReviewDecision::NotDuplicate)
                );
                let totals = dupesift_db::repo::ProgressRepo::new(db.conn()).roots(&roots, &[])?;
                assert_eq!(totals.len(), 2);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn refusals_change_nothing() {
        let f = fixture();
        let unchanged = |f: &Fixture| {
            assert_eq!(folders(&f.handler)[0], f.old);
            let row = f
                .handler
                .with_db(|db| FilesRepo::new(db.conn()).get(f.ids[0]))
                .unwrap()
                .unwrap();
            assert!(row.path.as_str().starts_with(&f.old));
        };
        let missing = format!("{}-nowhere", f.new);
        let other = folders(&f.handler)[1].clone();
        let nested = format!("{other}/inside");
        std::fs::create_dir(crate::scan_root_path(&nested)).unwrap();
        for (old, new, expected) in [
            (
                f.new.as_str(),
                f.old.as_str(),
                RelocateRefusal::NotRegistered,
            ),
            (
                f.old.as_str(),
                missing.as_str(),
                RelocateRefusal::TargetUnreadable,
            ),
            (
                f.old.as_str(),
                nested.as_str(),
                RelocateRefusal::OverlapsRegistered,
            ),
            (
                f.old.as_str(),
                "relative/path",
                RelocateRefusal::NotAbsolute,
            ),
        ] {
            assert_eq!(
                f.handler.relocate_folder(old, new, true).unwrap(),
                Err(expected)
            );
            unchanged(&f);
        }
        // Rows already under the new folder: the index refuses and the settings stay.
        f.handler
            .with_db(|db| {
                FilesRepo::new(db.conn()).insert(&NewFile {
                    path: NormalizedPath::new(format!("{}/c.mp4", f.new)),
                    size_bytes: 1,
                    mtime_ns: 1,
                    ..Default::default()
                })?;
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            f.handler.relocate_folder(&f.old, &f.new, true).unwrap(),
            Err(RelocateRefusal::Index(
                RelocationRefusal::TargetInUse { .. }
            ))
        ));
        unchanged(&f);
        // The old folder reappeared: a copy, not a move.
        std::fs::create_dir(crate::scan_root_path(&f.old)).unwrap();
        assert_eq!(
            f.handler.relocate_folder(&f.old, &f.new, true).unwrap(),
            Err(RelocateRefusal::SourceOnline)
        );
        unchanged(&f);
    }

    #[test]
    fn overlap_is_by_component_and_compare_key() {
        let p = |s: &str| NormalizedPath::new(s);
        assert!(overlaps(&p("/media/a"), &p("/media/a/")));
        assert!(overlaps(&p("/media/a"), &p("/media/a/b")));
        assert!(overlaps(&p("/media/a/b"), &p("/media/a")));
        assert!(!overlaps(&p("/media/a"), &p("/media/ab")));
        assert!(!overlaps(&p("/media/a"), &p("/media/b")));
    }
}
