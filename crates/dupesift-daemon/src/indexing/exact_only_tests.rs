use super::*;
fn drain_visual_backfill(w: &mut IndexingWorker) {
    let mut processed = 0;
    while let Some(task) = TaskQueueRepo::new(w.db.conn())
        .dequeue_next("scan", 100)
        .unwrap()
    {
        let change = ChangeTask::from_payload(task.payload.as_ref().unwrap()).unwrap();
        if processed < 2 {
            assert_eq!(change.change, ChangeKind::Upsert);
        }
        w.handle_change(&change, task.id).unwrap();
        TaskQueueRepo::new(w.db.conn())
            .mark_done(task.id, 100)
            .unwrap();
        processed += 1;
        assert!(processed < 8);
    }
}

#[allow(clippy::too_many_lines)]
fn restart_then_enable_visual(partial: bool) {
    struct Handler;
    impl crate::TaskHandler for Handler {
        fn handle(&mut self, _: &Task) -> Result<()> {
            Ok(())
        }
    }
    // CI keeps the pinned bundle under vendor/ffmpeg, not on PATH (Linux CI failed with resolve()).
    let bins = find_test_ffmpeg_binaries().expect("핀 FFmpeg가 필요하다");
    let dir = tempfile::tempdir().unwrap();
    let source =
        dupesift_synth::render_source(&bins, dir.path(), "source", "testsrc", 1500, 160, 90, 24, 6)
            .unwrap();
    let copy = dir.path().join("copy.mp4");
    std::fs::copy(&source, &copy).unwrap();
    let db_path = dir.path().join("restart.db");
    let mut w = worker();
    w.db = dupesift_db::open_file(&db_path).unwrap();
    AnalysisStateRepo::new(w.db.conn())
        .apply_requirements(0, true, false, false)
        .unwrap();
    for path in [&source, &copy] {
        index(&mut w, &NormalizedPath::new(path));
    }
    for task in TaskQueueRepo::new(w.db.conn())
        .list_by_state(dupesift_db::repo::TaskState::Pending)
        .unwrap()
    {
        TaskQueueRepo::new(w.db.conn())
            .mark_done(task.id, 100)
            .unwrap();
    }
    let files = FilesRepo::new(w.db.conn()).list_active().unwrap();
    let ids: Vec<_> = files.iter().map(|f| f.id).collect();
    assert!(files.iter().all(|f| f.codec.is_none()));
    let group = DuplicateGroupsRepo::new(w.db.conn())
        .create(TrustLevel::Exact, 100)
        .unwrap();
    for &id in &ids {
        DuplicateGroupsRepo::new(w.db.conn())
            .add_member(group, id)
            .unwrap();
    }
    ReviewDecisionsRepo::new(w.db.conn())
        .set_for_files(&ids, dupesift_db::repo::ReviewDecision::KeepBoth, 100)
        .unwrap();
    drop(w);

    let mut w = worker();
    w.db = dupesift_db::open_file(&db_path).unwrap();
    w.bins = bins;
    let control = crate::ThrottleControl::default();
    let requirements = crate::AnalysisRequirements::new(true, !partial, partial).unwrap();
    control.queue_analysis_requirements(requirements);
    crate::apply_pending_analysis_requirements(
        &mut w.db,
        &mut Handler,
        &control,
        true,
        "scan",
        100,
    )
    .unwrap();
    w.set_analysis_requirements(control.analysis_requirements());
    crate::watcher::BackfillFeeder::default()
        .feed_due(
            &mut w.db,
            "scan",
            100,
            &control,
            control.analysis_requirements(),
            true,
        )
        .unwrap();
    drain_visual_backfill(&mut w);
    crate::watcher::enqueue_analysis_backfill(&mut w.db, "scan", 100, w.analysis_requirements)
        .unwrap();
    for id in ids {
        assert!(
            FingerprintsRepo::new(w.db.conn())
                .get(id)
                .unwrap()
                .is_some()
        );
        assert!(
            AnalysisStateRepo::new(w.db.conn())
                .has_current_evidence(id)
                .unwrap()
        );
    }
    assert_eq!(
        DuplicateGroupsRepo::new(w.db.conn())
            .list_members(group)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        ReviewDecisionsRepo::new(w.db.conn())
            .list_valid()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn exact_only_restart_then_enable_reencoded_queues_missing_visual() {
    restart_then_enable_visual(false);
}

#[test]
fn enable_partial_after_hash_only_completes_base_and_partial() {
    restart_then_enable_visual(true);
}

#[test]
fn queued_partial_rechecks_already_acquired_evidence_without_decode() {
    let dir = tempfile::tempdir().unwrap();
    let path = NormalizedPath::new(dir.path().join("already-partial.mp4"));
    std::fs::write(path.to_native_path(), b"synthetic").unwrap();
    let mut w = worker();
    w.set_analysis_requirements(crate::AnalysisRequirements::new(true, false, true).unwrap());
    let id = FilesRepo::new(w.db.conn())
        .insert(&NewFile {
            path: path.clone(),
            ..Default::default()
        })
        .unwrap();
    FingerprintsRepo::new(w.db.conn())
        .upsert(&Fingerprint {
            file_id: id,
            tier1_global: vec![1],
            tier2_temporal: Some(vec![2]),
            format_version: u32::from(FORMAT_VERSION),
            created_at: 0,
        })
        .unwrap();
    FingerprintsRepo::new(w.db.conn())
        .set_partial(
            id,
            &dupesift_fingerprint::format::encode_tier2(
                &dupesift_fingerprint::Tier2Fingerprint::default(),
            )
            .unwrap(),
        )
        .unwrap();
    assert!(w.partial_fingerprint_file(&path).is_ok());
}

#[test]
fn partial_without_base_is_noop_and_keeps_missing_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let path = NormalizedPath::new(dir.path().join("missing-base.mp4"));
    std::fs::write(path.to_native_path(), b"synthetic").unwrap();
    let mut w = worker();
    w.set_analysis_requirements(crate::AnalysisRequirements::new(true, false, true).unwrap());
    let id = FilesRepo::new(w.db.conn())
        .insert(&NewFile {
            path: path.clone(),
            ..Default::default()
        })
        .unwrap();
    assert!(w.partial_fingerprint_file(&path).is_ok());
    assert!(
        FingerprintsRepo::new(w.db.conn())
            .get(id)
            .unwrap()
            .is_none()
    );
}

fn worker() -> IndexingWorker {
    let mut worker = IndexingWorker::new(
        dupesift_db::open_in_memory().unwrap(),
        FfmpegBinaries::new("missing-ffmpeg".into(), "missing-ffprobe".into()),
        8,
        8,
        "scan".into(),
        || 100,
        Arc::default(),
    );
    worker.set_analysis_requirements(crate::AnalysisRequirements::new(true, false, false).unwrap());
    worker
}
#[test]
fn peer_hash_transaction_restores_a_decision_waiting_on_both_peers() {
    use dupesift_db::repo::{ReviewDecision, StagingReviewDecision};
    let mut w = worker();
    let hash = Blake3Hash::from_bytes([7; 32]);
    let paths = ["/synthetic/a.mp4", "/synthetic/b.mp4"];
    let updates = paths.map(|name| {
        let path = NormalizedPath::new(name);
        let id = FilesRepo::new(w.db.conn())
            .insert(&NewFile {
                path: path.clone(),
                size_bytes: 19,
                mtime_ns: 3,
                ..Default::default()
            })
            .unwrap();
        (
            path,
            PeerHashUpdate {
                id,
                size_bytes: 19,
                mtime_ns: 3,
                quick_hash: hash,
                quick_hash_version: dupesift_fingerprint::QUICK_HASH_VERSION,
                content_hash: Some(hash),
            },
        )
    });
    let repo = ReviewDecisionsRepo::new(w.db.conn());
    repo.insert_staging(&[StagingReviewDecision {
        path_a: paths[0].into(),
        path_b: paths[1].into(),
        decision: ReviewDecision::Hold,
        a_size_bytes: 19,
        a_mtime_ns: 3,
        b_size_bytes: 19,
        b_mtime_ns: 3,
        a_hash: Some(vec![7; 32]),
        b_hash: Some(vec![7; 32]),
        decided_at: 8,
        status: "pending".into(),
        applied_at: None,
    }])
    .unwrap();
    w.db.transaction(|conn| apply_peer_hashes(conn, &updates, 20))
        .unwrap();
    assert_eq!(
        ReviewDecisionsRepo::new(w.db.conn())
            .get_valid_for_pair(updates[0].1.id, updates[1].1.id)
            .unwrap(),
        Some(ReviewDecision::Hold)
    );
}

#[test]
fn peer_hash_reads_hold_both_gates_and_release_them_on_failure() {
    let worker = worker();
    let path = std::path::PathBuf::from("/lib/synthetic-peer.mp4");
    let (_, volume) = worker.volume_read_gates.gate_for(&path);
    let result: Result<()> = worker.hash_read(&path, Cancel::default(), None, |_| {
        assert_eq!(worker.seq_read_gate.snapshot().0, 1);
        assert_eq!(volume.snapshot().0, 1);
        Err(Error::Cancelled)
    });
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!(worker.seq_read_gate.snapshot().0, 0);
    assert_eq!(volume.snapshot().0, 0);
}

#[test]
fn busy_peer_volume_releases_source_for_retry() {
    use crate::storage::{StorageClass, StorageKey};
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let mut w = worker();
    let peer = NormalizedPath::new(dir.path().join("peer.mp4"));
    let source = NormalizedPath::new(dir.path().join("source.mp4"));
    *w.volume_read_gates.roots.lock().unwrap() = [&peer, &source]
        .into_iter()
        .map(|path| {
            StorageRoot::plain(
                path.clone(),
                StorageKey::synthetic(path.as_str()),
                StorageClass::Hdd,
            )
        })
        .collect();
    w.volume_read_gates.set_ceiling(1);
    for path in [&peer, &source] {
        std::fs::write(path.to_native_path(), b"identical bytes").unwrap();
    }
    index(&mut w, &peer);
    let (_, peer_gate) = w.volume_read_gates.gate_for(&peer.to_native_path());
    let (_, source_gate) = w.volume_read_gates.gate_for(&source.to_native_path());
    let occupied = peer_gate.try_acquire_owned().unwrap();
    let prepared = w.prepare_index(&source, false).unwrap().unwrap();
    assert_eq!(source_gate.snapshot(), (1, 1));
    let id = task(&w);
    let (done, completed) = mpsc::channel::<()>();
    let result = std::thread::scope(|scope| {
        scope.spawn(move || {
            // Bound the regression test even if analysis waits for the occupied volume.
            let _ = completed.recv_timeout(Duration::from_secs(3));
            drop(occupied);
        });
        let result = w.analyze_index(prepared, id);
        drop(done);
        result
    });
    assert!(matches!(
        result,
        Err(Error::Busy(dupesift_core::BusyKind::SequentialReadGate))
    ));
    assert_eq!(source_gate.snapshot(), (0, 1));
    w.index_file(&source, false, id).unwrap();
    for path in [&peer, &source] {
        let row = FilesRepo::new(w.db.conn())
            .find_by_path(path)
            .unwrap()
            .unwrap();
        assert_eq!(
            row.content_hash,
            Some(Blake3Hash::from_bytes(
                *blake3::hash(b"identical bytes").as_bytes()
            ))
        );
    }
}

#[test]
fn busy_peer_volume_yields_before_hashing_the_whole_source() {
    use crate::storage::{StorageClass, StorageKey};

    // Larger than the whole-file quick hash limit, so matching quick hashes need full reads.
    let len = usize::try_from(dupesift_fingerprint::QUICK_HASH_WHOLE_FILE_MAX).unwrap() + 4096;
    let bytes: Vec<u8> = (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect();
    let dir = tempfile::tempdir().unwrap();
    let mut w = worker();
    let peer = NormalizedPath::new(dir.path().join("peer.mp4"));
    let source = NormalizedPath::new(dir.path().join("source.mp4"));
    *w.volume_read_gates.roots.lock().unwrap() = [&peer, &source]
        .into_iter()
        .map(|path| {
            StorageRoot::plain(
                path.clone(),
                StorageKey::synthetic(path.as_str()),
                StorageClass::Hdd,
            )
        })
        .collect();
    w.volume_read_gates.set_ceiling(1);
    for path in [&peer, &source] {
        std::fs::write(path.to_native_path(), &bytes).unwrap();
    }
    // The peer row already has a current quick hash but no full hash: the matching pair needs a
    // full read of both files.
    let peer_fs = peer.to_native_path();
    let size = u64::try_from(len).unwrap();
    let (_, peer_quick) =
        dupesift_fingerprint::quick_and_full_hash_file(&peer_fs, size, || false, |_| {}).unwrap();
    FilesRepo::new(w.db.conn())
        .insert(&NewFile {
            path: peer.clone(),
            size_bytes: i64::try_from(size).unwrap(),
            mtime_ns: mtime_nanos(&std::fs::metadata(&peer_fs).unwrap()),
            quick_hash: Some(peer_quick),
            quick_hash_version: Some(dupesift_fingerprint::QUICK_HASH_VERSION),
            ..Default::default()
        })
        .unwrap();
    let (peer_key, peer_gate) = w.volume_read_gates.gate_for(&peer_fs);
    let occupied = peer_gate.try_acquire_owned().unwrap();
    let mut prepared = w.prepare_index(&source, false).unwrap().unwrap();
    let key = prepared.storage_key.clone();
    let recorded = || w.volume_read_gates.gates.lock().unwrap()[&key].window.bytes;
    let after_prepare = recorded();

    let result = w.resolve_size_peers(
        &source,
        &source.to_native_path(),
        &prepared.meta,
        &mut prepared.content_hash,
        &mut prepared.quick_hash,
        Cancel::default(),
        prepared.volume_read.as_ref().map(|_| &key),
    );

    assert!(matches!(
        result,
        Err(Error::Busy(dupesift_core::BusyKind::SequentialReadGate))
    ));
    assert_eq!(
        recorded(),
        after_prepare,
        "a busy peer volume must yield before the source is hashed in full"
    );
    assert!(prepared.content_hash.is_none());
    drop(occupied);

    // With the peer's full hash cached, only the source still needs a full read.
    let full = Blake3Hash::from_bytes(*blake3::hash(&bytes).as_bytes());
    w.db.conn()
        .execute(
            "UPDATE files SET content_hash = ?1 WHERE path_key = ?2",
            rusqlite::params![full.as_bytes().as_slice(), peer.compare_key()],
        )
        .unwrap();
    w.volume_read_gates.gates.lock().unwrap().remove(&peer_key);
    let updates = w
        .resolve_size_peers(
            &source,
            &source.to_native_path(),
            &prepared.meta,
            &mut prepared.content_hash,
            &mut prepared.quick_hash,
            Cancel::default(),
            prepared.volume_read.as_ref().map(|_| &key),
        )
        .unwrap();
    assert!(updates.is_empty());
    assert_eq!(prepared.content_hash, Some(full));
    assert!(
        !w.volume_read_gates
            .gates
            .lock()
            .unwrap()
            .contains_key(&peer_key)
    );
}

#[test]
fn peer_hash_wait_is_cancellable_without_reading() {
    let worker = worker();
    worker.seq_read_gate.set_capacity(1);
    let _held = worker.seq_read_gate.try_acquire().unwrap();
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| cancelled.store(true, Ordering::Release));
        let result = worker.hash_read(
            std::env::temp_dir().as_path(),
            Cancel {
                pause: Some(&cancelled),
                removal: None,
                read_throttle: None,
            },
            None,
            |_| -> Result<()> { panic!("취소된 대기 뒤 파일을 읽으면 안 된다") },
        );
        assert!(matches!(result, Err(Error::Cancelled)));
    });
}

