use dupesift_core::types::FileId;
use dupesift_core::{Error, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::connection::map_err;

/// 리뷰에서 사용자가 파일 쌍에 내린 판단.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReviewDecision {
    /// 중복이 아니다. 목록에서 이 쌍의 관계를 뺀다.
    NotDuplicate,
    /// 중복이지만 둘 다 남긴다.
    KeepBoth,
    /// 나중에 다시 본다.
    Hold,
}

impl ReviewDecision {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotDuplicate => "not_duplicate",
            Self::KeepBoth => "keep_both",
            Self::Hold => "hold",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "not_duplicate" => Ok(Self::NotDuplicate),
            "keep_both" => Ok(Self::KeepBoth),
            "hold" => Ok(Self::Hold),
            other => Err(Error::Unsupported(format!(
                "unknown review decision: {other}"
            ))),
        }
    }
}

/// 지금도 유효한 판단 하나(두 파일 모두 활성이고 크기·mtime이 판단 때와 같음). `a < b`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewPair {
    pub a: FileId,
    pub b: FileId,
    pub decision: ReviewDecision,
}

/// 판단 staging(보존 복원용).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagingReviewDecision {
    pub path_a: String,
    pub path_b: String,
    pub decision: ReviewDecision,
    pub a_size_bytes: i64,
    pub a_mtime_ns: i64,
    pub b_size_bytes: i64,
    pub b_mtime_ns: i64,
    pub a_hash: Option<Vec<u8>>,
    pub b_hash: Option<Vec<u8>>,
    pub decided_at: i64,
    pub status: String,
    pub applied_at: Option<i64>,
}

pub struct ReviewDecisionsRepo<'a> {
    conn: &'a Connection,
}

/// 두 파일이 모두 활성이고 판단 때와 같은 파일일 때만 판단이 유효하다. 같은 형식 버전에서
/// tier-1 지문이 바뀐 파일(같은 크기·mtime으로 덮어쓴 내용)은 `recheck_since`가 붙어 빠진다(v008).
const VALID_JOIN: &str = "FROM review_decisions r \
     JOIN files fa ON fa.id = r.file_a AND fa.deleted_at IS NULL \
         AND fa.size_bytes = r.a_size_bytes AND fa.mtime_ns = r.a_mtime_ns \
     JOIN files fb ON fb.id = r.file_b AND fb.deleted_at IS NULL \
         AND fb.size_bytes = r.b_size_bytes AND fb.mtime_ns = r.b_mtime_ns \
         AND r.recheck_since IS NULL";

/// 중복 없는 파일 ID와 `?1,?2,…` 자리표시자 목록. 한 문장이 모든 쌍을 다루도록 같은 목록을
/// `IN`에 두 번 쓴다. 두 개 미만이면 쌍이 없으므로 `None`.
fn id_list(file_ids: &[FileId]) -> Result<Option<(Vec<i64>, String)>> {
    let mut ids: Vec<i64> = file_ids.iter().map(|id| id.0).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() < 2 {
        return Ok(None);
    }
    if ids.len() > crate::SQLITE_IN_BATCH {
        return Err(Error::Unsupported(format!(
            "review decisions take at most {} files",
            crate::SQLITE_IN_BATCH
        )));
    }
    let list = (1..=ids.len())
        .map(|n| format!("?{n}"))
        .collect::<Vec<_>>()
        .join(",");
    Ok(Some((ids, list)))
}

