//! Precise scan, level 1: learned (SSCD) window candidates (route [`Route::Learned`]).
//!
//! Per-second embeddings (L2-normalized, stored as int8) are mean-pooled over 8 s windows with a 4 s
//! hop, L2-normalized and quantized to int8. Two files are candidates when any pair of their windows
//! has cosine >= the level-1 threshold ([`Level1Params::threshold`]). Pooling is the exact math of
//! the E2 research scripts (`compute_8s_pooled_windows` / `max_pooled_window_sim` in
//! `run_e2_gating.py` and `run_final_union_evaluation.py`, removed from `scripts/research/`; see
//! `git show d6d6b905:scripts/research/<name>`). Windows are optionally projected by a
//! pinned PCA matrix ([`crate::learned_index::Projection`]) before quantization.
//!
//! Search backends sit behind [`crate::learned_index::WindowSearch`]: this module's exact brute-force
//! scan ([`WindowIndex`]) and an inverted file over k-means lists (`learned_index`). Backends are judged
//! on the final relations after verification (FP, then recall, then speed, then resources); their
//! candidate recall against the exact scan is a diagnostic. Candidates carry the offset of the best
//! window pair and are deduplicated with the other routes in [`crate::candidate`].

use std::collections::BTreeMap;
use std::ops::Range;

use dupesift_core::types::FileId;
use rayon::prelude::*;

use crate::candidate::{Candidate, Route};

/// Samples (seconds at 1 fps) per pooled window.
pub const WINDOW_SAMPLES: usize = 8;
/// Hop between window starts, in samples.
pub const WINDOW_HOP: usize = 4;
/// Default level-1 window cosine at or above which two files become candidates. Separate from the
/// verification threshold (`learned_verify::SAMPLE_THRESHOLD`). The value is the stage-4 one (research
/// `θ_ANN` 0.65 minus a 0.01 quantization allowance) until the end-to-end measurement sets it.
pub const LEVEL1_THRESHOLD: f32 = 0.64;
/// Research epsilon added to the norm before division.
const NORM_EPS: f32 = 1e-7;
/// int8 value = round(x * 127).
const Q: f32 = 127.0;
/// Smallest per-file candidate cap (best score first); the cap grows with the library.
pub const PER_FILE_TOP_K_MIN: usize = 200;
/// Per-file cap as a share of the indexed files (per mille), above [`PER_FILE_TOP_K_MIN`].
pub const PER_FILE_TOP_K_PER_MILLE: usize = 10;
/// Smallest learned-route cap in a candidate union; the cap grows with the library.
pub const ROUTE_CAP_MIN: usize = 100_000;
/// Learned-route cap per indexed file, above [`ROUTE_CAP_MIN`].
pub const ROUTE_CAP_PER_FILE: usize = 50;
/// Window parameters and storage layout; part of [`index_version`].
pub const WINDOW_LAYOUT: &str = "win8-hop4-mean-l2-int8-v2/short8-20-win4-hop1-v1";

/// Version of an index built for `model_id` with projection `projection_id` ("none" or the PCA id).
/// A different value means the index must be rebuilt and its candidates re-verified.
#[must_use]
pub fn index_version(model_id: &str, projection_id: &str) -> String {
    format!("{model_id}/{WINDOW_LAYOUT}/proj={projection_id}")
}

/// Level-1 query parameters. Defaults scale with the library; each value can be overridden for
/// evaluation (daemon `precise::eval`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level1Params {
    pub threshold: f32,
    pub per_file_top_k: usize,
    pub route_cap: usize,
}

impl Level1Params {
    /// Defaults for an index of `files` files.
    #[must_use]
    pub fn for_library(files: usize) -> Self {
        Self {
            threshold: LEVEL1_THRESHOLD,
            per_file_top_k: (files * PER_FILE_TOP_K_PER_MILLE / 1000).max(PER_FILE_TOP_K_MIN),
            route_cap: files.saturating_mul(ROUTE_CAP_PER_FILE).max(ROUTE_CAP_MIN),
        }
    }
}

/// Float pooled windows of `samples` (row-major, `dims` per sample), exactly as the research
/// scripts: fewer than 8 samples pool the whole file into one window, no samples give none.
#[must_use]
pub(crate) fn pooled_windows_f32(samples: &[f32], dims: usize) -> Vec<Vec<f32>> {
    pool(samples, dims, WINDOW_SAMPLES, WINDOW_HOP)
}

