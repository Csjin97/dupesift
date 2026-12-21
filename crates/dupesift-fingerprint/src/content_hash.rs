use std::cell::RefCell;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use dupesift_core::Result;
use dupesift_core::types::{Blake3Hash, HASH_LEN};

pub const CHUNK_SIZE: usize = 64 * 1024;
pub const FILE_CHUNK_SIZE: usize = 1024 * 1024;

thread_local! {
    static HASH_BUFFER: RefCell<Box<[u8]>> = RefCell::new(vec![0; CHUNK_SIZE].into_boxed_slice());
    static FILE_HASH_BUFFER: RefCell<Box<[u8]>> = RefCell::new(vec![0; FILE_CHUNK_SIZE].into_boxed_slice());
}

pub fn hash_file(path: &Path) -> Result<Blake3Hash> {
    hash_file_cancellable(path, || false)
}

pub fn hash_file_cancellable(path: &Path, should_cancel: impl Fn() -> bool) -> Result<Blake3Hash> {
    hash_file_cancellable_observed(path, should_cancel, |_| {})
}

#[inline]
fn open_sequential_file(path: &Path) -> std::io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)
            .open(path)
    }
    #[cfg(not(windows))]
    {
        File::open(path)
    }
}

pub fn hash_file_cancellable_observed(
    path: &Path,
    should_cancel: impl Fn() -> bool,
    on_chunk: impl FnMut(usize),
) -> Result<Blake3Hash> {
    let file = open_sequential_file(path)?;
    with_file_hash_buffer(|buf| hash_reader_with_buffer(file, should_cancel, on_chunk, buf))
}

/// Runs `f` with this thread's reusable `FILE_CHUNK_SIZE` read buffer (a fresh one if re-entered).
fn with_file_hash_buffer<T>(f: impl FnOnce(&mut [u8]) -> T) -> T {
    FILE_HASH_BUFFER.with(|buffer| {
        if let Ok(mut shared) = buffer.try_borrow_mut() {
            f(&mut shared)
        } else {
            f(&mut vec![0; FILE_CHUNK_SIZE])
        }
    })
}

pub fn hash_reader<R: Read>(reader: R) -> Result<Blake3Hash> {
    hash_reader_cancellable(reader, || false)
}

pub fn hash_reader_cancellable<R: Read>(
    mut reader: R,
    should_cancel: impl Fn() -> bool,
) -> Result<Blake3Hash> {
    hash_reader_cancellable_observed(&mut reader, should_cancel, |_| {})
}

pub fn hash_reader_cancellable_observed<R: Read>(
    reader: R,
    should_cancel: impl Fn() -> bool,
    on_chunk: impl FnMut(usize),
) -> Result<Blake3Hash> {
    HASH_BUFFER.with(|buffer| {
        if let Ok(mut shared) = buffer.try_borrow_mut() {
            hash_reader_with_buffer(reader, should_cancel, on_chunk, &mut shared)
        } else {
            // 같은 스레드의 재진입은 드물지만 RefCell panic 대신 독립 버퍼로 처리한다.
            let mut fallback = vec![0; CHUNK_SIZE];
            hash_reader_with_buffer(reader, should_cancel, on_chunk, &mut fallback)
        }
    })
}

/// 빠른 해시 사양 버전. 상수를 바꾸면 올리고, 버전이 다른 DB 행은 빠른 해시가 없는 것으로 본다.
pub const QUICK_HASH_VERSION: u8 = 2;
/// 이 크기 이하 파일은 표본 대신 전체를 읽는다.
pub const QUICK_HASH_WHOLE_FILE_MAX: u64 = QUICK_HASH_SAMPLES * QUICK_HASH_BLOCK;
const QUICK_HASH_BLOCK: u64 = 64 * 1024;
const QUICK_HASH_SAMPLES: u64 = 3;
const QUICK_HASH_DOMAIN: &[u8] = b"dupesift-quick-hash";

/// 같은 크기 파일끼리 전체 해시가 필요한지 가리는 표본 해시.
/// 앞·가운데·끝에서 64KiB씩 읽고 크기와 함께 BLAKE3로 묶는다.
/// 표본 밖 바이트는 보지 않으므로 같다고 EXACT가 아니다.
///
/// # Errors
/// 파일을 열거나 읽지 못하면 I/O 오류, 취소되면 `Error::Cancelled`.
pub fn quick_hash_file(
    path: &Path,
    size: u64,
    should_cancel: impl Fn() -> bool,
    mut on_chunk: impl FnMut(usize),
) -> Result<Blake3Hash> {
    use std::io::{Seek, SeekFrom};
    let chunk = QUICK_HASH_BLOCK;
    let regions: Vec<(u64, u64)> = if size <= QUICK_HASH_WHOLE_FILE_MAX {
        vec![(0, size)]
    } else {
        (0..QUICK_HASH_SAMPLES)
            .map(|i| ((size - chunk) * i / (QUICK_HASH_SAMPLES - 1), chunk))
            .collect()
    };
    let mut hasher = blake3::Hasher::new();
    hasher.update(QUICK_HASH_DOMAIN);
    hasher.update(&[QUICK_HASH_VERSION]);
    hasher.update(&size.to_le_bytes());
    let mut file = File::open(path)?;
    with_file_hash_buffer(|buf| -> Result<Blake3Hash> {
        for (offset, len) in regions {
            if should_cancel() {
                return Err(dupesift_core::Error::Cancelled);
            }
            file.seek(SeekFrom::Start(offset))?;
            let mut left = len;
            while left > 0 {
                let want = usize::try_from(left).map_or(buf.len(), |l| l.min(buf.len()));
                file.read_exact(&mut buf[..want])?;
                hasher.update(&buf[..want]);
                on_chunk(want);
                left -= want as u64;
            }
        }
        Ok(Blake3Hash::from_bytes(*hasher.finalize().as_bytes()))
    })
}

