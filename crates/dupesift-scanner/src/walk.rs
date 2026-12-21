use std::fs;
use std::io;
use std::path::Path;

use dupesift_core::NormalizedPath;

use crate::fingerprint::FsFingerprint;
use crate::options::ScanOptions;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanEntry {
    pub path: NormalizedPath,
    pub fingerprint: FsFingerprint,
}

pub enum DirectoryEntry {
    Directory(std::path::PathBuf),
    File(ScanEntry),
}

/// 체크포인트 소유자가 재귀 순서를 관리할 수 있도록 한 디렉터리만 읽는다.
pub fn read_directory(
    root: &Path,
    options: &ScanOptions,
) -> io::Result<impl Iterator<Item = io::Result<DirectoryEntry>>> {
    let entries = fs::read_dir(root)?;
    let options = options.clone();
    Ok(entries.filter_map(move |entry| {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => return Some(Err(error)),
        };
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(error) => return Some(Err(error)),
        };
        if kind.is_dir() {
            return (!is_excluded_dir_name(&entry.file_name(), &options))
                .then(|| Ok(DirectoryEntry::Directory(entry.path())));
        }
        if !kind.is_file() || !has_whitelisted_extension(&entry.path(), &options) {
            return None;
        }
        Some(
            entry
                .metadata()
                .and_then(|meta| ScanEntry::from_metadata(NormalizedPath::new(entry.path()), &meta))
                .map(DirectoryEntry::File),
        )
    }))
}

impl ScanEntry {
    fn from_metadata(path: NormalizedPath, meta: &fs::Metadata) -> io::Result<Self> {
        let mtime_ns = mtime_nanos(meta)?;
        let inode = file_inode(meta);
        Ok(Self {
            path,
            fingerprint: FsFingerprint {
                size_bytes: meta.len(),
                mtime_ns,
                inode,
            },
        })
    }
}

fn has_whitelisted_extension(path: &Path, options: &ScanOptions) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| options.accepts_extension(ext))
}

fn is_excluded_dir_name(name: &std::ffi::OsStr, options: &ScanOptions) -> bool {
    name.to_str()
        .is_some_and(|name| options.is_excluded_dir_name(name))
}

fn mtime_nanos(meta: &fs::Metadata) -> io::Result<i128> {
    dupesift_core::system_time_to_unix_nanos_i128(meta.modified()?)
}

#[cfg(unix)]
// Windows의 `None`과 동일한 호출 계약을 유지하기 위해 Unix도 `Option`을 반환한다.
#[allow(clippy::unnecessary_wraps)]
fn file_inode(meta: &fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.ino())
}

#[cfg(not(unix))]
fn file_inode(_meta: &fs::Metadata) -> Option<u64> {
    None
}
