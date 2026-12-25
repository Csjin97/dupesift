//! Changes are computed on immutable published views, outside the publisher locks.
use super::{Arc, HashMap, LibraryViewSnapshot, PoisonError, PublishedView, SearchKey};
use dupesift_ipc::protocol::{
    ClusterChanges, ClusterLocation, ClusterPage, ClusterQuery, ClusterSummary, ClusterUpsert,
    ReviewStatus,
};

const HISTORY_BYTES: usize = 64 * 1024 * 1024;
const MAX_CHANGES: usize = 1_000;

impl LibraryViewSnapshot {
    fn token(&self, key: &SearchKey) -> dupesift_core::Result<String> {
        if self.nonce.get().is_none() {
            let mut bytes = [0; 16];
            getrandom::fill(&mut bytes)
                .map_err(|e| dupesift_core::Error::Database(format!("view nonce: {e}")))?;
            let _ = self.nonce.set(bytes);
        }
        let mut hash = blake3::Hasher::new();
        hash.update(self.nonce.get().expect("initialized above"));
        hash.update(&self.revision.to_le_bytes());
        hash.update(&serde_json::to_vec(key).expect("serializable cluster query"));
        Ok(hash.finalize().to_hex().to_string())
    }

    // Reserve space for the current and across-roots position caches even if
    // the retained view has not filled them yet. Each row can match four slots
    // (trust/all × review/all) per mode, with Vec growth up to twice the length.
    fn retained_bytes(&self) -> usize {
        let mut bytes = size_of::<Self>()
            + self.summaries.capacity() * size_of::<ClusterSummary>()
            + self.max_match_rates.capacity() * size_of::<Option<super::MatchRate>>()
            + self.summaries.len() * 20 * size_of::<usize>();
        for row in &self.summaries {
            bytes += row.members.capacity() * size_of::<super::ClusterMemberDetail>()
                + row.learned_grades.capacity() * size_of::<dupesift_ipc::LearnedPairGrade>()
                + row.group_best.capacity() * size_of::<dupesift_ipc::GroupBest>()
                + row.origin.as_ref().map_or(0, String::capacity);
            for member in &row.members {
                let file = &member.file;
                bytes += file.path.capacity()
                    + file.thumbnail_revision.capacity()
                    + [&file.codec, &file.container, &file.thumbnail]
                        .into_iter()
                        .flatten()
                        .map(String::capacity)
                        .sum::<usize>();
            }
        }
        bytes
    }

    pub(super) fn retain_for(&self, revision: u64) -> bool {
        if self.nonce.get().is_none() || self.revision.checked_add(1) != Some(revision) {
            return false;
        }
        let bytes = self.retained_bytes();
        tracing::debug!(target: "dupesift_profile", bytes, retained = bytes <= HISTORY_BYTES, "cluster history");
        bytes <= HISTORY_BYTES
    }

    fn diff(
        &self,
        old: &Self,
        key: &SearchKey,
        limit: usize,
        prefix: Option<usize>,
    ) -> Option<(Vec<i64>, Vec<ClusterUpsert>)> {
        let before = old.search(key);
        let after = self.search(key);
        // A client holding only the first rows diffs those rows: every old row in its prefix is
        // kept, moved or removed, and rows entering the prefix arrive as upserts.
        let head =
            |indices: &[usize]| -> usize { prefix.map_or(indices.len(), |n| n.min(indices.len())) };
        let before_rows = &before.indices[..head(&before.indices)];
        let after_rows = &after.indices[..head(&after.indices)];
        if before_rows.len().abs_diff(after_rows.len()) > limit {
            return None;
        }
        let mut ranks = HashMap::with_capacity(before_rows.len());
        for (rank, &idx) in before_rows.iter().enumerate() {
            if ranks
                .insert(old.summaries[idx].cluster_id, (rank, idx))
                .is_some()
            {
                return None;
            }
        }
        let mut upserts = Vec::new();
        let mut last = None;
        for (rank, &idx) in after_rows.iter().enumerate() {
            let row = &self.summaries[idx];
            if let Some((old_rank, old_idx)) = ranks.remove(&row.cluster_id) {
                let previous = &old.summaries[old_idx];
                if previous == row {
                    // A shift is implicit. A reorder of otherwise identical rows
                    // (e.g. a sort key outside the wire summary) needs a fresh list.
                    if last.is_some_and(|r| old_rank <= r) {
                        return None;
                    }
                    last = Some(old_rank);
                    continue;
                }
                let ids = |item: &ClusterSummary| {
                    let mut ids: Vec<_> = item.members.iter().map(|m| m.file.file_id).collect();
                    ids.sort_unstable();
                    ids
                };
                if ids(previous) != ids(row) {
                    return None;
                }
            }
            if upserts.len() == limit {
                return None;
            }
            upserts.push(ClusterUpsert {
                index: rank as u64,
                summary: row.clone(),
            });
        }
        if ranks.len() + upserts.len() > limit {
            return None;
        }
        let mut removed: Vec<_> = ranks.into_keys().collect();
        removed.sort_unstable();
        Some((removed, upserts))
    }
}

