//! Offline split-line & `PiP` pre-detector + gated region pHash evaluator (P4-A follow-up 2).
//!
//! Decodes each video once at 1 fps grayscale in memory (matching product pHash decode,
//! zero extra decode), optionally excludes product-detected intro/outro intervals
//! (`similarity_edges.intro_outro` from read-only eval DBs or `partial::is_intro_outro`
//! on standalone corpora), runs low-cost `GateAccumulator` on every file, and computes
//! product Tier-1/Tier-2 region pHash ONLY for flagged files and ONLY on their detected
//! rectangles before matching against the stored full-frame index.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

use dupesift_core::types::FileId;
use dupesift_fingerprint::format::{decode_tier1_with_crops, decode_tier2_with_crops};
use dupesift_fingerprint::{
    BorderTracker, DEFAULT_BAR_LIMIT, GrayFrame, SceneHash, Tier1Builder, Tier2Builder, TimedFrame,
};
use dupesift_matcher::partial::{
    explained_x1000, is_intro_outro, partial_clip_params, verify_alignment,
};
use dupesift_membench::region_gate::{
    DetectedRegion, GateAccumulator, GateConfig, GateResult, is_timestamp_excluded, merge_intervals,
};
use dupesift_membench::region_search::{
    FullFrameTarget, RegionMatchConfig, RegionPhashAccumulator, RegionPhashFingerprint,
    RegionPhashMatch, match_region_phash,
};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

struct CliArgs {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    db_path: Option<PathBuf>,
    corpus_dir: Option<PathBuf>,
    video_dir: Option<PathBuf>,
    max_decode_width: u32,
    gate_config: GateConfig,
    exclude_intro_outro: bool,
    phash_max_dists: Vec<u32>,
    include_inner_crops: bool,
    min_area_ratio: f32,
    min_explained_x1000: u32,
    min_span_ms: u64,
    out_json: PathBuf,
}

#[derive(Debug, Clone)]
struct VideoInput {
    file_id: FileId,
    name: String,
    path: PathBuf,
    duration_ms: u64,
    intro_outro_intervals: Vec<(u64, u64)>,
}

struct DbLoadedInputs {
    videos: Vec<VideoInput>,
    targets: Vec<FullFrameTarget>,
    detected: HashSet<(String, String)>,
}

#[derive(Debug, Serialize)]
struct FileGateReport {
    file: String,
    duration_ms: u64,
    frames: usize,
    excluded_frames: usize,
    excluded_intervals_ms: Vec<(u64, u64)>,
    intro_fallback: bool,
    decode_w: u32,
    decode_h: u32,
    decode_ms: f64,
    gate_push_ms: f64,
    gate_eval_ms: f64,
    gated_phash_ms: f64,
    gate: GateResult,
}

#[derive(Debug, Serialize)]
struct GatedPhashHit {
    query: String,
    target: String,
    already_detected: bool,
    max_distance: u32,
    detected_label: String,
    detected_rect: [f32; 4],
    best: RegionPhashMatch,
}

#[derive(Debug, Serialize)]
struct GateProbeReport {
    source_kind: String,
    intro_outro_excluded: bool,
    files_with_intro_outro: usize,
    files_intro_fallback: usize,
    total_frames: usize,
    total_excluded_frames: usize,
    excluded_frame_pct: f64,
    gate_config: GateConfig,
    file_count: usize,
    flagged_count: usize,
    total_detected_regions: usize,
    total_duration_s: f64,
    total_decode_ms: f64,
    total_gate_push_ms: f64,
    total_gate_eval_ms: f64,
    gate_ms_per_video_min: f64,
    total_gated_phash_ms: f64,
    total_match_phash_ms: f64,
    files: Vec<FileGateReport>,
    phash_hits: Vec<GatedPhashHit>,
}

