//! Level-1 window search backends behind one interface ([`WindowSearch`]).
//!
//! - [`Backend::Exact`]: brute-force int8 scan ([`WindowIndex`]), the reference. All-pairs time grows
//!   with the square of the window count.
//! - [`Backend::Ivf`]: inverted file over spherical k-means lists ([`IvfIndex`]). Each query window
//!   scans only the windows of its [`IVF_NPROBE`] most similar lists, with the same int8 kernel and
//!   score formula as the exact scan, so every pair it visits gets the exact score and offset.
//!   Deterministic: the training sample, the initial centroids and every reduction follow file-id and
//!   window order, so the same input gives the same lists and results. Below
//!   [`IVF_SINGLE_LIST_BELOW`] windows it keeps one list, which equals the exact scan.
//!
//! An in-repo HNSW graph and 128-bit `SimHash` codes with a re-rank were tried and rejected on
//! real-distribution windows (`docs/rejected-attempts.md`).
//!
//! [`choose_backend`] picks a backend from the window count with named thresholds. Backends are judged
//! on the final relations after verification (FP, recall, speed, resources); candidate recall against
//! [`Backend::Exact`] is reported by tests and the bench as a diagnostic only. The thresholds below are
//! provisional until the end-to-end measurement sets them.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dupesift_core::types::FileId;
use rayon::prelude::*;

use crate::candidate::Candidate;
use crate::learned::{Level1Params, WindowHit, WindowIndex, Windows, dot4_i16, widen_into};

/// Below this many windows the exact scan is used; at this count IVF is used. The 2026-11-20
/// 1k/10k/30k/100k scale curve found IVF at least as accurate on the final verification panel and
/// faster without overlapping ranges at the first 1k-file / 74k-window point.
pub const EXACT_MAX_WINDOWS: usize = 74_000;
/// Below this many windows an IVF index keeps a single list (equal to the exact scan).
pub const IVF_SINGLE_LIST_BELOW: usize = 4_096;
/// Fewest IVF lists once the index has more than one (the list count is about sqrt(windows)).
pub const IVF_MIN_LISTS: usize = 16;
/// Most IVF lists (bounds training and per-window centroid scoring).
pub const IVF_MAX_LISTS: usize = 4_096;
/// Training windows per list (strided sample in file-id/window order).
pub const IVF_SAMPLE_PER_LIST: usize = 64;
/// Fixed k-means iterations.
pub const IVF_ITERATIONS: usize = 10;
/// Lists scanned per query window.
pub const IVF_NPROBE: usize = 16;
/// Retrain when the window count reaches this multiple of the count at the last training.
pub const IVF_RETRAIN_GROWTH: usize = 4;
/// Retrain when the window count falls below the count at the last training divided by this.
pub const IVF_RETRAIN_SHRINK: usize = 4;

/// Search backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Backend {
    Exact,
    Ivf,
}

impl Backend {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Ivf => "ivf",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "exact" => Some(Self::Exact),
            "ivf" => Some(Self::Ivf),
            _ => None,
        }
    }

    /// Parameter string of the default configuration for logs and diagnostics.
    #[must_use]
    pub fn params(self) -> String {
        match self {
            Self::Exact => "exact".into(),
            Self::Ivf => IvfConfig::default().params(),
        }
    }
}

/// Backend for an index of `windows` windows.
#[must_use]
pub fn choose_backend(windows: usize) -> Backend {
    if windows < EXACT_MAX_WINDOWS {
        Backend::Exact
    } else {
        Backend::Ivf
    }
}

/// Window projection applied after pooling and before quantization.
#[derive(Debug, Clone, PartialEq)]
pub enum Projection {
    /// Full-dimension windows.
    Identity,
    Pca(Arc<Pca>),
}

impl Projection {
    /// Identifier in the level-1 version string.
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Identity => "none",
            Self::Pca(pca) => &pca.id,
        }
    }

    /// Output dimensions for `in_dims` input dimensions.
    #[must_use]
    pub fn out_dims(&self, in_dims: usize) -> usize {
        match self {
            Self::Identity => in_dims,
            Self::Pca(pca) => pca.out_dims,
        }
    }

    /// Projects pooled unit windows (unchanged for [`Self::Identity`]).
    #[must_use]
    pub fn apply(&self, windows: &[Vec<f32>]) -> Vec<Vec<f32>> {
        match self {
            Self::Identity => windows.to_vec(),
            Self::Pca(pca) => windows.iter().map(|w| pca.project(w)).collect(),
        }
    }
}

/// PCA projection `z = (w - mean) * components^T`, then `z / (|z| + 1e-7)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Pca {
    pub id: String,
    pub in_dims: usize,
    pub out_dims: usize,
    mean: Vec<f32>,
    /// The components (`out_dims x in_dims`) transposed: row-major `in_dims x out_dims`, so
    /// [`Self::project`] runs its inner loop over the outputs.
    components_t: Vec<f32>,
}

impl Pca {
    /// From the asset layout: little-endian f32, `in_dims` mean values then `out_dims * in_dims`
    /// row-major components.
    pub fn from_le_bytes(
        id: impl Into<String>,
        bytes: &[u8],
        in_dims: usize,
        out_dims: usize,
    ) -> Result<Self, String> {
        let expected = (in_dims + in_dims * out_dims) * 4;
        if bytes.len() != expected {
            return Err(format!(
                "PCA matrix is {} bytes, expected {expected}",
                bytes.len()
            ));
        }
        if out_dims == 0 || !out_dims.is_multiple_of(8) {
            return Err(format!(
                "PCA output dims {out_dims} must be a multiple of 8"
            ));
        }
        let floats: Vec<f32> = bytes
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes(c.try_into().expect("4-byte chunk")))
            .collect();
        if floats.iter().any(|v| !v.is_finite()) {
            return Err("PCA matrix holds a non-finite value".into());
        }
        Ok(Self::new(
            id,
            floats[..in_dims].to_vec(),
            floats[in_dims..].to_vec(),
            in_dims,
            out_dims,
        ))
    }

    #[must_use]
    pub fn new(
        id: impl Into<String>,
        mean: Vec<f32>,
        components: Vec<f32>,
        in_dims: usize,
        out_dims: usize,
    ) -> Self {
        assert_eq!(mean.len(), in_dims);
        assert_eq!(components.len(), in_dims * out_dims);
        let mut components_t = vec![0f32; in_dims * out_dims];
        for (k, c) in components.into_iter().enumerate() {
            let (j, i) = (k / in_dims, k % in_dims);
            components_t[i * out_dims + j] = c;
        }
        Self {
            id: id.into(),
            in_dims,
            out_dims,
            mean,
            components_t,
        }
    }

    /// Bit-identical to the row-by-row dot products `z[j] = sum_i components[j][i] * (w[i] - mean[i])`
    /// (`Iterator::sum`: start at -0.0, add in ascending `i`): every output adds the same products in
    /// the same order, but the inner loop runs over the outputs, so it vectorizes without reordering
    /// any sum (no fused multiply-add: Rust does not contract `a * b + c`).
    #[must_use]
    pub fn project(&self, window: &[f32]) -> Vec<f32> {
        let mut z = vec![-0.0f32; self.out_dims];
        for ((w, m), column) in window
            .iter()
            .zip(&self.mean)
            .zip(self.components_t.chunks_exact(self.out_dims))
        {
            let x = w - m;
            for (acc, c) in z.iter_mut().zip(column) {
                *acc += c * x;
            }
        }
        let norm = z.iter().map(|x| x * x).sum::<f32>().sqrt() + 1e-7;
        for v in &mut z {
            *v /= norm;
        }
        z
    }
}

