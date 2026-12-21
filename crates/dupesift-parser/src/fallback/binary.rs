use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use dupesift_core::{Error, Result};

#[cfg(windows)]
pub(crate) const EXE_SUFFIX: &str = ".exe";
#[cfg(not(windows))]
pub(crate) const EXE_SUFFIX: &str = "";

const ENV_DIR: &str = "DUPESIFT_FFMPEG_DIR";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegBinaries {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
}

impl FfmpegBinaries {
    #[must_use]
    pub fn new(ffmpeg: PathBuf, ffprobe: PathBuf) -> Self {
        Self { ffmpeg, ffprobe }
    }

    #[must_use]
    pub fn from_dir(dir: &Path) -> Self {
        Self {
            ffmpeg: dir.join(format!("ffmpeg{EXE_SUFFIX}")),
            ffprobe: dir.join(format!("ffprobe{EXE_SUFFIX}")),
        }
    }

    pub fn resolve() -> Result<Self> {
        let dir = non_empty(std::env::var_os(ENV_DIR));
        let path = std::env::var_os("PATH");
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        // 폴더를 직접 지정했으면 그 설정만 따른다(추가 탐색으로 덮지 않는다).
        let explicit = dir.is_some();
        let primary = resolve_from(
            dir.as_deref(),
            exe_dir.as_deref().map(Path::as_os_str),
            path.as_deref(),
        );
        if primary.is_ok() || explicit {
            return primary;
        }

        // Additional resilient fallbacks for container/portable/adjacent deployments
        let mut candidates = Vec::new();
        if let Some(ref ed) = exe_dir {
            candidates.push(ed.join("ffmpeg"));
            candidates.push(ed.join("bin"));
        }
        #[cfg(unix)]
        {
            candidates.push(PathBuf::from("/usr/local/bin"));
            candidates.push(PathBuf::from("/usr/bin"));
            candidates.push(PathBuf::from("/opt/ffmpeg/bin"));
        }

        with_extra_fallbacks(primary, explicit, &candidates)
    }

    #[must_use]
    pub fn ffmpeg(&self) -> &Path {
        &self.ffmpeg
    }

    #[must_use]
    pub fn ffprobe(&self) -> &Path {
        &self.ffprobe
    }
}

/// 기본 탐색이 실패했을 때 추가 위치에서 ffmpeg·ffprobe 쌍을 찾는다.
/// 사용자가 실행 파일을 직접 지정했으면(`explicit`) 그 오류를 그대로 돌려준다.
/// 추가 위치의 무관한 바이너리로 대신하면 설정 실수가 가려지기 때문이다.
fn with_extra_fallbacks(
    primary: Result<FfmpegBinaries>,
    explicit: bool,
    candidates: &[PathBuf],
) -> Result<FfmpegBinaries> {
    if primary.is_ok() || explicit {
        return primary;
    }
    for candidate_dir in candidates {
        if candidate_dir.is_dir() {
            let bins = FfmpegBinaries::from_dir(candidate_dir);
            if bins.ffmpeg().is_file() && bins.ffprobe().is_file() {
                return Ok(bins);
            }
        }
    }
    primary
}

/// 빈 값(서비스·컨테이너 설정에서 흔한 `VAR=`)은 지정하지 않은 것으로 본다.
fn non_empty(value: Option<OsString>) -> Option<OsString> {
    value.filter(|v| !v.is_empty())
}

fn resolve_from(
    dir: Option<&OsStr>,
    exe_dir: Option<&OsStr>,
    path: Option<&OsStr>,
) -> Result<FfmpegBinaries> {
    // 실행 파일 옆은 두 파일이 모두 있을 때만 쓴다. 한쪽만 있으면 PATH의 다른 빌드와 섞인다.
    let exe_dir = exe_dir.filter(|d| {
        ["ffmpeg", "ffprobe"]
            .iter()
            .all(|stem| Path::new(d).join(format!("{stem}{EXE_SUFFIX}")).is_file())
    });
    Ok(FfmpegBinaries {
        ffmpeg: pick("ffmpeg", dir, exe_dir, path)?,
        ffprobe: pick("ffprobe", dir, exe_dir, path)?,
    })
}

