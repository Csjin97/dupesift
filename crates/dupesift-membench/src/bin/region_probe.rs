//! Offline split-screen & `PiP` region-candidate evaluator (P4-A).
//!
//! Decodes each query video once at 1 fps in memory via bundled FFmpeg, crops candidate
//! regions in memory, builds product Tier-1/Tier-2 pHash and optional learned embeddings
//! (`student_medium256_ep30_v1`), and matches query regions against stored full-frame
//! indexes (read-only eval DB copy or standalone corpus directory) with continuous
//! temporal alignment, span, static-region, and area verification.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

use dupesift_core::types::FileId;
use dupesift_daemon::precise::model::{InputLayout, ModelManifest};
use dupesift_db::repo::decode_phashes;
use dupesift_fingerprint::format::{decode_tier1_with_crops, decode_tier2_with_crops};
use dupesift_fingerprint::{
    BorderTracker, DEFAULT_BAR_LIMIT, GrayFrame, SceneHash, Tier1Builder, Tier2Builder, TimedFrame,
};
use dupesift_matcher::learned_verify::{DIFF_THRESHOLD, LearnedSequence};
use dupesift_membench::region_search::{
    FullFrameTarget, PixelRect, RegionFamily, RegionLearnedMatch, RegionMatchConfig,
    RegionPhashAccumulator, RegionPhashFingerprint, RegionPhashMatch, RegionSpec,
    crop_resize_rgb24, match_region_learned, match_region_phash, rgb24_to_luma,
    rgb24_to_nchw_tensor, specs_for_families,
};
use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::TensorRef;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

const BATCH_SIZE: usize = 16;
const INT8_SCALE: f32 = 1.0 / 127.0;

struct CliArgs {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    db_path: Option<PathBuf>,
    corpus_dir: Option<PathBuf>,
    video_dir: Option<PathBuf>,
    families: Vec<RegionFamily>,
    run_phash: bool,
    run_learned: bool,
    model_dir: Option<PathBuf>,
    ort_dir: Option<PathBuf>,
    intra_threads: usize,
    max_decode_width: u32,
    phash_max_dists: Vec<u32>,
    include_inner_crops: bool,
    learned_thresholds: Vec<f32>,
    min_area_ratio: f32,
    min_explained_x1000: u32,
    min_span_ms: u64,
    query_filters: Vec<String>,
    out_json: PathBuf,
}

#[derive(Debug, Clone)]
struct VideoInput {
    file_id: FileId,
    name: String,
    path: PathBuf,
    duration_ms: u64,
}

#[derive(Debug, Serialize)]
struct FileTimingReport {
    file: String,
    duration_ms: u64,
    frames: usize,
    decode_w: u32,
    decode_h: u32,
    decode_ms: f64,
    phash_full_ms: f64,
    phash_regions_ms: f64,
    learned_full_ms: f64,
    learned_regions_ms: f64,
    learned_frames_inferred: usize,
    learned_frames_reused: usize,
}

#[derive(Debug, Serialize)]
struct PairPhashHit {
    query: String,
    target: String,
    already_detected: bool,
    max_distance: u32,
    best: RegionPhashMatch,
    by_family: BTreeMap<String, RegionPhashMatch>,
}

#[derive(Debug, Serialize)]
struct PairLearnedHit {
    query: String,
    target: String,
    already_detected: bool,
    threshold_x1000: u32,
    best: RegionLearnedMatch,
    by_family: BTreeMap<String, RegionLearnedMatch>,
}

#[derive(Debug, Serialize)]
struct FullFrameBaselineHit {
    file_a: String,
    file_b: String,
    phash_matched: bool,
    learned_matched: bool,
}

#[derive(Debug, Serialize)]
struct ProbeReport {
    source_kind: String,
    families: Vec<String>,
    region_count: usize,
    file_count: usize,
    query_count: usize,
    total_decode_ms: f64,
    total_phash_full_ms: f64,
    total_phash_regions_ms: f64,
    total_learned_full_ms: f64,
    total_learned_regions_ms: f64,
    total_match_phash_ms: f64,
    total_match_learned_ms: f64,
    file_timings: Vec<FileTimingReport>,
    full_frame_baseline: Vec<FullFrameBaselineHit>,
    phash_hits: Vec<PairPhashHit>,
    learned_hits: Vec<PairLearnedHit>,
}

