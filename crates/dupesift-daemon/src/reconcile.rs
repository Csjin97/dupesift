use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use dupesift_core::NormalizedPath;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RootObservation {
    Online,
    Unavailable,
}

/// An empty directory listing whose missing files need user confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EmptyObservation {
    pub dir: NormalizedPath,
    pub root: NormalizedPath,
}

/// 완전히 열거한 부모에서 부재를 확인한다. `NotFound` 오류만으로는 마운트 장애와 구분할 수 없다.
pub(crate) struct MissingProbe {
    root: PathBuf,
    directories: HashMap<String, io::Result<HashSet<String>>>,
    pub observation: RootObservation,
    pub empty_observations: Vec<EmptyObservation>,
}

fn read_directory(path: &Path) -> io::Result<HashSet<String>> {
    std::fs::read_dir(path)?
        .map(|entry| entry.map(|entry| name_compare_key(&entry.file_name())))
        .collect()
}

fn name_compare_key(name: &OsStr) -> String {
    NormalizedPath::new(Path::new(name)).compare_key()
}

impl MissingProbe {
    pub fn new(root: &Path) -> Self {
        let contents = read_directory(root);
        let observation = if contents.is_ok() {
            RootObservation::Online
        } else {
            tracing::warn!(
                root = %crate::redact::redact_fs_path(root),
                state = "unavailable",
                "reconcile deferred: cannot list root"
            );
            RootObservation::Unavailable
        };
        Self {
            root: root.to_path_buf(),
            directories: HashMap::from([(NormalizedPath::new(root).compare_key(), contents)]),
            observation,
            empty_observations: Vec::new(),
        }
    }

    pub fn is_missing(&mut self, path: &Path) -> bool {
        self.check_missing(path, false)
    }

    pub fn is_removed_file(&mut self, path: &Path) -> bool {
        self.check_missing(path, true)
    }

    fn check_missing(&mut self, path: &Path, explicit_file: bool) -> bool {
        if self.observation != RootObservation::Online {
            return false;
        }
        let root_key = NormalizedPath::new(&self.root).compare_key();
        if !NormalizedPath::new(path)
            .compare_key()
            .starts_with(&format!("{}/", root_key.trim_end_matches('/')))
        {
            return false;
        }
        let Some(parent) = path.parent() else {
            return false;
        };
        let Some(file_name) = path.file_name() else {
            return false;
        };
        let file_key = name_compare_key(file_name);
        let key = NormalizedPath::new(parent).compare_key();
        if !self.directories.contains_key(&key) {
            self.directories.insert(key.clone(), read_directory(parent));
        }
        match &self.directories[&key] {
            Ok(entries) if entries.is_empty() && !explicit_file => {
                let dir = NormalizedPath::new(parent);
                if !self
                    .empty_observations
                    .iter()
                    .any(|item| item.dir.compare_key() == key)
                {
                    self.empty_observations.push(EmptyObservation {
                        dir,
                        root: NormalizedPath::new(&self.root),
                    });
                }
                tracing::warn!(
                    directory = %crate::redact::redact_fs_path(parent),
                    state = "empty_directory_pending",
                    "reconcile deferred: directory appeared empty"
                );
                false
            }
            Ok(entries) => !entries.contains(&file_key),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && key != NormalizedPath::new(&self.root).compare_key() =>
            {
                self.is_missing(parent)
            }
            Err(error) => {
                tracing::warn!(
                    directory = %crate::redact::redact_fs_path(parent),
                    kind = ?error.kind(),
                    state = "unavailable",
                    "reconcile deferred: cannot list subdirectory"
                );
                false
            }
        }
    }

    pub fn still_online(&self) -> bool {
        read_directory(&self.root).is_ok()
    }

