use std::collections::{BTreeMap, BTreeSet};

use dupesift_core::types::FileId;

pub type Pair = (FileId, FileId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Route {

    PhashWhole,

    Learned,

    Audio,
}

impl Route {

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

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candidate {
    pub a: FileId,
    pub b: FileId,
    pub offset_hint_ms: Option<i64>,
    pub score: Option<f32>,
    pub route: Route,
}

impl Candidate {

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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RouteCaps {
    caps: [Option<usize>; Route::COUNT],
}

impl RouteCaps {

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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CandidateSet {
    pairs: BTreeSet<Pair>,
    offset_hints: BTreeMap<Pair, i64>,
    per_route: [usize; Route::COUNT],
}

impl CandidateSet {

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

    #[must_use]
    pub fn offset_hint_ms(&self, pair: Pair) -> Option<i64> {
        self.offset_hints.get(&pair).copied()
    }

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
