//! near 후보 쌍과 오탐 쌍의 지표를 상세 분석한다.
//! 사용법: `near_verify_probe <db_path> <manifest.tsv>`
//!
//! 1. Near 후보 분석:
//!    - 정답 관계, crop 여부, 거리, 장면 수, 커버리지(시간 무시, 상대 시각),
//!      장면 순서 일치율(`ord_agree`), 연속 정적 장면 비율(`stat_a`, `stat_b`),
//!      보조 해시 거리(`edge_d`, `center_crop_d`).
//! 2. DB 오탐 쌍 원인 분해 (False Positives Breakdown):
//!    - 파일 ID(경로 없음), 통과 단계(near, whole, partial),
//!      `matched_scenes`, `clip_dense_ms`, largest missed gap, key df.
//! 3. 양성 대조군(Positive Controls) 검출 여부 보고:
//!    - Dup, Clip 검출율.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::process::ExitCode;

use dupesift_core::types::FileId;
use dupesift_db::open_file;
use dupesift_db::repo::{
    DuplicateGroup, DuplicateGroupsRepo, FilesRepo, FingerprintSignals, FingerprintSignalsRepo,
    FingerprintsRepo, SimilarityEdge, SimilarityEdgesRepo, TrustLevel,
};
use dupesift_fingerprint::format::{decode_tier1, decode_tier2};
use dupesift_fingerprint::tier2::SceneHash;
use dupesift_matcher::near::{LshParams, NearCandidateProbeEdge, probe_near_candidate_edges};
use dupesift_membench::eval::{Entry, Relation, parse_manifest, relation};

/// 장면 pHash 일치 거리. 부분 클립·whole-file 검증과 같은 값.
const SCENE_DISTANCE: u32 = 6;
/// 상대 시각(재생 길이 대비 위치) 허용 차이.
const RELATIVE_TIME_TOLERANCE: f64 = 0.05;
/// 최대 missed 장면 허용 한도 (partial의 `max_missed_scenes`와 동일).
const MAX_MISSED_SCENES: usize = 12;
/// Near 장면 검증 시 인트로·아웃트로 제외 비율 (20%).
const NEAR_INTRO_OUTRO_PCT: usize = 20;

fn informative(scenes: &[SceneHash]) -> Vec<SceneHash> {
    scenes.iter().copied().filter(|s| s.phash != 0).collect()
}

fn body_scenes(scenes: &[u64]) -> &[u64] {
    let edge = scenes.len() * NEAR_INTRO_OUTRO_PCT / 100;
    &scenes[edge..scenes.len() - edge]
}

#[allow(clippy::cast_precision_loss)]
fn direct_scene_coverage_pct(from: &[u64], to: &[u64]) -> f64 {
    if from.is_empty() {
        return 0.0;
    }
    let matched = from
        .iter()
        .filter(|&&s| to.iter().any(|&o| (s ^ o).count_ones() <= SCENE_DISTANCE))
        .count();
    (matched as f64 / from.len() as f64) * 100.0
}

/// `a`의 장면 중 `b`에 가까운 장면이 있는 비율. `ordered`면 상대 시각도 맞아야 한다.
#[allow(clippy::cast_precision_loss)]
fn coverage(a: &[SceneHash], b: &[SceneHash], ordered: bool) -> f64 {
    if a.is_empty() {
        return 0.0;
    }
    let span = |s: &[SceneHash]| s.last().map_or(1, |l| l.timestamp_ms.max(1)) as f64;
    let (span_a, span_b) = (span(a), span(b));
    let matched = a
        .iter()
        .filter(|sa| {
            b.iter().any(|sb| {
                (sa.phash ^ sb.phash).count_ones() <= SCENE_DISTANCE
                    && (!ordered
                        || (sa.timestamp_ms as f64 / span_a - sb.timestamp_ms as f64 / span_b)
                            .abs()
                            <= RELATIVE_TIME_TOLERANCE)
            })
        })
        .count();
    matched as f64 / a.len() as f64
}

