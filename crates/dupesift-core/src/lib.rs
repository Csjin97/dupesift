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

pub const UNIFORM_SAMPLE_GRID_MS: u64 = 1_000;

pub const DEFAULT_PARTIAL_MAX_DISTANCE: u32 = 10;

pub const PARTIAL_MAX_DISTANCE_RANGE: std::ops::RangeInclusive<u32> = 1..=12;

pub const DEFAULT_DECODE_FILE_BUDGET_MINUTES: u32 = 5;

pub const DECODE_FILE_BUDGET_MINUTES_RANGE: std::ops::RangeInclusive<u32> = 1..=30;

#[must_use]
pub fn system_time_to_unix_nanos_i64(time: std::time::SystemTime) -> i64 {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
        Err(e) => i64::try_from(e.duration().as_nanos()).map_or(i64::MIN, |n| -n),
    }
}

#[must_use]
pub fn metadata_mtime_nanos(meta: &std::fs::Metadata) -> Option<i64> {
    meta.modified().ok().map(system_time_to_unix_nanos_i64)
}

pub fn system_time_to_unix_nanos_i128(time: std::time::SystemTime) -> std::io::Result<i128> {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i128::try_from(d.as_nanos())
            .map_err(|_| std::io::Error::other("mtime exceeds i128 nanosecond range")),
        Err(e) => i128::try_from(e.duration().as_nanos())
            .map(|n| -n)
            .map_err(|_| std::io::Error::other("pre-epoch mtime exceeds i128 nanosecond range")),
    }
}

#[cfg(test)]
mod grid_const_tests {
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn sparse_grid_interval_is_pinned_at_2500ms() {
        assert_eq!(super::SPARSE_GRID_INTERVAL_MS, 2_500);
    }

    #[test]
    fn unix_nanos_helpers_handle_epoch_post_and_pre_1970() {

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
