//! Level-1 learned window index: build time, per-file query time, all-pairs time, index memory and
//! candidate recall against the exact scan, per backend and library size, on synthetic PCA-128 int8
//! windows (every 10th file shares a 100–120 s segment with another file; half must pass level 2,
//! while alternating shared-opening candidates must be rejected so both recall and FP are measurable).
//! Full all-pairs candidates are compared between backends and passed through the product level-2
//! verifier, so the result reports missed verified exact pairs, final false positives and recall
//! rather than treating candidate recall as an outcome.
//!
//! Windows are random unit vectors by default. Random vectors have no structure, which is the worst
//! case for clustering indexes such as IVF. With `DUPESIFT_BENCH_REAL_WINDOWS=<file>` (raw little-endian
//! f32 rows of 512-d pooled SSCD windows from real videos, concatenated per video) each file is a run
//! of consecutive real windows projected by the PCA matrix (`DUPESIFT_BENCH_PCA`, default the vendored
//! one) with a per-file random sign on every dimension. The run keeps the within-file structure (static
//! shots, slow change) and the per-dimension variance of real content; the signs keep files that reuse
//! the same rows from being copies of each other. It is still a stand-in for a real library.
//!
//! `cargo run --release -p dupesift-matcher --example learned_window_bench -- \
//!     [files,...] [backends,...] [seconds] [budget_s] [max_index_mib] [snapshot.db ...]`
//! Snapshot mode bootstraps whole projected sequences and uses their actual lengths instead
//! of seconds. Only injected controls have labels. Other matches are reported separately.
//! defaults `1000,10000,30000,100000,300000 exact,ivf 300 600 3072`.
//!
//! A combination is skipped (and reported as skipped) when its index would exceed `max_index_mib`, or
//! when its build or all-pairs run would exceed `budget_s` (measured on the fly, the run stops at the
//! budget). Recall is a diagnostic: backends are judged on verified relations end to end.

use std::time::Instant;

#[path = "learned_window_bench/snapshots.rs"]
mod snapshots;

use dupesift_core::types::FileId;
use dupesift_matcher::candidate::{Candidate, Route};
use dupesift_matcher::learned::{Level1Params, WINDOW_HOP, WINDOW_SAMPLES, Windows};
use dupesift_matcher::learned_index::{Backend, Pca, new_index, pair_recall};
use dupesift_matcher::learned_verify::{LearnedSequence, decide_pair};

const DIMS: usize = 128;
const REAL_IN_DIMS: usize = 512;
const ENV_REAL: &str = "DUPESIFT_BENCH_REAL_WINDOWS";
const ENV_PCA: &str = "DUPESIFT_BENCH_PCA";

fn arg(n: usize) -> Option<String> {
    std::env::args().nth(n)
}

fn list<T: std::str::FromStr>(n: usize, default: &str) -> Vec<T> {
    arg(n)
        .unwrap_or_else(|| default.to_owned())
        .split(',')
        .filter_map(|v| v.trim().parse().ok())
        .collect()
}

/// Deterministic synthetic windows of one file.
struct Synthetic {
    windows: usize,
    pool: Option<snapshots::Pool>,
    /// Projected real windows (`DIMS` per row), when `DUPESIFT_BENCH_REAL_WINDOWS` is set.
    real: Option<Vec<f32>>,
}

/// Loads the real 512-d windows and projects them to `DIMS` with the PCA matrix.
fn load_real() -> Option<Vec<f32>> {
    let path = std::env::var_os(ENV_REAL)?;
    let raw = std::fs::read(&path).expect("read real windows");
    let rows: Vec<f32> = raw
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().expect("4 bytes")))
        .collect();
    let pca = load_pca();
    let projected: Vec<f32> = rows
        .chunks_exact(REAL_IN_DIMS)
        .flat_map(|w| pca.project(w))
        .collect();
    println!("real windows: {} rows", projected.len() / DIMS);
    Some(projected)
}

fn load_pca() -> Pca {
    let pca_path = std::env::var_os(ENV_PCA).map_or_else(
        || {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../vendor/models/sscd_pca128_v2.bin")
        },
        std::path::PathBuf::from,
    );
    Pca::from_le_bytes(
        "bench",
        &std::fs::read(&pca_path).expect("read PCA matrix"),
        REAL_IN_DIMS,
        DIMS,
    )
    .expect("PCA matrix")
}

