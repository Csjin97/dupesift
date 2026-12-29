//! Bounded Chromaprint sidecar support for the precise scan's optional audio route.
use std::collections::{BTreeMap, BTreeSet, HashMap};

use dupesift_core::types::FileId;

use crate::candidate::{Candidate, Route};

pub const PROFILE: &str = "chromaprint-aud3-route-v3/index-stride32-query-all-bands4x24-maxpost256-votes3/min24-sim800-search32/visual0.63";
pub const SAMPLE_RATE: u64 = 11_025;
pub const HOP_SAMPLES: u64 = 1_365;
pub const DELAY_SAMPLES: u64 = 19 * HOP_SAMPLES + 2_731;
pub const MAX_WORDS: usize = 60_000;
const ROUTE_STRIDE_WORDS: usize = 32;
/// Keys are 24-bit windows of the 32-bit word starting at each byte (wrapping around), one
/// namespace per band. A one-bit difference leaves at least one window intact. One-byte keys left
/// 256 buckets per band, so past ~65,536 sampled words per band (~72 h of library audio) every
/// bucket exceeded `ROUTE_MAX_POSTING` and the route returned nothing. 16-bit windows were too
/// loose once every word queries: two unrelated 2 h files met at random ~14k times (24-bit: ~107,
/// spread over ~30k offset buckets).
const ROUTE_BANDS: u32 = 4;
/// Longest index posting list kept (a key shared by this many samples carries no evidence).
const ROUTE_MAX_POSTING: usize = 256;
const ROUTE_OFFSET_BUCKET_MS: i64 = 500;
/// Votes one offset bucket needs. A true copy puts one or more votes per sample in its bucket
/// from each side (overlap of ~64 words already gives 4); random 24-bit hits between two 2 h files
/// reach 3 in one bucket with probability ~2e-4 (Poisson estimate).
const ROUTE_MIN_VOTES: usize = 3;
const BOOST_MIN_WORDS: usize = 24;
const BOOST_SIMILARITY_X1000: u32 = 800;
/// Half-width of the audio alignment search around a level-1 offset hint (32 words ~ 3.94 s,
/// covering the 4 s level-1 window hop grid).
const BOOST_SEARCH_WORDS: i64 = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioFingerprint {
    pub duration_ms: u64,
    pub words: Vec<u32>,
    pub valid: Vec<bool>,
}

/// A completed extraction. NULL in the DB still means pending. Only measured
/// tracks can enter the audio index or provide positive/negative audio windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioSidecar {
    Unavailable,
    Silent,
    Analyzed(AudioFingerprint),
}

impl AudioSidecar {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Unavailable => b"AUD3U".to_vec(),
            Self::Silent => b"AUD3S".to_vec(),
            Self::Analyzed(fp) => fp.encode(),
        }
    }

    #[must_use]
    pub fn decode(blob: &[u8]) -> Option<Self> {
        match blob {
            b"AUD3U" => Some(Self::Unavailable),
            b"AUD3S" => Some(Self::Silent),
            _ => AudioFingerprint::decode(blob).map(Self::Analyzed),
        }
    }
}

impl AudioFingerprint {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        assert_eq!(self.words.len(), self.valid.len());
        let mut out = b"AUD3A".to_vec();
        out.extend_from_slice(&self.duration_ms.to_le_bytes());
        out.extend_from_slice(
            &u32::try_from(self.words.len())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        for (&word, &valid) in self.words.iter().zip(&self.valid) {
            out.extend_from_slice(&word.to_le_bytes());
            out.push(u8::from(valid));
        }
        out
    }

    /// Evidence-only consumers must never see silence or analysis failures as tracks.
    #[must_use]
    pub fn decode(blob: &[u8]) -> Option<Self> {
        let blob = blob.strip_prefix(b"AUD3A")?;
        let duration_ms = u64::from_le_bytes(blob.get(..8)?.try_into().ok()?);
        let count = usize::try_from(u32::from_le_bytes(blob.get(8..12)?.try_into().ok()?)).ok()?;
        if count > MAX_WORDS || blob.len() != 12 + count * 5 {
            return None;
        }
        let expected = duration_ms
            .saturating_mul(SAMPLE_RATE)
            .checked_div(1000)?
            .saturating_sub(DELAY_SAMPLES)
            / HOP_SAMPLES
            + 1;
        if count > 0
            && (u64::try_from(count).ok()?.abs_diff(expected) > 2
                || word_ms(count - 1) > duration_ms)
        {
            return None;
        }
        let mut words = Vec::with_capacity(count);
        let mut valid = Vec::with_capacity(count);
        for chunk in blob[12..].chunks_exact(5) {
            words.push(u32::from_le_bytes(chunk[..4].try_into().ok()?));
            if chunk[4] > 1 {
                return None;
            }
            valid.push(chunk[4] == 1);
        }
        Some(Self {
            duration_ms,
            words,
            valid,
        })
    }
}

