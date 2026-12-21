//! 평가 corpus DB를 여러 벌 복제한 큰 라이브러리에서 제품 매칭 패스의 DB 비용을 잰다.
//! 사용법: `scaled_match_bench <평가 DB> <작업 폴더> <벌 수>`
//!
//! 벌마다 모든 해시(pHash·가운데 영역 해시·내용 해시)에 같은 무작위 마스크를 XOR한다. XOR은 해밍 거리를
//! 바꾸지 않으므로 한 벌 안의 중복·클립 관계는 원본 그대로이고, 벌끼리는 서로 무관한 영상처럼 보인다.
//! 경로는 합성 경로(`/synthetic/cNNN/...`)다. 측정 단계(각각 `trailing_rebuild` 한 번):
//! cold(전체 매칭) → steady(바뀐 파일 없음) → add(파일 하나 추가) → delete(파일 하나 삭제)
//! → add batch(`BENCH_ADD_COPIES`=k벌을 한 번에 추가, 기본 0이면 건너뜀. 첫 인덱싱처럼 큰 증분.
//! `BENCH_ADD_BATCHES`=n이면 n번의 패스로 나눠 넣고 합계를 남긴다).
//! 단계별 시간은 제품 로그(`match pass timings`, `exact/near match timings`)로도 출력된다.

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use dupesift_core::types::{Blake3Hash, FileId, NormalizedPath};
use dupesift_daemon::{IndexingHandler, TaskHandler};
use dupesift_db::open_file;
use dupesift_db::repo::{
    FileRecord, FilesRepo, Fingerprint, FingerprintsRepo, NewFile, RegroupQueueRepo,
};
use dupesift_fingerprint::format::{
    FORMAT_VERSION, decode_tier1_with_views, decode_tier2_with_views, encode_tier1_with_views,
    encode_tier2_with_views,
};
use dupesift_synth::FfmpegBinaries;

const NOW: i64 = 1_800_000_000;
const CHUNK: usize = 500;

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

struct Source {
    file: FileRecord,
    tier1: Vec<u8>,
    tier2: Option<Vec<u8>>,
    partial: Option<Vec<u8>>,
}

// 0 marks a view without information (`is_uninformative_phash`). Masking it would give every file of a copy
// the same informative hash and invent matches.
fn mask_view(hash: u64, mask: u64) -> u64 {
    if hash == 0 { 0 } else { hash ^ mask }
}

fn mask_tier1(blob: &[u8], mask: u64) -> Result<Vec<u8>, String> {
    let (mut fp, crops, mirrors) = decode_tier1_with_views(blob).map_err(|e| e.to_string())?;
    fp.global_phash ^= mask;
    let crops = crops.map(|c| c.map(|h| mask_view(h, mask)));
    let mirrors = mirrors.map(|m| m.map(|h| mask_view(h, mask)));
    encode_tier1_with_views(&fp, crops, mirrors).map_err(|e| e.to_string())
}

fn mask_tier2(blob: &[u8], mask: u64) -> Result<Vec<u8>, String> {
    let (mut fp, crops, mirrors) = decode_tier2_with_views(blob).map_err(|e| e.to_string())?;
    for scene in &mut fp.scenes {
        // 0은 정보 없는 장면 표시이므로 그대로 둔다.
        if scene.phash != 0 {
            scene.phash ^= mask;
        }
    }
    let crops: Vec<_> = crops
        .iter()
        .map(|c| c.map(|h| mask_view(h, mask)))
        .collect();
    // Mirror views drive the mirror relations of partial re-verification; dropping them understated it.
    let mirrors: Vec<_> = mirrors
        .iter()
        .map(|m| m.map(|h| mask_view(h, mask)))
        .collect();
    encode_tier2_with_views(&fp, &crops, &mirrors)
        .map(|(bytes, _)| bytes)
        .map_err(|e| e.to_string())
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

fn load_sources(src: &Path) -> Result<Vec<Source>, String> {
    let db = open_file(src).map_err(|e| e.to_string())?;
    let files = FilesRepo::new(db.conn())
        .list_active()
        .map_err(|e| e.to_string())?;
    let repo = FingerprintsRepo::new(db.conn());
    let tier1 = repo.list_active_tier1().map_err(|e| e.to_string())?;
    let tier2 = repo.list_active_tier2().map_err(|e| e.to_string())?;
    let partial = repo.list_active_partial().map_err(|e| e.to_string())?;
    let find = |rows: &[(FileId, Vec<u8>)], id: FileId| {
        rows.iter().find(|(i, _)| *i == id).map(|(_, b)| b.clone())
    };
    Ok(files
        .into_iter()
        .filter_map(|file| {
            Some(Source {
                tier1: find(&tier1, file.id)?,
                tier2: find(&tier2, file.id),
                partial: find(&partial, file.id),
                file,
            })
        })
        .collect())
}

struct Repos<'a> {
    files: FilesRepo<'a>,
    fingerprints: FingerprintsRepo<'a>,
    regroup: RegroupQueueRepo<'a>,
}