fn mix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl Synthetic {
    /// Rows of one file in real mode: a run of consecutive real windows with per-file signs.
    fn real_rows(real: &[f32], file: u64, count: usize) -> Vec<f32> {
        let total = real.len() / DIMS;
        let span = total.saturating_sub(count).max(1);
        #[allow(clippy::cast_possible_truncation)]
        let start = (mix(file) % span as u64) as usize;
        let signs = [mix(file ^ 0x5157_4E53), mix(file ^ 0x5157_4E54)];
        let mut out = Vec::with_capacity(count * DIMS);
        for w in 0..count {
            let row = &real[((start + w) % total) * DIMS..((start + w) % total + 1) * DIMS];
            out.extend(row.iter().enumerate().map(|(d, v)| {
                if signs[d / 64] >> (d % 64) & 1 == 1 {
                    -v
                } else {
                    *v
                }
            }));
        }
        out
    }

    fn rows(seed: u64, count: usize) -> Vec<f32> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut out = Vec::with_capacity(count * DIMS);
        for _ in 0..count {
            let row: Vec<f32> = (0..DIMS)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    #[allow(clippy::cast_precision_loss)]
                    let v = (state >> 40) as f32 / (1u64 << 23) as f32 - 1.0;
                    v
                })
                .collect();
            let norm = row.iter().map(|x| x * x).sum::<f32>().sqrt();
            out.extend(row.iter().map(|x| x / norm));
        }
        out
    }

    fn base(&self, file: u64) -> Vec<f32> {
        if let Some(pool) = &self.pool {
            return pool.rows(file);
        }
        match &self.real {
            Some(real) => Self::real_rows(real, file, self.windows),
            None => Self::rows(file + 1, self.windows),
        }
    }

    fn float_rows(&self, file: u64) -> Vec<f32> {
        let mut rows = self.base(file);
        if file % 10 == 9 && rows.len() >= 32 * DIMS {
            let is_positive = file % 20 == 19;
            let src = self.base(file - 5);
            let copied = if let Some(pool) = &self.pool {
                pool.copied(file)
            } else if is_positive {
                30
            } else {
                25
            };
            let noise = Self::rows(file + 1_000_000_007, copied);
            let offset = usize::from(is_positive);
            for w in 0..copied {
                let row = &mut rows[(w + offset) * DIMS..(w + offset + 1) * DIMS];
                for d in 0..DIMS {
                    row[d] = src[(w + offset + 1) * DIMS + d] + 0.3 * noise[w * DIMS + d];
                }
                if self.real.is_some() || self.pool.is_some() {
                    // Real windows are unit vectors; keep the copy one too.
                    let norm = row.iter().map(|x| x * x).sum::<f32>().sqrt() + 1e-7;
                    for x in row.iter_mut() {
                        *x /= norm;
                    }
                }
            }
        }
        rows
    }

    fn file(&self, file: u64) -> Windows {
        if file % 10 != 9
            && let Some(pool) = &self.pool
        {
            return pool.windows(file).clone();
        }
        let rows = self.float_rows(file);
        let windows: Vec<Vec<f32>> = rows.chunks_exact(DIMS).map(<[f32]>::to_vec).collect();
        Windows::quantize(&windows)
    }

    /// Expands pooled 4 s-hop windows into a deterministic 1 fps stand-in sequence for level-2.
    fn sequence(&self, file: u64) -> LearnedSequence {
        if let Some(pool) = &self.pool {
            return pool.sequence(file);
        }
        let floats = self.float_rows(file);
        let mut rows = Vec::with_capacity(floats.len() / DIMS * WINDOW_HOP);
        for window in floats.chunks_exact(DIMS) {
            for _ in 0..WINDOW_HOP {
                rows.push(window.to_vec());
            }
        }
        LearnedSequence::from_f32_rows(&rows, DIMS)
    }

    fn planted_pair(candidate: &Candidate) -> bool {
        let (a, b) = (
            candidate.a.0.min(candidate.b.0),
            candidate.a.0.max(candidate.b.0),
        );
        b % 20 == 19 && b - 5 == a
    }
}

fn mib(bytes: usize) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let v = bytes as f64 / (1024.0 * 1024.0);
    v
}

