//! 1단계 판정 실험용 DB 재매칭 및 시간 측정 도구.
//! 기존 DB 사본에서 모든 지문을 바탕으로 Exact, Near, Whole, Partial 매칭을 다시 수행한다.
//! 사용법: `cargo run -p dupesift-membench --release --bin stage1_rematch -- <db_path> [--measurement]
//! [--partial-missed <n>] [--partial-explained <permille>] [--whole-missed <n>]`. `--partial-missed`·`--whole-missed`는 부분 클립·
//! whole-file 판정 실험용 `max_missed_scenes` 값이다.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use dupesift_core::types::FileId;
use dupesift_db::open_file;
use dupesift_db::repo::{FilesRepo, RegroupQueueRepo, SystemMetadataRepo};
use dupesift_matcher::exact::rebuild_exact_groups_incremental;
use dupesift_matcher::near::{LshParams, rebuild_near_duplicate_groups_incremental};
use dupesift_matcher::partial::durable::{
    BlobSource, PartialClipIndex, rebuild_partial_clip_groups_durable,
};
use dupesift_matcher::partial::partial_clip_params;
use dupesift_matcher::ranking::assign_best_copies_for_changes;
use dupesift_matcher::whole::{WholeFileParams, rebuild_whole_file_groups_incremental};

const NOW: i64 = 1_800_000_000;

// 측정 도구라 단계별 출력을 한 함수에 둔다. ms → 초 표시의 정밀도 손실은 출력용이라 허용한다.
#[allow(clippy::too_many_lines, clippy::cast_precision_loss)]
fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "--backup") {
        return match backup_and_report(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("backup failed: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let Some(db_path) = args.get(1) else {
        eprintln!("usage: stage1_rematch <db_path>");
        return ExitCode::FAILURE;
    };

    let measurement = args.iter().any(|arg| arg == "--measurement");

    let start_total = Instant::now();
    let mut db = match open_file(Path::new(db_path)) {
        Ok(db) => db,
        Err(e) => {
            eprintln!("Failed to open db: {e}");
            return ExitCode::FAILURE;
        }
    };

    let all_files: BTreeSet<FileId> = match FilesRepo::new(db.conn()).list_active() {
        Ok(files) => files.into_iter().map(|f| f.id).collect(),
        Err(e) => {
            eprintln!("Failed to list active files: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("Total active files: {}", all_files.len());
    if measurement {
        report_boundary("start", start_total);
    }

    // 1. Exact matching
    let t_exact = Instant::now();
    let exact_res = match rebuild_exact_groups_incremental(&mut db, NOW, &all_files) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Exact rebuild failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let exact_ms = t_exact.elapsed().as_millis();
    if measurement {
        report_boundary("Exact", start_total);
    }

    // 2. Near matching
    let t_near = Instant::now();
    let near_res = match rebuild_near_duplicate_groups_incremental(
        &mut db,
        LshParams::default(),
        NOW,
        &all_files,
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Near rebuild failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let near_ms = t_near.elapsed().as_millis();
    if measurement {
        report_boundary("Near", start_total);
    }

    // 3. Whole matching
    let mut whole_params = WholeFileParams::default();
    if let Some(missed) = args
        .iter()
        .position(|arg| arg == "--whole-missed")
        .and_then(|i| args.get(i + 1))
    {
        let Ok(missed) = missed.parse() else {
            eprintln!("--whole-missed expects a scene count");
            return ExitCode::FAILURE;
        };
        whole_params.max_missed_scenes = missed;
    }
    let t_whole = Instant::now();
    let whole_res =
        match rebuild_whole_file_groups_incremental(&mut db, whole_params, NOW, &all_files) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("Whole rebuild failed: {e}");
                return ExitCode::FAILURE;
            }
        };
    let whole_ms = t_whole.elapsed().as_millis();
    if measurement {
        report_boundary("Whole", start_total);
    }

    // 4. Partial matching
    let t_partial = Instant::now();
    let mut params = partial_clip_params();
    if let Some(missed) = args
        .iter()
        .position(|arg| arg == "--partial-missed")
        .and_then(|i| args.get(i + 1))
    {
        let Ok(missed) = missed.parse() else {
            eprintln!("--partial-missed expects a scene count");
            return ExitCode::FAILURE;
        };
        params = params.with_max_missed_scenes(missed);
    }
    if let Some(explained) = args
        .iter()
        .position(|arg| arg == "--partial-explained")
        .and_then(|i| args.get(i + 1))
    {
        let Ok(explained) = explained.parse() else {
            eprintln!("--partial-explained expects a per-mille value");
            return ExitCode::FAILURE;
        };
        params = params.with_min_explained(explained);
    }
    let mut index = PartialClipIndex::new_with_source(params, BlobSource::Partial);
    let partial_res =
        match rebuild_partial_clip_groups_durable(&mut index, &mut db, NOW, &all_files) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("Partial rebuild failed: {e}");
                return ExitCode::FAILURE;
            }
        };
    let partial_ms = t_partial.elapsed().as_millis();
    if measurement {
        report_boundary("Partial", start_total);
    }

    // 5. Ranking
    let t_rank = Instant::now();
    let rank_res = match assign_best_copies_for_changes(&mut db, NOW, &all_files) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Ranking failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let rank_ms = t_rank.elapsed().as_millis();
    if measurement {
        report_boundary("Ranking", start_total);
    }

    // Regroup queue 정리 & revision bump
    let _ = db.transaction(|conn| {
        RegroupQueueRepo::new(conn).clear(all_files.iter().copied())?;
        SystemMetadataRepo::new(conn).bump_groups_revision()
    });
    if measurement {
        report_boundary("cleanup", start_total);
    }

    let total_ms = start_total.elapsed().as_millis();

    println!("=== REMATCH SUMMARY ===");
    println!(
        "Exact:   groups={:?}, time={}ms",
        exact_res.groups_created, exact_ms
    );
    println!(
        "Near:    groups={:?}, time={}ms",
        near_res.groups_created, near_ms
    );
    println!(
        "Whole:   groups={:?}, time={}ms",
        whole_res.groups_created, whole_ms
    );
    println!(
        "Partial: groups={:?}, time={}ms",
        partial_res.groups_created, partial_ms
    );
    println!(
        "Ranking: updated={:?}, time={}ms",
        rank_res.groups_updated, rank_ms
    );
    println!(
        "Total Match Time: {}ms ({:.2}s)",
        total_ms,
        total_ms as f64 / 1000.0
    );

    ExitCode::SUCCESS
}

fn backup_and_report(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use rusqlite::{Connection, backup::Backup};
    let source = args
        .get(2)
        .ok_or("usage: stage1_rematch --backup <source> <destination>")?;
    let destination = args
        .get(3)
        .ok_or("usage: stage1_rematch --backup <source> <destination>")?;
    // Identity-checked read-only open; never touches companions of a foreign file.
    let source_db = dupesift_db::open_raw_readonly(std::path::Path::new(source))?;
    let mut destination_db = Connection::open(destination)?;
    Backup::new(&source_db, &mut destination_db)?.run_to_completion(
        256,
        std::time::Duration::from_millis(10),
        None,
    )?;
    for table in [
        "files",
        "fingerprints",
        "near_index_files",
        "whole_index_files",
        "partial_index_files",
        "whole_band_postings",
        "partial_band_postings",
    ] {
        let exists: bool = destination_db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [table],
            |row| row.get(0),
        )?;
        if exists {
            let count: i64 =
                destination_db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get(0)
                })?;
            println!("table={table} rows={count}");
        }
    }
    let active: i64 = destination_db.query_row(
        "SELECT count(*) FROM files WHERE deleted_at IS NULL",
        [],
        |row| row.get(0),
    )?;
    println!("active_files={active}");
    Ok(())
}

