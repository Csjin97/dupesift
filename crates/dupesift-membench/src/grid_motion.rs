//! Offline 4x4 grid temporal luminance-change comparison for evaluating whether
//! spatiotemporal change patterns separate same-background false positives from
//! true duplicates/clips without losing recall.
//!
//! Evaluation-only module: does not alter production fingerprints, DB schema, or matching.

use serde::{Deserialize, Serialize};

pub const GRID_COLS: usize = 4;
pub const GRID_ROWS: usize = 4;
pub const GRID_CELLS: usize = GRID_COLS * GRID_ROWS;
pub const FRAME_W: usize = 64;
pub const FRAME_H: usize = 36;
pub const FRAME_BYTES: usize = FRAME_W * FRAME_H;

/// Compact 1 fps 4x4 grid temporal luminance-change sequence for one video.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GridSequence {
    /// Number of decoded 1 fps grayscale frames (`raw_diffs.len() + 1` when non-empty).
    pub frame_count: usize,
    /// Per-step, per-cell mean absolute luminance change `|I[t+1] - I[t]|` in `[0.0, 255.0]`.
    pub raw_diffs: Vec<[f32; GRID_CELLS]>,
    /// Global common change removed: `raw_diffs[t][c] - frame_means[t]`.
    pub deltas: Vec<[f32; GRID_CELLS]>,
    /// Mean absolute luminance change across the whole frame at step `t`.
    pub frame_means: Vec<f32>,
    /// RMS spatial contrast of `deltas[t]` at step `t`.
    pub spatial_stds: Vec<f32>,
}

impl GridSequence {
    /// Builds a deterministic 4x4 grid temporal change sequence from packed
    /// `width * height` 8-bit grayscale frames (row-major).
    ///
    /// Both `width` and `height` must be non-zero multiples of 4.
    #[must_use]
    pub fn from_packed_gray(bytes: &[u8], width: usize, height: usize) -> Self {
        assert!(
            width > 0
                && height > 0
                && width.is_multiple_of(GRID_COLS)
                && height.is_multiple_of(GRID_ROWS),
            "frame dimensions {width}x{height} must be non-zero multiples of {GRID_COLS}x{GRID_ROWS}"
        );
        let frame_size = width * height;
        let frame_count = bytes.len() / frame_size;
        if frame_count < 2 {
            return Self {
                frame_count,
                raw_diffs: Vec::new(),
                deltas: Vec::new(),
                frame_means: Vec::new(),
                spatial_stds: Vec::new(),
            };
        }

        let cell_w = width / GRID_COLS;
        let cell_h = height / GRID_ROWS;
        #[allow(clippy::cast_precision_loss)]
        let cell_pixels = (cell_w * cell_h) as f32;
        #[allow(clippy::cast_precision_loss)]
        let cells_f = GRID_CELLS as f32;

        let steps = frame_count - 1;
        let mut raw_diffs = Vec::with_capacity(steps);
        let mut deltas = Vec::with_capacity(steps);
        let mut frame_means = Vec::with_capacity(steps);
        let mut spatial_stds = Vec::with_capacity(steps);

        for t in 0..steps {
            let prev = &bytes[t * frame_size..(t + 1) * frame_size];
            let curr = &bytes[(t + 1) * frame_size..(t + 2) * frame_size];

            let mut cell_sums = [0u32; GRID_CELLS];
            for y in 0..height {
                let row_idx = y / cell_h;
                let row_base = y * width;
                for x in 0..width {
                    let col_idx = x / cell_w;
                    let idx = row_base + x;
                    let diff = u32::from(curr[idx].abs_diff(prev[idx]));
                    cell_sums[row_idx * GRID_COLS + col_idx] += diff;
                }
            }

            let mut raw = [0.0f32; GRID_CELLS];
            let mut sum_cells = 0.0f32;
            for c in 0..GRID_CELLS {
                #[allow(clippy::cast_precision_loss)]
                let mean = cell_sums[c] as f32 / cell_pixels;
                raw[c] = mean;
                sum_cells += mean;
            }
            let frame_mean = sum_cells / cells_f;

            let mut delta = [0.0f32; GRID_CELLS];
            let mut sq_sum = 0.0f32;
            for c in 0..GRID_CELLS {
                let d = raw[c] - frame_mean;
                delta[c] = d;
                sq_sum += d * d;
            }
            let spatial_std = (sq_sum / cells_f).sqrt();

            raw_diffs.push(raw);
            deltas.push(delta);
            frame_means.push(frame_mean);
            spatial_stds.push(spatial_std);
        }

        Self {
            frame_count,
            raw_diffs,
            deltas,
            frame_means,
            spatial_stds,
        }
    }

