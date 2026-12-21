use dupesift_core::Result;
use rusqlite::Connection;

use crate::connection::map_err;

pub struct ResetRepo<'a> {
    conn: &'a Connection,
}

impl<'a> ResetRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// 인덱스 데이터(파일·지문·그룹·작업 큐·삭제 저널 등) 전체를 지운다.
    /// `daemon_settings`(사용자 설정), `system_metadata`(스키마 버전·마이그레이션
    /// 마커·`groups_revision` 카운터), `staging_review_decisions`(재구축 이식용
    /// 경로/해시 기반 사용자 판단)는 건드리지 않는다 — 호출자가 필요하면 별도로
    /// `bump_groups_revision`을 호출한다. 호출자가 트랜잭션으로 감싸는 것을
    /// 전제한다.
    pub fn wipe_index_data(&self) -> Result<()> {
        self.conn
            .execute_batch(
                "DELETE FROM redownload_dismissals;\
                 DELETE FROM review_decisions;\
                 DELETE FROM duplicate_group_members;\
                 DELETE FROM similarity_edges;\
                 DELETE FROM delete_batch_files;\
                 DELETE FROM partial_index_files;\
                 DELETE FROM whole_index_files;\
                 DELETE FROM near_band_postings;\
                 DELETE FROM near_index_files;\
                 DELETE FROM fingerprint_signals;\
                 DELETE FROM learned_relations;\
                 DELETE FROM learned_verified;\
                 DELETE FROM file_analysis_state;\
                 DELETE FROM learned_embeddings;\
                 DELETE FROM fingerprint_refs;\
                 DELETE FROM fingerprint_blobs;\
                 DELETE FROM regroup_queue;\
                 DELETE FROM missing_holds;\
                 DELETE FROM duplicate_groups;\
                 DELETE FROM delete_batches;\
                 DELETE FROM files;\
                 DELETE FROM task_queue;\
                 DELETE FROM progress_paths;\
                 DELETE FROM scan_state;\
                 DELETE FROM scan_directories;\
                 DELETE FROM scan_runs;",
            )
            .map_err(map_err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::{
        DaemonSettingsRepo, DuplicateGroupsRepo, FilesRepo, NewFile, NewTask, ScanStateEntry,
        ScanStateRepo, SystemMetadataRepo, TaskQueueRepo, TrustLevel,
    };
    use dupesift_core::types::NormalizedPath;

    fn seed(conn: &Connection) {
        let files = FilesRepo::new(conn);
        let file_id = files
            .insert(&NewFile {
                path: NormalizedPath::new("D:/videos/a.mp4"),
                first_seen_at: 1,
                last_seen_at: 1,
                ..NewFile::default()
            })
            .expect("insert file");

        let groups = DuplicateGroupsRepo::new(conn);
        let group_id = groups.create(TrustLevel::Exact, 1).expect("create group");
        groups.add_member(group_id, file_id).expect("add member");
        groups
            .set_best(group_id, Some(file_id), 1)
            .expect("set best file");

        TaskQueueRepo::new(conn)
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: 0,
                payload: None,
                enqueued_at: 1,
                size_bytes: 0,
            })
            .expect("enqueue task");

        ScanStateRepo::new(conn)
            .upsert(&ScanStateEntry {
                root_path: NormalizedPath::new("D:/videos"),
                last_scan_at: 1,
                cursor: None,
                files_seen: 1,
                bytes_seen: 0,
            })
            .expect("upsert scan state");

        DaemonSettingsRepo::new(conn)
            .save(b"settings-blob")
            .expect("save settings");
        SystemMetadataRepo::new(conn)
            .set("some_migration_marker", "1")
            .expect("set metadata");
        conn.execute(
            "INSERT INTO staging_review_decisions \
             (path_a, path_b, decision, a_size_bytes, a_mtime_ns, b_size_bytes, b_mtime_ns, decided_at, status) \
             VALUES ('d:/videos/a.mp4', 'd:/videos/b.mp4', 'keep_both', 100, 1, 100, 1, 1, 'pending')",
            [],
        )
        .expect("insert staged review decision");
    }

    #[test]
    fn wipe_index_data_clears_index_tables_but_keeps_settings_and_metadata() {
        let mut db = crate::open_in_memory().expect("open db");
        db.transaction(|conn| {
            seed(conn);
            Ok(())
        })
        .expect("seed");

        db.transaction(|conn| ResetRepo::new(conn).wipe_index_data())
            .expect("wipe");

        let conn = db.conn();
        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .expect("count")
        };
        for table in [
            "files",
            "duplicate_groups",
            "duplicate_group_members",
            "similarity_edges",
            "fingerprints",
            "fingerprint_signals",
            "near_index_files",
            "near_band_postings",
            "learned_relations",
            "learned_verified",
            "regroup_queue",
            "partial_index_files",
            "whole_index_files",
            "delete_batches",
            "delete_batch_files",
            "task_queue",
            "scan_state",
        ] {
            assert_eq!(
                count(table),
                0,
                "{table} should be empty after wipe_index_data"
            );
        }

        assert_eq!(
            count("staging_review_decisions"),
            1,
            "staging_review_decisions must survive wipe_index_data (user judgments preserved)"
        );

        assert_eq!(
            DaemonSettingsRepo::new(conn).load().expect("load settings"),
            Some(b"settings-blob".to_vec()),
            "daemon_settings must survive a wipe"
        );
        assert!(
            SystemMetadataRepo::new(conn)
                .contains("some_migration_marker")
                .expect("check metadata"),
            "system_metadata must survive a wipe"
        );
    }
}
