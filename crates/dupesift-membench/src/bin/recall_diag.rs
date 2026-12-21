//! Comprehensive recall and miss diagnostic tool.
//!
//! Investigates:
//! 1. Detailed breakdown of all misses on baseline DBs (VCSL, FIVR, Synthetic)
//! 2. 10s guard behavior on Dev vs Holdout and Real datasets
//! 3. Bottom subtitle bar view simulation (crop70 in tier2, and top75/top70 extraction)

#![allow(clippy::all)]
#![allow(clippy::pedantic)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use dupesift_core::types::FileId;
use dupesift_db::open_file;
use dupesift_db::repo::{DuplicateGroupsRepo, FilesRepo, FingerprintsRepo};
use dupesift_fingerprint::CropHashes;
use dupesift_fingerprint::format::{decode_tier1_with_crops, decode_tier2_with_views};
use dupesift_fingerprint::tier1::{GrayFrame, hamming_distance, phash_frames};
use dupesift_fingerprint::tier2::SceneHash;
use dupesift_membench::eval::real::vcsl_category;
use dupesift_membench::eval::{Relation, canonical_pair, parse_manifest, relation};

const VOTE_BUCKET_MS: i64 = 1000;
const SYNTHETIC_SPLITS_JSON: &str = include_str!("../../splits/synthetic_splits.json");

#[derive(Clone, Debug)]
pub struct LoadedFile {
    pub id: FileId,
    pub name: String,
    pub stem: String,
    pub duration_ms: u64,
    pub global_phash: u64,
    pub global_crops: Option<CropHashes>,
    pub scenes: Vec<SceneHash>,
    pub crops: Vec<CropHashes>,
    pub mirrors: Vec<dupesift_fingerprint::MirrorHashes>,
}

#[derive(Default)]
pub struct LoadedDb {
    pub files: Vec<LoadedFile>,
    pub file_by_stem: HashMap<String, usize>,
    pub file_by_name: HashMap<String, usize>,
    pub file_by_id: HashMap<FileId, usize>,
    pub detected_pairs: BTreeSet<(String, String)>,
}

pub fn load_db_full(db_path: &Path) -> Result<LoadedDb, String> {
    let db = open_file(db_path).map_err(|e| format!("DB open failed: {e}"))?;
    let active_files = FilesRepo::new(db.conn())
        .list_active()
        .map_err(|e| format!("list_active failed: {e}"))?;

    let fp_repo = FingerprintsRepo::new(db.conn());
    let t1_map = fp_repo
        .list_active_tier1()
        .map_err(|e| format!("list tier1: {e}"))?;
    let t2_map = fp_repo
        .list_active_tier2()
        .map_err(|e| format!("list tier2: {e}"))?;

    let mut t1_decoded = HashMap::new();
    for (id, blob) in t1_map {
        if let Ok((t1, crops)) = decode_tier1_with_crops(&blob) {
            t1_decoded.insert(id, (t1, crops));
        }
    }

    let mut t2_decoded = HashMap::new();
    for (id, blob) in t2_map {
        if let Ok((t2, crops, mirrors)) = decode_tier2_with_views(&blob) {
            t2_decoded.insert(id, (t2, crops, mirrors));
        }
    }

    let mut loaded = LoadedDb::default();
    for f in active_files {
        let name = Path::new(f.path.as_str())
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = Path::new(f.path.as_str())
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();

        let (duration_ms, global_phash, global_crops) = match t1_decoded.get(&f.id) {
            Some((t1, crops)) => (t1.duration_ms, t1.global_phash, *crops),
            None => (0, 0, None),
        };

        let (scenes, crops, mirrors) = match t2_decoded.remove(&f.id) {
            Some((t2, crops, mirrors)) => (t2.scenes, crops, mirrors),
            None => (Vec::new(), Vec::new(), Vec::new()),
        };

        let idx = loaded.files.len();
        loaded.files.push(LoadedFile {
            id: f.id,
            name: name.clone(),
            stem: stem.clone(),
            duration_ms,
            global_phash,
            global_crops,
            scenes,
            crops,
            mirrors,
        });
        loaded.file_by_stem.insert(stem, idx);
        loaded.file_by_name.insert(name, idx);
        loaded.file_by_id.insert(f.id, idx);
    }

    // Load detected pairs
    let groups_repo = DuplicateGroupsRepo::new(db.conn());
    if let Ok(groups) = groups_repo.list_all_with_members() {
        for (_g, members) in groups {
            for i in 0..members.len() {
                for j in i + 1..members.len() {
                    let fa = &loaded.files[loaded.file_by_id[&members[i]]];
                    let fb = &loaded.files[loaded.file_by_id[&members[j]]];
                    loaded
                        .detected_pairs
                        .insert(canonical_pair(&fa.stem, &fb.stem));
                    loaded
                        .detected_pairs
                        .insert(canonical_pair(&fa.name, &fb.name));
                }
            }
        }
    }

    Ok(loaded)
}

#[derive(Debug, Clone)]
pub struct DetailedPairTrace {
    pub stem_a: String,
    pub stem_b: String,
    pub duration_a: u64,
    pub duration_b: u64,
    pub scenes_a: usize,
    pub scenes_b: usize,
    // Whole
    pub whole_scene_ratio: f64,
    pub whole_min_dist: u32,
    // Near
    pub near_global_dist: u32,
    pub near_crop_dist: u32,
    pub near_body_cov_a: f64,
    pub near_body_cov_b: f64,
    pub near_min_scene_dist: u32,
    // Partial
    pub c10_count: usize,
    pub lsh_band_match: bool,
    pub best_offset_ms: i64,
    pub best_offset_votes: usize,
    pub best_offset_matched: usize,
    pub spanned_ms: u64,
    pub covered_ms: u64,
    pub total_clip_ms: u64,
    pub ten_sec_guard_blocks: bool,
    pub explained_x1000: u32,
    pub equal_length: bool,
    // Final diagnosis
    pub deciding_stage: String,
    pub deciding_metric: String,
}

