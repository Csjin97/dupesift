//! Offline 4x4 grid temporal luminance-change evaluator (P3-3).
//!
//! Reads predicted duplicate/clip pairs from eval DB copies (read-only) plus optional
//! synthetic extra pairs, extracts 1 fps 64x36 grayscale 4x4 grid sequences via FFmpeg,
//! evaluates spatial and double-centered spatiotemporal change agreement near existing
//! alignment offsets, and writes structured JSON + console summary with separate
//! FFmpeg decode/I/O vs Rust grid-compute timings.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

use dupesift_membench::eval::real::{DatasetKind, normalize_ground_truth, vcsl_category};
use dupesift_membench::eval::{
    Entry, Relation, canonical_pair, file_stem, parse_manifest, relation,
};
use dupesift_membench::grid_motion::{
    AbstainReason, AlignmentHint, FRAME_H, FRAME_W, GridCompareConfig, GridMetrics, GridSequence,
    GridVerdict, compare_grid_sequences,
};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
struct SplitsFile {
    dev_sources: Vec<String>,
    holdout_sources: Vec<String>,
}

#[derive(Debug, Clone)]
struct DatasetSpec {
    label: String,
    db_path: PathBuf,
    manifest_path: PathBuf,
    corpus_dir: PathBuf,
}

#[derive(Debug, Clone)]
struct RealDatasetSpec {
    label: String,
    db_path: PathBuf,
    gt_path: PathBuf,
    video_dir: PathBuf,
}

#[derive(Debug, Clone)]
struct PairJob {
    dataset: String,
    split: String,
    label: String,
    transform: String,
    kind: String,
    origin: String,
    file_a_name: String,
    file_b_name: String,
    path_a: PathBuf,
    path_b: PathBuf,
    hint: AlignmentHint,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileTiming {
    file: String,
    frame_count: usize,
    decode_io_us: u64,
    grid_extract_us: u64,
    from_cache: bool,
}

#[derive(Debug, Clone, Serialize)]
struct PairResult {
    dataset: String,
    split: String,
    label: String,
    transform: String,
    kind: String,
    origin: String,
    file_a: String,
    file_b: String,
    hint: AlignmentHint,
    abstain: Option<AbstainReason>,
    metrics: Option<GridMetrics>,
    compare_ns: u64,
}

#[derive(Debug, Serialize)]
struct EvalOutput {
    config: GridCompareConfig,
    file_timings: Vec<FileTiming>,
    total_decode_io_ms: f64,
    total_grid_extract_ms: f64,
    total_compare_ms: f64,
    mean_compare_us: f64,
    pairs: Vec<PairResult>,
}

struct CliArgs {
    ffmpeg: PathBuf,
    splits: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    datasets: Vec<DatasetSpec>,
    real_datasets: Vec<RealDatasetSpec>,
    extra_pairs: Option<PathBuf>,
    max_span_slack_s: Option<i32>,
    out_json: PathBuf,
}

fn parse_args() -> Result<CliArgs, String> {
    let args: Vec<String> = std::env::args().collect();
    let mut ffmpeg: Option<PathBuf> = None;
    let mut splits: Option<PathBuf> = None;
    let mut cache_dir: Option<PathBuf> = None;
    let mut datasets: Vec<DatasetSpec> = Vec::new();
    let mut real_datasets: Vec<RealDatasetSpec> = Vec::new();
    let mut extra_pairs: Option<PathBuf> = None;
    let mut max_span_slack_s: Option<i32> = None;
    let mut out_json: Option<PathBuf> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--ffmpeg" => {
                i += 1;
                ffmpeg = Some(PathBuf::from(args.get(i).ok_or("--ffmpeg requires value")?));
            }
            "--splits" => {
                i += 1;
                splits = Some(PathBuf::from(args.get(i).ok_or("--splits requires value")?));
            }
            "--cache-dir" => {
                i += 1;
                cache_dir = Some(PathBuf::from(
                    args.get(i).ok_or("--cache-dir requires value")?,
                ));
            }
            "--dataset" => {
                i += 1;
                let spec = args.get(i).ok_or("--dataset requires value")?;
                let parts: Vec<&str> = spec.split("::").collect();
                if parts.len() != 4 {
                    return Err(format!(
                        "--dataset must be label::db_path::manifest_path::corpus_dir, got: {spec}"
                    ));
                }
                datasets.push(DatasetSpec {
                    label: parts[0].to_owned(),
                    db_path: PathBuf::from(parts[1]),
                    manifest_path: PathBuf::from(parts[2]),
                    corpus_dir: PathBuf::from(parts[3]),
                });
            }
            "--real-dataset" => {
                i += 1;
                let spec = args.get(i).ok_or("--real-dataset requires value")?;
                let parts: Vec<&str> = spec.split("::").collect();
                if parts.len() != 4 {
                    return Err(format!(
                        "--real-dataset must be label::db_path::gt_json::video_dir, got: {spec}"
                    ));
                }
                real_datasets.push(RealDatasetSpec {
                    label: parts[0].to_owned(),
                    db_path: PathBuf::from(parts[1]),
                    gt_path: PathBuf::from(parts[2]),
                    video_dir: PathBuf::from(parts[3]),
                });
            }
            "--extra-pairs" => {
                i += 1;
                extra_pairs = Some(PathBuf::from(
                    args.get(i).ok_or("--extra-pairs requires value")?,
                ));
            }
            "--max-span-slack" => {
                i += 1;
                let raw = args.get(i).ok_or("--max-span-slack requires value")?;
                max_span_slack_s = Some(
                    raw.parse::<i32>()
                        .map_err(|e| format!("bad --max-span-slack {raw}: {e}"))?,
                );
            }
            "--out-json" => {
                i += 1;
                out_json = Some(PathBuf::from(
                    args.get(i).ok_or("--out-json requires value")?,
                ));
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }

