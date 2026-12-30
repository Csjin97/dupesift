use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use dupesift_core::types::Codec;
use dupesift_core::{Error, Result};

use super::binary::FfmpegBinaries;
use super::concurrency::DecodeConcurrency;
use super::timeout::{
    BATCH_DECODE_TIMEOUT_SECS, DECODE_FRAME_TIMEOUT_SECS, FfmpegExecutionBudget,
    file_execution_budget, run_with_timeout,
};
use crate::cancel::Cancel;
use crate::probe::{ContainerKind, container_kind_from_path};
use crate::sparse::GrayscaleFrame;

const END_OF_STREAM_BACKOFF_MS: u64 = 1_000;
/// FFmpeg 입력 디코더의 스레드 수. 필터·rawvideo 출력 스레드는 별도로 제한한다.
/// 디코드 중심의 동시 실행 예산 추정에 이 값을 쓴다(`dupesift-daemon` `set_decode_budget`).
pub const FFMPEG_VIDEO_DECODE_THREADS: usize = 2;
/// Upper bound for [`set_video_decode_threads`]. 4 was measured (3 HDD slots on 12 threads); more is
/// unmeasured.
pub const MAX_VIDEO_DECODE_THREADS: usize = 4;

/// Input decoder threads for the fingerprint decodes in this crate. The daemon raises it when fewer
/// decode processes than `budget / FFMPEG_VIDEO_DECODE_THREADS` can run (single-HDD lane), so idle
/// budget threads go to frame threading instead of staying unused.
static VIDEO_DECODE_THREADS: AtomicUsize = AtomicUsize::new(FFMPEG_VIDEO_DECODE_THREADS);

/// Sets the input decoder threads for decodes started afterwards, clamped to
/// `FFMPEG_VIDEO_DECODE_THREADS..=MAX_VIDEO_DECODE_THREADS`. Thread count does not change decoded
/// pixels.
pub fn set_video_decode_threads(threads: usize) {
    VIDEO_DECODE_THREADS.store(clamp_video_decode_threads(threads), Ordering::Relaxed);
}

fn clamp_video_decode_threads(threads: usize) -> usize {
    threads.clamp(FFMPEG_VIDEO_DECODE_THREADS, MAX_VIDEO_DECODE_THREADS)
}

/// Current input decoder threads ([`set_video_decode_threads`]).
#[must_use]
pub fn video_decode_threads() -> usize {
    VIDEO_DECODE_THREADS.load(Ordering::Relaxed)
}

macro_rules! reset_color_tags {
    () => {
        "setparams=color_primaries=unknown:color_trc=unknown"
    };
}
/// Filter step that clears the colour primaries and transfer tags before pixel-format conversion.
///
/// FFmpeg 9's swscale rejects frames whose primaries or transfer are tagged `reserved`
/// ("Unsupported input", error -129), so such files failed every decode path. The gray and RGB
/// output bytes do not depend on these two tags (checked for BT.709, BT.601, BT.470, BT.2020, PQ
/// and HLG), so clearing them changes nothing for valid files. Valid matrix tags affect pixels;
/// a reserved matrix is handled separately before the filter graph (see `matrix`).
pub const RESET_COLOR_TAGS: &str = reset_color_tags!();
/// Stream selector for the main video in every decode path. Capital `V` leaves out attached
/// pictures (cover art, thumbnails), so a file whose first video stream is a cover still decodes
/// the film; for files without such a stream it picks the same stream as `0:v:0`.
pub const MAIN_VIDEO_MAP: &str = "0:V:0";
/// Gray conversion used by every fingerprint decode path.
pub(crate) const GRAY_FILTER: &str = concat!(reset_color_tags!(), ",format=gray");

pub(crate) fn append_raw_gray_thread_limits(args: &mut Vec<OsString>) {
    // 입력의 -threads:v만으로는 필터·rawvideo 인코더의 자동 스레드 풀이 제한되지 않는다.
    for flag in ["-filter_threads", "1", "-threads:v", "1"] {
        args.push(flag.into());
    }
}

pub(crate) fn scrub_input_path(stderr: &str, path: &Path) -> String {
    let display = path.to_string_lossy();
    let mut scrubbed = stderr.replace(display.as_ref(), "<input>");
    let slashed = display.replace('\\', "/");
    if slashed != display.as_ref() {
        scrubbed = scrubbed.replace(&slashed, "<input>");
    }
    scrubbed
}

pub fn decode_frame_at(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamp_ms: u64,
    width: u32,
    height: u32,
) -> Result<GrayscaleFrame> {
    decode_frame_at_cancel(
        bins,
        path,
        timestamp_ms,
        width,
        height,
        Cancel::default(),
        false,
        None,
    )
}

/// hwaccel 디코드를 시도하고, 실패하면 같은 `cancel`로 소프트웨어 디코더에서 한 번 재시도한다.
/// `Cancelled`는 재시도하지 않는다. 실패하면 `hardware_failed`를 세워 같은 파일의 남은 표본이
/// 처음부터 소프트웨어로 가게 한다(표본마다 깨진 장치를 다시 열지 않도록).
#[allow(clippy::too_many_arguments)]
fn decode_frame_at_with_hwaccel_cancel(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamp_ms: u64,
    width: u32,
    height: u32,
    cancel: Cancel<'_>,
    execution_budget: Option<&FfmpegExecutionBudget>,
    hardware_failed: &AtomicBool,
) -> Result<GrayscaleFrame> {
    if hardware_failed.load(Ordering::Relaxed) {
        return decode_frame_at_cancel(
            bins,
            path,
            timestamp_ms,
            width,
            height,
            cancel,
            false,
            execution_budget,
        );
    }
    match decode_frame_at_cancel(
        bins,
        path,
        timestamp_ms,
        width,
        height,
        cancel,
        true,
        execution_budget,
    ) {
        Ok(frame) => Ok(frame),
        Err(Error::Cancelled) => Err(Error::Cancelled),
        Err(error) if error.to_string().contains(super::TIMEOUT_TOKEN) => Err(error),
        Err(hw_error) => {
            if !hardware_failed.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    error = %hw_error,
                    "hwaccel decode failed; retrying with software decoder for the rest of this file"
                );
                super::record_decode_fallback(super::DecodeFallback::HardwareToSoftware);
            }
            decode_frame_at_cancel(
                bins,
                path,
                timestamp_ms,
                width,
                height,
                cancel,
                false,
                execution_budget,
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_frame_at_cancel(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamp_ms: u64,
    width: u32,
    height: u32,
    cancel: Cancel<'_>,
    hwaccel: bool,
    execution_budget: Option<&FfmpegExecutionBudget>,
) -> Result<GrayscaleFrame> {
    if width == 0 || height == 0 {
        return Err(Error::Decode(
            "fallback decode: source has a zero dimension".into(),
        ));
    }
    if hwaccel {
        log_hardware_decode_device_once(bins);
    }
    let mut output = super::matrix::run_video(
        bins,
        path,
        decode_args(timestamp_ms, path, hwaccel),
        std::time::Duration::from_secs(DECODE_FRAME_TIMEOUT_SECS),
        cancel,
        "decode",
        execution_budget,
    )?;
    if !output.status.success() || output.stdout.is_empty() {
        tracing::warn!(
            timestamp_ms,
            hwaccel,
            status = %output.status,
            "ffmpeg fast seek returned error or no frame; retrying with accurate seek"
        );
        output = super::matrix::run_video(
            bins,
            path,
            accurate_decode_args(timestamp_ms, path, hwaccel),
            std::time::Duration::from_secs(DECODE_FRAME_TIMEOUT_SECS),
            cancel,
            "decode-accurate-seek",
            execution_budget,
        )?;
        if !output.status.success() {
            let stderr_raw = String::from_utf8_lossy(&output.stderr);
            let stderr_lossy = scrub_input_path(&stderr_raw, path);
            let trimmed = stderr_lossy.trim();
            let limit = 2000;
            let truncated = if trimmed.len() > limit {
                let skip_chars = trimmed.chars().count().saturating_sub(limit);
                let suffix: String = trimmed.chars().skip(skip_chars).collect();
                format!("... (truncated) ...\n{suffix}")
            } else {
                trimmed.to_owned()
            };
            return Err(Error::Decode(format!(
                "ffmpeg accurate-seek decode failed ({}): {}",
                output.status, truncated
            )));
        }
    }
    if output.stdout.is_empty()
        && !hwaccel
        && let Some(retry_timestamp_ms) = end_of_stream_retry_timestamp(timestamp_ms)
    {
        tracing::warn!(
            timestamp_ms,
            retry_timestamp_ms,
            "ffmpeg accurate seek returned no frame; retrying before the reported end"
        );
        output = super::matrix::run_video(
            bins,
            path,
            accurate_decode_args(retry_timestamp_ms, path, false),
            std::time::Duration::from_secs(DECODE_FRAME_TIMEOUT_SECS),
            cancel,
            "decode-before-reported-end",
            execution_budget,
        )?;
        if !output.status.success() {
            let stderr_raw = String::from_utf8_lossy(&output.stderr);
            let stderr_lossy = scrub_input_path(&stderr_raw, path);
            return Err(Error::Decode(format!(
                "ffmpeg end-backoff decode failed ({}): {}",
                output.status,
                stderr_lossy.trim()
            )));
        }
    }
    raw_gray_to_frame(output.stdout, width, height, timestamp_ms)
}

#[cfg(any(test, feature = "test-support"))]
pub fn decode_sparse(
    bins: &FfmpegBinaries,
    path: &Path,
    duration_ms: u64,
    width: u32,
    height: u32,
    budget: usize,
) -> Result<Vec<GrayscaleFrame>> {
    let timestamps = plan_fallback_timestamps(duration_ms, budget);
    let mut out = Vec::with_capacity(timestamps.len());
    for ts in timestamps {
        out.push(decode_frame_at(bins, path, ts, width, height)?);
    }
    Ok(out)
}

fn decode_grid<F>(
    timestamps: &[u64],
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
    decode: F,
) -> Result<Vec<GrayscaleFrame>>
where
    F: Fn(u64) -> Result<GrayscaleFrame> + Sync,
{
    if timestamps.is_empty() {
        return Ok(vec![]);
    }

    let n = timestamps.len();
    let cells: Vec<Mutex<Option<Result<GrayscaleFrame>>>> =
        (0..n).map(|_| Mutex::new(None)).collect();

    let counter = AtomicUsize::new(0);
    let abort = AtomicBool::new(false);

    let workers = n.min(conc.capacity()).max(1);

    let session = conc.new_session();

    std::thread::scope(|s| {
        for _ in 0..workers {
            let counter = &counter;
            let abort = &abort;
            let cells = &cells;
            let decode = &decode;
            let session = &session;

            s.spawn(move || {
                loop {
                    if abort.load(Ordering::Relaxed) {
                        break;
                    }
                    if cancel.fired() {
                        break;
                    }
                    let idx = counter.fetch_add(1, Ordering::Relaxed);
                    if idx >= timestamps.len() {
                        break;
                    }
                    let ts = timestamps[idx];
                    let Some(_permit) = conc.acquire_fair_cancellable(session, cancel) else {
                        break;
                    };
                    let result = decode(ts);
                    if result.is_err() {
                        abort.store(true, Ordering::Relaxed);
                    }
                    let mut cell = cells[idx]
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    *cell = Some(result);
                }
            });
        }
    });

    if cancel.fired() {
        return Err(Error::Cancelled);
    }

    let mut frames = Vec::with_capacity(n);
    for cell in &cells {
        match cell
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            Some(Ok(frame)) => frames.push(frame),
            Some(Err(err)) => {
                return Err(Error::Decode(err.to_string()));
            }
            None => {
                return Err(Error::Decode(
                    "decode_grid: worker did not fill expected cell".into(),
                ));
            }
        }
    }
    Ok(frames)
}

fn decode_windows_grid<F>(
    windows: &[&[u64]],
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
    decode: F,
) -> Result<Vec<GrayscaleFrame>>
where
    F: Fn(&[u64]) -> Result<Vec<GrayscaleFrame>> + Sync,
{
    if windows.is_empty() {
        return Ok(vec![]);
    }

    let n = windows.len();
    let cells: Vec<Mutex<Option<Result<Vec<GrayscaleFrame>>>>> =
        (0..n).map(|_| Mutex::new(None)).collect();

    let counter = AtomicUsize::new(0);
    let abort = AtomicBool::new(false);

    let workers = n.min(conc.capacity()).max(1);

    let session = conc.new_session();

    std::thread::scope(|s| {
        for _ in 0..workers {
            let counter = &counter;
            let abort = &abort;
            let cells = &cells;
            let decode = &decode;
            let session = &session;

            s.spawn(move || {
                loop {
                    if abort.load(Ordering::Relaxed) {
                        break;
                    }
                    if cancel.fired() {
                        break;
                    }
                    let idx = counter.fetch_add(1, Ordering::Relaxed);
                    if idx >= windows.len() {
                        break;
                    }
                    let window = windows[idx];
                    let Some(_permit) = conc.acquire_fair_cancellable(session, cancel) else {
                        break;
                    };
                    let result = decode(window);
                    if result.is_err() {
                        abort.store(true, Ordering::Relaxed);
                    }
                    let mut cell = cells[idx]
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    *cell = Some(result);
                }
            });
        }
    });

    if cancel.fired() {
        return Err(Error::Cancelled);
    }

    let mut frames = Vec::new();
    for cell in &cells {
        match cell
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            Some(Ok(window_frames)) => frames.extend(window_frames),
            Some(Err(err)) => {
                return Err(Error::Decode(err.to_string()));
            }
            None => {
                return Err(Error::Decode(
                    "decode_windows_grid: worker did not fill expected cell".into(),
                ));
            }
        }
    }
    Ok(frames)
}

