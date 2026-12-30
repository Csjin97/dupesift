//! Process-wide counts of decode fallbacks, so a run summary can say how often the hardware
//! or primary decode path gave way without grepping per-file warnings.

use std::sync::atomic::{AtomicU64, Ordering};

/// One fallback from the preferred decode path to a slower or more tolerant one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeFallback {
    /// The hardware surface download failed before the first frame; retried with FFmpeg's own
    /// download, still on the GPU.
    SurfaceRetry,
    /// Hardware decode failed before any frame; the file was redone in software.
    HardwareToSoftware,
    /// Hardware decode failed partway; the rest of the file was decoded in software.
    HardwareToSoftwarePartway,
    /// The uniform FFmpeg stream failed; frames came from per-timestamp seeks instead.
    TimestampGrid,
    /// The split (learned + pHash) decode gave up; the standard pHash decode ran instead.
    SplitToStandard,
    /// A native decode failed on content; the file was redecoded with FFmpeg.
    NativeToFfmpeg,
}

const KINDS: usize = 6;

static COUNTS: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

/// Files whose decode was started, the denominator for the fallback counts.
static ATTEMPTS: AtomicU64 = AtomicU64::new(0);

/// Counts one file decode started by the caller's main indexing path.
pub fn record_decode_attempt() {
    ATTEMPTS.fetch_add(1, Ordering::Relaxed);
}

impl DecodeFallback {
    const fn index(self) -> usize {
        match self {
            Self::SurfaceRetry => 0,
            Self::HardwareToSoftware => 1,
            Self::HardwareToSoftwarePartway => 2,
            Self::TimestampGrid => 3,
            Self::SplitToStandard => 4,
            Self::NativeToFfmpeg => 5,
        }
    }
}

/// Counts one fallback.
pub fn record_decode_fallback(kind: DecodeFallback) {
    COUNTS[kind.index()].fetch_add(1, Ordering::Relaxed);
}

/// Fallback counts since process start, or since a base with [`DecodeFallbackCounts::since`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DecodeFallbackCounts {
    pub surface_retry: u64,
    pub hardware_to_software: u64,
    pub hardware_to_software_partway: u64,
    pub timestamp_grid: u64,
    pub split_to_standard: u64,
    pub native_to_ffmpeg: u64,
    /// Files whose decode was started ([`record_decode_attempt`]).
    pub attempts: u64,
}

impl DecodeFallbackCounts {
    /// The counts so far in this process.
    #[must_use]
    pub fn snapshot() -> Self {
        let at = |kind: DecodeFallback| COUNTS[kind.index()].load(Ordering::Relaxed);
        Self {
            surface_retry: at(DecodeFallback::SurfaceRetry),
            hardware_to_software: at(DecodeFallback::HardwareToSoftware),
            hardware_to_software_partway: at(DecodeFallback::HardwareToSoftwarePartway),
            timestamp_grid: at(DecodeFallback::TimestampGrid),
            split_to_standard: at(DecodeFallback::SplitToStandard),
            native_to_ffmpeg: at(DecodeFallback::NativeToFfmpeg),
            attempts: ATTEMPTS.load(Ordering::Relaxed),
        }
    }

    /// The counts added after `base` was taken.
    #[must_use]
    pub fn since(self, base: Self) -> Self {
        Self {
            surface_retry: self.surface_retry.saturating_sub(base.surface_retry),
            hardware_to_software: self
                .hardware_to_software
                .saturating_sub(base.hardware_to_software),
            hardware_to_software_partway: self
                .hardware_to_software_partway
                .saturating_sub(base.hardware_to_software_partway),
            timestamp_grid: self.timestamp_grid.saturating_sub(base.timestamp_grid),
            split_to_standard: self
                .split_to_standard
                .saturating_sub(base.split_to_standard),
            native_to_ffmpeg: self.native_to_ffmpeg.saturating_sub(base.native_to_ffmpeg),
            attempts: self.attempts.saturating_sub(base.attempts),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_fallback_counts_in_its_own_field() {
        // Other tests in this process may record too, so compare against a base, not zero.
        let base = DecodeFallbackCounts::snapshot();
        record_decode_fallback(DecodeFallback::SurfaceRetry);
        record_decode_fallback(DecodeFallback::HardwareToSoftware);
        record_decode_fallback(DecodeFallback::HardwareToSoftwarePartway);
        record_decode_fallback(DecodeFallback::TimestampGrid);
        record_decode_fallback(DecodeFallback::SplitToStandard);
        record_decode_fallback(DecodeFallback::NativeToFfmpeg);
        record_decode_fallback(DecodeFallback::NativeToFfmpeg);
        record_decode_attempt();
        let added = DecodeFallbackCounts::snapshot().since(base);
        assert!(added.surface_retry >= 1);
        assert!(added.hardware_to_software >= 1);
        assert!(added.hardware_to_software_partway >= 1);
        assert!(added.timestamp_grid >= 1);
        assert!(added.split_to_standard >= 1);
        assert!(added.native_to_ffmpeg >= 2);
        assert!(added.attempts >= 1);
    }

    #[test]
    fn since_never_underflows() {
        let later = DecodeFallbackCounts::default();
        let base = DecodeFallbackCounts {
            surface_retry: 3,
            ..DecodeFallbackCounts::default()
        };
        assert_eq!(later.since(base), DecodeFallbackCounts::default());
    }
}