fn task(worker: &IndexingWorker) -> i64 {
    TaskQueueRepo::new(worker.db.conn())
        .enqueue(&dupesift_db::repo::NewTask {
            kind: "scan".into(),
            priority: 0,
            payload: None,
            enqueued_at: 100,
            size_bytes: 0,
        })
        .unwrap()
}
fn index(worker: &mut IndexingWorker, path: &NormalizedPath) {
    let id = task(worker);
    worker.index_file(path, false, id).unwrap();
}
#[test]
fn visual_reindex_refreshes_evidence_through_persist_record() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = worker();
    w.set_analysis_requirements(crate::AnalysisRequirements::default());
    let path = NormalizedPath::new(dir.path().join("visual.mp4"));
    for bytes in [b"first".as_slice(), b"changed content".as_slice()] {
        std::fs::write(path.to_native_path(), bytes).unwrap();
        let analyzed = AnalyzedIndex {
            backfill: None,
            requirements: w.analysis_requirements,
            meta: std::fs::metadata(path.to_native_path()).unwrap(),
            path: path.clone(),
            content_hash: None,
            quick_hash: Some(
                dupesift_fingerprint::quick_hash_file(
                    &path.to_native_path(),
                    bytes.len() as u64,
                    || false,
                    |_| {},
                )
                .unwrap(),
            ),
            visual: Some(VisualAnalysis {
                metadata: VideoMetadata {
                    container: dupesift_parser::ContainerKind::Mp4,
                    codec: dupesift_core::types::Codec::H264,
                    resolution: dupesift_core::types::Resolution {
                        width: 16,
                        height: 16,
                    },
                    duration: None,
                    fps_x1000: None,
                    has_b_frames: None,
                    bitrate_bps: None,
                    encoder_tags: None,
                    display_rotation_degrees: None,
                    hevc_10bit_420: false,
                },
                artifacts: FingerprintArtifacts {
                    partial_blob: None,
                    tier1_blob: vec![1],
                    tier2_blob: vec![2],
                    edge_hash: 0,
                    center_crop_phash: 0,
                    laplacian_variance: None,
                    dct_energy: None,
                    bpp: None,
                },
            }),
            captured_thumb: None,
            audio_fingerprint: None,
            learned: None,
            _flight: w.single_flight.begin((1, None), || false).unwrap(),
        };
        let id = task(&w);
        let file = IndexingWorker::persist_record(w.db.conn(), &analyzed, id, 100).unwrap();
        assert_eq!(
            dupesift_db::repo::ProgressRepo::new(w.db.conn())
                .totals()
                .unwrap()
                .done,
            1
        );
        assert!(
            AnalysisStateRepo::new(w.db.conn())
                .has_current_evidence(file)
                .unwrap()
        );
        assert!(w.prepare_index(&path, false).unwrap().is_none());
        assert_eq!(
            FilesRepo::new(w.db.conn()).count_active_indexed().unwrap(),
            1
        );
        assert_eq!(
            dupesift_db::repo::ProgressRepo::new(w.db.conn())
                .totals()
                .unwrap()
                .indexed_bytes,
            bytes.len() as u64
        );
    }
}

