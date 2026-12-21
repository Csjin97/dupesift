use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct NormalizedPath {
    storage: String,
    native: Option<Box<PathBuf>>,
}

#[cfg(unix)]
const RAW_PATH_PREFIX: &str = "dupesift:path-bytes-v1:";
#[cfg(unix)]
const UTF8_PATH_PREFIX: &str = "dupesift:path-utf8-v1:";

impl NormalizedPath {
    pub fn new<P: AsRef<Path>>(path: P) -> Self {
        #[cfg(windows)]
        {
            let raw = path.as_ref().to_string_lossy();
            let storage = if raw.contains('\\') {
                raw.replace('\\', "/")
            } else {
                raw.into_owned()
            };
            Self {
                storage,
                native: None,
            }
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::ffi::OsStrExt;

            let raw = path.as_ref().as_os_str().as_bytes();
            let storage = encode_unix_path(raw);
            let native = (storage.as_bytes() != raw).then(|| Box::new(path.as_ref().to_path_buf()));
            Self { storage, native }
        }
    }

    /// Rehydrate a persisted path without treating its tagged representation as a native path.
    #[must_use]
    pub fn from_storage(storage: String) -> Self {
        #[cfg(windows)]
        {
            let storage = if storage.contains('\\') {
                storage.replace('\\', "/")
            } else {
                storage
            };
            Self {
                storage,
                native: None,
            }
        }
        #[cfg(not(windows))]
        {
            use std::ffi::OsString;
            use std::os::unix::ffi::OsStringExt;

            let native = decode_unix_path(&storage)
                .map(|bytes| Box::new(PathBuf::from(OsString::from_vec(bytes))));
            Self { storage, native }
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.storage
    }

    /// 같은 파일인지 비교하는 키. [`path_compare_key`]를 본다.
    #[must_use]
    pub fn compare_key(&self) -> String {
        path_compare_key(&self.storage)
    }

    #[cfg(test)]
    #[must_use]
    pub fn as_display_path(&self) -> &Path {
        self.native_path()
    }

    #[must_use]
    pub fn to_native_path(&self) -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(self.storage.replace('/', "\\"))
        }
        #[cfg(not(windows))]
        {
            self.native_path().to_path_buf()
        }
    }

    #[must_use]
    pub fn to_path_buf(&self) -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(&self.storage)
        }
        #[cfg(not(windows))]
        {
            self.native_path().to_path_buf()
        }
    }

    fn native_path(&self) -> &Path {
        self.native
            .as_deref()
            .map_or_else(|| Path::new(&self.storage), PathBuf::as_path)
    }
}

#[cfg(unix)]
fn encode_unix_path(bytes: &[u8]) -> String {
    let mut storage = String::with_capacity(bytes.len());
    for (index, component) in bytes.split(|byte| *byte == b'/').enumerate() {
        if index > 0 {
            storage.push('/');
        }
        match std::str::from_utf8(component) {
            Ok(text) if text.starts_with(RAW_PATH_PREFIX) || text.starts_with(UTF8_PATH_PREFIX) => {
                storage.push_str(UTF8_PATH_PREFIX);
                storage.push_str(&encode_hex(component));
            }
            Ok(text) => storage.push_str(text),
            Err(_) => {
                storage.push_str(RAW_PATH_PREFIX);
                storage.push_str(&encode_hex(component));
            }
        }
    }
    storage
}

#[cfg(unix)]
fn decode_unix_path(storage: &str) -> Option<Vec<u8>> {
    if !storage.contains(RAW_PATH_PREFIX) && !storage.contains(UTF8_PATH_PREFIX) {
        return None;
    }
    let bytes = storage.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut tagged = false;
    for (index, component) in bytes.split(|byte| *byte == b'/').enumerate() {
        if index > 0 {
            decoded.push(b'/');
        }
        let text = std::str::from_utf8(component).expect("storage split remains UTF-8");
        let component_bytes = text
            .strip_prefix(RAW_PATH_PREFIX)
            .and_then(decode_hex)
            .or_else(|| text.strip_prefix(UTF8_PATH_PREFIX).and_then(decode_hex));
        if let Some(component_bytes) = component_bytes {
            tagged = true;
            decoded.extend(component_bytes);
        } else {
            decoded.extend(component);
        }
    }
    tagged.then_some(decoded)
}

