use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use dupesift_core::{Error, Result};
use dupesift_parser::fallback::{FfmpegBinaries, RENDER_TIMEOUT_SECS, run_with_timeout};

use crate::plan::{RenderPlan, plan};
use crate::transform::Recipe;

pub fn render(bins: &FfmpegBinaries, render_plan: &RenderPlan) -> Result<PathBuf> {
    if let Some(sidecar) = &render_plan.sidecar_srt {
        fs::write(&sidecar.path, &sidecar.content).map_err(Error::Io)?;
    }
    let output = run_with_timeout(
        Command::new(encoder_ffmpeg(bins, &render_plan.args)).args(&render_plan.args),
        std::time::Duration::from_secs(RENDER_TIMEOUT_SECS),
        "synth",
    )?;
    if !output.status.success() {
        return Err(Error::Decode(format!(
            "ffmpeg synth render failed ({}) for {}",
            output.status,
            render_plan.output.display()
        )));
    }
    Ok(render_plan.output.clone())
}

/// Recipes encode H.264/H.265 with the GPL libx264/libx265, which the pinned LGPL bundle lacks. Tests
/// decode with that bundle, so when it cannot encode the recipe, encode with the generation-only FFmpeg
/// (`DUPESIFT_GEN_FFMPEG_DIR`, else `data/eval/ffmpeg`) instead of failing on an unknown encoder.
/// An FFmpeg that has the encoder (the eval tools pass the generation one) is used as given.
fn encoder_ffmpeg(bins: &FfmpegBinaries, args: &[OsString]) -> PathBuf {
    let needed = ["libx264", "libx265"]
        .into_iter()
        .find(|enc| args.iter().any(|arg| arg == enc));
    let Some(encoder) = needed else {
        return bins.ffmpeg().to_path_buf();
    };
    if lists_encoder(bins.ffmpeg(), encoder) {
        return bins.ffmpeg().to_path_buf();
    }
    let dir = std::env::var_os("DUPESIFT_GEN_FFMPEG_DIR").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/eval/ffmpeg"),
        PathBuf::from,
    );
    let generator = FfmpegBinaries::from_dir(&dir);
    if generator.ffmpeg().is_file() {
        generator.ffmpeg().to_path_buf()
    } else {
        bins.ffmpeg().to_path_buf()
    }
}

/// Whether `ffmpeg -encoders` lists `encoder`, asked once per binary.
fn lists_encoder(ffmpeg: &Path, encoder: &str) -> bool {
    static LISTED: std::sync::Mutex<Vec<(PathBuf, String)>> = std::sync::Mutex::new(Vec::new());
    let mut cache = LISTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, listed)) = cache.iter().find(|(path, _)| path == ffmpeg) {
        return listed.split_whitespace().any(|word| word == encoder);
    }
    let listed = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-encoders"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let found = listed.split_whitespace().any(|word| word == encoder);
    cache.push((ffmpeg.to_path_buf(), listed));
    found
}

pub fn render_recipe(
    bins: &FfmpegBinaries,
    recipe: &Recipe,
    seed: u64,
    out_dir: &Path,
) -> Result<PathBuf> {
    let render_plan = plan(recipe, seed, out_dir)?;
    render(bins, &render_plan)
}

