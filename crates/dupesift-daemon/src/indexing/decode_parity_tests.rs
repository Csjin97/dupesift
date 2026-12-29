//! Decode-path fingerprint parity tests (`split_decode` vs `uniform_stream`,
//! VFR / non-zero `start_time`, rotation metadata, hardware decode, and long-file stride).

use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dupesift_core::types::Codec;
use dupesift_fingerprint::format::decode_tier2;
use dupesift_parser::Cancel;
use dupesift_parser::fallback::{DecodeConcurrency, FfmpegBinaries, probe_fallback};
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;

use super::LearnedIndexOutcome;
use super::decode::{
    probe_decode_fingerprint_streaming_full, probe_decode_fingerprint_with_learned,
};
use super::split_decode::{LearnedBranchOutcome, decode_split_noref_streaming};
use crate::precise::infer_pool::{FrameQueueLimits, LearnedInferencePool};
use crate::precise::model::ModelManifest;

/// Creates a temporary directory under `<repo>/test-results/_tmp` so test media never writes to
/// the system drive and is automatically removed when the `TempDir` drops.
pub(super) fn parity_tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-results/_tmp");
    std::fs::create_dir_all(&base).expect("create test-results/_tmp");
    tempfile::tempdir_in(&base).expect("create parity tempdir")
}