#[cfg(unix)]
fn encode_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(char::from(DIGITS[usize::from(byte >> 4)]));
        encoded.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    encoded
}

#[cfg(unix)]
fn decode_hex(encoded: &str) -> Option<Vec<u8>> {
    fn nibble(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            _ => None,
        }
    }

    if !encoded.len().is_multiple_of(2) {
        return None;
    }
    encoded
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| Some((nibble(pair[0])? << 4) | nibble(pair[1])?))
        .collect()
}

impl PartialEq for NormalizedPath {
    fn eq(&self, other: &Self) -> bool {
        self.storage == other.storage
    }
}

impl Eq for NormalizedPath {}

impl std::hash::Hash for NormalizedPath {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.storage.hash(state);
    }
}

impl PartialOrd for NormalizedPath {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for NormalizedPath {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.storage.cmp(&other.storage)
    }
}

impl Serialize for NormalizedPath {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.storage.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for NormalizedPath {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        String::deserialize(deserializer).map(Self::from_storage)
    }
}

/// 경로 비교 키. Windows(NTFS)는 이름을 글자마다 대문자 표로 바꿔 비교하므로 같은 방식으로 맞추고,
/// 다른 OS는 그대로 둔다. 대문자가 한 글자로 정해지지 않는 글자(ß 등)는 NTFS처럼 그대로 두고, 이미
/// 대문자인 기호(켈빈 기호 등)는 `k` 같은 다른 글자와 합치지 않는다. DB의 `files.path_key`·
/// `task_queue.path`와 진행 집계 식별자가 이 값을 쓴다.
#[must_use]
pub fn path_compare_key(path: &str) -> String {
    if cfg!(windows) {
        path.chars()
            .map(|c| {
                let mut upper = c.to_uppercase();
                match (upper.next(), upper.next()) {
                    (Some(u), None) => u,
                    _ => c,
                }
            })
            .collect()
    } else {
        path.to_owned()
    }
}

#[cfg(test)]
mod compare_key_tests {
    use super::path_compare_key;

    #[test]
    fn windows_key_folds_case_like_ntfs_without_merging_distinct_symbols() {
        let same = |a: &str, b: &str| path_compare_key(a) == path_compare_key(b);
        assert_eq!(
            same("C:/Videos/Clip.MP4", "c:/videos/clip.mp4"),
            cfg!(windows)
        );
        assert_eq!(same("/ä.mp4", "/Ä.mp4"), cfg!(windows));
        // NTFS에서 서로 다른 이름이다.
        assert!(!same("/\u{212A}.mp4", "/k.mp4"), "kelvin sign is not k");
        assert!(!same("/ß.mp4", "/SS.mp4"), "sharp s does not expand");
    }
}

impl AsRef<Path> for NormalizedPath {
    fn as_ref(&self) -> &Path {
        self.native_path()
    }
}

