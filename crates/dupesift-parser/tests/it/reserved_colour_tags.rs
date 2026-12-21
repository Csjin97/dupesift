//! Files whose colour primaries/transfer are tagged `reserved` (seen on real Windows libraries)
//! failed every gray decode route with FFmpeg 9's swscale ("Unsupported input", error -129).
use crate::common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::binaries_or_skip;
use dupesift_parser::Cancel;
use dupesift_parser::fallback::{
    DecodeConcurrency, FfmpegBinaries, decode_batch_head, decode_frame_at, decode_sparse,
    decode_sparse_strided_with_streaming, decode_thumb_frame_at, probe_fallback,
};
use tempfile::TempDir;

/// MPEG-2 clip whose sequence display extension carries the given colour tags
/// (the pinned LGPL bundle can write MPEG-2 and rewrite these tags with `mpeg2_metadata`).
fn encode_tagged(bins: &FfmpegBinaries, dir: &Path, name: &str, tags: &str) -> PathBuf {
    let out = dir.join(name);
    let status = Command::new(bins.ffmpeg())
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=24:duration=12",
            "-c:v",
            "mpeg2video",
            "-pix_fmt",
            "yuv420p",
            "-bsf:v",
        ])
        .arg(format!("mpeg2_metadata={tags}"))
        .arg(&out)
        .status()
        .expect("spawn ffmpeg");
    assert!(status.success(), "encode {name} failed: {status}");
    out
}

#[test]
fn reserved_matrix_decodes_like_an_unspecified_matrix() {
    let Some(bins) = binaries_or_skip("reserved_matrix") else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let reserved = encode_tagged(&bins, dir.path(), "reserved.mpg", "matrix_coefficients=3");
    let valid = encode_tagged(&bins, dir.path(), "unknown.mpg", "matrix_coefficients=2");
    let thumb = decode_thumb_frame_at(&bins, &reserved, 2000, 320, 180, false);
    let gray = common::collect_frames(&bins, &reserved, 4);
    assert!(
        thumb.is_ok() && gray.is_ok(),
        "thumb={:?} gray={:?}",
        thumb.as_ref().err(),
        gray.as_ref().err()
    );
    assert_eq!(
        thumb.unwrap().pixels,
        decode_thumb_frame_at(&bins, &valid, 2000, 320, 180, false)
            .unwrap()
            .pixels
    );
    let expected = common::collect_frames(&bins, &valid, 4).unwrap();
    let frames = gray.unwrap().frames;
    assert!(!frames.is_empty());
    assert_eq!(frames.len(), expected.frames.len());
    for (a, b) in frames.iter().zip(expected.frames) {
        assert_eq!(a.pixels, b.pixels);
    }
}

#[test]
fn reserved_primaries_and_transfer_decode_like_valid_tags_on_every_gray_route() {
    let Some(bins) = binaries_or_skip(
        "reserved_primaries_and_transfer_decode_like_valid_tags_on_every_gray_route",
    ) else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let reserved = encode_tagged(
        &bins,
        dir.path(),
        "reserved.mpg",
        "colour_primaries=3:transfer_characteristics=3:matrix_coefficients=1",
    );
    let valid = encode_tagged(
        &bins,
        dir.path(),
        "valid.mpg",
        "colour_primaries=1:transfer_characteristics=1:matrix_coefficients=1",
    );

    let meta = probe_fallback(&bins, &reserved).expect("probe");
    let (w, h) = (meta.resolution.width, meta.resolution.height);
    let duration = meta
        .duration
        .map_or(0, dupesift_core::VideoDuration::as_millis);
    assert!(duration > 0 && w > 0 && h > 0);

    // Single frame (default and thumbnail routes): same pixels as the validly tagged copy.
    let frame = decode_frame_at(&bins, &reserved, 2_000, w, h).expect("decode_frame_at");
    let expected = decode_frame_at(&bins, &valid, 2_000, w, h).expect("valid decode_frame_at");
    assert_eq!(frame.pixels, expected.pixels);
    let thumb = decode_thumb_frame_at(&bins, &reserved, 2_000, w, h, false).expect("thumb");
    assert_eq!(thumb.pixels.len(), (w * h) as usize);

    // Batch head and sparse timestamp routes.
    assert!(
        !decode_batch_head(&bins, &reserved, w, h, 3)
            .expect("decode_batch_head")
            .is_empty()
    );
    let sparse = decode_sparse(&bins, &reserved, duration, w, h, 4).expect("decode_sparse");
    let sparse_valid = decode_sparse(&bins, &valid, duration, w, h, 4).expect("valid sparse");
    assert_eq!(sparse.len(), sparse_valid.len());
    for (a, b) in sparse.iter().zip(&sparse_valid) {
        assert_eq!(a.pixels, b.pixels, "frame @ {} ms", a.timestamp_ms);
    }

    // Product route: one uniform FFmpeg stream, timestamp fallback only if it fails.
    let mut streamed = 0usize;
    decode_sparse_strided_with_streaming(
        &bins,
        &reserved,
        duration,
        w,
        h,
        6,
        &meta.codec,
        meta.fps_x1000,
        meta.has_b_frames,
        meta.display_rotation_degrees,
        &DecodeConcurrency::serial(),
        Cancel::default(),
        false,
        |_| {
            streamed += 1;
            Ok(())
        },
    )
    .expect("uniform stream");
    assert!(streamed > 0);
}