#[test]
fn twin_reindex_refreshes_evidence() {
    let mut w = worker();
    w.set_analysis_requirements(crate::AnalysisRequirements::default());
    let hash = Blake3Hash::from_bytes([7; 32]);
    let twin_path = NormalizedPath::new("/synthetic/source.mp4");
    let file = FilesRepo::new(w.db.conn())
        .insert(&NewFile {
            path: twin_path.clone(),
            size_bytes: 10,
            mtime_ns: 1,
            content_hash: Some(hash),
            ..NewFile::default()
        })
        .unwrap();
    let fp = Fingerprint {
        file_id: file,
        tier1_global: vec![1],
        tier2_temporal: Some(vec![2]),
        format_version: 1,
        created_at: 0,
    };
    FingerprintsRepo::new(w.db.conn()).upsert(&fp).unwrap();
    let twin = FilesRepo::new(w.db.conn())
        .find_by_path(&twin_path)
        .unwrap()
        .unwrap();
    let path = NormalizedPath::new("/synthetic/copy.mp4");
    for identity in [(10, 1), (20, 2)] {
        w.index_as_twin_copy(&path, &twin, &fp, identity, (hash, None), None)
            .unwrap();
        let copy = FilesRepo::new(w.db.conn())
            .find_by_path(&path)
            .unwrap()
            .unwrap();
        assert!(
            AnalysisStateRepo::new(w.db.conn())
                .has_current_evidence(copy.id)
                .unwrap()
        );
        assert_eq!(
            dupesift_db::repo::ProgressRepo::new(w.db.conn())
                .totals()
                .unwrap()
                .done,
            2
        );
    }
}

