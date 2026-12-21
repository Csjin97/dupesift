//! Offline region-candidate extraction and full-frame matching evaluator (P4-A).
//!
//! Crops candidate sub-regions in memory from decoded 1 fps frames, computes product
//! Tier-1/Tier-2 pHash fingerprints (and optional learned embeddings) strictly by
//! calling existing product functions, and compares query regions against stored
//! full-frame fingerprints with continuous temporal alignment, span, and area guards.

use std::collections::{BTreeMap, BTreeSet};

use dupesift_core::types::FileId;
use dupesift_fingerprint::{
    BorderTracker, CropHashes, DEFAULT_BAR_LIMIT, GrayFrame, SceneHash, Tier1Builder, Tier2Builder,
    Tier2Fingerprint, TimedFrame, hamming_distance,
};
use dupesift_matcher::learned_verify::{
    DIFF_THRESHOLD, LearnedSequence, SAMPLE_THRESHOLD, decide_pair_with_thresholds,
};
use dupesift_matcher::partial::{
    AnchorParams, ClipAlignment, explained_x1000, is_hollow, is_intro_outro,
    is_uninformative_phash, mean_sample_spacing_ms, partial_clip_params_with, verify_alignment,
};
use serde::{Deserialize, Serialize};

const VOTE_BUCKET_MS: i64 = 1_000;
const VOTE_SPREAD: i64 = 2;
const LSH_BANDS: u32 = 8;
const LSH_BAND_BITS: u32 = 8;
const LSH_BAND_MASK: u64 = (1u64 << LSH_BAND_BITS) - 1;
const MIN_REGION_SIDE_PX: u32 = 32;

/// Candidate region family for ablation and cost accounting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionFamily {
    BorderTrim,
    HalvesLr,
    HalvesTb,
    Quadrants,
    Corners9,
    Corners40,
    ThirdsLr,
}

impl RegionFamily {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BorderTrim => "border_trim",
            Self::HalvesLr => "halves_lr",
            Self::HalvesTb => "halves_tb",
            Self::Quadrants => "quadrants",
            Self::Corners9 => "corners_9",
            Self::Corners40 => "corners_40",
            Self::ThirdsLr => "thirds_lr",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "border_trim" => Some(Self::BorderTrim),
            "halves_lr" => Some(Self::HalvesLr),
            "halves_tb" => Some(Self::HalvesTb),
            "quadrants" => Some(Self::Quadrants),
            "corners_9" => Some(Self::Corners9),
            "corners_40" => Some(Self::Corners40),
            "thirds_lr" => Some(Self::ThirdsLr),
            _ => None,
        }
    }

    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::BorderTrim,
            Self::HalvesLr,
            Self::HalvesTb,
            Self::Quadrants,
            Self::Corners9,
            Self::Corners40,
            Self::ThirdsLr,
        ]
    }
}

/// Normalized rectangle `[x0..x1] x [y0..y1]` in `[0.0, 1.0]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegionSpec {
    pub name: &'static str,
    pub family: RegionFamily,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

/// Concrete pixel rectangle `[x0..x1] x [y0..y1]` inside a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

impl PixelRect {
    #[must_use]
    pub const fn width(self) -> usize {
        self.x1.saturating_sub(self.x0)
    }

    #[must_use]
    pub const fn height(self) -> usize {
        self.y1.saturating_sub(self.y0)
    }

    #[must_use]
    pub const fn area(self) -> usize {
        self.width().saturating_mul(self.height())
    }
}

impl RegionSpec {
    #[must_use]
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    pub fn to_pixel_rect(self, frame_w: u32, frame_h: u32) -> PixelRect {
        let fw = frame_w as usize;
        let fh = frame_h as usize;
        let x0 = ((self.x0 * fw as f32).round() as usize).min(fw);
        let y0 = ((self.y0 * fh as f32).round() as usize).min(fh);
        let x1 = ((self.x1 * fw as f32).round() as usize).clamp(x0, fw);
        let y1 = ((self.y1 * fh as f32).round() as usize).clamp(y0, fh);
        PixelRect { x0, y0, x1, y1 }
    }
}

const THIRD: f32 = 1.0 / 3.0;
const TWO_THIRDS: f32 = 2.0 / 3.0;