pub fn trace_pair(fa: &LoadedFile, fb: &LoadedFile) -> DetailedPairTrace {
    let len_a = fa.scenes.len();
    let len_b = fb.scenes.len();
    let (clip, source) = if len_a <= len_b { (fa, fb) } else { (fb, fa) };

    // 1. Whole
    let whole_scene_ratio = if len_a.max(len_b) > 0 {
        len_a.min(len_b) as f64 / len_a.max(len_b) as f64
    } else {
        0.0
    };

    let mut whole_min_dist = 64u32;
    for sa in &fa.scenes {
        if sa.phash == 0 {
            continue;
        }
        for sb in &fb.scenes {
            if sb.phash == 0 {
                continue;
            }
            let d = hamming_distance(sa.phash, sb.phash);
            if d < whole_min_dist {
                whole_min_dist = d;
            }
        }
    }

    // 2. Near
    let near_global_dist = hamming_distance(fa.global_phash, fb.global_phash);
    let mut near_crop_dist = 64u32;
    if let (Some(ca), Some(cb)) = (fa.global_crops, fb.global_crops) {
        for v in 0..2 {
            near_crop_dist = near_crop_dist
                .min(hamming_distance(ca[v], fb.global_phash))
                .min(hamming_distance(fa.global_phash, cb[v]));
        }
    }

    let body_a: Vec<u64> = {
        let inf: Vec<u64> = fa
            .scenes
            .iter()
            .map(|s| s.phash)
            .filter(|&p| p != 0)
            .collect();
        let edge = inf.len() * 20 / 100;
        if inf.len() >= 3 && inf.len() > 2 * edge {
            inf[edge..inf.len() - edge].to_vec()
        } else {
            inf
        }
    };
    let body_b: Vec<u64> = {
        let inf: Vec<u64> = fb
            .scenes
            .iter()
            .map(|s| s.phash)
            .filter(|&p| p != 0)
            .collect();
        let edge = inf.len() * 20 / 100;
        if inf.len() >= 3 && inf.len() > 2 * edge {
            inf[edge..inf.len() - edge].to_vec()
        } else {
            inf
        }
    };

    let count_cov = |from: &[u64], to: &[u64]| -> f64 {
        if from.is_empty() {
            return 0.0;
        }
        let matched = from
            .iter()
            .filter(|&&s| to.iter().any(|&o| hamming_distance(s, o) <= 6))
            .count();
        matched as f64 / from.len() as f64
    };
    let near_body_cov_a = count_cov(&body_a, &body_b);
    let near_body_cov_b = count_cov(&body_b, &body_a);

    let mut near_min_scene_dist = 64u32;
    for &ha in &body_a {
        for &hb in &body_b {
            let d = hamming_distance(ha, hb);
            if d < near_min_scene_dist {
                near_min_scene_dist = d;
            }
        }
    }

    // 3. Partial
    let mut c10_count = 0usize;
    let mut lsh_band_match = false;
    let mut votes_map = HashMap::<i64, Vec<(usize, usize)>>::new();

    for (qi, q) in clip.scenes.iter().enumerate() {
        if q.phash == 0 {
            continue;
        }
        for (si, s) in source.scenes.iter().enumerate() {
            if s.phash == 0 {
                continue;
            }
            let d = hamming_distance(q.phash, s.phash);
            if d <= 10 {
                c10_count += 1;
                for band in 0..8 {
                    let qa = (q.phash >> (band * 8)) & 0xFF;
                    let sa_val = (s.phash >> (band * 8)) & 0xFF;
                    if qa == sa_val {
                        lsh_band_match = true;
                    }
                }
                let raw_diff = (s.timestamp_ms as i64) - (q.timestamp_ms as i64);
                let center_bucket = raw_diff.div_euclid(VOTE_BUCKET_MS);
                for b in (center_bucket - 2)..=(center_bucket + 2) {
                    votes_map.entry(b).or_default().push((qi, si));
                }
            }
        }
    }

    let (best_offset_ms, best_offset_votes, best_matches) = votes_map
        .into_iter()
        .max_by_key(|(_, list)| list.len())
        .map(|(b, list)| (b * VOTE_BUCKET_MS, list.len(), list))
        .unwrap_or((0, 0, Vec::new()));

    let mut unique_matched_clip_scenes = BTreeSet::new();
    let mut sorted_clip_indices = Vec::new();
    for (qi, _) in &best_matches {
        unique_matched_clip_scenes.insert(*qi);
        sorted_clip_indices.push(*qi);
    }
    sorted_clip_indices.sort_unstable();
    sorted_clip_indices.dedup();
    let best_offset_matched = unique_matched_clip_scenes.len();

    let spanned_ms = if sorted_clip_indices.len() >= 2 {
        clip.scenes[*sorted_clip_indices.last().unwrap()]
            .timestamp_ms
            .saturating_sub(clip.scenes[sorted_clip_indices[0]].timestamp_ms)
    } else {
        0
    };

    // Dense calculation over matches (max_missed_scenes = 12)
    let mut covered_ms = 0u64;
    for pair in sorted_clip_indices.windows(2) {
        let missed = clip.scenes[pair[0] + 1..pair[1]]
            .iter()
            .filter(|s| s.phash != 0)
            .count();
        if missed <= 12 {
            covered_ms += clip.scenes[pair[1]]
                .timestamp_ms
                .saturating_sub(clip.scenes[pair[0]].timestamp_ms);
        }
    }

    let total_clip_ms = if let (Some(first), Some(last)) = (
        clip.scenes.iter().find(|s| s.phash != 0),
        clip.scenes.iter().rfind(|s| s.phash != 0),
    ) {
        last.timestamp_ms.saturating_sub(first.timestamp_ms)
    } else {
        clip.duration_ms
    };

    let ten_sec_guard_blocks = covered_ms < 10_000
        && total_clip_ms >= 12_000
        && (covered_ms * 1000) < (total_clip_ms * 750);

    let explained_x1000 = if total_clip_ms > 0 {
        ((covered_ms as f64 / total_clip_ms as f64) * 1000.0) as u32
    } else {
        0
    };

    let equal_length = len_a == len_b;

    // Determine Deciding Stage & Metric
    let (deciding_stage, deciding_metric) = if c10_count == 0 {
        (
            "Stage 1 (Candidate not found)".to_string(),
            format!("Scene distance > 10 (min_dist={whole_min_dist})"),
        )
    } else if !lsh_band_match {
        (
            "Stage 1 (LSH band miss)".to_string(),
            format!("c10={c10_count} matches exist, but 0 shared bands"),
        )
    } else if best_offset_votes < 3 {
        (
            "Stage 2 (Alignment votes < 3)".to_string(),
            format!("best_votes={best_offset_votes} < 3 (c10={c10_count})"),
        )
    } else if best_offset_matched < 3 {
        (
            "Stage 2 (Matched scenes < 3)".to_string(),
            format!("matched={best_offset_matched} < 3"),
        )
    } else if spanned_ms < 1000 {
        (
            "Stage 2 (Span < 1s)".to_string(),
            format!("spanned={spanned_ms}ms < 1000ms"),
        )
    } else if ten_sec_guard_blocks {
        (
            "Stage 3 (10s Guard)".to_string(),
            format!(
                "covered={covered_ms}ms < 10s on total={total_clip_ms}ms (ratio={:.1}% < 75%)",
                covered_ms as f64 * 100.0 / total_clip_ms as f64
            ),
        )
    } else if explained_x1000 < 380 {
        (
            "Stage 3 (Explained time < 380‰)".to_string(),
            format!(
                "exp={explained_x1000}‰ < 380‰ (covered={covered_ms}ms / total={total_clip_ms}ms)"
            ),
        )
    } else if equal_length {
        (
            "Stage 0 (Equal Length)".to_string(),
            format!("len_a == len_b == {len_a} (ordering skipped)"),
        )
    } else {
        (
            "Passed (or other filter)".to_string(),
            format!("exp={explained_x1000}‰, covered={covered_ms}ms"),
        )
    };

    DetailedPairTrace {
        stem_a: fa.stem.clone(),
        stem_b: fb.stem.clone(),
        duration_a: fa.duration_ms,
        duration_b: fb.duration_ms,
        scenes_a: len_a,
        scenes_b: len_b,
        whole_scene_ratio,
        whole_min_dist,
        near_global_dist,
        near_crop_dist,
        near_body_cov_a,
        near_body_cov_b,
        near_min_scene_dist,
        c10_count,
        lsh_band_match,
        best_offset_ms,
        best_offset_votes,
        best_offset_matched,
        spanned_ms,
        covered_ms,
        total_clip_ms,
        ten_sec_guard_blocks,
        explained_x1000,
        equal_length,
        deciding_stage,
        deciding_metric,
    }
}