fn seed_reuse_candidate(
    worker: &IndexingWorker,
    path: &NormalizedPath,
    bytes: &[u8],
    content_hash: Option<Blake3Hash>,
) -> FileId {
    let id = FilesRepo::new(worker.db.conn())
        .insert(&NewFile {
            path: path.clone(),
            size_bytes: i64::try_from(bytes.len()).unwrap(),
            mtime_ns: 1,
            content_hash,
            ..NewFile::default()
        })
        .unwrap();
    FingerprintsRepo::new(worker.db.conn())
        .upsert(&Fingerprint {
            file_id: id,
            tier1_global: vec![1],
            tier2_temporal: Some(vec![2]),
            format_version: u32::from(FORMAT_VERSION),
            created_at: 0,
        })
        .unwrap();
    id
}

#[test]
fn moved_file_does_not_reuse_deleted_previous_record() {
    let dir = tempfile::tempdir().unwrap();
    let bytes =
        vec![0x5a; usize::try_from(dupesift_fingerprint::QUICK_HASH_WHOLE_FILE_MAX).unwrap() + 1];
    let old_path = NormalizedPath::new(dir.path().join("old-name.mp4"));
    let new_path = NormalizedPath::new(dir.path().join("new-name.mp4"));
    std::fs::write(new_path.to_native_path(), &bytes).unwrap();
    let mut w = worker();
    w.set_analysis_requirements(crate::AnalysisRequirements::default());
    let old_id = seed_reuse_candidate(
        &w,
        &old_path,
        &bytes,
        Some(Blake3Hash::from_bytes(*blake3::hash(&bytes).as_bytes())),
    );
    FilesRepo::new(w.db.conn())
        .mark_deleted(old_id, 10)
        .unwrap();

    let result = w.index_file(&new_path, false, task(&w));
    assert!(
        result.is_ok(),
        "the moved bytes should reuse the deleted predecessor's fingerprint: {result:?}"
    );
}

