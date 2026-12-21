use std::collections::HashMap;

use super::Posting;

const PHASH_BITS: u32 = 64;

/// 조각 하나: 시작 비트, 비트 수, 찾을 반경.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Chunk {
    start: u32,
    bits: u32,
    radius: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct MultiIndexHash {
    chunks: Vec<Chunk>,
    buckets: Vec<HashMap<u64, Vec<Posting>>>,
}

impl MultiIndexHash {
    /// 64비트를 `chunks`개(1~64)로 나누고(남는 비트는 앞 조각에 하나씩) 조각마다 반경을 정한다. 거리
    /// `max_distance` 안의 쌍을 놓치지 않으려면 모든 조각에서 빠질 최소 거리 Σ(반경+1)이 `max_distance`보다
    /// 커야 하므로 반경 합을 `max_distance - chunks + 1`로 두고 넓은 조각부터 하나씩 더 준다. 예: 거리 10,
    /// 3조각 → 22·21·21비트에 반경 3·3·2(4+4+3 = 11), 4조각 → 16비트 넷에 반경 2·2·2·1(3+3+3+2 = 11).
    pub(crate) fn new(chunks: u32, max_distance: u32) -> Self {
        let n = chunks.clamp(1, PHASH_BITS);
        let (base_bits, extra_bits) = (PHASH_BITS / n, PHASH_BITS % n);
        let total_radius = max_distance.min(PHASH_BITS).saturating_sub(n - 1);
        let (base_r, extra_r) = (total_radius / n, total_radius % n);
        let mut start = 0;
        let chunks = (0..n)
            .map(|i| {
                let bits = base_bits + u32::from(i < extra_bits);
                let chunk = Chunk {
                    start,
                    bits,
                    radius: (base_r + u32::from(i < extra_r)).min(bits),
                };
                start += bits;
                chunk
            })
            .collect::<Vec<_>>();
        Self {
            buckets: vec![HashMap::new(); chunks.len()],
            chunks,
        }
    }

