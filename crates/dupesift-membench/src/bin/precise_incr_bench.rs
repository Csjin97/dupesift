//! Times incremental precise Level-1 passes (one dirty file each) on a large cloned library.
//! Usage: `precise_incr_bench <eval DB> <work dir> <copies>`
//!
//! The eval DB (with DONE learned embeddings and audio fingerprints) is copied into the work folder
//! (the input is never opened). Its files are cloned `copies` times in total (copy 0 is the original);
//! each copy permutes the int8 embedding dimensions and XORs the audio words with its own mask, so
//! copies are unrelated. The product pass runs cold to steady state once and the result is kept as
//! `<work>/prepared.db` (reused by later runs with the same work folder). Each run copies it to
//! `<work>/run.db`, then for every thread count (`BENCH_THREADS`, default `1,6`) marks
//! `BENCH_DIRTY` files (default 3) dirty one at a time and times the product `run_pass`. Every line
//! carries the pass breakdown and a digest of `learned_relations` (all columns but timestamps), so
//! two builds can be compared on the same prepared DB.
//! The model manifest and PCA come from `DUPESIFT_MODEL_DIR`, else `<eval DB folder>/precise-models`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use dupesift_core::types::{Blake3Hash, FileId, NormalizedPath};
use dupesift_daemon::precise::eval::EvalOverrides;
use dupesift_daemon::precise::level1::{PassConfig, PassOutcome, run_pass};
use dupesift_daemon::precise::model::{ModelManifest, ResolvedManifest};
use dupesift_daemon::precise::pca::projection_for;
use dupesift_db::Database;
use dupesift_db::repo::{
    FileRecord, FilesRepo, FingerprintSignals, FingerprintSignalsRepo, LearnedEmbedding,
    LearnedEmbeddingsRepo, LearnedRelationsRepo, NewFile, SourceVersion,
};
use dupesift_matcher::audio::AudioFingerprint;
use dupesift_matcher::learned_index::Projection;

const NOW: i64 = 1_800_000_000;
const CHUNK: usize = 250;

fn fixed_now() -> i64 {
    NOW
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn copy_db(from: &Path, to: &Path) -> Result<(), String> {
    for suffix in ["", "-wal", "-shm"] {
        let dst = PathBuf::from(format!("{}{suffix}", to.display()));
        let _ = std::fs::remove_file(&dst);
        let src = PathBuf::from(format!("{}{suffix}", from.display()));
        if src.is_file() {
            std::fs::copy(&src, &dst).map_err(|e| format!("copy {}: {e}", src.display()))?;
        }
    }
    Ok(())
}

struct Source {
    file: FileRecord,
    embedding: LearnedEmbedding,
    signals: Option<FingerprintSignals>,
}

fn load_sources(db: &Database, model_id: &str) -> Result<Vec<Source>, String> {
    let conn = db.conn();
    let files = FilesRepo::new(conn)
        .list_active()
        .map_err(|e| e.to_string())?;
    let ids: Vec<FileId> = files.iter().map(|f| f.id).collect();
    let mut embeddings: std::collections::HashMap<FileId, LearnedEmbedding> =
        LearnedEmbeddingsRepo::new(conn)
            .get_by_ids(&ids, model_id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|e| (e.file_id, e))
            .collect();
    let mut signals: std::collections::HashMap<FileId, FingerprintSignals> =
        FingerprintSignalsRepo::new(conn)
            .get_by_ids(&ids)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|s| (s.file_id, s))
            .collect();
    Ok(files
        .into_iter()
        .filter_map(|file| {
            Some(Source {
                embedding: embeddings.remove(&file.id)?,
                signals: signals.remove(&file.id),
                file,
            })
        })
        .collect())
}

fn mask_hash(hash: Option<Blake3Hash>, copy: u64) -> Option<Blake3Hash> {
    hash.map(|h| {
        let mut bytes = *h.as_bytes();
        for (i, b) in copy.to_le_bytes().iter().enumerate() {
            bytes[i] ^= b;
        }
        Blake3Hash::from_bytes(bytes)
    })
}