#[allow(clippy::too_many_lines)]
fn parse_args() -> Result<CliArgs, String> {
    let args: Vec<String> = std::env::args().collect();
    let mut ffmpeg: Option<PathBuf> = None;
    let mut ffprobe: Option<PathBuf> = None;
    let mut db_path: Option<PathBuf> = None;
    let mut corpus_dir: Option<PathBuf> = None;
    let mut video_dir: Option<PathBuf> = None;
    let mut max_decode_width = 640u32;
    let mut gate_config = GateConfig::default();
    let mut exclude_intro_outro = false;
    let mut phash_max_dists = vec![dupesift_core::DEFAULT_PARTIAL_MAX_DISTANCE];
    let mut include_inner_crops = false;
    let mut min_area_ratio = 0.04f32;
    let mut min_explained_x1000 = 380u32;
    let mut min_span_ms = 10_000u64;
    let mut out_json: Option<PathBuf> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--ffmpeg" => {
                i += 1;
                ffmpeg = Some(PathBuf::from(args.get(i).ok_or("--ffmpeg needs value")?));
            }
            "--ffprobe" => {
                i += 1;
                ffprobe = Some(PathBuf::from(args.get(i).ok_or("--ffprobe needs value")?));
            }
            "--db" => {
                i += 1;
                db_path = Some(PathBuf::from(args.get(i).ok_or("--db needs value")?));
            }
            "--corpus-dir" => {
                i += 1;
                corpus_dir = Some(PathBuf::from(
                    args.get(i).ok_or("--corpus-dir needs value")?,
                ));
            }
            "--video-dir" => {
                i += 1;
                video_dir = Some(PathBuf::from(args.get(i).ok_or("--video-dir needs value")?));
            }
            "--max-decode-width" => {
                i += 1;
                max_decode_width = args
                    .get(i)
                    .ok_or("--max-decode-width needs value")?
                    .parse()
                    .map_err(|_| "invalid --max-decode-width")?;
            }
            "--exclude-intro-outro" => {
                exclude_intro_outro = true;
            }
            "--sample-stride" => {
                i += 1;
                gate_config.sample_stride = args
                    .get(i)
                    .ok_or("--sample-stride needs value")?
                    .parse()
                    .map_err(|_| "invalid --sample-stride")?;
            }
            "--min-sampled-pairs" => {
                i += 1;
                gate_config.min_sampled_pairs = args
                    .get(i)
                    .ok_or("--min-sampled-pairs needs value")?
                    .parse()
                    .map_err(|_| "invalid --min-sampled-pairs")?;
            }
            "--split-drop" => {
                i += 1;
                gate_config.split_drop_thresh = args
                    .get(i)
                    .ok_or("--split-drop needs value")?
                    .parse()
                    .map_err(|_| "invalid --split-drop")?;
            }
            "--split-edge" => {
                i += 1;
                gate_config.split_edge_thresh = args
                    .get(i)
                    .ok_or("--split-edge needs value")?
                    .parse()
                    .map_err(|_| "invalid --split-edge")?;
            }
            "--split-edge-margin" => {
                i += 1;
                gate_config.split_edge_margin_frac = args
                    .get(i)
                    .ok_or("--split-edge-margin needs value")?
                    .parse()
                    .map_err(|_| "invalid --split-edge-margin")?;
            }
            "--pip-drop" => {
                i += 1;
                let v: f32 = args
                    .get(i)
                    .ok_or("--pip-drop needs value")?
                    .parse()
                    .map_err(|_| "invalid --pip-drop")?;
                gate_config.pip_drop_thresh = v;
                gate_config.pip_px_drop_thresh = (v - 0.10).max(0.25);
            }
            "--pip-edge" => {
                i += 1;
                gate_config.pip_edge_thresh = args
                    .get(i)
                    .ok_or("--pip-edge needs value")?
                    .parse()
                    .map_err(|_| "invalid --pip-edge")?;
            }
            "--min-pip-side" => {
                i += 1;
                gate_config.min_pip_side_frac = args
                    .get(i)
                    .ok_or("--min-pip-side needs value")?
                    .parse()
                    .map_err(|_| "invalid --min-pip-side")?;
            }
            "--min-interior-rms" => {
                i += 1;
                gate_config.min_interior_rms = args
                    .get(i)
                    .ok_or("--min-interior-rms needs value")?
                    .parse()
                    .map_err(|_| "invalid --min-interior-rms")?;
            }
            "--strip-anisotropy" => {
                i += 1;
                gate_config.strip_anisotropy_thresh = args
                    .get(i)
                    .ok_or("--strip-anisotropy needs value")?
                    .parse()
                    .map_err(|_| "invalid --strip-anisotropy")?;
            }
            "--phash-max-dists" => {
                i += 1;
                phash_max_dists = args
                    .get(i)
                    .ok_or("--phash-max-dists needs value")?
                    .split(',')
                    .map(|s| {
                        s.trim()
                            .parse::<u32>()
                            .map_err(|_| format!("bad dist: {s}"))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
            }
            "--include-inner-crops" => {
                include_inner_crops = true;
            }
            "--min-area-ratio" => {
                i += 1;
                min_area_ratio = args
                    .get(i)
                    .ok_or("--min-area-ratio needs value")?
                    .parse()
                    .map_err(|_| "invalid --min-area-ratio")?;
            }
            "--min-explained" => {
                i += 1;
                min_explained_x1000 = args
                    .get(i)
                    .ok_or("--min-explained needs value")?
                    .parse()
                    .map_err(|_| "invalid --min-explained")?;
            }
            "--min-span-ms" => {
                i += 1;
                min_span_ms = args
                    .get(i)
                    .ok_or("--min-span-ms needs value")?
                    .parse()
                    .map_err(|_| "invalid --min-span-ms")?;
            }
            "--out-json" => {
                i += 1;
                out_json = Some(PathBuf::from(args.get(i).ok_or("--out-json needs value")?));
            }
            other => return Err(format!("unknown arg: {other}")),
        }
        i += 1;
    }

    let ffmpeg = ffmpeg.ok_or("--ffmpeg is required")?;
    let ffprobe = ffprobe.unwrap_or_else(|| {
        let name = if cfg!(windows) {
            "ffprobe.exe"
        } else {
            "ffprobe"
        };
        ffmpeg
            .parent()
            .map_or_else(|| PathBuf::from(name), |p| p.join(name))
    });
    if db_path.is_none() && corpus_dir.is_none() {
        return Err("either --db or --corpus-dir is required".into());
    }
    let out_json = out_json.ok_or("--out-json is required")?;

    Ok(CliArgs {
        ffmpeg,
        ffprobe,
        db_path,
        corpus_dir,
        video_dir,
        max_decode_width,
        gate_config,
        exclude_intro_outro,
        phash_max_dists,
        include_inner_crops,
        min_area_ratio,
        min_explained_x1000,
        min_span_ms,
        out_json,
    })
}

