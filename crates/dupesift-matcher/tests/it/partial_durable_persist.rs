use crate::common;
use common::{FileSeed, clip_of, source_embedding, source_seq};
use std::collections::BTreeSet;

use dupesift_core::Result;
use dupesift_core::types::{Codec, FileId};
use dupesift_db::repo::{
    FilesRepo, Fingerprint, FingerprintsRepo, PartialMihRepo, SystemMetadataRepo,
};
use dupesift_db::{Database, open_in_memory};
use dupesift_fingerprint::format::{self, FORMAT_VERSION};
use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};
use dupesift_matcher::partial::durable::{PartialClipIndex, rebuild_partial_clip_groups_durable};
use dupesift_matcher::partial::{
    AnchorParams, partial_clip_params, rebuild_partial_clip_groups,
    rebuild_partial_clip_groups_incremental,
};

const T0: i64 = 1_700_000_000;

#[test]
#[ignore = "Unsupported mixed-profile transition; v5 requires approved full rebuild"]
fn profile_v5_mixed_sampling_preserves_known_clip() {
    use dupesift_matcher::partial::plan_partial_clips;

    // Distinct scenes every 500ms: both sampling schedules describe the same content.
    let content = source_seq(0x5a17, 40);
    let sampled = |start: usize, end: usize, step: usize| Tier2Fingerprint {
        scenes: (start..end)
            .step_by(step)
            .map(|i| SceneHash {
                timestamp_ms: (i - start) as u64 * 500,
                phash: content.scenes[i].phash,
            })
            .collect(),
    };
    let old_source = sampled(0, 40, 5);
    let new_source = sampled(0, 40, 2);
    let old_clip = sampled(10, 30, 5);
    let new_clip = sampled(10, 30, 2);
    let matches = |params| -> Vec<_> {
        [
            (&old_source, &old_clip),
            (&old_source, &new_clip),
            (&new_source, &old_clip),
            (&new_source, &new_clip),
        ]
        .into_iter()
        .map(|(source, clip)| {
            let plan = plan_partial_clips(
                [(FileId(1), source.clone()), (FileId(2), clip.clone())],
                params,
            );
            let found = plan.matches.iter().any(|m| {
                [m.clip, m.alignment.source].contains(&FileId(1))
                    && [m.clip, m.alignment.source].contains(&FileId(2))
            });
            let mut db = open_in_memory().expect("mixed-profile db");
            for (path, fp) in [("/v/source.mp4", source), ("/v/clip.mp4", clip)] {
                let id = seed_with_tier2(&db, path, fp);
                FingerprintsRepo::new(db.conn())
                    .set_partial(id, &format::encode_tier2(fp).expect("partial blob"))
                    .expect("seed partial");
            }
            let mut index = PartialClipIndex::new_with_source(
                params,
                dupesift_matcher::partial::durable::BlobSource::Partial,
            );
            rebuild_partial_clip_groups_durable(&mut index, &mut db, T0, &BTreeSet::new())
                .expect("product durable rebuild");
            assert_eq!(
                !possible_member_pairs(&db).is_empty(),
                found,
                "full and product durable sampling results must agree"
            );
            found
        })
        .collect()
    };
    let found = matches(partial_clip_params());
    // Diagnostics only: these weaker parameters are not proposed product changes.
    eprintln!(
        "min_matched=2: {:?}",
        matches(partial_clip_params().with_min_matched(2))
    );
    eprintln!(
        "min_matched=2, min_explained=0: {:?}",
        matches(
            partial_clip_params()
                .with_min_matched(2)
                .with_min_explained(0)
        )
    );
    assert!(
        found[0] && found[3],
        "homogeneous controls must match: {found:?}"
    );
    assert_eq!(
        found,
        vec![true; 4],
        "old/old, old/new, new/old, new/new must retain the known ten-second clip"
    );
}