/// Fisher-Yates permutation of `0..n` from `seed`.
fn permutation(n: usize, seed: u64) -> Vec<usize> {
    let mut state = seed;
    let mut out: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        let j = usize::try_from(splitmix64(&mut state) % (i as u64 + 1)).unwrap_or(0);
        out.swap(i, j);
    }
    out
}

fn insert_copy(conn: &rusqlite::Connection, source: &Source, copy: u64) -> Result<(), String> {
    let mut state = copy.wrapping_mul(0xA076_1D64_78BD_642F) ^ 0x5EED;
    let mask = splitmix64(&mut state);
    let f = &source.file;
    let name = Path::new(f.path.as_str())
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let content_hash = mask_hash(f.content_hash, copy);
    let id = FilesRepo::new(conn)
        .insert(&NewFile {
            path: NormalizedPath::new(format!("/synthetic/c{copy:03}/{name}")),
            size_bytes: f.size_bytes,
            mtime_ns: f.mtime_ns,
            inode: None,
            content_hash,
            codec: f.codec.clone(),
            container: f.container.clone(),
            duration: f.duration,
            fps_x1000: f.fps_x1000,
            bitrate_bps: f.bitrate_bps,
            resolution: f.resolution,
            first_seen_at: NOW,
            last_seen_at: NOW,
            laplacian_variance: f.laplacian_variance,
            dct_energy: f.dct_energy,
            bpp: f.bpp,
            encoder_tags: f.encoder_tags.clone(),
            quick_hash: mask_hash(f.quick_hash, copy),
            quick_hash_version: f.quick_hash_version,
        })
        .map_err(|e| e.to_string())?;
    let e = &source.embedding;
    let dims = e.dims as usize;
    let perm = permutation(dims, mask);
    let blob: Vec<u8> = e
        .blob
        .chunks_exact(dims)
        .flat_map(|sample| perm.iter().map(move |&p| sample[p]))
        .collect();
    let stored = LearnedEmbeddingsRepo::new(conn)
        .store_done(
            &LearnedEmbedding {
                file_id: id,
                content_hash: content_hash.map(|h| h.as_bytes().to_vec()),
                blob,
                phashes: e
                    .phashes
                    .as_ref()
                    .map(|p| p.iter().map(|h| h ^ mask).collect()),
                ..e.clone()
            },
            SourceVersion {
                size_bytes: f.size_bytes,
                mtime_ns: f.mtime_ns,
            },
            NOW,
        )
        .map_err(|e| e.to_string())?;
    if !stored {
        return Err(format!("embedding of copy {copy} of {} not stored", f.id.0));
    }
    if let Some(s) = &source.signals {
        #[allow(clippy::cast_possible_truncation)]
        let word_mask = mask as u32;
        let audio = s
            .audio_fingerprint
            .as_deref()
            .and_then(AudioFingerprint::decode)
            .map(|mut a| {
                for w in &mut a.words {
                    *w ^= word_mask;
                }
                a.encode()
            });
        FingerprintSignalsRepo::new(conn)
            .upsert(&FingerprintSignals {
                file_id: id,
                edge_hash: s.edge_hash ^ mask,
                center_crop_phash: s.center_crop_phash ^ mask,
                audio_fingerprint: audio,
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn cfg<'a>(resolved: &'a ResolvedManifest, projection: &'a Projection) -> PassConfig<'a> {
    PassConfig {
        model_id: &resolved.manifest.model_id,
        embedding_dims: resolved.manifest.output.dims,
        projection,
        overrides: EvalOverrides::default(),
        now: fixed_now,
    }
}

fn pool(threads: usize) -> Result<rayon::ThreadPool, String> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .map_err(|e| e.to_string())
}

fn prepare(
    eval_db: &Path,
    work: &Path,
    copies: u64,
    resolved: &ResolvedManifest,
    projection: &Projection,
) -> Result<(), String> {
    let build = work.join("build.db");
    copy_db(eval_db, &build)?;
    let mut db = dupesift_db::open_file(&build).map_err(|e| e.to_string())?;
    LearnedRelationsRepo::new(db.conn())
        .clear_all()
        .map_err(|e| e.to_string())?;
    let sources = load_sources(&db, &resolved.manifest.model_id)?;
    let started = Instant::now();
    let jobs: Vec<(u64, &Source)> = (1..copies)
        .flat_map(|c| sources.iter().map(move |s| (c, s)))
        .collect();
    for chunk in jobs.chunks(CHUNK) {
        db.transaction(|conn| {
            for &(copy, source) in chunk {
                insert_copy(conn, source, copy).map_err(dupesift_core::Error::Unsupported)?;
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    }
    println!(
        "seeded {} files ({} sources x {copies}) in {} ms",
        sources.len() + jobs.len(),
        sources.len(),
        started.elapsed().as_millis()
    );
    let db = Arc::new(Mutex::new(db));
    let cold_pool = pool(
        std::thread::available_parallelism()
            .map(std::num::NonZero::get)
            .unwrap_or(1),
    )?;
    let started = Instant::now();
    let mut passes = 0;
    while let Some(outcome) = cold_pool
        .install(|| run_pass(&db, &cfg(resolved, projection), false, &|| false))
        .map_err(|e| e.to_string())?
    {
        passes += 1;
        println!("{}", line("cold", 0, None, &outcome, 0, 0));
    }
    println!(
        "steady after {passes} passes in {} ms",
        started.elapsed().as_millis()
    );
    let db = Arc::try_unwrap(db)
        .map_err(|_| "DB still shared".to_owned())?
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner);
    db.conn()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .map_err(|e| e.to_string())?;
    drop(db);
    copy_db(&build, &work.join("prepared.db"))?;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", build.display()));
    }
    Ok(())
}

/// FNV-1a over every `learned_relations` row (file-pair order), all columns but `*_at`.
fn relations_digest(db: &Database) -> Result<(u64, usize), String> {
    let conn = db.conn();
    let mut stmt = conn
        .prepare("SELECT * FROM learned_relations ORDER BY file_a, file_b")
        .map_err(|e| e.to_string())?;
    let keep: Vec<usize> = (0..stmt.column_count())
        .filter(|&i| !stmt.column_name(i).is_ok_and(|n| n.ends_with("_at")))
        .collect();
    let mut hash = 0xCBF2_9CE4_8422_2325_u64;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x0100_0000_01B3);
        }
    };
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    let mut count = 0;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        count += 1;
        for &i in &keep {
            let value: rusqlite::types::Value = row.get(i).map_err(|e| e.to_string())?;
            feed(format!("{value:?}|").as_bytes());
        }
        feed(b"\n");
    }
    Ok((hash, count))
}