#[test]
fn moved_file_does_not_reuse_active_previous_record_without_full_hash() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = b"moved hashless video bytes";
    let old_path = NormalizedPath::new(dir.path().join("gone.mp4"));
    let new_path = NormalizedPath::new(dir.path().join("present.mp4"));
    std::fs::write(new_path.to_native_path(), bytes).unwrap();
    let mut w = worker();
    w.set_analysis_requirements(crate::AnalysisRequirements::default());
    seed_reuse_candidate(&w, &old_path, bytes, None);

    let result = w.index_file(&new_path, false, task(&w));
    assert!(
        result.is_err(),
        "a missing hashless predecessor has no content proof and must fall back to decode"
    );
    assert!(
        FilesRepo::new(w.db.conn())
            .find_by_path(&new_path)
            .unwrap()
            .is_none(),
        "the new path must not receive the predecessor's fingerprint without a matching full hash"
    );
}

#[test]
fn different_same_size_content_does_not_reuse_deleted_previous_record() {
    let dir = tempfile::tempdir().unwrap();
    let len = usize::try_from(dupesift_fingerprint::QUICK_HASH_WHOLE_FILE_MAX).unwrap() + 1;
    let previous = vec![0x31; len];
    let replacement = vec![0x72; len];
    assert_eq!(previous.len(), replacement.len());
    let old_path = NormalizedPath::new(dir.path().join("old-name.mp4"));
    let new_path = NormalizedPath::new(dir.path().join("new-name.mp4"));
    std::fs::write(new_path.to_native_path(), &replacement).unwrap();
    let mut w = worker();
    w.set_analysis_requirements(crate::AnalysisRequirements::default());
    let old_id = seed_reuse_candidate(
        &w,
        &old_path,
        &previous,
        Some(Blake3Hash::from_bytes(*blake3::hash(&previous).as_bytes())),
    );
    FilesRepo::new(w.db.conn())
        .mark_deleted(old_id, 10)
        .unwrap();

    let result = w.index_file(&new_path, false, task(&w));
    assert!(
        result.is_err(),
        "different bytes with the same size must decode instead of reusing the old fingerprint"
    );
    assert!(
        FilesRepo::new(w.db.conn())
            .find_by_path(&new_path)
            .unwrap()
            .is_none()
    );
}