fn canonical_str_pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_owned(), b.to_owned())
    } else {
        (b.to_owned(), a.to_owned())
    }
}

fn open_readonly_db(path: &Path) -> Result<Connection, String> {
    let normalized = path.to_string_lossy().replace('\\', "/");
    let uri = format!("file:{normalized}?mode=ro&immutable=1");
    Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(|e| format!("open readonly db: {e}"))
}

#[allow(clippy::too_many_lines)]
fn load_db_inputs(
    db_path: &Path,
    video_dir: Option<&Path>,
    exclude_intro_outro: bool,
) -> Result<DbLoadedInputs, String> {
    let conn = open_readonly_db(db_path)?;
    let mut videos = Vec::new();
    let mut id_to_name = HashMap::<i64, String>::new();
    let mut id_to_dur = HashMap::<i64, u64>::new();

    {
        let mut stmt = conn
            .prepare(
                "SELECT id, path, COALESCE(duration_ms, 0) FROM files WHERE deleted_at IS NULL ORDER BY id",
            )
            .map_err(|e| format!("query files: {e}"))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| format!("map files: {e}"))?;
        for row in rows {
            let (id, raw_path, dur) = row.map_err(|e| format!("row files: {e}"))?;
            let path_obj = PathBuf::from(&raw_path);
            let name = path_obj
                .file_name()
                .map_or_else(|| raw_path.clone(), |n| n.to_string_lossy().into_owned());
            let resolved = if let Some(dir) = video_dir {
                dir.join(&name)
            } else {
                path_obj
            };
            let dur_u64 = u64::try_from(dur.max(0)).unwrap_or(0);
            id_to_name.insert(id, name.clone());
            id_to_dur.insert(id, dur_u64);
            videos.push(VideoInput {
                file_id: FileId(id),
                name,
                path: resolved,
                duration_ms: dur_u64,
                intro_outro_intervals: Vec::new(),
            });
        }
    }

    // Load product-tagged intro/outro intervals from similarity_edges.
    let mut intro_by_file = HashMap::<i64, Vec<(u64, u64)>>::new();
    if exclude_intro_outro {
        let mut stmt = conn
            .prepare(
                "SELECT file_a, file_b, clip_start_ms, clip_end_ms, source_start_ms, source_end_ms \
                 FROM similarity_edges WHERE intro_outro != 0",
            )
            .map_err(|e| format!("query similarity_edges intro_outro: {e}"))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                ))
            })
            .map_err(|e| format!("map similarity_edges intro_outro: {e}"))?;
        for row in rows {
            let (fa, fb, cs, ce, ss, se) = row.map_err(|e| format!("row intro_outro: {e}"))?;
            if let (Some(cs), Some(ce), Some(ss), Some(se)) = (cs, ce, ss, se) {
                let da = id_to_dur.get(&fa).copied().unwrap_or(0);
                let db = id_to_dur.get(&fb).copied().unwrap_or(0);
                let (clip_id, src_id) = if da <= db { (fa, fb) } else { (fb, fa) };
                if ce > cs && cs >= 0 {
                    intro_by_file.entry(clip_id).or_default().push((
                        u64::try_from(cs).unwrap_or(0),
                        u64::try_from(ce).unwrap_or(0),
                    ));
                }
                if se > ss && ss >= 0 {
                    intro_by_file.entry(src_id).or_default().push((
                        u64::try_from(ss).unwrap_or(0),
                        u64::try_from(se).unwrap_or(0),
                    ));
                }
            }
        }
        for v in &mut videos {
            if let Some(raw) = intro_by_file.remove(&v.file_id.0) {
                v.intro_outro_intervals = merge_intervals(raw);
            }
        }
    }

    let mut tier1_map = HashMap::<i64, u64>::new();
    let mut scenes_map = HashMap::<i64, Vec<SceneHash>>::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT file_id, tier1_global, COALESCE(partial_temporal, tier2_temporal) \
                 FROM fingerprints",
            )
            .map_err(|e| format!("query fingerprints: {e}"))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<Vec<u8>>>(1)?,
                    r.get::<_, Option<Vec<u8>>>(2)?,
                ))
            })
            .map_err(|e| format!("map fingerprints: {e}"))?;
        for row in rows {
            let (fid, t1_blob, t2_blob) = row.map_err(|e| format!("row fp: {e}"))?;
            if let Some(blob) = t1_blob
                && let Ok((t1, _)) = decode_tier1_with_crops(&blob)
            {
                tier1_map.insert(fid, t1.global_phash);
            }
            if let Some(blob) = t2_blob
                && let Ok((t2, _)) = decode_tier2_with_crops(&blob)
            {
                scenes_map.insert(fid, t2.scenes);
            }
        }
    }

    let mut detected = HashSet::<(String, String)>::new();
    let mut exact_equiv: HashMap<i64, Vec<i64>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT g.id, g.trust_level, m.file_id \
                 FROM duplicate_groups g \
                 INNER JOIN duplicate_group_members m ON m.group_id = g.id \
                 INNER JOIN files f ON f.id = m.file_id AND f.deleted_at IS NULL \
                 ORDER BY g.id, m.file_id",
            )
            .map_err(|e| format!("query groups: {e}"))?;
        let mut by_group: BTreeMap<i64, (String, Vec<i64>)> = BTreeMap::new();
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| format!("map groups: {e}"))?;
        for row in rows {
            let (gid, trust, fid) = row.map_err(|e| format!("row groups: {e}"))?;
            by_group
                .entry(gid)
                .or_insert_with(|| (trust, Vec::new()))
                .1
                .push(fid);
        }
        for (trust, members) in by_group.values() {
            if trust == "EXACT" {
                for &m in members {
                    exact_equiv.insert(m, members.clone());
                }
            }
        }
        for (_, members) in by_group.values() {
            for (idx, &a) in members.iter().enumerate() {
                for &b in &members[idx + 1..] {
                    let single_a = [a];
                    let single_b = [b];
                    let eq_a = exact_equiv.get(&a).map_or(&single_a[..], Vec::as_slice);
                    let eq_b = exact_equiv.get(&b).map_or(&single_b[..], Vec::as_slice);
                    for &ea in eq_a {
                        for &eb in eq_b {
                            if ea != eb
                                && let (Some(na), Some(nb)) =
                                    (id_to_name.get(&ea), id_to_name.get(&eb))
                            {
                                detected.insert(canonical_str_pair(na, nb));
                            }
                        }
                    }
                }
            }
        }
    }

    let targets = videos
        .iter()
        .map(|v| {
            let mut scenes = scenes_map.remove(&v.file_id.0).unwrap_or_default();
            if exclude_intro_outro && !v.intro_outro_intervals.is_empty() {
                let kept: Vec<SceneHash> = scenes
                    .iter()
                    .copied()
                    .filter(|s| !is_timestamp_excluded(s.timestamp_ms, &v.intro_outro_intervals))
                    .collect();
                if kept.len() * 5 >= scenes.len() {
                    scenes = kept;
                }
            }
            FullFrameTarget {
                file_id: v.file_id,
                name: v.name.clone(),
                duration_ms: v.duration_ms,
                tier1_global: tier1_map.get(&v.file_id.0).copied(),
                scenes,
                learned: None,
            }
        })
        .collect();

    Ok(DbLoadedInputs {
        videos,
        targets,
        detected,
    })
}