const GRID_INTERVAL_MS: u64 = dupesift_core::UNIFORM_SAMPLE_GRID_MS;

const BATCH_MAX_FRAME_PX: u64 = 1920 * 1080;

fn use_batch_path(
    container: &ContainerKind,
    codec: &Codec,
    fps_x1000: Option<u32>,
    has_b_frames: Option<bool>,
    frame_px: u64,
) -> bool {
    if matches!(container, ContainerKind::Mkv | ContainerKind::WebM) {
        return false;
    }
    let codec_batch_safe = match codec {
        Codec::Av1 | Codec::Vp9 => true,
        Codec::H264 | Codec::H265 => has_b_frames == Some(false),
        _ => false,
    };
    if !codec_batch_safe {
        return false;
    }
    if frame_px >= BATCH_MAX_FRAME_PX {
        return false;
    }
    match fps_x1000 {
        Some(fps) if fps > 0 => {
            let interval_ms = (1_000_000 + u64::from(fps) / 2) / u64::from(fps);
            interval_ms < GRID_INTERVAL_MS
        }
        _ => false,
    }
}

// Only the Windows hwaccel-retry tests call this; Linux clippy failed on it as dead code.
#[cfg(all(test, windows))]
#[allow(clippy::too_many_arguments)]
fn fan_out_timestamps(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamps: &[u64],
    width: u32,
    height: u32,
    codec: &Codec,
    fps_x1000: Option<u32>,
    has_b_frames: Option<bool>,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
    hwaccel: bool,
) -> Result<Vec<GrayscaleFrame>> {
    let execution_budget = FfmpegExecutionBudget::new(file_execution_budget());
    fan_out_timestamps_budgeted(
        bins,
        path,
        timestamps,
        width,
        height,
        codec,
        fps_x1000,
        has_b_frames,
        conc,
        cancel,
        hwaccel,
        &execution_budget,
        &AtomicBool::new(false),
    )
}

#[allow(clippy::too_many_arguments)]
fn fan_out_timestamps_budgeted(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamps: &[u64],
    width: u32,
    height: u32,
    codec: &Codec,
    fps_x1000: Option<u32>,
    has_b_frames: Option<bool>,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
    hwaccel: bool,
    execution_budget: &FfmpegExecutionBudget,
    // One per file: after the first hardware failure the rest of the file starts in software.
    hardware_failed: &AtomicBool,
) -> Result<Vec<GrayscaleFrame>> {
    let frame_px = u64::from(width) * u64::from(height);
    let container = container_kind_from_path(path);
    if use_batch_path(&container, codec, fps_x1000, has_b_frames, frame_px) {
        let windows = plan_windows(timestamps);
        decode_windows_grid(&windows, conc, cancel, |window| {
            decode_window_batch_inner(
                bins,
                path,
                window,
                width,
                height,
                cancel,
                hwaccel && !hardware_failed.load(Ordering::Relaxed),
                Some(execution_budget),
                hardware_failed,
            )
        })
    } else if hwaccel {
        decode_grid(timestamps, conc, cancel, |ts| {
            decode_frame_at_with_hwaccel_cancel(
                bins,
                path,
                ts,
                width,
                height,
                cancel,
                Some(execution_budget),
                hardware_failed,
            )
        })
    } else {
        decode_grid(timestamps, conc, cancel, |ts| {
            decode_frame_at_cancel(
                bins,
                path,
                ts,
                width,
                height,
                cancel,
                false,
                Some(execution_budget),
            )
        })
    }
}

const STREAM_CHUNK_WAVES: usize = 2;

fn stream_chunk_len(capacity: usize) -> usize {
    capacity.max(1).saturating_mul(STREAM_CHUNK_WAVES)
}

#[allow(clippy::too_many_arguments)]
pub fn decode_timestamp_grid<F>(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamps: &[u64],
    width: u32,
    height: u32,
    codec: &Codec,
    fps_x1000: Option<u32>,
    has_b_frames: Option<bool>,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
    hwaccel: bool,
    on_frame: F,
) -> Result<()>
where
    F: FnMut(&GrayscaleFrame) -> Result<()>,
{
    decode_timestamp_grid_within(
        bins,
        path,
        timestamps,
        width,
        height,
        codec,
        fps_x1000,
        has_b_frames,
        conc,
        cancel,
        hwaccel,
        file_execution_budget(),
        on_frame,
    )
}

/// [`decode_timestamp_grid`] with an explicit FFmpeg time limit: what is left of the file's
/// budget after an earlier attempt on the same file.
#[allow(clippy::too_many_arguments)]
fn decode_timestamp_grid_within<F>(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamps: &[u64],
    width: u32,
    height: u32,
    codec: &Codec,
    fps_x1000: Option<u32>,
    has_b_frames: Option<bool>,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
    hwaccel: bool,
    budget_limit: std::time::Duration,
    on_frame: F,
) -> Result<()>
where
    F: FnMut(&GrayscaleFrame) -> Result<()>,
{
    let chunk = stream_chunk_len(conc.capacity());
    let execution_budget = FfmpegExecutionBudget::new(budget_limit);
    let hardware_failed = AtomicBool::new(false);
    stream_decoded_chunks(
        timestamps,
        chunk,
        cancel,
        |chunk_points| {
            fan_out_timestamps_budgeted(
                bins,
                path,
                chunk_points,
                width,
                height,
                codec,
                fps_x1000,
                has_b_frames,
                conc,
                cancel,
                hwaccel,
                &execution_budget,
                &hardware_failed,
            )
        },
        on_frame,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn decode_sparse_strided_with_streaming<F>(
    bins: &FfmpegBinaries,
    path: &Path,
    duration_ms: u64,
    width: u32,
    height: u32,
    cap: usize,
    codec: &Codec,
    fps_x1000: Option<u32>,
    has_b_frames: Option<bool>,
    display_rotation_degrees: Option<i16>,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
    hwaccel: bool,
    mut on_frame: F,
) -> Result<()>
where
    F: FnMut(&GrayscaleFrame) -> Result<()>,
{
    // One time limit for the whole file: the grid fallback gets what the stream left.
    let clock = super::FileBudgetClock::for_file();
    let uniform_result = {
        let session = conc.new_session();
        let Some(_permit) = conc.acquire_fair_cancellable(&session, cancel) else {
            return Err(Error::Cancelled);
        };
        super::uniform_stream::decode_uniform_streaming(
            bins,
            path,
            duration_ms,
            width,
            height,
            cap,
            cancel,
            hwaccel,
            display_rotation_degrees.is_some(),
            &clock,
            &mut on_frame,
        )
    };
    match uniform_result {
        Ok(count) if count > 0 => return Ok(()),
        Ok(_) => {}
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        Err(error)
            if error.to_string().contains(super::TIMEOUT_TOKEN)
                || error
                    .to_string()
                    .contains(super::uniform_stream::PARTIAL_STREAM_TOKEN) =>
        {
            return Err(error);
        }
        Err(error) => {
            tracing::warn!(%error, "uniform FFmpeg stream failed; using timestamp fallback");
            super::record_decode_fallback(super::DecodeFallback::TimestampGrid);
        }
    }

    let timestamps = plan_fallback_timestamps_strided(duration_ms, cap);
    decode_timestamp_grid_within(
        bins,
        path,
        &timestamps,
        width,
        height,
        codec,
        fps_x1000,
        has_b_frames,
        conc,
        cancel,
        hwaccel,
        clock.remaining(),
        on_frame,
    )
}

fn stream_decoded_chunks<T, D, F>(
    timestamps: &[u64],
    chunk_len: usize,
    cancel: Cancel<'_>,
    mut decode_chunk: D,
    mut on_frame: F,
) -> Result<()>
where
    D: FnMut(&[u64]) -> Result<Vec<T>>,
    F: FnMut(&T) -> Result<()>,
{
    for chunk_points in timestamps.chunks(chunk_len.max(1)) {
        if cancel.fired() {
            return Err(Error::Cancelled);
        }
        let frames = decode_chunk(chunk_points)?;
        for frame in &frames {
            on_frame(frame)?;
        }
    }
    Ok(())
}

#[must_use]
pub fn fallback_spawn_plan(
    container: &ContainerKind,
    duration_ms: u64,
    budget: usize,
    codec: &Codec,
    fps_x1000: Option<u32>,
    has_b_frames: Option<bool>,
    frame_px: u64,
) -> (usize, usize) {
    let timestamps = plan_fallback_timestamps(duration_ms, budget);
    let points = timestamps.len();
    let spawns = if use_batch_path(container, codec, fps_x1000, has_b_frames, frame_px) {
        plan_windows(&timestamps).len()
    } else {
        points
    };
    (points, spawns)
}

/// Device chosen in the Options screen (`DaemonSettings::hwaccel_device`); `None` means automatic.
#[cfg(not(any(test, feature = "test-support")))]
static SELECTED_DEVICE: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

// Test builds run many daemons in parallel threads of one process; every daemon start applies its
// settings, so a process-wide device let one test clear another's choice mid-test (CI 2026-12-22).
// As with `thumbnails::set_hwaccel_enabled`, each test thread keeps its own value.
#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static SELECTED_DEVICE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Sets the Options-screen hardware decode device. Takes effect for decodes started afterwards.
pub fn set_hwaccel_device(device: Option<String>) {
    let device = device.filter(|d| !d.trim().is_empty());
    #[cfg(not(any(test, feature = "test-support")))]
    {
        *SELECTED_DEVICE
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = device;
    }
    #[cfg(any(test, feature = "test-support"))]
    SELECTED_DEVICE.with(|slot| *slot.borrow_mut() = device);
}

fn selected_device() -> Option<String> {
    #[cfg(not(any(test, feature = "test-support")))]
    {
        SELECTED_DEVICE
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
    #[cfg(any(test, feature = "test-support"))]
    SELECTED_DEVICE.with(|slot| slot.borrow().clone())
}

/// `DUPESIFT_HWACCEL_DEVICE` (Docker/headless) wins over the Options choice, which wins over automatic.
fn effective_device(env: Option<String>, selected: Option<String>) -> Option<String> {
    env.filter(|d| !d.trim().is_empty()).or(selected)
}

/// Hardware decode input arguments shared by every FFmpeg decode path. The API is named per platform
/// because `-hwaccel auto` was reported to stall without an error. The device comes from
/// `DUPESIFT_HWACCEL_DEVICE`, then the Options choice ([`set_hwaccel_device`]): a DRM render node on Linux
/// (default `/dev/dri/renderD128` when present; the VAAPI driver is chosen by libva unless
/// `LIBVA_DRIVER_NAME` is set) or a D3D11 adapter index on Windows (default: the system default adapter).
/// `None` means no hardware path, so callers decode in software.
#[must_use]
pub fn hwaccel_input_args() -> Option<Vec<String>> {
    hwaccel_args_for(effective_device(
        std::env::var("DUPESIFT_HWACCEL_DEVICE").ok(),
        selected_device(),
    ))
}

#[allow(clippy::unnecessary_wraps)]
fn hwaccel_args_for(device: Option<String>) -> Option<Vec<String>> {
    #[cfg(windows)]
    {
        let mut args = vec!["-hwaccel".to_owned(), "d3d11va".to_owned()];
        if let Some(device) = device {
            args.push("-hwaccel_device".to_owned());
            args.push(device);
        }
        Some(args)
    }
    #[cfg(target_os = "linux")]
    {
        let device = device.or_else(|| {
            Path::new("/dev/dri/renderD128")
                .exists()
                .then(|| "/dev/dri/renderD128".to_owned())
        })?;
        Some(vec![
            "-hwaccel".to_owned(),
            "vaapi".to_owned(),
            "-hwaccel_device".to_owned(),
            device,
        ])
    }
    #[cfg(target_os = "macos")]
    {
        let _ = device;
        Some(vec!["-hwaccel".to_owned(), "videotoolbox".to_owned()])
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = device;
        None
    }
}

/// Logs, off the decode thread, which device hardware decode will use: FFmpeg's own description of the
/// D3D11 adapter or VAAPI driver for the arguments `hwaccel_input_args` builds. Logs once per distinct
/// argument set, so a device changed in the Options screen is logged again at its first decode.
pub fn log_hardware_decode_device_once(bins: &FfmpegBinaries) {
    static LOGGED: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);
    static NO_DEVICE_LOGGED: AtomicBool = AtomicBool::new(false);
    let Some(args) = hwaccel_input_args() else {
        // Linux automatic choice found no default render node (e.g. a container started without
        // /dev/dri, or with only renderD129): say so once instead of silently decoding in software.
        if !NO_DEVICE_LOGGED.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                default_device = "/dev/dri/renderD128",
                "hardware decode is on but no render device was found; decoding in software. \
                 Pass the render node into the container, or pick a device in Options or with \
                 DUPESIFT_HWACCEL_DEVICE"
            );
        }
        return;
    };
    {
        let mut logged = LOGGED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if logged.as_ref() == Some(&args) {
            return;
        }
        *logged = Some(args.clone());
    }
    let bins = bins.clone();
    let _ = std::thread::Builder::new()
        .name("hwaccel-device-probe".into())
        .spawn(move || log_hardware_decode_device(&bins, &args));
}

