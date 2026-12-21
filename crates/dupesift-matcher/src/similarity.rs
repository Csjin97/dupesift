//! Per-sample similarity source used by scene verification.
//!
//! Alignment verification and its guards decide "these two samples match" through [`SampleMatcher`]
//! instead of hard-coding pHash Hamming distance, so another per-sample source (e.g. a learned
//! embedding compared by cosine) can be plugged in without touching the alignment logic. View
//! selection (full, center crops, mirror) stays a data transform: callers pass the view's samples.
//! Generic (static) dispatch keeps the hot loops monomorphized.

use dupesift_fingerprint::hamming_distance;
use dupesift_fingerprint::tier2::SceneHash;

/// Decides per sample pair whether two samples show the same frame content.
pub trait SampleMatcher {
    /// Whether a sample carries information (uninformative samples never match and are skipped).
    fn is_informative(&self, sample: &SceneHash) -> bool;
    /// Whether two informative samples match.
    fn matches(&self, a: &SceneHash, b: &SceneHash) -> bool;
}

/// pHash samples match when their Hamming distance is at most `max_distance`. A zero hash is
/// uninformative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhashMatcher {
    pub max_distance: u32,
}

impl PhashMatcher {
    #[inline]
    #[must_use]
    pub fn matches_hash(self, a: u64, b: u64) -> bool {
        hamming_distance(a, b) <= self.max_distance
    }
}

impl SampleMatcher for PhashMatcher {
    #[inline]
    fn is_informative(&self, sample: &SceneHash) -> bool {
        sample.phash != 0
    }

    #[inline]
    fn matches(&self, a: &SceneHash, b: &SceneHash) -> bool {
        self.matches_hash(a.phash, b.phash)
    }
}