// -----------------------------------------------------------------------------
// Part 2: Bottom-subtitle-bar Simulation (Homogeneous Views)
// -----------------------------------------------------------------------------

/// Evaluate homogeneous matching between two files using a selected view:
/// view_idx 0: Full frame (`s.phash`)
/// view_idx 1: Crop 85% (`crops[i][0]`)
/// view_idx 2: Crop 70% (`crops[i][1]`)
pub fn match_homogeneous_view(
    fa: &LoadedFile,
    fb: &LoadedFile,
    view_idx: usize,
) -> (bool, usize, usize, u64, u32) {
    let get_hash = |f: &LoadedFile, idx: usize| -> u64 {
        match view_idx {
            0 => f.scenes[idx].phash,
            1 => f.crops.get(idx).map_or(0, |c| c[0]),
            2 => f.crops.get(idx).map_or(0, |c| c[1]),
            _ => 0,
        }
    };

    let len_a = fa.scenes.len();
    let len_b = fb.scenes.len();
    let (clip, source) = if len_a <= len_b { (fa, fb) } else { (fb, fa) };

    let mut votes_map = HashMap::<i64, Vec<(usize, usize)>>::new();
    let mut _c10 = 0usize;

    for (qi, q) in clip.scenes.iter().enumerate() {
        let q_hash = get_hash(clip, qi);
        if q_hash == 0 {
            continue;
        }
        for (si, s) in source.scenes.iter().enumerate() {
            let s_hash = get_hash(source, si);
            if s_hash == 0 {
                continue;
            }
            let d = hamming_distance(q_hash, s_hash);
            if d <= 10 {
                _c10 += 1;
                let raw_diff = (s.timestamp_ms as i64) - (q.timestamp_ms as i64);
                let center_bucket = raw_diff.div_euclid(VOTE_BUCKET_MS);
                for b in (center_bucket - 2)..=(center_bucket + 2) {
                    votes_map.entry(b).or_default().push((qi, si));
                }
            }
        }
    }

    let (_, best_votes, best_matches) = votes_map
        .into_iter()
        .max_by_key(|(_, list)| list.len())
        .map(|(b, list)| (b * VOTE_BUCKET_MS, list.len(), list))
        .unwrap_or((0, 0, Vec::new()));

    let mut sorted_indices = Vec::new();
    for (qi, _) in &best_matches {
        sorted_indices.push(*qi);
    }
    sorted_indices.sort_unstable();
    sorted_indices.dedup();
    let matched_count = sorted_indices.len();

    let mut covered_ms = 0u64;
    for pair in sorted_indices.windows(2) {
        let missed = clip.scenes[pair[0] + 1..pair[1]]
            .iter()
            .enumerate()
            .filter(|(idx, _)| get_hash(clip, pair[0] + 1 + idx) != 0)
            .count();
        if missed <= 12 {
            covered_ms += clip.scenes[pair[1]]
                .timestamp_ms
                .saturating_sub(clip.scenes[pair[0]].timestamp_ms);
        }
    }

    let total_clip_ms = if let (Some(first), Some(last)) = (
        clip.scenes
            .iter()
            .enumerate()
            .find(|(idx, _)| get_hash(clip, *idx) != 0),
        clip.scenes
            .iter()
            .enumerate()
            .rfind(|(idx, _)| get_hash(clip, *idx) != 0),
    ) {
        last.1.timestamp_ms.saturating_sub(first.1.timestamp_ms)
    } else {
        clip.duration_ms
    };

    let ten_sec_guard =
        covered_ms < 10_000 && total_clip_ms >= 12_000 && covered_ms * 1000 < total_clip_ms * 750;
    let exp_x1000 = if total_clip_ms > 0 {
        ((covered_ms as f64 / total_clip_ms as f64) * 1000.0) as u32
    } else {
        0
    };

    let accepted = best_votes >= 3 && matched_count >= 3 && !ten_sec_guard && exp_x1000 >= 380;
    (accepted, best_votes, matched_count, covered_ms, exp_x1000)
}

/// Both inputs of a diagnostic section, or `None` after saying which one is missing, so a section is
/// never skipped silently.
fn section_inputs<D, E: std::fmt::Display>(
    section: &str,
    db: Result<D, E>,
    text: std::io::Result<String>,
) -> Option<(D, String)> {
    match (db, text) {
        (Ok(db), Ok(text)) => Some((db, text)),
        (db, text) => {
            if let Err(err) = db {
                eprintln!("SKIP {section}: cannot open DB: {err}");
            }
            if let Err(err) = text {
                eprintln!("SKIP {section}: cannot read ground truth: {err}");
            }
            None
        }
    }
}