/// One level-1 index, any backend.
pub trait WindowSearch: Send + Sync {
    fn backend(&self) -> Backend;
    /// Parameter string of this index (logs, bench).
    fn params(&self) -> String {
        self.backend().params()
    }
    fn dims(&self) -> usize;
    fn file_count(&self) -> usize;
    fn window_count(&self) -> usize;
    /// Resident bytes of vectors, lists and centroids (the dominant memory).
    fn memory_bytes(&self) -> usize;
    fn contains(&self, file: FileId) -> bool;
    /// Indexed files in id order.
    fn files(&self) -> Vec<FileId>;
    fn windows_of(&self, file: FileId) -> Option<Windows>;
    /// Adds or replaces a file. An empty set removes it.
    fn insert(&mut self, file: FileId, windows: &Windows);
    fn remove(&mut self, files: &[FileId]);
    /// Files whose best window pair with `query` reaches `threshold`, best first (ties by id), at most
    /// `top_k`; `accept` filters target files.
    fn query(
        &self,
        query: &Windows,
        threshold: f32,
        top_k: usize,
        accept: &(dyn Fn(FileId) -> bool + Sync),
    ) -> Vec<WindowHit>;

    /// Can a query skip lists that the opposite direction would reach?
    fn probes_subset(&self) -> bool {
        false
    }

    /// Incremental pass. Only the lower ID's probes determine cold membership,
    /// score and offset. Share one cold traversal across all changed files.
    fn candidates_for_dirty(
        &self,
        dirty: &BTreeSet<FileId>,
        params: &Level1Params,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Vec<Candidate> {
        if !dirty.iter().any(|&id| self.contains(id)) {
            return Vec::new();
        }
        if !self.probes_subset() {
            return dirty
                .par_iter()
                .flat_map_iter(|&file| {
                    if cancelled() {
                        Vec::new()
                    } else {
                        self.candidates_for(file, params)
                    }
                })
                .collect();
        }
        let mut hits = self.all_candidates(params, cancelled);
        hits.retain_mut(|hit| {
            if dirty.contains(&hit.a) {
                return true;
            }
            if !dirty.contains(&hit.b) {
                return false;
            }
            std::mem::swap(&mut hit.a, &mut hit.b);
            hit.offset_hint_ms = hit.offset_hint_ms.map(i64::wrapping_neg);
            true
        });
        hits
    }

    /// Single-file probe. Use `candidates_for_dirty` for cold-equivalent IVF routing.
    fn candidates_for(&self, file: FileId, params: &Level1Params) -> Vec<Candidate> {
        let Some(windows) = self.windows_of(file) else {
            return Vec::new();
        };
        // Cold routing ranks only higher IDs. Lower IDs therefore have their own
        // budgets and must not consume this file's top K (or be cut off by it).
        let k = params.per_file_top_k;
        let count = self.file_count();
        let mut higher = 0;
        self.query(&windows, params.threshold, count, &|o| o != file)
            .iter()
            .filter(|hit| {
                if hit.file > file {
                    higher += 1;
                    return higher <= k;
                }
                count <= k.saturating_add(1)
                    || self.windows_of(hit.file).is_some_and(|peer| {
                        self.query(&peer, params.threshold, k, &|o| o > hit.file)
                            .iter()
                            .any(|other| other.file == file)
                    })
            })
            .map(|hit| hit.candidate(file))
            .collect()
    }

    /// Route L candidates over all indexed pairs (cold path). Each file queries its higher-id
    /// partners, so each unordered pair is scored once.
    fn all_candidates(
        &self,
        params: &Level1Params,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Vec<Candidate> {
        let mut out = Vec::new();
        for file in self.files() {
            if cancelled() {
                return Vec::new();
            }
            let Some(windows) = self.windows_of(file) else {
                continue;
            };
            out.extend(
                self.query(&windows, params.threshold, params.per_file_top_k, &|o| {
                    o > file
                })
                .iter()
                .map(|hit| hit.candidate(file)),
            );
        }
        out
    }
}

impl WindowSearch for WindowIndex {
    fn backend(&self) -> Backend {
        Backend::Exact
    }
    fn dims(&self) -> usize {
        WindowIndex::dims(self)
    }
    fn file_count(&self) -> usize {
        WindowIndex::file_count(self)
    }
    fn window_count(&self) -> usize {
        WindowIndex::window_count(self)
    }
    fn memory_bytes(&self) -> usize {
        self.vector_bytes()
    }
    fn contains(&self, file: FileId) -> bool {
        WindowIndex::contains(self, file)
    }
    fn files(&self) -> Vec<FileId> {
        WindowIndex::files(self).collect()
    }
    fn windows_of(&self, file: FileId) -> Option<Windows> {
        WindowIndex::windows_of(self, file)
    }
    fn insert(&mut self, file: FileId, windows: &Windows) {
        WindowIndex::insert(self, file, windows);
    }
    fn remove(&mut self, files: &[FileId]) {
        WindowIndex::remove(self, files);
    }
    fn query(
        &self,
        query: &Windows,
        threshold: f32,
        top_k: usize,
        accept: &(dyn Fn(FileId) -> bool + Sync),
    ) -> Vec<WindowHit> {
        WindowIndex::query(self, query, threshold, top_k, accept)
    }
}

/// Empty index of `backend` (default configuration).
#[must_use]
pub fn new_index(backend: Backend, dims: usize) -> Box<dyn WindowSearch> {
    match backend {
        Backend::Exact => Box::new(WindowIndex::new("level1", dims)),
        Backend::Ivf => Box::new(IvfIndex::new(dims)),
    }
}

/// Builds an index of `backend` over `files` (inserted in file-id order).
#[cfg(test)]
#[must_use]
pub(crate) fn build_index(
    backend: Backend,
    dims: usize,
    files: &BTreeMap<FileId, Windows>,
) -> Box<dyn WindowSearch> {
    let mut index = new_index(backend, dims);
    for (file, windows) in files {
        index.insert(*file, windows);
    }
    index
}

/// Keeps the best window pair per target file and returns the top `top_k` hits above `threshold`.
fn rank_hits(
    best: BTreeMap<FileId, (f32, usize, usize)>,
    threshold: f32,
    top_k: usize,
) -> Vec<WindowHit> {
    let mut hits: Vec<WindowHit> = best
        .into_iter()
        .filter(|(_, (score, _, _))| *score >= threshold)
        .map(|(file, (score, i, j))| WindowHit {
            file,
            score,
            query_window: i,
            target_window: j,
        })
        .collect();
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.file.cmp(&b.file)));
    hits.truncate(top_k);
    hits
}