    /// Number of adjacent-frame difference steps.
    #[must_use]
    pub fn step_count(&self) -> usize {
        self.deltas.len()
    }
}

/// Alignment information supplied by the existing matcher/DB for a candidate pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlignmentHint {
    /// Explicit partial/learned span: `t_b ~= t_a + offset` for some `offset` inside
    /// `[offset_min_s, offset_max_s]` (derived from `source_start - clip_start` and
    /// `source_end - clip_end`), evaluated inside `a`'s aligned window `[start_a_s, end_a_s)`.
    Explicit {
        offset_min_s: i32,
        offset_max_s: i32,
        start_a_s: usize,
        end_a_s: usize,
    },
    /// Full-video match (`Near` / `Whole`): expected offset 0 across full length.
    FullVideo,
    /// Alignment is missing or ambiguous -> must abstain.
    Uncertain,
}

/// Reason why a pair is abstained (kept with its existing verdict).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AbstainReason {
    UncertainAlignment,
    ShortOverlap,
    LowMotion,
}

/// Configuration for 4x4 grid temporal change comparison and abstention gates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GridCompareConfig {
    /// Search integer offsets in `[offset_min_s - offset_radius, offset_max_s + offset_radius]`.
    pub offset_radius: i32,
    /// Maximum allowed slack `offset_max_s - offset_min_s` before abstaining as `UncertainAlignment`.
    pub max_span_slack_s: i32,
    /// Minimum overlapping transition steps required to score (otherwise `ShortOverlap`).
    pub min_overlap_steps: usize,
    /// Minimum active overlapping steps where both videos show motion (otherwise `LowMotion`).
    pub min_active_steps: usize,
    /// Minimum fraction of overlapping steps that must be active (protects slide-like videos).
    pub min_active_ratio: f32,
    /// Per-step minimum whole-frame mean luminance change to count as active (`0..255`).
    pub min_step_motion: f32,
    /// Per-step minimum spatial std of `deltas[t]` to count as non-uniform motion.
    pub min_spatial_std: f32,
    /// Minimum RMS of the double-centered spatiotemporal matrix on each side.
    pub min_dc_rms: f32,
    /// Step-level spatial cosine threshold for `spatial_agree_frac`.
    pub step_agree_tau: f32,
    /// Step-level double-centered cosine threshold for `dc_step_agree_frac`.
    pub dc_step_agree_tau: f32,
    /// If true, also test horizontal mirror (`col -> 3 - col`) and pick the better orientation.
    pub allow_hflip: bool,
    /// For `FullVideo` (`Near`/`Whole`) pairs, abstain if `min(len_a, len_b)/max(len_a, len_b)` is below this.
    pub uncertain_duration_ratio: f32,
}

impl Default for GridCompareConfig {
    fn default() -> Self {
        Self {
            offset_radius: 2,
            max_span_slack_s: 15,
            min_overlap_steps: 8,
            min_active_steps: 6,
            min_active_ratio: 0.25,
            min_step_motion: 1.0,
            min_spatial_std: 0.5,
            min_dc_rms: 0.35,
            step_agree_tau: 0.50,
            dc_step_agree_tau: 0.30,
            allow_hflip: true,
            uncertain_duration_ratio: 0.85,
        }
    }
}

/// Quantitative similarity metrics computed from the 4x4 grid temporal change sequences.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GridMetrics {
    pub best_offset_s: i32,
    pub hflip_used: bool,
    pub overlap_steps: usize,
    pub active_steps: usize,
    pub active_ratio: f32,
    pub dc_rms_a: f32,
    pub dc_rms_b: f32,
    /// Mean per-step spatial cosine of `delta[t]` (frame-mean removed only).
    pub spatial_cos_mean: f32,
    /// Median per-step spatial cosine of `delta[t]`.
    pub spatial_cos_median: f32,
    /// Fraction of active steps with spatial cosine >= `step_agree_tau`.
    pub spatial_agree_frac: f32,
    /// Double-centered (frame-mean + cell-time-mean removed) spatiotemporal cosine across `(t, c)`.
    pub dc_cos: f32,
    /// Double-centered spatiotemporal cosine on `ln(1 + raw_diff)` (reduces single-cut outlier dominance).
    pub dc_log_cos: f32,
    /// Time-centered-only spatiotemporal cosine on `raw_diff` (removes static mask, keeps global timing).
    pub raw_tc_cos: f32,
    /// Mean per-step cosine of double-centered vectors `DC[t]` over active steps.
    pub dc_step_cos_mean: f32,
    /// Fraction of active steps with `cos(DC_a[t], DC_b[t]) >= dc_step_agree_tau`.
    pub dc_step_agree_frac: f32,
    /// Energy-weighted average per-cell temporal Pearson correlation of `delta[·][c]`.
    pub cell_temporal_corr: f32,
    /// Best `dc_cos` without horizontal mirror (to measure hflip impact directly).
    pub dc_cos_no_hflip: f32,
    /// Best `spatial_cos_mean` without horizontal mirror.
    pub spatial_cos_no_hflip: f32,
}

