//! Diagnostic bundle export: the server keeps recent tracing events in memory
//! ([`crate::logbuf::LogBuffer`]) and writes them to one new file in a folder the user picked.
//! Log messages already redact media paths at the call site, so the bundle needs no keymap.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::logbuf::{LogBuffer, LogRecord};

static DIAGNOSTIC_LOG: OnceLock<LogBuffer> = OnceLock::new();

/// Registers the buffer the server's subscriber fills, for [`recent_log_records`].
/// Only the first call takes effect.
pub fn install_log_buffer(buffer: LogBuffer) {
    let _ = DIAGNOSTIC_LOG.set(buffer);
}

/// Recent events of the installed buffer, oldest first; empty when none is installed.
#[must_use]
pub fn recent_log_records() -> Vec<LogRecord> {
    DIAGNOSTIC_LOG
        .get()
        .map(|buffer| buffer.snapshot(usize::MAX))
        .unwrap_or_default()
}

/// Writes `records` to a new `dupesift-diagnostics-<ms>.log` in `dest_dir`.
///
/// `dest_dir` must be an absolute path to an existing directory: the export never creates
/// directories and never overwrites a file, so a request can only add one new file.
pub fn write_diagnostic_bundle(records: &[LogRecord], dest_dir: &Path) -> std::io::Result<PathBuf> {
    use std::io::{Error, ErrorKind};
    if !dest_dir.is_absolute() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "destination must be an absolute folder path",
        ));
    }
    if !std::fs::metadata(dest_dir)?.is_dir() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "destination is not a folder",
        ));
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    write_bundle_named(records, dest_dir, stamp)
}

fn write_bundle_named(
    records: &[LogRecord],
    dest_dir: &Path,
    stamp: u128,
) -> std::io::Result<PathBuf> {
    let path = dest_dir.join(format!("dupesift-diagnostics-{stamp}.log"));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    let mut out = std::io::BufWriter::new(file);
    writeln!(
        out,
        "# dupesift {} diagnostic log, {} event(s), timestamps in Unix ms",
        env!("CARGO_PKG_VERSION"),
        records.len()
    )?;
    for r in records {
        writeln!(
            out,
            "{} {:?} {}: {}",
            r.timestamp_ms, r.level, r.target, r.message
        )?;
    }
    out.into_inner()
        .map_err(std::io::IntoInnerError::into_error)?
        .sync_all()?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dupesift_ipc::LogLevel;

    fn record(ms: i64, message: &str) -> LogRecord {
        LogRecord {
            timestamp_ms: ms,
            level: LogLevel::Warn,
            target: "dupesift_daemon::test".to_owned(),
            message: message.to_owned(),
        }
    }

    #[test]
    fn bundle_writes_all_records_to_one_new_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let records = [record(10, "first"), record(20, "second id=7")];
        let path = write_bundle_named(&records, dir.path(), 20).expect("write bundle");
        assert_eq!(path.parent(), Some(dir.path()));
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("dupesift-diagnostics-20.log")
        );
        let text = std::fs::read_to_string(&path).expect("read bundle");
        assert!(text.contains("2 event(s)"), "{text}");
        assert!(
            text.contains("10 Warn dupesift_daemon::test: first"),
            "{text}"
        );
        assert!(
            text.contains("20 Warn dupesift_daemon::test: second id=7"),
            "{text}"
        );

        // Never overwrites: the same export again fails instead of replacing the file.
        let err = write_bundle_named(&records, dir.path(), 20).expect_err("existing file");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn bundle_rejects_relative_missing_and_file_destinations() {
        let dir = tempfile::tempdir().expect("tempdir");
        let records = [record(1, "x")];
        let relative = write_diagnostic_bundle(&records, Path::new("dupesift-diagnostics"));
        assert_eq!(
            relative.expect_err("relative").kind(),
            std::io::ErrorKind::InvalidInput
        );
        let missing = dir.path().join("missing");
        assert!(write_diagnostic_bundle(&records, &missing).is_err());
        assert!(!missing.exists(), "export must not create folders");
        let file = dir.path().join("plain.txt");
        std::fs::write(&file, "x").expect("write file");
        assert_eq!(
            write_diagnostic_bundle(&records, &file)
                .expect_err("file destination")
                .kind(),
            std::io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn installed_buffer_feeds_recent_records() {
        let buffer = LogBuffer::new(4);
        buffer.push(record(5, "kept"));
        // The only installer in this test binary.
        install_log_buffer(buffer.clone());
        buffer.push(record(6, "after install"));
        let messages: Vec<String> = recent_log_records()
            .into_iter()
            .map(|r| r.message)
            .collect();
        assert_eq!(messages, ["kept", "after install"]);
    }
}