fn pair_key(candidate: &Candidate) -> (FileId, FileId) {
    (candidate.a.min(candidate.b), candidate.a.max(candidate.b))
}

#[derive(Clone)]
struct Verification {
    final_pairs: std::collections::BTreeSet<(FileId, FileId)>,
    false_positives: usize,
    planted: usize,
}

fn snapshot_panel(pool: &snapshots::Pool, result: &Verification) -> String {
    let (mut positive, mut opening, mut reused, mut other) = (0, 0, 0, 0);
    for &(a, b) in &result.final_pairs {
        let (x, y) = (a.0.unsigned_abs(), b.0.unsigned_abs());
        if y % 10 == 9 && x + 5 == y {
            if y % 20 == 19 {
                positive += 1;
            } else {
                opening += 1;
            }
        } else if pool.overlaps(x, y) {
            reused += 1;
        } else {
            other += 1;
        }
    }
    format!(
        "copy-candidates {}/10, verified-copies {positive}/10, accepted-openings {opening}/10, unlabelled-reuse {reused}, unlabelled-other {other}",
        result.planted
    )
}

fn verify_candidates(synthetic: &Synthetic, candidates: &[Candidate]) -> Verification {
    let mut unique = std::collections::BTreeMap::new();
    for candidate in candidates {
        unique
            .entry(pair_key(candidate))
            .and_modify(|old: &mut Candidate| {
                if candidate
                    .score
                    .unwrap_or(f32::NEG_INFINITY)
                    .total_cmp(&old.score.unwrap_or(f32::NEG_INFINITY))
                    .is_gt()
                    || (candidate.score == old.score
                        && candidate.offset_hint_ms < old.offset_hint_ms)
                {
                    *old = *candidate;
                }
            })
            .or_insert(*candidate);
    }
    let planted = unique
        .values()
        .filter(|candidate| Synthetic::planted_pair(candidate))
        .count();
    let mut final_pairs = std::collections::BTreeSet::new();
    for candidate in unique.values() {
        let (a, b) = pair_key(candidate);
        let a_seq = synthetic.sequence(u64::try_from(a.0).expect("non-negative benchmark file id"));
        let b_seq = synthetic.sequence(u64::try_from(b.0).expect("non-negative benchmark file id"));
        if decide_pair(a, &a_seq, b, &b_seq, candidate.offset_hint_ms, false, None).accepted() {
            final_pairs.insert((a, b));
        }
    }
    let false_positives = final_pairs
        .iter()
        .filter(|&&(a, b)| {
            !Synthetic::planted_pair(&Candidate {
                a,
                b,
                offset_hint_ms: None,
                route: Route::Learned,
                score: None,
            })
        })
        .count();
    Verification {
        final_pairs,
        false_positives,
        planted,
    }
}

fn missed_candidates(reference: &[Candidate], got: &[Candidate]) -> Vec<Candidate> {
    let have: std::collections::BTreeSet<_> = got.iter().map(pair_key).collect();
    reference
        .iter()
        .copied()
        .filter(|candidate| !have.contains(&pair_key(candidate)))
        .collect()
}

