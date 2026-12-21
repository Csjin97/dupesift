use crate::common;

use std::process::Command;

use common::collect_frames;
use common::{binaries_or_skip, fixture};
use dupesift_core::types::Codec;
use dupesift_parser::fallback::{decode_frame_at, decode_sparse, probe_fallback};

#[test]
fn probe_fallback_reads_av1_metadata() {
    let Some(bins) = binaries_or_skip("probe_fallback_reads_av1_metadata") else {
        return;
    };
    let meta = probe_fallback(&bins, &fixture("av1_320x180_1s.mp4")).expect("probe av1");
    assert_eq!(meta.codec, Codec::Av1);
    assert_eq!(meta.resolution.width, 320);
    assert_eq!(meta.resolution.height, 180);
    assert_eq!(meta.fps_x1000, Some(30_000));
    assert_eq!(meta.duration.expect("duration").as_millis(), 1000);
    assert!(meta.bitrate_bps.is_some());
}

#[test]
fn probe_fallback_reads_vp9_metadata() {
    let Some(bins) = binaries_or_skip("probe_fallback_reads_vp9_metadata") else {
        return;
    };
    let meta = probe_fallback(&bins, &fixture("vp9_320x180_1s.webm")).expect("probe vp9");
    assert_eq!(meta.codec, Codec::Vp9);
    assert_eq!(meta.resolution.width, 320);
    assert_eq!(meta.resolution.height, 180);
}

#[test]
fn probe_fallback_reads_mpeg2_metadata() {
    let Some(bins) = binaries_or_skip("probe_fallback_reads_mpeg2_metadata") else {
        return;
    };
    let meta = probe_fallback(&bins, &fixture("mpeg2_320x180_1s.mpg")).expect("probe mpeg2");
    assert_eq!(meta.codec, Codec::Mpeg2);
    assert_eq!(meta.resolution.width, 320);
}

#[test]
fn decode_fallback_yields_one_grayscale_frame() {
    let Some(bins) = binaries_or_skip("decode_fallback_yields_one_grayscale_frame") else {
        return;
    };
    let path = fixture("av1_320x180_1s.mp4");
    let meta = probe_fallback(&bins, &path).expect("probe");
    let (w, h) = (meta.resolution.width, meta.resolution.height);
    let frame = decode_frame_at(&bins, &path, 0, w, h).expect("decode frame");
    assert_eq!(frame.width, 320);
    assert_eq!(frame.height, 180);
    assert_eq!(frame.timestamp_ms, 0);
    assert_eq!(frame.pixels.len(), 320 * 180);
}

#[test]
fn decode_sparse_respects_budget() {
    let Some(bins) = binaries_or_skip("decode_sparse_respects_budget") else {
        return;
    };
    let path = fixture("vp9_320x180_1s.webm");
    let meta = probe_fallback(&bins, &path).expect("probe");
    let dur = meta.duration.expect("duration").as_millis();
    let frames = decode_sparse(&bins, &path, dur, 320, 180, 3).expect("sparse decode");
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].timestamp_ms, 0);
    assert_eq!(frames[0].pixels.len(), 320 * 180);
}

