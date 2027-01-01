mod common;

use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use common::fallback_grid::stream_fallback_grid;
use common::{binaries_or_skip, fixture};
use dupesift_fingerprint::{GrayFrame, Tier1Builder, Tier2Builder, Tier2Fingerprint};
use dupesift_parser::Cancel;
use dupesift_parser::fallback::{
    DecodeConcurrency, FfmpegBinaries, fallback_spawn_plan, hwaccel_input_args, probe_fallback,
};
use dupesift_parser::probe_and_decode_sparse_budgets_streaming_with_hwaccel;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;

const TEST_NAME: &str = "hwaccel_and_software_sparse_fingerprints_are_identical";

fn parity_inputs() -> Vec<PathBuf> {
    std::env::var_os("DUPESIFT_GPU_PARITY_FIXTURE").map_or_else(
        || {
            vec![
                fixture("h264-native-e2e/testsrc2_160_90.mkv"),
                fixture("hevc-native-e2e/clip.mkv"),
                fixture("vp9_320x180_1s.webm"),
            ]
        },
        |path| vec![PathBuf::from(path)],
    )
}

fn actual_hwaccel_marker(
    bins: &FfmpegBinaries,
    path: &Path,
    width: u32,
    height: u32,
) -> Option<String> {
    let hw_args = hwaccel_input_args()?;
    let format = match hw_args.get(1)?.as_str() {
        "d3d11va" => "d3d11",
        "vaapi" => "vaapi",
        "videotoolbox" => "videotoolbox_vld",
        _ => return None,
    };
    let selected = format!("Format {format} chosen by get_format().");
    let filter = format!("scale={width}:{height}:flags=bicubic,format=gray");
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
        .args(["-ss", "0", "-i"])
        .arg(path)
        .args([
            "-an",
            "-sn",
            "-vf",
            &filter,
            "-filter_threads",
            "1",
            "-threads:v",
            "1",
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "gray",
            "-",
        ])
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
    let events = Arc::try_unwrap(lines)
        .unwrap_or_else(|arc| Mutex::new(arc.lock().unwrap().clone()))
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    (value, events)
}

fn capture_fingerprints(
    bins: &FfmpegBinaries,
    path: &Path,
    hwaccel: bool,
) -> (u64, Tier2Fingerprint, Vec<(u64, u64)>) {
    let meta = probe_fallback(bins, path)
        .unwrap_or_else(|error| panic!("probe {}: {error}", path.display()));
    let duration_ms = meta
        .duration
        .map_or(0, dupesift_core::VideoDuration::as_millis);
    assert!(
        duration_ms > 0,
        "fixture has no duration: {}",
        path.display()
    );

    let mut tier1 = Tier1Builder::new();
    let mut tier2 = Tier2Builder::new();
    let mut frame_phashes = Vec::new();
    stream_fallback_grid(
        bins,
        path,
        duration_ms,
        meta.resolution.width,
        meta.resolution.height,
        12,
        &meta.codec,
        meta.fps_x1000,
        meta.has_b_frames,
        &DecodeConcurrency::serial(),
        Cancel::default(),
        hwaccel,
        |frame| {
            let gray = GrayFrame {
                width: frame.width,
                height: frame.height,
                pixels: &frame.pixels,
            };
            if let Some(phash) = tier1.push_and_phash(&gray) {
                tier2.push_phash(frame.timestamp_ms, phash);
                frame_phashes.push((frame.timestamp_ms, phash));
            }
            Ok(())
        },
    )
    .unwrap_or_else(|error| {
        panic!(
            "{} decode {}: {error}",
            if hwaccel { "hwaccel" } else { "software" },
            path.display()
        )
    });
    assert!(
        !frame_phashes.is_empty(),
        "decode emitted no fingerprint frames: {}",
        path.display()
    );
    (tier1.finish(), tier2.finish(), frame_phashes)
}

fn capture_main_fingerprints_with_budget(
    bins: &FfmpegBinaries,
    path: &Path,
    budget: usize,
    hwaccel: bool,
) -> (u64, Tier2Fingerprint, Vec<(u64, u64)>) {
    let mut tier1 = Tier1Builder::new();
    let mut tier2 = Tier2Builder::new();
    let mut frame_phashes = Vec::new();
    probe_and_decode_sparse_budgets_streaming_with_hwaccel(
        bins,
        path,
        budget,
        &DecodeConcurrency::serial(),
        Cancel::default(),
        hwaccel,
        |frame| {
            let gray = GrayFrame {
                width: frame.width,
                height: frame.height,
                pixels: &frame.pixels,
            };
            if let Some(phash) = tier1.push_and_phash(&gray) {
                tier2.push_phash(frame.timestamp_ms, phash);
                frame_phashes.push((frame.timestamp_ms, phash));
            }
            Ok(())
        },
    )
    .unwrap_or_else(|error| panic!("main decode {}: {error}", path.display()));
    (tier1.finish(), tier2.finish(), frame_phashes)
}

