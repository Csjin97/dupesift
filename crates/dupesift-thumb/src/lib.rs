#![doc(html_no_source)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use dupesift_core::{Error, Result};

#[derive(Debug, Clone, Copy)]
pub struct GrayView<'a> {
    pub width: u32,
    pub height: u32,
    pub pixels: &'a [u8],
}

#[derive(Debug, Clone, Copy)]
pub struct ThumbnailOptions {
    pub max_dim: u32,
    pub jpeg_quality: u8,
}

pub const THUMB_MAX_DIM_ENV: &str = "DUPESIFT_THUMB_MAX_DIM";
pub const THUMB_QUALITY_ENV: &str = "DUPESIFT_THUMB_QUALITY";

impl ThumbnailOptions {
    /// 환경변수 문자열에서 옵션을 만든다. 범위를 벗어나거나 해석할 수 없는 값은 기본값으로 떨어진다.
    ///
    /// `Default`가 이 함수를 통해서만 환경을 읽으므로, 테스트는 `unsafe`한
    /// `std::env::set_var` 없이 이 함수를 직접 검증한다.
    #[must_use]
    pub fn from_env_values(max_dim: Option<&str>, jpeg_quality: Option<&str>) -> Self {
        Self {
            max_dim: max_dim
                .and_then(|v| v.trim().parse::<u32>().ok())
                .filter(|&v| (64..=1920).contains(&v))
                .unwrap_or(160),
            jpeg_quality: jpeg_quality
                .and_then(|v| v.trim().parse::<u8>().ok())
                .filter(|&v| (10..=100).contains(&v))
                .unwrap_or(75),
        }
    }
}

impl Default for ThumbnailOptions {
    fn default() -> Self {
        Self::from_env_values(
            std::env::var(THUMB_MAX_DIM_ENV).ok().as_deref(),
            std::env::var(THUMB_QUALITY_ENV).ok().as_deref(),
        )
    }
}

pub fn encode_thumbnail(view: GrayView<'_>, opts: ThumbnailOptions) -> Result<Vec<u8>> {
    if view.width == 0 || view.height == 0 {
        return Err(Error::Unsupported(
            "thumbnail: refusing to encode a zero-dimension frame".to_owned(),
        ));
    }
    let expected = view.width as usize * view.height as usize;
    if view.pixels.len() != expected {
        return Err(Error::Parse(format!(
            "thumbnail: pixel buffer has {} bytes, expected {}×{}={expected}",
            view.pixels.len(),
            view.width,
            view.height,
        )));
    }

    // Borrow the caller's pixels instead of copying the whole frame: `resize` writes a new buffer,
    // and an unscaled frame is encoded straight from the borrowed slice.
    let source = image::ImageBuffer::<image::Luma<u8>, &[u8]>::from_raw(
        view.width,
        view.height,
        view.pixels,
    )
    .ok_or_else(|| Error::Parse("thumbnail: image buffer rejected by encoder".to_owned()))?;

    let (target_w, target_h) = fit_within(view.width, view.height, opts.max_dim);
    let scaled;
    let raw: &[u8] = if (target_w, target_h) == (view.width, view.height) {
        view.pixels
    } else {
        scaled = image::imageops::resize(
            &source,
            target_w,
            target_h,
            image::imageops::FilterType::Triangle,
        );
        scaled.as_raw()
    };

    let mut out = Vec::new();
    let mut encoder =
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, opts.jpeg_quality);
    encoder
        .encode(raw, target_w, target_h, image::ExtendedColorType::L8)
        .map_err(|err| Error::Decode(format!("thumbnail: jpeg encode failed: {err}")))?;
    Ok(out)
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "scale < 1 so the rounded result is < the original dimension, far inside u32"
)]
fn fit_within(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    let longest = width.max(height);
    if max_dim == 0 || longest <= max_dim {
        return (width, height);
    }
    let scale = f64::from(max_dim) / f64::from(longest);
    let scaled_w = ((f64::from(width) * scale).round() as u32).max(1);
    let scaled_h = ((f64::from(height) * scale).round() as u32).max(1);
    (scaled_w, scaled_h)
}

