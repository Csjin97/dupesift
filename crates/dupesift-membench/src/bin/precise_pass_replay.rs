//! Replays a cold precise Level-1 pass on an owned stopped evaluation DB.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use dupesift_daemon::precise::eval::EvalOverrides;
use dupesift_daemon::precise::level1::{PassConfig, run_pass};
use dupesift_daemon::precise::model::ModelManifest;
use dupesift_daemon::precise::pca::projection_for;
use dupesift_db::repo::LearnedRelationsRepo;
use dupesift_matcher::learned_index::Backend;
use dupesift_matcher::learned_verify::{align_timing, reset_align_timing};

fn fixed_now() -> i64 {
    1_800_000_000
}

fn main() {
    let db_path = PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("usage: precise_pass_replay <owned-db-copy>"),
    );
    let database = dupesift_db::open_file(&db_path).expect("open owned DB copy");
    {
        let repo = LearnedRelationsRepo::new(database.conn());
        repo.clear_all().expect("clear learned-derived relations");
    }
    let resolved = ModelManifest::resolve().expect("resolve precise model manifest");
    let projection = projection_for(&resolved).expect("load pinned PCA projection");
    let db = Arc::new(Mutex::new(database));
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .expect("build replay pool");
    reset_align_timing();
    let started = Instant::now();
    let outcome = pool
        .install(|| {
            run_pass(
                &db,
                &PassConfig {
                    model_id: &resolved.manifest.model_id,
                    embedding_dims: resolved.manifest.output.dims,
                    projection: &projection,
                    overrides: EvalOverrides {
                        backend: Some(Backend::Exact),
                        ..EvalOverrides::default()
                    },
                    now: fixed_now,
                },
                false,
                &|| false,
            )
        })
        .expect("replay precise pass")
        .expect("cold pass outcome");
    let guard = db.lock().unwrap_or_else(PoisonError::into_inner);
    let grades = guard
        .conn()
        .query_row(
            "SELECT \
             COUNT(*) FILTER (WHERE grade='CONFIRMED'), \
             COUNT(*) FILTER (WHERE grade='NEEDS_REVIEW') \
             FROM learned_relations",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .expect("read replay grades");
    drop(guard);
    let timing = align_timing();
    println!(
        "replay elapsed_ms={} candidates={} verified={} matched={} veto_hits={} learned_groups={} confirmed={} needs_review={} index_build_ms={} index_read_ms={} index_project_ms={} index_insert_ms={} candidate_search_ms={} verify_db_read_ms={} verify_alignment_ms={} relation_write_ms={} reconcile_ms={} shared_opening_ms={} voting_cosine_ms={} vote_map_ms={} matched_pairs_ms={}",
        started.elapsed().as_millis(),
        outcome.candidates,
        outcome.verified,
        outcome.matched,
        outcome.veto_hits,
        outcome.reconcile.learned_groups,
        grades.0,
        grades.1,
        outcome.index_build_ms,
        outcome.index_read_ms,
        outcome.index_project_ms,
        outcome.index_insert_ms,
        outcome.candidate_search_ms,
        outcome.verify_db_read_ms,
        outcome.verify_alignment_ms,
        outcome.relation_write_ms,
        outcome.reconcile_ms,
        outcome.shared_opening_ms,
        timing.voting_cosine_ns / 1_000_000,
        timing.vote_map_ns / 1_000_000,
        timing.matched_pairs_ns / 1_000_000,
    );
}
