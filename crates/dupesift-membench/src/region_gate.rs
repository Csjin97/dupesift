//! Offline split-screen & `PiP` pre-detector (P4-A follow-up 2).
//!
//! Operates strictly on the already-decoded 1 fps grayscale frames (zero extra decode).
//! Improvements over follow-up 1 (`777af83d`):
//! 1. **Low cost (< 1% OFF)**: downscales active frames to `80x45` via precomputed integer LUTs,
//!    samples at configurable frame stride (default `2` s), locks `BorderTracker` after initial
//!    stabilization, and accumulates all seam statistics in pure integer arithmetic (`i64`/`u32`).
//! 2. **Intro/outro exclusion**: skips frames whose timestamps fall inside product-detected
//!    intro/outro intervals (`similarity_edges.intro_outro` / `partial::is_intro_outro`), resetting
//!    temporal differencing across skipped boundaries so only the main body is analyzed.
//! 3. **Moving strip & short-clip guards**: excludes thin edge-attached strips (`< 29%` split margin,
//!    `< 24%` `PiP` side, horizontal/vertical banner anisotropy) and short clips with too few temporal
//!    pairs (`min_sampled_pairs = 8`).

use dupesift_fingerprint::{BorderTracker, DEFAULT_BAR_LIMIT};
use serde::{Deserialize, Serialize};

use crate::region_search::{PixelRect, RegionFamily, RegionSpec};

pub const GATE_W: usize = 96;
pub const GATE_H: usize = 54;
const GATE_PIXELS: usize = GATE_W * GATE_H;
const BORDER_LOCK_SAMPLES: usize = 10;

/// Tunable thresholds for [`GateAccumulator::evaluate`]. Calibrated strictly on `dev` splits.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct GateConfig {
    /// Minimum temporal RMS pixel change (0..255 luma) for a pixel to count as moving.
    pub min_pixel_rms: f32,
    /// Minimum mean interior RMS motion for a detected split cell or `PiP` box.
    pub min_interior_rms: f32,
    /// Minimum local correlation drop across a full-span split line.
    pub split_drop_thresh: f32,
    /// Minimum spatial gradient prominence (0..255) across a full-span split line.
    pub split_edge_thresh: f32,
    /// Minimum fraction of rows/cols along a split line that are moving on both sides.
    pub split_active_frac: f32,
    /// Minimum normalized distance from outer edges for full-span split lines (rejects thin
    /// lower-third news tickers & sidebars while keeping 2-way 0.50 and 3-panel 0.33/0.67).
    pub split_edge_margin_frac: f32,
    /// Per-pixel correlation drop threshold used when seeding `PiP` edge segments.
    pub pip_px_drop_thresh: f32,
    /// Minimum mean correlation drop required on EVERY interior edge of a `PiP` box.
    pub pip_drop_thresh: f32,
    /// Minimum mean spatial edge prominence required on EVERY interior edge of a `PiP` box.
    pub pip_edge_thresh: f32,
    /// Minimum moving fraction on every interior edge of a `PiP` box.
    pub pip_active_frac: f32,
    /// Minimum normalized width and height for a `PiP` box (rejects thin edge tickers/strips).
    pub min_pip_side_frac: f32,
    /// Minimum candidate area as a fraction of the active frame.
    pub min_region_area: f32,
    /// Minimum number of consecutive sampled frame-pairs required (rejects noisy short clips).
    pub min_sampled_pairs: usize,
    /// Frame sampling stride on main-body 1 fps frames (`2` = sample every 2nd main-body frame).
    pub sample_stride: usize,
    /// Horizontal/vertical gradient anisotropy threshold for rejecting edge-attached banner strips.
    pub strip_anisotropy_thresh: f32,
}

impl Default for GateConfig {
    fn default() -> Self {
        Self {
            min_pixel_rms: 3.0,
            min_interior_rms: 3.5,
            split_drop_thresh: 0.45,
            split_edge_thresh: 8.0,
            split_active_frac: 0.45,
            split_edge_margin_frac: 0.29,
            pip_px_drop_thresh: 0.35,
            pip_drop_thresh: 0.45,
            pip_edge_thresh: 8.0,
            pip_active_frac: 0.45,
            min_pip_side_frac: 0.24,
            min_region_area: 0.065,
            min_sampled_pairs: 8,
            sample_stride: 2,
            strip_anisotropy_thresh: 0.58,
        }
    }
}

/// Kind of detected layout region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectedKind {
    SplitCell,
    PipBox,
}

/// A dynamically detected split-screen cell or `PiP` rectangle in normalized `[0..1]`
/// full-frame coordinates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedRegion {
    pub label: String,
    pub kind: DetectedKind,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub area_ratio: f32,
    pub seam_drop_score: f32,
    pub edge_prom_score: f32,
    pub interior_rms: f32,
}

impl DetectedRegion {
    /// Converts this detected box into a [`RegionSpec`] compatible with
    /// [`crate::region_search::RegionPhashAccumulator`].
    #[must_use]
    pub fn to_region_spec(&self) -> RegionSpec {
        let (name, family) = match self.kind {
            DetectedKind::SplitCell => ("detected_split", RegionFamily::Quadrants),
            DetectedKind::PipBox => ("detected_pip", RegionFamily::Corners40),
        };
        RegionSpec {
            name,
            family,
            x0: self.x0,
            y0: self.y0,
            x1: self.x1,
            y1: self.y1,
        }
    }
}

/// Full gate evaluation output for one video, including continuous diagnostic scores for
/// `dev`-only threshold calibration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateResult {
    pub flagged: bool,
    pub total_frames: usize,
    pub excluded_frames: usize,
    pub sampled_frames: usize,
    pub sampled_pairs: usize,
    pub active_x0: f32,
    pub active_y0: f32,
    pub active_x1: f32,
    pub active_y1: f32,
    pub max_split_drop: f32,
    pub max_split_edge: f32,
    pub max_pip_drop: f32,
    pub max_pip_edge: f32,
    pub regions: Vec<DetectedRegion>,
}

/// Returns `true` if `ts_ms` falls inside any merged `[start_ms, end_ms]` interval.
#[must_use]
pub fn is_timestamp_excluded(ts_ms: u64, excluded: &[(u64, u64)]) -> bool {
    excluded
        .iter()
        .any(|&(start, end)| ts_ms >= start && ts_ms <= end)
}

/// Merges overlapping or adjacent `[start_ms, end_ms]` intervals in ascending order.
#[must_use]
pub fn merge_intervals(mut intervals: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    intervals.retain(|&(s, e)| e > s);
    intervals.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(intervals.len());
    for (s, e) in intervals {
        if let Some(last) = merged.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
            continue;
        }
        merged.push((s, e));
    }
    merged
}

