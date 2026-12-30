use std::path::Path;

#[cfg(any(target_os = "linux", test))]
mod linux;

// HDD는 동시에 읽는 파일이 늘면 헤드 시크가 경합해 오히려 느려진다. 예산 2면 FFmpeg 디코드 슬롯이
// 1개(`ffmpeg_decode_slots`)가 된다. 140파일 cold 처음 검사(2026-10-27, HDD): 슬롯 1 130.0초,
// 2 148.4초, 3 160.2초, 6 170.3초(docs/research/first-scan-bottleneck.md).
pub const DEFAULT_HDD_IO_BUDGET: usize = 2;

pub const HDD_MODE_ENV: &str = "DUPESIFT_HDD_MODE";
pub const HDD_IO_BUDGET_ENV: &str = "DUPESIFT_HDD_IO_BUDGET";

// Union filesystems (Unraid `shfs`, mergerfs) hide their member disks, so the rotational flag is
// unavailable and the root would be Unknown (no per-disk stream cap, no sticky HDD lane). Unraid
// arrays are almost always HDDs (2026-11-20: a user's `/mnt/user` roots sat on XFS HDDs, rotational 1),
// so such roots are read as HDD. Change the default here, or per install with
// `DUPESIFT_UNION_FS_CLASS=hdd|ssd|unknown`. Only the per-root read gate uses it; the process-wide
// budget (`io_budget_cap`) keeps reading the raw class so several union roots are not clamped as one.
pub const DEFAULT_UNION_FS_CLASS: StorageClass = StorageClass::Hdd;
pub const UNION_FS_CLASS_ENV: &str = "DUPESIFT_UNION_FS_CLASS";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageClass {
    Hdd,
    Ssd,
    Unknown,
}

/// 동시 읽기 제한을 공유해야 하는 실제 저장장치의 안정적인 키다.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StorageKey(String);

