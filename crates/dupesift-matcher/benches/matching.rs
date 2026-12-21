#![allow(
    clippy::cast_lossless,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
#![allow(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};
use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use dupesift_core::{Codec, FileId, Resolution, types::BestCopyMode};
use dupesift_db::repo::TrustLevel;
use dupesift_fingerprint::{SceneHash, Tier2Fingerprint};
use dupesift_matcher::cluster::{GroupMembership, cluster_components};
use dupesift_matcher::near::{LshIndex, LshParams};
use dupesift_matcher::partial::durable::ScenesWithCrops;
use dupesift_matcher::partial::lsh::candidate_partners;
use dupesift_matcher::partial::{AnchorIndex, AnchorParams};
use dupesift_matcher::ranking::{score_quality, select_best};
use dupesift_matcher::whole::{WholeFileParams, scan_whole_file_candidates};

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn synth_phashes(n: usize, seed: u64) -> Vec<(FileId, u64)> {
    let mut state = seed;
    (0..n)
        .map(|i| (FileId(i as i64 + 1), splitmix64(&mut state) | 1))
        .collect()
}

fn synth_corpus(videos: usize, scenes: usize, seed: u64) -> Vec<(FileId, Tier2Fingerprint)> {
    let mut state = seed;
    (0..videos)
        .map(|v| {
            let fp = Tier2Fingerprint {
                scenes: (0..scenes)
                    .map(|s| SceneHash {
                        timestamp_ms: s as u64 * 500,
                        phash: splitmix64(&mut state) | 1,
                    })
                    .collect(),
            };
            (FileId(v as i64 + 1), fp)
        })
        .collect()
}

fn synth_whole_corpus(
    videos: usize,
    scenes: usize,
    seed: u64,
    paired_collisions: bool,
) -> Vec<(FileId, Tier2Fingerprint)> {
    let mut corpus = synth_corpus(videos, scenes, seed);
    if paired_collisions {
        for pair in corpus.chunks_exact_mut(2) {
            let base = pair[0].1.scenes.clone();
            pair[1].1.scenes = base
                .into_iter()
                .map(|scene| SceneHash {
                    timestamp_ms: scene.timestamp_ms,
                    phash: scene.phash ^ 0b111,
                })
                .collect();
        }
    }
    corpus
}

fn anchor_params() -> AnchorParams {
    AnchorParams::new(16, 10, 500, 4).expect("valid anchor params")
}

fn bench_lsh_build(c: &mut Criterion) {
    let mut group = c.benchmark_group("lsh_build");
    for n in [1_000usize, 10_000] {
        let items = synth_phashes(n, 0x5EED_0001);
        group.throughput(Throughput::Elements(n as u64));
        group.bench_with_input(BenchmarkId::from_parameter(n), &items, |b, items| {
            b.iter(|| LshIndex::build(black_box(items.iter().copied()), LshParams::default()));
        });
    }
    group.finish();
}

fn bench_lsh_query(c: &mut Criterion) {
    let items = synth_phashes(10_000, 0x5EED_0001);
    let index = LshIndex::build(items.iter().copied(), LshParams::default());
    let mut state = 0x5EED_0002u64;
    let queries: Vec<u64> = (0..256).map(|_| splitmix64(&mut state) | 1).collect();
    let mut cycle = queries.iter().copied().cycle();
    c.bench_function("lsh_query/10000", |b| {
        b.iter(|| black_box(index.query(black_box(cycle.next().expect("cycle is infinite")))));
    });
}

/// Partial library: random scenes with two crop hashes each, and every odd file carries a 20-scene
/// clip of the file before it, so candidate generation finds real partners.
fn synth_partial_library(
    videos: usize,
    scenes: usize,
    seed: u64,
) -> BTreeMap<FileId, ScenesWithCrops> {
    let mut corpus = synth_corpus(videos, scenes, seed);
    for pair in corpus.chunks_exact_mut(2) {
        let clip: Vec<u64> = pair[0].1.scenes[10..30].iter().map(|s| s.phash).collect();
        for (scene, phash) in pair[1].1.scenes[30..50].iter_mut().zip(clip) {
            scene.phash = phash;
        }
    }
    let mut state = seed ^ 0xC20B;
    corpus
        .into_iter()
        .map(|(id, fp)| {
            let crops = fp
                .scenes
                .iter()
                .map(|s| [s.phash.rotate_left(7) | 1, splitmix64(&mut state) | 1])
                .collect();
            (id, (fp.scenes, crops))
        })
        .collect()
}