fn insert_copy(repos: &Repos<'_>, source: &Source, copy: u64, mask: u64) -> Result<FileId, String> {
    let f = &source.file;
    let name = Path::new(f.path.as_str())
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let id = repos
        .files
        .insert(&NewFile {
            path: NormalizedPath::new(format!("/synthetic/c{copy:03}/{name}")),
            size_bytes: f.size_bytes,
            mtime_ns: f.mtime_ns,
            inode: None,
            content_hash: mask_hash(f.content_hash, copy),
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
    let fingerprints = &repos.fingerprints;
    fingerprints
        .upsert(&Fingerprint {
            file_id: id,
            tier1_global: mask_tier1(&source.tier1, mask)?,
            tier2_temporal: source
                .tier2
                .as_deref()
                .map(|b| mask_tier2(b, mask))
                .transpose()?,
            format_version: u32::from(FORMAT_VERSION),
            created_at: NOW,
        })
        .map_err(|e| e.to_string())?;
    if let Some(partial) = &source.partial {
        fingerprints
            .set_partial(id, &mask_tier2(partial, mask)?)
            .map_err(|e| e.to_string())?;
    }
    repos.regroup.mark(id, NOW).map_err(|e| e.to_string())?;
    Ok(id)
}

fn timed(label: &str, handler: &mut IndexingHandler) -> Result<u128, String> {
    let started = Instant::now();
    handler.trailing_rebuild().map_err(|e| e.to_string())?;
    let ms = started.elapsed().as_millis();
    println!("{label}: {ms} ms");
    Ok(ms)
}

/// 벌·원본 목록을 `CHUNK`개씩 한 트랜잭션으로 넣는다.
fn seed(
    db: &mut dupesift_db::Database,
    jobs: &[(u64, &Source)],
    masks: &[u64],
) -> Result<(), String> {
    for chunk in jobs.chunks(CHUNK) {
        db.transaction(|conn| {
            for &(copy, source) in chunk {
                insert_copy(
                    &Repos {
                        files: FilesRepo::new(conn),
                        fingerprints: FingerprintsRepo::new(conn),
                        regroup: RegroupQueueRepo::new(conn),
                    },
                    source,
                    copy,
                    masks[usize::try_from(copy).unwrap_or(0)],
                )
                .map_err(dupesift_core::Error::Unsupported)?;
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn run(src: &Path, work: &Path, copies: u64) -> Result<(), String> {
    let sources = load_sources(src)?;
    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    let db_path = work.join("scaled.db");
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db_path.display()));
    }
    let mut db = open_file(&db_path).map_err(|e| e.to_string())?;
    // 부분 클립 등 매칭 설정은 평가 DB 그대로 쓴다.
    db.conn()
        .execute_batch(&format!(
            "ATTACH DATABASE '{}' AS src; \
             INSERT OR REPLACE INTO daemon_settings SELECT * FROM src.daemon_settings; \
             DETACH DATABASE src;",
            src.display().to_string().replace('\'', "''")
        ))
        .map_err(|e| e.to_string())?;

    let started = Instant::now();
    let mut state = 0x5EED_u64;
    let add_copies: u64 = std::env::var("BENCH_ADD_COPIES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let masks: Vec<u64> = (0..=copies + add_copies)
        .map(|c| if c == 0 { 0 } else { splitmix64(&mut state) })
        .collect();
    let jobs: Vec<(u64, &Source)> = (0..copies)
        .flat_map(|c| sources.iter().map(move |s| (c, s)))
        .collect();
    seed(&mut db, &jobs, &masks)?;
    println!(
        "seeded {} files ({} sources x {copies}) in {} ms",
        jobs.len(),
        sources.len(),
        started.elapsed().as_millis()
    );

    let bins = FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into());
    let handler_db = open_file(&db_path).map_err(|e| e.to_string())?;
    let mut handler = IndexingHandler::new(handler_db, bins, || NOW).with_partial_clips(true);
    let cold_ms = timed("cold", &mut handler)?;
    let steady_ms = timed("steady", &mut handler)?;

    let extra = db
        .transaction(|conn| {
            insert_copy(
                &Repos {
                    files: FilesRepo::new(conn),
                    fingerprints: FingerprintsRepo::new(conn),
                    regroup: RegroupQueueRepo::new(conn),
                },
                &sources[0],
                copies,
                masks[usize::try_from(copies).unwrap_or(0)],
            )
            .map_err(dupesift_core::Error::Unsupported)
        })
        .map_err(|e| e.to_string())?;
    // cold 구성이 남긴 WAL을 비워 둔다. 안 비우면 다음 커밋의 자동 체크포인트가 "하나 추가" 시간에
    // 섞인다. 하나 추가는 WAL에 약 70KiB만 써서 평소에는 수백 번에 한 번 체크포인트가 돈다. 그 간헐적
    // 지연은 checkpoint_ms로 따로 남긴다.
    let checkpoint_started = Instant::now();
    db.conn()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .map_err(|e| e.to_string())?;
    let checkpoint_ms = checkpoint_started.elapsed().as_millis();
    println!("checkpoint: {checkpoint_ms} ms");
    let add_ms = timed("add one", &mut handler)?;

    db.transaction(|conn| {
        FilesRepo::new(conn).mark_deleted(extra, NOW + 1)?;
        RegroupQueueRepo::new(conn).mark(extra, NOW + 1)
    })
    .map_err(|e| e.to_string())?;
    let delete_ms = timed("delete one", &mut handler)?;

    // `BENCH_ADD_BATCHES`=n이면 k벌을 n번의 패스로 나눠 넣는다(첫 인덱싱처럼 배치마다 매칭). 합계를 남긴다.
    let add_batches: u64 = std::env::var("BENCH_ADD_BATCHES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1)
        .clamp(1, add_copies.max(1));
    let mut add_batch_ms = 0;
    let mut next = copies + 1;
    for pass in 0..if add_copies > 0 { add_batches } else { 0 } {
        let end = copies + add_copies * (pass + 1) / add_batches;
        let batch: Vec<(u64, &Source)> = (next..=end)
            .flat_map(|c| sources.iter().map(move |s| (c, s)))
            .collect();
        next = end + 1;
        seed(&mut db, &batch, &masks)?;
        db.conn()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .map_err(|e| e.to_string())?;
        add_batch_ms += timed(&format!("add batch {}", batch.len()), &mut handler)?;
    }

    // WAL에 남은 쪽까지 더해야 실제 크기다(본 파일만 재면 체크포인트 전에는 몇 KiB로 나온다).
    let size: u64 = ["", "-wal"]
        .iter()
        .filter_map(|suffix| std::fs::metadata(format!("{}{suffix}", db_path.display())).ok())
        .map(|m| m.len())
        .sum();
    println!("db {} KiB", size / 1024);
    // 측정 결과 패널(mod)과 이후 비교가 읽는 결과 파일.
    let json = format!(
        "{{\"files\":{},\"cold_ms\":{cold_ms},\"steady_ms\":{steady_ms},\"add_ms\":{add_ms},\"checkpoint_ms\":{checkpoint_ms},\"delete_ms\":{delete_ms},\"add_batch_ms\":{add_batch_ms},\"db_bytes\":{size}}}
",
        jobs.len()
    );
    std::fs::write(work.join("bench.json"), json).map_err(|e| e.to_string())?;
    Ok(())
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("dupesift_daemon=info")),
        )
        .with_target(false)
        .init();
    let args: Vec<String> = std::env::args().collect();
    let (Some(src), Some(work), Some(copies)) = (
        args.get(1),
        args.get(2),
        args.get(3).and_then(|c| c.parse::<u64>().ok()),
    ) else {
        eprintln!("usage: scaled_match_bench <eval.db> <work_dir> <copies>");
        return ExitCode::from(2);
    };
    match run(Path::new(src), Path::new(work), copies) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