#[test]
fn stale_format_deleted_previous_record_does_not_donate_fingerprint() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = b"moved old-format video bytes";
    let old_path = NormalizedPath::new(dir.path().join("old-name.mp4"));
    let new_path = NormalizedPath::new(dir.path().join("new-name.mp4"));
    std::fs::write(new_path.to_native_path(), bytes).unwrap();
    let mut w = worker();
    w.set_analysis_requirements(crate::AnalysisRequirements::default());
    let old_id = seed_reuse_candidate(
        &w,
        &old_path,
        bytes,
        Some(Blake3Hash::from_bytes(*blake3::hash(bytes).as_bytes())),
    );
    FingerprintsRepo::new(w.db.conn())
        .upsert(&Fingerprint {
            file_id: old_id,
            tier1_global: vec![1],
            tier2_temporal: Some(vec![2]),
            format_version: u32::from(FORMAT_VERSION - 1),
            created_at: 0,
        })
        .unwrap();
    FilesRepo::new(w.db.conn())
        .mark_deleted(old_id, 10)
        .unwrap();

    let result = w.index_file(&new_path, false, task(&w));
    assert!(
        result.is_err(),
        "a deleted predecessor from an older fingerprint format must decode"
    );
    assert!(
        FilesRepo::new(w.db.conn())
            .find_by_path(&new_path)
            .unwrap()
            .is_none()
    );
}

#[test]
fn directory_rename_remove_before_recovery_upsert_redecodes_file() {
    let dir = tempfile::tempdir().unwrap();
    let old_dir = dir.path().join("old-folder");
    let new_dir = dir.path().join("new-folder");
    std::fs::create_dir(&old_dir).unwrap();
    let old_path = NormalizedPath::new(old_dir.join("clip.mp4"));
    let bytes = b"renamed folder video bytes";
    std::fs::write(old_path.to_native_path(), bytes).unwrap();
    let mut w = worker();
    w.set_analysis_requirements(crate::AnalysisRequirements::default());
    seed_reuse_candidate(
        &w,
        &old_path,
        bytes,
        Some(Blake3Hash::from_bytes(*blake3::hash(bytes).as_bytes())),
    );

    std::fs::rename(&old_dir, &new_dir).unwrap();
    w.purge_file(&NormalizedPath::new(&old_dir)).unwrap();
    let new_path = NormalizedPath::new(new_dir.join("clip.mp4"));
    let result = w.index_file(&new_path, false, task(&w));

    assert!(
        result.is_ok(),
        "directory recovery Upsert should reuse the row removed with the old folder: {result:?}"
    );
}

#[test]
fn obsolete_sample_and_same_metadata_replacement_require_new_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = worker();
    w.db.conn()
        .execute(
            "UPDATE analysis_requirements SET reencoded_enabled=0, partial_enabled=0",
            [],
        )
        .unwrap();
    let disk = dir.path().join("replace.mp4");
    let path = NormalizedPath::new(&disk);
    std::fs::write(&disk, b"first").unwrap();
    index(&mut w, &path);
    let record = FilesRepo::new(w.db.conn())
        .find_by_path(&path)
        .unwrap()
        .unwrap();
    w.db.conn()
        .execute(
            "UPDATE files SET quick_hash_version=1 WHERE id=?1",
            [record.id.0],
        )
        .unwrap();
    assert!(w.prepare_index(&path, false).unwrap().is_some());
    index(&mut w, &path);
    assert!(w.prepare_index(&path, false).unwrap().is_none());
    let original_time = std::fs::metadata(&disk).unwrap().modified().unwrap();
    std::fs::write(&disk, b"other").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&disk)
        .unwrap()
        .set_modified(original_time)
        .unwrap();
    index(&mut w, &path);
    let new = FilesRepo::new(w.db.conn())
        .find_by_path(&path)
        .unwrap()
        .unwrap();
    assert_ne!(record.quick_hash, new.quick_hash);
    assert_eq!(new.quick_hash_version, Some(2));
    assert_eq!(record.mtime_ns, new.mtime_ns);
    assert!(w.prepare_index(&path, false).unwrap().is_none());
}