#[test]
fn streaming_callback_cancel_releases_decoder_for_next_file() {
    use dupesift_parser::fallback::DecodeConcurrency;
    use dupesift_parser::{Cancel, probe_and_decode_sparse_budgets_streaming_with_hwaccel};
    let Some(bins) = binaries_or_skip("streaming_callback_cancel") else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("synthetic-reader.mp4");
    assert!(
        Command::new(bins.ffmpeg())
            .args([
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=64x32:d=12:r=2",
                "-c:v",
                "mpeg4"
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let conc = DecodeConcurrency::serial();
    let mut callbacks = 0;
    let cancelled = probe_and_decode_sparse_budgets_streaming_with_hwaccel(
        &bins,
        &path,
        32,
        &conc,
        Cancel::default(),
        false,
        |_| {
            callbacks += 1;
            Err(dupesift_core::Error::Cancelled)
        },
    );
    assert!(matches!(cancelled, Err(dupesift_core::Error::Cancelled)));
    assert_eq!(callbacks, 1);
    let mut timestamps = Vec::new();
    probe_and_decode_sparse_budgets_streaming_with_hwaccel(
        &bins,
        &path,
        32,
        &conc,
        Cancel::default(),
        false,
        |frame| {
            timestamps.push(frame.timestamp_ms);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(
        timestamps,
        vec![
            0, 1_000, 2_000, 3_000, 4_000, 5_000, 6_000, 7_000, 8_000, 9_000, 10_000, 11_000
        ]
    );
}

#[test]
fn streaming_callback_panic_reaps_workers_without_waiting_for_stall_timeout() {
    use dupesift_parser::fallback::DecodeConcurrency;
    use dupesift_parser::{Cancel, probe_and_decode_sparse_budgets_streaming_with_hwaccel};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    let Some(bins) = binaries_or_skip("streaming_callback_panic_reaps_workers") else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("synthetic-panic.mp4");
    assert!(
        Command::new(bins.ffmpeg())
            .args([
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=64x32:d=12:r=2",
                "-c:v",
                "mpeg4"
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let emergency_cancel = AtomicBool::new(false);
    let (finished, completion) = std::sync::mpsc::channel();
    let completed_without_cancel = std::thread::scope(|scope| {
        let handle = scope.spawn(|| {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                probe_and_decode_sparse_budgets_streaming_with_hwaccel(
                    &bins,
                    &path,
                    32,
                    &DecodeConcurrency::serial(),
                    Cancel {
                        pause: Some(&emergency_cancel),
                        removal: None,
                        read_throttle: None,
                    },
                    false,
                    |_| panic!("synthetic callback panic"),
                )
            }));
            let _ = finished.send(result.is_err());
        });
        let early = completion.recv_timeout(Duration::from_secs(2));
        // 회귀가 있어도 테스트가 120초 stall timeout까지 고립되지 않게 정리한다.
        if early.is_err() {
            emergency_cancel.store(true, Ordering::Relaxed);
        }
        handle.join().unwrap();
        early
    });
    assert!(completed_without_cancel.unwrap());
}

#[test]
fn multiple_video_streams_probe_and_decode_the_same_first_stream() {
    let Some(bins) =
        binaries_or_skip("multiple_video_streams_probe_and_decode_the_same_first_stream")
    else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("multiple-video-streams.mkv");
    let status = Command::new(bins.ffmpeg())
        .args([
            "-v",
            "error",
            "-hide_banner",
            "-nostdin",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x32:d=1:r=1",
            "-f",
            "lavfi",
            "-i",
            "color=c=white:s=96x48:d=1:r=1",
            "-map",
            "0:v:0",
            "-map",
            "1:v:0",
            "-c:v",
            "ffv1",
            "-disposition:v:0",
            "0",
            "-disposition:v:1",
            "default",
        ])
        .arg(&path)
        .status()
        .expect("spawn ffmpeg");
    assert!(status.success(), "generate multiple-video-stream fixture");

    let metadata = probe_fallback(&bins, &path).expect("probe first video stream");
    assert_eq!(metadata.resolution.width, 64);
    assert_eq!(metadata.resolution.height, 32);

    let frame = decode_frame_at(&bins, &path, 0, 64, 32).expect("decode first video stream");
    assert_eq!(frame.pixels.len(), 64 * 32);
}

#[test]
fn rotated_mp4_uses_display_dimensions_and_ffmpeg_decode() {
    assert_rotated_display_dimensions("mp4");
}

#[test]
fn rotated_mkv_uses_display_dimensions_and_ffmpeg_decode() {
    assert_rotated_display_dimensions("mkv");
}

fn assert_rotated_display_dimensions(extension: &str) {
    let Some(bins) = binaries_or_skip("rotated_mp4_uses_display_dimensions_and_ffmpeg_decode")
    else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("base.mp4");
    let rotated = tmp.path().join(format!("rotated.{extension}"));

    let status = Command::new(bins.ffmpeg())
        .args([
            "-v",
            "error",
            "-hide_banner",
            "-nostdin",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=64x32:d=1:r=1",
            "-c:v",
            "mpeg4",
        ])
        .arg(&base)
        .status()
        .expect("spawn base encode");
    assert!(status.success(), "generate base rotation fixture");

    let status = Command::new(bins.ffmpeg())
        .args([
            "-v",
            "error",
            "-hide_banner",
            "-nostdin",
            "-y",
            "-display_rotation",
            "90",
            "-i",
        ])
        .arg(&base)
        .args(["-c", "copy"])
        .arg(&rotated)
        .status()
        .expect("spawn rotation remux");
    assert!(status.success(), "attach display matrix");

    let decoded = collect_frames(&bins, &rotated, 1).expect("probe and decode rotation");
    assert_eq!(decoded.metadata.display_rotation_degrees, Some(90));
    assert_eq!(decoded.metadata.resolution.width, 32);
    assert_eq!(decoded.metadata.resolution.height, 64);
    assert_eq!(decoded.frames.len(), 1);
    assert_eq!(decoded.frames[0].width, 32);
    assert_eq!(decoded.frames[0].height, 64);
    assert_eq!(decoded.frames[0].pixels.len(), 32 * 64);
}

#[test]
fn corrupt_file_fails_gracefully_without_panic() {
    let Some(bins) = binaries_or_skip("corrupt_file_fails_gracefully_without_panic") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let bogus = tmp.path().join("garbage.mp4");
    std::fs::write(&bogus, b"this is definitely not a video container").expect("write");
    assert!(probe_fallback(&bins, &bogus).is_err());
    assert!(decode_frame_at(&bins, &bogus, 0, 320, 180).is_err());
}