/// Streaming single-pass low-cost accumulator for 1 fps grayscale frames.
pub struct GateAccumulator {
    borders: BorderTracker,
    border_obs_count: usize,
    frame_w: u32,
    frame_h: u32,
    active_rect: PixelRect,
    lut_rect: PixelRect,
    lut_frame_w: usize,
    x_lut0: [usize; GATE_W],
    x_lut1: [usize; GATE_W],
    y_lut: [usize; GATE_H],
    sample_stride: usize,
    total_frames: usize,
    excluded_frames: usize,
    main_frames: usize,
    sampled_frames: usize,
    sampled_pairs: usize,
    has_prev: bool,
    prev_grid: Vec<i16>,
    cur_grid: Vec<i16>,
    diff_grid: Vec<i16>,
    sum_d2: Vec<i64>,
    sum_dx1: Vec<i64>,
    sum_dx2: Vec<i64>,
    sum_dy1: Vec<i64>,
    sum_dy2: Vec<i64>,
    sum_gx: Vec<u32>,
    sum_gy: Vec<u32>,
}

impl Default for GateAccumulator {
    fn default() -> Self {
        Self::new(GateConfig::default().sample_stride)
    }
}

impl GateAccumulator {
    #[must_use]
    pub fn new(sample_stride: usize) -> Self {
        Self {
            borders: BorderTracker::new(),
            border_obs_count: 0,
            frame_w: 0,
            frame_h: 0,
            active_rect: PixelRect {
                x0: 0,
                y0: 0,
                x1: 0,
                y1: 0,
            },
            lut_rect: PixelRect {
                x0: 0,
                y0: 0,
                x1: 0,
                y1: 0,
            },
            lut_frame_w: 0,
            x_lut0: [0; GATE_W],
            x_lut1: [0; GATE_W],
            y_lut: [0; GATE_H],
            sample_stride: sample_stride.max(1),
            total_frames: 0,
            excluded_frames: 0,
            main_frames: 0,
            sampled_frames: 0,
            sampled_pairs: 0,
            has_prev: false,
            prev_grid: vec![0i16; GATE_PIXELS],
            cur_grid: vec![0i16; GATE_PIXELS],
            diff_grid: vec![0i16; GATE_PIXELS],
            sum_d2: vec![0i64; GATE_PIXELS],
            sum_dx1: vec![0i64; GATE_PIXELS],
            sum_dx2: vec![0i64; GATE_PIXELS],
            sum_dy1: vec![0i64; GATE_PIXELS],
            sum_dy2: vec![0i64; GATE_PIXELS],
            sum_gx: vec![0u32; GATE_PIXELS],
            sum_gy: vec![0u32; GATE_PIXELS],
        }
    }

    /// Feeds one 1 fps grayscale frame with no excluded intervals.
    pub fn push_frame(&mut self, gray: &[u8], frame_w: u32, frame_h: u32) {
        let ts_ms = (self.total_frames as u64) * 1_000;
        let _ = self.push_frame_at(ts_ms, gray, frame_w, frame_h, &[]);
    }

    /// Feeds one 1 fps grayscale frame at `ts_ms`, skipping frames inside `excluded`
    /// intro/outro intervals. Returns `true` if the frame was excluded.
    pub fn push_frame_at(
        &mut self,
        ts_ms: u64,
        gray: &[u8],
        frame_w: u32,
        frame_h: u32,
        excluded: &[(u64, u64)],
    ) -> bool {
        if frame_w == 0 || frame_h == 0 || gray.len() < (frame_w as usize) * (frame_h as usize) {
            return false;
        }
        self.total_frames += 1;
        if is_timestamp_excluded(ts_ms, excluded) {
            self.excluded_frames += 1;
            // Never compute a temporal difference bridging across an excluded intro/outro gap.
            self.has_prev = false;
            return true;
        }

        let main_idx = self.main_frames;
        self.main_frames += 1;
        if !main_idx.is_multiple_of(self.sample_stride) {
            return false;
        }

        self.frame_w = frame_w;
        self.frame_h = frame_h;
        if self.border_obs_count < BORDER_LOCK_SAMPLES {
            let (bx0, by0, bx1, by1) =
                self.borders
                    .bounds(frame_w, frame_h, gray, DEFAULT_BAR_LIMIT);
            self.active_rect =
                if (bx1 - bx0) * (by1 - by0) * 5 >= (frame_w as usize) * (frame_h as usize) {
                    PixelRect {
                        x0: bx0,
                        y0: by0,
                        x1: bx1,
                        y1: by1,
                    }
                } else {
                    PixelRect {
                        x0: 0,
                        y0: 0,
                        x1: frame_w as usize,
                        y1: frame_h as usize,
                    }
                };
            self.border_obs_count += 1;
        }

        self.ensure_lut(frame_w as usize);
        self.downsample_lut(gray);

        // Accumulate persistent spatial gradients in integer arithmetic.
        for y in 0..GATE_H {
            let row = y * GATE_W;
            for x in 1..GATE_W {
                self.sum_gx[row + x] +=
                    u32::from(self.cur_grid[row + x].abs_diff(self.cur_grid[row + x - 1]));
            }
            if y > 0 {
                let prev_row = (y - 1) * GATE_W;
                for x in 0..GATE_W {
                    self.sum_gy[row + x] +=
                        u32::from(self.cur_grid[row + x].abs_diff(self.cur_grid[prev_row + x]));
                }
            }
        }

        if self.has_prev {
            for i in 0..GATE_PIXELS {
                let d = self.cur_grid[i] - self.prev_grid[i];
                self.diff_grid[i] = d;
                self.sum_d2[i] += i64::from(d) * i64::from(d);
            }
            for y in 0..GATE_H {
                let row = y * GATE_W;
                for x in 1..GATE_W {
                    let dl = i64::from(self.diff_grid[row + x - 1]);
                    let dc = i64::from(self.diff_grid[row + x]);
                    self.sum_dx1[row + x] += dl * dc;
                    if x + 1 < GATE_W {
                        let dr = i64::from(self.diff_grid[row + x + 1]);
                        self.sum_dx2[row + x] += dl * dr;
                    }
                }
                if y > 0 {
                    let prev_row = (y - 1) * GATE_W;
                    for x in 0..GATE_W {
                        let du = i64::from(self.diff_grid[prev_row + x]);
                        let dc = i64::from(self.diff_grid[row + x]);
                        self.sum_dy1[row + x] += du * dc;
                    }
                }
                if y > 0 && y + 1 < GATE_H {
                    let prev_row = (y - 1) * GATE_W;
                    let next_row = (y + 1) * GATE_W;
                    for x in 0..GATE_W {
                        let du = i64::from(self.diff_grid[prev_row + x]);
                        let dd = i64::from(self.diff_grid[next_row + x]);
                        self.sum_dy2[row + x] += du * dd;
                    }
                }
            }
            self.sampled_pairs += 1;
        }

        std::mem::swap(&mut self.prev_grid, &mut self.cur_grid);
        self.has_prev = true;
        self.sampled_frames += 1;
        false
    }