#[allow(clippy::cast_precision_loss)]
pub(super) fn fake_pool(dims: usize, calls: Arc<AtomicUsize>) -> Arc<LearnedInferencePool> {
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

fn try_encode_h264(
    ffmpeg: &Path,
    path: &Path,
    duration_secs: u32,
    fps: u32,
    with_audio: bool,
    encoder_args: &[&str],
) -> bool {
    let vsrc = format!("testsrc2=size=160x96:rate={fps}:duration={duration_secs}");
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", &vsrc]);
    if with_audio {
        let asrc = format!("sine=frequency=440:duration={duration_secs}");
        cmd.args(["-f", "lavfi", "-i", &asrc]);
    }
    cmd.args(encoder_args);
    cmd.args(["-pix_fmt", "yuv420p", "-g", "25"]);
    if with_audio {
        cmd.args(["-c:a", "aac", "-shortest"]);
    }
    cmd.arg("-y").arg(path);
    cmd.output().is_ok_and(|out| out.status.success())
}

/// Generates a real B-frame H.264 clip (`has_b_frames == Some(true)`) using the bundled FFmpeg
/// (`libx264` when compiled in, or Windows `MediaFoundation` `h264_mf` High profile with `-bf 2`),
/// falling back to `DUPESIFT_GEN_FFMPEG_DIR` if set. Returns `false` if no B-frame-capable H.264
/// encoder is available in this environment.
pub(super) fn encode_bframe_h264(
    bins: &FfmpegBinaries,
    path: &Path,
    duration_secs: u32,
    fps: u32,
    with_audio: bool,
) -> bool {
    let libx264_args = [
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-bf",
        "2",
        "-x264-params",
        "bframes=2:b-adapt=0:scenecut=0",
    ];
    let h264_mf_args = ["-c:v", "h264_mf", "-profile:v", "100", "-bf", "2"];

    let mut candidates: Vec<(PathBuf, &[&str])> = vec![
        (bins.ffmpeg().to_path_buf(), &libx264_args),
        (bins.ffmpeg().to_path_buf(), &h264_mf_args),
    ];
    if let Some(gen_dir) = std::env::var_os("DUPESIFT_GEN_FFMPEG_DIR") {
        let generator = FfmpegBinaries::from_dir(Path::new(&gen_dir));
        if generator.ffmpeg().is_file() {
            candidates.push((generator.ffmpeg().to_path_buf(), &libx264_args));
        }
    }

    for (ffmpeg, args) in candidates {
        let _ = std::fs::remove_file(path);
        if try_encode_h264(&ffmpeg, path, duration_secs, fps, with_audio, args)
            && let Ok(meta) = probe_fallback(bins, path)
            && meta.codec == Codec::H264
            && meta.has_b_frames == Some(true)
        {
            return true;
        }
    }
    let _ = std::fs::remove_file(path);
    false
}

/// Generates a real B-frame HEVC clip (`has_b_frames == Some(true)`) with the bundled FFmpeg's
/// `libkvazaar` encoder (`gop=8`, hierarchical B-frames).
pub(super) fn encode_bframe_hevc(
    bins: &FfmpegBinaries,
    path: &Path,
    duration_secs: u32,
    fps: u32,
    with_audio: bool,
) {
    // NVIDIA's D3D11VA HEVC decoder rejects 160x96 up to 320x96 ("No valid decoder configuration
    // available", RTX 5070 Ti); 320x192 decodes. Smaller clips test the size limit, not parity.
    let vsrc = format!("testsrc2=size=320x192:rate={fps}:duration={duration_secs}");
    let mut cmd = Command::new(bins.ffmpeg());
    cmd.args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", &vsrc]);
    if with_audio {
        let asrc = format!("sine=frequency=440:duration={duration_secs}");
        cmd.args(["-f", "lavfi", "-i", &asrc]);
    }
    cmd.args([
        "-c:v",
        "libkvazaar",
        "-pix_fmt",
        "yuv420p",
        "-kvazaar-params",
        "gop=8,period=32",
    ]);
    if with_audio {
        cmd.args(["-c:a", "aac", "-shortest"]);
    }
    cmd.arg("-y").arg(path);
    let out = cmd.output().expect("spawn libkvazaar HEVC encode");
    assert!(
        out.status.success(),
        "libkvazaar HEVC encode failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let meta = probe_fallback(bins, path).expect("probe HEVC fixture");
    assert_eq!(meta.codec, Codec::H265, "fixture must probe as HEVC");
    assert_eq!(
        meta.has_b_frames,
        Some(true),
        "libkvazaar gop=8 fixture must carry real B-frames"
    );
}

fn assert_split_matches_uniform(bins: &FfmpegBinaries, dir: &Path, path: &Path, label: &str) {
    let conc = DecodeConcurrency::serial();
    let (_, std_frames, std_art, _) = probe_decode_fingerprint_streaming_full(
        bins,
        path,
        crate::DEFAULT_FALLBACK_DECODE_BUDGET,
        &conc,
        Cancel::default(),
        true,
    )
    .unwrap_or_else(|e| panic!("[{label}] uniform_stream decode failed: {e}"));

    let calls = Arc::new(AtomicUsize::new(0));
    let pool = fake_pool(16, Arc::clone(&calls));
    let learned_out = probe_decode_fingerprint_with_learned(
        bins,
        path,
        crate::DEFAULT_FALLBACK_DECODE_BUDGET,
        &conc,
        Cancel::default(),
        true,
        &pool,
        None,
        Some(dir),
    )
    .unwrap_or_else(|e| panic!("[{label}] split_decode failed: {e}"));

    assert_eq!(
        learned_out.frame_count, std_frames,
        "[{label}] gray frame count mismatch between learned ON and OFF"
    );
    assert_eq!(
        learned_out.artifacts.tier1_blob, std_art.tier1_blob,
        "[{label}] tier1 pHash bytes must be identical across learned ON/OFF"
    );
    assert_eq!(
        learned_out.artifacts.tier2_blob, std_art.tier2_blob,
        "[{label}] tier2 pHash bytes must be identical across learned ON/OFF"
    );
    assert_eq!(
        learned_out.artifacts.partial_blob, std_art.partial_blob,
        "[{label}] partial pHash bytes must be identical across learned ON/OFF"
    );
    assert_eq!(
        learned_out.artifacts.edge_hash, std_art.edge_hash,
        "[{label}] edge_hash mismatch across learned ON/OFF"
    );
    assert_eq!(
        learned_out.artifacts.center_crop_phash, std_art.center_crop_phash,
        "[{label}] center_crop_phash mismatch across learned ON/OFF"
    );
    match learned_out.learned {
        Some(LearnedIndexOutcome::Done {
            sample_count,
            dims,
            blob,
            phashes,
            ..
        }) => {
            assert!(
                sample_count >= 5,
                "[{label}] expected >= 5 1fps RGB samples, got {sample_count}"
            );
            assert_eq!(dims, 16, "[{label}] dims");
            assert_eq!(blob.len(), sample_count as usize * 16, "[{label}] blob len");
            assert_eq!(
                phashes.len(),
                sample_count as usize,
                "[{label}] phashes len"
            );
        }
        Some(LearnedIndexOutcome::Retry) => {
            panic!("[{label}] expected LearnedIndexOutcome::Done, got Retry")
        }
        Some(LearnedIndexOutcome::Failed { model_id, error }) => {
            panic!("[{label}] expected LearnedIndexOutcome::Done, got Failed({model_id}: {error})")
        }
        None => panic!("[{label}] expected LearnedIndexOutcome::Done, got None"),
    }
    assert!(
        calls.load(Ordering::Relaxed) >= 5,
        "[{label}] expected inference calls on moving synthetic video"
    );
}

#[test]
fn split_decode_matches_uniform_stream_on_real_bframe_h264_and_hevc() {
    let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = parity_tempdir();

    // 1. Real B-frame HEVC (always available via bundled libkvazaar).
    for with_audio in [false, true] {
        let name = if with_audio {
            "bframe_hevc_audio.mp4"
        } else {
            "bframe_hevc.mp4"
        };
        let path = dir.path().join(name);
        encode_bframe_hevc(&bins, &path, 6, 25, with_audio);
        assert_split_matches_uniform(&bins, dir.path(), &path, name);
    }

    // 2. Real B-frame H.264 (bundled h264_mf High -bf 2 on Windows, libx264 on Linux/gen FFmpeg).
    let mut h264_tested = 0usize;
    for with_audio in [false, true] {
        let name = if with_audio {
            "bframe_h264_audio.mp4"
        } else {
            "bframe_h264.mp4"
        };
        let path = dir.path().join(name);
        if !encode_bframe_h264(&bins, &path, 6, 25, with_audio) {
            eprintln!(
                "SKIP {name}: no B-frame-capable H.264 encoder in bundled FFmpeg (or DUPESIFT_GEN_FFMPEG_DIR)"
            );
            break;
        }
        assert_split_matches_uniform(&bins, dir.path(), &path, name);
        h264_tested += 1;
    }
    if cfg!(windows) {
        assert_eq!(
            h264_tested, 2,
            "bundled Windows FFmpeg (h264_mf -profile:v 100 -bf 2) must exercise real B-frame H.264"
        );
    }
}

fn parse_showinfo_pts_ms(stderr: &str) -> (Vec<u64>, Vec<u64>) {
    let mut gray_pts = Vec::new();
    let mut rgb_pts = Vec::new();
    for line in stderr.lines() {
        if !line.contains("Parsed_showinfo_") {
            continue;
        }
        let Some(rest) = line.split("pts_time:").nth(1) else {
            continue;
        };
        let Some(secs) = rest
            .split_whitespace()
            .next()
            .and_then(|tok| tok.parse::<f64>().ok())
        else {
            continue;
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let ms = (secs * 1000.0).round() as u64;
        // In the probe filter_complex below:
        // [0:v:0]setpts=PTS-STARTPTS(0),split=2(1) -> select(2), showinfo(gray=3) | fps=1(4), showinfo(rgb=5)
        if line.contains("Parsed_showinfo_3") {
            gray_pts.push(ms);
        } else if line.contains("Parsed_showinfo_5") {
            rgb_pts.push(ms);
        }
    }
    (gray_pts, rgb_pts)
}

/// Probes the exact rebased PTS (in ms) emitted by the gray (`select`) and RGB (`fps=1`)
/// filter branches using the same `-skip_frame noref` decoder and `setpts=PTS-STARTPTS`.
fn probe_branch_actual_pts_ms(bins: &FfmpegBinaries, path: &Path) -> (Vec<u64>, Vec<u64>) {
    let out = Command::new(bins.ffmpeg())
        .args([
            "-v",
            "info",
            "-hide_banner",
            "-nostdin",
            "-skip_frame",
            "noref",
            "-threads:v",
            "2",
            "-i",
        ])
        .arg(path)
        .args([
            "-filter_complex",
            "[0:V:0]setpts=PTS-STARTPTS,split=2[g][r];\
             [g]select='isnan(prev_selected_t)+gte(t,prev_selected_t+1.000)',showinfo[go];\
             [r]fps=1,showinfo[ro]",
            "-filter_complex_threads",
            "1",
            "-filter_threads",
            "1",
            "-map",
            "[go]",
            "-map",
            "[ro]",
            "-an",
            "-sn",
            "-dn",
            "-f",
            "null",
            "-",
        ])
        .output()
        .expect("run showinfo PTS probe");
    assert!(
        out.status.success(),
        "showinfo PTS probe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    parse_showinfo_pts_ms(&String::from_utf8_lossy(&out.stderr))
}

fn probe_start_times_secs(bins: &FfmpegBinaries, path: &Path) -> (Option<f64>, Option<f64>) {
    let out = Command::new(bins.ffprobe())
        .args([
            "-v",
            "error",
            "-hide_banner",
            "-show_entries",
            "format=start_time:stream=codec_type,start_time",
            "-of",
            "json",
            "--",
        ])
        .arg(path)
        .output()
        .expect("run ffprobe start_time");
    assert!(out.status.success(), "ffprobe start_time failed");
    let root: serde_json::Value = serde_json::from_slice(&out.stdout).expect("parse ffprobe json");
    let as_f64 = |v: Option<&serde_json::Value>| {
        v.and_then(|val| {
            val.as_f64()
                .or_else(|| val.as_str().and_then(|s| s.trim().parse().ok()))
        })
    };
    let fmt_start = as_f64(root.get("format").and_then(|f| f.get("start_time")));
    let video_start = root
        .get("streams")
        .and_then(serde_json::Value::as_array)
        .and_then(|streams| {
            streams
                .iter()
                .find(|s| s.get("codec_type").and_then(serde_json::Value::as_str) == Some("video"))
        })
        .and_then(|s| as_f64(s.get("start_time")));
    (fmt_start, video_start)
}

#[allow(clippy::too_many_lines)]
fn assert_gray_and_rgb_aligned(
    bins: &FfmpegBinaries,
    path: &Path,
    label: &str,
    max_pts_error_ms: u64,
    max_branch_delta_ms: u64,
    expect_dense_rgb_match: bool,
) {
    let conc = DecodeConcurrency::serial();
    let (std_meta, std_frames, std_art, _) = probe_decode_fingerprint_streaming_full(
        bins,
        path,
        crate::DEFAULT_FALLBACK_DECODE_BUDGET,
        &conc,
        Cancel::default(),
        true,
    )
    .unwrap_or_else(|e| panic!("[{label}] uniform_stream decode failed: {e}"));

    let mut manifest = ModelManifest::default_contract();
    manifest.output.dims = 8;
    let calls = Arc::new(AtomicUsize::new(0));
    let pool = fake_pool(8, calls);
    let duration_ms = std_meta.duration.expect("duration").as_millis();

    let mut split_timestamps = Vec::new();
    let mut tier1 = dupesift_fingerprint::Tier1Builder::new();
    let mut tier2 = dupesift_fingerprint::Tier2Builder::new();
    let mut sum_lap = 0.0_f64;
    let mut sum_dct = 0.0_f64;
    let split_out = decode_split_noref_streaming(
        bins,
        path,
        duration_ms,
        std_meta.resolution.width,
        std_meta.resolution.height,
        crate::DEFAULT_FALLBACK_DECODE_BUDGET,
        Cancel::default(),
        false,
        std_meta.display_rotation_degrees.is_some(),
        &manifest,
        &pool,
        None,
        None,
        &mut |f| {
            split_timestamps.push(f.timestamp_ms);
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
            Ok(())
        },
    )
    .unwrap_or_else(|e| panic!("[{label}] split_decode failed: {e}"));

    let split_art = super::decode::finish_streaming_artifacts(
        &std_meta,
        tier1,
        tier2,
        sum_lap,
        sum_dct,
        split_timestamps.len(),
    )
    .expect("finish split artifacts");

    assert_eq!(split_out.gray_frames, std_frames, "[{label}] gray count");
    assert_eq!(
        split_art.tier1_blob, std_art.tier1_blob,
        "[{label}] tier1_blob ON/OFF parity"
    );
    assert_eq!(
        split_art.tier2_blob, std_art.tier2_blob,
        "[{label}] tier2_blob ON/OFF parity"
    );
    assert_eq!(
        split_art.edge_hash, std_art.edge_hash,
        "[{label}] edge_hash ON/OFF parity"
    );
    assert_eq!(
        split_art.center_crop_phash, std_art.center_crop_phash,
        "[{label}] center_crop_phash ON/OFF parity"
    );

    let std_tier2 = decode_tier2(&std_art.tier2_blob).expect("decode std tier2");
    assert_eq!(
        std_tier2.len(),
        split_timestamps.len(),
        "[{label}] tier2 scene count"
    );
    let std_timestamps: Vec<u64> = std_tier2.scenes.iter().map(|s| s.timestamp_ms).collect();
    assert_eq!(
        std_timestamps, split_timestamps,
        "[{label}] uniform_stream and split_decode must emit identical actual frame timestamps"
    );

    let rgb_count = match split_out.learned {
        LearnedBranchOutcome::Done { sample_count, .. } => sample_count as usize,
        other => panic!("[{label}] expected Done, got {other:?}"),
    };
    if expect_dense_rgb_match {
        assert!(
            split_timestamps.len().abs_diff(rgb_count) <= 1,
            "[{label}] gray count {} diverged from fps=1 RGB count {} by > 1",
            split_timestamps.len(),
            rgb_count
        );
    }

    let (gray_actual_pts, rgb_actual_pts) = probe_branch_actual_pts_ms(bins, path);
    assert_eq!(
        gray_actual_pts.len(),
        split_timestamps.len(),
        "[{label}] showinfo gray PTS count must match emitted gray frames"
    );
    assert_eq!(
        rgb_actual_pts.len(),
        rgb_count,
        "[{label}] showinfo RGB PTS count must match learned sample_count"
    );

    for (i, (&emitted_ms, &actual_ms)) in split_timestamps
        .iter()
        .zip(gray_actual_pts.iter())
        .enumerate()
    {
        let drift = emitted_ms.abs_diff(actual_ms);
        assert!(
            drift <= max_pts_error_ms,
            "[{label}] frame[{i}]: emitted timestamp {emitted_ms}ms drifted {drift}ms from \
             actual frame PTS {actual_ms}ms (tolerance {max_pts_error_ms}ms)"
        );
        // Every emitted gray frame must align with its nearest sample on the fps=1 RGB timeline.
        let (nearest_rgb_idx, rgb_ms) = rgb_actual_pts
            .iter()
            .copied()
            .enumerate()
            .min_by_key(|&(_, r)| r.abs_diff(emitted_ms))
            .unwrap_or_else(|| {
                panic!("[{label}] frame[{i}] ({emitted_ms}ms) has no RGB samples to align against")
            });
        let branch_delta = emitted_ms.abs_diff(rgb_ms);
        assert!(
            branch_delta <= max_branch_delta_ms,
            "[{label}] frame[{i}] ({emitted_ms}ms) diverged {branch_delta}ms from nearest fps=1 \
             RGB sample[{nearest_rgb_idx}] ({rgb_ms}ms; tolerance {max_branch_delta_ms}ms)"
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn vfr_and_nonzero_start_time_keep_gray_grid_and_rgb_aligned() {
    let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = parity_tempdir();

    // 1. Continuous VFR (30fps 2s + 8fps 3s + 24fps 3s = 8s MKV, -fps_mode vfr).
    let vfr_a = dir.path().join("vfr_30_8_24.mkv");
    let out = Command::new(bins.ffmpeg())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=30:duration=2",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=8:duration=3",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=24:duration=3",
            "-filter_complex",
            "[0:v]settb=1/1000,setpts=PTS-STARTPTS[v0];\
             [1:v]settb=1/1000,setpts=PTS-STARTPTS[v1];\
             [2:v]settb=1/1000,setpts=PTS-STARTPTS[v2];\
             [v0][v1][v2]concat=n=3:v=1:a=0",
            "-fps_mode",
            "vfr",
            "-c:v",
            "libopenh264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "15",
            "-y",
        ])
        .arg(&vfr_a)
        .output()
        .expect("generate vfr_30_8_24");
    assert!(
        out.status.success(),
        "vfr_30_8_24 encode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_gray_and_rgb_aligned(&bins, &vfr_a, "vfr_30_8_24", 2, 150, true);

    // 2. Non-integer VFR (7fps 4s + 13fps 4s + 23.976fps 4s = 12s MKV).
    let vfr_b = dir.path().join("vfr_7_13_23976.mkv");
    let out = Command::new(bins.ffmpeg())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=7:duration=4",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=13:duration=4",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=24000/1001:duration=4",
            "-filter_complex",
            "[0:v]settb=1/1000,setpts=PTS-STARTPTS[v0];\
             [1:v]settb=1/1000,setpts=PTS-STARTPTS[v1];\
             [2:v]settb=1/1000,setpts=PTS-STARTPTS[v2];\
             [v0][v1][v2]concat=n=3:v=1:a=0",
            "-fps_mode",
            "vfr",
            "-c:v",
            "libopenh264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "15",
            "-y",
        ])
        .arg(&vfr_b)
        .output()
        .expect("generate vfr_7_13_23976");
    assert!(
        out.status.success(),
        "vfr_7_13_23976 encode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_gray_and_rgb_aligned(&bins, &vfr_b, "vfr_7_13_23976", 2, 150, true);

    // 3. Fractional low-fps (7.5 fps for 10s): stamping synthetic `timestamps[emitted]` drifted
    // +600ms from actual frame PTS over 10s, whereas actual PTS keeps emitted timestamps within
    // <=2ms of true decoded frame PTS and aligned to the nearest 1fps RGB sample (<=500ms).
    let fps75 = dir.path().join("fractional_7p5fps_10s.mp4");
    let out = Command::new(bins.ffmpeg())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=15/2:duration=10",
            "-c:v",
            "libopenh264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "15",
            "-y",
        ])
        .arg(&fps75)
        .output()
        .expect("generate fractional_7p5fps_10s.mp4");
    assert!(
        out.status.success(),
        "fractional_7p5fps_10s encode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // The 10s stream produces 10 `fps=1` RGB samples at 0..=9000ms, so the final gray sample at
    // 9600ms is 600ms after RGB[9]=9000ms while its emitted timestamp matches actual PTS within <=2ms.
    assert_gray_and_rgb_aligned(&bins, &fps75, "fractional_7p5fps_10s", 2, 650, true);

    // 4. Gapped VFR (>1s holds, e.g. screen recording / slide pause): synthetic timestamps[emitted]
    // compressed post-gap gray timestamps backward by up to 11s, whereas actual PTS preserves true
    // timeline alignment with fps=1 RGB.
    let vfr_gap = dir.path().join("vfr_gap_holds.mkv");
    let out = Command::new(bins.ffmpeg())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=20:duration=2",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=1:duration=3",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=20:duration=2",
            "-filter_complex",
            "[0:v]settb=1/1000,setpts=PTS-STARTPTS[v0];\
             [1:v]settb=1/1000,setpts=(N*1500)+2000[v1];\
             [2:v]settb=1/1000,setpts=PTS-STARTPTS+6500[v2];\
             [v0][v1][v2]concat=n=3:v=1:a=0",
            "-fps_mode",
            "vfr",
            "-c:v",
            "libopenh264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "15",
            "-y",
        ])
        .arg(&vfr_gap)
        .output()
        .expect("generate vfr_gap_holds.mkv");
    assert!(
        out.status.success(),
        "vfr_gap_holds encode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_gray_and_rgb_aligned(&bins, &vfr_gap, "vfr_gap_holds", 2, 500, false);

    // 5. Non-zero container start_time (MPEG-TS with -output_ts_offset 10.0).
    let ts_offset = dir.path().join("nonzero_start_10s.ts");
    let out = Command::new(bins.ffmpeg())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=25:duration=6",
            "-c:v",
            "libopenh264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "25",
            "-output_ts_offset",
            "10.0",
            "-f",
            "mpegts",
            "-y",
        ])
        .arg(&ts_offset)
        .output()
        .expect("generate nonzero_start_10s.ts");
    assert!(
        out.status.success(),
        "nonzero_start_10s.ts encode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (fmt_start, video_start) = probe_start_times_secs(&bins, &ts_offset);
    assert!(
        fmt_start.is_some_and(|s| s >= 10.0) && video_start.is_some_and(|s| s >= 10.0),
        "MPEG-TS fixture must carry non-zero start_time >= 10s, got fmt={fmt_start:?} vid={video_start:?}"
    );
    assert_gray_and_rgb_aligned(&bins, &ts_offset, "nonzero_start_ts", 2, 150, true);

    // 6. Non-zero video stream start_time relative to audio at t=0 (video delayed +1.7s in MP4).
    let vdelay = dir.path().join("video_start_1p7s.mp4");
    let out = Command::new(bins.ffmpeg())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=8",
            "-itsoffset",
            "1.7",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=25:duration=6",
            "-map",
            "1:v",
            "-map",
            "0:a",
            "-c:v",
            "libopenh264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "25",
            "-c:a",
            "aac",
            "-y",
        ])
        .arg(&vdelay)
        .output()
        .expect("generate video_start_1p7s.mp4");
    assert!(
        out.status.success(),
        "video_start_1p7s.mp4 encode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (_, vid_start) = probe_start_times_secs(&bins, &vdelay);
    assert!(
        vid_start.is_some_and(|s| s >= 1.5),
        "delayed-video MP4 fixture must carry video start_time >= 1.5s, got {vid_start:?}"
    );
    assert_gray_and_rgb_aligned(&bins, &vdelay, "video_start_1p7s", 2, 150, true);
}

fn generate_rotated_h264(bins: &FfmpegBinaries, dir: &Path, degrees: i16) -> PathBuf {
    let base = dir.join(format!("rot_base_{degrees}.mp4"));
    let rotated = dir.join(format!("rot_{degrees}.mp4"));
    if !encode_bframe_h264(bins, &base, 4, 25, false) {
        let out = Command::new(bins.ffmpeg())
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x96:rate=25:duration=4",
                "-c:v",
                "libopenh264",
                "-pix_fmt",
                "yuv420p",
                "-g",
                "25",
                "-y",
            ])
            .arg(&base)
            .output()
            .expect("spawn fallback H.264 encode");
        assert!(
            out.status.success(),
            "base H.264 encode failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let deg_str = degrees.to_string();
    let out = Command::new(bins.ffmpeg())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-display_rotation",
            &deg_str,
            "-i",
        ])
        .arg(&base)
        .args(["-c", "copy", "-y"])
        .arg(&rotated)
        .output()
        .expect("spawn display_rotation remux");
    assert!(
        out.status.success(),
        "display_rotation remux failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    rotated
}

