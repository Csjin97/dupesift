//! Partial-clip equivalence check on the product path: compares the cold
//! `rebuild_partial_clip_groups_durable` result with re-adding every file one by one
//! (incremental). Usage: `partial_replay_check <db_path>`; `PROBE_REPLAY_ORDER=rev` adds
//! files from the highest id down. **Modifies the DB: run on a copy only.**

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use dupesift_core::types::FileId;
use dupesift_db::open_file;
use dupesift_db::repo::FingerprintsRepo;
use dupesift_matcher::partial::durable::{BlobSource, PartialClipIndex};
use dupesift_matcher::partial::partial_clip_params;

type EdgeKey = (i64, i64, i32, Option<dupesift_db::repo::PartialEdgeSpan>);

fn partial_edges(db: &dupesift_db::Database) -> Result<BTreeMap<(i64, i64), EdgeKey>, String> {
    Ok(dupesift_db::repo::SimilarityEdgesRepo::new(db.conn())
        .list_by_trust(dupesift_db::repo::TrustLevel::Possible)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|e| {
            (
                (e.file_a.0, e.file_b.0),
                (e.file_a.0, e.file_b.0, e.score_x1000, e.partial_span),
            )
        })
        .collect())
}

/// 제품 경로 재현: 처음 검사 결과와, 모든 파일을 지운 뒤 번호 순으로 하나씩 되살리며 증분으로 맞춘 결과를 비교한다.
fn replay_product(path: &Path) -> Result<(), String> {
    use dupesift_db::repo::FilesRepo;
    use dupesift_matcher::partial::durable::rebuild_partial_clip_groups_durable;
    const NOW: i64 = 1_800_000_000;
    let mut db = open_file(path).map_err(|e| e.to_string())?;
    let ids = FingerprintsRepo::new(db.conn())
        .list_active_partial_ids()
        .map_err(|e| e.to_string())?;
    let all: BTreeSet<FileId> = ids.iter().copied().collect();
    let mut index = PartialClipIndex::new_with_source(partial_clip_params(), BlobSource::Partial);
    let started = Instant::now();
    rebuild_partial_clip_groups_durable(&mut index, &mut db, NOW, &all)
        .map_err(|e| e.to_string())?;
    let cold = partial_edges(&db)?;
    println!(
        "cold: {} edges in {:.1}s",
        cold.len(),
        started.elapsed().as_secs_f64()
    );
    db.transaction(|conn| {
        for id in &ids {
            FilesRepo::new(conn).mark_deleted(*id, NOW)?;
        }
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    let mut index = PartialClipIndex::new_with_source(partial_clip_params(), BlobSource::Partial);
    rebuild_partial_clip_groups_durable(&mut index, &mut db, NOW, &all)
        .map_err(|e| e.to_string())?;
    let started = Instant::now();
    // PROBE_REPLAY_ORDER=rev: 번호가 큰 파일(대개 나중에 만든 클립)부터 더한다.
    let order: Vec<FileId> = if std::env::var("PROBE_REPLAY_ORDER").as_deref() == Ok("rev") {
        ids.iter().rev().copied().collect()
    } else {
        ids.clone()
    };
    for id in &order {
        FilesRepo::new(db.conn())
            .clear_deleted(*id)
            .map_err(|e| e.to_string())?;
        rebuild_partial_clip_groups_durable(&mut index, &mut db, NOW, &BTreeSet::from([*id]))
            .map_err(|e| e.to_string())?;
    }
    let replay = partial_edges(&db)?;
    let missing: Vec<_> = cold.keys().filter(|k| !replay.contains_key(k)).collect();
    let extra: Vec<_> = replay.keys().filter(|k| !cold.contains_key(k)).collect();
    let changed = cold
        .iter()
        .filter(|(k, v)| replay.get(k).is_some_and(|r| r != *v))
        .count();
    println!(
        "product replay one-by-one: {} edges in {:.1}s, missing {} extra {} different span/score {}",
        replay.len(),
        started.elapsed().as_secs_f64(),
        missing.len(),
        extra.len(),
        changed
    );
    for k in missing.iter().take(10) {
        println!("  missing {k:?}");
    }
    Ok(())
}

fn main() -> ExitCode {
    let Some(db) = std::env::args().nth(1) else {
        eprintln!("usage: partial_replay_check <db_path>");
        return ExitCode::FAILURE;
    };
    match replay_product(Path::new(&db)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("partial_replay_check failed: {e}");
            ExitCode::FAILURE
        }
    }
}
