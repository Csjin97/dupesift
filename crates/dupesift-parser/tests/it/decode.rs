use crate::common;

use common::collect_frames;
use common::{binaries_or_skip, fixture};

#[test]
fn missing_duration_error_omits_the_input_path() {
    let Some(bins) = binaries_or_skip("missing_duration_error_omits_the_input_path") else {
        return;
    };
    let mut metadata = dupesift_parser::probe(fixture("black_320x180_30fps_1s.mp4")).unwrap();
    metadata.duration = None;
    let path = std::path::Path::new("synthetic-private-folder/missing-clip.mp4");
    let error = dupesift_parser::decode_sparse_budgets_streaming_preprobed_with_hwaccel(
        &bins,
        path,
        &metadata,
        1,
        &dupesift_parser::fallback::DecodeConcurrency::serial(),
        dupesift_parser::Cancel::default(),
        false,
        |_| Ok(()),
    )
    .expect_err("missing duration");
    let message = error.to_string();
    assert!(message.contains("no usable duration"));
    assert!(!message.contains("missing-clip.mp4"));
}

#[test]
fn decodes_h264_fixture_to_grayscale_frames() {
    let Some(bins) = binaries_or_skip("decodes_h264_fixture_to_grayscale_frames") else {
        return;
    };
    let decoded = collect_frames(&bins, &fixture("black_320x180_30fps_1s.mp4"), 4)
        .expect("decode H.264 fixture");

    assert_eq!(decoded.metadata.resolution.width, 320);
    assert_eq!(decoded.metadata.resolution.height, 180);
    assert!(
        !decoded.frames.is_empty() && decoded.frames.len() <= 4,
        "expected 1..=4 frames, got {}",
        decoded.frames.len()
    );
    for frame in &decoded.frames {
        assert_eq!(frame.width, 320);
        assert_eq!(frame.height, 180);
        assert_eq!(
            frame.pixels.len(),
            320 * 180,
            "grayscale buffer must be width*height"
        );
    }
    let timestamps: Vec<u64> = decoded.frames.iter().map(|f| f.timestamp_ms).collect();
    assert!(
        timestamps.windows(2).all(|w| w[0] <= w[1]),
        "timestamps must be non-decreasing: {timestamps:?}"
    );
}

#[test]
fn decodes_av1_fixture_via_probe_escalation() {
    let Some(bins) = binaries_or_skip("decodes_av1_fixture_via_probe_escalation") else {
        return;
    };
    let decoded =
        collect_frames(&bins, &fixture("av1_320x180_1s.mp4"), 3).expect("decode AV1 fixture");
    assert_eq!(decoded.metadata.resolution.width, 320);
    assert_eq!(decoded.metadata.resolution.height, 180);
    assert!(!decoded.frames.is_empty());
    for frame in &decoded.frames {
        assert_eq!(frame.pixels.len(), 320 * 180);
    }
}

#[test]
fn corrupt_input_errors_without_panic() {
    let Some(bins) = binaries_or_skip("corrupt_input_errors_without_panic") else {
        return;
    };
    let dir = tempfile::tempdir().expect("temporary fixture directory");
    let tmp = dir.path().join("corrupt.mp4");
    std::fs::write(&tmp, b"not a real mp4 file at all").expect("write corrupt fixture");
    let result = collect_frames(&bins, &tmp, 4);
    assert!(result.is_err(), "corrupt input must error, got {result:?}");
}