#[test]
fn exact_only_late_same_size_peer_hashes_both_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = worker();
    let a = NormalizedPath::new(dir.path().join("a.mp4"));
    let b = NormalizedPath::new(dir.path().join("b.mp4"));
    std::fs::write(a.to_native_path(), b"identical bytes").unwrap();
    index(&mut w, &a);
    assert!(
        FilesRepo::new(w.db.conn())
            .find_by_path(&a)
            .unwrap()
            .unwrap()
            .content_hash
            .is_none()
    );
    let queue = RegroupQueueRepo::new(w.db.conn());
    queue.acknowledge(&queue.snapshot().unwrap()).unwrap();
    std::fs::write(b.to_native_path(), b"identical bytes").unwrap();
    index(&mut w, &b);
    let repo = FilesRepo::new(w.db.conn());
    let a = repo.find_by_path(&a).unwrap().unwrap();
    let b = repo.find_by_path(&b).unwrap().unwrap();
    assert!(a.content_hash.is_some());
    assert_eq!(a.content_hash, b.content_hash);
    assert!(a.quick_hash.is_some());
    assert_eq!(a.quick_hash, b.quick_hash);
    let changed = RegroupQueueRepo::new(w.db.conn()).load().unwrap();
    assert_eq!(changed, BTreeSet::from([a.id, b.id]));
    let mut handler = IndexingHandler::new(
        dupesift_db::open_in_memory().unwrap(),
        FfmpegBinaries::new("missing-ffmpeg".into(), "missing-ffprobe".into()),
        || 100,
    );
    handler.worker = w;
    handler.rebuild_near_exact(100, &changed).unwrap();
    assert_eq!(
        DuplicateGroupsRepo::new(handler.worker.db.conn())
            .find_groups_containing(a.id)
            .unwrap()
            .len(),
        1
    );
    let w = handler.worker;
    assert!(
        FingerprintsRepo::new(w.db.conn())
            .get(a.id)
            .unwrap()
            .is_none()
    );
}
#[test]
fn exact_only_quick_hash_mismatch_does_not_read_large_full_hash() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = worker();
    let a = NormalizedPath::new(dir.path().join("a.mp4"));
    let b = NormalizedPath::new(dir.path().join("b.mp4"));
    let size = usize::try_from(dupesift_fingerprint::QUICK_HASH_WHOLE_FILE_MAX + 1).unwrap();
    std::fs::write(a.to_native_path(), vec![0; size]).unwrap();
    index(&mut w, &a);
    std::fs::write(b.to_native_path(), vec![1; size]).unwrap();
    index(&mut w, &b);
    for path in [&a, &b] {
        let file = FilesRepo::new(w.db.conn())
            .find_by_path(path)
            .unwrap()
            .unwrap();
        assert!(file.quick_hash.is_some());
        assert!(file.content_hash.is_none());
    }
}
#[test]
#[cfg(windows)]
fn exact_only_peer_read_busy_retries_without_false_exact() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut w = worker();
    let a = NormalizedPath::new(dir.path().join("a.mp4"));
    let b = NormalizedPath::new(dir.path().join("b.mp4"));
    std::fs::write(a.to_native_path(), b"same bytes").unwrap();
    index(&mut w, &a);
    std::fs::write(b.to_native_path(), b"same bytes").unwrap();
    let prepared = w.prepare_index(&b, false).unwrap().unwrap();
    let locked = std::fs::OpenOptions::new()
        .write(true)
        .share_mode(2 | 4)
        .open(a.to_native_path())
        .unwrap();
    let id = task(&w);
    assert!(matches!(w.analyze_index(prepared, id), Err(Error::Busy(_))));
    assert!(
        FilesRepo::new(w.db.conn())
            .find_by_path(&b)
            .unwrap()
            .is_none()
    );
    drop(locked);
    // peer revision을 다시 확인한 뒤 정상 재시도한다.
    index(&mut w, &a);
    index(&mut w, &b);
    assert!(
        FilesRepo::new(w.db.conn())
            .find_by_path(&b)
            .unwrap()
            .unwrap()
            .content_hash
            .is_some()
    );
}
#[test]
fn exact_only_cancel_or_replace_before_commit_leaves_no_completion() {
    for interruption in 0..3 {
        let dir = tempfile::tempdir().unwrap();
        let mut w = worker();
        let path = NormalizedPath::new(dir.path().join("a.mp4"));
        std::fs::write(path.to_native_path(), b"same bytes").unwrap();
        let control = Arc::new(crate::ThrottleControl::default());
        w.set_cancel_source(control.clone());
        let id = task(&w);
        let p = w.prepare_index(&path, false).unwrap().unwrap();
        let analyzed = w.analyze_index(p, id).unwrap().unwrap();
        if interruption == 1 {
            control.set_indexing_enabled(false);
        } else if interruption == 2 {
            control.mark_roots_removed(&[NormalizedPath::new(dir.path())]);
        } else {
            std::fs::write(path.to_native_path(), b"replacement bytes").unwrap();
        }
        assert!(w.persist_index(analyzed, id).is_err());
        assert!(
            FilesRepo::new(w.db.conn())
                .find_by_path(&path)
                .unwrap()
                .is_none()
        );
    }
}
#[test]
fn exact_only_restart_preserves_unique_size_completion() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("restart.db");
    let mut w = worker();
    w.db = dupesift_db::open_file(&db_path).unwrap();
    let path = NormalizedPath::new(dir.path().join("unique.mp4"));
    std::fs::write(path.to_native_path(), b"unique bytes").unwrap();
    w.db.conn()
        .execute("UPDATE analysis_requirements SET reencoded_enabled=0", [])
        .unwrap();
    index(&mut w, &path);
    assert_eq!(
        dupesift_db::repo::ProgressRepo::new(w.db.conn())
            .totals()
            .unwrap()
            .done,
        1
    );
    // 메모리 크기·flight 캐시가 없는 새 작업자도 완료 증거로 재사용한다.
    drop(w);
    let mut restarted = worker();
    restarted.db = dupesift_db::open_file(&db_path).unwrap();
    assert!(restarted.prepare_index(&path, false).unwrap().is_none());
}

