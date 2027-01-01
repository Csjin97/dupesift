//! FFmpeg streams reference frames and selects samples on a uniform time grid.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

const STALL_TIMEOUT: Duration = Duration::from_secs(120);

use dupesift_core::{Error, Result};

use super::decode::{append_raw_gray_thread_limits, format_seconds, video_decode_threads};
use super::timeout::{FfmpegExecutionBudget, FileBudgetClock, file_execution_budget};
use super::{FfmpegBinaries, ReservedMatrix};
use crate::cancel::{Cancel, ReadPacer};
use crate::sparse::GrayscaleFrame;

/// 표본 방식별 실제 간격. 키프레임은 2.5초 하한을 두고, 균일 표본은 설정 격자를 쓰되 예산이 넘치면 넓힌다.
pub(crate) const PARTIAL_STREAM_TOKEN: &str = "dupesift-sample-stream-partially-emitted";

/// A hardware decode reached the end of its output but exited non-zero after samples had been
/// delivered (for example VAAPI `Failed to sync surface` partway through): only part of the file
/// was sampled, so the samples must not be kept as the whole file.
const HARDWARE_MIDSTREAM_TOKEN: &str = "dupesift-hardware-decode-failed-midstream";

/// Lets a software redo continue a sample stream after a hardware decoder failed partway: samples
/// at or before the last one already delivered are dropped, so the consumer receives each grid
/// sample once, the first part from hardware and the rest from software. Both decodes select the
/// same source timestamps.
#[derive(Debug, Default)]
pub struct MidstreamResume {
    delivered_through: Option<u64>,
    skip_through: Option<u64>,
}

impl MidstreamResume {
    /// Whether the sample at `timestamp_ms` goes to the consumer; records it when it does.
    pub fn admit(&mut self, timestamp_ms: u64) -> bool {
        if self
            .skip_through
            .is_some_and(|through| timestamp_ms <= through)
        {
            return false;
        }
        self.delivered_through = Some(timestamp_ms);
        true
    }

    /// Starts the redo: samples already delivered are skipped from now on.
    pub fn restart(&mut self) {
        self.skip_through = self.delivered_through;
    }

    /// Whether any sample reached the consumer.
    #[must_use]
    pub fn delivered_any(&self) -> bool {
        self.delivered_through.is_some()
    }
}

/// 공통 하드웨어 입력 인자(`hwaccel_input_args`)에 출력 형식을 더한다. 프레임을 GPU에 둔 채 고른 뒤에만
/// 내려받는다(전체 프레임을 내려받으면 `PCIe` 복사 비용이 아낀 시간보다 클 수 있다).
/// 단, Display Matrix 회전/반전이 있는 영상(`display_transform == true`)은 `-hwaccel_output_format`을
/// 생략해 `FFmpeg`가 필터 그래프 입력 전에 소프트웨어 프레임으로 내려받은 뒤 `-autorotate`를 CPU 경로와
/// 동일하게 적용하도록 한다(GPU 표면 상태에서는 autorotate가 생략되어 비회전 픽셀이 방출된다).
/// 하드웨어 디코드를 쓸 수 없는 환경이면 `None`. 반환값은 `(입력 인자, hwdownload 필요 여부)`.
/// daemon의 분기 디코드(`split_decode`)도 같은 함수를 쓴다.
#[must_use]
pub fn hw_decode_args(display_transform: bool) -> Option<(Vec<String>, bool)> {
    let mut args = super::decode::hwaccel_input_args()?;
    if display_transform {
        return Some((args, false));
    }
    let output = if cfg!(windows) {
        "d3d11"
    } else if cfg!(target_os = "macos") {
        "videotoolbox_vld"
    } else {
        "vaapi"
    };
    args.push("-hwaccel_output_format".to_owned());
    args.push(output.to_owned());
    Some((args, true))
}

const INITIAL_SEEK_LEAD_IN_MS: u64 = 2_000;
const MAX_SEEK_ATTEMPTS: usize = 4;
const SEEK_CANCEL_POLL: Duration = Duration::from_millis(20);
/// Exit poll after stdout EOF; a normal FFmpeg exits within a few ms, so keep it short.
const CHILD_EXIT_POLL: Duration = Duration::from_millis(2);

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

fn uniform_head_anchor_args(path: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-v",
        "error",
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-copyts",
        "-start_at_zero",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    append_canonical_input_args(&mut args, None, path, None);
    args.extend(["-map", super::decode::MAIN_VIDEO_MAP, "-an", "-vf"].map(OsString::from));
    args.push(format!("{},crop=1:1:0:0", super::decode::GRAY_FILTER).into());
    append_framecrc_output_args(&mut args, Some(1), "pipe:1");
    args
}

fn uniform_near_start_args(path: &Path, target_ms: u64) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-v", "quiet", "-hide_banner", "-nostdin", "-nostats"]
        .into_iter()
        .map(OsString::from)
        .collect();
    append_canonical_input_args(&mut args, None, path, None);
    let prefix = if target_ms == 0 {
        "setpts=PTS-STARTPTS".to_owned()
    } else {
        // Subtract 2ms so half-up rounded pts_to_ms targets are never skipped by float `t`.
        format!(
            "setpts=PTS-STARTPTS,select='gte(t,{})'",
            format_seconds(target_ms.saturating_sub(2))
        )
    };
    args.push("-filter_complex".into());
    args.push(
        format!(
            "[0:V:0]{prefix},{gray},split=2[p][m0];[m0]crop=1:1:0:0[m]",
            gray = super::decode::GRAY_FILTER
        )
        .into(),
    );
    let max_frames = (target_ms == 0).then_some(1);
    args.extend(["-map", "[m]", "-an"].map(OsString::from));
    append_framecrc_output_args(&mut args, max_frames, "pipe:2");
    args.extend(["-map", "[p]", "-an"].map(OsString::from));
    if let Some(frames) = max_frames {
        args.push("-frames:v".into());
        args.push(frames.to_string().into());
    }
    append_canonical_raw_gray_output_args(&mut args);
    args
}

fn uniform_anchored_seek_args(path: &Path, seek_ms: u64, min_raw_pts: i64) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-v",
        "quiet",
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-copyts",
        "-start_at_zero",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    append_canonical_input_args(&mut args, Some(seek_ms), path, None);
    args.push("-filter_complex".into());
    args.push(
        format!(
            "[0:V:0]select='gte(pts,{min_raw_pts})',{gray},split=2[p][m0];[m0]crop=1:1:0:0[m]",
            gray = super::decode::GRAY_FILTER
        )
        .into(),
    );
    args.extend(["-map", "[m]", "-an"].map(OsString::from));
    append_framecrc_output_args(&mut args, Some(1), "pipe:2");
    args.extend(["-map", "[p]", "-an", "-frames:v", "1"].map(OsString::from));
    append_canonical_raw_gray_output_args(&mut args);
    args
}

fn uniform_multi_seek_args(path: &Path, targets: &[(u64, i64)]) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-v",
        "error",
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-copyts",
        "-start_at_zero",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    for &(seek_ms, _) in targets {
        append_canonical_input_args(&mut args, Some(seek_ms), path, None);
    }
    let mut fc = String::new();
    for (i, &(_, min_raw_pts)) in targets.iter().enumerate() {
        let _ = write!(
            fc,
            "[{i}:v:0]select='gte(pts,{min_raw_pts})',{gray},trim=end_frame=1,split=2[p{i}][m0_{i}];[m0_{i}]crop=1:1:0:0[m{i}];",
            gray = super::decode::GRAY_FILTER,
        );
    }
    for i in 0..targets.len() {
        let _ = write!(fc, "[p{i}]");
    }
    let _ = write!(fc, "concat=n={}:v=1:a=0[out]", targets.len());
    args.push("-filter_complex".into());
    args.push(fc.into());
    for i in 0..targets.len() {
        args.push("-map".into());
        args.push(format!("[m{i}]").into());
    }
    args.push("-an".into());
    append_framecrc_output_args(&mut args, None, "pipe:2");
    args.extend(["-map", "[out]", "-an"].map(OsString::from));
    append_canonical_raw_gray_output_args(&mut args);
    args
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeadAnchor {
    time_base: (u64, u64),
    start_pts: i64,
}

enum AnchoredAttempt {
    Found(GrayscaleFrame),
    Missed { landed_ms: Option<u64> },
}

fn parse_framecrc_time_base(line: &str) -> Option<(u64, u64)> {
    let rest = line.trim().strip_prefix("#tb 0:")?.trim();
    let token = rest.split_whitespace().next()?;
    let (num, den) = token.split_once('/')?;
    let num: u64 = num.parse().ok()?;
    let den: u64 = den.parse().ok()?;
    (num > 0 && den > 0).then_some((num, den))
}

