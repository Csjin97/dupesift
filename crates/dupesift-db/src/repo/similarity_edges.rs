use std::collections::HashMap;

use dupesift_core::Result;
use dupesift_core::types::FileId;
use rusqlite::{Connection, Row, params, params_from_iter};

use super::duplicate_groups::TrustLevel;
use crate::connection::map_err;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartialEdgeSpan {
    pub clip_start_ms: u64,
    pub clip_end_ms: u64,
    pub source_start_ms: u64,
    pub source_end_ms: u64,
    pub matched_scenes: usize,
    pub clip_scenes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimilarityEdge {
    pub group_id: i64,
    pub file_a: FileId,
    pub file_b: FileId,
    pub score_x1000: i32,
    pub partial_span: Option<PartialEdgeSpan>,
    pub intro_outro: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectPairRelation {
    pub trust_level: TrustLevel,
    pub non_transitive: bool,
    pub intro_outro: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PossibleMatchRateRow {
    pub group_id: i64,
    pub file_a: FileId,
    pub file_b: FileId,
    pub matched_scenes: u64,
    pub clip_scenes: u64,
}

pub struct SimilarityEdgesRepo<'a> {
    conn: &'a Connection,
}

impl<'a> SimilarityEdgesRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn insert(&self, edge: &SimilarityEdge) -> Result<()> {
        let (a, b) = if edge.file_a.0 <= edge.file_b.0 {
            (edge.file_a, edge.file_b)
        } else {
            (edge.file_b, edge.file_a)
        };
        let span = edge.partial_span.as_ref();
        self.conn
            .prepare_cached(
                "INSERT INTO similarity_edges \
                 (group_id, file_a, file_b, score_x1000, clip_start_ms, clip_end_ms, \
                  source_start_ms, source_end_ms, matched_scenes, clip_scenes, intro_outro) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )
            .map_err(map_err)?
            .execute(params![
                edge.group_id,
                a.0,
                b.0,
                edge.score_x1000,
                span.map(|s| span_to_i64(s.clip_start_ms)),
                span.map(|s| span_to_i64(s.clip_end_ms)),
                span.map(|s| span_to_i64(s.source_start_ms)),
                span.map(|s| span_to_i64(s.source_end_ms)),
                span.map(|s| scenes_to_i64(s.matched_scenes)),
                span.map(|s| scenes_to_i64(s.clip_scenes)),
                i64::from(edge.intro_outro),
            ])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn list_for_group(&self, group_id: i64) -> Result<Vec<SimilarityEdge>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT group_id, file_a, file_b, score_x1000, clip_start_ms, clip_end_ms, \
                 source_start_ms, source_end_ms, matched_scenes, clip_scenes, intro_outro \
                 FROM similarity_edges WHERE group_id = ?1 \
                 ORDER BY file_a ASC, file_b ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![group_id], row_to_edge)
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn list_by_trust(&self, trust: TrustLevel) -> Result<Vec<SimilarityEdge>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT e.group_id, e.file_a, e.file_b, e.score_x1000, e.clip_start_ms, \
                 e.clip_end_ms, e.source_start_ms, e.source_end_ms, e.matched_scenes, \
                 e.clip_scenes, e.intro_outro \
                 FROM similarity_edges e \
                 INNER JOIN duplicate_groups g ON g.id = e.group_id \
                 WHERE g.trust_level = ?1 AND g.origin = 'phash' \
                 ORDER BY e.file_a ASC, e.file_b ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![trust.as_text()], row_to_edge)
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    /// Visit at most one page of physical rows, including unrelated groups. No global sort.
    pub fn partial_page(
        &self,
        after: i64,
        limit: u32,
        mut visit: impl FnMut(SimilarityEdge, usize, usize),
    ) -> Result<Option<i64>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT e.rowid, e.*, g.trust_level = 'POSSIBLE' AND g.origin = 'phash' AS wanted,
                    a.scene_count AS ca, b.scene_count AS cb
             FROM similarity_edges e CROSS JOIN duplicate_groups g
             LEFT JOIN partial_index_files a ON a.file_id = e.file_a
             LEFT JOIN partial_index_files b ON b.file_id = e.file_b
             WHERE e.rowid > ?1 AND g.id = e.group_id ORDER BY e.rowid LIMIT ?2",
            )
            .map_err(map_err)?;
        let mut rows = stmt.query(params![after, limit]).map_err(map_err)?;
        let mut last = None;
        while let Some(row) = rows.next().map_err(map_err)? {
            last = Some(row.get(0).map_err(map_err)?);
            if row.get::<_, bool>("wanted").map_err(map_err)?
                && let Some(a) = row.get::<_, Option<i64>>("ca").map_err(map_err)?
                && let Some(b) = row.get::<_, Option<i64>>("cb").map_err(map_err)?
            {
                visit(
                    row_to_edge(row).map_err(map_err)?,
                    i64_to_usize(a),
                    i64_to_usize(b),
                );
            }
        }
        Ok(last)
    }

    pub fn list_transitive_for_files(
        &self,
        trust: TrustLevel,
        file_ids: &[FileId],
    ) -> Result<Vec<SimilarityEdge>> {
        let mut ids = file_ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut edges = Vec::new();
        crate::for_each_in_chunk_of(&ids, 200, |batch, placeholders| {
            let sql = format!(
                "SELECT e.group_id, e.file_a, e.file_b, e.score_x1000, e.clip_start_ms, \
                        e.clip_end_ms, e.source_start_ms, e.source_end_ms, e.matched_scenes, \
                        e.clip_scenes, e.intro_outro \
                 FROM similarity_edges e \
                 INNER JOIN duplicate_groups g ON g.id = e.group_id \
                 WHERE g.trust_level = ? AND g.non_transitive = 0 AND g.origin = 'phash' \
                   AND e.group_id IN (\
                     SELECT group_id FROM duplicate_group_members \
                     WHERE file_id IN ({placeholders}) \
                     UNION \
                     SELECT group_id FROM similarity_edges \
                     WHERE file_a IN ({placeholders}) OR file_b IN ({placeholders})\
                 ) ORDER BY e.file_a ASC, e.file_b ASC",
            );
            let binds = std::iter::once(rusqlite::types::Value::Text(trust.as_text().to_owned()))
                .chain(
                    batch
                        .iter()
                        .map(|file_id| rusqlite::types::Value::Integer(file_id.0)),
                )
                .chain(
                    batch
                        .iter()
                        .map(|file_id| rusqlite::types::Value::Integer(file_id.0)),
                )
                .chain(
                    batch
                        .iter()
                        .map(|file_id| rusqlite::types::Value::Integer(file_id.0)),
                );
            let mut stmt = self.conn.prepare_cached(&sql).map_err(map_err)?;
            edges.extend(
                stmt.query_map(params_from_iter(binds), row_to_edge)
                    .map_err(map_err)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(map_err)?,
            );
            Ok(())
        })?;
        edges.sort_unstable_by_key(|edge| (edge.group_id, edge.file_a, edge.file_b));
        edges.dedup_by_key(|edge| (edge.group_id, edge.file_a, edge.file_b));
        Ok(edges)
    }

    pub fn all_tagged_intro_outro(&self, group_ids: &[i64]) -> Result<HashMap<i64, bool>> {
        // Standalone multi-batch reads need the same snapshot across statements.
        let tx = (group_ids.len() > crate::SQLITE_IN_BATCH && self.conn.is_autocommit())
            .then(|| self.conn.unchecked_transaction())
            .transpose()
            .map_err(map_err)?;
        let mut tagged = HashMap::new();
        crate::for_each_in_chunk(group_ids, |batch, placeholders| {
            let sql = format!(
                "SELECT group_id, COUNT(*) = SUM(intro_outro) FROM similarity_edges \
                 WHERE group_id IN ({placeholders}) GROUP BY group_id"
            );
            let mut stmt = self.conn.prepare_cached(&sql).map_err(map_err)?;
            let rows = stmt
                .query_map(params_from_iter(batch), |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .map_err(map_err)?;
            for row in rows {
                let (id, all_tagged) = row.map_err(map_err)?;
                tagged.insert(id, all_tagged);
            }
            Ok(())
        })?;
        if let Some(tx) = tx {
            tx.commit().map_err(map_err)?;
        }
        Ok(tagged)
    }

    /// All `POSSIBLE` group edges (both `phash` and `learned`) that have a valid scene
    /// denominator (`clip_scenes > 0`).
    pub fn list_possible_match_rates(&self) -> Result<Vec<PossibleMatchRateRow>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT e.group_id, e.file_a, e.file_b, e.matched_scenes, e.clip_scenes \
                 FROM similarity_edges e \
                 INNER JOIN duplicate_groups g ON g.id = e.group_id \
                 WHERE g.trust_level = 'POSSIBLE' \
                   AND e.matched_scenes IS NOT NULL \
                   AND e.clip_scenes IS NOT NULL \
                   AND e.clip_scenes > 0",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(PossibleMatchRateRow {
                    group_id: row.get(0)?,
                    file_a: FileId(row.get(1)?),
                    file_b: FileId(row.get(2)?),
                    matched_scenes: i64_to_u64(row.get(3)?),
                    clip_scenes: i64_to_u64(row.get(4)?),
                })
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    /// Direct near (`VERY_LIKELY`, `non_transitive = 0`) edges whose endpoints are both active
    /// (not soft-deleted). Includes edges retained on a group after P3-2 bridge assignment where
    /// one endpoint is outside the group's member list.
    pub fn list_active_near_peer_edges(&self) -> Result<Vec<(FileId, FileId)>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT e.file_a, e.file_b \
                 FROM similarity_edges e \
                 INNER JOIN duplicate_groups g ON g.id = e.group_id \
                 INNER JOIN files fa ON fa.id = e.file_a AND fa.deleted_at IS NULL \
                 INNER JOIN files fb ON fb.id = e.file_b AND fb.deleted_at IS NULL \
                 WHERE g.trust_level = 'VERY_LIKELY' AND g.non_transitive = 0",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| Ok((FileId(row.get(0)?), FileId(row.get(1)?))))
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    /// Direct non-EXACT pHash similarity edges currently active between two files (`a != b`).
    pub fn list_direct_pair_relations(
        &self,
        a: FileId,
        b: FileId,
    ) -> Result<Vec<DirectPairRelation>> {
        if a == b {
            return Ok(Vec::new());
        }
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT g.trust_level, g.non_transitive, e.intro_outro \
                 FROM duplicate_group_members ma \
                 INNER JOIN duplicate_group_members mb ON mb.group_id = ma.group_id \
                 INNER JOIN duplicate_groups g ON g.id = ma.group_id \
                 INNER JOIN similarity_edges e \
                     ON e.group_id = g.id AND e.file_a = ?1 AND e.file_b = ?2 \
                 WHERE ma.file_id = ?1 AND mb.file_id = ?2 \
                   AND g.origin = 'phash' \
                   AND g.trust_level <> 'EXACT' \
                 ORDER BY g.id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![lo.0, hi.0], |row| {
                let trust_text: String = row.get(0)?;
                Ok((
                    trust_text,
                    row.get::<_, i64>(1)? != 0,
                    row.get::<_, i64>(2)? != 0,
                ))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        rows.into_iter()
            .map(|(trust_text, non_transitive, intro_outro)| {
                Ok(DirectPairRelation {
                    trust_level: TrustLevel::from_text(&trust_text)?,
                    non_transitive,
                    intro_outro,
                })
            })
            .collect()
    }
}

