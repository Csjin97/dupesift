#![allow(missing_docs)]
#![forbid(unsafe_code)]

pub mod binary;
pub mod change;
pub mod error;
pub mod tracing_init;
pub mod types;

pub use binary::{decode, encode, encode_into};
pub use error::{BusyKind, Error, Result};
pub use tracing_init::init_tracing;
pub use types::{
    Blake3Hash, Codec, FileId, HASH_LEN, NormalizedPath, Resolution, VideoDuration,
    path_compare_key,
};

pub const SPARSE_GRID_INTERVAL_MS: u64 = 2_500;

/// v5의 고정 균일 디코드 격자. 매처 허용폭·hollow 기준인 sparse 2.5초 상수와 분리한다.
pub const UNIFORM_SAMPLE_GRID_MS: u64 = 1_000;

/// 부분 클립 장면 pHash 거리 상한 기본값. 표본이 2.5초 격자라 클립 시작이 격자와 어긋나면 같은 장면도
/// 4~20비트 떨어진다. 합성 코퍼스에서 6 → 10으로 Clip recall 47% → 59%, 오탐은 어둡게 한 서로 다른
/// 영화 1쌍이었다(`partial_sweep`). 사용자는 옵션 화면에서 [`PARTIAL_MAX_DISTANCE_RANGE`] 안에서 바꾼다.
pub const DEFAULT_PARTIAL_MAX_DISTANCE: u32 = 10;
/// 설정으로 허용하는 부분 클립 거리 상한 범위. 저장 경계·매처·옵션 화면 슬라이더가 같은 범위를 쓴다
/// (TS `PARTIAL_DISTANCE_SLIDER_MAX`). 12를 넘으면 합성 코퍼스에서도 오탐이 빠르게 는다.
pub const PARTIAL_MAX_DISTANCE_RANGE: std::ops::RangeInclusive<u32> = 1..=12;

/// 파일 하나에 쓸 FFmpeg 실제 실행 시간 합계 상한(분) 기본값. 넘으면 그 파일을 실패로 넘겨 손상된 파일
/// 하나가 인덱싱을 막지 않게 한다. 옵션 화면에서 [`DECODE_FILE_BUDGET_MINUTES_RANGE`] 안에서 바꾼다.
pub const DEFAULT_DECODE_FILE_BUDGET_MINUTES: u32 = 5;
/// 설정으로 허용하는 파일당 FFmpeg 실행 시간 상한 범위(분). 저장 경계와 옵션 화면이 같은 범위를 쓴다.
pub const DECODE_FILE_BUDGET_MINUTES_RANGE: std::ops::RangeInclusive<u32> = 1..=30;

/// Converts a `SystemTime` to signed nanoseconds relative to `UNIX_EPOCH` (negative before
/// 1970-01-01T00:00:00Z), saturating to `i64::MIN..=i64::MAX`.
#[must_use]
pub fn system_time_to_unix_nanos_i64(time: std::time::SystemTime) -> i64 {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
        Err(e) => i64::try_from(e.duration().as_nanos()).map_or(i64::MIN, |n| -n),
    }
}

/// Reads `meta.modified()` as signed nanoseconds relative to `UNIX_EPOCH` (`None` if unavailable).
#[must_use]
pub fn metadata_mtime_nanos(meta: &std::fs::Metadata) -> Option<i64> {
    meta.modified().ok().map(system_time_to_unix_nanos_i64)
}

/// Converts a `SystemTime` to signed nanoseconds relative to `UNIX_EPOCH` as `i128`.
pub fn system_time_to_unix_nanos_i128(time: std::time::SystemTime) -> std::io::Result<i128> {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i128::try_from(d.as_nanos())
            .map_err(|_| std::io::Error::other("mtime exceeds i128 nanosecond range")),
        Err(e) => i128::try_from(e.duration().as_nanos())
            .map(|n| -n)
            .map_err(|_| std::io::Error::other("pre-epoch mtime exceeds i128 nanosecond range")),
    }
}

/// Converts a `Duration` to milliseconds, saturating at `u64::MAX`.
#[must_use]
pub fn duration_ms(elapsed: std::time::Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

/// Returns milliseconds elapsed since `started`, saturating at `u64::MAX`.
#[must_use]
pub fn elapsed_ms(started: std::time::Instant) -> u64 {
    duration_ms(started.elapsed())
}

/// Converts a rational media PTS (`pts * tb_num / tb_den` seconds) to rounded milliseconds.
/// Non-positive PTS or a zero denominator returns `0`; values above `u64::MAX` saturate.
#[must_use]
pub fn pts_to_ms(pts: i64, tb_num: u64, tb_den: u64) -> u64 {
    if pts <= 0 || tb_den == 0 {
        return 0;
    }
    let num = u128::from(pts.unsigned_abs()) * u128::from(tb_num) * 1000;
    let den = u128::from(tb_den);
    u64::try_from((num + den / 2) / den).unwrap_or(u64::MAX)
}

/// Deterministic SplitMix64 step used by synthetic generators, benchmarks, and tests.
#[must_use]
pub fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[cfg(test)]
mod grid_const_tests {
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn sparse_grid_interval_is_pinned_at_2500ms() {
        assert_eq!(super::SPARSE_GRID_INTERVAL_MS, 2_500);
    }

    #[test]
    fn shared_time_and_prng_helpers_preserve_exact_semantics() {
        assert_eq!(super::duration_ms(Duration::from_millis(1234)), 1234);
        assert_eq!(super::duration_ms(Duration::MAX), u64::MAX);
        assert_eq!(super::pts_to_ms(0, 1, 90_000), 0);
        assert_eq!(super::pts_to_ms(-10, 1, 90_000), 0);
        assert_eq!(super::pts_to_ms(90_000, 1, 0), 0);
        assert_eq!(super::pts_to_ms(90_000, 1, 90_000), 1000);
        assert_eq!(super::pts_to_ms(1, 1, 2000), 1); // 0.5 ms rounds up
        let mut s = 0x5EED_u64;
        assert_eq!(super::splitmix64(&mut s), 0x09F1_FD9D_03F0_A9B4);
    }

    #[test]
    fn unix_nanos_helpers_handle_epoch_post_and_pre_1970() {
        // Use 100 ns multiples so Windows SystemTime (FILETIME) preserves the exact subsec value.
        assert_eq!(super::system_time_to_unix_nanos_i64(UNIX_EPOCH), 0);
        assert_eq!(
            super::system_time_to_unix_nanos_i64(UNIX_EPOCH + Duration::new(42, 700)),
            42_000_000_700
        );
        assert_eq!(
            super::system_time_to_unix_nanos_i64(UNIX_EPOCH - Duration::new(3_600, 500)),
            -3_600_000_000_500
        );
        assert_eq!(
            super::system_time_to_unix_nanos_i128(UNIX_EPOCH).unwrap(),
            0
        );
        assert_eq!(
            super::system_time_to_unix_nanos_i128(UNIX_EPOCH + Duration::new(42, 700)).unwrap(),
            42_000_000_700
        );
        assert_eq!(
            super::system_time_to_unix_nanos_i128(UNIX_EPOCH - Duration::new(3_600, 500)).unwrap(),
            -3_600_000_000_500
        );
    }
}
