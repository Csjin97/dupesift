use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::OnceLock;

use dupesift_core::types::FileId;
use dupesift_fingerprint::MirrorHashes;
use rayon::prelude::*;

use super::MATCH_TOLERANCE_MS;
use super::durable::ScenesWithCrops;

const KEY_BITS: u32 = 24;
const TABLES: usize = 32;

const INDEX_STRIDE: usize = 2;

const MIN_VOTES: u32 = 4;

const QUERY_PARTITION_SIZE: usize = 1024;

struct Table([[u32; 256]; 8]);

impl Table {
    fn key(&self, hash: u64) -> u32 {
        hash.to_le_bytes()
            .iter()
            .zip(&self.0)
            .fold(0, |acc, (&byte, lut)| acc | lut[usize::from(byte)])
    }
}

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn tables() -> &'static [Table] {
    static TABLES_CELL: OnceLock<Vec<Table>> = OnceLock::new();
    TABLES_CELL.get_or_init(build_tables)
}

fn build_tables() -> Vec<Table> {
    let mut seed = 0x5EED_0B17_u64;
    (0..TABLES)
        .map(|_| {
            let mut chosen = BTreeSet::new();
            while chosen.len() < KEY_BITS as usize {
                chosen.insert(u32::try_from(splitmix(&mut seed) % 64).unwrap_or(0));
            }
            let mut lut = [[0u32; 256]; 8];
            for (i, &bit) in chosen.iter().enumerate() {
                let (byte, shift) = ((bit / 8) as usize, bit % 8);
                for (value, slot) in lut[byte].iter_mut().enumerate() {
                    if (value >> shift) & 1 == 1 {
                        *slot |= 1 << i;
                    }
                }
            }
            Table(lut)
        })
        .collect()
}

type PairVotes = (HashMap<u64, u32, Packed>, Confirmed);

#[derive(Default, Clone)]
struct Confirmed(Vec<u64>);

impl Confirmed {
    fn contains(&self, key: usize) -> bool {
        self.0
            .get(key / 64)
            .is_some_and(|word| word & (1 << (key % 64)) != 0)
    }

    fn insert(&mut self, key: usize, partition_len: usize) {
        if self.0.is_empty() {
            self.0.resize((2 * partition_len).div_ceil(64), 0);
        }
        self.0[key / 64] |= 1 << (key % 64);
    }

    fn keys(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(index, &word)| {
            let mut remaining = word;
            std::iter::from_fn(move || {
                if remaining == 0 {
                    return None;
                }
                let bit = remaining.trailing_zeros() as usize;
                remaining &= remaining - 1;
                Some(index * 64 + bit)
            })
        })
    }
}

#[derive(Default, Clone, Copy)]
struct PackedHasher(u64);

impl std::hash::Hasher for PackedHasher {
    fn finish(&self) -> u64 {
        let x = self.0.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        x ^ (x >> 32)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(b);
        }
    }

    fn write_u64(&mut self, v: u64) {
        self.0 = v;
    }
}

type Packed = std::hash::BuildHasherDefault<PackedHasher>;

#[allow(clippy::cast_sign_loss)]
fn vote_key(qi: u32, bucket: i64, crossed: bool) -> u64 {
    (u64::from(qi) << 32) | (u64::from(crossed) << 31) | (bucket as u64 & 0x7FFF_FFFF)
}

fn confirm_key(qi: usize, crossed: bool) -> usize {
    (qi << 1) | usize::from(crossed)
}