struct LearnedRunner {
    _env: Environment,
    session: Session,
    input_name: String,
    output_name: String,
    input_size: u32,
    input_layout: InputLayout,
    mean: [f32; 3],
    std: [f32; 3],
    output_dims: usize,
}

impl LearnedRunner {
    fn open(model_dir: &Path, ort_dir: &Path, intra_threads: usize) -> Result<Self, String> {
        let dll_name = if cfg!(windows) {
            "onnxruntime.dll"
        } else {
            "libonnxruntime.so"
        };
        let dll_path = ort_dir.join(dll_name);
        if !dll_path.is_file() {
            return Err(format!(
                "ONNX Runtime library missing: {}",
                dll_path.display()
            ));
        }
        let env = ort::init_from(&dll_path)
            .map_err(|e| format!("ort init_from: {e}"))?
            .with_name("dupesift-region-probe")
            .with_telemetry(false)
            .build()
            .map_err(|e| format!("ort env build: {e}"))?;

        let manifest_path = model_dir.join("model.json");
        let manifest = if manifest_path.is_file() {
            ModelManifest::load(&manifest_path).map_err(|e| format!("load model.json: {e}"))?
        } else {
            ModelManifest::default_contract()
        };
        let onnx_path = model_dir.join(&manifest.onnx_file);
        if !onnx_path.is_file() {
            return Err(format!("ONNX model missing: {}", onnx_path.display()));
        }
        let session = Session::builder(&env)
            .map_err(|e| format!("session builder: {e}"))?
            .with_optimization_level(GraphOptimizationLevel::All)
            .map_err(|e| format!("opt level: {e}"))?
            .with_intra_threads(intra_threads.max(1))
            .map_err(|e| format!("intra threads: {e}"))?
            .with_inter_threads(1)
            .map_err(|e| format!("inter threads: {e}"))?
            .commit_from_file(&onnx_path)
            .map_err(|e| format!("commit model: {e}"))?;

        Ok(Self {
            _env: env,
            session,
            input_name: manifest.input.name,
            output_name: manifest.output.name,
            input_size: manifest.input.size,
            input_layout: manifest.input.layout,
            mean: manifest.input.mean,
            std: manifest.input.std,
            output_dims: manifest.output.dims,
        })
    }

    fn infer_batch(&mut self, batch: &[f32], n: usize) -> Result<Vec<f32>, String> {
        let batch_n = i64::try_from(n).unwrap_or(i64::MAX);
        let side = i64::from(self.input_size);
        let shape = match self.input_layout {
            InputLayout::Nchw => [batch_n, 3, side, side],
            InputLayout::Nhwc => [batch_n, side, side, 3],
        };
        let input =
            TensorRef::from_array_view((shape, batch)).map_err(|e| format!("input tensor: {e}"))?;
        let outputs = self
            .session
            .run(ort::inputs![self.input_name.as_str() => input])
            .map_err(|e| format!("session run: {e}"))?;
        let output = outputs
            .get(self.output_name.as_str())
            .ok_or_else(|| format!("missing output {}", self.output_name))?;
        let (_, values) = output
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("extract tensor: {e}"))?;
        if values.len() != n * self.output_dims {
            return Err(format!(
                "unexpected output len {} for n={n} dims={}",
                values.len(),
                self.output_dims
            ));
        }
        Ok(values.to_vec())
    }
}

struct LearnedSeqBuilder {
    dims: usize,
    input_floats: usize,
    resolved: Vec<u8>,
    slots: Vec<bool>, // true = infer, false = copy prev
    batch: Vec<f32>,
    batch_len: usize,
    prev_phash: Option<u64>,
    phashes: Vec<u64>,
    inferred: usize,
    reused: usize,
}

impl LearnedSeqBuilder {
    fn new(input_floats: usize, dims: usize) -> Self {
        Self {
            dims,
            input_floats,
            resolved: Vec::new(),
            slots: Vec::new(),
            batch: Vec::with_capacity(BATCH_SIZE * input_floats),
            batch_len: 0,
            prev_phash: None,
            phashes: Vec::new(),
            inferred: 0,
            reused: 0,
        }
    }