#[must_use]
pub fn to_data_uri(jpeg: &[u8]) -> String {
    format!("data:image/jpeg;base64,{}", base64_encode(jpeg))
}

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        out.push(BASE64_ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            BASE64_ALPHABET[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64_ALPHABET[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedThumbnail {
    pub bytes: Vec<u8>,
    pub from_cache: bool,
}

#[derive(Debug, Clone)]
pub struct ThumbnailCache {
    root: PathBuf,
}

impl ThumbnailCache {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Remove only recognized legacy cache files, never directories or links.
    pub fn remove_legacy(&self) -> Result<Vec<std::io::Error>> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(Error::Io(err)),
        };
        let mut errors = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    errors.push(error);
                    continue;
                }
            };
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) => {
                    errors.push(error);
                    continue;
                }
            };
            if !kind.is_file() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let stem = name.strip_suffix("_v2.jpg").or_else(|| {
                let (stem, temporary) = name.split_once("_v2.jpg.")?;
                let fields: Vec<_> = temporary.split('.').collect();
                (fields.len() == 3
                    && fields[2] == "tmp"
                    && fields[..2].iter().all(|n| n.parse::<u64>().is_ok()))
                .then_some(stem)
            });
            let Some(stem) = stem else {
                continue;
            };
            let Some((key, index)) = stem.rsplit_once('_') else {
                continue;
            };
            if validate_hex_key(key).is_ok()
                && index.parse::<u32>().is_ok()
                && let Err(error) = std::fs::remove_file(entry.path())
            {
                errors.push(error);
            }
        }
        Ok(errors)
    }

    fn path_for(&self, content_hex: &str, timestamp_ms: u64) -> PathBuf {
        self.root
            .join(format!("{content_hex}_{timestamp_ms}_v3.jpg"))
    }

    pub fn load_if_cached(
        &self,
        content_hex: &str,
        timestamp_ms: u64,
    ) -> Result<Option<CachedThumbnail>> {
        validate_hex_key(content_hex)?;
        let path = self.path_for(content_hex, timestamp_ms);
        Ok(read_if_exists(&path)?.map(|bytes| CachedThumbnail {
            bytes,
            from_cache: true,
        }))
    }

    pub fn load_or_store<F>(
        &self,
        content_hex: &str,
        timestamp_ms: u64,
        encode: F,
    ) -> Result<CachedThumbnail>
    where
        F: FnOnce() -> Result<Vec<u8>>,
    {
        validate_hex_key(content_hex)?;
        let path = self.path_for(content_hex, timestamp_ms);
        if let Some(bytes) = read_if_exists(&path)? {
            return Ok(CachedThumbnail {
                bytes,
                from_cache: true,
            });
        }
        let bytes = encode()?;
        write_atomic(&path, &bytes)?;
        Ok(CachedThumbnail {
            bytes,
            from_cache: false,
        })
    }

    /// 캐시 루트 아래 파일을 모두 지운다(디렉터리 자체는 남긴다). 루트가 아직
    /// 없으면 조용히 성공 처리한다 — 지울 것이 없을 뿐이므로 에러가 아니다.
    pub fn clear_all(&self) -> Result<()> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(Error::Io(err)),
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                std::fs::remove_dir_all(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
        }
        Ok(())
    }
}

fn validate_hex_key(key: &str) -> Result<()> {
    if key.is_empty()
        || !key
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::Parse(format!(
            "thumbnail: cache key {key:?} is not lowercase hex"
        )));
    }
    Ok(())
}

