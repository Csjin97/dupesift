use std::path::PathBuf;

use dupesift_core::{Error, Result};
use dupesift_db::Database;
use dupesift_db::repo::DaemonSettingsRepo;
use dupesift_ipc::DaemonSettings;

#[must_use]
pub fn data_dir() -> PathBuf {
    data_dir_from(
        std::env::var_os("DUPESIFT_DATA_DIR"),
        std::env::var_os("LOCALAPPDATA"),
    )
}

fn data_dir_from(
    explicit: Option<std::ffi::OsString>,
    local_app_data: Option<std::ffi::OsString>,
) -> PathBuf {
    // 빈 값은 설정하지 않은 것으로 본다. 그대로 쓰면 데이터가 현재 디렉터리에 흩어진다.
    let explicit = explicit.filter(|dir| !dir.is_empty());
    match (explicit, local_app_data) {
        (Some(dir), _) => PathBuf::from(dir),
        (None, Some(local)) => PathBuf::from(local).join("dupesift"),
        (None, None) => std::env::temp_dir().join("dupesift"),
    }
}

/// Where the library database path came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DbPathSource {
    /// `DUPESIFT_DB`; the UI cannot change it.
    Env,
    /// A location chosen in the UI and saved in the data dir.
    Saved,
    /// `<data dir>/dupesift.db`.
    Default,
}

/// File in the data dir holding the database location chosen in the UI (one UTF-8 absolute path).
pub const DB_LOCATION_FILE: &str = "db-location.txt";

/// server와 daemon이 같은 DB를 열도록 경로 결정은 여기 한 곳에서만 한다.
#[must_use]
pub fn db_path() -> PathBuf {
    db_path_with_source().0
}

/// Database path and its source: `DUPESIFT_DB` > saved choice > default.
#[must_use]
pub fn db_path_with_source() -> (PathBuf, DbPathSource) {
    let data_dir = data_dir();
    db_path_from(
        std::env::var_os("DUPESIFT_DB"),
        saved_db_location(&data_dir),
        &data_dir,
    )
}

fn db_path_from(
    explicit: Option<std::ffi::OsString>,
    saved: Option<PathBuf>,
    data_dir: &std::path::Path,
) -> (PathBuf, DbPathSource) {
    match (explicit.filter(|p| !p.is_empty()), saved) {
        (Some(path), _) => (PathBuf::from(path), DbPathSource::Env),
        (None, Some(path)) => (path, DbPathSource::Saved),
        (None, None) => (data_dir.join("dupesift.db"), DbPathSource::Default),
    }
}

/// The saved database location, if the file exists and holds an absolute path.
#[must_use]
pub fn saved_db_location(data_dir: &std::path::Path) -> Option<PathBuf> {
    let file = data_dir.join(DB_LOCATION_FILE);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(err) => {
            tracing::warn!(error = %err, "saved database location is unreadable; using the default");
            return None;
        }
    };
    let path = PathBuf::from(text.trim());
    if path.is_absolute() {
        Some(path)
    } else {
        tracing::warn!("saved database location is not an absolute path; using the default");
        None
    }
}

/// Saves the database location chosen in the UI; it takes effect at the next start.
pub fn save_db_location(data_dir: &std::path::Path, path: &std::path::Path) -> std::io::Result<()> {
    // One temp file per save: two concurrent saves must not write into or rename each other's file.
    static SAVE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let text = path.to_str().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path is not UTF-8")
    })?;
    std::fs::create_dir_all(data_dir)?;
    let target = data_dir.join(DB_LOCATION_FILE);
    let seq = SAVE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = data_dir.join(format!(
        "{DB_LOCATION_FILE}.{}-{seq}.tmp",
        std::process::id()
    ));
    if let Err(error) = std::fs::write(&tmp, text) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    std::fs::rename(&tmp, &target).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// 미디어 라이브러리 기준 폴더 환경변수. 탐색 기준과 휴지통 기준이 같은 값을 쓴다.
#[must_use]
pub fn media_dir_env() -> Option<PathBuf> {
    std::env::var_os("DUPESIFT_MEDIA_DIR").map(PathBuf::from)
}

