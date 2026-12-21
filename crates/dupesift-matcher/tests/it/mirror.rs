use std::collections::BTreeSet;

use crate::common::{FileSeed, members_snapshot, splitmix64};
use dupesift_core::types::{Codec, FileId};
use dupesift_db::repo::{Fingerprint, FingerprintsRepo, TrustLevel};
use dupesift_db::{Database, open_in_memory};
use dupesift_fingerprint::format;
use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
use dupesift_fingerprint::{GrayFrame, Tier1Builder, Tier2Builder};
use dupesift_matcher::near::{LshParams, rebuild_near_duplicate_groups_incremental};
use dupesift_matcher::partial::durable::{
    BlobSource, PartialClipIndex, rebuild_partial_clip_groups_durable,
};
use dupesift_matcher::partial::partial_clip_params;
use dupesift_matcher::whole::{WholeFileParams, rebuild_whole_file_groups_incremental};

fn frames() -> Vec<Vec<u8>> {
    let mut state = 121;
    (0..40)
        .map(|_| {
            (0..48 * 32)
                .map(|_| (splitmix64(&mut state) & 255) as u8)
                .collect()
        })
        .collect()
}

fn insert_frames(db: &Database, path: &str, frames: &[Vec<u8>]) -> FileId {
    let mut global = Tier1Builder::new();
    let mut scenes = Tier2Builder::new();
    for (i, pixels) in frames.iter().enumerate() {
        let frame = GrayFrame {
            width: 48,
            height: 32,
            pixels,
        };
        let hash = global.push_and_analyze(&frame).unwrap().0;
        let crop = global.push_crops(&frame).unwrap();
        let mirror = global.push_mirrors(&frame).unwrap();
        scenes.push_phash_with_views(i as u64 * 5000, hash, crop, mirror);
    }
    let crops = global.crop_phashes();
    let mirrors = global.mirror_phashes();
    let tier1 = Tier1Fingerprint {
        duration_ms: frames.len() as u64 * 5000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash: global.finish(),
    };
    let (tier2, scene_crops, scene_mirrors) = scenes.finish_with_views();
    let first = format::encode_tier1_with_views(&tier1, crops, mirrors).unwrap();
    let second = format::encode_tier2_with_views(&tier2, &scene_crops, &scene_mirrors)
        .unwrap()
        .0;
    let id = FileSeed::new(path)
        .h264()
        .duration_ms(tier1.duration_ms)
        .insert(db);
    let repo = FingerprintsRepo::new(db.conn());
    repo.upsert(&Fingerprint {
        file_id: id,
        tier1_global: first,
        tier2_temporal: Some(second.clone()),
        format_version: u32::from(format::FORMAT_VERSION),
        created_at: 1,
    })
    .unwrap();
    repo.set_partial(id, &second).unwrap();
    id
}

fn insert(db: &Database, path: &str, frames: &[Vec<u8>], reflected: bool) -> FileId {
    let prepared: Vec<Vec<u8>> = frames
        .iter()
        .map(|pixels| {
            if reflected {
                pixels
                    .chunks_exact(48)
                    .flat_map(|row| row.iter().rev().copied())
                    .collect()
            } else {
                pixels.clone()
            }
        })
        .collect();
    insert_frames(db, path, &prepared)
}