fn is_framecrc_ts_or_na(field: &str) -> bool {
    field == "N/A" || field.parse::<i64>().is_ok()
}

fn parse_framecrc_pts(line: &str) -> Option<i64> {
    let mut fields = line.split(',');
    if fields.next()?.trim() != "0" {
        return None;
    }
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
    Some(pts)
}

fn parse_framecrc_single_frame(bytes: &[u8]) -> Option<((u64, u64), i64)> {
    let text = String::from_utf8_lossy(bytes);
    let mut time_base = None;
    for line in text.lines() {
        if let Some(tb) = parse_framecrc_time_base(line) {
            time_base = Some(tb);
        } else if let Some(pts) = parse_framecrc_pts(line) {
            return Some((time_base?, pts));
        }
    }
    None
}

fn parse_framecrc_stream_time_base(line: &str) -> Option<(usize, (u64, u64))> {
    let rest = line.trim().strip_prefix("#tb ")?;
    let (stream_str, after) = rest.split_once(':')?;
    let stream_idx: usize = stream_str.trim().parse().ok()?;
    let token = after.split_whitespace().next()?;
    let (num, den) = token.split_once('/')?;
    let num: u64 = num.parse().ok()?;
    let den: u64 = den.parse().ok()?;
    (num > 0 && den > 0).then_some((stream_idx, (num, den)))
}