impl PublishedView {
    fn changes(
        &self,
        current: &LibraryViewSnapshot,
        key: &SearchKey,
        base_token: String,
        prefix: Option<usize>,
    ) -> dupesift_core::Result<ClusterChanges> {
        let next_token = current.token(key)?;
        if base_token == next_token {
            return Ok(ClusterChanges::Unchanged { base_token });
        }
        let old = self
            .inner
            .previous
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(old) = old else {
            return Ok(ClusterChanges::Reset);
        };
        if old.revision.checked_add(1) != Some(current.revision) || old.token(key)? != base_token {
            return Ok(ClusterChanges::Reset);
        }
        let Some((removed_ids, upserts)) = current.diff(&old, key, MAX_CHANGES, prefix) else {
            return Ok(ClusterChanges::Reset);
        };
        Ok(ClusterChanges::Delta {
            base_token,
            next_token,
            revision: current.revision,
            total: current.search_stats(key).cluster_count,
            tab_counts: current.tab_counts(
                key.trust,
                key.review.expect("review required"),
                key.mode,
                &key.roots,
            ),
            removed_ids,
            upserts,
        })
    }
}

impl super::super::DaemonRequestHandler {
    fn token_view(
        &self,
        query: &ClusterQuery,
    ) -> dupesift_core::Result<(Arc<LibraryViewSnapshot>, SearchKey)> {
        let (view, settings) = self.library_query_view()?;
        let key = Self::cluster_search_key(
            query.trust,
            Some(query.review),
            query.search.as_deref(),
            query.sort,
            &settings,
        );
        Ok((view, key))
    }

    pub(in crate::bridge) fn cluster_page(
        &self,
        query: &ClusterQuery,
        limit: u32,
        offset: u32,
    ) -> dupesift_core::Result<ClusterPage> {
        let (view, key) = self.token_view(query)?;
        Ok(ClusterPage {
            view_token: view.token(&key)?,
            revision: view.revision,
            total: view.search_stats(&key).cluster_count,
            items: view.search_page(&key, offset as usize, limit as usize),
        })
    }

    pub(in crate::bridge) fn cluster_changes(
        &self,
        query: &ClusterQuery,
        base_token: String,
        limit: Option<u32>,
    ) -> dupesift_core::Result<ClusterChanges> {
        let (view, key) = self.token_view(query)?;
        let prefix = limit.map(|n| usize::try_from(n).unwrap_or(usize::MAX));
        self.library_view.changes(&view, &key, base_token, prefix)
    }

