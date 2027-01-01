//! Single-FFmpeg `split-noref` decoder feeding both the unchanged pHash gray branch and the
//! 256 px noref learned RGB branch (plus optional merged Chromaprint audio) from one read.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use dupesift_core::{Error, Result};
use dupesift_parser::cancel::{Cancel, ReadPacer};
use dupesift_parser::fallback::{
    BudgetCharge, DecodeFallback, DecodeSurface, FFMPEG_VIDEO_DECODE_THREADS, FfmpegBinaries,
    FileBudgetClock, RESET_COLOR_TAGS, ReservedMatrix, StderrTail, file_execution_budget,
    format_seconds, hw_decode_args, log_hardware_decode_device_once, record_decode_fallback,
    wait_child_without_holding_lock,
};
use dupesift_parser::sparse::GrayscaleFrame;

use super::nut::NutDemuxer;
use crate::precise::audio;
use crate::precise::embedding::{INT8_SCALE, SequenceAssembler};
use crate::precise::infer_pool::{
    FileFrameQueue, HungRetireOutcome, InferCancelHandle, LearnedInferencePool, PushOutcome,
};
use crate::precise::model::ModelManifest;
use crate::precise::{BATCH_SIZE, preprocess};
use crate::throttle::ThrottleControl;

const STALL_TIMEOUT: Duration = Duration::from_secs(120);
const GRAY_STREAM_ID: u32 = 0;
const RGB_STREAM_ID: u32 = 1;
const PARTIAL_SPLIT_TOKEN: &str = "dupesift-split-stream-partially-emitted";

/// Result of the learned RGB branch for one file, isolated from the pHash gray branch.
#[derive(Debug)]
pub(crate) enum LearnedBranchOutcome {
    Done {
        model_id: String,
        sample_count: u32,
        dims: u32,
        scale: f32,
        blob: Vec<u8>,
        reused: u32,
        phashes: Vec<u64>,
    },
    /// Model or ONNX Runtime became unavailable mid-file; pHash is kept and no FAILED row is
    /// written so the file stays pending once the model recovers.
    ModelUnavailable,
    /// Transient learned-branch stall (push stall or post-EOF inference stall); pHash is kept and
    /// no row is written in `learned_embeddings` so backfill or re-indexing retries the file later.
    Stalled,
    /// Per-file learned failure (e.g. bad RGB frame or output shape); pHash is still kept and a
    /// FAILED row is stored in `learned_embeddings`.
    FileFailed { model_id: String, error: String },
}

/// Combined outcome of one `split-noref` decode run.
pub(crate) struct SplitDecodeOutput {
    pub(crate) gray_frames: usize,
    rgb_frames: usize,
    pub(crate) learned: LearnedBranchOutcome,
    pub(crate) audio_fingerprint: Option<Vec<u8>>,
    /// This attempt decoded in hardware and FFmpeg exited non-zero after gray frames had reached
    /// `on_gray` (for example VAAPI `Failed to sync surface` partway through), so they cover only
    /// part of the file. [`decode_split_noref_streaming`] then continues the file in software.
    pub(crate) hardware_failed: bool,
}

impl SplitDecodeOutput {
    fn missing_output(&self, rgb_only: bool) -> bool {
        if rgb_only {
            self.rgb_frames == 0
        } else {
            self.gray_frames == 0
        }
    }
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Computes the exact same uniform timestamp grid as `dupesift_parser::fallback::uniform_stream`.
fn plan_uniform_timestamps(duration_ms: u64, cap: usize) -> Vec<u64> {
    if cap == 0 || duration_ms == 0 {
        return Vec::new();
    }
    let interval_ms = dupesift_core::UNIFORM_SAMPLE_GRID_MS;
    let full = dupesift_parser::full_grid_len(duration_ms);
    if full <= cap {
        return (0..full as u64)
            .map(|i| i * interval_ms)
            .filter(|&ts| ts < duration_ms)
            .collect();
    }
    let stride = full.div_ceil(cap) as u64;
    (0..cap as u64)
        .map(|i| i * stride * interval_ms)
        .filter(|&ts| ts < duration_ms)
        .collect()
}

/// Builds the single-FFmpeg `split-noref` NUT command line.
///
/// Stream 0 (`gray`) uses the exact same `-skip_frame noref` decoder (with normal in-loop
/// deblocking, matching `uniform_stream.rs`) and
/// `select='isnan(prev_selected_t)+gte(t,prev_selected_t+<grid>)'` + `GRAY_FILTER` so pHash bytes
/// stay identical across learned ON/OFF. Stream 1 (`rgb24`) runs `fps=1,scale=S:S` on the same
/// decoded reference frames. When `audio_out` is `Some`, Chromaprint audio rides along in the
/// same FFmpeg process.
fn split_noref_args(
    path: &Path,
    timestamps: &[u64],
    rgb_size: u32,
    decode_threads: usize,
    hwaccel: bool,
    output: impl Into<DecodeSurface>,
    audio_out: Option<&Path>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = if audio_out.is_some() {
        [
            "-nostdin",
            "-hide_banner",
            "-nostats",
            "-loglevel",
            "level+info",
        ]
        .into_iter()
        .map(OsString::from)
        .collect()
    } else {
        ["-v", "info", "-hide_banner", "-nostdin"]
            .into_iter()
            .map(OsString::from)
            .collect()
    };
    if audio_out.is_some() {
        args.extend(audio::INPUT_ARGS.map(OsString::from));
    }
    for flag in ["-skip_frame", "noref"] {
        args.push(flag.into());
    }
    let output = output.into();
    let hw = if hwaccel {
        hw_decode_args(output == DecodeSurface::Automatic)
    } else {
        None
    };
    if let Some((hw_args, _)) = &hw {
        args.extend(hw_args.iter().map(OsString::from));
    }
    // The product default stays fixed because this learned path has its own inference contention;
    // evaluation may override it to compare decode supply without changing other FFmpeg routes.
    args.push("-threads:v".into());
    args.push(decode_threads.to_string().into());
    args.push("-i".into());
    args.push(path.as_os_str().to_owned());

    let interval_ms = timestamps
        .get(1)
        .zip(timestamps.first())
        .map_or(dupesift_core::UNIFORM_SAMPLE_GRID_MS, |(next, first)| {
            next - first
        });
    let interval = format_seconds(interval_ms.max(1));
    let selected = format!("isnan(prev_selected_t)+gte(t,prev_selected_t+{interval})");
    let download = if matches!(hw, Some((_, true))) {
        output.download_prefix()
    } else {
        String::new()
    };
    let rgb_only = timestamps.is_empty();
    let filter_complex = if rgb_only {
        format!(
            "[0:V:0]setpts=PTS-STARTPTS,fps=1,{download}{RESET_COLOR_TAGS},scale={rgb_size}:{rgb_size}[rgbout]"
        )
    } else {
        format!(
            "[0:V:0]setpts=PTS-STARTPTS,split=2[grayin][rgbin];\
         [grayin]select='{selected}',{download}{RESET_COLOR_TAGS},format=gray[grayout];\
         [rgbin]fps=1,{download}{RESET_COLOR_TAGS},scale={rgb_size}:{rgb_size}[rgbout]"
        )
    };
    args.push("-filter_complex".into());
    args.push(filter_complex.into());
    args.push("-filter_complex_threads".into());
    args.push("1".into());
    args.push("-filter_threads".into());
    args.push("1".into());
    append_video_outputs(&mut args, rgb_only);
    if let Some(audio_path) = audio_out {
        args.extend(audio::OUTPUT_ARGS.map(OsString::from));
        args.push(audio_path.as_os_str().to_owned());
    }
    args
}

fn append_video_outputs(args: &mut Vec<OsString>, rgb_only: bool) {
    if !rgb_only {
        args.extend(
            [
                "-map",
                "[grayout]",
                "-c:v:0",
                "rawvideo",
                "-pix_fmt:v:0",
                "gray",
                "-fps_mode:v:0",
                "passthrough",
            ]
            .map(OsString::from),
        );
    }
    for flag in [
        "-map",
        "[rgbout]",
        "-an",
        "-sn",
        "-dn",
        if rgb_only { "-c:v:0" } else { "-c:v:1" },
        "rawvideo",
        if rgb_only {
            "-pix_fmt:v:0"
        } else {
            "-pix_fmt:v:1"
        },
        "rgb24",
        "-threads:v",
        "1",
        "-f",
        "nut",
        "pipe:1",
    ] {
        args.push(flag.into());
    }
}

/// Runs one `split-noref` decode + concurrent bounded-queue learned inference for a single file.
///
/// Hardware decode failures retry in software; after a failure partway through, the software run
/// skips the gray frames `on_gray` already received. Merged audio failures
/// before any gray frame escapes (e.g. video-only file with no audio stream) retry video-only
/// `split-noref` immediately, storing [`audio::unavailable`] when the file has no audio stream.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn decode_split_noref_streaming<F>(
    bins: &FfmpegBinaries,
    path: &Path,
    duration_ms: u64,
    width: u32,
    height: u32,
    budget: impl Into<Option<usize>>,
    cancel: Cancel<'_>,
    hwaccel: bool,
    output: impl Into<DecodeSurface>,
    manifest: &ModelManifest,
    pool: &Arc<LearnedInferencePool>,
    throttle: Option<&Arc<ThrottleControl>>,
    audio_temp_parent: Option<&Path>,
    on_gray: &mut F,
) -> Result<SplitDecodeOutput>
where
    F: FnMut(&GrayscaleFrame) -> Result<()>,
{
    // None requests RGB-only backfill. Some(0) remains a no-op.
    let budget = budget.into();
    let output = output.into();
    let display_transform = output == DecodeSurface::Automatic;
    if budget == Some(0) || width == 0 || height == 0 || duration_ms == 0 {
        return Ok(SplitDecodeOutput {
            gray_frames: 0,
            rgb_frames: 0,
            learned: LearnedBranchOutcome::Done {
                model_id: manifest.model_id.clone(),
                sample_count: 0,
                dims: u32::try_from(manifest.output.dims).unwrap_or(u32::MAX),
                scale: INT8_SCALE,
                blob: Vec::new(),
                reused: 0,
                phashes: Vec::new(),
            },
            audio_fingerprint: None,
            hardware_failed: false,
        });
    }
    let _extracting_guard = throttle.map(|ctrl| ctrl.enter_precise_extracting());
    let timestamps = budget.map_or_else(Vec::new, |cap| plan_uniform_timestamps(duration_ms, cap));
    let use_hw = hwaccel && hw_decode_args(display_transform).is_some();
    if hwaccel {
        // Also when no device was found: that case logs once why decoding stays in software.
        log_hardware_decode_device_once(bins);
    }

    let size_bytes = std::fs::metadata(path).map_or(0, |m| m.len());
    let mut pacer = ReadPacer::new(cancel.read_throttle, size_bytes, duration_ms);

    let want_audio = audio_temp_parent.is_some()
        && audio::mergeable(duration_ms)
        && pool.audio_available(bins, throttle.map(Arc::as_ref));
    let audio_dir = if want_audio {
        audio_temp_parent.and_then(|parent| {
            crate::precise::SessionAudioDir::new_in(parent)
                .map_err(|error| {
                    tracing::warn!(%error, "split-noref audio temp dir unavailable; skipping merged audio");
                    error
                })
                .ok()
        })
    } else {
        None
    };

    let mut fallback_audio_blob: Option<Vec<u8>> = None;
    // A software redo after a hardware failure partway continues from the last gray frame the
    // caller received, so its fingerprint builders see every grid sample exactly once.
    let resume = std::cell::RefCell::new(dupesift_parser::fallback::MidstreamResume::default());
    // Every attempt below (merged audio, video-only, software redo) shares the file's limit.
    let clock = FileBudgetClock::for_file();
    let on_gray = &mut |frame: &GrayscaleFrame| {
        if resume.borrow_mut().admit(frame.timestamp_ms) {
            on_gray(frame)
        } else {
            Ok(())
        }
    };
    let mut first = run_attempt(
        bins,
        path,
        duration_ms,
        width,
        height,
        &timestamps,
        cancel,
        use_hw,
        output,
        audio_dir
            .as_ref()
            .map(crate::precise::SessionAudioDir::path),
        manifest,
        pool,
        throttle,
        &mut pacer,
        &clock,
        on_gray,
    );

    // If merged audio caused an immediate exit before any gray frame escaped (most commonly a
    // video-only file without an audio stream), retry video-only split-noref immediately.
    if audio_dir.is_some()
        && let Err(AttemptError::PreFrame {
            error,
            audio_no_stream,
            surface_rejected: false,
        }) = &first
    {
        if *audio_no_stream {
            fallback_audio_blob = Some(audio::unavailable());
            tracing::debug!(
                path = %crate::redact::redact_fs_path(path),
                "split-noref merged audio found no audio stream; retrying video-only"
            );
        } else {
            tracing::debug!(
                path = %crate::redact::redact_fs_path(path),
                %error,
                "split-noref merged audio run failed before first frame; retrying video-only"
            );
        }
        first = run_attempt(
            bins,
            path,
            duration_ms,
            width,
            height,
            &timestamps,
            cancel,
            use_hw,
            output,
            None,
            manifest,
            pool,
            throttle,
            &mut pacer,
            &clock,
            on_gray,
        );
    }

    // The driver can reject the selected format. Retry with FFmpeg's automatic download.
    let surface = use_hw && !display_transform;
    let missing_output =
        |attempt: &std::result::Result<SplitDecodeOutput, AttemptError>| match attempt {
            Ok(out) => out.missing_output(budget.is_none()),
            Err(AttemptError::PreFrame { .. }) => true,
            Err(AttemptError::Fatal(_)) => false,
        };
    if surface && !resume.borrow().delivered_any() && missing_output(&first) {
        let keep_audio = matches!(
            &first,
            Err(AttemptError::PreFrame {
                surface_rejected: true,
                ..
            })
        );
        tracing::info!(
            "split-noref hardware frame download failed before the first gray frame; retrying with FFmpeg's own download"
        );
        record_decode_fallback(DecodeFallback::SurfaceRetry);
        first = run_attempt(
            bins,
            path,
            duration_ms,
            width,
            height,
            &timestamps,
            cancel,
            true,
            true,
            audio_dir
                .as_ref()
                .filter(|_| keep_audio)
                .map(crate::precise::SessionAudioDir::path),
            manifest,
            pool,
            throttle,
            &mut pacer,
            &clock,
            on_gray,
        );
    }

    // A hardware decode that fails before any gray frame, or partway through, is redone in
    // software; the learned branch of the redo sees the whole file.
    let retry_sw =
        use_hw && (missing_output(&first) || first.as_ref().is_ok_and(|out| out.hardware_failed));
    let final_result = if retry_sw {
        if resume.borrow().delivered_any() {
            tracing::warn!(
                path = %crate::redact::redact_fs_path(path),
                "split-noref hardware decode failed partway; redoing this file in software from the last gray frame"
            );
            record_decode_fallback(DecodeFallback::HardwareToSoftwarePartway);
        } else {
            // The FFmpeg stderr tail (input path scrubbed) says why the hardware run failed.
            let reason = match &first {
                Err(AttemptError::PreFrame { error, .. } | AttemptError::Fatal(error)) => {
                    error.to_string()
                }
                Ok(_) => "no gray frames".to_owned(),
            };
            tracing::warn!(%reason, "split-noref hardware decode failed; retrying this file in software");
            record_decode_fallback(DecodeFallback::HardwareToSoftware);
        }
        resume.borrow_mut().restart();
        run_attempt(
            bins,
            path,
            duration_ms,
            width,
            height,
            &timestamps,
            cancel,
            false,
            output,
            None,
            manifest,
            pool,
            throttle,
            &mut pacer,
            &clock,
            on_gray,
        )
    } else {
        first
    };

    match final_result {
        Ok(mut out) => {
            if out.gray_frames > 0 || budget.is_none() {
                pacer.finish(&|| cancel.fired());
            }
            if out.audio_fingerprint.is_none() {
                out.audio_fingerprint = fallback_audio_blob;
            }
            Ok(out)
        }
        Err(AttemptError::PreFrame { error, .. } | AttemptError::Fatal(error)) => Err(error),
    }
}