    fn ensure_lut(&mut self, frame_w: usize) {
        if self.lut_rect == self.active_rect && self.lut_frame_w == frame_w {
            return;
        }
        let rect = self.active_rect;
        let sw = rect.width().max(1);
        let sh = rect.height().max(1);
        let max_x = sw - 1;
        let max_y = sh - 1;
        for dx in 0..GATE_W {
            let x0 = ((dx * 2 + 1) * sw / (GATE_W * 2)).min(max_x);
            let x1 = (x0 + 1).min(max_x);
            self.x_lut0[dx] = rect.x0 + x0;
            self.x_lut1[dx] = rect.x0 + x1;
        }
        for dy in 0..GATE_H {
            let y0 = ((dy * 2 + 1) * sh / (GATE_H * 2)).min(max_y);
            self.y_lut[dy] = (rect.y0 + y0) * frame_w;
        }
        self.lut_rect = rect;
        self.lut_frame_w = frame_w;
    }

    fn downsample_lut(&mut self, gray: &[u8]) {
        if self.active_rect.width() == 0 || self.active_rect.height() == 0 {
            self.cur_grid.fill(0);
            return;
        }
        for dy in 0..GATE_H {
            let src_row = self.y_lut[dy];
            let dst_row = dy * GATE_W;
            for dx in 0..GATE_W {
                let a = i16::from(gray[src_row + self.x_lut0[dx]]);
                let b = i16::from(gray[src_row + self.x_lut1[dx]]);
                self.cur_grid[dst_row + dx] = (a + b) >> 1;
            }
        }
    }

    /// Evaluates accumulated statistics under `config` (can be called repeatedly with different
    /// configs on `dev` without re-decoding).
    #[must_use]
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::too_many_lines
    )]
    pub fn evaluate(&self, config: GateConfig) -> GateResult {
        let fw = self.frame_w.max(1) as f32;
        let fh = self.frame_h.max(1) as f32;
        let ax0 = self.active_rect.x0 as f32 / fw;
        let ay0 = self.active_rect.y0 as f32 / fh;
        let ax1 = self.active_rect.x1 as f32 / fw;
        let ay1 = self.active_rect.y1 as f32 / fh;

        if self.sampled_pairs < config.min_sampled_pairs || self.sampled_frames < 2 {
            return GateResult {
                flagged: false,
                total_frames: self.total_frames,
                excluded_frames: self.excluded_frames,
                sampled_frames: self.sampled_frames,
                sampled_pairs: self.sampled_pairs,
                active_x0: ax0,
                active_y0: ay0,
                active_x1: ax1,
                active_y1: ay1,
                max_split_drop: 0.0,
                max_split_edge: 0.0,
                max_pip_drop: 0.0,
                max_pip_edge: 0.0,
                regions: Vec::new(),
            };
        }

        let n_diffs = self.sampled_pairs as f32;
        let n_frames = self.sampled_frames as f32;
        let rms: Vec<f32> = self
            .sum_d2
            .iter()
            .map(|&s| (s as f32 / n_diffs).sqrt())
            .collect();
        let gx: Vec<f32> = self.sum_gx.iter().map(|&s| s as f32 / n_frames).collect();
        let gy: Vec<f32> = self.sum_gy.iter().map(|&s| s as f32 / n_frames).collect();

        // Early exit for nearly static videos (slideshows / still images).
        let moving_pixels = rms.iter().filter(|&&r| r >= config.min_pixel_rms).count();
        if moving_pixels * 10 < GATE_PIXELS {
            return GateResult {
                flagged: false,
                total_frames: self.total_frames,
                excluded_frames: self.excluded_frames,
                sampled_frames: self.sampled_frames,
                sampled_pairs: self.sampled_pairs,
                active_x0: ax0,
                active_y0: ay0,
                active_x1: ax1,
                active_y1: ay1,
                max_split_drop: 0.0,
                max_split_edge: 0.0,
                max_pip_drop: 0.0,
                max_pip_edge: 0.0,
                regions: Vec::new(),
            };
        }

        // Compute per-pixel correlation maps for gap=1 and gap=2.
        let mut cx1 = vec![f32::NAN; GATE_PIXELS];
        let mut cx2 = vec![f32::NAN; GATE_PIXELS];
        let mut cy1 = vec![f32::NAN; GATE_PIXELS];
        let mut cy2 = vec![f32::NAN; GATE_PIXELS];

        for y in 0..GATE_H {
            let row = y * GATE_W;
            for x in 1..GATE_W {
                let i = row + x;
                if rms[i - 1] >= config.min_pixel_rms && rms[i] >= config.min_pixel_rms {
                    let denom = ((self.sum_d2[i - 1] as f64) * (self.sum_d2[i] as f64)).sqrt();
                    if denom > 1e-6 {
                        cx1[i] = ((self.sum_dx1[i] as f64 / denom) as f32).clamp(-1.0, 1.0);
                    }
                }
                if x + 1 < GATE_W
                    && rms[i - 1] >= config.min_pixel_rms
                    && rms[i + 1] >= config.min_pixel_rms
                {
                    let denom = ((self.sum_d2[i - 1] as f64) * (self.sum_d2[i + 1] as f64)).sqrt();
                    if denom > 1e-6 {
                        cx2[i] = ((self.sum_dx2[i] as f64 / denom) as f32).clamp(-1.0, 1.0);
                    }
                }
            }
            if y > 0 {
                let prev = (y - 1) * GATE_W;
                for x in 0..GATE_W {
                    let i = row + x;
                    let up = prev + x;
                    if rms[up] >= config.min_pixel_rms && rms[i] >= config.min_pixel_rms {
                        let denom = ((self.sum_d2[up] as f64) * (self.sum_d2[i] as f64)).sqrt();
                        if denom > 1e-6 {
                            cy1[i] = ((self.sum_dy1[i] as f64 / denom) as f32).clamp(-1.0, 1.0);
                        }
                    }
                }
            }
            if y > 0 && y + 1 < GATE_H {
                let prev = (y - 1) * GATE_W;
                let next = (y + 1) * GATE_W;
                for x in 0..GATE_W {
                    let i = row + x;
                    let up = prev + x;
                    let dn = next + x;
                    if rms[up] >= config.min_pixel_rms && rms[dn] >= config.min_pixel_rms {
                        let denom = ((self.sum_d2[up] as f64) * (self.sum_d2[dn] as f64)).sqrt();
                        if denom > 1e-6 {
                            cy2[i] = ((self.sum_dy2[i] as f64 / denom) as f32).clamp(-1.0, 1.0);
                        }
                    }
                }
            }
        }

        // Local seam contrast (sharp correlation plunge + spatial edge prominence).
        let mut drop_x = vec![0.0f32; GATE_PIXELS];
        let mut valid_x = vec![0u8; GATE_PIXELS];
        let mut edge_prom_x = vec![0.0f32; GATE_PIXELS];

        let mut drop_y = vec![0.0f32; GATE_PIXELS];
        let mut valid_y = vec![0u8; GATE_PIXELS];
        let mut edge_prom_y = vec![0.0f32; GATE_PIXELS];

        for y in 0..GATE_H {
            let row = y * GATE_W;
            for x in 1..(GATE_W - 1) {
                let i = row + x;
                let mut best_d = 0.0f32;
                let mut is_valid = false;
                let off1 = if x >= 3 && x + 3 < GATE_W { 2 } else { 1 };
                if x > off1
                    && x + off1 < GATE_W
                    && !cx1[i].is_nan()
                    && !cx1[i - off1].is_nan()
                    && !cx1[i + off1].is_nan()
                {
                    let base = cx1[i - off1].min(cx1[i + off1]);
                    best_d = best_d.max(base - cx1[i]);
                    is_valid = true;
                }
                let off2 = if x >= 3 && x + 3 < GATE_W { 2 } else { 1 };
                if x > off2
                    && x + off2 + 1 < GATE_W
                    && !cx2[i].is_nan()
                    && !cx2[i - off2].is_nan()
                    && !cx2[i + off2].is_nan()
                {
                    let base = cx2[i - off2].min(cx2[i + off2]);
                    best_d = best_d.max(base - cx2[i]);
                    is_valid = true;
                }
                if is_valid {
                    valid_x[i] = 1;
                    drop_x[i] = best_d;
                }
                let local_gx = gx[i].max(gx[i + 1]);
                let bg_gx = if x >= 3 && x + 3 < GATE_W {
                    0.5 * (gx[i - 2] + gx[i + 2])
                } else if x + 2 < GATE_W {
                    gx[i + 2]
                } else if x >= 2 {
                    gx[i - 2]
                } else {
                    0.0
                };
                edge_prom_x[i] = (local_gx - bg_gx).max(0.0);
            }
        }

        for y in 1..(GATE_H - 1) {
            let row = y * GATE_W;
            let off1 = if y >= 3 && y + 3 < GATE_H { 2 } else { 1 };
            let off2 = off1;
            for x in 0..GATE_W {
                let i = row + x;
                let mut best_d = 0.0f32;
                let mut is_valid = false;
                if y > off1 && y + off1 < GATE_H {
                    let up1 = (y - off1) * GATE_W + x;
                    let dn1 = (y + off1) * GATE_W + x;
                    if !cy1[i].is_nan() && !cy1[up1].is_nan() && !cy1[dn1].is_nan() {
                        let base = cy1[up1].min(cy1[dn1]);
                        best_d = best_d.max(base - cy1[i]);
                        is_valid = true;
                    }
                }
                if y > off2 && y + off2 + 1 < GATE_H {
                    let up2 = (y - off2) * GATE_W + x;
                    let dn2 = (y + off2) * GATE_W + x;
                    if !cy2[i].is_nan() && !cy2[up2].is_nan() && !cy2[dn2].is_nan() {
                        let base = cy2[up2].min(cy2[dn2]);
                        best_d = best_d.max(base - cy2[i]);
                        is_valid = true;
                    }
                }
                if is_valid {
                    valid_y[i] = 1;
                    drop_y[i] = best_d;
                }
                let local_gy = gy[i].max(gy[(y + 1) * GATE_W + x]);
                let bg_gy = if y >= 3 && y + 3 < GATE_H {
                    0.5 * (gy[(y - 2) * GATE_W + x] + gy[(y + 2) * GATE_W + x])
                } else if y + 2 < GATE_H {
                    gy[(y + 2) * GATE_W + x]
                } else if y >= 2 {
                    gy[(y - 2) * GATE_W + x]
                } else {
                    0.0
                };
                edge_prom_y[i] = (local_gy - bg_gy).max(0.0);
            }
        }

        let maps = SeamMaps {
            rms: &rms,
            gx: &gx,
            gy: &gy,
            drop_x: &drop_x,
            valid_x: &valid_x,
            edge_prom_x: &edge_prom_x,
            drop_y: &drop_y,
            valid_y: &valid_y,
            edge_prom_y: &edge_prom_y,
        };

        let active_norm = (ax0, ay0, ax1, ay1);
        let (split_regions, max_split_drop, max_split_edge) =
            detect_splits(&maps, config, active_norm);
        let (pip_regions, max_pip_drop, max_pip_edge) = detect_pips(&maps, config, active_norm);

        let mut regions = split_regions;
        for pip in pip_regions {
            let dup = regions
                .iter()
                .any(|existing| rect_iou(existing, &pip) > 0.70);
            if !dup {
                regions.push(pip);
            }
        }

        GateResult {
            flagged: !regions.is_empty(),
            total_frames: self.total_frames,
            excluded_frames: self.excluded_frames,
            sampled_frames: self.sampled_frames,
            sampled_pairs: self.sampled_pairs,
            active_x0: ax0,
            active_y0: ay0,
            active_x1: ax1,
            active_y1: ay1,
            max_split_drop,
            max_split_edge,
            max_pip_drop,
            max_pip_edge,
            regions,
        }
    }
}

