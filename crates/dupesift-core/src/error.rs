use std::io;

use thiserror::Error;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("container parse error: {0}")]
    Parse(String),

    #[error("decode error: {0}")]
    Decode(String),

    #[error("serialization error: {0}")]
    Serialization(String),

    #[error("invalid hash: {0}")]
    InvalidHash(String),

    #[error("unsupported: {0}")]
    Unsupported(String),

    #[error("database error: {0}")]
    Database(String),

    #[error(
        "storage.foreign_database: this file is not a dupesift library; select a new database location"
    )]
    ForeignDatabase,

    #[error("resource busy or locked: {0}")]
    Busy(BusyKind),

    #[error("decode cancelled")]
    Cancelled,
}

/// Internal classification; Display preserves the existing IPC and persisted error text.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum BusyKind {
    #[error("sqlite write contention")]
    DatabaseLocked,
    #[error("matching snapshot changed")]
    MatchingSnapshotChanged,
    #[error("file changed during indexing")]
    FileChanged,
    #[error("sequential-read gate at capacity (concurrent full-file reads in flight)")]
    SequentialReadGate,
    #[error("partial-clip decode gate at capacity (concurrent partials in flight)")]
    PartialDecodeGate,
    #[error("base-index decode gate at capacity (concurrent base decodes in flight)")]
    BaseDecodeGate,
    #[error("size peer unreadable")]
    SizePeerUnreadable,
    #[error("another exclusive operation is active")]
    ExclusiveOperation,
    #[error("scan operation is active")]
    ScanOperation,
    #[error("artifact cleanup drain timed out")]
    ArtifactCleanupTimeout,
    #[error("server shutting down")]
    ShuttingDown,
    #[error("scan executor cannot open the database; check the server log")]
    ScanExecutorUnavailable,
    #[error("library view is not ready")]
    LibraryViewNotReady,
    #[error("file is locked or being written to: {0}")]
    FileLocked(String),
    #[error("Database is locked by another instance: {0}")]
    InstanceLocked(String),
    #[error("Database file or WAL changed during identity computation: {0}")]
    SourceIdentityChanged(String),
    #[error("{0}")]
    Other(String),
}

impl Error {
    /// Stable machine-readable code for IPC/HTTP clients (lowercase dot notation). Clients translate
    /// it; the Display text stays the log and fallback message.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io(_) => "internal.io",
            Self::Parse(_) => "internal.parse",
            Self::Decode(_) => "internal.decode",
            Self::Serialization(_) => "internal.serialization",
            Self::InvalidHash(_) => "internal.invalid_hash",
            Self::Unsupported(_) => "unsupported",
            Self::Database(_) => "storage.database",
            Self::ForeignDatabase => "storage.foreign_database",
            Self::Busy(kind) => kind.code(),
            Self::Cancelled => "cancelled",
        }
    }
}

impl BusyKind {
    /// Stable code; every value starts with `busy.` so clients can treat them as retryable.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::DatabaseLocked => "busy.database_locked",
            Self::MatchingSnapshotChanged => "busy.matching_snapshot_changed",
            Self::FileChanged => "busy.file_changed",
            Self::SequentialReadGate => "busy.sequential_read_gate",
            Self::PartialDecodeGate => "busy.partial_decode_gate",
            Self::BaseDecodeGate => "busy.base_decode_gate",
            Self::SizePeerUnreadable => "busy.size_peer_unreadable",
            Self::ExclusiveOperation => "busy.exclusive_operation",
            Self::ScanOperation => "busy.scan_operation",
            Self::ArtifactCleanupTimeout => "busy.artifact_cleanup_timeout",
            Self::ShuttingDown => "busy.shutting_down",
            Self::ScanExecutorUnavailable => "busy.scan_executor_unavailable",
            Self::LibraryViewNotReady => "busy.library_view_not_ready",
            Self::FileLocked(_) => "busy.file_locked",
            Self::InstanceLocked(_) => "busy.instance_locked",
            Self::SourceIdentityChanged(_) => "busy.source_identity_changed",
            Self::Other(_) => "busy.other",
        }
    }
}

