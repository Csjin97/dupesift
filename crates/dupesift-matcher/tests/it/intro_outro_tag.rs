use crate::common;
use common::{flip_low_bits, persisted_edge, splitmix64};
use dupesift_core::types::{Codec, FileId, NormalizedPath, VideoDuration};
use dupesift_db::repo::{FilesRepo, NewFile};
use dupesift_db::{Database, open_in_memory};
use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};
use dupesift_matcher::partial::{
    ClipAlignment, is_intro_outro, partial_clip_params, plan_partial_clips,
    rebuild_partial_clip_groups, rebuild_partial_clip_groups_incremental,
};

const T0: i64 = 1_700_000_000;
const MTIME: i64 = 1_700_000_000_000_000_000;
const GRID_MS: u64 = 2_500;

/// 제품 파라미터는 클립의 50% 미만만 설명하는 공통 인트로·아웃트로 쌍을 태그 전에 거부한다
/// (`partial.rs`의 `min_explained_x1000`, 거부 자체는 `gate2_intro_outro_probe`와 단위 테스트가 검증).
/// 이 파일은 태그 판정·저장·이월 경로를 따로 검증하려고 쌍 판정만 끈다.
fn tag_params() -> dupesift_matcher::partial::AnchorParams {
    partial_clip_params().with_min_explained(0)
}

fn scene(ts: u64, phash: u64) -> SceneHash {
    SceneHash {
        timestamp_ms: ts,
        phash,
    }
}

fn unrelated_seq(seed: u64, n: usize) -> Vec<SceneHash> {
    let mut state = seed;
    (0..n)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut state) | 1))
        .collect()
}

fn dur_ms(n: usize) -> u64 {
    (n as u64) * GRID_MS
}

fn seed_file_with_duration(db: &Database, path: &str, dur_ms: u64) -> FileId {
    let new_file = NewFile {
        path: NormalizedPath::new(path),
        size_bytes: 1024,
        mtime_ns: MTIME,
        codec: Some(Codec::H264),
        duration: Some(VideoDuration::from_millis(dur_ms)),
        first_seen_at: T0,
        last_seen_at: T0,
        ..Default::default()
    };
    FilesRepo::new(db.conn())
        .insert(&new_file)
        .expect("insert file")
}

fn seed_file_no_duration(db: &Database, path: &str) -> FileId {
    let new_file = NewFile {
        path: NormalizedPath::new(path),
        size_bytes: 1024,
        mtime_ns: MTIME,
        codec: Some(Codec::H264),
        duration: None,
        first_seen_at: T0,
        last_seen_at: T0,
        ..Default::default()
    };
    FilesRepo::new(db.conn())
        .insert(&new_file)
        .expect("insert file")
}

fn shared_intro_pair(
    seed_shared: u64,
    seed_a: u64,
    seed_b: u64,
    k: usize,
    a_len: usize,
    b_len: usize,
) -> (Tier2Fingerprint, Tier2Fingerprint) {
    let mut state_shared = seed_shared;
    let shared: Vec<u64> = (0..k).map(|_| splitmix64(&mut state_shared) | 1).collect();
    let mut state_a = seed_a;
    let mut a_scenes: Vec<SceneHash> = (0..k)
        .map(|i| scene(i as u64 * GRID_MS, shared[i]))
        .collect();
    a_scenes.extend((k..a_len).map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut state_a) | 1)));
    let mut state_b = seed_b;
    let mut b_scenes: Vec<SceneHash> = (0..k)
        .map(|i| scene(i as u64 * GRID_MS, shared[i]))
        .collect();
    b_scenes.extend((k..b_len).map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut state_b) | 1)));
    (
        Tier2Fingerprint { scenes: a_scenes },
        Tier2Fingerprint { scenes: b_scenes },
    )
}