fn pool(samples: &[f32], dims: usize, width: usize, hop: usize) -> Vec<Vec<f32>> {
    if dims == 0 {
        return Vec::new();
    }
    let count = samples.len() / dims;
    let mean = |range: Range<usize>| -> Vec<f32> {
        let mut acc = vec![0f32; dims];
        for row in samples[range.start * dims..range.end * dims].chunks_exact(dims) {
            for (a, x) in acc.iter_mut().zip(row) {
                *a += x;
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let n = range.len() as f32;
        for a in &mut acc {
            *a /= n;
        }
        let norm = acc.iter().map(|x| x * x).sum::<f32>().sqrt() + NORM_EPS;
        for a in &mut acc {
            *a /= norm;
        }
        acc
    };
    if count == 0 {
        return Vec::new();
    }
    if count < width {
        return vec![mean(0..count)];
    }
    (0..=count - width)
        .step_by(hop)
        .map(|start| mean(start..start + width))
        .collect()
}

/// Quantized windows: `dims` int8 values per window, value = int8 * that window's scale. The scale is
/// the window's largest magnitude / 127 (a fixed 1/127 scale lost up to 0.011 cosine on 512-d unit
/// vectors).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Windows {
    pub values: Vec<i8>,
    pub scales: Vec<f32>,
}

impl Windows {
    #[must_use]
    pub fn len(&self) -> usize {
        self.scales.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.scales.is_empty()
    }

    /// Quantizes float windows.
    #[must_use]
    pub fn quantize(windows: &[Vec<f32>]) -> Self {
        let mut out = Self::default();
        for window in windows {
            let max = window.iter().fold(0f32, |m, x| m.max(x.abs()));
            let scale = if max > 0.0 { max / Q } else { 0.0 };
            out.values.extend(window.iter().map(|x| {
                let q = if scale > 0.0 { x / scale } else { 0.0 };
                #[allow(clippy::cast_possible_truncation)]
                let q = q.round().clamp(-Q, Q) as i8;
                q
            }));
            out.scales.push(scale);
        }
        out
    }
}

/// Quantized windows of a stored int8 sequence (`value = int8 * scale`), projected by `projection`.
#[must_use]
pub fn window_vectors(
    blob: &[u8],
    dims: usize,
    scale: f32,
    projection: &crate::learned_index::Projection,
) -> Windows {
    let samples: Vec<f32> = blob
        .iter()
        .map(|b| f32::from(i8::from_le_bytes([*b])) * scale)
        .collect();
    let pooled = pooled_windows_f32(&samples, dims);
    Windows::quantize(&projection.apply(&pooled))
}

/// Candidate-only windows for brief edits. Keep the normal index on its
/// original time grid for offset hints and shared opening detection.
#[must_use]
pub fn short_windows(
    blob: &[u8],
    dims: usize,
    scale: f32,
    projection: &crate::learned_index::Projection,
) -> Windows {
    if dims == 0 || !(WINDOW_SAMPLES..=20).contains(&(blob.len() / dims)) {
        return Windows::default();
    }
    let samples: Vec<_> = blob
        .iter()
        .map(|b| f32::from(i8::from_le_bytes([*b])) * scale)
        .collect();
    Windows::quantize(&projection.apply(&pool(&samples, dims, 4, 1)))
}

/// Integer dot product of two int8 vectors using signed 16-bit SIMD lanes.
#[inline]
#[must_use]
pub fn dot_i8(a: &[i8], b: &[i8]) -> i32 {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the dispatch above proves AVX2 support before entering this target-feature kernel.
        #[allow(unsafe_code)]
        unsafe {
            return dot_i8_avx2_pmaddwd_impl(a, b);
        }
    }
    dot_i8_portable(a, b)
}

#[inline]
fn dot_i8_portable(a: &[i8], b: &[i8]) -> i32 {
    use wide::{i8x16, i16x16, i32x8};

    // Release builds too: unequal lengths would silently score only the common prefix.
    assert_eq!(a.len(), b.len(), "dot_i8 dimension mismatch");
    let mut av = a.chunks_exact(16);
    let mut bv = b.chunks_exact(16);
    let mut acc = i32x8::ZERO;
    while let (Some(a16), Some(b16)) = (av.next(), bv.next()) {
        let av = i16x16::from_i8x16(i8x16::from_slice_unaligned(a16));
        let bv = i16x16::from_i8x16(i8x16::from_slice_unaligned(b16));
        acc += av.dot(bv);
    }
    acc.reduce_add()
        + av.remainder()
            .iter()
            .zip(bv.remainder())
            .map(|(&x, &y)| i32::from(x) * i32::from(y))
            .sum::<i32>()
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(unsafe_code, clippy::cast_ptr_alignment)]
unsafe fn dot_i8_avx2_pmaddwd_impl(a: &[i8], b: &[i8]) -> i32 {
    use std::arch::x86_64::{
        __m128i, __m256i, _mm_loadu_si128, _mm256_add_epi32, _mm256_cvtepi8_epi16,
        _mm256_madd_epi16, _mm256_setzero_si256, _mm256_storeu_si256,
    };

    assert_eq!(a.len(), b.len(), "dot_i8 dimension mismatch");
    let mut acc = _mm256_setzero_si256();
    let mut remaining_a = a;
    let mut remaining_b = b;
    while remaining_a.len() >= 32 {
        let ap = remaining_a.as_ptr().cast::<__m128i>();
        let bp = remaining_b.as_ptr().cast::<__m128i>();
        // SAFETY: unaligned loads read the 32 bytes that the slice check above guarantees.
        unsafe {
            let alo = _mm256_cvtepi8_epi16(_mm_loadu_si128(ap));
            let blo = _mm256_cvtepi8_epi16(_mm_loadu_si128(bp));
            let ahi = _mm256_cvtepi8_epi16(_mm_loadu_si128(ap.add(1)));
            let bhi = _mm256_cvtepi8_epi16(_mm_loadu_si128(bp.add(1)));
            acc = _mm256_add_epi32(acc, _mm256_madd_epi16(alo, blo));
            acc = _mm256_add_epi32(acc, _mm256_madd_epi16(ahi, bhi));
        }
        remaining_a = &remaining_a[32..];
        remaining_b = &remaining_b[32..];
    }
    let mut lanes = [0i32; 8];
    // SAFETY: `acc` is 256 bits and `lanes` provides 256 writable bits.
    unsafe { _mm256_storeu_si256(lanes.as_mut_ptr().cast::<__m256i>(), acc) };
    lanes.into_iter().sum::<i32>()
        + remaining_a
            .iter()
            .zip(remaining_b)
            .map(|(&x, &y)| i32::from(x) * i32::from(y))
            .sum::<i32>()
}

