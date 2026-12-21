use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use dupesift_core::Result;
use dupesift_core::binary;
use dupesift_core::types::{Codec, VideoDuration};

use crate::dct_basis::DCT_BASIS_BITS;
use crate::simd;

pub const PHASH_GRID: usize = 32;

pub const PHASH_LOWFREQ: usize = 8;

pub const REENCODE_STABILITY_THRESHOLD: f64 = 0.75;

/// 가운데 잘라 낸 영역의 가로·세로 비율(%). 가장자리를 잘라 낸 사본은 원본의 가운데 영역과 같은
/// 화면이므로, 원본 쪽에서 이 배율로 잘라 해시를 만들어 두면 서로 비교할 수 있다.
pub const CROP_PERCENTS: [u32; 2] = [85, 70];

/// `CROP_PERCENTS` 순서의 가운데 영역 pHash.
pub type CropHashes = [u64; 2];

/// True horizontally reflected full-frame, 85%, and 70% pHashes.
pub type MirrorHashes = [u64; 3];

const CELLS: usize = PHASH_GRID * PHASH_GRID;

#[derive(Debug, Clone, Copy)]
pub struct GrayFrame<'a> {
    pub width: u32,
    pub height: u32,
    pub pixels: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GopSignature {
    pub keyframe_count: u32,
    pub mean_gop_ms: u32,
    pub max_gop_ms: u32,
}