fn capture_main_fingerprints(
    bins: &FfmpegBinaries,
    path: &Path,
    hwaccel: bool,
) -> (u64, Tier2Fingerprint, Vec<(u64, u64)>) {
    capture_main_fingerprints_with_budget(bins, path, 12, hwaccel)
}

/// Whether a log line says some of the work went to the software decoder: a retry before the
/// first sample, or a switch partway through the file.
fn is_software_fallback_event(line: &str) -> bool {
    (line.contains("hwaccel") && line.contains("retrying") && line.contains("software decoder"))
        || line.contains("this file in software")
}

#[test]
fn software_fallback_events_include_switches_partway() {
    for line in [
        "hwaccel decode failed; retrying with software decoder for the rest of this file",
        "hwaccel batch decode failed; retrying batch with software decoder",
        "hardware decode failed; retrying this file in software",
        "hardware decode failed partway; continuing this file in software from the last sample",
        "split-noref hardware decode failed partway; redoing this file in software from the last gray frame",
    ] {
        assert!(is_software_fallback_event(line), "{line}");
    }
    assert!(!is_software_fallback_event("hardware decode device"));
}

fn assert_no_software_retry(events: &[String], path: &Path) {
    assert!(
        !events.iter().any(|line| is_software_fallback_event(line)),
        "hwaccel path retried in software, so this is not a valid GPU parity result: {} ({events:?})",
        path.display()
    );
}

fn parity_tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-results/_tmp");
    std::fs::create_dir_all(&base).expect("create test-results/_tmp");
    tempfile::tempdir_in(&base).expect("create parity tempdir")
}