    Ok(CliArgs {
        ffmpeg: ffmpeg.ok_or("--ffmpeg is required")?,
        splits,
        cache_dir,
        datasets,
        real_datasets,
        extra_pairs,
        max_span_slack_s,
        out_json: out_json.ok_or("--out-json is required")?,
    })
}

fn split_for_entries(
    ea: &Entry,
    eb: &Entry,
    dev_sources: &HashSet<String>,
    holdout_sources: &HashSet<String>,
) -> String {
    let mut srcs: HashSet<&str> = HashSet::new();
    for s in &ea.segments {
        srcs.insert(s.source.as_str());
    }
    for s in &eb.segments {
        srcs.insert(s.source.as_str());
    }
    if srcs.is_empty() {
        return "unknown".to_owned();
    }
    if srcs.iter().all(|s| dev_sources.contains(*s)) {
        "dev".to_owned()
    } else if srcs.iter().all(|s| holdout_sources.contains(*s)) {
        "holdout".to_owned()
    } else {
        "cross".to_owned()
    }
}

fn classify_file_tag(name: &str, item_type: &str) -> &'static str {
    if item_type != "-" && !item_type.is_empty() {
        return match item_type {
            "same_background_neg" => "same_background_neg",
            "shared_intro_neg" => "shared_intro_neg",
            "letterbox_neg" => "letterbox_neg",
            "reencode" => "reencode",
            "crop" => "crop",
            "scale" => "scale",
            "partial_clip" => "partial_clip",
            "source" => "source",
            _ => "other",
        };
    }
    if name.contains("lbox140") {
        "lbox140"
    } else if name.contains("lbox60") {
        "lbox60"
    } else if name.contains("bri-60") {
        "bri-60"
    } else if name.contains("bri20") {
        "brightness"
    } else if name.contains("_crop") || name.contains(".crop") {
        "crop"
    } else if name.contains(".sub_") {
        "subtitle"
    } else if name.contains("_wm_") || name.contains(".wm_") {
        "watermark"
    } else if name.contains("scale320") {
        "scale"
    } else if name.contains("hevc") {
        "hevc"
    } else if name.contains("fps29970") {
        "fps"
    } else if name.contains("black_pad") || name.contains("bars_pad") {
        "pad_static"
    } else if name.contains("highlight.concat") {
        "concat_highlight"
    } else if name.contains("intro_") || name.contains("insert_") || name.contains("episode") {
        "concat_edit"
    } else if name.contains(".clip") {
        "partial_clip"
    } else if name.contains("remux") || name.contains("h264_500k") || name.contains("gopnat") {
        "reencode"
    } else {
        "source"
    }
}

