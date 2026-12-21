mod common;
use common::splitmix64;
use dupesift_core::SPARSE_GRID_INTERVAL_MS;
use dupesift_core::types::FileId;
use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};
use dupesift_matcher::whole::{WholeFileCandidate, WholeFileParams, scan_whole_file_candidates};

const GRID_MS: u64 = SPARSE_GRID_INTERVAL_MS;

const N_BASE: usize = 4000;

fn scene(ts: u64, phash: u64) -> SceneHash {
    SceneHash {
        timestamp_ms: ts,
        phash,
    }
}

fn fp(scenes: Vec<SceneHash>) -> Tier2Fingerprint {
    Tier2Fingerprint { scenes }
}

fn measure_all(a: Vec<SceneHash>, b: Vec<SceneHash>) -> Vec<WholeFileCandidate> {
    let corpus = vec![(FileId(1), fp(a)), (FileId(2), fp(b))];
    scan_whole_file_candidates(&corpus, WholeFileParams::default())
}

#[track_caller]
fn measure_one(a: Vec<SceneHash>, b: Vec<SceneHash>) -> WholeFileCandidate {
    let out = measure_all(a, b);
    assert_eq!(
        out.len(),
        1,
        "a deliberately-matched pair must yield exactly one candidate"
    );
    out.into_iter().next().unwrap()
}

fn spread_mask(n: usize, density: f64) -> Vec<bool> {
    let mut acc = 0.0_f64;
    (0..n)
        .map(|_| {
            acc += density;
            if acc >= 1.0 {
                acc -= 1.0;
                true
            } else {
                false
            }
        })
        .collect()
}

fn fmt_bool(passes: bool) -> &'static str {
    if passes { "PASS" } else { "FAIL" }
}

fn describe(label: &str, c: &WholeFileCandidate) -> String {
    format!(
        "{label:<38} scene_ratio={:.4} span_a={:.4} span_b={:.4} cov_ab={:.4} \
cov_ba={:.4} offset_ab={:>7}ms offset_ba={:>7}ms consist_ab={:.3} consist_ba={:.3} gate={}",
        c.scene_ratio,
        c.span_coverage_a,
        c.span_coverage_b,
        c.coverage_ab,
        c.coverage_ba,
        c.offset_ab_ms,
        c.offset_ba_ms,
        c.offset_consistency_ab,
        c.offset_consistency_ba,
        fmt_bool(c.passes_gate),
    )
}

fn density_reencode_pair(
    n: usize,
    density: f64,
    offset_ms: u64,
    seed: u64,
) -> (Vec<SceneHash>, Vec<SceneHash>) {
    let mut st = seed;
    let a: Vec<SceneHash> = (0..n)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut st) | 1))
        .collect();
    let mask = spread_mask(n, density);
    let b: Vec<SceneHash> = a
        .iter()
        .zip(mask)
        .map(|(s, is_match)| {
            let ph = if is_match {
                s.phash ^ 0b110
            } else {
                splitmix64(&mut st) | 1
            };
            scene(s.timestamp_ms + offset_ms, ph)
        })
        .collect();
    (a, b)
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn scene_count_drift_pair(
    n: usize,
    drift_frac: f64,
    density: f64,
    seed: u64,
) -> (Vec<SceneHash>, Vec<SceneHash>) {
    let mut st = seed;
    let mut a: Vec<SceneHash> = (0..n)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut st) | 1))
        .collect();
    let mask = spread_mask(n, density);
    let mut b: Vec<SceneHash> = a
        .iter()
        .zip(&mask)
        .map(|(s, &is_match)| {
            let ph = if is_match {
                s.phash ^ 0b110
            } else {
                splitmix64(&mut st) | 1
            };
            scene(s.timestamp_ms, ph)
        })
        .collect();
    let zero_target: &mut [SceneHash] = if drift_frac >= 0.0 { &mut b } else { &mut a };
    let zero_goal = ((n as f64) * drift_frac.abs()).round() as usize;
    let mut zeroed = 0usize;
    for (i, &is_match) in mask.iter().enumerate() {
        if zeroed >= zero_goal {
            break;
        }
        if !is_match {
            zero_target[i].phash = 0;
            zeroed += 1;
        }
    }
    (a, b)
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn dispersed_share_pair(n: usize, shared_frac: f64, seed: u64) -> (Vec<SceneHash>, Vec<SceneHash>) {
    let mut st = seed;
    let a: Vec<SceneHash> = (0..n)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut st) | 1))
        .collect();
    let half = ((n as f64) * shared_frac / 2.0).round() as usize;
    let b: Vec<SceneHash> = a
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let shared = i < half || i >= n - half;
            let ph = if shared {
                s.phash ^ 0b110
            } else {
                splitmix64(&mut st) | 1
            };
            scene(s.timestamp_ms, ph)
        })
        .collect();
    (a, b)
}

