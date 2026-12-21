//! Level-1 candidate layer: routes propose file pairs, verification decides.
//!
//! Each route (a candidate-discovery mechanism) emits [`Candidate`]s of the shape
//! `(file_a, file_b, offset_hint, route)`. [`CandidateUnion`] is the single place where the
//! candidates of all routes are canonicalised, capped per route and deduplicated into a
//! [`CandidateSet`], which verification consumes as an ordered pair set. Adding a route (learned
//! window ANN, audio keys) means emitting into the union; verification does not change.
//!
//! Routes hand over whole ordered batches ([`CandidateUnion::add_route`]) so the union does no
//! per-pair work for the common single-route case: the first uncapped batch is moved in as is.
//! Offset hints are stored only for candidates that carry one.
//!
//! Scope today: whole-file matching (`whole.rs`) discovers through this layer. Near
//! (`near.rs`) and partial (`partial.rs`, `partial/{lsh,durable}.rs`) keep their discovery in
//! place: near fuses the mean-hash distance into its candidate edges (the distance survives into
//! stored edges when verification cannot load scenes), and partial candidates are directional
//! searches whose offset votes are part of alignment, so a symmetric pair set would change what
//! they verify. New routes join the whole-file union (and later a partial union keyed by
//! direction) without touching verification.

use std::collections::{BTreeMap, BTreeSet};

use dupesift_core::types::FileId;

/// Canonical unordered pair `(smaller id, larger id)`.
pub type Pair = (FileId, FileId);

/// Candidate-discovery mechanism that proposed a pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Route {
    /// pHash sampled-key postings over whole files (re-encodes, crops).
    PhashWhole,
    /// Learned (SSCD) 8 s window similarity (precise scan, `learned.rs`).
    Learned,
    /// Timestamped Chromaprint word agreement (precise scan, `audio.rs`).
    Audio,
}

impl Route {
    /// Number of routes; sizes per-route tables.
    pub const COUNT: usize = 3;

    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::PhashWhole => 0,
            Self::Learned => 1,
            Self::Audio => 2,
        }
    }
}

/// One proposed pair. `offset_hint_ms` is the time of `b` minus the time of `a` for the same
/// content, when the route knows it. Routes may provide a score for choosing which pairs survive
/// a cap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candidate {
    pub a: FileId,
    pub b: FileId,
    pub offset_hint_ms: Option<i64>,
    pub score: Option<f32>,
    pub route: Route,
}

impl Candidate {
    /// Orders the pair as `(smaller, larger)` and flips the offset hint with it. `None` for a
    /// self pair.
    #[must_use]
    pub fn canonical(self) -> Option<Self> {
        match self.a.cmp(&self.b) {
            std::cmp::Ordering::Less => Some(self),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(Self {
                a: self.b,
                b: self.a,
                offset_hint_ms: self.offset_hint_ms.map(i64::wrapping_neg),
                score: self.score,
                route: self.route,
            }),
        }
    }
}

/// Maximum number of pairs each route may contribute (`None` = uncapped).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RouteCaps {
    caps: [Option<usize>; Route::COUNT],
}

impl RouteCaps {
    /// No route is capped (the pHash routes always run uncapped).
    #[must_use]
    pub const fn uncapped() -> Self {
        Self {
            caps: [None; Route::COUNT],
        }
    }

    #[must_use]
    pub const fn with_cap(mut self, route: Route, cap: usize) -> Self {
        self.caps[route.index()] = Some(cap);
        self
    }

    #[must_use]
    pub const fn cap(&self, route: Route) -> Option<usize> {
        self.caps[route.index()]
    }
}

/// Collects the candidates of every route. See the module docs.
#[derive(Debug, Default)]
pub struct CandidateUnion {
    caps: RouteCaps,
    set: CandidateSet,
}

impl CandidateUnion {
    #[must_use]
    pub fn new(caps: RouteCaps) -> Self {
        Self {
            caps,
            set: CandidateSet::default(),
        }
    }

    /// Adds a route's canonical pairs without offset hints. A capped route keeps its first `cap`
    /// pairs in pair order, so the result does not depend on discovery order.
    pub fn add_route(&mut self, route: Route, mut pairs: BTreeSet<Pair>) {
        debug_assert!(pairs.iter().all(|(a, b)| a < b), "pairs must be canonical");
        if let Some(cap) = self.caps.cap(route) {
            let remaining = cap.saturating_sub(self.set.per_route[route.index()]);
            if let Some(&first_dropped) = pairs.iter().nth(remaining) {
                pairs.split_off(&first_dropped);
            }
        }
        self.set.per_route[route.index()] += pairs.len();
        if self.set.pairs.is_empty() {
            self.set.pairs = pairs;
        } else {
            self.set.pairs.extend(pairs);
        }
    }

    /// Adds single candidates (routes that know an offset). The first hint given for a pair wins.
    pub fn extend(&mut self, candidates: impl IntoIterator<Item = Candidate>) {
        for candidate in candidates.into_iter().filter_map(Candidate::canonical) {
            let route = candidate.route.index();
            if self
                .caps
                .cap(candidate.route)
                .is_some_and(|cap| self.set.per_route[route] >= cap)
            {
                continue;
            }
            self.set.per_route[route] += 1;
            let pair = (candidate.a, candidate.b);
            self.set.pairs.insert(pair);
            if let Some(hint) = candidate.offset_hint_ms {
                self.set.offset_hints.entry(pair).or_insert(hint);
            }
        }
    }

