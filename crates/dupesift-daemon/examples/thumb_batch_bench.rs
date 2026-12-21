//! Evidence thumbnail batch-vs-separate extraction break-even benchmark (P2-5).
//!
//! Compares extracting multiple nearby canonical evidence timestamps from the same video:
//! 1. `separate`: current production path (`probe_for_decode` + `decode_canonical_sample_at_cancel`
//!    + `encode_thumbnail` per timestamp; spawns 2 FFmpeg processes per timestamp).
//! 2. `separate_shared_anchor`: 1 shared `probe_head_anchor` + separate anchored-seek FFmpeg per
//!    timestamp (isolates anchor-caching vs process/decode batching).
//! 3. `batch_single_pass`: 1 shared `probe_head_anchor` + 1 FFmpeg continuous decode from
//!    `t_0 - lead_in` to `t_{k-1}` selecting all `k` canonical timestamps in one pass.
//! 4. `batch_multi_seek`: 1 shared `probe_head_anchor` + 1 FFmpeg process with `k` independent
//!    `-ss ... -i <path>` inputs concatenated into one grayscale stream.
//!
//! Target timestamps are picked from the video's actual canonical sparse sample stream (via the
//! production sparse decode path) nearest to the requested start and interval, so every method
//! extracts real canonical evidence samples and verifies byte-for-byte JPEG parity against
//! `separate`. Real encoded inputs only (no synthetic test patterns).
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines
)]

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use dupesift_core::{Error, Result};
use dupesift_daemon::indexing::DEFAULT_FALLBACK_DECODE_BUDGET;
use dupesift_parser::cancel::Cancel;
use dupesift_parser::decode::{
    decode_canonical_sample_at_cancel, decode_sparse_budgets_streaming_preprobed_with_hwaccel,
    probe_for_decode,
};
use dupesift_parser::fallback::{
    DecodeConcurrency, FfmpegBinaries, RESET_COLOR_TAGS, format_seconds, hide_console_window,
    video_decode_threads,
};
use dupesift_thumb::{GrayView, ThumbnailOptions, encode_thumbnail};
use serde::Serialize;

const INITIAL_SEEK_LEAD_IN_MS: u64 = 2_000;
const MAX_SEEK_ATTEMPTS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeadAnchor {
    time_base: (u64, u64),
    start_pts: i64,
}

#[derive(Debug, Clone, Serialize)]
struct GopStats {
    file_name: String,
    codec: String,
    width: u32,
    height: u32,
    fps: String,
    duration_s: f64,
    keyframe_count: usize,
    avg_gop_s: f64,
    median_gop_s: f64,
    max_gop_s: f64,
}

#[derive(Debug, Clone)]
struct BenchSamples {
    ms: Vec<f64>,
}

impl BenchSamples {
    fn new() -> Self {
        Self { ms: Vec::new() }
    }

    fn record(&mut self, elapsed: Duration) {
        self.ms.push(elapsed.as_secs_f64() * 1000.0);
    }

    fn median_ms(&self) -> f64 {
        if self.ms.is_empty() {
            return 0.0;
        }
        let mut sorted = self.ms.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        sorted[sorted.len() / 2]
    }

    fn rounded_ms(&self) -> Vec<f64> {
        self.ms.iter().map(|v| (v * 10.0).round() / 10.0).collect()
    }
}

#[derive(Debug, Serialize)]
struct CellReport {
    requested_interval_s: u64,
    actual_interval_avg_s: Option<f64>,
    actual_interval_min_s: Option<f64>,
    actual_interval_max_s: Option<f64>,
    count: usize,
    timestamps_ms: Vec<u64>,
    separate_median_ms: Option<f64>,
    shared_anchor_median_ms: Option<f64>,
    single_pass_median_ms: Option<f64>,
    multi_seek_median_ms: Option<f64>,
    single_vs_separate: Option<f64>,
    multi_vs_separate: Option<f64>,
    shared_vs_separate: Option<f64>,
    parity_ok: bool,
    seek_hits: usize,
    multi_seek_overshoot_retries: usize,
    separate_raw_ms: Vec<f64>,
    shared_anchor_raw_ms: Vec<f64>,
    single_pass_raw_ms: Vec<f64>,
    multi_seek_raw_ms: Vec<f64>,
    error: Option<String>,
}

impl CellReport {
    fn failed(
        requested_interval_s: u64,
        count: usize,
        timestamps_ms: Vec<u64>,
        err: String,
    ) -> Self {
        let (avg, min, max) = actual_interval_stats(&timestamps_ms);
        Self {
            requested_interval_s,
            actual_interval_avg_s: avg,
            actual_interval_min_s: min,
            actual_interval_max_s: max,
            count,
            timestamps_ms,
            separate_median_ms: None,
            shared_anchor_median_ms: None,
            single_pass_median_ms: None,
            multi_seek_median_ms: None,
            single_vs_separate: None,
            multi_vs_separate: None,
            shared_vs_separate: None,
            parity_ok: false,
            seek_hits: 0,
            multi_seek_overshoot_retries: 0,
            separate_raw_ms: Vec::new(),
            shared_anchor_raw_ms: Vec::new(),
            single_pass_raw_ms: Vec::new(),
            multi_seek_raw_ms: Vec::new(),
            error: Some(err),
        }
    }
}