fn line(
    label: &str,
    threads: usize,
    file: Option<FileId>,
    o: &PassOutcome,
    elapsed_ms: u128,
    digest: u64,
) -> String {
    format!(
        "{label} threads={threads} file={} elapsed_ms={elapsed_ms} cold={} backend={:?} indexed={} dirty={} candidates={} phash_pairs={} verified={} matched={} veto_hits={} shared_openings={} learned_groups={} confirmed={} needs_review={} index_build_ms={} index_read_ms={} index_project_ms={} index_insert_ms={} candidate_search_ms={} verify_db_read_ms={} verify_alignment_ms={} relation_write_ms={} reconcile_ms={} shared_opening_ms={} relations_digest={digest:016x}",
        file.map_or(0, |f| f.0),
        o.cold,
        o.backend,
        o.indexed_files,
        o.dirty_files,
        o.candidates,
        o.phash_pairs,
        o.verified,
        o.matched,
        o.veto_hits,
        o.shared_openings,
        o.reconcile.learned_groups,
        o.reconcile.confirmed,
        o.reconcile.needs_review,
        o.index_build_ms,
        o.index_read_ms,
        o.index_project_ms,
        o.index_insert_ms,
        o.candidate_search_ms,
        o.verify_db_read_ms,
        o.verify_alignment_ms,
        o.relation_write_ms,
        o.reconcile_ms,
        o.shared_opening_ms,
    )
}

