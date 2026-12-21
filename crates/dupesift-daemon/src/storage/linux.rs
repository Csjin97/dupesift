use std::ffi::CStr;
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use super::UnionMemberLookup;
use super::{StorageClass, StorageKey, UnionFs};

struct Mount {
    point: PathBuf,
    device: String,
    filesystem: String,
}

fn unescape_mount(value: &str) -> String {
    value
        .replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

fn mount_for(path: &Path, input: &str) -> Option<Mount> {
    input
        .lines()
        .filter_map(|line| {
            let (fields, tail) = line.split_once(" - ")?;
            let fields: Vec<_> = fields.split_whitespace().collect();
            let point = PathBuf::from(unescape_mount(fields.get(4)?));
            if !path.starts_with(&point) {
                return None;
            }
            Some(Mount {
                point,
                device: fields.get(2)?.to_string(),
                filesystem: tail.split_whitespace().next()?.to_owned(),
            })
        })
        .max_by_key(|mount| mount.point.components().count())
}

fn union_fs_kind(filesystem: &str) -> Option<UnionFs> {
    match filesystem {
        "fuse.shfs" => Some(UnionFs::Shfs),
        "fuse.mergerfs" => Some(UnionFs::Mergerfs),
        "fuse.unionfs" => Some(UnionFs::Other),
        _ => None,
    }
}

fn union_member_xattr(union_fs: UnionFs) -> Option<&'static CStr> {
    match union_fs {
        // Verified against Unraid webgui (emhttp/plugins/dynamix/include/Helpers.php):
        // `shfs` exposes the backing disk/pool name (e.g. "disk3", "cache") via `system.LOCATION`.
        UnionFs::Shfs => Some(c"system.LOCATION"),
        // `mergerfs` exposes the backing branch root (e.g. "/mnt/disk1") via `user.mergerfs.basepath`.
        UnionFs::Mergerfs => Some(c"user.mergerfs.basepath"),
        UnionFs::Other => None,
    }
}

fn parse_shfs_location(raw: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(raw).ok()?;
    let trimmed = text.trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
    // `system.LOCATION` returns one backing disk/pool (e.g. "disk3", "cache"), while
    // `system.LOCATIONS` may return a comma-separated list; take the first entry if comma-delimited.
    let first = trimmed.split(',').next()?.trim();
    let disk = if let Some(rest) = first.strip_prefix("/mnt/") {
        rest.split('/').next().unwrap_or("")
    } else {
        first
    };
    if disk.is_empty()
        || disk == "."
        || disk == ".."
        || disk
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control())
    {
        return None;
    }
    Some(disk.to_owned())
}

fn parse_mergerfs_basepath(raw: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(raw).ok()?;
    let trimmed = text.trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let normalized = trimmed.trim_end_matches('/');
    if normalized.is_empty() {
        Some("/".to_owned())
    } else {
        Some(normalized.to_owned())
    }
}

pub(super) fn union_member_key_from_raw(union_fs: UnionFs, raw: &[u8]) -> Option<StorageKey> {
    match union_fs {
        UnionFs::Shfs => parse_shfs_location(raw).map(|disk| StorageKey(format!("shfs:{disk}"))),
        UnionFs::Mergerfs => parse_mergerfs_basepath(raw).map(|base| {
            let digest = blake3::hash(base.as_bytes());
            StorageKey(format!("mergerfs:{}", digest.to_hex()))
        }),
        UnionFs::Other => None,
    }
}

fn rotational(sysfs: &Path, device: &str) -> StorageClass {
    let Ok(target) = sysfs.join(device).canonicalize() else {
        return StorageClass::Unknown;
    };
    // 파티션의 queue는 부모 장치에 있다. 제한된 컨테이너 sysfs는 Unknown으로 남긴다.
    for ancestor in target.ancestors() {
        if let Ok(value) = std::fs::read_to_string(ancestor.join("queue/rotational")) {
            return match value.trim() {
                "0" => StorageClass::Ssd,
                "1" => StorageClass::Hdd,
                _ => StorageClass::Unknown,
            };
        }
    }
    StorageClass::Unknown
}