impl From<postcard::Error> for Error {
    fn from(value: postcard::Error) -> Self {
        Self::Serialization(value.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, ErrorKind};

    use super::*;

    #[test]
    fn io_error_converts_via_from() {
        let io_err = io::Error::new(ErrorKind::NotFound, "missing fixture");
        let err: Error = io_err.into();
        match err {
            Error::Io(inner) => assert_eq!(inner.kind(), ErrorKind::NotFound),
            other => panic!("expected Io variant, got {other:?}"),
        }
    }

    #[test]
    fn io_error_display_preserves_message() {
        let io_err = io::Error::new(ErrorKind::PermissionDenied, "no perms");
        let err: Error = io_err.into();
        let rendered = err.to_string();
        assert!(rendered.starts_with("I/O error: "), "got: {rendered}");
        assert!(rendered.contains("no perms"), "got: {rendered}");
    }

    #[test]
    fn postcard_error_converts_via_from() {
        let pc_err = postcard::Error::SerializeBufferFull;
        let err: Error = pc_err.into();
        match err {
            Error::Serialization(_) => {}
            other => panic!("expected Serialization variant, got {other:?}"),
        }
    }

    #[test]
    fn coarse_variants_render_their_payload() {
        assert!(
            Error::Parse("bad box header".into())
                .to_string()
                .contains("bad box header")
        );
        assert!(
            Error::Decode("av1 unsupported on fast path".into())
                .to_string()
                .contains("av1")
        );
        assert!(
            Error::InvalidHash("expected 64 hex chars".into())
                .to_string()
                .contains("hex")
        );
        assert!(
            Error::Unsupported("vp9 container variant".into())
                .to_string()
                .contains("vp9")
        );
        assert!(
            Error::Database("WAL checkpoint failed".into())
                .to_string()
                .contains("WAL")
        );
    }

    #[test]
    fn codes_are_lowercase_dot_notation_and_busy_prefixed() {
        let busy = [
            BusyKind::DatabaseLocked,
            BusyKind::MatchingSnapshotChanged,
            BusyKind::FileChanged,
            BusyKind::SequentialReadGate,
            BusyKind::PartialDecodeGate,
            BusyKind::BaseDecodeGate,
            BusyKind::SizePeerUnreadable,
            BusyKind::ExclusiveOperation,
            BusyKind::ScanOperation,
            BusyKind::ArtifactCleanupTimeout,
            BusyKind::ShuttingDown,
            BusyKind::ScanExecutorUnavailable,
            BusyKind::LibraryViewNotReady,
            BusyKind::FileLocked(String::new()),
            BusyKind::InstanceLocked(String::new()),
            BusyKind::SourceIdentityChanged(String::new()),
            BusyKind::Other(String::new()),
        ];
        let mut seen = std::collections::BTreeSet::new();
        for kind in busy {
            let code = Error::Busy(kind).code();
            assert!(code.starts_with("busy."), "{code}");
            assert!(seen.insert(code), "duplicate {code}");
        }
        for err in [
            Error::Io(io::Error::other("x")),
            Error::Parse(String::new()),
            Error::Decode(String::new()),
            Error::Serialization(String::new()),
            Error::InvalidHash(String::new()),
            Error::Unsupported(String::new()),
            Error::Database(String::new()),
            Error::ForeignDatabase,
            Error::Cancelled,
        ] {
            let code = err.code();
            assert!(!code.starts_with("busy."), "{code}");
            assert!(seen.insert(code), "duplicate {code}");
        }
        for code in seen {
            assert!(
                code.chars()
                    .all(|c| c.is_ascii_lowercase() || c == '.' || c == '_'),
                "{code}"
            );
        }
        assert_eq!(Error::ForeignDatabase.code(), "storage.foreign_database");
    }

    #[test]
    fn error_is_send_sync_static() {
        fn assert_bounds<T: Send + Sync + 'static>() {}
        assert_bounds::<Error>();
    }
}