impl StorageKey {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[cfg(test)]
    pub(crate) fn synthetic(value: impl Into<String>) -> Self {
        Self(value.into())
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnionFs {
    Shfs,
    Mergerfs,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScanRootProfile {
    pub(crate) key: StorageKey,
    pub(crate) class: StorageClass,
    pub(crate) union_fs: Option<UnionFs>,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UnionMemberLookup {
    Resolved(StorageKey),
    Missing,
    Unsupported(String),
    Transient(String),
    NoProbe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HddMode {
    Auto,
    Off,
}

fn parse_hdd_mode(raw: Option<&str>) -> HddMode {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("off" | "0" | "false" | "no") => HddMode::Off,
        _ => HddMode::Auto,
    }
}

pub(crate) fn hdd_mode() -> HddMode {
    parse_hdd_mode(std::env::var(HDD_MODE_ENV).ok().as_deref())
}

#[cfg(any(target_os = "linux", test))]
fn parse_union_fs_class(raw: Option<&str>) -> StorageClass {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("hdd") => StorageClass::Hdd,
        Some("ssd") => StorageClass::Ssd,
        Some("unknown") => StorageClass::Unknown,
        _ => DEFAULT_UNION_FS_CLASS,
    }
}

/// Class of a union-filesystem root: the detected class when the member disk is visible, otherwise
/// the configured union default.
#[cfg(any(target_os = "linux", test))]
fn union_root_class(detected: StorageClass, configured: StorageClass) -> StorageClass {
    if detected == StorageClass::Unknown {
        configured
    } else {
        detected
    }
}

fn parse_hdd_io_budget(raw: Option<&str>) -> usize {
    raw.and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or(DEFAULT_HDD_IO_BUDGET)
}

fn hdd_io_budget() -> usize {
    parse_hdd_io_budget(std::env::var(HDD_IO_BUDGET_ENV).ok().as_deref())
}

#[must_use]
pub(crate) fn hdd_io_budget_value() -> usize {
    hdd_io_budget()
}

fn reduce_class(classes: impl IntoIterator<Item = StorageClass>) -> StorageClass {
    let mut saw_ssd = false;
    for class in classes {
        match class {
            StorageClass::Hdd => return StorageClass::Hdd,
            StorageClass::Ssd => saw_ssd = true,
            StorageClass::Unknown => {}
        }
    }
    if saw_ssd {
        StorageClass::Ssd
    } else {
        StorageClass::Unknown
    }
}

fn io_budget_cap_for(class: StorageClass, hdd_budget: usize, mode: HddMode) -> usize {
    match (mode, class) {
        (HddMode::Auto, StorageClass::Hdd) => hdd_budget.max(1),
        _ => 0,
    }
}

#[must_use]
pub fn clamp_budget(raw: usize, cap: usize) -> usize {
    if cap == 0 { raw } else { raw.min(cap).max(1) }
}

/// Concurrent decodes for a single detected HDD (0 = the serial HDD lane). Only a single HDD has an
/// I/O cap; mixed volumes, NAS, and SSD keep their normal gates. Decode is CPU-bound far below HDD
/// speed, so decoders read directly within the CPU budget.
pub(crate) fn hdd_decode_slots(cpu_budget: usize, io_cap: Option<usize>, threads: usize) -> usize {
    hdd_decode_slots_capped(cpu_budget, io_cap, hdd_decode_slot_cap(threads))
}

pub const MIN_DEFAULT_HDD_DECODE_SLOTS: usize = 4;
pub const MAX_DEFAULT_HDD_DECODE_SLOTS: usize = 6;
pub const HDD_DECODE_SLOTS_ENV: &str = "DUPESIFT_HDD_DECODE_SLOTS";

/// Cold HDD scans favored four slots on 12 threads and six on 16. More than six is unmeasured.
pub(crate) fn default_hdd_decode_slot_cap(threads: usize) -> usize {
    (threads / 2)
        .saturating_sub(2)
        .clamp(MIN_DEFAULT_HDD_DECODE_SLOTS, MAX_DEFAULT_HDD_DECODE_SLOTS)
}

fn parse_hdd_decode_slot_cap(raw: Option<&str>, threads: usize) -> usize {
    raw.and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| (2..=16).contains(n))
        .unwrap_or_else(|| default_hdd_decode_slot_cap(threads))
}

fn hdd_decode_slot_cap(threads: usize) -> usize {
    parse_hdd_decode_slot_cap(std::env::var(HDD_DECODE_SLOTS_ENV).ok().as_deref(), threads)
}

fn hdd_decode_slots_capped(cpu_budget: usize, io_cap: Option<usize>, slot_cap: usize) -> usize {
    let slots = (cpu_budget / dupesift_parser::fallback::FFMPEG_VIDEO_DECODE_THREADS).min(slot_cap);
    if io_cap.is_some_and(|cap| cap >= 2) && slots >= 2 {
        slots
    } else {
        0
    }
}

/// Input decoder threads per FFmpeg process. For example, a 12-thread budget with four slots
/// gives each decoder three threads (the parser clamps it to its measured range).
/// Other lanes already fill the budget with
/// `FFMPEG_VIDEO_DECODE_THREADS` per slot. Takes the CPU budget before the I/O cap clamps it.
pub(crate) fn hdd_decode_threads(cpu_budget: usize, hdd_decode_slots: usize) -> usize {
    let base = dupesift_parser::fallback::FFMPEG_VIDEO_DECODE_THREADS;
    if hdd_decode_slots == 0 {
        base
    } else {
        (cpu_budget / hdd_decode_slots).max(base)
    }
}

#[must_use]
pub fn detect_io_budget_cap(scan_folders: &[String]) -> usize {
    let mode = hdd_mode();
    if matches!(mode, HddMode::Off) {
        return 0;
    }
    let roots: Vec<std::path::PathBuf> = scan_folders
        .iter()
        .filter(|f| !f.trim().is_empty())
        .map(|root| crate::scan_root_path(root))
        .collect();
    let class = reduce_class(roots.iter().map(|path| classify_path(path)));
    let mut keys: Vec<StorageKey> = roots.iter().map(|path| storage_key(path)).collect();
    keys.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    keys.dedup();
    let cap = single_device_io_cap(keys.len(), class, hdd_io_budget(), mode);
    if keys.len() > 1 {
        tracing::info!(
            devices = keys.len(),
            "multiple storage devices detected; using per-device I/O limits"
        );
    }
    if cap > 0 {
        tracing::info!(
            cap,
            decode_slot_cap =
                hdd_decode_slot_cap(std::thread::available_parallelism().map_or(1, usize::from)),
            roots = scan_folders.len(),
            "HDD scan root detected; clamping I/O worker budget (override: DUPESIFT_HDD_MODE=off)",
        );
    }
    cap
}

fn single_device_io_cap(
    devices: usize,
    class: StorageClass,
    budget: usize,
    mode: HddMode,
) -> usize {
    if devices == 1 {
        io_budget_cap_for(class, budget, mode)
    } else {
        0
    }
}

#[must_use]
pub fn classify_path(path: &Path) -> StorageClass {
    imp::classify_path(path)
}

#[must_use]
pub fn storage_key(path: &Path) -> StorageKey {
    imp::storage_key(path)
}

/// The part of `path` that alone decides [`storage_key`] when that key needs a device query: the
/// drive prefix on Windows (`D:` or `\\?\D:`, upper-cased). Callers may cache the key per scope.
/// `None` where the key depends on more of the path (Unix `st_dev`) or needs no device query (UNC).
pub(crate) fn storage_key_scope(path: &Path) -> Option<String> {
    #[cfg(windows)]
    {
        imp::drive_prefix(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

pub(crate) fn scan_root_profile(root: &Path) -> ScanRootProfile {
    #[cfg(target_os = "linux")]
    {
        let (class, union_fs) = linux::profile(root);
        if union_fs.is_some() {
            let normalized = dupesift_core::types::NormalizedPath::new(root);
            let digest = blake3::hash(normalized.compare_key().as_bytes());
            let configured =
                parse_union_fs_class(std::env::var(UNION_FS_CLASS_ENV).ok().as_deref());
            return ScanRootProfile {
                key: StorageKey(format!("scanroot:{}", digest.to_hex())),
                class: union_root_class(class, configured),
                union_fs,
            };
        }
        ScanRootProfile {
            key: storage_key(root),
            class,
            union_fs: None,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        ScanRootProfile {
            key: storage_key(root),
            class: classify_path(root),
            union_fs: None,
        }
    }
}

pub(crate) fn union_member_key(path: &Path, union_fs: UnionFs) -> UnionMemberLookup {
    #[cfg(target_os = "linux")]
    {
        linux::lookup_union_member(path, union_fs)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (path, union_fs);
        UnionMemberLookup::NoProbe
    }
}

#[cfg(windows)]
mod imp {
    use std::path::{Component, Path, Prefix};

    use super::StorageClass;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_GET_DEVICE_NUMBER,
        IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_NUMBER,
        STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
    };

    fn volume_device_path(path: &Path) -> Option<Vec<u16>> {
        let letter = match path.components().next()? {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(byte) | Prefix::VerbatimDisk(byte) => byte,
                _ => return None,
            },
            _ => return None,
        };
        let name = format!("\\\\.\\{}:", (letter as char).to_ascii_uppercase());
        Some(name.encode_utf16().chain(std::iter::once(0)).collect())
    }

    /// Drive prefix of a drive-letter path. `storage_key` of such a path depends only on this string
    /// (the device behind the letter, or this string upper-cased when the query fails).
    pub(super) fn drive_prefix(path: &Path) -> Option<String> {
        volume_device_path(path)?;
        path.components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_uppercase())
    }

    pub(super) fn classify_path(path: &Path) -> StorageClass {
        let Some(volume) = volume_device_path(path) else {
            return StorageClass::Unknown;
        };
        match query_seek_penalty(&volume) {
            Some(true) => StorageClass::Hdd,
            Some(false) => StorageClass::Ssd,
            None => StorageClass::Unknown,
        }
    }

    pub(super) fn storage_key(path: &Path) -> super::StorageKey {
        if let Some(unc) = unc_share_key(path) {
            return super::StorageKey(format!("unc:{unc}"));
        }
        let Some(volume) = volume_device_path(path) else {
            return super::StorageKey(format!("path:{}", path.display()));
        };
        query_device_number(&volume).map_or_else(
            || {
                super::StorageKey(format!(
                    "volume:{}",
                    path.components().next().map_or_else(String::new, |c| c
                        .as_os_str()
                        .to_string_lossy()
                        .to_ascii_uppercase())
                ))
            },
            |number| super::StorageKey(format!("disk:{number}")),
        )
    }

    fn unc_share_key(path: &Path) -> Option<String> {
        let first = path.components().next()?;
        let Component::Prefix(prefix) = first else {
            return None;
        };
        match prefix.kind() {
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => Some(format!(
                "{}\\{}",
                server.to_string_lossy().to_ascii_lowercase(),
                share.to_string_lossy().to_ascii_lowercase()
            )),
            _ => None,
        }
    }

    fn query_device_number(volume: &[u16]) -> Option<u32> {
        #[allow(unsafe_code)]
        let handle = unsafe {
            CreateFileW(
                volume.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return None;
        }
        let mut number = STORAGE_DEVICE_NUMBER {
            DeviceType: 0,
            DeviceNumber: 0,
            PartitionNumber: 0,
        };
        let mut returned = 0u32;
        #[allow(unsafe_code)]
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_GET_DEVICE_NUMBER,
                std::ptr::null(),
                0,
                (&raw mut number).cast(),
                u32::try_from(std::mem::size_of::<STORAGE_DEVICE_NUMBER>()).unwrap_or(0),
                &raw mut returned,
                std::ptr::null_mut(),
            )
        };
        #[allow(unsafe_code)]
        unsafe {
            CloseHandle(handle);
        }
        (ok != 0 && (returned as usize) >= std::mem::size_of::<STORAGE_DEVICE_NUMBER>())
            .then_some(number.DeviceNumber)
    }

    fn query_seek_penalty(volume: &[u16]) -> Option<bool> {
        #[allow(unsafe_code)]
        let handle = unsafe {
            CreateFileW(
                volume.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return None;
        }
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceSeekPenaltyProperty,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0; 1],
        };
        let mut descriptor = DEVICE_SEEK_PENALTY_DESCRIPTOR {
            Version: 0,
            Size: 0,
            IncursSeekPenalty: 0,
        };
        let mut returned: u32 = 0;
        #[allow(unsafe_code)]
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY,
                (&raw const query).cast(),
                u32::try_from(std::mem::size_of::<STORAGE_PROPERTY_QUERY>()).unwrap_or(0),
                (&raw mut descriptor).cast(),
                u32::try_from(std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>()).unwrap_or(0),
                &raw mut returned,
                std::ptr::null_mut(),
            )
        };
        #[allow(unsafe_code)]
        unsafe {
            CloseHandle(handle);
        }
        if ok == 0 || (returned as usize) < std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() {
            return None;
        }
        Some(descriptor.IncursSeekPenalty != 0)
    }
}

