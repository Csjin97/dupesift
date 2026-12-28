//! Precise scan verification results (schema v003): `learned_relations`, `learned_verified` and the
//! `origin = 'learned'` groups built from them.
//!
//! A row records what the learned path decided for one pair under one relation version. Relations the
//! learned path found alone become POSSIBLE groups with `origin = 'learned'` (reconciled here); pairs
//! that are also in a pHash group never get a learned group and instead carry the grade evidence
//! (`CONFIRMED` when the learned path agrees, `NEEDS_REVIEW` when it does not). pHash groups are never
//! changed or deleted here.

use std::collections::{BTreeMap, BTreeSet};

use dupesift_core::Result;
use dupesift_core::types::FileId;
use rusqlite::{Connection, OptionalExtension, params};

use super::duplicate_groups::TrustLevel;
use super::similarity_edges::{PartialEdgeSpan, SimilarityEdge, SimilarityEdgesRepo};
use super::system_metadata::SystemMetadataRepo;
use crate::connection::map_err;

/// One verified pair (`file_a < file_b`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnedRelation {
    pub file_a: FileId,
    pub file_b: FileId,
    pub version: String,
    /// The learned alignment accepted the pair (before the veto).
    pub matched: bool,
    /// The veto would reject it (applies only while pHash has not found the pair).
    pub veto_hit: bool,
    /// The shorter file of the alignment and its span, when matched.
    pub clip_file: Option<FileId>,
    pub score_x1000: i32,
    pub explained_x1000: i32,
    pub span: Option<PartialEdgeSpan>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReconcileOutcome {
    /// Learned groups after the reconcile.
    pub learned_groups: usize,
    /// Whether the learned groups were rewritten.
    pub rewritten: bool,
    pub confirmed: usize,
    pub needs_review: usize,
}

pub struct LearnedRelationsRepo<'a> {
    conn: &'a Connection,
}

type ExistingLearnedGroups = (
    BTreeSet<(FileId, FileId)>,
    BTreeMap<(FileId, FileId), i64>,
    Vec<i64>,
);

fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn to_u64(v: Option<i64>) -> u64 {
    v.and_then(|v| u64::try_from(v).ok()).unwrap_or(0)
}

/// Pairs that share a pHash group (any trust).
/// Keep the file lookup first. Statistics gathered early in indexing can make
/// the query planner scan every pHash group for each relation until the next ANALYZE.
const REFRESH_PHASH: &str = "UPDATE learned_relations AS r SET phash_found = EXISTS (\
     SELECT 1 FROM duplicate_group_members ma INDEXED BY idx_duplicate_group_members_file \
     CROSS JOIN duplicate_group_members mb ON mb.group_id = ma.group_id \
     CROSS JOIN duplicate_groups g ON g.id = ma.group_id AND g.origin = 'phash' \
     WHERE ma.file_id = r.file_a AND mb.file_id = r.file_b)";