fn load_corpus_videos(corpus_dir: &Path) -> Result<Vec<VideoInput>, String> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(corpus_dir)
        .map_err(|e| format!("read corpus dir: {e}"))?
        .filter_map(std::result::Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension().and_then(|s| s.to_str()).is_some_and(|ext| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "mp4" | "mkv" | "mov" | "avi" | "webm" | "m4v"
                    )
                })
        })
        .collect();
    entries.sort();
    Ok(entries
        .into_iter()
        .enumerate()
        .map(|(i, path)| {
            let name = path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            VideoInput {
                file_id: FileId(i64::try_from(i + 1).unwrap_or(1)),
                name,
                path,
                duration_ms: 0,
                intro_outro_intervals: Vec::new(),
            }
        })
        .collect())
}

/// Detects product `partial::is_intro_outro` intervals across standalone corpus videos using
/// their full-frame Tier-2 scenes (same rule that populates `similarity_edges.intro_outro`).
fn detect_standalone_intro_outro(targets: &[FullFrameTarget]) -> HashMap<FileId, Vec<(u64, u64)>> {
    let mut by_file: HashMap<FileId, Vec<(u64, u64)>> = HashMap::new();
    let params = partial_clip_params();
    for (i, a) in targets.iter().enumerate() {
        for b in &targets[(i + 1)..] {
            let (clip, src) = if a.duration_ms <= b.duration_ms {
                (a, b)
            } else {
                (b, a)
            };
            if clip.scenes.is_empty() || src.scenes.is_empty() {
                continue;
            }
            let tail_off = i64::try_from(src.scenes.len()).unwrap_or(0)
                - i64::try_from(clip.scenes.len()).unwrap_or(0);
            let offsets = if tail_off == 0 {
                vec![0i64]
            } else {
                vec![0i64, tail_off]
            };
            for off in offsets {
                if let Some(aligned) =
                    verify_alignment(&clip.scenes, src.file_id, &src.scenes, off, params)
                    && is_intro_outro(
                        &aligned,
                        explained_x1000(&clip.scenes, &[aligned]),
                        Some(clip.duration_ms),
                        Some(src.duration_ms),
                    )
                {
                    if aligned.clip_end_ms > aligned.clip_start_ms {
                        by_file
                            .entry(clip.file_id)
                            .or_default()
                            .push((aligned.clip_start_ms, aligned.clip_end_ms));
                    }
                    if aligned.end_ms > aligned.start_ms {
                        by_file
                            .entry(src.file_id)
                            .or_default()
                            .push((aligned.start_ms, aligned.end_ms));
                    }
                }
            }
        }
    }
    for ivs in by_file.values_mut() {
        *ivs = merge_intervals(std::mem::take(ivs));
    }
    by_file
}