/// 번들마다 포함된 H.264 인코더가 다르다(`libx264`가 없고 `libopenh264`만 있는 빌드가 있다).
/// 실제로 쓸 수 있는 인코더를 한 번만 조사해서 고정한다. 반환값은 (인코더, 인코더 전용 인자).
fn h264_encoder(bins: &FfmpegBinaries) -> (&'static str, &'static [&'static str]) {
    static CELL: std::sync::OnceLock<(&'static str, &'static [&'static str])> =
        std::sync::OnceLock::new();
    *CELL.get_or_init(|| {
        let listed = Command::new(bins.ffmpeg())
            .args(["-hide_banner", "-loglevel", "error", "-encoders"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        // libx264의 ultrafast preset은 x264 전용 인자라 다른 인코더에 넘기면 실패한다.
        if listed.contains("libx264") {
            ("libx264", &["-preset", "ultrafast"][..])
        } else if listed.contains("libopenh264") {
            ("libopenh264", &[][..])
        } else {
            ("mpeg4", &[][..])
        }
    })
}

pub fn render_testsrc(
    bins: &FfmpegBinaries,
    out_dir: &Path,
    seed: u64,
    duration_ms: u64,
    width: u32,
    height: u32,
) -> Result<PathBuf> {
    let output = out_dir.join(format!("source.{seed:016x}.mp4"));
    let lavfi = format!(
        "testsrc=duration={}:size={width}x{height}:rate=30",
        seconds(duration_ms)
    );
    let mut args: Vec<OsString> = Vec::new();
    for flag in [
        "-v",
        "error",
        "-hide_banner",
        "-nostdin",
        "-y",
        "-fflags",
        "+bitexact",
        "-f",
        "lavfi",
        "-i",
    ] {
        args.push(flag.into());
    }
    args.push(lavfi.into());
    let (encoder, encoder_args) = h264_encoder(bins);
    // plan.rs와 같이 인코더 스레드를 고정해 PC 간 출력을 같게 한다.
    for flag in ["-c:v", encoder, "-threads", "1"] {
        args.push(flag.into());
    }
    for flag in encoder_args {
        args.push((*flag).into());
    }
    for flag in [
        "-pix_fmt",
        "yuv420p",
        "-g",
        "30",
        "-an",
        "-map_metadata",
        "-1",
        "-bitexact",
    ] {
        args.push(flag.into());
    }
    args.push(output.clone().into_os_string());

    let run_output = run_with_timeout(
        Command::new(bins.ffmpeg()).args(&args),
        std::time::Duration::from_secs(RENDER_TIMEOUT_SECS),
        "synth",
    )?;
    if !run_output.status.success() {
        return Err(Error::Decode(format!(
            "ffmpeg testsrc render failed ({})",
            run_output.status
        )));
    }
    Ok(output)
}

#[allow(clippy::too_many_arguments)]
pub fn render_source(
    bins: &FfmpegBinaries,
    out_dir: &Path,
    name: &str,
    pattern: &str,
    duration_ms: u64,
    width: u32,
    height: u32,
    fps: u32,
    gop: u32,
) -> Result<PathBuf> {
    let output = out_dir.join(format!("source.{name}.mp4"));
    let lavfi = format!("{pattern}=size={width}x{height}:rate={fps}");
    let secs = seconds(duration_ms);
    let gop = gop.to_string();
    let fps = fps.to_string();
    let mut args: Vec<OsString> = Vec::new();
    for flag in [
        "-v",
        "error",
        "-hide_banner",
        "-nostdin",
        "-y",
        "-fflags",
        "+bitexact",
        "-f",
        "lavfi",
        "-i",
    ] {
        args.push(flag.into());
    }
    args.push(lavfi.into());
    let (encoder, encoder_args) = h264_encoder(bins);
    for flag in ["-t", &secs, "-c:v", encoder, "-threads", "1"] {
        args.push(flag.into());
    }
    for flag in encoder_args {
        args.push((*flag).into());
    }
    for flag in [
        "-pix_fmt",
        "yuv420p",
        "-r",
        &fps,
        "-g",
        &gop,
        "-keyint_min",
        &gop,
        "-sc_threshold",
        "0",
        "-an",
        "-map_metadata",
        "-1",
        "-bitexact",
    ] {
        args.push(flag.into());
    }
    args.push(output.clone().into_os_string());

    let run_output = run_with_timeout(
        Command::new(bins.ffmpeg()).args(&args),
        std::time::Duration::from_secs(RENDER_TIMEOUT_SECS),
        "synth",
    )?;
    if !run_output.status.success() {
        return Err(Error::Decode(format!(
            "ffmpeg source render failed ({}) for pattern {pattern:?}",
            run_output.status
        )));
    }
    Ok(output)
}

fn seconds(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}
