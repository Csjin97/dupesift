//! 같은 최종 라이브러리를 서로 다른 이력(한 번에, 하나씩, 순서 바꿈, 배치, 지문 제거 후 재추가, 무관한 파일
//! 증가, 많은 사본)으로 만들었을 때 부분 클립 관계가 처음 전체 검사와 같은지 본다. 매칭 구조를 바꿀 때의
//! 기준선이다(plan.md "원칙"). 파일 행은 미리 모두 만들어 ID를 고정하고, "더하기"는 지문을 붙이는 것이다.
use crate::common;
use common::{FileSeed, clip_of, flip_low_bits, source_embedding, source_seq};
use std::collections::BTreeSet;

use dupesift_core::types::{Codec, FileId};
use dupesift_db::repo::{DuplicateGroupsRepo, Fingerprint, FingerprintsRepo, TrustLevel};
use dupesift_db::{Database, open_in_memory};
use dupesift_fingerprint::format::{self, FORMAT_VERSION};
use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};
use dupesift_matcher::partial::AnchorParams;
use dupesift_matcher::partial::durable::{PartialClipIndex, rebuild_partial_clip_groups_durable};

const T0: i64 = 1_700_000_000;

fn set_tier2(db: &Database, file_id: FileId, tier2: Option<&Tier2Fingerprint>) {
    let global_phash = tier2.and_then(|t| t.scenes.first()).map_or(0, |s| s.phash);
    let t1 = Tier1Fingerprint {
        duration_ms: 60_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash,
    };
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id,
            tier1_global: format::encode_tier1_with_crops(&t1, None).expect("encode tier1"),
            tier2_temporal: tier2.map(|t| format::encode_tier2(t).expect("encode tier2")),
            format_version: u32::from(FORMAT_VERSION),
            created_at: T0,
        })
        .expect("upsert fingerprint");
}

/// 파일 행만 만든다(지문 없음). 반환 순서가 곧 ID 순서다.
fn insert_rows(db: &Database, n: usize) -> Vec<FileId> {
    (0..n)
        .map(|i| {
            FileSeed::new(&format!("/v/history-{i:03}.mp4"))
                .h264()
                .insert(db)
        })
        .collect()
}

/// 원본 셋, 클립·크롭 없는 짧은 조각, 다른 영상에 끼워 넣은 클립, 약하게 바뀐 사본, 무관한 영상.
fn corpus() -> Vec<Tier2Fingerprint> {
    let a = source_seq(0xA1, 40);
    let b = source_seq(0xB2, 40);
    let c = source_seq(0xC3, 30);
    let clip_a = clip_of(&a, 8, 8, 2);
    let clip_b = clip_of(&b, 20, 10, 3);
    let embedded = source_embedding(0xE5, 40, 15, &clip_of(&c, 5, 8, 1));
    let near_a = Tier2Fingerprint {
        scenes: a
            .scenes
            .iter()
            .map(|s| SceneHash {
                timestamp_ms: s.timestamp_ms,
                phash: flip_low_bits(s.phash, 2),
            })
            .collect(),
    };
    let unrelated = source_seq(0xF6, 35);
    vec![a, b, c, clip_a, clip_b, embedded, near_a, unrelated]
}