fn parse_framecrc_stream_pts(line: &str) -> Option<(usize, i64)> {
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

fn parse_framecrc_multi_stream(bytes: &[u8], count: usize) -> Vec<Option<((u64, u64), i64)>> {
    let text = String::from_utf8_lossy(bytes);
    let mut tbs = HashMap::<usize, (u64, u64)>::new();
    let mut frames = vec![None; count];
    for line in text.lines() {
        if let Some((idx, tb)) = parse_framecrc_stream_time_base(line) {
            tbs.insert(idx, tb);
        } else if let Some((idx, pts)) = parse_framecrc_stream_pts(line)
            && idx < count
            && frames[idx].is_none()
            && let Some(&tb) = tbs.get(&idx)
        {
            frames[idx] = Some((tb, pts));
        }
    }
    frames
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

/// Smallest non-negative delta in `time_base` ticks whose `pts_to_ms` is `>= target_ms`.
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

fn probe_head_anchor(
    bins: &FfmpegBinaries,
    path: &Path,
    cancel: Cancel<'_>,
    budget: &FfmpegExecutionBudget,
) -> Result<HeadAnchor> {
    if cancel.fired() {
        return Err(Error::Cancelled);
    }
    let output = super::matrix::run_video(
        bins,
        path,
        uniform_head_anchor_args(path),
        STALL_TIMEOUT,
        cancel,
        "uniform_head_anchor",
        Some(budget),
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Decode(format!(
            "canonical seek: head anchor probe failed: {}",
            super::decode::scrub_input_path(stderr.trim(), path)
        )));
    }
    let Some((time_base, start_pts)) = parse_framecrc_single_frame(&output.stdout) else {
        return Err(Error::Decode(
            "canonical seek: missing head STARTPTS framecrc anchor".into(),
        ));
    };
    Ok(HeadAnchor {
        time_base,
        start_pts,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_anchored_seek_framecrc(
    bins: &FfmpegBinaries,
    path: &Path,
    width: u32,
    height: u32,
    frame_len: usize,
    target_ms: u64,
    seek_saz_ms: u64,
    min_raw_pts: i64,
    anchor: HeadAnchor,
    cancel: Cancel<'_>,
    budget: &FfmpegExecutionBudget,
) -> Result<AnchoredAttempt> {
    if cancel.fired() {
        return Err(Error::Cancelled);
    }
    let output = super::matrix::run_video(
        bins,
        path,
        uniform_anchored_seek_args(path, seek_saz_ms, min_raw_pts),
        STALL_TIMEOUT,
        cancel,
        "uniform_anchored_seek",
        Some(budget),
    )?;
    if output.stdout.is_empty() {
        return Ok(AnchoredAttempt::Missed { landed_ms: None });
    }
    if output.stdout.len() != frame_len {
        return Err(Error::Decode(format!(
            "canonical seek: expected {frame_len} grayscale bytes, got {}",
            output.stdout.len()
        )));
    }
    let Some((frame_time_base, raw_pts)) = parse_framecrc_single_frame(&output.stderr) else {
        return Err(Error::Decode(
            "canonical seek: frame without framecrc timestamp".into(),
        ));
    };
    if frame_time_base != anchor.time_base {
        return Err(Error::Decode(
            "canonical seek: seek and head time_base differ".into(),
        ));
    }
    let Some(delta_pts) = raw_pts.checked_sub(anchor.start_pts) else {
        return Err(Error::Decode(
            "canonical seek: PTS subtraction overflow".into(),
        ));
    };
    if delta_pts < 0 {
        return Err(Error::Decode(
            "canonical seek: selected PTS precedes head STARTPTS".into(),
        ));
    }
    let canonical_ms = pts_to_ms(delta_pts, frame_time_base.0, frame_time_base.1);
    if canonical_ms == target_ms {
        return Ok(AnchoredAttempt::Found(GrayscaleFrame {
            width,
            height,
            timestamp_ms: canonical_ms,
            pixels: output.stdout,
        }));
    }
    if canonical_ms > target_ms {
        return Ok(AnchoredAttempt::Missed {
            landed_ms: Some(canonical_ms),
        });
    }
    Err(Error::Decode(format!(
        "canonical seek: selected PTS {canonical_ms}ms precedes target {target_ms}ms"
    )))
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn run_near_start_framecrc(
    bins: &FfmpegBinaries,
    path: &Path,
    width: u32,
    height: u32,
    frame_len: usize,
    target_ms: u64,
    cancel: Cancel<'_>,
    budget_started: Instant,
    budget_limit: Duration,
) -> Result<Option<GrayscaleFrame>> {
    if cancel.fired() {
        return Err(Error::Cancelled);
    }
    let run = |fix| {
        near_start_once(
            bins,
            path,
            width,
            height,
            frame_len,
            target_ms,
            cancel,
            budget_started,
            budget_limit,
            fix,
        )
    };
    let first = run(None);
    if matches!(&first, Err(Error::Decode(message)) if message == NEAR_START_FAILED)
        && let Some(fix) = ReservedMatrix::probe(bins, path, cancel)?
    {
        return run(Some(fix));
    }
    first
}

const NEAR_START_FAILED: &str = "canonical seek: near-start decode failed";

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn near_start_once(
    bins: &FfmpegBinaries,
    path: &Path,
    width: u32,
    height: u32,
    frame_len: usize,
    target_ms: u64,
    cancel: Cancel<'_>,
    budget_started: Instant,
    budget_limit: Duration,
    fix: Option<ReservedMatrix>,
) -> Result<Option<GrayscaleFrame>> {
    let mut cmd = Command::new(bins.ffmpeg());
    let mut args = uniform_near_start_args(path, target_ms);
    if let Some(fix) = fix {
        fix.apply(&mut args);
    }
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = super::spawn_fallback_child(&mut cmd).map_err(Error::Io)?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let child = Mutex::new(child);
    let killed_for = Mutex::new(None::<String>);
    let last_activity = Mutex::new(Instant::now());
    let (pts_tx, pts_rx) = mpsc::channel::<(Option<(u64, u64)>, i64)>();

    let kill = |reason: &str| {
        let mut why = killed_for.lock().unwrap_or_else(PoisonError::into_inner);
        if why.is_none() {
            *why = Some(reason.to_owned());
        }
        let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
    };

    std::thread::scope(|scope| {
        let (finished, completion) = mpsc::sync_channel(1);
        scope.spawn(|| {
            let mut time_base: Option<(u64, u64)> = None;
            for_each_stderr_line(stderr, |line| {
                if let Some(tb) = parse_framecrc_time_base(line) {
                    time_base = Some(tb);
                } else if let Some(pts) = parse_framecrc_pts(line) {
                    let _ = pts_tx.send((time_base, pts));
                }
            });
        });

        let last_activity = &last_activity;
        scope.spawn(move || {
            loop {
                if cancel.fired() {
                    kill("cancelled");
                    break;
                }
                if budget_started.elapsed() > budget_limit {
                    kill("execution budget");
                    break;
                }
                if last_activity
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .elapsed()
                    > STALL_TIMEOUT
                {
                    kill("stalled");
                    break;
                }
                match completion.recv_timeout(SEEK_CANCEL_POLL) {
                    Ok(()) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        kill("consumer disconnected");
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        });

        let mut buf = vec![0u8; frame_len];
        let mut stopped_early = false;
        let outcome: Result<Option<GrayscaleFrame>> = (|| loop {
            match stdout.read_exact(&mut buf) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(Error::Io(e)),
            }
            *last_activity.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();

            let Ok((frame_time_base, raw_pts)) = pts_rx.recv_timeout(Duration::from_secs(10))
            else {
                return Err(Error::Decode(
                    "canonical seek: near-start frame without framecrc timestamp".into(),
                ));
            };
            let Some((tb_num, tb_den)) = frame_time_base else {
                return Err(Error::Decode(
                    "canonical seek: missing near-start framecrc time_base".into(),
                ));
            };
            let canonical_ms = pts_to_ms(raw_pts, tb_num, tb_den);
            if canonical_ms == target_ms {
                stopped_early = target_ms > 0;
                return Ok(Some(GrayscaleFrame {
                    width,
                    height,
                    timestamp_ms: canonical_ms,
                    pixels: buf,
                }));
            }
            if canonical_ms > target_ms {
                stopped_early = true;
                return Ok(None);
            }
        })();

        if stopped_early || outcome.is_err() {
            let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
        }
        drop(stdout);
        // The watchdog stays armed until the child has exited: one that hangs after closing
        // stdout must still be killable (cancel, budget, stall) and must not hold its permit.
        let status = super::wait_child_without_holding_lock(
            &child,
            cancel,
            &kill,
            CHILD_EXIT_POLL,
            STALL_TIMEOUT,
        );
        let _ = finished.send(());
        let reason = killed_for
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if cancel.fired() || reason.as_deref() == Some("cancelled") {
            return Err(Error::Cancelled);
        }
        if let Some(why @ ("execution budget" | "stalled")) = reason.as_deref() {
            return Err(Error::Decode(format!(
                "canonical seek {} after {:?}: {why}",
                super::TIMEOUT_TOKEN,
                budget_started.elapsed()
            )));
        }
        let frame = outcome?;
        if frame.is_none() && !stopped_early && !status.map_err(Error::Io)?.success() {
            return Err(Error::Decode(NEAR_START_FAILED.into()));
        }
        Ok(frame)
    })
}

pub(crate) fn decode_uniform_sample_from_seek(
    bins: &FfmpegBinaries,
    path: &Path,
    width: u32,
    height: u32,
    target_ms: u64,
    cancel: Cancel<'_>,
) -> Result<GrayscaleFrame> {
    let frame_len = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| Error::Decode("canonical seek: frame dimensions overflow".into()))?;
    if frame_len == 0 {
        return Err(Error::Decode(
            "canonical seek: source has zero dimensions".into(),
        ));
    }
    let budget_started = Instant::now();
    let budget_limit = file_execution_budget();

    // Near the start of the stream (`seek_ms == 0`), decode from frame 0 in a single FFmpeg
    // process with literal `setpts=PTS-STARTPTS`.
    if target_ms <= INITIAL_SEEK_LEAD_IN_MS {
        return run_near_start_framecrc(
            bins,
            path,
            width,
            height,
            frame_len,
            target_ms,
            cancel,
            budget_started,
            budget_limit,
        )?
        .ok_or_else(|| Error::Decode("canonical seek: near-start target PTS not found".into()));
    }

    let budget = FfmpegExecutionBudget::new(budget_limit);
    let anchor = probe_head_anchor(bins, path, cancel, &budget)?;
    let (tb_num, tb_den) = anchor.time_base;
    let min_delta_pts = min_delta_pts_for_ms(target_ms, tb_num, tb_den)
        .ok_or_else(|| Error::Decode("canonical seek: invalid time_base for target PTS".into()))?;
    let min_raw_pts = anchor
        .start_pts
        .checked_add(min_delta_pts)
        .ok_or_else(|| Error::Decode("canonical seek: raw target PTS overflow".into()))?;
    let start_offset_ms = pts_to_signed_ms(anchor.start_pts, tb_num, tb_den)
        .ok_or_else(|| Error::Decode("canonical seek: start_pts offset overflow".into()))?;
    let target_saz_ms = u64::try_from((i128::from(target_ms) + i128::from(start_offset_ms)).max(0))
        .unwrap_or(u64::MAX);

    let mut lead_in_ms = INITIAL_SEEK_LEAD_IN_MS;
    let mut prev_seek_saz_ms = None;

    for _ in 0..MAX_SEEK_ATTEMPTS {
        if cancel.fired() {
            return Err(Error::Cancelled);
        }
        let seek_saz_ms = target_saz_ms.saturating_sub(lead_in_ms);
        if seek_saz_ms == 0 {
            // Backoff reached frame 0: if the target is still near the start of the stream
            // (e.g. inside the first GOP when a negative-timestamp container jumps forward on
            // `-ss`), decode from 0 with literal `setpts=PTS-STARTPTS`. For targets far into the
            // file, fall back honestly to canonical replay instead of pretending a full replay
            // used seek.
            if target_ms <= INITIAL_SEEK_LEAD_IN_MS * 4
                && let Some(frame) = run_near_start_framecrc(
                    bins,
                    path,
                    width,
                    height,
                    frame_len,
                    target_ms,
                    cancel,
                    budget_started,
                    budget_limit,
                )?
            {
                return Ok(frame);
            }
            break;
        }
        if prev_seek_saz_ms == Some(seek_saz_ms) {
            break;
        }
        prev_seek_saz_ms = Some(seek_saz_ms);

        match run_anchored_seek_framecrc(
            bins,
            path,
            width,
            height,
            frame_len,
            target_ms,
            seek_saz_ms,
            min_raw_pts,
            anchor,
            cancel,
            &budget,
        )? {
            AnchoredAttempt::Found(frame) => return Ok(frame),
            AnchoredAttempt::Missed { landed_ms } => {
                let seek_canonical_ms = target_ms.saturating_sub(lead_in_ms);
                let overshoot_ms =
                    landed_ms.map_or(0, |landed| landed.saturating_sub(seek_canonical_ms));
                lead_in_ms = lead_in_ms
                    .saturating_mul(4)
                    .max(overshoot_ms.saturating_add(INITIAL_SEEK_LEAD_IN_MS));
            }
        }
    }

    Err(Error::Decode(
        "canonical seek: target PTS unavailable after seek backoff".into(),
    ))
}

fn plan_multi_seek_targets(
    target_ms_list: &[u64],
    anchor: HeadAnchor,
    start_offset_ms: i64,
) -> Vec<(usize, u64, u64, i64)> {
    let (tb_num, tb_den) = anchor.time_base;
    let mut plan = Vec::with_capacity(target_ms_list.len());
    for (orig_idx, &target_ms) in target_ms_list.iter().enumerate() {
        if target_ms <= INITIAL_SEEK_LEAD_IN_MS {
            continue;
        }
        let Some(min_delta_pts) = min_delta_pts_for_ms(target_ms, tb_num, tb_den) else {
            continue;
        };
        let Some(min_raw_pts) = anchor.start_pts.checked_add(min_delta_pts) else {
            continue;
        };
        let target_saz_ms =
            u64::try_from((i128::from(target_ms) + i128::from(start_offset_ms)).max(0))
                .unwrap_or(u64::MAX);
        let seek_saz_ms = target_saz_ms.saturating_sub(INITIAL_SEEK_LEAD_IN_MS);
        if seek_saz_ms == 0 {
            continue;
        }
        plan.push((orig_idx, target_ms, seek_saz_ms, min_raw_pts));
    }
    plan
}

/// Extracts multiple canonical evidence frames in a single multi-seek FFmpeg process (plus one
/// shared head anchor probe). Targets near the start (`<= INITIAL_SEEK_LEAD_IN_MS`) or any
/// individual stream that overshoots/mismatches is returned as `None` so the caller falls back
/// per-timestamp without losing the frames that matched.
pub(crate) fn decode_uniform_samples_from_multi_seek(
    bins: &FfmpegBinaries,
    path: &Path,
    width: u32,
    height: u32,
    target_ms_list: &[u64],
    cancel: Cancel<'_>,
) -> Result<Vec<Option<GrayscaleFrame>>> {
    if cancel.fired() {
        return Err(Error::Cancelled);
    }
    let frame_len = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| Error::Decode("canonical multi-seek: frame dimensions overflow".into()))?;
    if frame_len == 0 {
        return Err(Error::Decode(
            "canonical multi-seek: source has zero dimensions".into(),
        ));
    }
    let mut results = vec![None; target_ms_list.len()];
    let eligible_count = target_ms_list
        .iter()
        .filter(|&&ms| ms > INITIAL_SEEK_LEAD_IN_MS)
        .count();
    if eligible_count < 2 {
        return Ok(results);
    }

    let budget = FfmpegExecutionBudget::new(file_execution_budget());
    let anchor = probe_head_anchor(bins, path, cancel, &budget)?;
    let (tb_num, tb_den) = anchor.time_base;
    let start_offset_ms = pts_to_signed_ms(anchor.start_pts, tb_num, tb_den)
        .ok_or_else(|| Error::Decode("canonical multi-seek: start_pts offset overflow".into()))?;
    let plan = plan_multi_seek_targets(target_ms_list, anchor, start_offset_ms);
    if plan.len() < 2 {
        return Ok(results);
    }
    if cancel.fired() {
        return Err(Error::Cancelled);
    }

    let seek_targets: Vec<(u64, i64)> = plan
        .iter()
        .map(|&(_, _, seek_saz_ms, min_raw_pts)| (seek_saz_ms, min_raw_pts))
        .collect();
    let output = super::matrix::run_video(
        bins,
        path,
        uniform_multi_seek_args(path, &seek_targets),
        STALL_TIMEOUT,
        cancel,
        "uniform_multi_seek",
        Some(&budget),
    )?;
    let expected_bytes = frame_len
        .checked_mul(plan.len())
        .ok_or_else(|| Error::Decode("canonical multi-seek: output size overflow".into()))?;
    if !output.status.success() || output.stdout.len() != expected_bytes {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Decode(format!(
            "canonical multi-seek failed (status={}, bytes={}/{expected_bytes}): {}",
            output.status,
            output.stdout.len(),
            super::decode::scrub_input_path(stderr.trim(), path)
        )));
    }

    let parsed = parse_framecrc_multi_stream(&output.stderr, plan.len());
    for (stream_idx, &(orig_idx, target_ms, _, _)) in plan.iter().enumerate() {
        let Some((frame_tb, raw_pts)) = parsed[stream_idx] else {
            continue;
        };
        if frame_tb != anchor.time_base {
            continue;
        }
        let Some(delta_pts) = raw_pts.checked_sub(anchor.start_pts) else {
            continue;
        };
        if delta_pts < 0 {
            continue;
        }
        let canonical_ms = pts_to_ms(delta_pts, frame_tb.0, frame_tb.1);
        if canonical_ms == target_ms {
            let start = stream_idx * frame_len;
            results[orig_idx] = Some(GrayscaleFrame {
                width,
                height,
                timestamp_ms: canonical_ms,
                pixels: output.stdout[start..start + frame_len].to_vec(),
            });
        }
    }
    Ok(results)
}

pub(crate) fn uniform_stream_args(
    path: &Path,
    timestamps: &[u64],
    hwaccel: bool,
    output: impl Into<DecodeSurface>,
) -> Vec<OsString> {
    let output = output.into();
    let mut args: Vec<OsString> = ["-v", "info", "-hide_banner", "-nostdin"]
        .into_iter()
        .map(OsString::from)
        .collect();
    let hw = if hwaccel {
        hw_decode_args(output == DecodeSurface::Automatic)
    } else {
        None
    };
    append_canonical_input_args(
        &mut args,
        None,
        path,
        hw.as_ref().map(|(hw_args, _)| hw_args.as_slice()),
    );
    for flag in ["-map", super::decode::MAIN_VIDEO_MAP, "-an", "-vf"] {
        args.push(flag.into());
    }
    let interval_ms = timestamps
        .get(1)
        .zip(timestamps.first())
        .map_or(dupesift_core::UNIFORM_SAMPLE_GRID_MS, |(next, first)| {
            next - first
        });
    let interval = format_seconds(interval_ms.max(1));
    // Rebase timestamps to frame 0 (`setpts=PTS-STARTPTS`) and keep the exact `t >= prev + I`
    // expression while recording each frame's actual PTS from `showinfo`. Preserving the exact
    // addition form avoids IEEE-754 ULP drift vs `t - prev >= I`, keeping CFR/B-frame frame
    // selection (and pHashes) byte-identical to FORMAT 3 while actual PTS eliminates VFR >1s hold
    // compression and fractional-fps timestamp drift.
    let prefix = format!(
        "setpts=PTS-STARTPTS,select='isnan(prev_selected_t)+gte(t,prev_selected_t+{interval})'"
    );
    let download = matches!(hw, Some((_, true))).then_some(output);
    if download == Some(DecodeSurface::P010) {
        tracing::debug!("uniform P010 download");
    }
    args.push(canonical_gray_filter(&prefix, download).into());
    append_canonical_raw_gray_output_args(&mut args);
    args
}

fn append_canonical_input_args(
    args: &mut Vec<OsString>,
    seek_ms: Option<u64>,
    path: &Path,
    hw_args: Option<&[String]>,
) {
    if let Some(ms) = seek_ms {
        args.push("-ss".into());
        args.push(format_seconds(ms).into());
    }
    for flag in ["-skip_frame", "noref"] {
        args.push(flag.into());
    }
    if let Some(hw_args) = hw_args {
        args.extend(hw_args.iter().map(OsString::from));
    }
    args.push("-threads:v".into());
    args.push(video_decode_threads().to_string().into());
    args.push("-i".into());
    args.push(path.as_os_str().to_owned());
}

/// Downloads GPU frames for the CPU filters after `select` drops the frames not sampled.
/// `hwdownload` only writes the surface's own transfer format (NV12 for 8-bit, P010 for 10-bit),
/// and the filter graph fixes it before the first frame arrives: listing `nv12|p010le` still
/// negotiates NV12 and a 10-bit file fails with "Invalid output format nv12 for hwframe
/// download" (RTX 5070 Ti, D3D11VA, FFmpeg 9.0.1). Callers retry such a file once without the
/// surface, where FFmpeg downloads each frame in its own format, before falling back to software.
pub const HW_DOWNLOAD_FILTER: &str = "hwdownload,format=nv12";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeSurface {
    Automatic,
    Nv12,
    P010,
}

impl From<bool> for DecodeSurface {
    fn from(display_transform: bool) -> Self {
        if display_transform {
            Self::Automatic
        } else {
            Self::Nv12
        }
    }
}

impl From<Option<i16>> for DecodeSurface {
    fn from(rotation: Option<i16>) -> Self {
        Self::from(rotation.is_some())
    }
}

impl DecodeSurface {
    fn for_attempt(self, no_surface: bool) -> Self {
        if no_surface { Self::Automatic } else { self }
    }

    #[must_use]
    pub fn download_prefix(self) -> String {
        match self {
            Self::Automatic => String::new(),
            Self::P010 => "hwdownload,format=p010le,".into(),
            Self::Nv12 => format!("{HW_DOWNLOAD_FILTER},"),
        }
    }
}

fn canonical_gray_filter(prefix: &str, hw_download: Option<DecodeSurface>) -> String {
    let download = hw_download.map_or_else(String::new, DecodeSurface::download_prefix);
    format!("{prefix},{download}showinfo,{}", super::decode::GRAY_FILTER)
}

fn append_canonical_raw_gray_output_args(args: &mut Vec<OsString>) {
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

fn parse_time_base(line: &str) -> Option<(u64, u64)> {
    let rest = line.split("config in time_base:").nth(1)?;
    let token = rest.split([',', ' ', '\t']).find(|tok| !tok.is_empty())?;
    let (num, den) = token.split_once('/')?;
    let num: u64 = num.parse().ok()?;
    let den: u64 = den.parse().ok()?;
    (num > 0 && den > 0).then_some((num, den))
}

use dupesift_core::pts_to_ms;

fn parse_pts_raw(line: &str) -> Option<i64> {
    let rest = line.split("pts:").nth(1)?;
    rest.split_whitespace().next()?.parse::<i64>().ok()
}

fn parse_pts_ms_with_tb(line: &str, time_base: Option<(u64, u64)>) -> Option<u64> {
    if let Some((num, den)) = time_base
        && let Some(pts) = parse_pts_raw(line)
    {
        return Some(pts_to_ms(pts, num, den));
    }
    parse_pts_ms(line)
}

/// `s:WxH` of a showinfo frame line: the size of the frame FFmpeg is about to write.
fn parse_frame_size(line: &str) -> Option<(u32, u32)> {
    let token = line.split(" s:").nth(1)?.split_whitespace().next()?;
    let (w, h) = token.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Calls `on_line` for every stderr line. Bytes that are not UTF-8 (a path or tag printed raw)
/// are replaced instead of ending the read, so later showinfo timestamps still arrive.
fn for_each_stderr_line(stderr: impl Read, mut on_line: impl FnMut(&str)) {
    let mut reader = BufReader::new(stderr);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        match reader.read_until(b'\n', &mut raw) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let line = String::from_utf8_lossy(&raw);
                on_line(line.trim_end_matches(['\r', '\n']));
            }
        }
    }
}

fn parse_pts_ms(line: &str) -> Option<u64> {
    let rest = line.split("pts_time:").nth(1)?;
    let value: f64 = rest.split_whitespace().next()?.parse().ok()?;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    (value.is_finite() && value >= 0.0).then(|| (value * 1000.0).round() as u64)
}

/// Uniform time-grid sample stream. Hardware failures retry in software before any sample escapes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn decode_uniform_streaming<F>(
    bins: &FfmpegBinaries,
    path: &Path,
    duration_ms: u64,
    width: u32,
    height: u32,
    budget: usize,
    cancel: Cancel<'_>,
    hwaccel: bool,
    output: impl Into<DecodeSurface>,
    clock: &FileBudgetClock,
    on_frame: &mut F,
) -> Result<usize>
where
    F: FnMut(&GrayscaleFrame) -> Result<()>,
{
    if budget == 0 {
        return Ok(0);
    }
    let timestamps = crate::fallback::decode::plan_fallback_timestamps_strided(duration_ms, budget);
    let output = output.into();
    let use_hw = hwaccel && hw_decode_args(output == DecodeSurface::Automatic).is_some();
    if hwaccel {
        // Also when no device was found: that case logs once why decoding stays in software.
        super::decode::log_hardware_decode_device_once(bins);
    }
    // FFmpeg reads the whole file itself, so the caller's disk rate is charged as samples arrive.
    let size_bytes = std::fs::metadata(path).map_or(0, |meta| meta.len());
    let mut pacer = ReadPacer::new(cancel.read_throttle, size_bytes, duration_ms);
    let mut resume = MidstreamResume::default();
    // Without the GPU surface FFmpeg downloads each frame in the format the surface offers.
    let surface = use_hw && output != DecodeSurface::Automatic;
    let mut run =
        |hw, no_surface: bool, fix: Option<ReservedMatrix>, resume: &mut MidstreamResume| {
            let mode = output.for_attempt(no_surface);
            let mut args = uniform_stream_args(path, &timestamps, hw, mode);
            if let Some(fix) = fix {
                fix.apply(&mut args);
            }
            decode_uniform_stream_once(
                bins,
                path,
                duration_ms,
                width,
                height,
                &timestamps,
                cancel,
                args,
                hw,
                &mut pacer,
                clock,
                &mut |frame: &GrayscaleFrame| {
                    if resume.admit(frame.timestamp_ms) {
                        on_frame(frame)
                    } else {
                        Ok(())
                    }
                },
            )
        };
    let hardware_failed = |result: &Result<usize>| match result {
        Ok(count) => *count == 0,
        Err(error) => {
            !matches!(error, Error::Cancelled)
                && !error.to_string().contains(super::TIMEOUT_TOKEN)
                && (!error.to_string().contains(PARTIAL_STREAM_TOKEN)
                    || error.to_string().contains(HARDWARE_MIDSTREAM_TOKEN))
        }
    };
    let mut first = run(use_hw, false, None, &mut resume);
    // `hwdownload` must name the surface's format before the first frame says which it is, so a
    // 10-bit (P010) file fails the NV12 download. FFmpeg's own download picks the format per frame.
    if surface && !resume.delivered_any() && hardware_failed(&first) {
        tracing::info!(
            "hardware frame download failed before the first sample; retrying with FFmpeg's own download"
        );
        super::record_decode_fallback(super::DecodeFallback::SurfaceRetry);
        first = run(true, true, None, &mut resume);
    }
    let retry_in_software = use_hw && hardware_failed(&first);
    let mut result = if retry_in_software {
        if resume.delivered_any() {
            tracing::warn!(
                "hardware decode failed partway; continuing this file in software from the last sample"
            );
            super::record_decode_fallback(super::DecodeFallback::HardwareToSoftwarePartway);
        } else {
            // The FFmpeg stderr tail (input path scrubbed) says why: no decoder for the size or
            // profile, a download format, a driver error.
            let reason = first
                .as_ref()
                .err()
                .map_or_else(|| "no samples".to_owned(), ToString::to_string);
            tracing::warn!(%reason, "hardware decode failed; retrying this file in software");
            super::record_decode_fallback(super::DecodeFallback::HardwareToSoftware);
        }
        resume.restart();
        run(false, false, None, &mut resume)
    } else {
        first
    };
    if matches!(&result, Err(Error::Decode(message)) if message.starts_with("uniform stream decode failed:"))
        && let Some(fix) = ReservedMatrix::probe(bins, path, cancel)?
    {
        result = run(false, false, Some(fix), &mut resume);
    }
    // Samples already reached the consumer, so a failed redo must not look like a clean failure
    // that another decode route may repeat from the start.
    if resume.delivered_any()
        && let Err(error) = &result
        && !matches!(error, Error::Cancelled)
        && !error.to_string().contains(PARTIAL_STREAM_TOKEN)
        && !error.to_string().contains(super::TIMEOUT_TOKEN)
    {
        result = Err(Error::Decode(format!("{PARTIAL_STREAM_TOKEN}: {error}")));
    }
    // Same for a redo that ends cleanly with no samples: `Ok(0)` sends the caller to the
    // timestamp grid, which would deliver the file again from the start.
    if resume.delivered_any() && matches!(result, Ok(0)) {
        result = Err(Error::Decode(format!(
            "{PARTIAL_STREAM_TOKEN}: software redo produced no samples after hardware decode failed partway"
        )));
    }
    if matches!(result, Ok(count) if count > 0) {
        // The tail after the last sample; FFmpeg has exited, so no budget runs meanwhile.
        pacer.finish(&|| cancel.fired());
    }
    result
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn decode_uniform_stream_once<F>(
    bins: &FfmpegBinaries,
    path: &Path,
    duration_ms: u64,
    width: u32,
    height: u32,
    timestamps: &[u64],
    cancel: Cancel<'_>,
    args: Vec<OsString>,
    hardware: bool,
    pacer: &mut ReadPacer<'_>,
    clock: &FileBudgetClock,
    on_frame: &mut F,
) -> Result<usize>
where
    F: FnMut(&GrayscaleFrame) -> Result<()>,
{
    let frame_len = width as usize * height as usize;
    if frame_len == 0 || timestamps.is_empty() {
        return Ok(0);
    }
    let profiling = tracing::enabled!(target: "dupesift_profile", tracing::Level::INFO);
    let profile_started = Instant::now();
    let mut cmd = Command::new(bins.ffmpeg());
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = super::spawn_fallback_child(&mut cmd).map_err(Error::Io)?;
    let spawn_time = profile_started.elapsed();
    let mut read_time = Duration::ZERO;
    let mut timestamp_time = Duration::ZERO;
    let mut copy_time = Duration::ZERO;
    let mut callback_time = Duration::ZERO;
    let mut wait_finished = None;
    let mut frames_read = 0_u64;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let child = Mutex::new(child);
    let killed_for = Mutex::new(None::<String>);
    let started = Instant::now();
    let last_frame = Mutex::new(Instant::now());
    // What earlier attempts on this file (hardware run, colour-matrix retry) left of its limit.
    let budget_limit = clock.remaining();
    // Time spent waiting for the disk rate is the caller's choice, not decoder time: it does not
    // count toward the execution budget.
    let paced_ns = AtomicU64::new(0);
    let excluded = [&paced_ns];
    let _charge = super::BudgetCharge::new(clock, started, &excluded);
    // Start of a disk-rate wait still in progress: the watcher excludes it too, so a long wait
    // is neither budget time nor a stall.
    let pacing_since = Mutex::new(None::<Instant>);
    // A frame's timestamp, or its size when that differs from the probed size.
    let (pts_tx, pts_rx) = mpsc::channel::<std::result::Result<u64, (u32, u32)>>();
    let tail = Mutex::new(super::StderrTail::new(super::StderrTail::DEFAULT_LIMIT));

    // 감시 스레드만 사유를 남긴다(취소·시간 초과·멈춤).
    let kill = |reason: &str| {
        let mut why = killed_for.lock().unwrap_or_else(PoisonError::into_inner);
        if why.is_none() {
            *why = Some(reason.to_owned());
        }
        let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
    };

    let stream_result = std::thread::scope(|scope| {
        // scope 본문이 panic해도 sender가 닫혀 감시 스레드와 자식 프로세스를 깨운다.
        let (finished, completion) = mpsc::sync_channel(1);
        let mut timed_on_frame = |frame: &GrayscaleFrame| {
            let start = profiling.then(Instant::now);
            let result = on_frame(frame);
            if let Some(start) = start {
                callback_time += start.elapsed();
            }
            result
        };
        scope.spawn(|| {
            let mut time_base: Option<(u64, u64)> = None;
            for_each_stderr_line(stderr, |line| {
                if line.contains("Parsed_showinfo") {
                    if let Some(tb) = parse_time_base(line) {
                        time_base = Some(tb);
                    } else if let Some(ms) = parse_pts_ms_with_tb(line, time_base) {
                        // Raw frames are cut at the probed size: a different real size would
                        // splice neighbouring frames into one sample.
                        let sent = match parse_frame_size(line) {
                            Some(size) if size != (width, height) => Err(size),
                            _ => Ok(ms),
                        };
                        let _ = pts_tx.send(sent);
                    }
                } else if line.contains("rror") {
                    tail.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(line.to_owned());
                }
            });
        });
        // 취소·시간 초과·멈춤을 감시한다. 읽기가 막혀 있어도 프로세스를 끝내 읽기를 풀어 준다.
        let last_frame = &last_frame;
        let paced_ns = &paced_ns;
        let pacing_since = &pacing_since;
        scope.spawn(move || {
            loop {
                if cancel.fired() {
                    kill("cancelled");
                    break;
                }
                let waiting = pacing_since
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .map(|since| since.elapsed());
                let disk_wait = Duration::from_nanos(paced_ns.load(Ordering::Relaxed))
                    + waiting.unwrap_or_default();
                if started.elapsed().saturating_sub(disk_wait) > budget_limit {
                    kill("execution budget");
                    break;
                }
                if waiting.is_none()
                    && last_frame
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .elapsed()
                        > STALL_TIMEOUT
                {
                    kill("stalled");
                    break;
                }
                match completion.recv_timeout(Duration::from_millis(100)) {
                    Ok(()) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        kill("consumer disconnected");
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        });

        let mut emitted = 0usize;
        let mut buf = vec![0u8; frame_len];
        let outcome: Result<bool> = (|| loop {
            let start = profiling.then(Instant::now);
            let read = stdout.read_exact(&mut buf);
            if let Some(start) = start {
                read_time += start.elapsed();
            }
            match read {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(true),
                Err(e) => return Err(Error::Io(e)),
            }
            *last_frame.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
            let start = profiling.then(Instant::now);
            let timestamp = pts_rx.recv_timeout(Duration::from_secs(10));
            if let Some(start) = start {
                timestamp_time += start.elapsed();
            }
            let timestamp_ms = match timestamp {
                Ok(Ok(ms)) => ms,
                Ok(Err((real_w, real_h))) => {
                    return Err(Error::Decode(format!(
                        "uniform stream: decoded frame size {real_w}x{real_h} differs from the \
                         probed {width}x{height}"
                    )));
                }
                Err(_) => {
                    return Err(Error::Decode(
                        "uniform stream: frame without a timestamp".into(),
                    ));
                }
            };
            if emitted >= timestamps.len() {
                return Ok(false);
            }
            let start = profiling.then(Instant::now);
            let frame = GrayscaleFrame {
                width,
                height,
                timestamp_ms,
                pixels: buf,
            };
            if let Some(start) = start {
                copy_time += start.elapsed();
                frames_read += 1;
            }
            let pacing = Instant::now();
            *pacing_since.lock().unwrap_or_else(PoisonError::into_inner) = Some(pacing);
            pacer.advance(timestamp_ms.min(duration_ms), &|| cancel.fired());
            let waited = pacing.elapsed();
            // Add the wait before clearing the marker, so the watcher never sees it in neither.
            paced_ns.fetch_add(
                u64::try_from(waited.as_nanos()).unwrap_or(u64::MAX),
                Ordering::Relaxed,
            );
            *pacing_since.lock().unwrap_or_else(PoisonError::into_inner) = None;
            *last_frame.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
            // The callback only borrows `&GrayscaleFrame`; once it returns, no reference to
            // `frame.pixels` can outlive the call, so reclaiming `buf` for the next read is sound.
            timed_on_frame(&frame)?;
            buf = frame.pixels;
            emitted += 1;
        })();
        // 끝까지 읽지 않았으면(예산·오류) 프로세스가 가득 찬 파이프에서 멈추지 않게 끝낸다.
        if !matches!(outcome, Ok(true)) {
            let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
        }
        drop(stdout);
        // EOF 뒤 종료하지 않는 자식도 취소·예산·멈춤으로 끝낼 수 있게 감시 스레드를 종료 뒤에 멈춘다.
        let status = super::wait_child_without_holding_lock(
            &child,
            cancel,
            &kill,
            CHILD_EXIT_POLL,
            STALL_TIMEOUT,
        );
        let _ = finished.send(());
        if profiling {
            wait_finished = Some(Instant::now());
        }
        let reason = killed_for
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match reason.as_deref() {
            Some("cancelled") => return Err(Error::Cancelled),
            Some(why @ ("execution budget" | "stalled")) => {
                return Err(Error::Decode(format!(
                    "uniform stream decode {} after {:?}: {why}",
                    super::TIMEOUT_TOKEN,
                    started.elapsed()
                )));
            }
            _ => {}
        }
        // Ok(true): the stream ended by itself; Ok(false): the budget was reached and the child
        // was killed here, so its exit status says nothing about the decode.
        let reached_end = matches!(outcome, Ok(true));
        // 감시 스레드가 끝낸 경우를 먼저 보고, 그 밖의 읽기 오류는 여기서 돌려준다. 이미 프레임을 내보냈으면
        // 다른 경로로 다시 디코드하지 않도록 표시한다.
        if let Err(error) = outcome {
            return Err(if emitted > 0 && !matches!(error, Error::Cancelled) {
                Error::Decode(format!("{PARTIAL_STREAM_TOKEN}: {error}"))
            } else {
                error
            });
        }
        if reason.is_none() && !status.map_err(Error::Io)?.success() {
            let tail = tail
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .join_scrubbed(path);
            if emitted == 0 {
                return Err(Error::Decode(format!(
                    "uniform stream decode failed: {tail}"
                )));
            }
            // A software decode that fails late keeps the samples it produced (a damaged tail
            // still leaves a usable fingerprint); a hardware decode is redone in software.
            if hardware && reached_end {
                return Err(Error::Decode(format!(
                    "{PARTIAL_STREAM_TOKEN}: {HARDWARE_MIDSTREAM_TOKEN} after {emitted} samples: {tail}"
                )));
            }
        }
        Ok(emitted)
    });
    if profiling {
        tracing::info!(target: "dupesift_profile",
            frames = frames_read,
            frame_bytes = frame_len,
            total_ms = profile_started.elapsed().as_secs_f64() * 1000.0,
            spawn_ms = spawn_time.as_secs_f64() * 1000.0,
            stdout_read_ms = read_time.as_secs_f64() * 1000.0,
            timestamp_wait_ms = timestamp_time.as_secs_f64() * 1000.0,
            pixel_copy_ms = copy_time.as_secs_f64() * 1000.0,
            callback_ms = callback_time.as_secs_f64() * 1000.0,
            post_wait_ms = wait_finished.map_or(0.0, |t| t.elapsed().as_secs_f64() * 1000.0),
            "ffmpeg uniform stream profile");
    }
    stream_result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midstream_resume_delivers_each_sample_once() {
        let mut resume = MidstreamResume::default();
        assert!(!resume.delivered_any());
        // Hardware delivers 0 and 1000, then fails.
        assert!(resume.admit(0) && resume.admit(1000));
        resume.restart();
        // The software redo starts over: samples already delivered are dropped.
        assert!(!resume.admit(0) && !resume.admit(1000));
        assert!(resume.admit(2000) && resume.admit(3000));
        // A second redo continues after the last sample delivered by either run.
        resume.restart();
        assert!(!resume.admit(3000) && resume.admit(4000));
        // A redo before anything was delivered skips nothing.
        let mut fresh = MidstreamResume::default();
        fresh.restart();
        assert!(fresh.admit(0));
    }

    #[test]
    fn showinfo_frame_size_is_read_from_the_s_field() {
        let line = "[Parsed_showinfo_2 @ 0x1] n:   0 pts:      0 pts_time:0 duration:1 \
                    pos: 48 fmt:yuv420p sar:1/1 s:1920x1080 i:P iskey:1 type:I";
        assert_eq!(parse_frame_size(line), Some((1920, 1080)));
        assert_eq!(
            parse_frame_size("[Parsed_showinfo_2 @ 0x1] config in time_base: 1/25"),
            None
        );
    }

    #[test]
    fn stderr_lines_after_invalid_utf8_still_arrive() {
        let mut raw = b"first\n".to_vec();
        raw.extend_from_slice(b"tag \xff\xfe raw\r\n");
        raw.extend_from_slice(b"[Parsed_showinfo_2] n:0 pts:40 pts_time:0.04\n");
        let mut lines = Vec::new();
        for_each_stderr_line(raw.as_slice(), |line| lines.push(line.to_owned()));
        assert_eq!(lines.len(), 3);
        assert!(lines[1].starts_with("tag ") && lines[1].ends_with(" raw"));
        assert_eq!(parse_pts_ms(&lines[2]), Some(40));
    }

    /// Hardware delivers samples and fails; the software redo exits cleanly with nothing. The
    /// result must stay partial, or the caller's timestamp grid repeats the file from 0 ms.
    #[test]
    #[cfg(windows)]
    fn empty_software_redo_after_partial_hardware_stays_partial() {
        let Ok(bins) = FfmpegBinaries::resolve() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        if hw_decode_args(false).is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        let made = Command::new(bins.ffmpeg())
            .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i"])
            .arg("testsrc2=size=160x90:rate=25:duration=6")
            .args(["-c:v", "mpeg4", "-pix_fmt", "yuv420p", "-g", "25", "-y"])
            .arg(&video)
            .status()
            .unwrap();
        assert!(made.success());
        let wrapper = dir.path().join("ffmpeg_hw_then_empty.cmd");
        std::fs::write(
            &wrapper,
            format!(
                "@echo off\r\necho %* | findstr /C:\"-hwaccel\" >nul\r\nif not %errorlevel%==0 exit /b 0\r\n\"{}\" %*\r\nexit /b 1\r\n",
                bins.ffmpeg().display()
            ),
        )
        .unwrap();
        let hw_only_bins = FfmpegBinaries::new(wrapper, bins.ffprobe().to_path_buf());
        let mut delivered = 0usize;
        let result = decode_uniform_streaming(
            &hw_only_bins,
            &video,
            6000,
            160,
            90,
            8,
            Cancel::default(),
            true,
            false,
            &FileBudgetClock::for_file(),
            &mut |_| {
                delivered += 1;
                Ok(())
            },
        );
        if delivered == 0 {
            return; // The hardware run itself produced nothing here: not the case under test.
        }
        let message = result.unwrap_err().to_string();
        assert!(message.contains(PARTIAL_STREAM_TOKEN), "{message}");
    }

    /// A surface download that fails before the first sample (a 10-bit file meeting the NV12
    /// `hwdownload`) is retried on the GPU with FFmpeg's own download, not sent to software.
    #[test]
    #[cfg(windows)]
    fn failed_surface_download_retries_hardware_without_the_surface_before_software() {
        let Ok(bins) = FfmpegBinaries::resolve() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        if hw_decode_args(false).is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        let made = Command::new(bins.ffmpeg())
            .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i"])
            .arg("testsrc2=size=160x90:rate=25:duration=6")
            .args(["-c:v", "mpeg4", "-pix_fmt", "yuv420p", "-g", "25", "-y"])
            .arg(&video)
            .status()
            .unwrap();
        assert!(made.success());
        let log = dir.path().join("runs.txt");
        let wrapper = dir.path().join("ffmpeg_surface_fails.cmd");
        std::fs::write(
            &wrapper,
            format!(
                "@echo off\r\n\
                 echo %* | findstr /C:\"hwdownload\" >nul\r\n\
                 if %errorlevel%==0 (echo surface>>\"{log}\" & exit /b 1)\r\n\
                 echo %* | findstr /C:\"-hwaccel\" >nul\r\n\
                 if %errorlevel%==0 (echo auto>>\"{log}\") else (echo software>>\"{log}\")\r\n\
                 \"{ffmpeg}\" %*\r\n\
                 exit /b %errorlevel%\r\n",
                log = log.display(),
                ffmpeg = bins.ffmpeg().display()
            ),
        )
        .unwrap();
        let surface_fails_bins = FfmpegBinaries::new(wrapper, bins.ffprobe().to_path_buf());
        let mut delivered = 0usize;
        let fallbacks_before = super::super::DecodeFallbackCounts::snapshot();
        decode_uniform_streaming(
            &surface_fails_bins,
            &video,
            6000,
            160,
            90,
            8,
            Cancel::default(),
            true,
            false,
            &FileBudgetClock::for_file(),
            &mut |_| {
                delivered += 1;
                Ok(())
            },
        )
        .unwrap();
        assert!(delivered > 0);
        let runs = std::fs::read_to_string(&log).unwrap();
        let runs: Vec<&str> = runs.split_whitespace().collect();
        assert_eq!(runs, ["surface", "auto"]);
        let fallbacks = super::super::DecodeFallbackCounts::snapshot().since(fallbacks_before);
        assert!(fallbacks.surface_retry >= 1, "{fallbacks:?}");
    }

    #[test]
    fn hardware_exit_after_samples_is_a_midstream_failure_and_software_keeps_samples() {
        let Ok(bins) = FfmpegBinaries::resolve() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        let made = Command::new(bins.ffmpeg())
            .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i"])
            .arg("testsrc2=size=160x90:rate=25:duration=6")
            .args(["-c:v", "mpeg4", "-pix_fmt", "yuv420p", "-g", "25", "-y"])
            .arg(&video)
            .status()
            .unwrap();
        assert!(made.success());
        // Real FFmpeg emits every sample, then the wrapper exits 1 as a broken decoder would.
        #[cfg(windows)]
        let wrapper = {
            let p = dir.path().join("ffmpeg_exit1.cmd");
            std::fs::write(
                &p,
                format!(
                    "@echo off\r\n\"{}\" %*\r\nexit /b 1\r\n",
                    bins.ffmpeg().display()
                ),
            )
            .unwrap();
            p
        };
        #[cfg(unix)]
        let wrapper = {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.path().join("ffmpeg_exit1.sh");
            std::fs::write(
                &p,
                format!(
                    "#!/bin/sh\n\"{}\" \"$@\"\nexit 1\n",
                    bins.ffmpeg().display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let exit1_bins = FfmpegBinaries::new(wrapper, bins.ffprobe().to_path_buf());
        let duration_ms = 6000;
        let timestamps = crate::fallback::decode::plan_fallback_timestamps_strided(duration_ms, 8);
        let run = |hardware: bool| {
            let mut pacer = ReadPacer::new(None, 0, duration_ms);
            let mut samples = 0usize;
            let result = decode_uniform_stream_once(
                &exit1_bins,
                &video,
                duration_ms,
                160,
                90,
                &timestamps,
                Cancel::default(),
                // Software arguments in both runs: only the flag says which decoder it was.
                uniform_stream_args(&video, &timestamps, false, false),
                hardware,
                &mut pacer,
                &FileBudgetClock::for_file(),
                &mut |_| {
                    samples += 1;
                    Ok(())
                },
            );
            (result, samples)
        };
        let (software, software_samples) = run(false);
        assert!(software_samples >= 2);
        assert_eq!(
            software.unwrap(),
            software_samples,
            "software keeps its samples"
        );
        let (hardware, hardware_samples) = run(true);
        assert_eq!(hardware_samples, software_samples);
        let message = hardware.unwrap_err().to_string();
        assert!(
            message.contains(HARDWARE_MIDSTREAM_TOKEN) && message.contains(PARTIAL_STREAM_TOKEN),
            "{message}"
        );
    }

    #[test]
    fn missing_input_is_scrubbed_from_anchor_and_stream_errors() {
        let Ok(bins) = FfmpegBinaries::resolve() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let path = Path::new("synthetic-private-folder/missing-clip.mp4");
        let budget = FfmpegExecutionBudget::new(Duration::from_secs(5));
        let anchor =
            probe_head_anchor(&bins, path, Cancel::default(), &budget).expect_err("missing file");
        let stream = decode_uniform_streaming(
            &bins,
            path,
            1000,
            16,
            16,
            1,
            Cancel::default(),
            false,
            false,
            &FileBudgetClock::for_file(),
            &mut |_| Ok(()),
        )
        .expect_err("missing file");
        for error in [anchor, stream] {
            let message = error.to_string();
            assert!(!message.contains("synthetic-private-folder"), "{message}");
            assert!(!message.contains("missing-clip.mp4"), "{message}");
        }
    }

    #[test]
    fn pts_is_read_from_showinfo_lines() {
        let tb = parse_time_base(
            "[Parsed_showinfo_1 @ 0000] config in time_base: 1/30000, frame_rate: 30000/1001",
        );
        assert_eq!(tb, Some((1, 30_000)));
        let line = "[Parsed_showinfo_1 @ 0000] n:   3 pts:  90090 pts_time:3.003   duration: 1001";
        assert_eq!(parse_pts_ms(line), Some(3_003));
        assert_eq!(parse_pts_ms_with_tb(line, tb), Some(3_003));
        // Long timestamps (>1000s) avoid `pts_time` 6-significant-digit truncation via exact `pts:`.
        let long_line =
            "[Parsed_showinfo_1 @ 0000] n: 1000 pts: 30002010 pts_time:1000.07 duration: 1001";
        assert_eq!(parse_pts_ms_with_tb(long_line, tb), Some(1_000_067));
        assert_eq!(parse_pts_ms("no timestamp here"), None);
    }

    #[cfg(windows)]
    #[test]
    fn hardware_args_name_the_api_and_download_only_selected_frames() {
        let args: Vec<String> =
            uniform_stream_args(Path::new("/x.mp4"), &[0, 2_500, 5_000], true, false)
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
        assert!(args.windows(2).any(|w| w == ["-hwaccel", "d3d11va"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["-hwaccel_output_format", "d3d11"])
        );
        let vf = args.iter().find(|a| a.contains("select=")).expect("filter");
        let setpts_at = vf.find("setpts=PTS-STARTPTS").expect("setpts");
        let select_at = vf.find("select=").expect("select");
        let download_at = vf.find(HW_DOWNLOAD_FILTER).expect("download");
        let info_at = vf.find("showinfo").expect("showinfo");
        assert!(setpts_at < select_at && select_at < download_at && download_at < info_at);
    }

    #[cfg(windows)]
    #[test]
    fn hardware_args_with_display_transform_omit_hw_surface_so_autorotate_runs() {
        let args: Vec<String> =
            uniform_stream_args(Path::new("/x.mp4"), &[0, 2_500, 5_000], true, true)
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
        assert!(args.windows(2).any(|w| w == ["-hwaccel", "d3d11va"]));
        assert!(
            !args.iter().any(|a| a == "-hwaccel_output_format"),
            "rotated video must not keep frames on a hw surface (breaks FFmpeg autorotate)"
        );
        let vf = args.iter().find(|a| a.contains("select=")).expect("filter");
        assert!(
            !vf.contains("hwdownload"),
            "vf should omit hwdownload: {vf}"
        );
    }

    #[test]
    fn software_args_skip_non_reference_frames_and_select_uniform_grid() {
        let args: Vec<String> =
            uniform_stream_args(Path::new("/x.mp4"), &[0, 2_500, 5_000], false, false)
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
        assert!(args.windows(2).any(|w| w == ["-skip_frame", "noref"]));
        assert!(!args.iter().any(|a| a == "-skip_loop_filter"));
        assert!(args.iter().any(|a| a.contains("setpts=PTS-STARTPTS")));
        assert!(args.iter().any(|a| a.contains("prev_selected_t+2.500")));
        assert!(!args.iter().any(|a| a == "nokey"));
    }

    #[test]
    fn seek_args_preserve_the_canonical_timeline_and_gray_contract() {
        let head: Vec<String> = uniform_head_anchor_args(Path::new("/x.mp4"))
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(head.windows(2).any(|w| w == ["-v", "error"]));
        assert!(head.iter().any(|a| a == "-nostats"));
        assert!(head.windows(2).any(|w| w == ["-copyts", "-start_at_zero"]));
        assert!(head.windows(2).any(|w| w == ["-skip_frame", "noref"]));
        assert!(head.windows(2).any(|w| w == ["-enc_time_base", "filter"]));
        assert!(
            head.windows(2)
                .any(|w| w == ["-avoid_negative_ts", "disabled"])
        );
        assert!(head.windows(2).any(|w| w == ["-frames:v", "1"]));
        assert!(head.windows(2).any(|w| w == ["-f", "framecrc"]));
        assert!(head.iter().any(|a| a == "pipe:1"));
        let head_vf = head
            .iter()
            .find(|arg| arg.contains(crate::fallback::decode::GRAY_FILTER))
            .expect("head filter");
        assert!(head_vf.ends_with(",crop=1:1:0:0"));
        assert!(
            !head.iter().any(|a| a.contains("showinfo")),
            "seek path must not depend on av_log showinfo output"
        );

        let anchored: Vec<String> = uniform_anchored_seek_args(Path::new("/x.mp4"), 3_250, 75_075)
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(anchored.windows(2).any(|w| w == ["-v", "quiet"]));
        assert!(anchored.iter().any(|a| a == "-nostats"));
        assert!(
            anchored
                .windows(2)
                .any(|w| w == ["-copyts", "-start_at_zero"])
        );
        assert!(anchored.windows(2).any(|w| w == ["-ss", "3.250"]));
        assert!(anchored.windows(2).any(|w| w == ["-skip_frame", "noref"]));
        assert!(
            anchored
                .windows(2)
                .any(|w| w == ["-enc_time_base", "filter"])
        );
        assert!(
            anchored
                .windows(2)
                .any(|w| w == ["-avoid_negative_ts", "disabled"])
        );
        assert!(anchored.windows(2).any(|w| w == ["-f", "framecrc"]));
        assert!(anchored.iter().any(|a| a == "pipe:2"));
        let anchored_fc = anchored
            .iter()
            .find(|arg| arg.contains("select="))
            .expect("anchored filter_complex");
        assert!(anchored_fc.contains("select='gte(pts,75075)'"));
        assert!(anchored_fc.contains(crate::fallback::decode::GRAY_FILTER));
        assert!(
            !anchored_fc.contains("setpts=PTS-STARTPTS"),
            "seek must not rebase PTS at the seek point"
        );
        assert!(!anchored.iter().any(|a| a.contains("showinfo")));

        let near: Vec<String> = uniform_near_start_args(Path::new("/x.mp4"), 1_000)
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(near.windows(2).any(|w| w == ["-v", "quiet"]));
        assert!(!near.iter().any(|a| a == "-ss"));
        assert!(!near.iter().any(|a| a == "-frames:v"));
        let near_fc = near
            .iter()
            .find(|arg| arg.contains("setpts=PTS-STARTPTS"))
            .expect("near-start filter_complex");
        assert!(near_fc.contains("select='gte(t,0.998)'"));
        assert!(near_fc.contains(crate::fallback::decode::GRAY_FILTER));
        assert!(!near.iter().any(|a| a.contains("showinfo")));

        let zero: Vec<String> = uniform_near_start_args(Path::new("/x.mp4"), 0)
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            zero.windows(2).filter(|w| *w == ["-frames:v", "1"]).count(),
            2
        );
    }

    #[test]
    fn framecrc_parser_extracts_exact_rational_time_base_and_signed_pts() {
        let sample = b"#tb 0: 208333/5000000\n#media_type 0: video\n#codec_id 0: rawvideo\n#dimensions 0: 1x1\n0,          0,          0,        1,        1, 0x00000000\n";
        assert_eq!(
            parse_framecrc_single_frame(sample),
            Some(((208_333, 5_000_000), 0))
        );

        let negative =
            b"#tb 0: 1/1000\n0,       -100,       -100,       40,        1, 0x00000000\n";
        assert_eq!(
            parse_framecrc_single_frame(negative),
            Some(((1, 1_000), -100))
        );

        let na_dts =
            b"#tb 0: 1/10240\n0,        N/A,      95232,     1024,        1, 0x000000ab, F=0x0\n";
        assert_eq!(
            parse_framecrc_single_frame(na_dts),
            Some(((1, 10_240), 95_232))
        );

        assert_eq!(parse_framecrc_time_base("#tb 1: 1/1000"), None);
        assert_eq!(parse_framecrc_time_base("#tb 0: 0/1000"), None);
        assert_eq!(
            parse_framecrc_pts("1, 0, 100, 1, 1, 0x00000000"),
            None,
            "must ignore non-stream-0 packets"
        );
        assert_eq!(
            parse_framecrc_pts("0, 0, 100, 1, 0, 0x00000000"),
            None,
            "must reject zero-byte packets"
        );
        assert_eq!(parse_framecrc_pts("random error text"), None);
    }

    #[test]
    fn min_delta_pts_matches_pts_to_ms_half_up_rounding() {
        for (tb_num, tb_den, target_ms) in [
            (1_u64, 1_000_u64, 0_u64),
            (1, 1_000, 1),
            (1, 1_000, 7_250),
            (1, 30_000, 2_503), // 29.97fps frame 75: pts=75075 -> 2.5025s -> 2503ms
            (1, 90_000, 10_001),
            (208_333, 5_000_000, 1_000), // AVI rational time_base
            (1, 3, 1_000),               // odd denominator
        ] {
            let delta = min_delta_pts_for_ms(target_ms, tb_num, tb_den).expect("delta");
            assert!(
                pts_to_ms(delta, tb_num, tb_den) >= target_ms,
                "delta={delta} for {target_ms}ms at {tb_num}/{tb_den}"
            );
            if delta > 0 {
                assert!(
                    pts_to_ms(delta - 1, tb_num, tb_den) < target_ms,
                    "delta-1={} must be < {target_ms}ms at {tb_num}/{tb_den}",
                    delta - 1
                );
            }
        }
        assert_eq!(pts_to_signed_ms(-1_500, 1, 1_000), Some(-1_500));
        assert_eq!(pts_to_signed_ms(-100, 1, 1_000), Some(-100));
        assert_eq!(pts_to_signed_ms(15_360, 1, 10_240), Some(1_500));
    }
}
