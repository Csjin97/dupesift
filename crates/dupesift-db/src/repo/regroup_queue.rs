use std::collections::{BTreeMap, BTreeSet};

use dupesift_core::Result;
use dupesift_core::types::FileId;
use rusqlite::{Connection, params, params_from_iter};

use crate::connection::map_err;

pub struct RegroupQueueRepo<'a> {
    conn: &'a Connection,
}

impl<'a> RegroupQueueRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn mark(&self, file_id: FileId, enqueued_at: i64) -> Result<()> {
        self.conn
            .prepare_cached(
                "INSERT INTO regroup_queue (file_id, enqueued_at) VALUES (?1, ?2) \
                 ON CONFLICT(file_id) DO UPDATE SET enqueued_at = excluded.enqueued_at",
            )
            .map_err(map_err)?
            .execute(params![file_id.0, enqueued_at])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn load(&self) -> Result<BTreeSet<FileId>> {
        let mut stmt = self
            .conn
            .prepare("SELECT file_id FROM regroup_queue")
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, i64>(0))
            .map_err(map_err)?;
        let mut set = BTreeSet::new();
        for row in rows {
            set.insert(FileId(row.map_err(map_err)?));
        }
        Ok(set)
    }

    /// 매칭 패스가 확인할 변경 세대를 파일 ID와 함께 읽는다.
    pub fn snapshot(&self) -> Result<BTreeMap<FileId, i64>> {
        let mut stmt = self
            .conn
            .prepare("SELECT file_id, revision FROM regroup_queue")
            .map_err(map_err)?;
        stmt.query_map([], |row| Ok((FileId(row.get(0)?), row.get(1)?)))
            .map_err(map_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(map_err)
    }

    /// 같은 시각의 재등록과 삭제 후 재생성도 구분하여 처리한 세대만 제거한다.
    pub fn acknowledge(&self, snapshot: &BTreeMap<FileId, i64>) -> Result<usize> {
        let entries: Vec<_> = snapshot.iter().collect();
        let mut removed = 0;
        for chunk in entries.chunks(128) {
            let values = vec!["(?, ?)"; chunk.len()].join(",");
            let sql =
                format!("DELETE FROM regroup_queue WHERE (file_id, revision) IN (VALUES {values})");
            let params = chunk.iter().flat_map(|(id, revision)| [id.0, **revision]);
            removed += self
                .conn
                .execute(&sql, params_from_iter(params))
                .map_err(map_err)?;
        }
        Ok(removed)
    }

    pub fn len(&self) -> Result<u64> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM regroup_queue", [], |row| row.get(0))
            .map_err(map_err)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    pub fn is_empty(&self) -> Result<bool> {
        Ok(self.len()? == 0)
    }

    pub fn clear<I>(&self, ids: I) -> Result<usize>
    where
        I: IntoIterator<Item = FileId>,
    {
        let ids: Vec<i64> = ids.into_iter().map(|id| id.0).collect();
        crate::execute_in_chunks(
            self.conn,
            &ids,
            |ph| format!("DELETE FROM regroup_queue WHERE file_id IN ({ph})"),
            |&id| id,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_in_memory;
    use crate::repo::{FilesRepo, NewFile};
    use dupesift_core::types::NormalizedPath;

    fn insert_file(conn: &Connection, path: &str) -> FileId {
        FilesRepo::new(conn)
            .insert(&NewFile {
                path: NormalizedPath::new(path),
                ..Default::default()
            })
            .unwrap()
    }

    #[test]
    fn clear_removes_all_marked_across_chunk_boundary() {
        let db = open_in_memory().unwrap();
        let repo = RegroupQueueRepo::new(db.conn());
        let ids: Vec<FileId> = (0..600)
            .map(|i| {
                let id = insert_file(db.conn(), &format!("f{i}.mp4"));
                repo.mark(id, 0).unwrap();
                id
            })
            .collect();
        assert_eq!(repo.len().unwrap(), 600);

        let removed = repo.clear(ids).unwrap();
        assert_eq!(removed, 600);
        assert!(repo.is_empty().unwrap());
    }

    #[test]
    fn clear_only_removes_requested_ids() {
        let db = open_in_memory().unwrap();
        let repo = RegroupQueueRepo::new(db.conn());
        let keep = insert_file(db.conn(), "keep.mp4");
        let drop = insert_file(db.conn(), "drop.mp4");
        repo.mark(keep, 0).unwrap();
        repo.mark(drop, 0).unwrap();

        let removed = repo.clear([drop]).unwrap();
        assert_eq!(removed, 1);
        let remaining: Vec<FileId> = repo.load().unwrap().into_iter().collect();
        assert_eq!(remaining, vec![keep]);
    }

    #[test]
    fn clear_empty_input_is_a_noop() {
        let db = open_in_memory().unwrap();
        let repo = RegroupQueueRepo::new(db.conn());
        assert_eq!(repo.clear(std::iter::empty()).unwrap(), 0);
    }

    #[test]
    fn acknowledge_preserves_same_timestamp_remark_and_recreation() {
        let db = open_in_memory().unwrap();
        let repo = RegroupQueueRepo::new(db.conn());
        let a = insert_file(db.conn(), "a.mp4");
        let b = insert_file(db.conn(), "b.mp4");
        let c = insert_file(db.conn(), "c.mp4");
        for id in [a, b, c] {
            repo.mark(id, 10).unwrap();
        }
        let snapshot = repo.snapshot().unwrap();
        repo.mark(a, 10).unwrap();
        repo.clear([b]).unwrap();
        repo.mark(b, 10).unwrap();
        assert_eq!(repo.acknowledge(&snapshot).unwrap(), 1);
        assert_eq!(repo.load().unwrap(), BTreeSet::from([a, b]));
        let current = repo.snapshot().unwrap();
        assert_eq!(repo.acknowledge(&current).unwrap(), 2);
    }

    #[test]
    fn acknowledge_batches_without_losing_new_changes() {
        let db = open_in_memory().unwrap();
        let repo = RegroupQueueRepo::new(db.conn());
        let ids: Vec<_> = (0..300)
            .map(|i| {
                let id = insert_file(db.conn(), &format!("/synthetic/{i}.mp4"));
                repo.mark(id, 0).unwrap();
                id
            })
            .collect();
        let snapshot = repo.snapshot().unwrap();
        repo.mark(ids[129], 0).unwrap();
        assert_eq!(repo.acknowledge(&snapshot).unwrap(), 299);
        assert_eq!(repo.load().unwrap(), BTreeSet::from([ids[129]]));
        assert_eq!(repo.acknowledge(&BTreeMap::new()).unwrap(), 0);
    }
}