fn relations(db: &Database) -> Vec<Vec<i64>> {
    let mut out: Vec<Vec<i64>> = DuplicateGroupsRepo::new(db.conn())
        .list_all_with_members()
        .expect("groups")
        .into_iter()
        .filter(|(g, _)| g.trust_level == TrustLevel::Possible)
        .map(|(_, members)| {
            let mut ids: Vec<i64> = members.into_iter().map(|f| f.0).collect();
            ids.sort_unstable();
            ids
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

struct Library {
    db: Database,
    ids: Vec<FileId>,
    index: PartialClipIndex,
}

impl Library {
    fn new(n: usize) -> Self {
        let db = open_in_memory().expect("db");
        let ids = insert_rows(&db, n);
        Self {
            db,
            ids,
            index: PartialClipIndex::new(AnchorParams::default()),
        }
    }

    fn apply(&mut self, changes: &[(usize, Option<&Tier2Fingerprint>)]) {
        let mut touched = BTreeSet::new();
        for &(i, tier2) in changes {
            set_tier2(&self.db, self.ids[i], tier2);
            touched.insert(self.ids[i]);
        }
        rebuild_partial_clip_groups_durable(&mut self.index, &mut self.db, T0, &touched)
            .expect("rebuild");
    }
}

/// 모든 지문을 붙인 뒤 처음 전체 검사 한 번.
fn cold(fps: &[Tier2Fingerprint]) -> Vec<Vec<i64>> {
    let mut lib = Library::new(fps.len());
    let all: Vec<_> = fps.iter().enumerate().map(|(i, f)| (i, Some(f))).collect();
    lib.apply(&all);
    relations(&lib.db)
}

fn one_by_one(fps: &[Tier2Fingerprint], order: &[usize]) -> Vec<Vec<i64>> {
    let mut lib = Library::new(fps.len());
    for &i in order {
        lib.apply(&[(i, Some(&fps[i]))]);
    }
    relations(&lib.db)
}

#[test]
fn cold_finds_the_planted_relations() {
    let fps = corpus();
    let got = cold(&fps);
    // 클립 a, 클립 b, 끼워 넣은 c 조각이 각각 원본과 묶인다(사본 near_a도 a의 클립과 맞을 수 있다).
    assert!(got.len() >= 3, "planted relations missing: {got:?}");
}

#[test]
fn one_by_one_in_id_order_matches_cold() {
    let fps = corpus();
    let order: Vec<usize> = (0..fps.len()).collect();
    assert_eq!(one_by_one(&fps, &order), cold(&fps));
}

/// 클립이 원본보다 먼저 들어오는 순서. 바뀐 파일 쪽에서만 찾던 때 평가 corpus의 역순 추가에서 1쌍을
/// 놓쳤다(지금은 바뀌지 않은 상대 쪽에서도 찾는다). 평가 DB 사본에서 `PROBE_REPLAY_ORDER=rev
/// partial_replay_check`로 확인한다.
#[test]
fn one_by_one_clips_first_matches_cold() {
    let fps = corpus();
    let order: Vec<usize> = (0..fps.len()).rev().collect();
    assert_eq!(one_by_one(&fps, &order), cold(&fps));
}

#[test]
fn batches_match_cold() {
    let fps = corpus();
    let mut lib = Library::new(fps.len());
    for chunk in (0..fps.len()).collect::<Vec<_>>().chunks(3) {
        let changes: Vec<_> = chunk.iter().map(|&i| (i, Some(&fps[i]))).collect();
        lib.apply(&changes);
    }
    assert_eq!(relations(&lib.db), cold(&fps));
}

#[test]
fn removing_and_re_adding_a_source_restores_cold_relations() {
    let fps = corpus();
    let mut lib = Library::new(fps.len());
    let all: Vec<_> = fps.iter().enumerate().map(|(i, f)| (i, Some(f))).collect();
    lib.apply(&all);
    let before = relations(&lib.db);
    lib.apply(&[(0, None)]);
    assert!(
        relations(&lib.db)
            .iter()
            .all(|r| !r.contains(&lib.ids[0].0)),
        "no relation keeps the removed source"
    );
    lib.apply(&[(0, Some(&fps[0]))]);
    assert_eq!(relations(&lib.db), before);
}

#[test]
fn adding_unrelated_files_keeps_existing_relations() {
    let fps = corpus();
    let extra: Vec<Tier2Fingerprint> = (0..20).map(|i| source_seq(0x1000 + i, 30)).collect();
    let mut lib = Library::new(fps.len() + extra.len());
    let all: Vec<_> = fps.iter().enumerate().map(|(i, f)| (i, Some(f))).collect();
    lib.apply(&all);
    let before = relations(&lib.db);
    for (k, f) in extra.iter().enumerate() {
        lib.apply(&[(fps.len() + k, Some(f))]);
    }
    assert_eq!(relations(&lib.db), before);
}

/// 같은 영상의 사본이 많아도 그 영상에서 자른 클립을 찾는다(흔한 키를 버리던 1단계는 사본 31개부터 놓쳤다).
#[test]
fn many_identical_copies_keep_the_clip_relation() {
    let source = source_seq(0x5EED, 40);
    let clip = clip_of(&source, 10, 8, 1);
    for copies in [31usize, 40] {
        let mut fps = vec![source.clone(); copies + 1];
        fps.push(clip.clone());
        let mut lib = Library::new(fps.len());
        let all: Vec<_> = fps.iter().enumerate().map(|(i, f)| (i, Some(f))).collect();
        lib.apply(&all);
        let clip_id = lib.ids[copies + 1].0;
        let got = relations(&lib.db);
        assert!(
            got.iter().any(|r| r.contains(&clip_id)),
            "{copies} copies: clip relation lost"
        );
    }
}

// ---- 제품 설정: 부분 지문(가운데 영역 view 포함) + 제품 파라미터, edge의 구간·점수까지 비교 ----

/// 제품 부분 지문 사본. 가운데 영역 view는 전체 해시에서 정해진 비트를 뒤집은 값(서로 무관한 해시)이고,
/// `crop_of`가 있으면 그 파일의 전체 해시를 85% view로 가진다(레터박스를 잘라 낸 사본 관계).
fn partial_blob(fp: &Tier2Fingerprint, crop_of: Option<&Tier2Fingerprint>) -> Vec<u8> {
    let crops: Vec<[u64; 2]> = fp
        .scenes
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let c85 = crop_of
                .and_then(|o| o.scenes.get(i))
                .map_or(s.phash ^ 0x0F0F_F0F0_3C3C_C3C3, |o| o.phash);
            [c85, s.phash ^ 0x5A5A_A5A5_6969_9696]
        })
        .collect();
    format::encode_tier2_with_crops(fp, &crops)
        .expect("encode partial")
        .0
}

/// 원래 corpus에 가운데 영역 관계 사본 하나를 더한다: 전체 해시는 무관하고 85% view가 원본 b와 같다.
fn product_corpus() -> Vec<(Tier2Fingerprint, Vec<u8>)> {
    let fps = corpus();
    let mut out: Vec<_> = fps
        .iter()
        .map(|f| (f.clone(), partial_blob(f, None)))
        .collect();
    let letterboxed = source_seq(0xD7, fps[1].scenes.len());
    let blob = partial_blob(&letterboxed, Some(&fps[1]));
    out.push((letterboxed, blob));
    out
}

type EdgeKey = (
    i64,
    i64,
    i32,
    Option<dupesift_db::repo::PartialEdgeSpan>,
    bool,
);

fn product_edges(db: &Database) -> Vec<EdgeKey> {
    let mut out: Vec<EdgeKey> = dupesift_db::repo::SimilarityEdgesRepo::new(db.conn())
        .list_by_trust(TrustLevel::Possible)
        .expect("edges")
        .into_iter()
        .map(|e| {
            (
                e.file_a.0,
                e.file_b.0,
                e.score_x1000,
                e.partial_span,
                e.intro_outro,
            )
        })
        .collect();
    out.sort_by_key(|e| (e.0, e.1, e.2));
    out
}

struct ProductLibrary {
    db: Database,
    ids: Vec<FileId>,
    index: PartialClipIndex,
}

impl ProductLibrary {
    fn new(n: usize) -> Self {
        let db = open_in_memory().expect("db");
        let ids = insert_rows(&db, n);
        let index = PartialClipIndex::new_with_source(
            dupesift_matcher::partial::partial_clip_params(),
            dupesift_matcher::partial::durable::BlobSource::Partial,
        );
        Self { db, ids, index }
    }

    fn apply(&mut self, files: &[(Tier2Fingerprint, Vec<u8>)], indices: &[usize]) {
        let mut touched = BTreeSet::new();
        for &i in indices {
            set_tier2(&self.db, self.ids[i], Some(&files[i].0));
            FingerprintsRepo::new(self.db.conn())
                .set_partial(self.ids[i], &files[i].1)
                .expect("set partial");
            touched.insert(self.ids[i]);
        }
        rebuild_partial_clip_groups_durable(&mut self.index, &mut self.db, T0, &touched)
            .expect("rebuild");
    }
}

fn product_run(files: &[(Tier2Fingerprint, Vec<u8>)], passes: &[Vec<usize>]) -> Vec<EdgeKey> {
    let mut lib = ProductLibrary::new(files.len());
    for pass in passes {
        lib.apply(files, pass);
    }
    product_edges(&lib.db)
}

#[test]
fn product_settings_history_matches_cold_edges() {
    let files = product_corpus();
    let n = files.len();
    let cold = product_run(&files, &[(0..n).collect()]);
    let letterboxed = i64::try_from(n).expect("id");
    assert!(
        cold.iter()
            .any(|e| e.0 == letterboxed || e.1 == letterboxed),
        "crop-view relation missing: {cold:?}"
    );
    assert!(
        cold.iter().all(|e| e.3.is_some()),
        "partial edges carry spans"
    );
    let one_by_one: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();
    assert_eq!(
        product_run(&files, &one_by_one),
        cold,
        "one by one in id order"
    );
    let batches: Vec<Vec<usize>> = (0..n)
        .collect::<Vec<_>>()
        .chunks(3)
        .map(<[usize]>::to_vec)
        .collect();
    assert_eq!(product_run(&files, &batches), cold, "batches of three");
    let mut halves: Vec<Vec<usize>> =
        vec![(0..n).step_by(2).collect(), (1..n).step_by(2).collect()];
    assert_eq!(product_run(&files, &halves), cold, "even then odd");
    halves.reverse();
    assert_eq!(product_run(&files, &halves), cold, "odd then even");
}

/// 클립이 원본보다 먼저 들어오는 순서도 처음 검사와 같은 edge를 낸다.
#[test]
fn product_settings_clips_first_matches_cold_edges() {
    let files = product_corpus();
    let n = files.len();
    let cold = product_run(&files, &[(0..n).collect()]);
    let reversed: Vec<Vec<usize>> = (0..n).rev().map(|i| vec![i]).collect();
    assert_eq!(product_run(&files, &reversed), cold);
}