/// Evaluation outcome for one pair.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum GridVerdict {
    Abstained(AbstainReason),
    Scored(GridMetrics),
}

const HFLIP_MAP: [usize; GRID_CELLS] = [
    3, 2, 1, 0, // row 0
    7, 6, 5, 4, // row 1
    11, 10, 9, 8, // row 2
    15, 14, 13, 12, // row 3
];

fn dot16(a: &[f32; GRID_CELLS], b: &[f32; GRID_CELLS], hflip_b: bool) -> f32 {
    let mut acc = 0.0f32;
    if hflip_b {
        for c in 0..GRID_CELLS {
            acc += a[c] * b[HFLIP_MAP[c]];
        }
    } else {
        for c in 0..GRID_CELLS {
            acc += a[c] * b[c];
        }
    }
    acc
}

fn norm16(v: &[f32; GRID_CELLS]) -> f32 {
    let mut acc = 0.0f32;
    for &x in v {
        acc += x * x;
    }
    acc.sqrt()
}

fn cosine16(a: &[f32; GRID_CELLS], b: &[f32; GRID_CELLS], hflip_b: bool) -> f32 {
    let na = norm16(a);
    let nb = norm16(b);
    if na <= 1e-6 || nb <= 1e-6 {
        return 0.0;
    }
    (dot16(a, b, hflip_b) / (na * nb)).clamp(-1.0, 1.0)
}

fn median_f32(values: &mut [f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f32::total_cmp);
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        0.5 * (values[mid - 1] + values[mid])
    } else {
        values[mid]
    }
}

struct OffsetEval {
    metrics: GridMetrics,
    low_motion: bool,
}