#[test]
fn mirrored_pixels_match_near_whole_and_partial() {
    let pixels = frames();
    for incremental in [false, true] {
        for mirror_first in [false, true] {
            let mut db = open_in_memory().unwrap();
            let a = insert(&db, "/synthetic/a.mp4", &pixels, mirror_first);
            let mut partial =
                PartialClipIndex::new_with_source(partial_clip_params(), BlobSource::Partial);
            if incremental {
                rebuild_partial_clip_groups_durable(&mut partial, &mut db, 1, &BTreeSet::from([a]))
                    .unwrap();
                rebuild_near_duplicate_groups_incremental(
                    &mut db,
                    LshParams::default(),
                    1,
                    &BTreeSet::from([a]),
                )
                .unwrap();
                rebuild_whole_file_groups_incremental(
                    &mut db,
                    WholeFileParams::default(),
                    1,
                    &BTreeSet::from([a]),
                )
                .unwrap();
            }
            let b = insert(&db, "/synthetic/b.mp4", &pixels, !mirror_first);
            let changed = if incremental {
                BTreeSet::from([b])
            } else {
                BTreeSet::from([a, b])
            };
            rebuild_near_duplicate_groups_incremental(&mut db, LshParams::default(), 2, &changed)
                .unwrap();
            assert_eq!(
                members_snapshot(&db, TrustLevel::VeryLikely, 100),
                vec![vec![a.0, b.0]]
            );
            // Test whole independently: transitive near groups intentionally suppress its output.
            db.conn()
                .execute("DELETE FROM duplicate_groups", [])
                .unwrap();
            rebuild_whole_file_groups_incremental(&mut db, WholeFileParams::default(), 2, &changed)
                .unwrap();
            assert_eq!(
                members_snapshot(&db, TrustLevel::VeryLikely, 100),
                vec![vec![a.0, b.0]]
            );
            let clip = insert(&db, "/synthetic/clip.mp4", &pixels[10..22], true);
            let mut partial_changed = changed.clone();
            partial_changed.insert(clip);
            rebuild_partial_clip_groups_durable(&mut partial, &mut db, 3, &partial_changed)
                .unwrap();
            assert!(
                partial
                    .matches()
                    .iter()
                    .any(|m| m.clip == clip && m.alignment.source == a)
            );
            assert!(
                partial
                    .matches()
                    .iter()
                    .any(|m| m.clip == clip && m.alignment.source == b)
            );
        }
    }
}

#[test]
fn mirrored_nonoverlapping_sequences_do_not_match() {
    let pixels = frames();
    let mut db = open_in_memory().unwrap();
    let a = insert(&db, "/synthetic/early.mp4", &pixels[..20], false);
    let b = insert(&db, "/synthetic/late.mp4", &pixels[25..], true);
    let changed = BTreeSet::from([a, b]);
    rebuild_near_duplicate_groups_incremental(&mut db, LshParams::default(), 1, &changed).unwrap();
    rebuild_whole_file_groups_incremental(&mut db, WholeFileParams::default(), 1, &changed)
        .unwrap();
    let mut partial = PartialClipIndex::new_with_source(partial_clip_params(), BlobSource::Partial);
    rebuild_partial_clip_groups_durable(&mut partial, &mut db, 1, &changed).unwrap();
    assert!(members_snapshot(&db, TrustLevel::VeryLikely, 100).is_empty());
    assert!(partial.matches().is_empty());
}

#[test]
fn orientation_union_split_does_not_satisfy_min_matched() {
    let all_frames = frames();
    let mut db = open_in_memory().unwrap();
    // Source video with 10 scenes (0..10)
    let source = insert(&db, "/synthetic/source.mp4", &all_frames[..10], false);

    // Clip with 4 scenes:
    // First 2 scenes are normal copies of source scenes 2 and 3.
    // Next 2 scenes are horizontally mirrored copies of source scenes 6 and 7.
    let clip_frames = vec![
        all_frames[2].clone(),
        all_frames[3].clone(),
        all_frames[6]
            .chunks_exact(48)
            .flat_map(|row| row.iter().rev().copied())
            .collect(),
        all_frames[7]
            .chunks_exact(48)
            .flat_map(|row| row.iter().rev().copied())
            .collect(),
    ];

    let clip = insert_frames(&db, "/synthetic/mixed_clip.mp4", &clip_frames);
    let changed = BTreeSet::from([source, clip]);

    let mut partial = PartialClipIndex::new_with_source(partial_clip_params(), BlobSource::Partial);
    rebuild_partial_clip_groups_durable(&mut partial, &mut db, 1, &changed).unwrap();

    // With min_matched = 3, neither the normal orientation (2 matches) nor the mirror
    // orientation (2 matches) reaches the 3-scene threshold. If the matcher pooled
    // orientations, 2 + 2 = 4 matches would have triggered a false positive match.
    assert!(
        partial.matches().is_empty(),
        "mixed-orientation scenes must not union to meet min_matched requirement: {:?}",
        partial.matches()
    );
}
