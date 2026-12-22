//! Library-level shared opening/closing rule for pHash partial matches.
//!
//! A series opening (or closing) recurs at the same edge of many episodes whose other content differs.
//! Pairwise, a pair of episodes sharing it looks like a partial copy once the opening is a large share
//! of the shorter file, and the ratio rule ([`super::is_intro_outro`]) cannot fire on an accepted pair
//! (it tags only below the acceptance bar). Media servers find intros the same way, by comparing
//! episodes (Plex, Jellyfin Intro Skipper); the library tells them apart as the learned path's
//! [`crate::learned_opening`] does: the files that contain the segment are grouped by what follows it
//! (or precedes it, for a closing), and copies of one video continue alike.
//!
//! A match is a candidate when its span (at least [`OPENING_MIN_LEN_MS`]) sits near the same edge of
//! both files and both files keep other content. For each side of a candidate, the files that share
//! that file's segment and have content on the far side of it are grouped into families by comparing
//! the pHash scenes of their continuations (two members are one family when most of what follows the
//! segment in one appears anywhere outside the segment in the other). At least [`OPENING_MIN_FAMILIES`] families make the segment
//! a shared opening. A file explained up to the boundary (a clip cut out of the segment) has no
//! continuation and does not count. When continuations cannot be compared (too few scenes) the files
//! count as one family, so the rule leaves the pair alone. Two episodes alone stay matched: pairwise
//! evidence cannot tell them from an edit that joins the heads of two videos.
//!
//! A shared opening is then a stop-list, not a verdict on the pair ([`mask_shared_openings`]): the pair
//! is matched again with the openings masked out of both files, and is shown on whatever else it shares;
//! with nothing else it keeps its match, tagged (hidden).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use dupesift_core::types::FileId;
use dupesift_fingerprint::hamming_distance;
use dupesift_fingerprint::tier2::SceneHash;
use rayon::prelude::*;

use super::{ClipMatch, is_uninformative_phash};

/// Families with different content around the segment that make it a shared opening.
pub const OPENING_MIN_FAMILIES: usize = 3;
/// Distance from a file's start (opening) or end (closing) within which a span counts as at that edge:
/// at least [`OPENING_EDGE_SLACK_MIN_MS`], growing to a quarter of the file up to
/// [`OPENING_EDGE_SLACK_MAX_MS`] so an opening after a cold open (or a closing before a preview) still
/// counts. Media servers bound the search the same way (Plex: an intro must end in the first half), and
/// the cap keeps footage reused in the middle of programmes out (a partial copy, not an opening).
pub const OPENING_EDGE_SLACK_MIN_MS: u64 = 8_000;
pub const OPENING_EDGE_SLACK_MAX_MS: u64 = 180_000;
pub const OPENING_EDGE_SLACK_PCT: u64 = 25;
/// Shortest shared segment judged as an opening or closing (Plex: 20 s).
pub const OPENING_MIN_LEN_MS: u64 = 20_000;
/// Content each file must keep outside the segment (time and share of its duration).
pub const OPENING_MIN_REST_MS: u64 = 10_000;
pub const OPENING_MIN_REST_PCT: u64 = 20;
/// Continuation compared next to the segment.
pub const OPENING_CONTINUATION_MS: u64 = 20_000;
/// Hamming distance at which two continuation scenes show the same picture.
const CONTINUATION_MAX_DISTANCE: u32 = 12;
/// Scenes a continuation needs before it can be compared.
const CONTINUATION_MIN_SCENES: usize = 2;
/// Share of one continuation's scenes found outside the other's segment that makes them one family.
const CONTINUATION_SAME_PCT: usize = 50;
/// Copies must continue well past the shared segment to be one family. Episodes commonly append
/// a 2-8 s shared title card after an opening; counting the first card sample as continuation would
/// split the episodes and turn the opening into three "families".
const OPENING_FAMILY_EXTRA_MS: u64 = 10_000;
/// Share of the segment a partner's match must cover to count as containing it. An opening recurs
/// whole in every episode; a partner matching only part of it (a clip of it, or a degraded copy
/// whose dark scenes failed to match) is no evidence that the segment recurs.
const OPENING_PARTNER_COVER_PCT: u64 = 75;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Edge {
    Head,
    Tail,
}

/// One side of a match: the file and the span on its own timeline.
#[derive(Debug, Clone, Copy)]
struct Side {
    file: FileId,
    start: u64,
    end: u64,
}

fn sides(m: &ClipMatch) -> (Side, Side) {
    let a = &m.alignment;
    (
        Side {
            file: m.clip,
            start: a.clip_start_ms,
            end: a.clip_end_ms,
        },
        Side {
            file: a.source,
            start: a.start_ms,
            end: a.end_ms,
        },
    )
}

fn edge_of(side: Side, dur: u64) -> Option<Edge> {
    let len = side.end.saturating_sub(side.start);
    let rest = dur.saturating_sub(len);
    if len < OPENING_MIN_LEN_MS
        || rest < OPENING_MIN_REST_MS
        || rest * 100 < dur * OPENING_MIN_REST_PCT
    {
        return None;
    }
    let slack = (dur * OPENING_EDGE_SLACK_PCT / 100)
        .clamp(OPENING_EDGE_SLACK_MIN_MS, OPENING_EDGE_SLACK_MAX_MS);
    if side.start <= slack {
        Some(Edge::Head)
    } else if side.end + slack >= dur {
        Some(Edge::Tail)
    } else {
        None
    }
}