    #[must_use]
    pub fn finish(self) -> CandidateSet {
        self.set
    }
}

/// Deduplicated candidates of all routes, in pair order, for verification.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CandidateSet {
    pairs: BTreeSet<Pair>,
    offset_hints: BTreeMap<Pair, i64>,
    per_route: [usize; Route::COUNT],
}

impl CandidateSet {
    /// The candidate pairs (canonical, sorted, unique).
    #[must_use]
    pub fn pairs(&self) -> &BTreeSet<Pair> {
        &self.pairs
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// Offset hint for a canonical pair, if any route gave one.
    #[must_use]
    pub fn offset_hint_ms(&self, pair: Pair) -> Option<i64> {
        self.offset_hints.get(&pair).copied()
    }

    /// Pairs a route contributed after its cap (before cross-route dedupe).
    #[must_use]
    pub fn route_count(&self, route: Route) -> usize {
        self.per_route[route.index()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(list: &[(i64, i64)]) -> BTreeSet<Pair> {
        list.iter().map(|&(a, b)| (FileId(a), FileId(b))).collect()
    }

    #[test]
    fn single_route_batch_passes_through_unchanged() {
        let mut union = CandidateUnion::new(RouteCaps::uncapped());
        let batch = pairs(&[(1, 2), (1, 3), (4, 9)]);
        union.add_route(Route::PhashWhole, batch.clone());
        let set = union.finish();
        assert_eq!(set.pairs(), &batch);
        assert_eq!(set.route_count(Route::PhashWhole), 3);
        assert_eq!(set.offset_hint_ms((FileId(1), FileId(2))), None);
    }

    #[test]
    fn batches_and_single_candidates_are_deduplicated() {
        let mut union = CandidateUnion::new(RouteCaps::uncapped());
        union.add_route(Route::PhashWhole, pairs(&[(1, 2), (3, 4)]));
        union.add_route(Route::PhashWhole, pairs(&[(1, 2), (5, 6)]));
        union.extend([
            Candidate {
                a: FileId(4),
                b: FileId(3),
                offset_hint_ms: Some(1_000),
                score: None,
                route: Route::PhashWhole,
            },
            Candidate {
                a: FileId(7),
                b: FileId(7),
                offset_hint_ms: None,
                score: None,
                route: Route::PhashWhole,
            },
        ]);
        let set = union.finish();
        assert_eq!(set.pairs(), &pairs(&[(1, 2), (3, 4), (5, 6)]));
        // Swapping the pair flips the offset hint.
        assert_eq!(set.offset_hint_ms((FileId(3), FileId(4))), Some(-1_000));
    }

    #[test]
    fn cap_keeps_the_first_pairs_in_pair_order() {
        let caps = RouteCaps::uncapped().with_cap(Route::PhashWhole, 2);
        let mut union = CandidateUnion::new(caps);
        union.add_route(Route::PhashWhole, pairs(&[(5, 6), (1, 2), (3, 4)]));
        let set = union.finish();
        assert_eq!(set.pairs(), &pairs(&[(1, 2), (3, 4)]));
        assert_eq!(set.route_count(Route::PhashWhole), 2);

        let mut union = CandidateUnion::new(caps);
        union.extend((0..5).map(|i| Candidate {
            a: FileId(i),
            b: FileId(i + 10),
            offset_hint_ms: None,
            score: None,
            route: Route::PhashWhole,
        }));
        assert_eq!(union.finish().len(), 2);
    }

    #[test]
    fn learned_route_cap_is_independent_and_dedupes_with_phash() {
        let caps = RouteCaps::uncapped().with_cap(Route::Learned, 2);
        let mut union = CandidateUnion::new(caps);
        union.add_route(Route::PhashWhole, pairs(&[(1, 2), (3, 4), (5, 6)]));
        union.extend((0..4).map(|i| Candidate {
            a: FileId(2 * i + 2),
            b: FileId(2 * i + 1),
            offset_hint_ms: Some(4_000),
            score: None,
            route: Route::Learned,
        }));
        let set = union.finish();
        // Learned kept (1,2) and (3,4) (both already from pHash); the pHash route is uncapped.
        assert_eq!(set.pairs(), &pairs(&[(1, 2), (3, 4), (5, 6)]));
        assert_eq!(set.route_count(Route::Learned), 2);
        assert_eq!(set.route_count(Route::PhashWhole), 3);
        assert_eq!(set.offset_hint_ms((FileId(1), FileId(2))), Some(-4_000));
    }

    #[test]
    fn audio_route_has_an_independent_cap_and_hint() {
        let mut union = CandidateUnion::new(RouteCaps::uncapped().with_cap(Route::Audio, 1));
        union.extend([
            Candidate {
                a: FileId(2),
                b: FileId(1),
                offset_hint_ms: Some(-250),
                score: Some(5.0),
                route: Route::Audio,
            },
            Candidate {
                a: FileId(3),
                b: FileId(4),
                offset_hint_ms: Some(500),
                score: Some(4.0),
                route: Route::Audio,
            },
        ]);
        let set = union.finish();
        assert_eq!(set.route_count(Route::Audio), 1);
        assert_eq!(set.offset_hint_ms((FileId(1), FileId(2))), Some(250));
        assert!(!set.pairs().contains(&(FileId(3), FileId(4))));
    }
}