/// Full candidate set covering border-trimmed frame, 2-splits, 4 quadrants,
/// 1/9 and 40% corner `PiP` windows, and 3-panel horizontal strips.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn all_region_specs() -> Vec<RegionSpec> {
    vec![
        RegionSpec {
            name: "border_trim",
            family: RegionFamily::BorderTrim,
            x0: 0.0,
            y0: 0.0,
            x1: 1.0,
            y1: 1.0,
        },
        RegionSpec {
            name: "half_l",
            family: RegionFamily::HalvesLr,
            x0: 0.0,
            y0: 0.0,
            x1: 0.5,
            y1: 1.0,
        },
        RegionSpec {
            name: "half_r",
            family: RegionFamily::HalvesLr,
            x0: 0.5,
            y0: 0.0,
            x1: 1.0,
            y1: 1.0,
        },
        RegionSpec {
            name: "half_t",
            family: RegionFamily::HalvesTb,
            x0: 0.0,
            y0: 0.0,
            x1: 1.0,
            y1: 0.5,
        },
        RegionSpec {
            name: "half_b",
            family: RegionFamily::HalvesTb,
            x0: 0.0,
            y0: 0.5,
            x1: 1.0,
            y1: 1.0,
        },
        RegionSpec {
            name: "q_tl",
            family: RegionFamily::Quadrants,
            x0: 0.0,
            y0: 0.0,
            x1: 0.5,
            y1: 0.5,
        },
        RegionSpec {
            name: "q_tr",
            family: RegionFamily::Quadrants,
            x0: 0.5,
            y0: 0.0,
            x1: 1.0,
            y1: 0.5,
        },
        RegionSpec {
            name: "q_bl",
            family: RegionFamily::Quadrants,
            x0: 0.0,
            y0: 0.5,
            x1: 0.5,
            y1: 1.0,
        },
        RegionSpec {
            name: "q_br",
            family: RegionFamily::Quadrants,
            x0: 0.5,
            y0: 0.5,
            x1: 1.0,
            y1: 1.0,
        },
        RegionSpec {
            name: "c9_tl",
            family: RegionFamily::Corners9,
            x0: 0.0,
            y0: 0.0,
            x1: THIRD,
            y1: THIRD,
        },
        RegionSpec {
            name: "c9_tr",
            family: RegionFamily::Corners9,
            x0: TWO_THIRDS,
            y0: 0.0,
            x1: 1.0,
            y1: THIRD,
        },
        RegionSpec {
            name: "c9_bl",
            family: RegionFamily::Corners9,
            x0: 0.0,
            y0: TWO_THIRDS,
            x1: THIRD,
            y1: 1.0,
        },
        RegionSpec {
            name: "c9_br",
            family: RegionFamily::Corners9,
            x0: TWO_THIRDS,
            y0: TWO_THIRDS,
            x1: 1.0,
            y1: 1.0,
        },
        RegionSpec {
            name: "c40_tl",
            family: RegionFamily::Corners40,
            x0: 0.0,
            y0: 0.0,
            x1: 0.40,
            y1: 0.40,
        },
        RegionSpec {
            name: "c40_tr",
            family: RegionFamily::Corners40,
            x0: 0.60,
            y0: 0.0,
            x1: 1.0,
            y1: 0.40,
        },
        RegionSpec {
            name: "c40_bl",
            family: RegionFamily::Corners40,
            x0: 0.0,
            y0: 0.60,
            x1: 0.40,
            y1: 1.0,
        },
        RegionSpec {
            name: "c40_br",
            family: RegionFamily::Corners40,
            x0: 0.60,
            y0: 0.60,
            x1: 1.0,
            y1: 1.0,
        },
        RegionSpec {
            name: "third_l",
            family: RegionFamily::ThirdsLr,
            x0: 0.0,
            y0: 0.0,
            x1: THIRD,
            y1: 1.0,
        },
        RegionSpec {
            name: "third_m",
            family: RegionFamily::ThirdsLr,
            x0: THIRD,
            y0: 0.0,
            x1: TWO_THIRDS,
            y1: 1.0,
        },
        RegionSpec {
            name: "third_r",
            family: RegionFamily::ThirdsLr,
            x0: TWO_THIRDS,
            y0: 0.0,
            x1: 1.0,
            y1: 1.0,
        },
    ]
}

/// Filters [`all_region_specs`] to the requested families.
#[must_use]
pub fn specs_for_families(families: &[RegionFamily]) -> Vec<RegionSpec> {
    all_region_specs()
        .into_iter()
        .filter(|spec| families.contains(&spec.family))
        .collect()
}

/// Converts a full RGB24 frame to a BT.601 grayscale plane matching product
/// `precise::preprocess::frame_phash_with_size` integer weights `(77*R + 150*G + 29*B) >> 8`.
pub fn rgb24_to_luma(rgb: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(rgb.len() / 3);
    for px in rgb.chunks_exact(3) {
        let y = 77 * u32::from(px[0]) + 150 * u32::from(px[1]) + 29 * u32::from(px[2]);
        #[allow(clippy::cast_possible_truncation)]
        out.push((y >> 8) as u8);
    }
}