fn env_list(name: &str, default: &[usize]) -> Vec<usize> {
    std::env::var(name)
        .ok()
        .map(|v| v.split(',').filter_map(|t| t.trim().parse().ok()).collect())
        .filter(|v: &Vec<usize>| !v.is_empty())
        .unwrap_or_else(|| default.to_vec())
}

fn incremental(
    work: &Path,
    resolved: &ResolvedManifest,
    projection: &Projection,
) -> Result<(), String> {
    let run = work.join("run.db");
    copy_db(&work.join("prepared.db"), &run)?;
    let db = dupesift_db::open_file(&run).map_err(|e| e.to_string())?;
    let markers: Vec<FileId> = LearnedEmbeddingsRepo::new(db.conn())
        .done_markers(&resolved.manifest.model_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|m| m.file_id)
        .collect();
    let (digest, rows) = relations_digest(&db)?;
    println!(
        "prepared files={} relations={rows} relations_digest={digest:016x}",
        markers.len()
    );
    let dirty_count = env_list("BENCH_DIRTY", &[3])[0].max(1);
    let dirty: Vec<FileId> = (1..=dirty_count)
        .map(|k| markers[k * markers.len() / (dirty_count + 1)])
        .collect();
    let db = Arc::new(Mutex::new(db));
    for threads in env_list("BENCH_THREADS", &[1, 6]) {
        let pool = pool(threads)?;
        for &file in &dirty {
            db.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .conn()
                .execute("DELETE FROM learned_verified WHERE file_id = ?1", [file.0])
                .map_err(|e| e.to_string())?;
            let started = Instant::now();
            let outcome = pool
                .install(|| run_pass(&db, &cfg(resolved, projection), false, &|| false))
                .map_err(|e| e.to_string())?
                .ok_or("no incremental pass")?;
            let elapsed = started.elapsed().as_millis();
            let (digest, _) = relations_digest(&db.lock().unwrap_or_else(PoisonError::into_inner))?;
            println!(
                "{}",
                line(
                    "incremental",
                    threads,
                    Some(file),
                    &outcome,
                    elapsed,
                    digest
                )
            );
        }
    }
    drop(db);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", run.display()));
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let (Some(eval_db), Some(work), Some(copies)) = (
        args.get(1).map(PathBuf::from),
        args.get(2).map(PathBuf::from),
        args.get(3).and_then(|c| c.parse::<u64>().ok()),
    ) else {
        eprintln!("usage: precise_incr_bench <eval DB> <work dir> <copies>");
        return ExitCode::FAILURE;
    };
    let result = (|| -> Result<(), String> {
        std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
        let resolved = if std::env::var_os("DUPESIFT_MODEL_DIR").is_some() {
            ModelManifest::resolve()
        } else {
            let dir = eval_db
                .parent()
                .unwrap_or(Path::new("."))
                .join("precise-models");
            ModelManifest::resolve_in_dir(&dir)
        }
        .map_err(|e| e.to_string())?;
        let projection = projection_for(&resolved).map_err(|e| e.to_string())?;
        println!(
            "model={} projection={}",
            resolved.manifest.model_id,
            projection.id()
        );
        if !work.join("prepared.db").is_file() {
            prepare(&eval_db, &work, copies, &resolved, &projection)?;
        }
        incremental(&work, &resolved, &projection)
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("precise_incr_bench: {error}");
            ExitCode::FAILURE
        }
    }
}
