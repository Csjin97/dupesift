use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::common::binaries_or_skip;
use dupesift_core::Error;
use dupesift_parser::cancel::Cancel;
use dupesift_parser::fallback::{DecodeConcurrency, FfmpegBinaries};
use dupesift_parser::sparse::GrayscaleFrame;
use tempfile::TempDir;

const TEST_BUDGET: usize = 256;

fn repo_tempdir(prefix: &str) -> TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .join("test-results")
        .join("_tmp");
    std::fs::create_dir_all(&root).expect("create test-results/_tmp");
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(&root)
        .expect("create tempdir in test-results/_tmp")
}

fn run_ffmpeg(ffmpeg: &Path, args: &[&str], output: &Path) {
    let result = Command::new(ffmpeg)
        .args(args)
        .arg(output)
        .output()
        .expect("run fixture ffmpeg");
    assert!(
        result.status.success(),
        "fixture encode failed ({}): {}",
        output.display(),
        String::from_utf8_lossy(&result.stderr)
    );
}

fn has_encoder(ffmpeg: &Path, encoder: &str) -> bool {
    let Ok(out) = Command::new(ffmpeg)
        .args(["-v", "error", "-hide_banner", "-encoders"])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .any(|line| line.split_whitespace().nth(1) == Some(encoder))
}

/// The pinned bundle ships libkvazaar, libvpx-vp9 and libsvtav1, so a missing one means the test ran
/// against a different FFmpeg. Under the runner (`DUPESIFT_REQUIRE_FFMPEG`) that fails instead of
/// passing with a codec block silently skipped.
fn skip_missing_bundled_encoder(what: &str) {
    assert!(
        std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none(),
        "{what}: encoder missing although DUPESIFT_REQUIRE_FFMPEG is set (the pinned bundle has it)"
    );
    eprintln!("[SKIPPED] {what}: encoder unavailable in ffmpeg");
}

fn optional_gen_ffmpeg() -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Some(dir) = std::env::var_os("DUPESIFT_GEN_FFMPEG_DIR") {
        let candidate = Path::new(&dir).join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let repo_candidate = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .parent()?
        .join("data")
        .join("eval")
        .join("ffmpeg")
        .join(exe);
    repo_candidate.is_file().then_some(repo_candidate)
}

fn probe_start_times(bins: &FfmpegBinaries, path: &Path) -> (Option<f64>, Option<f64>) {
    let out = Command::new(bins.ffprobe())
        .args([
            "-v",
            "error",
            "-hide_banner",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=start_time:format=start_time",
            "-of",
            "json",
            "--",
        ])
        .arg(path)
        .output()
        .expect("ffprobe start_time");
    assert!(out.status.success(), "ffprobe start_time failed");
    let root: serde_json::Value = serde_json::from_slice(&out.stdout).expect("parse ffprobe json");
    let parse_f64 = |v: Option<&serde_json::Value>| -> Option<f64> {
        v.and_then(|val| {
            val.as_f64()
                .or_else(|| val.as_str().and_then(|s| s.parse().ok()))
        })
        .filter(|n| n.is_finite())
    };
    let fmt_start = parse_f64(root.get("format").and_then(|f| f.get("start_time")));
    let stream_start = parse_f64(
        root.get("streams")
            .and_then(serde_json::Value::as_array)
            .and_then(|s| s.first())
            .and_then(|s| s.get("start_time")),
    );
    (fmt_start, stream_start)
}

fn canonical_frames(bins: &FfmpegBinaries, path: &Path) -> Vec<GrayscaleFrame> {
    let mut frames = Vec::new();
    dupesift_parser::probe_and_decode_sparse_budgets_streaming_with_hwaccel(
        bins,
        path,
        TEST_BUDGET,
        &DecodeConcurrency::serial(),
        Cancel::default(),
        false,
        |frame| {
            frames.push(frame.clone());
            Ok(())
        },
    )
    .unwrap_or_else(|err| panic!("canonical replay failed for {}: {err}", path.display()));
    frames
}

