mod common;
use common::{basename, touch};

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use dupesift_scanner::{DirectoryEntry, ScanEntry, ScanOptions, read_directory};
use filetime::{FileTime, set_file_mtime};
use tempfile::tempdir;

fn set_mtime_secs(path: &Path, seconds_from_epoch: i64) {
    let t = FileTime::from_unix_time(seconds_from_epoch, 0);
    set_file_mtime(path, t).expect("set mtime");
}

/// Recursively enumerates `root` with `read_directory`, as the product's checkpointed scan does,
/// and sorts the result by path so assertions do not depend on `read_dir` order.
fn collect(root: &Path, opts: &ScanOptions) -> Vec<ScanEntry> {
    let mut pending = vec![root.to_path_buf()];
    let mut out = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in read_directory(&dir, opts).expect("read_directory on a controlled tempdir") {
            match entry.expect("directory entry") {
                DirectoryEntry::Directory(child) => pending.push(child),
                DirectoryEntry::File(file) => out.push(file),
            }
        }
    }
    out.sort_by(|a, b| a.path.as_str().cmp(b.path.as_str()));
    out
}

#[test]
fn walk_yields_only_whitelisted_video_extensions() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();

    touch(&root.join("video.mp4"), b"a");
    touch(&root.join("clip.mkv"), b"a");
    touch(&root.join("readme.txt"), b"a");
    touch(&root.join("cover.jpg"), b"a");
    touch(&root.join("no_extension"), b"a");

    let entries = collect(root, &ScanOptions::default());
    let names: Vec<_> = entries.iter().map(|e| basename(e.path.as_str())).collect();
    assert_eq!(names, vec!["clip.mkv", "video.mp4"]);
}

#[test]
fn extension_whitelist_is_case_insensitive() {
    let dir = tempdir().expect("tempdir");
    touch(&dir.path().join("UPPER.MP4"), b"x");
    touch(&dir.path().join("Mixed.MkV"), b"x");
    touch(&dir.path().join("skip.JPG"), b"x");

    let entries = collect(dir.path(), &ScanOptions::default());
    assert_eq!(
        entries.len(),
        2,
        "case-insensitive match failed: {entries:?}"
    );
}

#[test]
fn extension_whitelist_can_be_customised() {
    let dir = tempdir().expect("tempdir");
    touch(&dir.path().join("a.mp4"), b"x");
    touch(&dir.path().join("b.weird"), b"x");

    let opts = ScanOptions::default().with_extensions(["weird"]);
    let entries = collect(dir.path(), &opts);
    let names: Vec<_> = entries.iter().map(|e| basename(e.path.as_str())).collect();
    assert_eq!(names, vec!["b.weird"]);
}

#[test]
fn walk_recurses_into_subdirectories() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();

    touch(&root.join("a/one.mp4"), b"1");
    touch(&root.join("a/b/two.mp4"), b"22");
    touch(&root.join("c/three.mkv"), b"333");

    let entries = collect(root, &ScanOptions::default());
    assert_eq!(entries.len(), 3, "expected 3 videos, got {entries:?}");
}

#[test]
fn walk_ignores_delete_staging_directories() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    touch(&root.join("visible.mp4"), b"visible");
    touch(&root.join(".dupesift-delete-42/hidden.mp4"), b"hidden");

    let entries = collect(root, &ScanOptions::default());
    assert_eq!(entries.len(), 1);
    assert!(entries[0].path.as_str().ends_with("visible.mp4"));
}

#[test]
fn walk_normalizes_paths_to_forward_slashes() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();

    touch(&root.join("nested/dir/clip.mp4"), b"x");

    let entries = collect(root, &ScanOptions::default());
    assert_eq!(entries.len(), 1);
    let p = entries[0].path.as_str();
    assert!(!p.contains('\\'), "expected forward slashes, got {p}");
    assert!(p.ends_with("nested/dir/clip.mp4"), "got {p}");
}