/// Sign-extends int8 values to i16 (the scan kernel's input).
pub(crate) fn widen_into(src: &[i8], dst: &mut Vec<i16>) {
    dst.clear();
    dst.extend(src.iter().map(|&v| i16::from(v)));
}

/// Dot products of one target window with four query windows (i16, same length, a multiple of 8).
/// Products of int8 values fit i16 pairs, so `pmaddwd` (`i16x8::dot` / `_mm256_madd_epi16`) is exact.
#[inline]
pub(crate) fn dot4_i16(target: &[i16], q: [&[i16]; 4]) -> [i32; 4] {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the dispatch above proves AVX2 support before entering this target-feature kernel.
        #[allow(unsafe_code)]
        unsafe {
            return dot4_i16_avx2_impl(target, q);
        }
    }
    dot4_i16_portable(target, q)
}

#[inline]
fn dot4_i16_portable(target: &[i16], q: [&[i16]; 4]) -> [i32; 4] {
    use wide::{i16x8, i32x4};
    let len = target.len();
    assert!(
        q[0].len() == len && q[1].len() == len && q[2].len() == len && q[3].len() == len,
        "dot4_i16 dimension mismatch"
    );
    let mut acc = [i32x4::ZERO; 4];
    for (k, chunk) in target.chunks_exact(8).enumerate() {
        let t = i16x8::from_slice_unaligned(chunk);
        let at = k * 8..k * 8 + 8;
        for (a, qw) in acc.iter_mut().zip(q) {
            *a += i16x8::from_slice_unaligned(&qw[at.clone()]).dot(t);
        }
    }
    acc.map(i32x4::reduce_add)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(unsafe_code, clippy::cast_ptr_alignment)]
unsafe fn dot4_i16_avx2_impl(target: &[i16], q: [&[i16]; 4]) -> [i32; 4] {
    use std::arch::x86_64::{
        __m128i, __m256i, _mm_add_epi32, _mm_storeu_si128, _mm256_add_epi32,
        _mm256_castsi256_si128, _mm256_extracti128_si256, _mm256_hadd_epi32, _mm256_loadu_si256,
        _mm256_madd_epi16, _mm256_setzero_si256,
    };

    let len = target.len();
    assert!(
        q[0].len() == len && q[1].len() == len && q[2].len() == len && q[3].len() == len,
        "dot4_i16 dimension mismatch"
    );
    let mut acc0 = _mm256_setzero_si256();
    let mut acc1 = _mm256_setzero_si256();
    let mut acc2 = _mm256_setzero_si256();
    let mut acc3 = _mm256_setzero_si256();
    let tp = target.as_ptr();
    let q0p = q[0].as_ptr();
    let q1p = q[1].as_ptr();
    let q2p = q[2].as_ptr();
    let q3p = q[3].as_ptr();
    let mut offset = 0usize;
    while offset + 16 <= len {
        // SAFETY: `offset + 16 <= len` and all five slices have length `len`, so reading 16 i16s
        // (32 bytes) unaligned from each pointer at `offset` is in bounds.
        unsafe {
            let t = _mm256_loadu_si256(tp.add(offset).cast::<__m256i>());
            let v0 = _mm256_loadu_si256(q0p.add(offset).cast::<__m256i>());
            let v1 = _mm256_loadu_si256(q1p.add(offset).cast::<__m256i>());
            let v2 = _mm256_loadu_si256(q2p.add(offset).cast::<__m256i>());
            let v3 = _mm256_loadu_si256(q3p.add(offset).cast::<__m256i>());
            acc0 = _mm256_add_epi32(acc0, _mm256_madd_epi16(v0, t));
            acc1 = _mm256_add_epi32(acc1, _mm256_madd_epi16(v1, t));
            acc2 = _mm256_add_epi32(acc2, _mm256_madd_epi16(v2, t));
            acc3 = _mm256_add_epi32(acc3, _mm256_madd_epi16(v3, t));
        }
        offset += 16;
    }
    let h01 = _mm256_hadd_epi32(acc0, acc1);
    let h23 = _mm256_hadd_epi32(acc2, acc3);
    let h0123 = _mm256_hadd_epi32(h01, h23);
    let sum = _mm_add_epi32(
        _mm256_castsi256_si128(h0123),
        _mm256_extracti128_si256::<1>(h0123),
    );
    let mut out = [0i32; 4];
    // SAFETY: `out` is 16 bytes (128 bits), matching `_mm_storeu_si128`.
    unsafe { _mm_storeu_si128(out.as_mut_ptr().cast::<__m128i>(), sum) };
    if offset < len {
        for k in offset..len {
            let t = i32::from(target[k]);
            out[0] += i32::from(q[0][k]) * t;
            out[1] += i32::from(q[1][k]) * t;
            out[2] += i32::from(q[2][k]) * t;
            out[3] += i32::from(q[3][k]) * t;
        }
    }
    out
}