/// Only suppress after family detection and masked rematching. Reserve
/// room for titles, a body and credits on each episode. Keep short clips,
/// cold opens and partial continuations available for manual review.
pub(super) fn episode_edges(m: &ClipMatch, durations: &BTreeMap<FileId, u64>) -> bool {
    let (c, s) = sides(m);
    let boundary = |side: Side| {
        let duration = *durations.get(&side.file)?;
        let min_episode = 2 * (OPENING_MIN_LEN_MS + OPENING_CONTINUATION_MS);
        if duration < min_episode
            || duration.saturating_sub(side.end - side.start) < OPENING_CONTINUATION_MS
        {
            return None;
        }
        match edge_of(side, duration)? {
            Edge::Head if side.start <= 2_500 => Some(Edge::Head),
            Edge::Tail if duration.abs_diff(side.end) <= 2_500 => Some(Edge::Tail),
            _ => None,
        }
    };
    boundary(c).is_some_and(|edge| boundary(s) == Some(edge))
}

fn overlap(a: (u64, u64), b: (u64, u64)) -> u64 {
    a.1.min(b.1).saturating_sub(a.0.max(b.0))
}

fn pair_key(a: FileId, b: FileId) -> (FileId, FileId) {
    (a.min(b), a.max(b))
}

fn find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

/// A member's view for the family check: the informative scenes of its continuation window (after the
/// segment for an opening, before it for a closing) and of everything outside the segment.
struct Around {
    window: Vec<u64>,
    rest: Vec<u64>,
    /// Distance from the segment boundary to the farthest informative scene past it: how far a
    /// match can follow this member beyond the segment at all.
    reach: u64,
}

/// `side`'s [`Around`]. A span runs from its first to its last matched scene, so the scenes at its ends
/// belong to the segment and stay out of both. The window takes at least [`CONTINUATION_MIN_SCENES`]
/// scenes, reaching past [`OPENING_CONTINUATION_MS`] when the content cuts rarely (a talk show).
fn around(scenes: &[SceneHash], side: Side, edge: Edge) -> Around {
    let informative: Vec<&SceneHash> = scenes
        .iter()
        .filter(|s| !is_uninformative_phash(s.phash))
        .collect();
    // Scenes on the continuation side, nearest to the segment first.
    let beyond: Vec<&SceneHash> = match edge {
        Edge::Head => informative
            .iter()
            .copied()
            .filter(|s| s.timestamp_ms > side.end)
            .collect(),
        Edge::Tail => informative
            .iter()
            .rev()
            .copied()
            .filter(|s| s.timestamp_ms < side.start)
            .collect(),
    };
    let boundary = match edge {
        Edge::Head => side.end,
        Edge::Tail => side.start,
    };
    let window = beyond
        .iter()
        .enumerate()
        .take_while(|&(i, s)| {
            i < CONTINUATION_MIN_SCENES
                || s.timestamp_ms.abs_diff(boundary) < OPENING_CONTINUATION_MS
        })
        .map(|(_, s)| s.phash)
        .collect();
    let rest = informative
        .iter()
        .filter(|s| s.timestamp_ms < side.start || s.timestamp_ms > side.end)
        .map(|s| s.phash)
        .collect();
    let reach = beyond
        .last()
        .map_or(0, |s| s.timestamp_ms.abs_diff(boundary));
    Around {
        window,
        rest,
        reach,
    }
}

/// Whether two members continue with the same content: most of one's continuation appears anywhere
/// outside the other's segment. Searching the whole rest, not the same offset, keeps copies together
/// when a cut or an imprecise match end shifts where the continuation starts. `None` when either
/// continuation is too sparse to tell.
fn same_continuation(a: &Around, b: &Around) -> Option<bool> {
    if a.window.len() < CONTINUATION_MIN_SCENES || b.window.len() < CONTINUATION_MIN_SCENES {
        return None;
    }
    let mostly_in = |window: &[u64], rest: &[u64]| {
        let found = window
            .iter()
            .filter(|&&h| {
                rest.iter()
                    .any(|&g| hamming_distance(h, g) <= CONTINUATION_MAX_DISTANCE)
            })
            .count();
        found * 100 >= window.len() * CONTINUATION_SAME_PCT
    };
    Some(mostly_in(&a.window, &b.rest) || mostly_in(&b.window, &a.rest))
}

/// A match seen from one file: the span on that file's timeline and the other file with its span.
type Partner = ((u64, u64), Side);

struct Families<'a, F> {
    by_file: HashMap<FileId, Vec<Partner>>,
    /// Per unordered pair: longest span (the shorter of its two sides) among its matches.
    pair_span: HashMap<(FileId, FileId), u64>,
    durations: &'a BTreeMap<FileId, u64>,
    scenes: F,
}

