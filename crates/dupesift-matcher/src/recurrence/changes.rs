//! Match temporal changes when a persistent overlay dominates frame similarity.
use super::{LearnedMatch, LearnedSequence, Track, ordered, relation};
use crate::candidate::{Candidate, Route};
use crate::learned_verify::{DIFF_THRESHOLD, SAMPLE_THRESHOLD};
use dupesift_core::types::FileId;
use std::collections::{BTreeSet, HashMap};

/// Squared distance between adjacent learned samples, one scalar per second.
#[must_use]
pub fn energy(blob: &[u8], dims: usize, scale: f32) -> Vec<f32> {
    if dims == 0 {
        return Vec::new();
    }
    let rows = blob.chunks_exact(dims);
    rows.clone()
        .zip(rows.skip(1))
        .map(|(a, b)| {
            a.iter()
                .zip(b)
                .map(|(&x, &y)| {
                    let diff =
                        f32::from(i8::from_le_bytes([x])) - f32::from(i8::from_le_bytes([y]));
                    diff * diff
                })
                .sum::<f32>()
                * scale
                * scale
        })
        .collect()
}

#[allow(clippy::cast_precision_loss)]
fn centered(samples: &[f32]) -> impl Iterator<Item = f32> + '_ {
    let mean = samples.iter().sum::<f32>() / samples.len() as f32;
    samples.iter().map(move |v| v - mean)
}

fn correlation(a: &[f32], b: &[f32]) -> f32 {
    let (mut xx, mut xy, mut yy) = (0., 0., 0.);
    for (x, y) in centered(a).zip(centered(b)) {
        xx += x * x;
        xy += x * y;
        yy += y * y;
    }
    xy / ((xx * yy).sqrt() + 1e-8)
}

// The pattern of above-average changes and the two largest peaks is
// invariant to a common attenuation. Skip isolated cuts and flat windows.
fn key(x: &[f32]) -> Option<(u16, u16)> {
    let mut mask = 0u16;
    let mut peaks = [(0., 0); 2];
    let mut norm = 0.;
    for (i, v) in centered(x).enumerate() {
        norm += v * v;
        if v <= 0. {
            continue;
        }
        mask |= 1 << i;
        if v > peaks[1].0 {
            peaks[1] = (v, 1 << i);
            if v > peaks[0].0 {
                peaks.swap(0, 1);
            }
        }
    }
    ((3..=9).contains(&mask.count_ones()) && peaks[0].0 < 0.75 * norm.sqrt())
        .then_some((mask, peaks[0].1 | peaks[1].1))
}

/// Additional low-priority offsets. Drop common buckets before pairing,
/// including on incremental passes, so hot keys cannot cause quadratic work.
#[must_use]
pub fn candidates(tracks: &[(FileId, Vec<f32>)], dirty: &BTreeSet<FileId>) -> Vec<Candidate> {
    candidates_with_history(tracks, dirty, &BTreeSet::new()).0
}

/// A previously saturated bin may now admit pairs with two unchanged endpoints.
#[must_use]
pub fn candidates_with_history(
    tracks: &[(FileId, Vec<f32>)],
    dirty: &BTreeSet<FileId>,
    previous_hot: &BTreeSet<(u16, u16)>,
) -> (Vec<Candidate>, BTreeSet<(u16, u16)>) {
    const LIMIT: usize = 16;
    let mut bins = HashMap::new();
    for (file, track) in tracks {
        for (t, w) in track.windows(16).enumerate() {
            if let Some(k) = key(&w[..12]) {
                let bin = bins.entry(k).or_insert_with(Vec::new);
                if bin.len() <= LIMIT {
                    bin.push((*file, t, w));
                }
            }
        }
    }
    let mut result = Vec::new();
    let mut hot = BTreeSet::new();
    for (key, bin) in &bins {
        if bin.len() > LIMIT {
            hot.insert(*key);
            continue;
        }
        let reopened = previous_hot.contains(key);
        for (i, &(a, t, x)) in bin.iter().enumerate() {
            for &(b, u, y) in &bin[..i] {
                if a == b || !(reopened || dirty.contains(&a) || dirty.contains(&b)) {
                    continue;
                }
                let score = correlation(&x[..12], &y[..12]);
                if score >= 0.95 && correlation(x, y) >= 0.8 {
                    result.push(Candidate {
                        a: b,
                        b: a,
                        route: Route::Learned,
                        score: Some(score * 0.01),
                        offset_hint_ms: Some(
                            (i64::try_from(t).unwrap_or_default()
                                - i64::try_from(u).unwrap_or_default())
                                * 1000,
                        ),
                    });
                }
            }
        }
    }
    result.sort_unstable_by_key(|c| (c.a, c.b, c.offset_hint_ms));
    (result, hot)
}