    fn push_and_maybe_flush(
        &mut self,
        phash: u64,
        fill: impl FnOnce(&mut [f32]),
        runner: &mut LearnedRunner,
    ) -> Result<(), String> {
        let reuse = self.prev_phash == Some(phash);
        self.prev_phash = Some(phash);
        self.phashes.push(phash);
        if reuse {
            self.reused += 1;
            self.slots.push(false);
            return Ok(());
        }
        let start = self.batch.len();
        self.batch.resize(start + self.input_floats, 0.0);
        fill(&mut self.batch[start..]);
        self.batch_len += 1;
        self.inferred += 1;
        self.slots.push(true);
        if self.batch_len >= BATCH_SIZE {
            self.flush(runner)?;
        }
        Ok(())
    }

    fn flush(&mut self, runner: &mut LearnedRunner) -> Result<(), String> {
        let mut outputs = if self.batch_len > 0 {
            runner.infer_batch(&self.batch, self.batch_len)?
        } else {
            Vec::new()
        };
        let mut out_idx = 0usize;
        for &is_infer in &self.slots {
            if is_infer {
                let row = &mut outputs[out_idx * self.dims..(out_idx + 1) * self.dims];
                out_idx += 1;
                let norm = row.iter().map(|x| x * x).sum::<f32>().sqrt();
                if norm > f32::EPSILON {
                    for x in row.iter_mut() {
                        *x /= norm;
                    }
                }
                for &x in row.iter() {
                    #[allow(clippy::cast_possible_truncation)]
                    let q = (x / INT8_SCALE).round().clamp(-127.0, 127.0) as i8;
                    self.resolved.push(q.to_le_bytes()[0]);
                }
            } else {
                let len = self.resolved.len();
                if len >= self.dims {
                    let prev_start = len - self.dims;
                    for i in 0..self.dims {
                        let b = self.resolved[prev_start + i];
                        self.resolved.push(b);
                    }
                } else {
                    self.resolved.resize(len + self.dims, 0);
                }
            }
        }
        self.slots.clear();
        self.batch.clear();
        self.batch_len = 0;
        Ok(())
    }

    fn finish(
        mut self,
        runner: &mut LearnedRunner,
    ) -> Result<(LearnedSequence, usize, usize), String> {
        self.flush(runner)?;
        let seq =
            LearnedSequence::from_int8(&self.resolved, self.dims, INT8_SCALE, Some(self.phashes));
        Ok((seq, self.inferred, self.reused))
    }
}

