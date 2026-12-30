//! Candidate-only verification by visual self-similarity across synchronized shots.
//! The two streams can occupy different parts of the image. No region index or extra decode.
#![allow(clippy::many_single_char_names)] // Paired sequence and coordinate notation.
use crate::audio::{AudioFingerprint, HOP_SAMPLES, SAMPLE_RATE};
use crate::audio_gate::visit_local_hits;
use crate::learned_verify::{LearnedMatch, LearnedSequence};
use crate::partial::ClipAlignment;
use dupesift_core::types::FileId;

type Track<'a> = (FileId, &'a LearnedSequence);

pub mod changes;

fn ordered(a: Track<'_>, b: Track<'_>) -> bool {
    crate::learned_verify::clip_first(a.1, b.1)
}

fn ms(t: usize) -> u64 {
    u64::try_from(t).unwrap_or_default() * 1000
}

fn relation(clip: Track<'_>, source: Track<'_>, pairs: &[(usize, usize)]) -> Option<LearnedMatch> {
    let (mut x, mut y): (Vec<_>, Vec<_>) = pairs.iter().copied().unzip();
    x.sort_unstable();
    y.sort_unstable();
    let start = ms(*y.first()?);
    let first = ms(*x.first()?);
    let end = ms(*x.last()?);
    let gap = x.windows(2).map(|p| ms(p[1] - p[0])).max()?;
    let coverage = u32::try_from(x.len() * 1000 / clip.1.len()).ok()?;
    Some(LearnedMatch {
        clip: clip.0,
        explained_x1000: coverage,
        alignment: ClipAlignment {
            source: source.0,
            source_offset: i64::try_from(start).ok()? - i64::try_from(first).ok()?,
            matched_scenes: x.len(),
            clip_scenes: clip.1.len(),
            coverage_x1000: coverage,
            start_ms: start,
            end_ms: ms(*y.last()?),
            clip_start_ms: first,
            clip_end_ms: end,
            clip_max_gap_ms: gap,
            clip_dense_ms: x.windows(2).map(|p| ms((p[1] - p[0]).min(2))).sum(),
        },
        clip_positions: x,
        source_positions: y,
    })
}

// Pearson correlation of off-diagonal entries in the two self-similarity
// matrices. A constant background contributes no variance.
fn concordant(a: &LearnedSequence, b: &LearnedSequence, pairs: &[(usize, usize)]) -> bool {
    let (mut sx, mut sy, mut xx, mut yy, mut xy, mut n) = (0., 0., 0., 0., 0., 0.);
    for (k, &(i, j)) in pairs.iter().enumerate() {
        for &(p, q) in &pairs[..k] {
            let x = f64::from(a.cosine(i, a, p));
            let y = f64::from(b.cosine(j, b, q));
            sx += x;
            sy += y;
            xx += x * x;
            yy += y * y;
            xy += x * y;
            n += 1.;
        }
    }
    let (vx, vy) = (n * xx - sx * sx, n * yy - sy * sy);
    vx.min(vy) > 0.0025 * n * n && n * xy - sx * sy > 0.90 * (vx * vy).sqrt()
}

// Compare word positions on the hop grid. Chromaprint's ~2.6 s analysis
// context can extend past the cut even when all ten positions are inside.
fn local_sound(a: &AudioFingerprint, b: &AudioFingerprint, i: usize, j: usize) -> bool {
    const WORDS: usize = 10;
    let window = |track: &AudioFingerprint, start: usize| {
        let samples = u64::try_from(start).ok()? * SAMPLE_RATE;
        let first = usize::try_from((samples + HOP_SAMPLES / 2) / HOP_SAMPLES).ok()?;
        let range = first..first + WORDS;
        if !track.valid.get(range.clone())?.iter().all(|v| *v) {
            return None;
        }
        <[u32; WORDS]>::try_from(track.words.get(range)?).ok()
    };
    let (Some(x), Some(y)) = (window(a, i), window(b, j)) else {
        return false;
    };
    x.windows(2).any(|w| w[0] != w[1])
        && y.windows(2).any(|w| w[0] != w[1])
        && x.into_iter()
            .zip(y)
            .map(|(l, r)| (l ^ r).count_ones())
            .sum::<u32>()
            <= 40 // four differing bits per word
}