impl<'a> LearnedRelationsRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn graded_pairs(&self) -> Result<Vec<(FileId, FileId, bool)>> {
        let mut statement = self.conn.prepare_cached(
            "SELECT file_a, file_b, grade = 'CONFIRMED' FROM learned_relations WHERE grade IS NOT NULL ORDER BY file_a, file_b",
        ).map_err(map_err)?;
        statement
            .query_map([], |r| {
                Ok((FileId(r.get(0)?), FileId(r.get(1)?), r.get(2)?))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)
    }

    /// Stores (or replaces) a pair's result.
    pub fn upsert(&self, relation: &LearnedRelation, now: i64) -> Result<()> {
        debug_assert!(relation.file_a < relation.file_b);
        let span = relation.span.as_ref();
        self.conn
            .prepare_cached(
                "INSERT INTO learned_relations \
                    (file_a, file_b, version, matched, veto_hit, clip_file, score_x1000, \
                     explained_x1000, clip_start_ms, clip_end_ms, source_start_ms, source_end_ms, \
                     matched_scenes, clip_scenes, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15) \
                 ON CONFLICT(file_a, file_b) DO UPDATE SET \
                    version = excluded.version, matched = excluded.matched, \
                    veto_hit = excluded.veto_hit, clip_file = excluded.clip_file, \
                    score_x1000 = excluded.score_x1000, explained_x1000 = excluded.explained_x1000, \
                    clip_start_ms = excluded.clip_start_ms, clip_end_ms = excluded.clip_end_ms, \
                    source_start_ms = excluded.source_start_ms, \
                    source_end_ms = excluded.source_end_ms, \
                    matched_scenes = excluded.matched_scenes, clip_scenes = excluded.clip_scenes, \
                    created_at = excluded.created_at",
            )
            .map_err(map_err)?
            .execute(params![
                relation.file_a.0,
                relation.file_b.0,
                relation.version,
                i64::from(relation.matched),
                i64::from(relation.veto_hit),
                relation.clip_file.map(|f| f.0),
                relation.score_x1000,
                relation.explained_x1000,
                span.map(|s| to_i64(s.clip_start_ms)),
                span.map(|s| to_i64(s.clip_end_ms)),
                span.map(|s| to_i64(s.source_start_ms)),
                span.map(|s| to_i64(s.source_end_ms)),
                span.map(|s| i64::try_from(s.matched_scenes).unwrap_or(i64::MAX)),
                span.map(|s| i64::try_from(s.clip_scenes).unwrap_or(i64::MAX)),
                now,
            ])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn active_alignment(
        &self,
        a: FileId,
        b: FileId,
    ) -> Result<Option<(FileId, PartialEdgeSpan)>> {
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        let active: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM duplicate_group_members m \
             JOIN duplicate_groups g ON g.id = m.group_id \
             JOIN similarity_edges e ON e.group_id = g.id AND e.file_a = ?1 AND e.file_b = ?2 \
             WHERE m.file_id = ?1 AND g.origin = 'learned')",
                params![lo.0, hi.0],
                |r| r.get(0),
            )
            .map_err(map_err)?;
        if !active {
            return Ok(None);
        }
        Ok(self
            .get(a, b)?
            .filter(|r| r.matched && !r.veto_hit)
            .and_then(|r| r.clip_file.zip(r.span))
            .filter(|(clip, _)| *clip == a || *clip == b))
    }

    pub fn get(&self, a: FileId, b: FileId) -> Result<Option<LearnedRelation>> {
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        self.conn
            .prepare_cached(
                "SELECT file_a, file_b, version, matched, veto_hit, clip_file, score_x1000, \
                    explained_x1000, clip_start_ms, clip_end_ms, source_start_ms, source_end_ms, \
                    matched_scenes, clip_scenes \
                 FROM learned_relations WHERE file_a = ?1 AND file_b = ?2",
            )
            .map_err(map_err)?
            .query_row(params![a.0, b.0], row_to_relation)
            .optional()
            .map_err(map_err)
    }

    /// Relations of `version` the learned path keeps on its own (matched, no veto hit, not in a pHash
    /// group as of the last reconcile), in pair order: the ones that become learned groups.
    pub fn learned_only_accepted(&self, version: &str) -> Result<Vec<LearnedRelation>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT file_a, file_b, version, matched, veto_hit, clip_file, score_x1000, \
                    explained_x1000, clip_start_ms, clip_end_ms, source_start_ms, source_end_ms, \
                    matched_scenes, clip_scenes \
                 FROM learned_relations \
                 WHERE version = ?1 AND matched = 1 AND veto_hit = 0 AND phash_found = 0 \
                 ORDER BY file_a, file_b",
            )
            .map_err(map_err)?;
        let excluded = super::PartialMihRepo::new(self.conn).shared_credits()?;
        stmt.query_map(params![version], row_to_relation)
            .map_err(map_err)?
            .filter(|row| {
                row.as_ref()
                    .ok()
                    .is_none_or(|r| !excluded.contains(&(r.file_a, r.file_b)))
            })
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)
    }

    /// Removes every relation, verified marker and learned group (user cleanup of precise-scan data),
    /// bumping the groups revision when groups went away. pHash groups are untouched. Returns the
    /// learned groups removed.
    pub fn clear_all(&self) -> Result<usize> {
        let had_grades: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM learned_relations WHERE grade IS NOT NULL)",
                [],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        self.conn
            .execute_batch("DELETE FROM learned_relations; DELETE FROM learned_verified;")
            .map_err(map_err)?;
        let groups = self
            .conn
            .execute("DELETE FROM duplicate_groups WHERE origin = 'learned'", [])
            .map_err(map_err)?;
        if groups > 0 || had_grades {
            SystemMetadataRepo::new(self.conn).bump_groups_revision()?;
        }
        Ok(groups)
    }

    /// Opening vetoes share the flag with ordinary vetoes. Re-run the verifier
    /// when witnesses leave instead of clearing a potentially unrelated veto.
    pub fn vetoed_matches(&self, version: &str) -> Result<Vec<(FileId, FileId)>> {
        self.conn
            .prepare_cached(
                "SELECT file_a, file_b FROM learned_relations
             WHERE version = ?1 AND matched = 1 AND veto_hit = 1",
            )
            .map_err(map_err)?
            .query_map([version], |row| {
                Ok((FileId(row.get(0)?), FileId(row.get(1)?)))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)
    }

    /// Rejects a relation the way the veto does (the learned path keeps no group for it, and a later
    /// pHash relation of the pair gets `NEEDS_REVIEW`). Kept until the pair is verified again.
    pub fn reject(&self, a: FileId, b: FileId) -> Result<()> {
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        self.conn
            .prepare_cached(
                "UPDATE learned_relations SET veto_hit = 1 WHERE file_a = ?1 AND file_b = ?2",
            )
            .map_err(map_err)?
            .execute(params![a.0, b.0])
            .map_err(map_err)?;
        Ok(())
    }

    /// `(phash_found, grade)` of a pair, if it has a row.
    pub fn evidence(&self, a: FileId, b: FileId) -> Result<Option<(bool, Option<String>)>> {
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        self.conn
            .prepare_cached(
                "SELECT phash_found, grade FROM learned_relations WHERE file_a = ?1 AND file_b = ?2",
            )
            .map_err(map_err)?
            .query_row(params![a.0, b.0], |row| {
                Ok((row.get::<_, i64>(0)? != 0, row.get(1)?))
            })
            .optional()
            .map_err(map_err)
    }

    /// Drops results and verified markers of other relation versions (the rematch trigger).
    /// Returns the number of relation rows removed.
    pub fn delete_other_versions(&self, version: &str) -> Result<usize> {
        let removed = self
            .conn
            .execute(
                "DELETE FROM learned_relations WHERE version <> ?1",
                params![version],
            )
            .map_err(map_err)?;
        self.conn
            .execute(
                "DELETE FROM learned_verified WHERE version <> ?1",
                params![version],
            )
            .map_err(map_err)?;
        Ok(removed)
    }

    /// Removes every result of a file (before it is verified again).
    pub fn delete_for_file(&self, file: FileId) -> Result<()> {
        self.conn
            .prepare_cached("DELETE FROM learned_relations WHERE file_a = ?1 OR file_b = ?1")
            .map_err(map_err)?
            .execute(params![file.0])
            .map_err(map_err)?;
        Ok(())
    }

    /// Whether any file went through a pass under `version` (false means the next pass is cold).
    pub fn any_verified(&self, version: &str) -> Result<bool> {
        self.conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM learned_verified WHERE version = ?1)")
            .map_err(map_err)?
            .query_row(params![version], |row| row.get(0))
            .map_err(map_err)
    }

    /// Active files with DONE embeddings of `model_id` that were not verified under `version` with
    /// their current embeddings, in id order.
    pub fn dirty_files(&self, model_id: &str, version: &str) -> Result<Vec<FileId>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT e.file_id FROM learned_embeddings e JOIN files f ON f.id = e.file_id \
                 WHERE e.model_id = ?1 AND e.status = 'DONE' AND f.deleted_at IS NULL \
                   AND NOT EXISTS (SELECT 1 FROM learned_verified v WHERE v.file_id = e.file_id \
                       AND v.version = ?2 AND v.embedding_created_at = e.created_at) \
                 ORDER BY e.file_id",
            )
            .map_err(map_err)?;
        stmt.query_map(params![model_id, version], |row| Ok(FileId(row.get(0)?)))
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)
    }

    /// Records that `file` went through a pass with the embeddings written at `embedding_created_at`.
    pub fn mark_verified(
        &self,
        file: FileId,
        version: &str,
        embedding_created_at: i64,
    ) -> Result<()> {
        self.conn
            .prepare_cached(
                "INSERT INTO learned_verified(file_id, version, embedding_created_at) \
                 SELECT ?1, ?2, ?3 FROM files WHERE id = ?1 \
                 ON CONFLICT(file_id) DO UPDATE SET version = excluded.version, \
                    embedding_created_at = excluded.embedding_created_at",
            )
            .map_err(map_err)?
            .execute(params![file.0, version, embedding_created_at])
            .map_err(map_err)?;
        Ok(())
    }

    /// Pairs of a non-EXACT pHash group whose files both have DONE embeddings of `model_id` and no
    /// result yet (decision C grade evidence), at most `limit`.
    pub fn phash_pairs_without_result(
        &self,
        model_id: &str,
        limit: usize,
    ) -> Result<Vec<(FileId, FileId)>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT DISTINCT ma.file_id, mb.file_id FROM duplicate_group_members ma \
                 JOIN duplicate_group_members mb \
                    ON mb.group_id = ma.group_id AND mb.file_id > ma.file_id \
                 JOIN duplicate_groups g ON g.id = ma.group_id \
                 WHERE g.origin = 'phash' AND g.trust_level <> 'EXACT' \
                   AND EXISTS (SELECT 1 FROM learned_embeddings e WHERE e.file_id = ma.file_id \
                       AND e.model_id = ?1 AND e.status = 'DONE') \
                   AND EXISTS (SELECT 1 FROM learned_embeddings e WHERE e.file_id = mb.file_id \
                       AND e.model_id = ?1 AND e.status = 'DONE') \
                   AND NOT EXISTS (SELECT 1 FROM learned_relations r \
                       WHERE r.file_a = ma.file_id AND r.file_b = mb.file_id) \
                 ORDER BY ma.file_id, mb.file_id LIMIT ?2",
            )
            .map_err(map_err)?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        stmt.query_map(params![model_id, limit], |row| {
            Ok((FileId(row.get(0)?), FileId(row.get(1)?)))
        })
        .map_err(map_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(map_err)
    }

    /// Refreshes `phash_found` and the grade evidence, then makes the learned groups equal to the
    /// relations the learned path found alone (`matched`, no veto hit, not in a pHash group). The
    /// groups are only rewritten when the set of pairs changed.
    ///
    /// Atomic on its own (a savepoint, so it also nests inside a caller's transaction): the UI never
    /// sees half-rewritten learned groups, and a failure leaves the previous groups and grades.
    pub fn reconcile(&self, now: i64) -> Result<ReconcileOutcome> {
        self.reconcile_with_publication(Some(now))
    }

    /// Refresh pHash evidence without exposing provisional learned-only matches.
    pub fn reconcile_evidence(&self) -> Result<()> {
        self.reconcile_with_publication(None).map(|_| ())
    }

    fn reconcile_with_publication(&self, publish_at: Option<i64>) -> Result<ReconcileOutcome> {
        self.conn
            .execute_batch("SAVEPOINT learned_reconcile")
            .map_err(map_err)?;
        match self.reconcile_inner(publish_at) {
            Ok(outcome) => {
                self.conn
                    .execute_batch("RELEASE learned_reconcile")
                    .map_err(map_err)?;
                Ok(outcome)
            }
            Err(error) => {
                self.conn
                    .execute_batch("ROLLBACK TO learned_reconcile; RELEASE learned_reconcile")
                    .map_err(map_err)?;
                Err(error)
            }
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "One reconcile step list; splitting it would scatter the grade/group invariants."
    )]
    fn reconcile_inner(&self, publish_at: Option<i64>) -> Result<ReconcileOutcome> {
        self.conn.execute(REFRESH_PHASH, []).map_err(map_err)?;
        let grade = "CASE WHEN phash_found = 0 THEN NULL WHEN matched = 1 AND veto_hit = 0 THEN 'CONFIRMED' ELSE 'NEEDS_REVIEW' END";
        let grade_changes = self
            .conn
            .execute(
                &format!(
                    "UPDATE learned_relations SET grade = {grade} WHERE grade IS NOT ({grade})"
                ),
                [],
            )
            .map_err(map_err)?;
        let Some(now) = publish_at else {
            if grade_changes > 0 {
                SystemMetadataRepo::new(self.conn).bump_groups_revision()?;
            }
            return Ok(ReconcileOutcome::default());
        };
        let mut desired = self.pairs(
            "SELECT file_a, file_b FROM learned_relations \
             WHERE matched = 1 AND veto_hit = 0 AND phash_found = 0 \
               AND EXISTS (SELECT 1 FROM files a WHERE a.id = file_a AND a.deleted_at IS NULL) \
               AND EXISTS (SELECT 1 FROM files b WHERE b.id = file_b AND b.deleted_at IS NULL)",
        )?;
        for pair in super::PartialMihRepo::new(self.conn).shared_credits()? {
            desired.remove(&pair);
        }
        let (mut existing, existing_ids, malformed_groups) = self.existing_learned_groups()?;
        let mut outcome = ReconcileOutcome {
            learned_groups: desired.len(),
            ..ReconcileOutcome::default()
        };
        if malformed_groups.is_empty() {
            for (&pair, &group_id) in &existing_ids {
                if !desired.contains(&pair) {
                    self.conn
                        .execute(
                            "DELETE FROM duplicate_groups WHERE id = ?1 AND origin = 'learned'",
                            params![group_id],
                        )
                        .map_err(map_err)?;
                }
            }
        } else {
            self.conn
                .execute("DELETE FROM duplicate_groups WHERE origin = 'learned'", [])
                .map_err(map_err)?;
            existing.clear();
        }
        let new_pairs: Vec<_> = desired.difference(&existing).copied().collect();
        if desired != existing || !malformed_groups.is_empty() {
            let edges = SimilarityEdgesRepo::new(self.conn);
            for (a, b) in new_pairs {
                let relation = self.get(a, b)?.ok_or_else(|| {
                    dupesift_core::Error::Database(format!(
                        "learned relation {}-{} vanished during reconcile",
                        a.0, b.0
                    ))
                })?;
                self.conn
                    .prepare_cached(
                        "INSERT INTO duplicate_groups \
                            (trust_level, created_at, updated_at, origin) \
                         VALUES (?1, ?2, ?2, 'learned')",
                    )
                    .map_err(map_err)?
                    .execute(params![TrustLevel::Possible.as_text(), now])
                    .map_err(map_err)?;
                let group_id = self.conn.last_insert_rowid();
                for file in [a, b] {
                    self.conn
                        .prepare_cached(
                            "INSERT INTO duplicate_group_members (group_id, file_id) VALUES (?1, ?2)",
                        )
                        .map_err(map_err)?
                        .execute(params![group_id, file.0])
                        .map_err(map_err)?;
                }
                let clip = relation.clip_file.unwrap_or(a);
                let source = if clip == a { b } else { a };
                edges.insert(&SimilarityEdge {
                    group_id,
                    file_a: clip,
                    file_b: source,
                    score_x1000: relation.score_x1000,
                    partial_span: relation.span,
                    intro_outro: false,
                })?;
            }
            outcome.rewritten = true;
        }
        if outcome.rewritten || grade_changes > 0 {
            SystemMetadataRepo::new(self.conn).bump_groups_revision()?;
        }
        let count = |grade: &str| -> Result<usize> {
            let n: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM learned_relations WHERE grade = ?1",
                    params![grade],
                    |row| row.get(0),
                )
                .map_err(map_err)?;
            Ok(usize::try_from(n).unwrap_or(0))
        };
        outcome.confirmed = count("CONFIRMED")?;
        outcome.needs_review = count("NEEDS_REVIEW")?;
        Ok(outcome)
    }

    fn existing_learned_groups(&self) -> Result<ExistingLearnedGroups> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT g.id, MIN(m.file_id), MAX(m.file_id), COUNT(*) \
                 FROM duplicate_groups g \
                 JOIN duplicate_group_members m ON m.group_id = g.id \
                 WHERE g.origin = 'learned' GROUP BY g.id",
            )
            .map_err(map_err)?;
        let groups = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    FileId(row.get(1)?),
                    FileId(row.get(2)?),
                    row.get::<_, i64>(3)?,
                ))
            })
            .map_err(map_err)?;
        let mut pairs = BTreeSet::new();
        let mut ids = BTreeMap::new();
        let mut malformed = Vec::new();
        for group in groups {
            let (id, a, b, member_count) = group.map_err(map_err)?;
            let pair = (a, b);
            if member_count != 2 || !pairs.insert(pair) {
                malformed.push(id);
            } else {
                ids.insert(pair, id);
            }
        }
        Ok((pairs, ids, malformed))
    }

    fn pairs(&self, sql: &str) -> Result<BTreeSet<(FileId, FileId)>> {
        let mut stmt = self.conn.prepare(sql).map_err(map_err)?;
        stmt.query_map([], |row| Ok((FileId(row.get(0)?), FileId(row.get(1)?))))
            .map_err(map_err)?
            .collect::<rusqlite::Result<BTreeSet<_>>>()
            .map_err(map_err)
    }
}