    /// Stores this pass's empty observations as holds. `full_pass` means every active file under
    /// the root was probed, so holds in the subtree that were not observed again are cleared.
    pub fn record_holds(
        &self,
        conn: &rusqlite::Connection,
        full_pass: bool,
        now: i64,
    ) -> dupesift_core::Result<()> {
        let repo = dupesift_db::repo::MissingHoldsRepo::new(conn);
        for observation in &self.empty_observations {
            repo.observe(&observation.dir, &observation.root, now)?;
        }
        if full_pass {
            let observed: Vec<String> = self
                .empty_observations
                .iter()
                .map(|o| o.dir.compare_key())
                .collect();
            repo.retain_under_root(&NormalizedPath::new(&self.root), &observed)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_name_key_matches_full_path(parent: &Path, name: &OsStr) {
        let parent_key = NormalizedPath::new(parent).compare_key();
        let expected = NormalizedPath::new(parent.join(name)).compare_key();
        assert_eq!(format!("{parent_key}/{}", name_compare_key(name)), expected);
    }

    #[test]
    fn empty_directory_records_one_observation() {
        let dir = tempfile::tempdir().unwrap();
        let mut probe = MissingProbe::new(dir.path());
        assert!(!probe.is_missing(&dir.path().join("a.mp4")));
        assert!(!probe.is_missing(&dir.path().join("b.mp4")));
        assert_eq!(probe.empty_observations.len(), 1);
        assert_eq!(
            probe.empty_observations[0].dir,
            NormalizedPath::new(dir.path())
        );
        assert_eq!(
            probe.empty_observations[0].root,
            NormalizedPath::new(dir.path())
        );
    }

    #[test]
    fn nonempty_directory_does_not_record_empty_observation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("present.txt"), b"present").unwrap();
        let mut probe = MissingProbe::new(dir.path());
        assert!(probe.is_missing(&dir.path().join("a.mp4")));
        assert!(probe.empty_observations.is_empty());
    }

    #[test]
    fn directory_cache_stores_name_keys_without_repeating_parent_path() {
        let dir = tempfile::tempdir().unwrap();
        let present = dir.path().join("present.txt");
        std::fs::write(&present, b"present").unwrap();

        let probe = MissingProbe::new(dir.path());
        let parent_key = NormalizedPath::new(dir.path()).compare_key();
        let entries = probe.directories[&parent_key].as_ref().unwrap();

        assert!(entries.contains(&name_compare_key(present.file_name().unwrap())));
        assert!(!entries.contains(&NormalizedPath::new(present).compare_key()));
    }

    #[cfg(windows)]
    #[test]
    fn windows_directory_lookup_ignores_file_name_case() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Clip.MP4"), b"present").unwrap();
        let mut probe = MissingProbe::new(dir.path());

        assert_name_key_matches_full_path(dir.path(), OsStr::new("clip.mp4"));
        assert!(!probe.is_missing(&dir.path().join("clip.mp4")));
        assert!(probe.is_missing(&dir.path().join("other.mp4")));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_directory_lookup_keeps_file_name_case_distinct() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Clip.MP4"), b"present").unwrap();
        let mut probe = MissingProbe::new(dir.path());

        assert_name_key_matches_full_path(dir.path(), OsStr::new("Clip.MP4"));
        assert!(!probe.is_missing(&dir.path().join("Clip.MP4")));
        assert!(probe.is_missing(&dir.path().join("clip.mp4")));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_directory_lookup_preserves_non_utf8_file_names() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let dir = tempfile::tempdir().unwrap();
        let name = OsString::from_vec(b"clip-\xff.mp4".to_vec());
        let other_name = OsString::from_vec(b"clip-\xfe.mp4".to_vec());
        std::fs::write(dir.path().join(&name), b"present").unwrap();
        let mut probe = MissingProbe::new(dir.path());

        assert_name_key_matches_full_path(dir.path(), &name);
        assert!(!probe.is_missing(&dir.path().join(&name)));
        assert!(probe.is_missing(&dir.path().join(other_name)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_directory_lookup_preserves_trailing_spaces() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("clip.mp4 "), b"present").unwrap();
        let mut probe = MissingProbe::new(dir.path());

        assert_name_key_matches_full_path(dir.path(), OsStr::new("clip.mp4 "));
        assert!(!probe.is_missing(&dir.path().join("clip.mp4 ")));
        assert!(probe.is_missing(&dir.path().join("clip.mp4")));
    }

    #[test]
    fn explicit_file_removal_in_empty_directory_does_not_hold() {
        let dir = tempfile::tempdir().unwrap();
        let mut probe = MissingProbe::new(dir.path());
        assert!(probe.is_removed_file(&dir.path().join("a.mp4")));
        assert!(probe.empty_observations.is_empty());
    }

    #[test]
    fn unreadable_child_is_not_missing() {
        let dir = tempfile::tempdir().unwrap();
        let child = dir.path().join("child");
        let mut probe = MissingProbe::new(dir.path());
        probe.directories.insert(
            NormalizedPath::new(&child).compare_key(),
            Err(io::Error::from(io::ErrorKind::PermissionDenied)),
        );
        assert!(!probe.is_missing(&child.join("keep.mp4")));
        assert!(probe.empty_observations.is_empty());
    }
}
