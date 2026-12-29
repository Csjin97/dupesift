use dupesift_core::{decode, encode};
use dupesift_ipc::protocol::{
    Action, ActionResult, ClipOverlap, ClusterStats, ClusterSummary, CrossGroupConflict,
    DaemonSettings, DeleteRequest, DeleteResult, FailedTask, FileDetail, GroupRole, IpcError,
    IpcErrorKind, ParamMap, ProgressSnapshot, Request, Response, ReviewDecision, ReviewStatus,
    RunState, TrustLevel, UndoResult,
};

fn round_trip_request(request: &Request) {
    let bytes = encode(request).expect("encode request");
    let decoded: Request = decode(&bytes).expect("decode request");
    assert_eq!(&decoded, request);
}

fn round_trip_response(response: &Response) {
    let bytes = encode(response).expect("encode response");
    let decoded: Response = decode(&bytes).expect("decode response");
    assert_eq!(&decoded, response);
}

#[test]
fn p3_settings_and_progress_defaults_are_backward_compatible() {
    assert_eq!(
        DaemonSettings::default().folder_match_mode,
        dupesift_ipc::FolderMatchMode::All
    );
    assert!(ProgressSnapshot::default().roots.is_empty());
}

#[test]
fn learned_analysis_setting_defaults_to_off_and_enables_precise_scan() {
    let off = DaemonSettings::default();
    assert!(!off.learned_analysis_enabled);
    assert!(!off.precise_scan_enabled());

    let on = DaemonSettings {
        learned_analysis_enabled: true,
        ..DaemonSettings::default()
    };
    assert!(on.precise_scan_enabled());
}

#[test]
#[allow(clippy::too_many_lines)]
fn every_request_variant_round_trips() {
    round_trip_request(&Request::Progress);
    round_trip_request(&Request::Action(Action::Rescan {
        path: "/library/movies".to_owned(),
    }));
    round_trip_request(&Request::Action(Action::MoveToTrash(DeleteRequest {
        group_id: 7,
        file_ids: vec![11, 12],
        confirm_best: false,
    })));
    round_trip_request(&Request::Action(Action::DeletePermanent(DeleteRequest {
        group_id: 7,
        file_ids: vec![13],
        confirm_best: true,
    })));
    round_trip_request(&Request::Action(Action::ReplaceWithLink {
        request: DeleteRequest {
            group_id: 7,
            file_ids: vec![13],
            confirm_best: false,
        },
        kind: dupesift_ipc::LinkKind::Symbolic,
    }));
    round_trip_request(&Request::Action(Action::ResolveMissingHold {
        dir_key: "c:/videos/gone".to_owned(),
        revision: 2,
        action: dupesift_ipc::MissingHoldAction::ConfirmRemoved,
    }));
    round_trip_request(&Request::ListMissingHolds);
    round_trip_request(&Request::PartialOverlaps {
        group_ids: vec![9, 10],
    });
    round_trip_request(&Request::GetSettings);
    round_trip_request(&Request::Action(Action::SetSettings(vec![
        dupesift_ipc::protocol::SettingChange::AddFolders(vec!["C:/videos".into()]),
        dupesift_ipc::protocol::SettingChange::IdleWorkerCount(None),
    ])));
    round_trip_request(&Request::Action(Action::ClearLearnedEmbeddings));
    round_trip_request(&Request::Action(Action::SetPrecisePaused { paused: true }));
    round_trip_request(&Request::ClusterSummaries {
        trust: Some(TrustLevel::VeryLikely),
        limit: 30,
        offset: 60,
        review: None,
    });
    round_trip_request(&Request::ClusterSummaries {
        trust: None,
        limit: 0,
        offset: 0,
        review: None,
    });
    round_trip_request(&Request::ClusterStats {
        trust: Some(TrustLevel::Possible),
        review: Some(ReviewStatus::Hold),
    });
    round_trip_request(&Request::ClusterStats {
        trust: None,
        review: None,
    });
    round_trip_request(&Request::Action(Action::SetReviewDecision {
        file_ids: vec![1, 2, 3],
        decision: ReviewDecision::NotDuplicate,
    }));
    round_trip_request(&Request::Action(Action::ClearReviewDecision {
        file_ids: vec![4, 5],
    }));
    round_trip_request(&Request::FailedTasks { limit: 50 });
    round_trip_request(&Request::FailedTasks { limit: 0 });
    round_trip_request(&Request::CrossGroupConflicts { group_ids: vec![7] });
    round_trip_request(&Request::FolderStats);
    round_trip_request(&Request::Action(Action::UndoLastDelete {
        expected_batch_id: None,
    }));
    round_trip_request(&Request::Action(Action::UndoLastDelete {
        expected_batch_id: Some(41),
    }));
    round_trip_request(&Request::Action(Action::ForceRescan {
        path: "/library/movies".to_owned(),
    }));
    round_trip_request(&Request::OperationArtifactList);
    round_trip_request(&Request::OperationArtifactPreview {
        artifact_ids: vec!["backup-1".to_owned(), "archive-2".to_owned()],
    });
    round_trip_request(&Request::ListRedownloads);
    round_trip_request(&Request::ListHwaccelDevices);
    round_trip_request(&Request::Action(Action::ExportDiagnostics {
        dest: "/synthetic/diagnostics.zip".to_owned(),
    }));
    for action in [
        Action::StartAll,
        Action::PauseAll,
        Action::StopAll,
        Action::ResetAll,
    ] {
        round_trip_request(&Request::Action(action));
    }
    round_trip_request(&Request::Action(Action::OperationArtifactCleanup {
        preview_token: "token-1".to_owned(),
        confirmed: true,
    }));
    round_trip_request(&Request::Action(Action::DeleteRedownloaded {
        file_ids: vec![5, 6],
        permanent: false,
    }));
}