fn strength(s: &LearnedSequence, i: usize, k: usize) -> f32 {
    s.cosine(i, s, i) + s.cosine(i + k, s, i + k) - 2. * s.cosine(i, s, i + k)
}

// Bound the offset search independently of the product of the two lengths.
fn peaks(s: &LearnedSequence) -> Vec<usize> {
    let mut v = (0..s.len() - 3)
        .map(|i| (strength(s, i, 3), i))
        .collect::<Vec<_>>();
    let cmp = |a: &(f32, usize), b: &(f32, usize)| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1));
    if v.len() > 16 {
        v.select_nth_unstable_by(16, cmp);
        v.truncate(16);
    }
    v.into_iter().map(|(_, i)| i).collect()
}

// A small inset can dilute even the direction of change. Require a
// correlated rhythm and sustained directional agreement across the clip.
#[allow(clippy::cast_precision_loss)]
fn sustained(a: &LearnedSequence, b: &LearnedSequence, offset: usize) -> bool {
    let n = a.len() - 1;
    if n < 60 || offset > b.len() - a.len() {
        return false;
    }
    let x: Vec<_> = (0..n).map(|i| strength(a, i, 1)).collect();
    let y: Vec<_> = (0..n).map(|i| strength(b, i + offset, 1)).collect();
    if correlation(&x, &y) < 0.65 {
        return false;
    }
    let (u, v) = (a.differences(), b.differences());
    let votes: Vec<_> = (0..n).map(|i| u.cosine(i, &v, i + offset)).collect();
    votes.iter().sum::<f32>() >= (n as f32).sqrt()
        && (0..4).all(|q| {
            let part = &votes[q * n / 4..(q + 1) * n / 4];
            part.iter().filter(|&&x| x > 0.).count() * 3 >= part.len() * 2
        })
}