fn probe_video_info(ffprobe: &Path, path: &Path) -> Result<(u32, u32, u64), String> {
    let out = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height:format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(path)
        .output()
        .map_err(|e| format!("ffprobe spawn: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "ffprobe failed for {}: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if lines.len() < 2 {
        return Err(format!("unexpected ffprobe output: {text}"));
    }
    let w: u32 = lines[0]
        .parse()
        .map_err(|_| format!("bad width: {}", lines[0]))?;
    let h: u32 = lines[1]
        .parse()
        .map_err(|_| format!("bad height: {}", lines[1]))?;
    let duration_secs: f64 = lines
        .get(2)
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let dur_ms = (duration_secs * 1000.0).round().max(0.0) as u64;
    Ok((w, h, dur_ms))
}

fn compute_decode_dims(src_w: u32, src_h: u32, max_w: u32) -> (u32, u32) {
    if src_w <= max_w || max_w == 0 {
        let w = (src_w / 2).max(1) * 2;
        let h = (src_h / 2).max(1) * 2;
        return (w, h);
    }
    let w = (max_w / 2).max(1) * 2;
    let h_raw = u64::from(src_h) * u64::from(w) / u64::from(src_w.max(1));
    let h = u32::try_from(h_raw).unwrap_or(2).div_ceil(2).max(1) * 2;
    (w, h)
}

fn decode_1fps_gray(
    ffmpeg: &Path,
    path: &Path,
    decode_w: u32,
    decode_h: u32,
) -> Result<Vec<Vec<u8>>, String> {
    let vf = format!("fps=1,scale={decode_w}:{decode_h}:flags=bicubic");
    let mut child = Command::new(ffmpeg)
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
        .arg(path)
        .args(["-vf", &vf, "-f", "rawvideo", "-pix_fmt", "gray", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg spawn: {e}"))?;

    let frame_bytes = (decode_w as usize) * (decode_h as usize);
    let mut frames = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        loop {
            let mut buf = vec![0u8; frame_bytes];
            let mut filled = 0usize;
            while filled < frame_bytes {
                let n = stdout
                    .read(&mut buf[filled..])
                    .map_err(|e| format!("read ffmpeg stdout: {e}"))?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            if filled < frame_bytes {
                break;
            }
            frames.push(buf);
        }
    }
    let status = child.wait().map_err(|e| format!("ffmpeg wait: {e}"))?;
    if !status.success() {
        let mut err = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            let _ = stderr.read_to_string(&mut err);
        }
        return Err(format!("ffmpeg failed for {}: {err}", path.display()));
    }
    Ok(frames)
}

struct DecodedVideo {
    video: VideoInput,
    dw: u32,
    dh: u32,
    decode_ms: f64,
    frames: Vec<Vec<u8>>,
}

struct FlaggedQuery {
    video: VideoInput,
    detected: Vec<(DetectedRegion, RegionPhashFingerprint)>,
}

fn effective_excluded_intervals(
    frames_len: usize,
    raw_excluded: &[(u64, u64)],
    gate_cfg: GateConfig,
) -> (&[(u64, u64)], bool) {
    if raw_excluded.is_empty() || frames_len == 0 {
        return (&[], false);
    }
    let excluded_cnt = (0..frames_len)
        .filter(|&idx| is_timestamp_excluded((idx as u64) * 1_000, raw_excluded))
        .count();
    let kept = frames_len.saturating_sub(excluded_cnt);
    let min_needed = (gate_cfg.min_sampled_pairs + 1) * gate_cfg.sample_stride.max(1);
    if kept < min_needed || kept * 5 < frames_len {
        (&[], true)
    } else {
        (raw_excluded, false)
    }
}

fn evaluate_decoded_video(
    args: &CliArgs,
    decoded: &DecodedVideo,
    raw_excluded: &[(u64, u64)],
) -> (Option<FlaggedQuery>, FileGateReport) {
    let (effective_excl, intro_fallback) = if args.exclude_intro_outro {
        effective_excluded_intervals(decoded.frames.len(), raw_excluded, args.gate_config)
    } else {
        (&[][..], false)
    };

    let push_started = Instant::now();
    let mut gate_acc = GateAccumulator::new(args.gate_config.sample_stride);
    for (idx, gray) in decoded.frames.iter().enumerate() {
        let ts = (idx as u64) * 1_000;
        let _ = gate_acc.push_frame_at(ts, gray, decoded.dw, decoded.dh, effective_excl);
    }
    let gate_push_ms = push_started.elapsed().as_secs_f64() * 1000.0;

    let eval_started = Instant::now();
    let gate = gate_acc.evaluate(args.gate_config);
    let gate_eval_ms = eval_started.elapsed().as_secs_f64() * 1000.0;

    let mut gated_phash_ms = 0.0;
    let flagged_query = if gate.flagged {
        let phash_started = Instant::now();
        let mut accs: Vec<RegionPhashAccumulator> = gate
            .regions
            .iter()
            .map(|r| RegionPhashAccumulator::new(r.to_region_spec()))
            .collect();
        for (idx, gray) in decoded.frames.iter().enumerate() {
            let ts = (idx as u64) * 1_000;
            if is_timestamp_excluded(ts, effective_excl) {
                continue;
            }
            for acc in &mut accs {
                let _ = acc.push_frame(ts, gray, decoded.dw, decoded.dh);
            }
        }
        let detected: Vec<(DetectedRegion, RegionPhashFingerprint)> = gate
            .regions
            .iter()
            .cloned()
            .zip(accs.into_iter().map(RegionPhashAccumulator::finish))
            .collect();
        gated_phash_ms = phash_started.elapsed().as_secs_f64() * 1000.0;
        Some(FlaggedQuery {
            video: decoded.video.clone(),
            detected,
        })
    } else {
        None
    };

    let report = FileGateReport {
        file: decoded.video.name.clone(),
        duration_ms: decoded.video.duration_ms,
        frames: decoded.frames.len(),
        excluded_frames: gate.excluded_frames,
        excluded_intervals_ms: effective_excl.to_vec(),
        intro_fallback,
        decode_w: decoded.dw,
        decode_h: decoded.dh,
        decode_ms: decoded.decode_ms,
        gate_push_ms,
        gate_eval_ms,
        gated_phash_ms,
        gate,
    };
    (flagged_query, report)
}

#[allow(clippy::too_many_lines, clippy::cast_precision_loss)]
fn run() -> Result<(), String> {
    let args = parse_args()?;
    let (source_kind, videos, mut targets, detected_pairs) = if let Some(db_path) =
        args.db_path.as_deref()
    {
        let loaded = load_db_inputs(db_path, args.video_dir.as_deref(), args.exclude_intro_outro)?;
        (
            "eval_db".to_owned(),
            loaded.videos,
            loaded.targets,
            loaded.detected,
        )
    } else {
        let dir = args.corpus_dir.as_deref().ok_or("missing --corpus-dir")?;
        let v = load_corpus_videos(dir)?;
        (
            "standalone_corpus".to_owned(),
            v,
            Vec::new(),
            HashSet::new(),
        )
    };

    let standalone = args.db_path.is_none();
    let mut file_reports = Vec::with_capacity(videos.len());
    let mut flagged_queries = Vec::new();

    if standalone {
        // Standalone mode: decode all videos first so product partial::is_intro_outro can be
        // computed across the corpus before gate & region evaluation when --exclude-intro-outro is on.
        let mut decoded_all = Vec::with_capacity(videos.len());
        for video in &videos {
            let (src_w, src_h, probed_dur_ms) = probe_video_info(&args.ffprobe, &video.path)?;
            let duration_ms = if video.duration_ms > 0 {
                video.duration_ms
            } else {
                probed_dur_ms
            };
            let (dw, dh) = compute_decode_dims(src_w, src_h, args.max_decode_width);
            let decode_started = Instant::now();
            let frames = decode_1fps_gray(&args.ffmpeg, &video.path, dw, dh)?;
            let decode_ms = decode_started.elapsed().as_secs_f64() * 1000.0;

            let mut t1 = Tier1Builder::new();
            let mut t2 = Tier2Builder::new();
            let mut borders = BorderTracker::new();
            for (idx, gray) in frames.iter().enumerate() {
                let (tw, th, trimmed) = borders.trim(dw, dh, gray, DEFAULT_BAR_LIMIT);
                let gf = GrayFrame {
                    width: tw,
                    height: th,
                    pixels: &trimmed,
                };
                let _ = t1.push_and_phash(&gf);
                t2.push(&TimedFrame {
                    timestamp_ms: (idx as u64) * 1_000,
                    frame: gf,
                });
            }
            targets.push(FullFrameTarget {
                file_id: video.file_id,
                name: video.name.clone(),
                duration_ms,
                tier1_global: Some(t1.finish()),
                scenes: t2.finish_with_views().0.scenes,
                learned: None,
            });
            decoded_all.push(DecodedVideo {
                video: VideoInput {
                    duration_ms,
                    ..video.clone()
                },
                dw,
                dh,
                decode_ms,
                frames,
            });
        }

        let standalone_intros = if args.exclude_intro_outro {
            let map = detect_standalone_intro_outro(&targets);
            for t in &mut targets {
                if let Some(ivs) = map.get(&t.file_id) {
                    let kept: Vec<SceneHash> = t
                        .scenes
                        .iter()
                        .copied()
                        .filter(|s| !is_timestamp_excluded(s.timestamp_ms, ivs))
                        .collect();
                    if kept.len() * 5 >= t.scenes.len() {
                        t.scenes = kept;
                    }
                }
            }
            map
        } else {
            HashMap::new()
        };

        for (idx, dec) in decoded_all.iter().enumerate() {
            let excl = standalone_intros
                .get(&dec.video.file_id)
                .map_or(&[][..], Vec::as_slice);
            let (maybe_query, report) = evaluate_decoded_video(&args, dec, excl);
            if report.gate.flagged {
                eprintln!(
                    "[{}/{}] FLAGGED {} (regions={}, split_drop={:.2}, pip_drop={:.2}, excl={}, gate={:.2}ms, phash={:.1}ms)",
                    idx + 1,
                    decoded_all.len(),
                    dec.video.name,
                    report.gate.regions.len(),
                    report.gate.max_split_drop,
                    report.gate.max_pip_drop,
                    report.excluded_frames,
                    report.gate_push_ms + report.gate_eval_ms,
                    report.gated_phash_ms,
                );
            }
            if let Some(q) = maybe_query {
                flagged_queries.push(q);
            }
            file_reports.push(report);
        }
    } else {
        // eval_db mode: stream one video at a time (keeps RAM tiny on 140+ file corpora).
        for (idx, video) in videos.iter().enumerate() {
            let (src_w, src_h, probed_dur_ms) = probe_video_info(&args.ffprobe, &video.path)?;
            let duration_ms = if video.duration_ms > 0 {
                video.duration_ms
            } else {
                probed_dur_ms
            };
            let (dw, dh) = compute_decode_dims(src_w, src_h, args.max_decode_width);
            let decode_started = Instant::now();
            let frames = decode_1fps_gray(&args.ffmpeg, &video.path, dw, dh)?;
            let decode_ms = decode_started.elapsed().as_secs_f64() * 1000.0;

            let dec = DecodedVideo {
                video: VideoInput {
                    duration_ms,
                    ..video.clone()
                },
                dw,
                dh,
                decode_ms,
                frames,
            };
            let (maybe_query, report) =
                evaluate_decoded_video(&args, &dec, &video.intro_outro_intervals);
            if report.gate.flagged {
                eprintln!(
                    "[{}/{}] FLAGGED {} (regions={}, split_drop={:.2}, pip_drop={:.2}, excl={}, gate={:.2}ms, phash={:.1}ms)",
                    idx + 1,
                    videos.len(),
                    video.name,
                    report.gate.regions.len(),
                    report.gate.max_split_drop,
                    report.gate.max_pip_drop,
                    report.excluded_frames,
                    report.gate_push_ms + report.gate_eval_ms,
                    report.gated_phash_ms,
                );
            }
            if let Some(q) = maybe_query {
                flagged_queries.push(q);
            }
            file_reports.push(report);
        }
    }

    let match_started = Instant::now();
    let mut phash_hits = Vec::new();
    for &max_d in &args.phash_max_dists {
        let cfg = RegionMatchConfig {
            phash_max_distance: max_d,
            min_explained_x1000: args.min_explained_x1000,
            min_span_ms: args.min_span_ms,
            min_area_ratio: args.min_area_ratio,
            include_region_inner_crops: args.include_inner_crops,
            ..RegionMatchConfig::default()
        };
        for q in &flagged_queries {
            for target in &targets {
                if q.video.file_id == target.file_id {
                    continue;
                }
                let mut best: Option<(DetectedRegion, RegionPhashMatch)> = None;
                for (det, fp) in &q.detected {
                    if let Some(hit) = match_region_phash(q.video.duration_ms, fp, target, cfg) {
                        let is_better = best.as_ref().is_none_or(|(_, cur)| {
                            hit.matched_scenes > cur.matched_scenes
                                || (hit.matched_scenes == cur.matched_scenes
                                    && hit.explained_x1000 > cur.explained_x1000)
                        });
                        if is_better {
                            best = Some((det.clone(), hit));
                        }
                    }
                }
                if let Some((det, hit)) = best {
                    let already =
                        detected_pairs.contains(&canonical_str_pair(&q.video.name, &target.name));
                    phash_hits.push(GatedPhashHit {
                        query: q.video.name.clone(),
                        target: target.name.clone(),
                        already_detected: already,
                        max_distance: max_d,
                        detected_label: det.label,
                        detected_rect: [det.x0, det.y0, det.x1, det.y1],
                        best: hit,
                    });
                }
            }
        }
    }
    let total_match_phash_ms = match_started.elapsed().as_secs_f64() * 1000.0;

    let total_duration_s: f64 = file_reports
        .iter()
        .map(|f| f.duration_ms as f64 / 1000.0)
        .sum();
    let total_frames: usize = file_reports.iter().map(|f| f.frames).sum();
    let total_excluded_frames: usize = file_reports.iter().map(|f| f.excluded_frames).sum();
    let files_with_intro_outro = file_reports
        .iter()
        .filter(|f| !f.excluded_intervals_ms.is_empty())
        .count();
    let files_intro_fallback = file_reports.iter().filter(|f| f.intro_fallback).count();
    let excluded_frame_pct = if total_frames > 0 {
        (total_excluded_frames as f64) * 100.0 / (total_frames as f64)
    } else {
        0.0
    };
    let total_decode_ms: f64 = file_reports.iter().map(|f| f.decode_ms).sum();
    let total_gate_push_ms: f64 = file_reports.iter().map(|f| f.gate_push_ms).sum();
    let total_gate_eval_ms: f64 = file_reports.iter().map(|f| f.gate_eval_ms).sum();
    let total_gated_phash_ms: f64 = file_reports.iter().map(|f| f.gated_phash_ms).sum();
    let flagged_count = file_reports.iter().filter(|f| f.gate.flagged).count();
    let total_detected_regions: usize = file_reports.iter().map(|f| f.gate.regions.len()).sum();
    let gate_ms_per_video_min = if total_duration_s > 0.0 {
        (total_gate_push_ms + total_gate_eval_ms) / (total_duration_s / 60.0)
    } else {
        0.0
    };

    let report = GateProbeReport {
        source_kind,
        intro_outro_excluded: args.exclude_intro_outro,
        files_with_intro_outro,
        files_intro_fallback,
        total_frames,
        total_excluded_frames,
        excluded_frame_pct,
        gate_config: args.gate_config,
        file_count: file_reports.len(),
        flagged_count,
        total_detected_regions,
        total_duration_s,
        total_decode_ms,
        total_gate_push_ms,
        total_gate_eval_ms,
        gate_ms_per_video_min,
        total_gated_phash_ms,
        total_match_phash_ms,
        files: file_reports,
        phash_hits,
    };

    if let Some(parent) = args.out_json.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create output dir: {e}"))?;
    }
    let json = serde_json::to_string_pretty(&report).map_err(|e| format!("serialize: {e}"))?;
    std::fs::write(&args.out_json, json).map_err(|e| format!("write out-json: {e}"))?;
    eprintln!(
        "done: files={} flagged={}/{} regions={} excl={}/{} ({:.2}%) gate={:.1}ms ({:.2} ms/min) gated_phash={:.1}ms match={:.1}ms decode={:.1}ms hits={}",
        report.file_count,
        report.flagged_count,
        report.file_count,
        report.total_detected_regions,
        report.total_excluded_frames,
        report.total_frames,
        report.excluded_frame_pct,
        report.total_gate_push_ms + report.total_gate_eval_ms,
        report.gate_ms_per_video_min,
        report.total_gated_phash_ms,
        report.total_match_phash_ms,
        report.total_decode_ms,
        report.phash_hits.len(),
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