fn multicam_pair(
    n: usize,
    offsets_ms: &[i64],
    weights: &[f64],
    seed: u64,
) -> (Vec<SceneHash>, Vec<SceneHash>) {
    assert_eq!(
        offsets_ms.len(),
        weights.len(),
        "one weight per offset group"
    );
    let mut st = seed;
    let a: Vec<SceneHash> = (0..n)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut st) | 1))
        .collect();
    let mut b: Vec<SceneHash> = (0..n)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut st) | 1))
        .collect();
    let grid_i64 = i64::try_from(GRID_MS).unwrap_or(i64::MAX);
    for (offset, &weight) in offsets_ms.iter().zip(weights) {
        let mask = spread_mask(n, weight);
        for (i, is_match) in mask.into_iter().enumerate() {
            if !is_match {
                continue;
            }
            let a_ts = i64::try_from(a[i].timestamp_ms).unwrap_or(i64::MAX);
            let target_bucket = (a_ts + offset).div_euclid(grid_i64);
            if let Ok(j) = usize::try_from(target_bucket)
                && j < n
            {
                b[j].phash = a[i].phash ^ 0b110;
            }
        }
    }
    (a, b)
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn stock_reuse_pair(n: usize, shared_frac: f64, seed: u64) -> (Vec<SceneHash>, Vec<SceneHash>) {
    let mut st = seed;
    let a: Vec<SceneHash> = (0..n)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut st) | 1))
        .collect();
    let shared_len = ((n as f64) * shared_frac).round() as usize;
    let start = (n - shared_len) / 2;
    let b: Vec<SceneHash> = a
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let shared = i >= start && i < start + shared_len;
            let ph = if shared {
                s.phash ^ 0b110
            } else {
                splitmix64(&mut st) | 1
            };
            scene(s.timestamp_ms, ph)
        })
        .collect();
    (a, b)
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn adjacent_segment_pair(
    n: usize,
    overlap_frac: f64,
    seed: u64,
) -> (Vec<SceneHash>, Vec<SceneHash>) {
    let mut st = seed;
    let a: Vec<SceneHash> = (0..n)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut st) | 1))
        .collect();
    let overlap_len = ((n as f64) * overlap_frac).round() as usize;
    let b: Vec<SceneHash> = (0..n)
        .map(|i| {
            let ph = if i < overlap_len {
                a[n - overlap_len + i].phash ^ 0b110
            } else {
                splitmix64(&mut st) | 1
            };
            scene(i as u64 * GRID_MS, ph)
        })
        .collect();
    (a, b)
}

fn unrelated_pair(n: usize, seed_a: u64, seed_b: u64) -> (Vec<SceneHash>, Vec<SceneHash>) {
    let mut sa = seed_a;
    let mut sb = seed_b;
    let a: Vec<SceneHash> = (0..n)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut sa) | 1))
        .collect();
    let b: Vec<SceneHash> = (0..n)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut sb) | 1))
        .collect();
    (a, b)
}

// 시나리오 러너는 고정 시드 합성 입력을 쓰므로 결과가 결정적이다. 각 테스트와
// separation_report가 같은 sweep을 중복 실행하던 것을 프로세스당 1회로 줄인다.
macro_rules! cached {
    ($name:ident, $compute:ident, $ty:ty) => {
        fn $name() -> &'static $ty {
            static CELL: std::sync::OnceLock<$ty> = std::sync::OnceLock::new();
            CELL.get_or_init($compute)
        }
    };
}