struct SeamMaps<'a> {
    rms: &'a [f32],
    gx: &'a [f32],
    gy: &'a [f32],
    drop_x: &'a [f32],
    valid_x: &'a [u8],
    edge_prom_x: &'a [f32],
    drop_y: &'a [f32],
    valid_y: &'a [u8],
    edge_prom_y: &'a [f32],
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines
)]
fn detect_splits(
    maps: &SeamMaps<'_>,
    config: GateConfig,
    active_norm: (f32, f32, f32, f32),
) -> (Vec<DetectedRegion>, f32, f32) {
    let margin = config.split_edge_margin_frac.clamp(0.15, 0.45);
    let x_lo = ((GATE_W as f32) * margin).round() as usize;
    let x_hi = GATE_W.saturating_sub(x_lo);
    let y_lo = ((GATE_H as f32) * margin).round() as usize;
    let y_hi = GATE_H.saturating_sub(y_lo);

    let mut x_cands: Vec<(usize, f32, f32)> = Vec::new();
    let mut max_drop = 0.0f32;
    let mut max_edge = 0.0f32;

    for x in x_lo..=x_hi {
        let mut sum_d = 0.0f32;
        let mut sum_e = 0.0f32;
        let mut cnt = 0usize;
        for y in 2..(GATE_H - 2) {
            let i = y * GATE_W + x;
            if maps.valid_x[i] != 0 {
                sum_d += maps.drop_x[i];
                sum_e += maps.edge_prom_x[i];
                cnt += 1;
            }
        }
        let frac = cnt as f32 / (GATE_H - 4) as f32;
        if frac >= config.split_active_frac && cnt > 0 {
            let md = sum_d / cnt as f32;
            let me = sum_e / cnt as f32;
            if md > max_drop {
                max_drop = md;
                max_edge = me;
            }
            if md >= config.split_drop_thresh && me >= config.split_edge_thresh {
                x_cands.push((x, md, me));
            }
        }
    }

    let mut y_cands: Vec<(usize, f32, f32)> = Vec::new();
    for y in y_lo..=y_hi {
        let mut sum_d = 0.0f32;
        let mut sum_e = 0.0f32;
        let mut cnt = 0usize;
        for x in 2..(GATE_W - 2) {
            let i = y * GATE_W + x;
            if maps.valid_y[i] != 0 {
                sum_d += maps.drop_y[i];
                sum_e += maps.edge_prom_y[i];
                cnt += 1;
            }
        }
        let frac = cnt as f32 / (GATE_W - 4) as f32;
        if frac >= config.split_active_frac && cnt > 0 {
            let md = sum_d / cnt as f32;
            let me = sum_e / cnt as f32;
            if md > max_drop {
                max_drop = md;
                max_edge = me;
            }
            if md >= config.split_drop_thresh && me >= config.split_edge_thresh {
                y_cands.push((y, md, me));
            }
        }
    }

    let x_peaks = nms_lines(&x_cands, GATE_W * 20 / 100, 2);
    let mut y_peaks = nms_lines(&y_cands, GATE_H * 20 / 100, 2);

    // Reject single horizontal news-banner / scrolling-ticker strips near top or bottom edges.
    if y_peaks.len() == 1 {
        let py = y_peaks[0].0;
        let top_h = py as f32 / GATE_H as f32;
        let bot_h = (GATE_H - py) as f32 / GATE_H as f32;
        let strip_range = if top_h <= 0.36 {
            Some((0usize, py))
        } else if bot_h <= 0.36 {
            Some((py, GATE_H))
        } else {
            None
        };
        if let Some((sy0, sy1)) = strip_range {
            let (mgx, mgy) = region_mean_grad(maps.gx, maps.gy, 0, sy0, GATE_W, sy1);
            if mgx / (mgy + 1e-4) < config.strip_anisotropy_thresh {
                y_peaks.clear();
            }
        }
    }

    // Reject single vertical sidebar strips near left or right edges with strong vertical banner lines.
    let mut x_peaks = x_peaks;
    if x_peaks.len() == 1 {
        let px = x_peaks[0].0;
        let left_w = px as f32 / GATE_W as f32;
        let right_w = (GATE_W - px) as f32 / GATE_W as f32;
        let strip_range = if left_w <= 0.34 {
            Some((0usize, px))
        } else if right_w <= 0.34 {
            Some((px, GATE_W))
        } else {
            None
        };
        if let Some((sx0, sx1)) = strip_range {
            let (mgx, mgy) = region_mean_grad(maps.gx, maps.gy, sx0, 0, sx1, GATE_H);
            if mgy / (mgx + 1e-4) < config.strip_anisotropy_thresh {
                x_peaks.clear();
            }
        }
    }

    if x_peaks.is_empty() && y_peaks.is_empty() {
        return (Vec::new(), max_drop, max_edge);
    }

    let mut xs = vec![0usize];
    xs.extend(x_peaks.iter().map(|p| p.0));
    xs.push(GATE_W);
    xs.sort_unstable();

    let mut ys = vec![0usize];
    ys.extend(y_peaks.iter().map(|p| p.0));
    ys.push(GATE_H);
    ys.sort_unstable();

    let seam_drop = x_peaks
        .iter()
        .chain(&y_peaks)
        .map(|p| p.1)
        .fold(0.0f32, f32::max);
    let seam_edge = x_peaks
        .iter()
        .chain(&y_peaks)
        .map(|p| p.2)
        .fold(0.0f32, f32::max);

    let mut cells = Vec::new();
    for (ri, yw) in ys.windows(2).enumerate() {
        for (ci, xw) in xs.windows(2).enumerate() {
            let (gx0, gx1) = (xw[0], xw[1]);
            let (gy0, gy1) = (yw[0], yw[1]);
            let area = ((gx1 - gx0) * (gy1 - gy0)) as f32 / GATE_PIXELS as f32;
            if area < config.min_region_area {
                continue;
            }
            let in_rms = region_mean_rms(maps.rms, gx0, gy0, gx1, gy1);
            if in_rms < config.min_interior_rms {
                continue;
            }
            let (nx0, ny0, nx1, ny1) = map_grid_to_full(gx0, gy0, gx1, gy1, active_norm);
            cells.push(DetectedRegion {
                label: format!("split_r{ri}_c{ci}"),
                kind: DetectedKind::SplitCell,
                x0: nx0,
                y0: ny0,
                x1: nx1,
                y1: ny1,
                area_ratio: (nx1 - nx0) * (ny1 - ny0),
                seam_drop_score: seam_drop,
                edge_prom_score: seam_edge,
                interior_rms: in_rms,
            });
        }
    }
    if cells.len() < 2 {
        return (Vec::new(), max_drop, max_edge);
    }
    (cells, max_drop, max_edge)
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines
)]
fn detect_pips(
    maps: &SeamMaps<'_>,
    config: GateConfig,
    active_norm: (f32, f32, f32, f32),
) -> (Vec<DetectedRegion>, f32, f32) {
    let mut col_drop = vec![0.0f32; GATE_W * (GATE_H + 1)];
    let mut col_valid = vec![0u32; GATE_W * (GATE_H + 1)];
    let mut col_edge = vec![0.0f32; GATE_W * (GATE_H + 1)];
    for x in 0..GATE_W {
        let base = x * (GATE_H + 1);
        for y in 0..GATE_H {
            let i = y * GATE_W + x;
            col_drop[base + y + 1] = col_drop[base + y] + maps.drop_x[i];
            col_valid[base + y + 1] = col_valid[base + y] + u32::from(maps.valid_x[i]);
            col_edge[base + y + 1] = col_edge[base + y] + maps.edge_prom_x[i];
        }
    }

    let mut row_drop = vec![0.0f32; GATE_H * (GATE_W + 1)];
    let mut row_valid = vec![0u32; GATE_H * (GATE_W + 1)];
    let mut row_edge = vec![0.0f32; GATE_H * (GATE_W + 1)];
    for y in 0..GATE_H {
        let base = y * (GATE_W + 1);
        for x in 0..GATE_W {
            let i = y * GATE_W + x;
            row_drop[base + x + 1] = row_drop[base + x] + maps.drop_y[i];
            row_valid[base + x + 1] = row_valid[base + x] + u32::from(maps.valid_y[i]);
            row_edge[base + x + 1] = row_edge[base + x] + maps.edge_prom_y[i];
        }
    }

    let min_side = config.min_pip_side_frac.clamp(0.18, 0.40);
    let min_vert_len = (((GATE_H as f32) * min_side).round() as usize).max(9);
    let min_horiz_len = (((GATE_W as f32) * min_side).round() as usize).max(16);

    let mut v_scores: Vec<(usize, f32, f32)> = Vec::new();
    for x in 2..(GATE_W - 1) {
        let base = x * (GATE_H + 1);
        let mut best_seg = 0.0f32;
        for y0 in 0..=(GATE_H - min_vert_len) {
            let y1 = y0 + min_vert_len;
            let vc = col_valid[base + y1] - col_valid[base + y0];
            if (vc as f32) >= (min_vert_len as f32) * config.pip_active_frac && vc > 0 {
                let md = (col_drop[base + y1] - col_drop[base + y0]) / vc as f32;
                best_seg = best_seg.max(md);
            }
        }
        if best_seg >= config.pip_px_drop_thresh {
            v_scores.push((x, best_seg, 0.0));
        }
    }
    let mut h_scores: Vec<(usize, f32, f32)> = Vec::new();
    for y in 2..(GATE_H - 1) {
        let base = y * (GATE_W + 1);
        let mut best_seg = 0.0f32;
        for x0 in 0..=(GATE_W - min_horiz_len) {
            let x1 = x0 + min_horiz_len;
            let vc = row_valid[base + x1] - row_valid[base + x0];
            if (vc as f32) >= (min_horiz_len as f32) * config.pip_active_frac && vc > 0 {
                let md = (row_drop[base + x1] - row_drop[base + x0]) / vc as f32;
                best_seg = best_seg.max(md);
            }
        }
        if best_seg >= config.pip_px_drop_thresh {
            h_scores.push((y, best_seg, 0.0));
        }
    }

    let mut xs: Vec<usize> = nms_lines(&v_scores, 2, 12)
        .into_iter()
        .map(|p| p.0)
        .collect();
    xs.push(0);
    xs.push(GATE_W);
    xs.sort_unstable();
    xs.dedup();

    let mut ys: Vec<usize> = nms_lines(&h_scores, 2, 12)
        .into_iter()
        .map(|p| p.0)
        .collect();
    ys.push(0);
    ys.push(GATE_H);
    ys.sort_unstable();
    ys.dedup();

    let eval_vert_edge = |x: usize, y0: usize, y1: usize| -> (f32, f32, f32) {
        let len = y1.saturating_sub(y0).max(1) as f32;
        let mut best = (0.0f32, 0.0f32, 0.0f32);
        let lo = x.saturating_sub(1).max(2);
        let hi = (x + 1).min(GATE_W - 2);
        for cx in lo..=hi {
            let base = cx * (GATE_H + 1);
            let vc = col_valid[base + y1] - col_valid[base + y0];
            if vc == 0 {
                continue;
            }
            let md = (col_drop[base + y1] - col_drop[base + y0]) / vc as f32;
            let me = (col_edge[base + y1] - col_edge[base + y0]) / vc as f32;
            let frac = vc as f32 / len;
            if md > best.0 {
                best = (md, me, frac);
            }
        }
        best
    };

    let eval_horiz_edge = |y: usize, x0: usize, x1: usize| -> (f32, f32, f32) {
        let len = x1.saturating_sub(x0).max(1) as f32;
        let mut best = (0.0f32, 0.0f32, 0.0f32);
        let lo = y.saturating_sub(1).max(2);
        let hi = (y + 1).min(GATE_H - 2);
        for cy in lo..=hi {
            let base = cy * (GATE_W + 1);
            let vc = row_valid[base + x1] - row_valid[base + x0];
            if vc == 0 {
                continue;
            }
            let md = (row_drop[base + x1] - row_drop[base + x0]) / vc as f32;
            let me = (row_edge[base + x1] - row_edge[base + x0]) / vc as f32;
            let frac = vc as f32 / len;
            if md > best.0 {
                best = (md, me, frac);
            }
        }
        best
    };

    let mut max_pip_drop = 0.0f32;
    let mut max_pip_edge = 0.0f32;
    let mut cands: Vec<(f32, DetectedRegion)> = Vec::new();

    for (ix0, &x0) in xs.iter().enumerate() {
        for &x1 in &xs[(ix0 + 1)..] {
            let box_w = x1 - x0;
            if box_w < min_horiz_len || box_w > GATE_W * 68 / 100 {
                continue;
            }
            for (iy0, &y0) in ys.iter().enumerate() {
                for &y1 in &ys[(iy0 + 1)..] {
                    let box_h = y1 - y0;
                    if box_h < min_vert_len || box_h > GATE_H * 68 / 100 {
                        continue;
                    }
                    let area = (box_w * box_h) as f32 / GATE_PIXELS as f32;
                    if area < config.min_region_area || area > 0.45 {
                        continue;
                    }
                    let aspect_rel =
                        (box_w as f32 / GATE_W as f32) / (box_h as f32 / GATE_H as f32);
                    if !(0.50..=2.00).contains(&aspect_rel) {
                        continue;
                    }
                    let mut interior_edges = 0u32;
                    let mut min_drop = f32::MAX;
                    let mut min_edge = f32::MAX;
                    let mut min_frac = f32::MAX;
                    let mut sum_drop = 0.0f32;

                    if x0 > 0 {
                        interior_edges += 1;
                        let (edge_drop, edge_prom, edge_frac) = eval_vert_edge(x0, y0, y1);
                        min_drop = min_drop.min(edge_drop);
                        min_edge = min_edge.min(edge_prom);
                        min_frac = min_frac.min(edge_frac);
                        sum_drop += edge_drop;
                    }
                    if x1 < GATE_W {
                        interior_edges += 1;
                        let (edge_drop, edge_prom, edge_frac) = eval_vert_edge(x1, y0, y1);
                        min_drop = min_drop.min(edge_drop);
                        min_edge = min_edge.min(edge_prom);
                        min_frac = min_frac.min(edge_frac);
                        sum_drop += edge_drop;
                    }
                    if y0 > 0 {
                        interior_edges += 1;
                        let (edge_drop, edge_prom, edge_frac) = eval_horiz_edge(y0, x0, x1);
                        min_drop = min_drop.min(edge_drop);
                        min_edge = min_edge.min(edge_prom);
                        min_frac = min_frac.min(edge_frac);
                        sum_drop += edge_drop;
                    }
                    if y1 < GATE_H {
                        interior_edges += 1;
                        let (edge_drop, edge_prom, edge_frac) = eval_horiz_edge(y1, x0, x1);
                        min_drop = min_drop.min(edge_drop);
                        min_edge = min_edge.min(edge_prom);
                        min_frac = min_frac.min(edge_frac);
                        sum_drop += edge_drop;
                    }
                    if interior_edges < 2 {
                        continue;
                    }
                    if min_frac >= config.pip_active_frac && min_drop > max_pip_drop {
                        max_pip_drop = min_drop;
                        max_pip_edge = min_edge;
                    }
                    if min_frac < config.pip_active_frac
                        || min_drop < config.pip_drop_thresh
                        || min_edge < config.pip_edge_thresh
                    {
                        continue;
                    }

                    let in_rms = region_mean_rms(maps.rms, x0, y0, x1, y1);
                    let out_rms = outside_mean_rms(maps.rms, x0, y0, x1, y1);
                    if in_rms < config.min_interior_rms || out_rms < config.min_interior_rms {
                        continue;
                    }

                    let mean_drop = sum_drop / interior_edges as f32;
                    // Prefer tighter 4-edge inset PiPs over looser 3-edge frame-touching boxes
                    // when all 4 interior edges cleanly pass every threshold.
                    let edge_bonus = match interior_edges {
                        4 => 0.35,
                        3 => 0.08,
                        _ => 0.0,
                    };
                    let score = min_drop * 0.6 + mean_drop * 0.4 + edge_bonus;
                    let (nx0, ny0, nx1, ny1) = map_grid_to_full(x0, y0, x1, y1, active_norm);
                    cands.push((
                        score,
                        DetectedRegion {
                            label: String::new(),
                            kind: DetectedKind::PipBox,
                            x0: nx0,
                            y0: ny0,
                            x1: nx1,
                            y1: ny1,
                            area_ratio: (nx1 - nx0) * (ny1 - ny0),
                            seam_drop_score: min_drop,
                            edge_prom_score: min_edge,
                            interior_rms: in_rms,
                        },
                    ));
                }
            }
        }
    }

    cands.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut kept: Vec<DetectedRegion> = Vec::new();
    for (_, mut reg) in cands {
        if kept.iter().any(|k| rect_iou(k, &reg) > 0.30) {
            continue;
        }
        reg.label = format!("pip_{}", kept.len());
        kept.push(reg);
        if kept.len() >= 2 {
            break;
        }
    }
    (kept, max_pip_drop, max_pip_edge)
}

