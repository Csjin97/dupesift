use super::{VolumeReadGates, adaptive_volume_capacity, initial_volume_cap, percentile_u64};
use dupesift_core::types::NormalizedPath;

#[test]
fn volume_counts_one_hash_pass_per_small_file_in_a_pair() {
    use crate::indexing::{
        Cancel, FfmpegBinaries, FilesRepo, IndexingWorker, NewFile, mtime_nanos,
    };

    let dir = tempfile::tempdir().unwrap();
    let bytes = b"synthetic hash input";
    let peer = dir.path().join("peer.mp4");
    let path = dir.path().join("current.mp4");
    for file in [&peer, &path] {
        std::fs::write(file, bytes).unwrap();
    }
    let size = bytes.len() as u64;
    let db = dupesift_db::open_in_memory().unwrap();
    FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(&peer),
            size_bytes: i64::try_from(size).unwrap(),
            mtime_ns: mtime_nanos(&std::fs::metadata(&peer).unwrap()),
            ..Default::default()
        })
        .unwrap();
    let mut worker = IndexingWorker::new(
        db,
        FfmpegBinaries::new("unused-ffmpeg".into(), "unused-ffprobe".into()),
        8,
        8,
        "scan".into(),
        || 1,
        std::sync::Arc::default(),
    );
    let normalized = NormalizedPath::new(&path);
    let mut prepared = worker.prepare_index(&normalized, false).unwrap().unwrap();
    let key = &prepared.storage_key;
    let recorded = || {
        worker.volume_read_gates.gates.lock().unwrap()[key]
            .window
            .bytes
    };
    assert_eq!(recorded(), size);
    let updates = worker
        .resolve_size_peers(
            &normalized,
            &path,
            &prepared.meta,
            &mut prepared.content_hash,
            &mut prepared.quick_hash,
            Cancel::default(),
            prepared.volume_read.as_ref().map(|_| key),
        )
        .unwrap();
    assert_eq!(updates.len(), 1);
    assert_eq!(recorded(), 2 * size);
}

#[test]
fn unknown_storage_starts_with_a_conservative_limit() {
    assert_eq!(
        initial_volume_cap(crate::storage::StorageClass::Unknown, 64),
        crate::storage::hdd_io_budget_value().min(64),
    );
    assert_eq!(
        super::initial_volume_cap_for(
            crate::storage::StorageClass::Hdd,
            64,
            4,
            crate::storage::HddMode::Off
        ),
        64
    );
    assert_eq!(
        super::initial_volume_cap_for(
            crate::storage::StorageClass::Unknown,
            64,
            4,
            crate::storage::HddMode::Auto
        ),
        4
    );
}

#[test]
fn gradual_latency_drift_reduces_capacity_against_long_baseline() {
    let mut baseline = Some(100);
    let mut cap = 8;
    for latency in [115, 132, 152, 175] {
        cap = adaptive_volume_capacity(
            crate::storage::StorageClass::Unknown,
            cap,
            64,
            baseline,
            Some(latency),
            1,
            0,
        );
        baseline = super::long_read_latency(baseline, Some(latency));
    }
    assert!(cap < 8, "점진적 지연 증가도 감속해야 한다");
    assert_eq!(
        super::maximum_volume_cap(crate::storage::StorageClass::Unknown, 64),
        64
    );
}

#[test]
fn registered_roots_use_longest_prefix_without_merging_distinct_gates() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("nested");
    let gates = VolumeReadGates::new(8);
    let parent_key = crate::storage::storage_key(dir.path());
    let child_key = crate::storage::storage_key(std::path::Path::new("Z:/synthetic-volume"));
    *gates.roots.lock().unwrap() = vec![
        super::StorageRoot::plain(
            NormalizedPath::new(dir.path()),
            parent_key.clone(),
            crate::storage::StorageClass::Hdd,
        ),
        super::StorageRoot::plain(
            NormalizedPath::new(&nested),
            child_key.clone(),
            crate::storage::StorageClass::Unknown,
        ),
    ];
    assert_eq!(gates.gate_for(&nested.join("clip.mp4")).0, child_key);
    assert_eq!(gates.gate_for(&dir.path().join("clip.mp4")).0, parent_key);
}

#[test]
fn capacity_decreases_only_when_reads_get_slower_or_fail() {
    // MiB당 읽기 시간이 25% 넘게 늘면 줄인다.
    assert_eq!(
        adaptive_volume_capacity(
            crate::storage::StorageClass::Hdd,
            4,
            8,
            Some(100),
            Some(130),
            0,
            0,
        ),
        3
    );
    // 읽기 오류가 있으면 줄인다.
    assert_eq!(
        adaptive_volume_capacity(
            crate::storage::StorageClass::Hdd,
            4,
            8,
            Some(100),
            Some(100),
            0,
            1,
        ),
        3
    );
    // 처리량·디코드 시간은 보지 않으므로, 읽기가 건강하면 줄이지 않는다.
    assert_eq!(
        adaptive_volume_capacity(
            crate::storage::StorageClass::Hdd,
            4,
            8,
            Some(100),
            Some(110),
            0,
            0,
        ),
        4
    );
}