fn classify_pair_transform(ea: &Entry, eb: &Entry, rel: Relation) -> String {
    let ta = classify_file_tag(&ea.file, &ea.item_type);
    let tb = classify_file_tag(&eb.file, &eb.item_type);
    if rel == Relation::None {
        if ta == "same_background_neg" || tb == "same_background_neg" {
            return "same_background_neg".to_owned();
        }
        if (ea.file.starts_with("bg_") && eb.file.starts_with("bg_"))
            || ta == "same_background_neg"
            || tb == "same_background_neg"
        {
            return "same_background_neg".to_owned();
        }
        if ta == "lbox140" || tb == "lbox140" {
            return "lbox140_neg".to_owned();
        }
        if ta == "bri-60" || tb == "bri-60" {
            return "bri-60_neg".to_owned();
        }
        return "boundary_overlap_neg".to_owned();
    }
    if ea.file.starts_with("bg_") && eb.file.starts_with("bg_") {
        if ea.file.contains("bridge") || eb.file.contains("bridge") {
            return "same_bg_bridge_clip".to_owned();
        }
        if ea.file.contains("crop") || eb.file.contains("crop") {
            return "same_bg_crop".to_owned();
        }
        return "same_bg_reencode".to_owned();
    }
    if ea.file.starts_with("intro_") && eb.file.starts_with("intro_") {
        return "intro_bridge_clip".to_owned();
    }
    // Prefer the more specific transform tag among the two files.
    let rank = |t: &str| -> u8 {
        match t {
            "crop" => 9,
            "subtitle" => 8,
            "watermark" => 7,
            "pad_static" => 6,
            "concat_highlight" | "concat_edit" => 5,
            "partial_clip" => 4,
            "brightness" | "scale" | "fps" | "hevc" => 3,
            "reencode" => 2,
            _ => 1,
        }
    };
    if rank(ta) >= rank(tb) {
        ta.to_owned()
    } else {
        tb.to_owned()
    }
}

fn relation_label(rel: Relation) -> &'static str {
    match rel {
        Relation::Dup => "Dup",
        Relation::Clip => "Clip",
        Relation::None => "None",
        Relation::Ignore => "Ignore",
    }
}

fn ms_to_sec_floor(ms: i64) -> usize {
    if ms <= 0 {
        0
    } else {
        usize::try_from(ms / 1000).unwrap_or(0)
    }
}

fn ms_to_sec_ceil(ms: i64) -> usize {
    if ms <= 0 {
        0
    } else {
        usize::try_from((ms + 999) / 1000).unwrap_or(0)
    }
}

fn ms_diff_to_offset_s(dst_ms: i64, src_ms: i64) -> i32 {
    let diff = dst_ms - src_ms;
    let rounded = if diff >= 0 {
        (diff + 500) / 1000
    } else {
        (diff - 500) / 1000
    };
    i32::try_from(rounded).unwrap_or(0)
}

fn explicit_hint_from_span(
    a_start_ms: i64,
    a_end_ms: i64,
    b_start_ms: i64,
    b_end_ms: i64,
) -> AlignmentHint {
    let off_start = ms_diff_to_offset_s(b_start_ms, a_start_ms);
    let off_end = ms_diff_to_offset_s(b_end_ms, a_end_ms);
    AlignmentHint::Explicit {
        offset_min_s: off_start.min(off_end),
        offset_max_s: off_start.max(off_end),
        start_a_s: ms_to_sec_floor(a_start_ms),
        end_a_s: ms_to_sec_ceil(a_end_ms),
    }
}

struct LearnedSpan {
    clip_file: i64,
    clip_start_ms: i64,
    clip_end_ms: i64,
    source_start_ms: i64,
    source_end_ms: i64,
}

#[derive(Default)]
struct SummaryAcc {
    total: usize,
    scored: usize,
    sum_spatial: f64,
    sum_dc: f64,
}