/// IVF parameters (defaults are the named constants; tests shrink them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IvfConfig {
    pub single_list_below: usize,
    pub min_lists: usize,
    pub max_lists: usize,
    pub sample_per_list: usize,
    pub iterations: usize,
    pub nprobe: usize,
    pub retrain_growth: usize,
    pub retrain_shrink: usize,
}

impl Default for IvfConfig {
    fn default() -> Self {
        Self {
            single_list_below: IVF_SINGLE_LIST_BELOW,
            min_lists: IVF_MIN_LISTS,
            max_lists: IVF_MAX_LISTS,
            sample_per_list: IVF_SAMPLE_PER_LIST,
            iterations: IVF_ITERATIONS,
            nprobe: IVF_NPROBE,
            retrain_growth: IVF_RETRAIN_GROWTH,
            retrain_shrink: IVF_RETRAIN_SHRINK,
        }
    }
}

impl IvfConfig {
    /// List count for `windows` windows: one below the single-list threshold, else about
    /// sqrt(windows), clamped.
    #[must_use]
    pub fn lists_for(&self, windows: usize) -> usize {
        if windows < self.single_list_below {
            1
        } else {
            windows
                .isqrt()
                .clamp(self.min_lists, self.max_lists)
                .min(windows)
                .max(1)
        }
    }

    #[must_use]
    pub fn params(&self) -> String {
        format!(
            "ivf-sqrt[{}..{}]-single<{}-s{}-it{}-np{}-retrain{}x/{}x",
            self.min_lists,
            self.max_lists,
            self.single_list_below,
            self.sample_per_list,
            self.iterations,
            self.nprobe,
            self.retrain_growth,
            self.retrain_shrink
        )
    }
}

/// One inverted list: int8 values, scales and owners stored contiguously.
#[derive(Debug, Clone, Default)]
struct IvfList {
    values: Vec<i8>,
    scales: Vec<f32>,
    files: Vec<FileId>,
    windows: Vec<u32>,
}

impl IvfList {
    fn len(&self) -> usize {
        self.scales.len()
    }

    /// Appends a window and returns its position.
    fn push(&mut self, file: FileId, window: u32, values: &[i8], scale: f32) -> u32 {
        let at = u32::try_from(self.len()).expect("fewer than 2^32 windows per list");
        self.values.extend_from_slice(values);
        self.scales.push(scale);
        self.files.push(file);
        self.windows.push(window);
        at
    }

    fn bytes(&self) -> usize {
        self.values.len() + self.scales.len() * 4 + self.files.len() * 8 + self.windows.len() * 4
    }
}

/// Inverted-file index over spherical k-means lists (cosine on the dequantized windows).
#[derive(Debug, Clone)]
pub struct IvfIndex {
    dims: usize,
    config: IvfConfig,
    /// Quantized unit centroids widened to i16 (`lists x dims`); empty with a single list.
    centroids: Vec<i16>,
    centroid_scales: Vec<f32>,
    lists: Vec<IvfList>,
    /// (list, position) of each window of each file, in window order.
    positions: BTreeMap<FileId, Vec<(u32, u32)>>,
    windows: usize,
    /// Window count at the last training (0: untrained).
    trained_for: usize,
}

/// Scores of one widened query window against every quantized centroid (proportional to cosine).
#[allow(clippy::cast_precision_loss)]
fn centroid_scores(centroids: &[i16], scales: &[f32], dims: usize, q: &[i16]) -> Vec<f32> {
    let n = scales.len();
    let mut out = Vec::with_capacity(n);
    let row = |c: usize| &centroids[c * dims..(c + 1) * dims];
    for block in (0..n).step_by(4) {
        let pick = |o: usize| row((block + o).min(n - 1));
        let dots = dot4_i16(q, [pick(0), pick(1), pick(2), pick(3)]);
        for (o, dot) in dots.into_iter().enumerate() {
            let c = block + o;
            if c >= n {
                break;
            }
            out.push(dot as f32 * scales[c]);
        }
    }
    out
}

/// Index of the best score (lowest index on ties).
fn nearest(scores: &[f32]) -> u32 {
    let mut best = 0usize;
    for (c, s) in scores.iter().enumerate() {
        if *s > scores[best] {
            best = c;
        }
    }
    u32::try_from(best).unwrap_or(u32::MAX)
}

/// The `n` best lists (score, then lower index), in list order.
fn top_lists(scores: &[f32], n: usize) -> Vec<u32> {
    let cmp = |a: &u32, b: &u32| {
        scores[*b as usize]
            .total_cmp(&scores[*a as usize])
            .then(a.cmp(b))
    };
    let mut idx: Vec<u32> = (0..u32::try_from(scores.len()).unwrap_or(u32::MAX)).collect();
    if n < idx.len() {
        idx.select_nth_unstable_by(n, cmp);
        idx.truncate(n);
    }
    idx.sort_unstable();
    idx
}

/// Quantizes float centroids (rows of `dims`) to widened int8 rows and scales.
fn quantize_centroids(centroids: &[f32], dims: usize) -> (Vec<i16>, Vec<f32>) {
    let rows: Vec<Vec<f32>> = centroids.chunks_exact(dims).map(<[f32]>::to_vec).collect();
    let q = Windows::quantize(&rows);
    (q.values.iter().map(|&v| i16::from(v)).collect(), q.scales)
}

/// `a` beats `b` (higher score; on a tie the lower target window, then the lower query window,
/// which is the exact scan's first-maximum order).
fn better(a: (f32, usize, usize), b: (f32, usize, usize)) -> bool {
    match a.0.total_cmp(&b.0) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => (a.2, a.1) < (b.2, b.1),
    }
}