enum AttemptError {
    /// Failed before any gray frame was delivered to the caller; safe to retry.
    PreFrame {
        error: Error,
        audio_no_stream: bool,
        surface_rejected: bool,
    },
    /// Cancelled, timed out, or failed after delivering >=1 gray frame; do not retry.
    Fatal(Error),
}

#[derive(Clone, Copy)]
struct AttemptTimeouts {
    budget_limit: Duration,
    decode_stall: Duration,
    learned_stall: Duration,
    watchdog_poll: Duration,
}

impl AttemptTimeouts {
    fn for_pool(pool: &LearnedInferencePool) -> Self {
        #[cfg(test)]
        if let Some(stall) = pool.test_stall_timeout() {
            return Self {
                budget_limit: file_execution_budget(),
                // The fake inference backend must not shorten real FFmpeg startup or reads.
                decode_stall: STALL_TIMEOUT,
                learned_stall: stall,
                watchdog_poll: Duration::from_millis(20),
            };
        }
        let _ = pool;
        Self {
            budget_limit: file_execution_budget(),
            decode_stall: STALL_TIMEOUT,
            learned_stall: STALL_TIMEOUT,
            watchdog_poll: Duration::from_millis(100),
        }
    }
}

/// Ensures FFmpeg and the inference thread are always torn down if the demuxer scope unwinds
/// (for example on a panic inside `on_gray`), preventing `std::thread::scope` from hanging.
struct ScopeCleanupGuard<'a> {
    frame_queue: &'a FileFrameQueue,
    infer_cancel: &'a InferCancelHandle,
    child: &'a Mutex<Child>,
    armed: bool,
}

impl ScopeCleanupGuard<'_> {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ScopeCleanupGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.infer_cancel.cancel();
            self.frame_queue.close_producer();
            self.frame_queue.close_consumer();
            let _ = self
                .child
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .kill();
        }
    }
}

/// Zero-cost pipe read timer: when `profiling` is false, forwards directly to `inner.read` with
/// no `Instant::now()` calls. When true, accumulates blocking read wait time on FFmpeg stdout.
struct ProfileReader<R> {
    inner: R,
    profiling: bool,
    read_ns: u64,
}

impl<R> ProfileReader<R> {
    const fn new(inner: R, profiling: bool) -> Self {
        Self {
            inner,
            profiling,
            read_ns: 0,
        }
    }
}

impl<R: Read> Read for ProfileReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.profiling {
            return self.inner.read(buf);
        }
        let started = Instant::now();
        let res = self.inner.read(buf);
        self.read_ns = self
            .read_ns
            .saturating_add(u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX));
        res
    }
}

#[derive(Default, Clone, Copy)]
struct BatchBucket {
    calls: u32,
    infer_ns: u64,
}

struct InferProfile {
    batch_size: usize,
    thread_wall_ns: u64,
    queue_pop_wait_ns: u64,
    rgb_preprocess_ns: u64,
    onnx_infer_ns: u64,
    batches: [BatchBucket; BATCH_SIZE + 1],
}

impl InferProfile {
    fn new(batch_size: usize) -> Self {
        Self {
            batch_size,
            thread_wall_ns: 0,
            queue_pop_wait_ns: 0,
            rgb_preprocess_ns: 0,
            onnx_infer_ns: 0,
            batches: [BatchBucket::default(); BATCH_SIZE + 1],
        }
    }

    fn format_batch_hist(&self) -> String {
        let mut out = String::new();
        for (size, bucket) in self.batches.iter().enumerate().skip(1) {
            if bucket.calls == 0 {
                continue;
            }
            if !out.is_empty() {
                out.push(',');
            }
            let ms = ns_to_ms(bucket.infer_ns);
            let _ = write!(out, "{size}:{}/{ms:.2}", bucket.calls);
        }
        out
    }

    fn split_full_partial(&self) -> (u32, u32, f64, f64) {
        let full = self.batches[self.batch_size];
        let mut partial_calls = 0u32;
        let mut partial_ns = 0u64;
        for bucket in &self.batches[1..self.batch_size] {
            partial_calls = partial_calls.saturating_add(bucket.calls);
            partial_ns = partial_ns.saturating_add(bucket.infer_ns);
        }
        (
            full.calls,
            partial_calls,
            ns_to_ms(full.infer_ns),
            ns_to_ms(partial_ns),
        )
    }
}

#[allow(clippy::cast_precision_loss)]
fn ns_to_ms(ns: u64) -> f64 {
    ns as f64 / 1_000_000.0
}