#[cfg(target_os = "linux")]
pub(super) fn profile(path: &Path) -> (StorageClass, Option<UnionFs>) {
    if !path.is_absolute() {
        return (StorageClass::Unknown, None);
    }
    let resolved = path.ancestors().find_map(|p| p.canonicalize().ok());
    let Some(resolved) = resolved else {
        return (StorageClass::Unknown, None);
    };
    let mounts = match std::fs::read_to_string("/proc/self/mountinfo") {
        Ok(value) => value,
        Err(error) => {
            tracing::debug!(kind = ?error.kind(), "mountinfo unavailable; conservative I/O start");
            return (StorageClass::Unknown, None);
        }
    };
    let Some(mount) = mount_for(&resolved, &mounts) else {
        tracing::debug!("storage mount not found; conservative I/O start");
        return (StorageClass::Unknown, None);
    };
    let union_fs = union_fs_kind(&mount.filesystem);
    let class = rotational(Path::new("/sys/dev/block"), &mount.device);
    if class == StorageClass::Unknown {
        tracing::debug!(
            filesystem = mount.filesystem,
            "rotational unavailable; conservative I/O start"
        );
    }
    (class, union_fs)
}

#[cfg(target_os = "linux")]
fn read_xattr(path: &Path, name: &CStr) -> std::io::Result<Vec<u8>> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    const STACK_BUF_LEN: usize = 256;
    const MAX_XATTR_LEN: usize = 4096;

    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL byte in path"))?;
    let mut stack_buf = [0u8; STACK_BUF_LEN];
    #[allow(unsafe_code)]
    let len = unsafe {
        libc::getxattr(
            c_path.as_ptr(),
            name.as_ptr(),
            stack_buf.as_mut_ptr().cast::<libc::c_void>(),
            stack_buf.len(),
        )
    };
    if len >= 0 {
        let len = usize::try_from(len).unwrap_or(0).min(stack_buf.len());
        return Ok(stack_buf[..len].to_vec());
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() != Some(libc::ERANGE) {
        return Err(err);
    }
    #[allow(unsafe_code)]
    let needed = unsafe { libc::getxattr(c_path.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0) };
    if needed < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let needed = usize::try_from(needed).unwrap_or(0);
    if needed > MAX_XATTR_LEN {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "xattr value exceeds limit",
        ));
    }
    let mut buf = vec![0u8; needed];
    #[allow(unsafe_code)]
    let actual = unsafe {
        libc::getxattr(
            c_path.as_ptr(),
            name.as_ptr(),
            buf.as_mut_ptr().cast::<libc::c_void>(),
            buf.len(),
        )
    };
    if actual < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let actual = usize::try_from(actual).unwrap_or(0).min(buf.len());
    buf.truncate(actual);
    Ok(buf)
}