#[test]
fn artifact_redownload_and_device_responses_round_trip() {
    use dupesift_ipc::protocol::{
        HwaccelDevice, OperationArtifactCleanupEntry, OperationArtifactCleanupResult,
        OperationArtifactCleanupStatus, OperationArtifactKind, OperationArtifactPreview,
        OperationArtifactSummary, Redownload,
    };
    let summary = OperationArtifactSummary {
        artifact_id: "backup-1".to_owned(),
        operation_id: Some("op-7".to_owned()),
        kind: OperationArtifactKind::Backup,
        size_bytes: 4_096,
        cleanup_allowed: false,
        blocked_reason: Some("in_use".to_owned()),
    };
    round_trip_response(&Response::OperationArtifactList(vec![
        summary.clone(),
        OperationArtifactSummary {
            artifact_id: "archive-2".to_owned(),
            operation_id: None,
            kind: OperationArtifactKind::OriginalArchive,
            size_bytes: 0,
            cleanup_allowed: true,
            blocked_reason: None,
        },
    ]));
    round_trip_response(&Response::OperationArtifactPreview(
        OperationArtifactPreview {
            preview_token: "token-1".to_owned(),
            expires_at_unix_ms: 1_700_000_000_000,
            total_bytes: 4_096,
            artifacts: vec![summary],
        },
    ));
    for status in [
        OperationArtifactCleanupStatus::Completed,
        OperationArtifactCleanupStatus::Partial,
        OperationArtifactCleanupStatus::Rejected,
    ] {
        round_trip_response(&Response::OperationArtifactCleanup(
            OperationArtifactCleanupResult {
                attempt_id: "attempt-1".to_owned(),
                status,
                entries: vec![OperationArtifactCleanupEntry {
                    artifact_id: "unverified-3".to_owned(),
                    deleted_files: 2,
                    remaining_files: 1,
                    error_code: Some("locked".to_owned()),
                }],
            },
        ));
    }
    round_trip_response(&Response::Redownloads(vec![Redownload {
        file_id: 5,
        path: "/synthetic/again.mp4".to_owned(),
        size_bytes: 1_024,
        deleted_at: 1_700_000_000,
        deleted_path: "/synthetic/first.mp4".to_owned(),
    }]));
    round_trip_response(&Response::HwaccelDevices(vec![
        HwaccelDevice {
            id: "0".to_owned(),
            label: "Synthetic GPU".to_owned(),
            available: true,
            reason: None,
        },
        HwaccelDevice {
            id: "1".to_owned(),
            label: "Missing GPU".to_owned(),
            available: false,
            reason: Some("driver".to_owned()),
        },
    ]));
}