impl std::fmt::Display for NormalizedPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.storage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn backslashes_become_forward_slashes() {
        let p = NormalizedPath::new(r"C:\Users\Example\Desktop\video.mp4");
        assert_eq!(p.as_str(), "C:/Users/Example/Desktop/video.mp4");
    }

    #[cfg(unix)]
    #[test]
    fn unix_backslashes_remain_name_characters() {
        let p = NormalizedPath::new(r"/mnt/nas/a\b.mp4");
        assert_eq!(p.as_str(), r"/mnt/nas/a\b.mp4");
        assert_eq!(p.to_native_path(), PathBuf::from(r"/mnt/nas/a\b.mp4"));
        assert!(p.native.is_none());
    }

    #[test]
    fn unix_paths_pass_through_unchanged() {
        let p = NormalizedPath::new("/mnt/nas/clips/foo.mkv");
        assert_eq!(p.as_str(), "/mnt/nas/clips/foo.mkv");
    }

    #[cfg(windows)]
    #[test]
    fn round_trip_via_postcard() {
        let p = NormalizedPath::new(r"D:\library\subdir\file.mp4");
        let bytes = postcard::to_allocvec(&p).expect("encode");
        let decoded: NormalizedPath = postcard::from_bytes(&bytes).expect("decode");
        assert_eq!(p, decoded);
        assert_eq!(decoded.as_str(), "D:/library/subdir/file.mp4");
    }

    #[test]
    fn as_display_path_returns_forward_slash_view() {
        let p = NormalizedPath::new("/a/b/c.mp4");
        assert_eq!(p.as_display_path(), Path::new("/a/b/c.mp4"));
    }

    #[cfg(windows)]
    #[test]
    fn to_native_path_restores_backslashes_on_windows() {
        for (stored, native) in [
            ("C:/Users/x", r"C:\Users\x"),
            ("D:/lib/a.mp4", r"D:\lib\a.mp4"),
            ("//server/share/f", r"\\server\share\f"),
        ] {
            let p = NormalizedPath::new(stored);
            assert_eq!(p.as_str(), stored, "storage representation is unchanged");
            assert_eq!(
                p.to_native_path(),
                PathBuf::from(native),
                "native I/O path restores the OS separator: {stored}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn to_native_path_best_effort_round_trips_a_verbatim_prefix() {
        let p = NormalizedPath::new("//?/C:/x");
        assert_eq!(p.as_str(), "//?/C:/x");
        assert_eq!(p.to_native_path(), PathBuf::from(r"\\?\C:\x"));
    }

    #[cfg(not(windows))]
    #[test]
    fn to_native_path_is_identity_off_windows() {
        for stored in ["/a/b/c.mp4", "//server/share/f", "relative/x.mp4"] {
            let p = NormalizedPath::new(stored);
            assert_eq!(p.to_native_path(), PathBuf::from(stored));
            assert_eq!(p.as_str(), stored);
        }
    }

    #[test]
    fn empty_path_is_valid() {
        let p = NormalizedPath::new("");
        assert_eq!(p.as_str(), "");
    }

    #[test]
    fn display_matches_as_str() {
        let p = NormalizedPath::new("/a/b/c.mp4");
        assert_eq!(format!("{p}"), p.as_str());
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_unix_path_round_trips_through_storage_and_postcard() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let native = PathBuf::from(OsString::from_vec(b"/mnt/nas/\xff.mp4".to_vec()));
        let normalized = NormalizedPath::new(&native);
        assert_ne!(normalized.as_str(), "/mnt/nas/\u{fffd}.mp4");
        assert!(normalized.native.is_some());
        assert_eq!(normalized.as_ref(), native);
        assert_eq!(normalized.as_display_path(), native);
        assert_eq!(normalized.to_native_path(), native);

        let bytes = postcard::to_allocvec(&normalized).expect("encode");
        let decoded: NormalizedPath = postcard::from_bytes(&bytes).expect("decode");
        assert_eq!(decoded, normalized);
        assert_eq!(decoded.to_native_path(), native);
    }

    #[cfg(unix)]
    #[test]
    fn literal_storage_prefix_in_unix_name_does_not_collide() {
        let native = PathBuf::from("/mnt/dupesift:path-bytes-v1:ff");
        let normalized = NormalizedPath::new(&native);
        assert!(normalized.as_str().contains("dupesift:path-utf8-v1:"));
        assert!(normalized.native.is_some());
        assert_ne!(
            normalized.as_str(),
            "dupesift:path-bytes-v1:6666",
            "native marker text and encoded bytes need separate namespaces"
        );
        assert_eq!(normalized.to_native_path(), native);
    }

    #[test]
    fn value_size_is_only_string_plus_one_pointer() {
        assert!(
            std::mem::size_of::<NormalizedPath>()
                <= std::mem::size_of::<String>() + std::mem::size_of::<*const ()>()
        );
    }

    #[test]
    fn to_path_buf_creates_owned_copy() {
        let p = NormalizedPath::new("/a/b/c.mp4");
        let pb = p.to_path_buf();
        assert_eq!(pb, std::path::PathBuf::from("/a/b/c.mp4"));
    }
}