fn shared_outro_pair(
    seed_shared: u64,
    seed_a: u64,
    seed_b: u64,
    k: usize,
    a_len: usize,
    b_len: usize,
) -> (Tier2Fingerprint, Tier2Fingerprint) {
    let mut state_shared = seed_shared;
    let shared: Vec<u64> = (0..k).map(|_| splitmix64(&mut state_shared) | 1).collect();
    let mut state_a = seed_a;
    let mut a_scenes: Vec<SceneHash> = (0..(a_len - k))
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut state_a) | 1))
        .collect();
    a_scenes.extend((0..k).map(|i| scene((a_len - k + i) as u64 * GRID_MS, shared[i])));
    let mut state_b = seed_b;
    let mut b_scenes: Vec<SceneHash> = (0..(b_len - k))
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut state_b) | 1))
        .collect();
    b_scenes.extend((0..k).map(|i| scene((b_len - k + i) as u64 * GRID_MS, shared[i])));
    (
        Tier2Fingerprint { scenes: a_scenes },
        Tier2Fingerprint { scenes: b_scenes },
    )
}

fn group7_reframe(
    seed_shared: u64,
    seed_clip_body: u64,
    seed_source_body: u64,
    clip_len: usize,
    source_len: usize,
    aligned_at: usize,
    source_offset: usize,
) -> (Tier2Fingerprint, Tier2Fingerprint) {
    let mut state_shared = seed_shared;
    let shared: [u64; 3] = [
        splitmix64(&mut state_shared) | 1,
        splitmix64(&mut state_shared) | 1,
        splitmix64(&mut state_shared) | 1,
    ];
    let mut state_clip = seed_clip_body;
    let mut clip_scenes: Vec<SceneHash> = (0..clip_len)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut state_clip) | 1))
        .collect();
    for (i, &h) in shared.iter().enumerate() {
        clip_scenes[aligned_at + i] = scene((aligned_at + i) as u64 * GRID_MS, h);
    }
    let mut state_src = seed_source_body;
    let mut src_scenes: Vec<SceneHash> = (0..source_len)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut state_src) | 1))
        .collect();
    for (i, &h) in shared.iter().enumerate() {
        src_scenes[source_offset + i] = scene((source_offset + i) as u64 * GRID_MS, h);
    }
    (
        Tier2Fingerprint {
            scenes: clip_scenes,
        },
        Tier2Fingerprint { scenes: src_scenes },
    )
}

fn clip_embedded_at(
    source: &Tier2Fingerprint,
    at: usize,
    len: usize,
    perturb: u32,
) -> Tier2Fingerprint {
    let scenes = source.scenes[at..at + len]
        .iter()
        .enumerate()
        .map(|(i, s)| scene(i as u64 * GRID_MS, flip_low_bits(s.phash, perturb)))
        .collect();
    Tier2Fingerprint { scenes }
}

/// The pair's representative alignment and the share of the clip its alignments explain.
fn verified_alignment(
    corpus: Vec<(FileId, Tier2Fingerprint)>,
    clip: FileId,
    source: FileId,
) -> (ClipAlignment, u32) {
    let plan = plan_partial_clips(corpus, tag_params());
    let m = plan
        .matches
        .into_iter()
        .find(|m| m.clip == clip && m.alignment.source == source)
        .unwrap_or_else(|| panic!("no verified alignment for clip⊂source pair"));
    (m.alignment, m.explained_x1000)
}

#[test]
fn shared_intro_pair_is_tagged() {
    let (fp_source, fp_clip) = shared_intro_pair(0xA000_0001, 0xA100_0001, 0xA200_0001, 3, 400, 24);
    let clip = FileId(2);
    let source = FileId(1);
    let corpus = vec![(source, fp_source), (clip, fp_clip)];
    let (alignment, explained) = verified_alignment(corpus, clip, source);
    assert!(
        alignment.clip_scenes > 0,
        "must be a real, non-legacy match"
    );
    assert!(
        is_intro_outro(&alignment, explained, Some(dur_ms(24)), Some(dur_ms(400))),
        "a shared stock intro (short span, head/head) must be tagged"
    );
}

#[test]
fn shared_outro_pair_is_tagged() {
    let (fp_source, fp_clip) = shared_outro_pair(0xB000_0001, 0xB100_0001, 0xB200_0001, 3, 400, 24);
    let clip = FileId(2);
    let source = FileId(1);
    let corpus = vec![(source, fp_source), (clip, fp_clip)];
    let (alignment, explained) = verified_alignment(corpus, clip, source);
    assert!(
        is_intro_outro(&alignment, explained, Some(dur_ms(24)), Some(dur_ms(400))),
        "a shared stock outro (short span, tail/tail) must be tagged"
    );
}