#[test]
fn analysis_boundary_rejects_old_writer_snapshot() {
    struct Handler;
    impl crate::TaskHandler for Handler {
        fn handle(&mut self, _: &Task) -> Result<()> {
            Ok(())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let mut w = worker();
    let path = NormalizedPath::new(dir.path().join("old.mp4"));
    std::fs::write(path.to_native_path(), b"same bytes").unwrap();
    let id = task(&w);
    let p = w.prepare_index(&path, false).unwrap().unwrap();
    let analyzed = w.analyze_index(p, id).unwrap().unwrap();
    let control = crate::ThrottleControl::default();
    control
        .queue_analysis_requirements(crate::AnalysisRequirements::new(true, false, false).unwrap());
    crate::apply_pending_analysis_requirements(&mut w.db, &mut Handler, &control, true, "scan", 0)
        .unwrap();
    assert!(matches!(
        w.persist_index(analyzed, id),
        Err(Error::Cancelled)
    ));
    assert!(
        FilesRepo::new(w.db.conn())
            .find_by_path(&path)
            .unwrap()
            .is_none()
    );
}

#[test]
fn hash_only_twin_is_not_visual_twin_copy() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = worker();
    let a = NormalizedPath::new(dir.path().join("a.mp4"));
    let b = NormalizedPath::new(dir.path().join("b.mp4"));
    std::fs::write(a.to_native_path(), b"same bytes").unwrap();
    index(&mut w, &a);
    let twin = FilesRepo::new(w.db.conn())
        .find_by_path(&a)
        .unwrap()
        .unwrap();
    FingerprintsRepo::new(w.db.conn())
        .upsert(&Fingerprint {
            file_id: twin.id,
            tier1_global: vec![1],
            tier2_temporal: Some(vec![2]),
            format_version: 1,
            created_at: 0,
        })
        .unwrap();
    std::fs::write(b.to_native_path(), b"same bytes").unwrap();
    let id = task(&w);
    let prepared = w.prepare_index(&b, false).unwrap().unwrap();
    let analyzed = w.analyze_index(prepared, id).unwrap().unwrap();
    assert!(analyzed.visual.is_none());
    w.persist_index(analyzed, id).unwrap();
    let b = FilesRepo::new(w.db.conn())
        .find_by_path(&b)
        .unwrap()
        .unwrap();
    assert!(
        FingerprintsRepo::new(w.db.conn())
            .get(b.id)
            .unwrap()
            .is_none()
    );
}
#[test]
fn exact_only_matching_does_not_bootstrap_similarity_indexes() {
    let mut h = IndexingHandler::new(
        dupesift_db::open_in_memory().unwrap(),
        FfmpegBinaries::new("missing-ffmpeg".into(), "missing-ffprobe".into()),
        || 100,
    );
    h.worker
        .set_analysis_requirements(crate::AnalysisRequirements::new(true, false, false).unwrap());
    // visual 경로가 실행되면 사용할 수 없는 지문이다.
    let id = FilesRepo::new(h.worker.db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new("/synthetic/a.mp4"),
            size_bytes: 10,
            ..NewFile::default()
        })
        .unwrap();
    FingerprintsRepo::new(h.worker.db.conn())
        .upsert(&Fingerprint {
            file_id: id,
            tier1_global: vec![1],
            tier2_temporal: Some(vec![2]),
            format_version: 1,
            created_at: 0,
        })
        .unwrap();
    h.rebuild_near_exact(100, &BTreeSet::from([id])).unwrap();
    h.rebuild_whole_file(&BTreeSet::from([id])).unwrap();
    h.rebuild_partial_foreground().unwrap();
    assert!(h.partial_index.is_empty());
    assert_eq!(
        h.worker
            .db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name='partial_mih_postings'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    for table in [
        "near_index_files",
        "near_band_postings",
        "whole_index_files",
        "partial_index_files",
    ] {
        let count: i64 = h
            .worker
            .db
            .conn()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }
    assert_eq!(h.worker.db.conn().query_row("SELECT COUNT(*) FROM system_metadata WHERE key LIKE 'near_%' OR key LIKE 'whole_%' OR key LIKE 'partial_%'", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}
