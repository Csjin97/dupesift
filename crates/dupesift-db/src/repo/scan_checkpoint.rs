use crate::connection::map_err;
use dupesift_core::Result;
use rusqlite::{Connection, OptionalExtension, params};

pub struct ScanCheckpointRepo<'a>(&'a Connection);
impl<'a> ScanCheckpointRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self(conn)
    }

    pub fn begin(&self, root: &str, rules: &[u8]) -> Result<()> {
        let resumable: bool = self
            .0
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM scan_runs WHERE root=?1 AND rules=?2 AND completed=0)",
                params![root, rules],
                |r| r.get(0),
            )
            .map_err(map_err)?;
        if resumable {
            // Watch coverage during the gap is unknown; re-walk completed directories too.
            self.0
                .execute(
                    "UPDATE scan_directories SET done=0 WHERE root=?1 AND done=1",
                    [root],
                )
                .map_err(map_err)?;
        } else {
            self.0
                .execute("DELETE FROM scan_directories WHERE root=?1", [root])
                .map_err(map_err)?;
            self.0.execute("INSERT INTO scan_runs(root,rules) VALUES(?1,?2) ON CONFLICT(root) DO UPDATE SET rules=excluded.rules,completed=0", params![root,rules]).map_err(map_err)?;
            self.add(root, root)?;
        }
        Ok(())
    }

    pub fn next(&self, root: &str) -> Result<Option<String>> {
        self.0
            .query_row(
                "SELECT path FROM scan_directories WHERE root=?1 AND done=0 ORDER BY path LIMIT 1",
                [root],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_err)
    }

    pub fn add(&self, root: &str, directory: &str) -> Result<()> {
        self.0
            .execute(
                "INSERT INTO scan_directories(root,path) VALUES(?1,?2) ON CONFLICT DO NOTHING",
                params![root, directory],
            )
            .map_err(map_err)?;
        Ok(())
    }

    pub fn finish_directory(&self, root: &str, directory: &str) -> Result<()> {
        self.finish_directory_stats(root, directory, 0, 0)
    }

    pub fn finish_directory_stats(
        &self,
        root: &str,
        directory: &str,
        files: i64,
        bytes: i64,
    ) -> Result<()> {
        self.0
            .execute(
                "UPDATE scan_directories SET done=1,files_seen=?3,bytes_seen=?4 WHERE root=?1 AND path=?2",
                params![root, directory, files, bytes],
            )
            .map_err(map_err)?;
        Ok(())
    }

    pub fn finish(&self, root: &str) -> Result<()> {
        self.0
            .execute("UPDATE scan_runs SET completed=1 WHERE root=?1", [root])
            .map_err(map_err)?;
        Ok(())
    }

    /// 끝난 탐색의 폴더 통계를 남긴다. 그 사이 폴더가 제거돼 실행 기록(`scan_runs`)이 지워졌으면
    /// 아무것도 쓰지 않는다. 합계 질의는 행이 없어도 한 행을 내므로 HAVING으로 막는다(제거한 폴더의
    /// 0건 통계가 대시보드에 다시 생기던 경합).
    pub fn publish_stats(&self, root: &str, now: i64) -> Result<()> {
        self.0.execute("INSERT INTO scan_state(root_path,last_scan_at,cursor,files_seen,bytes_seen) SELECT ?1,?2,NULL,COALESCE(SUM(files_seen),0),COALESCE(SUM(bytes_seen),0) FROM scan_directories WHERE root=?1 AND done=1 HAVING EXISTS(SELECT 1 FROM scan_runs WHERE root=?1) ON CONFLICT(root_path) DO UPDATE SET last_scan_at=excluded.last_scan_at,cursor=NULL,files_seen=excluded.files_seen,bytes_seen=excluded.bytes_seen", params![root,now]).map_err(map_err)?;
        Ok(())
    }

    pub fn restart(&self, root: &str) -> Result<()> {
        self.0
            .execute("DELETE FROM scan_runs WHERE root=?1", [root])
            .map_err(map_err)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::ScanCheckpointRepo;
    use crate::repo::ScanStateRepo;
    use dupesift_core::types::NormalizedPath;

    #[test]
    fn publish_stats_writes_for_a_live_run_but_not_after_the_root_was_removed() {
        let db = crate::open_in_memory().expect("open db");
        let checkpoint = ScanCheckpointRepo::new(db.conn());
        let root = "/lib/a";
        checkpoint.begin(root, b"rules").expect("begin");
        checkpoint
            .finish_directory_stats(root, root, 3, 300)
            .expect("finish dir");
        checkpoint.finish(root).expect("finish");
        checkpoint.publish_stats(root, 10).expect("publish");
        let state = ScanStateRepo::new(db.conn())
            .get(&NormalizedPath::new(root))
            .expect("get")
            .expect("stats for a live run");
        assert_eq!((state.files_seen, state.bytes_seen), (3, 300));

        // 폴더 제거가 실행 기록과 통계를 지운 뒤 늦게 끝난 탐색이 통계를 다시 만들지 않는다.
        let removed = "/lib/b";
        checkpoint.begin(removed, b"rules").expect("begin");
        checkpoint.restart(removed).expect("drop run");
        checkpoint
            .publish_stats(removed, 11)
            .expect("publish after removal");
        assert!(
            ScanStateRepo::new(db.conn())
                .get(&NormalizedPath::new(removed))
                .expect("get")
                .is_none()
        );
    }
}