#[test]
fn group7_reframe_mid_source_is_not_tagged() {
    let (fp_clip, fp_source) =
        group7_reframe(0xF000_0001, 0xF100_0001, 0xF200_0001, 46, 300, 2, 150);
    let clip = FileId(2);
    let source = FileId(1);
    let corpus = vec![(source, fp_source), (clip, fp_clip)];
    let (alignment, explained) = verified_alignment(corpus, clip, source);
    assert!(
        !is_intro_outro(&alignment, explained, Some(dur_ms(46)), Some(dur_ms(300))),
        "group #7 low-coverage reframe (source-mid) must NOT be tagged — recall-critical"
    );
}

#[test]
fn group7_reframe_dispersed_source_tail_is_not_tagged() {
    let clip_len = 46;
    let source_len = 300;
    let mut state = 0xF300_0001u64;
    let shared: [u64; 3] = [
        splitmix64(&mut state) | 1,
        splitmix64(&mut state) | 1,
        splitmix64(&mut state) | 1,
    ];
    let mut state_clip = 0xF400_0001u64;
    let mut clip_scenes: Vec<SceneHash> = (0..clip_len)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut state_clip) | 1))
        .collect();
    let dispersed_at = [2usize, 23, 43];
    let offset_d = 255usize;
    for (i, &at) in dispersed_at.iter().enumerate() {
        clip_scenes[at] = scene(at as u64 * GRID_MS, shared[i]);
    }
    let mut state_src = 0xF500_0001u64;
    let mut src_scenes: Vec<SceneHash> = (0..source_len)
        .map(|i| scene(i as u64 * GRID_MS, splitmix64(&mut state_src) | 1))
        .collect();
    for (i, &at) in dispersed_at.iter().enumerate() {
        let src_at = at + offset_d;
        src_scenes[src_at] = scene(src_at as u64 * GRID_MS, shared[i]);
    }
    let clip = FileId(2);
    let source = FileId(1);
    let corpus = vec![
        (source, Tier2Fingerprint { scenes: src_scenes }),
        (
            clip,
            Tier2Fingerprint {
                scenes: clip_scenes,
            },
        ),
    ];
    let (alignment, explained) = verified_alignment(corpus, clip, source);
    assert!(
        !is_intro_outro(
            &alignment,
            explained,
            Some(dur_ms(clip_len)),
            Some(dur_ms(source_len))
        ),
        "dispersed low-coverage reframe must NOT be tagged"
    );
}

#[test]
fn short_clip_matched_whole_at_source_head_is_not_tagged() {
    let source = Tier2Fingerprint {
        scenes: unrelated_seq(0xE000_0001, 300),
    };
    let clip_len = 24;
    let clip_fp = clip_embedded_at(&source, 4, clip_len, 3);
    let clip = FileId(2);
    let src_id = FileId(1);
    let corpus = vec![(src_id, source), (clip, clip_fp)];
    let (alignment, explained) = verified_alignment(corpus, clip, src_id);
    assert!(
        !is_intro_outro(
            &alignment,
            explained,
            Some(dur_ms(clip_len)),
            Some(dur_ms(300))
        ),
        "a short clip matched almost entirely (span ~100% of ITS OWN duration) \
         must not be tagged even though its position is head/head"
    );
}

#[test]
fn both_heads_adversarial_case_is_tagged_accepted_tradeoff() {
    let (fp_clip, fp_source) = group7_reframe(0xF600_0001, 0xF700_0001, 0xF800_0001, 46, 300, 1, 3);
    let clip = FileId(2);
    let source = FileId(1);
    let corpus = vec![(source, fp_source), (clip, fp_clip)];
    let (alignment, explained) = verified_alignment(corpus, clip, source);
    assert!(
        is_intro_outro(&alignment, explained, Some(dur_ms(46)), Some(dur_ms(300))),
        "both-heads adversarial case is tagged — accepted trade-off, see ADR-2"
    );
}