#[allow(clippy::too_many_lines)]
fn load_dataset_jobs(
    spec: &DatasetSpec,
    dev_sources: &HashSet<String>,
    holdout_sources: &HashSet<String>,
) -> Result<Vec<PairJob>, String> {
    let text = std::fs::read_to_string(&spec.manifest_path)
        .map_err(|e| format!("read manifest {}: {e}", spec.manifest_path.display()))?;
    let entries = parse_manifest(&text)?;
    let entry_map: HashMap<&str, &Entry> = entries.iter().map(|e| (e.file.as_str(), e)).collect();

    let conn = Connection::open_with_flags(&spec.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("open db {}: {e}", spec.db_path.display()))?;

    let mut scene_counts: HashMap<i64, i64> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT file_id, scene_count FROM partial_index_files")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
            .map_err(|e| e.to_string())?;
        for r in rows {
            let (fid, cnt) = r.map_err(|e| e.to_string())?;
            scene_counts.insert(fid, cnt);
        }
    }

    let mut learned_spans: HashMap<(i64, i64), LearnedSpan> = HashMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT file_a, file_b, clip_file, clip_start_ms, clip_end_ms, \
                 source_start_ms, source_end_ms FROM learned_relations \
                 WHERE clip_file IS NOT NULL AND clip_start_ms IS NOT NULL \
                 AND source_start_ms IS NOT NULL",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    LearnedSpan {
                        clip_file: r.get(2)?,
                        clip_start_ms: r.get(3)?,
                        clip_end_ms: r.get(4)?,
                        source_start_ms: r.get(5)?,
                        source_end_ms: r.get(6)?,
                    },
                ))
            })
            .map_err(|e| e.to_string())?;
        for r in rows {
            let (file_left, file_right, span) = r.map_err(|e| e.to_string())?;
            learned_spans.insert((file_left, file_right), span);
        }
    }

    let mut stmt = conn
        .prepare(
            "SELECT g.trust_level, g.non_transitive, g.origin, \
             ma.file_id, mb.file_id, fa.path, fb.path, \
             e.clip_start_ms, e.clip_end_ms, e.source_start_ms, e.source_end_ms \
             FROM duplicate_groups g \
             JOIN duplicate_group_members ma ON ma.group_id = g.id \
             JOIN duplicate_group_members mb ON mb.group_id = g.id AND ma.file_id < mb.file_id \
             JOIN files fa ON fa.id = ma.file_id \
             JOIN files fb ON fb.id = mb.file_id \
             LEFT JOIN similarity_edges e \
               ON e.group_id = g.id AND e.file_a = ma.file_id AND e.file_b = mb.file_id \
             WHERE fa.deleted_at IS NULL AND fb.deleted_at IS NULL \
             ORDER BY g.id, ma.file_id, mb.file_id",
        )
        .map_err(|e| e.to_string())?;

    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<i64>>(7)?,
                r.get::<_, Option<i64>>(8)?,
                r.get::<_, Option<i64>>(9)?,
                r.get::<_, Option<i64>>(10)?,
            ))
        })
        .map_err(|e| e.to_string())?;

    let mut jobs = Vec::new();
    for row in rows {
        let (tl, nt, origin, fid_a, fid_b, left_path, right_path, cs, ce, ss, se) =
            row.map_err(|e| e.to_string())?;
        let name_a = Path::new(&left_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name_b = Path::new(&right_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Some(&ea) = entry_map.get(name_a.as_str()) else {
            return Err(format!(
                "manifest {} missing {name_a}",
                spec.manifest_path.display()
            ));
        };
        let Some(&eb) = entry_map.get(name_b.as_str()) else {
            return Err(format!(
                "manifest {} missing {name_b}",
                spec.manifest_path.display()
            ));
        };

        let kind = match (tl.as_str(), nt) {
            ("EXACT", _) => "Exact",
            ("VERY_LIKELY", 1) => "Whole",
            ("VERY_LIKELY", _) => "Near",
            _ => "Partial",
        };
        if kind == "Exact" {
            continue;
        }

        let hint = if kind == "Near" || kind == "Whole" {
            AlignmentHint::FullVideo
        } else if origin == "learned" {
            if let Some(span) = learned_spans.get(&(fid_a, fid_b)) {
                if span.clip_file == fid_a {
                    explicit_hint_from_span(
                        span.clip_start_ms,
                        span.clip_end_ms,
                        span.source_start_ms,
                        span.source_end_ms,
                    )
                } else {
                    explicit_hint_from_span(
                        span.source_start_ms,
                        span.source_end_ms,
                        span.clip_start_ms,
                        span.clip_end_ms,
                    )
                }
            } else {
                AlignmentHint::Uncertain
            }
        } else if let (Some(cs), Some(ce), Some(ss), Some(se)) = (cs, ce, ss, se) {
            // Match bridge.rs::orient_clip_source: fewer scenes is clip, tie -> file_a is clip.
            let ca = scene_counts.get(&fid_a).copied();
            let cb = scene_counts.get(&fid_b).copied();
            let b_is_clip = matches!((ca, cb), (Some(a), Some(b)) if b < a);
            if b_is_clip {
                explicit_hint_from_span(ss, se, cs, ce)
            } else {
                explicit_hint_from_span(cs, ce, ss, se)
            }
        } else {
            AlignmentHint::Uncertain
        };

        let rel = relation(ea, eb);
        let split = split_for_entries(ea, eb, dev_sources, holdout_sources);
        let transform = classify_pair_transform(ea, eb, rel);

        jobs.push(PairJob {
            dataset: spec.label.clone(),
            split,
            label: relation_label(rel).to_owned(),
            transform,
            kind: kind.to_owned(),
            origin,
            file_a_name: name_a.clone(),
            file_b_name: name_b.clone(),
            path_a: spec.corpus_dir.join(&name_a),
            path_b: spec.corpus_dir.join(&name_b),
            hint,
        });
    }
    Ok(jobs)
}

#[allow(clippy::too_many_lines)]
fn load_real_dataset_jobs(spec: &RealDatasetSpec) -> Result<Vec<PairJob>, String> {
    let gt_text = std::fs::read_to_string(&spec.gt_path)
        .map_err(|e| format!("read gt {}: {e}", spec.gt_path.display()))?;
    let gt_val: serde_json::Value =
        serde_json::from_str(&gt_text).map_err(|e| format!("parse gt: {e}"))?;
    let gt = normalize_ground_truth(&gt_val, None)?;
    let is_fivr = gt.dataset == DatasetKind::Fivr;

    // Map canonical stem pair -> (label, category/type) matching eval_real semantics.
    let mut gt_labels: HashMap<(String, String), (String, String)> = HashMap::new();
    for row in &gt.positive_pairs {
        let other = row.target_or_ref(is_fivr)?;
        let pair = canonical_pair(&row.query_id, other);
        if is_fivr {
            let lbl = row.label.clone().unwrap_or_else(|| "ND".to_owned());
            gt_labels.insert(pair, (lbl.clone(), lbl));
        } else {
            let cat = row
                .query_set
                .as_deref()
                .map_or("other", vcsl_category)
                .to_owned();
            gt_labels.insert(pair, ("Pos".to_owned(), cat));
        }
    }
    for row in &gt.negative_pairs {
        let other = row.target_or_ref(is_fivr)?;
        let pair = canonical_pair(&row.query_id, other);
        if is_fivr {
            let lbl = row.label.clone().unwrap_or_else(|| "CS".to_owned());
            if lbl == "DS" {
                gt_labels.insert(pair, ("DS".to_owned(), "DS".to_owned()));
            } else {
                gt_labels.insert(pair, ("Neg".to_owned(), lbl));
            }
        } else {
            gt_labels.insert(pair, ("Neg".to_owned(), "vcsl_neg".to_owned()));
        }
    }

    let conn = Connection::open_with_flags(&spec.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("open db {}: {e}", spec.db_path.display()))?;

    let mut scene_counts: HashMap<i64, i64> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT file_id, scene_count FROM partial_index_files")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
            .map_err(|e| e.to_string())?;
        for r in rows {
            let (fid, cnt) = r.map_err(|e| e.to_string())?;
            scene_counts.insert(fid, cnt);
        }
    }

    let mut learned_spans: HashMap<(i64, i64), LearnedSpan> = HashMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT file_a, file_b, clip_file, clip_start_ms, clip_end_ms, \
                 source_start_ms, source_end_ms FROM learned_relations \
                 WHERE clip_file IS NOT NULL AND clip_start_ms IS NOT NULL \
                 AND source_start_ms IS NOT NULL",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    LearnedSpan {
                        clip_file: r.get(2)?,
                        clip_start_ms: r.get(3)?,
                        clip_end_ms: r.get(4)?,
                        source_start_ms: r.get(5)?,
                        source_end_ms: r.get(6)?,
                    },
                ))
            })
            .map_err(|e| e.to_string())?;
        for r in rows {
            let (file_left, file_right, span) = r.map_err(|e| e.to_string())?;
            learned_spans.insert((file_left, file_right), span);
        }
    }

    let mut stmt = conn
        .prepare(
            "SELECT g.trust_level, g.non_transitive, g.origin, \
             ma.file_id, mb.file_id, fa.path, fb.path, \
             e.clip_start_ms, e.clip_end_ms, e.source_start_ms, e.source_end_ms \
             FROM duplicate_groups g \
             JOIN duplicate_group_members ma ON ma.group_id = g.id \
             JOIN duplicate_group_members mb ON mb.group_id = g.id AND ma.file_id < mb.file_id \
             JOIN files fa ON fa.id = ma.file_id \
             JOIN files fb ON fb.id = mb.file_id \
             LEFT JOIN similarity_edges e \
               ON e.group_id = g.id AND e.file_a = ma.file_id AND e.file_b = mb.file_id \
             WHERE fa.deleted_at IS NULL AND fb.deleted_at IS NULL \
             ORDER BY g.id, ma.file_id, mb.file_id",
        )
        .map_err(|e| e.to_string())?;

    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<i64>>(7)?,
                r.get::<_, Option<i64>>(8)?,
                r.get::<_, Option<i64>>(9)?,
                r.get::<_, Option<i64>>(10)?,
            ))
        })
        .map_err(|e| e.to_string())?;

    let mut jobs = Vec::new();
    for row in rows {
        let (tl, nt, origin, fid_a, fid_b, left_path, right_path, cs, ce, ss, se) =
            row.map_err(|e| e.to_string())?;
        let name_a = Path::new(&left_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name_b = Path::new(&right_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem_a = file_stem(&name_a);
        let stem_b = file_stem(&name_b);
        let key = canonical_pair(&stem_a, &stem_b);
        let (label, transform) = gt_labels
            .get(&key)
            .cloned()
            .unwrap_or_else(|| ("Unlabeled".to_owned(), "unlabeled".to_owned()));

        let kind = match (tl.as_str(), nt) {
            ("EXACT", _) => "Exact",
            ("VERY_LIKELY", 1) => "Whole",
            ("VERY_LIKELY", _) => "Near",
            _ => "Partial",
        };
        if kind == "Exact" {
            continue;
        }

        let hint = if kind == "Near" || kind == "Whole" {
            AlignmentHint::FullVideo
        } else if origin == "learned" {
            if let Some(span) = learned_spans.get(&(fid_a, fid_b)) {
                if span.clip_file == fid_a {
                    explicit_hint_from_span(
                        span.clip_start_ms,
                        span.clip_end_ms,
                        span.source_start_ms,
                        span.source_end_ms,
                    )
                } else {
                    explicit_hint_from_span(
                        span.source_start_ms,
                        span.source_end_ms,
                        span.clip_start_ms,
                        span.clip_end_ms,
                    )
                }
            } else {
                AlignmentHint::Uncertain
            }
        } else if let (Some(cs), Some(ce), Some(ss), Some(se)) = (cs, ce, ss, se) {
            let ca = scene_counts.get(&fid_a).copied();
            let cb = scene_counts.get(&fid_b).copied();
            let b_is_clip = matches!((ca, cb), (Some(a), Some(b)) if b < a);
            if b_is_clip {
                explicit_hint_from_span(ss, se, cs, ce)
            } else {
                explicit_hint_from_span(cs, ce, ss, se)
            }
        } else {
            AlignmentHint::Uncertain
        };

        jobs.push(PairJob {
            dataset: spec.label.clone(),
            split: "real".to_owned(),
            label,
            transform,
            kind: kind.to_owned(),
            origin,
            file_a_name: name_a.clone(),
            file_b_name: name_b.clone(),
            path_a: spec.video_dir.join(&name_a),
            path_b: spec.video_dir.join(&name_b),
            hint,
        });
    }
    Ok(jobs)
}

fn load_extra_pairs(path: &Path) -> Result<Vec<PairJob>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("read extra pairs {}: {e}", path.display()))?;
    let mut jobs = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        if cols.len() != 10 {
            return Err(format!(
                "extra pairs line {}: expected 10 TSV columns, got {}",
                idx + 1,
                cols.len()
            ));
        }
        let hint = if cols[7] == "full" {
            AlignmentHint::FullVideo
        } else if cols[7] == "uncertain" {
            AlignmentHint::Uncertain
        } else {
            let offset_s: i32 = cols[7]
                .parse()
                .map_err(|e| format!("line {} bad offset_s: {e}", idx + 1))?;
            let start_a_s: usize = cols[8]
                .parse()
                .map_err(|e| format!("line {} bad start_a_s: {e}", idx + 1))?;
            let end_a_s: usize = cols[9]
                .parse()
                .map_err(|e| format!("line {} bad end_a_s: {e}", idx + 1))?;
            AlignmentHint::Explicit {
                offset_min_s: offset_s,
                offset_max_s: offset_s,
                start_a_s,
                end_a_s,
            }
        };
        let left_file = PathBuf::from(cols[5]);
        let right_file = PathBuf::from(cols[6]);
        let left_name = left_file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let right_name = right_file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        jobs.push(PairJob {
            dataset: cols[0].to_owned(),
            split: cols[1].to_owned(),
            label: cols[2].to_owned(),
            transform: cols[3].to_owned(),
            kind: cols[4].to_owned(),
            origin: "synthetic".to_owned(),
            file_a_name: left_name,
            file_b_name: right_name,
            path_a: left_file,
            path_b: right_file,
            hint,
        });
    }
    Ok(jobs)
}