#[test]
#[allow(clippy::too_many_lines)]
fn every_response_variant_round_trips() {
    round_trip_response(&Response::Progress(ProgressSnapshot {
        pending: 12,
        running: 1,
        done: 9_000,
        failed: 3,
        cpu_usage_permille: 125,
        rss_bytes: 104_857_600,
        throughput_bytes_per_sec: 1_500_000,
        pending_bytes: 6_400_000_000,
        current_files: vec![
            "C:/videos/movie.mkv".to_owned(),
            "C:/videos/대용량 영상.mp4".to_owned(),
        ],
        partial_pending: 7,
        partial_running: 1,
        partial_done: 5,
        partial_skipped: std::collections::BTreeMap::from([
            ("unsupported-codec".to_owned(), 2),
            ("duration-cap".to_owned(), 1),
        ]),
        partial_failed: 4,
        folder_scanning: false,
        scan_discovered: 0,
        pass_done: 4,
        pass_total: 16,
        pass_started_at: 1_700_000_000,
        last_pass_finished_at: 1_699_999_000,
        last_pass_processed: 2,
        last_pass_failed: 1,
        last_pass_outcome: dupesift_ipc::protocol::PassOutcome::Failed,
        groups_revision: 42,
        run_state: RunState::Running,
        run_generation: 3,
        roots: vec![dupesift_ipc::RootProgress {
            root: "C:/videos".to_owned(),
            pending: 12,
            done: 9000,
            failed: 3,
        }],
        missing_holds: 1,
        precise_pending: 5,
        precise_done: 6,
        precise_failed: 1,
        precise_phase: dupesift_ipc::PrecisePhase::Verifying,
        precise_unavailable_reason: Some("ONNX Runtime could not load".into()),
        precise_last_pass_finished_at: 1_700_000_000,
        precise_paused: true,
        gpu_inference_fallback_reason: Some("GPU check crashed (exit 0xC0000005)".into()),
    }));
    round_trip_response(&Response::MissingHolds(vec![dupesift_ipc::MissingHold {
        dir_key: "c:/videos/gone".to_owned(),
        dir_path: "C:/videos/Gone".to_owned(),
        file_count: 3,
        revision: 2,
        first_seen_at: 1_700_000_000,
        last_seen_at: 1_700_000_100,
        last_online_at: None,
    }]));

    round_trip_response(&Response::Action(ActionResult {
        accepted: true,
        detail: "enqueued task 7".to_owned(),
        code: Some("ENQUEUED".to_owned()),
        params: [("id".to_owned(), "7".to_owned())].into_iter().collect(),
    }));
    round_trip_response(&Response::Error(IpcError::new(
        IpcErrorKind::NotFound,
        "group.not_found",
        "no such group",
    )));
    let mut with_params = IpcError::from_core(
        IpcErrorKind::Internal,
        &dupesift_core::Error::Busy(dupesift_core::BusyKind::DatabaseLocked),
    );
    with_params
        .params
        .insert("path".to_owned(), "/library/a.mp4".to_owned());
    assert_eq!(with_params.code, "busy.database_locked");
    round_trip_response(&Response::Error(with_params));
    round_trip_response(&Response::Delete(DeleteResult {
        ok: true,
        removed_file_ids: vec![11, 12],
        reclaimed_bytes: 1_456_789,
        detail: "2개 파일을 휴지통으로 이동했습니다.".to_owned(),
        batch_id: Some(41),
        reject_code: None,
        code: Some("DELETE_SUCCESS".to_owned()),
        params: [("count".to_owned(), "2".to_owned())].into_iter().collect(),
    }));
    round_trip_response(&Response::Delete(DeleteResult {
        ok: false,
        removed_file_ids: Vec::new(),
        reclaimed_bytes: 0,
        detail: String::new(),
        batch_id: None,
        reject_code: Some("DELETE_ALL".to_owned()),
        code: Some("DELETE_ALL".to_owned()),
        params: ParamMap::new(),
    }));
    round_trip_response(&Response::PartialOverlaps(vec![ClipOverlap {
        clip_file_id: 43,
        source_file_id: 42,
        matched_scenes: 9,
        clip_scenes: 12,
        start_ms: 30_000,
        end_ms: 90_000,
        clip_start_ms: 0,
        clip_end_ms: 60_000,
        intro_outro: false,
    }]));
    round_trip_response(&Response::PartialOverlaps(Vec::new()));
    round_trip_response(&Response::Settings {
        settings: DaemonSettings::default(),
        log_filter: dupesift_ipc::LogFilterStatus::default(),
    });
    round_trip_response(&Response::Settings {
        settings: DaemonSettings {
            scan_folders: vec!["C:/a".to_owned(), "D:/b".to_owned()],
            auto_index: true,
            exclude_rules: vec![".trash".to_owned()],
            run_on_boot: true,
            cpu_throttle: dupesift_ipc::CpuThrottle::Eco,
            best_copy_mode: dupesift_ipc::BestCopyMode::Archival,
            idle_worker_count: None,
            cpu_cores: 32,
            indexing_enabled: true,
            hwaccel_decode: false,
            gpu_inference: false,
            decode_file_budget_minutes: dupesift_core::DEFAULT_DECODE_FILE_BUDGET_MINUTES,
            folder_match_mode: dupesift_ipc::FolderMatchMode::All,
            hwaccel_device: None,
            learned_analysis_enabled: false,
            log_level: None,
        },
        log_filter: dupesift_ipc::LogFilterStatus::default(),
    });
    round_trip_response(&Response::LearnedEmbeddingsCleared(42));
    round_trip_response(&Response::PrecisePaused(true));
    round_trip_response(&Response::ClusterSummaries(vec![
        ClusterSummary {
            cluster_id: 1,
            representative_trust: TrustLevel::Exact,
            best_file_id: Some(1),
            intro_outro: false,
            members: Vec::new(),
            review_status: ReviewStatus::Unreviewed,
            origin: None,
            learned_grades: Vec::new(),
            group_best: Vec::new(),
        },
        ClusterSummary {
            cluster_id: 9,
            representative_trust: TrustLevel::Possible,
            best_file_id: None,
            intro_outro: true,
            members: Vec::new(),
            review_status: ReviewStatus::Done,
            origin: Some("learned".to_owned()),
            learned_grades: Vec::new(),
            group_best: Vec::new(),
        },
    ]));
    round_trip_response(&Response::ClusterSummaries(Vec::new()));
    round_trip_response(&Response::ClusterStats(ClusterStats::default()));
    round_trip_response(&Response::FailedTasks(vec![
        FailedTask {
            task_id: 7,
            path: "/library/broken.mkv".to_owned(),
            reason: "decode error: invalid stream".to_owned(),
            attempts: 3,
        },
        FailedTask {
            task_id: 8,
            path: String::new(),
            reason: "task failed".to_owned(),
            attempts: 1,
        },
    ]));
    round_trip_response(&Response::FailedTasks(Vec::new()));
    round_trip_response(&Response::CrossGroupConflicts(vec![CrossGroupConflict {
        file_id: 42,
        path: "/library/movies/keep-or-clip.mp4".to_owned(),
        memberships: vec![
            GroupRole {
                group_id: 1,
                trust: TrustLevel::Exact,
                is_best: true,
            },
            GroupRole {
                group_id: 9,
                trust: TrustLevel::Possible,
                is_best: false,
            },
        ],
    }]));
    round_trip_response(&Response::CrossGroupConflicts(Vec::new()));
    round_trip_response(&Response::FolderStats(Vec::new()));
    round_trip_response(&Response::Undo(UndoResult {
        ok: true,
        group_id: Some(7),
        restored_file_ids: vec![11, 12],
        missing_paths: vec!["/library/movies/still-in-trash.mp4".to_owned()],
        detail: "2개 파일을 복원했습니다.".to_owned(),
        code: Some("UNDO_RESTORED_SOME_SKIPPED".to_owned()),
        params: [
            ("restored".to_owned(), "2".to_owned()),
            ("skipped".to_owned(), "1".to_owned()),
        ]
        .into_iter()
        .collect(),
    }));
    round_trip_response(&Response::Undo(UndoResult {
        ok: false,
        group_id: None,
        restored_file_ids: Vec::new(),
        missing_paths: Vec::new(),
        detail: "되돌릴 삭제 내역이 없습니다.".to_owned(),
        code: Some("UNDO_NO_HISTORY".to_owned()),
        params: ParamMap::new(),
    }));
}