#[allow(clippy::too_many_lines)]
fn eval_at_offset(
    a: &GridSequence,
    b: &GridSequence,
    win_start_a: usize,
    win_end_a: usize,
    offset_s: i32,
    hflip_b: bool,
    cfg: &GridCompareConfig,
) -> Option<OffsetEval> {
    let len_a = a.step_count();
    let len_b = b.step_count();
    let eff_end_a = win_end_a.min(len_a);
    let eff_start_a = win_start_a.min(eff_end_a);

    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for left_step in eff_start_a..eff_end_a {
        let Ok(left_t) = i64::try_from(left_step) else {
            continue;
        };
        let right_t = left_t + i64::from(offset_s);
        if right_t < 0 {
            continue;
        }
        let Ok(right_step) = usize::try_from(right_t) else {
            continue;
        };
        if right_step < len_b {
            pairs.push((left_step, right_step));
        }
    }

    let overlap_steps = pairs.len();
    if overlap_steps < cfg.min_overlap_steps {
        return None;
    }

    // 1. Per-step spatial cosine (literal frame-mean-removed delta[t]) over active steps.
    let mut spatial_cosines = Vec::with_capacity(overlap_steps);
    let mut spatial_agree = 0usize;
    let mut active_indices = Vec::with_capacity(overlap_steps);

    for (idx, &(ta, tb)) in pairs.iter().enumerate() {
        let active_a =
            a.frame_means[ta] >= cfg.min_step_motion && a.spatial_stds[ta] >= cfg.min_spatial_std;
        let active_b =
            b.frame_means[tb] >= cfg.min_step_motion && b.spatial_stds[tb] >= cfg.min_spatial_std;
        if active_a && active_b {
            let cos = cosine16(&a.deltas[ta], &b.deltas[tb], hflip_b);
            spatial_cosines.push(cos);
            if cos >= cfg.step_agree_tau {
                spatial_agree += 1;
            }
            active_indices.push(idx);
        }
    }

    let active_steps = active_indices.len();
    #[allow(clippy::cast_precision_loss)]
    let active_ratio = active_steps as f32 / overlap_steps as f32;

    let (spatial_cos_mean, spatial_cos_median, spatial_agree_frac) = if active_steps == 0 {
        (0.0, 0.0, 0.0)
    } else {
        #[allow(clippy::cast_precision_loss)]
        let denom = active_steps as f32;
        let mean = spatial_cosines.iter().sum::<f32>() / denom;
        let mut sorted = spatial_cosines;
        let med = median_f32(&mut sorted);
        #[allow(clippy::cast_precision_loss)]
        let agree_frac = spatial_agree as f32 / denom;
        (mean, med, agree_frac)
    };

    // 2. Double-centered spatiotemporal matrix DC[t][c] = delta[t][c] - mean_t(delta[·][c])
    //    computed over the full overlapping window (so static spatial masks like fixed PiP
    //    boxes or letterbox borders cancel out completely).
    #[allow(clippy::cast_precision_loss)]
    let ov_f = overlap_steps as f32;
    let mut mean_a = [0.0f32; GRID_CELLS];
    let mut mean_b = [0.0f32; GRID_CELLS];
    for &(ta, tb) in &pairs {
        let da = &a.deltas[ta];
        let db = &b.deltas[tb];
        for c in 0..GRID_CELLS {
            mean_a[c] += da[c];
            mean_b[c] += if hflip_b { db[HFLIP_MAP[c]] } else { db[c] };
        }
    }
    for c in 0..GRID_CELLS {
        mean_a[c] /= ov_f;
        mean_b[c] /= ov_f;
    }

    let mut dc_dot = 0.0f64;
    let mut dc_sq_a = 0.0f64;
    let mut dc_sq_b = 0.0f64;
    let mut cell_dot = [0.0f64; GRID_CELLS];
    let mut cell_sq_a = [0.0f64; GRID_CELLS];
    let mut cell_sq_b = [0.0f64; GRID_CELLS];

    // Also compute log-compressed double-centered cosine (`ln(1 + raw_diff)`) and
    // time-centered-only `raw_diff` cosine across `(t, c)`.
    let mut raw_mean_a = [0.0f32; GRID_CELLS];
    let mut raw_mean_b = [0.0f32; GRID_CELLS];
    let mut log_d_a: Vec<[f32; GRID_CELLS]> = Vec::with_capacity(overlap_steps);
    let mut log_d_b: Vec<[f32; GRID_CELLS]> = Vec::with_capacity(overlap_steps);
    let mut log_mean_a = [0.0f32; GRID_CELLS];
    let mut log_mean_b = [0.0f32; GRID_CELLS];
    #[allow(clippy::cast_precision_loss)]
    let cells_f = GRID_CELLS as f32;
    for &(ta, tb) in &pairs {
        let ra = &a.raw_diffs[ta];
        let rb = &b.raw_diffs[tb];
        let mut la = [0.0f32; GRID_CELLS];
        let mut lb = [0.0f32; GRID_CELLS];
        let mut log_sum_left = 0.0f32;
        let mut log_sum_right = 0.0f32;
        for c in 0..GRID_CELLS {
            let rva = ra[c];
            let rvb = if hflip_b { rb[HFLIP_MAP[c]] } else { rb[c] };
            raw_mean_a[c] += rva;
            raw_mean_b[c] += rvb;
            let lva = rva.ln_1p();
            let lvb = rvb.ln_1p();
            la[c] = lva;
            lb[c] = lvb;
            log_sum_left += lva;
            log_sum_right += lvb;
        }
        let log_mean_left = log_sum_left / cells_f;
        let log_mean_right = log_sum_right / cells_f;
        for c in 0..GRID_CELLS {
            la[c] -= log_mean_left;
            lb[c] -= log_mean_right;
            log_mean_a[c] += la[c];
            log_mean_b[c] += lb[c];
        }
        log_d_a.push(la);
        log_d_b.push(lb);
    }
    for c in 0..GRID_CELLS {
        raw_mean_a[c] /= ov_f;
        raw_mean_b[c] /= ov_f;
        log_mean_a[c] /= ov_f;
        log_mean_b[c] /= ov_f;
    }

    let mut dclog_dot = 0.0f64;
    let mut dclog_sq_a = 0.0f64;
    let mut dclog_sq_b = 0.0f64;
    let mut rawtc_dot = 0.0f64;
    let mut rawtc_sq_a = 0.0f64;
    let mut rawtc_sq_b = 0.0f64;

    let mut dc_step_cos_sum = 0.0f32;
    let mut dc_step_agree = 0usize;
    let mut dc_step_count = 0usize;

    for (idx, &(ta, tb)) in pairs.iter().enumerate() {
        let da = &a.deltas[ta];
        let db = &b.deltas[tb];
        let ra = &a.raw_diffs[ta];
        let rb = &b.raw_diffs[tb];
        let la = &log_d_a[idx];
        let lb = &log_d_b[idx];
        let mut ca = [0.0f32; GRID_CELLS];
        let mut cb = [0.0f32; GRID_CELLS];
        for c in 0..GRID_CELLS {
            let va = da[c] - mean_a[c];
            let vb = (if hflip_b { db[HFLIP_MAP[c]] } else { db[c] }) - mean_b[c];
            ca[c] = va;
            cb[c] = vb;
            let fa = f64::from(va);
            let fb = f64::from(vb);
            dc_dot += fa * fb;
            dc_sq_a += fa * fa;
            dc_sq_b += fb * fb;
            cell_dot[c] += fa * fb;
            cell_sq_a[c] += fa * fa;
            cell_sq_b[c] += fb * fb;

            let lfa = f64::from(la[c] - log_mean_a[c]);
            let lfb = f64::from(lb[c] - log_mean_b[c]);
            dclog_dot += lfa * lfb;
            dclog_sq_a += lfa * lfa;
            dclog_sq_b += lfb * lfb;

            let rfa = f64::from(ra[c] - raw_mean_a[c]);
            let rfb = f64::from((if hflip_b { rb[HFLIP_MAP[c]] } else { rb[c] }) - raw_mean_b[c]);
            rawtc_dot += rfa * rfb;
            rawtc_sq_a += rfa * rfa;
            rawtc_sq_b += rfb * rfb;
        }
        if active_indices.binary_search(&idx).is_ok() {
            let step_cos = cosine16(&ca, &cb, false);
            dc_step_cos_sum += step_cos;
            if step_cos >= cfg.dc_step_agree_tau {
                dc_step_agree += 1;
            }
            dc_step_count += 1;
        }
    }

    #[allow(clippy::cast_precision_loss)]
    let total_entries = (overlap_steps * GRID_CELLS) as f64;
    #[allow(clippy::cast_possible_truncation)]
    let dc_rms_a = (dc_sq_a / total_entries).sqrt() as f32;
    #[allow(clippy::cast_possible_truncation)]
    let dc_rms_b = (dc_sq_b / total_entries).sqrt() as f32;

    #[allow(clippy::cast_possible_truncation)]
    let dc_cos = if dc_sq_a > 1e-12 && dc_sq_b > 1e-12 {
        (dc_dot / (dc_sq_a.sqrt() * dc_sq_b.sqrt())).clamp(-1.0, 1.0) as f32
    } else {
        0.0
    };
    #[allow(clippy::cast_possible_truncation)]
    let dc_log_cos = if dclog_sq_a > 1e-12 && dclog_sq_b > 1e-12 {
        (dclog_dot / (dclog_sq_a.sqrt() * dclog_sq_b.sqrt())).clamp(-1.0, 1.0) as f32
    } else {
        0.0
    };
    #[allow(clippy::cast_possible_truncation)]
    let raw_tc_cos = if rawtc_sq_a > 1e-12 && rawtc_sq_b > 1e-12 {
        (rawtc_dot / (rawtc_sq_a.sqrt() * rawtc_sq_b.sqrt())).clamp(-1.0, 1.0) as f32
    } else {
        0.0
    };

    // Energy-weighted average per-cell temporal correlation (same weighting as active cells).
    let mut w_corr_sum = 0.0f64;
    let mut w_sum = 0.0f64;
    for c in 0..GRID_CELLS {
        let denom = (cell_sq_a[c] * cell_sq_b[c]).sqrt();
        if denom > 1e-9 {
            let r = (cell_dot[c] / denom).clamp(-1.0, 1.0);
            w_corr_sum += denom * r;
            w_sum += denom;
        }
    }
    #[allow(clippy::cast_possible_truncation)]
    let cell_temporal_corr = if w_sum > 1e-9 {
        (w_corr_sum / w_sum).clamp(-1.0, 1.0) as f32
    } else {
        0.0
    };

    let (dc_step_cos_mean, dc_step_agree_frac) = if dc_step_count == 0 {
        (0.0, 0.0)
    } else {
        #[allow(clippy::cast_precision_loss)]
        let denom = dc_step_count as f32;
        #[allow(clippy::cast_precision_loss)]
        let agree_frac = dc_step_agree as f32 / denom;
        (dc_step_cos_sum / denom, agree_frac)
    };

    let low_motion = active_steps < cfg.min_active_steps
        || active_ratio < cfg.min_active_ratio
        || dc_rms_a < cfg.min_dc_rms
        || dc_rms_b < cfg.min_dc_rms;

    Some(OffsetEval {
        metrics: GridMetrics {
            best_offset_s: offset_s,
            hflip_used: hflip_b,
            overlap_steps,
            active_steps,
            active_ratio,
            dc_rms_a,
            dc_rms_b,
            spatial_cos_mean,
            spatial_cos_median,
            spatial_agree_frac,
            dc_cos,
            dc_log_cos,
            raw_tc_cos,
            dc_step_cos_mean,
            dc_step_agree_frac,
            cell_temporal_corr,
            dc_cos_no_hflip: dc_cos,
            spatial_cos_no_hflip: spatial_cos_mean,
        },
        low_motion,
    })
}