#[cfg(target_os = "linux")]
pub(super) fn lookup_union_member(path: &Path, union_fs: UnionFs) -> UnionMemberLookup {
    let Some(attr) = union_member_xattr(union_fs) else {
        return UnionMemberLookup::NoProbe;
    };
    match read_xattr(path, attr) {
        Ok(bytes) => union_member_key_from_raw(union_fs, &bytes)
            .map_or(UnionMemberLookup::Missing, UnionMemberLookup::Resolved),
        Err(error) => match error.raw_os_error() {
            Some(libc::ENODATA) => UnionMemberLookup::Missing,
            Some(libc::EOPNOTSUPP | libc::ENOSYS | libc::EACCES | libc::EPERM | libc::EINVAL) => {
                UnionMemberLookup::Unsupported(error.to_string())
            }
            _ => UnionMemberLookup::Transient(error.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mountinfo_uses_longest_component_prefix_and_decodes_spaces() {
        let input = "1 0 0:1 / / rw - overlay overlay rw\n2 1 0:2 / /mnt/user rw - fuse.shfs shfs rw\n3 2 8:1 / /mnt/user/media\\040one rw shared:1 - ext4 /dev/sda1 rw";
        let mount = mount_for(Path::new("/mnt/user/media one/file.mp4"), input).unwrap();
        assert_eq!(mount.device, "8:1");
        assert_eq!(mount.filesystem, "ext4");
        assert_eq!(
            mount_for(Path::new("/mnt/username/file"), input)
                .unwrap()
                .filesystem,
            "overlay"
        );
        assert!(mount_for(Path::new("/x"), "malformed").is_none());
    }

    #[test]
    fn union_fs_kind_identifies_supported_union_filesystems() {
        assert_eq!(union_fs_kind("fuse.shfs"), Some(UnionFs::Shfs));
        assert_eq!(union_fs_kind("fuse.mergerfs"), Some(UnionFs::Mergerfs));
        assert_eq!(union_fs_kind("fuse.unionfs"), Some(UnionFs::Other));
        assert_eq!(union_fs_kind("ext4"), None);
        assert_eq!(union_fs_kind("xfs"), None);
        assert_eq!(union_fs_kind("overlay"), None);
        assert_eq!(union_member_xattr(UnionFs::Shfs), Some(c"system.LOCATION"));
        assert_eq!(
            union_member_xattr(UnionFs::Mergerfs),
            Some(c"user.mergerfs.basepath")
        );
        assert_eq!(union_member_xattr(UnionFs::Other), None);
    }

    #[test]
    fn shfs_location_parsing_maps_disks_and_rejects_malformed_values() {
        assert_eq!(
            union_member_key_from_raw(UnionFs::Shfs, b"disk3"),
            Some(StorageKey("shfs:disk3".to_owned()))
        );
        assert_eq!(
            union_member_key_from_raw(UnionFs::Shfs, b"cache\n\0"),
            Some(StorageKey("shfs:cache".to_owned()))
        );
        assert_eq!(
            union_member_key_from_raw(UnionFs::Shfs, b" disk12,disk14 "),
            Some(StorageKey("shfs:disk12".to_owned()))
        );
        assert_eq!(
            union_member_key_from_raw(UnionFs::Shfs, b"/mnt/disk4/video/a.mp4"),
            Some(StorageKey("shfs:disk4".to_owned()))
        );
        for bad in [
            &b""[..],
            b"   \0",
            b".",
            b"..",
            b"disk1/sub",
            b"disk1\\sub",
            b"/mnt/",
            b"disk\x01",
            &[0xff, 0xfe],
        ] {
            assert_eq!(
                union_member_key_from_raw(UnionFs::Shfs, bad),
                None,
                "bad={bad:?}"
            );
        }
    }

    #[test]
    fn mergerfs_basepath_normalizes_trailing_slashes_and_hashes_consistently() {
        let a = union_member_key_from_raw(UnionFs::Mergerfs, b"/mnt/disk1").unwrap();
        let b = union_member_key_from_raw(UnionFs::Mergerfs, b"/mnt/disk1/\0").unwrap();
        let c = union_member_key_from_raw(UnionFs::Mergerfs, b"/mnt/disk2").unwrap();
        assert!(a.as_str().starts_with("mergerfs:"));
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(union_member_key_from_raw(UnionFs::Mergerfs, b"/").is_some());
        assert_eq!(union_member_key_from_raw(UnionFs::Mergerfs, b"  \0"), None);
        assert_eq!(
            union_member_key_from_raw(UnionFs::Mergerfs, b"/mnt/\x07disk1"),
            None
        );
        assert_eq!(union_member_key_from_raw(UnionFs::Other, b"disk1"), None);
    }

    #[test]
    fn rotational_reads_partition_parent_and_falls_back_safely() {
        let dir = tempfile::tempdir().unwrap();
        let disk = dir.path().join("disk");
        std::fs::create_dir_all(disk.join("queue")).unwrap();
        std::fs::create_dir_all(disk.join("partition")).unwrap();
        std::fs::write(disk.join("queue/rotational"), "1\n").unwrap();
        assert_eq!(rotational(dir.path(), "disk/partition"), StorageClass::Hdd);
        std::fs::write(disk.join("queue/rotational"), "0\n").unwrap();
        assert_eq!(rotational(dir.path(), "disk/partition"), StorageClass::Ssd);
        std::fs::write(disk.join("queue/rotational"), "invalid").unwrap();
        assert_eq!(rotational(dir.path(), "disk"), StorageClass::Unknown);
        assert_eq!(rotational(dir.path(), "missing"), StorageClass::Unknown);
    }
}