fn row_to_relation(row: &rusqlite::Row<'_>) -> rusqlite::Result<LearnedRelation> {
    let span = row
        .get::<_, Option<i64>>(8)?
        .map(|_| -> rusqlite::Result<PartialEdgeSpan> {
            Ok(PartialEdgeSpan {
                clip_start_ms: to_u64(row.get(8)?),
                clip_end_ms: to_u64(row.get(9)?),
                source_start_ms: to_u64(row.get(10)?),
                source_end_ms: to_u64(row.get(11)?),
                matched_scenes: usize::try_from(to_u64(row.get(12)?)).unwrap_or(usize::MAX),
                clip_scenes: usize::try_from(to_u64(row.get(13)?)).unwrap_or(usize::MAX),
            })
        })
        .transpose()?;
    Ok(LearnedRelation {
        file_a: FileId(row.get(0)?),
        file_b: FileId(row.get(1)?),
        version: row.get(2)?,
        matched: row.get::<_, i64>(3)? != 0,
        veto_hit: row.get::<_, i64>(4)? != 0,
        clip_file: row.get::<_, Option<i64>>(5)?.map(FileId),
        score_x1000: row.get(6)?,
        explained_x1000: row.get(7)?,
        span,
    })
}

#[cfg(test)]
#[allow(clippy::many_single_char_names)]
mod tests {
    use super::*;
    use crate::repo::{DuplicateGroupsRepo, SystemMetadataRepo};