impl<'a, 's, F> Families<'a, F>
where
    F: Fn(FileId) -> Option<&'s [SceneHash]>,
{
    fn new(matches: &[ClipMatch], durations: &'a BTreeMap<FileId, u64>, scenes: F) -> Self {
        let mut by_file: HashMap<FileId, Vec<Partner>> = HashMap::new();
        let mut pair_span: HashMap<(FileId, FileId), u64> = HashMap::new();
        for m in matches {
            let (c, s) = sides(m);
            by_file
                .entry(c.file)
                .or_default()
                .push(((c.start, c.end), s));
            by_file
                .entry(s.file)
                .or_default()
                .push(((s.start, s.end), c));
            let span = c
                .end
                .saturating_sub(c.start)
                .min(s.end.saturating_sub(s.start));
            let e = pair_span.entry(pair_key(c.file, s.file)).or_insert(0);
            *e = (*e).max(span);
        }
        Self {
            by_file,
            pair_span,
            durations,
            scenes,
        }
    }

    /// Whether `side` keeps content past the segment on the `edge` side.
    fn has_continuation(&self, side: Side, edge: Edge) -> bool {
        let Some(&dur) = self.durations.get(&side.file) else {
            return false;
        };
        match edge {
            Edge::Head => dur.saturating_sub(side.end) >= OPENING_MIN_REST_MS,
            Edge::Tail => side.start >= OPENING_MIN_REST_MS,
        }
    }

    /// Families among the files that share `seg` of `file` and continue past it, `file` included.
    fn enough_families(&self, file: FileId, seg: (u64, u64), edge: Edge) -> bool {
        let seg_len = seg.1 - seg.0;
        let mut members = vec![Side {
            file,
            start: seg.0,
            end: seg.1,
        }];
        let mut seen = HashSet::from([file]);
        if let Some(list) = self.by_file.get(&file) {
            for &(span, partner) in list {
                if overlap(span, seg) * 100 >= seg_len * OPENING_PARTNER_COVER_PCT
                    && self.has_continuation(partner, edge)
                    && seen.insert(partner.file)
                {
                    members.push(partner);
                }
            }
        }
        let n = members.len();
        if n < OPENING_MIN_FAMILIES {
            return false;
        }
        let windows: Vec<Option<Around>> = members
            .iter()
            .map(|m| (self.scenes)(m.file).map(|s| around(s, *m, edge)))
            .collect();
        let mut parent: Vec<usize> = (0..n).collect();
        let mut components = n;
        for i in 0..n {
            for j in i + 1..n {
                let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
                if ri == rj {
                    continue;
                }
                // A match well past the segment already shows one video (crop and brightness copies
                // match through the views even where their plain pHash continuations differ). "Well
                // past" is OPENING_FAMILY_EXTRA_MS, or all the informative content either member has
                // beyond the segment when that is shorter: copies of a short video cannot match
                // further than the video goes. A title card after an opening is followed by each
                // episode's body, so the episodes keep the full requirement.
                let extra = match (&windows[i], &windows[j]) {
                    (Some(a), Some(b)) => OPENING_FAMILY_EXTRA_MS.min(a.reach).min(b.reach),
                    _ => OPENING_FAMILY_EXTRA_MS,
                };
                let matched_beyond = self
                    .pair_span
                    .get(&pair_key(members[i].file, members[j].file))
                    .is_some_and(|&s| s >= seg_len + extra);
                let same = matched_beyond
                    || match (&windows[i], &windows[j]) {
                        (Some(a), Some(b)) => same_continuation(a, b).unwrap_or(true),
                        _ => true,
                    };
                if same {
                    parent[ri] = rj;
                    components -= 1;
                    // Further unions can only reduce this number.
                    if components < OPENING_MIN_FAMILIES {
                        return false;
                    }
                }
            }
        }
        true
    }
}

/// The files whose scenes [`mask_shared_openings`] may read: both files of every match at the same edge
/// of both files, and every file matched with one of them. Callers that keep scenes out of memory load
/// only these.
#[must_use]
pub fn opening_scene_files(
    matches: &[ClipMatch],
    durations: &BTreeMap<FileId, u64>,
) -> BTreeSet<FileId> {
    let mut candidates = BTreeSet::new();
    for m in matches {
        let (c, s) = sides(m);
        let (Some(&dc), Some(&ds)) = (durations.get(&c.file), durations.get(&s.file)) else {
            continue;
        };
        if let (Some(ec), Some(es)) = (edge_of(c, dc), edge_of(s, ds))
            && ec == es
        {
            candidates.insert(c.file);
            candidates.insert(s.file);
        }
    }
    let mut files = candidates.clone();
    for m in matches {
        if candidates.contains(&m.clip) || candidates.contains(&m.alignment.source) {
            files.insert(m.clip);
            files.insert(m.alignment.source);
        }
    }
    files
}

/// Rounds of masking and re-matching. A pair stores one match, so a closing that two episodes also
/// share shows only after their opening is masked; the next round judges it.
const OPENING_MASK_ROUNDS: usize = 3;

/// Spans masked per file (on its own timeline): the shared openings and closings found so far.
pub type OpeningMasks = HashMap<FileId, Vec<(u64, u64)>>;

/// `scenes` with every scene inside `spans` made uninformative, so search, votes and acceptance skip it
/// as they skip filler.
#[must_use]
pub fn masked_scenes(scenes: &[SceneHash], spans: &[(u64, u64)]) -> Vec<SceneHash> {
    scenes
        .iter()
        .map(|s| SceneHash {
            timestamp_ms: s.timestamp_ms,
            phash: if spans
                .iter()
                .any(|&(start, end)| (start..=end).contains(&s.timestamp_ms))
            {
                0
            } else {
                s.phash
            },
        })
        .collect()
}

/// A file's masks from the spans of its tagged matches. Spans that overlap are one opening (or closing)
/// seen through different pairs; the mask is their median start and end (the lower-median length), so
/// one pair whose match runs on past the opening (into a clip the two episodes also share) does not mask
/// that clip, and one match that stops short does not unmask the rest of the opening.
fn masks_of(spans: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut sorted = spans.to_vec();
    sorted.sort_unstable();
    let mut groups: Vec<Vec<(u64, u64)>> = Vec::new();
    for s in sorted {
        match groups.last_mut() {
            Some(g) if g.iter().map(|x| x.1).max().is_some_and(|end| s.0 <= end) => g.push(s),
            _ => groups.push(vec![s]),
        }
    }
    groups
        .into_iter()
        .map(|g| {
            let mut starts: Vec<u64> = g.iter().map(|s| s.0).collect();
            let mut ends: Vec<u64> = g.iter().map(|s| s.1).collect();
            starts.sort_unstable();
            ends.sort_unstable();
            let (start, end) = (starts[starts.len() / 2], ends[(ends.len() - 1) / 2]);
            if start <= end {
                (start, end)
            } else {
                // A chain of spans that do not share one stretch: the shortest of them.
                g.into_iter()
                    .min_by_key(|s| s.1 - s.0)
                    .expect("a group holds a span")
            }
        })
        .collect()
}