/// Why the saved settings could not be read.
#[derive(Debug)]
pub enum LoadError {
    /// The database read failed (locked, I/O); the saved settings are probably intact.
    Read(Error),
    /// The stored blob does not decode (corrupt, or written by a newer version).
    Corrupt,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read(err) => write!(f, "could not read saved settings: {err}"),
            Self::Corrupt => f.write_str("saved settings could not be decoded"),
        }
    }
}

/// Saved settings, or why they could not be read. Paths that write settings back (save, reset)
/// use this so a failed read never turns into saving defaults over the user's folders and options.
pub fn try_load(db: &Database) -> std::result::Result<DaemonSettings, LoadError> {
    let mut settings = match DaemonSettingsRepo::new(db.conn()).load() {
        Ok(Some(bytes)) => DaemonSettings::from_blob(&bytes).ok_or(LoadError::Corrupt)?,
        Ok(None) => DaemonSettings::default(),
        Err(err) => return Err(LoadError::Read(err)),
    };
    settings.cpu_cores = live_cores();
    Ok(settings)
}

/// Saved settings for read-only runtime use; falls back to defaults (logged) when they cannot be
/// read. Never write the result back: use [`try_load`] on save paths.
#[must_use]
pub fn load(db: &Database) -> DaemonSettings {
    try_load(db).unwrap_or_else(|err| {
        tracing::warn!(error = %err, "using default settings");
        DaemonSettings {
            cpu_cores: live_cores(),
            ..DaemonSettings::default()
        }
    })
}

pub const SYSTEM_EXCLUDE_DIRS: [&str; 2] = ["$RECYCLE.BIN", "System Volume Information"];

#[must_use]
pub fn ensure_system_excludes(rules: &mut Vec<String>) -> bool {
    let mut added = false;
    for sys in SYSTEM_EXCLUDE_DIRS {
        if !rules.iter().any(|r| r.eq_ignore_ascii_case(sys)) {
            rules.push(sys.to_owned());
            added = true;
        }
    }
    added
}

#[must_use]
pub fn live_cores() -> u32 {
    u32::try_from(std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get))
        .unwrap_or(u32::MAX)
}

#[must_use]
pub fn clamp_idle_workers(pick: Option<u32>) -> Option<usize> {
    let cores = usize::try_from(live_cores()).unwrap_or(usize::MAX).max(1);
    pick.map(|n| usize::try_from(n).unwrap_or(usize::MAX).clamp(1, cores))
}

/// 새로 추가한 폴더를 디스크의 실제 대소문자로 맞춘다(Windows). 걷기·감시 경로는 등록 문자열을
/// 접두로 쓰므로, 대소문자가 다르게 들어오면 저장된 파일 경로와 하위 조회가 어긋난다. 이미 등록된
/// 폴더는 저장된 파일 행과 대소문자가 같으므로 바꾸지 않는다. 맞춘 결과가 기존 항목과 같으면 뺀다.
#[must_use]
pub fn with_new_folders_in_disk_case(
    previous: &DaemonSettings,
    next: &DaemonSettings,
) -> DaemonSettings {
    let mut out = next.clone();
    out.scan_folders.clear();
    for folder in &next.scan_folders {
        // 이미 등록된 폴더(대소문자만 달라도)는 저장된 파일 행과 같은 원래 표기를 쓴다.
        let fixed = previous
            .scan_folders
            .iter()
            .find(|old| same_folder(old, folder))
            .cloned()
            .unwrap_or_else(|| disk_case(folder));
        if !out
            .scan_folders
            .iter()
            .any(|kept| same_folder(kept, &fixed))
        {
            out.scan_folders.push(fixed);
        }
    }
    out
}

/// 폴더 끝 구분자를 무시하고 운영체제의 경로 키로 비교한다.
fn same_folder(a: &str, b: &str) -> bool {
    let key = |s: &str| {
        #[cfg(windows)]
        let s = s.trim_end_matches(['/', '\\']);
        #[cfg(unix)]
        let s = if s.starts_with('/') && s.trim_end_matches('/').is_empty() {
            "/"
        } else {
            s.trim_end_matches('/')
        };
        dupesift_core::NormalizedPath::from_storage(s.to_owned()).compare_key()
    };
    key(a) == key(b)
}