fn pick(
    stem: &str,
    dir: Option<&OsStr>,
    exe_dir: Option<&OsStr>,
    path: Option<&OsStr>,
) -> Result<PathBuf> {
    if let Some(dir) = dir {
        // 지정한 폴더에 없으면 PATH에서 다른 빌드를 섞어 쓰지 않는다. 배포 번들이 불완전하다는 신호다.
        let candidate = Path::new(dir).join(format!("{stem}{EXE_SUFFIX}"));
        if candidate.is_file() {
            return Ok(candidate);
        }
        return Err(Error::Unsupported(format!(
            "{stem}: not found in the configured folder ({ENV_DIR}); ffmpeg and ffprobe must come from the same build"
        )));
    }
    if let Some(exe_dir) = exe_dir {
        let candidate = Path::new(exe_dir).join(format!("{stem}{EXE_SUFFIX}"));
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    if let Some(found) = find_on_path(stem, path) {
        return Ok(found);
    }
    Err(Error::Unsupported(format!(
        "{stem}: not found via {ENV_DIR}, exe dir, or PATH"
    )))
}

fn find_on_path(stem: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    let path = path?;
    let file = format!("{stem}{EXE_SUFFIX}");
    std::env::split_paths(path)
        .map(|dir| dir.join(&file))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, b"#!stub").expect("write stub binary");
        p
    }

    #[test]
    fn from_dir_appends_platform_suffix() {
        let bins = FfmpegBinaries::from_dir(Path::new("/opt/av"));
        assert_eq!(
            bins.ffmpeg(),
            Path::new(&format!("/opt/av/ffmpeg{EXE_SUFFIX}"))
        );
        assert_eq!(
            bins.ffprobe(),
            Path::new(&format!("/opt/av/ffprobe{EXE_SUFFIX}"))
        );
    }

    #[test]
    fn explicit_override_error_is_not_masked_by_extra_fallbacks() {
        let fallback = tempfile::tempdir().expect("fallback dir");
        touch(fallback.path(), &format!("ffmpeg{EXE_SUFFIX}"));
        touch(fallback.path(), &format!("ffprobe{EXE_SUFFIX}"));
        let candidates = vec![fallback.path().to_path_buf()];
        let missing = || resolve_from(Some(OsStr::new("/no/such/ffmpeg-dir")), None, None);

        let err = with_extra_fallbacks(missing(), true, &candidates)
            .expect_err("명시한 경로 오류는 추가 탐색으로 덮지 않는다");
        assert!(matches!(err, Error::Unsupported(_)), "got {err:?}");

        let found = with_extra_fallbacks(missing(), false, &candidates)
            .expect("명시하지 않았으면 추가 위치를 쓴다");
        assert_eq!(found, FfmpegBinaries::from_dir(fallback.path()));
    }

    #[test]
    fn incomplete_ffmpeg_dir_is_an_error_not_mixed_with_path() {
        let bundled = tempfile::tempdir().expect("bundled dir");
        let on_path = tempfile::tempdir().expect("path dir");
        touch(bundled.path(), &format!("ffmpeg{EXE_SUFFIX}"));
        touch(on_path.path(), &format!("ffmpeg{EXE_SUFFIX}"));
        touch(on_path.path(), &format!("ffprobe{EXE_SUFFIX}"));
        let err = resolve_from(
            Some(bundled.path().as_os_str()),
            None,
            Some(on_path.path().as_os_str()),
        )
        .expect_err("지정 폴더에 ffprobe가 없으면 PATH의 ffprobe와 섞지 않는다");
        assert!(matches!(err, Error::Unsupported(_)), "got {err:?}");
    }

    #[test]
    fn bundled_dir_is_used_before_path() {
        let bundled = tempfile::tempdir().expect("bundled dir");
        let on_path = tempfile::tempdir().expect("path dir");
        touch(bundled.path(), &format!("ffmpeg{EXE_SUFFIX}"));
        touch(bundled.path(), &format!("ffprobe{EXE_SUFFIX}"));
        touch(on_path.path(), &format!("ffmpeg{EXE_SUFFIX}"));
        touch(on_path.path(), &format!("ffprobe{EXE_SUFFIX}"));

        let bins = resolve_from(
            Some(bundled.path().as_os_str()),
            None,
            Some(on_path.path().as_os_str()),
        )
        .expect("resolve");
        assert!(bins.ffmpeg().starts_with(bundled.path()));
        assert!(bins.ffprobe().starts_with(bundled.path()));
    }

    #[test]
    fn exe_dir_is_used_before_path() {
        let exe_dir = tempfile::tempdir().expect("exe dir");
        let on_path = tempfile::tempdir().expect("path dir");
        touch(exe_dir.path(), &format!("ffmpeg{EXE_SUFFIX}"));
        touch(exe_dir.path(), &format!("ffprobe{EXE_SUFFIX}"));
        touch(on_path.path(), &format!("ffmpeg{EXE_SUFFIX}"));
        touch(on_path.path(), &format!("ffprobe{EXE_SUFFIX}"));
        let bins = resolve_from(
            None,
            Some(exe_dir.path().as_os_str()),
            Some(on_path.path().as_os_str()),
        )
        .expect("resolve");
        assert!(bins.ffmpeg().starts_with(exe_dir.path()));
        assert!(bins.ffprobe().starts_with(exe_dir.path()));
    }

    #[test]
    fn bundled_dir_wins_over_exe_dir() {
        let bundled = tempfile::tempdir().expect("bundled dir");
        let exe_dir = tempfile::tempdir().expect("exe dir");
        touch(bundled.path(), &format!("ffmpeg{EXE_SUFFIX}"));
        touch(bundled.path(), &format!("ffprobe{EXE_SUFFIX}"));
        touch(exe_dir.path(), &format!("ffmpeg{EXE_SUFFIX}"));
        touch(exe_dir.path(), &format!("ffprobe{EXE_SUFFIX}"));
        let bins = resolve_from(
            Some(bundled.path().as_os_str()),
            Some(exe_dir.path().as_os_str()),
            None,
        )
        .expect("resolve");
        assert!(bins.ffmpeg().starts_with(bundled.path()));
    }

    #[test]
    fn exe_dir_with_only_one_binary_is_not_mixed_with_path() {
        let exe_dir = tempfile::tempdir().expect("exe dir");
        let on_path = tempfile::tempdir().expect("path dir");
        touch(exe_dir.path(), &format!("ffmpeg{EXE_SUFFIX}"));
        touch(on_path.path(), &format!("ffmpeg{EXE_SUFFIX}"));
        touch(on_path.path(), &format!("ffprobe{EXE_SUFFIX}"));
        let bins = resolve_from(
            None,
            Some(exe_dir.path().as_os_str()),
            Some(on_path.path().as_os_str()),
        )
        .expect("resolve");
        assert!(bins.ffmpeg().starts_with(on_path.path()));
        assert!(bins.ffprobe().starts_with(on_path.path()));
    }

    #[test]
    fn empty_env_values_count_as_unset() {
        assert_eq!(non_empty(Some(OsString::new())), None);
        assert_eq!(
            non_empty(Some(OsString::from("/opt/ffmpeg"))),
            Some(OsString::from("/opt/ffmpeg"))
        );
        assert_eq!(non_empty(None), None);
    }

    #[test]
    fn falls_back_to_path_search() {
        let on_path = tempfile::tempdir().expect("path dir");
        touch(on_path.path(), &format!("ffmpeg{EXE_SUFFIX}"));
        touch(on_path.path(), &format!("ffprobe{EXE_SUFFIX}"));
        let bins = resolve_from(None, None, Some(on_path.path().as_os_str())).expect("resolve");
        assert!(bins.ffmpeg().starts_with(on_path.path()));
    }

    #[test]
    fn unresolvable_is_unsupported_not_panic() {
        let empty = tempfile::tempdir().expect("empty dir");
        let err = resolve_from(None, None, Some(empty.path().as_os_str()))
            .expect_err("nothing on PATH must error");
        assert!(matches!(err, Error::Unsupported(_)), "got {err:?}");
    }

    #[test]
    fn find_on_path_returns_none_when_path_unset() {
        assert_eq!(find_on_path("ffmpeg", None), None);
    }
}