fn select_test_positions(canonical: &[GrayscaleFrame]) -> Vec<(&'static str, &GrayscaleFrame)> {
    assert!(
        canonical.len() >= 4,
        "fixture must emit at least 4 canonical samples, got {}",
        canonical.len()
    );
    let last = canonical.len() - 1;
    let near_end = last - 1;
    let middle = canonical.len() / 2;
    let mut picks = vec![("start", &canonical[0])];
    if canonical.len() >= 6 && middle > 2 {
        picks.push(("early", &canonical[2]));
    }
    picks.push(("middle", &canonical[middle]));
    if near_end != middle {
        picks.push(("near-end", &canonical[near_end]));
    }
    picks.push(("last-sample", &canonical[last]));
    picks
}

fn assert_seek_matches_frame(
    bins: &FfmpegBinaries,
    path: &Path,
    metadata: &dupesift_parser::VideoMetadata,
    expected: &GrayscaleFrame,
    label: &str,
) {
    let decoded = dupesift_parser::decode::decode_canonical_sample_at_cancel(
        bins,
        path,
        metadata,
        TEST_BUDGET,
        expected.timestamp_ms,
        Cancel::default(),
    )
    .unwrap_or_else(|error| panic!("{label}: seek decode failed: {error}"));
    assert!(
        decoded.used_seek(),
        "{label}: expected fast path (used_seek=true), got replay fallback at t={}ms",
        expected.timestamp_ms
    );
    assert_eq!(
        decoded.frame().timestamp_ms,
        expected.timestamp_ms,
        "{label}: PTS mismatch"
    );
    assert_eq!(
        (decoded.frame().width, decoded.frame().height),
        (expected.width, expected.height),
        "{label}: dimensions mismatch"
    );
    assert_eq!(
        decoded.frame().pixels,
        expected.pixels,
        "{label}: grayscale pixels mismatch at t={}ms",
        expected.timestamp_ms
    );
}

fn assert_seek_matches_replay_positions(bins: &FfmpegBinaries, path: &Path, label: &str) {
    let metadata = dupesift_parser::decode::probe_for_decode(bins, path, Cancel::default())
        .unwrap_or_else(|err| panic!("{label}: probe failed: {err}"));
    let canonical = canonical_frames(bins, path);
    for (position, expected) in select_test_positions(&canonical) {
        assert_seek_matches_frame(
            bins,
            path,
            &metadata,
            expected,
            &format!("{label} [{position} t={}ms]", expected.timestamp_ms),
        );
    }
}