cached!(
    run_p1_sweep,
    compute_p1_sweep,
    Vec<(f64, WholeFileCandidate)>
);
cached!(
    run_p2_sweep,
    compute_p2_sweep,
    Vec<(f64, WholeFileCandidate)>
);
cached!(
    run_p3_variants,
    compute_p3_variants,
    Vec<(u64, WholeFileCandidate)>
);
cached!(
    run_n1_sweep,
    compute_n1_sweep,
    Vec<(f64, WholeFileCandidate)>
);
cached!(run_n2, compute_n2, WholeFileCandidate);
cached!(run_n3, compute_n3, WholeFileCandidate);
cached!(run_n4, compute_n4, WholeFileCandidate);
cached!(run_n5, compute_n5, Vec<WholeFileCandidate>);

const P1_DENSITIES: [f64; 4] = [0.15, 0.21, 0.30, 0.50];

fn compute_p1_sweep() -> Vec<(f64, WholeFileCandidate)> {
    P1_DENSITIES
        .iter()
        .enumerate()
        .map(|(i, &density)| {
            let (a, b) = density_reencode_pair(N_BASE, density, GRID_MS, 0x5EED_0000 + i as u64);
            (density, measure_one(a, b))
        })
        .collect()
}

const P2_DRIFTS: [f64; 9] = [-0.10, -0.05, -0.03, -0.01, 0.01, 0.03, 0.05, 0.10, 0.15];

fn compute_p2_sweep() -> Vec<(f64, WholeFileCandidate)> {
    P2_DRIFTS
        .iter()
        .enumerate()
        .map(|(i, &drift)| {
            let (a, b) = scene_count_drift_pair(N_BASE, drift, 0.25, 0x6EED_0000 + i as u64);
            (drift, measure_one(a, b))
        })
        .collect()
}

const P3_OFFSETS_MS: [u64; 2] = [5_000, 30_000];

fn compute_p3_variants() -> Vec<(u64, WholeFileCandidate)> {
    P3_OFFSETS_MS
        .iter()
        .enumerate()
        .map(|(i, &offset_ms)| {
            let (a, b) = density_reencode_pair(N_BASE, 0.25, offset_ms, 0x7EED_0000 + i as u64);
            (offset_ms, measure_one(a, b))
        })
        .collect()
}

const N1_SHARED_FRACS: [f64; 5] = [0.05, 0.10, 0.15, 0.20, 0.25];

fn compute_n1_sweep() -> Vec<(f64, WholeFileCandidate)> {
    N1_SHARED_FRACS
        .iter()
        .enumerate()
        .map(|(i, &shared_frac)| {
            let (a, b) = dispersed_share_pair(N_BASE, shared_frac, 0x8EED_0000 + i as u64);
            (shared_frac, measure_one(a, b))
        })
        .collect()
}

fn compute_n2() -> WholeFileCandidate {
    let (a, b) = multicam_pair(
        2000,
        &[10_000, -15_000, 30_000],
        &[0.24, 0.20, 0.16],
        0x9EED_0000,
    );
    measure_one(a, b)
}

fn compute_n3() -> WholeFileCandidate {
    let (a, b) = stock_reuse_pair(N_BASE, 0.20, 0xAEED_0000);
    measure_one(a, b)
}

fn compute_n4() -> WholeFileCandidate {
    let (a, b) = adjacent_segment_pair(N_BASE, 0.20, 0xBEED_0000);
    measure_one(a, b)
}

fn compute_n5() -> Vec<WholeFileCandidate> {
    let (a, b) = unrelated_pair(2000, 0xC0FF_EE00, 0xFACE_0FF1);
    measure_all(a, b)
}

#[test]
fn p1_density_sweep_true_reencode() {
    let sweep = run_p1_sweep();
    for (density, c) in sweep {
        println!("{}", describe(&format!("P1 density={density:.2}"), c));
        assert!(
            c.scene_ratio > 0.999,
            "P1 density={density}: near-equal length"
        );
    }
    let at_030 = sweep
        .iter()
        .find(|(d, _)| (*d - 0.30).abs() < 1e-9)
        .expect("0.30 is in P1_DENSITIES");
    assert!(
        at_030.1.passes_gate,
        "P1 density=0.30 is an unambiguous true re-encode and must pass the gate"
    );
}

#[test]
fn p2_scene_count_drift_sweep() {
    let sweep = run_p2_sweep();
    for (drift, c) in sweep {
        println!(
            "{}",
            describe(&format!("P2 drift={:+.0}%", drift * 100.0), c)
        );
    }
    assert_eq!(
        sweep.len(),
        P2_DRIFTS.len(),
        "every drift point was measured"
    );
}