/// Cosine estimate of two quantized windows.
#[cfg(test)]
#[inline]
#[must_use]
pub(crate) fn cosine(a: &[i8], a_scale: f32, b: &[i8], b_scale: f32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let d = dot_i8(a, b) as f32;
    d * a_scale * b_scale
}

/// Best window pair between a query file and one indexed file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowHit {
    pub file: FileId,
    pub score: f32,
    pub query_window: usize,
    pub target_window: usize,
}

impl WindowHit {
    /// Route L candidate `query -> target` with the offset of the best window pair
    /// (target time minus query time).
    #[must_use]
    pub fn candidate(&self, query: FileId) -> Candidate {
        let delta = i64::try_from(self.target_window).unwrap_or(i64::MAX)
            - i64::try_from(self.query_window).unwrap_or(i64::MAX);
        let hop_ms = i64::try_from(WINDOW_HOP * 1000).unwrap_or(i64::MAX);
        Candidate {
            a: query,
            b: self.file,
            offset_hint_ms: Some(delta.saturating_mul(hop_ms)),
            score: Some(self.score),
            route: Route::Learned,
        }
    }
}

#[derive(Debug, Clone)]
struct Entry {
    file: FileId,
    /// Window range in `data` units of `dims`.
    windows: Range<usize>,
}

/// Exact brute-force window index (all windows of all files, int8, contiguous).
#[derive(Debug, Clone)]
pub struct WindowIndex {
    version: String,
    dims: usize,
    entries: Vec<Entry>,
    positions: BTreeMap<FileId, usize>,
    data: Vec<i8>,
    scales: Vec<f32>,
}

impl WindowIndex {
    /// `dims` must be a positive multiple of 8 (the scan kernel's lane width; SSCD has 512).
    #[must_use]
    pub fn new(version: impl Into<String>, dims: usize) -> Self {
        assert!(
            dims > 0 && dims.is_multiple_of(8),
            "window dims must be a positive multiple of 8"
        );
        Self {
            version: version.into(),
            dims,
            entries: Vec::new(),
            positions: BTreeMap::new(),
            data: Vec::new(),
            scales: Vec::new(),
        }
    }

    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    #[must_use]
    pub fn dims(&self) -> usize {
        self.dims
    }

    #[must_use]
    pub fn file_count(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn window_count(&self) -> usize {
        self.scales.len()
    }

    /// Bytes held by window vectors and scales (the dominant memory).
    #[must_use]
    pub fn vector_bytes(&self) -> usize {
        self.data.len() + self.scales.len() * std::mem::size_of::<f32>()
    }

    #[must_use]
    pub fn contains(&self, file: FileId) -> bool {
        self.positions.contains_key(&file)
    }

    /// Indexed files in id order.
    pub fn files(&self) -> impl Iterator<Item = FileId> + '_ {
        self.positions.keys().copied()
    }

    /// Windows of an indexed file.
    #[must_use]
    pub fn windows_of(&self, file: FileId) -> Option<Windows> {
        let entry = &self.entries[*self.positions.get(&file)?];
        Some(self.slice(&entry.windows))
    }

    fn slice(&self, windows: &Range<usize>) -> Windows {
        Windows {
            values: self.data[windows.start * self.dims..windows.end * self.dims].to_vec(),
            scales: self.scales[windows.clone()].to_vec(),
        }
    }

    /// Adds or replaces a file's quantized windows. An empty set removes it.
    pub fn insert(&mut self, file: FileId, windows: &Windows) {
        debug_assert_eq!(windows.values.len(), windows.len() * self.dims);
        self.remove(&[file]);
        if windows.is_empty() {
            return;
        }
        let start = self.window_count();
        self.data.extend_from_slice(&windows.values);
        self.scales.extend_from_slice(&windows.scales);
        self.positions.insert(file, self.entries.len());
        self.entries.push(Entry {
            file,
            windows: start..start + windows.len(),
        });
    }