/// Crops a rectangular region out of a grayscale plane into `out`.
pub fn crop_luma(gray: &[u8], frame_w: usize, rect: PixelRect, out: &mut Vec<u8>) {
    let cw = rect.width();
    let ch = rect.height();
    out.clear();
    out.reserve(cw * ch);
    for y in rect.y0..rect.y1 {
        let row = y * frame_w;
        out.extend_from_slice(&gray[row + rect.x0..row + rect.x1]);
    }
}

/// Bilinearly resizes a rectangular sub-region of an RGB24 frame into a square `dst_side x dst_side`
/// RGB24 buffer in `out`.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::similar_names
)]
pub fn crop_resize_rgb24(
    rgb: &[u8],
    frame_w: usize,
    rect: PixelRect,
    dst_side: usize,
    out: &mut [u8],
) {
    debug_assert_eq!(out.len(), dst_side * dst_side * 3);
    let src_w = rect.width();
    let src_h = rect.height();
    if src_w == 0 || src_h == 0 || dst_side == 0 {
        out.fill(0);
        return;
    }
    let scale_x = src_w as f32 / dst_side as f32;
    let scale_y = src_h as f32 / dst_side as f32;
    let max_x = src_w - 1;
    let max_y = src_h - 1;

    for dy in 0..dst_side {
        let fy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_y as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(max_y);
        let wy = fy - y0 as f32;
        let inv_wy = 1.0 - wy;
        let row0 = (rect.y0 + y0) * frame_w;
        let row1 = (rect.y0 + y1) * frame_w;

        for dx in 0..dst_side {
            let fx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_x as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(max_x);
            let wx = fx - x0 as f32;
            let inv_wx = 1.0 - wx;

            let i00 = (row0 + rect.x0 + x0) * 3;
            let i01 = (row0 + rect.x0 + x1) * 3;
            let i10 = (row1 + rect.x0 + x0) * 3;
            let i11 = (row1 + rect.x0 + x1) * 3;

            let w00 = inv_wy * inv_wx;
            let w01 = inv_wy * wx;
            let w10 = wy * inv_wx;
            let w11 = wy * wx;

            let dst = (dy * dst_side + dx) * 3;
            for c in 0..3 {
                let v = f32::from(rgb[i00 + c]) * w00
                    + f32::from(rgb[i01 + c]) * w01
                    + f32::from(rgb[i10 + c]) * w10
                    + f32::from(rgb[i11 + c]) * w11;
                out[dst + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// Normalizes an RGB24 square frame into an NCHW `f32` tensor matching product `rgb_to_tensor`.
pub fn rgb24_to_nchw_tensor(rgb: &[u8], out: &mut [f32], mean: [f32; 3], std: [f32; 3]) {
    let plane = rgb.len() / 3;
    debug_assert_eq!(out.len(), plane * 3);
    let scale: [f32; 3] = std::array::from_fn(|c| 1.0 / (255.0 * std[c]));
    let offset: [f32; 3] = std::array::from_fn(|c| -mean[c] / std[c]);
    let (r, rest) = out.split_at_mut(plane);
    let (g, b) = rest.split_at_mut(plane);
    for (i, px) in rgb.chunks_exact(3).enumerate() {
        r[i] = f32::from(px[0]).mul_add(scale[0], offset[0]);
        g[i] = f32::from(px[1]).mul_add(scale[1], offset[1]);
        b[i] = f32::from(px[2]).mul_add(scale[2], offset[2]);
    }
}

/// Accumulates product Tier-1 and Tier-2 pHash fingerprints plus per-second pHashes
/// and active border-trimmed area for one candidate region of a video.
pub struct RegionPhashAccumulator {
    pub spec: RegionSpec,
    borders: BorderTracker,
    tier1: Tier1Builder,
    tier2: Tier2Builder,
    per_sec_phashes: Vec<u64>,
    last_trimmed: (u32, u32),
    last_active_rect: PixelRect,
    full_frame_area: usize,
    crop_buf: Vec<u8>,
}

/// Finished pHash fingerprint for one candidate region.
#[derive(Debug, Clone)]
pub struct RegionPhashFingerprint {
    pub spec: RegionSpec,
    pub tier1_global: u64,
    pub tier2: Tier2Fingerprint,
    pub tier2_crops: Vec<CropHashes>,
    pub per_sec_phashes: Vec<u64>,
    pub active_width: u32,
    pub active_height: u32,
    pub active_area_ratio: f32,
    pub static_share_x1000: u32,
}

impl RegionPhashAccumulator {
    #[must_use]
    pub fn new(spec: RegionSpec) -> Self {
        Self {
            spec,
            borders: BorderTracker::new(),
            tier1: Tier1Builder::new(),
            tier2: Tier2Builder::new(),
            per_sec_phashes: Vec::new(),
            last_trimmed: (0, 0),
            last_active_rect: PixelRect {
                x0: 0,
                y0: 0,
                x1: 0,
                y1: 0,
            },
            full_frame_area: 0,
            crop_buf: Vec::new(),
        }
    }

    /// Feeds one 1 fps grayscale frame and returns `(per_sec_phash, active_rect_in_full_frame)`.
    #[allow(clippy::cast_possible_truncation)]
    pub fn push_frame(
        &mut self,
        timestamp_ms: u64,
        gray: &[u8],
        frame_w: u32,
        frame_h: u32,
    ) -> (u64, PixelRect) {
        self.full_frame_area = (frame_w as usize).saturating_mul(frame_h as usize);
        let rect = self.spec.to_pixel_rect(frame_w, frame_h);
        if rect.width() == 0 || rect.height() == 0 {
            self.per_sec_phashes.push(0);
            return (0, rect);
        }
        crop_luma(gray, frame_w as usize, rect, &mut self.crop_buf);
        let cw = rect.width() as u32;
        let ch = rect.height() as u32;
        let (bx0, by0, bx1, by1) = self
            .borders
            .bounds(cw, ch, &self.crop_buf, DEFAULT_BAR_LIMIT);
        let active_rect = PixelRect {
            x0: rect.x0 + bx0,
            y0: rect.y0 + by0,
            x1: rect.x0 + bx1,
            y1: rect.y0 + by1,
        };
        self.last_active_rect = active_rect;
        let tw = (bx1 - bx0) as u32;
        let th = (by1 - by0) as u32;
        self.last_trimmed = (tw, th);

        // Extract trimmed grayscale frame (reuse crop_buf if no border was trimmed).
        let trimmed_pixels: Vec<u8> =
            if bx0 == 0 && by0 == 0 && bx1 == rect.width() && by1 == rect.height() {
                self.crop_buf.clone()
            } else {
                let mut trimmed = Vec::with_capacity((bx1 - bx0) * (by1 - by0));
                for y in by0..by1 {
                    let row = y * rect.width();
                    trimmed.extend_from_slice(&self.crop_buf[row + bx0..row + bx1]);
                }
                trimmed
            };
        let gf = GrayFrame {
            width: tw,
            height: th,
            pixels: &trimmed_pixels,
        };
        let phash = self.tier1.push_and_phash(&gf).unwrap_or(0);
        self.per_sec_phashes.push(phash);
        self.tier2.push(&TimedFrame {
            timestamp_ms,
            frame: gf,
        });
        (phash, active_rect)
    }

    #[must_use]
    pub fn last_active_rect(&self) -> PixelRect {
        self.last_active_rect
    }

    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn finish(self) -> RegionPhashFingerprint {
        let (tier2, tier2_crops, _) = self.tier2.finish_with_views();
        let active_area =
            (self.last_trimmed.0 as usize).saturating_mul(self.last_trimmed.1 as usize);
        let active_area_ratio = if self.full_frame_area > 0 {
            active_area as f32 / self.full_frame_area as f32
        } else {
            0.0
        };
        let static_share_x1000 = compute_static_share_x1000(&self.per_sec_phashes);
        RegionPhashFingerprint {
            spec: self.spec,
            tier1_global: self.tier1.finish(),
            tier2,
            tier2_crops,
            per_sec_phashes: self.per_sec_phashes,
            active_width: self.last_trimmed.0,
            active_height: self.last_trimmed.1,
            active_area_ratio,
            static_share_x1000,
        }
    }
}

/// Share (per mille) of consecutive 1 fps sample pairs whose pHash differs by at most 2 bits.
#[must_use]
pub fn compute_static_share_x1000(phashes: &[u64]) -> u32 {
    if phashes.len() < 2 {
        return 1000;
    }
    let pairs = phashes.len() - 1;
    let static_pairs = phashes
        .windows(2)
        .filter(|w| hamming_distance(w[0], w[1]) <= 2)
        .count();
    u32::try_from(static_pairs.saturating_mul(1000) / pairs).unwrap_or(1000)
}

/// Stored full-frame fingerprints loaded read-only from an evaluation DB.
#[derive(Debug, Clone)]
pub struct FullFrameTarget {
    pub file_id: FileId,
    pub name: String,
    pub duration_ms: u64,
    pub tier1_global: Option<u64>,
    pub scenes: Vec<SceneHash>,
    pub learned: Option<LearnedSequence>,
}

/// Verification thresholds and guards for region-vs-full-frame matching.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RegionMatchConfig {
    pub phash_max_distance: u32,
    pub min_explained_x1000: u32,
    pub min_matched_scenes: usize,
    pub min_span_ms: u64,
    pub min_area_ratio: f32,
    pub max_static_share_x1000: u32,
    pub include_region_inner_crops: bool,
    pub learned_sample_threshold: f32,
    pub learned_diff_threshold: f32,
}

impl Default for RegionMatchConfig {
    fn default() -> Self {
        Self {
            phash_max_distance: dupesift_core::DEFAULT_PARTIAL_MAX_DISTANCE,
            min_explained_x1000: 380,
            min_matched_scenes: 3,
            min_span_ms: 10_000,
            min_area_ratio: 0.04,
            max_static_share_x1000: 1000,
            include_region_inner_crops: false,
            learned_sample_threshold: SAMPLE_THRESHOLD,
            learned_diff_threshold: DIFF_THRESHOLD,
        }
    }
}

/// Result of matching one query region against one stored full-frame target on pHash.
#[derive(Debug, Clone, Serialize)]
pub struct RegionPhashMatch {
    pub region: String,
    pub family: RegionFamily,
    pub view: &'static str,
    pub matched_scenes: usize,
    pub clip_scenes: usize,
    pub explained_x1000: u32,
    pub span_ms: u64,
    pub source_offset_ms: i64,
    pub active_area_ratio: f32,
    pub static_share_x1000: u32,
    pub tier1_hamming: Option<u32>,
    pub lsh_8band_hit: bool,
}

/// Result of matching one query region against one stored full-frame target on learned embeddings.
#[derive(Debug, Clone, Serialize)]
pub struct RegionLearnedMatch {
    pub region: String,
    pub family: RegionFamily,
    pub matched_scenes: usize,
    pub clip_scenes: usize,
    pub explained_x1000: u32,
    pub span_ms: u64,
    pub source_offset_ms: i64,
    pub active_area_ratio: f32,
    pub static_share_x1000: u32,
    pub vetoed: bool,
    pub accepted: bool,
}

fn has_lsh_8band_hit(a: &[SceneHash], b: &[SceneHash]) -> bool {
    let mut table: [BTreeSet<u64>; LSH_BANDS as usize] = std::array::from_fn(|_| BTreeSet::new());
    for scene in b {
        if is_uninformative_phash(scene.phash) {
            continue;
        }
        for (band, set) in table.iter_mut().enumerate() {
            let shift = u32::try_from(band).unwrap_or(0) * LSH_BAND_BITS;
            set.insert((scene.phash >> shift) & LSH_BAND_MASK);
        }
    }
    for scene in a {
        if is_uninformative_phash(scene.phash) {
            continue;
        }
        for (band, set) in table.iter().enumerate() {
            let shift = u32::try_from(band).unwrap_or(0) * LSH_BAND_BITS;
            if set.contains(&((scene.phash >> shift) & LSH_BAND_MASK)) {
                return true;
            }
        }
    }
    false
}

fn content_span_ms(scenes: &[SceneHash]) -> Option<u64> {
    let first = scenes.iter().find(|s| !is_uninformative_phash(s.phash))?;
    let last = scenes.iter().rfind(|s| !is_uninformative_phash(s.phash))?;
    Some(last.timestamp_ms.saturating_sub(first.timestamp_ms))
}

fn covered_union_ms(alignments: &[ClipAlignment]) -> u64 {
    let mut intervals: Vec<(u64, u64)> = alignments
        .iter()
        .map(|a| (a.clip_start_ms, a.clip_end_ms))
        .filter(|(s, e)| e > s)
        .collect();
    if intervals.is_empty() {
        return 0;
    }
    intervals.sort_unstable();
    let mut covered = 0u64;
    let mut cur = intervals[0];
    for (s, e) in intervals.into_iter().skip(1) {
        if s <= cur.1 {
            cur.1 = cur.1.max(e);
        } else {
            covered += cur.1 - cur.0;
            cur = (s, e);
        }
    }
    covered + (cur.1 - cur.0)
}

fn verify_phash_scenes(
    a_scenes: &[SceneHash],
    a_dur_ms: u64,
    b_scenes: &[SceneHash],
    b_dur_ms: u64,
    target_id: FileId,
    config: RegionMatchConfig,
) -> Option<(ClipAlignment, u32, u64, bool)> {
    let params: AnchorParams = partial_clip_params_with(config.phash_max_distance)
        .with_min_matched(config.min_matched_scenes)
        .with_min_explained(config.min_explained_x1000);

    // Orient shorter sequence as clip (identical to product partial & learned_verify).
    let a_is_clip = a_scenes.len() <= b_scenes.len();
    let (clip, clip_dur, source, source_dur) = if a_is_clip {
        (a_scenes, a_dur_ms, b_scenes, b_dur_ms)
    } else {
        (b_scenes, b_dur_ms, a_scenes, a_dur_ms)
    };
    if clip.len() < params.min_scenes() || source.is_empty() {
        return None;
    }

    let max_d = params.max_distance();
    let mut votes: BTreeMap<i64, usize> = BTreeMap::new();
    for cs in clip {
        if is_uninformative_phash(cs.phash) {
            continue;
        }
        let cts = i64::try_from(cs.timestamp_ms).unwrap_or(i64::MAX);
        for ss in source {
            if is_uninformative_phash(ss.phash) {
                continue;
            }
            if hamming_distance(cs.phash, ss.phash) <= max_d {
                let sts = i64::try_from(ss.timestamp_ms).unwrap_or(i64::MAX);
                let bucket = (sts - cts).div_euclid(VOTE_BUCKET_MS);
                for b in (bucket - VOTE_SPREAD)..=(bucket + VOTE_SPREAD) {
                    *votes.entry(b).or_insert(0) += 1;
                }
            }
        }
    }
    if votes.is_empty() {
        return None;
    }

    let spacing = mean_sample_spacing_ms(clip);
    let mut solid: Vec<ClipAlignment> = Vec::new();
    for (bucket, count) in votes {
        if count < config.min_matched_scenes {
            continue;
        }
        let offset = bucket.saturating_mul(VOTE_BUCKET_MS);
        if let Some(al) = verify_alignment(clip, target_id, source, offset, params)
            && !is_hollow(&al, spacing)
            && !is_intro_outro(
                &al,
                explained_x1000(clip, &[al]),
                Some(clip_dur),
                Some(source_dur),
            )
        {
            solid.push(al);
        }
    }
    if solid.is_empty() {
        return None;
    }

    let best = solid.iter().copied().max_by(|x, y| {
        x.matched_scenes
            .cmp(&y.matched_scenes)
            .then_with(|| y.source_offset.abs().cmp(&x.source_offset.abs()))
    })?;

    let dense_sum: u64 = solid.iter().map(|a| a.clip_dense_ms).sum();
    let covered = covered_union_ms(&solid).min(dense_sum);
    let total_span = content_span_ms(clip)?;
    if total_span == 0 {
        return None;
    }
    // Product 10 s guard (#32) + configurable minimum span.
    if covered < config.min_span_ms && total_span >= 12_000 && covered * 1000 < total_span * 750 {
        return None;
    }
    let explained_x1000 = u32::try_from(covered.saturating_mul(1000) / total_span)
        .unwrap_or(1000)
        .min(1000);
    if explained_x1000 < config.min_explained_x1000 {
        return None;
    }
    let lsh_hit = has_lsh_8band_hit(clip, source);
    Some((best, explained_x1000, covered, lsh_hit))
}

fn inner_crop_scenes(scenes: &[SceneHash], crops: &[CropHashes], idx: usize) -> Vec<SceneHash> {
    scenes
        .iter()
        .zip(crops)
        .map(|(s, c)| SceneHash {
            timestamp_ms: s.timestamp_ms,
            phash: if is_uninformative_phash(s.phash) {
                0
            } else {
                c[idx]
            },
        })
        .collect()
}

/// Compares one query region's pHash fingerprint against a stored full-frame target.
#[must_use]
pub fn match_region_phash(
    query_dur_ms: u64,
    region: &RegionPhashFingerprint,
    target: &FullFrameTarget,
    config: RegionMatchConfig,
) -> Option<RegionPhashMatch> {
    if region.active_width < MIN_REGION_SIDE_PX
        || region.active_height < MIN_REGION_SIDE_PX
        || region.active_area_ratio < config.min_area_ratio
        || region.static_share_x1000 > config.max_static_share_x1000
    {
        return None;
    }
    let tier1_hamming = target
        .tier1_global
        .map(|t1| hamming_distance(region.tier1_global, t1));

    let mut best_match: Option<RegionPhashMatch> = None;
    let mut try_view = |view_name: &'static str, scenes: &[SceneHash]| {
        if let Some((al, explained_x1000, span_ms, lsh_hit)) = verify_phash_scenes(
            scenes,
            query_dur_ms,
            &target.scenes,
            target.duration_ms,
            target.file_id,
            config,
        ) {
            let cand = RegionPhashMatch {
                region: region.spec.name.to_owned(),
                family: region.spec.family,
                view: view_name,
                matched_scenes: al.matched_scenes,
                clip_scenes: al.clip_scenes,
                explained_x1000,
                span_ms,
                source_offset_ms: al.source_offset,
                active_area_ratio: region.active_area_ratio,
                static_share_x1000: region.static_share_x1000,
                tier1_hamming,
                lsh_8band_hit: lsh_hit,
            };
            let better = best_match.as_ref().is_none_or(|cur| {
                cand.matched_scenes > cur.matched_scenes
                    || (cand.matched_scenes == cur.matched_scenes
                        && cand.explained_x1000 > cur.explained_x1000)
            });
            if better {
                best_match = Some(cand);
            }
        }
    };

    try_view("full", &region.tier2.scenes);
    if config.include_region_inner_crops && region.tier2_crops.len() == region.tier2.scenes.len() {
        let c85 = inner_crop_scenes(&region.tier2.scenes, &region.tier2_crops, 0);
        try_view("crop85", &c85);
        let c70 = inner_crop_scenes(&region.tier2.scenes, &region.tier2_crops, 1);
        try_view("crop70", &c70);
    }
    best_match
}

/// Compares one query region's learned embedding sequence against a stored full-frame target
/// using product [`decide_pair_with_thresholds`] (with `phash_found = false`, so the static
/// temporal-difference veto and intro/outro/span guards always apply).
#[must_use]
pub fn match_region_learned(
    query_id: FileId,
    region_meta: &RegionPhashFingerprint,
    region_seq: &LearnedSequence,
    target: &FullFrameTarget,
    config: RegionMatchConfig,
) -> Option<RegionLearnedMatch> {
    if region_meta.active_width < MIN_REGION_SIDE_PX
        || region_meta.active_height < MIN_REGION_SIDE_PX
        || region_meta.active_area_ratio < config.min_area_ratio
        || region_meta.static_share_x1000 > config.max_static_share_x1000
    {
        return None;
    }
    let target_seq = target.learned.as_ref()?;
    let decision = decide_pair_with_thresholds(
        query_id,
        region_seq,
        target.file_id,
        target_seq,
        None,
        false,
        None,
        config.learned_sample_threshold,
        config.learned_sample_threshold,
        config.learned_diff_threshold,
    );
    let m = decision.matched?;
    let span_ms = m
        .alignment
        .clip_end_ms
        .saturating_sub(m.alignment.clip_start_ms);
    if span_ms < config.min_span_ms && m.explained_x1000 < 750 {
        return None;
    }
    Some(RegionLearnedMatch {
        region: region_meta.spec.name.to_owned(),
        family: region_meta.spec.family,
        matched_scenes: m.alignment.matched_scenes,
        clip_scenes: m.alignment.clip_scenes,
        explained_x1000: m.explained_x1000,
        span_ms,
        source_offset_ms: m.alignment.source_offset,
        active_area_ratio: region_meta.active_area_ratio,
        static_share_x1000: region_meta.static_share_x1000,
        vetoed: decision.vetoed,
        accepted: !decision.vetoed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_pattern_frame(w: usize, h: usize, seed: usize) -> Vec<u8> {
        let mut rgb = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let fx = (x * 4 / w) + (seed % 5);
                let fy = (y * 4 / h) + ((seed * 3) % 7);
                let raw = ((fx * 53 + fy * 97 + seed * 37) ^ (fx * fy * 19)) & 0xFF;
                let v = u8::try_from(raw).unwrap_or(0).max(32); // ensure non-bar luminance
                let idx = (y * w + x) * 3;
                rgb[idx] = v;
                rgb[idx + 1] = v.wrapping_add(17);
                rgb[idx + 2] = v.wrapping_sub(23);
            }
        }
        rgb
    }

    #[test]
    fn half_left_and_quadrant_regions_recover_embedded_synthetic_sequence_on_phash() {
        let w = 160usize;
        let h = 90usize;
        let orig_frames: Vec<Vec<u8>> = (0..25)
            .map(|t| synthetic_pattern_frame(w, h, t * 11 + 3))
            .collect();
        let other_frames: Vec<Vec<u8>> = (0..25)
            .map(|t| synthetic_pattern_frame(w, h, t * 29 + 1000))
            .collect();

        // Build full-frame target fingerprint for orig_frames.
        let mut t1_orig = Tier1Builder::new();
        let mut t2_orig = Tier2Builder::new();
        let mut gray = Vec::new();
        for (i, rgb) in orig_frames.iter().enumerate() {
            rgb24_to_luma(rgb, &mut gray);
            let gf = GrayFrame {
                width: u32::try_from(w).unwrap(),
                height: u32::try_from(h).unwrap(),
                pixels: &gray,
            };
            let _ = t1_orig.push_and_phash(&gf);
            t2_orig.push(&TimedFrame {
                timestamp_ms: (i as u64) * 1_000,
                frame: gf,
            });
        }
        let target = FullFrameTarget {
            file_id: FileId(1),
            name: "orig.mp4".into(),
            duration_ms: 25_000,
            tier1_global: Some(t1_orig.finish()),
            scenes: t2_orig.finish_with_views().0.scenes,
            learned: None,
        };

        // Compose a 2-split letterboxed frame (left = orig in 80x45 with top/bottom black bars,
        // right = other in 80x45 with black bars) and feed to half_l and half_r accumulators.
        let specs = specs_for_families(&[RegionFamily::HalvesLr]);
        let mut acc_l = RegionPhashAccumulator::new(specs[0]);
        let mut acc_r = RegionPhashAccumulator::new(specs[1]);
        let mut scaled = vec![0u8; (w / 2) * (h / 2) * 3];
        for i in 0..25 {
            let mut canvas = vec![0u8; w * h * 3];
            // Place orig in left half vertically centered (y = 22..67), other in right half.
            let full_rect = PixelRect {
                x0: 0,
                y0: 0,
                x1: w,
                y1: h,
            };
            // Downsample by 2x directly onto the 80x45 slot.
            for (slot_x, src_rgb) in [(0usize, &orig_frames[i]), (w / 2, &other_frames[i])] {
                for dy in 0..(h / 2) {
                    for dx in 0..(w / 2) {
                        let si = ((dy * 2) * w + (dx * 2)) * 3;
                        let di = (dy * (w / 2) + dx) * 3;
                        scaled[di..di + 3].copy_from_slice(&src_rgb[si..si + 3]);
                    }
                }
                let _ = full_rect;
                for dy in 0..(h / 2) {
                    let cy = h / 4 + dy;
                    for dx in 0..(w / 2) {
                        let di = (cy * w + slot_x + dx) * 3;
                        let si = (dy * (w / 2) + dx) * 3;
                        canvas[di..di + 3].copy_from_slice(&scaled[si..si + 3]);
                    }
                }
            }
            rgb24_to_luma(&canvas, &mut gray);
            acc_l.push_frame(
                (i as u64) * 1_000,
                &gray,
                u32::try_from(w).unwrap(),
                u32::try_from(h).unwrap(),
            );
            acc_r.push_frame(
                (i as u64) * 1_000,
                &gray,
                u32::try_from(w).unwrap(),
                u32::try_from(h).unwrap(),
            );
        }

        let fp_l = acc_l.finish();
        let fp_r = acc_r.finish();
        assert!(
            fp_l.active_area_ratio > 0.20 && fp_l.active_area_ratio < 0.30,
            "letterboxed half should trim bars to ~25% area, got {}",
            fp_l.active_area_ratio
        );

        let cfg = RegionMatchConfig::default();
        let m_l = match_region_phash(25_000, &fp_l, &target, cfg);
        let m_r = match_region_phash(25_000, &fp_r, &target, cfg);
        assert!(m_l.is_some(), "left half must recover original sequence");
        assert!(
            m_r.is_none(),
            "unrelated right half must not match original"
        );
    }

    #[test]
    fn static_corner_logo_is_rejected_by_tier2_scene_dedup_and_area_guard() {
        let w = 160usize;
        let h = 90usize;
        let static_logo = synthetic_pattern_frame(w, h, 42);
        let specs = specs_for_families(&[RegionFamily::Corners9]);
        let mut acc = RegionPhashAccumulator::new(specs[1]); // top-right
        let mut gray = Vec::new();
        for i in 0u64..30 {
            rgb24_to_luma(&static_logo, &mut gray);
            acc.push_frame(
                i * 1_000,
                &gray,
                u32::try_from(w).unwrap(),
                u32::try_from(h).unwrap(),
            );
        }
        let fp = acc.finish();
        assert_eq!(fp.static_share_x1000, 1000);
        assert!(
            fp.tier2.scenes.len() <= 1,
            "static logo must collapse to <=1 Tier2 scene, got {}",
            fp.tier2.scenes.len()
        );
    }

    #[test]
    fn crop_resize_rgb24_preserves_solid_color_and_bounds() {
        let mut rgb = vec![0u8; 40 * 20 * 3];
        for y in 0..20 {
            for x in 20..40 {
                let i = (y * 40 + x) * 3;
                rgb[i] = 100;
                rgb[i + 1] = 150;
                rgb[i + 2] = 200;
            }
        }
        let mut dst = vec![0u8; 8 * 8 * 3];
        crop_resize_rgb24(
            &rgb,
            40,
            PixelRect {
                x0: 20,
                y0: 0,
                x1: 40,
                y1: 20,
            },
            8,
            &mut dst,
        );
        for px in dst.chunks_exact(3) {
            assert_eq!(px, &[100, 150, 200]);
        }
    }
}