#[allow(clippy::cast_possible_wrap)]
const OFFSET_TOLERANCE_MS: i64 = 2 * GRID_MS as i64;

#[test]
fn p3_nonzero_offset_recall() {
    let variants = run_p3_variants();
    for (offset_ms, c) in variants {
        println!("{}", describe(&format!("P3 offset={offset_ms}ms"), c));
        assert!(
            c.passes_gate,
            "P3 offset={offset_ms}ms: a true re-encode at a nonzero offset must still pass"
        );
        let expected = i64::try_from(*offset_ms).unwrap();
        let diff = (c.offset_ab_ms - expected).abs();
        assert!(
            diff <= OFFSET_TOLERANCE_MS,
            "Hough offset must land within {OFFSET_TOLERANCE_MS}ms of the injected shift \
(offset={offset_ms}ms, recovered={}ms, diff={diff}ms)",
            c.offset_ab_ms
        );
    }
}

#[test]
fn n1_dispersed_share_breach_sweep() {
    let sweep = run_n1_sweep();
    for (shared_frac, c) in sweep {
        println!(
            "{}",
            describe(&format!("N1 shared={:.0}%", shared_frac * 100.0), c)
        );
        assert!(
            c.scene_ratio > 0.999,
            "N1 shared={shared_frac}: G1 always passes (equal length)"
        );
        // Commit 1583bde added `is_hollow` to `whole::build_candidate` so head+tail-only shared
        // pairs (intro+outro episodes) whose middle gap exceeds 3/5 of the span yield zero span
        // coverage instead of ~1.0 (3d4a207 / 0950cd4 further bounded dense span by
        // `max_missed_scenes = 20`). Across 5%..=25% shared head+tail, the middle gap is 75%..=95%
        // of the span, so G2 now catches the dispersion directly and every sweep point fails.
        assert!(
            c.span_coverage_a < 1e-9 && c.span_coverage_b < 1e-9,
            "N1 shared={shared_frac}: hollow intro+outro pair must report zero span coverage: \
             {} / {}",
            c.span_coverage_a,
            c.span_coverage_b
        );
        assert!(
            !c.passes_gate,
            "N1 shared={shared_frac}: head+tail-only overlap must fail the whole-file gate"
        );
    }
}

#[test]
fn n2_multicam_inconsistent_offset() {
    let c = run_n2();
    println!("{}", describe("N2 multicam", c));
    assert!(
        c.scene_ratio > 0.999,
        "N2: near-equal length by construction"
    );
    assert!(
        c.offset_consistency_ab < 0.7,
        "N2: offsets are deliberately scattered across 3 groups, consistency should read low, \
got {}",
        c.offset_consistency_ab
    );
}

#[test]
fn n3_stock_reuse_middle_segment() {
    let c = run_n3();
    println!("{}", describe("N3 stock-reuse (middle 20%)", c));
    assert!(c.scene_ratio > 0.999, "N3: equal length by construction");
    assert!(
        c.span_coverage_a < 0.5 && c.span_coverage_b < 0.5,
        "N3: a single interior block cannot span the whole file: {} / {}",
        c.span_coverage_a,
        c.span_coverage_b
    );
    assert!(
        !c.passes_gate,
        "N3: G2 (span-coverage) rejects a middle-only shared block"
    );
}

#[test]
fn n4_adjacent_segment_boundary_overlap() {
    let c = run_n4();
    println!("{}", describe("N4 adjacent-segment (20% boundary)", c));
    assert!(c.scene_ratio > 0.999, "N4: equal length by construction");
    assert!(
        c.span_coverage_a < 0.5 && c.span_coverage_b < 0.5,
        "N4: a boundary-only shared block cannot span either whole file: {} / {}",
        c.span_coverage_a,
        c.span_coverage_b
    );
    assert!(
        !c.passes_gate,
        "N4: G2 (span-coverage) rejects an adjacent-boundary overlap"
    );
}

#[test]
fn n5_unrelated_never_passes() {
    let out = run_n5();
    println!(
        "N5 unrelated: {} candidate(s) measured from incidental LSH collisions",
        out.len()
    );
    for c in out {
        println!("{}", describe("N5 unrelated", c));
    }
    assert!(
        out.iter().all(|c| !c.passes_gate),
        "N5: two unrelated videos must never clear the structural gate"
    );
}