    /// Removes files (one compaction pass for the whole batch).
    pub fn remove(&mut self, files: &[FileId]) {
        if !files.iter().any(|f| self.positions.contains_key(f)) {
            return;
        }
        let dims = self.dims;
        let old_entries = std::mem::take(&mut self.entries);
        let old_data = std::mem::take(&mut self.data);
        let old_scales = std::mem::take(&mut self.scales);
        self.positions.clear();
        for entry in old_entries {
            if files.contains(&entry.file) {
                continue;
            }
            let start = self.scales.len();
            self.data
                .extend_from_slice(&old_data[entry.windows.start * dims..entry.windows.end * dims]);
            self.scales
                .extend_from_slice(&old_scales[entry.windows.clone()]);
            self.positions.insert(entry.file, self.entries.len());
            self.entries.push(Entry {
                file: entry.file,
                windows: start..start + entry.windows.len(),
            });
        }
    }

    /// Indexed files whose best window pair with `query` reaches the threshold, best first (ties by
    /// file id), at most `top_k`. `accept` filters target files (e.g. skip the query itself).
    #[must_use]
    pub fn query(
        &self,
        query: &Windows,
        threshold: f32,
        top_k: usize,
        accept: &(dyn Fn(FileId) -> bool + Sync),
    ) -> Vec<WindowHit> {
        let dims = self.dims;
        if query.is_empty() || top_k == 0 {
            return Vec::new();
        }
        let mut wide_query = Vec::new();
        widen_into(&query.values, &mut wide_query);
        let query_rows: Vec<&[i16]> = wide_query.chunks_exact(dims).collect();
        let mut hits: Vec<WindowHit> = self
            .entries
            .par_iter()
            .filter(|entry| accept(entry.file))
            .map_init(Vec::new, |wide_target, entry| {
                let target = &self.data[entry.windows.start * dims..entry.windows.end * dims];
                let target_scales = &self.scales[entry.windows.clone()];
                widen_into(target, wide_target);
                let mut best: Option<(f32, usize, usize)> = None;
                for (j, (tw, &ts)) in wide_target
                    .chunks_exact(dims)
                    .zip(target_scales)
                    .enumerate()
                {
                    for block in (0..query_rows.len()).step_by(4) {
                        let pick = |o: usize| query_rows[(block + o).min(query_rows.len() - 1)];
                        let dots = dot4_i16(tw, [pick(0), pick(1), pick(2), pick(3)]);
                        for (o, dot) in dots.into_iter().enumerate() {
                            let i = block + o;
                            if i >= query_rows.len() {
                                break;
                            }
                            #[allow(clippy::cast_precision_loss)]
                            let score = dot as f32 * query.scales[i] * ts;
                            if best.is_none_or(|(b, _, _)| score > b) {
                                best = Some((score, i, j));
                            }
                        }
                    }
                }
                let (score, i, j) = best?;
                (score >= threshold).then_some(WindowHit {
                    file: entry.file,
                    score,
                    query_window: i,
                    target_window: j,
                })
            })
            .flatten()
            .collect();
        hits.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.file.cmp(&b.file)));
        hits.truncate(top_k);
        hits
    }
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_wrap)]
mod tests {
    use super::*;
    use crate::candidate::{CandidateUnion, RouteCaps};
    use crate::learned_index::{Projection, WindowSearch};

    const D: usize = 512;
    /// Research window threshold (`θ_ANN`) the float reference is compared at.
    const RESEARCH_THETA: f32 = 0.65;
    /// Largest int8 error accepted against the float reference.
    const QUANT_ERR: f32 = 0.005;

    fn wv(blob: &[u8]) -> Windows {
        window_vectors(blob, D, 1.0 / 127.0, &Projection::Identity)
    }

    fn params() -> Level1Params {
        Level1Params::for_library(10)
    }

