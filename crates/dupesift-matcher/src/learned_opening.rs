use std::sync::Arc;

use dupesift_core::types::FileId;

use crate::learned::{LEVEL1_THRESHOLD, WINDOW_HOP, WINDOW_SAMPLES, Windows};
use crate::learned_index::{Projection, WindowSearch};
use crate::learned_verify::LearnedSequence;

pub const OPENING_ANCHOR_THRESHOLD: f32 = 0.80;

pub const OPENING_CONTINUATION_THRESHOLD: f32 = 0.65;

pub const OPENING_MIN_FAMILIES: usize = 3;

pub const OPENING_BOUNDARY_SLACK_SAMPLES: usize = 2;

const OPENING_MAX_HITS: usize = 64;

pub const OPENING_LAYOUT: &str = "open3-80-65-edge2-short4x4-span16-v5";
const SHORT_SAMPLES: usize = 4;
const SHORT_FAMILIES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Side {
    After,
    Before,
}

fn continuation(
    seq: &LearnedSequence,
    anchor_start: usize,
    side: Side,
    count: usize,
) -> Option<Vec<f32>> {
    let range = match side {
        Side::After => {
            let start = anchor_start + WINDOW_SAMPLES;
            start..start + count
        }
        Side::Before => anchor_start.checked_sub(count)?..anchor_start,
    };
    if count == SHORT_SAMPLES && !range.clone().all(|i| seq.is_informative_at(i)) {
        return None;
    }
    seq.pooled(range)
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn align_anchor(seq: &LearnedSequence, anchor: &[f32], coarse: usize) -> Option<usize> {
    let lo = coarse.saturating_sub(WINDOW_HOP);
    let hi = (coarse + WINDOW_HOP).min(seq.len().saturating_sub(WINDOW_SAMPLES));
    (lo..=hi)
        .filter_map(|s| {
            seq.pooled(s..s + WINDOW_SAMPLES)
                .map(|w| (s, dot(&w, anchor)))
        })
        .filter(|&(_, score)| score >= OPENING_ANCHOR_THRESHOLD)
        .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
        .map(|(s, _)| s)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OpeningAnchor {
    start: usize,
    side: Side,
}

#[must_use]
pub fn is_shared_opening(
    index: &dyn WindowSearch,
    projection: &Projection,
    clip: &LearnedSequence,
    first: usize,
    last: usize,
    load: &dyn Fn(FileId) -> Option<Arc<LearnedSequence>>,
) -> bool {
    opening_anchor(clip, first, last)
        .is_some_and(|anchor| is_shared_opening_at(index, projection, clip, anchor, load))
}

#[must_use]
pub fn opening_anchor(clip: &LearnedSequence, first: usize, last: usize) -> Option<OpeningAnchor> {
    if last < first || last - first + 1 < WINDOW_SAMPLES || last >= clip.len() {
        return None;
    }

    if last + 1 == clip.len() && clip.static_leader_len() == Some(first) {
        return None;
    }

    let (at_start, at_end) = if clip.has_phashes() {
        let (content_first, content_last) = clip.informative_bounds()?;
        (
            first <= content_first.saturating_add(OPENING_BOUNDARY_SLACK_SAMPLES),
            last.saturating_add(OPENING_BOUNDARY_SLACK_SAMPLES) >= content_last,
        )
    } else {
        (true, true)
    };

    for count in [WINDOW_SAMPLES, SHORT_SAMPLES] {

        if count == SHORT_SAMPLES && last - first + 1 > 2 * WINDOW_SAMPLES {
            return None;
        }
        if at_start && last + 1 + count <= clip.len() {
            return Some(OpeningAnchor {
                start: last + 1 - WINDOW_SAMPLES,
                side: Side::After,
            });
        }
        if at_end && first >= count {
            return Some(OpeningAnchor {
                start: first,
                side: Side::Before,
            });
        }
    }
    None
}

#[must_use]
pub fn is_shared_opening_at(
    index: &dyn WindowSearch,
    projection: &Projection,
    clip: &LearnedSequence,
    OpeningAnchor {
        start: anchor_start,
        side,
    }: OpeningAnchor,
    load: &dyn Fn(FileId) -> Option<Arc<LearnedSequence>>,
) -> bool {
    let available = match side {
        Side::After => clip.len().saturating_sub(anchor_start + WINDOW_SAMPLES),
        Side::Before => anchor_start,
    };
    let (count, required) = if available >= WINDOW_SAMPLES {
        (WINDOW_SAMPLES, OPENING_MIN_FAMILIES)
    } else {
        (SHORT_SAMPLES, SHORT_FAMILIES)
    };
    let (Some(anchor), Some(own)) = (
        clip.pooled(anchor_start..anchor_start + WINDOW_SAMPLES),
        continuation(clip, anchor_start, side, count),
    ) else {
        return false;
    };
    let query = Windows::quantize(&projection.apply(std::slice::from_ref(&anchor)));
    let mut families = vec![own];
    for hit in index.query(&query, LEVEL1_THRESHOLD, OPENING_MAX_HITS, &|_| true) {
        let Some(seq) = load(hit.file) else { continue };
        let Some(start) = align_anchor(&seq, &anchor, hit.target_window * WINDOW_HOP) else {
            continue;
        };
        let Some(next) = continuation(&seq, start, side, count) else {
            continue;
        };
        if families
            .iter()
            .all(|f| dot(f, &next) < OPENING_CONTINUATION_THRESHOLD)
        {
            families.push(next);
            if families.len() >= required {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::learned::window_vectors;
    use crate::learned_index::{Backend, new_index};

    const D: usize = 64;

    fn unit_rows(seed: u64, count: usize) -> Vec<Vec<f32>> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..count)
            .map(|_| {
                let row: Vec<f32> = (0..D)
                    .map(|_| {
                        state ^= state << 13;
                        state ^= state >> 7;
                        state ^= state << 17;
                        (state >> 40) as f32 / (1u64 << 23) as f32 - 1.0
                    })
                    .collect();
                let norm = row.iter().map(|x| x * x).sum::<f32>().sqrt();
                row.into_iter().map(|x| x / norm).collect()
            })
            .collect()
    }

    fn blob(rows: &[Vec<f32>]) -> Vec<u8> {
        rows.iter()
            .flatten()
            .map(|x| (x * 127.0).round().clamp(-127.0, 127.0) as i8 as u8)
            .collect()
    }

    struct Library {
        index: Box<dyn WindowSearch>,
        seqs: BTreeMap<FileId, LearnedSequence>,
    }

    impl Library {
        fn new(files: &[(i64, Vec<Vec<f32>>)]) -> Self {
            let mut index = new_index(Backend::Exact, D);
            let mut seqs = BTreeMap::new();
            for (id, rows) in files {
                let b = blob(rows);
                index.insert(
                    FileId(*id),
                    &window_vectors(&b, D, 1.0 / 127.0, &Projection::Identity),
                );
                seqs.insert(
                    FileId(*id),
                    LearnedSequence::from_int8(&b, D, 1.0 / 127.0, None),
                );
            }
            Self { index, seqs }
        }

        fn opening(&self, clip: i64, first: usize, last: usize) -> bool {
            is_shared_opening(
                self.index.as_ref(),
                &Projection::Identity,
                &self.seqs[&FileId(clip)],
                first,
                last,
                &|f| self.seqs.get(&f).cloned().map(Arc::new),
            )
        }
    }

    fn episode(opening: &[Vec<f32>], body_seed: u64) -> Vec<Vec<f32>> {
        let mut rows = opening.to_vec();
        rows.extend(unit_rows(body_seed, 10));
        rows
    }

    #[test]
    fn short_tail_cannot_disqualify_a_long_body_match() {
        let opening = unit_rows(1, 25);
        let files: Vec<_> = (1..=4)
            .map(|i| {
                let mut rows = opening.clone();
                rows.extend(unit_rows(10 + i, 5));
                (i64::try_from(i).unwrap(), rows)
            })
            .collect();
        let lib = Library::new(&files);
        assert!(!lib.opening(1, 0, 24));
    }

    #[test]
    fn blank_padding_cannot_supply_a_short_continuation() {
        let rows = unit_rows(1, 15);
        let mut hashes = vec![1; 15];
        hashes[13] = 0;
        let seq = LearnedSequence::from_int8(&blob(&rows), D, 1.0 / 127.0, Some(hashes));
        assert!(continuation(&seq, 3, Side::After, SHORT_SAMPLES).is_none());
        assert!(continuation(&seq, 4, Side::Before, SHORT_SAMPLES).is_some());
    }

    #[test]
    fn short_continuations_need_independent_families_on_either_side() {
        for reverse in [false, true] {
            for (tail, families, expected) in
                [(3, 4, false), (4, 3, false), (4, 4, true), (7, 4, true)]
            {
                let opening = unit_rows(1, 11);
                let files: Vec<_> = (1..=4)
                    .map(|i| {
                        let mut rows = opening.clone();
                        rows.extend(unit_rows(10 + i.min(families), tail));
                        if reverse {
                            rows.reverse();
                        }
                        (i64::try_from(i).unwrap(), rows)
                    })
                    .collect();
                let lib = Library::new(&files);
                let start = if reverse { tail } else { 0 };
                assert_eq!(
                    lib.opening(1, start, start + 10),
                    expected,
                    "reverse={reverse} tail={tail} families={families}"
                );
            }
        }
    }

    #[test]
    fn opening_shared_by_three_different_episodes_is_rejected() {
        let opening = unit_rows(1, 10);
        let lib = Library::new(&[
            (1, episode(&opening, 11)),
            (2, episode(&opening, 12)),
            (3, episode(&opening, 13)),
        ]);
        assert!(lib.opening(1, 0, 9));
    }

    #[test]
    fn opening_off_the_window_grid_is_still_found() {

        let opening = unit_rows(1, 10);
        let late = |pre: u64, body: u64| {
            let mut rows = unit_rows(pre, 2);
            rows.extend(episode(&opening, body));
            rows
        };
        let lib = Library::new(&[
            (1, episode(&opening, 11)),
            (2, late(31, 12)),
            (3, late(32, 13)),
        ]);
        assert!(lib.opening(1, 0, 9));
    }

    #[test]
    fn opening_of_only_two_episodes_is_kept() {
        let opening = unit_rows(1, 10);
        let lib = Library::new(&[(1, episode(&opening, 11)), (2, episode(&opening, 12))]);
        assert!(!lib.opening(1, 0, 9));
    }

    #[test]
    fn copies_that_continue_alike_count_as_one_family() {

        let opening = unit_rows(1, 10);
        let ep = episode(&opening, 11);
        let lib = Library::new(&[
            (1, ep.clone()),
            (2, ep.clone()),
            (3, ep),
            (4, episode(&opening, 12)),
        ]);
        assert!(!lib.opening(1, 0, 9));
    }

    #[test]
    fn a_clip_explained_to_its_end_is_never_an_opening() {

        let opening = unit_rows(1, 10);
        let lib = Library::new(&[
            (1, opening.clone()),
            (2, episode(&opening, 12)),
            (3, episode(&opening, 13)),
            (4, episode(&opening, 14)),
        ]);
        assert!(!lib.opening(1, 0, 9));
    }

    #[test]
    fn shared_closing_is_judged_by_what_precedes_it() {
        let closing = unit_rows(2, 10);
        let ep = |seed: u64| {
            let mut rows = unit_rows(seed, 10);
            rows.extend(closing.iter().cloned());
            rows
        };
        let lib = Library::new(&[(1, ep(21)), (2, ep(22)), (3, ep(23))]);
        assert!(lib.opening(1, 10, 19));
        let lib = Library::new(&[(1, ep(21)), (2, ep(22))]);
        assert!(!lib.opening(1, 10, 19));
    }

    #[test]
    fn middle_segment_with_divergent_continuations_is_not_a_shared_opening() {

        let shared = unit_rows(70, 16);
        let mut index = new_index(Backend::Exact, D);
        let mut seqs = BTreeMap::new();
        for (id, pre, post) in [(1_i64, 71_u64, 81_u64), (2, 72, 82), (3, 73, 83)] {
            let mut rows = unit_rows(pre, 10);
            rows.extend(shared.iter().cloned());
            rows.extend(unit_rows(post, 14));
            let b = blob(&rows);
            let phashes: Vec<u64> = (0..rows.len() as u64)
                .map(|i| (pre << 32) | (i + 1))
                .collect();
            index.insert(
                FileId(id),
                &window_vectors(&b, D, 1.0 / 127.0, &Projection::Identity),
            );
            seqs.insert(
                FileId(id),
                LearnedSequence::from_int8(&b, D, 1.0 / 127.0, Some(phashes)),
            );
        }
        assert!(!is_shared_opening(
            index.as_ref(),
            &Projection::Identity,
            &seqs[&FileId(1)],
            10,
            25,
            &|f| seqs.get(&f).cloned().map(Arc::new),
        ));
    }

    #[test]
    fn black_padded_opening_is_still_rejected_as_shared_opening() {

        let black = vec![unit_rows(90, 1).remove(0); 20];
        let opening = unit_rows(91, 10);
        let mut index = new_index(Backend::Exact, D);
        let mut seqs = BTreeMap::new();
        for (id, body_seed) in [(1_i64, 92_u64), (2, 93), (3, 94)] {
            let mut rows = black.clone();
            rows.extend(opening.iter().cloned());
            rows.extend(unit_rows(body_seed, 10));
            let b = blob(&rows);
            let mut phashes = vec![0u64; 20];
            phashes.extend((0..20u64).map(|i| (body_seed << 32) | (i + 1)));
            index.insert(
                FileId(id),
                &window_vectors(&b, D, 1.0 / 127.0, &Projection::Identity),
            );
            seqs.insert(
                FileId(id),
                LearnedSequence::from_int8(&b, D, 1.0 / 127.0, Some(phashes)),
            );
        }
        assert!(is_shared_opening(
            index.as_ref(),
            &Projection::Identity,
            &seqs[&FileId(1)],
            20,
            29,
            &|f| seqs.get(&f).cloned().map(Arc::new),
        ));
    }

    #[test]
    fn null_phash_lead_in_opening_falls_back_to_unrestricted_rejection() {

        let lead_in = vec![unit_rows(100, 1).remove(0); 20];
        let opening = unit_rows(101, 10);
        let make = |body_seed: u64| {
            let mut rows = lead_in.clone();
            rows.extend(opening.iter().cloned());
            rows.extend(unit_rows(body_seed, 10));
            rows
        };
        let lib = Library::new(&[(1, make(102)), (2, make(103)), (3, make(104))]);
        assert!(lib.opening(1, 20, 29));
    }
}