#[test]
fn file_detail_thumbnail_round_trips_both_states() {
    for thumbnail in [Some("data:image/jpeg;base64,/9j/4AAQ".to_owned()), None] {
        let detail = FileDetail {
            file_id: 7,
            path: "/library/clip.mp4".to_owned(),
            size_bytes: 1024,
            width: Some(1920),
            height: Some(1080),
            duration_ms: Some(60_000),
            bitrate_bps: Some(8_000_000),
            codec: Some("h264".to_owned()),
            container: Some("mp4".to_owned()),
            is_best: false,
            thumbnail: thumbnail.clone(),
            thumbnail_revision: "0123456789abcdef".to_owned(),
        };
        let bytes = encode(&detail).expect("encode detail");
        let decoded: FileDetail = decode(&bytes).expect("decode detail");
        assert_eq!(decoded.thumbnail, thumbnail);
        assert_eq!(decoded, detail);
    }
}

#[test]
fn first_request_variant_encodes_to_a_single_byte() {
    assert_eq!(encode(&Request::Progress).expect("encode"), vec![0]);
}

#[test]
fn decoding_garbage_is_an_error_not_a_panic() {
    let err = decode::<Request>(&[0xFF, 0xFF, 0xFF]).expect_err("garbage must fail");
    assert!(
        matches!(err, dupesift_core::Error::Serialization(_)),
        "expected Serialization error, got {err:?}"
    );
}