fn log_hardware_decode_device(bins: &FfmpegBinaries, args: &[String]) {
    let kind = args.get(1).map_or("", String::as_str);
    let device = args
        .iter()
        .position(|a| a == "-hwaccel_device")
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
        // FFmpeg describes the default D3D11 adapter only when index 0 is explicit.
        .or_else(|| (kind == "d3d11va").then_some("0"));
    let (init, result) = probe_hardware_device(bins, kind, device);
    match result {
        Ok(device) => tracing::info!(init = %init, device = %device, "hardware decode device"),
        Err(reason) => tracing::warn!(
            init = %init,
            reason = %reason,
            "hardware decode device probe failed; actual decode will still be attempted"
        ),
    }
}

/// Opens one hardware device with FFmpeg and returns its `-init_hw_device` spec and its description or
/// the failure reason. Bound both device enumeration and the background diagnostic.
fn probe_hardware_device(
    bins: &FfmpegBinaries,
    kind: &str,
    device: Option<&str>,
) -> (String, std::result::Result<String, String>) {
    let init = device.map_or_else(|| format!("{kind}=hw"), |d| format!("{kind}=hw:{d}"));
    let mut cmd = Command::new(bins.ffmpeg());
    cmd.args([
        "-hide_banner",
        "-nostdin",
        "-v",
        "verbose",
        "-init_hw_device",
    ])
    .arg(&init)
    .args([
        "-f",
        "lavfi",
        "-i",
        "nullsrc=s=64x64:d=0.1",
        "-frames:v",
        "1",
        "-f",
        "null",
        "-",
    ]);
    let output = run_with_timeout(&mut cmd, DEVICE_PROBE_TIMEOUT, "hwaccel-device-probe");
    let result = match output {
        Ok(output) => hardware_device_probe_result(
            output.status.success(),
            &String::from_utf8_lossy(&output.stderr),
        ),
        Err(error) => Err(format!("could not run FFmpeg: {error}")),
    };
    (init, result)
}

/// A hardware decode device the Options screen can offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HwDecodeDevice {
    /// Value for `DUPESIFT_HWACCEL_DEVICE` and the Options setting: a D3D11 adapter index or a render node.
    pub id: String,
    /// Short name from FFmpeg's description, or the id when FFmpeg gives none.
    pub label: String,
    pub available: bool,
    /// Why an unavailable device cannot be used (e.g. no VAAPI driver for an NVIDIA render node).
    pub reason: Option<String>,
}

const DEVICE_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
#[cfg(windows)]
const MAX_D3D11_ADAPTERS: usize = 8;

/// Lists hardware decode devices by opening each one with FFmpeg, every probe time-bounded. Windows probes
/// D3D11 adapters 0..8 and lists those that open (see [`d3d11_devices`]);
/// Linux probes every `/dev/dri/renderD*` node and keeps failures as unavailable entries.
#[must_use]
pub fn list_hardware_decode_devices(bins: &FfmpegBinaries) -> Vec<HwDecodeDevice> {
    #[cfg(windows)]
    {
        let probes = (0..MAX_D3D11_ADAPTERS).map(|index| {
            let id = index.to_string();
            let (_, result) = probe_hardware_device(bins, "d3d11va", Some(&id));
            (id, result)
        });
        d3d11_devices(probes)
    }
    #[cfg(target_os = "linux")]
    {
        let mut nodes: Vec<String> = std::fs::read_dir("/dev/dri")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("renderD"))
            .map(|e| e.path().to_string_lossy().into_owned())
            .collect();
        nodes.sort();
        nodes
            .into_iter()
            .map(|node| {
                let (_, result) = probe_hardware_device(bins, "vaapi", Some(&node));
                device_entry(node, result)
            })
            .collect()
    }
    #[cfg(target_os = "macos")]
    {
        let _ = bins;
        vec![HwDecodeDevice {
            id: String::new(),
            label: "VideoToolbox".to_owned(),
            available: true,
            reason: None,
        }]
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = bins;
        Vec::new()
    }
}

/// D3D11 adapters that opened. An index that fails may be a missing adapter or a broken one, so it is
/// skipped rather than ending the list (adapter 0 failing must not hide a working adapter 1). When none
/// opens, adapter 0's failure is kept so the screen can explain why nothing is selectable.
#[cfg_attr(not(windows), allow(dead_code))]
fn d3d11_devices(
    probes: impl IntoIterator<Item = (String, std::result::Result<String, String>)>,
) -> Vec<HwDecodeDevice> {
    let mut first_failure = None;
    let mut out = Vec::new();
    for (id, result) in probes {
        match result {
            Ok(description) => out.push(device_entry(id, Ok(description))),
            Err(reason) => {
                first_failure.get_or_insert((id, reason));
            }
        }
    }
    if out.is_empty()
        && let Some((id, reason)) = first_failure
    {
        out.push(device_entry(id, Err(reason)));
    }
    out
}

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn device_entry(id: String, result: std::result::Result<String, String>) -> HwDecodeDevice {
    match result {
        Ok(description) => HwDecodeDevice {
            label: device_label(&description).unwrap_or_else(|| id.clone()),
            id,
            available: true,
            reason: None,
        },
        Err(reason) => HwDecodeDevice {
            label: id.clone(),
            id,
            available: false,
            reason: Some(reason),
        },
    }
}

/// Short device name from FFmpeg's probe description: `AMD Radeon(TM) Graphics` from
/// `Using device 1002:1638 (AMD Radeon(TM) Graphics).`, or the driver from a `VAAPI driver: ...` line.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn device_label(description: &str) -> Option<String> {
    let first = description.split(" | ").next()?;
    if let Some((_, rest)) = first.split_once("Using device ")
        && let Some((_, name)) = rest.split_once('(')
        && let Some(end) = name.rfind(')')
    {
        return Some(name[..end].to_owned());
    }
    first
        .split_once("VAAPI driver: ")
        .map(|(_, driver)| driver.trim().trim_end_matches('.').to_owned())
}

fn hardware_device_probe_result(
    success: bool,
    stderr: &str,
) -> std::result::Result<String, String> {
    if !success {
        return Err(stderr
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_owned());
    }
    let described: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| {
            l.contains("Using device")
                || l.contains("VAAPI driver")
                || l.contains("Initialised VAAPI")
        })
        .collect();
    if described.is_empty() {
        Ok("available; FFmpeg did not report a device description".to_owned())
    } else {
        Ok(described.join(" | "))
    }
}

pub(crate) fn append_hwaccel_args(args: &mut Vec<OsString>) {
    if let Some(hw) = hwaccel_input_args() {
        args.extend(hw.into_iter().map(OsString::from));
    }
}

fn single_frame_decode_args(
    timestamp_ms: u64,
    path: &Path,
    hwaccel: bool,
    accurate_seek: bool,
) -> Vec<OsString> {
    let capacity = if hwaccel { 28 } else { 24 };
    let mut args: Vec<OsString> = Vec::with_capacity(capacity);
    for flag in [
        "-v",
        "error",
        "-hide_banner",
        "-nostdin",
        "-max_error_rate",
        "1.0",
    ] {
        args.push(flag.into());
    }
    if hwaccel {
        append_hwaccel_args(&mut args);
    }
    args.push("-threads:v".into());
    args.push(video_decode_threads().to_string().into());
    if !accurate_seek {
        args.push("-ss".into());
        args.push(format_seconds(timestamp_ms).into());
    }
    args.push("-i".into());
    args.push(path.as_os_str().to_owned());
    if accurate_seek {
        args.push("-ss".into());
        args.push(format_seconds(timestamp_ms).into());
    }
    args.push("-map".into());
    args.push(MAIN_VIDEO_MAP.into());
    append_raw_gray_thread_limits(&mut args);
    for flag in [
        "-frames:v",
        "1",
        "-an",
        "-vf",
        GRAY_FILTER,
        "-f",
        "rawvideo",
        "-pix_fmt",
        "gray",
        "-",
    ] {
        args.push(flag.into());
    }
    args
}

fn decode_args(timestamp_ms: u64, path: &Path, hwaccel: bool) -> Vec<OsString> {
    single_frame_decode_args(timestamp_ms, path, hwaccel, false)
}

fn accurate_decode_args(timestamp_ms: u64, path: &Path, hwaccel: bool) -> Vec<OsString> {
    single_frame_decode_args(timestamp_ms, path, hwaccel, true)
}

fn end_of_stream_retry_timestamp(timestamp_ms: u64) -> Option<u64> {
    (timestamp_ms > 0).then(|| timestamp_ms.saturating_sub(END_OF_STREAM_BACKOFF_MS))
}

#[must_use]
pub fn thumb_decode_args(timestamp_ms: u64, path: &Path, hwaccel: bool) -> Vec<OsString> {
    single_frame_decode_args(timestamp_ms, path, hwaccel, false)
}

pub fn decode_thumb_frame_at(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamp_ms: u64,
    width: u32,
    height: u32,
    hwaccel: bool,
) -> Result<GrayscaleFrame> {
    decode_thumb_frame_at_cancel(
        bins,
        path,
        timestamp_ms,
        width,
        height,
        hwaccel,
        Cancel::default(),
    )
}

pub fn decode_thumb_frame_at_cancel(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamp_ms: u64,
    width: u32,
    height: u32,
    hwaccel: bool,
    cancel: Cancel<'_>,
) -> Result<GrayscaleFrame> {
    decode_thumb_frame_budgeted(
        bins,
        path,
        timestamp_ms,
        width,
        height,
        hwaccel,
        cancel,
        &FfmpegExecutionBudget::new(file_execution_budget()),
    )
}