fn generate_rotated_h264(bins: &FfmpegBinaries, dir: &Path, degrees: i16) -> PathBuf {
    let base = dir.join(format!("rot_base_{degrees}.mp4"));
    let rotated = dir.join(format!("rot_{degrees}.mp4"));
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
        .expect("spawn base H.264 encode");
    assert!(
        out.status.success(),
        "base H.264 encode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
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

#[test]
#[ignore = "실제 GPU/드라이버가 필요함: docs/invariants.md의 지문 결정성 계약 참조"]
fn hwaccel_and_software_sparse_fingerprints_are_identical() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .without_time()
        .try_init();
    let require_hwaccel = std::env::var_os("DUPESIFT_REQUIRE_HWACCEL").is_some();
    if hwaccel_input_args().is_none() {
        assert!(
            !require_hwaccel,
            "DUPESIFT_REQUIRE_HWACCEL set, but hwaccel_input_args returned no hardware path"
        );
        eprintln!("SKIP {TEST_NAME}: hwaccel_input_args returned no hardware path");
        return;
    }
    let bins = match binaries_or_skip(TEST_NAME) {
        Some(bins) => bins,
        None if require_hwaccel => {
            panic!("DUPESIFT_REQUIRE_HWACCEL set, but ffmpeg/ffprobe could not be resolved")
        }
        None => return,
    };
    let mut verified = 0usize;

    for path in parity_inputs() {
        let meta = probe_fallback(&bins, &path)
            .unwrap_or_else(|error| panic!("probe {}: {error}", path.display()));
        let duration_ms = meta
            .duration
            .map_or(0, dupesift_core::VideoDuration::as_millis);
        let frame_px = u64::from(meta.resolution.width) * u64::from(meta.resolution.height);
        let (grid_points, planned_spawns) = fallback_spawn_plan(
            &meta.container,
            duration_ms,
            12,
            &meta.codec,
            meta.fps_x1000,
            meta.has_b_frames,
            frame_px,
        );
        assert_eq!(
            planned_spawns,
            grid_points,
            "GPU parity harness requires the per-frame route so its preflight matches production args: {}",
            path.display()
        );
        let Some(marker) =
            actual_hwaccel_marker(&bins, &path, meta.resolution.width, meta.resolution.height)
        else {
            eprintln!(
                "SKIP hwaccel parity for {}: FFmpeg did not report an actual hardware decoder",
                path.display()
            );
            continue;
        };
        eprintln!("VERIFY {}: {}", path.display(), marker.trim());

        let software = capture_fingerprints(&bins, &path, false);
        let (hardware, events) = capture_events(|| capture_fingerprints(&bins, &path, true));

        assert_no_software_retry(&events, &path);

        assert_eq!(
            hardware.2,
            software.2,
            "per-frame pHash/timestamp mismatch (§J): {}",
            path.display()
        );
        assert_eq!(
            hardware.0,
            software.0,
            "Tier1 global pHash mismatch (§J): {}",
            path.display()
        );
        assert_eq!(
            hardware.1,
            software.1,
            "Tier2 temporal fingerprint mismatch (§J): {}",
            path.display()
        );

        if meta.codec == dupesift_core::types::Codec::Vp9 {
            let main_software = capture_main_fingerprints(&bins, &path, false);
            let (main_hardware, events) =
                capture_events(|| capture_main_fingerprints(&bins, &path, true));
            assert_no_software_retry(&events, &path);
            assert_eq!(
                main_hardware,
                main_software,
                "main FFmpeg path fingerprint mismatch (§J): {}",
                path.display()
            );
        }
        verified += 1;
    }

    if verified == 0 {
        assert!(
            !require_hwaccel,
            "DUPESIFT_REQUIRE_HWACCEL set, but no fixture selected an actual hardware decoder"
        );
        eprintln!("SKIP {TEST_NAME}: no fixture selected an actual hardware decoder");
    }
}

#[test]
#[ignore = "실제 GPU/드라이버가 필요함: 회전 메타데이터(90°/270°) CPU vs hwaccel 지문 동치성"]
fn hwaccel_rotated_90_uniform_stream_matches_cpu() {
    const NAME: &str = "hwaccel_rotated_90_uniform_stream_matches_cpu";
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .without_time()
        .try_init();
    let require_hwaccel = std::env::var_os("DUPESIFT_REQUIRE_HWACCEL").is_some();
    if hwaccel_input_args().is_none() {
        assert!(
            !require_hwaccel,
            "DUPESIFT_REQUIRE_HWACCEL set, but hwaccel_input_args returned no hardware path"
        );
        eprintln!("SKIP {NAME}: hwaccel_input_args returned no hardware path");
        return;
    }
    let bins = match binaries_or_skip(NAME) {
        Some(bins) => bins,
        None if require_hwaccel => {
            panic!("DUPESIFT_REQUIRE_HWACCEL set, but ffmpeg/ffprobe could not be resolved")
        }
        None => return,
    };

    let dir = parity_tempdir();
    let mut verified = 0usize;
    for degrees in [90_i16, 270] {
        let path = generate_rotated_h264(&bins, dir.path(), degrees);
        let meta = probe_fallback(&bins, &path).expect("probe rotated H.264");
        assert_eq!(meta.display_rotation_degrees, Some(degrees));
        assert_eq!(meta.resolution.width, 96, "quarter-turn width must swap");
        assert_eq!(meta.resolution.height, 160, "quarter-turn height must swap");

        let Some(marker) =
            actual_hwaccel_marker(&bins, &path, meta.resolution.width, meta.resolution.height)
        else {
            eprintln!("SKIP {NAME} ({degrees}°): FFmpeg did not report an actual hardware decoder");
            continue;
        };
        eprintln!("VERIFY {NAME} ({degrees}°): {}", marker.trim());

        let cpu = capture_main_fingerprints(&bins, &path, false);
        let (hw, events) = capture_events(|| capture_main_fingerprints(&bins, &path, true));
        assert_no_software_retry(&events, &path);
        assert_eq!(
            hw.2, cpu.2,
            "rotated {degrees}° per-frame pHash/timestamp mismatch between CPU and hwaccel"
        );
        assert_eq!(
            hw.0, cpu.0,
            "rotated {degrees}° Tier1 pHash mismatch between CPU and hwaccel"
        );
        assert_eq!(
            hw.1, cpu.1,
            "rotated {degrees}° Tier2 fingerprint mismatch between CPU and hwaccel"
        );
        verified += 1;
    }

    if verified == 0 {
        assert!(
            !require_hwaccel,
            "DUPESIFT_REQUIRE_HWACCEL set, but no rotated fixture selected an actual hardware decoder"
        );
        eprintln!("SKIP {NAME}: no hardware decoder available for rotated H.264");
    }
}

fn try_encode_bframe_h264(
    bins: &FfmpegBinaries,
    path: &Path,
    duration_secs: u32,
    fps: u32,
) -> bool {
    let vsrc = format!("testsrc2=size=160x96:rate={fps}:duration={duration_secs}");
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
    for (ffmpeg, enc_args) in candidates {
        let _ = std::fs::remove_file(path);
        let ok = Command::new(&ffmpeg)
            .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", &vsrc])
            .args(enc_args)
            .args(["-pix_fmt", "yuv420p", "-g", "20", "-y"])
            .arg(path)
            .output()
            .is_ok_and(|o| o.status.success());
        if ok
            && let Ok(meta) = probe_fallback(bins, path)
            && meta.codec == dupesift_core::types::Codec::H264
            && meta.has_b_frames == Some(true)
        {
            return true;
        }
    }
    let _ = std::fs::remove_file(path);
    false
}

/// HEVC Main10 (10-bit) clip, from the first encoder this machine has. Hardware decoders give
/// P010 surfaces for it, which the NV12-only download used to reject.
fn try_encode_main10_hevc(
    bins: &FfmpegBinaries,
    path: &Path,
    duration_secs: u32,
    fps: u32,
) -> bool {
    let vsrc = format!("testsrc2=size=320x180:rate={fps}:duration={duration_secs}");
    let encoders: [&[&str]; 4] = [
        &[
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-x265-params",
            "log-level=error",
        ],
        &["-c:v", "hevc_nvenc", "-profile:v", "main10"],
        &["-c:v", "hevc_qsv", "-profile:v", "main10"],
        &["-c:v", "hevc_amf", "-profile:v", "main10"],
    ];
    for enc_args in encoders {
        let _ = std::fs::remove_file(path);
        let ok = Command::new(bins.ffmpeg())
            .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", &vsrc])
            .args(["-pix_fmt", "p010le"])
            .args(enc_args)
            .args(["-g", "25", "-y"])
            .arg(path)
            .output()
            .is_ok_and(|o| o.status.success());
        if ok
            && let Ok(meta) = probe_fallback(bins, path)
            && meta.codec == dupesift_core::types::Codec::H265
        {
            return true;
        }
    }
    let _ = std::fs::remove_file(path);
    false
}

fn encode_bframe_hevc(bins: &FfmpegBinaries, path: &Path, duration_secs: u32, fps: u32) {
    // NVIDIA's D3D11VA HEVC decoder rejects 160x96 up to 320x96 ("No valid decoder configuration
    // available", RTX 5070 Ti); 320x192 decodes. Smaller clips test the size limit, not parity.
    let vsrc = format!("testsrc2=size=320x192:rate={fps}:duration={duration_secs}");
    let out = Command::new(bins.ffmpeg())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &vsrc,
            "-c:v",
            "libkvazaar",
            "-pix_fmt",
            "yuv420p",
            "-kvazaar-params",
            "gop=8,period=32",
            "-y",
        ])
        .arg(path)
        .output()
        .expect("spawn libkvazaar HEVC encode");
    assert!(
        out.status.success(),
        "libkvazaar HEVC encode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[allow(clippy::too_many_lines)]
#[ignore = "실제 GPU/드라이버가 필요함: B-프레임 H.264/HEVC 및 장편 stride uniform_stream CPU vs d3d11va 동치성"]
fn hwaccel_uniform_stream_matches_cpu_on_bframe_h264_hevc_and_stride() {
    const NAME: &str = "hwaccel_uniform_stream_matches_cpu_on_bframe_h264_hevc_and_stride";
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .without_time()
        .try_init();
    let require_hwaccel = std::env::var_os("DUPESIFT_REQUIRE_HWACCEL").is_some();
    if hwaccel_input_args().is_none() {
        assert!(
            !require_hwaccel,
            "DUPESIFT_REQUIRE_HWACCEL set, but hwaccel_input_args returned no hardware path"
        );
        eprintln!("SKIP {NAME}: hwaccel_input_args returned no hardware path");
        return;
    }
    let bins = match binaries_or_skip(NAME) {
        Some(bins) => bins,
        None if require_hwaccel => {
            panic!("DUPESIFT_REQUIRE_HWACCEL set, but ffmpeg/ffprobe could not be resolved")
        }
        None => return,
    };

    let dir = parity_tempdir();
    let mut cases: Vec<(&str, PathBuf, usize, Option<Vec<u64>>)> = Vec::new();

    let h264_path = dir.path().join("bframe_h264_6s.mp4");
    if try_encode_bframe_h264(&bins, &h264_path, 6, 25) {
        cases.push(("bframe_h264_6s", h264_path, 10_000, None));
    } else {
        eprintln!("SKIP {NAME} (bframe_h264_6s): no B-frame H.264 encoder available");
    }

    let hevc_path = dir.path().join("bframe_hevc_6s.mp4");
    encode_bframe_hevc(&bins, &hevc_path, 6, 25);
    cases.push(("bframe_hevc_6s", hevc_path, 10_000, None));

    let main10_path = dir.path().join("main10_hevc_6s.mp4");
    if try_encode_main10_hevc(&bins, &main10_path, 6, 25) {
        let mkv = dir.path().join("main10_hevc_6s.mkv");
        assert!(
            Command::new(bins.ffmpeg())
                .args(["-nostdin", "-v", "error", "-i"])
                .arg(&main10_path)
                .args(["-c", "copy"])
                .arg(&mkv)
                .status()
                .unwrap()
                .success()
        );
        cases.push(("main10_mkv_6s", mkv, 10_000, None));
        cases.push(("main10_hevc_6s", main10_path, 10_000, None));
    } else {
        eprintln!("SKIP {NAME} (main10_hevc_6s): no 10-bit HEVC encoder available");
    }

    // Long-file stride: 30s video with budget=10 -> stride = ceil(30/10) = 3s (10 samples: 0, 3000, ..., 27000ms).
    let stride_path = dir.path().join("long_stride_30s.mp4");
    if !try_encode_bframe_h264(&bins, &stride_path, 30, 10) {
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
            .arg(&stride_path)
            .output()
            .expect("encode 30s stride H.264");
        assert!(out.status.success(), "30s stride H.264 encode failed");
    }
    let expected_stride_ts: Vec<u64> = (0..10).map(|i| i * 3_000).collect();
    cases.push((
        "long_stride_30s_budget10",
        stride_path,
        10,
        Some(expected_stride_ts),
    ));

    let mut verified = 0usize;
    // Each case runs even when an earlier one fails (an 8-bit decoder limit must not hide the
    // 10-bit result); the failures are reported together at the end.
    let mut failed: Vec<&str> = Vec::new();
    for (label, path, budget, expected_ts) in cases {
        let meta = probe_fallback(&bins, &path).expect("probe parity fixture");
        let Some(marker) =
            actual_hwaccel_marker(&bins, &path, meta.resolution.width, meta.resolution.height)
        else {
            eprintln!("SKIP {NAME} ({label}): FFmpeg did not report an actual hardware decoder");
            continue;
        };
        eprintln!("VERIFY {NAME} ({label}): {}", marker.trim());
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let cpu = capture_main_fingerprints_with_budget(&bins, &path, budget, false);
            let (hw, events) = capture_events(|| {
                capture_main_fingerprints_with_budget(&bins, &path, budget, true)
            });
            assert_no_software_retry(&events, &path);

            #[cfg(windows)]
            if label.starts_with("main10_") {
                assert!(
                    events
                        .iter()
                        .any(|line| line.contains("uniform P010 download")),
                    "Main10 should select P010 before attempting a download"
                );
            }
            if let Some(expected_ts) = expected_ts {
                let actual_ts: Vec<u64> = cpu.2.iter().map(|(ts, _)| *ts).collect();
                assert_eq!(
                    actual_ts.len(),
                    expected_ts.len(),
                    "[{label}] strided count"
                );
                assert_eq!(actual_ts[0], 0, "[{label}] strided start timestamp");
                let stride_ms = expected_ts[1] - expected_ts[0];
                for (i, w) in actual_ts.windows(2).enumerate() {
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
            }
            assert_eq!(
                hw.2, cpu.2,
                "[{label}] uniform_stream per-frame pHash/timestamp mismatch between CPU and hwaccel"
            );
            assert_eq!(
                hw.0, cpu.0,
                "[{label}] uniform_stream Tier1 pHash mismatch between CPU and hwaccel"
            );
            assert_eq!(
                hw.1, cpu.1,
                "[{label}] uniform_stream Tier2 fingerprint mismatch between CPU and hwaccel"
            );
        }));
        if outcome.is_ok() {
            verified += 1;
        } else {
            failed.push(label);
        }
    }
    assert!(failed.is_empty(), "{NAME}: failed cases {failed:?}");

    if verified == 0 {
        assert!(
            !require_hwaccel,
            "DUPESIFT_REQUIRE_HWACCEL set, but no fixture selected an actual hardware decoder"
        );
        eprintln!("SKIP {NAME}: no fixture selected an actual hardware decoder");
    }
}
