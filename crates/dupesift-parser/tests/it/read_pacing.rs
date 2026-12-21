//! The uniform FFmpeg stream charges the file's bytes to the caller's disk rate as samples arrive:
//! FFmpeg reads the file itself, so this is the only place the mode's disk rate can apply.
use crate::common;

use std::process::Command;
use std::sync::Mutex;

use common::binaries_or_skip;
use dupesift_parser::Cancel;
use dupesift_parser::cancel::ReadThrottle;
use dupesift_parser::fallback::{
    DecodeConcurrency, decode_sparse_strided_with_streaming, probe_fallback,
};
use tempfile::TempDir;

#[derive(Default)]
struct Recorder(Mutex<Vec<u64>>);

impl ReadThrottle for Recorder {
    fn charge_read(&self, bytes: u64, _cancelled: &dyn Fn() -> bool) {
        self.0.lock().unwrap().push(bytes);
    }
}

#[test]
fn uniform_stream_charges_the_whole_file_across_its_samples() {
    let Some(bins) = binaries_or_skip("uniform_stream_charges_the_whole_file_across_its_samples")
    else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let clip = dir.path().join("paced.mpg");
    let status = Command::new(bins.ffmpeg())
        .args(["-hide_banner", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .args([
            "testsrc2=size=320x180:rate=24:duration=12",
            "-c:v",
            "mpeg2video",
        ])
        .args(["-pix_fmt", "yuv420p"])
        .arg(&clip)
        .status()
        .unwrap();
    assert!(status.success());
    let size = std::fs::metadata(&clip).unwrap().len();
    let meta = probe_fallback(&bins, &clip).expect("probe");
    let duration = meta
        .duration
        .map_or(0, dupesift_core::VideoDuration::as_millis);

    let recorder = Recorder::default();
    let cancel = Cancel {
        read_throttle: Some(&recorder),
        ..Cancel::default()
    };
    let mut frames = 0usize;
    decode_sparse_strided_with_streaming(
        &bins,
        &clip,
        duration,
        meta.resolution.width,
        meta.resolution.height,
        6,
        &meta.codec,
        meta.fps_x1000,
        meta.has_b_frames,
        meta.display_rotation_degrees,
        &DecodeConcurrency::serial(),
        cancel,
        false,
        |_| {
            frames += 1;
            Ok(())
        },
    )
    .expect("uniform stream");

    let charges = recorder.0.into_inner().unwrap();
    assert!(frames > 0);
    assert_eq!(
        charges.iter().sum::<u64>(),
        size,
        "the file is charged once"
    );
    assert!(
        charges.len() > frames / 2,
        "charges follow the samples, not one lump: {charges:?}"
    );
}