    /// Deterministic pseudo-random unit vectors (xorshift).
    fn unit_vectors(seed: u64, count: usize, dims: usize) -> Vec<f32> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut out = Vec::with_capacity(count * dims);
        for _ in 0..count {
            let row: Vec<f32> = (0..dims)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    (state >> 40) as f32 / (1u64 << 23) as f32 - 1.0
                })
                .collect();
            let norm = row.iter().map(|x| x * x).sum::<f32>().sqrt();
            out.extend(row.iter().map(|x| x / norm));
        }
        out
    }

    fn quantize_samples(samples: &[f32]) -> Vec<u8> {
        samples
            .iter()
            .map(|x| {
                #[allow(clippy::cast_possible_truncation)]
                let q = (x * 127.0).round().clamp(-127.0, 127.0) as i8;
                q.to_le_bytes()[0]
            })
            .collect()
    }

    #[test]
    fn pooling_matches_the_research_window_layout() {
        // 4 dims, 20 samples: windows start at 0, 4, 8, 12 (start <= 20 - 8).
        let dims = 4;
        let samples: Vec<f32> = (0..20).flat_map(|t| [1.0, t as f32, 0.0, 0.0]).collect();
        let windows = pooled_windows_f32(&samples, dims);
        assert_eq!(windows.len(), 4);
        // Window at start 4 averages t = 4..11 -> [1, 7.5, 0, 0] / norm.
        let norm = (1.0f32 + 7.5 * 7.5).sqrt() + 1e-7;
        assert!((windows[1][0] - 1.0 / norm).abs() < 1e-6);
        assert!((windows[1][1] - 7.5 / norm).abs() < 1e-6);
        // Fewer than 8 samples: one window over everything; none: no window.
        assert_eq!(pooled_windows_f32(&samples[..5 * dims], dims).len(), 1);
        assert!(pooled_windows_f32(&[], dims).is_empty());
        // Research reference (numpy, same formula): 300 samples -> 74 windows.
        assert_eq!(pooled_windows_f32(&unit_vectors(1, 300, 8), 8).len(), 74);
    }

    #[test]
    fn window_vectors_are_deterministic() {
        let blob = quantize_samples(&unit_vectors(7, 40, D));
        let a = wv(&blob);
        let b = wv(&blob);
        assert_eq!(a, b);
        assert_eq!(a.len(), 9);
        assert_eq!(a.values.len(), 9 * D);
    }

    #[test]
    fn int8_dot_tracks_f32_reference() {
        let a = unit_vectors(3, 256, D);
        let b = unit_vectors(4, 256, D);
        let mut worst = 0f32;
        for (k, (x, y)) in a.chunks_exact(D).zip(b.chunks_exact(D)).enumerate() {
            // Mix to get a range of cosines (unrelated vectors are near 0).
            let w = (k % 8) as f32 / 8.0;
            let mixed: Vec<f32> = x.iter().zip(y).map(|(p, q)| w * p + q).collect();
            let norm = mixed.iter().map(|v| v * v).sum::<f32>().sqrt();
            let mixed: Vec<f32> = mixed.iter().map(|v| v / norm).collect();
            let reference: f32 = x.iter().zip(&mixed).map(|(p, q)| p * q).sum();
            let qx = Windows::quantize(&[x.to_vec()]);
            let qy = Windows::quantize(&[mixed]);
            let got = cosine(&qx.values, qx.scales[0], &qy.values, qy.scales[0]);
            worst = worst.max((got - reference).abs());
        }
        assert!(worst < QUANT_ERR, "worst int8 error {worst}");
    }

    /// The research `max_pooled_window_sim` in float on the same (dequantized) samples.
    fn research_max_sim(a: &[u8], b: &[u8]) -> f32 {
        let deq = |blob: &[u8]| -> Vec<f32> {
            blob.iter()
                .map(|v| f32::from(i8::from_le_bytes([*v])) / 127.0)
                .collect()
        };
        let wa = pooled_windows_f32(&deq(a), D);
        let wb = pooled_windows_f32(&deq(b), D);
        let mut best = f32::MIN;
        for x in &wa {
            for y in &wb {
                best = best.max(x.iter().zip(y).map(|(p, q)| p * q).sum());
            }
        }
        best
    }

    #[test]
    fn index_scores_reproduce_the_research_float_scores() {
        // Pairs that share 0, some or all of their content, at several offsets.
        let base = unit_vectors(11, 60, D);
        let noise = unit_vectors(12, 60, D);
        let mut worst = 0f32;
        for (shift, mix) in [(0usize, 0.0f32), (5, 0.5), (13, 0.8), (20, 1.0), (0, 3.0)] {
            let other: Vec<f32> = (0..40)
                .flat_map(|t| {
                    let s = &base[(t + shift) * D..(t + shift + 1) * D];
                    let n = &noise[t * D..(t + 1) * D];
                    let v: Vec<f32> = s.iter().zip(n).map(|(p, q)| p + mix * q).collect();
                    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                    v.into_iter().map(move |x| x / norm)
                })
                .collect();
            let a = quantize_samples(&base);
            let b = quantize_samples(&other);
            let reference = research_max_sim(&a, &b);
            let mut index = WindowIndex::new("v", D);
            index.insert(FileId(2), &wv(&b));
            let query = wv(&a);
            let all = |_| true;
            let hit = index
                .query(&query, LEVEL1_THRESHOLD, 1, &all)
                .first()
                .map(|h| h.score);
            if reference >= RESEARCH_THETA {
                let score = hit.expect("research pair above threshold must be a hit");
                worst = worst.max((score - reference).abs());
            } else if let Some(score) = hit {
                worst = worst.max((score - reference).abs());
            }
        }
        assert!(worst < QUANT_ERR, "worst {worst}");
    }

    #[test]
    fn simd_kernel_equals_scalar_dot() {
        let a = Windows::quantize(&[unit_vectors(21, 1, D)]);
        let rows: Vec<Windows> = (0..4)
            .map(|k| Windows::quantize(&[unit_vectors(30 + k, 1, D)]))
            .collect();
        let (mut ta, mut wide_rows) = (Vec::new(), vec![Vec::new(); 4]);
        widen_into(&a.values, &mut ta);
        for (w, r) in wide_rows.iter_mut().zip(&rows) {
            widen_into(&r.values, w);
        }
        let got = dot4_i16(
            &ta,
            [&wide_rows[0], &wide_rows[1], &wide_rows[2], &wide_rows[3]],
        );
        for (g, r) in got.iter().zip(&rows) {
            assert_eq!(*g, dot_i8(&a.values, &r.values));
        }
        // Extreme values stay exact (127 * 127 * 2 fits a pmaddwd lane).
        let ext = vec![-127i16; D];
        assert_eq!(dot4_i16(&ext, [&ext, &ext, &ext, &ext])[0], 127 * 127 * 512);
    }

    #[test]
    fn dot4_i16_matches_scalar_and_portable_across_lengths_and_edges() {
        let make = |seed: usize, len: usize| -> Vec<i16> {
            (0..len)
                .map(|i| match (i * (seed + 13) + seed * 7) % 11 {
                    0 => i16::from(i8::MIN),
                    1 => i16::from(i8::MAX),
                    2 => -1,
                    3 => 1,
                    4 => 0,
                    _ => i16::try_from(((i * 37 + seed * 53) % 255) as isize - 127).unwrap(),
                })
                .collect()
        };
        for len in [8, 16, 24, 32, 40, 128, 512] {
            let t = make(1, len);
            let q0 = make(2, len);
            let q1 = make(3, len);
            let q2 = make(4, len);
            let q3 = make(5, len);
            let qs = [&q0[..], &q1[..], &q2[..], &q3[..]];
            let scalar: [i32; 4] = qs.map(|q| {
                t.iter()
                    .zip(q)
                    .map(|(&x, &y)| i32::from(x) * i32::from(y))
                    .sum()
            });
            assert_eq!(dot4_i16_portable(&t, qs), scalar, "portable len={len}");
            assert_eq!(dot4_i16(&t, qs), scalar, "dispatched len={len}");
        }
    }

    #[test]
    fn dot_i8_matches_scalar_with_remainders() {
        // Subtract before narrowing: values span -127..=127 (casting 128..254 first overflowed).
        let a: Vec<i8> = (0..529)
            .map(|i| i8::try_from(((i * 37) % 255) - 127).unwrap())
            .collect();
        let b: Vec<i8> = (0..529)
            .map(|i| i8::try_from(((i * 61 + 11) % 255) - 127).unwrap())
            .collect();
        for len in [0, 1, 15, 16, 17, 31, 32, 511, 512, 529] {
            let scalar: i32 = a[..len]
                .iter()
                .zip(&b[..len])
                .map(|(&x, &y)| i32::from(x) * i32::from(y))
                .sum();
            assert_eq!(dot_i8(&a[..len], &b[..len]), scalar, "len={len}");
        }
    }

    #[test]
    fn dot_i8_matches_scalar_at_edges_and_remainders() {
        let a: Vec<i8> = (0..529)
            .map(|i| match i % 5 {
                0 => i8::MIN,
                1 => i8::MAX,
                2 => -1,
                3 => 1,
                _ => 0,
            })
            .collect();
        let b: Vec<i8> = (0..529)
            .map(|i| match i % 7 {
                0 => i8::MAX,
                1 => i8::MIN,
                2 => 1,
                3 => -1,
                _ => 0,
            })
            .collect();
        for len in 0..=33 {
            let scalar: i32 = a[..len]
                .iter()
                .zip(&b[..len])
                .map(|(&x, &y)| i32::from(x) * i32::from(y))
                .sum();
            assert_eq!(dot_i8(&a[..len], &b[..len]), scalar, "dispatched len={len}");
            assert_eq!(
                dot_i8_portable(&a[..len], &b[..len]),
                scalar,
                "portable len={len}"
            );
        }
    }

    proptest::proptest! {
        #[test]
        fn avx2_dot_i8_matches_scalar(
            a in proptest::collection::vec(proptest::num::i8::ANY, 0..1024),
            b in proptest::collection::vec(proptest::num::i8::ANY, 0..1024),
        ) {
            let len = a.len().min(b.len());
            let scalar: i32 = a[..len]
                .iter()
                .zip(&b[..len])
                .map(|(&x, &y)| i32::from(x) * i32::from(y))
                .sum();
            proptest::prop_assert_eq!(dot_i8(&a[..len], &b[..len]), scalar);
            proptest::prop_assert_eq!(dot_i8_portable(&a[..len], &b[..len]), scalar);
        }
    }

    fn naive_best(query: &Windows, target: &Windows) -> f32 {
        let mut best = f32::MIN;
        for (q, qs) in query.values.chunks_exact(D).zip(&query.scales) {
            for (t, ts) in target.values.chunks_exact(D).zip(&target.scales) {
                let d: i32 = q
                    .iter()
                    .zip(t)
                    .map(|(a, b)| i32::from(*a) * i32::from(*b))
                    .sum();
                best = best.max(d as f32 * qs * ts);
            }
        }
        best
    }

    /// A library where file `k` shares a scene with file `k + 1` for even `k`.
    fn library(files: usize) -> (WindowIndex, Vec<Windows>) {
        let mut index = WindowIndex::new(index_version("m", "none"), D);
        let mut all = Vec::new();
        for k in 0..files {
            let mut samples = unit_vectors(100 + k as u64, 24, D);
            if k % 2 == 1 {
                // Second half of an odd file repeats the scene of its even partner.
                let pair = k as u64 - 1;
                let partner = unit_vectors(100 + pair, 24, D);
                samples[12 * D..].copy_from_slice(&partner[..12 * D]);
            }
            let windows = wv(&quantize_samples(&samples));
            index.insert(FileId(k as i64), &windows);
            all.push(windows);
        }
        (index, all)
    }

    #[test]
    fn brute_force_matches_naive_top_k() {
        let (index, all) = library(10);
        let query = &all[3];
        let hits = index.query(query, LEVEL1_THRESHOLD, 3, &|f| f != FileId(3));
        let mut naive: Vec<(f32, FileId)> = (0..10)
            .filter(|&k| k != 3)
            .map(|k| (naive_best(query, &all[k]), FileId(k as i64)))
            .filter(|(d, _)| *d >= LEVEL1_THRESHOLD)
            .collect();
        naive.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        naive.truncate(3);
        let got: Vec<(f32, FileId)> = hits.iter().map(|h| (h.score, h.file)).collect();
        assert_eq!(got, naive);
        // File 3 repeats file 2's first 12 s from its second 12: one hit, offset -12 s (a=3, b=2).
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1, FileId(2));
        let candidate = hits[0].candidate(FileId(3));
        assert_eq!(candidate.route, Route::Learned);
        assert_eq!(candidate.offset_hint_ms, Some(-12_000));
        assert_eq!(candidate.score, Some(hits[0].score));
    }

    #[test]
    fn all_candidates_scores_each_pair_once() {
        let (index, _) = library(8);
        let mut pairs: Vec<(i64, i64)> = index
            .all_candidates(&params(), &|| false)
            .iter()
            .map(|c| (c.a.0, c.b.0))
            .collect();
        pairs.sort_unstable();
        assert_eq!(pairs, vec![(0, 1), (2, 3), (4, 5), (6, 7)]);
    }

    #[test]
    fn incremental_add_and_delete() {
        let (mut index, all) = library(6);
        assert_eq!(index.candidates_for(FileId(5), &params()).len(), 1);
        index.remove(&[FileId(4)]);
        assert!(index.candidates_for(FileId(5), &params()).is_empty());
        assert_eq!(index.file_count(), 5);
        // Remaining files still resolve to their own windows after compaction.
        assert_eq!(index.windows_of(FileId(5)).unwrap(), all[5]);
        index.insert(FileId(4), &all[4]);
        assert_eq!(index.candidates_for(FileId(5), &params())[0].b, FileId(4));
        // Re-inserting replaces instead of duplicating.
        index.insert(FileId(4), &all[4]);
        assert_eq!(index.file_count(), 6);
        assert_eq!(
            index.window_count(),
            all.iter().map(Windows::len).sum::<usize>()
        );
        index.insert(FileId(4), &Windows::default());
        assert!(!index.contains(FileId(4)));
    }

    #[test]
    fn route_cap_limits_learned_candidates() {
        let (index, _) = library(8);
        let mut candidates = index.all_candidates(&params(), &|| false);
        candidates.sort_by_key(|c| (c.a, c.b));
        let mut union = CandidateUnion::new(RouteCaps::uncapped().with_cap(Route::Learned, 2));
        union.extend(candidates);
        let set = union.finish();
        assert_eq!(set.route_count(Route::Learned), 2);
        assert_eq!(set.len(), 2);
        assert!(set.offset_hint_ms((FileId(0), FileId(1))).is_some());
    }

    #[test]
    fn version_names_model_and_layout() {
        assert_ne!(index_version("a", "none"), index_version("b", "none"));
        assert_ne!(index_version("a", "none"), index_version("a", "pca1"));
        assert!(index_version("a", "pca1").contains(WINDOW_LAYOUT));
        assert!(index_version("a", "pca1").contains("pca1"));
    }

    #[test]
    fn caps_scale_with_the_library() {
        let small = Level1Params::for_library(100);
        assert_eq!(small.per_file_top_k, PER_FILE_TOP_K_MIN);
        assert_eq!(small.route_cap, ROUTE_CAP_MIN);
        assert!((small.threshold - LEVEL1_THRESHOLD).abs() < f32::EPSILON);
        let large = Level1Params::for_library(300_000);
        assert_eq!(large.per_file_top_k, 3_000);
        assert_eq!(large.route_cap, 15_000_000);
    }
}