/// Product partial candidate search (`partial::lsh::candidate_partners`, durable rebuild path):
/// `all` is a cold scan (every file is a query), `one` adds a single file to the library.
fn bench_partial_candidates(c: &mut Criterion) {
    let library = synth_partial_library(1_000, 60, 0x0A0C_0002);
    let all: BTreeSet<FileId> = library.keys().copied().collect();
    let one = BTreeSet::from([FileId(2)]);
    let mut group = c.benchmark_group("partial_candidate_partners");
    group.sample_size(10);
    for (name, queries) in [("all/1000x60", &all), ("one/1000x60", &one)] {
        group.bench_function(name, |b| {
            b.iter(|| black_box(candidate_partners(black_box(queries), black_box(&library))));
        });
    }
    group.finish();
}

// On-demand UI path (daemon `plan_partial_clips`), not the scan path; see `partial_candidate_partners`.
fn bench_anchor_build(c: &mut Criterion) {
    let mut group = c.benchmark_group("anchor_build_on_demand");
    for videos in [500usize, 2_000] {
        let corpus = synth_corpus(videos, 60, 0x0A0C_0001);
        group.throughput(Throughput::Elements(videos as u64));
        group.bench_with_input(BenchmarkId::from_parameter(videos), &corpus, |b, corpus| {
            b.iter(|| AnchorIndex::build(black_box(corpus.iter().cloned()), anchor_params()));
        });
    }
    group.finish();
}

fn bench_anchor_search(c: &mut Criterion) {
    let corpus = synth_corpus(1_000, 60, 0x0A0C_0001);
    let index = AnchorIndex::build(corpus.iter().cloned(), anchor_params());
    let clip: Vec<SceneHash> = corpus[3].1.scenes[10..30].to_vec();
    // On-demand UI path (daemon `plan_partial_clips`), not the scan path.
    c.bench_function("anchor_search_on_demand/1000x60", |b| {
        b.iter(|| black_box(index.search(black_box(&clip), None)));
    });
}

// Test-oracle path: the product scan is private `whole::sampled_full_scan`, measured end to end
// by `scaled_match_bench` (docs/commands.md).
fn bench_whole_file_scan(c: &mut Criterion) {
    let mut group = c.benchmark_group("whole_file_scan_oracle");
    group.sample_size(10);
    for (name, videos, scenes, paired_collisions) in [
        ("100x60/sparse", 100, 60, false),
        ("100x60/paired", 100, 60, true),
        ("10x600/sparse", 10, 600, false),
    ] {
        let corpus = synth_whole_corpus(videos, scenes, 0x0B0C_0001, paired_collisions);
        group.throughput(Throughput::Elements((videos * scenes) as u64));
        group.bench_function(name, |b| {
            b.iter(|| {
                black_box(scan_whole_file_candidates(
                    black_box(&corpus),
                    WholeFileParams::default(),
                ))
            });
        });
    }
    group.finish();
}
fn bench_cluster_components(c: &mut Criterion) {
    let groups: Vec<GroupMembership> = (0..5_000)
        .map(|g| GroupMembership {
            group_id: g as i64 + 1,
            trust: TrustLevel::Exact,
            members: vec![FileId(g as i64 * 2 + 1), FileId(g as i64 * 2 + 2)],
            non_transitive: false,
        })
        .collect();
    c.bench_function("cluster_components/5000", |b| {
        b.iter(|| cluster_components(black_box(&groups)));
    });
}

fn bench_ranking(c: &mut Criterion) {
    let candidates: Vec<(FileId, _)> = (0..1_000)
        .map(|i| {
            let q = score_quality(
                Some(Resolution::new(1920, 1080)),
                Some(5_000_000 + i as i64),
                Some(&Codec::H265),
                None,
                1_000_000 + i as i64,
                None,
                None,
                None,
                None,
                BestCopyMode::SpaceSaving,
            );
            (FileId(i as i64 + 1), q)
        })
        .collect();
    c.bench_function("score_quality/single", |b| {
        b.iter(|| {
            score_quality(
                black_box(Some(Resolution::new(1920, 1080))),
                black_box(Some(8_000_000)),
                black_box(Some(&Codec::H265)),
                None,
                black_box(2_000_000),
                None,
                None,
                None,
                None,
                BestCopyMode::SpaceSaving,
            )
        });
    });
    c.bench_function("select_best/1000", |b| {
        b.iter(|| select_best(black_box(candidates.iter().copied())));
    });
}

criterion_group!(
    benches,
    bench_lsh_build,
    bench_lsh_query,
    bench_anchor_build,
    bench_anchor_search,
    bench_partial_candidates,
    bench_whole_file_scan,
    bench_cluster_components,
    bench_ranking
);
criterion_main!(benches);