pub(crate) fn apply_changes(
    previous: &DaemonSettings,
    changes: &[dupesift_ipc::protocol::SettingChange],
) -> DaemonSettings {
    use dupesift_ipc::protocol::SettingChange;
    let mut next = previous.clone();
    for change in changes {
        match change {
            SettingChange::AddFolders(paths) => {
                for path in paths {
                    if !next.scan_folders.iter().any(|kept| same_folder(kept, path)) {
                        next.scan_folders.push(path.clone());
                    }
                }
            }
            SettingChange::RemoveFolders(paths) => next
                .scan_folders
                .retain(|folder| !paths.iter().any(|path| same_folder(path, folder))),
            SettingChange::AutoIndex(value) => next.auto_index = *value,
            SettingChange::ExcludeRules(value) => next.exclude_rules.clone_from(value),
            SettingChange::RunOnBoot(value) => next.run_on_boot = *value,
            SettingChange::CpuThrottle(value) => next.cpu_throttle = *value,
            SettingChange::BestCopyMode(value) => next.best_copy_mode = *value,
            SettingChange::IdleWorkerCount(value) => next.idle_worker_count = *value,
            SettingChange::IndexingEnabled(value) => next.indexing_enabled = *value,
            SettingChange::HwaccelDecode(value) => next.hwaccel_decode = *value,
            SettingChange::GpuInference(value) => next.gpu_inference = *value,
            SettingChange::DecodeFileBudgetMinutes(value) => {
                next.decode_file_budget_minutes = *value;
            }
            SettingChange::FolderMatchMode(value) => next.folder_match_mode = *value,
            SettingChange::HwaccelDevice(value) => next.hwaccel_device.clone_from(value),
            SettingChange::LearnedAnalysisEnabled(value) => next.learned_analysis_enabled = *value,
            SettingChange::LogLevel(value) => next.log_level = *value,
        }
    }
    with_new_folders_in_disk_case(previous, &next)
}

/// 구분자와 형태는 그대로 두고 각 이름만 디스크의 실제 대소문자로 바꾼다. `canonicalize`는
/// junction·네트워크 드라이브를 풀어 경로 의미가 바뀌므로 쓰지 않는다. 읽을 수 없거나 대소문자만
/// 다른 이름이 여럿이면(대소문자 구분 디렉터리) 원문을 둔다.
#[cfg(windows)]
fn disk_case(folder: &str) -> String {
    // UNC(`\\server\share\...`)의 서버·공유 이름은 디렉터리 항목이 아니라 그대로 둔다.
    let unc = folder
        .chars()
        .take(2)
        .filter(|&c| c == '/' || c == '\\')
        .count()
        == 2;
    let mut out = String::with_capacity(folder.len());
    for (index, seg) in folder.split_inclusive(['/', '\\']).enumerate() {
        let name = seg.trim_end_matches(['/', '\\']);
        let sep = &seg[name.len()..];
        let fixed = if name.len() == 2 && name.ends_with(':') {
            name.to_ascii_uppercase()
        } else if name.is_empty() || index == 0 || (unc && index < 4) {
            name.to_owned()
        } else {
            on_disk_name(std::path::Path::new(&out), name).unwrap_or_else(|| name.to_owned())
        };
        out.push_str(&fixed);
        out.push_str(sep);
    }
    out
}

/// `dir` 안의 `name`의 실제 이름. 디렉터리 전체를 읽지 않고 그 항목 하나만 조회한다(큰 NAS 폴더에서도
/// 한 번의 호출). 찾지 못하거나 이미 같은 표기면 None.
#[cfg(windows)]
#[allow(unsafe_code)]
fn on_disk_name(dir: &std::path::Path, name: &str) -> Option<String> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};
    if name.contains(['*', '?']) {
        return None;
    }
    let wide: Vec<u16> = dir
        .join(name)
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    // SAFETY: WIN32_FIND_DATAW는 정수·배열만 가진 C 구조체라 0으로 채워도 유효하다.
    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    // SAFETY: `wide`는 NUL로 끝나고 `data`는 호출 동안 살아 있는 쓰기 가능한 구조체다.
    let handle = unsafe { FindFirstFileW(wide.as_ptr(), &raw mut data) };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: 위에서 얻은 유효한 검색 핸들을 한 번만 닫는다.
    unsafe { FindClose(handle) };
    let len = data
        .cFileName
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(data.cFileName.len());
    let found = std::ffi::OsString::from_wide(&data.cFileName[..len])
        .into_string()
        .ok()?;
    (found != name && same_folder(&found, name)).then_some(found)
}