#[test]
fn legacy_zero_clip_scenes_is_never_tagged() {
    let alignment = ClipAlignment {
        source: FileId(1),
        source_offset: 0,
        matched_scenes: 0,
        clip_scenes: 0,
        coverage_x1000: 700,
        start_ms: 0,
        end_ms: 0,
        clip_start_ms: 0,
        clip_end_ms: 0,
        clip_max_gap_ms: 0,
        clip_dense_ms: 0,
    };
    assert!(!is_intro_outro(&alignment, 0, Some(60_000), Some(600_000)));
}

#[test]
fn unknown_duration_is_never_tagged() {
    let (fp_source, fp_clip) = shared_intro_pair(0xA000_0001, 0xA100_0001, 0xA200_0001, 3, 400, 24);
    let clip = FileId(2);
    let source = FileId(1);
    let corpus = vec![(source, fp_source), (clip, fp_clip)];
    let (alignment, explained) = verified_alignment(corpus, clip, source);
    assert!(
        !is_intro_outro(&alignment, explained, None, Some(dur_ms(400))),
        "unknown clip duration must yield untagged, not a guess"
    );
    assert!(
        !is_intro_outro(&alignment, explained, Some(dur_ms(24)), None),
        "unknown source duration must yield untagged, not a guess"
    );
}

fn seed_shared_intro_corpus(db: &Database) -> (FileId, FileId) {
    let (fp_source, fp_clip) = shared_intro_pair(0xA000_0001, 0xA100_0001, 0xA200_0001, 3, 400, 24);
    let source_id = seed_file_with_duration(db, "/tag/source.mp4", dur_ms(400));
    let clip_id = seed_file_with_duration(db, "/tag/clip.mp4", dur_ms(24));
    upsert_tier2(db, source_id, &fp_source);
    upsert_tier2(db, clip_id, &fp_clip);
    (clip_id, source_id)
}

fn upsert_tier2(db: &Database, file_id: FileId, fp: &Tier2Fingerprint) {
    use dupesift_db::repo::{Fingerprint, FingerprintsRepo};
    use dupesift_fingerprint::format::{self, FORMAT_VERSION};
    use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};

    let t1 = Tier1Fingerprint {
        duration_ms: 60_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash: fp.scenes.first().map_or(0, |s| s.phash),
    };
    let tier2_blob = format::encode_tier2(fp).expect("encode tier2");
    let tier1_blob = format::encode_tier1_with_crops(&t1, None).expect("encode tier1");
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id,
            tier1_global: tier1_blob,
            tier2_temporal: Some(tier2_blob),
            format_version: u32::from(FORMAT_VERSION),
            created_at: T0,
        })
        .expect("upsert fingerprint");
}

#[test]
fn full_rebuild_persists_tag_and_counts_it() {
    let mut db = open_in_memory().expect("open in-memory db");
    let (clip_id, source_id) = seed_shared_intro_corpus(&db);

    let outcome = rebuild_partial_clip_groups(&mut db, tag_params(), T0).expect("full rebuild");
    assert_eq!(
        outcome.groups_created, 1,
        "the match is created, not dropped"
    );
    assert_eq!(outcome.tagged_intro_outro, 1, "the one match is tagged");

    let edge = persisted_edge(&db, clip_id, source_id);
    assert!(edge.intro_outro, "persisted edge carries the tag");
    assert!(
        edge.partial_span.is_some_and(|s| s.clip_scenes > 0),
        "span still persisted (additive)"
    );
}

#[test]
fn incremental_rebuild_persists_tag_on_first_discovery() {
    let mut db = open_in_memory().expect("open in-memory db");
    let (clip_id, source_id) = seed_shared_intro_corpus(&db);
    let changed: std::collections::BTreeSet<FileId> = [clip_id, source_id].into_iter().collect();

    let outcome = rebuild_partial_clip_groups_incremental(&mut db, tag_params(), T0, &changed)
        .expect("incremental rebuild");
    assert_eq!(outcome.groups_created, 1);
    assert_eq!(outcome.tagged_intro_outro, 1);
    assert!(persisted_edge(&db, clip_id, source_id).intro_outro);
}