/// The partial matches after the shared-opening stop-list, and the pairs still tagged.
///
/// A match judged a shared opening or closing (see the module docs) is matched again by `rematch`, with
/// every shared opening found so far masked out of both files ([`OpeningMasks`]). When the pair shares
/// other content, the new match replaces it and is shown; when nothing else matches, `rematch` returns
/// `None` and the original match is kept, tagged (hidden), so the stored pairs stay the full match set
/// that incremental updates and restarts rebuild from. The returned matches are in the order of
/// `matches`, one per input match.
#[must_use]
pub fn mask_shared_openings<'s, F, R>(
    matches: &[ClipMatch],
    durations: &BTreeMap<FileId, u64>,
    scenes: F,
    rematch: R,
) -> (Vec<ClipMatch>, HashSet<(FileId, FileId)>)
where
    F: Fn(FileId) -> Option<&'s [SceneHash]> + Sync,
    R: Fn(&ClipMatch, &OpeningMasks) -> Option<ClipMatch> + Sync,
{
    let started = std::time::Instant::now();
    let mut current: Vec<ClipMatch> = matches.to_vec();
    // Pairs with nothing outside the openings: kept as they were, tagged, and out of later rounds.
    let mut opening_only = vec![false; matches.len()];
    let mut masks = OpeningMasks::new();
    // Every span of every match tagged so far, per file; `masks` is built from these.
    let mut tagged_spans: HashMap<FileId, Vec<(u64, u64)>> = HashMap::new();
    let (mut rounds, mut rematched, mut found_other) = (0usize, 0usize, 0usize);
    let mut judge_ms = 0u128;
    let mut final_tagged: Option<Vec<usize>> = None;
    for _ in 0..OPENING_MASK_ROUNDS {
        let judge = std::time::Instant::now();
        let live: Vec<usize> = (0..current.len()).filter(|&i| !opening_only[i]).collect();
        let live_matches: Vec<ClipMatch> = live.iter().map(|&i| current[i]).collect();
        let tagged: Vec<usize> = shared_opening_matches(&live_matches, durations, &scenes)
            .into_iter()
            .zip(&live)
            .filter_map(|(t, &i)| t.then_some(i))
            .collect();
        judge_ms += judge.elapsed().as_millis();
        let mut touched = BTreeSet::new();
        for &i in &tagged {
            let (c, s) = sides(&current[i]);
            for side in [c, s] {
                let spans = tagged_spans.entry(side.file).or_default();
                if !spans.contains(&(side.start, side.end)) {
                    spans.push((side.start, side.end));
                    touched.insert(side.file);
                }
            }
        }
        let mut changed = false;
        for file in touched {
            let new = masks_of(&tagged_spans[&file]);
            changed |= masks.insert(file, new.clone()).is_none_or(|old| old != new);
        }
        if !changed {
            final_tagged = Some(tagged);
            break;
        }
        // Each re-match reads only its own pair, so a series with many episodes re-matches in parallel.
        let found: Vec<Option<ClipMatch>> = tagged
            .par_iter()
            .map(|&i| rematch(&current[i], &masks))
            .collect();
        rounds += 1;
        rematched += tagged.len();
        for (i, found) in tagged.into_iter().zip(found) {
            if let Some(found) = found {
                found_other += 1;
                current[i] = found;
            } else {
                current[i] = matches[i];
                opening_only[i] = true;
            }
        }
    }
    let last = std::time::Instant::now();
    let still: HashSet<usize> = if let Some(tagged) = final_tagged {
        tagged.into_iter().collect()
    } else {
        let live: Vec<usize> = (0..current.len()).filter(|&i| !opening_only[i]).collect();
        let live_matches: Vec<ClipMatch> = live.iter().map(|&i| current[i]).collect();
        shared_opening_matches(&live_matches, durations, &scenes)
            .into_iter()
            .zip(&live)
            .filter_map(|(t, &i)| t.then_some(i))
            .collect()
    };
    let tagged: HashSet<(FileId, FileId)> = current
        .iter()
        .enumerate()
        .filter(|(i, _)| opening_only[*i] || still.contains(i))
        .map(|(_, m)| (m.clip, m.alignment.source))
        .collect();
    if rounds > 0 {
        tracing::info!(
            stage = "shared_opening_mask",
            judge_ms,
            last_ms = last.elapsed().as_millis(),
            matches = matches.len(),
            rounds,
            rematched,
            found_other,
            opening_only = opening_only.iter().filter(|&&o| o).count(),
            tagged = tagged.len(),
            elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "shared-opening stop-list",
        );
    }
    (current, tagged)
}

/// One side's segment at one edge: the input of [`Families::enough_families`].
type FamilyKey = (FileId, u64, u64, Edge);