/// Recover an embedded sequence with too few visually similar frames to
/// align by appearance alone. Never promote an isolated cut or shared intro.
#[must_use]
pub fn verify(left: Track<'_>, right: Track<'_>, hint: Option<i64>) -> Option<LearnedMatch> {
    let (clip, source, hint) = if ordered(left, right) {
        (left, right, hint)
    } else {
        (right, left, hint.and_then(i64::checked_neg))
    };
    let (a, b) = (clip.1, source.1);
    if a.len() < 27 || a.dims() != b.dims() {
        return None;
    }
    if let Some(k) = hint.and_then(|v| usize::try_from(v / 1000).ok())
        && sustained(a, b, k)
    {
        return relation(
            clip,
            source,
            &(0..a.len()).map(|i| (i, i + k)).collect::<Vec<_>>(),
        );
    }
    let (x, y) = (a.differences_at(3), b.differences_at(3));
    let targets = peaks(b);
    let mut offsets = BTreeSet::new();
    for i in peaks(a) {
        for &j in &targets {
            if x.cosine(i, &y, j) >= 0.6 {
                let base = i.min(j);
                offsets.insert((i - base, j - base));
            }
        }
    }
    if offsets.is_empty() {
        return None;
    }
    let (u, v) = (a.differences(), b.differences());
    let mut best = None;
    for (p, q) in offsets {
        let n = (a.len() - p).min(b.len() - q);
        if n < 27 || (0..4).map(|k| a.cosine(p + k, b, q + k)).sum::<f32>() >= 2. {
            continue;
        }
        let mut direct_hits = None;
        let votes: Vec<_> = (0..n.saturating_sub(3))
            .map(|i| x.cosine(p + i, &y, q + i))
            .collect();
        // Require four seconds of context on both sides. Leave recurring
        // openings and offsets with ten direct hits to the normal verifier.
        for (t, w) in votes
            .windows(16)
            .enumerate()
            .take(n.saturating_sub(22))
            .skip(4)
        {
            if w.iter().filter(|&&v| v >= DIFF_THRESHOLD).count() < 12 {
                continue;
            }
            let (i, j) = (p + t, q + t);
            if (0..18)
                .filter(|k| u.cosine(i + k, &v, j + k) >= DIFF_THRESHOLD)
                .count()
                < 5
                || (0..19).map(|k| a.cosine(i + k, b, j + k)).sum::<f32>() < 9.5
            {
                continue;
            }
            let score = w.iter().sum::<f32>();
            if *direct_hits.get_or_insert_with(|| {
                (0..n)
                    .filter(|k| a.cosine(p + k, b, q + k) >= SAMPLE_THRESHOLD)
                    .take(10)
                    .count()
            }) == 10
            {
                break;
            }
            if best.is_none_or(|(s, _, _)| score > s) {
                best = Some((score, i, j));
            }
        }
    }
    let (_, i, j) = best?;
    relation(
        clip,
        source,
        &(0..19).map(|k| (i + k, j + k)).collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_requires_distinct_changes_and_a_dirty_endpoint() {
        let energy = vec![
            0.1, 0.7, 0.2, 0.3, 0.9, 0.4, 0.8, 0.2, 0.1, 0.5, 0.6, 0.1, 0.2, 0.4, 0.1, 0.5,
        ];
        let mut shifted = vec![0.; 5];
        shifted.extend(energy.iter().map(|v| v * 0.5));
        let tracks = [
            (FileId(1), energy),
            (FileId(2), shifted),
            (FileId(3), vec![0.; 20]),
        ];
        assert!(candidates(&tracks, &BTreeSet::new()).is_empty());
        let hits = candidates(&tracks, &BTreeSet::from([FileId(2)]));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].offset_hint_ms, Some(5000));
    }

    #[test]
    fn weak_inset_needs_sustained_agreement_at_the_proposed_offset() {
        let track = |pad: usize, background: usize, flip: bool| {
            let rows = (0..80 + pad)
                .map(|i| {
                    let mut row = vec![0.; 8];
                    row[background] = 0.95;
                    row[(i.saturating_sub(pad) / 3) % 4] =
                        if flip && i >= pad + 60 { -0.3 } else { 0.3 };
                    row[4] = if (i % 2 == pad % 2) ^ (flip && i >= pad + 60) {
                        0.1
                    } else {
                        -0.1
                    };
                    row
                })
                .collect::<Vec<_>>();
            LearnedSequence::from_f32_rows(&rows, 8)
        };
        let a = track(0, 6, false);
        let b = track(9, 7, false);
        let reversed = track(9, 7, true);
        let hit = |seq| verify((FileId(2), seq), (FileId(1), &a), Some(-9000));
        assert!(hit(&b).is_some());
        assert!(hit(&reversed).is_none());
    }

    #[test]
    fn unrelated_backgrounds_hide_a_common_interior_sequence() {
        let seq = |start: usize, background: usize, reverse: bool| {
            let rows = (0..80)
                .map(|i| {
                    let mut row = vec![0.; 32];
                    row[background] = 0.6;
                    if (start..start + 22).contains(&i) {
                        row[if reverse { start + 21 - i } else { i - start }] = 0.8;
                    }
                    row
                })
                .collect::<Vec<_>>();
            LearnedSequence::from_f32_rows(&rows, 32)
        };
        let left = seq(10, 30, false);
        let right = seq(30, 31, false);
        let hit = verify((FileId(1), &left), (FileId(2), &right), None).unwrap();
        assert_eq!(hit.alignment.source_offset.unsigned_abs(), 20000);
        assert!(
            verify(
                (FileId(1), &seq(0, 30, false)),
                (FileId(2), &seq(0, 31, false)),
                None
            )
            .is_none()
        );
        assert!(verify((FileId(1), &left), (FileId(2), &seq(30, 31, true)), None).is_none());
    }
}