impl IvfIndex {
    /// `dims` must be a positive multiple of 8 (the scan kernel's lane width).
    #[must_use]
    pub fn new(dims: usize) -> Self {
        Self::with_config(dims, IvfConfig::default())
    }

    #[must_use]
    pub(crate) fn with_config(dims: usize, config: IvfConfig) -> Self {
        assert!(
            dims > 0 && dims.is_multiple_of(8),
            "window dims must be a positive multiple of 8"
        );
        Self {
            dims,
            config,
            centroids: Vec::new(),
            centroid_scales: Vec::new(),
            lists: vec![IvfList::default()],
            positions: BTreeMap::new(),
            windows: 0,
            trained_for: 0,
        }
    }

    /// Lists held now.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn list_count(&self) -> usize {
        self.lists.len()
    }

    /// Window count at the last training.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn trained_for(&self) -> usize {
        self.trained_for
    }

    /// Nearest list of one widened window.
    fn assign(&self, q: &[i16]) -> u32 {
        if self.centroid_scales.is_empty() {
            return 0;
        }
        nearest(&centroid_scores(
            &self.centroids,
            &self.centroid_scales,
            self.dims,
            q,
        ))
    }

    /// Trains centroids on a strided sample and reassigns every window.
    #[allow(
        clippy::too_many_lines,
        reason = "Training and reassignment share the same borrowed rows and deterministic window order."
    )]
    fn retrain(&mut self) {
        let started = std::time::Instant::now();
        let dims = self.dims;
        let old = std::mem::take(&mut self.lists);
        let row = |(l, p): (u32, u32)| -> (&[i8], f32) {
            let list = &old[l as usize];
            let p = p as usize;
            (&list.values[p * dims..(p + 1) * dims], list.scales[p])
        };
        // Every window in file-id / window order.
        let order: Vec<(FileId, u32, (u32, u32))> = self
            .positions
            .iter()
            .flat_map(|(f, ps)| {
                ps.iter()
                    .enumerate()
                    .map(move |(w, &lp)| (*f, u32::try_from(w).unwrap_or(u32::MAX), lp))
            })
            .collect();
        let total = order.len();
        let lists = self.config.lists_for(total);
        self.trained_for = total;
        self.centroids.clear();
        self.centroid_scales.clear();
        if lists > 1 {
            let sample_n = (lists * self.config.sample_per_list).min(total);
            let sample: Vec<(&[i8], f32)> = (0..sample_n)
                .map(|k| row(order[k * total / sample_n].2))
                .collect();
            let wide: Vec<i16> = sample
                .iter()
                .flat_map(|(v, _)| v.iter().map(|&x| i16::from(x)))
                .collect();
            let unit = |v: &[i8], s: f32| -> Vec<f32> {
                let mut out: Vec<f32> = v.iter().map(|&x| f32::from(x) * s).collect();
                let norm = out.iter().map(|x| x * x).sum::<f32>().sqrt();
                if norm > 0.0 {
                    for x in &mut out {
                        *x /= norm;
                    }
                }
                out
            };
            let mut centroids: Vec<f32> = (0..lists)
                .flat_map(|c| {
                    let (v, s) = sample[c * sample_n / lists];
                    unit(v, s)
                })
                .collect();
            for _ in 0..self.config.iterations {
                let (qc, qs) = quantize_centroids(&centroids, dims);
                let assigned: Vec<u32> = wide
                    .par_chunks_exact(dims)
                    .map(|q| nearest(&centroid_scores(&qc, &qs, dims, q)))
                    .collect();
                // Sums in sample order (fixed, independent of the thread count).
                let mut sums = vec![0f32; lists * dims];
                let mut counts = vec![0usize; lists];
                for ((v, s), &a) in sample.iter().zip(&assigned) {
                    let a = a as usize;
                    counts[a] += 1;
                    for (acc, x) in sums[a * dims..(a + 1) * dims].iter_mut().zip(*v) {
                        *acc += f32::from(*x) * s;
                    }
                }
                for (c, &count) in counts.iter().enumerate() {
                    // An empty list keeps its centroid.
                    if count == 0 {
                        continue;
                    }
                    let sum = &sums[c * dims..(c + 1) * dims];
                    let norm = sum.iter().map(|x| x * x).sum::<f32>().sqrt();
                    if norm > 0.0 {
                        for (dst, x) in centroids[c * dims..(c + 1) * dims].iter_mut().zip(sum) {
                            *dst = x / norm;
                        }
                    }
                }
            }
            (self.centroids, self.centroid_scales) = quantize_centroids(&centroids, dims);
        }
        let assigned: Vec<u32> = order
            .par_iter()
            .map_init(Vec::new, |wide, &(_, _, lp)| {
                widen_into(row(lp).0, wide);
                self.assign(wide)
            })
            .collect();
        let mut fresh = vec![IvfList::default(); lists];
        let mut moved = Vec::with_capacity(total);
        for (&(file, window, lp), &a) in order.iter().zip(&assigned) {
            let (values, scale) = row(lp);
            moved.push((a, fresh[a as usize].push(file, window, values, scale)));
        }
        for (slot, lp) in self
            .positions
            .values_mut()
            .flat_map(|ps| ps.iter_mut())
            .zip(moved)
        {
            *slot = lp;
        }
        self.lists = fresh;
        tracing::info!(
            windows = total,
            lists,
            ivf_rebuild_us = started.elapsed().as_micros(),
            "learned IVF rebuilt"
        );
    }

    /// Retrains when the window count drifted past the growth or shrink factor.
    fn maybe_retrain(&mut self) {
        let n = self.windows;
        if n == 0 {
            self.centroids.clear();
            self.centroid_scales.clear();
            self.lists = vec![IvfList::default()];
            self.trained_for = 0;
            return;
        }
        if self.trained_for == 0
            || n >= self.trained_for.saturating_mul(self.config.retrain_growth)
            || n.saturating_mul(self.config.retrain_shrink) < self.trained_for
        {
            self.retrain();
        }
    }

    /// Removes files and compacts the touched lists (no retrain).
    fn remove_inner(&mut self, files: &[FileId]) {
        let drop: BTreeSet<FileId> = files
            .iter()
            .copied()
            .filter(|f| self.positions.contains_key(f))
            .collect();
        if drop.is_empty() {
            return;
        }
        for f in &drop {
            self.windows -= self.positions.remove(f).map_or(0, |p| p.len());
        }
        let dims = self.dims;
        for (l, list) in self.lists.iter_mut().enumerate() {
            if !list.files.iter().any(|f| drop.contains(f)) {
                continue;
            }
            let l = u32::try_from(l).unwrap_or(u32::MAX);
            let old = std::mem::take(list);
            for p in 0..old.len() {
                let file = old.files[p];
                if drop.contains(&file) {
                    continue;
                }
                let window = old.windows[p];
                let at = list.push(
                    file,
                    window,
                    &old.values[p * dims..(p + 1) * dims],
                    old.scales[p],
                );
                if let Some(ps) = self.positions.get_mut(&file) {
                    ps[window as usize] = (l, at);
                }
            }
        }
    }

    /// Best pair per window of list `l` against the query windows `probing` (those that probe it),
    /// as `(file, score, query window, target window)` at or above `threshold`.
    #[allow(clippy::too_many_arguments, clippy::cast_precision_loss)]
    fn scan_list(
        &self,
        l: u32,
        probing: &[usize],
        rows: &[&[i16]],
        query_scales: &[f32],
        threshold: f32,
        accept: &(dyn Fn(FileId) -> bool + Sync),
        wide: &mut Vec<i16>,
    ) -> Vec<(FileId, f32, usize, usize)> {
        let list = &self.lists[l as usize];
        let n = list.len();
        let mut out = Vec::new();
        if n == 0 {
            return out;
        }
        let dims = self.dims;
        // Reuse a 4-window scratch buffer (4 * dims i16, L1-resident) and widen only accepted
        // windows instead of widening the entire list upfront.
        wide.resize(4 * dims, 0);
        // Windows of one file often sit next to each other: cache the last accept answer.
        let mut cached: Option<(FileId, bool)> = None;
        let mut accepted = |file: FileId| match cached {
            Some((f, ok)) if f == file => ok,
            _ => {
                let ok = accept(file);
                cached = Some((file, ok));
                ok
            }
        };
        for block in (0..n).step_by(4) {
            let ok: [bool; 4] =
                std::array::from_fn(|o| block + o < n && accepted(list.files[block + o]));
            if !ok.iter().any(|&b| b) {
                continue;
            }
            for o in 0..4 {
                if ok[o] {
                    let k = block + o;
                    let src = &list.values[k * dims..(k + 1) * dims];
                    let dst = &mut wide[o * dims..(o + 1) * dims];
                    for (d, &s) in dst.iter_mut().zip(src) {
                        *d = i16::from(s);
                    }
                }
            }
            let (t0, rest) = wide.split_at(dims);
            let (t1, rest) = rest.split_at(dims);
            let (t2, t3) = rest.split_at(dims);
            let mut best = [(f32::MIN, 0usize); 4];
            for &i in probing {
                let dots = dot4_i16(rows[i], [t0, t1, t2, &t3[..dims]]);
                for (o, dot) in dots.into_iter().enumerate() {
                    if !ok[o] {
                        continue;
                    }
                    // Same formula and order as the exact scan, so scores are bit-identical.
                    let score = dot as f32 * query_scales[i] * list.scales[block + o];
                    if score > best[o].0 {
                        best[o] = (score, i);
                    }
                }
            }
            for (o, &(score, i)) in best.iter().enumerate() {
                if ok[o] && score >= threshold {
                    let k = block + o;
                    out.push((list.files[k], score, i, list.windows[k] as usize));
                }
            }
        }
        out
    }
}