#[cfg(unix)]
mod imp {
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    use super::StorageClass;

    pub(super) fn classify_path(path: &Path) -> StorageClass {
        #[cfg(target_os = "linux")]
        {
            super::linux::profile(path).0
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = path;
            StorageClass::Unknown
        }
    }

    pub(super) fn storage_key(path: &Path) -> super::StorageKey {
        if let Some(device) = path
            .ancestors()
            .find_map(|candidate| std::fs::metadata(candidate).ok().map(|meta| meta.dev()))
        {
            return super::StorageKey(format!("device:{device}"));
        }
        let root = path.components().next().map_or_else(String::new, |c| {
            c.as_os_str().to_string_lossy().into_owned()
        });
        super::StorageKey(format!("root:{root}"))
    }
}

#[cfg(all(not(windows), not(unix)))]
mod imp {
    use std::path::Path;

    use super::StorageClass;

    pub(super) fn classify_path(_path: &Path) -> StorageClass {
        StorageClass::Unknown
    }

    pub(super) fn storage_key(path: &Path) -> super::StorageKey {
        super::StorageKey(format!("root:{}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdd_mode_off_synonyms_disable() {
        for raw in ["off", "OFF", " off ", "0", "false", "FALSE", "no"] {
            assert_eq!(parse_hdd_mode(Some(raw)), HddMode::Off, "raw={raw:?}");
        }
    }

    #[test]
    fn hdd_mode_defaults_to_auto() {
        assert_eq!(parse_hdd_mode(None), HddMode::Auto);
        for raw in ["auto", "1", "on", "", "garbage"] {
            assert_eq!(parse_hdd_mode(Some(raw)), HddMode::Auto, "raw={raw:?}");
        }
    }

    #[test]
    fn union_fs_class_defaults_to_hdd_and_can_be_overridden() {
        use StorageClass::{Hdd, Ssd, Unknown};
        assert_eq!(DEFAULT_UNION_FS_CLASS, Hdd);
        assert_eq!(parse_union_fs_class(None), Hdd);
        assert_eq!(parse_union_fs_class(Some("garbage")), Hdd);
        assert_eq!(parse_union_fs_class(Some(" SSD ")), Ssd);
        assert_eq!(parse_union_fs_class(Some("unknown")), Unknown);
        assert_eq!(parse_union_fs_class(Some("hdd")), Hdd);
        // A visible member disk keeps its detected class; only Unknown takes the union default.
        assert_eq!(union_root_class(Unknown, Hdd), Hdd);
        assert_eq!(union_root_class(Unknown, Unknown), Unknown);
        assert_eq!(union_root_class(Ssd, Hdd), Ssd);
        assert_eq!(union_root_class(Hdd, Ssd), Hdd);
    }

    #[test]
    fn hdd_io_budget_parses_and_floors() {
        assert_eq!(parse_hdd_io_budget(None), DEFAULT_HDD_IO_BUDGET);
        assert_eq!(parse_hdd_io_budget(Some("garbage")), DEFAULT_HDD_IO_BUDGET);
        assert_eq!(parse_hdd_io_budget(Some("0")), DEFAULT_HDD_IO_BUDGET);
        assert_eq!(parse_hdd_io_budget(Some("1")), 1);
        assert_eq!(parse_hdd_io_budget(Some(" 8 ")), 8);
    }

    #[test]
    fn hdd_decoders_respect_cpu_budget_and_mixed_disk_policy() {
        use StorageClass::{Hdd, Ssd};
        let mixed = single_device_io_cap(2, reduce_class([Ssd, Hdd]), 2, HddMode::Auto);
        assert_eq!(mixed, 0);
        assert_eq!(hdd_decode_slots(12, Some(mixed), 16), 0);
        assert_eq!(hdd_decode_slots(12, None, 16), 0);
        assert_eq!(hdd_decode_slots(12, Some(1), 16), 0);
        assert_eq!(hdd_decode_slots(3, Some(2), 16), 0);
        assert_eq!(hdd_decode_slots(4, Some(2), 16), 2);
    }

    #[test]
    fn default_hdd_decode_cap_scales_with_available_threads() {
        for (threads, expected) in [(1, 4), (8, 4), (12, 4), (14, 5), (16, 6), (32, 6)] {
            assert_eq!(parse_hdd_decode_slot_cap(None, threads), expected);
        }
    }

    #[test]
    fn hdd_decode_slot_cap_override_stays_within_the_cpu_budget() {
        for raw in ["garbage", "1", "17"] {
            assert_eq!(parse_hdd_decode_slot_cap(Some(raw), 14), 5);
        }
        assert_eq!(parse_hdd_decode_slot_cap(Some("2"), 16), 2);
        assert_eq!(parse_hdd_decode_slot_cap(Some(" 6 "), 12), 6);
        assert_eq!(parse_hdd_decode_slot_cap(Some("16"), 12), 16);
        assert_eq!(hdd_decode_slots_capped(12, Some(2), 6), 6);
        assert_eq!(
            hdd_decode_slots_capped(6, Some(2), 6),
            3,
            "CPU budget still caps the slots"
        );
        assert_eq!(hdd_decode_slots_capped(12, None, 6), 0, "not a single HDD");
    }

    #[test]
    fn hdd_decoders_take_the_idle_cpu_budget_as_input_threads() {
        use dupesift_parser::fallback::FFMPEG_VIDEO_DECODE_THREADS as BASE;
        assert_eq!(hdd_decode_threads(12, default_hdd_decode_slot_cap(12)), 3);
        assert_eq!(hdd_decode_threads(4, 2), BASE);
        assert_eq!(hdd_decode_threads(12, 0), BASE, "no HDD lane");
    }

    #[test]
    fn reduce_class_any_hdd_wins() {
        use StorageClass::{Hdd, Ssd, Unknown};
        assert_eq!(
            reduce_class([Ssd, Hdd, Ssd]),
            Hdd,
            "one HDD root clamps all"
        );
        assert_eq!(reduce_class([Unknown, Hdd]), Hdd);
        assert_eq!(reduce_class([Ssd, Ssd]), Ssd);
        assert_eq!(reduce_class([Ssd, Unknown]), Ssd);
        assert_eq!(reduce_class([Unknown, Unknown]), Unknown);
        assert_eq!(
            reduce_class(std::iter::empty()),
            Unknown,
            "empty → no clamp"
        );
    }

    #[test]
    fn io_budget_cap_only_clamps_hdd_in_auto() {
        use StorageClass::{Hdd, Ssd, Unknown};
        assert_eq!(
            io_budget_cap_for(Hdd, 4, HddMode::Auto),
            4,
            "HDD/auto clamps"
        );
        assert_eq!(
            io_budget_cap_for(Ssd, 4, HddMode::Auto),
            0,
            "SSD never clamps"
        );
        assert_eq!(
            io_budget_cap_for(Unknown, 4, HddMode::Auto),
            0,
            "Unknown never clamps"
        );
        assert_eq!(
            io_budget_cap_for(Hdd, 4, HddMode::Off),
            0,
            "Off overrides HDD"
        );
        assert_eq!(
            io_budget_cap_for(Hdd, 0, HddMode::Auto),
            1,
            "cap floored to 1 worker"
        );
    }

    #[test]
    fn clamp_budget_reduces_only_above_cap() {
        assert_eq!(
            clamp_budget(32, 0),
            32,
            "cap 0 = no clamp (SSD path unchanged)"
        );
        assert_eq!(clamp_budget(32, 4), 4, "HDD clamp reduces 32 → 4");
        assert_eq!(clamp_budget(2, 4), 2, "already below cap = untouched");
        assert_eq!(clamp_budget(4, 4), 4);
        assert_eq!(clamp_budget(1, 4), 1);
        assert_eq!(clamp_budget(0, 4), 1, "never spawns zero workers");
    }

    #[test]
    fn classify_path_unclassifiable_inputs_are_unknown() {
        assert_eq!(
            classify_path(Path::new("relative/path")),
            StorageClass::Unknown
        );
        assert_eq!(classify_path(Path::new("")), StorageClass::Unknown);
    }

    #[test]
    fn storage_key_is_stable_for_same_path() {
        let path = std::env::temp_dir();
        assert_eq!(storage_key(&path), storage_key(&path));
        assert!(!storage_key(&path).as_str().is_empty());
    }

    /// `storage_key_scope` must cover everything `storage_key` reads, so a key cached per scope is
    /// the key every path with that scope would get.
    #[test]
    fn storage_key_scope_decides_the_storage_key() {
        let relative = Path::new("relative/path");
        let unc = Path::new(r"\\server\share\clip.mp4");
        assert_eq!(storage_key_scope(relative), None);
        assert_eq!(storage_key_scope(unc), None);
        #[cfg(windows)]
        {
            let a = Path::new(r"c:\synthetic\a.mp4");
            let b = Path::new(r"C:\other\deeper\b.mp4");
            assert_eq!(storage_key_scope(a).as_deref(), Some("C:"));
            assert_eq!(storage_key_scope(a), storage_key_scope(b));
            assert_eq!(storage_key(a), storage_key(b));
            let verbatim = Path::new(r"\\?\C:\synthetic\a.mp4");
            assert_ne!(
                storage_key_scope(verbatim),
                storage_key_scope(a),
                "the fallback key spells the prefix, so verbatim paths get their own scope"
            );
        }
    }

    #[test]
    fn classify_path_real_absolute_path_does_not_panic() {
        let dir = std::env::temp_dir();
        // 실제 볼륨 조회가 패닉 없이 끝나는지만 본다(모든 분류가 정상값이다).
        let class = classify_path(&dir);
        eprintln!("classify_path({}) = {class:?}", dir.display());
    }
}