#[test]
fn protocol_v65_review_undo_and_cluster_search_round_trip() {
    let pair = dupesift_ipc::protocol::ReviewPairDecision {
        file_a: 1,
        file_b: 2,
        decision: dupesift_ipc::protocol::ReviewDecision::Hold,
    };
    round_trip_request(&Request::ReviewPairDecisions {
        groups: vec![vec![1, 2]],
    });
    round_trip_request(&Request::Action(Action::RestoreReviewDecisions {
        groups: vec![vec![1, 2]],
        decisions: vec![pair],
    }));
    for apply in [false, true] {
        round_trip_request(&Request::Action(Action::RelocateFolder {
            old: "/synthetic/old".into(),
            new: "/synthetic/new".into(),
            apply,
        }));
    }
    round_trip_request(&Request::Action(Action::SuggestRelocation {
        new: "/synthetic/new".into(),
    }));
    round_trip_response(&Response::ReviewPairDecisions(vec![pair]));
    round_trip_request(&Request::ClusterSearch {
        trust: None,
        review: Some(dupesift_ipc::protocol::ReviewStatus::Hold),
        search: Some("clip".into()),
        sort: Some(dupesift_ipc::protocol::ClusterSort::MaxSize),
        limit: 30,
        offset: 60,
    });
    round_trip_request(&Request::ClusterSearchStats {
        trust: None,
        review: None,
        search: Some("clip".into()),
    });
}

#[test]
fn protocol_v66_reclaimable_sort_and_keep_redownloads_round_trip() {
    round_trip_request(&Request::ClusterSearch {
        trust: None,
        review: None,
        search: None,
        sort: Some(dupesift_ipc::protocol::ClusterSort::Reclaimable),
        limit: 30,
        offset: 0,
    });
    round_trip_request(&Request::Action(Action::KeepRedownloads {
        file_ids: vec![7, 9],
    }));
}

#[test]
fn keep_undo_round_trip() {
    let undo_token = "a".repeat(64);
    round_trip_response(&Response::RedownloadsKept {
        files: 2,
        undo_token: undo_token.clone(),
    });
    round_trip_request(&Request::Action(Action::UndoKeepRedownloads { undo_token }));
}

#[test]
fn protocol_v69_match_rate_sort_and_extra_similar_count_round_trip() {
    use dupesift_ipc::protocol::{ClusterMemberDetail, ClusterSort, ClusterSummary, ReviewStatus};

    for sort in [ClusterSort::MatchRateDesc, ClusterSort::MatchRateAsc] {
        round_trip_request(&Request::ClusterSearch {
            trust: Some(TrustLevel::Possible),
            review: None,
            search: None,
            sort: Some(sort),
            limit: 30,
            offset: 0,
        });
    }

    round_trip_response(&Response::ClusterSummaries(vec![ClusterSummary {
        cluster_id: 10,
        representative_trust: TrustLevel::VeryLikely,
        best_file_id: Some(1),
        intro_outro: false,
        members: vec![ClusterMemberDetail {
            file: FileDetail {
                file_id: 1,
                path: "/synthetic/a.mp4".into(),
                size_bytes: 1000,
                width: Some(1920),
                height: Some(1080),
                duration_ms: Some(60_000),
                bitrate_bps: Some(100_000),
                codec: Some("h264".into()),
                container: Some("mp4".into()),
                is_best: true,
                thumbnail: None,
                thumbnail_revision: "r1".into(),
            },
            trust: TrustLevel::VeryLikely,
            group_id: 10,
            extra_similar_count: 2,
        }],
        review_status: ReviewStatus::Unreviewed,
        origin: None,
        learned_grades: vec![],
        group_best: vec![],
    }]));
}