#[test]
fn incremental_carry_forward_preserves_the_tag() {
    let mut db = open_in_memory().expect("open in-memory db");
    let (clip_id, source_id) = seed_shared_intro_corpus(&db);
    let all_changed: std::collections::BTreeSet<FileId> =
        [clip_id, source_id].into_iter().collect();
    rebuild_partial_clip_groups_incremental(&mut db, tag_params(), T0, &all_changed)
        .expect("cold incremental rebuild");
    assert!(
        persisted_edge(&db, clip_id, source_id).intro_outro,
        "tagged on first discovery"
    );

    let extra_id = seed_file_with_duration(&db, "/tag/extra.mp4", dur_ms(50));
    upsert_tier2(
        &db,
        extra_id,
        &Tier2Fingerprint {
            scenes: unrelated_seq(0xCCCC_0001, 50),
        },
    );
    let delta: std::collections::BTreeSet<FileId> = [extra_id].into_iter().collect();
    let outcome = rebuild_partial_clip_groups_incremental(&mut db, tag_params(), T0 + 1, &delta)
        .expect("delta incremental rebuild");
    assert_eq!(
        outcome.groups_created, 1,
        "the carried match is still written"
    );
    assert!(
        persisted_edge(&db, clip_id, source_id).intro_outro,
        "carry-forward must preserve the tag, not reset it"
    );
}

/// Seeds `clip` and `source` with durations ending one grid step after their last scene and runs the
/// product rebuild.
fn product_rebuild_tag(clip_fp: &Tier2Fingerprint, source_fp: &Tier2Fingerprint) -> Option<bool> {
    let dur = |fp: &Tier2Fingerprint| fp.scenes.last().map_or(0, |s| s.timestamp_ms + GRID_MS);
    let mut db = open_in_memory().expect("open in-memory db");
    let source_id = seed_file_with_duration(&db, "/tag/p_source.mp4", dur(source_fp));
    let clip_id = seed_file_with_duration(&db, "/tag/p_clip.mp4", dur(clip_fp));
    upsert_tier2(&db, source_id, source_fp);
    upsert_tier2(&db, clip_id, clip_fp);
    rebuild_partial_clip_groups(&mut db, partial_clip_params(), T0).expect("full rebuild");
    let edges = dupesift_db::repo::SimilarityEdgesRepo::new(db.conn())
        .list_by_trust(dupesift_db::repo::TrustLevel::Possible)
        .expect("edges");
    edges
        .iter()
        .find(|e| {
            (e.file_a, e.file_b) == (clip_id, source_id)
                || (e.file_a, e.file_b) == (source_id, clip_id)
        })
        .map(|e| e.intro_outro)
}

/// A real copy behind a long static lead-in (`bars_pad` in the normal corpus): 60 s of colour bars
/// then 20 s of the source's opening. Acceptance strips the filler and finds the clip fully explained,
/// so the tag must not measure the same match against the padded length and call it an intro.
#[test]
fn padded_copy_accepted_by_product_params_is_not_tagged() {
    let source = Tier2Fingerprint {
        scenes: unrelated_seq(0xD000_0001, 300),
    };
    // Scene detection stores the static bars as one scene lasting 60 s.
    let mut scenes = vec![scene(0, 0xBA55_BA55_BA55_BA55)];
    scenes.extend(
        source.scenes[4..14]
            .iter()
            .enumerate()
            .map(|(i, s)| scene(60_000 + i as u64 * GRID_MS, flip_low_bits(s.phash, 2))),
    );
    let clip = Tier2Fingerprint { scenes };
    assert_eq!(
        product_rebuild_tag(&clip, &source),
        Some(false),
        "the padded copy is matched and must stay visible"
    );
}

/// A highlight reel of three separate source segments (`concat_highlight`): acceptance explains the
/// clip by the union of the three alignments, so the tag must not judge only the best one.
#[test]
fn highlight_of_three_segments_is_not_tagged() {
    let source = Tier2Fingerprint {
        scenes: unrelated_seq(0xD100_0001, 300),
    };
    let mut scenes = Vec::new();
    for &at in &[4usize, 120, 220] {
        let base = scenes.len();
        scenes.extend(
            source.scenes[at..at + 8]
                .iter()
                .enumerate()
                .map(|(i, s)| scene((base + i) as u64 * GRID_MS, flip_low_bits(s.phash, 2))),
        );
    }
    let clip = Tier2Fingerprint { scenes };
    assert_eq!(
        product_rebuild_tag(&clip, &source),
        Some(false),
        "the highlight is matched and must stay visible"
    );
}