/// Product parameters must keep union/padding acceptance through every persistence path.
#[test]
#[allow(clippy::too_many_lines)] // Exercise full, incremental and reload behavior with one fixture.
fn product_union_and_padding_survive_full_incremental_and_durable_reload() -> Result<()> {
    let mut source = source_seq(0x1234, 80);
    let mut other = source_seq(0x9876, 80);
    for fp in [&mut source, &mut other] {
        for (i, scene) in fp.scenes.iter_mut().enumerate() {
            scene.timestamp_ms = i as u64 * 2_500;
        }
    }
    for case in [
        "concat",
        "different-sources",
        "leading-zero",
        "trailing-zero",
    ] {
        let mut clip = Tier2Fingerprint { scenes: Vec::new() };
        if case == "concat" {
            for (i, s) in source.scenes[10..16]
                .iter()
                .chain(&source.scenes[40..46])
                .enumerate()
            {
                clip.scenes.push(SceneHash {
                    timestamp_ms: i as u64 * 2_500,
                    phash: s.phash,
                });
            }
        } else if case == "different-sources" {
            // A third from each source and a third from neither: no single source explains the 380 ‰ bar,
            // so the pair must not borrow the other source's matches.
            let unrelated = source_seq(0x5555, 4);
            for (i, s) in source.scenes[10..14]
                .iter()
                .chain(&other.scenes[40..44])
                .chain(&unrelated.scenes)
                .enumerate()
            {
                clip.scenes.push(SceneHash {
                    timestamp_ms: i as u64 * 2_500,
                    phash: s.phash,
                });
            }
        } else {
            let shift = if case == "leading-zero" { 60_000 } else { 0 };
            clip.scenes = source.scenes[10..19]
                .iter()
                .enumerate()
                .map(|(i, s)| SceneHash {
                    timestamp_ms: shift + i as u64 * 2_500,
                    phash: s.phash,
                })
                .collect();
            if shift > 0 {
                clip.scenes.insert(
                    0,
                    SceneHash {
                        timestamp_ms: 0,
                        phash: 0,
                    },
                );
            } else {
                clip.scenes.push(SceneHash {
                    timestamp_ms: 80_000,
                    phash: 0,
                });
            }
        }
        let mut expected_edges = None;
        for mode in ["full", "incremental", "durable-cold", "durable-add"] {
            let mut db = open_in_memory()?;
            let source_id = seed_with_tier2(&db, "/v/union-source.mp4", &source);
            seed_with_tier2(&db, "/v/union-other.mp4", &other);
            let params = partial_clip_params();
            let mut index = PartialClipIndex::new(params);
            if mode == "incremental" {
                rebuild_partial_clip_groups(&mut db, params, T0)?;
            } else if mode == "durable-add" {
                rebuild_partial_clip_groups_durable(&mut index, &mut db, T0, &BTreeSet::new())?;
            }
            let clip_id = seed_with_tier2(&db, "/v/union-clip.mp4", &clip);
            // Duration includes padding; acceptance must use scene content, not this metadata.
            db.conn()
                .execute("UPDATE files SET duration_ms = 200000", [])
                .expect("set synthetic padded duration");
            let changed = BTreeSet::from([clip_id]);
            match mode {
                "full" => {
                    rebuild_partial_clip_groups(&mut db, params, T0)?;
                }
                "incremental" => {
                    rebuild_partial_clip_groups_incremental(&mut db, params, T0, &changed)?;
                }
                _ => {
                    rebuild_partial_clip_groups_durable(&mut index, &mut db, T0, &changed)?;
                }
            }
            let expected_pairs = if case == "different-sources" {
                Vec::new()
            } else {
                vec![vec![source_id.0, clip_id.0]]
            };
            assert_eq!(possible_member_pairs(&db), expected_pairs, "{case}/{mode}");
            let edges = partial_edge_snapshot(&db);
            if let Some(expected) = &expected_edges {
                assert_eq!(&edges, expected, "{case}/{mode} edge spans and scores");
            } else {
                if case == "concat" {
                    let span = edges[0][4].unwrap() - edges[0][3].unwrap();
                    assert!(
                        span * 1000 < 27_500 * 515,
                        "representative alone cannot pass"
                    );
                }
                expected_edges = Some(edges.clone());
            }
            if mode.starts_with("durable") {
                let mut restarted = PartialClipIndex::new(params);
                rebuild_partial_clip_groups_durable(
                    &mut restarted,
                    &mut db,
                    T0 + 1,
                    &BTreeSet::new(),
                )?;
                assert_eq!(restarted.last_rediscovered(), 0, "reuse reconciled results");
                assert_eq!(
                    possible_member_pairs(&db),
                    expected_pairs,
                    "{case}/{mode}/reload"
                );
                assert_eq!(
                    partial_edge_snapshot(&db),
                    edges,
                    "{case}/{mode}/reload edges"
                );
            }
        }
    }
    Ok(())
}

fn partial_edge_snapshot(db: &Database) -> Vec<Vec<Option<i64>>> {
    db.conn()
        .prepare(
            "SELECT file_a, file_b, score_x1000, clip_start_ms, clip_end_ms,
                source_start_ms, source_end_ms, matched_scenes, clip_scenes
         FROM similarity_edges ORDER BY file_a, file_b",
        )
        .expect("edge query")
        .query_map([], |row| (0..9).map(|i| row.get(i)).collect())
        .expect("edge rows")
        .collect::<std::result::Result<_, _>>()
        .expect("edge snapshot")
}