#[must_use]
pub fn word_ms(index: usize) -> u64 {
    (u64::try_from(index)
        .unwrap_or(u64::MAX)
        .saturating_mul(HOP_SAMPLES)
        + DELAY_SAMPLES)
        * 1000
        / SAMPLE_RATE
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioEvidence {
    pub offset_ms: i64,
    pub compared: usize,
    pub similarity_x1000: u32,
}

#[must_use]
pub fn route_candidates(files: &[(FileId, AudioFingerprint)]) -> Vec<Candidate> {
    route(files, None)
}

/// [`route_candidates`] of the whole library restricted to pairs with a file in `dirty`, in the same
/// order and with the same scores and hints, without voting the pairs between two other files.
///
/// The index (and its `ROUTE_MAX_POSTING` cut) still covers every file, so a pair's votes do not
/// depend on which files are dirty. Only the query side shrinks: a dirty file queries every
/// occurrence, another file only the dirty files' occurrences. An incremental precise pass with one
/// dirty file spent 8.6-9.7% of its time routing the whole library (11,224 files, 2026-12-08).
#[must_use]
pub fn route_candidates_touching(
    files: &[(FileId, AudioFingerprint)],
    dirty: &BTreeSet<FileId>,
) -> Vec<Candidate> {
    route(files, Some(dirty))
}

/// Bit filter over index keys holding a dirty occurrence (a false hit only costs a posting lookup).
struct KeyFilter(Vec<u64>);

impl KeyFilter {
    const BITS: u32 = 20;

    fn slot(key: u32) -> usize {
        usize::try_from(key.wrapping_mul(0x9E37_79B1) >> (32 - Self::BITS)).unwrap_or(0)
    }

    fn new(keys: impl Iterator<Item = u32>) -> Self {
        let mut bits = vec![0u64; (1 << Self::BITS) / 64];
        for key in keys {
            let slot = Self::slot(key);
            bits[slot / 64] |= 1 << (slot % 64);
        }
        Self(bits)
    }

    fn may_contain(&self, key: u32) -> bool {
        let slot = Self::slot(key);
        self.0[slot / 64] & (1 << (slot % 64)) != 0
    }
}

#[allow(clippy::too_many_lines)]
fn route(files: &[(FileId, AudioFingerprint)], dirty: Option<&BTreeSet<FileId>>) -> Vec<Candidate> {
    #[derive(Clone, Copy)]
    struct Occurrence {
        file: FileId,
        time_ms: u64,
    }
    fn valid_words(fingerprint: &AudioFingerprint) -> impl Iterator<Item = (usize, u32)> + '_ {
        fingerprint
            .words
            .iter()
            .zip(&fingerprint.valid)
            .enumerate()
            .filter(|(_, (_, valid))| **valid)
            .map(|(index, (&word, _))| (index, word))
    }
    let keys = |word: u32| {
        (0..ROUTE_BANDS).map(move |band| (band << 24) | (word.rotate_right(8 * band) & 0x00FF_FFFF))
    };
    // Index: every ROUTE_STRIDE_WORDS-th valid word of each file.
    let mut postings: HashMap<u32, Vec<Occurrence>> = HashMap::new();
    for (file, fingerprint) in files {
        for (index, word) in valid_words(fingerprint).filter(|(i, _)| i % ROUTE_STRIDE_WORDS == 0) {
            for key in keys(word) {
                postings.entry(key).or_default().push(Occurrence {
                    file: *file,
                    time_ms: word_ms(index),
                });
            }
        }
    }
    postings.retain(|_, occurrences| occurrences.len() <= ROUTE_MAX_POSTING);
    let is_dirty = |file: &FileId| dirty.is_none_or(|dirty| dirty.contains(file));
    let dirty_keys = dirty.map(|_| {
        KeyFilter::new(
            postings
                .iter()
                .filter(|(_, occurrences)| occurrences.iter().any(|o| is_dirty(&o.file)))
                .map(|(&key, _)| key),
        )
    });
    // Query: every valid word of each file against the other files' samples, so a copy shifted by
    // any number of words meets the samples. Both files of a pair query each other's samples and
    // both directions add to the same (a, b, offset) vote with offset = time in b - time in a, so
    // the score does not depend on which file has the smaller id. A word pair where both words are
    // samples is counted once from each side.
    let mut votes: BTreeMap<(FileId, FileId, i64), usize> = BTreeMap::new();
    for (file, fingerprint) in files {
        // A dirty querier's pairs all touch a dirty file; another file's pairs only through a dirty
        // occurrence.
        let other_filter = dirty_keys.as_ref().filter(|_| !is_dirty(file));
        for (index, word) in valid_words(fingerprint) {
            let query_ms = i64::try_from(word_ms(index)).unwrap_or(i64::MAX);
            for key in keys(word) {
                if other_filter.is_some_and(|filter| !filter.may_contain(key)) {
                    continue;
                }
                let Some(occurrences) = postings.get(&key) else {
                    continue;
                };
                for occurrence in occurrences
                    .iter()
                    .filter(|o| o.file != *file && (other_filter.is_none() || is_dirty(&o.file)))
                {
                    let indexed_ms = i64::try_from(occurrence.time_ms).unwrap_or(i64::MAX);
                    let (first, second, offset) = if *file < occurrence.file {
                        (*file, occurrence.file, indexed_ms - query_ms)
                    } else {
                        (occurrence.file, *file, query_ms - indexed_ms)
                    };
                    let bucket = offset.div_euclid(ROUTE_OFFSET_BUCKET_MS) * ROUTE_OFFSET_BUCKET_MS;
                    *votes.entry((first, second, bucket)).or_default() += 1;
                }
            }
        }
    }
    let mut candidates = Vec::new();
    for ((a, b, offset_ms), score) in votes {
        if score >= ROUTE_MIN_VOTES {
            candidates.push(Candidate {
                a,
                b,
                offset_hint_ms: Some(offset_ms),
                #[allow(clippy::cast_precision_loss)]
                score: Some(score as f32),
                route: Route::Audio,
            });
        }
    }
    candidates.sort_by(|left, right| {
        (left.a, left.b)
            .cmp(&(right.a, right.b))
            .then_with(|| {
                right
                    .score
                    .unwrap_or(f32::NEG_INFINITY)
                    .total_cmp(&left.score.unwrap_or(f32::NEG_INFINITY))
            })
            .then_with(|| left.offset_hint_ms.cmp(&right.offset_hint_ms))
    });
    candidates.dedup_by(|a, b| a.a == b.a && a.b == b.b);
    candidates.sort_by(|left, right| {
        right
            .score
            .unwrap_or(f32::NEG_INFINITY)
            .total_cmp(&left.score.unwrap_or(f32::NEG_INFINITY))
            .then_with(|| {
                (left.a, left.b, left.offset_hint_ms).cmp(&(right.a, right.b, right.offset_hint_ms))
            })
    });
    candidates
}