impl WindowSearch for IvfIndex {
    fn probes_subset(&self) -> bool {
        self.config.nprobe.max(1) < self.lists.len()
    }

    fn backend(&self) -> Backend {
        Backend::Ivf
    }
    fn params(&self) -> String {
        format!("{} (lists {})", self.config.params(), self.lists.len())
    }
    fn dims(&self) -> usize {
        self.dims
    }
    fn file_count(&self) -> usize {
        self.positions.len()
    }
    fn window_count(&self) -> usize {
        self.windows
    }
    fn memory_bytes(&self) -> usize {
        self.lists.iter().map(IvfList::bytes).sum::<usize>()
            + self.windows * 8
            + self.centroids.len() * 2
            + self.centroid_scales.len() * 4
    }
    fn contains(&self, file: FileId) -> bool {
        self.positions.contains_key(&file)
    }
    fn files(&self) -> Vec<FileId> {
        self.positions.keys().copied().collect()
    }
    fn windows_of(&self, file: FileId) -> Option<Windows> {
        let ps = self.positions.get(&file)?;
        let dims = self.dims;
        let mut out = Windows {
            values: Vec::with_capacity(ps.len() * dims),
            scales: Vec::with_capacity(ps.len()),
        };
        for &(l, p) in ps {
            let list = &self.lists[l as usize];
            let p = p as usize;
            out.values
                .extend_from_slice(&list.values[p * dims..(p + 1) * dims]);
            out.scales.push(list.scales[p]);
        }
        Some(out)
    }
    fn insert(&mut self, file: FileId, windows: &Windows) {
        debug_assert_eq!(windows.values.len(), windows.len() * self.dims);
        self.remove_inner(&[file]);
        if !windows.is_empty() {
            let assigned: Vec<u32> = windows
                .values
                .par_chunks_exact(self.dims)
                .map_init(Vec::new, |wide, v| {
                    widen_into(v, wide);
                    self.assign(wide)
                })
                .collect();
            let mut ps = Vec::with_capacity(windows.len());
            for (w, ((values, &scale), &a)) in windows
                .values
                .chunks_exact(self.dims)
                .zip(&windows.scales)
                .zip(&assigned)
                .enumerate()
            {
                let w = u32::try_from(w).unwrap_or(u32::MAX);
                ps.push((a, self.lists[a as usize].push(file, w, values, scale)));
            }
            self.positions.insert(file, ps);
            self.windows += windows.len();
        }
        self.maybe_retrain();
    }
    fn remove(&mut self, files: &[FileId]) {
        self.remove_inner(files);
        self.maybe_retrain();
    }
    fn query(
        &self,
        query: &Windows,
        threshold: f32,
        top_k: usize,
        accept: &(dyn Fn(FileId) -> bool + Sync),
    ) -> Vec<WindowHit> {
        if query.is_empty() || top_k == 0 || self.windows == 0 {
            return Vec::new();
        }
        let dims = self.dims;
        let mut wide_query = Vec::new();
        widen_into(&query.values, &mut wide_query);
        let rows: Vec<&[i16]> = wide_query.chunks_exact(dims).collect();
        let per_window: Vec<Vec<u32>> = if self.lists.len() == 1 {
            vec![vec![0]; rows.len()]
        } else {
            let nprobe = self.config.nprobe.clamp(1, self.lists.len());
            rows.par_iter()
                .map(|q| {
                    top_lists(
                        &centroid_scores(&self.centroids, &self.centroid_scales, dims, q),
                        nprobe,
                    )
                })
                .collect()
        };
        // Query windows per probed list, both in ascending order.
        let mut probes: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for (i, lists) in per_window.into_iter().enumerate() {
            for l in lists {
                probes.entry(l).or_default().push(i);
            }
        }
        let probes: Vec<(u32, Vec<usize>)> = probes.into_iter().collect();
        let found: Vec<Vec<(FileId, f32, usize, usize)>> = probes
            .par_iter()
            .map_init(Vec::new, |wide, (l, probing)| {
                self.scan_list(*l, probing, &rows, &query.scales, threshold, accept, wide)
            })
            .collect();
        let mut best: BTreeMap<FileId, (f32, usize, usize)> = BTreeMap::new();
        for (file, score, i, j) in found.into_iter().flatten() {
            match best.entry(file) {
                Entry::Vacant(e) => {
                    e.insert((score, i, j));
                }
                Entry::Occupied(mut e) => {
                    if better((score, i, j), *e.get()) {
                        e.insert((score, i, j));
                    }
                }
            }
        }
        rank_hits(best, threshold, top_k)
    }