#[test]
fn hdd_can_reach_one_stream_when_latency_regresses() {
    assert_eq!(
        adaptive_volume_capacity(
            crate::storage::StorageClass::Hdd,
            2,
            8,
            Some(100),
            Some(500),
            0,
            3,
        ),
        1
    );
    // A maximum of one remains one.
    assert_eq!(
        adaptive_volume_capacity(
            crate::storage::StorageClass::Hdd,
            1,
            1,
            Some(100),
            Some(500),
            0,
            1,
        ),
        1
    );
}

#[test]
fn ssd_keeps_the_existing_two_stream_floor() {
    assert_eq!(
        adaptive_volume_capacity(
            crate::storage::StorageClass::Ssd,
            2,
            8,
            Some(100),
            Some(500),
            0,
            3,
        ),
        2
    );
    assert_eq!(
        adaptive_volume_capacity(crate::storage::StorageClass::Ssd, 1, 8, None, None, 0, 0,),
        2
    );
}

#[test]
fn unknown_storage_keeps_two_streams_so_one_stuck_nas_read_cannot_stall_everything() {
    assert_eq!(
        adaptive_volume_capacity(
            crate::storage::StorageClass::Unknown,
            2,
            8,
            Some(100),
            Some(500),
            0,
            3,
        ),
        2
    );
    assert_eq!(
        adaptive_volume_capacity(
            crate::storage::StorageClass::Unknown,
            1,
            8,
            None,
            None,
            0,
            0,
        ),
        2
    );
}

#[test]
fn capacity_grows_with_demand_when_reads_are_healthy() {
    assert_eq!(
        adaptive_volume_capacity(
            crate::storage::StorageClass::Unknown,
            1,
            6,
            Some(100),
            Some(105),
            2_000,
            0,
        ),
        2
    );
    assert_eq!(
        adaptive_volume_capacity(
            crate::storage::StorageClass::Ssd,
            6,
            6,
            Some(100),
            Some(100),
            50,
            0,
        ),
        6
    );
    // 거절이 없으면 그대로.
    assert_eq!(
        adaptive_volume_capacity(
            crate::storage::StorageClass::Ssd,
            3,
            6,
            Some(100),
            Some(100),
            0,
            0,
        ),
        3
    );
}

#[test]
fn first_window_preserves_current_capacity() {
    assert_eq!(
        adaptive_volume_capacity(
            crate::storage::StorageClass::Unknown,
            4,
            8,
            None,
            Some(100),
            0,
            0,
        ),
        4
    );
}

#[test]
fn percentile_handles_empty_and_sorted_samples() {
    assert_eq!(percentile_u64(&[], 95), None);
    assert_eq!(percentile_u64(&[40, 10, 30, 20], 95), Some(30));
    assert_eq!(percentile_u64(&[40, 10, 30, 20], 100), Some(40));
}

#[test]
fn raising_mode_ceiling_restores_the_device_limit_immediately() {
    let path = std::env::temp_dir();
    let gates = VolumeReadGates::new(1);
    let (_, gate) = gates.gate_for(&path);
    assert_eq!(gate.snapshot().1, 1);

    gates.set_ceiling(4);

    let expected = initial_volume_cap(crate::storage::classify_path(&path), 4);
    assert_eq!(gate.snapshot().1, expected);
}

fn synthetic_union_root(
    root: &std::path::Path,
    fallback: &str,
    union_fs: crate::storage::UnionFs,
) -> super::StorageRoot {
    super::StorageRoot {
        path: NormalizedPath::new(root),
        key: crate::storage::StorageKey::synthetic(fallback),
        class: crate::storage::StorageClass::Hdd,
        union_fs: Some(union_fs),
        probe: std::sync::Arc::default(),
    }
}

#[test]
fn union_root_separates_gates_per_backing_disk_and_shares_across_roots() {
    use crate::storage::{StorageKey, UnionFs, UnionMemberLookup};
    use std::path::Path;

    let gates = VolumeReadGates::new(8);
    let movies = Path::new("/mnt/user/movies");
    let tv = Path::new("/mnt/user/tv");
    *gates.roots.lock().unwrap() = vec![
        synthetic_union_root(movies, "scanroot:movies", UnionFs::Shfs),
        synthetic_union_root(tv, "scanroot:tv", UnionFs::Shfs),
    ];

    let (disk1_key, disk1_gate) = gates.gate_for_with_resolver(&movies.join("a.mp4"), |_, fs| {
        assert_eq!(fs, UnionFs::Shfs);
        UnionMemberLookup::Resolved(StorageKey::synthetic("shfs:disk1"))
    });
    let (disk2_key, disk2_gate) = gates.gate_for_with_resolver(&movies.join("b.mp4"), |_, _| {
        UnionMemberLookup::Resolved(StorageKey::synthetic("shfs:disk2"))
    });
    let (tv_disk1_key, tv_disk1_gate) = gates
        .gate_for_with_resolver(&tv.join("ep1.mp4"), |_, _| {
            UnionMemberLookup::Resolved(StorageKey::synthetic("shfs:disk1"))
        });

    assert_eq!(disk1_key.as_str(), "shfs:disk1");
    assert_eq!(disk2_key.as_str(), "shfs:disk2");
    assert_eq!(tv_disk1_key, disk1_key);
    assert!(std::sync::Arc::ptr_eq(&disk1_gate, &tv_disk1_gate));
    assert!(!std::sync::Arc::ptr_eq(&disk1_gate, &disk2_gate));
    assert_eq!(
        gates.class_for(&disk1_key),
        crate::storage::StorageClass::Hdd
    );
    assert_eq!(
        gates.class_for(&disk2_key),
        crate::storage::StorageClass::Hdd
    );

    // Saturating disk1's lane must leave disk2 free for concurrent reads.
    disk1_gate.set_capacity(1);
    disk2_gate.set_capacity(1);
    let _held = disk1_gate.try_acquire().unwrap();
    assert!(disk1_gate.try_acquire().is_none());
    assert!(disk2_gate.try_acquire().is_some());
}