/// Three episodes: the same 60 s opening, then different bodies.
fn seed_series_opening(db: &Database) -> Vec<FileId> {
    let opening = unrelated_seq(0xE000_0001, 24);
    [
        (0xE100_0001u64, 24usize),
        (0xE200_0001, 36),
        (0xE300_0001, 60),
    ]
    .iter()
    .enumerate()
    .map(|(i, &(seed, body))| {
        let mut scenes = opening.clone();
        scenes.extend(
            unrelated_seq(seed, body)
                .into_iter()
                .map(|s| scene(s.timestamp_ms + dur_ms(24), s.phash)),
        );
        let id = seed_file_with_duration(db, &format!("/series/ep{i}.mp4"), dur_ms(24 + body));
        upsert_tier2(db, id, &Tier2Fingerprint { scenes });
        id
    })
    .collect()
}

#[test]
fn repeated_titles_are_suppressed_until_a_family_disappears() {
    use dupesift_matcher::partial::durable::{
        PartialClipIndex, rebuild_partial_clip_groups_durable,
    };
    let mut db = open_in_memory().unwrap();
    let episodes = seed_series_opening(&db);
    let mut index = PartialClipIndex::new(partial_clip_params());
    let rebuild = |index: &mut PartialClipIndex, db: &mut Database, changed| {
        rebuild_partial_clip_groups_durable(index, db, T0, &changed).unwrap()
    };
    assert_eq!(
        rebuild(&mut index, &mut db, std::collections::BTreeSet::new()).groups_created,
        0
    );
    db.conn()
        .execute("UPDATE files SET deleted_at=1 WHERE id=?1", [episodes[2].0])
        .unwrap();
    let mut resumed = PartialClipIndex::new(partial_clip_params());
    assert_eq!(
        rebuild(&mut resumed, &mut db, [episodes[2]].into()).groups_created,
        1
    );
}

#[test]
fn shared_series_opening_is_tagged_through_full_rebuild() {
    let mut db = open_in_memory().expect("open in-memory db");
    let eps = seed_series_opening(&db);
    let outcome = rebuild_partial_clip_groups(&mut db, tag_params(), T0).expect("full rebuild");
    assert_eq!(outcome.groups_created, 3);
    assert_eq!(
        outcome.tagged_intro_outro, 3,
        "every episode pair shares only the opening"
    );
    assert!(persisted_edge(&db, eps[0], eps[1]).intro_outro);
}

/// The durable index drops scenes after a cold build; the write must still read them for the
/// continuation check (it once saw none and judged every opening a single family).
#[test]
fn shared_series_opening_is_tagged_through_durable_cold_build() {
    use dupesift_matcher::partial::durable::{
        PartialClipIndex, rebuild_partial_clip_groups_durable,
    };

    let mut db = open_in_memory().expect("open in-memory db");
    seed_series_opening(&db);
    let mut index = PartialClipIndex::new(tag_params());
    let changed = std::collections::BTreeSet::new();
    let outcome = rebuild_partial_clip_groups_durable(&mut index, &mut db, T0, &changed)
        .expect("durable rebuild");
    assert_eq!(outcome.groups_created, 3);
    assert_eq!(outcome.tagged_intro_outro, 3);
}

/// Three episodes sharing a 24-scene opening; episodes 0 and 1 also share a 16-scene clip in the
/// middle of their bodies.
fn seed_series_opening_with_shared_clip(db: &Database) -> Vec<FileId> {
    let opening = unrelated_seq(0xE000_0001, 24);
    let clip = unrelated_seq(0xE400_0001, 16);
    [
        (0xE100_0001u64, 30usize, true),
        (0xE200_0001, 36, true),
        (0xE300_0001, 60, false),
    ]
    .iter()
    .enumerate()
    .map(|(i, &(seed, half, with_clip))| {
        let body = unrelated_seq(seed, 2 * half);
        let mut hashes: Vec<u64> = opening.iter().map(|s| s.phash).collect();
        hashes.extend(body[..half].iter().map(|s| s.phash));
        if with_clip {
            hashes.extend(clip.iter().map(|s| s.phash));
        }
        hashes.extend(body[half..].iter().map(|s| s.phash));
        let scenes: Vec<SceneHash> = hashes
            .iter()
            .enumerate()
            .map(|(k, &h)| scene(k as u64 * GRID_MS, h))
            .collect();
        let id =
            seed_file_with_duration(db, &format!("/series/clip_ep{i}.mp4"), dur_ms(scenes.len()));
        upsert_tier2(db, id, &Tier2Fingerprint { scenes });
        id
    })
    .collect()
}