pub fn decode_thumb_with_fallback(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamp_ms: u64,
    width: u32,
    height: u32,
    hwaccel: bool,
    cancel: Cancel<'_>,
) -> Result<GrayscaleFrame> {
    let budget = FfmpegExecutionBudget::new(file_execution_budget());
    let decode = |hardware| {
        decode_thumb_frame_budgeted(
            bins,
            path,
            timestamp_ms,
            width,
            height,
            hardware,
            cancel,
            &budget,
        )
    };
    match decode(hwaccel) {
        Err(error) if hwaccel && super::can_retry_decode(&error) => {
            tracing::warn!(%error, "hardware thumbnail decode failed; retrying in software");
            decode(false)
        }
        result => result,
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_thumb_frame_budgeted(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamp_ms: u64,
    width: u32,
    height: u32,
    hwaccel: bool,
    cancel: Cancel<'_>,
    budget: &FfmpegExecutionBudget,
) -> Result<GrayscaleFrame> {
    if width == 0 || height == 0 {
        return Err(Error::Decode(
            "thumb decode: source has a zero dimension".into(),
        ));
    }
    if hwaccel {
        log_hardware_decode_device_once(bins);
    }
    let mut output = super::matrix::run_video(
        bins,
        path,
        thumb_decode_args(timestamp_ms, path, hwaccel),
        std::time::Duration::from_secs(DECODE_FRAME_TIMEOUT_SECS),
        cancel,
        "thumb",
        Some(budget),
    )?;
    if !output.status.success() || output.stdout.is_empty() {
        tracing::warn!(
            timestamp_ms,
            hwaccel,
            status = %output.status,
            "thumbnail fast seek failed; retrying accurate seek"
        );
        output = super::matrix::run_video(
            bins,
            path,
            accurate_decode_args(timestamp_ms, path, hwaccel),
            std::time::Duration::from_secs(DECODE_FRAME_TIMEOUT_SECS),
            cancel,
            "thumb-accurate-seek",
            Some(budget),
        )?;
        if !output.status.success() {
            let stderr_raw = String::from_utf8_lossy(&output.stderr);
            let stderr_lossy = scrub_input_path(&stderr_raw, path);
            let trimmed = stderr_lossy.trim();
            let limit = 2000;
            let truncated = if trimmed.len() > limit {
                let skip_chars = trimmed.chars().count().saturating_sub(limit);
                let suffix: String = trimmed.chars().skip(skip_chars).collect();
                format!("... (truncated) ...\n{suffix}")
            } else {
                trimmed.to_owned()
            };
            return Err(Error::Decode(format!(
                "ffmpeg accurate-seek thumb decode failed ({}): {}",
                output.status, truncated
            )));
        }
    }
    if output.stdout.is_empty()
        && !hwaccel
        && let Some(retry_timestamp_ms) = end_of_stream_retry_timestamp(timestamp_ms)
    {
        tracing::warn!(
            timestamp_ms,
            retry_timestamp_ms,
            "thumbnail accurate seek empty; retrying near end"
        );
        output = super::matrix::run_video(
            bins,
            path,
            accurate_decode_args(retry_timestamp_ms, path, false),
            std::time::Duration::from_secs(DECODE_FRAME_TIMEOUT_SECS),
            cancel,
            "thumb-before-reported-end",
            Some(budget),
        )?;
        if !output.status.success() {
            let stderr_raw = String::from_utf8_lossy(&output.stderr);
            let stderr_lossy = scrub_input_path(&stderr_raw, path);
            return Err(Error::Decode(format!(
                "ffmpeg end-backoff thumb decode failed ({}): {}",
                output.status,
                stderr_lossy.trim()
            )));
        }
    }
    raw_gray_to_frame(output.stdout, width, height, timestamp_ms)
}

const WINDOW_TO_PAD_MS: u64 = 200;

const WINDOW_SPAN_MS: u64 = 10_000;

const WINDOW_MAX_POINTS: usize = 8;

fn batch_window_decode_args(window_pts_ms: &[u64], path: &Path, hwaccel: bool) -> Vec<OsString> {
    if window_pts_ms.is_empty() {
        return Vec::new();
    }
    let start = window_pts_ms[0];
    let last = *window_pts_ms.last().expect("non-empty");

    let mut select = String::from("eq(n,0)");
    for &pt in &window_pts_ms[1..] {
        let sec = format_seconds(pt);
        write!(select, "+gte(t,{sec})*lt(prev_t,{sec})").expect("write to String is infallible");
    }
    let vf = format!("select='{select}',{GRAY_FILTER}");

    let capacity = if hwaccel { 29 } else { 27 };
    let mut args: Vec<OsString> = Vec::with_capacity(capacity);
    for flag in [
        "-v",
        "error",
        "-hide_banner",
        "-nostdin",
        // `-copyts` keeps source timestamps so `select` can compare against grid times, but
        // those include the file's start offset while `-ss` and the grid are relative to the
        // start: `-start_at_zero` removes the offset (no change for files that start at 0).
        "-copyts",
        "-start_at_zero",
        "-max_error_rate",
        "1.0",
    ] {
        args.push(flag.into());
    }
    if hwaccel {
        append_hwaccel_args(&mut args);
    }
    args.push("-threads:v".into());
    args.push(video_decode_threads().to_string().into());
    args.push("-ss".into());
    args.push(format_seconds(start).into());
    args.push("-i".into());
    args.push(path.as_os_str().to_owned());
    args.push("-map".into());
    args.push(MAIN_VIDEO_MAP.into());
    append_raw_gray_thread_limits(&mut args);
    args.push("-to".into());
    args.push(format_seconds(last + WINDOW_TO_PAD_MS).into());
    args.push("-an".into());
    args.push("-vf".into());
    args.push(vf.into());
    for flag in ["-vsync", "0", "-f", "rawvideo", "-pix_fmt", "gray", "-"] {
        args.push(flag.into());
    }
    args
}

fn plan_windows(timestamps: &[u64]) -> Vec<&[u64]> {
    let mut windows = Vec::new();
    let mut start = 0usize;
    let n = timestamps.len();
    while start < n {
        let window_start_ts = timestamps[start];
        let mut end = start + 1;
        while end < n
            && (end - start) < WINDOW_MAX_POINTS
            && timestamps[end].saturating_sub(window_start_ts) <= WINDOW_SPAN_MS
        {
            end += 1;
        }
        windows.push(&timestamps[start..end]);
        start = end;
    }
    windows
}

#[cfg(test)]
pub(crate) fn decode_window_batch(
    bins: &FfmpegBinaries,
    path: &Path,
    window_pts_ms: &[u64],
    width: u32,
    height: u32,
    cancel: Cancel<'_>,
    hwaccel: bool,
) -> Result<Vec<GrayscaleFrame>> {
    decode_window_batch_inner(
        bins,
        path,
        window_pts_ms,
        width,
        height,
        cancel,
        hwaccel,
        None,
        &AtomicBool::new(false),
    )
}

// decode_window_batch의 기존 본문을 분리한 헬퍼 — hwaccel 배치가 실패하면
// 재귀 없이 소프트웨어(hwaccel=false)로 한 번만 재시도할 수 있게 한다.
#[allow(clippy::too_many_arguments)]
fn decode_window_batch_inner(
    bins: &FfmpegBinaries,
    path: &Path,
    window_pts_ms: &[u64],
    width: u32,
    height: u32,
    cancel: Cancel<'_>,
    hwaccel: bool,
    execution_budget: Option<&FfmpegExecutionBudget>,
    hardware_failed: &AtomicBool,
) -> Result<Vec<GrayscaleFrame>> {
    if window_pts_ms.is_empty() {
        return Ok(Vec::new());
    }
    if width == 0 || height == 0 {
        return Err(Error::Decode(
            "window batch decode: source has a zero dimension".into(),
        ));
    }

    let per_frame_fallback = |use_hwaccel: bool| -> Result<Vec<GrayscaleFrame>> {
        let mut out = Vec::with_capacity(window_pts_ms.len());
        for &ts in window_pts_ms {
            out.push(decode_frame_at_cancel(
                bins,
                path,
                ts,
                width,
                height,
                cancel,
                use_hwaccel,
                execution_budget,
            )?);
        }
        Ok(out)
    };

    if hwaccel {
        log_hardware_decode_device_once(bins);
    }
    let batch_result = super::matrix::run_video(
        bins,
        path,
        batch_window_decode_args(window_pts_ms, path, hwaccel),
        std::time::Duration::from_secs(BATCH_DECODE_TIMEOUT_SECS),
        cancel,
        "stream",
        execution_budget,
    );
    if matches!(batch_result, Err(Error::Cancelled)) {
        return Err(Error::Cancelled);
    }
    if let Err(error) = &batch_result
        && error.to_string().contains(super::TIMEOUT_TOKEN)
    {
        return Err(Error::Decode(error.to_string()));
    }
    let batched = batch_result
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| raw_gray_to_frames(&output.stdout, width, height).ok())
        .filter(|frames| frames.len() == window_pts_ms.len());

    match batched {
        Some(frames) => {
            let stamped = frames
                .into_iter()
                .zip(window_pts_ms.iter())
                .map(|(mut frame, &ts)| {
                    frame.timestamp_ms = ts;
                    frame
                })
                .collect();
            Ok(stamped)
        }
        None if hwaccel => {
            if !hardware_failed.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    "hwaccel batch decode failed; retrying batch with software decoder for the rest of this file"
                );
                super::record_decode_fallback(super::DecodeFallback::HardwareToSoftware);
            }
            decode_window_batch_inner(
                bins,
                path,
                window_pts_ms,
                width,
                height,
                cancel,
                false,
                execution_budget,
                hardware_failed,
            )
        }
        None => per_frame_fallback(false),
    }
}

fn raw_gray_to_frames(bytes: &[u8], width: u32, height: u32) -> Result<Vec<GrayscaleFrame>> {
    let frame_len = width as usize * height as usize;
    if frame_len == 0 || !bytes.len().is_multiple_of(frame_len) {
        return Err(Error::Decode(format!(
            "batch decode: {} raw bytes is not a multiple of the {width}x{height} frame size ({frame_len})",
            bytes.len()
        )));
    }
    let frames = bytes
        .chunks_exact(frame_len)
        .enumerate()
        .map(|(i, chunk)| GrayscaleFrame {
            width,
            height,
            timestamp_ms: i as u64,
            pixels: chunk.to_vec(),
        })
        .collect();
    Ok(frames)
}

/// FFmpeg 시간 인자 형식(`초.밀리초`, 밀리초 3자리 고정).
#[must_use]
pub fn format_seconds(timestamp_ms: u64) -> String {
    format!("{}.{:03}", timestamp_ms / 1000, timestamp_ms % 1000)
}

fn raw_gray_to_frame(
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    timestamp_ms: u64,
) -> Result<GrayscaleFrame> {
    let expected = width as usize * height as usize;
    if bytes.len() != expected {
        return Err(Error::Decode(format!(
            concat!(
                "fallback decode at {} ms: expected {} gray bytes ",
                "({}x{}), got {}"
            ),
            timestamp_ms,
            expected,
            width,
            height,
            bytes.len()
        )));
    }
    Ok(GrayscaleFrame {
        width,
        height,
        timestamp_ms,
        pixels: bytes,
    })
}

#[must_use]
pub fn plan_fallback_timestamps(duration_ms: u64, budget: usize) -> Vec<u64> {
    if budget == 0 || duration_ms == 0 {
        return Vec::new();
    }
    let interval_ms = GRID_INTERVAL_MS;
    let mut timestamps = Vec::new();
    for i in 0..budget {
        let ts = i as u64 * interval_ms;
        if ts < duration_ms {
            timestamps.push(ts);
        } else {
            break;
        }
    }
    timestamps
}

#[must_use]
pub fn full_grid_len(duration_ms: u64) -> usize {
    usize::try_from(duration_ms.div_ceil(GRID_INTERVAL_MS)).unwrap_or(usize::MAX)
}