/// Compares two 4x4 grid temporal-change sequences near the given alignment hint.
///
/// Low-motion, static, short-overlap, and uncertain-alignment pairs return
/// [`GridVerdict::Abstained`] so the caller preserves the existing match verdict.
#[must_use]
pub fn compare_grid_sequences(
    a: &GridSequence,
    b: &GridSequence,
    hint: AlignmentHint,
    cfg: &GridCompareConfig,
) -> GridVerdict {
    let (off_min, off_max, win_start_a, win_end_a) = match hint {
        AlignmentHint::Uncertain => {
            return GridVerdict::Abstained(AbstainReason::UncertainAlignment);
        }
        AlignmentHint::FullVideo => {
            let la = a.step_count();
            let lb = b.step_count();
            let min_l = la.min(lb);
            let max_l = la.max(lb);
            if max_l == 0 {
                return GridVerdict::Abstained(AbstainReason::ShortOverlap);
            }
            #[allow(clippy::cast_precision_loss)]
            let ratio = min_l as f32 / max_l as f32;
            if ratio < cfg.uncertain_duration_ratio {
                return GridVerdict::Abstained(AbstainReason::UncertainAlignment);
            }
            (0, 0, 0, la)
        }
        AlignmentHint::Explicit {
            offset_min_s,
            offset_max_s,
            start_a_s,
            end_a_s,
        } => {
            if end_a_s <= start_a_s || offset_max_s < offset_min_s {
                return GridVerdict::Abstained(AbstainReason::UncertainAlignment);
            }
            if offset_max_s - offset_min_s > cfg.max_span_slack_s {
                return GridVerdict::Abstained(AbstainReason::UncertainAlignment);
            }
            (offset_min_s, offset_max_s, start_a_s, end_a_s)
        }
    };

    let mut best_normal: Option<OffsetEval> = None;
    let mut best_any: Option<OffsetEval> = None;
    let mut saw_overlap = false;

    for off in (off_min - cfg.offset_radius)..=(off_max + cfg.offset_radius) {
        if let Some(ev) = eval_at_offset(a, b, win_start_a, win_end_a, off, false, cfg) {
            saw_overlap = true;
            if best_normal
                .as_ref()
                .is_none_or(|cur| ev.metrics.dc_cos > cur.metrics.dc_cos)
            {
                best_normal = Some(OffsetEval {
                    metrics: ev.metrics,
                    low_motion: ev.low_motion,
                });
            }
            if best_any
                .as_ref()
                .is_none_or(|cur| ev.metrics.dc_cos > cur.metrics.dc_cos)
            {
                best_any = Some(ev);
            }
        }
        if cfg.allow_hflip
            && let Some(ev) = eval_at_offset(a, b, win_start_a, win_end_a, off, true, cfg)
        {
            saw_overlap = true;
            if best_any
                .as_ref()
                .is_none_or(|cur| ev.metrics.dc_cos > cur.metrics.dc_cos)
            {
                best_any = Some(ev);
            }
        }
    }

    if !saw_overlap {
        return GridVerdict::Abstained(AbstainReason::ShortOverlap);
    }

    let Some(mut chosen) = best_any else {
        return GridVerdict::Abstained(AbstainReason::ShortOverlap);
    };
    if chosen.low_motion {
        return GridVerdict::Abstained(AbstainReason::LowMotion);
    }
    if let Some(norm) = best_normal {
        chosen.metrics.dc_cos_no_hflip = norm.metrics.dc_cos;
        chosen.metrics.spatial_cos_no_hflip = norm.metrics.spatial_cos_mean;
    }
    GridVerdict::Scored(chosen.metrics)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_frame_from_cells(cells: &[u8; GRID_CELLS]) -> Vec<u8> {
        let mut buf = vec![0u8; FRAME_BYTES];
        let cell_w = FRAME_W / GRID_COLS;
        let cell_h = FRAME_H / GRID_ROWS;
        for y in 0..FRAME_H {
            let r = y / cell_h;
            for x in 0..FRAME_W {
                let c = x / cell_w;
                buf[y * FRAME_W + x] = cells[r * GRID_COLS + c];
            }
        }
        buf
    }

    fn lcg_next(state: &mut u64) -> u8 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        ((*state >> 33) & 0xff) as u8
    }

    fn make_random_video(seed: u64, frames: usize) -> Vec<u8> {
        let mut s = seed;
        let mut out = Vec::with_capacity(frames * FRAME_BYTES);
        for _ in 0..frames {
            let mut cells = [0u8; GRID_CELLS];
            for cell in &mut cells {
                *cell = lcg_next(&mut s);
            }
            out.extend_from_slice(&synth_frame_from_cells(&cells));
        }
        out
    }

    fn make_same_backdrop_pip(seed: u64, frames: usize) -> Vec<u8> {
        let mut s = seed;
        let mut out = Vec::with_capacity(frames * FRAME_BYTES);
        let backdrop = [40u8; GRID_CELLS];
        for _ in 0..frames {
            let mut cells = backdrop;
            // Central 2x2 cells: (1,1)=5, (1,2)=6, (2,1)=9, (2,2)=10
            for &idx in &[5usize, 6, 9, 10] {
                cells[idx] = lcg_next(&mut s);
            }
            out.extend_from_slice(&synth_frame_from_cells(&cells));
        }
        out
    }

    #[test]
    fn deterministic_grid_sequence_and_scores() {
        let raw_a = make_random_video(101, 24);
        let raw_b = make_random_video(202, 24);
        let seq_a1 = GridSequence::from_packed_gray(&raw_a, FRAME_W, FRAME_H);
        let seq_a2 = GridSequence::from_packed_gray(&raw_a, FRAME_W, FRAME_H);
        let seq_b = GridSequence::from_packed_gray(&raw_b, FRAME_W, FRAME_H);
        assert_eq!(seq_a1, seq_a2);

        let cfg = GridCompareConfig::default();
        let v1 = compare_grid_sequences(&seq_a1, &seq_b, AlignmentHint::FullVideo, &cfg);
        let v2 = compare_grid_sequences(&seq_a2, &seq_b, AlignmentHint::FullVideo, &cfg);
        assert_eq!(v1, v2);
    }

    #[test]
    fn identical_and_brightness_shifted_copies_score_high() {
        let raw_a = make_random_video(42, 30);
        // Shift luminance uniformly (+18, clamped) and add subtle per-frame uniform flicker
        // (all cells shifted by the same amount on alternating frames).
        let mut raw_b = raw_a.clone();
        for t in 0..30 {
            let base = t * FRAME_BYTES;
            let shift: i16 = if t % 2 == 0 { 16 } else { 10 };
            for px in &mut raw_b[base..base + FRAME_BYTES] {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                {
                    *px = (i16::from(*px) + shift).clamp(0, 255) as u8;
                }
            }
        }
        let seq_a = GridSequence::from_packed_gray(&raw_a, FRAME_W, FRAME_H);
        let seq_b = GridSequence::from_packed_gray(&raw_b, FRAME_W, FRAME_H);
        let cfg = GridCompareConfig::default();
        match compare_grid_sequences(&seq_a, &seq_b, AlignmentHint::FullVideo, &cfg) {
            GridVerdict::Scored(m) => {
                assert_eq!(m.best_offset_s, 0);
                assert!(
                    m.spatial_cos_mean > 0.90,
                    "spatial_cos_mean too low: {}",
                    m.spatial_cos_mean
                );
                assert!(m.dc_cos > 0.90, "dc_cos too low: {}", m.dc_cos);
            }
            GridVerdict::Abstained(r) => panic!("unexpected abstain: {r:?}"),
        }
    }

    #[test]
    fn same_static_backdrop_different_center_pip_separates_dc_vs_spatial() {
        let raw_a = make_same_backdrop_pip(1111, 45);
        let raw_b = make_same_backdrop_pip(9999, 45);
        let seq_a = GridSequence::from_packed_gray(&raw_a, FRAME_W, FRAME_H);
        let seq_b = GridSequence::from_packed_gray(&raw_b, FRAME_W, FRAME_H);
        let cfg = GridCompareConfig::default();

        match compare_grid_sequences(&seq_a, &seq_b, AlignmentHint::FullVideo, &cfg) {
            GridVerdict::Scored(m) => {
                // Static outer 12 cells make frame-mean-only spatial cosine deceptively high!
                assert!(
                    m.spatial_cos_mean > 0.60,
                    "expected spatial mask contamination, got {}",
                    m.spatial_cos_mean
                );
                // Double-centered spatiotemporal cosine cancels the static spatial mask.
                assert!(
                    m.dc_cos < 0.30,
                    "expected low dc_cos on unrelated PiP, got {}",
                    m.dc_cos
                );
            }
            GridVerdict::Abstained(r) => panic!("unexpected abstain: {r:?}"),
        }
    }

    #[test]
    fn horizontal_mirror_recovers_with_hflip_check() {
        let raw_a = make_random_video(77, 30);
        let mut raw_mirror = vec![0u8; raw_a.len()];
        for t in 0..30 {
            let base = t * FRAME_BYTES;
            for y in 0..FRAME_H {
                for x in 0..FRAME_W {
                    raw_mirror[base + y * FRAME_W + (FRAME_W - 1 - x)] =
                        raw_a[base + y * FRAME_W + x];
                }
            }
        }
        let seq_a = GridSequence::from_packed_gray(&raw_a, FRAME_W, FRAME_H);
        let seq_m = GridSequence::from_packed_gray(&raw_mirror, FRAME_W, FRAME_H);
        let cfg = GridCompareConfig::default();

        match compare_grid_sequences(&seq_a, &seq_m, AlignmentHint::FullVideo, &cfg) {
            GridVerdict::Scored(m) => {
                assert!(m.hflip_used, "mirror pair should pick hflip orientation");
                assert!(m.dc_cos > 0.99, "mirrored dc_cos={}", m.dc_cos);
                assert!(
                    m.dc_cos_no_hflip < 0.30,
                    "unflipped dc_cos should be low, got {}",
                    m.dc_cos_no_hflip
                );
            }
            GridVerdict::Abstained(r) => panic!("unexpected abstain: {r:?}"),
        }
    }

    #[test]
    fn static_and_slide_sequences_abstain() {
        // Slide deck: 30 frames with only 2 slide cuts (at t=10 and t=20).
        let mut slide_a = Vec::with_capacity(30 * FRAME_BYTES);
        let mut slide_b = Vec::with_capacity(30 * FRAME_BYTES);
        let s0 = synth_frame_from_cells(&[30; GRID_CELLS]);
        let s1 = synth_frame_from_cells(&[
            20, 200, 20, 200, 20, 200, 20, 200, 20, 200, 20, 200, 20, 200, 20, 200,
        ]);
        let s2 = synth_frame_from_cells(&[
            180, 180, 10, 10, 180, 180, 10, 10, 10, 10, 180, 180, 10, 10, 180, 180,
        ]);
        for t in 0..30 {
            let f = if t < 10 {
                &s0
            } else if t < 20 {
                &s1
            } else {
                &s2
            };
            slide_a.extend_from_slice(f);
            slide_b.extend_from_slice(f);
        }
        let seq_a = GridSequence::from_packed_gray(&slide_a, FRAME_W, FRAME_H);
        let seq_b = GridSequence::from_packed_gray(&slide_b, FRAME_W, FRAME_H);
        let cfg = GridCompareConfig::default();
        assert_eq!(
            compare_grid_sequences(&seq_a, &seq_b, AlignmentHint::FullVideo, &cfg),
            GridVerdict::Abstained(AbstainReason::LowMotion)
        );
    }

    #[test]
    fn uncertain_alignment_and_short_overlap_abstain() {
        let raw_long = make_random_video(5, 45);
        let raw_short = make_random_video(6, 25);
        let seq_long = GridSequence::from_packed_gray(&raw_long, FRAME_W, FRAME_H);
        let seq_short = GridSequence::from_packed_gray(&raw_short, FRAME_W, FRAME_H);
        let cfg = GridCompareConfig::default();

        assert_eq!(
            compare_grid_sequences(&seq_long, &seq_short, AlignmentHint::Uncertain, &cfg),
            GridVerdict::Abstained(AbstainReason::UncertainAlignment)
        );
        // 24 / 44 = 0.545 < 0.85 -> uncertain full-video alignment
        assert_eq!(
            compare_grid_sequences(&seq_long, &seq_short, AlignmentHint::FullVideo, &cfg),
            GridVerdict::Abstained(AbstainReason::UncertainAlignment)
        );
        // Explicit overlap shorter than min_overlap_steps (8)
        assert_eq!(
            compare_grid_sequences(
                &seq_long,
                &seq_short,
                AlignmentHint::Explicit {
                    offset_min_s: 0,
                    offset_max_s: 0,
                    start_a_s: 0,
                    end_a_s: 5,
                },
                &cfg
            ),
            GridVerdict::Abstained(AbstainReason::ShortOverlap)
        );
        // Excessive span slack (> max_span_slack_s) -> UncertainAlignment
        assert_eq!(
            compare_grid_sequences(
                &seq_long,
                &seq_short,
                AlignmentHint::Explicit {
                    offset_min_s: 0,
                    offset_max_s: 20,
                    start_a_s: 0,
                    end_a_s: 20,
                },
                &cfg
            ),
            GridVerdict::Abstained(AbstainReason::UncertainAlignment)
        );
    }
}
