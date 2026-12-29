use std::path::{Path, PathBuf};

pub const DB_FILE_NAME: &str = "dupesift.db";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbLocationStatus {

    New,
    Compatible,

    RequiresMigration {
        current: u32,
        target: u32,
    },

    Newer {
        current: u32,
        target: u32,
    },

    Foreign,

    WalActive,

    ParentMissing,

    Invalid(String),
}

impl DbLocationStatus {
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::New => "db_location.new",
            Self::Compatible => "db_location.compatible",
            Self::RequiresMigration { .. } => "db_location.requires_migration",
            Self::Newer { .. } => "db_location.newer",
            Self::Foreign => "db_location.foreign",
            Self::WalActive => "db_location.wal_active",
            Self::ParentMissing => "db_location.parent_missing",
            Self::Invalid(_) => "db_location.invalid",
        }
    }

    #[must_use]
    pub fn selectable(&self) -> bool {
        matches!(
            self,
            Self::New | Self::Compatible | Self::RequiresMigration { .. }
        )
    }

    #[must_use]
    pub fn params(&self) -> std::collections::BTreeMap<String, String> {
        let mut params = std::collections::BTreeMap::new();
        match self {
            Self::RequiresMigration { current, target } | Self::Newer { current, target } => {
                params.insert("current".to_owned(), current.to_string());
                params.insert("target".to_owned(), target.to_string());
            }
            Self::Invalid(reason) => {
                params.insert("reason".to_owned(), reason.clone());
            }
            _ => {}
        }
        params
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbLocationInspection {

    pub path: PathBuf,
    pub status: DbLocationStatus,
}

fn companion(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[must_use]
pub fn inspect(requested: &Path) -> DbLocationInspection {
    let invalid = |path: &Path, reason: &str| DbLocationInspection {
        path: path.to_path_buf(),
        status: DbLocationStatus::Invalid(reason.to_owned()),
    };
    if !requested.is_absolute() {
        return invalid(requested, "not an absolute path");
    }
    let path = if requested.is_dir() {
        requested.join(DB_FILE_NAME)
    } else {
        requested.to_path_buf()
    };
    let status = classify(&path);
    DbLocationInspection { path, status }
}

fn classify(path: &Path) -> DbLocationStatus {
    if path.is_dir() {
        return DbLocationStatus::Invalid("a folder exists where the file should be".to_owned());
    }

    if companion(path, "-wal").exists() || companion(path, "-shm").exists() {
        return DbLocationStatus::WalActive;
    }
    match path.try_exists() {
        Ok(false) => {
            return if path.parent().is_some_and(Path::is_dir) {
                DbLocationStatus::New
            } else {
                DbLocationStatus::ParentMissing
            };
        }
        Ok(true) => {}
        Err(err) => return DbLocationStatus::Invalid(err.to_string()),
    }
    match dupesift_db::inspect_compatibility(path) {
        Ok(dupesift_db::BootstrapCompatibility::DbNotFound) => DbLocationStatus::New,
        Ok(dupesift_db::BootstrapCompatibility::Compatible) => DbLocationStatus::Compatible,
        Ok(dupesift_db::BootstrapCompatibility::RequiresDecision {
            current_version,
            target_version,
        }) => DbLocationStatus::RequiresMigration {
            current: current_version,
            target: target_version,
        },
        Ok(dupesift_db::BootstrapCompatibility::IncompatibleNewer {
            current_version,
            target_version,
        }) => DbLocationStatus::Newer {
            current: current_version,
            target: target_version,
        },
        Err(dupesift_core::Error::ForeignDatabase) => DbLocationStatus::Foreign,
        Err(err) => DbLocationStatus::Invalid(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn missing_file_in_an_existing_folder_is_new_and_a_folder_resolves_to_the_db_file() {
        let dir = tempfile::tempdir().unwrap();
        let from_folder = inspect(dir.path());
        assert_eq!(from_folder.path, dir.path().join(DB_FILE_NAME));
        assert_eq!(from_folder.status, DbLocationStatus::New);
        assert!(from_folder.status.selectable());
        let missing_parent = inspect(&dir.path().join("absent").join("a.db"));
        assert_eq!(missing_parent.status, DbLocationStatus::ParentMissing);
        assert!(
            files_in(dir.path()).is_empty(),
            "inspection creates nothing"
        );
    }

    #[test]
    fn relative_path_is_invalid() {
        let inspection = inspect(Path::new("relative/a.db"));
        assert_eq!(inspection.status.code(), "db_location.invalid");
        assert!(!inspection.status.selectable());
    }

    #[test]
    fn foreign_file_is_refused_and_left_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("other.db");
        let bytes = b"SQLite format 3\0 but written by another application".to_vec();
        std::fs::write(&path, &bytes).unwrap();
        let inspection = inspect(&path);
        assert_eq!(inspection.status, DbLocationStatus::Foreign);
        assert!(!inspection.status.selectable());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(files_in(dir.path()), vec!["other.db".to_owned()]);
    }

    #[test]
    fn companion_files_mean_the_location_is_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lib.db");
        std::fs::write(&path, b"x").unwrap();
        std::fs::write(companion(&path, "-wal"), b"w").unwrap();
        assert_eq!(inspect(&path).status, DbLocationStatus::WalActive);
        assert_eq!(std::fs::read(companion(&path, "-wal")).unwrap(), b"w");
    }

    #[test]
    fn compatible_library_is_selectable_and_gains_no_companions() {

        let setup = tempfile::tempdir().unwrap();
        let source = setup.path().join("source.db");
        drop(dupesift_db::prepare_file(&source).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lib.db");
        std::fs::copy(source, &path).unwrap();
        assert_eq!(files_in(dir.path()), ["lib.db"]);
        let inspection = inspect(&path);
        assert_eq!(inspection.status, DbLocationStatus::Compatible);
        assert!(inspection.status.selectable());
        assert_eq!(files_in(dir.path()), ["lib.db"]);
    }
}