#[derive(Default)]
struct CaptureLayer {
    lines: Arc<Mutex<Vec<String>>>,
}

#[derive(Default)]
struct MessageVisitor(String);

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        match field.name() {
            "message" => {
                let _ = write!(self.0, "{value:?}");
            }
            // The FFmpeg reason on a software retry, so a failed parity case says why.
            "reason" => {
                let _ = write!(self.0, " reason={value:?}");
            }
            _ => {}
        }
    }
}

impl<S: Subscriber> Layer<S> for CaptureLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        self.lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(visitor.0);
    }
}

fn capture_events<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::registry().with(CaptureLayer {
        lines: Arc::clone(&lines),
    });
    let value = dupesift_core::tracing_init::with_test_subscriber(subscriber, f);
    let events = lines
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    (value, events)
}

/// Whether a log line says some of the work went to software: a retry before the first sample
/// or a switch partway through the file (uniform stream "continuing", split-noref "redoing").
fn is_software_fallback_event(line: &str) -> bool {
    line.contains("this file in software")
        || (line.contains("hwaccel") && line.contains("retrying"))
}

#[test]
fn software_fallback_events_include_switches_partway() {
    for line in [
        "hwaccel decode failed; retrying with software decoder for the rest of this file",
        "hardware decode failed; retrying this file in software",
        "split-noref hardware decode failed; retrying this file in software",
        "hardware decode failed partway; continuing this file in software from the last sample",
        "split-noref hardware decode failed partway; redoing this file in software from the last gray frame",
    ] {
        assert!(is_software_fallback_event(line), "{line}");
    }
    assert!(!is_software_fallback_event("hardware decode device"));
}