#[cfg(not(windows))]
fn disk_case(folder: &str) -> String {
    folder.to_owned()
}

/// The only device ids `list_hardware_decode_devices` produces: a D3D11 adapter index (`0`..`7`) or a
/// `/dev/dri/renderD<n>` node. The value reaches FFmpeg arguments, so anything else is rejected.
fn is_hwaccel_device_id(device: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit());
    digits(device) || device.strip_prefix("/dev/dri/renderD").is_some_and(digits)
}

pub fn save(db: &Database, settings: &DaemonSettings) -> Result<()> {
    if !dupesift_core::DECODE_FILE_BUDGET_MINUTES_RANGE
        .contains(&settings.decode_file_budget_minutes)
    {
        return Err(Error::Unsupported(format!(
            "decode_file_budget_minutes {} is outside {:?}",
            settings.decode_file_budget_minutes,
            dupesift_core::DECODE_FILE_BUDGET_MINUTES_RANGE
        )));
    }
    if let Some(device) = &settings.hwaccel_device
        && !is_hwaccel_device_id(device)
    {
        return Err(Error::Unsupported(format!(
            "hwaccel_device is not a D3D11 adapter index or DRM render node: {device:?}"
        )));
    }
    for folder in &settings.scan_folders {
        if !crate::scan_root_path(folder).is_absolute() {
            return Err(Error::Unsupported(format!(
                "scan_folders entry is not an absolute path: {folder:?}"
            )));
        }
    }
    let bytes = settings
        .to_blob()
        .map_err(|e| Error::Database(format!("settings encode error: {e}")))?;
    DaemonSettingsRepo::new(db.conn()).save_with_roots(&bytes, &settings.scan_folders)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dupesift_ipc::CpuThrottle;
    use dupesift_ipc::FolderMatchMode;

    #[test]
    fn trailing_slashes_do_not_create_a_second_folder() {
        assert!(same_folder("/synthetic/video", "/synthetic/video//"));
        #[cfg(unix)]
        assert!(!same_folder("/", ""));
    }

    #[test]
    fn data_dir_prefers_env_then_localappdata() {
        assert_eq!(
            data_dir_from(Some("/data".into()), Some("C:\\L".into())),
            PathBuf::from("/data")
        );
        assert_eq!(
            data_dir_from(None, Some("C:\\L".into())),
            PathBuf::from("C:\\L").join("dupesift")
        );
        assert_eq!(
            data_dir_from(None, None),
            std::env::temp_dir().join("dupesift")
        );
    }

    #[test]
    fn save_preserves_learned_analysis_off_and_on() {
        let db = mem_db();
        let off = DaemonSettings {
            learned_analysis_enabled: false,
            ..DaemonSettings::default()
        };
        save(&db, &off).expect("learned off is allowed");
        let loaded = load(&db);
        assert!(!loaded.learned_analysis_enabled);
        assert!(!loaded.precise_scan_enabled());

        let on = DaemonSettings {
            learned_analysis_enabled: true,
            ..DaemonSettings::default()
        };
        save(&db, &on).expect("learned on is allowed");
        let loaded = load(&db);
        assert!(loaded.learned_analysis_enabled);
        assert!(loaded.precise_scan_enabled());
    }

    #[test]
    fn save_rejects_a_file_budget_outside_one_to_thirty_minutes() {
        let db = mem_db();
        for bad in [0, 31] {
            let settings = DaemonSettings {
                decode_file_budget_minutes: bad,
                ..DaemonSettings::default()
            };
            assert!(save(&db, &settings).is_err(), "{bad} must be rejected");
        }
        for ok in [1, 30] {
            let settings = DaemonSettings {
                decode_file_budget_minutes: ok,
                ..DaemonSettings::default()
            };
            save(&db, &settings).expect("bounds are allowed");
        }
    }

    #[test]
    fn hwaccel_device_accepts_only_adapter_indexes_and_render_nodes() {
        for ok in ["0", "7", "/dev/dri/renderD128"] {
            assert!(is_hwaccel_device_id(ok), "{ok}");
        }
        for bad in [
            "",
            "-1",
            "0 -i x",
            "/dev/dri/card0",
            "/dev/dri/renderD",
            "../renderD128",
            "12345",
        ] {
            assert!(!is_hwaccel_device_id(bad), "{bad}");
        }
        let db = dupesift_db::open_in_memory().unwrap();
        let bad = DaemonSettings {
            hwaccel_device: Some("0 -i other".into()),
            ..DaemonSettings::default()
        };
        assert!(save(&db, &bad).is_err());
    }

    #[test]
    fn current_settings_blob_round_trips_the_hwaccel_device() {
        let settings = DaemonSettings {
            hwaccel_decode: true,
            gpu_inference: false,
            hwaccel_device: Some("1".into()),
            ..DaemonSettings::default()
        };
        let bytes = settings.to_blob().unwrap();
        assert_eq!(
            DaemonSettings::from_blob(&bytes)
                .unwrap()
                .hwaccel_device
                .as_deref(),
            Some("1")
        );
    }

    #[test]
    fn current_settings_blob_round_trips_hwaccel() {
        let settings = DaemonSettings {
            hwaccel_decode: true,
            gpu_inference: false,
            ..DaemonSettings::default()
        };
        let bytes = settings.to_blob().unwrap();
        assert!(DaemonSettings::from_blob(&bytes).unwrap().hwaccel_decode);
    }

    #[test]
    fn hwaccel_setter_round_trips() {
        crate::thumbnails::set_hwaccel_enabled(true);
        assert!(
            crate::thumbnails::hwaccel_enabled(),
            "옵션에서 켜면 그대로 켜진다"
        );
        crate::thumbnails::set_hwaccel_enabled(false);
        assert!(!crate::thumbnails::hwaccel_enabled());
    }

    #[test]
    fn empty_data_dir_env_is_treated_as_unset() {
        assert_eq!(
            data_dir_from(Some("".into()), Some("C:\\L".into())),
            PathBuf::from("C:\\L").join("dupesift")
        );
    }

    #[test]
    fn db_path_prefers_env_then_saved_then_default() {
        use std::path::Path;
        let saved = || Some(PathBuf::from("/saved/b.db"));
        assert_eq!(
            db_path_from(Some("/x/a.db".into()), saved(), Path::new("/data")),
            (PathBuf::from("/x/a.db"), DbPathSource::Env)
        );
        assert_eq!(
            db_path_from(None, saved(), Path::new("/data")),
            (PathBuf::from("/saved/b.db"), DbPathSource::Saved)
        );
        // An empty variable is unset, like DUPESIFT_DATA_DIR.
        assert_eq!(
            db_path_from(Some("".into()), None, Path::new("/data")),
            (
                Path::new("/data").join("dupesift.db"),
                DbPathSource::Default
            )
        );
    }

    #[test]
    fn saved_db_location_round_trips_and_ignores_relative_paths() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(saved_db_location(dir.path()), None);
        let target = dir.path().join("lib").join("dupesift.db");
        save_db_location(dir.path(), &target).unwrap();
        assert_eq!(saved_db_location(dir.path()), Some(target));
        let leftovers = std::fs::read_dir(dir.path())
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")
            })
            .count();
        assert_eq!(leftovers, 0);
        std::fs::write(dir.path().join(DB_LOCATION_FILE), "relative/a.db").unwrap();
        assert_eq!(saved_db_location(dir.path()), None);
    }

    /// A save writes its own temp file, so a temp file another save is still writing (here: one
    /// at the old shared name) is neither published nor removed by it.
    #[test]
    fn db_location_save_does_not_use_another_saves_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join(format!("{DB_LOCATION_FILE}.tmp"));
        std::fs::write(&other, "half-written by another save").unwrap();
        let target = dir.path().join("lib").join("dupesift.db");
        save_db_location(dir.path(), &target).unwrap();
        assert_eq!(saved_db_location(dir.path()), Some(target));
        assert_eq!(
            std::fs::read_to_string(&other).unwrap(),
            "half-written by another save"
        );
    }

    fn mem_db() -> Database {
        dupesift_db::open_in_memory().expect("open in-memory db")
    }

    fn loaded_default() -> DaemonSettings {
        DaemonSettings {
            cpu_cores: live_cores(),
            ..DaemonSettings::default()
        }
    }

    fn absolute_scan_folder(name: &str) -> String {
        if cfg!(windows) {
            format!("C:/{name}")
        } else {
            format!("/{name}")
        }
    }

    #[test]
    fn load_on_fresh_db_returns_default() {
        let db = mem_db();
        assert_eq!(load(&db), loaded_default());
    }

    #[test]
    fn save_then_load_round_trips() {
        let db = mem_db();
        let settings = DaemonSettings {
            scan_folders: vec![
                absolute_scan_folder("videos"),
                absolute_scan_folder("archive"),
            ],
            auto_index: true,
            exclude_rules: vec!["node_modules".into()],
            run_on_boot: true,
            cpu_throttle: CpuThrottle::Eco,
            best_copy_mode: dupesift_ipc::BestCopyMode::SpaceSaving,
            idle_worker_count: Some(3),
            cpu_cores: live_cores(),
            indexing_enabled: false,
            hwaccel_decode: true,
            gpu_inference: false,
            decode_file_budget_minutes: 12,
            folder_match_mode: FolderMatchMode::AcrossRootsOnly,
            hwaccel_device: None,
            learned_analysis_enabled: true,
            log_level: Some(dupesift_ipc::LogLevel::Debug),
        };
        save(&db, &settings).expect("save");
        assert_eq!(load(&db), settings);
    }

    #[test]
    fn save_overwrites_previous_value() {
        let db = mem_db();
        save(&db, &DaemonSettings::default()).expect("first save");
        let updated = DaemonSettings {
            scan_folders: vec![absolute_scan_folder("clips")],
            cpu_throttle: CpuThrottle::Balanced,
            idle_worker_count: Some(1),
            ..DaemonSettings::default()
        };
        save(&db, &updated).expect("second save");
        assert_eq!(
            load(&db),
            DaemonSettings {
                cpu_cores: live_cores(),
                ..updated
            }
        );
    }

    #[test]
    fn corrupt_blob_degrades_to_default() {
        let db = mem_db();
        DaemonSettingsRepo::new(db.conn())
            .save(b"\xff\xff not a settings blob \x00\x01")
            .expect("save raw");
        assert_eq!(load(&db), loaded_default());
    }

    #[test]
    fn load_always_stamps_live_cpu_cores() {
        let db = mem_db();
        save(
            &db,
            &DaemonSettings {
                cpu_cores: 99_999,
                ..DaemonSettings::default()
            },
        )
        .expect("save");
        assert_eq!(load(&db).cpu_cores, live_cores());
    }

    #[test]
    fn clamp_idle_workers_bounds_to_cores_and_passes_none() {
        let cores = usize::try_from(live_cores()).unwrap_or(usize::MAX).max(1);
        assert_eq!(clamp_idle_workers(None), None);
        assert_eq!(clamp_idle_workers(Some(0)), Some(1));
        assert_eq!(clamp_idle_workers(Some(1)), Some(1));
        assert_eq!(clamp_idle_workers(Some(live_cores())), Some(cores),);
        assert_eq!(clamp_idle_workers(Some(u32::MAX)), Some(cores));
    }

    #[test]
    fn save_rejects_relative_scan_folder() {
        let db = mem_db();
        let settings = DaemonSettings {
            scan_folders: vec!["relative/path".into()],
            ..DaemonSettings::default()
        };
        let err = save(&db, &settings).expect_err("relative path must be rejected");
        assert!(
            matches!(err, dupesift_core::Error::Unsupported(_)),
            "expected Error::Unsupported, got {err:?}"
        );
    }

    #[test]
    fn save_accepts_absolute_scan_folders() {
        let db = mem_db();
        let settings = DaemonSettings {
            scan_folders: vec![
                absolute_scan_folder("videos"),
                absolute_scan_folder("archive"),
            ],
            ..DaemonSettings::default()
        };
        save(&db, &settings).expect("absolute paths must be accepted");
        let loaded = load(&db);
        assert_eq!(loaded.scan_folders, settings.scan_folders);
    }

    #[test]
    fn default_learned_analysis_is_off() {
        assert!(!DaemonSettings::default().learned_analysis_enabled);
        assert!(!DaemonSettings::default().precise_scan_enabled());
        let db = mem_db();
        assert!(!load(&db).learned_analysis_enabled);
    }

    #[test]
    fn saved_learned_analysis_choice_is_preserved() {
        let db = mem_db();
        save(
            &db,
            &DaemonSettings {
                learned_analysis_enabled: true,
                ..DaemonSettings::default()
            },
        )
        .expect("seed learned on");
        assert!(load(&db).learned_analysis_enabled);
    }

    fn folders(list: &[&str]) -> DaemonSettings {
        DaemonSettings {
            scan_folders: list.iter().map(|s| (*s).to_owned()).collect(),
            ..DaemonSettings::default()
        }
    }

    #[test]
    fn existing_folders_keep_their_registered_spelling() {
        let previous = folders(&["/never/on/disk/Mixed"]);
        let fixed = with_new_folders_in_disk_case(&previous, &previous);
        assert_eq!(fixed.scan_folders, previous.scan_folders);
    }

    #[cfg(unix)]
    #[test]
    fn setting_changes_preserve_unix_backslashes_as_name_characters() {
        use dupesift_ipc::protocol::SettingChange;

        let previous = folders(&[r"/media/a\b"]);
        let next = apply_changes(
            &previous,
            &[SettingChange::RemoveFolders(vec!["/media/a/b".into()])],
        );
        assert_eq!(next.scan_folders, previous.scan_folders);

        let next = apply_changes(
            &next,
            &[SettingChange::AddFolders(vec![r"/media/a\c".into()])],
        );
        assert_eq!(
            next.scan_folders,
            vec![r"/media/a\b".to_owned(), r"/media/a\c".to_owned()]
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_new_folder_takes_the_disk_case_and_keeps_its_separators() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("Videos").join("Sub")).expect("mkdir");
        let base = dir.path().to_string_lossy().replace('\\', "/");
        let typed = format!("{base}/videos/sUB");
        let fixed = with_new_folders_in_disk_case(&folders(&[]), &folders(&[&typed]));
        assert_eq!(fixed.scan_folders, vec![format!("{base}/Videos/Sub")]);
    }

    #[cfg(windows)]
    #[test]
    // The Kelvin sign (U+212A) is intentionally not NFC: NTFS keeps it distinct from `k`.
    #[allow(clippy::unicode_not_nfc)]
    fn kelvin_sign_and_k_are_distinct_registered_folders() {
        let previous = folders(&["D:/synthetic/K"]);
        let next = folders(&["D:/synthetic/K", "D:/synthetic/k"]);
        let fixed = with_new_folders_in_disk_case(&previous, &next);
        assert_eq!(fixed.scan_folders, next.scan_folders);
    }

    #[cfg(windows)]
    #[test]
    fn a_new_spelling_of_a_registered_folder_keeps_the_registered_one() {
        let previous = folders(&["d:/dupesift-no-such-dir-7f3a/videos"]);
        let next = folders(&[
            "d:/dupesift-no-such-dir-7f3a/videos",
            "D:\\DUPESIFT-NO-SUCH-DIR-7F3A\\Videos\\",
        ]);
        let fixed = with_new_folders_in_disk_case(&previous, &next);
        assert_eq!(fixed.scan_folders, previous.scan_folders);
    }

    #[cfg(windows)]
    #[test]
    fn unc_server_and_share_names_are_kept_verbatim() {
        let fixed = with_new_folders_in_disk_case(
            &folders(&[]),
            &folders(&["\\\\dupesift-no-such-host\\Share\\videos"]),
        );
        assert_eq!(
            fixed.scan_folders,
            vec!["\\\\dupesift-no-such-host\\Share\\videos".to_owned()]
        );
    }

    #[cfg(windows)]
    #[test]
    fn re_adding_a_folder_in_other_case_does_not_duplicate_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("Clips")).expect("mkdir");
        let real = dir.path().join("Clips").to_string_lossy().into_owned();
        let other = dir.path().join("CLIPS").to_string_lossy().into_owned();
        let fixed = with_new_folders_in_disk_case(&folders(&[&real]), &folders(&[&real, &other]));
        assert_eq!(fixed.scan_folders, vec![real]);
    }

    #[cfg(windows)]
    #[test]
    fn drive_letter_is_upper_cased_and_missing_names_are_kept() {
        let fixed = with_new_folders_in_disk_case(
            &folders(&[]),
            &folders(&["c:/dupesift-no-such-dir-7f3a/Inner"]),
        );
        assert_eq!(
            fixed.scan_folders,
            vec!["C:/dupesift-no-such-dir-7f3a/Inner".to_owned()]
        );
    }
}