#[allow(clippy::too_many_lines)]
fn parse_args() -> Result<CliArgs, String> {
    let args: Vec<String> = std::env::args().collect();
    let mut ffmpeg: Option<PathBuf> = None;
    let mut ffprobe: Option<PathBuf> = None;
    let mut db_path: Option<PathBuf> = None;
    let mut corpus_dir: Option<PathBuf> = None;
    let mut video_dir: Option<PathBuf> = None;
    let mut families: Vec<RegionFamily> = RegionFamily::all().to_vec();
    let mut run_phash = true;
    let mut run_learned = false;
    let mut model_dir: Option<PathBuf> = None;
    let mut ort_dir: Option<PathBuf> = None;
    let mut intra_threads = 2usize;
    let mut max_decode_width = 640u32;
    let mut phash_max_dists = vec![dupesift_core::DEFAULT_PARTIAL_MAX_DISTANCE];
    let mut include_inner_crops = false;
    let mut learned_thresholds = vec![0.70f32];
    let mut min_area_ratio = 0.04f32;
    let mut min_explained_x1000 = 380u32;
    let mut min_span_ms = 10_000u64;
    let mut query_filters: Vec<String> = Vec::new();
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
            "--families" => {
                i += 1;
                let text = args.get(i).ok_or("--families needs value")?;
                families = text
                    .split(',')
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| RegionFamily::parse(s).ok_or_else(|| format!("unknown family: {s}")))
                    .collect::<Result<Vec<_>, _>>()?;
            }
            "--mode" => {
                i += 1;
                match args.get(i).ok_or("--mode needs value")?.as_str() {
                    "phash" => {
                        run_phash = true;
                        run_learned = false;
                    }
                    "learned" => {
                        run_phash = false;
                        run_learned = true;
                    }
                    "both" => {
                        run_phash = true;
                        run_learned = true;
                    }
                    other => return Err(format!("invalid --mode: {other}")),
                }
            }
            "--model-dir" => {
                i += 1;
                model_dir = Some(PathBuf::from(args.get(i).ok_or("--model-dir needs value")?));
            }
            "--ort-dir" => {
                i += 1;
                ort_dir = Some(PathBuf::from(args.get(i).ok_or("--ort-dir needs value")?));
            }
            "--intra-threads" => {
                i += 1;
                intra_threads = args
                    .get(i)
                    .ok_or("--intra-threads needs value")?
                    .parse()
                    .map_err(|_| "invalid --intra-threads")?;
            }
            "--max-decode-width" => {
                i += 1;
                max_decode_width = args
                    .get(i)
                    .ok_or("--max-decode-width needs value")?
                    .parse()
                    .map_err(|_| "invalid --max-decode-width")?;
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
            "--learned-thresholds" => {
                i += 1;
                learned_thresholds = args
                    .get(i)
                    .ok_or("--learned-thresholds needs value")?
                    .split(',')
                    .map(|s| {
                        s.trim()
                            .parse::<f32>()
                            .map_err(|_| format!("bad theta: {s}"))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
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
            "--query-filter" => {
                i += 1;
                let text = args.get(i).ok_or("--query-filter needs value")?;
                query_filters.extend(
                    text.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                );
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
        families,
        run_phash,
        run_learned,
        model_dir,
        ort_dir,
        intra_threads,
        max_decode_width,
        phash_max_dists,
        include_inner_crops,
        learned_thresholds,
        min_area_ratio,
        min_explained_x1000,
        min_span_ms,
        query_filters,
        out_json,
    })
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

struct DbLoadedInputs {
    videos: Vec<VideoInput>,
    targets: Vec<FullFrameTarget>,
    detected: HashSet<(String, String)>,
}

#[allow(clippy::too_many_lines)]
fn load_db_inputs(db_path: &Path, video_dir: Option<&Path>) -> Result<DbLoadedInputs, String> {
    let conn = open_readonly_db(db_path)?;
    let mut videos = Vec::new();
    let mut id_to_name = HashMap::<i64, String>::new();

    {
        let mut stmt = conn
            .prepare("SELECT id, path, COALESCE(duration_ms, 0) FROM files WHERE deleted_at IS NULL ORDER BY id")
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
            id_to_name.insert(id, name.clone());
            videos.push(VideoInput {
                file_id: FileId(id),
                name,
                path: resolved,
                duration_ms: u64::try_from(dur.max(0)).unwrap_or(0),
            });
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

    let mut learned_map = HashMap::<i64, LearnedSequence>::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT file_id, dims, scale, blob, phashes \
                 FROM learned_embeddings WHERE status = 'DONE'",
            )
            .map_err(|e| format!("query learned_embeddings: {e}"))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, f64>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, Option<Vec<u8>>>(4)?,
                ))
            })
            .map_err(|e| format!("map learned: {e}"))?;
        for row in rows {
            let (fid, dims, scale, blob, phash_blob) =
                row.map_err(|e| format!("row learned: {e}"))?;
            let dims = usize::try_from(dims.max(0)).unwrap_or(0);
            let phashes = phash_blob.as_deref().and_then(decode_phashes);
            #[allow(clippy::cast_possible_truncation)]
            let seq = LearnedSequence::from_int8(&blob, dims, scale as f32, phashes);
            learned_map.insert(fid, seq);
        }
    }

    // Existing detected pairs (including EXACT equivalence propagation matching eval_real).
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
        .map(|v| FullFrameTarget {
            file_id: v.file_id,
            name: v.name.clone(),
            duration_ms: v.duration_ms,
            tier1_global: tier1_map.get(&v.file_id.0).copied(),
            scenes: scenes_map.remove(&v.file_id.0).unwrap_or_default(),
            learned: learned_map.remove(&v.file_id.0),
        })
        .collect();

    Ok(DbLoadedInputs {
        videos,
        targets,
        detected,
    })
}

fn canonical_str_pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_owned(), b.to_owned())
    } else {
        (b.to_owned(), a.to_owned())
    }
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
        return Err(format!(
            "unexpected ffprobe output for {}: {text}",
            path.display()
        ));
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