/// 작은 파일의 quick/full 해시를 한 번 읽기로 계산한다. 큰 파일은 quick 표본만 읽는다.
pub fn quick_and_full_hash_file(
    path: &Path,
    size: u64,
    should_cancel: impl Fn() -> bool,
    mut on_chunk: impl FnMut(usize),
) -> Result<(Option<Blake3Hash>, Blake3Hash)> {
    if size > QUICK_HASH_WHOLE_FILE_MAX {
        return quick_hash_file(path, size, should_cancel, on_chunk).map(|quick| (None, quick));
    }
    let mut quick = blake3::Hasher::new();
    quick.update(QUICK_HASH_DOMAIN);
    quick.update(&[QUICK_HASH_VERSION]);
    quick.update(&size.to_le_bytes());
    let mut full = blake3::Hasher::new();
    let mut file = open_sequential_file(path)?;
    let read = with_file_hash_buffer(|buf| -> Result<u64> {
        let mut read = 0_u64;
        loop {
            if should_cancel() {
                return Err(dupesift_core::Error::Cancelled);
            }
            let n = file.read(buf)?;
            if n == 0 {
                break;
            }
            let prefix = usize::try_from(size.saturating_sub(read))
                .unwrap_or(usize::MAX)
                .min(n);
            quick.update(&buf[..prefix]);
            full.update(&buf[..n]);
            read = read.saturating_add(n as u64);
            on_chunk(n);
        }
        Ok(read)
    })?;
    if read < size {
        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
    }
    Ok((
        Some(Blake3Hash::from_bytes(*full.finalize().as_bytes())),
        Blake3Hash::from_bytes(*quick.finalize().as_bytes()),
    ))
}