    #[test]
    fn reconcile_cost_ignores_unrelated_groups_after_early_analyze() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let [a, b, c, d] = ["/s/a", "/s/b", "/s/c", "/s/d"].map(|n| file(conn, n));
        LearnedRelationsRepo::new(conn)
            .upsert(&relation(a, b, true, false), 1)
            .unwrap();
        phash_group(conn, TrustLevel::Possible, &[c, d]);
        conn.execute_batch("ANALYZE duplicate_groups").unwrap();
        let steps = || {
            let mut stmt = conn.prepare(REFRESH_PHASH).unwrap();
            stmt.execute([]).unwrap();
            stmt.get_status(rusqlite::StatementStatus::VmStep)
        };
        let initial = steps();
        for _ in 0..100 {
            phash_group(conn, TrustLevel::Possible, &[c, d]);
        }
        let grown = steps();
        eprintln!("VM steps {initial} -> {grown}");
        assert!(grown <= initial * 2, "VM steps {initial} -> {grown}");
    }

    fn file(conn: &Connection, name: &str) -> FileId {
        conn.execute(
            "INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,content_hash,duration_ms) \
             VALUES(?1,?1,100,1,1,1,zeroblob(32),60000)",
            params![name],
        )
        .unwrap();
        FileId(conn.last_insert_rowid())
    }

    fn relation(a: FileId, b: FileId, matched: bool, veto_hit: bool) -> LearnedRelation {
        LearnedRelation {
            file_a: a,
            file_b: b,
            version: "v1".into(),
            matched,
            veto_hit,
            clip_file: matched.then_some(b),
            score_x1000: 900,
            explained_x1000: 950,
            span: matched.then_some(PartialEdgeSpan {
                clip_start_ms: 0,
                clip_end_ms: 30_000,
                source_start_ms: 10_000,
                source_end_ms: 40_000,
                matched_scenes: 30,
                clip_scenes: 31,
            }),
        }
    }

    fn phash_group(conn: &Connection, trust: TrustLevel, members: &[FileId]) -> i64 {
        let groups = DuplicateGroupsRepo::new(conn);
        let id = groups.create(trust, 1).unwrap();
        for m in members {
            groups.add_member(id, *m).unwrap();
        }
        id
    }

    fn learned_groups(conn: &Connection) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM duplicate_groups WHERE origin = 'learned'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn reconcile_unions_learned_only_relations_and_grades_phash_ones() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let [a, b, c, d, e] = ["/s/a", "/s/b", "/s/c", "/s/d", "/s/e"].map(|n| file(conn, n));
        let repo = LearnedRelationsRepo::new(conn);
        // a-b: learned only, accepted -> learned group.
        repo.upsert(&relation(a, b, true, false), 1).unwrap();
        // a-c: learned only, vetoed -> nothing.
        repo.upsert(&relation(a, c, true, true), 1).unwrap();
        // c-d: pHash found, learned agrees -> CONFIRMED, no learned group.
        repo.upsert(&relation(c, d, true, false), 1).unwrap();
        // d-e: pHash found, learned disagrees -> NEEDS_REVIEW.
        repo.upsert(&relation(d, e, false, false), 1).unwrap();
        // b-e: pHash found, raw learned matches but veto hit -> NEEDS_REVIEW (learned path disagrees).
        repo.upsert(&relation(b, e, true, true), 1).unwrap();
        let p1 = phash_group(conn, TrustLevel::Possible, &[c, d]);
        phash_group(conn, TrustLevel::VeryLikely, &[d, e]);
        phash_group(conn, TrustLevel::Possible, &[b, e]);

        let outcome = repo.reconcile(5).unwrap();
        assert!(outcome.rewritten);
        assert_eq!(
            (
                outcome.learned_groups,
                outcome.confirmed,
                outcome.needs_review
            ),
            (1, 1, 2)
        );
        assert_eq!(learned_groups(conn), 1);
        assert_eq!(
            repo.evidence(d, c).unwrap(),
            Some((true, Some("CONFIRMED".into())))
        );
        assert_eq!(
            repo.evidence(d, e).unwrap(),
            Some((true, Some("NEEDS_REVIEW".into())))
        );
        assert_eq!(
            repo.evidence(b, e).unwrap(),
            Some((true, Some("NEEDS_REVIEW".into())))
        );
        assert_eq!(repo.evidence(a, b).unwrap(), Some((false, None)));
        let edge: (i64, i64, i64) = conn
            .query_row(
                "SELECT e.file_a, e.file_b, e.clip_end_ms FROM similarity_edges e \
                 JOIN duplicate_groups g ON g.id = e.group_id WHERE g.origin = 'learned'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(edge, (a.0, b.0, 30_000));

        // Nothing changed: no rewrite. pHash groups untouched throughout.
        assert!(!repo.reconcile(6).unwrap().rewritten);
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM duplicate_groups WHERE origin = 'phash'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            3
        );

        // pHash rebuilds replace only their own groups.
        DuplicateGroupsRepo::new(conn)
            .delete_by_trust(TrustLevel::Possible)
            .unwrap();
        assert_eq!(
            learned_groups(conn),
            1,
            "pHash rebuild keeps learned groups"
        );
        let _ = p1;
        // c-d lost its pHash group: it becomes a learned-only relation (no veto) and gets a group.
        let outcome = repo.reconcile(7).unwrap();
        assert!(outcome.rewritten);
        assert_eq!(outcome.learned_groups, 2);
        assert_eq!(repo.evidence(c, d).unwrap(), Some((false, None)));

        // pHash finds a-b later: the learned group goes, the pair is CONFIRMED.
        phash_group(conn, TrustLevel::Possible, &[a, b]);
        let outcome = repo.reconcile(8).unwrap();
        assert_eq!((outcome.learned_groups, outcome.confirmed), (1, 1));
    }

    #[test]
    fn version_change_drops_results_and_markers() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let [a, b] = ["/s/a", "/s/b"].map(|n| file(conn, n));
        let repo = LearnedRelationsRepo::new(conn);
        repo.upsert(&relation(a, b, true, false), 1).unwrap();
        repo.mark_verified(a, "v1", 3).unwrap();
        assert!(repo.any_verified("v1").unwrap());
        assert_eq!(repo.delete_other_versions("v1").unwrap(), 0);
        assert_eq!(repo.delete_other_versions("v2").unwrap(), 1);
        assert!(!repo.any_verified("v2").unwrap());
        assert!(!repo.any_verified("v1").unwrap());
        assert!(repo.get(a, b).unwrap().is_none());
    }

    #[test]
    fn grade_changes_invalidate_once_and_cleanup_removes_the_badge() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let a = file(conn, "/grade/a");
        let b = file(conn, "/grade/b");
        phash_group(conn, TrustLevel::Possible, &[a, b]);
        let repo = LearnedRelationsRepo::new(conn);
        let metadata = SystemMetadataRepo::new(conn);
        let before = metadata.groups_revision().unwrap();
        repo.upsert(&relation(a, b, true, false), 1).unwrap();
        repo.reconcile(2).unwrap();
        assert_eq!(metadata.groups_revision().unwrap(), before + 1);
        repo.reconcile(3).unwrap();
        assert_eq!(metadata.groups_revision().unwrap(), before + 1);
        repo.clear_all().unwrap();
        assert_eq!(metadata.groups_revision().unwrap(), before + 2);
        repo.clear_all().unwrap();
        assert_eq!(metadata.groups_revision().unwrap(), before + 2);
    }

    #[test]
    fn reconcile_bumps_groups_revision_only_when_learned_groups_change() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let [a, b] = ["/s/a", "/s/b"].map(|n| file(conn, n));
        let repo = LearnedRelationsRepo::new(conn);
        repo.upsert(&relation(a, b, true, false), 1).unwrap();
        let metadata = SystemMetadataRepo::new(conn);

        let partial = crate::repo::PartialMihRepo::new(conn);
        partial.mark_results_current().unwrap();
        assert!(repo.reconcile(2).unwrap().rewritten);
        assert!(!partial.results_current().unwrap());
        assert_eq!(metadata.groups_revision().unwrap(), 1);

        partial.mark_results_current().unwrap();
        assert!(!repo.reconcile(3).unwrap().rewritten);
        assert!(partial.results_current().unwrap());
        assert_eq!(metadata.groups_revision().unwrap(), 1);
        repo.clear_all().unwrap();
        assert!(!partial.results_current().unwrap());
    }

    #[test]
    fn reconcile_preserves_unchanged_learned_group_rows() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let [a, b, c] = ["/s/a", "/s/b", "/s/c"].map(|n| file(conn, n));
        let repo = LearnedRelationsRepo::new(conn);
        repo.upsert(&relation(a, b, true, false), 1).unwrap();
        repo.reconcile(2).unwrap();
        let original: i64 = conn
            .query_row(
                "SELECT id FROM duplicate_groups WHERE origin='learned'",
                [],
                |row| row.get(0),
            )
            .unwrap();

        repo.upsert(&relation(a, c, true, false), 3).unwrap();
        assert!(repo.reconcile(4).unwrap().rewritten);
        let preserved = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM duplicate_groups WHERE id=?1 AND origin='learned')",
                [original],
                |row| row.get::<_, bool>(0),
            )
            .unwrap();
        assert!(preserved, "unchanged learned pair keeps its group identity");
    }

    #[test]
    fn reconcile_removes_groups_containing_soft_deleted_files() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let [a, b] = ["/s/a", "/s/b"].map(|n| file(conn, n));
        let repo = LearnedRelationsRepo::new(conn);
        repo.upsert(&relation(a, b, true, false), 1).unwrap();
        assert_eq!(repo.reconcile(2).unwrap().learned_groups, 1);

        conn.execute("UPDATE files SET deleted_at = 3 WHERE id = ?1", [b.0])
            .unwrap();
        let outcome = repo.reconcile(4).unwrap();

        assert!(outcome.rewritten);
        assert_eq!(outcome.learned_groups, 0);
        assert_eq!(learned_groups(conn), 0);
    }

    #[test]
    fn shared_credits_do_not_resurface_as_learned_only_groups() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let [a, b] = ["/s/a", "/s/b"].map(|n| file(conn, n));
        let repo = LearnedRelationsRepo::new(conn);
        repo.upsert(&relation(a, b, true, false), 1).unwrap();
        let partial = crate::repo::PartialMihRepo::new(conn);
        partial.set_shared_credits(&[(a, b)].into()).unwrap();
        assert_eq!(repo.reconcile(2).unwrap().learned_groups, 0);
        assert!(repo.learned_only_accepted("v1").unwrap().is_empty());
        partial.clear_persisted_state().unwrap();
        assert_eq!(repo.reconcile(3).unwrap().learned_groups, 1);
    }

    #[test]
    fn learned_only_relations_can_be_listed_and_rejected() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let [a, b, c, d] = ["/s/a", "/s/b", "/s/c", "/s/d"].map(|n| file(conn, n));
        let repo = LearnedRelationsRepo::new(conn);
        repo.upsert(&relation(a, b, true, false), 1).unwrap();
        repo.upsert(&relation(a, c, true, true), 1).unwrap(); // vetoed
        repo.upsert(&relation(c, d, true, false), 1).unwrap(); // pHash found
        phash_group(conn, TrustLevel::Possible, &[c, d]);
        repo.reconcile(2).unwrap();
        let listed: Vec<_> = repo
            .learned_only_accepted("v1")
            .unwrap()
            .iter()
            .map(|r| (r.file_a, r.file_b))
            .collect();
        assert_eq!(listed, vec![(a, b)]);
        assert!(repo.learned_only_accepted("v2").unwrap().is_empty());

        repo.reject(b, a).unwrap();
        assert!(repo.get(a, b).unwrap().unwrap().veto_hit);
        assert_eq!(repo.reconcile(3).unwrap().learned_groups, 0);
        assert!(repo.learned_only_accepted("v1").unwrap().is_empty());
    }

    #[test]
    fn clear_all_removes_learned_data_but_keeps_phash_groups() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let [a, b, c, d] = ["/s/a", "/s/b", "/s/c", "/s/d"].map(|n| file(conn, n));
        let repo = LearnedRelationsRepo::new(conn);
        repo.upsert(&relation(a, b, true, false), 1).unwrap();
        repo.mark_verified(a, "v1", 1).unwrap();
        phash_group(conn, TrustLevel::Possible, &[c, d]);
        repo.reconcile(2).unwrap();
        let metadata = SystemMetadataRepo::new(conn);
        let before = metadata.groups_revision().unwrap();

        assert_eq!(repo.clear_all().unwrap(), 1);
        assert!(repo.get(a, b).unwrap().is_none());
        assert!(!repo.any_verified("v1").unwrap());
        assert_eq!(learned_groups(conn), 0);
        let phash: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM duplicate_groups WHERE origin = 'phash'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(phash, 1);
        assert!(metadata.groups_revision().unwrap() > before);
        assert_eq!(repo.clear_all().unwrap(), 0, "nothing left");
    }

    #[test]
    fn dirty_files_follow_embedding_markers_and_phash_pairs_need_results() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let [a, b, c] = ["/s/a", "/s/b", "/s/c"].map(|n| file(conn, n));
        for (f, created) in [(a, 10), (b, 10), (c, 10)] {
            conn.execute(
                "INSERT INTO learned_embeddings(file_id,model_id,status,content_hash,sample_count,dims,scale,blob,created_at) \
                 VALUES(?1,'m','DONE',zeroblob(32),1,1,1.0,x'01',?2)",
                params![f.0, created],
            )
            .unwrap();
        }
        let repo = LearnedRelationsRepo::new(conn);
        assert_eq!(repo.dirty_files("m", "v").unwrap(), vec![a, b, c]);
        repo.mark_verified(a, "v", 10).unwrap();
        repo.mark_verified(b, "v", 9).unwrap(); // older embeddings: still dirty
        assert_eq!(repo.dirty_files("m", "v").unwrap(), vec![b, c]);

        phash_group(conn, TrustLevel::Possible, &[a, b, c]);
        phash_group(conn, TrustLevel::Exact, &[a, c]);
        assert_eq!(
            repo.phash_pairs_without_result("m", 10).unwrap(),
            vec![(a, b), (a, c), (b, c)]
        );
        repo.upsert(&relation(a, b, false, false), 1).unwrap();
        assert_eq!(
            repo.phash_pairs_without_result("m", 1).unwrap(),
            vec![(a, c)]
        );
        repo.delete_for_file(b).unwrap();
        assert!(repo.get(a, b).unwrap().is_none());
    }

    #[test]
    fn failed_reconcile_leaves_grades_and_learned_groups_untouched() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let [a, b, c, d] = ["/s/a", "/s/b", "/s/c", "/s/d"].map(|n| file(conn, n));
        let repo = LearnedRelationsRepo::new(conn);
        repo.upsert(&relation(a, b, true, false), 1).unwrap();
        repo.reconcile(2).unwrap();
        assert_eq!(learned_groups(conn), 1);
        let grades_before = repo.graded_pairs().unwrap();

        // Next reconcile would drop a-b's learned group, add c-d's and grade a pHash pair; make the
        // member insert fail midway.
        repo.upsert(&relation(c, d, true, false), 3).unwrap();
        phash_group(conn, TrustLevel::Possible, &[a, b]);
        conn.execute_batch(
            "CREATE TEMP TRIGGER fail_member_insert BEFORE INSERT ON duplicate_group_members \
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .unwrap();
        assert!(repo.reconcile(4).is_err());

        assert_eq!(repo.graded_pairs().unwrap(), grades_before);
        assert_eq!(
            learned_groups(conn),
            1,
            "the old learned group must survive"
        );
        assert!(
            conn.is_autocommit(),
            "the savepoint must be released after the rollback"
        );

        conn.execute_batch("DROP TRIGGER fail_member_insert")
            .unwrap();
        let outcome = repo.reconcile(5).unwrap();
        assert_eq!(outcome.learned_groups, 1);
        assert_eq!(learned_groups(conn), 1);
    }
}
