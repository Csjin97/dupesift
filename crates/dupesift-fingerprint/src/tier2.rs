use serde::{Deserialize, Serialize};

use dupesift_core::Result;
use dupesift_core::binary;

use crate::tier1::{
    CropHashes, GrayFrame, MirrorHashes, Region, hamming_distance, phash_frames, region_views,
};

/// Combined tier2 blob cap (scenes plus crop and mirror views). Scene selection alone uses 96 KiB.
pub const TIER2_BUDGET_BYTES: usize = 192 * 1024;
pub const SCENE_SELECTION_BUDGET_BYTES: usize = 96 * 1024;

pub const SEQUENCE_STABILITY_THRESHOLD: f64 = 0.75;

#[derive(Debug, Clone, Copy)]
pub struct TimedFrame<'a> {
    pub timestamp_ms: u64,
    pub frame: GrayFrame<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneHash {
    pub timestamp_ms: u64,
    pub phash: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Tier2Fingerprint {
    pub scenes: Vec<SceneHash>,
}

impl Tier2Fingerprint {
    #[must_use]
    pub fn len(&self) -> usize {
        self.scenes.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.scenes.is_empty()
    }

    #[must_use]
    pub fn temporal_flow(&self) -> Vec<u32> {
        self.scenes
            .windows(2)
            .map(|w| hamming_distance(w[0].phash, w[1].phash))
            .collect()
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        binary::encode(self)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        binary::decode(bytes)
    }

    /// 전체 시간축을 보존하면서 최대 scene 수에 맞춘 결정적 표본을 만든다.
    ///
    /// 첫 scene과 마지막 scene을 항상 포함하므로 단순 앞부분 절단과 달리 영상
    /// 후반부의 부분 일치 신호를 전부 잃지 않는다.
    #[cfg(test)]
    #[must_use]
    pub fn sampled_across_duration(&self, max_scenes: usize) -> Self {
        if self.scenes.len() <= max_scenes {
            return self.clone();
        }
        let scenes = sample_indices(self.scenes.len(), max_scenes)
            .into_iter()
            .map(|index| self.scenes[index])
            .collect();
        Self { scenes }
    }
}

/// `len`개 중 첫·마지막을 포함해 고르게 `max`개를 고른 위치. `len <= max`면 전부.
#[must_use]
pub fn sample_indices(len: usize, max: usize) -> Vec<usize> {
    if len <= max {
        return (0..len).collect();
    }
    match max {
        0 => Vec::new(),
        1 => vec![0],
        _ => {
            let last = len - 1;
            let denominator = max - 1;
            (0..max)
                .map(|position| (position * last + denominator / 2) / denominator)
                .collect()
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Tier2Builder {
    scenes: Vec<SceneHash>,
    /// 장면별 가운데 영역 해시. 모든 장면을 `push`·`push_phash_with_views`로 넣었을 때만 장면 수와 같다.
    crops: Vec<CropHashes>,
    mirrors: Vec<MirrorHashes>,
}

impl Tier2Builder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, tf: &TimedFrame<'_>) {
        if tf.frame.width == 0 || tf.frame.height == 0 {
            return;
        }
        let phash = phash_frames(std::slice::from_ref(&tf.frame));
        // `crop_phashes` + `mirror_phashes` in one pass, without a flipped copy of the frame
        // (bit-identical: `region_views` on the whole frame; the frame is non-empty here).
        self.push_phash_with_lazy_views(tf.timestamp_ms, phash, || {
            region_views(&tf.frame, Region::whole(&tf.frame))
        });
    }

    /// `push_phash_with_views`와 같고, 가운데 영역·반전 해시는 장면으로 남는 프레임에서만 계산한다
    /// (축소가 여러 번 더 든다).
    pub fn push_phash_with_lazy_views(
        &mut self,
        timestamp_ms: u64,
        phash: u64,
        views: impl FnOnce() -> (CropHashes, MirrorHashes),
    ) {
        if !self.would_keep(phash) {
            return;
        }
        let (crops, mirrors) = views();
        self.push_phash_with_views(timestamp_ms, phash, crops, mirrors);
    }

    /// 직전 장면과 충분히 달라 새 장면으로 남을지.
    fn would_keep(&self, phash: u64) -> bool {
        self.scenes
            .last()
            .is_none_or(|last| hamming_distance(last.phash, phash) > 4)
    }

    /// Adds an already-computed frame pHash. This is used by the combined
    /// Tier 1/Tier 2 streaming path to avoid downscaling the frame twice.
    pub fn push_phash(&mut self, timestamp_ms: u64, phash: u64) -> bool {
        let keep = self.would_keep(phash);
        if keep {
            self.scenes.push(SceneHash {
                timestamp_ms,
                phash,
            });
        }
        keep
    }

    pub fn push_phash_with_views(
        &mut self,
        timestamp_ms: u64,
        phash: u64,
        crops: CropHashes,
        mirrors: MirrorHashes,
    ) {
        if self.push_phash(timestamp_ms, phash) {
            self.crops.push(crops);
            self.mirrors.push(mirrors);
        }
    }

    #[must_use]
    pub fn finish(self) -> Tier2Fingerprint {
        self.finish_with_crops().0
    }

    /// 장면 지문과 장면별 가운데 영역 해시. 해시가 없는 장면이 하나라도 있으면 해시는 비어 있다.
    #[must_use]
    pub fn finish_with_crops(self) -> (Tier2Fingerprint, Vec<CropHashes>) {
        let (fp, crops, _) = self.finish_with_views();
        (fp, crops)
    }

    #[must_use]
    pub fn finish_with_views(self) -> (Tier2Fingerprint, Vec<CropHashes>, Vec<MirrorHashes>) {
        let mirrors = if self.mirrors.len() == self.scenes.len() {
            self.mirrors
        } else {
            Vec::new()
        };
        let crops = if self.crops.len() == self.scenes.len() {
            self.crops
        } else {
            Vec::new()
        };
        (
            Tier2Fingerprint {
                scenes: self.scenes,
            },
            crops,
            mirrors,
        )
    }
}

#[must_use]
pub fn build_tier2(frames: &[TimedFrame<'_>]) -> Tier2Fingerprint {
    let mut builder = Tier2Builder::new();
    for tf in frames {
        builder.push(tf);
    }
    builder.finish()
}

#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn sequence_similarity(a: &Tier2Fingerprint, b: &Tier2Fingerprint) -> f64 {
    let (la, lb) = (a.scenes.len(), b.scenes.len());
    if la == 0 && lb == 0 {
        return 1.0;
    }
    if la == 0 || lb == 0 {
        return 0.0;
    }
    let overlap = la.min(lb);
    let mut acc = 0.0_f64;
    for (sa, sb) in a.scenes.iter().zip(&b.scenes).take(overlap) {
        let hd = hamming_distance(sa.phash, sb.phash);
        acc += f64::from(64 - hd) / 64.0;
    }
    let mean = acc / overlap as f64;
    let length_ratio = overlap as f64 / la.max(lb) as f64;
    mean * length_ratio
}

/// 연속 scene의 변화량이 얼마나 비슷한지 비교한다.
/// 별도 메타를 저장하지 않고 기존 Tier-2 pHash에서 계산할 수 있다.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn temporal_flow_similarity(a: &Tier2Fingerprint, b: &Tier2Fingerprint) -> f64 {
    temporal_flow_similarity_scenes(&a.scenes, &b.scenes)
}

#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn temporal_flow_similarity_scenes(a: &[SceneHash], b: &[SceneHash]) -> f64 {
    let a_len = a.len().saturating_sub(1);
    let b_len = b.len().saturating_sub(1);
    if a_len == 0 && b_len == 0 {
        return 1.0;
    }
    if a_len == 0 || b_len == 0 {
        return 0.0;
    }
    let overlap = a_len.min(b_len);
    let similarity = a
        .windows(2)
        .zip(b.windows(2))
        .take(overlap)
        .map(|(left, right)| {
            let left = hamming_distance(left[0].phash, left[1].phash);
            let right = hamming_distance(right[0].phash, right[1].phash);
            1.0 - f64::from(left.abs_diff(right)) / 64.0
        })
        .sum::<f64>()
        / overlap as f64;
    similarity * overlap as f64 / a_len.max(b_len) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(ts: u64, phash: u64) -> SceneHash {
        SceneHash {
            timestamp_ms: ts,
            phash,
        }
    }

    #[track_caller]
    fn assert_score(got: f64, want: f64) {
        assert!((got - want).abs() < 1e-12, "expected {want}, got {got}");
    }

    #[test]
    fn temporal_flow_of_short_sequences_is_empty() {
        assert!(Tier2Fingerprint::default().temporal_flow().is_empty());
        let one = Tier2Fingerprint {
            scenes: vec![scene(0, 0xFF)],
        };
        assert!(one.temporal_flow().is_empty());
    }

    #[test]
    fn duration_sampling_is_deterministic_and_keeps_both_ends() {
        let fp = Tier2Fingerprint {
            scenes: (0..10).map(|i| scene(i * 100, i)).collect(),
        };
        let sampled = fp.sampled_across_duration(4);
        assert_eq!(
            sampled.scenes,
            vec![scene(0, 0), scene(300, 3), scene(600, 6), scene(900, 9)]
        );
        assert_eq!(sampled, fp.sampled_across_duration(4));
    }

    #[test]
    fn identical_sequences_score_one() {
        let fp = Tier2Fingerprint {
            scenes: vec![scene(0, 0xDEAD), scene(1, 0xBEEF)],
        };
        assert_score(sequence_similarity(&fp, &fp), 1.0);
    }

    #[test]
    fn temporal_flow_similarity_separates_different_edit_rhythm() {
        let steady = Tier2Fingerprint {
            scenes: vec![scene(0, 0), scene(1, 3), scene(2, 12)],
        };
        let same_flow = Tier2Fingerprint {
            scenes: vec![scene(0, 0x100), scene(1, 0x103), scene(2, 0x10c)],
        };
        let different = Tier2Fingerprint {
            scenes: vec![scene(0, 0), scene(1, u64::MAX), scene(2, 0)],
        };
        assert!((temporal_flow_similarity(&steady, &same_flow) - 1.0).abs() < f64::EPSILON);
        assert!(temporal_flow_similarity(&steady, &different) < 0.1);
    }

    #[test]
    fn fully_opposite_hashes_score_zero() {
        let a = Tier2Fingerprint {
            scenes: vec![scene(0, 0)],
        };
        let b = Tier2Fingerprint {
            scenes: vec![scene(0, u64::MAX)],
        };
        assert_score(sequence_similarity(&a, &b), 0.0);
    }

    #[test]
    fn prefix_overlap_scales_by_length_ratio() {
        let full = Tier2Fingerprint {
            scenes: vec![scene(0, 0xAA), scene(1, 0xBB), scene(2, 0xCC)],
        };
        let prefix = Tier2Fingerprint {
            scenes: vec![scene(0, 0xAA), scene(1, 0xBB)],
        };
        let score = sequence_similarity(&full, &prefix);
        assert!((score - 2.0 / 3.0).abs() < 1e-12);
    }

    #[test]
    fn empty_pair_is_identical_but_empty_versus_nonempty_is_not() {
        let empty = Tier2Fingerprint::default();
        let nonempty = Tier2Fingerprint {
            scenes: vec![scene(0, 1)],
        };
        assert_score(sequence_similarity(&empty, &empty), 1.0);
        assert_score(sequence_similarity(&empty, &nonempty), 0.0);
    }

    #[test]
    fn tier2_builder_is_byte_identical_to_build_tier2() {
        use crate::format::encode_tier2;

        fn splitmix64(state: &mut u64) -> u64 {
            *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = *state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        let mut state = 0x1234_5678_9ABC_DEF0_u64;
        let (width, height) = (64_u32, 64_u32);
        let px_len = (width * height) as usize;
        let random = |state: &mut u64| -> Vec<u8> {
            (0..px_len)
                .map(|_| (splitmix64(state) & 0xFF) as u8)
                .collect()
        };
        let pix_a = random(&mut state);
        let pix_b = random(&mut state);
        let pix_c = random(&mut state);
        let empty: Vec<u8> = Vec::new();

        let frames = [
            TimedFrame {
                timestamp_ms: 0,
                frame: GrayFrame {
                    width,
                    height,
                    pixels: &pix_a,
                },
            },
            TimedFrame {
                timestamp_ms: 1,
                frame: GrayFrame {
                    width,
                    height,
                    pixels: &pix_a,
                },
            },
            TimedFrame {
                timestamp_ms: 2,
                frame: GrayFrame {
                    width,
                    height,
                    pixels: &pix_b,
                },
            },
            TimedFrame {
                timestamp_ms: 3,
                frame: GrayFrame {
                    width: 0,
                    height,
                    pixels: &empty,
                },
            },
            TimedFrame {
                timestamp_ms: 4,
                frame: GrayFrame {
                    width,
                    height,
                    pixels: &pix_c,
                },
            },
        ];

        let batch = build_tier2(&frames);
        let mut builder = Tier2Builder::new();
        for tf in &frames {
            builder.push(tf);
        }
        let streamed = builder.finish();

        assert_eq!(
            batch, streamed,
            "incremental fold diverged from build_tier2"
        );
        assert_eq!(
            encode_tier2(&batch).expect("encode batch"),
            encode_tier2(&streamed).expect("encode streamed"),
            "encoded tier2 blob not byte-identical",
        );

        let kept: Vec<u64> = batch.scenes.iter().map(|s| s.timestamp_ms).collect();
        assert_eq!(
            kept,
            vec![0, 2, 4],
            "expected distinct frames kept; duplicate + zero-dim dropped",
        );
    }
}