#[cfg(unix)]
#[test]
fn walk_preserves_backslash_names_and_reopens_each_file() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    let backslash = root.join(r"a\b.mp4");
    let nested = root.join("a/b.mp4");
    touch(&backslash, b"backslash");
    touch(&nested, b"nested");

    let entries = collect(root, &ScanOptions::default());
    assert_eq!(entries.len(), 2, "distinct Unix files: {entries:?}");
    assert_ne!(entries[0].path.compare_key(), entries[1].path.compare_key());

    let reopened: std::collections::BTreeMap<_, _> = entries
        .into_iter()
        .map(|entry| {
            (
                fs::read(entry.path.to_native_path()).expect("reopen scan result"),
                entry.path.to_native_path(),
            )
        })
        .collect();
    assert_eq!(reopened.get(b"backslash".as_slice()), Some(&backslash));
    assert_eq!(reopened.get(b"nested".as_slice()), Some(&nested));
}

#[cfg(unix)]
#[test]
fn walk_reopens_non_utf8_unix_names_without_merging() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = tempdir().expect("tempdir");
    let invalid_a = dir
        .path()
        .join(OsString::from_vec(b"bad-\x80.mp4".to_vec()));
    let invalid_b = dir
        .path()
        .join(OsString::from_vec(b"bad-\x81.mp4".to_vec()));
    touch(&invalid_a, b"a");
    touch(&invalid_b, b"b");

    let entries = collect(dir.path(), &ScanOptions::default());
    assert_eq!(entries.len(), 2);
    assert_ne!(entries[0].path.as_str(), entries[1].path.as_str());
    let reopened: std::collections::BTreeMap<_, _> = entries
        .into_iter()
        .map(|entry| {
            (
                fs::read(entry.path.to_native_path()).expect("reopen scan result"),
                entry.path.to_native_path(),
            )
        })
        .collect();
    assert_eq!(reopened.get(b"a".as_slice()), Some(&invalid_a));
    assert_eq!(reopened.get(b"b".as_slice()), Some(&invalid_b));
}

#[test]
fn walk_skips_directories_themselves() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir(root.join("looks-like-a-video.mp4")).expect("mkdir");
    touch(&root.join("real.mp4"), b"x");

    let entries = collect(root, &ScanOptions::default());
    let names: Vec<_> = entries.iter().map(|e| basename(e.path.as_str())).collect();
    assert_eq!(names, vec!["real.mp4"]);
}

#[test]
fn fingerprint_changes_when_size_changes() {
    let dir = tempdir().expect("tempdir");
    let p = dir.path().join("a.mp4");
    touch(&p, b"hello");
    set_mtime_secs(&p, 1_000_000_000);
    let opts = ScanOptions::default();
    let before = collect(dir.path(), &opts)[0].fingerprint;

    {
        let mut f = File::options().append(true).open(&p).expect("reopen");
        f.write_all(b" world").expect("append");
        f.sync_all().expect("sync");
    }
    set_mtime_secs(&p, 2_000_000_000);

    let after = collect(dir.path(), &opts)[0].fingerprint;
    assert_ne!(before.size_bytes, after.size_bytes);
    assert_ne!(before, after);
}

#[test]
fn fingerprint_changes_when_mtime_changes() {
    let dir = tempdir().expect("tempdir");
    let p = dir.path().join("a.mp4");
    touch(&p, b"static");
    set_mtime_secs(&p, 1_000_000_000);
    let before = collect(dir.path(), &ScanOptions::default())[0].fingerprint;

    set_mtime_secs(&p, 1_000_001_000);
    let after = collect(dir.path(), &ScanOptions::default())[0].fingerprint;
    assert_eq!(before.size_bytes, after.size_bytes);
    assert_ne!(before.mtime_ns, after.mtime_ns);
    assert_ne!(before, after);
}

#[test]
fn fingerprint_unchanged_when_nothing_mutates() {
    let dir = tempdir().expect("tempdir");
    let p = dir.path().join("a.mp4");
    touch(&p, b"static");
    set_mtime_secs(&p, 1_000_000_000);

    let first = collect(dir.path(), &ScanOptions::default())[0].fingerprint;
    let second = collect(dir.path(), &ScanOptions::default())[0].fingerprint;
    assert_eq!(
        first, second,
        "identical reads must produce matching fingerprints"
    );
}