    /// Files are queried in parallel; results keep file order, so they do not depend on threads.
    fn all_candidates(
        &self,
        params: &Level1Params,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Vec<Candidate> {
        let files = self.files();
        let per_file: Vec<Option<Vec<Candidate>>> = files
            .par_iter()
            .map(|&file| {
                if cancelled() {
                    return None;
                }
                let windows = self.windows_of(file)?;
                Some(
                    self.query(&windows, params.threshold, params.per_file_top_k, &|o| {
                        o > file
                    })
                    .iter()
                    .map(|hit| hit.candidate(file))
                    .collect(),
                )
            })
            .collect();
        if cancelled() {
            return Vec::new();
        }
        per_file.into_iter().flatten().flatten().collect()
    }
}

/// Candidate recall of `got` against `reference` (pairs, order-free), for diagnostics.
#[must_use]
pub fn pair_recall(reference: &[Candidate], got: &[Candidate]) -> (usize, usize) {
    let key = |c: &Candidate| if c.a < c.b { (c.a, c.b) } else { (c.b, c.a) };
    let want: BTreeSet<_> = reference.iter().map(key).collect();
    let have: BTreeSet<_> = got.iter().map(key).collect();
    (want.intersection(&have).count(), want.len())
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_wrap)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::learned::pooled_windows_f32;

    const D: usize = 128;
    /// Windows per file of the clustered library.
    const WINDOWS: usize = 12;
    /// Small IVF so a few hundred windows already use many lists.
    const SMALL: IvfConfig = IvfConfig {
        single_list_below: 64,
        min_lists: 4,
        max_lists: 64,
        sample_per_list: 16,
        iterations: 6,
        nprobe: 2,
        retrain_growth: 4,
        retrain_shrink: 4,
    };