#[derive(Serialize, Deserialize)]
struct CachedGrid {
    seq: GridSequence,
    decode_io_us: u64,
    grid_extract_us: u64,
}

fn cache_key_for_path(path: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path.to_string_lossy().as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let stem = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!("{stem}.{hash:016x}.json")
}

fn extract_grid_sequence(
    ffmpeg: &Path,
    video_path: &Path,
    cache_dir: Option<&Path>,
) -> Result<(GridSequence, FileTiming), String> {
    let file_name = video_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    if let Some(dir) = cache_dir {
        let cache_file = dir.join(cache_key_for_path(video_path));
        if cache_file.exists() {
            let text = std::fs::read_to_string(&cache_file)
                .map_err(|e| format!("read cache {}: {e}", cache_file.display()))?;
            let cached: CachedGrid = serde_json::from_str(&text)
                .map_err(|e| format!("parse cache {}: {e}", cache_file.display()))?;
            let timing = FileTiming {
                file: file_name,
                frame_count: cached.seq.frame_count,
                decode_io_us: cached.decode_io_us,
                grid_extract_us: cached.grid_extract_us,
                from_cache: true,
            };
            return Ok((cached.seq, timing));
        }
    }

    let vf = format!("fps=1,scale={FRAME_W}:{FRAME_H}:flags=area,format=gray");
    let t_dec = Instant::now();
    let output = Command::new(ffmpeg)
        .args([
            "-v",
            "error",
            "-nostdin",
            "-skip_frame",
            "noref",
            "-threads:v",
            "2",
            "-i",
        ])
        .arg(video_path)
        .args(["-an", "-sn", "-dn", "-vf", &vf, "-f", "rawvideo", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("spawn ffmpeg for {}: {e}", video_path.display()))?;
    let decode_io_us = u64::try_from(t_dec.elapsed().as_micros()).unwrap_or(u64::MAX);

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ffmpeg failed ({}) on {}: {stderr}",
            output.status,
            video_path.display()
        ));
    }

    let t_grid = Instant::now();
    let seq = GridSequence::from_packed_gray(&output.stdout, FRAME_W, FRAME_H);
    let grid_extract_us = u64::try_from(t_grid.elapsed().as_micros()).unwrap_or(u64::MAX);

    if let Some(dir) = cache_dir {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("create cache dir {}: {e}", dir.display()))?;
        let cache_file = dir.join(cache_key_for_path(video_path));
        let cached = CachedGrid {
            seq: seq.clone(),
            decode_io_us,
            grid_extract_us,
        };
        let json = serde_json::to_string(&cached).map_err(|e| e.to_string())?;
        std::fs::write(&cache_file, json)
            .map_err(|e| format!("write cache {}: {e}", cache_file.display()))?;
    }

    let timing = FileTiming {
        file: file_name,
        frame_count: seq.frame_count,
        decode_io_us,
        grid_extract_us,
        from_cache: false,
    };
    Ok((seq, timing))
}