fn decode_1fps_rgb24(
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
        .args(["-vf", &vf, "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg spawn: {e}"))?;

    let frame_bytes = (decode_w as usize) * (decode_h as usize) * 3;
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

struct ExtractedQuery {
    video: VideoInput,
    regions: Vec<RegionPhashFingerprint>,
    learned_regions: Vec<Option<LearnedSequence>>,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn extract_video(
    args: &CliArgs,
    video: &VideoInput,
    specs: &[RegionSpec],
    need_full_frame: bool,
    need_regions: bool,
    mut runner: Option<&mut LearnedRunner>,
) -> Result<
    (
        Option<FullFrameTarget>,
        Option<ExtractedQuery>,
        FileTimingReport,
    ),
    String,
> {
    let (src_w, src_h, probed_dur_ms) = probe_video_info(&args.ffprobe, &video.path)?;
    let duration_ms = if video.duration_ms > 0 {
        video.duration_ms
    } else {
        probed_dur_ms
    };
    let (dw, dh) = compute_decode_dims(src_w, src_h, args.max_decode_width);

    let t_dec = Instant::now();
    let frames = decode_1fps_rgb24(&args.ffmpeg, &video.path, dw, dh)?;
    let decode_ms = t_dec.elapsed().as_secs_f64() * 1000.0;

    let mut phash_full_ms = 0.0;
    let mut phash_regions_ms = 0.0;
    let mut learned_full_ms = 0.0;
    let mut learned_regions_ms = 0.0;
    let mut learned_inferred = 0usize;
    let mut learned_reused = 0usize;

    let mut full_target: Option<FullFrameTarget> = None;
    let mut full_t1 = Tier1Builder::new();
    let mut full_t2 = Tier2Builder::new();
    let mut full_borders = BorderTracker::new();

    let mut region_accs: Vec<RegionPhashAccumulator> = if need_regions {
        specs
            .iter()
            .copied()
            .map(RegionPhashAccumulator::new)
            .collect()
    } else {
        Vec::new()
    };

    let input_size = runner.as_ref().map_or(256usize, |r| r.input_size as usize);
    let input_floats = input_size * input_size * 3;
    let output_dims = runner.as_ref().map_or(512usize, |r| r.output_dims);

    let mut full_learned_builder = if need_full_frame && args.run_learned {
        Some(LearnedSeqBuilder::new(input_floats, output_dims))
    } else {
        None
    };
    let mut region_learned_builders: Vec<LearnedSeqBuilder> = if need_regions && args.run_learned {
        (0..specs.len())
            .map(|_| LearnedSeqBuilder::new(input_floats, output_dims))
            .collect()
    } else {
        Vec::new()
    };

    let mut gray_buf = Vec::new();
    let mut rgb_resized = vec![0u8; input_size * input_size * 3];
    let full_rect = PixelRect {
        x0: 0,
        y0: 0,
        x1: dw as usize,
        y1: dh as usize,
    };

    for (idx, rgb) in frames.iter().enumerate() {
        let ts_ms = (idx as u64) * 1_000;
        rgb24_to_luma(rgb, &mut gray_buf);

        if need_full_frame {
            let t0 = Instant::now();
            let (tw, th, trimmed) = full_borders.trim(dw, dh, &gray_buf, DEFAULT_BAR_LIMIT);
            let gf = GrayFrame {
                width: tw,
                height: th,
                pixels: &trimmed,
            };
            let full_phash_sec = full_t1.push_and_phash(&gf).unwrap_or(0);
            full_t2.push(&TimedFrame {
                timestamp_ms: ts_ms,
                frame: gf,
            });
            phash_full_ms += t0.elapsed().as_secs_f64() * 1000.0;

            if let (Some(builder), Some(r)) = (full_learned_builder.as_mut(), runner.as_deref_mut())
            {
                let t1 = Instant::now();
                let mean = r.mean;
                let std = r.std;
                builder.push_and_maybe_flush(
                    full_phash_sec,
                    |dst| {
                        crop_resize_rgb24(
                            rgb,
                            dw as usize,
                            full_rect,
                            input_size,
                            &mut rgb_resized,
                        );
                        rgb24_to_nchw_tensor(&rgb_resized, dst, mean, std);
                    },
                    r,
                )?;
                learned_full_ms += t1.elapsed().as_secs_f64() * 1000.0;
            }
        }

        if need_regions {
            for r_idx in 0..region_accs.len() {
                let t0 = Instant::now();
                let (r_phash, active_rect) =
                    region_accs[r_idx].push_frame(ts_ms, &gray_buf, dw, dh);
                phash_regions_ms += t0.elapsed().as_secs_f64() * 1000.0;

                if args.run_learned
                    && let Some(r) = runner.as_deref_mut()
                {
                    let t1 = Instant::now();
                    let mean = r.mean;
                    let std = r.std;
                    region_learned_builders[r_idx].push_and_maybe_flush(
                        r_phash,
                        |dst| {
                            crop_resize_rgb24(
                                rgb,
                                dw as usize,
                                active_rect,
                                input_size,
                                &mut rgb_resized,
                            );
                            rgb24_to_nchw_tensor(&rgb_resized, dst, mean, std);
                        },
                        r,
                    )?;
                    learned_regions_ms += t1.elapsed().as_secs_f64() * 1000.0;
                }
            }
        }
    }

    if need_full_frame {
        let learned =
            if let (Some(builder), Some(r)) = (full_learned_builder, runner.as_deref_mut()) {
                let t1 = Instant::now();
                let (seq, inf, reu) = builder.finish(r)?;
                learned_full_ms += t1.elapsed().as_secs_f64() * 1000.0;
                learned_inferred += inf;
                learned_reused += reu;
                Some(seq)
            } else {
                None
            };
        let (t2, _, _) = full_t2.finish_with_views();
        full_target = Some(FullFrameTarget {
            file_id: video.file_id,
            name: video.name.clone(),
            duration_ms,
            tier1_global: Some(full_t1.finish()),
            scenes: t2.scenes,
            learned,
        });
    }

    let extracted_query = if need_regions {
        let regions: Vec<RegionPhashFingerprint> = region_accs
            .into_iter()
            .map(RegionPhashAccumulator::finish)
            .collect();
        let learned_regions: Vec<Option<LearnedSequence>> = if args.run_learned {
            let r = runner.ok_or_else(|| "learned runner missing".to_owned())?;
            let mut seqs = Vec::with_capacity(region_learned_builders.len());
            for builder in region_learned_builders {
                let t1 = Instant::now();
                let (seq, inf, reu) = builder.finish(r)?;
                learned_regions_ms += t1.elapsed().as_secs_f64() * 1000.0;
                learned_inferred += inf;
                learned_reused += reu;
                seqs.push(Some(seq));
            }
            seqs
        } else {
            vec![None; regions.len()]
        };
        Some(ExtractedQuery {
            video: VideoInput {
                duration_ms,
                ..video.clone()
            },
            regions,
            learned_regions,
        })
    } else {
        None
    };

    let timing = FileTimingReport {
        file: video.name.clone(),
        duration_ms,
        frames: frames.len(),
        decode_w: dw,
        decode_h: dh,
        decode_ms,
        phash_full_ms,
        phash_regions_ms,
        learned_full_ms,
        learned_regions_ms,
        learned_frames_inferred: learned_inferred,
        learned_frames_reused: learned_reused,
    };

    Ok((full_target, extracted_query, timing))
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
            }
        })
        .collect())
}

