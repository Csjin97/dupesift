//! DB 사본을 최신 스키마로 올리고 whole·partial을 다시 매칭해, 기존 묶음의 등급·전이성·구성 파일이 그대로인지
//! 확인한다. 마이그레이션이나 매칭 구조를 바꾼 뒤 실제 DB 사본으로 결과 보존을 검증할 때 쓴다.
//! 실행: `rematch_copy_check <DB 사본 경로> [partial_distance=10]` (입력 사본을 수정한다. 운영 DB를 지정하지 않는다)

use std::collections::BTreeSet;
use std::error::Error;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use dupesift_db::repo::DuplicateGroupsRepo;
use dupesift_db::{Database, open_file};
use dupesift_matcher::partial::durable::{
    BlobSource, PartialClipIndex, rebuild_partial_clip_groups_durable,
};
use dupesift_matcher::partial::partial_clip_params_with;
use dupesift_matcher::whole::{WholeFileParams, rebuild_whole_file_groups_incremental};

type BenchResult<T> = Result<T, Box<dyn Error>>;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let parsed = (|| -> BenchResult<()> {
        let path = args.first().filter(|a| !a.starts_with('-')).ok_or(
            "rematch_copy_check <DB 사본 경로> [partial_distance=10] (입력 사본을 수정함)",
        )?;
        let distance = args.get(1).map_or(Ok(10), |s| s.parse())?;
        verify_copy(Path::new(path), distance)
    })();
    match parsed {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rematch_copy_check: {e}");
            ExitCode::FAILURE
        }
    }
}

fn groups(db: &Database) -> BenchResult<Vec<(String, bool, Vec<i64>)>> {
    let mut result = Vec::new();
    for (group, members) in DuplicateGroupsRepo::new(db.conn()).list_all_with_members()? {
        let mut ids: Vec<_> = members.into_iter().map(|id| id.0).collect();
        ids.sort_unstable();
        result.push((
            format!("{:?}", group.trust_level),
            group.non_transitive,
            ids,
        ));
    }
    result.sort();
    Ok(result)
}

// 전달받은 사본에 migration과 재매칭을 수행한다. 운영 DB는 입력으로 사용하지 않는다.
fn verify_copy(path: &Path, partial_distance: u32) -> BenchResult<()> {
    if !path.is_file() {
        return Err("기존 DB 사본만 검증할 수 있습니다".into());
    }
    let mut db = open_file(path)?;
    let before = groups(&db)?;
    let start = Instant::now();
    rebuild_whole_file_groups_incremental(
        &mut db,
        WholeFileParams::default(),
        1_700_000_000,
        &BTreeSet::new(),
    )?;
    let mut index = PartialClipIndex::new_with_source(
        partial_clip_params_with(partial_distance),
        BlobSource::Partial,
    );
    rebuild_partial_clip_groups_durable(&mut index, &mut db, 1_700_000_000, &BTreeSet::new())?;
    let after = groups(&db)?;
    if before != after {
        return Err(format!(
            "재매칭 그룹 불일치: 이전 {}개, 이후 {}개",
            before.len(),
            after.len()
        )
        .into());
    }
    let violations: i64 =
        db.conn()
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })?;
    if violations != 0 {
        return Err(format!("외래 키 위반 {violations}건").into());
    }
    db.conn().execute_batch(
        "PRAGMA wal_checkpoint(TRUNCATE); VACUUM; PRAGMA wal_checkpoint(TRUNCATE)",
    )?;
    println!(
        "DB 사본 검증 통과: {}개 그룹 동일, 재구축 {:.3}s, DB {} bytes",
        after.len(),
        start.elapsed().as_secs_f64(),
        std::fs::metadata(path)?.len()
    );
    Ok(())
}