#[test]
fn cluster_changes_round_trip() {
    use dupesift_ipc::protocol::{ClusterChanges, ClusterLocation, ClusterPage, ClusterQuery};
    let query = ClusterQuery {
        trust: None,
        review: ReviewStatus::Unreviewed,
        search: Some("sample".into()),
        sort: None,
    };
    round_trip_request(&Request::ClusterPage {
        query: query.clone(),
        limit: 30,
        offset: 0,
    });
    round_trip_request(&Request::ClusterChanges {
        query: query.clone(),
        base_token: "v1".into(),
        limit: None,
    });
    round_trip_request(&Request::ClusterChanges {
        query,
        base_token: "v1".into(),
        limit: Some(300),
    });
    round_trip_request(&Request::ClusterLocate {
        group_id: 7,
        reviews: vec![ReviewStatus::Unreviewed, ReviewStatus::Done],
    });
    round_trip_request(&Request::CountRedownloads);
    round_trip_response(&Response::RedownloadCount(3));
    round_trip_response(&Response::ClusterLocation(None));
    round_trip_response(&Response::ClusterLocation(Some(ClusterLocation {
        review: ReviewStatus::Hold,
        index: 12,
        total: 40,
        view_token: "v1".into(),
        revision: 2,
    })));
    round_trip_response(&Response::ClusterPage(ClusterPage {
        view_token: "v1".into(),
        revision: 1,
        total: 0,
        items: vec![],
    }));
    for changes in [
        ClusterChanges::Reset,
        ClusterChanges::Unchanged {
            base_token: "v1".into(),
        },
        ClusterChanges::Delta {
            base_token: "v1".into(),
            next_token: "v2".into(),
            revision: 2,
            total: 0,
            tab_counts: dupesift_ipc::ClusterTabCounts::default(),
            removed_ids: vec![1],
            upserts: vec![],
        },
    ] {
        round_trip_response(&Response::ClusterChanges(changes));
    }
}