    /// The first of `reviews` whose default list (all trust levels, no search, default sort)
    /// holds a cluster with a member of `group_id`, with that cluster's row index.
    pub(in crate::bridge) fn cluster_locate(
        &self,
        group_id: i64,
        reviews: &[ReviewStatus],
    ) -> dupesift_core::Result<Option<ClusterLocation>> {
        for &review in reviews {
            let query = ClusterQuery {
                trust: None,
                review,
                search: None,
                sort: None,
            };
            let (view, key) = self.token_view(&query)?;
            let result = view.search(&key);
            let found = result.indices.iter().position(|&idx| {
                view.summaries[idx]
                    .members
                    .iter()
                    .any(|member| member.group_id == group_id)
            });
            if let Some(index) = found {
                return Ok(Some(ClusterLocation {
                    review,
                    index: index as u64,
                    total: result.indices.len() as u64,
                    view_token: view.token(&key)?,
                    revision: view.revision,
                }));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{FolderMatchMode, tests::synthetic_snapshot};
    use super::*;
    use dupesift_ipc::protocol::{ClusterSort, ReviewStatus};

    fn key() -> SearchKey {
        SearchKey {
            trust: None,
            review: Some(ReviewStatus::Unreviewed),
            mode: FolderMatchMode::All,
            roots: vec![],
            search: String::new(),
            sort: Some(ClusterSort::Members),
        }
    }

    #[test]
    fn delta_reconstructs_full_results_with_ties_and_membership_changes() {
        let old = synthetic_snapshot(25, 10);
        let mut new = synthetic_snapshot(25, 11);
        new.summaries[0].review_status = ReviewStatus::Hold;
        new.summaries[19].review_status = ReviewStatus::Unreviewed;
        new.summaries[2].members[0].extra_similar_count += 1;
        new.summaries[3].cluster_id = 101;
        new.summaries[4].cluster_id = 102;
        new.summaries[4].members.pop();
        for sort in [None, Some(ClusterSort::Members), Some(ClusterSort::MaxSize)] {
            let key = SearchKey { sort, ..key() };
            assert!(new.diff(&old, &key, 1, None).is_none());
            // The whole list, and a client holding only the first rows (prefix delta).
            for (prefix, rows_held) in [(None, 100), (Some(2), 2), (Some(5), 5), (Some(30), 30)] {
                let (removed, upserts) = new.diff(&old, &key, MAX_CHANGES, prefix).unwrap();
                let mut rows = old.search_page(&key, 0, rows_held);
                rows.retain(|r| {
                    !removed.contains(&r.cluster_id)
                        && !upserts.iter().any(|u| u.summary.cluster_id == r.cluster_id)
                });
                for change in upserts {
                    rows.insert(usize::try_from(change.index).unwrap(), change.summary);
                }
                assert_eq!(
                    rows,
                    new.search_page(&key, 0, rows_held),
                    "{sort:?} {prefix:?}"
                );
            }
        }
    }

    #[test]
    fn tokens_bind_filters_and_publication_and_expire_on_revision_gaps() {
        let old = Arc::new(synthetic_snapshot(3, 8));
        assert!(!old.retain_for(9));
        let key = key();
        let token = old.token(&key).unwrap();
        assert!(old.retain_for(9));
        assert!(!old.retain_for(7));
        assert!(!old.retain_for(10));
        let view = PublishedView::default();
        let current = synthetic_snapshot(3, 9);
        assert_eq!(
            view.changes(&current, &key, token.clone(), None).unwrap(),
            ClusterChanges::Reset
        );
        *view.inner.previous.lock().unwrap() = Some(old.clone());
        assert!(matches!(
            view.changes(&current, &key, token.clone(), None).unwrap(),
            ClusterChanges::Delta { .. }
        ));
        for changed in [
            SearchKey {
                search: "clip".into(),
                ..key.clone()
            },
            SearchKey {
                roots: vec!["/a".into()],
                ..key.clone()
            },
            SearchKey {
                sort: None,
                ..key.clone()
            },
            SearchKey {
                review: Some(ReviewStatus::Hold),
                ..key.clone()
            },
            SearchKey {
                trust: Some(dupesift_ipc::TrustLevel::Exact),
                ..key.clone()
            },
        ] {
            assert_eq!(
                view.changes(&current, &changed, token.clone(), None)
                    .unwrap(),
                ClusterChanges::Reset
            );
        }
        assert_ne!(synthetic_snapshot(3, 8).token(&key).unwrap(), token);
    }

    #[test]
    fn ambiguous_reuse_or_unexplained_reordering_requires_reset() {
        let before = synthetic_snapshot(3, 1);
        let mut after = synthetic_snapshot(3, 2);
        after.summaries.swap(0, 1);
        assert!(after.diff(&before, &key(), MAX_CHANGES, None).is_none());
        let mut after = synthetic_snapshot(3, 2);
        after.summaries[0].members[0].file.file_id += 1;
        assert!(after.diff(&before, &key(), MAX_CHANGES, None).is_none());
    }
}