    #[cfg(test)]
    pub(crate) fn chunks(&self) -> u32 {
        u32::try_from(self.chunks.len()).unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn radii(&self) -> Vec<u32> {
        self.chunks.iter().map(|c| c.radius).collect()
    }

    pub(crate) fn insert(&mut self, phash: u64, posting: Posting) {
        if phash == 0 {
            return;
        }
        for (chunk, bucket) in self.chunks.iter().zip(self.buckets.iter_mut()) {
            bucket.entry(chunk.value(phash)).or_default().push(posting);
        }
    }

    pub(crate) fn remove(&mut self, phash: u64, file_id: dupesift_core::types::FileId) {
        if phash == 0 {
            return;
        }
        for (chunk, bucket) in self.chunks.iter().zip(self.buckets.iter_mut()) {
            let value = chunk.value(phash);
            if let Some(list) = bucket.get_mut(&value) {
                list.retain(|p| p.file_id != file_id);
                if list.is_empty() {
                    bucket.remove(&value);
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn post_keys(&self, phash: u64) -> Vec<(u32, u64)> {
        if phash == 0 {
            return Vec::new();
        }
        (0u32..)
            .zip(&self.chunks)
            .map(|(c, chunk)| (c, chunk.value(phash)))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn query_keys(&self, phash: u64) -> Vec<(u32, Vec<u64>)> {
        if phash == 0 {
            return Vec::new();
        }
        (0u32..)
            .zip(&self.chunks)
            .map(|(c, chunk)| {
                let mut keys = Vec::new();
                hamming_ball(chunk.value(phash), chunk.bits, chunk.radius, &mut keys);
                (c, keys)
            })
            .collect()
    }

    pub(crate) fn candidates(&self, phash: u64) -> Vec<Posting> {
        if phash == 0 {
            return Vec::new();
        }
        let mut candidates = Vec::with_capacity(32);
        let mut keys: Vec<u64> = Vec::new();
        for (chunk, bucket) in self.chunks.iter().zip(&self.buckets) {
            hamming_ball(chunk.value(phash), chunk.bits, chunk.radius, &mut keys);
            for key in &keys {
                if let Some(list) = bucket.get(key) {
                    candidates.extend(list.iter().copied());
                }
            }
        }
        candidates.sort_unstable();
        candidates.dedup();
        candidates
    }
}

impl Chunk {
    fn value(self, phash: u64) -> u64 {
        let mask = if self.bits >= PHASH_BITS {
            u64::MAX
        } else {
            (1u64 << self.bits) - 1
        };
        (phash >> self.start) & mask
    }
}

fn hamming_ball(value: u64, width: u32, radius: u32, out: &mut Vec<u64>) {
    out.clear();
    out.push(value);
    if radius == 0 {
        return;
    }
    let width = width.min(PHASH_BITS) as usize;
    let mut combo: Vec<usize> = Vec::new();
    for k in 1..=radius as usize {
        combinations(width, k, 0, &mut combo, &mut |bits| {
            let mut v = value;
            for &b in bits {
                v ^= 1u64 << b;
            }
            out.push(v);
        });
    }
}

fn combinations(
    width: usize,
    k: usize,
    start: usize,
    combo: &mut Vec<usize>,
    emit: &mut impl FnMut(&[usize]),
) {
    if combo.len() == k {
        emit(combo);
        return;
    }
    let need = k - combo.len();
    let mut i = start;
    while i + need <= width {
        combo.push(i);
        combinations(width, k, i + 1, combo, emit);
        combo.pop();
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use dupesift_core::types::FileId;
    use dupesift_fingerprint::hamming_distance;

    fn splitmix64(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn posting(id: i64, idx: usize) -> Posting {
        Posting {
            file_id: FileId(id),
            scene_index: idx,
        }
    }

    #[test]
    fn radii_are_the_smallest_exact_split() {
        // 모든 조각에서 빠질 최소 거리 Σ(반경+1)이 상한보다 1 크다.
        for (chunks, distance, want) in [
            (3, 10, vec![3, 3, 2]),
            (4, 10, vec![2, 2, 2, 1]),
            (4, 6, vec![1, 1, 1, 0]),
            (3, 6, vec![2, 1, 1]),
        ] {
            let mih = MultiIndexHash::new(chunks, distance);
            assert_eq!(mih.radii(), want, "{chunks} chunks, distance {distance}");
            assert_eq!(mih.radii().iter().map(|r| r + 1).sum::<u32>(), distance + 1);
        }
    }

    #[test]
    fn chunk_widths_cover_all_64_bits() {
        let mih = MultiIndexHash::new(3, 10);
        assert_eq!(
            mih.chunks.iter().map(|c| c.bits).collect::<Vec<_>>(),
            vec![22, 21, 21]
        );
        assert_eq!(MultiIndexHash::new(0, 6).chunks(), 1);
        assert_eq!(MultiIndexHash::new(100, 6).chunks(), 64);
    }

    #[test]
    fn hamming_ball_radius_one_is_value_plus_single_flips() {
        let mut out = Vec::new();
        hamming_ball(0b0000, 4, 1, &mut out);
        out.sort_unstable();
        assert_eq!(out, vec![0b0000, 0b0001, 0b0010, 0b0100, 0b1000]);
    }

    #[test]
    fn hamming_ball_radius_two_includes_all_pairs() {
        let mut out = Vec::new();
        hamming_ball(0, 4, 2, &mut out);
        out.sort_unstable();
        out.dedup();
        assert_eq!(out.len(), 11);
    }

    #[test]
    fn exact_match_is_always_a_candidate() {
        let mut mih = MultiIndexHash::new(4, 6);
        let h = 0xDEAD_BEEF_1234_5678;
        mih.insert(h, posting(1, 0));
        let got = mih.candidates(h);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].file_id, FileId(1));
    }

    #[test]
    fn within_distance_pairs_are_recall_complete_vs_brute_force() {
        for (mih_chunks, max_distance) in [(4, 6), (3, 10), (4, 10)] {
            recall_complete(mih_chunks, max_distance);
        }
    }

    fn recall_complete(mih_chunks: u32, max_distance: u32) {
        let mut state = 0x5151_2727_9393_0101u64;
        let mut hashes: Vec<u64> = Vec::new();
        let mut mih = MultiIndexHash::new(mih_chunks, max_distance);
        for i in 0..4000i64 {
            let h = splitmix64(&mut state);
            hashes.push(h);
            mih.insert(h, posting(i, 0));
        }

        for q in 0..2000usize {
            let query = if q % 2 == 0 {
                splitmix64(&mut state)
            } else {
                let base = hashes[q % hashes.len()];
                let flips = u32::try_from(splitmix64(&mut state) % u64::from(max_distance + 1))
                    .unwrap_or(0);
                flip_random_bits(base, flips, &mut state)
            };
            let candidates: BTreeSet<i64> = mih
                .candidates(query)
                .into_iter()
                .map(|p| p.file_id.0)
                .collect();
            for (i, &h) in hashes.iter().enumerate() {
                if hamming_distance(query, h) <= max_distance {
                    assert!(
                        candidates.contains(&i64::try_from(i).unwrap()),
                        "MIH missed a within-{max_distance} pair: query={query:x} hash={h:x}",
                    );
                }
            }
        }
    }

    #[test]
    fn db_resident_keys_reproduce_the_in_memory_candidate_set() {
        let max_distance = 6;
        let mih_chunks = 4;
        let mut state = 0xABCD_1234_5678_9999u64;
        let mut mih = MultiIndexHash::new(mih_chunks, max_distance);

        let mut table: HashMap<(u32, u64), BTreeSet<i64>> = HashMap::new();
        let mut hashes: Vec<u64> = Vec::new();
        for i in 0..1500i64 {
            let h = splitmix64(&mut state);
            hashes.push(h);
            mih.insert(h, posting(i, 0));
            for (chunk, slice) in mih.post_keys(h) {
                table.entry((chunk, slice)).or_default().insert(i);
            }
        }

        for q in 0..800usize {
            let query = if q % 2 == 0 {
                splitmix64(&mut state)
            } else {
                let base = hashes[q % hashes.len()];
                let flips = u32::try_from(splitmix64(&mut state) % u64::from(max_distance + 1))
                    .unwrap_or(0);
                flip_random_bits(base, flips, &mut state)
            };

            let in_mem: BTreeSet<i64> = mih
                .candidates(query)
                .into_iter()
                .map(|p| p.file_id.0)
                .collect();

            let mut db_side: BTreeSet<i64> = BTreeSet::new();
            for (chunk, keys) in mih.query_keys(query) {
                for key in keys {
                    if let Some(ids) = table.get(&(chunk, key)) {
                        db_side.extend(ids.iter().copied());
                    }
                }
            }
            assert_eq!(
                in_mem, db_side,
                "DB-resident keys must yield the same candidate files as candidates()",
            );
        }
    }

    #[test]
    fn post_keys_and_query_keys_skip_the_zero_hash() {
        let mih = MultiIndexHash::new(4, 6);
        assert!(mih.post_keys(0).is_empty());
        assert!(mih.query_keys(0).is_empty());
        assert_eq!(mih.post_keys(0xDEAD_BEEF_1234_5678).len(), 4);
    }

    #[test]
    fn remove_drops_every_posting_of_a_file() {
        let mut mih = MultiIndexHash::new(4, 6);
        let h1 = 0x1111_2222_3333_4444;
        let h2 = 0x1111_2222_3333_4445;
        mih.insert(h1, posting(1, 0));
        mih.insert(h2, posting(2, 0));
        mih.remove(h1, FileId(1));
        let got = mih.candidates(h1);
        assert!(
            got.iter().all(|p| p.file_id != FileId(1)),
            "file 1's postings are gone",
        );
        assert!(mih.candidates(h2).iter().any(|p| p.file_id == FileId(2)));
    }

    #[test]
    fn zero_hash_is_never_posted_or_queried() {
        let mut mih = MultiIndexHash::new(4, 6);
        mih.insert(0, posting(1, 0));
        assert!(mih.candidates(0).is_empty(), "all-zero is uninformative");
    }

    fn flip_random_bits(h: u64, n: u32, state: &mut u64) -> u64 {
        let mut out = h;
        let mut chosen: BTreeSet<u32> = BTreeSet::new();
        while u32::try_from(chosen.len()).unwrap_or(u32::MAX) < n {
            let bit = u32::try_from(splitmix64(state) % 64).unwrap_or(0);
            chosen.insert(bit);
        }
        for b in chosen {
            out ^= 1u64 << b;
        }
        out
    }
}