fn nms_lines(
    cands: &[(usize, f32, f32)],
    min_dist: usize,
    max_keep: usize,
) -> Vec<(usize, f32, f32)> {
    let mut sorted = cands.to_vec();
    sorted.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut kept: Vec<(usize, f32, f32)> = Vec::new();
    for item in sorted {
        if kept.iter().any(|k| k.0.abs_diff(item.0) < min_dist) {
            continue;
        }
        kept.push(item);
        if kept.len() >= max_keep {
            break;
        }
    }
    kept
}

#[allow(clippy::cast_precision_loss)]
fn region_mean_rms(rms: &[f32], x0: usize, y0: usize, x1: usize, y1: usize) -> f32 {
    let mut sum = 0.0f32;
    let mut cnt = 0usize;
    for y in y0..y1 {
        let row = y * GATE_W;
        for x in x0..x1 {
            sum += rms[row + x];
            cnt += 1;
        }
    }
    if cnt == 0 { 0.0 } else { sum / cnt as f32 }
}

#[allow(clippy::cast_precision_loss)]
fn region_mean_grad(
    gx: &[f32],
    gy: &[f32],
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> (f32, f32) {
    let mut sgx = 0.0f32;
    let mut sgy = 0.0f32;
    let mut cnt = 0usize;
    for y in y0..y1 {
        let row = y * GATE_W;
        for x in x0..x1 {
            sgx += gx[row + x];
            sgy += gy[row + x];
            cnt += 1;
        }
    }
    if cnt == 0 {
        (0.0, 0.0)
    } else {
        (sgx / cnt as f32, sgy / cnt as f32)
    }
}

#[allow(clippy::cast_precision_loss)]
fn outside_mean_rms(rms: &[f32], x0: usize, y0: usize, x1: usize, y1: usize) -> f32 {
    let mut sum = 0.0f32;
    let mut cnt = 0usize;
    for y in 0..GATE_H {
        let row = y * GATE_W;
        for x in 0..GATE_W {
            if x >= x0 && x < x1 && y >= y0 && y < y1 {
                continue;
            }
            sum += rms[row + x];
            cnt += 1;
        }
    }
    if cnt == 0 { 0.0 } else { sum / cnt as f32 }
}

#[allow(clippy::cast_precision_loss)]
fn map_grid_to_full(
    gx0: usize,
    gy0: usize,
    gx1: usize,
    gy1: usize,
    active_norm: (f32, f32, f32, f32),
) -> (f32, f32, f32, f32) {
    let (ax0, ay0, ax1, ay1) = active_norm;
    let aw = ax1 - ax0;
    let ah = ay1 - ay0;
    let nx0 = (ax0 + aw * (gx0 as f32 / GATE_W as f32)).clamp(0.0, 1.0);
    let ny0 = (ay0 + ah * (gy0 as f32 / GATE_H as f32)).clamp(0.0, 1.0);
    let nx1 = (ax0 + aw * (gx1 as f32 / GATE_W as f32)).clamp(nx0, 1.0);
    let ny1 = (ay0 + ah * (gy1 as f32 / GATE_H as f32)).clamp(ny0, 1.0);
    (nx0, ny0, nx1, ny1)
}

fn rect_iou(a: &DetectedRegion, b: &DetectedRegion) -> f32 {
    let ix0 = a.x0.max(b.x0);
    let iy0 = a.y0.max(b.y0);
    let ix1 = a.x1.min(b.x1);
    let iy1 = a.y1.min(b.y1);
    let inter = (ix1 - ix0).max(0.0) * (iy1 - iy0).max(0.0);
    let union = (a.x1 - a.x0) * (a.y1 - a.y0) + (b.x1 - b.x0) * (b.y1 - b.y0) - inter;
    if union <= 1e-6 { 0.0 } else { inter / union }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn coherent_video_frame(w: usize, h: usize, t: usize, seed: f32) -> Vec<u8> {
        let mut out = vec![0u8; w * h];
        let phase = t as f32 * 0.45 + seed * 3.1;
        let cut_gain = if (t / 7).is_multiple_of(2) { 1.0 } else { -0.8 };
        for y in 0..h {
            let fy = y as f32 / h as f32;
            for x in 0..w {
                let fx = x as f32 / w as f32;
                let v = 128.0
                    + 55.0 * cut_gain * (fx * 5.0 + phase).sin() * (fy * 4.0 + phase * 0.7).cos()
                    + 35.0 * ((fx * 9.0 - phase * 1.3) + (fy * 7.0 + phase * 0.9)).sin();
                out[y * w + x] = v.round().clamp(30.0, 235.0) as u8;
            }
        }
        out
    }

    #[test]
    fn normal_single_video_is_not_flagged() {
        let mut acc = GateAccumulator::default();
        for t in 0..40 {
            let frame = coherent_video_frame(320, 180, t, 1.0);
            acc.push_frame(&frame, 320, 180);
        }
        let res = acc.evaluate(GateConfig::default());
        assert!(
            !res.flagged,
            "single coherent video must not be flagged: {res:?}"
        );
    }

    #[test]
    fn split_left_right_video_is_detected_with_both_halves() {
        let mut acc = GateAccumulator::default();
        for t in 0..40 {
            let left = coherent_video_frame(160, 180, t, 1.0);
            let right = coherent_video_frame(160, 180, t * 2 + 5, 7.3);
            let mut canvas = vec![0u8; 320 * 180];
            for y in 0..180 {
                canvas[y * 320..y * 320 + 160].copy_from_slice(&left[y * 160..(y + 1) * 160]);
                canvas[y * 320 + 160..(y + 1) * 320]
                    .copy_from_slice(&right[y * 160..(y + 1) * 160]);
            }
            acc.push_frame(&canvas, 320, 180);
        }
        let res = acc.evaluate(GateConfig::default());
        assert!(res.flagged, "2-split L/R must be flagged: {res:?}");
        let splits: Vec<_> = res
            .regions
            .iter()
            .filter(|r| r.kind == DetectedKind::SplitCell)
            .collect();
        assert_eq!(splits.len(), 2, "expected 2 split cells, got {splits:?}");
        assert!(
            (splits[0].x1 - 0.5).abs() < 0.04,
            "seam near 0.5: {splits:?}"
        );
    }

    #[test]
    fn inset_pip_with_margin_is_detected_near_exact_bounds() {
        let mut acc = GateAccumulator::default();
        // 320x180 canvas with inset PiP 112x63 at (200, 107) -> normalized [0.625..0.975, 0.594..0.944]
        let (pw, ph, px, py) = (112usize, 63usize, 200usize, 107usize);
        for t in 0..40 {
            let mut canvas = coherent_video_frame(320, 180, t, 1.0);
            let pip = coherent_video_frame(pw, ph, t * 3 + 11, 9.7);
            for y in 0..ph {
                let dst = (py + y) * 320 + px;
                canvas[dst..dst + pw].copy_from_slice(&pip[y * pw..(y + 1) * pw]);
            }
            acc.push_frame(&canvas, 320, 180);
        }
        let res = acc.evaluate(GateConfig::default());
        assert!(res.flagged, "inset PiP must be flagged: {res:?}");
        let pip = res
            .regions
            .iter()
            .find(|r| r.kind == DetectedKind::PipBox)
            .expect("expected PipBox region");
        assert!((pip.x0 - 0.625).abs() < 0.04, "x0={}", pip.x0);
        assert!((pip.x1 - 0.975).abs() < 0.04, "x1={}", pip.x1);
        assert!((pip.y0 - 0.594).abs() < 0.05, "y0={}", pip.y0);
        assert!((pip.y1 - 0.944).abs() < 0.05, "y1={}", pip.y1);
    }

    #[test]
    fn static_corner_logo_is_rejected_by_interior_motion_guard() {
        let mut acc = GateAccumulator::default();
        let (lw, lh, lx, ly) = (96usize, 54usize, 210usize, 10usize);
        let static_logo = coherent_video_frame(lw, lh, 0, 4.2);
        for t in 0..40 {
            let mut canvas = coherent_video_frame(320, 180, t, 1.0);
            for y in 0..lh {
                let dst = (ly + y) * 320 + lx;
                canvas[dst..dst + lw].copy_from_slice(&static_logo[y * lw..(y + 1) * lw]);
            }
            acc.push_frame(&canvas, 320, 180);
        }
        let res = acc.evaluate(GateConfig::default());
        assert!(
            !res.flagged,
            "static corner logo must NOT be flagged: {res:?}"
        );
    }

    #[test]
    fn moving_bottom_ticker_strip_is_rejected() {
        let mut acc = GateAccumulator::default();
        // Bottom 22% strip (y=140..180 of 180) with independent scrolling/moving ticker pattern.
        for t in 0..40 {
            let mut canvas = coherent_video_frame(320, 180, t, 1.0);
            let ticker = coherent_video_frame(320, 40, t * 3 + 7, 11.1);
            canvas[140 * 320..180 * 320].copy_from_slice(&ticker);
            acc.push_frame(&canvas, 320, 180);
        }
        let res = acc.evaluate(GateConfig::default());
        assert!(
            !res.flagged,
            "thin moving bottom news ticker strip must NOT be flagged: {res:?}"
        );
    }

    #[test]
    fn short_clip_below_min_pairs_is_not_flagged() {
        let mut acc = GateAccumulator::default();
        // 14 frames at stride 2 -> 7 samples / 6 pairs < min_sampled_pairs (8)
        for t in 0..14 {
            let left = coherent_video_frame(160, 180, t, 1.0);
            let right = coherent_video_frame(160, 180, t * 2 + 5, 7.3);
            let mut canvas = vec![0u8; 320 * 180];
            for y in 0..180 {
                canvas[y * 320..y * 320 + 160].copy_from_slice(&left[y * 160..(y + 1) * 160]);
                canvas[y * 320 + 160..(y + 1) * 320]
                    .copy_from_slice(&right[y * 160..(y + 1) * 160]);
            }
            acc.push_frame(&canvas, 320, 180);
        }
        let res = acc.evaluate(GateConfig::default());
        assert!(
            !res.flagged,
            "short clip below min_sampled_pairs must NOT be flagged: {res:?}"
        );
    }

    #[test]
    fn excluded_intro_outro_split_interval_is_skipped() {
        let mut acc_with_excl = GateAccumulator::default();
        let mut acc_no_excl = GateAccumulator::default();
        let excluded = merge_intervals(vec![(0, 19_000)]);
        for t in 0..50 {
            let frame = if t < 20 {
                let left = coherent_video_frame(160, 180, t, 1.0);
                let right = coherent_video_frame(160, 180, t * 2 + 5, 7.3);
                let mut canvas = vec![0u8; 320 * 180];
                for y in 0..180 {
                    canvas[y * 320..y * 320 + 160].copy_from_slice(&left[y * 160..(y + 1) * 160]);
                    canvas[y * 320 + 160..(y + 1) * 320]
                        .copy_from_slice(&right[y * 160..(y + 1) * 160]);
                }
                canvas
            } else {
                coherent_video_frame(320, 180, t, 1.0)
            };
            let ts = (t as u64) * 1_000;
            acc_with_excl.push_frame_at(ts, &frame, 320, 180, &excluded);
            acc_no_excl.push_frame_at(ts, &frame, 320, 180, &[]);
        }
        let res_excl = acc_with_excl.evaluate(GateConfig::default());
        let res_no_excl = acc_no_excl.evaluate(GateConfig::default());
        assert!(res_excl.excluded_frames == 20);
        assert!(
            !res_excl.flagged,
            "split intro excluded -> main body must not be flagged: {res_excl:?}"
        );
        assert!(
            res_no_excl.max_split_drop > res_excl.max_split_drop + 0.15,
            "excluding split intro should sharply reduce split drop: no_excl={:.2} excl={:.2}",
            res_no_excl.max_split_drop,
            res_excl.max_split_drop
        );
    }
}
