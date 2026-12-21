use super::{
    Arc, Blake3Hash, Cluster, Database, DuplicateGroupsRepo, FileId, FilePreviewRecord, FilesRepo,
    HashMap, NormalizedPath, Resolution, Result, ThumbnailProvider, TrustLevel, build_clusters,
};
use crate::thumbnails::ThumbnailFrame;

pub(super) const PREWARM_MAX_PER_CLUSTER: usize = 4;
pub(super) const PREWARM_MAX_TOTAL_TARGETS: usize = 24;
pub(super) const PREWARM_CLUSTER_BATCH_SIZE: usize = 12;

/// 프리워밍(미리보기 썸네일 사전 생성) 대상 후보 파일을 선별합니다.
///
/// [성능 특성 및 최적화 범위]:
/// - **개선된 부분**: 과거에는 모든 파일의 미리보기 메타데이터(`list_active_previews`)와
///   모든 그룹의 대표 파일 매핑(`list_picks`)을 전수 로드했으나, 현재는 상위 12개 클러스터 단위로
///   청크 배치 분할하여 대상 후보 파일에 한해 지연 쿼리합니다 (미리보기 DB 조회 부하 대폭 절감).
/// - **남아있는 비용 (다음 최적화 대상)**: `build_clusters(db)`는 여전히 `list_all_with_members`를
///   통해 전체 중복 그룹과 멤버십 관계를 읽어 그래프를 구성합니다. 수만 개 그룹이 존재하는 대규모
///   라이브러리의 경우 전체 클러스터 재구성 비용이 발생하므로, 향후 데몬 수명주기 동안 클러스터 그래프를
///   인메모리 캐싱하거나 변경된 그룹만 증분 클러스터링하는 구조로의 고도화가 권장됩니다.
pub(super) fn select_prewarm_targets(
    db: &Database,
) -> Result<Vec<(NormalizedPath, Blake3Hash, ThumbnailFrame)>> {
    let groups = DuplicateGroupsRepo::new(db.conn());
    let files = FilesRepo::new(db.conn());
    let clusters = build_clusters(db)?;

    let mut targets = Vec::new();

    for cluster_chunk in clusters.chunks(PREWARM_CLUSTER_BATCH_SIZE) {
        // 프리워밍 전용 제한 배치 조회:
        // 현재 순회 대상 12개 클러스터에 속한 그룹과 멤버 파일만 선별하여 배치 쿼리합니다.
        // 기존 선택 순서 및 대표 파일 우선순위는 100% 보존됩니다.
        let batch_group_ids: Vec<i64> = cluster_chunk
            .iter()
            .flat_map(|cluster| cluster.group_ids.iter().copied())
            .collect();
        let group_picks = groups.list_picks_by_ids(&batch_group_ids)?;

        let batch_member_ids: Vec<FileId> = cluster_chunk
            .iter()
            .flat_map(|cluster| cluster.members.iter().map(|m| m.file_id))
            .collect();
        let file_records: HashMap<FileId, FilePreviewRecord> = files
            .list_active_previews_by_ids(&batch_member_ids)?
            .into_iter()
            .map(|record| (record.id, record))
            .collect();

        for cluster in cluster_chunk {
            let best = cluster_best_for_prewarm(&group_picks, cluster);
            let ordered = order_members_for_prewarm(&file_records, cluster, best);
            targets.extend(ordered.into_iter().take(PREWARM_MAX_PER_CLUSTER));
            if targets.len() >= PREWARM_MAX_TOTAL_TARGETS {
                targets.truncate(PREWARM_MAX_TOTAL_TARGETS);
                return Ok(targets);
            }
        }
    }

    Ok(targets)
}

pub(super) fn cluster_best_for_prewarm(
    groups: &HashMap<i64, (TrustLevel, Option<FileId>)>,
    cluster: &Cluster,
) -> Option<i64> {
    cluster
        .group_ids
        .iter()
        .filter_map(|group_id| {
            let (trust, best) = groups.get(group_id)?;
            (*trust == cluster.representative_trust)
                .then_some((*group_id, best.map(|file_id| file_id.0)))
                .and_then(|(group_id, best)| best.map(|file_id| (group_id, file_id)))
        })
        .min_by_key(|(group_id, _)| *group_id)
        .map(|(_, file_id)| file_id)
}

pub(super) fn order_members_for_prewarm(
    files: &HashMap<FileId, FilePreviewRecord>,
    cluster: &Cluster,
    best_file_id: Option<i64>,
) -> Vec<(NormalizedPath, Blake3Hash, ThumbnailFrame)> {
    let mut scored: Vec<(i64, &FilePreviewRecord)> = cluster
        .members
        .iter()
        .filter_map(|m| files.get(&m.file_id).map(|record| (m.file_id.0, record)))
        .collect();
    scored.sort_by(|(id_a, a), (id_b, b)| {
        let a_is_best = Some(*id_a) == best_file_id;
        let b_is_best = Some(*id_b) == best_file_id;
        if a_is_best != b_is_best {
            return b_is_best.cmp(&a_is_best);
        }
        let px_a = a.resolution.map_or(0, Resolution::pixels);
        let px_b = b.resolution.map_or(0, Resolution::pixels);
        px_b.cmp(&px_a)
            .then_with(|| b.size_bytes.cmp(&a.size_bytes))
            .then_with(|| id_a.cmp(id_b))
    });
    scored
        .into_iter()
        .map(|(_, record)| {
            let key = crate::thumbnails::thumbnail_key(
                record.path.as_str(),
                record.size_bytes,
                record.mtime_ns,
                record.content_hash.as_ref(),
                record.quick_hash.as_ref(),
            );
            (
                record.path.clone(),
                key,
                ThumbnailFrame::for_request(
                    None,
                    record
                        .duration
                        .map_or(0, dupesift_core::types::VideoDuration::as_millis),
                )
                .with_source_revision(record.size_bytes, record.mtime_ns),
            )
        })
        .collect()
}

/// Prewarm used to decode every target on a single background thread, so
/// only one file's thumbnail was ever being decoded at a time — the
/// thumbnail-decode concurrency gate (scaled to cores) sat unused for this
/// caller. Each target is an independent file keyed by its own content
/// hash (thumbnails aren't part of the deterministic fingerprint pipeline),
/// so fanning them out across a small work-stealing pool is safe.
pub(super) fn prewarm_fan_out(
    thumbnails: &ThumbnailProvider,
    targets: &[(NormalizedPath, Blake3Hash, ThumbnailFrame)],
) {
    if targets.is_empty() {
        return;
    }
    // At most 2 background workers so prewarm never saturates CPU; UI requests take freed
    // decode permits first (ThumbConcurrency::foreground_waiting).
    let workers = prewarm_fan_out_workers(targets.len(), thumbnails.worker_budget()).min(2);
    if workers <= 1 {
        for (path, hash, frame) in targets {
            let native = path.to_native_path();
            let _ = thumbnails.prewarm_data_uri(&native, hash, *frame);
        }
        return;
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((path, hash, frame)) = targets.get(idx) else {
                        break;
                    };
                    let native = path.to_native_path();
                    let _ = thumbnails.prewarm_data_uri(&native, hash, *frame);
                }
            });
        }
    });
}

pub(super) fn prewarm_fan_out_workers(target_count: usize, thumbnail_budget: usize) -> usize {
    target_count.min(thumbnail_budget).max(1)
}

pub(super) struct PrewarmInFlightGuard {
    pub(super) flag: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for PrewarmInFlightGuard {
    fn drop(&mut self) {
        self.flag.store(false, std::sync::atomic::Ordering::Release);
    }
}