/// Recover an interior edit too brief to explain the full clip. Both cuts
/// must be visible and a single offset must explain picture, motion and audio.
#[must_use]
pub fn short_insert(
    a: Track<'_>,
    b: Track<'_>,
    fa: &AudioFingerprint,
    fb: &AudioFingerprint,
) -> Option<LearnedMatch> {
    use crate::learned_verify::AUDIO_BOOST_SAMPLE_THRESHOLD;
    let n = a.1.len();
    if !(6..=20).contains(&n) || n != b.1.len() || a.1.dims() != b.1.dims() {
        return None;
    }
    let (clip, source, u, v) = if ordered(a, b) {
        (a, b, fa, fb)
    } else {
        (b, a, fb, fa)
    };
    let (x, y) = (clip.1, source.1);
    let agrees = |i, j| {
        x.is_informative_at(i)
            && y.is_informative_at(j)
            && x.cosine(i, y, j) >= AUDIO_BOOST_SAMPLE_THRESHOLD
    };
    let mut found = None;
    for i in 1..n - 4 {
        for j in 1..n - 4 {
            if !agrees(i, j) || agrees(i - 1, j - 1) {
                continue;
            }
            let len = (0..n - i.max(j))
                .take_while(|&k| agrees(i + k, j + k))
                .count();
            if len < 4 || i.max(j) + len == n {
                continue;
            }
            // Ten words span nine hops (~1.11 s), so skip the last second.
            if !(0..len - 1).any(|k| local_sound(u, v, i + k, j + k)) {
                continue;
            }
            let (dx, dy) = (x.differences(), y.differences());
            if (0..len - 1)
                .filter(|&k| dx.cosine(i + k, &dy, j + k) >= 0.30)
                .count()
                < 2
            {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = relation(
                clip,
                source,
                &(0..len).map(|k| (i + k, j + k)).collect::<Vec<_>>(),
            );
        }
    }
    found
}

fn excerpt(
    a: Track<'_>,
    b: Track<'_>,
    fa: &AudioFingerprint,
    fb: &AudioFingerprint,
) -> Option<LearnedMatch> {
    let span = |seq: &LearnedSequence| seq.informative_bounds().map(|(lo, hi)| hi - lo + 1);
    let (left, right) = (span(a.1)?, span(b.1)?);
    let (clip, source, u, v) = if left < right {
        (a, b, fa, fb)
    } else {
        (b, a, fb, fa)
    };
    let shorter = left.min(right);
    if !(12..=60).contains(&shorter)
        || left.abs_diff(right) < 10
        || a.1.dims() != b.1.dims()
        || ![u, v]
            .iter()
            .all(|f| (80..=1024).contains(&f.words.len()) && f.words.len() == f.valid.len())
    {
        return None;
    }
    // Few pHash scenes can still contain a long speech excerpt. Unique
    // audio windows must agree on one offset and support the same pictures.
    let mut anchors = Vec::new();
    visit_local_hits(u, v, |i, j| {
        let sample = |word| usize::try_from(crate::audio::word_ms(word) / 1000).unwrap_or_default();
        let (p, q) = (sample(i), sample(j));
        if p < clip.1.len()
            && q < source.1.len()
            && clip.1.is_informative_at(p)
            && source.1.is_informative_at(q)
            && clip.1.cosine(p, source.1, q) >= 0.93
        {
            anchors.push((p, q));
        }
    });
    let &(first, start) = anchors.first()?;
    // Six overlapping windows can all fall within a shared opening.
    // Require an anchor span of at least nine seconds plus the final window.
    if anchors.len() < 7
        || anchors.last()?.0 - first < 9
        || anchors.len() * 3 < shorter
        || !anchors
            .iter()
            .all(|&(p, q)| (p + start).abs_diff(q + first) <= 1)
    {
        return None;
    }
    let last = anchors.last()?.0;
    let pairs: Vec<_> = (first..=last)
        .filter_map(|p| {
            let q = start + (p - first);
            (q < source.1.len()
                && clip.1.is_informative_at(p)
                && source.1.is_informative_at(q)
                && clip.1.cosine(p, source.1, q) >= 0.93)
                .then_some((p, q))
        })
        .collect();
    if pairs.len() * 2 < shorter {
        return None;
    }
    relation(clip, source, &pairs)
}

/// Audio anchors propose the correspondence, including reordered sections.
#[must_use]
pub fn layout(
    a: Track<'_>,
    b: Track<'_>,
    fa: &AudioFingerprint,
    fb: &AudioFingerprint,
) -> Option<LearnedMatch> {
    if let Some(hit) = excerpt(a, b, fa, fb) {
        return Some(hit);
    }
    let ((i, x), (j, y), u, v) = if ordered(a, b) {
        (a, b, fa, fb)
    } else {
        (b, a, fb, fa)
    };
    if !(36..=120).contains(&x.len())
        || y.len().abs_diff(x.len()) > 1
        || x.dims() != y.dims()
        || ![u, v]
            .iter()
            .all(|f| (320..=960).contains(&f.words.len()) && f.words.len() == f.valid.len())
    {
        return None;
    }
    let tick = |k: usize| {
        usize::try_from(u64::try_from(k).unwrap_or_default() * HOP_SAMPLES / SAMPLE_RATE)
            .unwrap_or_default()
            + 3
    };
    let mut pairs = Vec::new();
    let mut used = vec![false; y.len()];
    let (_, windows) = visit_local_hits(u, v, |p, q| {
        let (s, t) = (tick(p), tick(q));
        if s < x.len()
            && t < y.len()
            && !used[t]
            && x.is_informative_at(s)
            && y.is_informative_at(t)
        {
            pairs.push((s, t));
            used[t] = true;
        }
    });
    if pairs.len() < 12
        || pairs.len() * 3 < windows
        || pairs.last()?.0 - pairs.first()?.0 < x.len() / 2
        || !concordant(x, y, &pairs)
    {
        return None;
    }
    relation((i, x), (j, y), &pairs)
}

/// Full-length speed copies have one known slope given by their sample counts.
/// Compare sample centers on this grid, without searching slopes or offsets.
#[must_use]
pub fn speed(a: Track<'_>, b: Track<'_>) -> Option<LearnedMatch> {
    let (clip, source) = if ordered(a, b) { (a, b) } else { (b, a) };
    let (x, y) = (clip.1, source.1);
    let (n, m) = (x.len(), y.len());
    if !(20..=180).contains(&n) || m > 2 * n || m * 100 < n * 107 || x.dims() != y.dims() {
        return None;
    }
    let mut pairs = Vec::new();
    let mut unique = [0usize; 4];
    for i in 0..n {
        if !x.is_informative_at(i) {
            continue;
        }
        let t = (2 * i + 1) * m / (2 * n);
        let mut best = (0., t);
        for j in t.saturating_sub(1)..=(t + 1).min(m - 1) {
            if !y.is_informative_at(j) || pairs.last().is_some_and(|&(_, p)| p >= j) {
                continue;
            }
            let score = x.cosine(i, y, j);
            if score > best.0 {
                best = (score, j);
            }
        }
        if best.0 < 0.85 {
            continue;
        }
        pairs.push((i, best.1));
        // Probe distant frames to rule out a static subject or cyclic loop.
        if (0..m)
            .step_by(m.div_ceil(32))
            .filter(|j| j.abs_diff(t) >= 6)
            .all(|j| x.cosine(i, y, j) + 0.06 <= best.0)
        {
            unique[4 * i / n] += 1;
        }
    }
    if pairs.len() * 4 < n * 3 || unique.contains(&0) || unique.iter().sum::<usize>() * 2 < n {
        return None;
    }
    relation(clip, source, &pairs)
}

/// Prefer a full, synchronized insert over a possible shared opening or
/// closing. Keep a veto when the retry only reproduces the same offset.
pub fn refine_leader(
    a: Track<'_>,
    b: Track<'_>,
    decision: &mut crate::learned_verify::LearnedDecision,
) {
    if let Some(old) = decision.matched.as_ref().filter(|_| !decision.vetoed) {
        let (clip, source) = if old.clip == a.0 { (a, b) } else { (b, a) };
        // The opening check uses the stored alignment, not the union of
        // sample positions from multiple competing offsets.
        let (Ok(first), Ok(last)) = (
            usize::try_from(old.alignment.clip_start_ms / 1000),
            usize::try_from(old.alignment.clip_end_ms / 1000),
        ) else {
            return;
        };
        if source.1.static_leader_len().is_none()
            || crate::learned_opening::opening_anchor(clip.1, first, last).is_none()
        {
            return;
        }
    }
    if let Some(hit) = leader_recovery(a, b, decision.matched.as_ref()) {
        if decision.accepted() {
            let clip = if hit.clip == a.0 { a.1 } else { b.1 };
            if clip.static_leader_len() != hit.clip_positions.first().copied()
                || hit.clip_positions.last().copied() != clip.len().checked_sub(1)
            {
                return;
            }
        }
        decision.matched = Some(hit);
        decision.vetoed = false;
    }
}

#[must_use]
fn leader_recovery(
    a: Track<'_>,
    b: Track<'_>,
    previous: Option<&LearnedMatch>,
) -> Option<LearnedMatch> {
    let hit = leader(a, b)?;
    if let Some(old) = previous {
        let offset = if old.clip == hit.clip {
            old.alignment.source_offset
        } else {
            old.alignment.source_offset.saturating_neg()
        };
        if offset.abs_diff(hit.alignment.source_offset) <= 2_000 {
            return None;
        }
    }
    Some(hit)
}

/// A static leader can make an insert longer than its source. Search only the
/// changing body, using synchronized changes to distinguish repeated backgrounds.
/// Bound the extra comparison to short candidate pairs and keep original times.
#[must_use]
fn leader(a: Track<'_>, b: Track<'_>) -> Option<LearnedMatch> {
    use crate::learned_verify::{DIFF_THRESHOLD, SAMPLE_THRESHOLD, VETO_MIN_VOTES};
    if a.1.dims() != b.1.dims() || a.1.len().max(b.1.len()) > 120 {
        return None;
    }
    let (clip, source, start) = match (a.1.static_leader_len(), b.1.static_leader_len()) {
        (Some(n), None) => (a, b, n),
        (None, Some(n)) => (b, a, n),
        _ => return None,
    };
    if source.1.len() < 11 {
        return None;
    }
    let x = clip.1.differences();
    let y = source.1.differences();
    let mut best = None;
    let mut tied = false;
    let mut peak = None;
    let mut runner_up = 0.0_f32;
    // Each diagonal begins on the first body row or the first source column.
    for (i, j) in (0..y.len())
        .map(|j| (start, j))
        .chain((start + 1..x.len()).map(|i| (i, 0)))
    {
        let span = (x.len() - i).min(y.len() - j);
        if span < 10 {
            continue;
        }
        let mut votes = 0;
        let mut sum = 0.0;
        for k in 0..span {
            let similarity = x.cosine(i + k, &y, j + k);
            votes += usize::from(similarity >= DIFF_THRESHOLD);
            sum += similarity;
        }
        // Normalize by the noise scale of a sum of independent differences.
        // Overlaps are bounded above by 120 one-second samples.
        let score = sum / f32::from(u16::try_from(span).ok()?).sqrt();
        let prev = peak.map_or(0.0, |(s, _, _, _)| s);
        if score > prev {
            runner_up = prev;
            peak = Some((score, i, j, span));
        } else {
            runner_up = runner_up.max(score);
        }
        if votes < VETO_MIN_VOTES {
            continue;
        }
        let previous = best.map_or(0, |(n, _, _, _)| n);
        if votes > previous {
            best = Some((votes, i, j, span));
            tied = false;
        } else if votes == previous {
            tied = true;
        }
    }
    if tied {
        return None;
    }
    let (i, j, span) = if let Some((_, i, j, span)) = best {
        (i, j, span)
    } else {
        // Gradual changes can be smaller than frame noise. Require both a
        // distinct one-second peak and corroborating longer-baseline votes.
        let (score, i, j, span) = peak?;
        if score - runner_up < DIFF_THRESHOLD {
            return None;
        }
        let dx = clip.1.differences_at(3);
        let dy = source.1.differences_at(3);
        if (0..span - 2)
            .filter(|&k| dx.cosine(i + k, &dy, j + k) >= DIFF_THRESHOLD)
            .count()
            < VETO_MIN_VOTES
        {
            return None;
        }
        (i, j, span)
    };
    let pairs: Vec<_> = (0..=span)
        .map(|k| (i + k, j + k))
        .filter(|&(p, q)| {
            clip.1.is_informative_at(p)
                && source.1.is_informative_at(q)
                && clip.1.cosine(p, source.1, q) >= SAMPLE_THRESHOLD
        })
        .collect();
    if pairs.len() < 11 {
        return None;
    }
    if source.1.len() < clip.1.len() - start {
        let reversed: Vec<_> = pairs.into_iter().map(|(p, q)| (q, p)).collect();
        return relation(source, clip, &reversed);
    }
    relation(clip, source, &pairs)
}

// Reject flat changes and require positive cosine >= 0.55. The quantizer
// stores half the luma difference biased by 128. No float rounding in votes.
fn motion_vote(x: &[u8], y: &[u8]) -> bool {
    let (mut xx, mut xy, mut yy) = (0i64, 0i64, 0i64);
    for (&a, &b) in x.iter().zip(y) {
        let (u, v) = (i64::from(a) - 128, i64::from(b) - 128);
        xx += u * u;
        yy += v * v;
        xy += u * v;
    }
    xx.min(yy) >= 400 && xy > 0 && xy * xy * 400 >= xx * yy * 121
}

// A pane is represented by the horizontal and vertical differences of its signed
// luminance changes. Uniform flashes cancel. Pool only within the proposed pane,
// so a moving neighbour cannot contribute to the match.
struct Flow {
    edges: [i32; 24],
    power: i64,
}

impl Flow {
    fn new(frame: &[u8], view: usize) -> Self {
        // Views 7..11 reuse the four inset blocks following the full-frame block.
        let frame = if view >= 7 {
            &frame[(view - 6) * dupesift_fingerprint::inset::CELLS..]
        } else {
            frame
        };
        let (x, y, w, h) = match view {
            0 | 7.. => (0, 0, 2, 2),
            1 | 2 => ((view - 1) * 4, 0, 1, 2),
            _ => ((view - 3) % 2 * 4, (view - 3) / 2 * 4, 1, 1),
        };
        let cells: [i32; 16] = std::array::from_fn(|i| {
            let p = (y + i / 4 * h) * 8 + x + i % 4 * w;
            let mut sum = 0;
            for dy in 0..h {
                for dx in 0..w {
                    sum += i32::from(frame[p + dy * 8 + dx]);
                }
            }
            sum
        });
        let edges = std::array::from_fn(|k| {
            if k < 12 {
                let p = k + k / 3;
                cells[p + 1] - cells[p]
            } else {
                cells[k - 8] - cells[k - 12]
            }
        });
        let power = edges.iter().map(|v| i64::from(v * v)).sum::<i64>();
        let area = i64::try_from(w * h).expect("at most four cells");
        Self {
            edges,
            power: if power >= 9 * area * area { power } else { 0 },
        }
    }

    fn agrees(&self, other: &Self) -> bool {
        if self.power == 0 || other.power == 0 {
            return false;
        }
        let dot = i64::from(
            self.edges
                .iter()
                .zip(other.edges)
                .map(|(a, b)| a * b)
                .sum::<i32>(),
        );
        // max power = 24 * (4 * 255)^2, so squared comparisons fit i64.
        dot > 0 && dot * dot * 25 >= 9 * self.power * other.power
    }
}

/// The motion trailer covers at most the first minute. Require nearly coextensive tracks.
#[must_use]
pub fn panel_candidate(a: usize, b: usize) -> bool {
    a.min(b) >= 32 && a.max(b) <= dupesift_fingerprint::inset::MAX_STEPS + 1 && a.abs_diff(b) <= 2
}

/// Recover synchronized split screens and mosaics only among existing rejected candidates.
/// No audio requirement: a composite may carry the soundtrack of a different pane.
#[must_use]
pub fn panels(a: Track<'_>, b: Track<'_>, left: &[u8], right: &[u8]) -> Option<LearnedMatch> {
    aligned_panels::<7>(a, b, left, right)
}

/// Candidates sharing a verified neighbour can also align a quadrant to an inset.
#[must_use]
pub fn neighbor_panels(
    a: Track<'_>,
    b: Track<'_>,
    left: &[u8],
    right: &[u8],
) -> Option<LearnedMatch> {
    aligned_panels::<11>(a, b, left, right)
}

fn aligned_panels<const VIEWS: usize>(
    a: Track<'_>,
    b: Track<'_>,
    left: &[u8],
    right: &[u8],
) -> Option<LearnedMatch> {
    use dupesift_fingerprint::inset::{MAX_STEPS, STRIDE};
    if !panel_candidate(a.1.len(), b.1.len()) {
        return None;
    }
    let n = a.1.len().min(b.1.len()) - 1;
    if [left, right]
        .iter()
        .any(|v| !v.len().is_multiple_of(STRIDE) || !(n..=MAX_STEPS).contains(&(v.len() / STRIDE)))
    {
        return None;
    }
    let extract = |data: &[u8]| -> [Vec<Flow>; VIEWS] {
        std::array::from_fn(|view| {
            data.chunks_exact(STRIDE)
                .take(n)
                .map(|frame| Flow::new(frame, view))
                .collect()
        })
    };
    let (x, y) = (extract(left), extract(right));
    let mut best = Vec::new();
    for (i, u) in x.iter().enumerate() {
        for (j, v) in y.iter().enumerate() {
            if i == j || (i.max(j) >= 7 && !(3..7).contains(&i.min(j))) {
                continue;
            }
            let mut votes = Vec::new();
            let mut thirds = [0; 3];
            for t in 0..n {
                if u[t].agrees(&v[t]) {
                    votes.push((t, t));
                    thirds[t * 3 / n] += 1;
                }
            }
            if votes.len() <= best.len()
                || votes.len() * 2 < n
                || thirds.iter().any(|&k| k * 10 < n)
            {
                continue;
            }
            // Reject cyclic overlays whose evidence survives a time shift.
            if (1..=5).any(|lag| {
                [(u, v), (v, u)].iter().any(|(p, q)| {
                    p.iter().zip(&q[lag..]).filter(|(l, r)| l.agrees(r)).count() * 4
                        >= votes.len() * 3
                })
            }) {
                continue;
            }
            best = votes;
        }
    }
    let (clip, source) = if ordered(a, b) { (a, b) } else { (b, a) };
    relation(clip, source, &best)
}

/// Only called for rejected candidates with strong independent audio support.
#[must_use]
pub fn inset(a: Track<'_>, b: Track<'_>, left: &[u8], right: &[u8]) -> Option<LearnedMatch> {
    use dupesift_fingerprint::inset::{CELLS, MAX_STEPS, STRIDE};
    let valid = |data: &[u8]| {
        data.len().is_multiple_of(STRIDE) && (20..=MAX_STEPS).contains(&(data.len() / STRIDE))
    };
    if !valid(left) || !valid(right) || a.1.len().min(b.1.len()) < 21 {
        return None;
    }
    let (clip, source, x, y) = if ordered(a, b) {
        (a, b, left, right)
    } else {
        (b, a, right, left)
    };
    let nx = (x.len() / STRIDE).min(clip.1.len() - 1);
    let ny = (y.len() / STRIDE).min(source.1.len() - 1);
    let mut best = Vec::new();
    let mut runner_up = 0;
    for lag in 0usize..=10 {
        let (i, j) = (5usize.saturating_sub(lag), lag.saturating_sub(5));
        let n = (nx - i).min(ny - j);
        if n < 20 {
            continue;
        }
        let mut at_lag = Vec::new();
        for view in 1..STRIDE / CELLS {
            for (u, v) in [(0, view), (view, 0)] {
                let mut pairs = Vec::new();
                for k in 0..n {
                    let p = (i + k) * STRIDE + u * CELLS;
                    let q = (j + k) * STRIDE + v * CELLS;
                    if motion_vote(&x[p..p + CELLS], &y[q..q + CELLS]) {
                        pairs.push((i + k, j + k));
                    }
                }
                if pairs.len() > at_lag.len() {
                    at_lag = pairs;
                }
            }
        }
        if at_lag.len() > best.len() {
            runner_up = best.len();
            best = at_lag;
        } else {
            runner_up = runner_up.max(at_lag.len());
        }
    }
    // A cyclic graphic or repeated flash should not win at several offsets.
    if best.len() * 2 < clip.1.len() || best.len() < 12 || runner_up * 4 >= best.len() * 3 {
        return None;
    }
    relation(clip, source, &best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_insert_accepts_only_audio_inside_the_run_at_the_visual_offset() {
        let track = |start: usize| {
            let mut rows = vec![vec![0.; 4]; 10];
            for k in 0..4 {
                rows[start + k][k] = 1.;
            }
            LearnedSequence::from_f32_rows(&rows, 4)
        };
        let (a, b) = (track(3), track(2));
        let audio = |first: usize| {
            let mut words = vec![0; 75];
            let mut valid = vec![false; 75];
            words[first..first + 10].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
            valid[first..first + 10].fill(true);
            AudioFingerprint {
                words,
                valid,
                duration_ms: 10000,
            }
        };
        let check = |i, j| short_insert((FileId(1), &a), (FileId(2), &b), &audio(i), &audio(j));
        // Rounded word indices for the 3s/2s cut and the next second.
        assert!(check(24, 16).is_some());
        assert!(check(32, 32).is_none());
        assert!(check(48, 40).is_none()); // Last frame cannot contain ten words.
        assert_eq!(check(32, 24).unwrap().alignment.matched_scenes, 4);
    }

    #[test]
    fn gradual_changes_survive_independent_frame_noise() {
        let track = |pad: usize, noise: usize| {
            let mut bytes = vec![0; pad * 64];
            for t in 0..15 {
                let mut row = [0; 64];
                row[0] = 96;
                row[1..=t].fill(5);
                row[noise + t] = 6;
                bytes.extend(row);
            }
            let mut hashes = vec![0; pad];
            hashes.extend(1..=15);
            LearnedSequence::from_int8(&bytes, 64, 0.01, Some(hashes))
        };
        let a = track(37, 16);
        let b = track(0, 32);
        assert!(
            a.differences().cosine(37, &b.differences(), 0) < crate::learned_verify::DIFF_THRESHOLD
        );
        let hit = leader((FileId(1), &a), (FileId(2), &b)).unwrap();
        assert_eq!(hit.alignment.source_offset, -37_000);
    }

    #[test]
    fn leader_requires_synchronized_motion_and_preserves_offset() {
        let sequence = |from: usize, len: usize, pad: usize| {
            let mut bytes = vec![0; pad * 64];
            for i in from..from + len {
                let mut row = [0; 64];
                row[i] = 100;
                bytes.extend(row);
            }
            let mut hashes = vec![7; pad];
            hashes.extend((from..from + len).map(|i| i as u64 + 10));
            LearnedSequence::from_int8(&bytes, 64, 0.01, Some(hashes))
        };
        let full = sequence(0, 60, 0);
        let padded = sequence(33, 20, 60);
        let a = (FileId(1), &full);
        let b = (FileId(2), &padded);
        let hit = leader(a, b).unwrap();
        let mut decision = crate::learned_verify::LearnedDecision {
            matched: relation(a, b, &(0..20).map(|k| (40 + k, 60 + k)).collect::<Vec<_>>()),
            vetoed: false,
            failure: None,
        };
        decision
            .matched
            .as_mut()
            .unwrap()
            .clip_positions
            .insert(0, 0);
        refine_leader(a, b, &mut decision);
        assert_eq!(decision.matched, Some(hit.clone()));
        assert!(leader_recovery(a, b, Some(&hit)).is_none());
        let mut wrong = hit.clone();
        wrong.alignment.source_offset += 7000;
        assert_eq!(leader_recovery(a, b, Some(&wrong)), Some(hit.clone()));
        assert!(crate::learned_opening::opening_anchor(&padded, 60, 79).is_none());
        assert!(crate::learned_opening::opening_anchor(&padded, 68, 79).is_some());
        assert_eq!(leader(b, a), Some(hit.clone()));
        assert_eq!(hit.alignment.source_offset, -27_000);
        assert_eq!((hit.clip_positions[0], hit.source_positions[0]), (60, 33));
        assert!(leader(a, (FileId(3), &sequence(33, 20, 29))).is_none());
        assert!(leader((FileId(4), &sequence(0, 25, 0)), b).is_none());
        assert!(leader(a, (FileId(5), &sequence(0, 0, 80))).is_none());
    }

    #[test]
    fn still_excerpt_needs_unique_audio_and_the_same_picture_at_that_offset() {
        let still = |n, pixels: &[u8]| {
            LearnedSequence::from_int8(
                &pixels.repeat(n),
                2,
                0.01,
                Some(vec![0x9696_9696_9696_9696; n]),
            )
        };
        let short = still(15, &[100, 0]);
        let long = still(72, &[100, 0]);
        let other = still(72, &[0, 100]);
        let sound = |start: u32, n: u32| AudioFingerprint {
            words: (start..start + n)
                .map(|i| i.wrapping_mul(0x9e37_79b9))
                .collect(),
            valid: vec![true; n as usize],
            duration_ms: u64::from(n) * 124,
        };
        let check = |screen: &LearnedSequence, track: &AudioFingerprint| {
            let a = (FileId(1), &short);
            let b = (FileId(2), screen);
            super::layout(a, b, &sound(412, 100), track)
        };
        let track = sound(0, 560);
        assert!(check(&other, &track).is_none());
        assert!(check(&long, &sound(900, 560)).is_none());
        let mut opening = track.clone();
        opening.valid[496..].fill(false);
        assert!(check(&long, &opening).is_none());
        assert_eq!(
            check(&long, &track).unwrap().alignment.source_offset,
            51_000
        );
    }

    #[test]
    fn synchronized_panels_follow_one_geometry_and_reject_repeated_animation() {
        use dupesift_fingerprint::inset::STRIDE;
        let seq = LearnedSequence::from_f32_rows(&vec![vec![1.0, 0.0]; 40], 2);
        let check = |x: &[u8], y: &[u8]| panels((FileId(1), &seq), (FileId(2), &seq), x, y);
        let mut full = vec![128; 39 * STRIDE];
        let mut split = full.clone();
        let mut grid = full.clone();
        for step in 0..39 {
            let base = step * STRIDE;
            for i in 0..16 {
                let value = if (step * 7 + step / 3) % 16 == i {
                    155
                } else {
                    128
                };
                grid[base + 32 + i / 4 * 8 + i % 4] = value;
                for dy in 0..2 {
                    let row = base + (i / 4 * 2 + dy) * 8;
                    split[row + 4 + i % 4] = value;
                    full[row + i % 4 * 2..row + i % 4 * 2 + 2].fill(value);
                }
            }
        }
        for (a, b) in [(&full, &grid), (&grid, &split), (&split, &full)] {
            assert_eq!(check(a, b).unwrap().alignment.matched_scenes, 39);
        }
        let mut inset = vec![128; full.len()];
        for (dst, src) in inset
            .chunks_exact_mut(STRIDE)
            .zip(full.chunks_exact(STRIDE))
        {
            dst[256..320].copy_from_slice(&src[..64]);
        }
        let a = (FileId(1), &seq);
        let b = (FileId(2), &seq);
        assert!(check(&grid, &inset).is_none());
        assert_eq!(
            neighbor_panels(a, b, &grid, &inset)
                .unwrap()
                .alignment
                .matched_scenes,
            39
        );
        assert!(neighbor_panels(b, a, &inset, &grid).is_some());
        assert!(neighbor_panels(a, b, &inset, &inset).is_none());
        assert!(check(&full, &grid[1..]).is_none());
        assert!(check(&full, &grid[..20 * STRIDE]).is_none());
        assert!(check(&full, &vec![128; grid.len()]).is_none());
        let repeated = |data: &[u8]| data[..2 * STRIDE].repeat(20);
        assert!(check(&repeated(&full), &repeated(&grid)).is_none());
    }

    #[test]
    fn inset_rejects_flat_periodic_and_truncated_motion() {
        use dupesift_fingerprint::inset::STRIDE;
        let seq = LearnedSequence::from_f32_rows(&vec![vec![1.0, 0.0]; 40], 2);
        let test = |bytes: &[u8]| inset((FileId(1), &seq), (FileId(2), &seq), bytes, bytes);
        let mut bytes = vec![128; 39 * STRIDE];
        assert!(test(&bytes).is_none());
        for (t, frame) in bytes.chunks_exact_mut(STRIDE).enumerate() {
            frame.fill(if t % 2 == 0 { 100 } else { 156 });
        }
        assert!(test(&bytes).is_none());
        bytes.pop();
        assert!(test(&bytes).is_none());
    }

    #[test]
    fn speed_uses_both_durations_and_rejects_unrelated_or_constant_shots() {
        let rows: Vec<_> = (0..40)
            .map(|i| {
                let mut v = vec![0.; 40];
                v[i] = 1.;
                v
            })
            .collect();
        let short = LearnedSequence::from_f32_rows(&rows, 40);
        for n in [44, 75] {
            let mut long: Vec<_> = (0..n).map(|j| rows[j * 40 / n].clone()).collect();
            let check = |v: &[Vec<f32>]| {
                speed(
                    (FileId(1), &LearnedSequence::from_f32_rows(v, 40)),
                    (FileId(2), &short),
                )
                .is_some()
            };
            assert!(check(&long));
            long.reverse();
            assert!(!check(&long));
        }
        let a = LearnedSequence::from_f32_rows(&vec![rows[0].clone(); 40], 40);
        let b = LearnedSequence::from_f32_rows(&vec![rows[0].clone(); 75], 40);
        assert!(speed((FileId(1), &a), (FileId(2), &b)).is_none());
    }
    #[test]
    fn recurrence_survives_a_change_of_feature_basis_but_not_a_static_dub() {
        let track = |flip: bool| {
            LearnedSequence::from_f32_rows(
                &(0..60)
                    .map(|i| {
                        if (i % 5 < 2) ^ flip {
                            vec![1., 0.]
                        } else {
                            vec![0., 1.]
                        }
                    })
                    .collect::<Vec<_>>(),
                2,
            )
        };
        let (x, y) = (track(false), track(true));
        let fixed = LearnedSequence::from_f32_rows(&vec![vec![1., 0.]; 60], 2);
        let audio = AudioFingerprint {
            words: (0..460u32).map(|n| n.wrapping_mul(0x9e37_79b9)).collect(),
            valid: vec![true; 460],
            duration_ms: 60000,
        };
        let check =
            |z: &LearnedSequence| layout((FileId(1), &x), (FileId(2), z), &audio, &audio).is_some();
        assert!(check(&y));
        assert!(!check(&fixed));
    }
}