/// 지문을 읽지 못하면 매칭이 실패하고 기존 그룹은 그대로다. 지문을 고친 뒤 새 색인은 같은 결과를 낸다.
#[test]
fn failed_rebuild_keeps_groups_and_restarts_from_fingerprints() -> Result<()> {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("recovery.db");
    let mut db = dupesift_db::open_file(&path)?;
    let source = source_seq(0x1234, 40);
    let clip = clip_of(&source, 10, 6, 3);
    let source_id = seed_with_tier2(&db, "/v/recovery-source.mp4", &source);
    let clip_id = seed_with_tier2(&db, "/v/recovery-clip.mp4", &clip);
    let mut index = PartialClipIndex::new(AnchorParams::default());
    rebuild(&mut index, &mut db, &BTreeSet::new());
    let before = possible_member_pairs(&db);
    db.conn()
        .execute(
            "UPDATE fingerprints SET tier2_temporal = x'00' WHERE file_id = ?1",
            [source_id.0],
        )
        .expect("corrupt source");
    assert!(
        rebuild_partial_clip_groups_durable(
            &mut index,
            &mut db,
            T0 + 1,
            &BTreeSet::from([clip_id])
        )
        .is_err()
    );
    assert_eq!(possible_member_pairs(&db), before);
    drop(db);
    let mut db = dupesift_db::open_file(&path)?;
    set_tier2(&db, source_id, &source);
    let mut restarted = PartialClipIndex::new(AnchorParams::default());
    rebuild(&mut restarted, &mut db, &BTreeSet::from([source_id]));
    assert_eq!(possible_member_pairs(&db), before);
    Ok(())
}

fn set_tier2(db: &Database, file_id: FileId, tier2: &Tier2Fingerprint) {
    let t1 = Tier1Fingerprint {
        duration_ms: 60_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash: tier2.scenes.first().map_or(0, |s| s.phash),
    };
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id,
            tier1_global: format::encode_tier1_with_crops(&t1, None).expect("encode tier1"),
            tier2_temporal: Some(format::encode_tier2(tier2).expect("encode tier2")),
            format_version: u32::from(FORMAT_VERSION),
            created_at: T0,
        })
        .expect("upsert fingerprint");
}

fn seed_with_tier2(db: &Database, path: &str, tier2: &Tier2Fingerprint) -> FileId {
    let id = FileSeed::new(path).h264().insert(db);
    set_tier2(db, id, tier2);
    id
}

fn possible_member_pairs(db: &Database) -> Vec<Vec<i64>> {
    use dupesift_db::repo::{DuplicateGroupsRepo, TrustLevel};
    let repo = DuplicateGroupsRepo::new(db.conn());
    let mut out = Vec::new();
    for gid in 1..=512 {
        if let Some(group) = repo.get(gid).expect("get group")
            && group.trust_level == TrustLevel::Possible
        {
            let mut m: Vec<i64> = repo
                .list_members(gid)
                .expect("members")
                .into_iter()
                .map(|f| f.0)
                .collect();
            m.sort_unstable();
            out.push(m);
        }
    }
    out.sort();
    out
}

fn rebuild(index: &mut PartialClipIndex, db: &mut Database, changed: &BTreeSet<FileId>) {
    rebuild_partial_clip_groups_durable(index, db, T0, changed).expect("rebuild");
}

#[test]
fn cold_plan_persists_scene_counts() -> Result<()> {
    let mut db = open_in_memory()?;
    let mut index = PartialClipIndex::new(AnchorParams::default());
    let source = source_seq(0x1234, 40);
    let clip = clip_of(&source, 10, 6, 3);
    let s_id = seed_with_tier2(&db, "/v/source.mp4", &source);
    let c_id = seed_with_tier2(&db, "/v/clip.mp4", &clip);

    rebuild(&mut index, &mut db, &BTreeSet::new());

    let pmih = PartialMihRepo::new(db.conn());
    assert_eq!(pmih.load_all_scene_counts()?, vec![(s_id, 40), (c_id, 6)],);
    Ok(())
}