#[derive(Debug, Serialize)]
struct VideoReport {
    input: GopStats,
    canonical_sample_count: usize,
    cells: Vec<CellReport>,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct FullReport {
    video_decode_threads: usize,
    runs_per_cell: usize,
    start_ms: u64,
    intervals_s: Vec<u64>,
    counts: Vec<usize>,
    videos: Vec<VideoReport>,
}

fn gray_filter() -> String {
    format!("{RESET_COLOR_TAGS},format=gray")
}

fn append_canonical_input_args(args: &mut Vec<OsString>, seek_ms: Option<u64>, path: &Path) {
    if let Some(ms) = seek_ms {
        args.push("-ss".into());
        args.push(format_seconds(ms).into());
    }
    for flag in ["-skip_frame", "noref"] {
        args.push(flag.into());
    }
    args.push("-threads:v".into());
    args.push(video_decode_threads().to_string().into());
    args.push("-i".into());
    args.push(path.as_os_str().to_owned());
}

fn append_raw_gray_thread_limits(args: &mut Vec<OsString>) {
    for flag in ["-filter_threads", "1", "-threads:v", "1"] {
        args.push(flag.into());
    }
}

fn append_framecrc_output_args(args: &mut Vec<OsString>, max_frames: Option<u32>, dest: &str) {
    append_raw_gray_thread_limits(args);
    args.extend(
        [
            "-enc_time_base",
            "filter",
            "-fps_mode",
            "passthrough",
            "-avoid_negative_ts",
            "disabled",
            "-fflags",
            "+flush_packets",
        ]
        .map(OsString::from),
    );
    if let Some(frames) = max_frames {
        args.push("-frames:v".into());
        args.push(frames.to_string().into());
    }
    args.extend(["-c:v", "rawvideo", "-f", "framecrc", dest].map(OsString::from));
}

fn append_raw_gray_output_args(args: &mut Vec<OsString>, max_frames: Option<u32>) {
    if let Some(frames) = max_frames {
        args.push("-frames:v".into());
        args.push(frames.to_string().into());
    }
    append_raw_gray_thread_limits(args);
    for flag in [
        "-fps_mode",
        "passthrough",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "gray",
        "-",
    ] {
        args.push(flag.into());
    }
}

fn parse_framecrc_tb_line(line: &str) -> Option<(usize, (u64, u64))> {
    let rest = line.trim().strip_prefix("#tb ")?;
    let (stream_str, after) = rest.split_once(':')?;
    let stream_idx: usize = stream_str.trim().parse().ok()?;
    let token = after.split_whitespace().next()?;
    let (num, den) = token.split_once('/')?;
    let num: u64 = num.parse().ok()?;
    let den: u64 = den.parse().ok()?;
    (num > 0 && den > 0).then_some((stream_idx, (num, den)))
}

fn is_framecrc_ts_or_na(field: &str) -> bool {
    field == "N/A" || field.parse::<i64>().is_ok()
}

fn parse_framecrc_frame_line(line: &str) -> Option<(usize, i64)> {
    let mut fields = line.split(',');
    let stream_idx: usize = fields.next()?.trim().parse().ok()?;
    if !is_framecrc_ts_or_na(fields.next()?.trim()) {
        return None;
    }
    let pts: i64 = fields.next()?.trim().parse().ok()?;
    if !is_framecrc_ts_or_na(fields.next()?.trim()) {
        return None;
    }
    let size: u64 = fields.next()?.trim().parse().ok()?;
    let crc = fields.next()?.trim();
    if size == 0 || crc.strip_prefix("0x").is_none_or(str::is_empty) {
        return None;
    }
    Some((stream_idx, pts))
}

fn parse_framecrc_frames(bytes: &[u8]) -> Vec<(usize, (u64, u64), i64)> {
    let text = String::from_utf8_lossy(bytes);
    let mut tbs = std::collections::HashMap::<usize, (u64, u64)>::new();
    let mut frames = Vec::new();
    for line in text.lines() {
        if let Some((idx, tb)) = parse_framecrc_tb_line(line) {
            tbs.insert(idx, tb);
        } else if let Some((idx, pts)) = parse_framecrc_frame_line(line)
            && let Some(&tb) = tbs.get(&idx)
        {
            frames.push((idx, tb, pts));
        }
    }
    frames
}

fn pts_to_ms(pts: i64, tb_num: u64, tb_den: u64) -> u64 {
    if pts <= 0 || tb_den == 0 {
        return 0;
    }
    let num = u128::from(pts.unsigned_abs()) * u128::from(tb_num) * 1000;
    let den = u128::from(tb_den);
    u64::try_from((num + den / 2) / den).unwrap_or(u64::MAX)
}

fn pts_to_signed_ms(pts: i64, tb_num: u64, tb_den: u64) -> Option<i64> {
    if tb_den == 0 {
        return None;
    }
    let den = i128::from(tb_den);
    let num = i128::from(pts)
        .checked_mul(i128::from(tb_num))?
        .checked_mul(1_000)?;
    let rounded = if num >= 0 {
        (num + den / 2) / den
    } else {
        (num - den / 2) / den
    };
    i64::try_from(rounded).ok()
}

fn min_delta_pts_for_ms(target_ms: u64, tb_num: u64, tb_den: u64) -> Option<i64> {
    if target_ms == 0 {
        return Some(0);
    }
    if tb_num == 0 || tb_den == 0 {
        return None;
    }
    let step = u128::from(tb_num).checked_mul(1_000)?;
    let target_scaled = u128::from(target_ms).checked_mul(u128::from(tb_den))?;
    let needed = target_scaled.saturating_sub(u128::from(tb_den / 2));
    i64::try_from(needed.div_ceil(step)).ok()
}

/// Collects actual canonical sparse sample timestamps using the production sparse decode path,
/// stopping once past `stop_after_ms` to avoid decoding unused tail footage.
fn collect_canonical_sample_timestamps(
    bins: &FfmpegBinaries,
    path: &Path,
    stop_after_ms: u64,
) -> Result<Vec<u64>> {
    let meta = probe_for_decode(bins, path, Cancel::default())?;
    let mut timestamps = Vec::new();
    let mut stopped_early = false;
    let result = decode_sparse_budgets_streaming_preprobed_with_hwaccel(
        bins,
        path,
        &meta,
        DEFAULT_FALLBACK_DECODE_BUDGET,
        &DecodeConcurrency::new(1),
        Cancel::default(),
        false,
        |frame| {
            timestamps.push(frame.timestamp_ms);
            if frame.timestamp_ms > stop_after_ms {
                stopped_early = true;
                return Err(Error::Cancelled);
            }
            Ok(())
        },
    );
    match result {
        Ok(()) => {}
        Err(Error::Cancelled) if stopped_early => {}
        Err(err) => return Err(err),
    }
    timestamps.sort_unstable();
    timestamps.dedup();
    Ok(timestamps)
}

/// Picks `count` strictly increasing canonical sample timestamps nearest to
/// `start_ms + i * interval_s * 1000`.
fn select_canonical_timestamps(
    samples: &[u64],
    start_ms: u64,
    interval_s: u64,
    count: usize,
) -> Option<Vec<u64>> {
    if count == 0 || samples.len() < count {
        return None;
    }
    let mut chosen = Vec::with_capacity(count);
    let mut min_idx = 0usize;
    for i in 0..count {
        let remaining_after = count - 1 - i;
        if min_idx + remaining_after >= samples.len() {
            return None;
        }
        let max_idx_exclusive = samples.len() - remaining_after;
        let desired = start_ms.saturating_add((i as u64).saturating_mul(interval_s * 1_000));
        let slice = &samples[min_idx..max_idx_exclusive];
        let rel = match slice.binary_search(&desired) {
            Ok(pos) => pos,
            Err(pos) => {
                if pos == 0 {
                    0
                } else if pos >= slice.len() {
                    slice.len() - 1
                } else {
                    let prev_diff = desired.abs_diff(slice[pos - 1]);
                    let next_diff = slice[pos].abs_diff(desired);
                    if prev_diff <= next_diff { pos - 1 } else { pos }
                }
            }
        };
        let picked_idx = min_idx + rel;
        chosen.push(samples[picked_idx]);
        min_idx = picked_idx + 1;
    }
    Some(chosen)
}

fn actual_interval_stats(timestamps: &[u64]) -> (Option<f64>, Option<f64>, Option<f64>) {
    if timestamps.len() < 2 {
        return (None, None, None);
    }
    let gaps_s: Vec<f64> = timestamps
        .windows(2)
        .map(|w| w[1].saturating_sub(w[0]) as f64 / 1000.0)
        .collect();
    let avg = gaps_s.iter().sum::<f64>() / gaps_s.len() as f64;
    let min = gaps_s.iter().copied().fold(f64::INFINITY, f64::min);
    let max = gaps_s.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    (Some(avg), Some(min), Some(max))
}

fn probe_head_anchor(bins: &FfmpegBinaries, path: &Path) -> Result<HeadAnchor> {
    let mut args: Vec<OsString> = [
        "-v",
        "error",
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-copyts",
        "-start_at_zero",
    ]
    .map(OsString::from)
    .into();
    append_canonical_input_args(&mut args, None, path);
    args.extend(["-map", "0:v:0", "-an", "-vf"].map(OsString::from));
    args.push(format!("{},crop=1:1:0:0", gray_filter()).into());
    append_framecrc_output_args(&mut args, Some(1), "pipe:1");

    let mut cmd = Command::new(bins.ffmpeg());
    let output = hide_console_window(&mut cmd)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(Error::Io)?;
    if !output.status.success() {
        return Err(Error::Decode(format!(
            "head anchor failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let frames = parse_framecrc_frames(&output.stdout);
    let &(_, time_base, start_pts) = frames
        .first()
        .ok_or_else(|| Error::Decode("head anchor missing framecrc output".into()))?;
    Ok(HeadAnchor {
        time_base,
        start_pts,
    })
}

fn probe_format_duration_s(bins: &FfmpegBinaries, path: &Path) -> f64 {
    let mut cmd = Command::new(bins.ffprobe());
    hide_console_window(&mut cmd)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .ok()
        .and_then(|out| {
            String::from_utf8_lossy(&out.stdout)
                .trim()
                .parse::<f64>()
                .ok()
        })
        .unwrap_or(0.0)
}

fn probe_gop_stats(bins: &FfmpegBinaries, path: &Path) -> Result<GopStats> {
    let mut stream_cmd = Command::new(bins.ffprobe());
    let stream_out = hide_console_window(&mut stream_cmd)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name,width,height,r_frame_rate,duration",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(Error::Io)?;
    let stream_line = String::from_utf8_lossy(&stream_out.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    let cols: Vec<&str> = stream_line.split(',').collect();
    if cols.len() < 4 {
        return Err(Error::Decode(format!(
            "ffprobe stream metadata unexpected: {stream_line}"
        )));
    }
    let codec = cols[0].to_owned();
    let width: u32 = cols[1].parse().unwrap_or(0);
    let height: u32 = cols[2].parse().unwrap_or(0);
    let fps = cols[3].to_owned();
    let duration_s: f64 = cols
        .get(4)
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or_else(|| probe_format_duration_s(bins, path));

    let mut key_cmd = Command::new(bins.ffprobe());
    let key_out = hide_console_window(&mut key_cmd)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-skip_frame",
            "nokey",
            "-show_entries",
            "packet=pts_time,flags",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(Error::Io)?;
    let mut key_pts = Vec::new();
    for line in String::from_utf8_lossy(&key_out.stdout).lines() {
        let mut parts = line.split(',');
        let Some(pts_str) = parts.next() else {
            continue;
        };
        let Some(flags) = parts.next() else {
            continue;
        };
        if flags.contains('K')
            && let Ok(val) = pts_str.trim().parse::<f64>()
        {
            key_pts.push(val);
        }
    }
    key_pts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut gaps: Vec<f64> = key_pts
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|&g| g > 0.0)
        .collect();
    gaps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let avg_gop_s = if gaps.is_empty() {
        0.0
    } else {
        gaps.iter().sum::<f64>() / gaps.len() as f64
    };
    let median_gop_s = if gaps.is_empty() {
        0.0
    } else {
        gaps[gaps.len() / 2]
    };
    let max_gop_s = gaps.last().copied().unwrap_or(0.0);
    let file_name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    Ok(GopStats {
        file_name,
        codec,
        width,
        height,
        fps,
        duration_s,
        keyframe_count: key_pts.len(),
        avg_gop_s,
        median_gop_s,
        max_gop_s,
    })
}

/// Method 1: current production evidence path (`probe_for_decode` + `decode_canonical_sample_at_cancel`
/// + `encode_thumbnail`) called independently per timestamp.
fn extract_separate(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamps: &[u64],
    options: ThumbnailOptions,
) -> Result<(Vec<Vec<u8>>, usize)> {
    let mut jpegs = Vec::with_capacity(timestamps.len());
    let mut seek_hits = 0usize;
    for &ts_ms in timestamps {
        let meta = probe_for_decode(bins, path, Cancel::default())?;
        let decoded = decode_canonical_sample_at_cancel(
            bins,
            path,
            &meta,
            DEFAULT_FALLBACK_DECODE_BUDGET,
            ts_ms,
            Cancel::default(),
        )?;
        if decoded.used_seek() {
            seek_hits += 1;
        }
        let frame = decoded.frame();
        let jpeg = encode_thumbnail(
            GrayView {
                width: frame.width,
                height: frame.height,
                pixels: &frame.pixels,
            },
            options,
        )?;
        jpegs.push(jpeg);
    }
    Ok((jpegs, seek_hits))
}

fn run_single_anchored_seek(
    bins: &FfmpegBinaries,
    path: &Path,
    width: u32,
    height: u32,
    target_ms: u64,
    anchor: HeadAnchor,
) -> Result<Vec<u8>> {
    let frame_len = (width as usize) * (height as usize);
    let (tb_num, tb_den) = anchor.time_base;
    let min_raw_pts = anchor
        .start_pts
        .checked_add(
            min_delta_pts_for_ms(target_ms, tb_num, tb_den)
                .ok_or_else(|| Error::Decode("invalid time_base".into()))?,
        )
        .ok_or_else(|| Error::Decode("min_raw_pts overflow".into()))?;
    let start_offset_ms = pts_to_signed_ms(anchor.start_pts, tb_num, tb_den)
        .ok_or_else(|| Error::Decode("start_offset_ms overflow".into()))?;
    let target_saz_ms = u64::try_from((i128::from(target_ms) + i128::from(start_offset_ms)).max(0))
        .unwrap_or(u64::MAX);

    let mut lead_in_ms = INITIAL_SEEK_LEAD_IN_MS;
    for _ in 0..MAX_SEEK_ATTEMPTS {
        let seek_saz_ms = target_saz_ms.saturating_sub(lead_in_ms);
        let mut args: Vec<OsString> = [
            "-v",
            "quiet",
            "-hide_banner",
            "-nostdin",
            "-nostats",
            "-copyts",
            "-start_at_zero",
        ]
        .map(OsString::from)
        .into();
        append_canonical_input_args(&mut args, Some(seek_saz_ms), path);
        args.push("-filter_complex".into());
        args.push(
            format!(
                "[0:v:0]select='gte(pts,{min_raw_pts})',{gray},split=2[p][m0];[m0]crop=1:1:0:0[m]",
                gray = gray_filter()
            )
            .into(),
        );
        args.extend(["-map", "[m]", "-an"].map(OsString::from));
        append_framecrc_output_args(&mut args, Some(1), "pipe:2");
        args.extend(["-map", "[p]", "-an"].map(OsString::from));
        append_raw_gray_output_args(&mut args, Some(1));

        let mut cmd = Command::new(bins.ffmpeg());
        let output = hide_console_window(&mut cmd)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(Error::Io)?;
        if output.stdout.len() == frame_len
            && let Some(&(_, tb, raw_pts)) = parse_framecrc_frames(&output.stderr).first()
            && tb == anchor.time_base
        {
            let delta = raw_pts - anchor.start_pts;
            let canonical_ms = pts_to_ms(delta, tb.0, tb.1);
            if canonical_ms == target_ms {
                return Ok(output.stdout);
            }
            if canonical_ms > target_ms {
                let seek_canonical_ms = target_ms.saturating_sub(lead_in_ms);
                let overshoot = canonical_ms.saturating_sub(seek_canonical_ms);
                lead_in_ms = lead_in_ms
                    .saturating_mul(4)
                    .max(overshoot.saturating_add(INITIAL_SEEK_LEAD_IN_MS));
                continue;
            }
        }
        lead_in_ms = lead_in_ms.saturating_mul(4);
    }
    Err(Error::Decode(format!(
        "shared-anchor seek failed for target {target_ms}ms"
    )))
}

/// Method 2 (diagnostic): 1 shared `probe_for_decode` + 1 shared `probe_head_anchor`,
/// then separate anchored-seek FFmpeg per timestamp.
fn extract_separate_shared_anchor(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamps: &[u64],
    options: ThumbnailOptions,
) -> Result<Vec<Vec<u8>>> {
    let meta = probe_for_decode(bins, path, Cancel::default())?;
    let anchor = probe_head_anchor(bins, path)?;
    let mut jpegs = Vec::with_capacity(timestamps.len());
    for &ts_ms in timestamps {
        let pixels = run_single_anchored_seek(
            bins,
            path,
            meta.resolution.width,
            meta.resolution.height,
            ts_ms,
            anchor,
        )?;
        jpegs.push(encode_thumbnail(
            GrayView {
                width: meta.resolution.width,
                height: meta.resolution.height,
                pixels: &pixels,
            },
            options,
        )?);
    }
    Ok(jpegs)
}

/// Method 3: 1 shared `probe_head_anchor` + 1 FFmpeg continuous decode from `t_0 - lead_in`
/// selecting all `k` canonical timestamps in a single pass.
fn extract_batch_single_pass(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamps: &[u64],
    options: ThumbnailOptions,
) -> Result<Vec<Vec<u8>>> {
    let meta = probe_for_decode(bins, path, Cancel::default())?;
    let width = meta.resolution.width;
    let height = meta.resolution.height;
    let frame_len = (width as usize) * (height as usize);
    let anchor = probe_head_anchor(bins, path)?;
    let (tb_num, tb_den) = anchor.time_base;

    let mut min_raw_pts = Vec::with_capacity(timestamps.len());
    for &ts_ms in timestamps {
        let delta = min_delta_pts_for_ms(ts_ms, tb_num, tb_den)
            .ok_or_else(|| Error::Decode("invalid time_base".into()))?;
        let raw = anchor
            .start_pts
            .checked_add(delta)
            .ok_or_else(|| Error::Decode("min_raw_pts overflow".into()))?;
        min_raw_pts.push(raw);
    }

    let mut select_expr = String::new();
    for (idx, &pts) in min_raw_pts.iter().enumerate() {
        if idx == 0 {
            let _ = write!(select_expr, "isnan(prev_selected_pts)*gte(pts,{pts})");
        } else {
            let _ = write!(select_expr, "+lt(prev_selected_pts,{pts})*gte(pts,{pts})");
        }
    }

    let start_offset_ms = pts_to_signed_ms(anchor.start_pts, tb_num, tb_den)
        .ok_or_else(|| Error::Decode("start_offset_ms overflow".into()))?;
    let first_ts = timestamps[0];
    let first_saz_ms = u64::try_from((i128::from(first_ts) + i128::from(start_offset_ms)).max(0))
        .unwrap_or(u64::MAX);
    let count_u32 = u32::try_from(timestamps.len())
        .map_err(|_| Error::Decode("timestamp count exceeds u32".into()))?;

    let mut lead_in_ms = INITIAL_SEEK_LEAD_IN_MS;
    for _ in 0..MAX_SEEK_ATTEMPTS {
        let seek_saz_ms = first_saz_ms.saturating_sub(lead_in_ms);
        let mut args: Vec<OsString> = [
            "-v",
            "quiet",
            "-hide_banner",
            "-nostdin",
            "-nostats",
            "-copyts",
            "-start_at_zero",
        ]
        .map(OsString::from)
        .into();
        append_canonical_input_args(&mut args, Some(seek_saz_ms), path);
        args.push("-filter_complex".into());
        args.push(
            format!(
                "[0:v:0]select='{select_expr}',{gray},split=2[p][m0];[m0]crop=1:1:0:0[m]",
                gray = gray_filter()
            )
            .into(),
        );
        args.extend(["-map", "[m]", "-an"].map(OsString::from));
        append_framecrc_output_args(&mut args, Some(count_u32), "pipe:2");
        args.extend(["-map", "[p]", "-an"].map(OsString::from));
        append_raw_gray_output_args(&mut args, Some(count_u32));

        let mut cmd = Command::new(bins.ffmpeg());
        let output = hide_console_window(&mut cmd)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(Error::Io)?;
        let expected_bytes = frame_len * timestamps.len();
        let parsed = parse_framecrc_frames(&output.stderr);
        if output.stdout.len() == expected_bytes && parsed.len() == timestamps.len() {
            let mut all_match = true;
            let mut first_overshoot = None;
            for (i, &(_, tb, raw_pts)) in parsed.iter().enumerate() {
                if tb != anchor.time_base {
                    return Err(Error::Decode("batch_single_pass time_base mismatch".into()));
                }
                let canonical_ms = pts_to_ms(raw_pts - anchor.start_pts, tb.0, tb.1);
                if canonical_ms != timestamps[i] {
                    all_match = false;
                    if i == 0 && canonical_ms > first_ts {
                        first_overshoot = Some(canonical_ms);
                    }
                    break;
                }
            }
            if all_match {
                let mut jpegs = Vec::with_capacity(timestamps.len());
                for i in 0..timestamps.len() {
                    let slice = &output.stdout[i * frame_len..(i + 1) * frame_len];
                    jpegs.push(encode_thumbnail(
                        GrayView {
                            width,
                            height,
                            pixels: slice,
                        },
                        options,
                    )?);
                }
                return Ok(jpegs);
            }
            if let Some(landed) = first_overshoot {
                let seek_canonical = first_ts.saturating_sub(lead_in_ms);
                let overshoot = landed.saturating_sub(seek_canonical);
                lead_in_ms = lead_in_ms
                    .saturating_mul(4)
                    .max(overshoot.saturating_add(INITIAL_SEEK_LEAD_IN_MS));
                continue;
            }
        }
        lead_in_ms = lead_in_ms.saturating_mul(4);
    }
    Err(Error::Decode(
        "batch_single_pass failed to extract exact canonical timestamps".into(),
    ))
}

/// Method 4: 1 shared `probe_head_anchor` + 1 FFmpeg process with `k` independent
/// `-ss <seek_i> -i <path>` inputs concatenated into a single grayscale output stream.
/// Returns `(jpegs, overshoot_retries)`. Fails loudly if the multi-seek FFmpeg invocation itself
/// exits non-zero or emits unexpected byte count.
fn extract_batch_multi_seek(
    bins: &FfmpegBinaries,
    path: &Path,
    timestamps: &[u64],
    options: ThumbnailOptions,
) -> Result<(Vec<Vec<u8>>, usize)> {
    let meta = probe_for_decode(bins, path, Cancel::default())?;
    let width = meta.resolution.width;
    let height = meta.resolution.height;
    let frame_len = (width as usize) * (height as usize);
    let anchor = probe_head_anchor(bins, path)?;
    let (tb_num, tb_den) = anchor.time_base;
    let start_offset_ms = pts_to_signed_ms(anchor.start_pts, tb_num, tb_den)
        .ok_or_else(|| Error::Decode("start_offset_ms overflow".into()))?;

    let mut min_raw_pts = Vec::with_capacity(timestamps.len());
    let mut target_saz_ms = Vec::with_capacity(timestamps.len());
    for &ts_ms in timestamps {
        let delta = min_delta_pts_for_ms(ts_ms, tb_num, tb_den)
            .ok_or_else(|| Error::Decode("invalid time_base".into()))?;
        let raw = anchor
            .start_pts
            .checked_add(delta)
            .ok_or_else(|| Error::Decode("min_raw_pts overflow".into()))?;
        min_raw_pts.push(raw);
        let saz = u64::try_from((i128::from(ts_ms) + i128::from(start_offset_ms)).max(0))
            .unwrap_or(u64::MAX);
        target_saz_ms.push(saz);
    }

    let mut args: Vec<OsString> = [
        "-v",
        "error",
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-copyts",
        "-start_at_zero",
    ]
    .map(OsString::from)
    .into();
    for &saz_ms in &target_saz_ms {
        let seek_ms = saz_ms.saturating_sub(INITIAL_SEEK_LEAD_IN_MS);
        append_canonical_input_args(&mut args, Some(seek_ms), path);
    }

    let gray = gray_filter();
    let mut fc = String::new();
    for (i, &pts) in min_raw_pts.iter().enumerate() {
        let _ = write!(
            fc,
            "[{i}:v:0]select='gte(pts,{pts})',{gray},trim=end_frame=1,split=2[p{i}][m0_{i}];[m0_{i}]crop=1:1:0:0[m{i}];"
        );
    }
    for i in 0..timestamps.len() {
        let _ = write!(fc, "[p{i}]");
    }
    let _ = write!(fc, "concat=n={}:v=1:a=0[out]", timestamps.len());
    args.push("-filter_complex".into());
    args.push(fc.into());

    for i in 0..timestamps.len() {
        args.push("-map".into());
        args.push(format!("[m{i}]").into());
    }
    args.push("-an".into());
    append_framecrc_output_args(&mut args, None, "pipe:2");
    args.extend(["-map", "[out]", "-an"].map(OsString::from));
    append_raw_gray_output_args(&mut args, None);

    let mut cmd = Command::new(bins.ffmpeg());
    let output = hide_console_window(&mut cmd)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(Error::Io)?;

    let expected_bytes = frame_len * timestamps.len();
    if !output.status.success() || output.stdout.len() != expected_bytes {
        return Err(Error::Decode(format!(
            "batch_multi_seek failed (status={}, bytes={}/{expected_bytes}): {}",
            output.status,
            output.stdout.len(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let parsed = parse_framecrc_frames(&output.stderr);
    let mut pts_by_stream = vec![None::<u64>; timestamps.len()];
    for (stream_idx, tb, raw_pts) in parsed {
        if stream_idx < timestamps.len() && tb == anchor.time_base {
            pts_by_stream[stream_idx] = Some(pts_to_ms(raw_pts - anchor.start_pts, tb.0, tb.1));
        }
    }

    let mut jpegs = Vec::with_capacity(timestamps.len());
    let mut overshoot_retries = 0usize;
    for (i, &ts_ms) in timestamps.iter().enumerate() {
        let pixels = match pts_by_stream[i] {
            Some(got) if got == ts_ms => output.stdout[i * frame_len..(i + 1) * frame_len].to_vec(),
            Some(got) if got > ts_ms => {
                overshoot_retries += 1;
                run_single_anchored_seek(bins, path, width, height, ts_ms, anchor)?
            }
            other => {
                return Err(Error::Decode(format!(
                    "batch_multi_seek stream {i} PTS mismatch: expected {ts_ms}ms, got {other:?}"
                )));
            }
        };
        jpegs.push(encode_thumbnail(
            GrayView {
                width,
                height,
                pixels: &pixels,
            },
            options,
        )?);
    }
    Ok((jpegs, overshoot_retries))
}

#[derive(Clone, Copy)]
enum Method {
    Separate,
    SharedAnchor,
    SinglePass,
    MultiSeek,
}

fn measure_cell(
    bins: &FfmpegBinaries,
    video: &Path,
    requested_interval_s: u64,
    count: usize,
    timestamps: Vec<u64>,
    runs: usize,
    options: ThumbnailOptions,
) -> CellReport {
    let methods = [
        Method::Separate,
        Method::SharedAnchor,
        Method::SinglePass,
        Method::MultiSeek,
    ];
    let (actual_avg, actual_min, actual_max) = actual_interval_stats(&timestamps);

    let (separate_jpegs, seek_hits) = match extract_separate(bins, video, &timestamps, options) {
        Ok(val) => val,
        Err(err) => {
            return CellReport::failed(
                requested_interval_s,
                count,
                timestamps,
                format!("separate warmup failed: {err}"),
            );
        }
    };
    let shared_jpegs = match extract_separate_shared_anchor(bins, video, &timestamps, options) {
        Ok(val) => val,
        Err(err) => {
            return CellReport::failed(
                requested_interval_s,
                count,
                timestamps,
                format!("shared-anchor warmup failed: {err}"),
            );
        }
    };
    let single_jpegs = match extract_batch_single_pass(bins, video, &timestamps, options) {
        Ok(val) => val,
        Err(err) => {
            return CellReport::failed(
                requested_interval_s,
                count,
                timestamps,
                format!("single-pass warmup failed: {err}"),
            );
        }
    };
    let (multi_jpegs, mut multi_retries) =
        match extract_batch_multi_seek(bins, video, &timestamps, options) {
            Ok(val) => val,
            Err(err) => {
                return CellReport::failed(
                    requested_interval_s,
                    count,
                    timestamps,
                    format!("multi-seek warmup failed: {err}"),
                );
            }
        };

    let parity_ok = seek_hits == count
        && separate_jpegs == shared_jpegs
        && separate_jpegs == single_jpegs
        && separate_jpegs == multi_jpegs;

    let mut separate_samples = BenchSamples::new();
    let mut shared_samples = BenchSamples::new();
    let mut single_samples = BenchSamples::new();
    let mut multi_samples = BenchSamples::new();

    for round in 0..runs {
        for step in 0..methods.len() {
            let method = methods[(round + step) % methods.len()];
            let t0 = Instant::now();
            match method {
                Method::Separate => match extract_separate(bins, video, &timestamps, options) {
                    Ok((j, hits)) if j.len() == count && hits == count => {
                        separate_samples.record(t0.elapsed());
                    }
                    Ok((j, hits)) => {
                        return CellReport::failed(
                            requested_interval_s,
                            count,
                            timestamps,
                            format!(
                                "separate round {round} mismatch: len={}/{count}, seek_hits={hits}/{count}",
                                j.len()
                            ),
                        );
                    }
                    Err(err) => {
                        return CellReport::failed(
                            requested_interval_s,
                            count,
                            timestamps,
                            format!("separate round {round} failed: {err}"),
                        );
                    }
                },
                Method::SharedAnchor => {
                    match extract_separate_shared_anchor(bins, video, &timestamps, options) {
                        Ok(j) if j.len() == count => shared_samples.record(t0.elapsed()),
                        Ok(j) => {
                            return CellReport::failed(
                                requested_interval_s,
                                count,
                                timestamps,
                                format!("shared-anchor round {round} len={}/{count}", j.len()),
                            );
                        }
                        Err(err) => {
                            return CellReport::failed(
                                requested_interval_s,
                                count,
                                timestamps,
                                format!("shared-anchor round {round} failed: {err}"),
                            );
                        }
                    }
                }
                Method::SinglePass => {
                    match extract_batch_single_pass(bins, video, &timestamps, options) {
                        Ok(j) if j.len() == count => single_samples.record(t0.elapsed()),
                        Ok(j) => {
                            return CellReport::failed(
                                requested_interval_s,
                                count,
                                timestamps,
                                format!("single-pass round {round} len={}/{count}", j.len()),
                            );
                        }
                        Err(err) => {
                            return CellReport::failed(
                                requested_interval_s,
                                count,
                                timestamps,
                                format!("single-pass round {round} failed: {err}"),
                            );
                        }
                    }
                }
                Method::MultiSeek => {
                    match extract_batch_multi_seek(bins, video, &timestamps, options) {
                        Ok((j, retries)) if j.len() == count => {
                            multi_retries += retries;
                            multi_samples.record(t0.elapsed());
                        }
                        Ok((j, _)) => {
                            return CellReport::failed(
                                requested_interval_s,
                                count,
                                timestamps,
                                format!("multi-seek round {round} len={}/{count}", j.len()),
                            );
                        }
                        Err(err) => {
                            return CellReport::failed(
                                requested_interval_s,
                                count,
                                timestamps,
                                format!("multi-seek round {round} failed: {err}"),
                            );
                        }
                    }
                }
            }
        }
    }

    let separate_median = separate_samples.median_ms();
    let shared_median = shared_samples.median_ms();
    let single_median = single_samples.median_ms();
    let multi_median = multi_samples.median_ms();

    CellReport {
        requested_interval_s,
        actual_interval_avg_s: actual_avg,
        actual_interval_min_s: actual_min,
        actual_interval_max_s: actual_max,
        count,
        timestamps_ms: timestamps,
        separate_median_ms: Some(separate_median),
        shared_anchor_median_ms: Some(shared_median),
        single_pass_median_ms: Some(single_median),
        multi_seek_median_ms: Some(multi_median),
        single_vs_separate: Some(single_median / separate_median),
        multi_vs_separate: Some(multi_median / separate_median),
        shared_vs_separate: Some(shared_median / separate_median),
        parity_ok,
        seek_hits,
        multi_seek_overshoot_retries: multi_retries,
        separate_raw_ms: separate_samples.rounded_ms(),
        shared_anchor_raw_ms: shared_samples.rounded_ms(),
        single_pass_raw_ms: single_samples.rounded_ms(),
        multi_seek_raw_ms: multi_samples.rounded_ms(),
        error: None,
    }
}

fn format_actual_interval(c: &CellReport) -> String {
    match (
        c.actual_interval_avg_s,
        c.actual_interval_min_s,
        c.actual_interval_max_s,
    ) {
        (Some(avg), Some(min), Some(max)) if (max - min).abs() >= 0.05 => {
            format!("{avg:.2} ({min:.2}..{max:.2})")
        }
        (Some(avg), _, _) => format!("{avg:.2}"),
        _ => "-".to_owned(),
    }
}

fn parse_u64_list(raw: &str) -> Vec<u64> {
    raw.split(',')
        .filter_map(|s| s.trim().parse::<u64>().ok())
        .collect()
}

fn parse_usize_list(raw: &str) -> Vec<usize> {
    raw.split(',')
        .filter_map(|s| s.trim().parse::<usize>().ok())
        .collect()
}

fn render_markdown(report: &FullReport) -> String {
    let mut md = String::new();
    let _ = writeln!(
        md,
        "# Evidence Thumbnail Batch vs Separate Benchmark (P2-5)\n"
    );
    let _ = writeln!(
        md,
        "- `video_decode_threads`: {}",
        report.video_decode_threads
    );
    let _ = writeln!(
        md,
        "- `runs_per_cell`: {} (median reported; rotated method order after 1 parity warmup)",
        report.runs_per_cell
    );
    let _ = writeln!(md, "- `start_ms`: {}", report.start_ms);
    let _ = writeln!(md, "- `intervals_s`: {:?}", report.intervals_s);
    let _ = writeln!(md, "- `counts`: {:?}", report.counts);

    for video in &report.videos {
        let g = &video.input;
        let _ = writeln!(
            md,
            "\n## {} ({}, {}x{})",
            g.file_name, g.codec, g.width, g.height
        );
        let _ = writeln!(
            md,
            "- fps={}, duration={:.2}s, keyframes={}, GOP avg={:.2}s / med={:.2}s / max={:.2}s, canonical_samples={}\n",
            g.fps,
            g.duration_s,
            g.keyframe_count,
            g.avg_gop_s,
            g.median_gop_s,
            g.max_gop_s,
            video.canonical_sample_count,
        );
        if let Some(ref err) = video.error {
            let _ = writeln!(md, "- ERROR: {err}");
            continue;
        }
        let _ = writeln!(
            md,
            "| ReqInt(s) | ActInt(s) | Count | Sep(ms) | ShAnc(ms) | Single(ms) | Multi(ms) | Single/Sep | Multi/Sep | Status |"
        );
        let _ = writeln!(md, "|---:|---:|---:|---:|---:|---:|---:|---:|---:|:---:|");
        for c in &video.cells {
            let act = format_actual_interval(c);
            if let Some(ref err) = c.error {
                let _ = writeln!(
                    md,
                    "| {} | {} | {} | - | - | - | - | - | - | ERR: {} |",
                    c.requested_interval_s,
                    act,
                    c.count,
                    err.replace('|', "/"),
                );
            } else {
                let _ = writeln!(
                    md,
                    "| {} | {} | {} | {:.1} | {:.1} | {:.1} | {:.1} | {:.2}x | {:.2}x | {} |",
                    c.requested_interval_s,
                    act,
                    c.count,
                    c.separate_median_ms.unwrap_or(0.0),
                    c.shared_anchor_median_ms.unwrap_or(0.0),
                    c.single_pass_median_ms.unwrap_or(0.0),
                    c.multi_seek_median_ms.unwrap_or(0.0),
                    c.single_vs_separate.unwrap_or(0.0),
                    c.multi_vs_separate.unwrap_or(0.0),
                    if c.parity_ok { "OK" } else { "DIFF!" },
                );
            }
        }
        let single_wins: Vec<String> = video
            .cells
            .iter()
            .filter_map(|c| {
                (c.error.is_none() && c.parity_ok)
                    .then_some(c.single_vs_separate?)
                    .filter(|&r| r <= 0.95)
                    .map(|r| {
                        format!(
                            "{}s (act {}) x {} ({r:.2}x)",
                            c.requested_interval_s,
                            format_actual_interval(c),
                            c.count
                        )
                    })
            })
            .collect();
        let multi_wins: Vec<String> = video
            .cells
            .iter()
            .filter_map(|c| {
                (c.error.is_none() && c.parity_ok)
                    .then_some(c.multi_vs_separate?)
                    .filter(|&r| r <= 0.95)
                    .map(|r| {
                        format!(
                            "{}s (act {}) x {} ({r:.2}x)",
                            c.requested_interval_s,
                            format_actual_interval(c),
                            c.count
                        )
                    })
            })
            .collect();
        let _ = writeln!(
            md,
            "\n- `batch_single_pass` >=5% faster cells: {}",
            if single_wins.is_empty() {
                "none".to_owned()
            } else {
                single_wins.join(", ")
            }
        );
        let _ = writeln!(
            md,
            "- `batch_multi_seek` >=5% faster cells: {}",
            if multi_wins.is_empty() {
                "none".to_owned()
            } else {
                multi_wins.join(", ")
            }
        );
    }
    md
}

fn empty_gop_stats(path: &Path) -> GopStats {
    GopStats {
        file_name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        codec: "unknown".to_owned(),
        width: 0,
        height: 0,
        fps: "0".to_owned(),
        duration_s: 0.0,
        keyframe_count: 0,
        avg_gop_s: 0.0,
        median_gop_s: 0.0,
        max_gop_s: 0.0,
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut videos: Vec<PathBuf> = Vec::new();
    let mut runs: usize = 3;
    let mut start_ms: u64 = 30_000;
    let mut intervals_s: Vec<u64> = vec![1, 5, 15, 60];
    let mut counts: Vec<usize> = vec![2, 4, 8];
    let mut out_md: Option<PathBuf> = None;
    let mut out_json: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--runs" => {
                runs = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .expect("--runs requires a positive integer");
            }
            "--start-ms" => {
                start_ms = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .expect("--start-ms requires milliseconds");
            }
            "--intervals" => {
                intervals_s = parse_u64_list(&args.next().expect("--intervals requires csv"));
            }
            "--counts" => {
                counts = parse_usize_list(&args.next().expect("--counts requires csv"));
            }
            "--out-md" => {
                out_md = Some(PathBuf::from(
                    args.next().expect("--out-md requires a path"),
                ));
            }
            "--out-json" => {
                out_json = Some(PathBuf::from(
                    args.next().expect("--out-json requires a path"),
                ));
            }
            _ => videos.push(PathBuf::from(arg)),
        }
    }

    if videos.is_empty() {
        eprintln!(
            "Usage: thumb_batch_bench [--runs 3] [--start-ms 30000] [--intervals 1,5,15,60] [--counts 2,4,8] [--out-md <path>] [--out-json <path>] <video1> [video2 ...]"
        );
        eprintln!(
            "Real long-GOP H.264/HEVC video files are required (no synthetic test patterns)."
        );
        std::process::exit(2);
    }

    let bins = FfmpegBinaries::resolve()
        .expect("FFmpeg binaries must be resolvable via DUPESIFT_FFMPEG_DIR or vendor/ffmpeg");
    let options = ThumbnailOptions::default();

    let max_interval_s = intervals_s.iter().copied().max().unwrap_or(0);
    let max_count = counts.iter().copied().max().unwrap_or(1);
    let stop_after_ms = start_ms
        .saturating_add((max_count.saturating_sub(1) as u64).saturating_mul(max_interval_s * 1_000))
        .saturating_add(60_000);

    let mut video_reports = Vec::with_capacity(videos.len());

    for video in &videos {
        let gop = match probe_gop_stats(&bins, video) {
            Ok(stats) => stats,
            Err(err) => {
                eprintln!("Failed to probe {}: {err}", video.display());
                video_reports.push(VideoReport {
                    input: empty_gop_stats(video),
                    canonical_sample_count: 0,
                    cells: Vec::new(),
                    error: Some(format!("probe_gop_stats failed: {err}")),
                });
                continue;
            }
        };
        let canonical_samples =
            match collect_canonical_sample_timestamps(&bins, video, stop_after_ms) {
                Ok(samples) => samples,
                Err(err) => {
                    eprintln!(
                        "Failed to collect canonical samples for {}: {err}",
                        video.display()
                    );
                    video_reports.push(VideoReport {
                        input: gop,
                        canonical_sample_count: 0,
                        cells: Vec::new(),
                        error: Some(format!("canonical sparse sample decode failed: {err}")),
                    });
                    continue;
                }
            };
        eprintln!(
            "Probed {} | codec={} {}x{} fps={} dur={:.2}s keyframes={} GOP avg={:.2}s med={:.2}s max={:.2}s | canonical_samples={}",
            gop.file_name,
            gop.codec,
            gop.width,
            gop.height,
            gop.fps,
            gop.duration_s,
            gop.keyframe_count,
            gop.avg_gop_s,
            gop.median_gop_s,
            gop.max_gop_s,
            canonical_samples.len(),
        );

        let mut cells = Vec::new();
        for &interval_s in &intervals_s {
            for &count in &counts {
                let desired_last_s = start_ms
                    .saturating_add((count.saturating_sub(1) as u64) * interval_s * 1_000)
                    as f64
                    / 1000.0;
                if desired_last_s >= gop.duration_s {
                    cells.push(CellReport::failed(
                        interval_s,
                        count,
                        Vec::new(),
                        format!(
                            "skipped: desired last timestamp {desired_last_s:.1}s >= duration {:.1}s",
                            gop.duration_s
                        ),
                    ));
                    continue;
                }
                let Some(timestamps) =
                    select_canonical_timestamps(&canonical_samples, start_ms, interval_s, count)
                else {
                    cells.push(CellReport::failed(
                        interval_s,
                        count,
                        Vec::new(),
                        format!(
                            "skipped: insufficient canonical samples ({}) for count={count}",
                            canonical_samples.len()
                        ),
                    ));
                    continue;
                };

                let cell = measure_cell(&bins, video, interval_s, count, timestamps, runs, options);
                if let Some(ref err) = cell.error {
                    eprintln!("  ERR interval={interval_s}s count={count}: {err}");
                } else {
                    eprintln!(
                        "  done req_int={interval_s}s act_int={}s count={count}: parity={} seek_hits={}/{}",
                        format_actual_interval(&cell),
                        cell.parity_ok,
                        cell.seek_hits,
                        count,
                    );
                }
                cells.push(cell);
            }
        }
        video_reports.push(VideoReport {
            input: gop,
            canonical_sample_count: canonical_samples.len(),
            cells,
            error: None,
        });
    }

    let report = FullReport {
        video_decode_threads: video_decode_threads(),
        runs_per_cell: runs,
        start_ms,
        intervals_s,
        counts,
        videos: video_reports,
    };

    let md = render_markdown(&report);
    println!("{md}");

    if let Some(path) = out_md {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).expect("create --out-md parent dir");
        }
        std::fs::write(&path, &md).expect("write --out-md report");
        eprintln!("Wrote Markdown report: {}", path.display());
    }
    if let Some(path) = out_json {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).expect("create --out-json parent dir");
        }
        let json = serde_json::to_string_pretty(&report).expect("serialize JSON report");
        std::fs::write(&path, json).expect("write --out-json report");
        eprintln!("Wrote JSON report: {}", path.display());
    }
}