fn hash_reader_with_buffer<R: Read>(
    mut reader: R,
    should_cancel: impl Fn() -> bool,
    mut on_chunk: impl FnMut(usize),
    buf: &mut [u8],
) -> Result<Blake3Hash> {
    let mut hasher = blake3::Hasher::new();
    loop {
        if should_cancel() {
            return Err(dupesift_core::Error::Cancelled);
        }
        let n = reader.read(buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        on_chunk(n);
    }
    let digest: [u8; HASH_LEN] = *hasher.finalize().as_bytes();
    Ok(Blake3Hash::from_bytes(digest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_matches_blake3_reference_digest() {
        let h = hash_reader(std::io::empty()).expect("empty hash");
        let reference = blake3::hash(b"");
        assert_eq!(h.as_bytes(), reference.as_bytes());
    }

    #[test]
    fn single_chunk_matches_one_shot_blake3() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let streamed = hash_reader(&data[..]).expect("hash");
        let reference = blake3::hash(&data);
        assert_eq!(streamed.as_bytes(), reference.as_bytes());
    }

    #[test]
    fn multi_chunk_matches_one_shot_blake3() {
        let data: Vec<u8> = (0..(CHUNK_SIZE * 3 + 17))
            .map(|i| u8::try_from(i % 251).expect("0..251 fits in u8"))
            .collect();
        let streamed = hash_reader(&data[..]).expect("hash");
        let reference = blake3::hash(&data);
        assert_eq!(streamed.as_bytes(), reference.as_bytes());
    }

    #[test]
    fn cancellable_aborts_before_first_chunk_when_cancel_is_preset() {
        let data = vec![0u8; CHUNK_SIZE + 1];
        let result = hash_reader_cancellable(&data[..], || true);
        assert!(
            matches!(result, Err(dupesift_core::Error::Cancelled)),
            "pre-set should_cancel must return Err(Cancelled), got {result:?}",
        );
    }

    #[test]
    fn cancellable_with_false_matches_hash_reader() {
        let data: Vec<u8> = (0..(CHUNK_SIZE * 2 + 13))
            .map(|i| u8::try_from(i % 251).expect("fits"))
            .collect();
        let expected = hash_reader(&data[..]).expect("hash_reader");
        let got = hash_reader_cancellable(&data[..], || false)
            .expect("hash_reader_cancellable(|| false)");
        assert_eq!(
            expected.as_bytes(),
            got.as_bytes(),
            "|| false must produce identical digest to hash_reader",
        );
    }

    #[test]
    fn observed_hash_is_identical_and_reports_every_byte() {
        let data = vec![7u8; CHUNK_SIZE * 2 + 17];
        let expected = hash_reader(&data[..]).unwrap();
        let mut observed = 0usize;
        let actual =
            hash_reader_cancellable_observed(&data[..], || false, |bytes| observed += bytes)
                .unwrap();
        assert_eq!(actual, expected);
        assert_eq!(observed, data.len());
    }
}

#[cfg(test)]
mod quick_hash_tests {
    use super::*;
    use std::io::Write;

    fn write_file(dir: &std::path::Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::File::create(&path)
            .unwrap()
            .write_all(bytes)
            .unwrap();
        path
    }

    fn quick(path: &std::path::Path) -> Blake3Hash {
        let size = std::fs::metadata(path).unwrap().len();
        quick_hash_file(path, size, || false, |_| {}).unwrap()
    }

    #[test]
    fn paired_hashes_match_references_and_observe_each_small_file_byte_once() {
        let dir = tempfile::tempdir().unwrap();
        for size in [
            0,
            1,
            QUICK_HASH_WHOLE_FILE_MAX,
            QUICK_HASH_WHOLE_FILE_MAX + 1,
        ] {
            let bytes = vec![73; usize::try_from(size).unwrap()];
            let path = write_file(dir.path(), "paired", &bytes);
            let mut observed = 0;
            let (full, quick) =
                quick_and_full_hash_file(&path, size, || false, |n| observed += n).unwrap();
            assert_eq!(
                quick,
                quick_hash_file(&path, size, || false, |_| {}).unwrap()
            );
            if size <= QUICK_HASH_WHOLE_FILE_MAX {
                assert_eq!(full, Some(hash_file(&path).unwrap()));
                assert_eq!(observed, bytes.len());
            } else {
                assert_eq!(full, None);
                assert_eq!(observed, 192 * 1024);
            }
        }
    }

    #[test]
    fn paired_hashes_preserve_cancellation_and_truncation_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_file(dir.path(), "short", &[1, 2]);
        assert!(matches!(
            quick_and_full_hash_file(&path, 2, || true, |_| {}),
            Err(dupesift_core::Error::Cancelled)
        ));
        assert!(quick_and_full_hash_file(&path, 3, || false, |_| {}).is_err());
    }

    #[test]
    fn quick_hash_sees_sampled_regions_and_size() {
        let dir = tempfile::tempdir().unwrap();
        let mib = 1024 * 1024;
        let base: Vec<u8> = (0..(12 * mib))
            .map(|i| u8::try_from(i % 251).unwrap())
            .collect();
        let a = write_file(dir.path(), "a", &base);
        let same = write_file(dir.path(), "same", &base);
        assert_eq!(quick(&a), quick(&same));

        // 50% 지점(표본 구간 안) 한 바이트 변경은 반영된다.
        let mut mid = base.clone();
        mid[6 * mib + 10] ^= 0xFF;
        assert_ne!(quick(&a), quick(&write_file(dir.path(), "mid", &mid)));

        let mut bytes = 0;
        quick_hash_file(&a, base.len() as u64, || false, |n| bytes += n).unwrap();
        assert_eq!(bytes, 192 * 1024);
        // 마지막 바이트도 반영된다.
        let mut tail = base.clone();
        *tail.last_mut().unwrap() ^= 0xFF;
        assert_ne!(quick(&a), quick(&write_file(dir.path(), "tail", &tail)));

        // 크기가 다르면 다르다.
        let mut longer = base.clone();
        longer.push(0);
        assert_ne!(quick(&a), quick(&write_file(dir.path(), "longer", &longer)));

        // 표본 밖 바이트(1.5MiB 지점) 변경은 반영되지 않는다: 빠른 해시는 전체 해시를 대신하지 않는다.
        let mut gap = base.clone();
        gap[mib + mib / 2] ^= 0xFF;
        assert_eq!(quick(&a), quick(&write_file(dir.path(), "gap", &gap)));
    }

    #[test]
    fn small_files_are_hashed_whole() {
        let dir = tempfile::tempdir().unwrap();
        let base = vec![7u8; 192 * 1024];
        let a = write_file(dir.path(), "a", &base);
        let mut changed = base.clone();
        changed[70_000] = 8;
        assert_ne!(quick(&a), quick(&write_file(dir.path(), "b", &changed)));
    }

    #[test]
    fn quick_hash_differs_from_full_hash_namespace() {
        let dir = tempfile::tempdir().unwrap();
        let a = write_file(dir.path(), "a", b"hello");
        assert_ne!(quick(&a), hash_file(&a).unwrap());
    }

    #[test]
    fn quick_hash_honours_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let a = write_file(dir.path(), "a", &[1u8; 16]);
        assert!(matches!(
            quick_hash_file(&a, 16, || true, |_| {}),
            Err(dupesift_core::Error::Cancelled)
        ));
    }
}