fn duration_ns(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

#[allow(clippy::too_many_arguments)]
fn run_attempt<F>(
    bins: &FfmpegBinaries,
    path: &Path,
    duration_ms: u64,
    width: u32,
    height: u32,
    timestamps: &[u64],
    cancel: Cancel<'_>,
    hwaccel: bool,
    output: impl Into<DecodeSurface> + Copy,
    audio_dir: Option<&Path>,
    manifest: &ModelManifest,
    pool: &Arc<LearnedInferencePool>,
    throttle: Option<&Arc<ThrottleControl>>,
    pacer: &mut ReadPacer<'_>,
    clock: &FileBudgetClock,
    on_gray: &mut F,
) -> std::result::Result<SplitDecodeOutput, AttemptError>
where
    F: FnMut(&GrayscaleFrame) -> Result<()>,
{
    let mut run = |fix| {
        let mut timeouts = AttemptTimeouts::for_pool(pool);
        timeouts.budget_limit = clock.remaining();
        run_attempt_with_timeouts(
            bins,
            path,
            duration_ms,
            width,
            height,
            timestamps,
            cancel,
            hwaccel,
            output,
            audio_dir,
            manifest,
            pool,
            throttle,
            pacer,
            timeouts,
            Some(clock),
            fix,
            on_gray,
        )
    };
    let first = run(None);
    if matches!(
        &first,
        Err(AttemptError::PreFrame {
            error: Error::Decode(_),
            audio_no_stream: false,
            surface_rejected: false,
        })
    ) && let Some(fix) =
        ReservedMatrix::probe(bins, path, cancel).map_err(AttemptError::Fatal)?
    {
        return run(Some(fix));
    }
    first
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn run_attempt_with_timeouts<F>(
    bins: &FfmpegBinaries,
    path: &Path,
    duration_ms: u64,
    width: u32,
    height: u32,
    timestamps: &[u64],
    cancel: Cancel<'_>,
    hwaccel: bool,
    output: impl Into<DecodeSurface>,
    audio_dir: Option<&Path>,
    manifest: &ModelManifest,
    pool: &Arc<LearnedInferencePool>,
    throttle: Option<&Arc<ThrottleControl>>,
    pacer: &mut ReadPacer<'_>,
    timeouts: AttemptTimeouts,
    // Charged with this attempt's decoder time, so a later attempt on the file gets the rest.
    clock: Option<&FileBudgetClock>,
    fix: Option<ReservedMatrix>,
    on_gray: &mut F,
) -> std::result::Result<SplitDecodeOutput, AttemptError>
where
    F: FnMut(&GrayscaleFrame) -> Result<()>,
{
    let gray_len = width as usize * height as usize;
    let rgb_len = manifest.input.rgb_frame_bytes();
    let rgb_only = timestamps.is_empty();
    if gray_len == 0 || rgb_len == 0 {
        return Ok(SplitDecodeOutput {
            gray_frames: 0,
            rgb_frames: 0,
            learned: LearnedBranchOutcome::Done {
                model_id: manifest.model_id.clone(),
                sample_count: 0,
                dims: u32::try_from(manifest.output.dims).unwrap_or(u32::MAX),
                scale: INT8_SCALE,
                blob: Vec::new(),
                reused: 0,
                phashes: Vec::new(),
            },
            audio_fingerprint: None,
            hardware_failed: false,
        });
    }

    let audio_out = audio_dir.map(|dir| dir.join("chromaprint.raw"));
    let _audio_guard = audio_out.as_ref().map(|p| {
        let _ = std::fs::remove_file(p);
        TempFileGuard(p.clone())
    });

    let decode_threads = crate::precise::eval::EvalOverrides::from_env()
        .split_decode_threads
        .unwrap_or(FFMPEG_VIDEO_DECODE_THREADS);
    let output = output.into();
    let mut args = split_noref_args(
        path,
        timestamps,
        manifest.input.size,
        decode_threads,
        hwaccel,
        output,
        audio_out.as_deref(),
    );
    if let Some(fix) = fix {
        fix.apply(&mut args);
    }
    let merged_audio = audio_out.is_some();
    let profiling = tracing::enabled!(target: "dupesift_profile", tracing::Level::INFO);
    let started = Instant::now();
    let mut command = Command::new(bins.ffmpeg());
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = dupesift_parser::fallback::spawn_fallback_child(&mut command).map_err(|e| {
        AttemptError::PreFrame {
            error: Error::Io(e),
            audio_no_stream: false,
            surface_rejected: false,
        }
    })?;
    let spawn_ns = if profiling {
        duration_ns(started.elapsed())
    } else {
        0
    };
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let child = Mutex::new(child);
    let killed_for = Mutex::new(None::<&'static str>);
    let last_progress = Mutex::new(Instant::now());
    let last_infer_progress = Arc::new(Mutex::new(Instant::now()));
    let push_started = Mutex::new(None::<Instant>);
    let paced_ns = AtomicU64::new(0);
    // Start of a disk-rate wait still in progress, excluded by the watchdog like finished waits.
    let pacing_since = Mutex::new(None::<Instant>);
    let queue_wait_ns = AtomicU64::new(0);
    let excluded_waits = [&paced_ns, &queue_wait_ns];
    let _charge = clock.map(|clock| BudgetCharge::new(clock, started, &excluded_waits));
    let session_wait_ns = Arc::new(AtomicU64::new(0));
    let stall_reason = Arc::new(Mutex::new(None::<&'static str>));
    let demux_done = AtomicBool::new(false);
    let cancel_shared = Arc::new(AtomicBool::new(cancel.fired()));
    let learned_aborted = Arc::new(AtomicBool::new(false));
    let infer_cancel = Arc::new(InferCancelHandle::new());
    let tail = Mutex::new(StderrTail::new(StderrTail::DEFAULT_LIMIT));
    let audio_stderr = Mutex::new(String::new());
    let frame_queue = Arc::new(pool.new_file_queue());

    let kill = |reason: &'static str| {
        let mut why = killed_for.lock().unwrap_or_else(PoisonError::into_inner);
        if why.is_none() {
            *why = Some(reason);
        }
        drop(why);
        let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
    };
    let kill_if_demuxing = |reason: &'static str| -> bool {
        let mut why = killed_for.lock().unwrap_or_else(PoisonError::into_inner);
        if demux_done.load(Ordering::Acquire) {
            return false;
        }
        if why.is_none() {
            *why = Some(reason);
        }
        drop(why);
        let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
        true
    };

    std::thread::scope(|scope| {
        let (finished, completion) = mpsc::sync_channel::<()>(1);

        // 1. Stderr reader: collects audio metadata lines and error tail.
        let stderr_handle = scope.spawn(|| {
            let mut rejected = false;
            for raw_line in BufReader::new(stderr)
                .split(b'\n')
                .map_while(std::io::Result::ok)
            {
                let line = String::from_utf8_lossy(&raw_line);
                let line = line.trim_end_matches('\r');
                rejected |= rejected_download(line);
                if merged_audio && audio::is_audio_stderr_line(line) {
                    let mut aud = audio_stderr.lock().unwrap_or_else(PoisonError::into_inner);
                    aud.push_str(line);
                    aud.push('\n');
                }
                let is_err = if merged_audio {
                    ["[error]", "[fatal]", "[panic]"]
                        .iter()
                        .any(|lvl| line.contains(lvl))
                        || line.contains("matches no streams")
                        || line.contains("does not contain any stream")
                } else {
                    line.contains("rror")
                };
                if is_err {
                    tail.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(line.to_owned());
                }
            }
            rejected
        });

        // 2. Watchdog: enforces cancel, FFmpeg execution budget (excluding disk pacing and
        //    learned-queue stalls), and stall timeout. When the learned branch is the bottleneck
        //    (push stall or post-EOF drain), gives up only learned for this file via
        //    `close_consumer` so FFmpeg finishes pHash cleanly.
        let last_progress_wd = &last_progress;
        let last_infer_progress_wd = Arc::clone(&last_infer_progress);
        let push_started_wd = &push_started;
        let paced_ns_wd = &paced_ns;
        let pacing_since_wd = &pacing_since;
        let queue_wait_ns_wd = &queue_wait_ns;
        let demux_done_wd = &demux_done;
        let cancel_shared_wd = Arc::clone(&cancel_shared);
        let learned_aborted_wd = Arc::clone(&learned_aborted);
        let infer_cancel_wd = Arc::clone(&infer_cancel);
        let kill_wd = &kill;
        let kill_if_demuxing_wd = &kill_if_demuxing;
        let frame_queue_wd = Arc::clone(&frame_queue);
        let stall_reason_wd = Arc::clone(&stall_reason);
        let throttle_wd = throttle.cloned();
        scope.spawn(move || {
            let record_stall = |why: &'static str| {
                let mut slot = stall_reason_wd
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if slot.is_none() {
                    *slot = Some(why);
                }
            };
            loop {
                if cancel.fired() {
                    cancel_shared_wd.store(true, Ordering::Release);
                    infer_cancel_wd.cancel();
                    kill_wd("cancelled");
                    frame_queue_wd.close_consumer();
                    break;
                }
                if throttle_wd
                    .as_deref()
                    .is_some_and(ThrottleControl::is_precise_paused)
                    && !learned_aborted_wd.swap(true, Ordering::AcqRel)
                {
                    record_stall("paused");
                    infer_cancel_wd.cancel();
                    frame_queue_wd.close_consumer();
                }
                if infer_cancel_wd.is_replenishing() {
                    // Building a replacement ONNX session inside `checkout_session` is normal work,
                    // not an inference stall: keep stall timers fresh while replenishment runs.
                    let now = Instant::now();
                    *last_infer_progress_wd
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = now;
                    let mut push_slot = push_started_wd
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if push_slot.is_some() {
                        *push_slot = Some(now);
                    }
                }
                if !demux_done_wd.load(Ordering::Acquire) {
                    let in_push = push_started_wd
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .map(|t| t.elapsed());
                    if let Some(push_elapsed) = in_push {
                        // Demux is stalled waiting on the learned branch; never kill FFmpeg.
                        // If the learned branch stalls past stall_timeout, drop learned for this
                        // file and let pHash finish.
                        if push_elapsed > timeouts.learned_stall
                            && !learned_aborted_wd.swap(true, Ordering::AcqRel)
                        {
                            record_stall("push_stall");
                            infer_cancel_wd.cancel();
                            frame_queue_wd.close_consumer();
                        }
                    } else {
                        let pacing = pacing_since_wd
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .map(|since| since.elapsed());
                        let excluded = Duration::from_nanos(
                            paced_ns_wd
                                .load(Ordering::Relaxed)
                                .saturating_add(queue_wait_ns_wd.load(Ordering::Relaxed)),
                        ) + pacing.unwrap_or_default();
                        if started.elapsed().saturating_sub(excluded) > timeouts.budget_limit {
                            if kill_if_demuxing_wd("execution budget") {
                                infer_cancel_wd.cancel();
                                frame_queue_wd.close_consumer();
                                break;
                            }
                        } else if pacing.is_none()
                            && last_progress_wd
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .elapsed()
                                > timeouts.decode_stall
                            && kill_if_demuxing_wd("stalled")
                        {
                            infer_cancel_wd.cancel();
                            frame_queue_wd.close_consumer();
                            break;
                        }
                    }
                } else if !learned_aborted_wd.load(Ordering::Acquire)
                    && last_infer_progress_wd
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .elapsed()
                        > timeouts.learned_stall
                {
                    // Post-EOF inference stalled: abort only the learned branch, keeping pHash.
                    record_stall("post_eof_infer_stall");
                    learned_aborted_wd.store(true, Ordering::Release);
                    infer_cancel_wd.cancel();
                    frame_queue_wd.close_consumer();
                }

                match completion.recv_timeout(timeouts.watchdog_poll) {
                    Ok(()) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        // Scope body panicked before sending completion; tear everything down.
                        infer_cancel_wd.cancel();
                        kill_wd("consumer disconnected");
                        frame_queue_wd.close_producer();
                        frame_queue_wd.close_consumer();
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        });

        // 3. Learned inference consumer: runs on an independent thread (not joined by
        //    `thread::scope`) so a hung ONNX Session::run can be detached after stall_timeout or
        //    cancel/shutdown without blocking pHash persistence or daemon shutdown.
        let (infer_tx, infer_rx) =
            mpsc::sync_channel::<(Result<LearnedBranchOutcome>, Option<InferProfile>)>(1);
        let frame_queue_inf = Arc::clone(&frame_queue);
        let last_infer_progress_inf = Arc::clone(&last_infer_progress);
        let cancel_shared_inf = Arc::clone(&cancel_shared);
        let learned_aborted_inf = Arc::clone(&learned_aborted);
        let infer_cancel_inf = Arc::clone(&infer_cancel);
        let session_wait_inf = Arc::clone(&session_wait_ns);
        let pool_inf = Arc::clone(pool);
        let throttle_inf = throttle.cloned();
        let manifest_inf = manifest.clone();
        let thread_guard_inf =
            pool_inf.track_infer_thread(Arc::clone(&infer_cancel_inf), throttle_inf.clone());
        std::thread::spawn(move || {
            let _thread_guard = thread_guard_inf;
            // RefCell/Cell: the batch infer closure and the frame loop both update the profile.
            let batch_size = pool_inf.batch_size(&manifest_inf);
            let infer_profile =
                std::cell::RefCell::new(profiling.then(|| InferProfile::new(batch_size)));
            let thread_started = profiling.then(Instant::now);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || -> Result<LearnedBranchOutcome> {
                    let mut assembler = SequenceAssembler::with_contract(
                        batch_size,
                        manifest_inf.input.tensor_floats(),
                        manifest_inf.output.dims,
                    );
                    let mut luma = vec![0u8; manifest_inf.input.plane()];
                    let is_cancelled = || cancel_shared_inf.load(Ordering::Acquire);
                    let is_paused = || {
                        throttle_inf
                            .as_deref()
                            .is_some_and(ThrottleControl::is_precise_paused)
                    };
                    let infer_stop = || {
                        is_cancelled()
                            || learned_aborted_inf.load(Ordering::Acquire)
                            || infer_cancel_inf.is_cancelled()
                            || is_paused()
                    };
                    let last_call_total_ns = std::cell::Cell::new(0u64);
                    let mut infer_fn = |batch: &[f32], n: usize| {
                        let call_started = profiling.then(Instant::now);
                        let sw_before = if profiling {
                            session_wait_inf.load(Ordering::Relaxed)
                        } else {
                            0
                        };
                        let res = pool_inf.infer_batch_cancellable(
                            batch,
                            n,
                            throttle_inf.as_deref(),
                            &infer_stop,
                            Some(&infer_cancel_inf),
                            Some(session_wait_inf.as_ref()),
                        );
                        if let (Some(started), Some(prof)) =
                            (call_started, infer_profile.borrow_mut().as_mut())
                        {
                            let total_ns = duration_ns(started.elapsed());
                            let sw_delta = session_wait_inf
                                .load(Ordering::Relaxed)
                                .saturating_sub(sw_before);
                            let pure_ns = total_ns.saturating_sub(sw_delta);
                            last_call_total_ns
                                .set(last_call_total_ns.get().saturating_add(total_ns));
                            prof.onnx_infer_ns = prof.onnx_infer_ns.saturating_add(pure_ns);
                            let bucket = &mut prof.batches[n.min(BATCH_SIZE)];
                            bucket.calls = bucket.calls.saturating_add(1);
                            bucket.infer_ns = bucket.infer_ns.saturating_add(pure_ns);
                        }
                        *last_infer_progress_inf
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner) = Instant::now();
                        res
                    };

                    let map_stop_err = |err: Error| -> Result<LearnedBranchOutcome> {
                        match err {
                            Error::Cancelled if is_cancelled() => Err(Error::Cancelled),
                            Error::Cancelled => Ok(LearnedBranchOutcome::Stalled),
                            Error::Unsupported(_) => Ok(LearnedBranchOutcome::ModelUnavailable),
                            error => Ok(LearnedBranchOutcome::FileFailed {
                                model_id: manifest_inf.model_id.clone(),
                                error: error.to_string(),
                            }),
                        }
                    };

                    loop {
                        let pop_started = profiling.then(Instant::now);
                        let next_frame = frame_queue_inf.pop(&infer_stop);
                        if let (Some(started), Some(prof)) =
                            (pop_started, infer_profile.borrow_mut().as_mut())
                        {
                            prof.queue_pop_wait_ns = prof
                                .queue_pop_wait_ns
                                .saturating_add(duration_ns(started.elapsed()));
                        }
                        let Some(frame) = next_frame else {
                            break;
                        };
                        *last_infer_progress_inf
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner) = Instant::now();
                        if is_cancelled() {
                            frame_queue_inf.close_consumer();
                            return Err(Error::Cancelled);
                        }
                        if learned_aborted_inf.load(Ordering::Acquire) || is_paused() {
                            frame_queue_inf.close_consumer();
                            return Ok(LearnedBranchOutcome::Stalled);
                        }
                        if frame.pixels.len() != rgb_len {
                            frame_queue_inf.close_consumer();
                            return Ok(LearnedBranchOutcome::FileFailed {
                                model_id: manifest_inf.model_id.clone(),
                                error: format!(
                                    "split-noref RGB frame size {} != expected {}",
                                    frame.pixels.len(),
                                    rgb_len
                                ),
                            });
                        }
                        let pre_started = profiling.then(Instant::now);
                        let phash = preprocess::frame_phash_with_size(
                            &frame.pixels,
                            &mut luma,
                            manifest_inf.input.size,
                        );
                        let full_batch = assembler.push(phash, &frame.pixels, |tensor| {
                            preprocess::rgb_to_tensor(&frame.pixels, tensor, &manifest_inf.input);
                        });
                        if let (Some(started), Some(prof)) =
                            (pre_started, infer_profile.borrow_mut().as_mut())
                        {
                            prof.rgb_preprocess_ns = prof
                                .rgb_preprocess_ns
                                .saturating_add(duration_ns(started.elapsed()));
                        }
                        if full_batch {
                            let flush_started = profiling.then(Instant::now);
                            let call_before = last_call_total_ns.get();
                            let flush_res = assembler.flush(&mut infer_fn);
                            if let (Some(started), Some(prof)) =
                                (flush_started, infer_profile.borrow_mut().as_mut())
                            {
                                let flush_ns = duration_ns(started.elapsed());
                                let infer_call_ns =
                                    last_call_total_ns.get().saturating_sub(call_before);
                                prof.rgb_preprocess_ns = prof
                                    .rgb_preprocess_ns
                                    .saturating_add(flush_ns.saturating_sub(infer_call_ns));
                            }
                            if let Err(err) = flush_res {
                                frame_queue_inf.close_consumer();
                                return map_stop_err(err);
                            }
                        }
                    }

                    if is_cancelled() {
                        frame_queue_inf.close_consumer();
                        return Err(Error::Cancelled);
                    }
                    if learned_aborted_inf.load(Ordering::Acquire)
                        || frame_queue_inf.is_consumer_closed()
                        || is_paused()
                    {
                        return Ok(LearnedBranchOutcome::Stalled);
                    }
                    let fin_started = profiling.then(Instant::now);
                    let call_before = last_call_total_ns.get();
                    let fin_res = assembler.finish_with_phashes(&mut infer_fn);
                    if let (Some(started), Some(prof)) =
                        (fin_started, infer_profile.borrow_mut().as_mut())
                    {
                        let fin_ns = duration_ns(started.elapsed());
                        let infer_call_ns = last_call_total_ns.get().saturating_sub(call_before);
                        prof.rgb_preprocess_ns = prof
                            .rgb_preprocess_ns
                            .saturating_add(fin_ns.saturating_sub(infer_call_ns));
                    }
                    match fin_res {
                        Ok(_) if learned_aborted_inf.load(Ordering::Acquire) || is_paused() => {
                            Ok(LearnedBranchOutcome::Stalled)
                        }
                        Ok((blob, sample_count, reused, phashes)) => {
                            Ok(LearnedBranchOutcome::Done {
                                model_id: manifest_inf.model_id.clone(),
                                sample_count,
                                dims: u32::try_from(manifest_inf.output.dims).unwrap_or(u32::MAX),
                                scale: INT8_SCALE,
                                blob,
                                reused,
                                phashes,
                            })
                        }
                        Err(err) => map_stop_err(err),
                    }
                },
            ))
            .unwrap_or_else(|_| Err(Error::Decode("learned inference thread panicked".into())));
            let mut infer_profile = infer_profile.into_inner();
            if let (Some(started), Some(prof)) = (thread_started, infer_profile.as_mut()) {
                prof.thread_wall_ns = duration_ns(started.elapsed());
            }
            let _ = infer_tx.send((outcome, infer_profile));
        });

        // Guard ensures FFmpeg and the inference thread always terminate if the demuxer loop
        // (e.g. `on_gray`) panics before normal cleanup runs.
        let mut cleanup_guard = ScopeCleanupGuard {
            frame_queue: &frame_queue,
            infer_cancel: &infer_cancel,
            child: &child,
            armed: true,
        };

        // 4. Demuxer loop on current thread: reads NUT frames from stdout into separate
        //    per-stream buffers so full-resolution gray allocations never leak into the RGB queue.
        let mut demux = NutDemuxer::new(BufReader::with_capacity(
            256 * 1024,
            ProfileReader::new(stdout, profiling),
        ));
        let mut emitted_gray = 0usize;
        let mut emitted_rgb = 0usize;
        let mut rgb_discard = false;
        let mut gray_buf = Vec::with_capacity(if rgb_only { 0 } else { gray_len });
        let mut rgb_buf = Vec::with_capacity(rgb_len);
        let mut other_buf = Vec::new();
        let mut demux_next_frame_ns = 0u64;
        let mut gray_callback_ns = 0u64;

        let demux_outcome: Result<()> = (|| {
            loop {
                let next_started = profiling.then(Instant::now);
                let next_header = if rgb_only {
                    demux.next_frame_routed(&mut rgb_buf, &mut other_buf, &mut gray_buf)?
                } else {
                    demux.next_frame_routed(&mut gray_buf, &mut rgb_buf, &mut other_buf)?
                };
                if let Some(s) = next_started {
                    demux_next_frame_ns =
                        demux_next_frame_ns.saturating_add(duration_ns(s.elapsed()));
                }
                let Some(header) = next_header else {
                    break;
                };
                *last_progress.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
                let stream_id = if rgb_only {
                    if header.stream_id != 0 {
                        return Err(Error::Decode(
                            "unexpected additional RGB-only stream".into(),
                        ));
                    }
                    RGB_STREAM_ID
                } else {
                    header.stream_id
                };
                if rgb_only || (stream_id == GRAY_STREAM_ID && emitted_gray < timestamps.len()) {
                    let pacing = Instant::now();
                    *pacing_since.lock().unwrap_or_else(PoisonError::into_inner) = Some(pacing);
                    pacer.advance(header.pts_ms.min(duration_ms), &|| cancel.fired());
                    paced_ns.fetch_add(duration_ns(pacing.elapsed()), Ordering::Relaxed);
                    *pacing_since.lock().unwrap_or_else(PoisonError::into_inner) = None;
                    *last_progress.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
                }
                match stream_id {
                    GRAY_STREAM_ID => {
                        if gray_buf.len() != gray_len {
                            return Err(Error::Decode(format!(
                                "split-noref gray frame size {} != expected {}",
                                gray_buf.len(),
                                gray_len
                            )));
                        }
                        if emitted_gray >= timestamps.len() {
                            // Past the capped gray grid: keep draining RGB frames so learned
                            // embeddings cover the entire file without killing FFmpeg early.
                            continue;
                        }
                        let timestamp_ms = header.pts_ms;
                        let gray_frame = GrayscaleFrame {
                            width,
                            height,
                            timestamp_ms,
                            pixels: gray_buf,
                        };
                        let cb_started = profiling.then(Instant::now);
                        let cb_res = on_gray(&gray_frame);
                        if let Some(s) = cb_started {
                            gray_callback_ns =
                                gray_callback_ns.saturating_add(duration_ns(s.elapsed()));
                        }
                        gray_buf = gray_frame.pixels;
                        cb_res?;
                        emitted_gray += 1;
                    }
                    RGB_STREAM_ID => {
                        emitted_rgb += 1;
                        if rgb_discard {
                            continue;
                        }
                        let rgb_owned = std::mem::take(&mut rgb_buf);
                        let push_begin = Instant::now();
                        *push_started.lock().unwrap_or_else(PoisonError::into_inner) =
                            Some(push_begin);
                        let push_res = frame_queue.push(rgb_owned, &|| cancel.fired());
                        let push_waited = push_begin.elapsed();
                        queue_wait_ns.fetch_add(
                            u64::try_from(push_waited.as_nanos()).unwrap_or(u64::MAX),
                            Ordering::Relaxed,
                        );
                        *last_progress.lock().unwrap_or_else(PoisonError::into_inner) =
                            Instant::now();
                        *push_started.lock().unwrap_or_else(PoisonError::into_inner) = None;
                        match push_res {
                            PushOutcome::Pushed => {}
                            PushOutcome::ConsumerClosed => {
                                // Learned branch stopped (model unavailable, stall, or per-file
                                // error); discard subsequent RGB frames and let pHash finish.
                                rgb_discard = true;
                            }
                            PushOutcome::Cancelled => {
                                return Err(Error::Cancelled);
                            }
                        }
                    }
                    other => {
                        tracing::debug!(
                            stream_id = other,
                            "split-noref ignoring unexpected NUT stream"
                        );
                    }
                }
            }
            Ok(())
        })();

        // Demux has ended; reset post-EOF inference stall timer (unless learned was already
        // aborted on a push stall) and prevent watchdog from killing FFmpeg or reporting decode
        // budget/stall errors during remaining inference drain.
        if demux_outcome.is_ok() && !learned_aborted.load(Ordering::Acquire) {
            *last_infer_progress
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Instant::now();
        }
        {
            let _why_guard = killed_for.lock().unwrap_or_else(PoisonError::into_inner);
            demux_done.store(true, Ordering::Release);
        }

        // Signal EOF to the inference consumer so it flushes the final batch.
        frame_queue.close_producer();
        if demux_outcome.is_err() {
            infer_cancel.cancel();
            let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
            frame_queue.close_consumer();
        }
        cleanup_guard.disarm();
        let ffmpeg_read_wait_ns = demux.into_reader().into_inner().read_ns;
        let nut_demux_ns = demux_next_frame_ns.saturating_sub(ffmpeg_read_wait_ns);
        let child_wait_started = Instant::now();
        let status = wait_child_without_holding_lock(
            &child,
            cancel,
            &kill,
            timeouts.watchdog_poll.min(Duration::from_millis(20)),
            timeouts.decode_stall,
        );
        let child_wait_ms =
            u64::try_from(child_wait_started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let surface_rejected =
            stderr_handle.join().unwrap_or(false) && hwaccel && output != DecodeSurface::Automatic;

        let terminate_grace = timeouts.learned_stall.min(Duration::from_millis(50));
        let post_eof_infer_started = profiling.then(Instant::now);
        let (infer_result, infer_profile) = loop {
            match infer_rx.recv_timeout(timeouts.watchdog_poll) {
                Ok(res) => break res,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    break (
                        Err(Error::Decode("learned inference thread panicked".into())),
                        None,
                    );
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let is_cancel = cancel.fired();
                    let is_abort = learned_aborted.load(Ordering::Acquire)
                        || demux_outcome.is_err()
                        || throttle
                            .map(Arc::as_ref)
                            .is_some_and(ThrottleControl::is_precise_paused);
                    if !is_cancel && !is_abort {
                        continue;
                    }
                    if is_cancel {
                        cancel_shared.store(true, Ordering::Release);
                    }
                    infer_cancel.cancel();
                    frame_queue.close_consumer();

                    if infer_cancel.is_replenishing() {
                        *last_infer_progress
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner) = Instant::now();
                        continue;
                    }
                    let no_progress = last_infer_progress
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .elapsed();
                    let since_terminate =
                        infer_cancel.cancelled_elapsed().unwrap_or(Duration::ZERO);
                    if no_progress < timeouts.learned_stall || since_terminate < terminate_grace {
                        continue;
                    }

                    let retire_outcome =
                        pool.retire_hung_session(&infer_cancel, throttle.map(Arc::as_ref));
                    if retire_outcome == HungRetireOutcome::NotHung {
                        // Thread already exited or just entered replenishment; collect its result.
                        continue;
                    }
                    if is_cancel {
                        break (Err(Error::Cancelled), None);
                    }
                    {
                        let mut slot = stall_reason.lock().unwrap_or_else(PoisonError::into_inner);
                        if slot.is_none() {
                            *slot = Some("hung_detached");
                        }
                    }
                    tracing::warn!(
                        path = %crate::redact::redact_fs_path(path),
                        "split-noref learned inference still hung after abort; detaching thread and retiring session"
                    );
                    break (Ok(LearnedBranchOutcome::Stalled), None);
                }
            }
        };
        let post_eof_infer_wait_ns = post_eof_infer_started.map_or(0, |s| duration_ns(s.elapsed()));
        let _ = finished.send(());

        let reason = *killed_for.lock().unwrap_or_else(PoisonError::into_inner);
        match reason {
            Some("cancelled") => return Err(AttemptError::Fatal(Error::Cancelled)),
            Some(why @ ("execution budget" | "stalled")) => {
                return Err(AttemptError::Fatal(Error::Decode(format!(
                    "split-noref decode {} after {:?}: {why}",
                    dupesift_parser::fallback::TIMEOUT_TOKEN,
                    started.elapsed()
                ))));
            }
            _ => {}
        }

        if let Err(error) = demux_outcome {
            if matches!(error, Error::Cancelled) {
                return Err(AttemptError::Fatal(Error::Cancelled));
            }
            return Err(if emitted_gray > 0 {
                AttemptError::Fatal(Error::Decode(format!("{PARTIAL_SPLIT_TOKEN}: {error}")))
            } else {
                let aud_text = audio_stderr.lock().unwrap_or_else(PoisonError::into_inner);
                let tail_text = tail.lock().unwrap_or_else(PoisonError::into_inner).join();
                let no_stream = aud_text.contains("matches no streams")
                    || tail_text.contains("matches no streams")
                    || tail_text.contains("does not contain any stream");
                AttemptError::PreFrame {
                    error,
                    audio_no_stream: no_stream,
                    surface_rejected: surface_rejected && !no_stream,
                }
            });
        }

        let exit_ok = status
            .map_err(|e| AttemptError::Fatal(Error::Io(e)))?
            .success();
        if !exit_ok && emitted_gray == 0 {
            let tail_text = tail
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .join_scrubbed(path);
            let aud_text = audio_stderr.lock().unwrap_or_else(PoisonError::into_inner);
            let no_stream = aud_text.contains("matches no streams")
                || tail_text.contains("matches no streams")
                || tail_text.contains("does not contain any stream");
            return Err(AttemptError::PreFrame {
                error: Error::Decode(format!("split-noref decode failed: {tail_text}")),
                audio_no_stream: no_stream,
                surface_rejected: surface_rejected && !no_stream,
            });
        }

        let learned = match infer_result {
            Ok(outcome) => outcome,
            Err(Error::Cancelled) => return Err(AttemptError::Fatal(Error::Cancelled)),
            Err(Error::Unsupported(_)) => LearnedBranchOutcome::ModelUnavailable,
            Err(error) => LearnedBranchOutcome::FileFailed {
                model_id: manifest.model_id.clone(),
                error: error.to_string(),
            },
        };
        // Never store partial embeddings as Done when FFmpeg exited non-zero after emitting
        // frames: keep pHash behavior intact while marking the learned branch FileFailed.
        let learned = if exit_ok {
            learned
        } else {
            match learned {
                LearnedBranchOutcome::ModelUnavailable => LearnedBranchOutcome::ModelUnavailable,
                LearnedBranchOutcome::Stalled => LearnedBranchOutcome::Stalled,
                LearnedBranchOutcome::FileFailed { model_id, error } => {
                    LearnedBranchOutcome::FileFailed { model_id, error }
                }
                LearnedBranchOutcome::Done { .. } => {
                    let tail_text = tail
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .join_scrubbed(path);
                    let detail = if tail_text.is_empty() {
                        format!(
                            "split-noref FFmpeg exited non-zero after {emitted_gray} gray frames"
                        )
                    } else {
                        format!(
                            "split-noref FFmpeg exited non-zero after {emitted_gray} gray frames: {tail_text}"
                        )
                    };
                    LearnedBranchOutcome::FileFailed {
                        model_id: manifest.model_id.clone(),
                        error: detail,
                    }
                }
            }
        };

        let audio_started = profiling.then(Instant::now);
        let audio_fingerprint = if let Some(audio_path) = &audio_out {
            if exit_ok {
                let aud_text = audio_stderr.lock().unwrap_or_else(PoisonError::into_inner);
                match std::fs::read(audio_path)
                    .map_err(Error::Io)
                    .and_then(|raw| {
                        audio::finish_merged(path, duration_ms, &aud_text, &raw, started.elapsed())
                    }) {
                    Ok(blob) => Some(blob),
                    Err(error) => {
                        tracing::debug!(
                            path = %crate::redact::redact_fs_path(path),
                            %error,
                            "split-noref merged audio unusable; left for audio catch-up"
                        );
                        None
                    }
                }
            } else {
                None
            }
        } else {
            None
        };
        let audio_finish_ns = audio_started.map_or(0, |s| duration_ns(s.elapsed()));

        let stall_reason_val = *stall_reason.lock().unwrap_or_else(PoisonError::into_inner);
        let wall_elapsed = started.elapsed();
        let queue_wait_total_ns = queue_wait_ns.load(Ordering::Relaxed);
        let session_wait_total_ns = session_wait_ns.load(Ordering::Relaxed);
        let paced_total_ns = paced_ns.load(Ordering::Relaxed);
        tracing::debug!(
            stage = "split_noref",
            emitted_gray,
            emitted_rgb,
            has_audio = audio_fingerprint.is_some(),
            queue_peak_bytes = frame_queue.peak_bytes(),
            queue_wait_ms = queue_wait_total_ns / 1_000_000,
            session_wait_ms = session_wait_total_ns / 1_000_000,
            child_wait_ms,
            stall_reason = stall_reason_val.unwrap_or("none"),
            elapsed_ms = u64::try_from(wall_elapsed.as_millis()).unwrap_or(u64::MAX),
            "split-noref decode and learned inference complete"
        );
        if profiling {
            let (sample_count, reused_frames) = match &learned {
                LearnedBranchOutcome::Done {
                    sample_count,
                    reused,
                    ..
                } => (*sample_count, *reused),
                _ => (0, 0),
            };
            let inferred_frames = sample_count.saturating_sub(reused_frames);
            let (
                infer_thread_wall_ms,
                queue_pop_wait_ms,
                rgb_preprocess_ms,
                onnx_infer_ms,
                batch_calls_full,
                batch_calls_partial,
                infer_full_ms,
                infer_partial_ms,
                batch_hist,
            ) = if let Some(prof) = infer_profile {
                let (fc, pc, fm, pm) = prof.split_full_partial();
                (
                    ns_to_ms(prof.thread_wall_ns),
                    ns_to_ms(prof.queue_pop_wait_ns),
                    ns_to_ms(prof.rgb_preprocess_ns),
                    ns_to_ms(prof.onnx_infer_ns),
                    fc,
                    pc,
                    fm,
                    pm,
                    prof.format_batch_hist(),
                )
            } else {
                (0.0, 0.0, 0.0, 0.0, 0, 0, 0.0, 0.0, String::new())
            };
            tracing::info!(
                target: "dupesift_profile",
                size_bytes = std::fs::metadata(path).map_or(0, |m| m.len()),
                width,
                height,
                duration_ms,
                emitted_gray,
                emitted_rgb,
                inferred_frames,
                reused_frames,
                merged_audio,
                has_audio = audio_fingerprint.is_some(),
                wall_ms = wall_elapsed.as_secs_f64() * 1000.0,
                spawn_ms = ns_to_ms(spawn_ns),
                ffmpeg_read_wait_ms = ns_to_ms(ffmpeg_read_wait_ns),
                nut_demux_ms = ns_to_ms(nut_demux_ns),
                gray_callback_ms = ns_to_ms(gray_callback_ns),
                pace_ms = ns_to_ms(paced_total_ns),
                queue_push_wait_ms = ns_to_ms(queue_wait_total_ns),
                child_wait_ms,
                post_eof_infer_wait_ms = ns_to_ms(post_eof_infer_wait_ns),
                audio_finish_ms = ns_to_ms(audio_finish_ns),
                infer_thread_wall_ms,
                queue_pop_wait_ms,
                rgb_preprocess_ms,
                session_wait_ms = ns_to_ms(session_wait_total_ns),
                onnx_infer_ms,
                batch_calls_full,
                batch_calls_partial,
                infer_full_ms,
                infer_partial_ms,
                batch_hist = %batch_hist,
                queue_peak_bytes = frame_queue.peak_bytes(),
                "split-noref pipeline profile"
            );
        }

        Ok(SplitDecodeOutput {
            gray_frames: emitted_gray,
            rgb_frames: emitted_rgb,
            learned,
            audio_fingerprint,
            hardware_failed: hwaccel && !exit_ok && emitted_gray > 0,
        })
    })
}