#[allow(clippy::too_many_lines)]
fn run(cli: &CliArgs) -> Result<(), String> {
    let (dev_sources, holdout_sources) = if let Some(splits_path) = &cli.splits {
        let splits_text = std::fs::read_to_string(splits_path)
            .map_err(|e| format!("read splits {}: {e}", splits_path.display()))?;
        let splits: SplitsFile =
            serde_json::from_str(&splits_text).map_err(|e| format!("parse splits: {e}"))?;
        (
            splits.dev_sources.into_iter().collect::<HashSet<String>>(),
            splits
                .holdout_sources
                .into_iter()
                .collect::<HashSet<String>>(),
        )
    } else if !cli.datasets.is_empty() {
        return Err("--splits is required when --dataset is provided".to_owned());
    } else {
        (HashSet::new(), HashSet::new())
    };

    let mut jobs: Vec<PairJob> = Vec::new();
    for spec in &cli.datasets {
        let ds_jobs = load_dataset_jobs(spec, &dev_sources, &holdout_sources)?;
        eprintln!("loaded {} pairs from dataset {}", ds_jobs.len(), spec.label);
        jobs.extend(ds_jobs);
    }
    for spec in &cli.real_datasets {
        let ds_jobs = load_real_dataset_jobs(spec)?;
        eprintln!(
            "loaded {} pairs from real dataset {}",
            ds_jobs.len(),
            spec.label
        );
        jobs.extend(ds_jobs);
    }
    if let Some(extra) = &cli.extra_pairs {
        let ex_jobs = load_extra_pairs(extra)?;
        eprintln!("loaded {} extra synthetic pairs", ex_jobs.len());
        jobs.extend(ex_jobs);
    }

    // Collect unique video paths in deterministic sorted order.
    let mut unique_paths: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for job in &jobs {
        if seen.insert(job.path_a.clone()) {
            unique_paths.push(job.path_a.clone());
        }
        if seen.insert(job.path_b.clone()) {
            unique_paths.push(job.path_b.clone());
        }
    }
    unique_paths.sort();
    eprintln!(
        "decoding/loading {} unique videos for {} pair evaluations...",
        unique_paths.len(),
        jobs.len()
    );

    let mut sequences: HashMap<PathBuf, GridSequence> = HashMap::with_capacity(unique_paths.len());
    let mut file_timings: Vec<FileTiming> = Vec::with_capacity(unique_paths.len());
    for (idx, path) in unique_paths.iter().enumerate() {
        let (seq, timing) = extract_grid_sequence(&cli.ffmpeg, path, cli.cache_dir.as_deref())?;
        if (idx + 1) % 25 == 0 || idx + 1 == unique_paths.len() {
            #[allow(clippy::cast_precision_loss)]
            let decode_ms = timing.decode_io_us as f64 / 1000.0;
            #[allow(clippy::cast_precision_loss)]
            let grid_ms = timing.grid_extract_us as f64 / 1000.0;
            eprintln!(
                "  [{}/{}] {} ({} frames, decode={decode_ms:.1}ms, grid={grid_ms:.2}ms{})",
                idx + 1,
                unique_paths.len(),
                timing.file,
                timing.frame_count,
                if timing.from_cache { ", cached" } else { "" }
            );
        }
        sequences.insert(path.clone(), seq);
        file_timings.push(timing);
    }

    let mut cfg = GridCompareConfig::default();
    if let Some(slack) = cli.max_span_slack_s {
        cfg.max_span_slack_s = slack;
    }
    let mut results: Vec<PairResult> = Vec::with_capacity(jobs.len());
    let mut compare_ns_sum: u128 = 0;

    for job in &jobs {
        let sa = &sequences[&job.path_a];
        let sb = &sequences[&job.path_b];
        let t0 = Instant::now();
        let verdict = compare_grid_sequences(sa, sb, job.hint, &cfg);
        let ns = t0.elapsed().as_nanos();
        compare_ns_sum += ns;

        let (abstain, metrics) = match verdict {
            GridVerdict::Abstained(r) => (Some(r), None),
            GridVerdict::Scored(m) => (None, Some(m)),
        };
        results.push(PairResult {
            dataset: job.dataset.clone(),
            split: job.split.clone(),
            label: job.label.clone(),
            transform: job.transform.clone(),
            kind: job.kind.clone(),
            origin: job.origin.clone(),
            file_a: job.file_a_name.clone(),
            file_b: job.file_b_name.clone(),
            hint: job.hint,
            abstain,
            metrics,
            compare_ns: u64::try_from(ns).unwrap_or(u64::MAX),
        });
    }

    let decode_us_sum: u64 = file_timings.iter().map(|t| t.decode_io_us).sum();
    let extract_us_sum: u64 = file_timings.iter().map(|t| t.grid_extract_us).sum();
    #[allow(clippy::cast_precision_loss)]
    let total_decode_io_ms = decode_us_sum as f64 / 1000.0;
    #[allow(clippy::cast_precision_loss)]
    let total_grid_extract_ms = extract_us_sum as f64 / 1000.0;
    #[allow(clippy::cast_precision_loss)]
    let total_compare_ms = compare_ns_sum as f64 / 1_000_000.0;
    #[allow(clippy::cast_precision_loss)]
    let mean_compare_us = if results.is_empty() {
        0.0
    } else {
        (compare_ns_sum as f64 / 1000.0) / results.len() as f64
    };

    // Quick console summary by (dataset, split, label).
    let mut summary: BTreeMap<(String, String, String), SummaryAcc> = BTreeMap::new();
    for r in &results {
        let key = (r.dataset.clone(), r.split.clone(), r.label.clone());
        let entry = summary.entry(key).or_default();
        entry.total += 1;
        if let Some(m) = r.metrics {
            entry.scored += 1;
            entry.sum_spatial += f64::from(m.spatial_cos_mean);
            entry.sum_dc += f64::from(m.dc_cos);
        }
    }
    println!(
        "=== Grid Motion Eval Summary (files={}, pairs={}, decode={:.1}ms, extract={:.2}ms, compare={:.2}ms / {:.2}us/pair) ===",
        file_timings.len(),
        results.len(),
        total_decode_io_ms,
        total_grid_extract_ms,
        total_compare_ms,
        mean_compare_us
    );
    for ((ds, sp, lbl), acc) in &summary {
        let abst = acc.total - acc.scored;
        #[allow(clippy::cast_precision_loss)]
        let (avg_sp, avg_dc) = if acc.scored > 0 {
            (
                acc.sum_spatial / acc.scored as f64,
                acc.sum_dc / acc.scored as f64,
            )
        } else {
            (0.0, 0.0)
        };
        println!(
            "  {ds:16} {sp:8} {lbl:6} : total={:4} scored={:4} abstain={abst:3} | mean_spatial={avg_sp:+.3} mean_dc={avg_dc:+.3}",
            acc.total, acc.scored
        );
    }

    if let Some(parent) = cli.out_json.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create output dir {}: {e}", parent.display()))?;
    }
    let output = EvalOutput {
        config: cfg,
        file_timings,
        total_decode_io_ms,
        total_grid_extract_ms,
        total_compare_ms,
        mean_compare_us,
        pairs: results,
    };
    let json = serde_json::to_string_pretty(&output).map_err(|e| e.to_string())?;
    std::fs::write(&cli.out_json, json)
        .map_err(|e| format!("write {}: {e}", cli.out_json.display()))?;
    eprintln!("wrote JSON results to {}", cli.out_json.display());
    Ok(())
}

fn main() -> ExitCode {
    let cli = match parse_args() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("grid_motion_eval error: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = run(&cli) {
        eprintln!("grid_motion_eval failed: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