#[allow(
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::too_many_lines
)]
fn main() {
    let sizes: Vec<usize> = list(1, "1000,10000,30000,100000,300000");
    let backends: Vec<Backend> = arg(2)
        .unwrap_or_else(|| "exact,ivf".into())
        .split(',')
        .filter_map(Backend::parse)
        .collect();
    let seconds: usize = arg(3).and_then(|v| v.parse().ok()).unwrap_or(300);
    let budget_s: f64 = arg(4).and_then(|v| v.parse().ok()).unwrap_or(600.0);
    let max_mib: f64 = arg(5).and_then(|v| v.parse().ok()).unwrap_or(3072.0);
    let paths: Vec<_> = std::env::args().skip(6).collect();
    let pool = (!paths.is_empty()).then(|| {
        assert!(
            std::env::var_os(ENV_REAL).is_none(),
            "choose one real input mode"
        );
        assert!(sizes.iter().all(|&n| n >= 200), "need 20 distinct controls");
        snapshots::Pool::load(&paths)
    });
    let windows = seconds.saturating_sub(WINDOW_SAMPLES) / WINDOW_HOP + 1;
    let synthetic = Synthetic {
        windows,
        pool,
        real: load_real(),
    };
    println!("dims {DIMS}, budget {budget_s} s, cap {max_mib} MiB");

    for &files in &sizes {
        let total_windows = synthetic.pool.as_ref().map_or_else(
            || files * windows,
            |pool| (0..files as u64).map(|f| pool.windows(f).len()).sum(),
        );
        println!("{files} files, {total_windows} windows");
        let params = Level1Params::for_library(files);
        let queries: Vec<FileId> = (0..20usize)
            .map(|q| FileId(((q * 10 + 9) % files.max(1)) as i64))
            .collect();
        let mut exact_hits: Option<Vec<Candidate>> = None;
        let mut exact_full: Option<Vec<Candidate>> = None;
        let mut exact_full_verification: Option<Verification> = None;
        for &backend in &backends {
            let per_window = match backend {
                Backend::Exact => DIMS + 4,
                // Values, scale, owner file and window, position.
                Backend::Ivf => DIMS + 4 + 12 + 8,
            };
            let projected = mib(total_windows * per_window);
            if projected > max_mib {
                println!(
                    "{files:>7} {:<6} skipped: index ~{projected:.0} MiB > cap",
                    backend.name()
                );
                continue;
            }
            let started = Instant::now();
            let mut index = new_index(backend, DIMS);
            let mut aborted = None;
            for f in 0..files as u64 {
                index.insert(FileId(f as i64), &synthetic.file(f));
                if f % 256 == 255 && started.elapsed().as_secs_f64() > budget_s {
                    aborted = Some(f + 1);
                    break;
                }
            }
            let build_s = started.elapsed().as_secs_f64();
            if let Some(done) = aborted {
                println!(
                    "{files:>7} {:<6} skipped: build passed the budget after {done} files ({build_s:.0} s)",
                    backend.name()
                );
                continue;
            }
            let started = Instant::now();
            let hits: Vec<Candidate> = queries
                .iter()
                .flat_map(|&f| index.candidates_for(f, &params))
                .collect();
            let per_query_ms = started.elapsed().as_secs_f64() * 1000.0 / queries.len() as f64;
            let verification = verify_candidates(&synthetic, &hits);
            if backend == Backend::Exact {
                // Decomposition: an exact query re-widens every target window from i8 to i16.
                // Time that conversion alone on a sample of files (one thread) and scale it up.
                let sample: Vec<Windows> = (0..files.min(1000) as u64)
                    .filter_map(|f| index.windows_of(FileId(f as i64)))
                    .collect();
                let started = Instant::now();
                let mut wide: Vec<i16> = Vec::new();
                let mut sink = 0i64;
                for w in &sample {
                    wide.clear();
                    wide.extend(w.values.iter().map(|&v| i16::from(v)));
                    sink += i64::from(wide[wide.len() / 2]);
                }
                let widen_ms = started.elapsed().as_secs_f64() * 1000.0 * files as f64
                    / sample.len().max(1) as f64;
                println!(
                    "{files:>7} exact  widen-only {widen_ms:.1} ms per query on one thread (checksum {sink})"
                );
            }
            let projected_all = per_query_ms / 1000.0 * files as f64 / 2.0;
            // Real matches can saturate top-k. Budget both backends' retained vectors,
            // per-file vectors, and the sets used by pair_recall before allocating.
            let worst_pairs = files.saturating_mul(files.min(params.per_file_top_k));
            let too_large = synthetic.pool.is_some()
                && projected + mib(worst_pairs.saturating_mul(384)) > max_mib;
            let (all_pairs, full_candidates, full_verification) = if too_large {
                (
                    format!("skipped (candidate cap; estimate {projected_all:.0} s)"),
                    None,
                    None,
                )
            } else if projected_all <= budget_s {
                let started = Instant::now();
                let expired = || started.elapsed().as_secs_f64() > budget_s;
                let candidates = index.all_candidates(&params, &expired);
                let search_s = started.elapsed().as_secs_f64();
                if expired() {
                    (format!("aborted at {search_s:.1} s"), None, None)
                } else {
                    // Only injected controls have truth labels. Keep the full
                    // candidate list for exact/IVF comparison, but avoid treating
                    // millions of bootstrap repeats as false positives.
                    let (verification, controls) = if synthetic.pool.is_some() {
                        let planted: Vec<_> = candidates
                            .iter()
                            .copied()
                            .filter(|candidate| {
                                let (a, b) = pair_key(candidate);
                                b.0 % 10 == 9 && a.0 + 5 == b.0
                            })
                            .collect();
                        let v = verify_candidates(&synthetic, &planted);
                        let copies = v.final_pairs.len() - v.false_positives;
                        (
                            None,
                            format!(
                                ", all-copy-candidates {}/{}, all-verified-copies {copies}/{}, all-accepted-openings {}/{}",
                                v.planted,
                                files / 20,
                                files / 20,
                                v.false_positives,
                                (files / 10).div_ceil(2)
                            ),
                        )
                    } else {
                        (
                            Some(verify_candidates(&synthetic, &candidates)),
                            String::new(),
                        )
                    };
                    let count = candidates.len();
                    (
                        format!("{search_s:.1} s ({count} candidates){controls}"),
                        Some(candidates),
                        verification,
                    )
                }
            } else {
                (
                    format!("skipped (estimate {projected_all:.0} s > budget)"),
                    None,
                    None,
                )
            };
            let index_mib = mib(index.memory_bytes());
            let index_params = index.params();
            if backend == Backend::Ivf && exact_hits.is_none() {
                // An IVF-only invocation still needs the exact sampled reference for the final
                // recall comparison. Drop the IVF index first so peak RSS remains representative.
                drop(index);
                let mut reference = new_index(Backend::Exact, DIMS);
                for f in 0..files as u64 {
                    reference.insert(FileId(f as i64), &synthetic.file(f));
                }
                let reference_hits: Vec<Candidate> = queries
                    .iter()
                    .flat_map(|&f| reference.candidates_for(f, &params))
                    .collect();
                exact_hits = Some(reference_hits);
                exact_full = None;
                exact_full_verification = None;
            }
            let recall = match (&exact_hits, backend) {
                (_, Backend::Exact) => "reference".to_owned(),
                (Some(reference), _) => {
                    let (found, total) = pair_recall(reference, &hits);
                    format!("{found}/{total}")
                }
                (None, _) => "n/a (exact skipped)".to_owned(),
            };
            let full_recall = match (&exact_full, &full_candidates, backend) {
                (_, _, Backend::Exact) => "reference".to_owned(),
                (Some(reference), Some(got), _) => {
                    let (found, total) = pair_recall(reference, got);
                    format!("{found}/{total} missed {}", total - found)
                }
                _ => "n/a (full exact or IVF skipped)".to_owned(),
            };
            let (full_fp, full_final_recall, missed_verified) = match (
                &exact_full,
                &exact_full_verification,
                &full_candidates,
                &full_verification,
                backend,
            ) {
                (_, _, _, Some(result), Backend::Exact) => (
                    result.false_positives.to_string(),
                    format!("{}/{}", result.final_pairs.len(), result.planted),
                    "reference".to_owned(),
                ),
                (Some(reference), Some(exact_result), Some(got), Some(result), _) => {
                    let missed = missed_candidates(reference, got);
                    let missed_result = verify_candidates(&synthetic, &missed);
                    (
                        result.false_positives.to_string(),
                        format!(
                            "{}/{} exact-final",
                            result.final_pairs.len(),
                            exact_result.final_pairs.len()
                        ),
                        missed_result.final_pairs.len().to_string(),
                    )
                }
                _ => ("n/a".to_owned(), "n/a".to_owned(), "n/a".to_owned()),
            };
            let panel = synthetic.pool.as_ref().map_or_else(
                || {
                    format!(
                        "sampled-final-fp {}, sampled-planted {}",
                        verification.false_positives, verification.planted
                    )
                },
                |pool| snapshot_panel(pool, &verification),
            );
            println!(
                "{files:>7} {:<6} build {build_s:.1} s, index {index_mib:.1} MiB, query {per_query_ms:.1} ms/file, sampled-candidates {}, all-pairs {all_pairs}, sampled-candidate-recall {recall}, {panel}, full-candidate-recall {full_recall}, full-final-fp {full_fp}, full-final-recall {full_final_recall}, missed-exact-verified {missed_verified} [{}]",
                backend.name(),
                hits.len(),
                index_params,
                build_s = build_s,
                index_mib = index_mib,
            );
            if backend == Backend::Exact {
                exact_hits = Some(hits);
                exact_full = full_candidates;
                exact_full_verification = full_verification;
            }
        }
    }
}