    fn unit_rows(seed: u64, count: usize, dims: usize) -> Vec<f32> {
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

    fn normalized(v: Vec<f32>) -> Vec<f32> {
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.into_iter().map(|x| x / norm).collect()
    }

    /// `files` files of [`WINDOWS`] windows around 24 cluster centres (centre + 2x noise, cosine
    /// about 0.2 between unrelated windows of one cluster). Odd file k holds a light-noise copy of
    /// windows 2..6 of file k-1 at windows 1..5 (cosine about 0.96).
    fn clustered(files: usize) -> BTreeMap<FileId, Windows> {
        let centres = unit_rows(77, 24, D);
        let base = |k: usize| -> Vec<Vec<f32>> {
            let noise = unit_rows(1000 + k as u64, WINDOWS, D);
            (0..WINDOWS)
                .map(|w| {
                    let c = (k * 7 + w / 3) % 24;
                    normalized(
                        (0..D)
                            .map(|d| centres[c * D + d] + 2.0 * noise[w * D + d])
                            .collect(),
                    )
                })
                .collect()
        };
        let mut out = BTreeMap::new();
        for k in 0..files {
            let mut rows = base(k);
            if k % 2 == 1 {
                let src = base(k - 1);
                let noise = unit_rows(5000 + k as u64, 4, D);
                for t in 0..4 {
                    rows[1 + t] = normalized(
                        src[2 + t]
                            .iter()
                            .zip(&noise[t * D..(t + 1) * D])
                            .map(|(s, n)| s + 0.3 * n)
                            .collect(),
                    );
                }
            }
            out.insert(FileId(k as i64), Windows::quantize(&rows));
        }
        out
    }

    fn ivf(lib: &BTreeMap<FileId, Windows>, config: IvfConfig) -> IvfIndex {
        let mut index = IvfIndex::with_config(D, config);
        for (f, w) in lib {
            index.insert(*f, w);
        }
        index
    }

    fn all_pairs(index: &dyn WindowSearch) -> Vec<Candidate> {
        let params = Level1Params::for_library(index.file_count());
        index.all_candidates(&params, &|| false)
    }

    fn planted(files: usize) -> Vec<(FileId, FileId)> {
        (1..files)
            .step_by(2)
            .map(|k| (FileId(k as i64 - 1), FileId(k as i64)))
            .collect()
    }

    #[test]
    fn incremental_ivf_finds_one_way_forward_probe() {
        let mut index = IvfIndex::with_config(
            8,
            IvfConfig {
                single_list_below: 3,
                min_lists: 3,
                max_lists: 3,
                ..SMALL
            },
        );
        let row = |degrees: f32| {
            let (y, x) = degrees.to_radians().sin_cos();
            vec![x, y, 0., 0., 0., 0., 0., 0.]
        };
        // Train three lists. The two closest centroids to A are 0 and 30,
        // while B probes 30 and 50, missing the list containing A.
        index.insert(
            FileId(3),
            &Windows::quantize(&[row(0.), row(30.), row(50.)]),
        );
        let (a, b) = (FileId(1), FileId(2));
        index.insert(a, &Windows::quantize(&[row(10.)]));
        index.insert(b, &Windows::quantize(&[row(180.), row(30.)]));
        let params = Level1Params::for_library(3);
        let cold = all_pairs(&index);
        assert!(cold.iter().any(|c| (c.a, c.b) == (a, b)));
        let dirty = BTreeSet::from([b]);
        let incremental = index.candidates_for_dirty(&dirty, &params, &|| false);
        assert!(incremental.iter().all(|c| c.a == b));
        let expected: Vec<_> = cold
            .iter()
            .copied()
            .filter(|c| c.a == b || c.b == b)
            .collect();
        assert_eq!(
            incremental
                .into_iter()
                .filter_map(Candidate::canonical)
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            index.candidates_for_dirty(&BTreeSet::from([a, b]), &params, &|| false),
            cold
        );
        assert!(
            index
                .candidates_for_dirty(&dirty, &params, &|| true)
                .is_empty()
        );
        let mut limited = params;
        limited.per_file_top_k = 1;
        // The training file is closer to A than B, consuming A's only slot.
        assert!(
            index
                .candidates_for_dirty(&dirty, &limited, &|| false)
                .iter()
                .all(|c| c.b != a)
        );
    }

    #[test]
    fn incremental_high_id_keeps_reverse_top_k() {
        let mut index = WindowIndex::new("test", 8);
        for (id, mut row) in [(1, vec![1., 0.]), (2, vec![0.6, 0.8]), (3, vec![0.8, 0.6])] {
            row.resize(8, 0.);
            index.insert(FileId(id), &Windows::quantize(&[row]));
        }
        let mut params = Level1Params::for_library(3);
        params.per_file_top_k = 1;
        let cold = index.all_candidates(&params, &|| false);
        assert_eq!(cold.len(), 2);
        assert_eq!(
            pair_recall(&cold, &index.candidates_for(FileId(3), &params)),
            (2, 2)
        );
    }

    #[test]
    fn ivf_finds_every_planted_copy_and_only_exact_pairs() {
        let lib = clustered(80);
        let exact = build_index(Backend::Exact, D, &lib);
        let reference = all_pairs(exact.as_ref());
        let index = ivf(&lib, SMALL);
        assert!(index.list_count() > 4, "{}", index.list_count());
        let got = all_pairs(&index);
        let (found, total) = pair_recall(&reference, &got);
        eprintln!(
            "ivf: candidate recall {found}/{total} vs exact ({})",
            index.params()
        );
        let key = |c: &Candidate| (c.a.min(c.b), c.a.max(c.b));
        for pair in planted(80) {
            let c = got
                .iter()
                .find(|c| key(c) == pair)
                .unwrap_or_else(|| panic!("planted pair {pair:?} missed"));
            let r = reference.iter().find(|r| key(r) == pair).unwrap();
            assert_eq!(c.offset_hint_ms, r.offset_hint_ms, "{pair:?}");
        }
        // IVF scores exactly, so it never adds a pair the exact scan would not report.
        let want: BTreeSet<_> = reference.iter().map(key).collect();
        assert!(got.iter().all(|c| want.contains(&key(c))));
    }

    #[test]
    fn ivf_is_deterministic() {
        let lib = clustered(60);
        let a = ivf(&lib, SMALL);
        let b = ivf(&lib, SMALL);
        assert_eq!(a.centroids, b.centroids);
        assert_eq!(a.centroid_scales, b.centroid_scales);
        assert_eq!(all_pairs(&a), all_pairs(&b));
        // Thread count does not change the result.
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        let c = pool.install(|| ivf(&lib, SMALL));
        assert_eq!(a.centroids, c.centroids);
        let q = lib[&FileId(9)].clone();
        assert_eq!(
            a.query(&q, -1.0, 20, &|o| o != FileId(9)),
            pool.install(|| c.query(&q, -1.0, 20, &|o| o != FileId(9)))
        );
    }

    #[test]
    fn single_list_equals_the_exact_scan() {
        let lib = clustered(40);
        let exact = build_index(Backend::Exact, D, &lib);
        let index = build_index(Backend::Ivf, D, &lib);
        assert!(index.window_count() < IVF_SINGLE_LIST_BELOW);
        for file in exact.files() {
            let q = exact.windows_of(file).unwrap();
            assert_eq!(
                index.query(&q, -1.0, 10, &|o| o != file),
                exact.query(&q, -1.0, 10, &|o| o != file),
                "{file:?}"
            );
        }
        assert_eq!(all_pairs(index.as_ref()), all_pairs(exact.as_ref()));
    }

    #[test]
    fn ivf_insert_remove_and_replace() {
        let lib = clustered(60);
        let mut index = ivf(&lib, SMALL);
        let total: usize = lib.values().map(Windows::len).sum();
        assert_eq!(index.window_count(), total);
        index.remove(&[FileId(0)]);
        assert!(!index.contains(FileId(0)));
        assert_eq!(index.window_count(), total - WINDOWS);
        let q = lib[&FileId(1)].clone();
        assert!(
            index
                .query(&q, -1.0, 100, &|o| o != FileId(1))
                .iter()
                .all(|h| h.file != FileId(0))
        );
        // Compaction keeps every other file's windows.
        for (f, w) in &lib {
            if *f != FileId(0) {
                assert_eq!(index.windows_of(*f).as_ref(), Some(w), "{f:?}");
            }
        }
        let params = Level1Params::for_library(60);
        assert!(
            index
                .candidates_for(FileId(1), &params)
                .iter()
                .all(|c| c.b != FileId(0))
        );
        index.insert(FileId(0), &lib[&FileId(0)]);
        assert!(
            index
                .candidates_for(FileId(1), &params)
                .iter()
                .any(|c| c.b == FileId(0))
        );
        // Re-inserting replaces; an empty set removes.
        index.insert(FileId(0), &lib[&FileId(0)]);
        assert_eq!((index.file_count(), index.window_count()), (60, total));
        index.insert(FileId(0), &Windows::default());
        assert!(!index.contains(FileId(0)));
        assert_eq!(index.window_count(), total - WINDOWS);
    }

    #[test]
    fn ivf_retrains_on_growth_and_shrink() {
        let lib = clustered(80);
        let mut index = IvfIndex::with_config(D, SMALL);
        let mut trainings = BTreeSet::new();
        for (f, w) in &lib {
            index.insert(*f, w);
            trainings.insert(index.trained_for());
        }
        // Geometric: 12, 48, 192, 768 windows.
        assert_eq!(
            trainings.into_iter().collect::<Vec<_>>(),
            vec![12, 48, 192, 768]
        );
        assert_eq!(index.list_count(), SMALL.lists_for(768));
        // Newly assigned windows are still found.
        let got = all_pairs(&index);
        assert!(
            planted(80)
                .iter()
                .all(|p| got.iter().any(|c| (c.a, c.b) == *p))
        );
        let drop: Vec<FileId> = (0..70).map(FileId).collect();
        index.remove(&drop);
        assert_eq!(index.trained_for(), 120, "shrink below 768/4 retrains");
        assert_eq!(index.list_count(), SMALL.lists_for(120));
        index.remove(&(70..80).map(FileId).collect::<Vec<_>>());
        assert_eq!((index.trained_for(), index.list_count()), (0, 1));
    }

    #[test]
    fn ivf_all_candidates_stops_on_cancel() {
        let lib = clustered(60);
        let index = ivf(&lib, SMALL);
        let params = Level1Params::for_library(60);
        assert!(index.all_candidates(&params, &|| true).is_empty());
        let checks = AtomicUsize::new(0);
        let later = || checks.fetch_add(1, Ordering::Relaxed) > 10;
        assert!(index.all_candidates(&params, &later).is_empty());
        assert!(!index.all_candidates(&params, &|| false).is_empty());
    }

    #[test]
    fn backend_choice_follows_window_count_and_parses() {
        assert_eq!(choose_backend(10), Backend::Exact);
        assert_eq!(choose_backend(EXACT_MAX_WINDOWS - 1), Backend::Exact);
        assert_eq!(choose_backend(EXACT_MAX_WINDOWS), Backend::Ivf);
        for b in [Backend::Exact, Backend::Ivf] {
            assert_eq!(Backend::parse(b.name()), Some(b));
        }
        assert_eq!(Backend::parse("other"), None);
        assert!(Backend::Ivf.params().contains(&format!("np{IVF_NPROBE}")));
        assert_eq!(IvfConfig::default().lists_for(IVF_SINGLE_LIST_BELOW - 1), 1);
        assert_eq!(IvfConfig::default().lists_for(1_000_000), 1_000);
        assert_eq!(
            IvfConfig::default().lists_for(usize::MAX / 2),
            IVF_MAX_LISTS
        );
    }

    #[test]
    fn pca_projects_like_the_research_formula_and_rejects_bad_assets() {
        let (inp, out) = (16, 8);
        let mean: Vec<f32> = (0..inp).map(|i| i as f32 * 0.01).collect();
        let comps: Vec<f32> = (0..inp * out)
            .map(|i| ((i * 7) % 11) as f32 - 5.0)
            .collect();
        let bytes: Vec<u8> = mean
            .iter()
            .chain(&comps)
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let pca = Pca::from_le_bytes("t", &bytes, inp, out).unwrap();
        let w = pooled_windows_f32(&unit_rows(3, 8, inp), inp).remove(0);
        let z = pca.project(&w);
        // Reference: (w - mean) . row, normalized.
        let raw: Vec<f32> = comps
            .chunks_exact(inp)
            .map(|r| {
                r.iter()
                    .zip(&w)
                    .zip(&mean)
                    .map(|((c, x), m)| c * (x - m))
                    .sum()
            })
            .collect();
        let n = raw.iter().map(|x| x * x).sum::<f32>().sqrt() + 1e-7;
        for (a, b) in z.iter().zip(&raw) {
            assert!((a - b / n).abs() < 1e-5);
        }
        assert!(Pca::from_le_bytes("t", &bytes[..8], inp, out).is_err());
        let mut nan = bytes.clone();
        nan[..4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(Pca::from_le_bytes("t", &nan, inp, out).is_err());
        let p = Projection::Pca(Arc::new(pca));
        assert_eq!(p.id(), "t");
        assert_eq!(p.out_dims(inp), out);
        assert_eq!(Projection::Identity.id(), "none");
    }

    /// The transposed projection gives the same bits as the previous row-by-row dot products
    /// (`Iterator::sum` over `components[j][i] * (w[i] - mean[i])`, then the same normalization), on
    /// the product shape (512 -> 128) with real-like windows and an exact zero window.
    #[test]
    fn pca_projection_is_bit_identical_to_row_dot_products() {
        let (inp, out) = (512, 128);
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 40) as f32 / (1u64 << 23) as f32 - 1.0
        };
        let mean: Vec<f32> = (0..inp).map(|_| next() * 0.02).collect();
        let comps: Vec<f32> = (0..inp * out).map(|_| next() * 0.1).collect();
        let pca = Pca::new("bits", mean.clone(), comps.clone(), inp, out);
        let row_by_row = |window: &[f32]| -> Vec<f32> {
            let centered: Vec<f32> = window.iter().zip(&mean).map(|(w, m)| w - m).collect();
            let mut z: Vec<f32> = comps
                .chunks_exact(inp)
                .map(|row| row.iter().zip(&centered).map(|(a, b)| a * b).sum())
                .collect();
            let norm = z.iter().map(|x| x * x).sum::<f32>().sqrt() + 1e-7;
            for v in &mut z {
                *v /= norm;
            }
            z
        };
        let mut windows = pooled_windows_f32(&unit_rows(5, 64, inp), inp);
        windows.push(mean.clone());
        windows.push(vec![0.0; inp]);
        for window in &windows {
            let bits = |v: Vec<f32>| v.into_iter().map(f32::to_bits).collect::<Vec<_>>();
            assert_eq!(bits(pca.project(window)), bits(row_by_row(window)));
        }
    }