fn rejected_download(line: &str) -> bool {
    line.contains("hwdownload")
        && (line.contains("Invalid output format nv12 for hwframe download")
            || line.contains("Invalid output format p010le for hwframe download"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::precise::infer_pool::FrameQueueLimits;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn only_explicit_surface_failures_skip_the_audio_retry() {
        for fmt in ["nv12", "p010le"] {
            assert!(rejected_download(&format!(
                "[hwdownload @ 0] [error] Invalid output format {fmt} for hwframe download."
            )));
        }
        assert!(!rejected_download("Stream map '0:a' matches no streams"));
        assert!(!rejected_download(
            "Failed to configure output pad on Parsed_hwdownload_0"
        ));
    }

    #[test]
    fn subtitle_tracks_do_not_require_audio_retry() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("text.srt");
        std::fs::write(&sub, "1\n00:00:00,000 --> 00:00:01,000\ntext\n").unwrap();
        for with_audio in [false, true] {
            let src = dir.path().join("source.mp4");
            make_test_video(&bins, &src, with_audio, false);
            for (ext, codec) in [("mkv", "srt"), ("mp4", "mov_text")] {
                let path = dir.path().join(format!("sub.{ext}"));
                assert!(
                    Command::new(bins.ffmpeg())
                        .args(["-v", "error", "-y", "-i"])
                        .arg(&src)
                        .arg("-i")
                        .arg(&sub)
                        .args(["-map", "0", "-map", "1", "-c", "copy", "-c:s", codec])
                        .arg(&path)
                        .status()
                        .unwrap()
                        .success()
                );
                let (_, silent) = dupesift_parser::decode::probe_for_decode_with_audio_hint(
                    &bins,
                    &path,
                    Cancel::default(),
                )
                .unwrap();
                assert_eq!(silent, !with_audio, "{ext}");
            }
        }
    }

    #[test]
    fn small_batches_are_full_at_the_selected_width() {
        let mut profile = InferProfile::new(2);
        profile.batches[2].calls = 7;
        profile.batches[1].calls = 1;
        let (full, partial, _, _) = profile.split_full_partial();
        assert_eq!((full, partial), (7, 1));
    }

    fn make_test_video(bins: &FfmpegBinaries, path: &Path, with_audio: bool, static_video: bool) {
        let vsrc = if static_video {
            "color=c=blue:size=160x90:rate=25:duration=6"
        } else {
            "testsrc2=size=162x90:rate=25:duration=6"
        };
        let mut cmd = Command::new(bins.ffmpeg());
        cmd.args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", vsrc]);
        if with_audio {
            cmd.args(["-f", "lavfi", "-i", "sine=frequency=440:duration=6"]);
        }
        cmd.args(["-c:v", "mpeg4", "-pix_fmt", "yuv420p", "-g", "25"]);
        if with_audio {
            cmd.args(["-c:a", "aac", "-shortest"]);
        }
        cmd.arg("-y").arg(path);
        assert!(cmd.status().unwrap().success());
    }

    #[test]
    fn learned_stall_override_preserves_decoder_timeout() {
        let pool = fake_pool(8, Arc::new(AtomicUsize::new(0)));
        let pool = Arc::into_inner(pool)
            .unwrap()
            .with_test_stall_timeout(Duration::from_millis(150));
        let timeouts = AttemptTimeouts::for_pool(&pool);
        assert_eq!(timeouts.decode_stall, STALL_TIMEOUT);
        assert_eq!(timeouts.learned_stall, Duration::from_millis(150));
    }

    #[allow(clippy::cast_precision_loss)]
    fn fake_pool(dims: usize, calls: Arc<AtomicUsize>) -> Arc<LearnedInferencePool> {
        let mut manifest = ModelManifest::default_contract();
        manifest.output.dims = dims;
        Arc::new(LearnedInferencePool::with_test_backend(
            manifest,
            FrameQueueLimits::default(),
            Arc::new(move |batch, n| {
                calls.fetch_add(n, Ordering::Relaxed);
                let stride = batch.len() / n;
                Ok((0..n)
                    .flat_map(|i| {
                        let base = batch[i * stride];
                        (0..dims).map(move |d| base + (d as f32) * 0.01 + 1.0)
                    })
                    .collect())
            }),
        ))
    }

    #[test]
    fn reserved_matrix_learned_decode() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reserved.mpg");
        assert!(
            Command::new(bins.ffmpeg())
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=320x180:rate=24:duration=12",
                    "-c:v",
                    "mpeg2video",
                    "-bsf:v",
                    "mpeg2_metadata=matrix_coefficients=3"
                ])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let mut manifest = ModelManifest::default_contract();
        manifest.output.dims = 16;
        let pool = fake_pool(16, Arc::new(AtomicUsize::new(0)));
        let out = decode_split_noref_streaming(
            &bins,
            &path,
            12000,
            320,
            180,
            4,
            Cancel::default(),
            false,
            false,
            &manifest,
            &pool,
            None,
            Some(dir.path()),
            &mut |_| Ok(()),
        )
        .unwrap();
        assert!(matches!(
            out.learned,
            LearnedBranchOutcome::Done {
                sample_count: 1..,
                ..
            }
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn split_noref_gray_frames_match_standard_uniform_decode_and_extract_learned_and_audio() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        for (ext, with_audio) in ["mp4", "m4v", "mov", "3gp", "mkv", "avi"]
            .into_iter()
            .flat_map(|ext| [(ext, false), (ext, true)])
        {
            let path = dir.path().join(format!("audio-{with_audio}.{ext}"));
            make_test_video(&bins, &path, with_audio, false);

            let conc = dupesift_parser::fallback::DecodeConcurrency::serial();
            let (_, video_only) = dupesift_parser::decode::probe_for_decode_with_audio_hint(
                &bins,
                &path,
                Cancel::default(),
            )
            .unwrap();
            assert_eq!(video_only, !with_audio, "{ext}");
            let (_, std_frames, std_art, _) =
                crate::indexing::decode::probe_decode_fingerprint_streaming_full(
                    &bins,
                    &path,
                    crate::DEFAULT_FALLBACK_DECODE_BUDGET,
                    &conc,
                    Cancel::default(),
                    true,
                )
                .unwrap();

            let calls = Arc::new(AtomicUsize::new(0));
            let pool = fake_pool(16, Arc::clone(&calls));
            let mut manifest = ModelManifest::default_contract();
            manifest.output.dims = 16;

            let meta =
                dupesift_parser::decode::probe_for_decode(&bins, &path, Cancel::default()).unwrap();
            let duration_ms = meta.duration.unwrap().as_millis();
            let mut tier1 = dupesift_fingerprint::Tier1Builder::new();
            let mut tier2 = dupesift_fingerprint::Tier2Builder::new();
            let mut sum_lap = 0.0_f64;
            let mut sum_dct = 0.0_f64;
            let mut count = 0usize;

            let out = decode_split_noref_streaming(
                &bins,
                &path,
                duration_ms,
                meta.resolution.width,
                meta.resolution.height,
                crate::DEFAULT_FALLBACK_DECODE_BUDGET,
                Cancel::default(),
                false,
                meta.display_rotation_degrees.is_some(),
                &manifest,
                &pool,
                None,
                Some(dir.path()),
                &mut |f| {
                    let gray = dupesift_fingerprint::GrayFrame {
                        width: f.width,
                        height: f.height,
                        pixels: &f.pixels,
                    };
                    if let Some((hashes, _)) = tier1.push_frame(&gray, None) {
                        tier2.push_phash_with_views(
                            f.timestamp_ms,
                            hashes.phash,
                            hashes.crops,
                            hashes.mirrors,
                        );
                        sum_dct += hashes.dct_energy;
                    }
                    sum_lap += dupesift_fingerprint::laplacian_variance(&gray);
                    count += 1;
                    Ok(())
                },
            )
            .unwrap();

            let split_art = crate::indexing::decode::finish_streaming_artifacts(
                &meta, tier1, tier2, sum_lap, sum_dct, count,
            )
            .unwrap();

            assert_eq!(count, std_frames, "with_audio={with_audio}");
            assert_eq!(
                split_art.tier1_blob, std_art.tier1_blob,
                "tier1 pHash bytes must stay identical (with_audio={with_audio})"
            );
            assert_eq!(
                split_art.tier2_blob, std_art.tier2_blob,
                "tier2 pHash bytes must stay identical (with_audio={with_audio})"
            );
            assert_eq!(split_art.edge_hash, std_art.edge_hash);
            assert_eq!(split_art.center_crop_phash, std_art.center_crop_phash);

            let rgb = decode_split_noref_streaming(
                &bins,
                &path,
                duration_ms,
                meta.resolution.width,
                meta.resolution.height,
                None,
                Cancel::default(),
                false,
                meta.display_rotation_degrees.is_some(),
                &manifest,
                &pool,
                None,
                Some(dir.path()),
                &mut |_| panic!("RGB-only mode delivered gray pixels"),
            )
            .unwrap();
            assert_eq!(rgb.gray_frames, 0);
            assert!(!rgb.missing_output(true));
            assert!(rgb.missing_output(false));
            assert!(!out.missing_output(false));
            assert_eq!(rgb.audio_fingerprint, out.audio_fingerprint);
            let LearnedBranchOutcome::Done {
                blob: rgb_blob,
                phashes: rgb_hashes,
                ..
            } = rgb.learned
            else {
                panic!("RGB-only inference failed for {ext}");
            };
            match out.learned {
                LearnedBranchOutcome::Done {
                    sample_count,
                    dims,
                    blob,
                    phashes,
                    ..
                } => {
                    assert!(
                        sample_count >= 5,
                        "expected >=5 1fps samples, got {sample_count}"
                    );
                    assert_eq!(blob, rgb_blob);
                    assert_eq!(phashes, rgb_hashes);
                    assert_eq!(dims, 16);
                    assert_eq!(blob.len(), sample_count as usize * 16);
                    assert_eq!(phashes.len(), sample_count as usize);
                }
                other => panic!("expected Done, got {other:?}"),
            }
            assert!(calls.load(Ordering::Relaxed) >= 5);

            // Audio check: Chromaprint present when available & video has audio; unavailable marker
            // when video has no audio stream.
            if pool.audio_available(&bins, None) {
                use dupesift_matcher::audio::AudioSidecar;
                let aud_blob = out
                    .audio_fingerprint
                    .expect("audio blob must be present (either valid or unavailable marker)");
                let indexed = crate::indexing::decode::probe_decode_fingerprint_with_learned(
                    &bins,
                    &path,
                    crate::DEFAULT_FALLBACK_DECODE_BUDGET,
                    &conc,
                    Cancel::default(),
                    true,
                    &pool,
                    None,
                    Some(dir.path()),
                )
                .unwrap();
                assert_eq!(indexed.audio_fingerprint.as_ref(), Some(&aud_blob));
                assert_eq!(indexed.artifacts.tier1_blob, split_art.tier1_blob);
                let decoded = AudioSidecar::decode(&aud_blob).expect("valid AUD3 blob");
                if with_audio {
                    assert!(
                        matches!(decoded, AudioSidecar::Analyzed(fp) if !fp.words.is_empty()),
                        "tone video must have audio words"
                    );
                } else {
                    assert!(
                        decoded == AudioSidecar::Unavailable,
                        "video-only file must store unavailable audio marker"
                    );
                }
            }
        }
    }

    #[test]
    fn split_noref_preserves_frozen_frame_reuse_on_static_video() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("static.mp4");
        make_test_video(&bins, &path, false, true);

        let calls = Arc::new(AtomicUsize::new(0));
        let pool = fake_pool(16, Arc::clone(&calls));
        let mut manifest = ModelManifest::default_contract();
        manifest.output.dims = 16;

        let meta =
            dupesift_parser::decode::probe_for_decode(&bins, &path, Cancel::default()).unwrap();
        let out = decode_split_noref_streaming(
            &bins,
            &path,
            meta.duration.unwrap().as_millis(),
            meta.resolution.width,
            meta.resolution.height,
            crate::DEFAULT_FALLBACK_DECODE_BUDGET,
            Cancel::default(),
            false,
            false,
            &manifest,
            &pool,
            None,
            None,
            &mut |_| Ok(()),
        )
        .unwrap();

        match out.learned {
            LearnedBranchOutcome::Done {
                sample_count,
                reused,
                ..
            } => {
                assert!(sample_count >= 5, "got {sample_count}");
                assert_eq!(
                    reused,
                    sample_count - 1,
                    "all frames after frame 0 must reuse"
                );
                assert_eq!(
                    calls.load(Ordering::Relaxed),
                    1,
                    "only the first static frame should invoke the model"
                );
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn split_noref_args_omits_showinfo_to_avoid_stderr_interleaving_with_ashowinfo() {
        let args: Vec<String> = split_noref_args(
            Path::new("/synthetic/clip.mp4"),
            &[0, 2_500, 5_000],
            256,
            FFMPEG_VIDEO_DECODE_THREADS,
            false,
            false,
            Some(Path::new("/synthetic/chromaprint.raw")),
        )
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
        let fc = args
            .windows(2)
            .find(|w| w[0] == "-filter_complex")
            .map(|w| w[1].as_str())
            .expect("-filter_complex arg");
        assert!(
            !fc.contains("showinfo"),
            "showinfo must not run alongside merged ashowinfo on shared stderr: {fc}"
        );
        assert!(args.windows(2).any(|w| w == ["-skip_frame", "noref"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["-filter_complex_threads", "1"])
        );
        assert!(
            !args.iter().any(|a| a == "-skip_loop_filter"),
            "split-noref must keep in-loop deblocking enabled"
        );
        assert!(
            args.windows(3).any(|w| w == ["-threads:v", "2", "-i"]),
            "input decoder must keep the product default"
        );
        assert!(
            args.windows(3).any(|w| w == ["-threads:v", "1", "-f"]),
            "output encoder thread count must remain unchanged"
        );
    }

    #[test]
    fn split_noref_args_apply_eval_threads_only_to_input_decode() {
        let args: Vec<String> = split_noref_args(
            Path::new("/synthetic/clip.mp4"),
            &[0, 2_500],
            256,
            4,
            false,
            false,
            None,
        )
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();

        assert!(args.windows(3).any(|w| w == ["-threads:v", "4", "-i"]));
        assert!(args.windows(3).any(|w| w == ["-threads:v", "1", "-f"]));
    }

    #[cfg(windows)]
    #[test]
    fn split_noref_hardware_args_with_display_transform_omit_hw_surface_so_autorotate_runs() {
        let plain: Vec<String> = split_noref_args(
            Path::new("/synthetic/plain.mp4"),
            &[0, 1_000],
            256,
            FFMPEG_VIDEO_DECODE_THREADS,
            true,
            false,
            None,
        )
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
        assert!(plain.windows(2).any(|w| w == ["-hwaccel", "d3d11va"]));
        assert!(
            plain
                .windows(2)
                .any(|w| w == ["-hwaccel_output_format", "d3d11"])
        );
        let plain_fc = plain
            .windows(2)
            .find(|w| w[0] == "-filter_complex")
            .map(|w| w[1].as_str())
            .expect("-filter_complex");
        assert!(plain_fc.contains(&DecodeSurface::Nv12.download_prefix()));
        for grid in [&[0_u64, 1_000][..], &[][..]] {
            let args = split_noref_args(
                Path::new("/synthetic/main10.mp4"),
                grid,
                256,
                FFMPEG_VIDEO_DECODE_THREADS,
                true,
                DecodeSurface::P010,
                None,
            );
            let graph =
                args.windows(2).find(|w| w[0] == "-filter_complex").unwrap()[1].to_string_lossy();
            assert_eq!(
                graph.matches("hwdownload,format=p010le,").count(),
                if grid.is_empty() { 1 } else { 2 }
            );
            assert!(!graph.contains("nv12"));
        }

        let rotated: Vec<String> = split_noref_args(
            Path::new("/synthetic/rot90.mp4"),
            &[0, 1_000],
            256,
            FFMPEG_VIDEO_DECODE_THREADS,
            true,
            true,
            None,
        )
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
        assert!(rotated.windows(2).any(|w| w == ["-hwaccel", "d3d11va"]));
        assert!(
            !rotated.iter().any(|a| a == "-hwaccel_output_format"),
            "rotated split-noref must omit -hwaccel_output_format so autorotate runs"
        );
        let rot_fc = rotated
            .windows(2)
            .find(|w| w[0] == "-filter_complex")
            .map(|w| w[1].as_str())
            .expect("-filter_complex");
        assert!(
            !rot_fc.contains("hwdownload"),
            "rotated split-noref must omit hwdownload: {rot_fc}"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn learned_bottleneck_stall_and_post_eof_inference_preserve_phash() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("slow_infer.mp4");
        make_test_video(&bins, &path, false, false);
        let meta =
            dupesift_parser::decode::probe_for_decode(&bins, &path, Cancel::default()).unwrap();
        let duration_ms = meta.duration.unwrap().as_millis();
        let timestamps =
            plan_uniform_timestamps(duration_ms, crate::DEFAULT_FALLBACK_DECODE_BUDGET);

        let mut manifest = ModelManifest::default_contract();
        manifest.output.dims = 8;

        // Case A: inference takes longer than budget_limit AFTER demux EOF (but < stall_timeout).
        // Must NOT trigger TIMEOUT_TOKEN or lose pHash; learned finishes Done.
        let pool_slow_done = Arc::new(LearnedInferencePool::with_test_backend(
            manifest.clone(),
            FrameQueueLimits::default(),
            // Each batch outlasts budget_limit, but stays under stall_timeout. The budget must
            // still leave FFmpeg time to reach demux EOF on a loaded CI runner (120 ms did not).
            Arc::new(|_, n| {
                std::thread::sleep(Duration::from_millis(1_500));
                Ok(vec![1.0f32; n * 8])
            }),
        ));
        let mut pacer = ReadPacer::new(None, 0, duration_ms);
        let mut gray_a = 0usize;
        let out_a = run_attempt_with_timeouts(
            &bins,
            &path,
            duration_ms,
            meta.resolution.width,
            meta.resolution.height,
            &timestamps,
            Cancel::default(),
            false,
            false,
            None,
            &manifest,
            &pool_slow_done,
            None,
            &mut pacer,
            AttemptTimeouts {
                budget_limit: Duration::from_millis(1_000),
                decode_stall: STALL_TIMEOUT,
                learned_stall: Duration::from_secs(5),
                watchdog_poll: Duration::from_millis(20),
            },
            None,
            None,
            &mut |_| {
                gray_a += 1;
                Ok(())
            },
        )
        .unwrap_or_else(|_| panic!("post-EOF slow inference must not fail decode with TIMEOUT"));
        assert!(gray_a >= 2, "expected pHash gray frames, got {gray_a}");
        assert!(matches!(out_a.learned, LearnedBranchOutcome::Done { .. }));

        // Case B: video longer than BATCH_SIZE (18s -> 18 RGB frames) with per-file queue capped
        // to 1 frame and inference blocking longer than stall_timeout during the first batch flush.
        // Watchdog must close_consumer (failing only learned) instead of killing FFmpeg.
        let long_path = dir.path().join("long_stall.mp4");
        let status = Command::new(bins.ffmpeg())
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x64:rate=10:duration=18",
                "-c:v",
                "mpeg4",
                "-pix_fmt",
                "yuv420p",
                "-g",
                "10",
                "-y",
            ])
            .arg(&long_path)
            .status()
            .unwrap();
        assert!(status.success());
        let long_meta =
            dupesift_parser::decode::probe_for_decode(&bins, &long_path, Cancel::default())
                .unwrap();
        let long_dur = long_meta.duration.unwrap().as_millis();
        let long_ts = plan_uniform_timestamps(long_dur, crate::DEFAULT_FALLBACK_DECODE_BUDGET);

        let rgb_bytes = manifest.input.rgb_frame_bytes();
        let release_infer = Arc::new(AtomicBool::new(false));
        let rel_clone = Arc::clone(&release_infer);
        let pool_stalled = Arc::new(LearnedInferencePool::with_test_backend(
            manifest.clone(),
            FrameQueueLimits {
                per_file_bytes: rgb_bytes,
                global_bytes: 4 * rgb_bytes,
            },
            Arc::new(move |_, n| {
                let deadline = Instant::now() + Duration::from_secs(3);
                while !rel_clone.load(Ordering::Acquire) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(15));
                }
                Ok(vec![1.0f32; n * 8])
            }),
        ));
        let mut pacer = ReadPacer::new(None, 0, long_dur);
        let mut gray_b = 0usize;
        let out_b = run_attempt_with_timeouts(
            &bins,
            &long_path,
            long_dur,
            long_meta.resolution.width,
            long_meta.resolution.height,
            &long_ts,
            Cancel::default(),
            false,
            false,
            None,
            &manifest,
            &pool_stalled,
            None,
            &mut pacer,
            AttemptTimeouts {
                budget_limit: Duration::from_secs(30),
                decode_stall: STALL_TIMEOUT,
                learned_stall: Duration::from_millis(150),
                watchdog_poll: Duration::from_millis(20),
            },
            None,
            None,
            &mut |_| {
                gray_b += 1;
                Ok(())
            },
        )
        .unwrap_or_else(|_| panic!("learned push stall must preserve pHash instead of TIMEOUT"));
        release_infer.store(true, Ordering::Release);
        assert!(
            gray_b >= 6,
            "all pHash gray frames of 18s video must be preserved, got {gray_b}"
        );
        assert!(
            matches!(out_b.learned, LearnedBranchOutcome::Stalled),
            "stalled learned branch must be marked Stalled (retryable), got {:?}",
            out_b.learned
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn nonzero_ffmpeg_exit_after_frames_marks_learned_failed_while_keeping_phash() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("valid.mp4");
        make_test_video(&bins, &video, false, false);

        // Wrapper binary that forwards to real FFmpeg (emitting valid NUT gray+RGB frames) and
        // then exits with status 1 to simulate a mid-file/tail FFmpeg failure after frames.
        #[cfg(windows)]
        let wrapper = {
            let p = dir.path().join("ffmpeg_nonzero.cmd");
            let body = format!(
                "@echo off\r\n\"{}\" %*\r\nexit /b 1\r\n",
                bins.ffmpeg().display()
            );
            std::fs::write(&p, body).unwrap();
            p
        };
        #[cfg(unix)]
        let wrapper = {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.path().join("ffmpeg_nonzero.sh");
            let body = format!(
                "#!/bin/sh\n\"{}\" \"$@\"\nexit 1\n",
                bins.ffmpeg().display()
            );
            std::fs::write(&p, body).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let wrapped_bins = FfmpegBinaries::new(wrapper, bins.ffprobe().to_path_buf());

        let meta =
            dupesift_parser::decode::probe_for_decode(&bins, &video, Cancel::default()).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let pool = fake_pool(8, Arc::clone(&calls));
        let mut manifest = ModelManifest::default_contract();
        manifest.output.dims = 8;

        let mut gray = 0usize;
        let out = decode_split_noref_streaming(
            &wrapped_bins,
            &video,
            meta.duration.unwrap().as_millis(),
            meta.resolution.width,
            meta.resolution.height,
            crate::DEFAULT_FALLBACK_DECODE_BUDGET,
            Cancel::default(),
            false,
            false,
            &manifest,
            &pool,
            None,
            None,
            &mut |_| {
                gray += 1;
                Ok(())
            },
        )
        .expect("non-zero exit after gray frames must still preserve pHash");

        assert!(gray >= 2 && out.gray_frames == gray);
        assert!(
            matches!(out.learned, LearnedBranchOutcome::FileFailed { .. }),
            "partial learned output from non-zero FFmpeg exit must not be stored Done: {:?}",
            out.learned
        );
        assert!(
            !out.hardware_failed,
            "a software decode that fails is not redone in software"
        );

        // The same failure on a hardware attempt (VAAPI `Failed to sync surface` partway
        // through) asks the caller to redo the whole file in software.
        let duration_ms = meta.duration.unwrap().as_millis();
        let timestamps =
            plan_uniform_timestamps(duration_ms, crate::DEFAULT_FALLBACK_DECODE_BUDGET);
        let mut pacer = ReadPacer::new(None, 0, duration_ms);
        let mut hw_gray = 0usize;
        // A display transform keeps frames off hardware surfaces, so any FFmpeg build decodes it.
        match run_attempt_with_timeouts(
            &wrapped_bins,
            &video,
            duration_ms,
            meta.resolution.width,
            meta.resolution.height,
            &timestamps,
            Cancel::default(),
            true,
            true,
            None,
            &manifest,
            &pool,
            None,
            &mut pacer,
            AttemptTimeouts::for_pool(&pool),
            None,
            None,
            &mut |_| {
                hw_gray += 1;
                Ok(())
            },
        ) {
            Ok(out) => {
                assert!(hw_gray >= 2 && out.gray_frames == hw_gray);
                assert!(
                    out.hardware_failed,
                    "hardware failure after frames must be reported"
                );
            }
            // This machine's hardware decoder refused the file before any frame: the pre-frame
            // software retry covers that case, not this one.
            Err(AttemptError::PreFrame { .. }) => {}
            Err(AttemptError::Fatal(error)) => panic!("unexpected fatal error: {error}"),
        }
    }

    #[test]
    fn hardware_failure_partway_continues_in_software_without_repeating_gray_frames() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        if hw_decode_args(false).is_none() {
            return; // No hardware route on this machine: nothing to fail.
        }
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("hw.mp4");
        make_test_video(&bins, &video, false, false);
        // Hardware runs exit 1 after FFmpeg finishes (every frame already sent); software runs
        // keep FFmpeg's status.
        #[cfg(windows)]
        let wrapper = {
            let p = dir.path().join("ffmpeg_hw_exit1.cmd");
            let body = format!(
                "@echo off\r\n\"{}\" %*\r\nset rc=%errorlevel%\r\necho %* | findstr /C:\"-hwaccel\" >nul\r\nif %errorlevel%==0 exit /b 1\r\nexit /b %rc%\r\n",
                bins.ffmpeg().display()
            );
            std::fs::write(&p, body).unwrap();
            p
        };
        #[cfg(unix)]
        let wrapper = {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.path().join("ffmpeg_hw_exit1.sh");
            let body = format!(
                "#!/bin/sh\n\"{}\" \"$@\"\nrc=$?\ncase \" $* \" in *\" -hwaccel \"*) exit 1 ;; esac\nexit $rc\n",
                bins.ffmpeg().display()
            );
            std::fs::write(&p, body).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let hw_exit1_bins = FfmpegBinaries::new(wrapper, bins.ffprobe().to_path_buf());
        let meta =
            dupesift_parser::decode::probe_for_decode(&bins, &video, Cancel::default()).unwrap();
        let mut manifest = ModelManifest::default_contract();
        manifest.output.dims = 8;
        let decode = |bins: &FfmpegBinaries, hwaccel: bool| {
            let pool = fake_pool(8, Arc::new(AtomicUsize::new(0)));
            let mut stamps = Vec::new();
            let out = decode_split_noref_streaming(
                bins,
                &video,
                meta.duration.unwrap().as_millis(),
                meta.resolution.width,
                meta.resolution.height,
                crate::DEFAULT_FALLBACK_DECODE_BUDGET,
                Cancel::default(),
                hwaccel,
                false,
                &manifest,
                &pool,
                None,
                None,
                &mut |f| {
                    stamps.push(f.timestamp_ms);
                    Ok(())
                },
            )
            .expect("decode");
            (out, stamps)
        };
        let (software, software_stamps) = decode(&bins, false);
        let (redone, redone_stamps) = decode(&hw_exit1_bins, true);
        assert!(software_stamps.len() >= 2);
        assert_eq!(
            redone_stamps, software_stamps,
            "each gray frame exactly once, in order"
        );
        assert_eq!(redone.gray_frames, software.gray_frames);
        assert!(!redone.hardware_failed);
        assert!(
            matches!(redone.learned, LearnedBranchOutcome::Done { .. }),
            "the software redo infers the whole file: {:?}",
            redone.learned
        );
    }

    #[test]
    fn panic_in_on_gray_unwinds_cleanly_without_hanging_scope() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("panic_target.mp4");
        make_test_video(&bins, &video, false, false);
        let meta =
            dupesift_parser::decode::probe_for_decode(&bins, &video, Cancel::default()).unwrap();
        let duration_ms = meta.duration.unwrap().as_millis();

        let (tx, rx) = mpsc::channel();
        let bins_c = bins.clone();
        let video_c = video.clone();
        std::thread::spawn(move || {
            let calls = Arc::new(AtomicUsize::new(0));
            let pool = fake_pool(8, calls);
            let mut manifest = ModelManifest::default_contract();
            manifest.output.dims = 8;
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = decode_split_noref_streaming(
                    &bins_c,
                    &video_c,
                    duration_ms,
                    meta.resolution.width,
                    meta.resolution.height,
                    crate::DEFAULT_FALLBACK_DECODE_BUDGET,
                    Cancel::default(),
                    false,
                    false,
                    &manifest,
                    &pool,
                    None,
                    None,
                    &mut |_| panic!("synthetic on_gray panic"),
                );
            }));
            let _ = tx.send(caught.is_err());
        });

        let panicked = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("panic in on_gray hung thread::scope");
        assert!(panicked);
    }

    #[test]
    fn demux_non_cancel_error_closes_consumer_promptly() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("cb_err.mp4");
        make_test_video(&bins, &video, false, false);
        let meta =
            dupesift_parser::decode::probe_for_decode(&bins, &video, Cancel::default()).unwrap();

        let calls = Arc::new(AtomicUsize::new(0));
        let pool = fake_pool(8, Arc::clone(&calls));
        let mut manifest = ModelManifest::default_contract();
        manifest.output.dims = 8;

        let err = decode_split_noref_streaming(
            &bins,
            &video,
            meta.duration.unwrap().as_millis(),
            meta.resolution.width,
            meta.resolution.height,
            crate::DEFAULT_FALLBACK_DECODE_BUDGET,
            Cancel::default(),
            false,
            false,
            &manifest,
            &pool,
            None,
            None,
            &mut |_| Err(Error::Decode("synthetic gray callback failure".into())),
        )
        .err()
        .expect("on_gray error must propagate");
        assert!(err.to_string().contains("synthetic gray callback failure"));
        assert_eq!(
            calls.load(Ordering::Relaxed),
            0,
            "consumer closed on demux error must not flush discarded frames"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn watchdog_budget_or_stall_kill_at_packet_boundary_is_fatal_timeout() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("boundary_stall.mp4");
        assert!(
            Command::new(bins.ffmpeg())
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=64x64:rate=10:duration=3",
                    "-c:v",
                    "mpeg4",
                    "-pix_fmt",
                    "yuv420p",
                    "-g",
                    "10",
                    "-y",
                ])
                .arg(&video)
                .status()
                .unwrap()
                .success()
        );

        // Wrapper emits valid NUT frames (landing cleanly on a packet boundary) and then stalls
        // with stdout open so the watchdog kills it on a boundary where NutDemuxer returns Ok(None).
        #[cfg(windows)]
        let wrapper = {
            let p = dir.path().join("ffmpeg_stall.cmd");
            let body = format!(
                "@echo off\r\n\"{}\" %*\r\nping -n 4 127.0.0.1 >nul 2>&1\r\n",
                bins.ffmpeg().display()
            );
            std::fs::write(&p, body).unwrap();
            p
        };
        #[cfg(unix)]
        let wrapper = {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.path().join("ffmpeg_stall.sh");
            let body = format!(
                // `sleep` keeps the inherited stdout pipe open (redirecting it to /dev/null closed
                // the pipe, so a fast ffmpeg reached EOF and the attempt succeeded on CI).
                "#!/bin/sh\n\"{}\" \"$@\"\nexec sleep 3 2>/dev/null\n",
                bins.ffmpeg().display()
            );
            std::fs::write(&p, body).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let wrapped_bins = FfmpegBinaries::new(wrapper, bins.ffprobe().to_path_buf());

        let meta =
            dupesift_parser::decode::probe_for_decode(&bins, &video, Cancel::default()).unwrap();
        let duration_ms = meta.duration.unwrap().as_millis();
        let timestamps =
            plan_uniform_timestamps(duration_ms, crate::DEFAULT_FALLBACK_DECODE_BUDGET);
        let mut manifest = ModelManifest::default_contract();
        manifest.output.dims = 8;

        for (label, timeouts) in [
            (
                "stalled",
                AttemptTimeouts {
                    budget_limit: Duration::from_secs(30),
                    decode_stall: Duration::from_millis(200),
                    learned_stall: STALL_TIMEOUT,
                    watchdog_poll: Duration::from_millis(20),
                },
            ),
            (
                "execution budget",
                // Room for cmd/sh + ffmpeg start-up under parallel test load (400ms ran out before
                // the first frame); still well under the wrapper's ~3s stall, so the kill lands there.
                AttemptTimeouts {
                    budget_limit: Duration::from_secs(2),
                    decode_stall: Duration::from_secs(30),
                    learned_stall: STALL_TIMEOUT,
                    watchdog_poll: Duration::from_millis(20),
                },
            ),
        ] {
            let calls = Arc::new(AtomicUsize::new(0));
            let pool = fake_pool(8, calls);
            let mut pacer = ReadPacer::new(None, 0, duration_ms);
            let mut gray = 0usize;
            let result = run_attempt_with_timeouts(
                &wrapped_bins,
                &video,
                duration_ms,
                meta.resolution.width,
                meta.resolution.height,
                &timestamps,
                Cancel::default(),
                false,
                false,
                None,
                &manifest,
                &pool,
                None,
                &mut pacer,
                timeouts,
                None,
                None,
                &mut |_| {
                    gray += 1;
                    Ok(())
                },
            );
            assert!(
                gray > 0,
                "case {label}: wrapper must emit >=1 gray frame before stalling at boundary"
            );
            match result {
                Err(AttemptError::Fatal(err)) => {
                    let msg = err.to_string();
                    assert!(
                        msg.contains(dupesift_parser::fallback::TIMEOUT_TOKEN)
                            && msg.contains(label),
                        "case {label}: expected TIMEOUT error mentioning {label}, got: {msg}"
                    );
                }
                Ok(out) => panic!(
                    "case {label}: boundary kill after {gray} gray frames must NOT succeed with truncated output (learned={:?})",
                    out.learned
                ),
                Err(AttemptError::PreFrame { error, .. }) => {
                    panic!("case {label}: expected Fatal TIMEOUT, got PreFrame({error})")
                }
            }
        }
    }

    #[test]
    fn four_k_concurrent_files_summed_rgb_capacity_stays_under_cap() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("uhd_4k.mp4");
        // 3840x2160 gray frame is ~7.9 MiB vs 256x256x3 RGB = 192 KiB (~42x ratio).
        assert!(
            Command::new(bins.ffmpeg())
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=blue:size=3840x2160:rate=2:duration=4",
                    "-c:v",
                    "mpeg4",
                    "-pix_fmt",
                    "yuv420p",
                    "-g",
                    "2",
                    "-y",
                ])
                .arg(&video)
                .status()
                .unwrap()
                .success()
        );
        let meta =
            dupesift_parser::decode::probe_for_decode(&bins, &video, Cancel::default()).unwrap();
        assert_eq!(meta.resolution.width, 3840);
        assert_eq!(meta.resolution.height, 2160);
        let duration_ms = meta.duration.unwrap().as_millis();

        let mut manifest = ModelManifest::default_contract();
        manifest.output.dims = 8;
        let rgb_bytes = manifest.input.rgb_frame_bytes();
        let cap_bytes = 3 * rgb_bytes;

        // Slow consumer keeps frames queued concurrently across 3 4K files.
        let pool = Arc::new(LearnedInferencePool::with_test_backend(
            manifest.clone(),
            FrameQueueLimits {
                per_file_bytes: 2 * rgb_bytes,
                global_bytes: cap_bytes,
            },
            Arc::new(|_, n| {
                std::thread::sleep(Duration::from_millis(80));
                Ok(vec![1.0f32; n * 8])
            }),
        ));

        let mut handles = Vec::new();
        for _ in 0..3 {
            let bins_c = bins.clone();
            let video_c = video.clone();
            let manifest_c = manifest.clone();
            let pool_c = Arc::clone(&pool);
            handles.push(std::thread::spawn(move || {
                let mut gray = 0usize;
                let out = decode_split_noref_streaming(
                    &bins_c,
                    &video_c,
                    duration_ms,
                    meta.resolution.width,
                    meta.resolution.height,
                    crate::DEFAULT_FALLBACK_DECODE_BUDGET,
                    Cancel::default(),
                    false,
                    false,
                    &manifest_c,
                    &pool_c,
                    None,
                    None,
                    &mut |_| {
                        gray += 1;
                        Ok(())
                    },
                )
                .expect("4K split-noref decode must succeed");
                assert!(gray >= 1);
                assert!(matches!(out.learned, LearnedBranchOutcome::Done { .. }));
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(pool.global_budget().used_bytes(), 0);
        assert!(
            pool.global_budget().peak_bytes() <= cap_bytes,
            "summed queued RGB capacity peak {} exceeded cap {} (1x 4K gray = {})",
            pool.global_budget().peak_bytes(),
            cap_bytes,
            3840 * 2160
        );
    }

    #[test]
    fn child_exit_deadline_records_stall() {
        #[cfg(windows)]
        let mut command = Command::new("ping");
        #[cfg(windows)]
        command.args(["-n", "16", "127.0.0.1"]);
        #[cfg(unix)]
        let mut command = Command::new("sleep");
        #[cfg(unix)]
        command.arg("15");
        let child = Mutex::new(command.stdout(Stdio::null()).spawn().unwrap());
        let reason = std::cell::Cell::new(None);
        let kill = |why| {
            reason.set(Some(why));
            child.lock().unwrap().kill().unwrap();
        };
        wait_child_without_holding_lock(
            &child,
            crate::throttle::decode_cancel(None, None),
            &kill,
            Duration::from_millis(1),
            Duration::from_millis(10),
        )
        .unwrap();
        assert_eq!(reason.get(), Some("stalled"));
    }

    #[test]
    fn stuck_child_after_stdout_eof_is_killed_promptly_on_cancel() {
        // Spawn a real child with stdout already closed (simulating post-EOF child that stays
        // alive without exiting).
        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("ping");
            c.args(["-n", "16", "127.0.0.1"]);
            c
        };
        #[cfg(unix)]
        let mut cmd = {
            let mut c = Command::new("sleep");
            c.arg("15");
            c
        };
        let child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn stuck-after-eof child");

        let child = Arc::new(Mutex::new(child));
        let killed_for = Arc::new(Mutex::new(None::<&'static str>));
        let control = Arc::new(ThrottleControl::default());
        let (done_tx, done_rx) = mpsc::channel();

        let child_w = Arc::clone(&child);
        let killed_w = Arc::clone(&killed_for);
        let control_w = Arc::clone(&control);
        let waiter = std::thread::spawn(move || {
            let kill = |reason: &'static str| {
                let mut why = killed_w.lock().unwrap_or_else(PoisonError::into_inner);
                if why.is_none() {
                    *why = Some(reason);
                }
                drop(why);
                let _ = child_w
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .kill();
            };
            let cancel = crate::throttle::decode_cancel(Some(control_w.as_ref()), None);
            let res = wait_child_without_holding_lock(
                &child_w,
                cancel,
                &kill,
                Duration::from_millis(15),
                Duration::from_secs(30),
            );
            let _ = done_tx.send(res.is_ok());
        });

        // Simulate the watchdog thread firing cancel and calling kill("cancelled") while the main
        // thread is waiting for the stuck child after EOF.
        std::thread::sleep(Duration::from_millis(80));
        control.set_indexing_enabled(false);
        let child_k = Arc::clone(&child);
        let killed_k = Arc::clone(&killed_for);
        let killer = std::thread::spawn(move || {
            let mut why = killed_k.lock().unwrap_or_else(PoisonError::into_inner);
            if why.is_none() {
                *why = Some("cancelled");
            }
            drop(why);
            let _ = child_k
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .kill();
        });

        let finished = done_rx.recv_timeout(Duration::from_secs(2));
        assert!(
            finished.is_ok(),
            "waiter held child mutex across wait(), deadlocking killer thread on cancel"
        );
        assert!(finished.unwrap());
        killer.join().unwrap();
        waiter.join().unwrap();
        assert_eq!(*killed_for.lock().unwrap(), Some("cancelled"));
    }

    #[test]
    fn replenishing_inference_thread_exceeding_stall_timeout_is_not_treated_as_hung() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("replenish_target.mp4");
        make_test_video(&bins, &video, false, false);
        let meta =
            dupesift_parser::decode::probe_for_decode(&bins, &video, Cancel::default()).unwrap();
        let duration_ms = meta.duration.unwrap().as_millis();

        let mut manifest = ModelManifest::default_contract();
        manifest.output.dims = 8;
        let build_calls = Arc::new(AtomicUsize::new(0));
        let builds_ref = Arc::clone(&build_calls);
        let pool = Arc::new(
            LearnedInferencePool::with_test_replenishing_onnx_pool(
                manifest.clone(),
                1,
                Arc::new(move || {
                    let id = builds_ref.fetch_add(1, Ordering::AcqRel) + 1;
                    if id == 1 {
                        Ok(Arc::new(|_, _| Err(Error::Cancelled)))
                    } else {
                        // Simulate slow ORT session creation (350 ms > 150 ms stall_timeout).
                        std::thread::sleep(Duration::from_millis(350));
                        Ok(Arc::new(|_, n| Ok(vec![0.5f32; n * 8])))
                    }
                }),
            )
            .with_test_stall_timeout(Duration::from_millis(150)),
        );

        let control = Arc::new(ThrottleControl::default());
        assert!(matches!(
            pool.prepare(Some(control.as_ref())),
            crate::precise::infer_pool::LearnedPrep::Ready(_)
        ));
        // Retire the sole slot so split_decode's inference thread performs session replenishment
        // inside `checkout_session`.
        assert!(matches!(
            pool.infer_batch(&[0.0; 4], 1, None, &|| false),
            Err(Error::Cancelled)
        ));

        let mut gray = 0usize;
        let out = decode_split_noref_streaming(
            &bins,
            &video,
            duration_ms,
            meta.resolution.width,
            meta.resolution.height,
            crate::DEFAULT_FALLBACK_DECODE_BUDGET,
            Cancel::default(),
            false,
            false,
            &manifest,
            &pool,
            Some(&control),
            None,
            &mut |_| {
                gray += 1;
                Ok(())
            },
        )
        .expect("split_decode must succeed while inference thread replenishes session");
        assert!(gray > 0);
        assert!(
            matches!(out.learned, LearnedBranchOutcome::Done { .. }),
            "slow session replenishment must not stall or detach learned branch, got {:?}",
            out.learned
        );
        assert_eq!(pool.detached_hung_thread_count(), 0);
        assert!(!pool.is_unavailable());
        assert!(control.precise_unavailable_reason().is_none());
        assert_eq!(build_calls.load(Ordering::Acquire), 2);
    }

    #[test]
    fn gray_frame_reuses_single_buffer_without_duplicate_allocation() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("single_gray_buf.mp4");
        make_test_video(&bins, &video, false, false);
        let meta =
            dupesift_parser::decode::probe_for_decode(&bins, &video, Cancel::default()).unwrap();
        let duration_ms = meta.duration.unwrap().as_millis();

        let calls = Arc::new(AtomicUsize::new(0));
        let pool = fake_pool(8, calls);
        let mut manifest = ModelManifest::default_contract();
        manifest.output.dims = 8;

        let mut ptrs = Vec::new();
        let out = decode_split_noref_streaming(
            &bins,
            &video,
            duration_ms,
            meta.resolution.width,
            meta.resolution.height,
            crate::DEFAULT_FALLBACK_DECODE_BUDGET,
            Cancel::default(),
            false,
            false,
            &manifest,
            &pool,
            None,
            None,
            &mut |frame| {
                ptrs.push(frame.pixels.as_ptr() as usize);
                Ok(())
            },
        )
        .expect("split_decode should succeed");

        assert!(
            out.gray_frames >= 3 && ptrs.len() == out.gray_frames,
            "expected >= 3 gray frames, got {}",
            ptrs.len()
        );
        let first_ptr = ptrs[0];
        assert!(
            ptrs.iter().all(|&p| p == first_ptr),
            "gray frames must reuse a single buffer allocation instead of swapping a duplicate \
             buffer; observed pointers: {ptrs:?}"
        );
    }

    #[test]
    fn split_decode_emits_dupesift_profile_breakdown_when_enabled() {
        use std::io::Write;
        use tracing_subscriber::layer::SubscriberExt;

        #[derive(Clone)]
        struct SharedBuf(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedBuf {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("profile_target.mp4");
        make_test_video(&bins, &video, true, false);
        let meta =
            dupesift_parser::decode::probe_for_decode(&bins, &video, Cancel::default()).unwrap();
        let duration_ms = meta.duration.unwrap().as_millis();

        let calls = Arc::new(AtomicUsize::new(0));
        let pool = fake_pool(8, calls);
        let mut manifest = ModelManifest::default_contract();
        manifest.output.dims = 8;

        let captured = Arc::new(Mutex::new(Vec::<u8>::new()));
        let captured_clone = Arc::clone(&captured);
        let filter = tracing_subscriber::EnvFilter::new("dupesift_profile=info");
        let layer = tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(move || SharedBuf(Arc::clone(&captured_clone)));
        let subscriber = tracing_subscriber::registry().with(filter).with(layer);

        let _guard = tracing::subscriber::set_default(subscriber);
        let out = decode_split_noref_streaming(
            &bins,
            &video,
            duration_ms,
            meta.resolution.width,
            meta.resolution.height,
            crate::DEFAULT_FALLBACK_DECODE_BUDGET,
            Cancel::default(),
            false,
            false,
            &manifest,
            &pool,
            None,
            Some(dir.path()),
            &mut |_| Ok(()),
        )
        .expect("split_decode with profiling enabled");
        assert!(out.gray_frames >= 3);

        let logs = String::from_utf8(
            captured
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        )
        .expect("utf8 logs");
        assert!(
            logs.contains("split-noref pipeline profile"),
            "missing split-noref profile event: {logs}"
        );
        for field in [
            "ffmpeg_read_wait_ms=",
            "nut_demux_ms=",
            "gray_callback_ms=",
            "queue_push_wait_ms=",
            "queue_pop_wait_ms=",
            "rgb_preprocess_ms=",
            "onnx_infer_ms=",
            "audio_finish_ms=",
            "batch_hist=",
        ] {
            assert!(
                logs.contains(field),
                "missing {field} in profile log: {logs}"
            );
        }
    }
}