fn matches_query_filter(name: &str, filters: &[String]) -> bool {
    filters.is_empty() || filters.iter().any(|f| name.contains(f))
}

#[allow(clippy::too_many_lines)]
fn run() -> Result<(), String> {
    let args = parse_args()?;
    let specs = specs_for_families(&args.families);
    let mut runner = if args.run_learned {
        let model_dir = args
            .model_dir
            .as_deref()
            .ok_or("--model-dir is required when learned mode is enabled")?;
        let ort_dir = args
            .ort_dir
            .as_deref()
            .ok_or("--ort-dir is required when learned mode is enabled")?;
        Some(LearnedRunner::open(model_dir, ort_dir, args.intra_threads)?)
    } else {
        None
    };

    let (source_kind, videos, mut targets, mut detected_pairs) =
        if let Some(db_path) = args.db_path.as_deref() {
            let loaded = load_db_inputs(db_path, args.video_dir.as_deref())?;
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
    let mut timings = Vec::new();
    let mut queries = Vec::new();

    for (idx, video) in videos.iter().enumerate() {
        let is_query = matches_query_filter(&video.name, &args.query_filters);
        if !standalone && !is_query {
            continue;
        }
        eprintln!(
            "[{}/{}] extracting {} (full={}, regions={})",
            idx + 1,
            videos.len(),
            video.name,
            standalone,
            is_query
        );
        let (maybe_target, maybe_query, timing) =
            extract_video(&args, video, &specs, standalone, is_query, runner.as_mut())?;
        if let Some(t) = maybe_target {
            targets.push(t);
        }
        if let Some(q) = maybe_query {
            queries.push(q);
        }
        timings.push(timing);
    }

    // In standalone corpus mode, compute full-frame baseline hits so we can verify 0/18 split/PiP
    // & 4/4 re-encode baseline directly.
    let mut full_frame_baseline = Vec::new();
    if standalone {
        let base_cfg = RegionMatchConfig {
            min_area_ratio: 0.0,
            ..RegionMatchConfig::default()
        };
        for i in 0..targets.len() {
            for j in (i + 1)..targets.len() {
                let a = &targets[i];
                let b = &targets[j];
                let fake_region = RegionPhashFingerprint {
                    spec: specs[0],
                    tier1_global: a.tier1_global.unwrap_or(0),
                    tier2: dupesift_fingerprint::Tier2Fingerprint {
                        scenes: a.scenes.clone(),
                    },
                    tier2_crops: Vec::new(),
                    per_sec_phashes: Vec::new(),
                    active_width: 640,
                    active_height: 360,
                    active_area_ratio: 1.0,
                    static_share_x1000: 0,
                };
                let phash_ok =
                    match_region_phash(a.duration_ms, &fake_region, b, base_cfg).is_some();
                let learned_ok =
                    if let (Some(la), Some(lb)) = (a.learned.as_ref(), b.learned.as_ref()) {
                        dupesift_matcher::learned_verify::decide_pair_with_thresholds(
                            a.file_id,
                            la,
                            b.file_id,
                            lb,
                            None,
                            phash_ok,
                            None,
                            0.70,
                            0.70,
                            DIFF_THRESHOLD,
                        )
                        .accepted()
                    } else {
                        false
                    };
                if phash_ok || learned_ok {
                    detected_pairs.insert(canonical_str_pair(&a.name, &b.name));
                    full_frame_baseline.push(FullFrameBaselineHit {
                        file_a: a.name.clone(),
                        file_b: b.name.clone(),
                        phash_matched: phash_ok,
                        learned_matched: learned_ok,
                    });
                }
            }
        }
    }

    let mut phash_hits = Vec::new();
    let phash_match_started = Instant::now();
    if args.run_phash {
        for &max_d in &args.phash_max_dists {
            let cfg = RegionMatchConfig {
                phash_max_distance: max_d,
                min_explained_x1000: args.min_explained_x1000,
                min_span_ms: args.min_span_ms,
                min_area_ratio: args.min_area_ratio,
                include_region_inner_crops: args.include_inner_crops,
                ..RegionMatchConfig::default()
            };
            for q in &queries {
                for target in &targets {
                    if q.video.file_id == target.file_id {
                        continue;
                    }
                    let mut best: Option<RegionPhashMatch> = None;
                    let mut by_family: BTreeMap<String, RegionPhashMatch> = BTreeMap::new();
                    for region in &q.regions {
                        if let Some(hit) =
                            match_region_phash(q.video.duration_ms, region, target, cfg)
                        {
                            let fam = hit.family.as_str().to_owned();
                            let fam_better = by_family.get(&fam).is_none_or(|cur| {
                                hit.matched_scenes > cur.matched_scenes
                                    || (hit.matched_scenes == cur.matched_scenes
                                        && hit.explained_x1000 > cur.explained_x1000)
                            });
                            if fam_better {
                                by_family.insert(fam, hit.clone());
                            }
                            let is_better = best.as_ref().is_none_or(|cur| {
                                hit.matched_scenes > cur.matched_scenes
                                    || (hit.matched_scenes == cur.matched_scenes
                                        && hit.explained_x1000 > cur.explained_x1000)
                            });
                            if is_better {
                                best = Some(hit);
                            }
                        }
                    }
                    if let Some(best) = best {
                        let already = detected_pairs
                            .contains(&canonical_str_pair(&q.video.name, &target.name));
                        phash_hits.push(PairPhashHit {
                            query: q.video.name.clone(),
                            target: target.name.clone(),
                            already_detected: already,
                            max_distance: max_d,
                            best,
                            by_family,
                        });
                    }
                }
            }
        }
    }
    let total_match_phash_ms = phash_match_started.elapsed().as_secs_f64() * 1000.0;

    let mut learned_hits = Vec::new();
    let learned_match_started = Instant::now();
    if args.run_learned {
        for &theta in &args.learned_thresholds {
            let cfg = RegionMatchConfig {
                min_explained_x1000: args.min_explained_x1000,
                min_span_ms: args.min_span_ms,
                min_area_ratio: args.min_area_ratio,
                learned_sample_threshold: theta,
                ..RegionMatchConfig::default()
            };
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let theta_x1000 = (theta * 1000.0).round() as u32;
            for q in &queries {
                for target in &targets {
                    if q.video.file_id == target.file_id || target.learned.is_none() {
                        continue;
                    }
                    let mut best: Option<RegionLearnedMatch> = None;
                    let mut by_family: BTreeMap<String, RegionLearnedMatch> = BTreeMap::new();
                    for (region, maybe_seq) in q.regions.iter().zip(&q.learned_regions) {
                        let Some(seq) = maybe_seq.as_ref() else {
                            continue;
                        };
                        if let Some(hit) =
                            match_region_learned(q.video.file_id, region, seq, target, cfg)
                            && hit.accepted
                        {
                            let fam = hit.family.as_str().to_owned();
                            let fam_better = by_family.get(&fam).is_none_or(|cur| {
                                hit.matched_scenes > cur.matched_scenes
                                    || (hit.matched_scenes == cur.matched_scenes
                                        && hit.explained_x1000 > cur.explained_x1000)
                            });
                            if fam_better {
                                by_family.insert(fam, hit.clone());
                            }
                            let is_better = best.as_ref().is_none_or(|cur| {
                                hit.matched_scenes > cur.matched_scenes
                                    || (hit.matched_scenes == cur.matched_scenes
                                        && hit.explained_x1000 > cur.explained_x1000)
                            });
                            if is_better {
                                best = Some(hit);
                            }
                        }
                    }
                    if let Some(best) = best {
                        let already = detected_pairs
                            .contains(&canonical_str_pair(&q.video.name, &target.name));
                        learned_hits.push(PairLearnedHit {
                            query: q.video.name.clone(),
                            target: target.name.clone(),
                            already_detected: already,
                            threshold_x1000: theta_x1000,
                            best,
                            by_family,
                        });
                    }
                }
            }
        }
    }
    let total_match_learned_ms = learned_match_started.elapsed().as_secs_f64() * 1000.0;

    let report = ProbeReport {
        source_kind,
        families: args
            .families
            .iter()
            .map(|f| f.as_str().to_owned())
            .collect(),
        region_count: specs.len(),
        file_count: targets.len(),
        query_count: queries.len(),
        total_decode_ms: timings.iter().map(|t| t.decode_ms).sum(),
        total_phash_full_ms: timings.iter().map(|t| t.phash_full_ms).sum(),
        total_phash_regions_ms: timings.iter().map(|t| t.phash_regions_ms).sum(),
        total_learned_full_ms: timings.iter().map(|t| t.learned_full_ms).sum(),
        total_learned_regions_ms: timings.iter().map(|t| t.learned_regions_ms).sum(),
        total_match_phash_ms,
        total_match_learned_ms,
        file_timings: timings,
        full_frame_baseline,
        phash_hits,
        learned_hits,
    };

    if let Some(parent) = args.out_json.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create output dir: {e}"))?;
    }
    let json = serde_json::to_string_pretty(&report).map_err(|e| format!("serialize: {e}"))?;
    std::fs::write(&args.out_json, json).map_err(|e| format!("write out-json: {e}"))?;
    eprintln!(
        "done: files={} queries={} phash_hits={} learned_hits={} decode={:.1}ms phash_reg={:.1}ms learned_reg={:.1}ms match_p={:.1}ms match_l={:.1}ms",
        report.file_count,
        report.query_count,
        report.phash_hits.len(),
        report.learned_hits.len(),
        report.total_decode_ms,
        report.total_phash_regions_ms,
        report.total_learned_regions_ms,
        report.total_match_phash_ms,
        report.total_match_learned_ms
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