/// Which of `matches` share only a series opening or closing (see the module docs). Files without a
/// known duration are never judged.
///
/// Each distinct segment is judged once, in parallel: [`Families::enough_families`] only reads the
/// match set, durations and scenes, so the verdicts do not depend on order. The source side is judged
/// only for the matches whose clip verdict does not settle the pair, as before.
#[must_use]
pub fn shared_opening_matches<'s, F>(
    matches: &[ClipMatch],
    durations: &BTreeMap<FileId, u64>,
    scenes: F,
) -> Vec<bool>
where
    F: Fn(FileId) -> Option<&'s [SceneHash]> + Sync,
{
    // Per match: both keys and whether both spans cover half their files, or None when the pair is
    // not at the same edge of both files (never shared).
    let candidates: Vec<Option<(FamilyKey, FamilyKey, bool)>> = matches
        .iter()
        .map(|m| {
            let (c, s) = sides(m);
            let (&dc, &ds) = (durations.get(&c.file)?, durations.get(&s.file)?);
            let (ec, es) = (edge_of(c, dc)?, edge_of(s, ds)?);
            (ec == es).then(|| {
                let strong_overlap = (c.end - c.start) * 2 >= dc && (s.end - s.start) * 2 >= ds;
                (
                    (c.file, c.start, c.end, ec),
                    (s.file, s.start, s.end, es),
                    strong_overlap,
                )
            })
        })
        .collect();
    let families = Families::new(matches, durations, scenes);
    let judge = |keys: Vec<FamilyKey>| -> HashMap<FamilyKey, bool> {
        keys.into_par_iter()
            .map(|key| {
                let (file, start, end, edge) = key;
                (key, families.enough_families(file, (start, end), edge))
            })
            .collect()
    };
    let unique = |keys: &mut Vec<FamilyKey>| {
        keys.sort_unstable_by_key(|&(file, start, end, edge)| {
            (file, start, end, edge == Edge::Tail)
        });
        keys.dedup();
    };
    let mut clip_keys: Vec<FamilyKey> = candidates.iter().flatten().map(|c| c.0).collect();
    unique(&mut clip_keys);
    let mut verdicts = judge(clip_keys);
    let mut source_keys: Vec<FamilyKey> = candidates
        .iter()
        .flatten()
        .filter(|(clip, _, strong)| verdicts[clip] == *strong)
        .map(|c| c.1)
        .filter(|key| !verdicts.contains_key(key))
        .collect();
    unique(&mut source_keys);
    let source_verdicts = judge(source_keys);
    verdicts.extend(source_verdicts);
    if matches.len() >= 10_000 {
        tracing::info!(
            total = matches.len(),
            judged = verdicts.len(),
            "partial opening judged"
        );
    }
    candidates
        .iter()
        .map(|candidate| match candidate {
            None => false,
            Some((clip, source, strong)) => {
                let clip_shared = verdicts[clip];
                if clip_shared == *strong {
                    verdicts[source]
                } else {
                    clip_shared
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::partial::ClipAlignment;

    const S: u64 = 1_000;

    #[test]
    fn dense_copies_cannot_form_three_opening_families() {
        let matches: Vec<_> = (2..=256).map(|i| m(1, i, (0, 30), (0, 30))).collect();
        let durations = (1..=256).map(|i| (FileId(i), 120 * S)).collect();
        let scenes = file(&[("intro", 30), ("body", 90)]);
        assert_eq!(
            shared_opening_matches(&matches, &durations, |_| Some(&scenes)),
            vec![false; matches.len()]
        );
    }

    fn m(clip: i64, source: i64, clip_span: (u64, u64), source_span: (u64, u64)) -> ClipMatch {
        ClipMatch {
            clip: FileId(clip),
            alignment: ClipAlignment {
                source: FileId(source),
                source_offset: 0,
                matched_scenes: 10,
                clip_scenes: 10,
                coverage_x1000: 1000,
                start_ms: source_span.0 * S,
                end_ms: source_span.1 * S,
                clip_start_ms: clip_span.0 * S,
                clip_end_ms: clip_span.1 * S,
                clip_max_gap_ms: 0,
                clip_dense_ms: (clip_span.1 - clip_span.0) * S,
            },
            explained_x1000: 600,
        }
    }

    /// A file made of labelled parts (label, seconds): one scene every 2 s whose hash depends on the
    /// label and the offset in that part, so equal parts give equal scenes.
    fn file(parts: &[(&str, u64)]) -> Vec<SceneHash> {
        let mut out = Vec::new();
        let mut t = 0;
        for &(label, secs) in parts {
            let seed = label.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
            });
            for k in (0..secs).step_by(2) {
                let x = (seed ^ k).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                out.push(SceneHash {
                    timestamp_ms: (t + k) * S,
                    phash: x ^ (x >> 29),
                });
            }
            t += secs;
        }
        out
    }

    struct Lib {
        durations: BTreeMap<FileId, u64>,
        scenes: BTreeMap<FileId, Vec<SceneHash>>,
    }

    fn lib(files: &[(i64, &[(&str, u64)])]) -> Lib {
        Lib {
            durations: files
                .iter()
                .map(|(id, parts)| (FileId(*id), parts.iter().map(|p| p.1).sum::<u64>() * S))
                .collect(),
            scenes: files
                .iter()
                .map(|(id, parts)| (FileId(*id), file(parts)))
                .collect(),
        }
    }

    fn judge(l: &Lib, ms: &[ClipMatch]) -> Vec<bool> {
        shared_opening_matches(ms, &l.durations, |f| l.scenes.get(&f).map(Vec::as_slice))
    }

    fn triangle(span: (u64, u64)) -> Vec<ClipMatch> {
        vec![
            m(1, 2, span, span),
            m(1, 3, span, span),
            m(2, 3, span, span),
        ]
    }

    #[test]
    fn three_episodes_sharing_an_opening_are_tagged() {
        let l = lib(&[
            (1, &[("op", 60), ("b1", 40)]),
            (2, &[("op", 60), ("b2", 90)]),
            (3, &[("op", 60), ("b3", 150)]),
        ]);
        assert_eq!(judge(&l, &triangle((0, 60))), vec![true, true, true]);
    }

    #[test]
    fn two_episodes_alone_stay_matched() {
        let l = lib(&[
            (1, &[("op", 60), ("b1", 40)]),
            (2, &[("op", 60), ("b2", 90)]),
        ]);
        assert_eq!(judge(&l, &[m(1, 2, (0, 60), (0, 60))]), vec![false]);
    }

    #[test]
    fn copies_of_one_episode_are_one_family() {
        // Episode 2 and its re-encode (4) continue alike: with episode 1 that is two families.
        let l = lib(&[
            (1, &[("op", 60), ("b1", 40)]),
            (2, &[("op", 60), ("b2", 90)]),
            (4, &[("op", 60), ("b2", 90)]),
        ]);
        let ms = vec![
            m(1, 2, (0, 60), (0, 60)),
            m(1, 4, (0, 60), (0, 60)),
            m(2, 4, (0, 150), (0, 150)),
        ];
        assert_eq!(judge(&l, &ms), vec![false, false, false]);
    }

    #[test]
    fn variants_of_a_short_video_matched_to_its_end_are_one_family() {
        // Four variants (say text, mirrored, zoomed, flipped) of a 60 s video whose last 5 s are
        // blank: their plain pHash differs after 47 s, so only the matches show they are one video.
        // Files 2 and 3 match to their last informative scene, 6 s past the segment; they cannot
        // match the full OPENING_FAMILY_EXTRA_MS beyond it.
        let mut l = lib(&[
            (1, &[("a", 47), ("tail_text", 8)]),
            (2, &[("a", 47), ("tail_mirror", 8)]),
            (3, &[("a", 47), ("tail_zoom", 8)]),
            (4, &[("a", 47), ("tail_flip", 8)]),
        ]);
        for id in 1..=4 {
            l.durations.insert(FileId(id), 60 * S);
            let scenes = l.scenes.get_mut(&FileId(id)).unwrap();
            scenes.extend([56, 58].map(|t| SceneHash {
                timestamp_ms: t * S,
                phash: 0,
            }));
        }
        let ms = vec![
            m(1, 3, (0, 47), (0, 47)),
            m(1, 2, (0, 47), (0, 47)),
            m(2, 3, (0, 55), (0, 55)),
            m(3, 4, (0, 47), (0, 47)),
        ];
        assert!(!judge(&l, &ms)[0]);
    }

    #[test]
    fn partner_matching_half_the_segment_is_not_a_member() {
        // File 2 is a darkened copy of file 1: pHash matched only 22 s of the 40 s segment, and its
        // dark continuation does not match file 1's. File 3 shares the segment and continues with
        // other content. Only two files contain the whole segment, so it is not a shared opening.
        let l = lib(&[
            (1, &[("s", 40), ("x", 20)]),
            (2, &[("s_dark", 40), ("x_dark", 20)]),
            (3, &[("s", 40), ("y", 32)]),
        ]);
        let ms = vec![
            m(1, 3, (0, 40), (0, 40)),
            m(1, 2, (5, 27), (5, 27)),
            m(2, 3, (5, 27), (5, 27)),
        ];
        assert!(!judge(&l, &ms)[0]);
    }

    #[test]
    fn duplicate_whose_match_stops_short_is_not_tagged() {
        // A 90 s talk, its re-encode and another part of the same session: pHash matched only the
        // first 67 s of the copy pair, but the copies continue alike.
        let l = lib(&[
            (1, &[("a", 67), ("a_end", 23)]),
            (2, &[("a", 67), ("a_end", 23)]),
            (3, &[("a", 67), ("b", 40)]),
        ]);
        assert_eq!(judge(&l, &triangle((0, 67))), vec![false, false, false]);
    }

    #[test]
    fn variants_matching_past_the_title_card_stay_in_one_family() {
        let l = lib(&[
            (1, &[("op", 60), ("v1", 100)]),
            (2, &[("op", 60), ("v2", 100)]),
            (3, &[("op", 60), ("v3", 100)]),
            (4, &[("op", 60), ("other", 100)]),
        ]);
        let candidates = vec![
            m(1, 4, (0, 60), (0, 60)),
            m(2, 4, (0, 60), (0, 60)),
            m(3, 4, (0, 60), (0, 60)),
            m(1, 2, (0, 70), (0, 70)),
            m(1, 3, (0, 70), (0, 70)),
            m(2, 3, (0, 70), (0, 70)),
        ];
        let result = judge(&l, &candidates);
        assert_eq!(&result[..3], &[false, false, false]);
    }

    #[test]
    fn common_title_cards_are_not_variant_continuations() {
        for title_s in [2, 5, 8] {
            let l = lib(&[
                (1, &[("op", 60), ("title", title_s), ("b1", 100)]),
                (2, &[("op", 60), ("title", title_s), ("b2", 100)]),
                (3, &[("op", 60), ("title", title_s), ("b3", 100)]),
            ]);
            let matches = vec![
                m(1, 2, (0, 60 + title_s), (0, 60 + title_s)),
                m(1, 3, (0, 60 + title_s), (0, 60 + title_s)),
                m(2, 3, (0, 60 + title_s), (0, 60 + title_s)),
            ];
            assert_eq!(judge(&l, &matches), vec![true; 3], "title {title_s}s");
        }
    }

    #[test]
    fn edit_whose_continuation_is_shifted_stays_with_its_source() {
        // File 2 is an edit of file 1: the shared head, a 6 s insert, then file 1's body. Its
        // continuation starts 6 s later than file 1's, so only an offset-free search joins them.
        let l = lib(&[
            (1, &[("a", 60), ("b", 100)]),
            (2, &[("a", 60), ("x", 6), ("b", 40)]),
            (3, &[("a", 60), ("c", 90)]),
        ]);
        assert_eq!(judge(&l, &triangle((0, 60))), vec![false, false, false]);
    }

    #[test]
    fn crop_copy_matched_in_full_stays_with_its_source() {
        // File 4 is a crop of file 1: its plain pHash scenes differ ("b_crop"), but the matcher
        // matched the two files in full, which makes them one video.
        let l = lib(&[
            (1, &[("a", 60), ("b", 100)]),
            (3, &[("a", 60), ("c", 90)]),
            (4, &[("a", 60), ("b_crop", 100)]),
        ]);
        let ms = vec![
            m(1, 3, (0, 60), (0, 60)),
            m(3, 4, (0, 60), (0, 60)),
            m(1, 4, (0, 160), (0, 160)),
        ];
        assert_eq!(judge(&l, &ms), vec![false, false, false]);
    }

    #[test]
    fn clips_inside_the_segment_do_not_count_as_families() {
        // Files 5 and 6 are clips of the shared part with no content after it.
        let l = lib(&[
            (1, &[("op", 60), ("b1", 40)]),
            (2, &[("op", 60), ("b2", 90)]),
            (5, &[("op", 60)]),
            (6, &[("op", 40)]),
        ]);
        let ms = vec![
            m(1, 2, (0, 60), (0, 60)),
            m(5, 1, (0, 60), (0, 60)),
            m(5, 2, (0, 60), (0, 60)),
            m(6, 1, (0, 40), (0, 40)),
        ];
        assert_eq!(judge(&l, &ms), vec![false, false, false, false]);
    }

    #[test]
    fn closing_at_the_end_is_tagged_and_mixed_edges_are_not() {
        let l = lib(&[
            (1, &[("b1", 60), ("ed", 60)]),
            (2, &[("b2", 120), ("ed", 60)]),
            (3, &[("b3", 240), ("ed", 60)]),
            (5, &[("ed", 60), ("b5", 140)]),
        ]);
        let ms = vec![
            m(1, 2, (60, 120), (120, 180)),
            m(1, 3, (60, 120), (240, 300)),
            m(2, 3, (120, 180), (240, 300)),
            // End of file 1 against the start of file 5: a continuation, not a shared closing.
            m(1, 5, (60, 120), (0, 60)),
        ];
        assert_eq!(judge(&l, &ms), vec![true, true, true, false]);
    }

    #[test]
    fn episodes_with_rarely_cutting_bodies_are_tagged() {
        // A 50 s opening (scenes every 2 s, the last at 48 s, where the matched span ends) and talk
        // bodies that cut once or twice. Each continuation is the body's own scenes, not the opening's
        // last scene, and reaches past 20 s for a second scene.
        let opening = file(&[("op", 50)]);
        let episode = |label: &str, cuts: &[u64]| -> Vec<SceneHash> {
            let body = file(&[(label, 100)]);
            let mut s = opening.clone();
            s.extend(cuts.iter().map(|&c| SceneHash {
                timestamp_ms: c * S,
                phash: body[usize::try_from(c / 2).expect("small")].phash,
            }));
            s
        };
        let scenes: BTreeMap<FileId, Vec<SceneHash>> = [
            (FileId(1), episode("b1", &[50, 98])),
            (FileId(2), episode("b2", &[50, 60, 64])),
            (FileId(3), episode("b3", &[50, 90])),
        ]
        .into_iter()
        .collect();
        let l = Lib {
            durations: scenes.keys().map(|&f| (f, 100 * S)).collect(),
            scenes,
        };
        assert_eq!(judge(&l, &triangle((0, 48))), vec![true, true, true]);
    }

    #[test]
    fn opening_after_a_cold_open_is_tagged() {
        let l = lib(&[
            (1, &[("c1", 90), ("op", 90), ("b1", 1260)]),
            (2, &[("c2", 90), ("op", 90), ("b2", 1260)]),
            (3, &[("c3", 90), ("op", 90), ("b3", 1260)]),
        ]);
        assert_eq!(judge(&l, &triangle((90, 180))), vec![true, true, true]);
    }

    #[test]
    fn middle_segment_is_not_an_opening() {
        let l = lib(&[
            (1, &[("x1", 600), ("news", 90), ("y1", 750)]),
            (2, &[("x2", 600), ("news", 90), ("y2", 750)]),
            (3, &[("x3", 600), ("news", 90), ("y3", 750)]),
        ]);
        assert_eq!(judge(&l, &triangle((600, 690))), vec![false, false, false]);
    }

    #[test]
    fn short_shared_segment_is_not_judged() {
        let l = lib(&[
            (1, &[("op", 15), ("b1", 85)]),
            (2, &[("op", 15), ("b2", 135)]),
            (3, &[("op", 15), ("b3", 195)]),
        ]);
        assert_eq!(judge(&l, &triangle((0, 15))), vec![false, false, false]);
    }

    #[test]
    fn missing_scenes_or_duration_leave_the_pair_alone() {
        let mut l = lib(&[
            (1, &[("op", 60), ("b1", 40)]),
            (2, &[("op", 60), ("b2", 90)]),
            (3, &[("op", 60), ("b3", 150)]),
        ]);
        l.scenes.remove(&FileId(3));
        assert_eq!(judge(&l, &triangle((0, 60))), vec![false, false, false]);
        let mut l = lib(&[
            (1, &[("op", 60), ("b1", 40)]),
            (2, &[("op", 60), ("b2", 90)]),
            (3, &[("op", 60), ("b3", 150)]),
        ]);
        l.durations.remove(&FileId(3));
        assert_eq!(judge(&l, &triangle((0, 60))), vec![false, false, false]);
    }

    fn masked(masks: &OpeningMasks, file: i64, span: (u64, u64)) -> bool {
        masks
            .get(&FileId(file))
            .is_some_and(|s| s.contains(&(span.0 * S, span.1 * S)))
    }

    fn tagged_set(pairs: &[(i64, i64)]) -> HashSet<(FileId, FileId)> {
        pairs.iter().map(|&(a, b)| (FileId(a), FileId(b))).collect()
    }

    #[test]
    fn opening_only_pairs_keep_their_match_and_stay_tagged() {
        let l = lib(&[
            (1, &[("op", 60), ("b1", 40)]),
            (2, &[("op", 60), ("b2", 90)]),
            (3, &[("op", 60), ("b3", 150)]),
        ]);
        let ms = triangle((0, 60));
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let (out, tagged) = mask_shared_openings(
            &ms,
            &l.durations,
            |f| l.scenes.get(&f).map(Vec::as_slice),
            |m, masks| {
                calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                assert!(masked(masks, m.clip.0, (0, 60)));
                assert!(masked(masks, m.alignment.source.0, (0, 60)));
                None
            },
        );
        assert_eq!(calls.into_inner(), 3);
        assert_eq!(out, ms);
        assert_eq!(tagged, tagged_set(&[(1, 2), (1, 3), (2, 3)]));
    }

    #[test]
    fn pair_sharing_more_than_the_opening_is_matched_on_the_rest() {
        // Episodes 1 and 2 also share a 30 s clip in their bodies: with the opening masked the pair is
        // matched on the clip and shown.
        let l = lib(&[
            (1, &[("op", 60), ("b1", 40), ("clip", 30)]),
            (2, &[("op", 60), ("b2", 90), ("clip", 30)]),
            (3, &[("op", 60), ("b3", 150)]),
        ]);
        let ms = triangle((0, 60));
        let clip = m(1, 2, (100, 130), (150, 180));
        let (out, tagged) = mask_shared_openings(
            &ms,
            &l.durations,
            |f| l.scenes.get(&f).map(Vec::as_slice),
            |m, _| (m.clip == FileId(1) && m.alignment.source == FileId(2)).then_some(clip),
        );
        assert_eq!(out, vec![clip, ms[1], ms[2]]);
        assert_eq!(tagged, tagged_set(&[(1, 3), (2, 3)]));
    }

    #[test]
    fn masks_take_the_median_of_overlapping_spans() {
        // Episode 1's matches: two stop at the opening's end, one runs on into a clip it shares with
        // that partner, one stops short. The mask is the opening; the closing stays separate.
        let spans = [(0, 48), (0, 75), (0, 48), (0, 30), (160, 190)];
        assert_eq!(masks_of(&spans), vec![(0, 48), (160, 190)]);
        // Two pairs cannot outvote each other: the shorter span keeps the other's extra content open.
        assert_eq!(masks_of(&[(0, 75), (0, 48)]), vec![(0, 48)]);
    }

    #[test]
    fn closing_behind_an_opening_is_judged_once_the_opening_is_masked() {
        // Episodes 1-3 share an opening and a closing; each pair stores the opening. File 4 shares only
        // the closing with episode 1: alone it is one partner, and the other episodes' closings show
        // only when their openings are masked.
        let l = lib(&[
            (1, &[("op", 60), ("b1", 100), ("ed", 30)]),
            (2, &[("op", 60), ("b2", 120), ("ed", 30)]),
            (3, &[("op", 60), ("b3", 140), ("ed", 30)]),
            (4, &[("x4", 80), ("ed", 30)]),
        ]);
        let ed = |f: i64| match f {
            1 => (160, 190),
            2 => (180, 210),
            3 => (200, 230),
            _ => (80, 110),
        };
        let mut ms = triangle((0, 60));
        ms.push(m(4, 1, ed(4), ed(1)));
        assert_eq!(judge(&l, &ms), vec![true, true, true, false]);
        let (out, tagged) = mask_shared_openings(
            &ms,
            &l.durations,
            |f| l.scenes.get(&f).map(Vec::as_slice),
            |m, masks| {
                let (c, s) = (m.clip.0, m.alignment.source.0);
                (!masked(masks, c, ed(c)) || !masked(masks, s, ed(s)))
                    .then(|| self::m(c, s, ed(c), ed(s)))
            },
        );
        assert_eq!(out, ms);
        assert_eq!(tagged, tagged_set(&[(1, 2), (1, 3), (2, 3), (4, 1)]));
    }

    #[test]
    fn mask_shared_openings_reuses_last_judgment_on_early_break() {
        // When rematch returns the same opening match unchanged, round 1 produces the same tagged
        // spans so `!changed` triggers with a non-empty `tagged` set. Reusing it must keep every
        // pair tagged and match the fresh judgment without running a third pass.
        let l = lib(&[
            (1, &[("op", 60), ("b1", 40)]),
            (2, &[("op", 60), ("b2", 90)]),
            (3, &[("op", 60), ("b3", 150)]),
        ]);
        let ms = triangle((0, 60));
        let scene_calls = std::sync::atomic::AtomicUsize::new(0);
        let (out, tagged) = mask_shared_openings(
            &ms,
            &l.durations,
            |f| {
                scene_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                l.scenes.get(&f).map(Vec::as_slice)
            },
            |m, _| Some(*m),
        );
        assert_eq!(out, ms);
        assert_eq!(tagged, tagged_set(&[(1, 2), (1, 3), (2, 3)]));

        // One standalone `shared_opening_matches` call queries scenes K times; two rounds with
        // early break (no post-loop re-judge) must query scenes exactly 2*K times, not 3*K.
        let single_calls = std::sync::atomic::AtomicUsize::new(0);
        let _ = shared_opening_matches(&ms, &l.durations, |f| {
            single_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            l.scenes.get(&f).map(Vec::as_slice)
        });
        let single = single_calls.into_inner();
        assert!(single > 0);
        assert_eq!(scene_calls.into_inner(), 2 * single);
    }

    #[test]
    fn masked_scenes_blank_only_the_spans() {
        let scenes = file(&[("a", 10)]);
        let out = masked_scenes(&scenes, &[(2 * S, 4 * S)]);
        let blank: Vec<bool> = out.iter().map(|s| s.phash == 0).collect();
        assert_eq!(blank, vec![false, true, true, false, false]);
        assert!(
            out.iter()
                .zip(&scenes)
                .all(|(a, b)| a.timestamp_ms == b.timestamp_ms)
        );
    }
}