/// Extract top-75% and top-70% pHashes from video file using FFmpeg
pub fn extract_custom_crop_phashes(video_path: &Path, crop_fraction: f64) -> Vec<(u64, u64)> {
    let crop_filter =
        format!("fps=1,crop=in_w:in_h*{crop_fraction:.2}:0:0,scale=32:32,format=gray");
    let ffmpeg_name = format!("ffmpeg{}", std::env::consts::EXE_SUFFIX);
    let ffmpeg_bin = std::env::var_os("DUPESIFT_FFMPEG_DIR")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(ffmpeg_name);

    let output = Command::new(ffmpeg_bin)
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-i")
        .arg(video_path)
        .arg("-vf")
        .arg(crop_filter)
        .arg("-f")
        .arg("rawvideo")
        .arg("pipe:1")
        .output();

    let mut result = Vec::new();
    match output {
        Ok(out) if !out.status.success() => {
            eprintln!(
                "crop pHash: ffmpeg failed ({}) for {}: {}",
                out.status,
                video_path.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Err(err) => eprintln!("crop pHash: cannot run ffmpeg: {err}"),
        Ok(out) => {
            let bytes = out.stdout;
            let frame_size = 32 * 32;
            let num_frames = bytes.len() / frame_size;
            for i in 0..num_frames {
                let slice = &bytes[i * frame_size..(i + 1) * frame_size];
                let gf = GrayFrame {
                    width: 32,
                    height: 32,
                    pixels: slice,
                };
                let phash = phash_frames(&[gf]);
                let ts = (i as u64) * 1000;
                result.push((ts, phash));
            }
        }
    }
    result
}

// -----------------------------------------------------------------------------
// Part 3: 10s Guard Sweep & Evaluation
// -----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct GuardThresholds {
    pub min_covered_ms: u64,
    pub min_total_ms: u64,
    pub min_ratio_x1000: u64,
}

impl Default for GuardThresholds {
    fn default() -> Self {
        Self {
            min_covered_ms: 10_000,
            min_total_ms: 12_000,
            min_ratio_x1000: 750,
        }
    }
}

pub fn evaluate_pair_with_guard(
    clip: &LoadedFile,
    source: &LoadedFile,
    guard: Option<GuardThresholds>,
) -> (bool, u64, u32) {
    let mut votes_map = HashMap::<i64, Vec<(usize, usize)>>::new();

    for (qi, q) in clip.scenes.iter().enumerate() {
        if q.phash == 0 {
            continue;
        }
        for (si, s) in source.scenes.iter().enumerate() {
            if s.phash == 0 {
                continue;
            }
            let d = hamming_distance(q.phash, s.phash);
            if d <= 10 {
                let raw_diff = (s.timestamp_ms as i64) - (q.timestamp_ms as i64);
                let center_bucket = raw_diff.div_euclid(VOTE_BUCKET_MS);
                for b in (center_bucket - 2)..=(center_bucket + 2) {
                    votes_map.entry(b).or_default().push((qi, si));
                }
            }
        }
    }

    let (_, best_votes, best_matches) = votes_map
        .into_iter()
        .max_by_key(|(_, list)| list.len())
        .map(|(b, list)| (b * VOTE_BUCKET_MS, list.len(), list))
        .unwrap_or((0, 0, Vec::new()));

    let mut sorted_indices = Vec::new();
    for (qi, _) in &best_matches {
        sorted_indices.push(*qi);
    }
    sorted_indices.sort_unstable();
    sorted_indices.dedup();
    let matched_count = sorted_indices.len();

    let mut covered_ms = 0u64;
    for pair in sorted_indices.windows(2) {
        let missed = clip.scenes[pair[0] + 1..pair[1]]
            .iter()
            .filter(|s| s.phash != 0)
            .count();
        if missed <= 12 {
            covered_ms += clip.scenes[pair[1]]
                .timestamp_ms
                .saturating_sub(clip.scenes[pair[0]].timestamp_ms);
        }
    }

    let total_clip_ms = if let (Some(first), Some(last)) = (
        clip.scenes.iter().find(|s| s.phash != 0),
        clip.scenes.iter().rfind(|s| s.phash != 0),
    ) {
        last.timestamp_ms.saturating_sub(first.timestamp_ms)
    } else {
        clip.duration_ms
    };

    let blocked_by_guard = if let Some(g) = guard {
        covered_ms < g.min_covered_ms
            && total_clip_ms >= g.min_total_ms
            && covered_ms * 1000 < total_clip_ms * g.min_ratio_x1000
    } else {
        false
    };

    let exp_x1000 = if total_clip_ms > 0 {
        ((covered_ms as f64 / total_clip_ms as f64) * 1000.0) as u32
    } else {
        0
    };

    let accepted = best_votes >= 3 && matched_count >= 3 && !blocked_by_guard && exp_x1000 >= 380;
    (accepted, covered_ms, exp_x1000)
}

fn main() -> ExitCode {
    println!("=== Comprehensive Dupesift Recall & Miss Diagnosis ===");

    // -------------------------------------------------------------------------
    // 1. VCSL Diagnostics
    // -------------------------------------------------------------------------
    println!("\n=======================================================");
    println!(">>> 1. VCSL MISSES DIAGNOSIS (25 misses out of 151) <<<");
    println!("=======================================================");
    let vcsl_db_str = std::env::var("VCSL_DB_PATH")
        .unwrap_or_else(|_| "data/eval/run_baseline_vcsl/dupesift.db".into());
    let vcsl_db_path = Path::new(&vcsl_db_str);
    let real_root = std::env::var_os("DUPESIFT_REAL_EVAL_DIR")
        .map_or_else(|| PathBuf::from("data/eval/real"), PathBuf::from);
    let vcsl_gt_path = real_root.join("vcsl/ground_truth.json");
    if let Some((db, gt_text)) = section_inputs(
        "VCSL",
        load_db_full(vcsl_db_path),
        std::fs::read_to_string(&vcsl_gt_path),
    ) {
        if let Ok(gt_val) = serde_json::from_str::<serde_json::Value>(&gt_text) {
            let mut missed_by_cat = BTreeMap::<String, Vec<DetailedPairTrace>>::new();
            if let Some(pos_list) = gt_val["positive_pairs"].as_array() {
                for p in pos_list {
                    let qa = p["query_id"].as_str().unwrap_or_default();
                    let ra = p["reference_id"].as_str().unwrap_or_default();
                    if qa == ra {
                        continue;
                    } // excluded self-pair
                    let pair = canonical_pair(qa, ra);
                    let qs = p["query_set"].as_str().unwrap_or_default();
                    let cat = vcsl_category(qs).to_string();

                    // Note: check detected pairs directly OR exact twin propagation
                    if !db.detected_pairs.contains(&pair) {
                        if let (Some(&ia), Some(&ib)) =
                            (db.file_by_stem.get(qa), db.file_by_stem.get(ra))
                        {
                            let trace = trace_pair(&db.files[ia], &db.files[ib]);
                            missed_by_cat.entry(cat).or_default().push(trace);
                        }
                    }
                }
            }

            for (cat, traces) in &missed_by_cat {
                println!("\n[Category: {}] ({} misses)", cat, traces.len());
                let mut stage_counts = BTreeMap::<String, usize>::new();
                for t in traces {
                    *stage_counts.entry(t.deciding_stage.clone()).or_default() += 1;
                }
                for (st, cnt) in &stage_counts {
                    println!("  * {st}: {cnt} pairs");
                }
                for t in traces {
                    println!(
                        "    - {} <-> {}: [{}] {}",
                        &t.stem_a[..8],
                        &t.stem_b[..8],
                        t.deciding_stage,
                        t.deciding_metric
                    );
                    println!(
                        "        dur=({:.1}s,{:.1}s) scenes=({},{}) c10={} lsh={} best_votes={} matched={} cov={:.1}s total={:.1}s exp={}% 10s_guard={}",
                        t.duration_a as f64 / 1000.0,
                        t.duration_b as f64 / 1000.0,
                        t.scenes_a,
                        t.scenes_b,
                        t.c10_count,
                        t.lsh_band_match,
                        t.best_offset_votes,
                        t.best_offset_matched,
                        t.covered_ms as f64 / 1000.0,
                        t.total_clip_ms as f64 / 1000.0,
                        t.explained_x1000 as f64 / 10.0,
                        t.ten_sec_guard_blocks
                    );
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // 2. FIVR Diagnostics
    // -------------------------------------------------------------------------
    println!("\n=======================================================");
    println!(">>> 2. FIVR MISSES DIAGNOSIS (1 ND, 29 DS) <<<");
    println!("=======================================================");
    let fivr_db_str = std::env::var("FIVR_DB_PATH")
        .unwrap_or_else(|_| "data/eval/run_baseline_fivr/dupesift.db".into());
    let fivr_db_path = Path::new(&fivr_db_str);
    let fivr_gt_path = real_root.join("fivr/ground_truth.json");
    if let Some((db, gt_text)) = section_inputs(
        "FIVR",
        load_db_full(fivr_db_path),
        std::fs::read_to_string(fivr_gt_path),
    ) {
        if let Ok(gt_val) = serde_json::from_str::<serde_json::Value>(&gt_text) {
            // ND
            let mut nd_traces = Vec::new();
            if let Some(pos_list) = gt_val["positive_pairs"].as_array() {
                for p in pos_list {
                    let qa = p["query_id"].as_str().unwrap_or_default();
                    let ra = p["target_id"].as_str().unwrap_or_default();
                    let pair = canonical_pair(qa, ra);
                    if !db.detected_pairs.contains(&pair) {
                        if let (Some(&ia), Some(&ib)) =
                            (db.file_by_stem.get(qa), db.file_by_stem.get(ra))
                        {
                            nd_traces.push(trace_pair(&db.files[ia], &db.files[ib]));
                        }
                    }
                }
            }
            println!(
                "\n[FIVR Near-Duplicate (ND) Misses: {} / 7]",
                nd_traces.len()
            );
            for t in &nd_traces {
                println!(
                    "  * {} <-> {}: [{}] {}",
                    t.stem_a, t.stem_b, t.deciding_stage, t.deciding_metric
                );
                println!(
                    "      dur=({:.1}s,{:.1}s) scenes=({},{}) c10={} lsh={} votes={} matched={} cov={:.1}s total={:.1}s exp={}% 10s_guard={}",
                    t.duration_a as f64 / 1000.0,
                    t.duration_b as f64 / 1000.0,
                    t.scenes_a,
                    t.scenes_b,
                    t.c10_count,
                    t.lsh_band_match,
                    t.best_offset_votes,
                    t.best_offset_matched,
                    t.covered_ms as f64 / 1000.0,
                    t.total_clip_ms as f64 / 1000.0,
                    t.explained_x1000 as f64 / 10.0,
                    t.ten_sec_guard_blocks
                );
            }

            // DS
            let mut ds_traces = Vec::new();
            if let Some(neg_list) = gt_val["hard_negative_pairs"].as_array() {
                for p in neg_list {
                    if p["label"].as_str() == Some("DS") {
                        let qa = p["query_id"].as_str().unwrap_or_default();
                        let ra = p["target_id"].as_str().unwrap_or_default();
                        let pair = canonical_pair(qa, ra);
                        if !db.detected_pairs.contains(&pair) {
                            if let (Some(&ia), Some(&ib)) =
                                (db.file_by_stem.get(qa), db.file_by_stem.get(ra))
                            {
                                ds_traces.push(trace_pair(&db.files[ia], &db.files[ib]));
                            }
                        }
                    }
                }
            }
            println!(
                "\n[FIVR Duplicate-Scene (DS) Misses: {} / 34]",
                ds_traces.len()
            );
            let mut ds_stage_counts = BTreeMap::<String, usize>::new();
            for t in &ds_traces {
                *ds_stage_counts.entry(t.deciding_stage.clone()).or_default() += 1;
            }
            for (stage, cnt) in &ds_stage_counts {
                println!("  * {stage}: {cnt} pairs");
            }
            for t in &ds_traces {
                println!(
                    "    - {} <-> {}: [{}] {}",
                    t.stem_a, t.stem_b, t.deciding_stage, t.deciding_metric
                );
            }
        }
    }

    // -------------------------------------------------------------------------
    // 3. Synthetic Diagnostics
    // -------------------------------------------------------------------------
    println!("\n=======================================================");
    println!(">>> 3. SYNTHETIC MISSES DIAGNOSIS (13 Dup, 7 Clip) <<<");
    println!("=======================================================");
    let synth_db_str = std::env::var("SYNTH_DB_PATH")
        .unwrap_or_else(|_| "data/eval/run_baseline_synth_new/dupesift.db".into());
    let synth_db_path = Path::new(&synth_db_str);
    let synth_manifest_str = std::env::var("SYNTH_MANIFEST_PATH")
        .unwrap_or_else(|_| "data/eval/corpus/manifest.tsv".into());
    let synth_manifest_path = Path::new(&synth_manifest_str);
    if let Some((db, manifest_text)) = section_inputs(
        "synthetic corpus",
        load_db_full(synth_db_path),
        std::fs::read_to_string(synth_manifest_path),
    ) {
        if let Ok(entries) = parse_manifest(&manifest_text) {
            let mut dup_miss_traces = Vec::new();
            let mut clip_miss_traces = Vec::new();

            for i in 0..entries.len() {
                for j in i + 1..entries.len() {
                    let ea = &entries[i];
                    let eb = &entries[j];
                    let rel = relation(ea, eb);
                    if rel == Relation::None || rel == Relation::Ignore {
                        continue;
                    }
                    let pair = canonical_pair(&ea.file, &eb.file);
                    if !db.detected_pairs.contains(&pair) {
                        if let (Some(&ia), Some(&ib)) =
                            (db.file_by_name.get(&ea.file), db.file_by_name.get(&eb.file))
                        {
                            let trace = trace_pair(&db.files[ia], &db.files[ib]);
                            if rel == Relation::Dup {
                                dup_miss_traces.push(trace);
                            } else if rel == Relation::Clip {
                                clip_miss_traces.push(trace);
                            }
                        }
                    }
                }
            }

            println!("Synthetic Dup Misses: {} pairs", dup_miss_traces.len());
            let mut dup_stage_counts = BTreeMap::<String, usize>::new();
            for t in &dup_miss_traces {
                *dup_stage_counts
                    .entry(t.deciding_stage.clone())
                    .or_default() += 1;
            }
            for (st, cnt) in &dup_stage_counts {
                println!("  * {st}: {cnt} pairs");
            }
            for t in &dup_miss_traces {
                println!(
                    "    - {} <-> {}: [{}] {}",
                    t.stem_a, t.stem_b, t.deciding_stage, t.deciding_metric
                );
                println!(
                    "        whole_ratio={:.2} near_global={} near_crop={} c10={} exp={}%",
                    t.whole_scene_ratio,
                    t.near_global_dist,
                    t.near_crop_dist,
                    t.c10_count,
                    t.explained_x1000 as f64 / 10.0
                );
            }

            println!("\nSynthetic Clip Misses: {} pairs", clip_miss_traces.len());
            let mut clip_stage_counts = BTreeMap::<String, usize>::new();
            for t in &clip_miss_traces {
                *clip_stage_counts
                    .entry(t.deciding_stage.clone())
                    .or_default() += 1;
            }
            for (st, cnt) in &clip_stage_counts {
                println!("  * {st}: {cnt} pairs");
            }
            for t in &clip_miss_traces {
                println!(
                    "    - {} <-> {}: [{}] {}",
                    t.stem_a, t.stem_b, t.deciding_stage, t.deciding_metric
                );
                println!(
                    "        dur=({:.1}s,{:.1}s) scenes=({},{}) c10={} lsh={} best_votes={} matched={} cov={:.1}s total={:.1}s exp={:.1}% 10s_guard={}",
                    t.duration_a as f64 / 1000.0,
                    t.duration_b as f64 / 1000.0,
                    t.scenes_a,
                    t.scenes_b,
                    t.c10_count,
                    t.lsh_band_match,
                    t.best_offset_votes,
                    t.best_offset_matched,
                    t.covered_ms as f64 / 1000.0,
                    t.total_clip_ms as f64 / 1000.0,
                    t.explained_x1000 as f64 / 10.0,
                    t.ten_sec_guard_blocks
                );
            }
        }
    }

    // -------------------------------------------------------------------------
    // 4. 10s Guard Sweep & Evaluation
    // -------------------------------------------------------------------------
    println!("\n=======================================================");
    println!(">>> 4. 10S GUARD BEHAVIOR ON DEV VS HOLDOUT <<<");
    println!("=======================================================");
    if let Some((db, manifest_text)) = section_inputs(
        "10s guard",
        load_db_full(synth_db_path),
        std::fs::read_to_string(synth_manifest_path),
    ) {
        if let Ok(entries) = parse_manifest(&manifest_text) {
            let splits_val: serde_json::Value =
                serde_json::from_str(SYNTHETIC_SPLITS_JSON).unwrap();
            let dev_sources: BTreeSet<String> = splits_val["dev_sources"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            let holdout_sources: BTreeSet<String> = splits_val["holdout_sources"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();

            // Collect dev pairs and holdout pairs
            let guard_options = [
                (
                    "Baseline (cov<10s, total>=12s, cov<75%)",
                    Some(GuardThresholds::default()),
                ),
                (
                    "Relaxed-8s (cov<8s, total>=12s, cov<75%)",
                    Some(GuardThresholds {
                        min_covered_ms: 8000,
                        min_total_ms: 12000,
                        min_ratio_x1000: 750,
                    }),
                ),
                (
                    "Relaxed-6s (cov<6s, total>=12s, cov<75%)",
                    Some(GuardThresholds {
                        min_covered_ms: 6000,
                        min_total_ms: 12000,
                        min_ratio_x1000: 750,
                    }),
                ),
                (
                    "Relaxed-5s (cov<5s, total>=12s, cov<75%)",
                    Some(GuardThresholds {
                        min_covered_ms: 5000,
                        min_total_ms: 12000,
                        min_ratio_x1000: 750,
                    }),
                ),
                (
                    "Relaxed-Ratio50% (cov<10s, total>=12s, cov<50%)",
                    Some(GuardThresholds {
                        min_covered_ms: 10000,
                        min_total_ms: 12000,
                        min_ratio_x1000: 500,
                    }),
                ),
                (
                    "Relaxed-Ratio38% (cov<10s, total>=12s, cov<38%)",
                    Some(GuardThresholds {
                        min_covered_ms: 10000,
                        min_total_ms: 12000,
                        min_ratio_x1000: 380,
                    }),
                ),
                ("Guard Off (No minimum overlap guard)", None),
            ];

            println!("\n[Synthetic Corpus Guard Sweep]");
            for &(name, guard) in &guard_options {
                let mut dev_tp_pass = 0usize;
                let mut dev_tp_total = 0usize;
                let mut dev_fp = 0usize;
                let mut hold_tp_pass = 0usize;
                let mut hold_tp_total = 0usize;
                let mut hold_fp = 0usize;

                for i in 0..entries.len() {
                    for j in i + 1..entries.len() {
                        let ea = &entries[i];
                        let eb = &entries[j];
                        let is_dev = dev_sources.contains(&ea.source_id)
                            && dev_sources.contains(&eb.source_id);
                        let is_hold = holdout_sources.contains(&ea.source_id)
                            && holdout_sources.contains(&eb.source_id);
                        if !is_dev && !is_hold {
                            continue;
                        }

                        let rel = relation(ea, eb);
                        if let (Some(&ia), Some(&ib)) =
                            (db.file_by_name.get(&ea.file), db.file_by_name.get(&eb.file))
                        {
                            let (clip, source) =
                                if db.files[ia].scenes.len() <= db.files[ib].scenes.len() {
                                    (&db.files[ia], &db.files[ib])
                                } else {
                                    (&db.files[ib], &db.files[ia])
                                };
                            let (accepted, _, _) = evaluate_pair_with_guard(clip, source, guard);

                            if rel == Relation::Dup || rel == Relation::Clip {
                                if is_dev {
                                    dev_tp_total += 1;
                                    if accepted {
                                        dev_tp_pass += 1;
                                    }
                                } else {
                                    hold_tp_total += 1;
                                    if accepted {
                                        hold_tp_pass += 1;
                                    }
                                }
                            } else if rel == Relation::None {
                                if accepted {
                                    if is_dev {
                                        dev_fp += 1;
                                    } else {
                                        hold_fp += 1;
                                    }
                                }
                            }
                        }
                    }
                }
                println!(
                    "  * {:<48} | Dev: TP={}/{} FP={} | Holdout: TP={}/{} FP={}",
                    name, dev_tp_pass, dev_tp_total, dev_fp, hold_tp_pass, hold_tp_total, hold_fp
                );
            }

            // Real dataset test (FIVR ND miss)
            let fivr_db = load_db_full(fivr_db_path).unwrap();
            let (ia, ib) = (
                fivr_db.file_by_stem["V_QD1cKljf0"],
                fivr_db.file_by_stem["kDhqq5io9tU"],
            );
            let (clip, source) = if fivr_db.files[ia].scenes.len() <= fivr_db.files[ib].scenes.len()
            {
                (&fivr_db.files[ia], &fivr_db.files[ib])
            } else {
                (&fivr_db.files[ib], &fivr_db.files[ia])
            };
            println!("\n[FIVR ND Target Pair: V_QD1cKljf0 (32s) <-> kDhqq5io9tU (13s)]");
            for &(name, guard) in &guard_options {
                let (accepted, cov, exp) = evaluate_pair_with_guard(clip, source, guard);
                println!(
                    "  * {:<48} => Accepted: {:<5} (cov={:.1}s, exp={:.1}%)",
                    name,
                    accepted,
                    cov as f64 / 1000.0,
                    exp as f64 / 10.0
                );
            }
        }
    }

    // -------------------------------------------------------------------------
    // 5. Bottom-Subtitle-Bar View Simulation
    // -------------------------------------------------------------------------
    println!("\n=======================================================");
    println!(">>> 5. BOTTOM SUBTITLE BAR VIEW SIMULATION <<<");
    println!("=======================================================");
    let vcsl_db = load_db_full(vcsl_db_path).unwrap();
    let vcsl_gt_text = std::fs::read_to_string(vcsl_gt_path).unwrap();
    let vcsl_gt_val: serde_json::Value = serde_json::from_str(&vcsl_gt_text).unwrap();

    let mut news_missed_pairs = Vec::new();
    let mut other_tp_pairs = Vec::new();
    let mut real_neg_pairs = Vec::new();

    if let Some(pos_list) = vcsl_gt_val["positive_pairs"].as_array() {
        for p in pos_list {
            let qa = p["query_id"].as_str().unwrap_or_default();
            let ra = p["reference_id"].as_str().unwrap_or_default();
            if qa == ra {
                continue;
            }
            let pair = canonical_pair(qa, ra);
            let qs = p["query_set"].as_str().unwrap_or_default();
            let cat = vcsl_category(qs);
            if cat == "news" {
                if !vcsl_db.detected_pairs.contains(&pair) {
                    news_missed_pairs.push((qa.to_string(), ra.to_string()));
                }
            } else {
                other_tp_pairs.push((qa.to_string(), ra.to_string(), cat.to_string()));
            }
        }
    }
    if let Some(neg_list) = vcsl_gt_val["negative_pairs"].as_array() {
        for p in neg_list {
            let qa = p["query_id"].as_str().unwrap_or_default();
            let ra = p["reference_id"].as_str().unwrap_or_default();
            real_neg_pairs.push((qa.to_string(), ra.to_string()));
        }
    }

    // (A) Existing Tier-2 views: View 0 (Full), View 1 (Crop85), View 2 (Crop70)
    println!("\n--- (A) Simulating with Existing Tier-2 Views on VCSL ---");
    for (v_idx, v_name) in [
        (0, "Full (100%)"),
        (1, "Crop85 (85% center)"),
        (2, "Crop70 (70% center)"),
    ] {
        let mut news_recovered = 0usize;
        let mut news_recovered_pairs = Vec::new();
        for (qa, ra) in &news_missed_pairs {
            if let (Some(&ia), Some(&ib)) =
                (vcsl_db.file_by_stem.get(qa), vcsl_db.file_by_stem.get(ra))
            {
                let (accepted, _, _, _, _) =
                    match_homogeneous_view(&vcsl_db.files[ia], &vcsl_db.files[ib], v_idx);
                if accepted {
                    news_recovered += 1;
                    news_recovered_pairs.push((qa.as_str(), ra.as_str()));
                }
            }
        }
        let mut other_matched = 0usize;
        for (qa, ra, _) in &other_tp_pairs {
            if let (Some(&ia), Some(&ib)) =
                (vcsl_db.file_by_stem.get(qa), vcsl_db.file_by_stem.get(ra))
            {
                let (accepted, _, _, _, _) =
                    match_homogeneous_view(&vcsl_db.files[ia], &vcsl_db.files[ib], v_idx);
                if accepted {
                    other_matched += 1;
                }
            }
        }
        let mut neg_fp = 0usize;
        for (qa, ra) in &real_neg_pairs {
            if let (Some(&ia), Some(&ib)) =
                (vcsl_db.file_by_stem.get(qa), vcsl_db.file_by_stem.get(ra))
            {
                let (accepted, _, _, _, _) =
                    match_homogeneous_view(&vcsl_db.files[ia], &vcsl_db.files[ib], v_idx);
                if accepted {
                    neg_fp += 1;
                }
            }
        }
        println!(
            "  * View {}: {:<22} => Recovered News: {}/17 ({:?}) | Other TPs matched: {}/{} | VCSL Negatives FP: {}/315",
            v_idx,
            v_name,
            news_recovered,
            news_recovered_pairs,
            other_matched,
            other_tp_pairs.len(),
            neg_fp
        );
    }

    // (B) Extract actual Top-75% and Top-70% views for the 7 VCSL News video files
    println!("\n--- (B) Extracting and Evaluating True Top-75% & Top-70% Views on VCSL News ---");
    let news_stems = [
        "5d6f04621de143cf95c10d34c12b1967",
        "5f8a7efa0cbf4193bfa77dd81beedc47",
        "684c4f986e9644b6ac7ba3ed2f06b32b",
        "ac92d0ea6e11418788887bf8b2df38b3",
        "ca675dd993864e04b30c32077aa56b05",
        "d62ce5becff14a0c9c7dab5eea6647dc",
        "ef65e0f662e646a88a13b6eddb640e48",
    ];

    let mut top75_hashes: HashMap<String, Vec<(u64, u64)>> = HashMap::new();
    let mut top70_hashes: HashMap<String, Vec<(u64, u64)>> = HashMap::new();

    for stem in news_stems {
        let path = real_root.join("vcsl/videos").join(format!("{stem}.mp4"));
        if path.exists() {
            let h75 = extract_custom_crop_phashes(&path, 0.75);
            let h70 = extract_custom_crop_phashes(&path, 0.70);
            top75_hashes.insert(stem.to_string(), h75);
            top70_hashes.insert(stem.to_string(), h70);
        }
    }

    let match_custom = |ha: &[(u64, u64)], hb: &[(u64, u64)]| -> (bool, usize, usize, u64, u32) {
        let (clip, source) = if ha.len() <= hb.len() {
            (ha, hb)
        } else {
            (hb, ha)
        };
        let mut votes_map = HashMap::<i64, Vec<(usize, usize)>>::new();

        for (qi, &(q_ts, q_h)) in clip.iter().enumerate() {
            if q_h == 0 {
                continue;
            }
            for (si, &(s_ts, s_h)) in source.iter().enumerate() {
                if s_h == 0 {
                    continue;
                }
                let d = hamming_distance(q_h, s_h);
                if d <= 10 {
                    let raw_diff = (s_ts as i64) - (q_ts as i64);
                    let center_bucket = raw_diff.div_euclid(VOTE_BUCKET_MS);
                    for b in (center_bucket - 2)..=(center_bucket + 2) {
                        votes_map.entry(b).or_default().push((qi, si));
                    }
                }
            }
        }

        let (_, best_votes, best_matches) = votes_map
            .into_iter()
            .max_by_key(|(_, list)| list.len())
            .map(|(b, list)| (b * VOTE_BUCKET_MS, list.len(), list))
            .unwrap_or((0, 0, Vec::new()));

        let mut sorted_indices = Vec::new();
        for (qi, _) in &best_matches {
            sorted_indices.push(*qi);
        }
        sorted_indices.sort_unstable();
        sorted_indices.dedup();
        let matched_count = sorted_indices.len();

        let mut covered_ms = 0u64;
        for pair in sorted_indices.windows(2) {
            let missed = pair[1].saturating_sub(pair[0] + 1);
            if missed <= 12 {
                covered_ms += clip[pair[1]].0.saturating_sub(clip[pair[0]].0);
            }
        }

        let total_clip_ms = if let (Some(first), Some(last)) = (clip.first(), clip.last()) {
            last.0.saturating_sub(first.0)
        } else {
            0
        };

        let ten_sec_guard = covered_ms < 10_000
            && total_clip_ms >= 12_000
            && covered_ms * 1000 < total_clip_ms * 750;
        let exp_x1000 = if total_clip_ms > 0 {
            ((covered_ms as f64 / total_clip_ms as f64) * 1000.0) as u32
        } else {
            0
        };

        let accepted = best_votes >= 3 && matched_count >= 3 && !ten_sec_guard && exp_x1000 >= 380;
        (accepted, best_votes, matched_count, covered_ms, exp_x1000)
    };

    let mut rec_75 = 0usize;
    let mut rec_70 = 0usize;

    println!("\nDetailed News Miss Recovery Breakdown:");
    for (qa, ra) in &news_missed_pairs {
        let h75_a = top75_hashes.get(qa);
        let h75_b = top75_hashes.get(ra);
        let h70_a = top70_hashes.get(qa);
        let h70_b = top70_hashes.get(ra);

        let res_75 = if let (Some(ha), Some(hb)) = (h75_a, h75_b) {
            match_custom(ha, hb)
        } else {
            (false, 0, 0, 0, 0)
        };
        let res_70 = if let (Some(ha), Some(hb)) = (h70_a, h70_b) {
            match_custom(ha, hb)
        } else {
            (false, 0, 0, 0, 0)
        };

        if res_75.0 {
            rec_75 += 1;
        }
        if res_70.0 {
            rec_70 += 1;
        }

        println!(
            "  - {} <-> {}: Top75={:?} (cov={:.1}s, exp={:.1}%), Top70={:?} (cov={:.1}s, exp={:.1}%)",
            &qa[..8],
            &ra[..8],
            res_75.0,
            res_75.3 as f64 / 1000.0,
            res_75.4 as f64 / 10.0,
            res_70.0,
            res_70.3 as f64 / 1000.0,
            res_70.4 as f64 / 10.0
        );
    }
    println!("\nSummary on VCSL News Misses (17 pairs):");
    println!(
        "  * True Top-75% View: Recovered {} / 17 pairs ({:.1}%)",
        rec_75,
        rec_75 as f64 * 100.0 / 17.0
    );
    println!(
        "  * True Top-70% View: Recovered {} / 17 pairs ({:.1}%)",
        rec_70,
        rec_70 as f64 * 100.0 / 17.0
    );

    // (C) Negative Safety Check on Synthetic Negatives with crop70
    println!("\n--- (C) Negative Safety Check on Synthetic Negatives ---");
    let synth_db = load_db_full(synth_db_path).unwrap();
    let synth_manifest_text = std::fs::read_to_string(synth_manifest_path).unwrap();
    let synth_entries = parse_manifest(&synth_manifest_text).unwrap();

    let mut same_bg_fp_base = 0usize;
    let mut same_bg_fp_crop70 = 0usize;
    let mut series_intro_fp_base = 0usize;
    let mut series_intro_fp_crop70 = 0usize;
    let mut black_screen_fp_base = 0usize;
    let mut black_screen_fp_crop70 = 0usize;

    for i in 0..synth_entries.len() {
        for j in i + 1..synth_entries.len() {
            let ea = &synth_entries[i];
            let eb = &synth_entries[j];
            let rel = relation(ea, eb);
            if rel != Relation::None {
                continue;
            }

            let is_same_bg =
                ea.item_type == "same_background_neg" && eb.item_type == "same_background_neg";
            let is_series_intro =
                ea.item_type == "series_intro_neg" && eb.item_type == "series_intro_neg";
            let is_black = ea.item_type == "black_screen_neg" && eb.item_type == "black_screen_neg";

            if !is_same_bg && !is_series_intro && !is_black {
                continue;
            }

            if let (Some(&ia), Some(&ib)) = (
                synth_db.file_by_name.get(&ea.file),
                synth_db.file_by_name.get(&eb.file),
            ) {
                let (acc_base, _, _, _, _) =
                    match_homogeneous_view(&synth_db.files[ia], &synth_db.files[ib], 0);
                let (acc_c70, _, _, _, _) =
                    match_homogeneous_view(&synth_db.files[ia], &synth_db.files[ib], 2);

                if is_same_bg {
                    if acc_base {
                        same_bg_fp_base += 1;
                    }
                    if acc_c70 {
                        same_bg_fp_crop70 += 1;
                    }
                } else if is_series_intro {
                    if acc_base {
                        series_intro_fp_base += 1;
                    }
                    if acc_c70 {
                        series_intro_fp_crop70 += 1;
                    }
                } else if is_black {
                    if acc_base {
                        black_screen_fp_base += 1;
                    }
                    if acc_c70 {
                        black_screen_fp_crop70 += 1;
                    }
                }
            }
        }
    }
    println!(
        "  * same_background_neg: Baseline FP = {} / 243, Crop70 FP = {} / 243 (delta: {})",
        same_bg_fp_base,
        same_bg_fp_crop70,
        same_bg_fp_crop70 as i64 - same_bg_fp_base as i64
    );
    println!(
        "  * series_intro_neg:    Baseline FP = {} / 35,  Crop70 FP = {} / 35  (delta: {})",
        series_intro_fp_base,
        series_intro_fp_crop70,
        series_intro_fp_crop70 as i64 - series_intro_fp_base as i64
    );
    println!(
        "  * black_screen_neg:    Baseline FP = {} / 81,  Crop70 FP = {} / 81  (delta: {})",
        black_screen_fp_base,
        black_screen_fp_crop70,
        black_screen_fp_crop70 as i64 - black_screen_fp_base as i64
    );

    // (D) Tier-2 Budget Impact Analysis
    println!("\n--- (D) Tier-2 Budget Impact Analysis ---");
    println!("Current Tier-2 format (format 1):");
    println!("  * Scenes payload: 16 bytes/scene (timestamp_ms: u64 + phash: u64)");
    println!("  * Crops trailer: 16 bytes/scene (crop85: u64 + crop70: u64)");
    println!(
        "  * Mirrors trailer: 24 bytes/scene (mirror100: u64 + mirror85: u64 + mirror70: u64)"
    );
    println!("  * Total per scene: 56 bytes/scene");
    println!("  * Cap at TIER2_BUDGET_BYTES (96 KiB = 98,304 bytes): up to 1,755 scenes per file");
    println!("Adding Top-75% view (format 2):");
    println!("  * Additional view: +8 bytes/scene (or +16 bytes with reflected mirror)");
    println!("  * Total per scene: 64 bytes/scene (or 72 bytes/scene with mirror)");
    println!(
        "  * Cap at 96 KiB: supports 1,365 ~ 1,536 scenes per file (exceeds typical ~200 scenes for 1h video)"
    );
    println!(
        "  * Format requirement: FORMAT_VERSION bump (format 2) and full DB rebuild required."
    );

    ExitCode::SUCCESS
}