#[cfg(windows)]
fn report_boundary(stage: &str, started: Instant) {
    use std::ffi::c_void;
    #[repr(C)]
    struct MemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    // `GetProcessMemoryInfo` is exported by psapi.lib (kernel32 only has `K32GetProcessMemoryInfo`),
    // so without this the release link fails with LNK2019.
    #[link(name = "psapi")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut MemoryCounters,
            size: u32,
        ) -> i32;
    }
    let mut counters = MemoryCounters {
        cb: u32::try_from(std::mem::size_of::<MemoryCounters>())
            .expect("Windows memory counter struct size fits u32"),
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
    };
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &raw mut counters, counters.cb) };
    if ok != 0 {
        println!(
            "MEASUREMENT stage={stage} elapsed_ms={} private_bytes={} peak_private_bytes={} working_set_bytes={}",
            started.elapsed().as_millis(),
            counters.pagefile_usage,
            counters.peak_pagefile_usage,
            counters.working_set_size
        );
    } else {
        println!(
            "MEASUREMENT stage={stage} elapsed_ms={} memory=unavailable",
            started.elapsed().as_millis()
        );
    }
    let _ = std::io::stdout().flush();
}

#[cfg(not(windows))]
fn report_boundary(stage: &str, started: Instant) {
    println!(
        "MEASUREMENT stage={stage} elapsed_ms={} memory=unavailable",
        started.elapsed().as_millis()
    );
    let _ = std::io::stdout().flush();
}