#[test]
fn union_disk_lookup_caches_resolved_paths_and_clears_on_root_reload() {
    use crate::storage::{StorageKey, UnionFs, UnionMemberLookup};
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let gates = VolumeReadGates::new(4);
    let root = Path::new("/mnt/user/media");
    *gates.roots.lock().unwrap() =
        vec![synthetic_union_root(root, "scanroot:media", UnionFs::Shfs)];
    let file = root.join("clip.mp4");
    let probes = AtomicUsize::new(0);

    let (first, _) = gates.gate_for_with_resolver(&file, |_, _| {
        probes.fetch_add(1, Ordering::Relaxed);
        UnionMemberLookup::Resolved(StorageKey::synthetic("shfs:disk3"))
    });
    let (second, _) = gates.gate_for_with_resolver(&file, |_, _| {
        probes.fetch_add(1, Ordering::Relaxed);
        UnionMemberLookup::Resolved(StorageKey::synthetic("shfs:disk9"))
    });
    assert_eq!(first.as_str(), "shfs:disk3");
    assert_eq!(second.as_str(), "shfs:disk3");
    assert_eq!(probes.load(Ordering::Relaxed), 1);

    // Reloading scan roots clears cached backing-disk mappings.
    gates.set_scan_roots(&[]);
    assert!(gates.union_disk_cache.lock().unwrap().is_empty());
}

#[test]
fn union_lookup_degrades_to_per_root_gate_and_latches_only_without_prior_success() {
    use crate::storage::{StorageKey, UnionFs, UnionMemberLookup};
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Case 1: Unsupported on every file (0 prior successes) -> falls back to scanroot and latches off.
    let gates = VolumeReadGates::new(4);
    let root = Path::new("/mnt/user/media");
    *gates.roots.lock().unwrap() =
        vec![synthetic_union_root(root, "scanroot:media", UnionFs::Shfs)];
    let probes = AtomicUsize::new(0);
    for idx in 0..12 {
        let file = root.join(format!("file_{idx}.mp4"));
        let (key, _) = gates.gate_for_with_resolver(&file, |_, _| {
            probes.fetch_add(1, Ordering::Relaxed);
            UnionMemberLookup::Unsupported("operation not supported".into())
        });
        assert_eq!(key.as_str(), "scanroot:media");
    }
    assert_eq!(
        probes.load(Ordering::Relaxed),
        super::UNION_PROBE_UNSUPPORTED_LIMIT as usize
    );

    // Case 2: Once any file resolves, a stray Unsupported/Missing/Transient only falls back for that file.
    let gates2 = VolumeReadGates::new(4);
    *gates2.roots.lock().unwrap() =
        vec![synthetic_union_root(root, "scanroot:media", UnionFs::Shfs)];
    let (ok_key, _) = gates2.gate_for_with_resolver(&root.join("ok.mp4"), |_, _| {
        UnionMemberLookup::Resolved(StorageKey::synthetic("shfs:disk1"))
    });
    assert_eq!(ok_key.as_str(), "shfs:disk1");

    for idx in 0..10 {
        let (fallback, _) = gates2
            .gate_for_with_resolver(&root.join(format!("link_{idx}.mp4")), |_, _| {
                UnionMemberLookup::Unsupported("symlink outside shfs".into())
            });
        assert_eq!(fallback.as_str(), "scanroot:media");
    }
    let (missing, _) =
        gates2.gate_for_with_resolver(&root.join("missing.mp4"), |_, _| UnionMemberLookup::Missing);
    assert_eq!(missing.as_str(), "scanroot:media");
    let (transient, _) = gates2.gate_for_with_resolver(&root.join("vanished.mp4"), |_, _| {
        UnionMemberLookup::Transient("no such file".into())
    });
    assert_eq!(transient.as_str(), "scanroot:media");

    // Subsequent normal file still resolves to its physical disk.
    let (disk4, _) = gates2.gate_for_with_resolver(&root.join("after.mp4"), |_, _| {
        UnionMemberLookup::Resolved(StorageKey::synthetic("shfs:disk4"))
    });
    assert_eq!(disk4.as_str(), "shfs:disk4");
}