#[test]
fn protocol_v58_version_and_comparison_evidence_contract() {
    use dupesift_ipc::protocol::{
        AlignmentContinuity, AudioMatchStatus, ComparisonEvidenceKind, ComparisonEvidenceSummary,
        ComparisonFramePair, ComparisonFrameSide, ComparisonSceneSample, ComparisonSegment,
        LogFilterStatus, LogLevel, MAX_SAFE_TIMESTAMP_MS, PROTOCOL_VERSION, PictureMatchSource,
        is_valid_timestamp_ms,
    };

    // The production compatibility gate is covered by app/src/daemon.test.ts.
    assert_eq!(PROTOCOL_VERSION, 76);
    round_trip_request(&Request::ClusterTabCounts {
        trust: None,
        review: dupesift_ipc::protocol::ReviewStatus::Unreviewed,
    });
    round_trip_request(&Request::ClusterTabCounts {
        trust: Some(TrustLevel::Exact),
        review: dupesift_ipc::protocol::ReviewStatus::Hold,
    });
    round_trip_response(&Response::ClusterTabCounts(
        dupesift_ipc::ClusterTabCounts {
            all: 10,
            exact: 4,
            very_likely: 3,
            possible: 3,
            unreviewed: 6,
            hold: 2,
            done: 2,
        },
    ));
    round_trip_request(&Request::Action(Action::BulkSetReviewDecision {
        groups: vec![vec![1, 2], vec![3, 4, 5]],
        decision: dupesift_ipc::protocol::ReviewDecision::KeepBoth,
    }));
    round_trip_request(&Request::Action(Action::BulkClearReviewDecision {
        groups: vec![vec![1, 2], vec![3, 4]],
    }));

    round_trip_response(&Response::Progress(ProgressSnapshot {
        precise_phase: dupesift_ipc::PrecisePhase::Unavailable,
        precise_unavailable_reason: Some("Precise model is unavailable".into()),
        ..ProgressSnapshot::default()
    }));

    assert!(is_valid_timestamp_ms(0));
    assert!(is_valid_timestamp_ms(MAX_SAFE_TIMESTAMP_MS));
    assert!(!is_valid_timestamp_ms(MAX_SAFE_TIMESTAMP_MS + 1));
    assert!(!is_valid_timestamp_ms(u64::MAX));

    round_trip_request(&Request::ComparisonEvidence {
        left_file_id: 10,
        right_file_id: 20,
    });

    round_trip_response(&Response::ComparisonEvidence(None));
    round_trip_response(&Response::ComparisonEvidence(Some(ComparisonFramePair {
        left: ComparisonFrameSide {
            file_id: 10,
            timestamp_ms: 2_000,
            thumbnail_revision: "rev-left".to_owned(),
        },
        right: ComparisonFrameSide {
            file_id: 20,
            timestamp_ms: 7_000,
            thumbnail_revision: "rev-right".to_owned(),
        },
        kind: ComparisonEvidenceKind::SceneMatch,
        alignment: None,
        segments: vec![ComparisonSegment {
            left_start_ms: 2_000,
            left_end_ms: 12_000,
            right_start_ms: 7_000,
            right_end_ms: 17_000,
            matched_scenes: 5,
            total_scenes: 6,
            intro_outro: false,
        }],
        summary: ComparisonEvidenceSummary {
            picture_source: PictureMatchSource::Phash,
            matched_scenes: 5,
            total_scenes: 6,
            audio_status: AudioMatchStatus::Confirmed,
            audio_similarity_x1000: Some(912),
            continuity: AlignmentContinuity::Continuous,
            max_gap_ms: 2_000,
            static_background_caution: true,
        },
        differing_scenes: vec![ComparisonSceneSample {
            left_timestamp_ms: 24_000,
            right_timestamp_ms: 29_000,
            left_thumbnail_revision: "rev-left-24000".to_owned(),
            right_thumbnail_revision: "rev-right-29000".to_owned(),
        }],
    })));
    round_trip_response(&Response::Settings {
        settings: DaemonSettings {
            log_level: Some(LogLevel::Debug),
            ..DaemonSettings::default()
        },
        log_filter: LogFilterStatus {
            default_level: LogLevel::Debug.into(),
            env_default_level: Some(LogLevel::Info.into()),
            has_operator_directives: true,
        },
    });
}

#[test]
fn protocol_v73_group_best_round_trip() {
    use dupesift_ipc::protocol::{
        BestCopyMode, BestCopyReason, GroupBest, ModeBestIds, ModeBestReasons, ReviewStatus,
    };

    let group_best = vec![
        GroupBest {
            group_id: 10,
            by_mode: ModeBestIds {
                archival: Some(1),
                space_saving: Some(2),
                max_quality: Some(2),
                min_size: Some(3),
                compatible: Some(1),
                max_resolution: Some(1),
            },
            reason_by_mode: ModeBestReasons {
                archival: Some(BestCopyReason::LikelyOriginal),
                space_saving: Some(BestCopyReason::Bitrate),
                max_quality: Some(BestCopyReason::Sharpness),
                min_size: Some(BestCopyReason::Size),
                compatible: Some(BestCopyReason::Encoder),
                max_resolution: Some(BestCopyReason::Pixels),
            },
        },
        GroupBest {
            group_id: 11,
            by_mode: ModeBestIds {
                archival: Some(4),
                space_saving: Some(4),
                max_quality: Some(4),
                min_size: Some(4),
                compatible: Some(4),
                max_resolution: Some(4),
            },
            reason_by_mode: ModeBestReasons {
                archival: Some(BestCopyReason::SingleCopy),
                space_saving: Some(BestCopyReason::Dct),
                max_quality: Some(BestCopyReason::Bpp),
                min_size: Some(BestCopyReason::Id),
                compatible: None,
                max_resolution: None,
            },
        },
    ];
    assert_eq!(group_best[0].by_mode.get(BestCopyMode::MinSize), Some(3));
    assert_eq!(
        group_best[0].reason_by_mode.get(BestCopyMode::Archival),
        Some(BestCopyReason::LikelyOriginal)
    );

    let summary = ClusterSummary {
        cluster_id: 10,
        representative_trust: TrustLevel::Exact,
        best_file_id: Some(1),
        intro_outro: false,
        members: Vec::new(),
        review_status: ReviewStatus::Unreviewed,
        origin: None,
        learned_grades: Vec::new(),
        group_best,
    };
    round_trip_response(&Response::ClusterSummaries(vec![summary]));
}