impl GopSignature {
    #[must_use]
    pub fn from_durations(durations: &[u64]) -> Self {
        if durations.is_empty() {
            return Self {
                keyframe_count: 0,
                mean_gop_ms: 0,
                max_gop_ms: 0,
            };
        }
        let count = durations.len() as u64;
        let sum: u64 = durations.iter().copied().sum();
        let max = durations.iter().copied().max().unwrap_or(0);
        Self {
            keyframe_count: saturating_u32(count),
            mean_gop_ms: saturating_u32(sum / count),
            max_gop_ms: saturating_u32(max),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tier1Fingerprint {
    pub duration_ms: u64,
    pub codec: Codec,
    pub gop: GopSignature,
    pub global_phash: u64,
}

impl Tier1Fingerprint {
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        binary::encode(self)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        binary::decode(bytes)
    }
}

#[must_use]
pub fn build_tier1(
    duration: VideoDuration,
    codec: Codec,
    gop_durations_ms: &[u64],
    frames: &[GrayFrame<'_>],
) -> Tier1Fingerprint {
    Tier1Fingerprint {
        duration_ms: duration.as_millis(),
        codec,
        gop: GopSignature::from_durations(gop_durations_ms),
        global_phash: phash_frames(frames),
    }
}

#[derive(Debug, Clone)]
pub struct Tier1Builder {
    accum: Vec<f64>,
    used: u32,
    /// `CROP_PERCENTS`별 평균 grid. `push_crops`를 부르기 전에는 비어 있다.
    crop_accum: Vec<f64>,
    crop_used: u32,
    mirror_accum: Vec<f64>,
    mirror_used: u32,
}

impl Default for Tier1Builder {
    fn default() -> Self {
        Self::new()
    }
}

impl Tier1Builder {
    #[must_use]
    pub fn new() -> Self {
        Self {
            accum: vec![0.0_f64; PHASH_GRID * PHASH_GRID],
            used: 0,
            crop_accum: Vec::new(),
            crop_used: 0,
            mirror_accum: Vec::new(),
            mirror_used: 0,
        }
    }

    pub fn push(&mut self, frame: &GrayFrame<'_>) {
        let _ = self.push_and_phash(frame);
    }

    /// Adds a frame to the global fingerprint and returns the same frame's
    /// pHash without performing a second full-resolution downscale pass.
    pub fn push_and_phash(&mut self, frame: &GrayFrame<'_>) -> Option<u64> {
        if frame.width == 0 || frame.height == 0 {
            return None;
        }
        let small = downscale(frame);
        for (a, &s) in self.accum.iter_mut().zip(&small) {
            *a += s;
        }
        self.used += 1;
        Some(phash_from_grid(&small))
    }

    /// Adds a frame and computes its pHash plus DCT energy from one downscale
    /// and one full DCT. The returned values are identical to calling the
    /// standalone pHash and DCT-energy paths separately.
    pub fn push_and_analyze(&mut self, frame: &GrayFrame<'_>) -> Option<(u64, f64)> {
        if frame.width == 0 || frame.height == 0 {
            return None;
        }
        Some(self.add_full(&downscale(frame)))
    }

    fn add_full(&mut self, grid: &[f64]) -> (u64, f64) {
        const N: usize = PHASH_GRID;
        for (a, &sample) in self.accum.iter_mut().zip(grid) {
            *a += sample;
        }
        self.used += 1;

        let basis = dct_basis();
        let mut tmp = [0.0_f64; N * N];
        let mut full = [0.0_f64; N * N];
        simd::dct2d_lowblock(grid, N, basis, N, &mut tmp, &mut full);
        (phash_from_full_dct(&full), dct_energy_from_full(&full))
    }

    /// 프레임의 가운데 영역 해시를 만들고 평균 grid에도 더한다. 전체 화면 지문(`push_and_analyze`)과는
    /// 따로 누적하므로 기존 해시는 바뀌지 않는다.
    pub fn push_crops(&mut self, frame: &GrayFrame<'_>) -> Option<CropHashes> {
        if frame.width == 0 || frame.height == 0 {
            return None;
        }
        Some(self.add_crops(&CROP_PERCENTS.map(|percent| downscale_center(frame, percent))))
    }

    fn add_crops<G: AsRef<[f64]>>(&mut self, grids: &[G; CROP_PERCENTS.len()]) -> CropHashes {
        if self.crop_accum.is_empty() {
            self.crop_accum = vec![0.0; CELLS * CROP_PERCENTS.len()];
        }
        let mut out = [0u64; CROP_PERCENTS.len()];
        for (i, grid) in grids.iter().enumerate() {
            let grid = grid.as_ref();
            for (a, &s) in self.crop_accum[i * CELLS..(i + 1) * CELLS]
                .iter_mut()
                .zip(grid)
            {
                *a += s;
            }
            out[i] = phash_from_grid(grid);
        }
        self.crop_used += 1;
        out
    }

    /// `push_and_analyze`, `push_crops` and `push_mirrors` in one call: the same accumulators and
    /// per-frame values, with all six grids summed from one pass over the pixels (cell sums are
    /// integers, so the grids are bit-identical). `region` (such as the border-trimmed area) also
    /// gets its full grid from that pass; its pHash equals `phash_frames` of the region cut out.
    pub fn push_frame(
        &mut self,
        frame: &GrayFrame<'_>,
        region: Option<Region>,
    ) -> Option<(FrameHashes, Option<u64>)> {
        if frame.width == 0 || frame.height == 0 {
            return None;
        }
        let whole = Region::whole(frame);
        let mut specs = vec![
            GridSpec::new(whole, 100, false),
            GridSpec::new(whole, CROP_PERCENTS[0], false),
            GridSpec::new(whole, CROP_PERCENTS[1], false),
            GridSpec::new(whole, 100, true),
            GridSpec::new(whole, CROP_PERCENTS[0], true),
            GridSpec::new(whole, CROP_PERCENTS[1], true),
        ];
        let extra = region.filter(|r| *r != whole);
        if let Some(r) = extra {
            specs.push(GridSpec::new(r, 100, false));
        }
        let grids = region_grids(frame, &specs);
        let region_phash =
            region.map(|_| phash_from_grid(&grids[if extra.is_some() { 6 } else { 0 }]));
        let (phash, dct_energy) = self.add_full(&grids[0]);
        let crops = self.add_crops(&[&grids[1], &grids[2]]);
        let mirrors = self.add_mirrors(&[&grids[3], &grids[4], &grids[5]]);
        Some((
            FrameHashes {
                phash,
                dct_energy,
                crops,
                mirrors,
            },
            region_phash,
        ))
    }

    /// `push_crops`로 누적한 가운데 영역 평균 해시. 누적한 프레임이 없으면 `None`.
    #[must_use]
    pub fn crop_phashes(&self) -> Option<CropHashes> {
        if self.crop_used == 0 {
            return None;
        }
        let inv = f64::from(self.crop_used);
        let mut out = [0u64; CROP_PERCENTS.len()];
        for (i, hash) in out.iter_mut().enumerate() {
            let grid: Vec<f64> = self.crop_accum[i * CELLS..(i + 1) * CELLS]
                .iter()
                .map(|a| a / inv)
                .collect();
            *hash = phash_from_grid(&grid);
        }
        Some(out)
    }

    pub fn push_mirrors(&mut self, frame: &GrayFrame<'_>) -> Option<MirrorHashes> {
        let grids = mirrored_grids(frame)?;
        Some(self.add_mirrors(&grids))
    }

    fn add_mirrors<G: AsRef<[f64]>>(&mut self, grids: &[G; 3]) -> MirrorHashes {
        if self.mirror_accum.is_empty() {
            self.mirror_accum = vec![0.0; CELLS * 3];
        }
        let mut hashes = [0; 3];
        for (i, grid) in grids.iter().enumerate() {
            let grid = grid.as_ref();
            for (sum, sample) in self.mirror_accum[i * CELLS..(i + 1) * CELLS]
                .iter_mut()
                .zip(grid)
            {
                *sum += sample;
            }
            hashes[i] = phash_from_grid(grid);
        }
        self.mirror_used += 1;
        hashes
    }

    #[must_use]
    pub fn mirror_phashes(&self) -> Option<MirrorHashes> {
        (self.mirror_used != 0).then(|| {
            std::array::from_fn(|i| {
                let grid: Vec<_> = self.mirror_accum[i * CELLS..(i + 1) * CELLS]
                    .iter()
                    .map(|v| v / f64::from(self.mirror_used))
                    .collect();
                phash_from_grid(&grid)
            })
        })
    }

    #[must_use]
    pub fn finish(self) -> u64 {
        self.finish_with_secondary().0
    }

    /// 기존 global pHash와 같은 평균 grid에서 저비용 보조 해시를 함께 만든다.
    /// 반환 순서는 `(global_phash, edge_hash, center_crop_phash)`다.
    #[must_use]
    pub fn finish_with_secondary(self) -> (u64, u64, u64) {
        if self.used == 0 {
            return (0, 0, 0);
        }
        let mut accum = self.accum;
        let inv = f64::from(self.used);
        for a in &mut accum {
            *a /= inv;
        }
        (
            phash_from_grid(&accum),
            edge_hash_from_grid(&accum),
            phash_from_grid(&center_crop_grid(&accum)),
        )
    }
}

#[must_use]
pub fn phash_frames(frames: &[GrayFrame<'_>]) -> u64 {
    let mut builder = Tier1Builder::new();
    for f in frames {
        builder.push(f);
    }
    builder.finish()
}

/// 한 프레임의 가운데 영역 해시. 크기가 0인 프레임은 `None`.
#[must_use]
pub fn crop_phashes(frame: &GrayFrame<'_>) -> Option<CropHashes> {
    if frame.width == 0 || frame.height == 0 {
        return None;
    }
    Some(CROP_PERCENTS.map(|percent| phash_from_grid(&downscale_center(frame, percent))))
}

fn mirrored_grids(frame: &GrayFrame<'_>) -> Option<[Vec<f64>; 3]> {
    if frame.width == 0 || frame.height == 0 {
        return None;
    }
    let w = frame.width as usize;
    let pixels: Vec<_> = (0..frame.height as usize)
        .flat_map(|y| {
            (0..w)
                .rev()
                .map(move |x| frame.pixels.get(y * w + x).copied().unwrap_or(0))
        })
        .collect();
    let flipped = GrayFrame {
        pixels: &pixels,
        ..*frame
    };
    Some([
        downscale(&flipped),
        downscale_center(&flipped, 85),
        downscale_center(&flipped, 70),
    ])
}

#[must_use]
pub fn mirror_phashes(frame: &GrayFrame<'_>) -> Option<MirrorHashes> {
    mirrored_grids(frame).map(|grids| grids.map(|grid| phash_from_grid(&grid)))
}

/// Per-frame values of [`Tier1Builder::push_frame`]: the same values `push_and_analyze`,
/// `push_crops` and `push_mirrors` return.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameHashes {
    pub phash: u64,
    pub dct_energy: f64,
    pub crops: CropHashes,
    pub mirrors: MirrorHashes,
}

/// A `width`×`height` rectangle of a frame at (`x`, `y`), such as the border-trimmed area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

impl Region {
    #[must_use]
    pub fn whole(frame: &GrayFrame<'_>) -> Self {
        Self {
            x: 0,
            y: 0,
            width: frame.width as usize,
            height: frame.height as usize,
        }
    }
}

/// `crop_phashes` and `mirror_phashes` of `region` cut out of the frame (pixels past the buffer count
/// as 0, as in the cut-out copy), from one pass over the pixels.
#[must_use]
pub fn region_views(frame: &GrayFrame<'_>, region: Region) -> (CropHashes, MirrorHashes) {
    let specs = [
        GridSpec::new(region, CROP_PERCENTS[0], false),
        GridSpec::new(region, CROP_PERCENTS[1], false),
        GridSpec::new(region, 100, true),
        GridSpec::new(region, CROP_PERCENTS[0], true),
        GridSpec::new(region, CROP_PERCENTS[1], true),
    ];
    let grids = region_grids(frame, &specs);
    (
        [phash_from_grid(&grids[0]), phash_from_grid(&grids[1])],
        [
            phash_from_grid(&grids[2]),
            phash_from_grid(&grids[3]),
            phash_from_grid(&grids[4]),
        ],
    )
}

/// `[start, end)` per grid column or row.
type CellRanges = [(usize, usize); PHASH_GRID];

/// One grid for [`region_grids`]: the `percent`% center of `region`, horizontally mirrored within
/// `region` when `mirrored` — what `downscale_center` gives on that region cut out (and flipped).
#[derive(Debug, Clone, Copy)]
struct GridSpec {
    region: Region,
    percent: u32,
    mirrored: bool,
}

impl GridSpec {
    fn new(region: Region, percent: u32, mirrored: bool) -> Self {
        Self {
            region,
            percent,
            mirrored,
        }
    }

    /// Cell `[start, end)` column and row ranges in frame coordinates, the same cells
    /// `downscale_rect` sums on the cut-out region.
    fn cells(&self) -> (CellRanges, CellRanges) {
        let Region {
            x,
            y,
            width: rw,
            height: rh,
        } = self.region;
        let cw = (rw * self.percent as usize / 100).max(1);
        let ch = (rh * self.percent as usize / 100).max(1);
        let axis = |offset: usize, len: usize| -> [(usize, usize); PHASH_GRID] {
            std::array::from_fn(|t| {
                let lo = offset + t * len / PHASH_GRID;
                let hi = ((offset + (t + 1) * len / PHASH_GRID).max(lo + 1)).min(offset + len);
                (lo, hi)
            })
        };
        let mut xs = axis((rw - cw) / 2, cw);
        for cell in &mut xs {
            *cell = if self.mirrored {
                (x + rw - cell.1, x + rw - cell.0)
            } else {
                (x + cell.0, x + cell.1)
            };
        }
        let ys = axis((rh - ch) / 2, ch).map(|(lo, hi)| (y + lo, y + hi));
        (xs, ys)
    }
}

/// Grids for every spec from one pass over the pixels. Each cell is the integer pixel sum over the
/// same cell `downscale_rect` uses (pixels past the buffer count as 0), divided by the same count, so
/// the grids are bit-identical to downscaling each cut-out (and flipped) region on its own. Column
/// sums accumulate row by row; at each cell row boundary they become one row of a summed-area table
/// sampled only at cell column boundaries.
fn region_grids(f: &GrayFrame<'_>, specs: &[GridSpec]) -> Vec<[f64; CELLS]> {
    let w = f.width as usize;
    let cells: Vec<_> = specs.iter().map(GridSpec::cells).collect();
    let sorted = |mut v: Vec<usize>| {
        v.sort_unstable();
        v.dedup();
        v
    };
    let xs = sorted(
        cells
            .iter()
            .flat_map(|c| c.0)
            .flat_map(|(lo, hi)| [lo, hi])
            .collect(),
    );
    let ys = sorted(
        cells
            .iter()
            .flat_map(|c| c.1)
            .flat_map(|(lo, hi)| [lo, hi])
            .collect(),
    );

    // table[i * xs.len() + j] = sum of pixels in rows [ys[0], ys[i]) and columns [0, xs[j]).
    let mut table = vec![0u64; ys.len() * xs.len()];
    let mut columns = vec![0u32; w];
    let mut next = 0;
    for y in ys[0].. {
        if ys[next] == y {
            let mut acc = 0u64;
            let mut prev = 0;
            for (slot, &x) in table[next * xs.len()..(next + 1) * xs.len()]
                .iter_mut()
                .zip(&xs)
            {
                acc += columns[prev..x].iter().map(|&c| u64::from(c)).sum::<u64>();
                prev = x;
                *slot = acc;
            }
            next += 1;
            if next == ys.len() {
                break;
            }
        }
        let start = (y * w).min(f.pixels.len());
        let row = &f.pixels[start..(start + w).min(f.pixels.len())];
        for (c, &p) in columns.iter_mut().zip(row) {
            *c += u32::from(p);
        }
    }

    let at = |v: &[usize], k: usize| v.binary_search(&k).unwrap_or_default();
    cells
        .iter()
        .map(|(cx, cy)| {
            let mut out = [0.0_f64; CELLS];
            for (ty, &(y0, y1)) in cy.iter().enumerate() {
                let (top, bottom) = (at(&ys, y0) * xs.len(), at(&ys, y1) * xs.len());
                for (tx, &(x0, x1)) in cx.iter().enumerate() {
                    let (left, right) = (at(&xs, x0), at(&xs, x1));
                    let sum = table[bottom + right] + table[top + left]
                        - table[bottom + left]
                        - table[top + right];
                    // Same u32 sum and count as `downscale_rect`.
                    #[allow(clippy::cast_possible_truncation)]
                    let sum = sum as u32;
                    let cnt = u32::try_from((y1 - y0) * (x1 - x0)).unwrap_or(u32::MAX);
                    out[ty * PHASH_GRID + tx] = if cnt > 0 {
                        f64::from(sum) / f64::from(cnt)
                    } else {
                        0.0
                    };
                }
            }
            out
        })
        .collect()
}

#[must_use]
pub fn hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

#[must_use]
pub fn hamming_distance_batch(query: u64, hashes: &[u64]) -> Vec<u32> {
    let mut out = Vec::new();
    simd::hamming_batch(query, hashes, &mut out);
    out
}

fn saturating_u32(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

fn downscale(f: &GrayFrame<'_>) -> Vec<f64> {
    downscale_rect(f, 0, 0, f.width as usize, f.height as usize)
}

/// 가로·세로 `percent`%인 가운데 영역을 grid로 줄인다.
fn downscale_center(f: &GrayFrame<'_>, percent: u32) -> Vec<f64> {
    let (w, h) = (f.width as usize, f.height as usize);
    let rw = (w * percent as usize / 100).max(1);
    let rh = (h * percent as usize / 100).max(1);
    downscale_rect(f, (w - rw) / 2, (h - rh) / 2, rw, rh)
}

/// 프레임 안의 `(rx, ry)`에서 시작하는 `rw`×`rh` 영역을 grid로 줄인다(행 간격은 프레임 폭).
fn downscale_rect(f: &GrayFrame<'_>, rx: usize, ry: usize, rw: usize, rh: usize) -> Vec<f64> {
    let w = f.width as usize;
    let len = f.pixels.len();
    let mut out = vec![0.0_f64; PHASH_GRID * PHASH_GRID];
    for ty in 0..PHASH_GRID {
        let y0 = ry + ty * rh / PHASH_GRID;
        let y1 = ((ry + (ty + 1) * rh / PHASH_GRID).max(y0 + 1)).min(ry + rh);
        for tx in 0..PHASH_GRID {
            let x0 = rx + tx * rw / PHASH_GRID;
            let x1 = ((rx + (tx + 1) * rw / PHASH_GRID).max(x0 + 1)).min(rx + rw);
            let mut sum = 0u32;
            for sy in y0..y1 {
                let lo = sy * w + x0;
                let hi = sy * w + x1;
                if hi <= len {
                    for &p in &f.pixels[lo..hi] {
                        sum += u32::from(p);
                    }
                } else {
                    for px in lo..hi {
                        sum += u32::from(f.pixels.get(px).copied().unwrap_or(0));
                    }
                }
            }
            let cnt = u32::try_from((y1 - y0) * (x1 - x0)).unwrap_or(u32::MAX);
            out[ty * PHASH_GRID + tx] = if cnt > 0 {
                f64::from(sum) / f64::from(cnt)
            } else {
                0.0
            };
        }
    }
    out
}

#[allow(clippy::cast_precision_loss)]
fn dct_basis() -> &'static [f64; PHASH_GRID * PHASH_GRID] {
    const N: usize = PHASH_GRID;
    static BASIS: OnceLock<[f64; N * N]> = OnceLock::new();

    BASIS.get_or_init(|| DCT_BASIS_BITS.map(f64::from_bits))
}

fn phash_from_grid(grid: &[f64]) -> u64 {
    const N: usize = PHASH_GRID;
    const LOW: usize = PHASH_LOWFREQ;

    let basis = dct_basis();
    let mut tmp = [0.0_f64; N * LOW];
    let mut low = [0.0_f64; LOW * LOW];
    simd::dct2d_lowblock(grid, N, basis, LOW, &mut tmp, &mut low);

    phash_from_low_coefficients(&low)
}

fn edge_hash_from_grid(grid: &[f64]) -> u64 {
    let mut hash = 0u64;
    for y in 0..8 {
        let source_y = y * (PHASH_GRID - 1) / 7;
        for x in 0..8 {
            let left_x = x * (PHASH_GRID - 1) / 8;
            let right_x = (x + 1) * (PHASH_GRID - 1) / 8;
            if grid[source_y * PHASH_GRID + left_x] > grid[source_y * PHASH_GRID + right_x] {
                hash |= 1 << (63 - (y * 8 + x));
            }
        }
    }
    hash
}

fn center_crop_grid(grid: &[f64]) -> [f64; PHASH_GRID * PHASH_GRID] {
    const CROP_START: usize = PHASH_GRID / 8;
    const CROP_SIZE: usize = PHASH_GRID * 3 / 4;
    let mut cropped = [0.0; PHASH_GRID * PHASH_GRID];
    for y in 0..PHASH_GRID {
        let source_y = CROP_START + y * CROP_SIZE / PHASH_GRID;
        for x in 0..PHASH_GRID {
            let source_x = CROP_START + x * CROP_SIZE / PHASH_GRID;
            cropped[y * PHASH_GRID + x] = grid[source_y * PHASH_GRID + source_x];
        }
    }
    cropped
}

/// Minimum sum-of-squares of the 63 low-frequency AC coefficients required for an informative pHash.
/// Frames below this threshold (flat frames, black fillers, extreme brightness reductions with DCT/quantization noise)
/// produce unstable or structured artifact hashes and are assigned sentinel pHash 0.
pub const LOW_INFORMATION_AC_ENERGY_THRESHOLD: f64 = 30_000.0;

fn phash_from_low_coefficients(low: &[f64; PHASH_LOWFREQ * PHASH_LOWFREQ]) -> u64 {
    const LOW: usize = PHASH_LOWFREQ;

    let ac_energy: f64 = low[1..].iter().map(|&c| c * c).sum();
    if ac_energy < LOW_INFORMATION_AC_ENERGY_THRESHOLD {
        return 0;
    }

    let mut sorted = *low;
    sorted.sort_unstable_by(f64::total_cmp);
    let median = f64::midpoint(sorted[LOW * LOW / 2 - 1], sorted[LOW * LOW / 2]);

    let mut hash = 0u64;
    for (i, &c) in low.iter().enumerate() {
        if c > median {
            hash |= 1 << (63 - i);
        }
    }
    hash
}

fn phash_from_full_dct(full: &[f64; PHASH_GRID * PHASH_GRID]) -> u64 {
    const N: usize = PHASH_GRID;
    const LOW: usize = PHASH_LOWFREQ;
    let mut low = [0.0_f64; LOW * LOW];
    for u in 0..LOW {
        low[u * LOW..(u + 1) * LOW].copy_from_slice(&full[u * N..u * N + LOW]);
    }
    phash_from_low_coefficients(&low)
}

fn dct_energy_from_full(full: &[f64; PHASH_GRID * PHASH_GRID]) -> f64 {
    const N: usize = PHASH_GRID;
    let mut energy = 0.0_f64;
    for u in 0..N {
        for v in 0..N {
            if u >= 8 || v >= 8 {
                energy += full[u * N + v].powi(2);
            }
        }
    }
    energy
}

#[must_use]
pub fn laplacian_variance(f: &GrayFrame<'_>) -> f64 {
    let w = f.width as usize;
    let h = f.height as usize;
    if w < 3 || h < 3 {
        return 0.0;
    }
    if w.checked_mul(h)
        .is_some_and(|required| f.pixels.len() >= required)
    {
        return laplacian_variance_complete(f.pixels, w, h);
    }

    let mut sum = 0_i64;
    let mut squares = 0_i64;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let pixel =
                |y: usize, x: usize| i64::from(f.pixels.get(y * w + x).copied().unwrap_or(0));
            let v = pixel(y, x - 1) + pixel(y, x + 1) + pixel(y - 1, x) + pixel(y + 1, x)
                - 4 * pixel(y, x);
            sum += v;
            squares += v * v;
        }
    }
    laplacian_variance_from_sums(sum, squares, (w - 2) * (h - 2))
}

#[inline]
fn load_u8x8_to_i16x8(slice: &[u8]) -> wide::i16x8 {
    wide::i16x8::new([
        i16::from(slice[0]),
        i16::from(slice[1]),
        i16::from(slice[2]),
        i16::from(slice[3]),
        i16::from(slice[4]),
        i16::from(slice[5]),
        i16::from(slice[6]),
        i16::from(slice[7]),
    ])
}

fn laplacian_variance_sums(pixels: &[u8], w: usize, h: usize) -> (i64, i64) {
    use wide::i32x8;

    let mut sum = 0_i64;
    let mut squares = 0_i64;
    let n = w - 2;
    let simd_chunks = n / 8;
    let simd_len = simd_chunks * 8;

    for y in 1..h - 1 {
        let prev = &pixels[(y - 1) * w + 1..y * w - 1];
        let curr = &pixels[y * w..(y + 1) * w];
        let next = &pixels[(y + 1) * w + 1..(y + 2) * w - 1];

        let curr_left = &curr[..w - 2];
        let curr_center = &curr[1..w - 1];
        let curr_right = &curr[2..];

        // 누적 폭 및 오버플로 방지 근거:
        // 1. 화소 p in [0, 255]이므로 3x3 4방향 라플라시안 v = L + R + U + D - 4C의 범위는 [-1020, 1020].
        //    이는 i16 ([-32768, 32767])에 안전하게 들어가므로 i16x8로 오버플로 없이 연산된다.
        // 2. v^2은 최대 1020^2 = 1,040,400이며 mul_widen으로 i32x8에 누적된다.
        // 3. i32::MAX (2,147,483,647) / 1,040,400 = 2064.09회이므로, 512청크(4,096화소)마다
        //    i64로 플러시하면 최대 레인 누적이 512 * 1,040,400 = 532,684,800 (< 0.25 * i32::MAX)이 되어
        //    i32 오버플로가 일어날 수 없다.
        let mut chunk_count = 0usize;
        let mut row_sum_vec = i32x8::new([0; 8]);
        let mut row_sq_vec = i32x8::new([0; 8]);

        for c in 0..simd_chunks {
            let offset = c * 8;
            let up = load_u8x8_to_i16x8(&prev[offset..]);
            let down = load_u8x8_to_i16x8(&next[offset..]);
            let left = load_u8x8_to_i16x8(&curr_left[offset..]);
            let right = load_u8x8_to_i16x8(&curr_right[offset..]);
            let center = load_u8x8_to_i16x8(&curr_center[offset..]);

            let v = (up + down + left + right) - center * 4_i16;
            row_sum_vec += i32x8::from_i16x8(v);
            row_sq_vec += v.mul_widen(v);

            chunk_count += 1;
            if chunk_count == 512 {
                for (&s, &sq) in row_sum_vec.to_array().iter().zip(&row_sq_vec.to_array()) {
                    sum += i64::from(s);
                    squares += i64::from(sq);
                }
                row_sum_vec = i32x8::new([0; 8]);
                row_sq_vec = i32x8::new([0; 8]);
                chunk_count = 0;
            }
        }

        if chunk_count > 0 {
            for (&s, &sq) in row_sum_vec.to_array().iter().zip(&row_sq_vec.to_array()) {
                sum += i64::from(s);
                squares += i64::from(sq);
            }
        }

        // 8개 미만으로 남은 자투리 화소는 기존 스칼라 연산으로 정확히 누적한다.
        for i in simd_len..n {
            let v = i64::from(curr_left[i])
                + i64::from(curr_right[i])
                + i64::from(prev[i])
                + i64::from(next[i])
                - 4 * i64::from(curr_center[i]);
            sum += v;
            squares += v * v;
        }
    }

    (sum, squares)
}

fn laplacian_variance_complete(pixels: &[u8], w: usize, h: usize) -> f64 {
    let (sum, squares) = laplacian_variance_sums(pixels, w, h);
    laplacian_variance_from_sums(sum, squares, (w - 2) * (h - 2))
}

#[allow(clippy::cast_precision_loss)]
fn laplacian_variance_from_sums(sum: i64, squares: i64, count: usize) -> f64 {
    // |v| <= 1020. 4K 내부 화소 8,282,404개에서도 합은 8,448,052,080,
    // 제곱합은 8,617,013,121,600 이하여서 i64에 들어간다.
    // 큰 항의 상쇄는 i128에서 정확히 처리한 뒤 마지막에만 f64로 바꾼다.
    let n = count as i128;
    let numerator = n * i128::from(squares) - i128::from(sum) * i128::from(sum);
    // 분자는 모든 표본 쌍의 차이 제곱합과 같으므로 정확한 정수 연산에서 음수가 아니다.
    debug_assert!(n > 0);
    debug_assert!(numerator >= 0);
    let denominator = n * n;
    // 큰 분자를 먼저 f64로 바꾸면 정확한 정수 분산도 경계 아래로 반올림될 수 있다.
    // 정수 몫과 나머지를 나눠 변환해 ranking의 정수화 경계를 보존한다.
    (numerator / denominator) as f64 + (numerator % denominator) as f64 / denominator as f64
}

#[must_use]
pub fn dct_energy(f: &GrayFrame<'_>) -> f64 {
    const N: usize = PHASH_GRID;
    if f.width == 0 || f.height == 0 {
        return 0.0;
    }
    let grid = downscale(f);

    let basis = dct_basis();
    let mut tmp = [0.0_f64; N * N];
    let mut full = [0.0_f64; N * N];
    simd::dct2d_lowblock(&grid, N, basis, N, &mut tmp, &mut full);

    dct_energy_from_full(&full)
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::cast_possible_truncation)]
    fn true_mirrors_match_reflected_pixels_including_odd_crop_boundaries() {
        for (width, height) in [(80, 60), (83, 61), (640, 360)] {
            let mut state = 42;
            let pixels: Vec<_> = (0..width * height)
                .map(|_| (splitmix64(&mut state) & 255) as u8)
                .collect();
            let flipped: Vec<_> = pixels
                .chunks_exact(width)
                .flat_map(|row| row.iter().rev().copied())
                .collect();
            let frame = GrayFrame {
                width: width as u32,
                height: height as u32,
                pixels: &pixels,
            };
            let reverse = GrayFrame {
                pixels: &flipped,
                ..frame
            };
            let crops = crop_phashes(&reverse).unwrap();
            let expected = [phash_frames(&[reverse]), crops[0], crops[1]];
            assert_eq!(mirror_phashes(&frame), Some(expected));
            let mut builder = Tier1Builder::new();
            let original = builder.push_and_analyze(&frame).unwrap().0;
            builder.push_crops(&frame);
            assert_eq!(builder.push_mirrors(&frame), Some(expected));
            assert_eq!(builder.mirror_phashes(), Some(expected));
            assert_eq!(builder.finish(), original);
        }
        let pixels = [17; 83 * 61];
        assert_eq!(
            mirror_phashes(&GrayFrame {
                width: 83,
                height: 61,
                pixels: &pixels
            }),
            Some([0; 3])
        );
    }

    fn splitmix64(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[allow(clippy::needless_range_loop, clippy::cast_precision_loss)]
    fn dct_lowblock_scalar(grid: &[f64], out_dim: usize) -> Vec<f64> {
        const N: usize = PHASH_GRID;
        let basis = dct_basis();

        let mut tmp = vec![0.0_f64; N * out_dim];
        for x in 0..N {
            let base = x * N;
            for v in 0..out_dim {
                let mut acc = 0.0_f64;
                for y in 0..N {
                    acc += grid[base + y] * basis[y * N + v];
                }
                tmp[x * out_dim + v] = acc;
            }
        }
        let mut low = vec![0.0_f64; out_dim * out_dim];
        for u in 0..out_dim {
            for v in 0..out_dim {
                let mut acc = 0.0_f64;
                for x in 0..N {
                    acc += tmp[x * out_dim + v] * basis[x * N + u];
                }
                low[u * out_dim + v] = acc;
            }
        }
        low
    }

    #[test]
    fn simd_dct_is_bit_identical_to_scalar_reference() {
        const N: usize = PHASH_GRID;
        let basis = dct_basis();
        let mut state = 0x00C0_FFEE_1234_5678;
        for _ in 0..200 {
            let grid: Vec<f64> = (0..N * N)
                .map(|_| f64::from((splitmix64(&mut state) & 0xFF) as u8))
                .collect();
            for out_dim in [PHASH_LOWFREQ, N] {
                let mut tmp = vec![0.0_f64; N * out_dim];
                let mut got = vec![0.0_f64; out_dim * out_dim];
                simd::dct2d_lowblock(&grid, N, basis, out_dim, &mut tmp, &mut got);
                let want = dct_lowblock_scalar(&grid, out_dim);
                for (g, w) in got.iter().zip(&want) {
                    assert_eq!(g.to_bits(), w.to_bits(), "out_dim={out_dim}");
                }
            }
        }
    }

    #[test]
    fn downscale_integer_matches_f64_accumulation() {
        fn downscale_f64(f: &GrayFrame<'_>) -> Vec<f64> {
            let w = f.width as usize;
            let h = f.height as usize;
            let mut out = vec![0.0_f64; PHASH_GRID * PHASH_GRID];
            for ty in 0..PHASH_GRID {
                let y0 = ty * h / PHASH_GRID;
                let y1 = (((ty + 1) * h / PHASH_GRID).max(y0 + 1)).min(h);
                for tx in 0..PHASH_GRID {
                    let x0 = tx * w / PHASH_GRID;
                    let x1 = (((tx + 1) * w / PHASH_GRID).max(x0 + 1)).min(w);
                    let mut sum = 0.0_f64;
                    let mut cnt = 0u32;
                    for sy in y0..y1 {
                        let row = sy * w;
                        for sx in x0..x1 {
                            sum += f64::from(f.pixels.get(row + sx).copied().unwrap_or(0));
                            cnt += 1;
                        }
                    }
                    out[ty * PHASH_GRID + tx] = if cnt > 0 { sum / f64::from(cnt) } else { 0.0 };
                }
            }
            out
        }

        let mut state = 0xFACE_0FF1_CE00_0001;
        for &(w, h) in &[(96u32, 72u32), (33, 31), (8, 8), (200, 1)] {
            let px: Vec<u8> = (0..w as usize * h as usize)
                .map(|_| (splitmix64(&mut state) & 0xFF) as u8)
                .collect();
            let f = GrayFrame {
                width: w,
                height: h,
                pixels: &px,
            };
            assert_eq!(downscale(&f), downscale_f64(&f), "{w}x{h}");
        }
        let short = vec![201u8; 500];
        let f = GrayFrame {
            width: 64,
            height: 64,
            pixels: &short,
        };
        assert_eq!(downscale(&f), downscale_f64(&f), "truncated");
    }

    #[test]
    fn hamming_distance_batch_matches_scalar_loop() {
        let mut state = 0x9E37_79B9_0000_0001;
        let query = splitmix64(&mut state);
        let hashes: Vec<u64> = (0..101).map(|_| splitmix64(&mut state)).collect();
        let got = hamming_distance_batch(query, &hashes);
        let want: Vec<u32> = hashes.iter().map(|&h| hamming_distance(query, h)).collect();
        assert_eq!(got, want);
        assert!(hamming_distance_batch(query, &[]).is_empty());
    }

    #[test]
    fn gop_signature_rounds_mean_via_integer_division() {
        let sig = GopSignature::from_durations(&[10, 11]);
        assert_eq!(sig.keyframe_count, 2);
        assert_eq!(sig.mean_gop_ms, 10);
        assert_eq!(sig.max_gop_ms, 11);
    }

    #[test]
    fn gop_signature_saturates_huge_durations() {
        let sig = GopSignature::from_durations(&[u64::MAX]);
        assert_eq!(sig.keyframe_count, 1);
        assert_eq!(sig.mean_gop_ms, u32::MAX);
        assert_eq!(sig.max_gop_ms, u32::MAX);
    }

    #[test]
    fn uniform_frame_hashes_to_zero() {
        let pixels = vec![128u8; 64 * 64];
        let f = GrayFrame {
            width: 64,
            height: 64,
            pixels: &pixels,
        };
        assert_eq!(phash_frames(&[f]), 0);
    }

    #[test]
    fn center_crop_hash_matches_hash_of_the_cropped_frame() {
        let mut state = 0x0C40_9000_0000_0001;
        let (w, h) = (200usize, 100usize);
        let px: Vec<u8> = (0..w * h)
            .map(|_| (splitmix64(&mut state) & 0xFF) as u8)
            .collect();
        let full = GrayFrame {
            width: 200,
            height: 100,
            pixels: &px,
        };
        // 85%: 170x85, 시작 (15, 7)
        let cropped: Vec<u8> = (7..92)
            .flat_map(|y| px[y * w + 15..y * w + 185].iter().copied())
            .collect();
        let crop_frame = GrayFrame {
            width: 170,
            height: 85,
            pixels: &cropped,
        };
        let hashes = crop_phashes(&full).unwrap();
        assert_eq!(hashes[0], phash_frames(&[crop_frame]));

        let mut builder = Tier1Builder::new();
        assert_eq!(builder.crop_phashes(), None);
        assert_eq!(builder.push_crops(&full), Some(hashes));
        builder.push(&full);
        assert_eq!(builder.crop_phashes(), Some(hashes));
        assert_eq!(
            builder.finish(),
            phash_frames(&[full]),
            "crops leave the global hash alone"
        );
    }

    #[test]
    fn secondary_hashes_are_deterministic_and_do_not_change_global_phash() {
        let pixels: Vec<u8> = (0u8..=250).cycle().take(64 * 64).collect();
        let frame = GrayFrame {
            width: 64,
            height: 64,
            pixels: &pixels,
        };
        let mut builder = Tier1Builder::new();
        builder.push(&frame);
        let expected = phash_frames(&[frame]);
        let first = builder.finish_with_secondary();
        let mut builder = Tier1Builder::new();
        builder.push(&frame);
        let second = builder.finish_with_secondary();
        assert_eq!(first, second);
        assert_eq!(first.0, expected);
    }

    #[test]
    fn downscale_handles_dimensions_below_grid() {
        let pixels: Vec<u8> = (0u8..64).collect();
        let f = GrayFrame {
            width: 8,
            height: 8,
            pixels: &pixels,
        };
        let grid = downscale(&f);
        assert_eq!(grid.len(), PHASH_GRID * PHASH_GRID);
    }

    #[test]
    fn downscale_tolerates_short_pixel_buffer() {
        let pixels = vec![200u8; 100];
        let f = GrayFrame {
            width: 32,
            height: 32,
            pixels: &pixels,
        };
        let grid = downscale(&f);
        assert_eq!(grid.len(), PHASH_GRID * PHASH_GRID);
    }

    #[test]
    fn phash_is_deterministic() {
        let pixels: Vec<u8> = (0..(48u32 * 48)).map(|i| (i % 251) as u8).collect();
        let f = GrayFrame {
            width: 48,
            height: 48,
            pixels: &pixels,
        };
        assert_eq!(phash_frames(&[f]), phash_frames(&[f]));
    }

    #[test]
    fn uniform_brightness_shift_leaves_hash_unchanged() {
        let base: Vec<u8> = (0..(64u32 * 64)).map(|i| (i % 120) as u8).collect();
        let brighter: Vec<u8> = base.iter().map(|&p| p + 40).collect();
        let fb = GrayFrame {
            width: 64,
            height: 64,
            pixels: &base,
        };
        let fs = GrayFrame {
            width: 64,
            height: 64,
            pixels: &brighter,
        };
        assert_eq!(phash_frames(&[fb]), phash_frames(&[fs]));
    }

    #[test]
    fn tier1_builder_is_byte_identical_to_build_tier1() {
        use crate::format::encode_tier1;
        use dupesift_core::types::{Codec, VideoDuration};

        let mut state = 0xDEAD_BEEF_1234_5678_u64;
        let (width, height) = (64_u32, 64_u32);
        let px_len = (width * height) as usize;
        let random = |state: &mut u64| -> Vec<u8> {
            (0..px_len)
                .map(|_| {
                    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
                    let mut z = *state;
                    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                    ((z ^ (z >> 31)) & 0xFF) as u8
                })
                .collect()
        };
        let pix_a = random(&mut state);
        let pix_b = random(&mut state);
        let pix_c = random(&mut state);

        let empty: Vec<u8> = Vec::new();

        let frames = [
            GrayFrame {
                width,
                height,
                pixels: &pix_a,
            },
            GrayFrame {
                width,
                height,
                pixels: &pix_a,
            },
            GrayFrame {
                width,
                height,
                pixels: &pix_b,
            },
            GrayFrame {
                width: 0,
                height,
                pixels: &empty,
            },
            GrayFrame {
                width,
                height,
                pixels: &pix_c,
            },
        ];

        let duration = VideoDuration::from_millis(5000);
        let codec = Codec::H264;
        let gop_ms: &[u64] = &[1000, 1200, 800];
        let batch = build_tier1(duration, codec.clone(), gop_ms, &frames);

        let mut builder = Tier1Builder::new();
        for f in &frames {
            builder.push(f);
        }
        let streamed_phash = builder.finish();
        let streamed = crate::tier1::Tier1Fingerprint {
            duration_ms: duration.as_millis(),
            codec,
            gop: GopSignature::from_durations(gop_ms),
            global_phash: streamed_phash,
        };

        let batch_bytes = encode_tier1(&batch).unwrap();
        let streamed_bytes = encode_tier1(&streamed).unwrap();
        assert_eq!(
            batch_bytes, streamed_bytes,
            "Tier1Builder streaming fold must be byte-identical to build_tier1 batch"
        );
    }

    #[test]
    fn combined_tier1_push_reuses_the_byte_identical_frame_phash() {
        let pixels: Vec<u8> = (0..64 * 48)
            .map(|i| u8::try_from((i * 37) % 251).unwrap())
            .collect();
        let frame = GrayFrame {
            width: 64,
            height: 48,
            pixels: &pixels,
        };
        let expected = phash_frames(std::slice::from_ref(&frame));
        let expected_energy = dct_energy(&frame);
        let mut builder = Tier1Builder::new();
        let (reused, reused_energy) = builder
            .push_and_analyze(&frame)
            .expect("non-empty frame must produce analysis values");

        assert_eq!(reused, expected);
        assert_eq!(reused_energy.to_bits(), expected_energy.to_bits());
        assert_eq!(builder.finish(), expected);
    }

    #[test]
    fn laplacian_variance_and_dct_energy_monotonicity_and_edge_cases() {
        let pixels_blur = vec![128u8; 64 * 64];
        let f_blur = GrayFrame {
            width: 64,
            height: 64,
            pixels: &pixels_blur,
        };

        let mut pixels_sharp = vec![0u8; 64 * 64];
        for y in 0..64 {
            for x in 0..64 {
                if ((x / 8) + (y / 8)) % 2 == 0 {
                    pixels_sharp[y * 64 + x] = 255;
                }
            }
        }
        let f_sharp = GrayFrame {
            width: 64,
            height: 64,
            pixels: &pixels_sharp,
        };

        let lv_sharp = laplacian_variance(&f_sharp);
        let lv_blur = laplacian_variance(&f_blur);
        assert!(
            lv_sharp > lv_blur,
            "sharp frame variance ({lv_sharp}) must be greater than blur ({lv_blur})"
        );

        let de_sharp = dct_energy(&f_sharp);
        let de_blur = dct_energy(&f_blur);
        assert!(
            de_sharp > de_blur,
            "high frequency frame energy ({de_sharp}) must be greater than flat ({de_blur})"
        );

        let pixels_small = vec![128u8; 4];
        let f_small_w = GrayFrame {
            width: 2,
            height: 2,
            pixels: &pixels_small,
        };
        assert_eq!(laplacian_variance(&f_small_w), 0.0);

        let f_zero = GrayFrame {
            width: 0,
            height: 64,
            pixels: &pixels_blur,
        };
        assert_eq!(laplacian_variance(&f_zero), 0.0);
        assert_eq!(dct_energy(&f_zero), 0.0);

        let lv1 = laplacian_variance(&f_sharp);
        let lv2 = laplacian_variance(&f_sharp);
        assert_eq!(lv1.to_bits(), lv2.to_bits());

        let de1 = dct_energy(&f_sharp);
        let de2 = dct_energy(&f_sharp);
        assert_eq!(de1.to_bits(), de2.to_bits());
    }

    // 이전 두 순회 f64 구현을 독립적인 회귀 비교 기준으로 보존한다.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    fn laplacian_variance_reference(f: &GrayFrame<'_>) -> f64 {
        let w = f.width as usize;
        let h = f.height as usize;
        if w < 3 || h < 3 {
            return 0.0;
        }
        if w.checked_mul(h)
            .is_some_and(|required| f.pixels.len() >= required)
        {
            return laplacian_variance_complete_reference(f.pixels, w, h);
        }

        let count = ((w - 2) * (h - 2)) as f64;

        let mut sum = 0.0_f64;
        for y in 1..(h - 1) {
            let prev_row = (y - 1) * w;
            let curr_row = y * w;
            let next_row = (y + 1) * w;
            for x in 1..(w - 1) {
                let center = f64::from(f.pixels.get(curr_row + x).copied().unwrap_or(0));
                let left = f64::from(f.pixels.get(curr_row + x - 1).copied().unwrap_or(0));
                let right = f64::from(f.pixels.get(curr_row + x + 1).copied().unwrap_or(0));
                let up = f64::from(f.pixels.get(prev_row + x).copied().unwrap_or(0));
                let down = f64::from(f.pixels.get(next_row + x).copied().unwrap_or(0));
                sum += left + right + up + down - 4.0 * center;
            }
        }
        let mean = sum / count;

        let mut variance_sum = 0.0_f64;
        for y in 1..(h - 1) {
            let prev_row = (y - 1) * w;
            let curr_row = y * w;
            let next_row = (y + 1) * w;
            for x in 1..(w - 1) {
                let center = f64::from(f.pixels.get(curr_row + x).copied().unwrap_or(0));
                let left = f64::from(f.pixels.get(curr_row + x - 1).copied().unwrap_or(0));
                let right = f64::from(f.pixels.get(curr_row + x + 1).copied().unwrap_or(0));
                let up = f64::from(f.pixels.get(prev_row + x).copied().unwrap_or(0));
                let down = f64::from(f.pixels.get(next_row + x).copied().unwrap_or(0));
                let val = left + right + up + down - 4.0 * center;
                variance_sum += (val - mean).powi(2);
            }
        }
        variance_sum / count
    }

    #[allow(clippy::cast_precision_loss)]
    fn laplacian_variance_complete_reference(pixels: &[u8], w: usize, h: usize) -> f64 {
        let count = ((w - 2) * (h - 2)) as f64;
        let mut sum = 0.0_f64;
        for y in 1..(h - 1) {
            let prev = &pixels[(y - 1) * w..y * w];
            let curr = &pixels[y * w..(y + 1) * w];
            let next = &pixels[(y + 1) * w..(y + 2) * w];
            for x in 1..(w - 1) {
                let center = f64::from(curr[x]);
                let left = f64::from(curr[x - 1]);
                let right = f64::from(curr[x + 1]);
                let up = f64::from(prev[x]);
                let down = f64::from(next[x]);
                sum += left + right + up + down - 4.0 * center;
            }
        }
        let mean = sum / count;

        let mut variance_sum = 0.0_f64;
        for y in 1..(h - 1) {
            let prev = &pixels[(y - 1) * w..y * w];
            let curr = &pixels[y * w..(y + 1) * w];
            let next = &pixels[(y + 1) * w..(y + 2) * w];
            for x in 1..(w - 1) {
                let center = f64::from(curr[x]);
                let left = f64::from(curr[x - 1]);
                let right = f64::from(curr[x + 1]);
                let up = f64::from(prev[x]);
                let down = f64::from(next[x]);
                let val = left + right + up + down - 4.0 * center;
                variance_sum += (val - mean).powi(2);
            }
        }
        variance_sum / count
    }

    #[test]
    fn laplacian_variance_avoids_float_accumulation_drift() {
        let pixels = golden_frame_pixels();
        let f = GrayFrame {
            width: 80,
            height: 60,
            pixels: &pixels,
        };
        let expected = f64::from_bits(0x40fa_d9bb_ee2e_ee2c);
        assert!((laplacian_variance(&f) - expected).abs() / expected <= 1e-16);
    }

    #[test]
    fn laplacian_variance_handles_zero_count_and_single_sample() {
        for width in 0..=3 {
            for height in 0..=3 {
                // 내부 표본이 없거나 하나뿐이면 분산은 0이다. 짧은 버퍼도 포함한다.
                let frame = GrayFrame {
                    width,
                    height,
                    pixels: &[255, 0, 127],
                };
                assert_eq!(laplacian_variance(&frame), 0.0);
            }
        }
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn laplacian_variance_preserves_seeded_noise_gradient_ranking() {
        let mut state = 0x08ab_7631_d9f4_2c50;
        let mut maximum_error = 0.0_f64;
        for case in 0..1000 {
            let width = 64 + case % 13;
            let height = 48 + case % 7;
            let pixels: Vec<u8> = (0..width * height)
                .map(|i| {
                    let noise = (splitmix64(&mut state) & 255) as u8;
                    if case % 2 == 0 {
                        noise
                    } else {
                        (32 + (i % width + i / width) % 128 + usize::from(noise % 32)) as u8
                    }
                })
                .collect();
            let frame = GrayFrame {
                width: width as u32,
                height: height as u32,
                pixels: &pixels,
            };
            let old = laplacian_variance_reference(&frame);
            let new = laplacian_variance(&frame);
            let error = (new - old).abs() / old;
            maximum_error = maximum_error.max(error);
            assert!(new >= 0.0 && error <= 1e-9, "case={case}: {old} -> {new}");
            assert_eq!((old * 1000.0) as u64, (new * 1000.0) as u64, "case={case}");
        }
        println!(
            "laplacian seeded_cases=1000 max_relative_error={maximum_error:e} ranking_mismatches=0"
        );
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn laplacian_variance_preserves_reference_and_ranking() {
        let mut maximum_error = 0.0_f64;
        let mut mismatches = 0;
        let mut cases = 0;
        for (w, h) in [(0, 0), (2, 2), (3, 3), (17, 13), (1920, 1080), (3840, 2160)] {
            for pattern in 0..5 {
                let mut state = 0x1357_9bdf_2468_ace0;
                let pixels: Vec<u8> = (0..w * h)
                    .map(|i| match pattern {
                        0 => splitmix64(&mut state) as u8,
                        1 => ((i % w + i / w) % 256) as u8,
                        2 => {
                            if (i % w + i / w) % 2 == 0 {
                                0
                            } else {
                                255
                            }
                        }
                        3 => 128,
                        _ => 0,
                    })
                    .collect();
                for len in [
                    pixels.len(),
                    pixels.len() / 2,
                    pixels.len().saturating_sub(1),
                ] {
                    let f = GrayFrame {
                        width: w as u32,
                        height: h as u32,
                        pixels: &pixels[..len],
                    };
                    let old = laplacian_variance_reference(&f);
                    let new = laplacian_variance(&f);
                    assert!(new >= 0.0);
                    let error = if old == 0.0 {
                        new.abs()
                    } else {
                        (new - old).abs() / old.abs()
                    };
                    maximum_error = maximum_error.max(error);
                    assert!(
                        error <= 1e-9,
                        "{w}x{h} pattern={pattern} len={len}: {old} -> {new}, error={error}"
                    );
                    if (old * 1000.0) as u64 != (new * 1000.0) as u64 {
                        println!(
                            "ranking mismatch: {w}x{h} pattern={pattern} len={len}: {old:.17} -> {new:.17}; {} -> {}",
                            (old * 1000.0) as u64,
                            (new * 1000.0) as u64
                        );
                        mismatches += 1;
                    }
                    cases += 1;
                }
            }
        }
        println!(
            "laplacian cases={cases} max_relative_error={maximum_error:e} ranking_mismatches={mismatches}"
        );
        assert_eq!(mismatches, 0);
    }

    #[test]
    fn laplacian_variance_4k_accumulators_fit() {
        let n = 3838_i128 * 2158;
        assert!(n * 1020 <= i128::from(i64::MAX));
        assert!(n * 1020 * 1020 <= i128::from(i64::MAX));
        assert!(n.checked_mul(n).unwrap().checked_mul(1020 * 1020).is_some());
    }

    fn laplacian_variance_complete_scalar(pixels: &[u8], w: usize, h: usize) -> (i64, i64, f64) {
        let mut sum = 0_i64;
        let mut squares = 0_i64;
        for y in 1..h - 1 {
            let prev = &pixels[(y - 1) * w + 1..y * w - 1];
            let curr = &pixels[y * w..(y + 1) * w];
            let next = &pixels[(y + 1) * w + 1..(y + 2) * w - 1];
            for ((((&left, &center), &right), &up), &down) in curr[..w - 2]
                .iter()
                .zip(&curr[1..w - 1])
                .zip(&curr[2..])
                .zip(prev)
                .zip(next)
            {
                let v = i64::from(left) + i64::from(right) + i64::from(up) + i64::from(down)
                    - 4 * i64::from(center);
                sum += v;
                squares += v * v;
            }
        }
        let var = laplacian_variance_from_sums(sum, squares, (w - 2) * (h - 2));
        (sum, squares, var)
    }

    #[test]
    #[allow(clippy::cast_possible_truncation)]
    fn laplacian_variance_simd_matches_scalar_bit_identical() {
        // 요구 크기: 3, 4, 17, 33, 홀수 폭, 1920x1080 일부 포함
        let test_sizes = [
            (3, 3),
            (3, 7),
            (4, 4),
            (4, 10),
            (7, 5),
            (9, 7),
            (17, 13),
            (17, 17),
            (33, 19),
            (33, 33),
            (65, 41),
            (101, 53),
            (1920, 10),
            (1920, 1080),
        ];

        for (w, h) in test_sizes {
            let total = w * h;
            for pattern in 0..6 {
                let mut state =
                    0x9e37_79b9_7f4a_7c15u64.wrapping_mul((w * 1000 + h + pattern) as u64);
                let pixels: Vec<u8> = (0..total)
                    .map(|i| match pattern {
                        0 => (splitmix64(&mut state) & 0xFF) as u8,
                        1 => {
                            if i % 2 == 0 {
                                0
                            } else {
                                255
                            }
                        }
                        2 => {
                            if (i % w + i / w) % 2 == 0 {
                                255
                            } else {
                                0
                            }
                        }
                        3 => 0,
                        4 => 255,
                        _ => (i % 256) as u8,
                    })
                    .collect();

                let (scalar_sum, scalar_squares, scalar_var) =
                    laplacian_variance_complete_scalar(&pixels, w, h);
                let (simd_sum, simd_squares) = laplacian_variance_sums(&pixels, w, h);
                let simd_var = laplacian_variance_complete(&pixels, w, h);

                assert_eq!(
                    simd_sum, scalar_sum,
                    "sum mismatch for {w}x{h} pattern {pattern}"
                );
                assert_eq!(
                    simd_squares, scalar_squares,
                    "squares mismatch for {w}x{h} pattern {pattern}"
                );
                assert_eq!(
                    simd_var.to_bits(),
                    scalar_var.to_bits(),
                    "variance bit mismatch for {w}x{h} pattern {pattern}: simd={simd_var} scalar={scalar_var}"
                );

                let frame = GrayFrame {
                    width: w as u32,
                    height: h as u32,
                    pixels: &pixels,
                };
                let frame_var = laplacian_variance(&frame);
                assert_eq!(
                    frame_var.to_bits(),
                    scalar_var.to_bits(),
                    "frame variance bit mismatch for {w}x{h} pattern {pattern}"
                );
            }
        }
    }

    #[test]
    #[ignore = "release 프레임당 시간 비교용 수동 측정"]
    #[allow(clippy::cast_possible_truncation)]
    fn laplacian_variance_release_timing() {
        use std::{hint::black_box, time::Instant};
        for (width, height) in [(1920, 1080), (3840, 2160)] {
            let mut state = 0x1357_9bdf_2468_ace0;
            let pixels: Vec<u8> = (0..width * height)
                .map(|_| splitmix64(&mut state) as u8)
                .collect();
            let f = GrayFrame {
                width,
                height,
                pixels: &pixels,
            };
            for (name, compute) in [
                (
                    "before",
                    laplacian_variance_reference as fn(&GrayFrame<'_>) -> f64,
                ),
                ("after", laplacian_variance),
            ] {
                black_box(compute(black_box(&f)));
                let start = Instant::now();
                for _ in 0..30 {
                    black_box(compute(black_box(&f)));
                }
                println!(
                    "{width}x{height} {name} ms_per_frame={:.6}",
                    start.elapsed().as_secs_f64() * 1000.0 / 30.0
                );
            }
        }
    }

    fn fnv1a_bits(values: &[f64]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for &v in values {
            h ^= v.to_bits();
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    fn golden_frame_pixels() -> Vec<u8> {
        let mut state = 0x1357_9BDF_2468_ACE0u64;
        (0..80usize * 60)
            .map(|_| (splitmix64(&mut state) & 0xFF) as u8)
            .collect()
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn golden_downscale_to_bits() {
        let px = golden_frame_pixels();
        let f = GrayFrame {
            width: 80,
            height: 60,
            pixels: &px,
        };
        let bits = fnv1a_bits(&downscale(&f));
        assert_eq!(
            bits, 0x4bcd_ff19_5f9c_b093,
            "downscale golden drifted; actual = 0x{bits:016x}"
        );
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn golden_dct2d_lowblock_to_bits() {
        const N: usize = PHASH_GRID;
        let basis = dct_basis();
        let mut state = 0x0F1E_2D3C_4B5A_6978u64;
        let grid: Vec<f64> = (0..N * N)
            .map(|_| f64::from((splitmix64(&mut state) & 0xFF) as u8))
            .collect();
        let mut tmp = vec![0.0_f64; N * N];
        let mut full = vec![0.0_f64; N * N];
        simd::dct2d_lowblock(&grid, N, basis, N, &mut tmp, &mut full);
        let bits = fnv1a_bits(&full);
        assert_eq!(
            bits, 0x2fd1_6c89_18bc_2c26,
            "dct2d_lowblock golden drifted; actual = 0x{bits:016x}"
        );
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn golden_laplacian_variance_to_bits() {
        let px = golden_frame_pixels();
        let f = GrayFrame {
            width: 80,
            height: 60,
            pixels: &px,
        };
        let actual = laplacian_variance(&f);
        let expected = f64::from_bits(0x40fa_d9bb_ee2e_ee28);
        // 품질 통계는 지문 바이트가 아니다. 정확한 정수 합은 기존 f64 누적보다
        // 참값에 가까우며 이 프레임에서 4 ULP 차이가 나므로 수치와 ranking을 검증한다.
        assert!((actual - expected).abs() / expected <= 1e-12);
        assert_eq!((actual * 1000.0) as u64, (expected * 1000.0) as u64);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn golden_dct_energy_to_bits() {
        let px = golden_frame_pixels();
        let f = GrayFrame {
            width: 80,
            height: 60,
            pixels: &px,
        };
        let bits = dct_energy(&f).to_bits();
        assert_eq!(
            bits, 0x41b4_038d_bddf_800f,
            "dct_energy golden drifted; actual = 0x{bits:016x}"
        );
    }

    #[test]
    fn low_information_frame_between_10k_and_30k_is_zero() {
        let mut state = 0xdead_beef_cafe_babe_u64;
        let pixels: Vec<u8> = (0..64 * 64)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                let delta = i32::try_from((state >> 33) % 3).unwrap() - 1;
                u8::try_from(10 + delta * 2).unwrap()
            })
            .collect();
        let frame = GrayFrame {
            width: 64,
            height: 64,
            pixels: &pixels,
        };
        let low = dct_lowblock_scalar(&downscale(&frame), PHASH_LOWFREQ);
        let energy: f64 = low[1..].iter().map(|c| c * c).sum();
        assert!((10_000.0..30_000.0).contains(&energy), "AC energy {energy}");
        assert_eq!(Tier1Builder::new().push_and_phash(&frame), Some(0));
    }

    #[test]
    fn low_information_dark_flat_noise_produces_zero_while_textured_matches() {
        let w = 64;
        let h = 64;

        // 1. One-level noise stays below 30k in every view; the separate 10k-30k test covers the new band.
        let mut state = 0xdead_beef_cafe_babe_u64;
        let mut noisy_pixels = vec![10u8; w * h];
        for p in &mut noisy_pixels {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let delta = i32::try_from((state >> 33) % 3).unwrap() - 1; // -1, 0, +1
            *p = u8::try_from(10 + delta).unwrap();
        }
        let noisy_frame = GrayFrame {
            width: u32::try_from(w).unwrap(),
            height: u32::try_from(h).unwrap(),
            pixels: &noisy_pixels,
        };
        let mut builder = Tier1Builder::new();
        let (phash, _) = builder.push_and_analyze(&noisy_frame).unwrap();
        let crops = builder.push_crops(&noisy_frame).unwrap();
        let mirrors = builder.push_mirrors(&noisy_frame).unwrap();
        assert_eq!(phash, 0, "dark flat frame below 30k must have phash 0");
        assert_eq!(crops, [0; 2], "crops of dark flat frame must be 0");
        assert_eq!(mirrors, [0; 3], "mirrors of dark flat frame must be 0");

        // 2. Dark-but-textured frame (faint diagonal/stripe pattern, values 8 to 12)
        let mut tex_pixels = vec![10u8; w * h];
        for y in 0..h {
            for x in 0..w {
                let pattern = if (x / 8 + y / 8) % 2 == 0 { 2 } else { -2 };
                tex_pixels[y * w + x] = u8::try_from(10 + pattern).unwrap();
            }
        }
        let tex_frame = GrayFrame {
            width: u32::try_from(w).unwrap(),
            height: u32::try_from(h).unwrap(),
            pixels: &tex_pixels,
        };
        let mut tex_builder = Tier1Builder::new();
        let (tex_hash, _) = tex_builder.push_and_analyze(&tex_frame).unwrap();
        assert_ne!(
            tex_hash, 0,
            "dark-but-textured frame must produce non-zero phash"
        );

        // 3. Darkened copy of textured frame (values 6 to 10, pattern shifted by -2)
        let mut dark_tex_pixels = vec![8u8; w * h];
        for y in 0..h {
            for x in 0..w {
                let pattern = if (x / 8 + y / 8) % 2 == 0 { 2 } else { -2 };
                dark_tex_pixels[y * w + x] = u8::try_from(8 + pattern).unwrap();
            }
        }
        let dark_tex_frame = GrayFrame {
            width: u32::try_from(w).unwrap(),
            height: u32::try_from(h).unwrap(),
            pixels: &dark_tex_pixels,
        };
        let mut dark_tex_builder = Tier1Builder::new();
        let (dark_hash, _) = dark_tex_builder.push_and_analyze(&dark_tex_frame).unwrap();
        assert_ne!(dark_hash, 0);
        let hd = hamming_distance(tex_hash, dark_hash);
        assert!(
            hd <= 4,
            "darkened copy of textured frame must match its original within scene match threshold (got hd={hd})"
        );
    }
    /// The one-pass grids must equal the separate downscales bit for bit: odd sizes, sizes below the
    /// grid, short pixel buffers, and trimmed regions (whole, inset, one pixel wide).
    #[test]
    #[allow(clippy::cast_possible_truncation)]
    fn one_pass_grids_match_separate_downscales() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % n as u64).unwrap()
        };
        let sizes: [(usize, usize); 8] = [
            (1, 1),
            (3, 2),
            (17, 9),
            (31, 33),
            (32, 32),
            (83, 61),
            (160, 90),
            (257, 143),
        ];
        for &(w, h) in &sizes {
            for short in [0, 1, w + 3] {
                let len = (w * h).saturating_sub(short);
                let pixels: Vec<u8> = (0..len)
                    .map(|_| match next(10) {
                        0 => 0,
                        1 => 255,
                        _ => u8::try_from(next(256)).unwrap(),
                    })
                    .collect();
                let frame = GrayFrame {
                    width: w as u32,
                    height: h as u32,
                    pixels: &pixels,
                };
                let x0 = next(w);
                let y0 = next(h);
                let inset = Region {
                    x: x0,
                    y: y0,
                    width: 1 + next(w - x0),
                    height: 1 + next(h - y0),
                };
                for region in [Region::whole(&frame), inset] {
                    let mut old = Tier1Builder::new();
                    let (phash, energy) = old.push_and_analyze(&frame).unwrap();
                    let crops = old.push_crops(&frame).unwrap();
                    let mirrors = old.push_mirrors(&frame).unwrap();
                    let mut new = Tier1Builder::new();
                    let (hashes, region_phash) = new.push_frame(&frame, Some(region)).unwrap();
                    let ctx = format!("{w}x{h} short {short} {region:?}");
                    assert_eq!(hashes.phash, phash, "{ctx}");
                    assert_eq!(hashes.dct_energy.to_bits(), energy.to_bits(), "{ctx}");
                    assert_eq!(hashes.crops, crops, "{ctx}");
                    assert_eq!(hashes.mirrors, mirrors, "{ctx}");
                    assert_eq!(new.accum, old.accum, "{ctx}");
                    assert_eq!(new.crop_accum, old.crop_accum, "{ctx}");
                    assert_eq!(new.mirror_accum, old.mirror_accum, "{ctx}");

                    let cut: Vec<u8> = (region.y..region.y + region.height)
                        .flat_map(|y| (region.x..region.x + region.width).map(move |x| y * w + x))
                        .map(|i| pixels.get(i).copied().unwrap_or(0))
                        .collect();
                    let cut = GrayFrame {
                        width: region.width as u32,
                        height: region.height as u32,
                        pixels: &cut,
                    };
                    assert_eq!(region_phash, Some(phash_frames(&[cut])), "{ctx}");
                    assert_eq!(
                        region_views(&frame, region),
                        (crop_phashes(&cut).unwrap(), mirror_phashes(&cut).unwrap()),
                        "{ctx}"
                    );
                }
            }
        }
    }
}