fn assert_no_software_retry(events: &[String], label: &str) {
    assert!(
        !events.iter().any(|line| is_software_fallback_event(line)),
        "[{label}] hwaccel path retried in software, so this is not a valid GPU parity result: {events:?}"
    );
}

fn actual_hwaccel_available(bins: &FfmpegBinaries, path: &Path) -> Option<String> {
    let hw_args = dupesift_parser::fallback::hwaccel_input_args()?;
    let format = match hw_args.get(1)?.as_str() {
        "d3d11va" => "d3d11",
        "vaapi" => "vaapi",
        "videotoolbox" => "videotoolbox_vld",
        _ => return None,
    };
    let selected = format!("Format {format} chosen by get_format().");
    let output = Command::new(bins.ffmpeg())
        .args([
            "-hide_banner",
            "-loglevel",
            "debug",
            "-nostdin",
            "-threads:v",
            "2",
        ])
        .args(hw_args)
        .args(["-i"])
        .arg(path)
        .args(["-an", "-sn", "-frames:v", "1", "-f", "null", "-"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .find(|line| line.contains(&selected))
        .map(str::to_owned)
}

#[test]
fn rotated_90_split_decode_matches_uniform_stream_on_cpu() {
    let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = parity_tempdir();
    let path = generate_rotated_h264(&bins, dir.path(), 90);
    let meta = dupesift_parser::decode::probe_for_decode(&bins, &path, Cancel::default())
        .expect("probe rotated 90° H.264");
    assert_eq!(meta.display_rotation_degrees, Some(90));
    assert_eq!(meta.resolution.width, 96);
    assert_eq!(meta.resolution.height, 160);

    let conc = DecodeConcurrency::serial();
    let (std_meta, std_frames, std_art, _) = probe_decode_fingerprint_streaming_full(
        &bins,
        &path,
        crate::DEFAULT_FALLBACK_DECODE_BUDGET,
        &conc,
        Cancel::default(),
        true,
    )
    .expect("CPU uniform_stream on rotated 90°");
    assert_eq!(std_meta.resolution.width, 96);
    assert_eq!(std_meta.resolution.height, 160);

    let calls = Arc::new(AtomicUsize::new(0));
    let pool = fake_pool(16, calls);
    let learned_out = probe_decode_fingerprint_with_learned(
        &bins,
        &path,
        crate::DEFAULT_FALLBACK_DECODE_BUDGET,
        &conc,
        Cancel::default(),
        true,
        &pool,
        None,
        None,
    )
    .expect("CPU split_decode on rotated 90°");

    assert_eq!(learned_out.metadata.resolution.width, 96);
    assert_eq!(learned_out.metadata.resolution.height, 160);
    assert_eq!(learned_out.frame_count, std_frames);
    assert_eq!(learned_out.artifacts.tier1_blob, std_art.tier1_blob);
    assert_eq!(learned_out.artifacts.tier2_blob, std_art.tier2_blob);
    assert_eq!(learned_out.artifacts.partial_blob, std_art.partial_blob);
    assert_eq!(learned_out.artifacts.edge_hash, std_art.edge_hash);
    assert_eq!(
        learned_out.artifacts.center_crop_phash,
        std_art.center_crop_phash
    );
    assert!(matches!(
        learned_out.learned,
        Some(LearnedIndexOutcome::Done { sample_count, .. }) if sample_count >= 3
    ));
}

#[test]
#[ignore = "실제 GPU/드라이버가 필요함: 회전 메타데이터(90°/180°) split_decode CPU vs hwaccel 동치성"]
fn rotated_90_split_decode_matches_cpu_under_hwaccel() {
    const NAME: &str = "rotated_90_split_decode_matches_cpu_under_hwaccel";
    let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = parity_tempdir();

    for degrees in [90_i16, 180] {
        let path = generate_rotated_h264(&bins, dir.path(), degrees);
        let Some(marker) = actual_hwaccel_available(&bins, &path) else {
            skip_without_hwaccel(&format!("{NAME} ({degrees}°): no hardware decoder"));
            return;
        };
        eprintln!("VERIFY {NAME} ({degrees}°): {}", marker.trim());

        let meta = dupesift_parser::decode::probe_for_decode(&bins, &path, Cancel::default())
            .expect("probe rotated");
        assert_eq!(meta.display_rotation_degrees, Some(degrees));
        let (exp_w, exp_h) = if degrees == 90 { (96, 160) } else { (160, 96) };
        assert_eq!(
            (meta.resolution.width, meta.resolution.height),
            (exp_w, exp_h)
        );
        let duration_ms = meta.duration.expect("duration").as_millis();

        let run_split = |hwaccel: bool| {
            let mut manifest = ModelManifest::default_contract();
            manifest.output.dims = 8;
            let calls = Arc::new(AtomicUsize::new(0));
            let pool = fake_pool(8, calls);
            let mut tier1 = dupesift_fingerprint::Tier1Builder::new();
            let mut tier2 = dupesift_fingerprint::Tier2Builder::new();
            let mut sum_lap = 0.0_f64;
            let mut sum_dct = 0.0_f64;
            let mut frames = 0usize;
            let out = decode_split_noref_streaming(
                &bins,
                &path,
                duration_ms,
                meta.resolution.width,
                meta.resolution.height,
                crate::DEFAULT_FALLBACK_DECODE_BUDGET,
                Cancel::default(),
                hwaccel,
                meta.display_rotation_degrees.is_some(),
                &manifest,
                &pool,
                None,
                None,
                &mut |f| {
                    assert_eq!((f.width, f.height), (exp_w, exp_h));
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
                    frames += 1;
                    Ok(())
                },
            )
            .expect("split_decode");
            let art = super::decode::finish_streaming_artifacts(
                &meta, tier1, tier2, sum_lap, sum_dct, frames,
            )
            .expect("finish");
            let (blob, phashes) = match out.learned {
                LearnedBranchOutcome::Done { blob, phashes, .. } => (blob, phashes),
                other => panic!("expected Done, got {other:?}"),
            };
            (frames, art, blob, phashes)
        };

        let (cpu_frames, cpu_art, cpu_blob, cpu_rgb_phashes) = run_split(false);
        let ((hw_frames, hw_art, hw_blob, hw_rgb_phashes), events) =
            capture_events(|| run_split(true));
        assert_no_software_retry(&events, &format!("rotated_{degrees}"));

        assert_eq!(hw_frames, cpu_frames, "rotated {degrees}° gray frame count");
        assert_eq!(
            hw_art.tier1_blob, cpu_art.tier1_blob,
            "rotated {degrees}° split_decode tier1_blob CPU vs hwaccel"
        );
        assert_eq!(
            hw_art.tier2_blob, cpu_art.tier2_blob,
            "rotated {degrees}° split_decode tier2_blob CPU vs hwaccel"
        );
        assert_eq!(
            hw_rgb_phashes, cpu_rgb_phashes,
            "rotated {degrees}° split_decode RGB phashes CPU vs hwaccel"
        );
        assert_eq!(
            hw_blob, cpu_blob,
            "rotated {degrees}° split_decode RGB learned blob CPU vs hwaccel"
        );
    }
}

fn generate_long_stride_h264(bins: &FfmpegBinaries, path: &Path) {
    if encode_bframe_h264(bins, path, 30, 10, false) {
        return;
    }
    let out = Command::new(bins.ffmpeg())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=10:duration=30",
            "-c:v",
            "libopenh264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "20",
            "-y",
        ])
        .arg(path)
        .output()
        .expect("generate 30s H.264 stride fixture");
    assert!(
        out.status.success(),
        "30s H.264 stride encode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn long_file_stride_split_decode_matches_uniform_stream_on_cpu() {
    // 30s video with budget=10 triggers stride = ceil(30/10) = 3s -> 10 gray samples (0, 3000, ..., 27000ms),
    // while split_decode's fps=1 RGB branch must still cover the full 30s (>=29 samples).
    const STRIDE_BUDGET: usize = 10;
    let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = parity_tempdir();
    let h264_30s = dir.path().join("long_stride_h264_30s.mp4");
    generate_long_stride_h264(&bins, &h264_30s);
    let hevc_30s = dir.path().join("long_stride_hevc_30s.mp4");
    encode_bframe_hevc(&bins, &hevc_30s, 30, 10, false);

    let expected_gray_ts: Vec<u64> = (0..10).map(|i| i * 3_000).collect();

    for (label, path) in [("h264_30s", &h264_30s), ("hevc_30s", &hevc_30s)] {
        let conc = DecodeConcurrency::serial();
        let (std_meta, std_frames, std_art, _) = probe_decode_fingerprint_streaming_full(
            &bins,
            path,
            STRIDE_BUDGET,
            &conc,
            Cancel::default(),
            true,
        )
        .unwrap_or_else(|e| panic!("[{label}] uniform_stream strided decode failed: {e}"));
        let duration_ms = std_meta.duration.expect("duration").as_millis();

        let mut manifest = ModelManifest::default_contract();
        manifest.output.dims = 8;
        let calls = Arc::new(AtomicUsize::new(0));
        let pool = fake_pool(8, calls);

        let mut split_ts = Vec::new();
        let mut tier1 = dupesift_fingerprint::Tier1Builder::new();
        let mut tier2 = dupesift_fingerprint::Tier2Builder::new();
        let mut sum_lap = 0.0_f64;
        let mut sum_dct = 0.0_f64;
        let split_out = decode_split_noref_streaming(
            &bins,
            path,
            duration_ms,
            std_meta.resolution.width,
            std_meta.resolution.height,
            STRIDE_BUDGET,
            Cancel::default(),
            false,
            std_meta.display_rotation_degrees.is_some(),
            &manifest,
            &pool,
            None,
            None,
            &mut |f| {
                split_ts.push(f.timestamp_ms);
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
                Ok(())
            },
        )
        .unwrap_or_else(|e| panic!("[{label}] split_decode strided decode failed: {e}"));

        let split_art = super::decode::finish_streaming_artifacts(
            &std_meta,
            tier1,
            tier2,
            sum_lap,
            sum_dct,
            split_ts.len(),
        )
        .expect("finish split artifacts");

        assert_eq!(
            split_ts.len(),
            expected_gray_ts.len(),
            "[{label}] strided frame count"
        );
        assert_eq!(split_ts[0], 0, "[{label}] strided start timestamp");
        let stride_ms = expected_gray_ts[1] - expected_gray_ts[0];
        for (i, w) in split_ts.windows(2).enumerate() {
            // Actual reference-frame PTS steps by `[stride_ms, stride_ms + 500ms]` when
            // `-skip_frame noref` skips a B-frame sitting on the exact stride boundary.
            let gap = w[1].saturating_sub(w[0]);
            assert!(
                gap >= stride_ms && gap <= stride_ms + 500,
                "[{label}] strided gap[{i}]: {}ms -> {}ms ({gap}ms) outside \
                 [{stride_ms}ms, {}ms]",
                w[0],
                w[1],
                stride_ms + 500
            );
        }
        assert_eq!(
            split_out.gray_frames, std_frames,
            "[{label}] gray frame count"
        );
        assert_eq!(
            split_art.tier1_blob, std_art.tier1_blob,
            "[{label}] strided tier1_blob parity"
        );
        assert_eq!(
            split_art.tier2_blob, std_art.tier2_blob,
            "[{label}] strided tier2_blob parity"
        );
        assert_eq!(
            split_art.edge_hash, std_art.edge_hash,
            "[{label}] strided edge_hash parity"
        );
        assert_eq!(
            split_art.center_crop_phash, std_art.center_crop_phash,
            "[{label}] strided center_crop_phash parity"
        );
        match split_out.learned {
            LearnedBranchOutcome::Done { sample_count, .. } => {
                assert!(
                    sample_count >= 29,
                    "[{label}] strided gray cap must not truncate 1fps RGB branch; got {sample_count}"
                );
            }
            other => panic!("[{label}] expected Done, got {other:?}"),
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)]
#[ignore = "실제 GPU/드라이버가 필요함: split_decode B-프레임 H.264/HEVC 및 장편 stride CPU vs d3d11va 동치성"]
fn split_decode_hwaccel_matches_cpu_on_bframe_and_long_stride() {
    const NAME: &str = "split_decode_hwaccel_matches_cpu_on_bframe_and_long_stride";
    let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    if dupesift_parser::fallback::hwaccel_input_args().is_none() {
        skip_without_hwaccel(&format!(
            "{NAME}: hwaccel_input_args returned no hardware path"
        ));
        return;
    }

    let dir = parity_tempdir();
    let mut cases: Vec<(&str, PathBuf, usize)> = Vec::new();

    let h264_6s = dir.path().join("hw_bframe_h264_6s.mp4");
    if encode_bframe_h264(&bins, &h264_6s, 6, 25, false) {
        cases.push((
            "bframe_h264_6s",
            h264_6s,
            crate::DEFAULT_FALLBACK_DECODE_BUDGET,
        ));
    } else {
        eprintln!("SKIP {NAME} (bframe_h264_6s): no B-frame H.264 encoder available");
    }

    let hevc_6s = dir.path().join("hw_bframe_hevc_6s.mp4");
    encode_bframe_hevc(&bins, &hevc_6s, 6, 25, false);
    cases.push((
        "bframe_hevc_6s",
        hevc_6s,
        crate::DEFAULT_FALLBACK_DECODE_BUDGET,
    ));

    let stride_30s = dir.path().join("hw_long_stride_30s.mp4");
    generate_long_stride_h264(&bins, &stride_30s);
    cases.push(("long_stride_30s_budget10", stride_30s, 10));

    let mut verified = 0usize;
    for (label, path, budget) in cases {
        let Some(marker) = actual_hwaccel_available(&bins, &path) else {
            eprintln!("SKIP {NAME} ({label}): FFmpeg did not report an actual hardware decoder");
            continue;
        };
        eprintln!("VERIFY {NAME} ({label}): {}", marker.trim());

        let meta = dupesift_parser::decode::probe_for_decode(&bins, &path, Cancel::default())
            .expect("probe");
        let duration_ms = meta.duration.expect("duration").as_millis();

        let run_split = |hwaccel: bool| {
            let mut manifest = ModelManifest::default_contract();
            manifest.output.dims = 8;
            let calls = Arc::new(AtomicUsize::new(0));
            let pool = fake_pool(8, calls);
            let mut tier1 = dupesift_fingerprint::Tier1Builder::new();
            let mut tier2 = dupesift_fingerprint::Tier2Builder::new();
            let mut sum_lap = 0.0_f64;
            let mut sum_dct = 0.0_f64;
            let mut timestamps = Vec::new();
            let out = decode_split_noref_streaming(
                &bins,
                &path,
                duration_ms,
                meta.resolution.width,
                meta.resolution.height,
                budget,
                Cancel::default(),
                hwaccel,
                meta.display_rotation_degrees.is_some(),
                &manifest,
                &pool,
                None,
                None,
                &mut |f| {
                    timestamps.push(f.timestamp_ms);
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
                    Ok(())
                },
            )
            .unwrap_or_else(|e| panic!("[{label}] hwaccel={hwaccel} split_decode failed: {e}"));
            let art = super::decode::finish_streaming_artifacts(
                &meta,
                tier1,
                tier2,
                sum_lap,
                sum_dct,
                timestamps.len(),
            )
            .expect("finish");
            let (blob, phashes) = match out.learned {
                LearnedBranchOutcome::Done { blob, phashes, .. } => (blob, phashes),
                other => panic!("[{label}] hwaccel={hwaccel} expected Done, got {other:?}"),
            };
            (timestamps, art, blob, phashes)
        };

        let (cpu_ts, cpu_art, cpu_blob, cpu_rgb_phashes) = run_split(false);
        let ((hw_ts, hw_art, hw_blob, hw_rgb_phashes), events) = capture_events(|| run_split(true));
        assert_no_software_retry(&events, label);

        assert_eq!(hw_ts, cpu_ts, "[{label}] gray timestamps CPU vs hwaccel");
        assert_eq!(
            hw_art.tier1_blob, cpu_art.tier1_blob,
            "[{label}] tier1_blob CPU vs hwaccel"
        );
        assert_eq!(
            hw_art.tier2_blob, cpu_art.tier2_blob,
            "[{label}] tier2_blob CPU vs hwaccel"
        );
        assert_eq!(
            hw_rgb_phashes, cpu_rgb_phashes,
            "[{label}] RGB phashes CPU vs hwaccel"
        );
        assert_eq!(
            hw_blob, cpu_blob,
            "[{label}] RGB learned blob CPU vs hwaccel"
        );
        verified += 1;
    }

    if verified == 0 {
        skip_without_hwaccel(&format!(
            "{NAME}: no fixture selected an actual hardware decoder"
        ));
    }
}

/// GPU parity tests skip on machines without a hardware decoder, but not under
/// `DUPESIFT_REQUIRE_HWACCEL` (the `t9-daemon-gpu` stage), where a skip would pass with nothing checked.
fn skip_without_hwaccel(reason: &str) {
    assert!(
        std::env::var_os("DUPESIFT_REQUIRE_HWACCEL").is_none(),
        "DUPESIFT_REQUIRE_HWACCEL is set: {reason}"
    );
    eprintln!("SKIP {reason}");
}