/// With the opening masked, the pair that also shares a clip is matched on the clip and shown; the
/// pairs that share only the opening keep it, hidden.
fn assert_shared_clip_survives_the_opening(db: &Database, eps: &[FileId], tagged: usize) {
    assert_eq!(tagged, 2, "only the opening-only pairs stay tagged");
    let edge = persisted_edge(db, eps[0], eps[1]);
    assert!(!edge.intro_outro);
    let span = edge.partial_span.expect("partial span");
    // The clip sits at scenes 54..70 of episode 0 (the shorter file, so the clip side).
    assert!(
        span.clip_start_ms >= dur_ms(52) && span.clip_end_ms <= dur_ms(72),
        "stored match is the shared clip: {span:?}"
    );
    assert!(persisted_edge(db, eps[0], eps[2]).intro_outro);
}

#[test]
fn pair_sharing_a_clip_beyond_the_opening_is_matched_on_it_through_full_rebuild() {
    let mut db = open_in_memory().expect("open in-memory db");
    let eps = seed_series_opening_with_shared_clip(&db);
    let outcome = rebuild_partial_clip_groups(&mut db, tag_params(), T0).expect("full rebuild");
    assert_eq!(outcome.groups_created, 3);
    assert_shared_clip_survives_the_opening(&db, &eps, outcome.tagged_intro_outro);
}

#[test]
fn pair_sharing_a_clip_beyond_the_opening_is_matched_on_it_through_durable_cold_build() {
    use dupesift_matcher::partial::durable::{
        PartialClipIndex, rebuild_partial_clip_groups_durable,
    };

    let mut db = open_in_memory().expect("open in-memory db");
    let eps = seed_series_opening_with_shared_clip(&db);
    let mut index = PartialClipIndex::new(tag_params());
    let changed = std::collections::BTreeSet::new();
    let outcome = rebuild_partial_clip_groups_durable(&mut index, &mut db, T0, &changed)
        .expect("durable rebuild");
    assert_eq!(outcome.groups_created, 3);
    assert_shared_clip_survives_the_opening(&db, &eps, outcome.tagged_intro_outro);

    // The stored clip span differs from the in-memory opening match; a write with nothing changed
    // must see the same resolved result and leave the edges alone.
    let again = rebuild_partial_clip_groups_durable(&mut index, &mut db, T0, &changed)
        .expect("durable rewrite");
    assert_eq!(again.groups_created, 0);
    assert_shared_clip_survives_the_opening(&db, &eps, 2);
}

#[test]
fn legacy_duration_unknown_file_is_not_tagged_through_full_rebuild() {
    let mut db = open_in_memory().expect("open in-memory db");
    let (fp_source, fp_clip) = shared_intro_pair(0xA000_0001, 0xA100_0001, 0xA200_0001, 3, 400, 24);
    let source_id = seed_file_no_duration(&db, "/tag/nodur_source.mp4");
    let clip_id = seed_file_no_duration(&db, "/tag/nodur_clip.mp4");
    upsert_tier2(&db, source_id, &fp_source);
    upsert_tier2(&db, clip_id, &fp_clip);

    let outcome = rebuild_partial_clip_groups(&mut db, tag_params(), T0).expect("full rebuild");
    assert_eq!(
        outcome.groups_created, 1,
        "match still created — additive only"
    );
    assert_eq!(
        outcome.tagged_intro_outro, 0,
        "duration-unknown pair is not tagged"
    );
    assert!(!persisted_edge(&db, clip_id, source_id).intro_outro);
}
