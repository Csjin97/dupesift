use dupesift_fingerprint::hamming_distance;
use dupesift_fingerprint::tier2::SceneHash;

pub trait SampleMatcher {

    fn is_informative(&self, sample: &SceneHash) -> bool;

    fn matches(&self, a: &SceneHash, b: &SceneHash) -> bool;
}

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