fn read_if_exists(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Error::Io(err)),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let pid = std::process::id();
    loop {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{pid}.{seq}.tmp"));
        let temp = path.with_file_name(name);
        let mut file = match std::fs::File::create_new(&temp) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        let written = file.write_all(bytes);
        drop(file);
        if let Err(e) = written.and_then(|()| std::fs::rename(&temp, path)) {
            let _ = std::fs::remove_file(&temp);
            return Err(e.into());
        }
        return Ok(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 기준 구현: 프레임 전체를 소유 버퍼로 복사한 뒤 축소·인코딩하던 이전 경로.
    fn encode_thumbnail_copying(view: GrayView<'_>, opts: ThumbnailOptions) -> Vec<u8> {
        let source =
            image::GrayImage::from_raw(view.width, view.height, view.pixels.to_vec()).unwrap();
        let (target_w, target_h) = fit_within(view.width, view.height, opts.max_dim);
        let scaled = if (target_w, target_h) == (view.width, view.height) {
            source
        } else {
            image::imageops::resize(
                &source,
                target_w,
                target_h,
                image::imageops::FilterType::Triangle,
            )
        };
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, opts.jpeg_quality)
            .encode(
                scaled.as_raw(),
                target_w,
                target_h,
                image::ExtendedColorType::L8,
            )
            .unwrap();
        out
    }

    /// 빌린 버퍼로 축소·인코딩해도 JPEG 바이트가 복사 경로와 같다(축소하는 경우와 그대로인 경우).
    #[test]
    fn borrowed_encode_matches_the_copying_encode_byte_for_byte() {
        for (width, height, max_dim) in [(321u32, 181u32, 160u32), (90, 200, 64), (120, 80, 160)] {
            let pixels: Vec<u8> = (0..width * height)
                .map(|i| u8::try_from((i * 37 + i / width * 11) % 251).unwrap())
                .collect();
            let view = GrayView {
                width,
                height,
                pixels: &pixels,
            };
            let opts = ThumbnailOptions {
                max_dim,
                jpeg_quality: 75,
            };
            assert_eq!(
                encode_thumbnail(view, opts).unwrap(),
                encode_thumbnail_copying(view, opts),
                "{width}x{height} max {max_dim}"
            );
        }
    }

    #[test]
    fn fit_within_leaves_small_frames_untouched() {
        assert_eq!(fit_within(320, 180, 320), (320, 180));
        assert_eq!(fit_within(100, 50, 320), (100, 50));
        assert_eq!(fit_within(4000, 2000, 0), (4000, 2000));
    }

    #[test]
    fn fit_within_scales_the_longest_side_preserving_aspect() {
        assert_eq!(fit_within(3840, 2160, 320), (320, 180));
        assert_eq!(fit_within(1920, 1080, 320), (320, 180));
        assert_eq!(fit_within(1080, 1920, 320), (180, 320));
        assert_eq!(fit_within(10_000, 1, 320), (320, 1));
    }

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn data_uri_has_the_jpeg_prefix() {
        let uri = to_data_uri(&[0xFF, 0xD8, 0xFF]);
        assert!(uri.starts_with("data:image/jpeg;base64,"), "{uri}");
        assert!(uri.ends_with("/9j/"), "{uri}");
    }

    #[test]
    fn hex_key_validation_blocks_traversal() {
        assert!(validate_hex_key("deadbeef").is_ok());
        assert!(validate_hex_key("").is_err());
        assert!(validate_hex_key("../etc").is_err());
        assert!(validate_hex_key("DEADBEEF").is_err());
        assert!(validate_hex_key("dead_beef").is_err());
    }

    #[test]
    fn clear_all_removes_cached_files_but_keeps_the_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = ThumbnailCache::new(dir.path());
        cache
            .load_or_store("deadbeef", 0, || Ok(vec![0xFFu8, 0xD8, 0xFF]))
            .expect("seed cache entry");
        assert!(dir.path().join("deadbeef_0_v3.jpg").exists());

        cache.clear_all().expect("clear_all");

        assert!(!dir.path().join("deadbeef_0_v3.jpg").exists());
        assert!(dir.path().exists(), "cache root itself must survive");
    }

    #[test]
    fn clear_all_on_a_never_created_root_is_a_noop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing_root = dir.path().join("never-created");
        let cache = ThumbnailCache::new(&missing_root);

        cache
            .clear_all()
            .expect("clear_all on missing root must not error");
    }

    #[test]
    fn write_atomic_concurrent_writes_no_torn_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("thumb.jpg");

        let payload_a = vec![0xAAu8; 128];
        let payload_b = vec![0xBBu8; 128];

        let target_a = target.clone();
        let pa = payload_a.clone();
        let handle_a = std::thread::spawn(move || write_atomic(&target_a, &pa));

        let target_b = target.clone();
        let pb = payload_b.clone();
        let handle_b = std::thread::spawn(move || write_atomic(&target_b, &pb));

        handle_a
            .join()
            .expect("thread A panicked")
            .expect("write A failed");
        handle_b
            .join()
            .expect("thread B panicked")
            .expect("write B failed");

        let on_disk = std::fs::read(&target).expect("target missing after concurrent writes");
        assert!(
            on_disk == payload_a || on_disk == payload_b,
            "final file is neither payload_a nor payload_b — torn write detected"
        );

        let orphans: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            orphans.is_empty(),
            "orphan .tmp files left behind: {orphans:?}"
        );
    }

    #[test]
    fn write_atomic_preserves_existing_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("thumb.jpg");
        let pid = std::process::id();
        // Simulate a previous process with the same PID leaving files behind.
        let stale: Vec<_> = (0..32)
            .map(|i| dir.path().join(format!("thumb.jpg.{pid}.{i}.tmp")))
            .collect();
        for path in &stale {
            std::fs::write(path, b"previous").unwrap();
        }
        write_atomic(&target, b"new").unwrap();
        assert_eq!(std::fs::read(target).unwrap(), b"new");
        for path in stale {
            assert_eq!(std::fs::read(path).unwrap(), b"previous");
        }
    }

    #[test]
    fn write_atomic_cleans_up_temp_on_rename_failure() {
        let dir = tempfile::tempdir().expect("tempdir");

        let subdir = dir.path().join("sub");
        std::fs::create_dir_all(&subdir).expect("create subdir");
        let target = subdir.join("thumb.jpg");

        write_atomic(&target, b"ok").expect("first write must succeed");

        std::fs::remove_file(&target).expect("remove first file");
        std::fs::create_dir_all(&target).expect("create dir at target path");

        let result = write_atomic(&target, b"should fail");
        assert!(result.is_err(), "expected rename to fail");

        let orphans: Vec<_> = std::fs::read_dir(&subdir)
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            orphans.is_empty(),
            "orphan .tmp files left after rename failure: {orphans:?}"
        );
    }

    #[test]
    fn thumbnail_options_reads_env_values_or_defaults() {
        let default_opts = ThumbnailOptions::from_env_values(None, None);
        assert_eq!(default_opts.max_dim, 160);
        assert_eq!(default_opts.jpeg_quality, 75);

        let custom_opts = ThumbnailOptions::from_env_values(Some(" 240 "), Some("60"));
        assert_eq!(custom_opts.max_dim, 240);
        assert_eq!(custom_opts.jpeg_quality, 60);

        // 범위 밖과 해석 불가 값은 기본값으로 떨어진다.
        let clamped = ThumbnailOptions::from_env_values(Some("32"), Some("500"));
        assert_eq!(clamped.max_dim, 160);
        assert_eq!(clamped.jpeg_quality, 75);

        let garbage = ThumbnailOptions::from_env_values(Some("abc"), Some(""));
        assert_eq!(garbage.max_dim, 160);
        assert_eq!(garbage.jpeg_quality, 75);
    }
}