pub(crate) fn plan_fallback_timestamps_strided(duration_ms: u64, cap: usize) -> Vec<u64> {
    if cap == 0 || duration_ms == 0 {
        return Vec::new();
    }
    let full = full_grid_len(duration_ms);
    if full <= cap {
        return plan_fallback_timestamps(duration_ms, cap);
    }
    let stride = full.div_ceil(cap) as u64;
    let interval_ms = GRID_INTERVAL_MS;
    (0..cap as u64)
        .map(|i| i * stride * interval_ms)
        .filter(|&ts| ts < duration_ms)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn d3d11_list_skips_a_failing_adapter_and_explains_when_none_opens() {
        let ok = |name: &str| Ok(format!("Using device 10de:1f99 ({name})."));
        let err = || Err("Failed to create Direct3D device".to_owned());
        let listed = d3d11_devices([
            ("0".to_owned(), err()),
            ("1".to_owned(), ok("NVIDIA GeForce RTX")),
            ("2".to_owned(), err()),
        ]);
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].id.as_str(), listed[0].available), ("1", true));

        let none = d3d11_devices([("0".to_owned(), err()), ("1".to_owned(), err())]);
        assert_eq!(none.len(), 1);
        assert_eq!(none[0].id, "0");
        assert!(!none[0].available && none[0].reason.is_some());
    }

    #[test]
    fn hwaccel_device_precedence_is_env_then_setting_then_automatic() {
        let set = |v: &str| Some(v.to_owned());
        assert_eq!(effective_device(set("1"), set("0")), set("1"));
        assert_eq!(effective_device(set("  "), set("0")), set("0"));
        assert_eq!(effective_device(None, set("0")), set("0"));
        assert_eq!(effective_device(None, None), None);
    }

    #[test]
    fn device_entries_name_the_adapter_or_keep_the_failure_reason() {
        let amd = device_entry(
            "0".into(),
            Ok("Using device 1002:1638 (AMD Radeon(TM) Graphics).".into()),
        );
        assert_eq!(amd.label, "AMD Radeon(TM) Graphics");
        assert!(amd.available && amd.reason.is_none());

        let intel = device_entry(
            "/dev/dri/renderD128".into(),
            Ok("VAAPI driver: Intel iHD driver for Intel(R) Gen Graphics - 24.1.0 ().".into()),
        );
        assert!(intel.available);
        assert_eq!(
            intel.label,
            "Intel iHD driver for Intel(R) Gen Graphics - 24.1.0 ()"
        );

        let vaapi_only = device_entry(
            "/dev/dri/renderD129".into(),
            Ok("Initialised VAAPI connection: version 1.20".into()),
        );
        assert_eq!(vaapi_only.label, "/dev/dri/renderD129");

        let nvidia = device_entry(
            "/dev/dri/renderD129".into(),
            Err("Failed to initialise VAAPI connection: -1 (unknown libva error).".into()),
        );
        assert!(!nvidia.available);
        assert_eq!(nvidia.label, "/dev/dri/renderD129");
        assert!(nvidia.reason.unwrap().contains("VAAPI"));
    }

    #[cfg(windows)]
    #[test]
    fn background_device_probe_bounds_a_stalled_driver() {
        let dir = tempfile::tempdir().unwrap();
        let stub = dir.path().join("slow.cmd");
        std::fs::write(&stub, "@ping.exe -n 8 127.0.0.1 >nul\r\n").unwrap();
        let bins = FfmpegBinaries::new(stub.clone(), stub);
        let (_, result) = probe_hardware_device(&bins, "d3d11va", Some("0"));
        assert!(result.unwrap_err().contains(super::super::TIMEOUT_TOKEN));
    }

    #[test]
    fn hardware_device_probe_success_preserves_description() {
        let description = "Using device 1002:1638 (AMD Radeon(TM) Graphics).";
        assert_eq!(
            hardware_device_probe_result(true, description),
            Ok(description.to_owned())
        );
    }

    #[test]
    fn hardware_device_probe_success_without_description_is_available() {
        assert_eq!(
            hardware_device_probe_result(true, "Exiting with exit code 0\n"),
            Ok("available; FFmpeg did not report a device description".to_owned())
        );
    }

    #[test]
    fn hardware_device_probe_failure_reports_last_nonempty_line() {
        assert_eq!(
            hardware_device_probe_result(
                false,
                "Error parsing global options: Invalid argument\n\nExiting with exit code -22\n"
            ),
            Err("Exiting with exit code -22".to_owned())
        );
    }

    #[test]
    fn profile_v5_uses_fixed_one_second_decode_grid() {
        assert_eq!(
            plan_fallback_timestamps(6_000, 6),
            vec![0, 1_000, 2_000, 3_000, 4_000, 5_000]
        );
        assert_eq!(full_grid_len(10_000), 10);
        assert_eq!(
            plan_fallback_timestamps_strided(10_000, 3),
            vec![0, 4_000, 8_000]
        );
        assert_eq!(
            dupesift_core::SPARSE_GRID_INTERVAL_MS,
            2_500,
            "matcher tolerance remains unchanged"
        );
    }

    fn paused(flag: &std::sync::atomic::AtomicBool) -> Cancel<'_> {
        Cancel {
            pause: Some(flag),
            removal: None,
            read_throttle: None,
        }
    }

    #[test]
    fn scrub_input_path_removes_the_input_path_from_stderr() {
        let path = std::path::Path::new(r"C:\Users\alice\Videos\holiday.mp4");
        let stderr =
            "C:\\Users\\alice\\Videos\\holiday.mp4: No such file or directory\nconversion failed";
        let scrubbed = scrub_input_path(stderr, path);
        assert!(!scrubbed.contains("alice"), "username leaked: {scrubbed}");
        assert!(!scrubbed.contains("holiday"), "filename leaked: {scrubbed}");
        assert!(
            scrubbed.contains("<input>"),
            "placeholder missing: {scrubbed}"
        );
        assert!(
            scrubbed.contains("No such file or directory"),
            "reason lost"
        );

        let slashed = "C:/Users/alice/Videos/holiday.mp4: Invalid data";
        let scrubbed2 = scrub_input_path(slashed, path);
        assert!(
            !scrubbed2.contains("alice"),
            "forward-slash path leaked: {scrubbed2}"
        );
        assert!(scrubbed2.contains("<input>"));
    }

    #[test]
    fn strided_plan_matches_full_grid_when_cap_is_not_hit() {
        for cap in [6, 7, 100] {
            assert_eq!(
                plan_fallback_timestamps_strided(6000, cap),
                plan_fallback_timestamps(6000, cap),
                "cap={cap}"
            );
        }
        assert_eq!(full_grid_len(6000), 6);
        assert_eq!(full_grid_len(0), 0);
        assert_eq!(full_grid_len(1000), 1);
        assert_eq!(full_grid_len(1001), 2);
    }

    #[test]
    fn strided_plan_spreads_a_capped_budget_across_the_whole_clip() {
        let duration_ms = 3_600_000;
        let cap = 32;
        let plan = plan_fallback_timestamps_strided(duration_ms, cap);
        assert_eq!(plan.len(), cap);
        assert_eq!(plan[0], 0, "anchored at t=0");
        let stride_ms = 113 * 1000;
        for (i, ts) in plan.iter().enumerate() {
            assert_eq!(ts % 1000, 0, "on the canonical grid: {ts}");
            assert_eq!(*ts, i as u64 * stride_ms, "evenly strided at {i}");
            assert!(*ts < duration_ms);
        }
        assert!(
            *plan.last().expect("non-empty") > duration_ms - 2 * stride_ms,
            "last sample must sit near the end: {:?}",
            plan.last()
        );
        assert_eq!(
            plan_fallback_timestamps(duration_ms, cap).last(),
            Some(&31_000),
            "the truncating planner stops at the head — the contrast this fixes"
        );
    }

    #[test]
    fn strided_plan_zero_inputs_yield_empty() {
        assert!(plan_fallback_timestamps_strided(0, 8).is_empty());
        assert!(plan_fallback_timestamps_strided(10_000, 0).is_empty());
    }

    #[test]
    fn format_seconds_pads_milliseconds() {
        assert_eq!(format_seconds(0), "0.000");
        assert_eq!(format_seconds(500), "0.500");
        assert_eq!(format_seconds(1500), "1.500");
        assert_eq!(format_seconds(1234), "1.234");
        assert_eq!(format_seconds(60_007), "60.007");
    }

    #[test]
    fn uniform_stream_args_selects_grid_frames_without_keyframe_sampling() {
        let args: Vec<String> = super::super::uniform_stream::uniform_stream_args(
            Path::new("/clip.mp4"),
            &[0, 2_500, 5_000],
            false,
            false,
        )
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();

        assert!(args.windows(2).any(|pair| pair == ["-skip_frame", "noref"]));
        assert!(!args.iter().any(|arg| arg == "-skip_loop_filter"));
        assert!(args.iter().any(|arg| arg.contains("setpts=PTS-STARTPTS")));
        assert!(args.iter().any(|arg| arg.contains("prev_selected_t+2.500")));
        assert!(!args.iter().any(|arg| arg == "nokey"));
        assert!(args.windows(2).any(|pair| pair == ["-f", "rawvideo"]));
    }

    #[test]
    fn every_gray_route_clears_reserved_colour_tags_before_conversion() {
        let path = Path::new("/synthetic/clip.mp4");
        let routes = [
            decode_args(0, path, false),
            accurate_decode_args(1_000, path, false),
            thumb_decode_args(1_000, path, false),
            batch_window_decode_args(&[0, 1_000], path, false),
            super::super::uniform_stream::uniform_stream_args(path, &[0, 2_500], false, false),
        ];
        for route in routes {
            let args: Vec<_> = route.iter().map(|s| s.to_string_lossy()).collect();
            let vf = args.iter().position(|s| s == "-vf").unwrap();
            assert!(
                args[vf + 1].ends_with(GRAY_FILTER),
                "gray route without the colour tag reset: {}",
                args[vf + 1]
            );
        }
    }

    #[test]
    fn video_decode_threads_clamp_to_the_measured_range() {
        assert_eq!(clamp_video_decode_threads(0), FFMPEG_VIDEO_DECODE_THREADS);
        assert_eq!(clamp_video_decode_threads(3), 3);
        assert_eq!(clamp_video_decode_threads(64), MAX_VIDEO_DECODE_THREADS);
    }

    #[test]
    fn raw_gray_routes_limit_decoder_filter_and_encoder_threads_separately() {
        let path = Path::new("/synthetic/clip.mp4");
        let routes = [
            decode_args(0, path, false),
            accurate_decode_args(1_000, path, false),
            batch_window_decode_args(&[0, 1_000], path, false),
        ];
        for route in routes {
            let args: Vec<_> = route.iter().map(|s| s.to_string_lossy()).collect();
            let input = args.iter().position(|s| s == "-i").unwrap();
            assert!(args[..input].windows(2).any(|w| w == ["-threads:v", "2"]));
            assert!(args.windows(2).any(|w| w == ["-filter_threads", "1"]));
            assert!(
                args[input + 2..]
                    .windows(2)
                    .any(|w| w == ["-threads:v", "1"])
            );
        }
    }

    #[test]
    fn decode_args_seek_before_input_and_single_grayscale_frame() {
        let args = decode_args(500, Path::new("/clip.webm"), false);
        let rendered: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let ss = rendered.iter().position(|a| a == "-ss").expect("-ss");
        let i = rendered.iter().position(|a| a == "-i").expect("-i");
        assert!(ss < i, "-ss must come before -i: {rendered:?}");
        assert_eq!(rendered[ss + 1], "0.500");
        assert_eq!(rendered[i + 1], "/clip.webm");
        assert!(rendered.windows(2).any(|w| w == ["-map", "0:V:0"]));
        assert!(rendered.windows(2).any(|w| w == ["-frames:v", "1"]));
        assert!(rendered.windows(2).any(|w| w == ["-threads:v", "2"]));
        assert!(rendered.contains(
            &"setparams=color_primaries=unknown:color_trc=unknown,format=gray".to_string()
        ));
        assert!(rendered.contains(&"rawvideo".to_string()));
        assert_eq!(rendered.last().expect("last"), "-");
    }

    #[test]
    fn accurate_decode_args_seek_after_input_and_keep_the_same_timestamp() {
        let args = accurate_decode_args(1500, Path::new("/clip.mp4"), false);
        let rendered: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let i = rendered.iter().position(|a| a == "-i").expect("-i");
        let ss = rendered.iter().position(|a| a == "-ss").expect("-ss");
        assert!(i < ss, "accurate -ss must come after -i: {rendered:?}");
        assert_eq!(rendered[ss + 1], "1.500");
        assert_eq!(rendered[i + 1], "/clip.mp4");
        assert!(rendered.windows(2).any(|w| w == ["-map", "0:V:0"]));
        assert!(rendered.windows(2).any(|w| w == ["-frames:v", "1"]));
        assert!(rendered.windows(2).any(|w| w == ["-threads:v", "2"]));
        assert_eq!(rendered.last().expect("last"), "-");
    }

    #[test]
    fn end_of_stream_retry_moves_back_once_without_underflow() {
        assert_eq!(end_of_stream_retry_timestamp(2500), Some(1500));
        assert_eq!(end_of_stream_retry_timestamp(500), Some(0));
        assert_eq!(end_of_stream_retry_timestamp(0), None);
    }

    #[test]
    fn fingerprint_decode_args_software_has_no_hwaccel() {
        let args = decode_args(500, Path::new("/clip.mp4"), false);
        let rendered: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            !rendered.iter().any(|a| a == "-hwaccel"),
            "fingerprint decode_args(hwaccel=false) must not contain -hwaccel: {rendered:?}"
        );
    }

    /// Every decode path must carry exactly the shared hardware arguments before `-i` (never
    /// `-hwaccel auto`), or none when the platform has no hardware path.
    fn shared_hwaccel_position(rendered: &[String]) -> Option<usize> {
        assert!(
            !rendered.windows(2).any(|w| w == ["-hwaccel", "auto"]),
            "-hwaccel auto must not be used: {rendered:?}"
        );
        let Some(expected) = hwaccel_input_args() else {
            assert!(
                !rendered.iter().any(|a| a == "-hwaccel"),
                "no hardware path, so no -hwaccel: {rendered:?}"
            );
            return None;
        };
        let hw_pos = rendered
            .windows(expected.len())
            .position(|w| w == expected.as_slice())
            .expect("shared hwaccel args");
        let i_pos = rendered.iter().position(|a| a == "-i").expect("-i");
        assert!(hw_pos < i_pos, "-hwaccel must precede -i: {rendered:?}");
        Some(hw_pos)
    }

    #[test]
    fn fingerprint_decode_args_hwaccel_is_before_input() {
        let args = decode_args(500, Path::new("/clip.mkv"), true);
        let rendered: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let Some(hw_pos) = shared_hwaccel_position(&rendered) else {
            return;
        };
        let ss_pos = rendered.iter().position(|a| a == "-ss").expect("-ss");
        let i_pos = rendered.iter().position(|a| a == "-i").expect("-i");
        assert!(hw_pos < ss_pos, "-hwaccel must precede -ss: {rendered:?}");
        assert!(ss_pos < i_pos, "-ss must precede -i: {rendered:?}");
    }

    #[test]
    fn thumb_decode_args_without_hwaccel_matches_fingerprint_layout() {
        let args = thumb_decode_args(500, Path::new("/clip.mp4"), false);
        let rendered: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            !rendered.iter().any(|a| a == "-hwaccel"),
            "SW thumb args must not contain -hwaccel: {rendered:?}"
        );
        let ss = rendered.iter().position(|a| a == "-ss").expect("-ss");
        let i = rendered.iter().position(|a| a == "-i").expect("-i");
        assert!(ss < i, "-ss must come before -i: {rendered:?}");
        assert_eq!(rendered[ss + 1], "0.500");
        assert!(rendered.windows(2).any(|w| w == ["-frames:v", "1"]));
        assert!(rendered.contains(
            &"setparams=color_primaries=unknown:color_trc=unknown,format=gray".to_string()
        ));
        assert_eq!(rendered.last().expect("last"), "-");
    }

    #[test]
    fn thumb_decode_args_with_hwaccel_inserts_flag_before_input() {
        let args = thumb_decode_args(1500, Path::new("/clip.mkv"), true);
        let rendered: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        shared_hwaccel_position(&rendered);
        let i_pos = rendered.iter().position(|a| a == "-i").expect("-i");
        let ss_pos = rendered.iter().position(|a| a == "-ss").expect("-ss");
        assert!(ss_pos < i_pos, "-ss must precede -i: {rendered:?}");
        assert_eq!(rendered[ss_pos + 1], "1.500");
        assert!(rendered.windows(2).any(|w| w == ["-frames:v", "1"]));
        assert!(rendered.contains(
            &"setparams=color_primaries=unknown:color_trc=unknown,format=gray".to_string()
        ));
        assert_eq!(rendered.last().expect("last"), "-");
    }

    #[test]
    fn batch_window_decode_args_multi_point_select_and_seek() {
        let args =
            batch_window_decode_args(&[7500, 10_000, 12_500], Path::new("/clip.webm"), false);
        let rendered: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();

        assert!(
            rendered
                .windows(2)
                .any(|w| w == ["-copyts", "-start_at_zero"]),
            "batch window must compare start-relative times: {rendered:?}"
        );
        let ss = rendered.iter().position(|a| a == "-ss").expect("-ss");
        let i = rendered.iter().position(|a| a == "-i").expect("-i");
        assert!(ss < i, "-ss must precede -i: {rendered:?}");
        assert_eq!(rendered[ss + 1], "7.500");
        assert_eq!(rendered[i + 1], "/clip.webm");
        assert!(rendered.windows(2).any(|w| w == ["-map", "0:V:0"]));
        let to = rendered.iter().position(|a| a == "-to").expect("-to");
        assert_eq!(rendered[to + 1], "12.700");
        assert!(
            rendered.windows(2).any(|w| w == ["-vsync", "0"]),
            "batch window must use -vsync 0: {rendered:?}"
        );
        assert!(rendered.windows(2).any(|w| w == ["-threads:v", "2"]));
        let vf = rendered.iter().position(|a| a == "-vf").expect("-vf");
        let expr = &rendered[vf + 1];
        assert_eq!(
            expr,
            "select='eq(n,0)+gte(t,10.000)*lt(prev_t,10.000)+gte(t,12.500)*lt(prev_t,12.500)',setparams=color_primaries=unknown:color_trc=unknown,format=gray",
            "select expr mismatch: {expr}"
        );
        assert!(rendered.contains(&"rawvideo".to_string()));
        assert!(rendered.contains(&"gray".to_string()));
        assert_eq!(rendered.last().expect("last"), "-");
    }

    #[test]
    fn batch_window_decode_args_single_point_is_eq_n0_only() {
        let args = batch_window_decode_args(&[2500], Path::new("/clip.mp4"), false);
        let rendered: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let vf = rendered.iter().position(|a| a == "-vf").expect("-vf");
        assert_eq!(
            rendered[vf + 1],
            "select='eq(n,0)',setparams=color_primaries=unknown:color_trc=unknown,format=gray"
        );
        let ss = rendered.iter().position(|a| a == "-ss").expect("-ss");
        assert_eq!(rendered[ss + 1], "2.500");
        let to = rendered.iter().position(|a| a == "-to").expect("-to");
        assert_eq!(rendered[to + 1], "2.700", "single point -to = pt + pad");
        assert!(rendered.iter().any(|a| a == "-copyts"));
        assert!(rendered.windows(2).any(|w| w == ["-vsync", "0"]));
    }

    #[test]
    fn batch_window_decode_args_empty_is_empty() {
        assert!(batch_window_decode_args(&[], Path::new("/clip.mp4"), false).is_empty());
    }

    #[test]
    fn batch_window_decode_args_hwaccel_is_before_input() {
        let args = batch_window_decode_args(&[2500], Path::new("/clip.mkv"), true);
        let rendered: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        shared_hwaccel_position(&rendered);
    }

    #[test]
    fn batch_window_select_seconds_match_format_seconds() {
        let pts = [0u64, 2500, 9130, 11_770];
        let args = batch_window_decode_args(&pts, Path::new("/c.mkv"), false);
        let rendered: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let vf = rendered.iter().position(|a| a == "-vf").expect("-vf");
        let expr = &rendered[vf + 1];
        for &pt in &pts[1..] {
            let sec = format_seconds(pt);
            assert!(
                expr.contains(&format!("gte(t,{sec})*lt(prev_t,{sec})")),
                "expr {expr} must use format_seconds({pt})={sec}"
            );
        }
        assert!(expr.starts_with("select='eq(n,0)"));
    }

    fn assert_partition(timestamps: &[u64], windows: &[&[u64]]) {
        let flat: Vec<u64> = windows.iter().flat_map(|w| w.iter().copied()).collect();
        assert_eq!(flat, timestamps, "windows must partition the input exactly");
    }

    #[test]
    fn plan_windows_chunks_by_span_then_count() {
        let grid: Vec<u64> = (0..12).map(|i| i * 2500).collect();
        let windows = plan_windows(&grid);
        assert_partition(&grid, &windows);
        assert_eq!(windows[0], &[0, 2500, 5000, 7500, 10_000]);
        for w in &windows {
            let span = w.last().unwrap() - w.first().unwrap();
            assert!(span <= WINDOW_SPAN_MS, "span {span} over bound in {w:?}");
            assert!(w.len() <= WINDOW_MAX_POINTS, "len {} over bound", w.len());
        }
    }

    #[test]
    fn plan_windows_point_count_bound_bites_for_dense_grid() {
        let dense: Vec<u64> = (0..20).collect();
        let windows = plan_windows(&dense);
        assert_partition(&dense, &windows);
        assert_eq!(windows[0].len(), WINDOW_MAX_POINTS);
        assert_eq!(windows[1].len(), WINDOW_MAX_POINTS);
        assert_eq!(windows[2].len(), 4, "20 = 8 + 8 + 4");
    }

    #[test]
    fn plan_windows_single_and_empty() {
        let single = [4242u64];
        let w = plan_windows(&single);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0], &[4242]);
        assert!(plan_windows(&[]).is_empty());
    }

    #[test]
    fn stream_chunk_len_is_bounded_and_at_least_capacity() {
        assert_eq!(stream_chunk_len(1), 2);
        assert_eq!(stream_chunk_len(8), 16);
        assert_eq!(stream_chunk_len(16), 32);
        assert!(stream_chunk_len(0) >= 1);
        for cap in [1usize, 4, 8, 16, 64] {
            assert!(
                stream_chunk_len(cap) >= cap,
                "chunk {} below capacity {cap}",
                stream_chunk_len(cap)
            );
        }
    }

    #[test]
    fn streaming_peak_live_frames_is_bounded_by_chunk_len() {
        use std::cell::Cell;
        use std::rc::Rc;

        struct LiveFrame {
            live: Rc<Cell<usize>>,
        }
        impl LiveFrame {
            fn new(live: &Rc<Cell<usize>>) -> Self {
                live.set(live.get() + 1);
                Self {
                    live: Rc::clone(live),
                }
            }
        }
        impl Drop for LiveFrame {
            fn drop(&mut self) {
                self.live.set(self.live.get() - 1);
            }
        }

        let chunk_len = stream_chunk_len(2);
        let total = chunk_len * 50 + 7;
        assert!(total > chunk_len, "test must span multiple chunks");
        let timestamps: Vec<u64> = (0..total as u64).collect();

        let live = Rc::new(Cell::new(0usize));
        let peak = Cell::new(0usize);
        let mut emitted = 0usize;

        stream_decoded_chunks(
            &timestamps,
            chunk_len,
            Cancel::default(),
            |pts| {
                Ok(pts
                    .iter()
                    .map(|_| LiveFrame::new(&live))
                    .collect::<Vec<_>>())
            },
            |_frame: &LiveFrame| {
                peak.set(peak.get().max(live.get()));
                emitted += 1;
                Ok(())
            },
        )
        .expect("fake streaming decode");

        assert_eq!(
            emitted, total,
            "every timestamp must be folded exactly once"
        );
        assert_eq!(live.get(), 0, "all frames dropped after the fold");
        assert!(
            peak.get() <= chunk_len,
            "peak frames alive at once was {} — exceeded the chunk bound {chunk_len}; \
             the fold accumulated beyond one chunk",
            peak.get(),
        );
    }

    #[test]
    fn plan_windows_deterministic() {
        let grid: Vec<u64> = (0..50).map(|i| i * 2500).collect();
        let a = plan_windows(&grid);
        let b = plan_windows(&grid);
        assert_eq!(a, b, "planner must be deterministic");
    }

    #[test]
    fn decode_grid_mid_cancel_returns_cancelled_and_resume_is_byte_identical() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let fake = |ts: u64| -> Result<GrayscaleFrame> {
            Ok(GrayscaleFrame {
                width: 2,
                height: 1,
                timestamp_ms: ts,
                pixels: vec![(ts & 0xff) as u8, ((ts >> 8) & 0xff) as u8],
            })
        };
        let timestamps: Vec<u64> = (0..64u64).map(|i| i * 2500).collect();
        let conc = DecodeConcurrency::serial();

        let full =
            decode_grid(&timestamps, &conc, Cancel::default(), fake).expect("uninterrupted grid");
        assert_eq!(full.len(), timestamps.len());

        let cancel = AtomicBool::new(false);
        let decoded = AtomicUsize::new(0);
        let cancelling = |ts: u64| -> Result<GrayscaleFrame> {
            if decoded.fetch_add(1, Ordering::Relaxed) == 0 {
                cancel.store(true, Ordering::Relaxed);
            }
            fake(ts)
        };
        let cancelled = decode_grid(&timestamps, &conc, paused(&cancel), cancelling);
        assert!(
            matches!(cancelled, Err(Error::Cancelled)),
            "mid-grid cancel must surface as the typed Cancelled, got {cancelled:?}",
        );

        cancel.store(false, Ordering::Relaxed);
        let resumed = decode_grid(&timestamps, &conc, paused(&cancel), fake).expect("resumed grid");
        assert_eq!(
            resumed, full,
            "resume after cancel must be byte-identical to the uninterrupted run",
        );
    }

    #[test]
    fn streaming_mid_cancel_folds_only_a_prefix_and_resume_is_byte_identical() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let chunk_len = stream_chunk_len(2);
        let total = chunk_len * 4 + 3;
        assert!(total > chunk_len, "test must span multiple chunks");
        let timestamps: Vec<u64> = (0..total as u64).collect();

        let decode_chunk = |pts: &[u64]| -> Result<Vec<u64>> { Ok(pts.to_vec()) };

        let mut full = Vec::new();
        stream_decoded_chunks(
            &timestamps,
            chunk_len,
            Cancel::default(),
            decode_chunk,
            |f: &u64| {
                full.push(*f);
                Ok(())
            },
        )
        .expect("uninterrupted stream");
        assert_eq!(full.len(), total);

        let cancel = AtomicBool::new(false);
        let mut partial = Vec::new();
        let res = stream_decoded_chunks(
            &timestamps,
            chunk_len,
            paused(&cancel),
            |pts: &[u64]| {
                let frames = decode_chunk(pts);
                cancel.store(true, Ordering::Relaxed);
                frames
            },
            |f: &u64| {
                partial.push(*f);
                Ok(())
            },
        );
        assert!(
            matches!(res, Err(Error::Cancelled)),
            "mid-stream cancel must surface as Cancelled, got {res:?}",
        );
        assert!(
            partial.len() <= chunk_len && partial.len() < total,
            "cancel must fold only the first chunk ({} frames, chunk_len {chunk_len}, total {total})",
            partial.len(),
        );
        assert_eq!(
            &full[..partial.len()],
            partial.as_slice(),
            "the folded frames must be a strict prefix of the uninterrupted run",
        );

        cancel.store(false, Ordering::Relaxed);
        let mut resumed = Vec::new();
        stream_decoded_chunks(
            &timestamps,
            chunk_len,
            paused(&cancel),
            decode_chunk,
            |f: &u64| {
                resumed.push(*f);
                Ok(())
            },
        )
        .expect("resumed stream");
        assert_eq!(
            resumed, full,
            "resume after cancel must be byte-identical to the uninterrupted run",
        );
    }

    #[test]
    fn plan_windows_span_bound_holds_for_strided_grid() {
        let strided = [0u64, 112_500, 225_000, 337_500];
        let windows = plan_windows(&strided);
        assert_partition(&strided, &windows);
        for w in &windows {
            assert_eq!(w.len(), 1, "wide-gap points must not batch: {w:?}");
        }
    }

    #[test]
    fn raw_gray_to_frames_splits_into_ordinal_tagged_frames() {
        let bytes: Vec<u8> = (0u8..12).collect();
        let frames = raw_gray_to_frames(&bytes, 2, 2).expect("frames");
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].pixels, vec![0, 1, 2, 3]);
        assert_eq!(frames[0].timestamp_ms, 0);
        assert_eq!(frames[2].pixels, vec![8, 9, 10, 11]);
        assert_eq!(frames[2].timestamp_ms, 2);
    }

    #[test]
    fn raw_gray_to_frames_rejects_non_multiple_length() {
        let err = raw_gray_to_frames(&[0u8; 10], 2, 2).expect_err("ragged");
        assert!(matches!(err, Error::Decode(_)), "got {err:?}");
    }

    #[test]
    fn raw_gray_to_frame_accepts_exact_length() {
        let frame = raw_gray_to_frame(vec![7u8; 12], 4, 3, 250).expect("frame");
        assert_eq!(frame.width, 4);
        assert_eq!(frame.height, 3);
        assert_eq!(frame.timestamp_ms, 250);
        assert_eq!(frame.pixels.len(), 12);
    }

    #[test]
    fn raw_gray_to_frame_rejects_length_mismatch() {
        let err = raw_gray_to_frame(vec![0u8; 11], 4, 3, 0).expect_err("short buffer");
        assert!(matches!(err, Error::Decode(_)), "got {err:?}");
        assert!(
            err.to_string().contains("at 0 ms"),
            "timestamp missing: {err}"
        );
    }

    #[test]
    #[cfg(windows)]
    fn uniform_route_respects_capacity_and_cancelled_waiter_does_not_spawn_ffmpeg() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().expect("tempdir");
        let frame = dir.path().join("frame.raw");
        let marker = dir.path().join("ffmpeg-started.txt");
        std::fs::write(&frame, [7u8]).expect("write frame");
        let script = format!(
            "@echo off\r\n\
             echo started>\"{}\"\r\n\
             type \"{}\"\r\n\
             echo [Parsed_showinfo_1 @ stub] n: 0 pts_time:0.000 1^>^&2\r\n\
             exit /b 0\r\n",
            marker.display(),
            frame.display(),
        );
        let ffmpeg = dir.path().join("ffmpeg.cmd");
        std::fs::write(&ffmpeg, script).expect("write stub ffmpeg");
        let bins = FfmpegBinaries::new(ffmpeg.clone(), ffmpeg);
        let conc = DecodeConcurrency::serial();
        let mut held = Some(conc.acquire());
        let cancel = AtomicBool::new(false);
        let finished = AtomicBool::new(false);
        let result = std::sync::Mutex::new(None);

        let (waiters, spawned) = std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let decode_result = decode_sparse_strided_with_streaming(
                    &bins,
                    Path::new("clip.mp4"),
                    1_000,
                    1,
                    1,
                    1,
                    &Codec::H264,
                    Some(24_000),
                    Some(true),
                    None,
                    &conc,
                    paused(&cancel),
                    false,
                    |_| Ok(()),
                );
                *result.lock().expect("decode result lock") = Some(decode_result);
                finished.store(true, Ordering::Release);
            });

            let deadline = Instant::now() + Duration::from_secs(2);
            while conc.waiters() == 0 && !marker.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            let waiters = conc.waiters();
            let spawned = marker.exists();
            cancel.store(true, Ordering::Relaxed);
            let cancel_deadline = Instant::now() + Duration::from_millis(500);
            while !finished.load(Ordering::Acquire) && Instant::now() < cancel_deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            let cancellation_responsive = finished.load(Ordering::Acquire);
            drop(held.take());
            worker.join().expect("uniform decode worker panicked");
            assert!(
                cancellation_responsive,
                "cancelled permit wait blocked for over 500 ms"
            );
            let result = result
                .lock()
                .expect("decode result lock")
                .take()
                .expect("decode result");
            assert!(
                matches!(result, Err(Error::Cancelled)),
                "cancelled permit wait must return Cancelled, got {result:?}"
            );
            (waiters, spawned)
        });
        assert_eq!(waiters, 1, "uniform route must wait for its permit");
        assert!(!spawned, "FFmpeg spawned while every decode slot was held");
        assert_eq!(conc.snapshot().0, 0, "cancelled waiter leaked capacity");
    }

    #[test]
    fn plan_anchors_on_zero_and_spreads() {
        assert_eq!(plan_fallback_timestamps(1000, 1), vec![0]);
        assert_eq!(plan_fallback_timestamps(6000, 4), vec![0, 1000, 2000, 3000]);
        assert_eq!(plan_fallback_timestamps(0, 4), Vec::<u64>::new());
        assert_eq!(plan_fallback_timestamps(1000, 0), Vec::<u64>::new());
    }

    #[allow(clippy::unnecessary_wraps)]
    fn fake_decode(ts: u64) -> Result<GrayscaleFrame> {
        Ok(GrayscaleFrame {
            width: 1,
            height: 1,
            timestamp_ms: ts,
            pixels: vec![(ts % 251) as u8],
        })
    }

    fn sequential_decode(timestamps: &[u64]) -> Vec<GrayscaleFrame> {
        timestamps
            .iter()
            .map(|&ts| fake_decode(ts).unwrap())
            .collect()
    }

    #[test]
    fn decode_grid_deterministic_across_capacities() {
        let ts: Vec<u64> = vec![0, 2500, 5000, 7500, 10000, 12500];
        let expected = sequential_decode(&ts);

        for cap in [1, 2, 4, 16] {
            let conc = DecodeConcurrency::new(cap);
            let got = decode_grid(&ts, &conc, Cancel::default(), fake_decode)
                .unwrap_or_else(|e| panic!("decode_grid failed at cap={cap}: {e}"));
            assert_eq!(got.len(), expected.len(), "cap={cap}: frame count mismatch");
            for (i, (g, e)) in got.iter().zip(expected.iter()).enumerate() {
                assert_eq!(
                    g.timestamp_ms, e.timestamp_ms,
                    "cap={cap} frame[{i}]: timestamp mismatch"
                );
                assert_eq!(g.pixels, e.pixels, "cap={cap} frame[{i}]: pixel mismatch");
            }
        }
    }

    #[test]
    fn decode_grid_empty_timestamps_returns_ok_empty() {
        let conc = DecodeConcurrency::new(4);
        let got =
            decode_grid(&[], &conc, Cancel::default(), fake_decode).expect("empty should be Ok");
        assert!(got.is_empty());
    }

    #[test]
    fn decode_grid_error_propagates() {
        let ts: Vec<u64> = vec![0, 2500, 5000, 7500];
        let error_at = 5000u64;
        let decode = |t: u64| -> Result<GrayscaleFrame> {
            if t == error_at {
                Err(Error::Decode(format!("injected error at ts={t}")))
            } else {
                fake_decode(t)
            }
        };
        for cap in [1, 2, 4] {
            let conc = DecodeConcurrency::new(cap);
            let result = decode_grid(&ts, &conc, Cancel::default(), decode);
            assert!(result.is_err(), "cap={cap}: expected Err but got Ok");
            match result {
                Err(Error::Decode(_)) => {}
                other => panic!("cap={cap}: expected Error::Decode, got {other:?}"),
            }
        }
    }

    #[allow(clippy::unnecessary_wraps)]
    fn fake_window_decode(window: &[u64]) -> Result<Vec<GrayscaleFrame>> {
        Ok(window.iter().map(|&ts| fake_decode(ts).unwrap()).collect())
    }

    #[test]
    fn decode_windows_grid_flattens_in_window_index_order_across_capacities() {
        let grid: Vec<u64> = (0..12).map(|i| i * 2500).collect();
        let windows = plan_windows(&grid);
        assert!(windows.len() > 1, "fixture must span several windows");
        let expected = sequential_decode(&grid);

        for cap in [1, 2, 4, 16] {
            let conc = DecodeConcurrency::new(cap);
            let got = decode_windows_grid(&windows, &conc, Cancel::default(), fake_window_decode)
                .unwrap_or_else(|e| panic!("decode_windows_grid failed at cap={cap}: {e}"));
            assert_eq!(got.len(), expected.len(), "cap={cap}: frame count mismatch");
            for (i, (g, e)) in got.iter().zip(expected.iter()).enumerate() {
                assert_eq!(
                    g.timestamp_ms, e.timestamp_ms,
                    "cap={cap} frame[{i}]: timestamp mismatch"
                );
                assert_eq!(g.pixels, e.pixels, "cap={cap} frame[{i}]: pixel mismatch");
            }
        }
    }

    #[test]
    fn decode_windows_grid_empty_returns_ok_empty() {
        let conc = DecodeConcurrency::new(4);
        let got = decode_windows_grid(&[], &conc, Cancel::default(), fake_window_decode)
            .expect("empty should be Ok");
        assert!(got.is_empty());
    }

    #[test]
    fn decode_windows_grid_error_propagates() {
        let grid: Vec<u64> = (0..12).map(|i| i * 2500).collect();
        let windows = plan_windows(&grid);
        let decode = |window: &[u64]| -> Result<Vec<GrayscaleFrame>> {
            if window.contains(&5000) {
                Err(Error::Decode("injected window error".into()))
            } else {
                fake_window_decode(window)
            }
        };
        for cap in [1, 2, 4] {
            let conc = DecodeConcurrency::new(cap);
            let result = decode_windows_grid(&windows, &conc, Cancel::default(), decode);
            assert!(result.is_err(), "cap={cap}: expected Err but got Ok");
            match result {
                Err(Error::Decode(_)) => {}
                other => panic!("cap={cap}: expected Error::Decode, got {other:?}"),
            }
        }
    }

    #[cfg(windows)]
    fn stub_ffmpeg(dir: &Path, frame_file: &Path, batch_should_fail: bool) -> FfmpegBinaries {
        let batch_action = if batch_should_fail {
            "exit /b 1".to_string()
        } else {
            format!(
                "type \"{}\" & type \"{}\" & exit /b 0",
                frame_file.display(),
                frame_file.display()
            )
        };
        let script = format!(
            "@echo off\r\n\
             echo %* | findstr /C:\"-copyts\" >nul\r\n\
             if %errorlevel%==0 (\r\n  {batch_action}\r\n) else (\r\n  type \"{}\"\r\n  exit /b 0\r\n)\r\n",
            frame_file.display(),
        );
        let ff = dir.join("ffmpeg.cmd");
        std::fs::write(&ff, script.as_bytes()).expect("write stub ffmpeg.cmd");
        FfmpegBinaries::new(ff.clone(), ff)
    }

    /// Every `-hwaccel` run fails and adds a line to `hw_attempts.txt`; other runs print one frame.
    #[cfg(windows)]
    fn stub_ffmpeg_hwaccel_fails(dir: &Path, frame_file: &Path) -> FfmpegBinaries {
        let script = format!(
            "@echo off\r\n\
             echo %* | findstr /C:\"-hwaccel\" >nul\r\n\
             if %errorlevel%==0 (\r\n  echo x>>\"{}\"\r\n  exit /b 1\r\n) else (\r\n  type \"{}\"\r\n  exit /b 0\r\n)\r\n",
            dir.join("hw_attempts.txt").display(),
            frame_file.display(),
        );
        let ff = dir.join("ffmpeg_hwaccel.cmd");
        std::fs::write(&ff, script.as_bytes()).expect("write stub ffmpeg_hwaccel.cmd");
        FfmpegBinaries::new(ff.clone(), ff)
    }

    #[cfg(windows)]
    fn stub_ffmpeg_fast_seek_is_empty(dir: &Path, frame_file: &Path) -> FfmpegBinaries {
        let script = format!(
            "@echo off\r\n\
             echo %* | findstr /C:\"-i clip.mp4 -ss\" >nul\r\n\
             if %errorlevel%==0 (\r\n  type \"{}\"\r\n  exit /b 0\r\n) else (\r\n  exit /b 0\r\n)\r\n",
            frame_file.display(),
        );
        let ff = dir.join("ffmpeg_empty_fast_seek.cmd");
        std::fs::write(&ff, script.as_bytes()).expect("write empty-fast-seek stub");
        FfmpegBinaries::new(ff.clone(), ff)
    }

    #[cfg(windows)]
    fn stub_ffmpeg_only_backoff_has_frame(dir: &Path, frame_file: &Path) -> FfmpegBinaries {
        let script = format!(
            "@echo off\r\n\
             echo %* | findstr /C:\"-i clip.mp4 -ss 1.500\" >nul\r\n\
             if %errorlevel%==0 (\r\n  type \"{}\"\r\n  exit /b 0\r\n) else (\r\n  exit /b 0\r\n)\r\n",
            frame_file.display(),
        );
        let ff = dir.join("ffmpeg_only_backoff_has_frame.cmd");
        std::fs::write(&ff, script.as_bytes()).expect("write end-backoff stub");
        FfmpegBinaries::new(ff.clone(), ff)
    }

    #[cfg(unix)]
    fn stub_ffmpeg_fast_seek_is_empty(dir: &Path, frame_file: &Path) -> FfmpegBinaries {
        use std::os::unix::fs::PermissionsExt as _;

        let script = format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
             *\" -i clip.mp4 -ss \"*) cat \"{}\"; exit 0 ;;\n\
             *) exit 0 ;;\n\
             esac\n",
            frame_file.display(),
        );
        let ff = dir.join("ffmpeg_empty_fast_seek");
        std::fs::write(&ff, script.as_bytes()).expect("write empty-fast-seek stub");
        let mut permissions = std::fs::metadata(&ff).expect("stub metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&ff, permissions).expect("make stub executable");
        FfmpegBinaries::new(ff.clone(), ff)
    }

    #[cfg(unix)]
    fn stub_ffmpeg_only_backoff_has_frame(dir: &Path, frame_file: &Path) -> FfmpegBinaries {
        use std::os::unix::fs::PermissionsExt as _;

        let script = format!(
            "#!/bin/sh\n\
             case \" $* \" in\n\
             *\" -i clip.mp4 -ss 1.500 \"*) cat \"{}\"; exit 0 ;;\n\
             *) exit 0 ;;\n\
             esac\n",
            frame_file.display(),
        );
        let ff = dir.join("ffmpeg_only_backoff_has_frame");
        std::fs::write(&ff, script.as_bytes()).expect("write end-backoff stub");
        let mut permissions = std::fs::metadata(&ff).expect("stub metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&ff, permissions).expect("make stub executable");
        FfmpegBinaries::new(ff.clone(), ff)
    }

    #[test]
    #[cfg(any(windows, unix))]
    fn zero_byte_fast_seek_retries_accurately_for_fingerprint_and_thumbnail() {
        let dir = tempfile::tempdir().expect("tempdir");
        let frame = dir.path().join("frame.raw");
        std::fs::write(&frame, [3u8, 5, 7, 9]).expect("write frame");
        let bins = stub_ffmpeg_fast_seek_is_empty(dir.path(), &frame);

        let fingerprint =
            decode_frame_at(&bins, Path::new("clip.mp4"), 2500, 2, 2).expect("fingerprint");
        assert_eq!(fingerprint.pixels, vec![3, 5, 7, 9]);
        assert_eq!(fingerprint.timestamp_ms, 2500);

        let thumbnail = decode_thumb_frame_at(&bins, Path::new("clip.mp4"), 2500, 2, 2, false)
            .expect("thumbnail");
        assert_eq!(thumbnail.pixels, vec![3, 5, 7, 9]);
        assert_eq!(thumbnail.timestamp_ms, 2500);
    }

    #[test]
    #[cfg(any(windows, unix))]
    fn empty_reported_end_retries_once_at_an_earlier_timestamp() {
        let dir = tempfile::tempdir().expect("tempdir");
        let frame = dir.path().join("frame.raw");
        std::fs::write(&frame, [11u8, 13, 17, 19]).expect("write frame");
        let bins = stub_ffmpeg_only_backoff_has_frame(dir.path(), &frame);

        let fingerprint =
            decode_frame_at(&bins, Path::new("clip.mp4"), 2500, 2, 2).expect("fingerprint");
        assert_eq!(fingerprint.pixels, vec![11, 13, 17, 19]);
        assert_eq!(
            fingerprint.timestamp_ms, 2500,
            "the canonical grid timestamp must remain unchanged"
        );

        let thumbnail = decode_thumb_frame_at(&bins, Path::new("clip.mp4"), 2500, 2, 2, false)
            .expect("thumbnail");
        assert_eq!(thumbnail.pixels, vec![11, 13, 17, 19]);
        assert_eq!(thumbnail.timestamp_ms, 2500);
    }

    #[test]
    #[cfg(windows)]
    fn fan_out_timestamps_grid_path_retries_software_when_hwaccel_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let frame = dir.path().join("frame.raw");
        std::fs::write(&frame, [7u8, 8, 9, 10]).expect("write frame");
        let bins = stub_ffmpeg_hwaccel_fails(dir.path(), &frame);

        // .mkv면 codec/fps와 무관하게 항상 비배치 decode_grid 경로를 탄다.
        let timestamps = [0u64, 2500, 5000, 7500, 10_000];
        let conc = DecodeConcurrency::serial();
        let frames = fan_out_timestamps(
            &bins,
            Path::new("/clip.mkv"),
            &timestamps,
            2,
            2,
            &Codec::H264,
            None,
            Some(true),
            &conc,
            Cancel::default(),
            true,
        )
        .expect("hwaccel failure in the grid path must fall back to software, not error");

        assert_eq!(frames.len(), timestamps.len());
        for f in &frames {
            assert_eq!(f.pixels, vec![7, 8, 9, 10]);
        }
        // Only the first sample tries the device (fast seek, then accurate seek); the rest of
        // the file starts in software instead of reopening a broken device per sample.
        assert_eq!(hw_attempts(dir.path()), 2);
    }

    #[cfg(windows)]
    fn hw_attempts(dir: &Path) -> usize {
        std::fs::read_to_string(dir.join("hw_attempts.txt")).map_or(0, |s| s.lines().count())
    }

    #[test]
    #[cfg(windows)]
    fn fan_out_timestamps_batch_path_stops_trying_hwaccel_after_a_failed_window() {
        let dir = tempfile::tempdir().expect("tempdir");
        let frame = dir.path().join("frame.raw");
        std::fs::write(&frame, [5u8, 6, 7, 8]).expect("write frame");
        let bins = stub_ffmpeg_hwaccel_fails(dir.path(), &frame);

        let timestamps = [0u64, 60_000, 120_000, 180_000];
        assert!(plan_windows(&timestamps).len() > 1, "needs several windows");
        let conc = DecodeConcurrency::serial();
        let frames = fan_out_timestamps(
            &bins,
            Path::new("/clip.mp4"),
            &timestamps,
            2,
            2,
            &Codec::Vp9,
            Some(24_000),
            None,
            &conc,
            Cancel::default(),
            true,
        )
        .expect("hwaccel batch failure must fall back to software");

        assert_eq!(frames.len(), timestamps.len());
        assert_eq!(
            hw_attempts(dir.path()),
            1,
            "one failed hardware window per file"
        );
    }

    #[test]
    #[cfg(windows)]
    fn fan_out_timestamps_grid_path_without_hwaccel_never_sends_the_flag() {
        let dir = tempfile::tempdir().expect("tempdir");
        let frame = dir.path().join("frame.raw");
        std::fs::write(&frame, [1u8, 2, 3, 4]).expect("write frame");
        let bins = stub_ffmpeg_hwaccel_fails(dir.path(), &frame);

        let timestamps = [0u64, 2500];
        let conc = DecodeConcurrency::serial();
        let frames = fan_out_timestamps(
            &bins,
            Path::new("/clip.mkv"),
            &timestamps,
            2,
            2,
            &Codec::H264,
            None,
            Some(true),
            &conc,
            Cancel::default(),
            false,
        )
        .expect("software-only grid decode must not touch the -hwaccel stub failure branch");

        assert_eq!(frames.len(), timestamps.len());
        for f in &frames {
            assert_eq!(f.pixels, vec![1, 2, 3, 4]);
        }
    }

    fn missing_ffmpeg() -> FfmpegBinaries {
        FfmpegBinaries::new(
            PathBuf::from("/no/such/dupesift-stub-ffmpeg-batch"),
            PathBuf::from("/no/such/dupesift-stub-ffprobe-batch"),
        )
    }

    #[test]
    #[cfg(windows)]
    fn decode_window_batch_falls_back_per_frame_when_batch_exits_nonzero() {
        let dir = tempfile::tempdir().expect("tempdir");
        let frame = dir.path().join("frame.raw");
        std::fs::write(&frame, [11u8, 22, 33, 44]).expect("write frame");
        let bins = stub_ffmpeg(dir.path(), &frame, true);

        let window = [2500u64, 5000, 7500];
        let frames = decode_window_batch(
            &bins,
            Path::new("/clip.webm"),
            &window,
            2,
            2,
            Cancel::default(),
            false,
        )
        .expect("exit≠0 batch must fall back per-frame, not error");

        assert_eq!(frames.len(), window.len());
        for (f, &ts) in frames.iter().zip(window.iter()) {
            assert_eq!(f.timestamp_ms, ts, "per-frame fallback must stamp grid ts");
            assert_eq!(f.pixels, vec![11, 22, 33, 44]);
            assert_eq!((f.width, f.height), (2, 2));
        }
    }

    #[test]
    #[cfg(windows)]
    fn decode_window_batch_falls_back_per_frame_when_batch_output_is_ragged() {
        let dir = tempfile::tempdir().expect("tempdir");
        let frame = dir.path().join("frame.raw");
        std::fs::write(&frame, [9u8, 9, 9, 9]).expect("write frame");
        let bins = stub_ffmpeg(dir.path(), &frame, false);

        let window = [0u64, 2500, 5000];
        let frames = decode_window_batch(
            &bins,
            Path::new("/clip.webm"),
            &window,
            2,
            2,
            Cancel::default(),
            false,
        )
        .expect("count-mismatch batch must fall back per-frame");
        assert_eq!(frames.len(), window.len());
        for (f, &ts) in frames.iter().zip(window.iter()) {
            assert_eq!(f.timestamp_ms, ts);
            assert_eq!(f.pixels, vec![9, 9, 9, 9]);
        }
    }

    #[test]
    fn decode_window_batch_propagates_error_when_per_frame_also_fails() {
        let bins = missing_ffmpeg();
        let window = [0u64, 2500];
        let err = decode_window_batch(
            &bins,
            Path::new("/clip.webm"),
            &window,
            2,
            2,
            Cancel::default(),
            false,
        )
        .expect_err("undecodable window must error after per-frame also fails");
        assert!(
            matches!(err, Error::Io(_) | Error::Decode(_)),
            "expected a spawn/decode error from the per-frame fallback, got {err:?}"
        );
    }

    #[test]
    fn decode_window_batch_empty_window_is_ok_empty_without_spawning() {
        let bins = missing_ffmpeg();
        let frames = decode_window_batch(
            &bins,
            Path::new("/clip.webm"),
            &[],
            2,
            2,
            Cancel::default(),
            false,
        )
        .expect("empty window must be Ok(empty)");
        assert!(frames.is_empty());
    }

    #[test]
    fn decode_window_batch_zero_dimension_errors_before_spawning() {
        let bins = missing_ffmpeg();
        let err = decode_window_batch(
            &bins,
            Path::new("/clip.webm"),
            &[0],
            0,
            10,
            Cancel::default(),
            false,
        )
        .expect_err("zero dimension must error");
        assert!(matches!(err, Error::Decode(_)), "got {err:?}");
    }

    const BATCHABLE_PX: u64 = 320 * 180;

    fn batches(
        codec: &Codec,
        fps_x1000: Option<u32>,
        has_b_frames: Option<bool>,
        frame_px: u64,
    ) -> bool {
        use_batch_path(
            &ContainerKind::Mp4,
            codec,
            fps_x1000,
            has_b_frames,
            frame_px,
        )
    }

    #[test]
    fn use_batch_path_only_for_intervals_below_the_grid() {
        for codec in [Codec::Av1, Codec::Vp9] {
            assert!(
                batches(&codec, Some(24_000), None, BATCHABLE_PX),
                "{codec:?} 24fps"
            );
            assert!(
                batches(&codec, Some(29_970), None, BATCHABLE_PX),
                "{codec:?} 29.97fps"
            );
            assert!(
                batches(&codec, Some(2000), None, BATCHABLE_PX),
                "{codec:?} 2fps"
            );
            assert!(
                !batches(&codec, Some(1000), None, BATCHABLE_PX),
                "{codec:?} 1fps"
            );
            assert!(
                !batches(&codec, Some(250), None, BATCHABLE_PX),
                "{codec:?} 0.25fps"
            );
            assert!(
                !batches(&codec, None, None, BATCHABLE_PX),
                "{codec:?} unknown"
            );
            assert!(
                !batches(&codec, Some(0), None, BATCHABLE_PX),
                "{codec:?} zero"
            );
        }
    }

    #[test]
    fn use_batch_path_excludes_bframe_and_unmodelled_codecs() {
        for bf in [None, Some(false), Some(true)] {
            assert!(
                !batches(&Codec::Mpeg2, Some(24_000), bf, BATCHABLE_PX),
                "mpeg2 {bf:?}"
            );
            assert!(
                !batches(
                    &Codec::Other("prores".into()),
                    Some(24_000),
                    bf,
                    BATCHABLE_PX
                ),
                "prores {bf:?}"
            );
        }
    }

    #[test]
    fn use_batch_path_h264_h265_only_without_b_frames() {
        for codec in [Codec::H264, Codec::H265] {
            assert!(
                batches(&codec, Some(24_000), Some(false), BATCHABLE_PX),
                "{codec:?} bf=false 24fps"
            );
            assert!(
                !batches(&codec, Some(24_000), Some(true), BATCHABLE_PX),
                "{codec:?} bf=true 24fps"
            );
            assert!(
                !batches(&codec, Some(24_000), None, BATCHABLE_PX),
                "{codec:?} bf=unknown 24fps"
            );
            assert!(
                !batches(&codec, Some(250), Some(false), BATCHABLE_PX),
                "{codec:?} bf=false 0.25fps"
            );
        }
    }

    #[test]
    fn use_batch_path_excludes_decode_dominated_large_frames() {
        let threshold = BATCH_MAX_FRAME_PX;
        let batchable = [
            (Codec::Av1, None),
            (Codec::Vp9, None),
            (Codec::H264, Some(false)),
            (Codec::H265, Some(false)),
        ];
        for (codec, bf) in &batchable {
            assert!(
                batches(codec, Some(24_000), *bf, threshold - 1),
                "{codec:?} just-below threshold must batch"
            );
            assert!(
                !batches(codec, Some(24_000), *bf, threshold),
                "{codec:?} at threshold must be per-frame"
            );
            assert!(
                batches(codec, Some(25_000), *bf, 720 * 960),
                "{codec:?} 720x960 control must batch"
            );
            assert!(
                !batches(codec, Some(25_000), *bf, 2160 * 2794),
                "{codec:?} V1 2160x2794 must be per-frame"
            );
        }
    }

    #[test]
    fn use_batch_path_matroska_containers_always_per_frame() {
        let batch_eligible = [
            (Codec::Av1, None),
            (Codec::Vp9, None),
            (Codec::H264, Some(false)),
            (Codec::H265, Some(false)),
        ];
        for (codec, bf) in &batch_eligible {
            assert!(
                use_batch_path(&ContainerKind::Mp4, codec, Some(24_000), *bf, BATCHABLE_PX),
                "{codec:?} must batch on MP4 (control)"
            );
            for matroska in [ContainerKind::Mkv, ContainerKind::WebM] {
                assert!(
                    !use_batch_path(&matroska, codec, Some(24_000), *bf, BATCHABLE_PX),
                    "{codec:?} must route per-frame on {matroska:?}"
                );
            }
        }
    }

    #[test]
    fn use_batch_path_non_matroska_containers_unaffected() {
        for container in [
            ContainerKind::Mp4,
            ContainerKind::Mov,
            ContainerKind::ThreeGp,
        ] {
            assert!(
                use_batch_path(&container, &Codec::Vp9, Some(24_000), None, BATCHABLE_PX),
                "VP9 24fps must batch on {container:?}"
            );
        }
        assert!(
            use_batch_path(
                &ContainerKind::UnsupportedFastPath("ts".into()),
                &Codec::Vp9,
                Some(24_000),
                None,
                BATCHABLE_PX
            ),
            "VP9 still batches on an unmodelled non-Matroska container (.ts) — not gated by "
        );
        assert!(
            !use_batch_path(
                &ContainerKind::UnsupportedFastPath("ts".into()),
                &Codec::Mpeg2,
                Some(24_000),
                None,
                BATCHABLE_PX
            ),
            "MPEG-2 stays per-frame by codec gate regardless of container"
        );
    }
}