fn encode_clip(
    ffmpeg: &Path,
    dir: &Path,
    filename: &str,
    src_spec: &str,
    extra_input_args: &[&str],
    codec_args: &[&str],
) -> PathBuf {
    let path = dir.join(filename);
    let mut args = vec!["-nostdin", "-v", "error", "-y"];
    args.extend_from_slice(extra_input_args);
    args.extend(["-f", "lavfi", "-i", src_spec]);
    args.extend_from_slice(codec_args);
    run_ffmpeg(ffmpeg, &args, &path);
    path
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "Keep the full 6-codec x 6-container parity matrix in one test fixture."
)]
fn evidence_seek_matches_replay_across_codecs_and_containers() {
    const NAME: &str = "evidence_seek_matches_replay_across_codecs_and_containers";
    let Some(bins) = binaries_or_skip(NAME) else {
        return;
    };
    let dir = repo_tempdir("evidence-codecs-");
    let ff = bins.ffmpeg();
    let src_10fps = "testsrc2=s=128x72:r=10:d=10";
    let src_25fps = "testsrc2=s=128x72:r=25:d=10";

    // H.264 across MP4, MOV, MKV, AVI, MPEG-TS (all short < 120s)
    assert!(
        has_encoder(ff, "libopenh264"),
        "bundled ffmpeg must provide libopenh264"
    );
    for (label, file, extra) in [
        ("h264/mp4", "h264.mp4", &[][..]),
        ("h264/mov", "h264.mov", &[][..]),
        ("h264/mkv", "h264.mkv", &[][..]),
        ("h264/avi", "h264.avi", &[][..]),
        ("h264/mpegts", "h264.ts", &["-f", "mpegts"][..]),
    ] {
        let mut args = vec!["-c:v", "libopenh264", "-pix_fmt", "yuv420p", "-g", "25"];
        args.extend_from_slice(extra);
        let path = encode_clip(ff, dir.path(), file, src_10fps, &[], &args);
        assert_seek_matches_replay_positions(&bins, &path, label);
    }

    // HEVC across MP4, MOV, MKV, MPEG-TS using bundled libkvazaar (with B-frame pyramid)
    if has_encoder(ff, "libkvazaar") {
        for (label, file, extra) in [
            ("hevc/mp4", "hevc.mp4", &[][..]),
            ("hevc/mov", "hevc.mov", &[][..]),
            ("hevc/mkv", "hevc.mkv", &[][..]),
            ("hevc/mpegts", "hevc.ts", &["-f", "mpegts"][..]),
        ] {
            let mut args = vec![
                "-c:v",
                "libkvazaar",
                "-kvazaar-params",
                "period=24,gop=8",
                "-pix_fmt",
                "yuv420p",
            ];
            args.extend_from_slice(extra);
            let path = encode_clip(ff, dir.path(), file, src_10fps, &[], &args);
            assert_seek_matches_replay_positions(&bins, &path, label);
        }
    } else {
        skip_missing_bundled_encoder("HEVC fixtures (libkvazaar)");
    }

    // VP9 across WebM, MKV, MP4
    if has_encoder(ff, "libvpx-vp9") {
        for (label, file) in [
            ("vp9/webm", "vp9.webm"),
            ("vp9/mkv", "vp9.mkv"),
            ("vp9/mp4", "vp9.mp4"),
        ] {
            let path = encode_clip(
                ff,
                dir.path(),
                file,
                src_10fps,
                &[],
                &[
                    "-c:v",
                    "libvpx-vp9",
                    "-deadline",
                    "realtime",
                    "-cpu-used",
                    "8",
                    "-g",
                    "25",
                    "-pix_fmt",
                    "yuv420p",
                ],
            );
            assert_seek_matches_replay_positions(&bins, &path, label);
        }
    } else {
        skip_missing_bundled_encoder("VP9 fixtures (libvpx-vp9)");
    }

    // AV1 across MP4, MKV, WebM
    if has_encoder(ff, "libsvtav1") {
        for (label, file) in [
            ("av1/mp4", "av1.mp4"),
            ("av1/mkv", "av1.mkv"),
            ("av1/webm", "av1.webm"),
        ] {
            let path = encode_clip(
                ff,
                dir.path(),
                file,
                src_10fps,
                &[],
                &[
                    "-c:v",
                    "libsvtav1",
                    "-preset",
                    "12",
                    "-g",
                    "25",
                    "-pix_fmt",
                    "yuv420p",
                ],
            );
            assert_seek_matches_replay_positions(&bins, &path, label);
        }
    } else {
        skip_missing_bundled_encoder("AV1 fixtures (libsvtav1)");
    }

    // MPEG-4 Part 2 (with B-frames) across AVI, MP4, MOV, MKV
    assert!(
        has_encoder(ff, "mpeg4"),
        "bundled ffmpeg must provide mpeg4"
    );
    for (label, file) in [
        ("mpeg4/avi", "mpeg4.avi"),
        ("mpeg4/mp4", "mpeg4.mp4"),
        ("mpeg4/mov", "mpeg4.mov"),
        ("mpeg4/mkv", "mpeg4.mkv"),
    ] {
        let path = encode_clip(
            ff,
            dir.path(),
            file,
            src_10fps,
            &[],
            &[
                "-c:v", "mpeg4", "-bf", "2", "-g", "25", "-pix_fmt", "yuv420p",
            ],
        );
        assert_seek_matches_replay_positions(&bins, &path, label);
    }

    // MPEG-2 (with B-frames & open GOP) across MPEG-TS, MKV, AVI
    assert!(
        has_encoder(ff, "mpeg2video"),
        "bundled ffmpeg must provide mpeg2video"
    );
    for (label, file, extra) in [
        ("mpeg2/mpegts", "mpeg2.ts", &["-f", "mpegts"][..]),
        ("mpeg2/mkv", "mpeg2.mkv", &[][..]),
        ("mpeg2/avi", "mpeg2.avi", &[][..]),
    ] {
        let mut args = vec![
            "-c:v",
            "mpeg2video",
            "-bf",
            "2",
            "-g",
            "25",
            "-pix_fmt",
            "yuv420p",
        ];
        args.extend_from_slice(extra);
        let path = encode_clip(ff, dir.path(), file, src_25fps, &[], &args);
        assert_seek_matches_replay_positions(&bins, &path, label);
    }
}