#[must_use]
pub fn strong_alignment(
    a: &AudioFingerprint,
    b: &AudioFingerprint,
    offset_hint_ms: Option<i64>,
) -> Option<AudioEvidence> {
    let hint = offset_hint_ms?;
    let hop_ms = i64::try_from(HOP_SAMPLES * 1000 / SAMPLE_RATE).unwrap_or(i64::MAX);
    let mut best = None;
    for shift in -BOOST_SEARCH_WORDS..=BOOST_SEARCH_WORDS {
        let offset_ms = hint.saturating_add(shift.saturating_mul(hop_ms));
        let mut compared = 0_usize;
        let mut equal_bits = 0_u64;
        // j = floor((i * HOP + offset_samples + HOP / 2) / HOP) = i + delta: i * HOP is a multiple
        // of HOP, so the word shift is the same for every i and is computed once per shift.
        let delta = (i128::from(offset_ms) * i128::from(SAMPLE_RATE) / 1000
            + i128::from(HOP_SAMPLES) / 2)
            .div_euclid(i128::from(HOP_SAMPLES));
        for (i, (&word, valid)) in a.words.iter().zip(&a.valid).enumerate() {
            if !valid {
                continue;
            }
            let i_words = i128::try_from(i).unwrap_or(i128::MAX);
            let j = i_words.saturating_add(delta);
            let Ok(j) = usize::try_from(j) else {
                continue;
            };
            let (Some(&other), Some(other_valid)) = (b.words.get(j), b.valid.get(j)) else {
                continue;
            };
            if !other_valid {
                continue;
            }
            compared += 1;
            equal_bits += u64::from(32 - (word ^ other).count_ones());
        }
        if compared < BOOST_MIN_WORDS {
            continue;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_lossless)]
        let similarity_x1000 = (equal_bits * 1000 / (compared as u64 * 32)) as u32;
        if similarity_x1000 >= BOOST_SIMILARITY_X1000
            && best.is_none_or(|best: AudioEvidence| {
                (similarity_x1000, compared) > (best.similarity_x1000, best.compared)
            })
        {
            best = Some(AudioEvidence {
                offset_ms,
                compared,
                similarity_x1000,
            });
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn random_words(seed: u64, count: usize) -> Vec<u32> {
        let mut state = seed;
        (0..count)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                u32::try_from(state & u64::from(u32::MAX)).unwrap()
            })
            .collect()
    }

    fn fingerprint(words: Vec<u32>) -> AudioFingerprint {
        let valid = vec![true; words.len()];
        AudioFingerprint {
            duration_ms: word_ms(words.len().saturating_sub(1)) + HOP_SAMPLES * 1000 / SAMPLE_RATE,
            words,
            valid,
        }
    }

    #[test]
    fn aud3_round_trips_and_rejects_invalid_payloads() {
        for state in [AudioSidecar::Unavailable, AudioSidecar::Silent] {
            let blob = state.encode();
            assert_eq!(AudioSidecar::decode(&blob), Some(state));
            assert!(AudioFingerprint::decode(&blob).is_none());
        }
        assert_eq!(AudioSidecar::decode(b"AUD3Sx"), None);
        assert_eq!(AudioSidecar::decode(b"AUD2"), None);
        let fp = fingerprint(vec![1, 2, 3]);
        assert_eq!(AudioFingerprint::decode(&fp.encode()), Some(fp));
        assert_eq!(AudioFingerprint::decode(b"AUD1"), None);
        let mut broken = fingerprint(vec![1, 2, 3]).encode();
        broken[21] = 2;
        assert_eq!(AudioFingerprint::decode(&broken), None);
    }

    #[test]
    fn route_a_finds_shifted_valid_audio_with_a_canonical_hint() {
        let a = random_words(7, 96);
        let b = a[32..].iter().copied().chain(random_words(9, 32)).collect();
        let found = route_candidates(&[(FileId(9), fingerprint(a)), (FileId(3), fingerprint(b))]);
        let candidate = found
            .iter()
            .find(|candidate| (candidate.a, candidate.b) == (FileId(3), FileId(9)))
            .expect("audio candidate");
        assert_eq!(
            found
                .iter()
                .filter(|candidate| (candidate.a, candidate.b) == (FileId(3), FileId(9)))
                .count(),
            1
        );
        assert!(candidate.offset_hint_ms.is_some());
        assert!(candidate.score.is_some_and(|score| score > 0.0));
    }

    /// 원본(`FileId(1)`)과, 같은 소리를 표본 간격(32단어)의 배수가 아닌 13단어 밀어 재인코딩한
    /// 사본(`FileId(2)`, 단어마다 1비트가 다르다).
    fn shifted_reencoded_pair() -> [(FileId, AudioFingerprint); 2] {
        let original = random_words(77, 2_000);
        let copy = original[13..]
            .iter()
            .zip(random_words(78, 2_000))
            .map(|(&word, noise)| word ^ (1 << (noise % 32)))
            .collect();
        [
            (FileId(1), fingerprint(original)),
            (FileId(2), fingerprint(copy)),
        ]
    }

    fn library(count: i64, words: usize) -> Vec<(FileId, AudioFingerprint)> {
        (0..count)
            .map(|i| {
                (
                    FileId(100 + i),
                    fingerprint(random_words(1_000 + i.unsigned_abs(), words)),
                )
            })
            .collect()
    }

    /// 라이브러리 오디오가 약 72시간(밴드당 표본 65,536개)을 넘어도 키 목록이 상한을 넘지 않아 같은 소리의
    /// 쌍이 후보로 남는다. 1바이트 키(밴드당 256개)는 이 규모에서 모든 목록을 버려 후보가 0이 됐다.
    #[test]
    fn route_keeps_a_true_pair_in_a_library_beyond_seventy_two_hours() {
        // 2시간짜리 무관한 파일 64개(약 132시간, 밴드당 표본 120,000개).
        let mut files = library(64, MAX_WORDS);
        files.extend(shifted_reencoded_pair());
        let found = route_candidates(&files);
        assert!(
            found
                .iter()
                .any(|candidate| (candidate.a, candidate.b) == (FileId(1), FileId(2))),
            "the shared audio must stay a candidate in a large library"
        );
    }

    /// 사본이 표본 간격과 어긋나게 밀려 있어도(양쪽 표본 단어가 서로 맞지 않아도) 후보가 되고, 무관한
    /// 파일끼리는 후보가 되지 않는다.
    #[test]
    fn route_finds_a_copy_off_the_sampling_phase_without_unrelated_pairs() {
        let mut files = library(10, 2_000);
        files.extend(shifted_reencoded_pair());
        let found = route_candidates(&files);
        let pairs: Vec<_> = found
            .iter()
            .map(|candidate| (candidate.a, candidate.b))
            .collect();
        assert_eq!(pairs, vec![(FileId(1), FileId(2))]);
        // 사본의 시각 = 원본 시각 - 13단어(약 1.6초): 힌트는 그 500ms 칸이다.
        let hint = found[0].offset_hint_ms.expect("offset hint");
        let expected = i64::try_from(word_ms(0)).unwrap() - i64::try_from(word_ms(13)).unwrap();
        assert!(
            (hint - expected).abs() < ROUTE_OFFSET_BUCKET_MS,
            "hint {hint} vs {expected}"
        );
    }

    /// The dirty-file route equals the whole-library route filtered to pairs with a dirty file,
    /// including keys cut by `ROUTE_MAX_POSTING` across the whole library: 300 files share one
    /// word at every sampled position, so that key is dropped although no dirty file has 257 of it.
    #[test]
    fn route_touching_dirty_files_equals_the_filtered_library_route() {
        let mut files = library(12, 2_000);
        files.extend(shifted_reencoded_pair());
        let original = random_words(500, 900);
        let copy: Vec<u32> = original[40..].to_vec();
        files.push((FileId(50), fingerprint(original)));
        files.push((FileId(51), fingerprint(copy)));
        for i in 0..300_i64 {
            let mut words = random_words(9_000 + i.unsigned_abs(), 96);
            for word in words.iter_mut().step_by(ROUTE_STRIDE_WORDS) {
                *word = 0xDEAD_BEEF;
            }
            files.push((FileId(1_000 + i), fingerprint(words)));
        }
        files.sort_by_key(|(file, _)| *file);
        let all = route_candidates(&files);
        assert!(all.len() >= 2, "fixture must route true pairs");
        for dirty in [
            vec![],
            vec![FileId(1)],
            vec![FileId(2)],
            vec![FileId(51)],
            vec![FileId(100)],
            vec![FileId(1_000)],
            vec![FileId(2), FileId(50), FileId(1_005)],
        ] {
            let dirty: BTreeSet<FileId> = dirty.into_iter().collect();
            let expected: Vec<Candidate> = all
                .iter()
                .filter(|c| dirty.contains(&c.a) || dirty.contains(&c.b))
                .copied()
                .collect();
            assert_eq!(
                route_candidates_touching(&files, &dirty),
                expected,
                "{dirty:?}"
            );
        }
    }

    #[test]
    fn strong_audio_needs_sustained_evidence_and_tolerates_bad_search_alignment() {
        let words = random_words(11, 96);
        let a = fingerprint(words.clone());
        let mut b_words = words;
        b_words.rotate_left(4);
        let b = fingerprint(b_words);
        let evidence = strong_alignment(&a, &b, Some(0)).expect("sustained aligned audio");
        assert!(evidence.compared >= 24);
        assert!(evidence.similarity_x1000 >= 800);

        let c = fingerprint(random_words(99, 96));
        assert!(strong_alignment(&a, &c, Some(0)).is_none());
        let mut silent = fingerprint(a.words.clone());
        silent.valid.fill(false);
        assert!(strong_alignment(&a, &silent, Some(0)).is_none());
    }

    /// 기준 구현: 단어마다 표본 위치를 계산해 상대 단어를 찾던 이전 `strong_alignment`.
    fn strong_alignment_reference(
        a: &AudioFingerprint,
        b: &AudioFingerprint,
        offset_hint_ms: Option<i64>,
    ) -> Option<AudioEvidence> {
        let hint = offset_hint_ms?;
        let hop_ms = i64::try_from(HOP_SAMPLES * 1000 / SAMPLE_RATE).unwrap_or(i64::MAX);
        let mut best = None;
        for shift in -BOOST_SEARCH_WORDS..=BOOST_SEARCH_WORDS {
            let offset_ms = hint.saturating_add(shift.saturating_mul(hop_ms));
            let mut compared = 0_usize;
            let mut equal_bits = 0_u64;
            for (i, (&word, valid)) in a.words.iter().zip(&a.valid).enumerate() {
                if !valid {
                    continue;
                }
                let i_words = i128::try_from(i).unwrap_or(i128::MAX);
                let b_samples = i_words * i128::from(HOP_SAMPLES)
                    + i128::from(offset_ms) * i128::from(SAMPLE_RATE) / 1000;
                let j =
                    (b_samples + i128::from(HOP_SAMPLES) / 2).div_euclid(i128::from(HOP_SAMPLES));
                let Ok(j) = usize::try_from(j) else {
                    continue;
                };
                let (Some(&other), Some(other_valid)) = (b.words.get(j), b.valid.get(j)) else {
                    continue;
                };
                if !other_valid {
                    continue;
                }
                compared += 1;
                equal_bits += u64::from(32 - (word ^ other).count_ones());
            }
            if compared < BOOST_MIN_WORDS {
                continue;
            }
            let similarity_x1000 =
                u32::try_from(equal_bits * 1000 / (u64::try_from(compared).unwrap() * 32)).unwrap();
            if similarity_x1000 >= BOOST_SIMILARITY_X1000
                && best.is_none_or(|best: AudioEvidence| {
                    (similarity_x1000, compared) > (best.similarity_x1000, best.compared)
                })
            {
                best = Some(AudioEvidence {
                    offset_ms,
                    compared,
                    similarity_x1000,
                });
            }
        }
        best
    }

    /// 단어 shift를 shift마다 한 번 계산해도 이전 단어별 계산과 결과가 같다(음수·홉 배수가 아닌 hint, 무효 단어).
    #[test]
    fn strong_alignment_matches_per_word_position_reference() {
        let words = random_words(23, 200);
        let mut a = fingerprint(words.clone());
        for i in (0..a.valid.len()).step_by(7) {
            a.valid[i] = false;
        }
        let mut b_words = random_words(24, 13);
        b_words.extend_from_slice(&words[..180]);
        for w in b_words.iter_mut().step_by(5) {
            *w ^= 0b1011;
        }
        let mut b = fingerprint(b_words);
        for i in (0..b.valid.len()).step_by(11) {
            b.valid[i] = false;
        }
        let mut found = 0;
        for hint in [
            None,
            Some(0),
            Some(1),
            Some(61),
            Some(62),
            Some(-61),
            Some(-1_000),
            Some(1_600),
            Some(-1_600),
            Some(4_000),
            Some(-30_000),
            Some(30_000),
        ] {
            for (x, y) in [(&a, &b), (&b, &a)] {
                let expected = strong_alignment_reference(x, y, hint);
                assert_eq!(strong_alignment(x, y, hint), expected, "hint {hint:?}");
                found += usize::from(expected.is_some());
            }
        }
        assert!(found > 0, "the fixture must produce some alignments");
    }

    #[test]
    fn strong_audio_finds_alignment_across_level1_window_hop_offset() {
        // Level-1 window hints are quantized to WINDOW_HOP (4 s), so a true offset ~2.5 s away
        // (~20 Chromaprint words at 123 ms/word) must still be found from hint = 0.
        let words = random_words(17, 160);
        let a = fingerprint(words.clone());
        let mut b_words = random_words(18, 20);
        b_words.extend_from_slice(&words[..140]);
        let b = fingerprint(b_words);
        let evidence = strong_alignment(&a, &b, Some(0))
            .expect("audio alignment 20 words (~2.5 s) from a 4 s-quantized hint must be found");
        assert!(evidence.compared >= BOOST_MIN_WORDS);
        assert!(evidence.similarity_x1000 >= BOOST_SIMILARITY_X1000);
    }
}