/// 한 번에 많은 파일이 바뀌어도 모든 파일의 장면 수와 그룹이 남고, 완료 표시가 있어 재시작 때 지문에서
/// 다시 만들지 않는다.
#[test]
fn large_change_persists_every_scene_count_and_keeps_the_reconciled_marker() -> Result<()> {
    let mut db = open_in_memory()?;
    let source = source_seq(0x3333, 40);
    let clip = clip_of(&source, 12, 6, 2);
    let s_id = seed_with_tier2(&db, "/v/source.mp4", &source);
    let c_id = seed_with_tier2(&db, "/v/clip.mp4", &clip);
    let mut index = PartialClipIndex::new(AnchorParams::default());
    rebuild(&mut index, &mut db, &BTreeSet::new());

    let mut added = BTreeSet::new();
    for i in 0..40_u64 {
        let other = source_seq(0x9000 + i, 20);
        added.insert(seed_with_tier2(&db, &format!("/v/other-{i}.mp4"), &other));
    }
    rebuild(&mut index, &mut db, &added);

    let counts = PartialMihRepo::new(db.conn()).load_all_scene_counts()?;
    assert_eq!(counts.len(), 42, "every file's scene count is persisted");
    let mut want = vec![s_id.0, c_id.0];
    want.sort_unstable();
    assert_eq!(possible_member_pairs(&db), vec![want.clone()]);

    let mut restarted = PartialClipIndex::new(AnchorParams::default());
    rebuild(&mut restarted, &mut db, &BTreeSet::new());
    assert_eq!(
        restarted.last_rediscovered(),
        0,
        "the reconciled marker is set, so a restart reuses the durable results",
    );
    assert_eq!(possible_member_pairs(&db), vec![want]);
    Ok(())
}

/// 결과 쓰기는 한 트랜잭션이라 도중에 실패하면 아무것도 남지 않는다. 데몬은 매칭이 실패하면 메모리 색인을
/// 새로 만들고(`configure_partial_index`) 같은 변경을 다시 맞춘다. 다시 맞춘 결과는 실패가 없을 때와 같다.
/// 실패는 36번째 파일의 장면 수 기록에 `SQLite` 트리거로 주입한다.
#[test]
fn write_failure_commits_nothing_and_a_retry_matches_the_clean_result() -> Result<()> {
    let mut db = open_in_memory()?;
    let source = source_seq(0x3333, 40);
    let clip = clip_of(&source, 12, 6, 2);
    let s_id = seed_with_tier2(&db, "/v/source.mp4", &source);
    let c_id = seed_with_tier2(&db, "/v/clip.mp4", &clip);
    let mut index = PartialClipIndex::new(AnchorParams::default());
    rebuild(&mut index, &mut db, &BTreeSet::new());

    let mut added = BTreeSet::new();
    for i in 0..40_u64 {
        let other = source_seq(0x9000 + i, 20);
        added.insert(seed_with_tier2(&db, &format!("/v/other-{i}.mp4"), &other));
    }
    let failing = *added.iter().nth(35).expect("40 files added");
    db.conn()
        .execute_batch(&format!(
            "CREATE TRIGGER inject_failure BEFORE INSERT ON partial_index_files \
             WHEN NEW.file_id = {} BEGIN SELECT RAISE(ABORT, 'injected'); END;",
            failing.0
        ))
        .expect("create trigger");
    assert!(
        rebuild_partial_clip_groups_durable(&mut index, &mut db, T0, &added).is_err(),
        "the injected failure surfaces",
    );
    assert_eq!(
        PartialMihRepo::new(db.conn())
            .load_all_scene_counts()?
            .len(),
        2,
        "nothing from the failed write was committed",
    );

    db.conn()
        .execute_batch("DROP TRIGGER inject_failure;")
        .expect("drop trigger");
    let mut restarted = PartialClipIndex::new(AnchorParams::default());
    rebuild(&mut restarted, &mut db, &added);
    assert_eq!(
        PartialMihRepo::new(db.conn())
            .load_all_scene_counts()?
            .len(),
        42,
        "every file's scene count is persisted after the retry",
    );
    let mut want = vec![s_id.0, c_id.0];
    want.sort_unstable();
    assert_eq!(possible_member_pairs(&db), vec![want]);
    assert!(
        SystemMetadataRepo::new(db.conn())
            .get("partial_index_reconciled")?
            .is_some(),
        "the marker is set once the retry completes",
    );
    Ok(())
}