#[test]
fn evidence_seek_matches_replay_across_all_rotations() {
    const NAME: &str = "evidence_seek_matches_replay_across_all_rotations";
    let Some(bins) = binaries_or_skip(NAME) else {
        return;
    };
    let dir = repo_tempdir("evidence-rot-");
    let ff = bins.ffmpeg();
    let base = encode_clip(
        ff,
        dir.path(),
        "rot-base.mp4",
        "testsrc2=s=128x72:r=10:d=10",
        &[],
        &["-c:v", "libopenh264", "-pix_fmt", "yuv420p", "-g", "25"],
    );

    for degrees in [0_i16, 90, 180, 270] {
        let rotated = dir.path().join(format!("rot-{degrees}.mp4"));
        let deg_str = degrees.to_string();
        run_ffmpeg(
            ff,
            &[
                "-nostdin",
                "-v",
                "error",
                "-y",
                "-display_rotation",
                &deg_str,
                "-i",
                base.to_str().expect("utf8 path"),
                "-c",
                "copy",
            ],
            &rotated,
        );
        assert_seek_matches_replay_positions(&bins, &rotated, &format!("rotation-{degrees}"));
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "Keep VFR, NTSC fractional fps, start_time offsets and edit-list fixtures together."
)]
fn evidence_seek_matches_replay_on_vfr_timestamps_and_edit_lists() {
    const NAME: &str = "evidence_seek_matches_replay_on_vfr_timestamps_and_edit_lists";
    let Some(bins) = binaries_or_skip(NAME) else {
        return;
    };
    let dir = repo_tempdir("evidence-ts-");
    let ff = bins.ffmpeg();

    // 1. VFR + positive output_ts_offset in MP4
    let vfr_pos = encode_clip(
        ff,
        dir.path(),
        "vfr-pos-start.mp4",
        "testsrc2=s=128x72:r=10:d=12",
        &[],
        &[
            "-vf",
            "setpts='N*0.1/TB+floor(N/2)*0.05/TB'",
            "-output_ts_offset",
            "7",
            "-c:v",
            "libopenh264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "25",
            "-fps_mode",
            "vfr",
        ],
    );
    let (fmt_s, vid_s) = probe_start_times(&bins, &vfr_pos);
    assert!(
        vid_s.is_some_and(|s| s >= 6.5),
        "vfr-pos-start must have positive start_time, got fmt={fmt_s:?} vid={vid_s:?}"
    );
    assert_seek_matches_replay_positions(&bins, &vfr_pos, "vfr-pos-start");

    // 2. Fractional FPS (29.97fps = 30000/1001) where half of pts_to_ms values round up
    let ntsc = encode_clip(
        ff,
        dir.path(),
        "ntsc-2997.mp4",
        "testsrc2=s=128x72:r=30000/1001:d=12",
        &[],
        &["-c:v", "libopenh264", "-pix_fmt", "yuv420p", "-g", "30"],
    );
    assert_seek_matches_replay_positions(&bins, &ntsc, "ntsc-29.97fps");

    // 3. Video stream start_time > format start_time (audio at 0s, video delayed +1.5s)
    let av_offset = dir.path().join("av-offset.mp4");
    run_ffmpeg(
        ff,
        &[
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=12",
            "-itsoffset",
            "1.5",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=128x72:r=10:d=10",
            "-map",
            "1:v:0",
            "-map",
            "0:a:0",
            "-c:v",
            "libopenh264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "25",
            "-c:a",
            "aac",
        ],
        &av_offset,
    );
    let (fmt_s, vid_s) = probe_start_times(&bins, &av_offset);
    assert!(
        fmt_s.is_some_and(|f| f.abs() < 0.1) && vid_s.is_some_and(|v| v >= 1.4),
        "av-offset must have format~0 and video>=1.4s, got fmt={fmt_s:?} vid={vid_s:?}"
    );
    assert_seek_matches_replay_positions(&bins, &av_offset, "av-stream-offset");

    // 3b. Large video stream start_time offset (+4.0s relative to audio at 0s) to exercise the
    // anchored single-input retry path when `|start_offset_ms| > LARGE_START_OFFSET_THRESHOLD_MS`.
    let av_large_offset = dir.path().join("av-large-offset.mp4");
    run_ffmpeg(
        ff,
        &[
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=14",
            "-itsoffset",
            "4.0",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=128x72:r=10:d=10",
            "-map",
            "1:v:0",
            "-map",
            "0:a:0",
            "-c:v",
            "libopenh264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "25",
            "-c:a",
            "aac",
        ],
        &av_large_offset,
    );
    let (fmt_s, vid_s) = probe_start_times(&bins, &av_large_offset);
    assert!(
        fmt_s.is_some_and(|f| f.abs() < 0.1) && vid_s.is_some_and(|v| v >= 3.9),
        "av-large-offset must have format~0 and video>=3.9s, got fmt={fmt_s:?} vid={vid_s:?}"
    );
    assert_seek_matches_replay_positions(&bins, &av_large_offset, "av-large-stream-offset");

    // 4. Negative start_time (MKV with mpeg4 B-frames + negative output_ts_offset)
    let neg_start = encode_clip(
        ff,
        dir.path(),
        "neg-start.mkv",
        "testsrc2=s=128x72:r=10:d=10",
        &[],
        &[
            "-c:v",
            "mpeg4",
            "-bf",
            "2",
            "-g",
            "25",
            "-pix_fmt",
            "yuv420p",
            "-output_ts_offset",
            "-1.5",
            "-avoid_negative_ts",
            "disabled",
        ],
    );
    let (fmt_s, vid_s) = probe_start_times(&bins, &neg_start);
    assert!(
        fmt_s.is_some_and(|f| f < -0.5) && vid_s.is_some_and(|v| v < -0.5),
        "neg-start must have negative start_time, got fmt={fmt_s:?} vid={vid_s:?}"
    );
    assert_seek_matches_replay_positions(&bins, &neg_start, "negative-start-time");

    // 5. MP4 edit-list pre-roll trim (stream copy starting mid-GOP)
    let base_bf = encode_clip(
        ff,
        dir.path(),
        "editlist-base.mp4",
        "testsrc2=s=128x72:r=10:d=12",
        &[],
        &[
            "-c:v", "mpeg4", "-bf", "2", "-g", "40", "-pix_fmt", "yuv420p",
        ],
    );
    let editlist_cut = dir.path().join("editlist-cut.mp4");
    run_ffmpeg(
        ff,
        &[
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-ss",
            "0.7",
            "-i",
            base_bf.to_str().expect("utf8 path"),
            "-c",
            "copy",
        ],
        &editlist_cut,
    );
    assert_seek_matches_replay_positions(&bins, &editlist_cut, "mp4-edit-list-trim");

    // 6. MPEG-TS with large positive start_time offset
    let ts_offset = encode_clip(
        ff,
        dir.path(),
        "ts-offset.ts",
        "testsrc2=s=128x72:r=25:d=12",
        &[],
        &[
            "-c:v",
            "mpeg2video",
            "-bf",
            "2",
            "-g",
            "25",
            "-pix_fmt",
            "yuv420p",
            "-output_ts_offset",
            "12",
            "-f",
            "mpegts",
        ],
    );
    let (fmt_s, vid_s) = probe_start_times(&bins, &ts_offset);
    assert!(
        fmt_s.is_some_and(|f| f >= 10.0),
        "ts-offset must have start_time >= 10s, got fmt={fmt_s:?} vid={vid_s:?}"
    );
    assert_seek_matches_replay_positions(&bins, &ts_offset, "mpegts-large-offset");
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "Keep HEVC/x265/MPEG-2 open-GOP and long-GOP fixtures in one test."
)]
fn evidence_seek_matches_replay_on_open_gop_and_long_gop() {
    const NAME: &str = "evidence_seek_matches_replay_on_open_gop_and_long_gop";
    let Some(bins) = binaries_or_skip(NAME) else {
        return;
    };
    let dir = repo_tempdir("evidence-gop-");
    let ff = bins.ffmpeg();

    // 1. HEVC open-GOP (CRA + RASL_R leading pictures) using bundled libkvazaar
    if has_encoder(ff, "libkvazaar") {
        let hevc_og = encode_clip(
            ff,
            dir.path(),
            "hevc-open-gop.mp4",
            "testsrc2=s=128x72:r=10:d=10",
            &[],
            &[
                "-c:v",
                "libkvazaar",
                "-kvazaar-params",
                "period=24,gop=8,open-gop=1",
                "-pix_fmt",
                "yuv420p",
            ],
        );
        // Check EVERY canonical sample so we hit CRA boundaries AND RASL_R leading frames!
        let metadata =
            dupesift_parser::decode::probe_for_decode(&bins, &hevc_og, Cancel::default())
                .expect("probe hevc open-gop");
        let canonical = canonical_frames(&bins, &hevc_og);
        assert!(canonical.len() >= 8);
        for frame in &canonical {
            assert_seek_matches_frame(
                &bins,
                &hevc_og,
                &metadata,
                frame,
                &format!("hevc-kvazaar-open-gop t={}ms", frame.timestamp_ms),
            );
        }
    } else {
        skip_missing_bundled_encoder("HEVC open-GOP (libkvazaar)");
    }

    // 2. x265 open-GOP (CRA + B-pyramid) if libx265 is available (bundled LGPL omits GPL libx265)
    let x265_ff = if has_encoder(ff, "libx265") {
        Some(ff.to_path_buf())
    } else {
        optional_gen_ffmpeg().filter(|p| has_encoder(p, "libx265"))
    };
    if let Some(enc_ff) = x265_ff {
        for (label, file) in [
            ("x265-open-gop/mp4", "x265-open-gop.mp4"),
            ("x265-open-gop/mkv", "x265-open-gop.mkv"),
        ] {
            let path = encode_clip(
                &enc_ff,
                dir.path(),
                file,
                "testsrc2=s=128x72:r=24:d=10",
                &[],
                &[
                    "-c:v",
                    "libx265",
                    "-x265-params",
                    "open-gop=1:keyint=48:min-keyint=48:scenecut=0:bframes=4:b-adapt=0:b-pyramid=1",
                    "-pix_fmt",
                    "yuv420p",
                ],
            );
            let metadata =
                dupesift_parser::decode::probe_for_decode(&bins, &path, Cancel::default())
                    .expect("probe x265 open-gop");
            let canonical = canonical_frames(&bins, &path);
            for frame in &canonical {
                assert_seek_matches_frame(
                    &bins,
                    &path,
                    &metadata,
                    frame,
                    &format!("{label} t={}ms", frame.timestamp_ms),
                );
            }
        }
    } else {
        eprintln!(
            "[SKIPPED] x265 open-GOP: bundled LGPL ffmpeg lacks GPL libx265 and no DUPESIFT_GEN_FFMPEG_DIR found"
        );
    }

    // 3. MPEG-2 open-GOP (B-frames across GOP boundary)
    let mpeg2_og = encode_clip(
        ff,
        dir.path(),
        "mpeg2-open-gop.ts",
        "testsrc2=s=128x72:r=25:d=10",
        &[],
        &[
            "-c:v",
            "mpeg2video",
            "-bf",
            "2",
            "-g",
            "25",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "mpegts",
        ],
    );
    assert_seek_matches_replay_positions(&bins, &mpeg2_og, "mpeg2-open-gop-ts");

    // 4. Long GOP (keyint = 320 at 10fps -> 32s between keyframes on a 38s file)
    let long_gop = encode_clip(
        ff,
        dir.path(),
        "long-gop-320.mp4",
        "testsrc2=s=128x72:r=10:d=38",
        &[],
        &["-c:v", "libopenh264", "-pix_fmt", "yuv420p", "-g", "320"],
    );
    assert_seek_matches_replay_positions(&bins, &long_gop, "long-gop-320");
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "Keep probe/seek/replay cancellation, retry and budget-guard checks together."
)]
fn evidence_seek_handles_cancel_during_probe_seek_and_replay_plus_retry() {
    const NAME: &str = "evidence_seek_handles_cancel_during_probe_seek_and_replay_plus_retry";
    let Some(bins) = binaries_or_skip(NAME) else {
        return;
    };
    let dir = repo_tempdir("evidence-cancel-");
    let ff = bins.ffmpeg();
    let clip = encode_clip(
        ff,
        dir.path(),
        "cancel-clip.mp4",
        "testsrc2=s=128x72:r=10:d=20",
        &[],
        &["-c:v", "libopenh264", "-pix_fmt", "yuv420p", "-g", "100"],
    );

    // 1. Cancel during probe
    let pre_cancelled = AtomicBool::new(true);
    let cancel_probe = Cancel {
        pause: Some(&pre_cancelled),
        removal: None,
        read_throttle: None,
    };
    let probe_res = dupesift_parser::decode::probe_for_decode(&bins, &clip, cancel_probe);
    assert!(
        matches!(probe_res, Err(Error::Cancelled)),
        "cancelled probe must return Cancelled, got {probe_res:?}"
    );

    let metadata = dupesift_parser::decode::probe_for_decode(&bins, &clip, Cancel::default())
        .expect("probe cancel clip");
    let canonical = canonical_frames(&bins, &clip);
    let target = canonical.last().expect("last canonical sample");

    // 2. Cancel before/during seek (must return Cancelled, never fall back to replay)
    let pre_seek = dupesift_parser::decode::decode_canonical_sample_at_cancel(
        &bins,
        &clip,
        &metadata,
        TEST_BUDGET,
        target.timestamp_ms,
        cancel_probe,
    );
    assert!(
        matches!(pre_seek, Err(Error::Cancelled)),
        "pre-cancelled seek must return Cancelled, got {pre_seek:?}"
    );

    // Cancel mid-flight during seek on a longer decode
    let long_clip = encode_clip(
        ff,
        dir.path(),
        "cancel-long.mp4",
        "testsrc2=s=128x72:r=10:d=40",
        &[],
        &["-c:v", "libopenh264", "-pix_fmt", "yuv420p", "-g", "350"],
    );
    let long_meta = dupesift_parser::decode::probe_for_decode(&bins, &long_clip, Cancel::default())
        .expect("probe long clip");
    let long_canonical = canonical_frames(&bins, &long_clip);
    let long_target = long_canonical[long_canonical.len() - 2].clone();

    let mid_cancel = Arc::new(AtomicBool::new(false));
    let trigger = Arc::clone(&mid_cancel);
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(5));
        trigger.store(true, Ordering::Release);
    });
    let mid_res = dupesift_parser::decode::decode_canonical_sample_at_cancel(
        &bins,
        &long_clip,
        &long_meta,
        TEST_BUDGET,
        long_target.timestamp_ms,
        Cancel {
            pause: Some(&mid_cancel),
            removal: None,
            read_throttle: None,
        },
    );
    stopper.join().expect("join stopper");
    // Either cancelled mid-flight or finished before 5ms; if it succeeded, it must still be exact!
    match mid_res {
        Err(Error::Cancelled) => {}
        Ok(decoded) => {
            assert!(decoded.used_seek());
            assert_eq!(decoded.frame().timestamp_ms, long_target.timestamp_ms);
            assert_eq!(decoded.frame().pixels, long_target.pixels);
        }
        Err(other) => panic!("unexpected error on mid-flight cancel: {other}"),
    }

    // 3. Cancel during replay fallback (target not on canonical grid -> seek misses -> replay runs)
    let replay_cancel = Arc::new(AtomicBool::new(false));
    let trigger_replay = Arc::clone(&replay_cancel);
    let stopper_replay = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(15));
        trigger_replay.store(true, Ordering::Release);
    });
    let replay_res = dupesift_parser::decode::decode_canonical_sample_at_cancel(
        &bins,
        &long_clip,
        &long_meta,
        TEST_BUDGET,
        39_555, // non-existent frame timestamp -> forces replay
        Cancel {
            pause: Some(&replay_cancel),
            removal: None,
            read_throttle: None,
        },
    );
    stopper_replay.join().expect("join replay stopper");
    assert!(
        matches!(replay_res, Err(Error::Cancelled | Error::Decode(_))),
        "cancelled replay must return Cancelled or unavailable Decode error, got {replay_res:?}"
    );

    // 4. Retry after cancel succeeds identically via fast path
    assert_seek_matches_frame(
        &bins,
        &long_clip,
        &long_meta,
        &long_target,
        "retry-after-cancel",
    );

    // 5. Runtime guard: budget=0 must not return a frame via seek
    let zero_budget = dupesift_parser::decode::decode_canonical_sample_at_cancel(
        &bins,
        &clip,
        &metadata,
        0,
        target.timestamp_ms,
        Cancel::default(),
    );
    assert!(
        zero_budget.is_err(),
        "budget=0 must match canonical replay and return unavailable"
    );
}