    #[test]
    fn queries_stay_on_the_callers_rayon_pool() {
        let lib = clustered(40);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        let seen = std::sync::Mutex::new(BTreeSet::new());
        let indexes: Vec<Box<dyn WindowSearch>> = vec![
            build_index(Backend::Exact, D, &lib),
            Box::new(ivf(&lib, SMALL)),
        ];
        for index in &indexes {
            pool.install(|| {
                let accept = |_f: FileId| {
                    seen.lock().unwrap().insert(rayon::current_thread_index());
                    true
                };
                let q = lib[&FileId(1)].clone();
                let _ = index.query(&q, 0.0, 10, &accept);
            });
        }
        let seen = seen.into_inner().unwrap();
        assert!(seen.iter().all(|i| i.is_some_and(|i| i < 2)), "{seen:?}");
    }

    #[test]
    fn ivf_query_matches_exact_under_mixed_accept_filter() {
        let lib = clustered(23);
        let exact = build_index(Backend::Exact, D, &lib);
        let full_probe = IvfConfig {
            nprobe: SMALL.max_lists,
            ..SMALL
        };
        let index = ivf(&lib, full_probe);
        assert!(index.list_count() > 1);
        for (&query_id, query) in lib.iter().take(5) {
            for modulus in [2i64, 3, 5] {
                let accept = |f: FileId| f != query_id && f.0 % modulus != 0;
                let want = exact.query(query, 0.2, 20, &accept);
                let got = index.query(query, 0.2, 20, &accept);
                assert_eq!(got.len(), want.len(), "query={query_id:?} mod={modulus}");
                for (g, w) in got.iter().zip(&want) {
                    assert_eq!(g.file, w.file);
                    assert_eq!(g.query_window, w.query_window);
                    assert_eq!(g.target_window, w.target_window);
                    assert_eq!(g.score.to_bits(), w.score.to_bits());
                }
            }
        }
    }
}