#[test]
fn restart_reconstructs_grouping_without_decoding_unchanged_files() -> Result<()> {
    let mut db = open_in_memory()?;
    let source = source_seq(0x2222, 40);
    let clip = clip_of(&source, 8, 6, 2);
    let s_id = seed_with_tier2(&db, "/v/source.mp4", &source);
    let c_id = seed_with_tier2(&db, "/v/clip.mp4", &clip);
    {
        let mut index1 = PartialClipIndex::new(AnchorParams::default());
        rebuild(&mut index1, &mut db, &BTreeSet::new());
    }
    let mut want = vec![{
        let mut v = vec![s_id.0, c_id.0];
        v.sort_unstable();
        v
    }];
    want.sort();
    assert_eq!(
        possible_member_pairs(&db),
        want,
        "cold plan grouped the pair"
    );

    db.conn()
        .execute(
            "UPDATE fingerprints SET tier2_temporal = NULL WHERE file_id = ?1",
            [s_id.0],
        )
        .expect("null source tier2");

    let mut index2 = PartialClipIndex::new(AnchorParams::default());
    rebuild(&mut index2, &mut db, &BTreeSet::new());
    assert_eq!(
        index2.last_rediscovered(),
        0,
        "an empty-delta restart rediscovers nothing",
    );
    assert_eq!(
        possible_member_pairs(&db),
        want,
        "grouping survives a restart that cannot decode the unchanged source",
    );
    Ok(())
}

#[test]
fn reindexing_a_file_replaces_its_scene_count() -> Result<()> {
    let mut db = open_in_memory()?;
    let mut index = PartialClipIndex::new(AnchorParams::default());
    let source = source_seq(0x3333, 40);
    let clip = clip_of(&source, 10, 6, 3);
    let s_id = seed_with_tier2(&db, "/v/source.mp4", &source);
    let c_id = seed_with_tier2(&db, "/v/clip.mp4", &clip);
    rebuild(&mut index, &mut db, &BTreeSet::new());

    let clip2 = clip_of(&source, 25, 6, 2);
    set_tier2(&db, c_id, &clip2);
    rebuild(&mut index, &mut db, &[c_id].into_iter().collect());

    let pmih = PartialMihRepo::new(db.conn());
    assert_eq!(pmih.scene_count(c_id)?, Some(6));
    assert_eq!(pmih.scene_count(s_id)?, Some(40));
    Ok(())
}

#[test]
fn soft_deleting_a_file_drops_its_durable_rows() -> Result<()> {
    let mut db = open_in_memory()?;
    let mut index = PartialClipIndex::new(AnchorParams::default());
    let source = source_seq(0x4444, 40);
    let clip = clip_of(&source, 5, 6, 2);
    let s_id = seed_with_tier2(&db, "/v/source.mp4", &source);
    let c_id = seed_with_tier2(&db, "/v/clip.mp4", &clip);
    rebuild(&mut index, &mut db, &BTreeSet::new());
    assert_eq!(PartialMihRepo::new(db.conn()).scene_count(c_id)?, Some(6));

    FilesRepo::new(db.conn()).mark_deleted(c_id, T0 + 1)?;
    rebuild(&mut index, &mut db, &[c_id].into_iter().collect());

    let pmih = PartialMihRepo::new(db.conn());
    assert_eq!(
        pmih.scene_count(c_id)?,
        None,
        "clip scene-count row dropped"
    );
    assert!(possible_member_pairs(&db).is_empty(), "the match is gone");
    assert_eq!(pmih.scene_count(s_id)?, Some(40));
    Ok(())
}

#[test]
fn restart_finds_a_new_source_embedding_an_unchanged_clip_among_indexed_files() -> Result<()> {
    let mut db = open_in_memory()?;
    let clip = source_seq(0x77, 6);
    let unrelated = source_seq(0x88, 40);
    let clip_id = seed_with_tier2(&db, "/v/clip.mp4", &clip);
    seed_with_tier2(&db, "/v/unrelated.mp4", &unrelated);
    {
        let mut index1 = PartialClipIndex::new(AnchorParams::default());
        rebuild(&mut index1, &mut db, &BTreeSet::new());
        assert!(
            possible_member_pairs(&db).is_empty(),
            "lone clip matches nothing"
        );
    }

    let source2 = source_embedding(0xBEEF, 40, 12, &clip);
    let embed_id = seed_with_tier2(&db, "/v/source2.mp4", &source2);

    let mut index2 = PartialClipIndex::new(AnchorParams::default());
    rebuild(&mut index2, &mut db, &[embed_id].into_iter().collect());
    assert_eq!(
        index2.last_rediscovered(),
        1,
        "only the changed source is searched"
    );

    let mut want = vec![{
        let mut v = vec![clip_id.0, embed_id.0];
        v.sort_unstable();
        v
    }];
    want.sort();
    assert_eq!(
        possible_member_pairs(&db),
        want,
        "match found among indexed files"
    );
    Ok(())
}
