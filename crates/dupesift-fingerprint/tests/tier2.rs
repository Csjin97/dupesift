mod common;
use common::{blob_frame, split_frame};

use dupesift_fingerprint::tier1::GrayFrame;
use dupesift_fingerprint::tier2::{SceneHash, Tier2Builder, Tier2Fingerprint, TimedFrame};

fn timed(buf: &[u8], w: u32, h: u32, ts: u64) -> TimedFrame<'_> {
    TimedFrame {
        timestamp_ms: ts,
        frame: GrayFrame {
            width: w,
            height: h,
            pixels: buf,
        },
    }
}

fn build_from_frames(frames: &[TimedFrame<'_>]) -> Tier2Fingerprint {
    let mut builder = Tier2Builder::new();
    for tf in frames {
        builder.push(tf);
    }
    builder.finish()
}

fn sample_clip(w: u32, h: u32) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    (
        blob_frame(w, h, 0.0),
        blob_frame(w, h, 0.12),
        split_frame(w, h),
    )
}

#[test]
fn identical_keyframes_yield_identical_sequence() {
    let (a, b, c) = sample_clip(320, 180);
    let frames = [
        timed(&a, 320, 180, 0),
        timed(&b, 320, 180, 1000),
        timed(&c, 320, 180, 2000),
    ];

    let fp1 = build_from_frames(&frames);
    let fp2 = build_from_frames(&frames);

    assert_eq!(fp1, fp2, "deterministic build");
    assert_eq!(fp1.to_bytes().unwrap(), fp2.to_bytes().unwrap());
}

#[test]
fn build_emits_one_scene_per_frame_with_timestamps() {
    let (a, b, c) = sample_clip(128, 96);
    let frames = [
        timed(&a, 128, 96, 0),
        timed(&b, 128, 96, 1500),
        timed(&c, 128, 96, 4200),
    ];
    let fp = build_from_frames(&frames);
    assert_eq!(fp.scenes.len(), 3);
    assert_eq!(fp.scenes[0].timestamp_ms, 0);
    assert_eq!(fp.scenes[1].timestamp_ms, 1500);
    assert_eq!(fp.scenes[2].timestamp_ms, 4200);
    assert_ne!(fp.scenes[0].phash, fp.scenes[2].phash);
}

#[test]
fn degenerate_frames_are_skipped() {
    let good = blob_frame(160, 90, 0.0);
    let good2 = split_frame(160, 90);
    let empty: Vec<u8> = Vec::new();
    let frames = [
        timed(&good, 160, 90, 0),
        timed(&empty, 0, 0, 500),
        timed(&good2, 160, 90, 1000),
    ];
    let fp = build_from_frames(&frames);
    assert_eq!(fp.scenes.len(), 2);
    assert_eq!(fp.scenes[0].timestamp_ms, 0);
    assert_eq!(fp.scenes[1].timestamp_ms, 1000);
}

#[test]
fn serialization_round_trips_preserving_order() {
    let (a, b, c) = sample_clip(256, 144);
    let frames = [
        timed(&a, 256, 144, 0),
        timed(&b, 256, 144, 2000),
        timed(&c, 256, 144, 5000),
    ];
    let fp = build_from_frames(&frames);
    let bytes = fp.to_bytes().unwrap();
    let decoded = Tier2Fingerprint::from_bytes(&bytes).unwrap();
    assert_eq!(fp, decoded);
    let ts: Vec<u64> = decoded.scenes.iter().map(|s| s.timestamp_ms).collect();
    assert_eq!(ts, vec![0, 2000, 5000]);
}

#[test]
fn serialized_sequence_stays_well_under_20kb() {
    let scenes: Vec<SceneHash> = (0..256u64)
        .map(|i| SceneHash {
            timestamp_ms: i * 1_000_000 + 0x7FFF_FFFF_FFFF_FFFF,
            phash: 0xDEAD_BEEF_F00D_BAAD ^ i,
        })
        .collect();
    let fp = Tier2Fingerprint { scenes };
    let bytes = fp.to_bytes().unwrap();
    assert!(
        bytes.len() < 20 * 1024,
        "tier2 blob must stay <20KB, got {} bytes for 256 scenes",
        bytes.len()
    );
}

#[test]
fn empty_sequence_round_trips() {
    let fp = build_from_frames(&[]);
    assert!(fp.scenes.is_empty());
    let bytes = fp.to_bytes().unwrap();
    assert_eq!(Tier2Fingerprint::from_bytes(&bytes).unwrap(), fp);
}

#[test]
fn temporal_flow_is_consecutive_hamming() {
    let (a, b, c) = sample_clip(200, 120);
    let frames = [
        timed(&a, 200, 120, 0),
        timed(&b, 200, 120, 1000),
        timed(&c, 200, 120, 2000),
    ];
    let fp = build_from_frames(&frames);
    let flow = fp.temporal_flow();
    assert_eq!(flow.len(), 2);
    let h01 = (fp.scenes[0].phash ^ fp.scenes[1].phash).count_ones();
    let h12 = (fp.scenes[1].phash ^ fp.scenes[2].phash).count_ones();
    assert_eq!(flow, vec![h01, h12]);
}

#[test]
fn single_scene_has_empty_flow() {
    let a = blob_frame(64, 64, 0.0);
    let fp = build_from_frames(&[timed(&a, 64, 64, 0)]);
    assert_eq!(fp.scenes.len(), 1);
    assert!(fp.temporal_flow().is_empty());
}

#[test]
fn similar_consecutive_frames_are_pruned() {
    let good = blob_frame(160, 90, 0.0);
    let good2 = split_frame(160, 90);

    let frames_dup = [timed(&good, 160, 90, 0), timed(&good, 160, 90, 1000)];
    let fp_dup = build_from_frames(&frames_dup);
    assert_eq!(fp_dup.scenes.len(), 1);
    assert_eq!(fp_dup.scenes[0].timestamp_ms, 0);

    let frames_diff = [timed(&good, 160, 90, 0), timed(&good2, 160, 90, 1000)];
    let fp_diff = build_from_frames(&frames_diff);
    assert_eq!(fp_diff.scenes.len(), 2);
    assert_eq!(fp_diff.scenes[0].timestamp_ms, 0);
    assert_eq!(fp_diff.scenes[1].timestamp_ms, 1000);
}