impl<'a> ReviewDecisionsRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// `file_ids` 사이의 모든 쌍에 판단을 저장한다(있으면 바꾼다). 지금의 크기·mtime을 함께 남긴다.
    /// 저장한 쌍 수를 돌려준다. 없는 파일이 끼면 그 쌍은 저장되지 않는다.
    pub fn set_for_files(
        &self,
        file_ids: &[FileId],
        decision: ReviewDecision,
        decided_at: i64,
    ) -> Result<usize> {
        let Some((ids, list)) = id_list(file_ids)? else {
            return Ok(0);
        };
        let n = ids.len();
        let mut args: Vec<rusqlite::types::Value> = ids.iter().map(|&id| id.into()).collect();
        args.push(decision.as_str().to_owned().into());
        args.push(decided_at.into());
        let written = self
            .conn
            .execute(
                &format!(
                    "INSERT INTO review_decisions \
                        (file_a, file_b, decision, a_size_bytes, a_mtime_ns, b_size_bytes, b_mtime_ns, decided_at) \
                     SELECT fa.id, fb.id, ?{d}, fa.size_bytes, fa.mtime_ns, fb.size_bytes, fb.mtime_ns, ?{t} \
                     FROM files fa JOIN files fb ON fa.id < fb.id \
                     WHERE fa.id IN ({list}) AND fb.id IN ({list}) \
                     ON CONFLICT(file_a, file_b) DO UPDATE SET \
                        decision = excluded.decision, \
                        a_size_bytes = excluded.a_size_bytes, a_mtime_ns = excluded.a_mtime_ns, \
                        b_size_bytes = excluded.b_size_bytes, b_mtime_ns = excluded.b_mtime_ns, \
                        decided_at = excluded.decided_at, recheck_since = NULL, \
                        a_prior_tier1 = NULL, a_prior_format = NULL, \
                        b_prior_tier1 = NULL, b_prior_format = NULL",
                    d = n + 1,
                    t = n + 2,
                ),
                rusqlite::params_from_iter(&args),
            )
            .map_err(map_err)?;
        self.invalidate_staging_among(&ids, &list)?;
        Ok(written)
    }

    /// `file_ids` 사이의 모든 쌍에서 판단을 지운다. 지운 쌍 수를 돌려준다.
    pub fn clear_for_files(&self, file_ids: &[FileId]) -> Result<usize> {
        let Some((ids, list)) = id_list(file_ids)? else {
            return Ok(0);
        };
        let removed = self
            .conn
            .execute(
                &format!(
                    "DELETE FROM review_decisions WHERE file_a IN ({list}) AND file_b IN ({list})"
                ),
                rusqlite::params_from_iter(&ids),
            )
            .map_err(map_err)?;
        self.invalidate_staging_among(&ids, &list)?;
        Ok(removed)
    }

    /// 두 경로가 모두 `ids` 파일의 비교 키인 pending staging 판단을 무효화한다. staging 행은
    /// `path_a < path_b`이고 파일 하나는 키 하나이므로, 이는 `ids`의 모든 쌍을 하나씩 보는 것과 같다.
    fn invalidate_staging_among(&self, ids: &[i64], list: &str) -> Result<()> {
        self.conn
            .execute(
                &format!(
                    "UPDATE staging_review_decisions SET status = 'invalidated' \
                     WHERE status = 'pending' \
                       AND path_a IN (SELECT path_key FROM files WHERE id IN ({list})) \
                       AND path_b IN (SELECT path_key FROM files WHERE id IN ({list}))"
                ),
                rusqlite::params_from_iter(ids),
            )
            .map_err(map_err)?;
        Ok(())
    }

    /// `staging_review_decisions`에 항목을 추가하거나 갱신한다.
    pub fn insert_staging(&self, entries: &[StagingReviewDecision]) -> Result<usize> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "INSERT INTO staging_review_decisions \
                 (path_a, path_b, decision, a_size_bytes, a_mtime_ns, b_size_bytes, b_mtime_ns, a_hash, b_hash, decided_at, status, applied_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
                 ON CONFLICT(path_a, path_b) DO UPDATE SET \
                    decision = excluded.decision, \
                    a_size_bytes = excluded.a_size_bytes, a_mtime_ns = excluded.a_mtime_ns, \
                    b_size_bytes = excluded.b_size_bytes, b_mtime_ns = excluded.b_mtime_ns, \
                    a_hash = excluded.a_hash, b_hash = excluded.b_hash, \
                    decided_at = excluded.decided_at, status = excluded.status, \
                    applied_at = excluded.applied_at \
                 WHERE staging_review_decisions.status = 'pending'",
            )
            .map_err(map_err)?;

        let mut inserted = 0;
        for e in entries {
            let key_a = dupesift_core::path_compare_key(&e.path_a);
            let key_b = dupesift_core::path_compare_key(&e.path_b);
            if key_a == key_b {
                continue;
            }
            let (pa, pb, is_reversed) = if key_a < key_b {
                (&key_a, &key_b, false)
            } else {
                (&key_b, &key_a, true)
            };
            let (a_size, a_mtime, b_size, b_mtime, a_hash, b_hash) = if is_reversed {
                (
                    e.b_size_bytes,
                    e.b_mtime_ns,
                    e.a_size_bytes,
                    e.a_mtime_ns,
                    &e.b_hash,
                    &e.a_hash,
                )
            } else {
                (
                    e.a_size_bytes,
                    e.a_mtime_ns,
                    e.b_size_bytes,
                    e.b_mtime_ns,
                    &e.a_hash,
                    &e.b_hash,
                )
            };

            inserted += stmt
                .execute(params![
                    pa,
                    pb,
                    e.decision.as_str(),
                    a_size,
                    a_mtime,
                    b_size,
                    b_mtime,
                    a_hash.as_deref(),
                    b_hash.as_deref(),
                    e.decided_at,
                    e.status,
                    e.applied_at,
                ])
                .map_err(map_err)?;
        }
        Ok(inserted)
    }

    /// 보존 판단의 본문이 이식되었는지 대조한다. 승격 뒤에도 보존 행은 남아야 한다.
    pub fn contains_preserved_staging(&self, entries: &[StagingReviewDecision]) -> Result<bool> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM staging_review_decisions \
             WHERE path_a = ?1 AND path_b = ?2 AND decision = ?3 AND decided_at = ?4 \
               AND a_size_bytes = ?5 AND a_mtime_ns = ?6 AND b_size_bytes = ?7 AND b_mtime_ns = ?8 \
               AND a_hash IS ?9 AND b_hash IS ?10 \
               AND status IN ('pending', 'applied', 'invalidated') \
               AND (status = ?11 OR (?11 = 'pending' AND status = 'applied')))",
            )
            .map_err(map_err)?;
        for entry in entries {
            let mut e = entry.clone();
            e.path_a = dupesift_core::path_compare_key(&e.path_a);
            e.path_b = dupesift_core::path_compare_key(&e.path_b);
            if e.path_a == e.path_b {
                continue;
            }
            if e.path_a > e.path_b {
                std::mem::swap(&mut e.path_a, &mut e.path_b);
                std::mem::swap(&mut e.a_size_bytes, &mut e.b_size_bytes);
                std::mem::swap(&mut e.a_mtime_ns, &mut e.b_mtime_ns);
                std::mem::swap(&mut e.a_hash, &mut e.b_hash);
            }
            let present: bool = stmt
                .query_row(
                    params![
                        e.path_a,
                        e.path_b,
                        e.decision.as_str(),
                        e.decided_at,
                        e.a_size_bytes,
                        e.a_mtime_ns,
                        e.b_size_bytes,
                        e.b_mtime_ns,
                        e.a_hash,
                        e.b_hash,
                        e.status
                    ],
                    |r| r.get(0),
                )
                .map_err(map_err)?;
            if !present {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// pending 상태의 staging 목록을 조회한다.
    pub fn list_pending_staging(&self) -> Result<Vec<StagingReviewDecision>> {
        self.list_staging(false, None)
    }

    /// A rebuild must retain unapplied and invalidated decisions from an earlier rebuild.
    pub fn list_preservable_staging(&self) -> Result<Vec<StagingReviewDecision>> {
        self.list_staging(true, None)
    }

    fn list_staging(
        &self,
        include_invalidated: bool,
        path_key: Option<&str>,
    ) -> Result<Vec<StagingReviewDecision>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT path_a, path_b, decision, a_size_bytes, a_mtime_ns, b_size_bytes, b_mtime_ns, a_hash, b_hash, decided_at, status, applied_at \
                 FROM staging_review_decisions WHERE (status = 'pending' OR (?1 AND status = 'invalidated')) AND (?2 IS NULL OR path_a = ?2 OR path_b = ?2) ORDER BY path_a, path_b",
            )
            .map_err(map_err)?;

        let rows = stmt
            .query_map(params![include_invalidated, path_key], |row| {
                Ok(StagingReviewDecision {
                    path_a: row.get(0)?,
                    path_b: row.get(1)?,
                    decision: ReviewDecision::parse(&row.get::<_, String>(2)?).map_err(|e| {
                        rusqlite::Error::FromSqlConversionFailure(
                            2,
                            rusqlite::types::Type::Text,
                            Box::new(e),
                        )
                    })?,
                    a_size_bytes: row.get(3)?,
                    a_mtime_ns: row.get(4)?,
                    b_size_bytes: row.get(5)?,
                    b_mtime_ns: row.get(6)?,
                    a_hash: row.get(7)?,
                    b_hash: row.get(8)?,
                    decided_at: row.get(9)?,
                    status: row.get(10)?,
                    applied_at: row.get(11)?,
                })
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;

        Ok(rows)
    }

    /// 이 파일을 검증하려면 전체 해시가 필요한지 확인한다. 경로는 DB의 비교 키를 쓴다.
    pub fn pending_staging_needs_hash(
        &self,
        path: &dupesift_core::types::NormalizedPath,
    ) -> Result<bool> {
        self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM staging_review_decisions WHERE status = 'pending' AND ((path_a = ?1 AND a_hash IS NOT NULL) OR (path_b = ?1 AND b_hash IS NOT NULL)))",
            [path.compare_key()], |row| row.get(0),
        ).map_err(map_err)
    }

    /// 파일 반영 transaction 안에서 해당 파일을 기다리는 판단을 복원한다.
    pub fn restore_staging_for_path(
        &self,
        path: &dupesift_core::types::NormalizedPath,
        now: i64,
    ) -> Result<usize> {
        let key = path.compare_key();
        let pending: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM staging_review_decisions WHERE status = 'pending' AND (path_a = ?1 OR path_b = ?1))",
            [&key], |row| row.get(0),
        ).map_err(map_err)?;
        if pending {
            self.promote_staging(now, Some(&key))
        } else {
            Ok(0)
        }
    }

    /// pending 상태인 staging 판단을 검사하여 유효한 항목을 `review_decisions`로 승격한다.
    /// 승격된 건수를 반환한다.
    pub fn promote_pending_staging(&self, now: i64) -> Result<usize> {
        self.promote_staging(now, None)
    }

    fn promote_staging(&self, now: i64, path_key: Option<&str>) -> Result<usize> {
        self.conn
            .execute_batch("SAVEPOINT restore_review_staging")
            .map_err(map_err)?;
        match self.promote_staging_inner(now, path_key) {
            Ok(count) => {
                self.conn
                    .execute_batch("RELEASE restore_review_staging")
                    .map_err(map_err)?;
                Ok(count)
            }
            Err(error) => {
                self.conn
                    .execute_batch(
                        "ROLLBACK TO restore_review_staging; RELEASE restore_review_staging",
                    )
                    .map_err(map_err)?;
                Err(error)
            }
        }
    }

    fn promote_staging_inner(&self, now: i64, path_key: Option<&str>) -> Result<usize> {
        let pending = self.list_staging(false, path_key)?;
        let mut promoted = 0;

        let mut insert_stmt = self
            .conn
            .prepare_cached(
                "INSERT INTO review_decisions \
                 (file_a, file_b, decision, a_size_bytes, a_mtime_ns, b_size_bytes, b_mtime_ns, decided_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
                 ON CONFLICT(file_a, file_b) DO NOTHING",
            )
            .map_err(map_err)?;

        let mut mark_stmt = self
            .conn
            .prepare_cached(
                "UPDATE staging_review_decisions \
                 SET status = 'applied', applied_at = ?3 \
                 WHERE path_a = ?1 AND path_b = ?2",
            )
            .map_err(map_err)?;

        let mut find_stmt = self
            .conn
            .prepare_cached(
                "SELECT id, size_bytes, mtime_ns, content_hash \
                 FROM files \
                 WHERE path_key = ?1 AND deleted_at IS NULL",
            )
            .map_err(map_err)?;

        for s in pending {
            let left_file: Option<(i64, i64, i64, Option<Vec<u8>>)> = find_stmt
                .query_row([&s.path_a], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()
                .map_err(map_err)?;
            let right_file: Option<(i64, i64, i64, Option<Vec<u8>>)> = find_stmt
                .query_row([&s.path_b], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()
                .map_err(map_err)?;

            let (Some((id_a, sz_a, mt_a, hash_a)), Some((id_b, sz_b, mt_b, hash_b))) =
                (left_file, right_file)
            else {
                continue;
            };

            // 크기 및 mtime 검증
            if sz_a != s.a_size_bytes
                || mt_a != s.a_mtime_ns
                || sz_b != s.b_size_bytes
                || mt_b != s.b_mtime_ns
            {
                continue;
            }

            // hash 검증 (staging에 hash가 있으면 현재 파일의 hash와 일치해야 함)
            if s.a_hash.is_some() && hash_a.as_ref() != s.a_hash.as_ref() {
                continue;
            }
            if s.b_hash.is_some() && hash_b.as_ref() != s.b_hash.as_ref() {
                continue;
            }

            // file_a < file_b 정규화
            let (low_id, high_id, low_size, low_mtime, high_size, high_mtime) = if id_a < id_b {
                (id_a, id_b, sz_a, mt_a, sz_b, mt_b)
            } else {
                (id_b, id_a, sz_b, mt_b, sz_a, mt_a)
            };

            insert_stmt
                .execute(params![
                    low_id,
                    high_id,
                    s.decision.as_str(),
                    low_size,
                    low_mtime,
                    high_size,
                    high_mtime,
                    s.decided_at,
                ])
                .map_err(map_err)?;

            mark_stmt
                .execute(params![&s.path_a, &s.path_b, now])
                .map_err(map_err)?;
            promoted += 1;
        }

        Ok(promoted)
    }

    /// 지금도 유효한 판단 전부. 묶음 목록을 만들 때 한 번 읽는다.
    pub fn list_valid(&self) -> Result<Vec<ReviewPair>> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!(
                "SELECT r.file_a, r.file_b, r.decision {VALID_JOIN} ORDER BY r.file_a, r.file_b"
            ))
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        rows.into_iter()
            .map(|(a, b, decision)| {
                Ok(ReviewPair {
                    a: FileId(a),
                    b: FileId(b),
                    decision: ReviewDecision::parse(&decision)?,
                })
            })
            .collect()
    }

    /// 지금 유효한 판단 중 두 파일이 모두 `file_ids`에 든 쌍. 되돌리기용으로 판단 전에 읽는다.
    pub fn list_valid_among(&self, file_ids: &[FileId]) -> Result<Vec<ReviewPair>> {
        let Some((ids, list)) = id_list(file_ids)? else {
            return Ok(Vec::new());
        };
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT r.file_a, r.file_b, r.decision {VALID_JOIN} \
                 WHERE r.file_a IN ({list}) AND r.file_b IN ({list}) ORDER BY r.file_a, r.file_b"
            ))
            .map_err(map_err)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(&ids), |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        rows.into_iter()
            .map(|(a, b, decision)| {
                Ok(ReviewPair {
                    a: FileId(a),
                    b: FileId(b),
                    decision: ReviewDecision::parse(&decision)?,
                })
            })
            .collect()
    }

    /// Valid review decision currently in force for a single file pair (`a != b`).
    pub fn get_valid_for_pair(&self, a: FileId, b: FileId) -> Result<Option<ReviewDecision>> {
        if a == b {
            return Ok(None);
        }
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        let decision: Option<String> = self
            .conn
            .prepare_cached(&format!(
                "SELECT r.decision {VALID_JOIN} WHERE r.file_a = ?1 AND r.file_b = ?2"
            ))
            .map_err(map_err)?
            .query_row(params![lo.0, hi.0], |row| row.get(0))
            .optional()
            .map_err(map_err)?;
        decision.as_deref().map(ReviewDecision::parse).transpose()
    }
}