fn row_to_edge(row: &Row<'_>) -> rusqlite::Result<SimilarityEdge> {
    Ok(SimilarityEdge {
        group_id: row.get("group_id")?,
        file_a: FileId(row.get("file_a")?),
        file_b: FileId(row.get("file_b")?),
        score_x1000: row.get("score_x1000")?,
        partial_span: read_partial_span(row)?,
        intro_outro: row.get::<_, i64>("intro_outro")? != 0,
    })
}

fn read_partial_span(row: &Row<'_>) -> rusqlite::Result<Option<PartialEdgeSpan>> {
    let Some(clip_start_ms) = row.get::<_, Option<i64>>("clip_start_ms")? else {
        return Ok(None);
    };
    Ok(Some(PartialEdgeSpan {
        clip_start_ms: i64_to_u64(clip_start_ms),
        clip_end_ms: i64_to_u64(row.get::<_, i64>("clip_end_ms")?),
        source_start_ms: i64_to_u64(row.get::<_, i64>("source_start_ms")?),
        source_end_ms: i64_to_u64(row.get::<_, i64>("source_end_ms")?),
        matched_scenes: i64_to_usize(row.get::<_, i64>("matched_scenes")?),
        clip_scenes: i64_to_usize(row.get::<_, i64>("clip_scenes")?),
    }))
}

fn span_to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn scenes_to_i64(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn i64_to_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn i64_to_usize(value: i64) -> usize {
    usize::try_from(value).unwrap_or(0)
}