/// 장면 순서 일치율 (Scene order agreement):
/// a의 각 정보 있는 장면에 대해 b에서 가장 가까운 장면(거리 <= 6)을 찾은 뒤,
/// 매칭된 장면 쌍들 사이에서 시간 순서가 보존되는 비율(concordant pairs / total pairs).
#[allow(clippy::cast_precision_loss)]
fn scene_order_agreement(a: &[SceneHash], b: &[SceneHash]) -> f64 {
    let mut matches = Vec::new();
    for sa in a {
        if let Some(sb) = b
            .iter()
            .filter(|sb| (sa.phash ^ sb.phash).count_ones() <= SCENE_DISTANCE)
            .min_by_key(|sb| (sa.phash ^ sb.phash).count_ones())
        {
            matches.push((sa.timestamp_ms, sb.timestamp_ms));
        }
    }
    if matches.len() < 2 {
        return if matches.is_empty() { 0.0 } else { 1.0 };
    }
    let mut concordant = 0usize;
    let mut total = 0usize;
    for i in 0..matches.len() {
        for j in i + 1..matches.len() {
            total += 1;
            if matches[i].1 <= matches[j].1 {
                concordant += 1;
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        concordant as f64 / total as f64
    }
}

/// 연속 정적 장면 비율 (Static run ratio):
/// 연속된 장면이 동일한(반복된) pHash를 갖는 런에 속한 장면의 비율.
#[allow(clippy::cast_precision_loss)]
fn static_run_ratio(scenes: &[SceneHash]) -> f64 {
    if scenes.is_empty() {
        return 0.0;
    }
    let mut in_run = vec![false; scenes.len()];
    for i in 1..scenes.len() {
        if scenes[i].phash == scenes[i - 1].phash {
            in_run[i] = true;
            in_run[i - 1] = true;
        }
    }
    let count = in_run.iter().filter(|&&r| r).count();
    count as f64 / scenes.len() as f64
}

/// 두 영상 장면 사이의 매칭 지표 (`matched_scenes`, `clip_dense_ms`, `max_missed_gap_ms`, `matched_keys`).
fn compute_pair_alignment_metrics(
    a_scenes: &[SceneHash],
    b_scenes: &[SceneHash],
    max_distance: u32,
) -> (usize, u64, u64, Vec<u64>) {
    let (clip, source) = if a_scenes.len() <= b_scenes.len() {
        (a_scenes, b_scenes)
    } else {
        (b_scenes, a_scenes)
    };

    if clip.is_empty() || source.is_empty() {
        return (0, 0, 0, Vec::new());
    }

    // 각 클립 장면에 대해 소스에서 가장 가까운 일치 장면(거리 <= max_distance)을 찾는다.
    let mut matched_indices = Vec::new();
    let mut matched_keys = Vec::new();

    for (pos, cs) in clip.iter().enumerate() {
        if let Some(src) = source
            .iter()
            .find(|ss| (cs.phash ^ ss.phash).count_ones() <= max_distance)
        {
            matched_indices.push((pos, cs.timestamp_ms, src.phash));
            matched_keys.push(cs.phash);
        }
    }

    let matched_count = matched_indices.len();
    if matched_count == 0 {
        return (0, 0, 0, Vec::new());
    }

    let mut clip_dense_ms = 0u64;
    let mut max_missed_gap_ms = 0u64;

    for i in 1..matched_count {
        let prev_pos = matched_indices[i - 1].0;
        let cur_pos = matched_indices[i].0;
        let prev_ts = matched_indices[i - 1].1;
        let cur_ts = matched_indices[i].1;

        let gap_ms = cur_ts.saturating_sub(prev_ts);
        max_missed_gap_ms = max_missed_gap_ms.max(gap_ms);

        let missed_scenes = cur_pos.saturating_sub(prev_pos + 1);
        if missed_scenes <= MAX_MISSED_SCENES {
            clip_dense_ms += gap_ms;
        }
    }

    (
        matched_count,
        clip_dense_ms,
        max_missed_gap_ms,
        matched_keys,
    )
}

fn print_near_candidates(
    candidate_edges: &[NearCandidateProbeEdge],
    names: &HashMap<i64, String>,
    entries: &HashMap<String, Entry>,
    scenes: &HashMap<FileId, Vec<SceneHash>>,
    signals: &HashMap<FileId, FingerprintSignals>,
) {
    println!("=== NEAR CANDIDATE PROBE ===");
    println!(
        "relation\tcrop\tdist\tscenes_a\tscenes_b\tcov_min\tcov_ord_min\tord_agree\tstat_a\tstat_b\tedge_d\tcrop_d\ta\tb"
    );
    for edge in candidate_edges {
        let (Some(na), Some(nb)) = (names.get(&edge.a.0), names.get(&edge.b.0)) else {
            continue;
        };
        let rel = match (entries.get(na), entries.get(nb)) {
            (Some(ea), Some(eb)) => format!("{:?}", relation(ea, eb)),
            _ => "Unknown".to_owned(),
        };
        let empty = Vec::new();
        let sa = scenes.get(&edge.a).unwrap_or(&empty);
        let sb = scenes.get(&edge.b).unwrap_or(&empty);

        let cov = coverage(sa, sb, false).min(coverage(sb, sa, false));
        let cov_ord = coverage(sa, sb, true).min(coverage(sb, sa, true));
        let ord_agree = scene_order_agreement(sa, sb).min(scene_order_agreement(sb, sa));
        let stat_a = static_run_ratio(sa);
        let stat_b = static_run_ratio(sb);

        let (edge_d_str, crop_d_str) = match (signals.get(&edge.a), signals.get(&edge.b)) {
            (Some(first_sig), Some(second_sig)) => {
                let ed = (first_sig.edge_hash ^ second_sig.edge_hash).count_ones();
                let cd = (first_sig.center_crop_phash ^ second_sig.center_crop_phash).count_ones();
                (format!("{ed}"), format!("{cd}"))
            }
            _ => ("-".to_owned(), "-".to_owned()),
        };

        let crop_label = if edge.is_crop { "Crop" } else { "Full" };

        println!(
            "{rel}\t{crop_label}\t{}\t{}\t{}\t{cov:.2}\t{cov_ord:.2}\t{ord_agree:.2}\t{stat_a:.2}\t{stat_b:.2}\t{edge_d_str}\t{crop_d_str}\t{na}\t{nb}",
            edge.distance,
            sa.len(),
            sb.len()
        );
    }
}

fn print_near_false_positives(
    near_fps: &[(&'static str, FileId, FileId)],
    scenes: &HashMap<FileId, Vec<SceneHash>>,
    direct_near_edges: &HashMap<(FileId, FileId), SimilarityEdge>,
    cand_distances: &HashMap<(FileId, FileId), u32>,
    full_hashes: &HashMap<FileId, u64>,
) {
    println!("\n=== FALSE POSITIVES BREAKDOWN: NEAR ===");
    println!(
        "stage\tfile_a_id\tfile_b_id\tcand_dist\tcov_a_to_b_pct\tcov_b_to_a_pct\tacceptance_mode"
    );

    let mut direct_near_count = 0usize;
    let mut trans_near_count = 0usize;

    for &(_stage, a_id, b_id) in near_fps {
        let empty = Vec::new();
        let sa = scenes.get(&a_id).unwrap_or(&empty);
        let sb = scenes.get(&b_id).unwrap_or(&empty);

        let pa: Vec<u64> = sa.iter().map(|s| s.phash).filter(|&p| p != 0).collect();
        let pb: Vec<u64> = sb.iter().map(|s| s.phash).filter(|&p| p != 0).collect();
        let ba = body_scenes(&pa);
        let bb = body_scenes(&pb);
        let cov_a_to_b = direct_scene_coverage_pct(ba, bb);
        let cov_b_to_a = direct_scene_coverage_pct(bb, ba);

        let is_direct = direct_near_edges.contains_key(&(a_id, b_id));
        if is_direct {
            direct_near_count += 1;
        } else {
            trans_near_count += 1;
        }
        let mode = if is_direct {
            "direct"
        } else {
            "transitive_only"
        };

        let cand_dist = if let Some(&d) = cand_distances.get(&(a_id, b_id)) {
            format!("{d}")
        } else if let (Some(&ha), Some(&hb)) = (full_hashes.get(&a_id), full_hashes.get(&b_id)) {
            format!("{}", (ha ^ hb).count_ones())
        } else {
            "-".to_string()
        };

        println!(
            "near\t{}\t{}\t{cand_dist}\t{cov_a_to_b:.1}%\t{cov_b_to_a:.1}%\t{mode}",
            a_id.0, b_id.0
        );
    }
    println!(
        "near_fps_counts\tdirect={direct_near_count}\ttransitive_only={trans_near_count}\ttotal={}",
        near_fps.len()
    );
}

fn print_partial_false_positives(
    partial_fps: &[(&'static str, FileId, FileId)],
    scenes: &HashMap<FileId, Vec<SceneHash>>,
    direct_partial_edges: &HashMap<(FileId, FileId), SimilarityEdge>,
    key_df: &HashMap<u64, usize>,
) {
    println!("\n=== FALSE POSITIVES BREAKDOWN: PARTIAL ===");
    println!(
        "stage\tfile_a_id\tfile_b_id\tmatched_scenes\tclip_dense_ms\tlargest_missed_gap_ms\tkey_df"
    );

    for &(stage, a_id, b_id) in partial_fps {
        let empty = Vec::new();
        let sa = scenes.get(&a_id).unwrap_or(&empty);
        let sb = scenes.get(&b_id).unwrap_or(&empty);

        let (matched_count, clip_dense_ms, max_gap_ms, matched_keys) =
            if let Some(edge) = direct_partial_edges.get(&(a_id, b_id)) {
                if let Some(span) = &edge.partial_span {
                    let dense = span.clip_end_ms.saturating_sub(span.clip_start_ms);
                    let (_m, _cd, mg, mk) = compute_pair_alignment_metrics(sa, sb, 10);
                    (span.matched_scenes, dense, mg, mk)
                } else {
                    compute_pair_alignment_metrics(sa, sb, 10)
                }
            } else {
                compute_pair_alignment_metrics(sa, sb, 10)
            };

        let max_df = matched_keys
            .iter()
            .map(|k| key_df.get(k).copied().unwrap_or(0))
            .max()
            .unwrap_or(0);

        println!(
            "{stage}\t{}\t{}\t{matched_count}\t{clip_dense_ms}\t{max_gap_ms}\t{max_df}",
            a_id.0, b_id.0
        );
    }
}

fn print_positive_controls(
    manifest_entries: &[Entry],
    names: &HashMap<i64, String>,
    detected_pairs: &BTreeSet<(FileId, FileId)>,
) {
    let mut dup_total = 0usize;
    let mut dup_found = 0usize;
    let mut clip_total = 0usize;
    let mut clip_found = 0usize;

    let id_by_name: HashMap<&str, FileId> = names
        .iter()
        .map(|(&id, name)| (name.as_str(), FileId(id)))
        .collect();

    for (i, ea) in manifest_entries.iter().enumerate() {
        for eb in &manifest_entries[i + 1..] {
            let rel = relation(ea, eb);
            let (target_total, target_found) = match rel {
                Relation::Dup => (&mut dup_total, &mut dup_found),
                Relation::Clip => (&mut clip_total, &mut clip_found),
                _ => continue,
            };
            *target_total += 1;

            if let (Some(&ida), Some(&idb)) = (
                id_by_name.get(ea.file.as_str()),
                id_by_name.get(eb.file.as_str()),
            ) {
                let pair = if ida.0 <= idb.0 {
                    (ida, idb)
                } else {
                    (idb, ida)
                };
                if detected_pairs.contains(&pair) {
                    *target_found += 1;
                }
            }
        }
    }

    println!("\n=== POSITIVE CONTROLS ===");
    println!("dup_recall: {dup_found} / {dup_total}");
    println!("clip_recall: {clip_found} / {clip_total}");
    let all_detected = dup_found == dup_total && clip_found == clip_total && dup_total > 0;
    println!("all_positive_controls_detected: {all_detected}");
}

fn compute_key_df(scenes: &HashMap<FileId, Vec<SceneHash>>) -> HashMap<u64, usize> {
    let mut key_df: HashMap<u64, usize> = HashMap::new();
    for sc_list in scenes.values() {
        let mut seen_phash = BTreeSet::new();
        for s in sc_list {
            seen_phash.insert(s.phash);
        }
        for p in seen_phash {
            *key_df.entry(p).or_default() += 1;
        }
    }
    key_df
}

type FalsePositiveEntry = (&'static str, FileId, FileId);
type DetectedPairs = BTreeSet<(FileId, FileId)>;

fn collect_detected_and_fps(
    groups: &[(DuplicateGroup, Vec<FileId>)],
    names: &HashMap<i64, String>,
    entries: &HashMap<String, Entry>,
) -> (DetectedPairs, Vec<FalsePositiveEntry>) {
    let mut false_positives = Vec::new();
    let mut detected_pairs = BTreeSet::new();

    for (group, members) in groups {
        let stage = match group.trust_level {
            TrustLevel::Exact => "exact",
            TrustLevel::VeryLikely if group.non_transitive => "whole",
            TrustLevel::VeryLikely => "near",
            TrustLevel::Possible => "partial",
        };

        for (i, a_id) in members.iter().enumerate() {
            for b_id in &members[i + 1..] {
                let (min_id, max_id) = if a_id.0 <= b_id.0 {
                    (*a_id, *b_id)
                } else {
                    (*b_id, *a_id)
                };
                detected_pairs.insert((min_id, max_id));

                let (Some(na), Some(nb)) = (names.get(&min_id.0), names.get(&max_id.0)) else {
                    continue;
                };

                let rel = match (entries.get(na), entries.get(nb)) {
                    (Some(ea), Some(eb)) => relation(ea, eb),
                    _ => Relation::None,
                };

                if rel == Relation::None {
                    false_positives.push((stage, min_id, max_id));
                }
            }
        }
    }

    false_positives.sort_by_key(|&(stage, a, b)| (stage, a.0, b.0));
    false_positives.dedup();

    (detected_pairs, false_positives)
}

fn run(db_path: &Path, manifest_path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(manifest_path).map_err(|e| e.to_string())?;
    let manifest_entries = parse_manifest(&text)?;
    let entries: HashMap<String, Entry> = manifest_entries
        .iter()
        .map(|e| (e.file.clone(), e.clone()))
        .collect();

    let db = open_file(db_path).map_err(|e| e.to_string())?;
    let active_files = FilesRepo::new(db.conn())
        .list_active()
        .map_err(|e| e.to_string())?;
    let names: HashMap<i64, String> = active_files
        .iter()
        .map(|f| {
            let name = Path::new(f.path.as_str())
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            (f.id.0, name)
        })
        .collect();

    let repo = FingerprintsRepo::new(db.conn());
    let mut scenes = HashMap::new();
    for (id, blob) in repo.list_active_tier2().map_err(|e| e.to_string())? {
        let fp = decode_tier2(&blob).map_err(|e| e.to_string())?;
        scenes.insert(id, informative(&fp.scenes));
    }

    let key_df = compute_key_df(&scenes);

    let signals_repo = FingerprintSignalsRepo::new(db.conn());
    let mut signals: HashMap<FileId, FingerprintSignals> = HashMap::new();
    for f in &active_files {
        if let Ok(Some(sig)) = signals_repo.get(f.id) {
            signals.insert(f.id, sig);
        }
    }

    // 1. Near 후보 edge 분석 (Crop 후보 포함)
    let candidate_edges =
        probe_near_candidate_edges(&db, LshParams::default()).map_err(|e| e.to_string())?;

    print_near_candidates(&candidate_edges, &names, &entries, &scenes, &signals);

    // Tier 1 pHash 로드 (full-hash 거리 계산용)
    let mut full_hashes: HashMap<FileId, u64> = HashMap::new();
    for (id, blob) in repo.list_active_tier1().map_err(|e| e.to_string())? {
        if let Ok(fp) = decode_tier1(&blob) {
            full_hashes.insert(id, fp.global_phash);
        }
    }

    // Similarity edges 로드 (직접 연결 여부 확인용)
    let edges_repo = SimilarityEdgesRepo::new(db.conn());
    let near_edges = edges_repo
        .list_by_trust(TrustLevel::VeryLikely)
        .unwrap_or_default();
    let mut direct_near_edges = HashMap::new();
    for edge in near_edges {
        let (a, b) = if edge.file_a.0 <= edge.file_b.0 {
            (edge.file_a, edge.file_b)
        } else {
            (edge.file_b, edge.file_a)
        };
        direct_near_edges.insert((a, b), edge);
    }

    let partial_edges = edges_repo
        .list_by_trust(TrustLevel::Possible)
        .unwrap_or_default();
    let mut direct_partial_edges = HashMap::new();
    for edge in partial_edges {
        let (a, b) = if edge.file_a.0 <= edge.file_b.0 {
            (edge.file_a, edge.file_b)
        } else {
            (edge.file_b, edge.file_a)
        };
        direct_partial_edges.insert((a, b), edge);
    }

    let mut cand_distances = HashMap::new();
    for edge in &candidate_edges {
        let (a, b) = if edge.a.0 <= edge.b.0 {
            (edge.a, edge.b)
        } else {
            (edge.b, edge.a)
        };
        cand_distances.insert((a, b), edge.distance);
    }

    // 2. DB 오탐 쌍 원인 분해 (False Positives Breakdown)
    let groups = DuplicateGroupsRepo::new(db.conn())
        .list_all_with_members()
        .map_err(|e| e.to_string())?;

    let (detected_pairs, false_positives) = collect_detected_and_fps(&groups, &names, &entries);

    let (near_fps, partial_fps): (Vec<_>, Vec<_>) = false_positives
        .into_iter()
        .partition(|&(stage, _, _)| stage == "near");

    print_near_false_positives(
        &near_fps,
        &scenes,
        &direct_near_edges,
        &cand_distances,
        &full_hashes,
    );

    print_partial_false_positives(&partial_fps, &scenes, &direct_partial_edges, &key_df);

    // 3. 양성 대조군(Positive Controls) 검출 여부 보고
    print_positive_controls(&manifest_entries, &names, &detected_pairs);

    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let (Some(db), Some(manifest)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: near_verify_probe <db_path> <manifest.tsv>");
        return ExitCode::FAILURE;
    };
    match run(Path::new(db), Path::new(manifest)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("near_verify_probe failed: {e}");
            ExitCode::FAILURE
        }
    }
}