fn confirm_key_of(vote: u64, first: usize) -> usize {
    let qi = usize::try_from(vote >> 32).unwrap_or(usize::MAX);
    confirm_key(qi - first, (vote >> 31) & 1 != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QueryEntry {
    key_and_flags: u32,
    qi: u32,
    time: i64,
}

impl QueryEntry {
    fn new(key: u32, qi: u32, time: i64, sparse: bool, mirrored: bool) -> Self {

        Self {
            key_and_flags: key
                | (u32::from(sparse) << KEY_BITS)
                | (u32::from(mirrored) << (KEY_BITS + 1)),
            qi,
            time,
        }
    }

    fn key(self) -> u32 {
        self.key_and_flags & ((1 << KEY_BITS) - 1)
    }

    fn sparse(self) -> bool {
        self.key_and_flags & (1 << KEY_BITS) != 0
    }

    fn mirrored(self) -> bool {
        self.key_and_flags & (1 << (KEY_BITS + 1)) != 0
    }
}

type QuerySample = (u64, u32, i64, bool, bool);

type Key = (u32, i64, bool, bool);

type LibFile<'a> = (FileId, &'a ScenesWithCrops, Option<&'a [MirrorHashes]>);

fn vote_weight(q_mirrored: bool, l_mirrored: bool) -> Option<(u32, bool)> {
    match (q_mirrored, l_mirrored) {
        (true, true) => None,
        (false, false) => Some((2, false)),
        _ => Some((1, true)),
    }
}

fn keys(table: &Table, file: &ScenesWithCrops, mirror: Option<&[MirrorHashes]>) -> Vec<Key> {
    let mut out = Vec::new();
    keys_into(table, file, mirror, &mut out);
    out
}

fn keys_into(
    table: &Table,
    file: &ScenesWithCrops,
    mirror: Option<&[MirrorHashes]>,
    out: &mut Vec<Key>,
) {
    out.clear();
    visit_samples(file, mirror, |hash, t, sparse, mirrored| {
        out.push((table.key(hash), t, sparse, mirrored));
    });
}

fn visit_samples(
    (scenes, crops): &ScenesWithCrops,
    mirror: Option<&[MirrorHashes]>,
    mut emit: impl FnMut(u64, i64, bool, bool),
) {
    for (i, scene) in scenes.iter().enumerate() {
        if scene.phash == 0 {
            continue;
        }
        let t = i64::try_from(scene.timestamp_ms).unwrap_or(i64::MAX);
        let sparse = i % INDEX_STRIDE == 0;
        emit(scene.phash, t, sparse, false);
        if let Some(crop) = crops.get(i) {
            for &hash in crop.iter().filter(|&&h| h != 0) {
                emit(hash, t, sparse, false);
            }
        }
    }
    let Some(mirror) = mirror else {
        return;
    };

    let mirror_start = scenes.len() + usize::from(!scenes.len().is_multiple_of(INDEX_STRIDE));
    for (j, (scene, h)) in scenes.iter().zip(mirror).enumerate() {
        if h[0] == 0 {
            continue;
        }
        let t = i64::try_from(scene.timestamp_ms).unwrap_or(i64::MAX);
        let sparse = (mirror_start + j) % INDEX_STRIDE == 0;
        emit(h[0], t, sparse, true);
        for &hash in h[1..].iter().filter(|&&h| h != 0) {
            emit(hash, t, sparse, true);
        }
    }
}

struct QueryTable {
    entries: Vec<QueryEntry>,

    starts: Vec<u32>,
    shift: u32,
}

impl QueryTable {
    fn new(entries: Vec<QueryEntry>) -> Self {
        let mut result = Self {
            entries,
            starts: Vec::new(),
            shift: 0,
        };
        result.rebuild();
        result
    }

    fn rebuild(&mut self) {
        let entries = &mut self.entries;
        entries.par_sort_unstable_by_key(|e| e.key());

        let log = entries.len().next_power_of_two().trailing_zeros();
        let bits = (log + 3).min(20).max(log).clamp(8, KEY_BITS);
        let shift = KEY_BITS - bits;
        self.shift = shift;
        self.starts.clear();
        self.starts.resize((1usize << bits) + 1, 0);
        let starts = &mut self.starts;
        for e in entries.iter() {
            starts[(e.key() >> shift) as usize + 1] += 1;
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
    }

    fn get(&self, k: u32) -> &[QueryEntry] {
        let p = (k >> self.shift) as usize;
        let bucket = &self.entries[self.starts[p] as usize..self.starts[p + 1] as usize];
        let lo = bucket.partition_point(|e| e.key() < k);
        let hi = lo + bucket[lo..].partition_point(|e| e.key() == k);
        &bucket[lo..hi]
    }
}

#[must_use]
pub fn candidate_partners(
    queries: &BTreeSet<FileId>,
    library: &BTreeMap<FileId, ScenesWithCrops>,
) -> BTreeMap<FileId, BTreeSet<FileId>> {
    candidate_partners_partitioned(queries, library, &BTreeMap::new(), QUERY_PARTITION_SIZE).0
}

pub(crate) type MirrorCandidates = (
    BTreeMap<FileId, BTreeSet<FileId>>,
    BTreeSet<(FileId, FileId)>,
);

pub(crate) fn candidate_partners_with_mirrors(
    queries: &BTreeSet<FileId>,
    library: &BTreeMap<FileId, ScenesWithCrops>,
    mirrors: &BTreeMap<FileId, Vec<MirrorHashes>>,
) -> MirrorCandidates {
    if mirrors.values().all(Vec::is_empty) {
        return (candidate_partners(queries, library), BTreeSet::new());
    }

    candidate_partners_partitioned(queries, library, mirrors, QUERY_PARTITION_SIZE)
}

fn candidate_partners_partitioned(
    queries: &BTreeSet<FileId>,
    library: &BTreeMap<FileId, ScenesWithCrops>,
    mirrors: &BTreeMap<FileId, Vec<MirrorHashes>>,
    partition_size: usize,
) -> MirrorCandidates {
    let lib: Vec<LibFile<'_>> = library
        .iter()
        .map(|(id, f)| {
            let mirror = mirrors
                .get(id)
                .filter(|m| m.len() == f.0.len())
                .map(Vec::as_slice);
            (*id, f, mirror)
        })
        .collect();
    let is_query: Vec<bool> = lib.iter().map(|(id, _, _)| queries.contains(id)).collect();
    let mut partners: BTreeMap<FileId, BTreeSet<FileId>> =
        queries.iter().map(|id| (*id, BTreeSet::new())).collect();
    let mut mirror_pairs = BTreeSet::new();

    let mut stats = tracing::enabled!(tracing::Level::DEBUG).then(|| VoteStats::new(lib.len()));
    let mut samples = Vec::<QuerySample>::new();
    let mut q_table = QueryTable::new(Vec::new());

    for first in (0..lib.len()).step_by(partition_size) {
        let end = (first + partition_size).min(lib.len());
        let Some(query_offset) = is_query[first..end].iter().position(|&q| q) else {
            continue;
        };
        let first_query = first + query_offset;
        let single_query = !is_query[first_query + 1..end].iter().any(|&q| q);
        samples.clear();
        for qi in first..end {
            if !single_query && is_query[qi] {
                let (_, file, mirror) = lib[qi];
                let qi = u32::try_from(qi).unwrap_or(u32::MAX);
                visit_samples(file, mirror, |hash, t, sparse, mirrored| {
                    samples.push((hash, qi, t, sparse, mirrored));
                });
            }
        }
        let mut votes: Vec<PairVotes> = vec![PairVotes::default(); lib.len()];
        for (ti, table) in tables().iter().enumerate() {
            let partition = first..end;

            if single_query {
                q_table = single_query_table(table, lib[first_query], first_query);
            } else {
                query_table(table, &samples, &mut q_table);
            }
            let removed_total = stats.as_ref().map(|s| &s.removed);
            votes
                .par_iter_mut()
                .enumerate()
                .for_each_init(Vec::new, |buf, (li, state)| {

                    if is_query[li] && li < first {
                        return;
                    }
                    let removed = vote_file(
                        table,
                        &q_table,
                        (li, lib[li]),
                        &is_query,
                        &partition,
                        state,
                        buf,
                    );
                    if let Some(total) = removed_total {
                        total.fetch_add(removed, std::sync::atomic::Ordering::Relaxed);
                    }
                });
            if let Some(stats) = stats.as_mut() {
                stats.observe(ti, &votes, &q_table);
            }
        }
        for (li, (local, confirmed)) in votes.iter().enumerate() {
            if let Some(stats) = stats.as_mut() {
                stats.lengths[li] = stats.lengths[li].max(local.len());
                stats.capacities[li] = stats.capacities[li].max(local.capacity());
            }
            for key in confirmed.keys() {
                let (qi, crossed) = (key >> 1, key & 1 == 1);
                let (q, l) = (lib[first + qi].0, lib[li].0);
                if crossed {
                    mirror_pairs.insert((q.min(l), q.max(l)));
                }
                partners.entry(q).or_default().insert(l);
                if is_query[li] {
                    partners.entry(l).or_default().insert(q);
                }
            }
        }
    }
    if let Some(stats) = stats {
        stats.log(partition_size);
    }
    (partners, mirror_pairs)
}

fn query_table(table: &Table, samples: &[QuerySample], out: &mut QueryTable) {
    samples
        .par_iter()
        .map(|&(hash, qi, t, sparse, mirrored)| {
            QueryEntry::new(table.key(hash), qi, t, sparse, mirrored)
        })
        .collect_into_vec(&mut out.entries);
    out.rebuild();
}

fn single_query_table(table: &Table, (_, file, mirror): LibFile<'_>, qi: usize) -> QueryTable {
    let qi = u32::try_from(qi).unwrap_or(u32::MAX);
    QueryTable::new(
        keys(table, file, mirror)
            .into_iter()
            .map(|(k, t, s, m)| QueryEntry::new(k, qi, t, s, m))
            .collect(),
    )
}

fn vote_file(
    table: &Table,
    q_table: &QueryTable,
    (li, (_, file, mirror)): (usize, LibFile<'_>),
    is_query: &[bool],
    partition: &std::ops::Range<usize>,
    (local, confirmed): &mut PairVotes,
    buf: &mut Vec<Key>,
) -> usize {
    keys_into(table, file, mirror, buf);
    let mut newly_confirmed = false;
    for &(k, tl, l_sparse, l_mirrored) in buf.iter() {
        for &entry in q_table.get(k) {
            let (qi, tq, q_sparse, q_mirrored) =
                (entry.qi, entry.time, entry.sparse(), entry.mirrored());
            let qi_usize = qi as usize;
            if qi_usize == li || (is_query[li] && li < qi_usize) {
                continue;
            }
            let Some((weight, crossed)) = vote_weight(q_mirrored, l_mirrored) else {
                continue;
            };
            let n = weight * (u32::from(l_sparse) + u32::from(q_sparse));
            if n > 0 {
                let key = confirm_key(qi_usize - partition.start, crossed);
                if confirmed.contains(key) {
                    continue;
                }

                let offset = if li > qi_usize { tl - tq } else { tq - tl };
                let count = local
                    .entry(vote_key(qi, offset.div_euclid(MATCH_TOLERANCE_MS), crossed))
                    .or_default();
                *count += n;
                if *count >= 2 * MIN_VOTES {
                    confirmed.insert(key, partition.len());
                    newly_confirmed = true;
                }
            }
        }
    }

    if newly_confirmed {
        let before = local.len();
        local.retain(|&key, _| !confirmed.contains(confirm_key_of(key, partition.start)));
        return before - local.len();
    }
    0
}

#[derive(Default)]
struct VoteStats {
    removed: std::sync::atomic::AtomicUsize,
    peak_len: usize,
    peak_capacity: usize,
    max_key_run: usize,
    table_sizes: Vec<(usize, usize)>,
    lengths: Vec<usize>,
    capacities: Vec<usize>,
}

impl VoteStats {
    fn new(files: usize) -> Self {
        Self {
            table_sizes: vec![(0, 0); TABLES],
            lengths: vec![0; files],
            capacities: vec![0; files],
            ..Self::default()
        }
    }

    fn observe(&mut self, ti: usize, votes: &[PairVotes], q_table: &QueryTable) {
        let len: usize = votes.iter().map(|(v, _)| v.len()).sum();
        let capacity: usize = votes.iter().map(|(v, _)| v.capacity()).sum();
        self.peak_len = self.peak_len.max(len);
        self.peak_capacity = self.peak_capacity.max(capacity);
        self.table_sizes[ti].0 = self.table_sizes[ti].0.max(len);
        self.table_sizes[ti].1 = self.table_sizes[ti].1.max(capacity);
        self.max_key_run = self.max_key_run.max(
            q_table
                .entries
                .chunk_by(|a, b| a.key() == b.key())
                .map(<[QueryEntry]>::len)
                .max()
                .unwrap_or(0),
        );
    }

    fn log(mut self, partition_size: usize) {
        self.lengths.sort_unstable();
        self.capacities.sort_unstable();
        let quantile = |v: &[usize], pct: usize| {
            v.get(v.len().saturating_sub(1) * pct / 100)
                .copied()
                .unwrap_or(0)
        };
        tracing::debug!(files = self.lengths.len(), partition_size,
            peak_len = self.peak_len, peak_capacity = self.peak_capacity,
            len_p50 = quantile(&self.lengths, 50), len_p95 = quantile(&self.lengths, 95), len_max = quantile(&self.lengths, 100),
            capacity_p50 = quantile(&self.capacities, 50), capacity_p95 = quantile(&self.capacities, 95), capacity_max = quantile(&self.capacities, 100),
            removed = self.removed.load(std::sync::atomic::Ordering::Relaxed), max_key_run = self.max_key_run,
            table_sizes = ?self.table_sizes, "partial LSH vote working set");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dupesift_fingerprint::tier2::SceneHash;
    use std::collections::HashSet;

    fn file(seed: u64, n: usize, flip: u32) -> ScenesWithCrops {
        let mut state = seed;
        let scenes = (0..n)
            .map(|i| SceneHash {
                timestamp_ms: 2_500 * i as u64,
                phash: splitmix(&mut state) ^ ((1u64 << flip) - 1),
            })
            .collect();
        (scenes, Vec::new())
    }

    fn augmented_reference(
        (scenes, crops): &ScenesWithCrops,
        mirror: Option<&[MirrorHashes]>,
    ) -> (ScenesWithCrops, usize) {
        let mut all_scenes = scenes.clone();
        let mut all_crops = crops.clone();
        let Some(mirror) = mirror else {
            return ((all_scenes, all_crops), usize::MAX);
        };
        all_crops.resize(scenes.len(), [0; 2]);
        if !all_scenes.len().is_multiple_of(INDEX_STRIDE) {
            all_scenes.push(SceneHash {
                timestamp_ms: 0,
                phash: 0,
            });
            all_crops.push([0; 2]);
        }
        let mirror_start = all_scenes.len();
        for (scene, h) in scenes.iter().zip(mirror) {
            all_scenes.push(SceneHash {
                timestamp_ms: scene.timestamp_ms,
                phash: h[0],
            });
            all_crops.push([h[1], h[2]]);
        }
        ((all_scenes, all_crops), mirror_start)
    }

    fn reference_samples(
        (scenes, crops): &ScenesWithCrops,
        mirror_start: usize,
    ) -> Vec<(u64, i64, bool, bool)> {
        let mut out = Vec::new();
        for (i, scene) in scenes.iter().enumerate() {
            if scene.phash == 0 {
                continue;
            }
            let t = i64::try_from(scene.timestamp_ms).unwrap_or(i64::MAX);
            let (sparse, mirrored) = (i % INDEX_STRIDE == 0, i >= mirror_start);
            out.push((scene.phash, t, sparse, mirrored));
            if let Some(crop) = crops.get(i) {
                for &hash in crop.iter().filter(|&&h| h != 0) {
                    out.push((hash, t, sparse, mirrored));
                }
            }
        }
        out
    }

    #[test]
    fn mirror_samples_match_the_augmented_layout() {
        for n in [0usize, 1, 2, 16, 17, 33] {
            let mut f = file(29 + n as u64, n, 0);
            if n > 3 {
                f.0[3].phash = 0;
            }
            let mirror: Vec<MirrorHashes> =
                f.0.iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let m = if i % 5 == 1 {
                            0
                        } else {
                            s.phash.rotate_left(9)
                        };
                        [m, if i % 3 == 0 { 0 } else { m ^ 11 }, m ^ 13]
                    })
                    .collect();
            for crop_len in [0, n / 2, n, n + 3] {
                f.1 = (0..crop_len)
                    .map(|i| [i as u64 * 31 + 1, if i % 2 == 0 { 0 } else { 77 }])
                    .collect();
                for m in [None, Some(mirror.as_slice())] {
                    let (aug, mirror_start) = augmented_reference(&f, m);
                    let expected = reference_samples(&aug, mirror_start);
                    let mut actual = Vec::new();
                    visit_samples(&f, m, |h, t, s, mi| actual.push((h, t, s, mi)));
                    assert_eq!(
                        actual,
                        expected,
                        "n {n} crops {crop_len} mirror {}",
                        m.is_some()
                    );
                    let table = &tables()[1];
                    let want: Vec<Key> = expected
                        .iter()
                        .map(|&(h, t, s, mi)| (table.key(h), t, s, mi))
                        .collect();
                    assert_eq!(keys(table, &f, m), want);
                }
            }
        }
    }

    #[test]
    fn key_extraction_matches_bit_by_bit_picking() {
        let table = &tables()[0];
        let hash = 0xDEAD_BEEF_0123_4567_u64;
        let key = table.key(hash);
        assert!(key < 1 << KEY_BITS);
        assert_eq!(table.key(0), 0);
        assert_eq!(table.key(u64::MAX).count_ones(), KEY_BITS);
    }

    #[test]
    fn reused_query_table_matches_original_construction() {
        let mut f = file(17, 33, 0);
        f.0[3].phash = 0;
        f.0[7].timestamp_ms = u64::MAX;
        f.1 = f.0.iter().map(|s| [s.phash ^ 7, 0]).collect();
        let mirror: Vec<MirrorHashes> =
            f.0.iter()
                .map(|s| [s.phash.rotate_left(5), s.phash ^ 3, 0])
                .collect();
        let (aug, mirror_start) = augmented_reference(&f, Some(&mirror));
        let mut samples = Vec::new();
        visit_samples(&f, Some(&mirror), |h, t, s, m| {
            samples.push((h, 5, t, s, m));
        });
        let mut actual = QueryTable::new(Vec::new());
        for table in tables() {
            let mut original = Vec::new();
            for (i, scene) in aug.0.iter().enumerate() {
                if scene.phash == 0 {
                    continue;
                }
                let t = i64::try_from(scene.timestamp_ms).unwrap_or(i64::MAX);
                for hash in std::iter::once(scene.phash).chain(aug.1[i]) {
                    if hash != 0 {
                        original.push(QueryEntry::new(
                            table.key(hash),
                            5,
                            t,
                            i % INDEX_STRIDE == 0,
                            i >= mirror_start,
                        ));
                    }
                }
            }
            for size in [samples.len(), 1, 0, samples.len()] {
                query_table(table, &samples[..size], &mut actual);
                let expected = QueryTable::new(original[..size].to_vec());
                assert_eq!(actual.starts, expected.starts);
                assert_eq!(actual.shift, expected.shift);
                assert_eq!(actual.entries, expected.entries);
            }
            let direct = single_query_table(table, (FileId(5), &f, Some(&mirror)), 5);
            let expected = QueryTable::new(original);
            assert_eq!(direct.starts, expected.starts);
            assert_eq!(direct.shift, expected.shift);
            assert_eq!(direct.entries, expected.entries);
        }
    }

    #[test]
    fn compact_query_entry_preserves_key_position_time_and_flags() {
        assert_eq!(std::mem::size_of::<QueryEntry>(), 16);
        for key in [0, 1, (1 << KEY_BITS) - 1] {
            for qi in [0, u32::MAX] {
                for time in [i64::MIN, 0, i64::MAX] {
                    for sparse in [false, true] {
                        for mirrored in [false, true] {
                            let entry = QueryEntry::new(key, qi, time, sparse, mirrored);
                            assert_eq!(entry.key(), key);
                            assert_eq!(entry.qi, qi);
                            assert_eq!(entry.time, time);
                            assert_eq!(entry.sparse(), sparse);
                            assert_eq!(entry.mirrored(), mirrored);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn query_table_returns_exactly_the_entries_of_a_key() {
        let mut state = 7;

        let mut keys: Vec<u32> = (0..600)
            .map(|_| (splitmix(&mut state) % 97) as u32 * 172_961)
            .collect();
        keys.extend([0, (1 << KEY_BITS) - 1]);
        let entries: Vec<QueryEntry> = keys
            .iter()
            .zip(0u32..)
            .map(|(&k, i)| QueryEntry::new(k, i, 0, i % 2 == 0, i % 3 == 0))
            .collect();
        for size in [0, 1, 300, entries.len()] {
            let table = QueryTable::new(entries[..size].to_vec());
            for k in keys
                .iter()
                .copied()
                .chain([1, 172_962, (1 << KEY_BITS) - 2])
            {
                let mut got: Vec<u32> = table.get(k).iter().map(|e| e.qi).collect();
                got.sort_unstable();
                let want: Vec<u32> = entries[..size]
                    .iter()
                    .filter(|e| e.key() == k)
                    .map(|e| e.qi)
                    .collect();
                assert_eq!(got, want, "key {k} with {size} entries");
            }
        }
    }

    #[test]
    fn many_copies_of_a_source_keep_its_clip_as_a_candidate() {
        let source = file(7, 60, 0);
        for copies in [31usize, 32, 33, 64] {
            let mut library = BTreeMap::from([(FileId(1), source.clone())]);
            for c in 0..copies {

                let copy = source.clone();
                library.insert(FileId(10 + i64::try_from(c).unwrap_or(0)), copy);
            }
            let clip: ScenesWithCrops = (
                source.0[20..32]
                    .iter()
                    .enumerate()
                    .map(|(i, s)| SceneHash {
                        timestamp_ms: 2_500 * i as u64,
                        phash: s.phash ^ 0b101,
                    })
                    .collect(),
                Vec::new(),
            );
            library.insert(FileId(1_000), clip);
            let partners = candidate_partners(&BTreeSet::from([FileId(1_000)]), &library);
            assert!(
                partners[&FileId(1_000)].contains(&FileId(1)),
                "{copies} copies: clip lost its source candidate"
            );
        }
    }

    #[test]
    fn near_copy_is_a_partner_and_unrelated_file_is_not() {
        let source = file(1, 40, 0);
        let mut near = source.clone();
        for s in &mut near.0 {
            s.phash ^= 0b1011;
        }
        let library = BTreeMap::from([
            (FileId(1), source),
            (FileId(2), near),
            (FileId(3), file(99, 40, 0)),
        ]);
        let partners = candidate_partners(&BTreeSet::from([FileId(2)]), &library);
        assert_eq!(partners[&FileId(2)], BTreeSet::from([FileId(1)]));
        let all = candidate_partners(&library.keys().copied().collect(), &library);
        assert_eq!(all[&FileId(1)], BTreeSet::from([FileId(2)]));
        assert!(all[&FileId(3)].is_empty());
    }

    #[test]
    fn packed_vote_keys_keep_position_bucket_and_direction_apart() {
        let mut seen = HashSet::new();
        for qi in [0, 1, u32::MAX] {
            for bucket in [-3_000_000, -1, 0, 1, 3_000_000] {
                for crossed in [false, true] {
                    let key = vote_key(qi, bucket, crossed);
                    assert!(seen.insert(key));
                    let first = (qi as usize).saturating_sub(31);
                    assert_eq!(
                        confirm_key_of(key, first),
                        confirm_key(qi as usize - first, crossed)
                    );
                }
            }
        }
    }

    #[test]
    fn mirror_votes_skip_the_echo_and_mark_crossed_pairs() {
        let mirror_of = |f: &ScenesWithCrops| -> Vec<dupesift_fingerprint::MirrorHashes> {
            f.0.iter().map(|s| [s.phash, 0, 0]).collect()
        };
        let shared_mirror = file(5, 40, 0);
        let source = file(1, 40, 0);
        let library = BTreeMap::from([
            (FileId(1), source.clone()),
            (FileId(2), file(2, 40, 0)),
            (FileId(3), file(3, 40, 0)),
            (FileId(4), shared_mirror.clone()),
            (FileId(5), source.clone()),
        ]);
        let mirrors = BTreeMap::from([

            (FileId(1), mirror_of(&shared_mirror)),

            (FileId(2), mirror_of(&file(12, 40, 0))),
            (FileId(3), mirror_of(&file(12, 40, 0))),
            (FileId(4), mirror_of(&file(14, 40, 0))),
            (FileId(5), mirror_of(&file(15, 40, 0))),
        ]);
        let (partners, mirror_pairs) =
            candidate_partners_with_mirrors(&library.keys().copied().collect(), &library, &mirrors);
        assert!(!partners[&FileId(2)].contains(&FileId(3)));
        assert!(partners[&FileId(1)].contains(&FileId(4)));
        assert!(partners[&FileId(1)].contains(&FileId(5)));
        assert!(mirror_pairs.contains(&(FileId(1), FileId(4))));
        assert!(!mirror_pairs.contains(&(FileId(1), FileId(5))));
    }

    #[test]
    fn candidates_equal_full_vote_count_with_crops_and_offset_boundaries() {
        let mut library = BTreeMap::new();
        for id in 0..24u8 {
            let (wide, index) = (u64::from(id), usize::from(id));
            let mut f = file(wide / 6 + 1, 16 + index % 6, 0);
            for (i, scene) in f.0.iter_mut().enumerate() {
                scene.timestamp_ms += [0, 2_499, 2_500, 4_999, 5_000, 5_001][index % 6];
                scene.phash ^= wide % 6;
                if i == 3 {
                    scene.phash = 0;
                }
            }
            f.1 = f.0.iter().map(|s| [s.phash ^ 7, s.phash ^ 15]).collect();
            library.insert(FileId(i64::from(id) + 1), f);
        }
        for queries in [
            library.keys().copied().collect(),
            BTreeSet::from([FileId(1)]),
            BTreeSet::from([FileId(24)]),
            library.keys().copied().step_by(3).collect(),
        ] {
            let mut expected: BTreeMap<_, BTreeSet<_>> =
                queries.iter().map(|id| (*id, BTreeSet::new())).collect();
            let mut counts = BTreeMap::<(FileId, FileId, i64), u32>::new();
            for table in tables() {
                for (&q, query) in library.iter().filter(|(id, _)| queries.contains(id)) {
                    for (&l, other) in &library {
                        if q == l || (queries.contains(&l) && l < q) {
                            continue;
                        }
                        let other_keys = keys(table, other, None);
                        for (qk, qt, qs, _) in keys(table, query, None) {
                            for &(lk, lt, ls, _) in &other_keys {
                                if qk == lk {
                                    let offset = if l > q { lt - qt } else { qt - lt };
                                    *counts
                                        .entry((q, l, offset.div_euclid(MATCH_TOLERANCE_MS)))
                                        .or_default() += u32::from(qs) + u32::from(ls);
                                }
                            }
                        }
                    }
                }
            }
            for ((q, l, _), count) in counts {
                if count >= MIN_VOTES {
                    expected.entry(q).or_default().insert(l);
                    if queries.contains(&l) {
                        expected.entry(l).or_default().insert(q);
                    }
                }
            }
            assert_eq!(candidate_partners(&queries, &library), expected);
            for partition_size in [1, 7, 32] {
                assert_eq!(
                    candidate_partners_partitioned(
                        &queries,
                        &library,
                        &BTreeMap::new(),
                        partition_size
                    )
                    .0,
                    expected
                );
            }
        }
    }
}
