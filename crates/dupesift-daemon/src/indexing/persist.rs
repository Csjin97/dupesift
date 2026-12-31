use super::{
    AnalysisStateRepo, AnalyzedIndex, Arc, ChangeKind, ChangeTask, DENSIFY_PRIORITY,
    DuplicateGroupsRepo, Error, FORMAT_VERSION, FileId, FilesRepo, Fingerprint,
    FingerprintArtifacts, FingerprintSignals, FingerprintSignalsRepo, FingerprintsRepo,
    IndexingWorker, LearnedEmbedding, LearnedEmbeddingsRepo, LearnedIndexOutcome, NewFile,
    PendingThumb, PoisonError, RegroupQueueRepo, Result, ReviewDecisionsRepo, SourceVersion,
    TaskQueueRepo, VideoDuration, VisualAnalysis, enqueue_changes, ensure_file_unchanged,
    full_grid_len, mtime_nanos, redact_path, store_index_thumbnails,
};

impl IndexingWorker {
    /// Tier1/2 upserts leave partials intact. Clear all dependent evidence
    /// before publishing a replacement, even when size and mtime are unchanged.
    pub(super) fn invalidate_changed_file(
        conn: &rusqlite::Connection,
        old: &super::FileRecord,
        new: &NewFile,
        now: i64,
    ) -> Result<bool> {
        let changed = old.size_bytes != new.size_bytes
            || old.mtime_ns != new.mtime_ns
            || old.quick_hash_version != new.quick_hash_version
            || old.quick_hash != new.quick_hash
            || matches!((old.content_hash, new.content_hash), (Some(a), Some(b)) if a != b);
        if changed {
            LearnedEmbeddingsRepo::new(conn).delete_for_file(old.id)?;
            FingerprintsRepo::new(conn).delete(old.id)?;
            FingerprintSignalsRepo::new(conn).delete(old.id)?;
            let groups = DuplicateGroupsRepo::new(conn);
            let regroup = RegroupQueueRepo::new(conn);
            for group in groups.find_groups_containing(old.id)? {
                crate::bridge::delete::queue_near_survivors_for_regroup(
                    &groups, &regroup, &group, old.id, now,
                )?;
                groups.remove_member(group.id, old.id)?;
                if !groups.has_at_least_two_members(group.id)? {
                    groups.delete(group.id)?;
                }
            }
        }
        Ok(changed)
    }

    pub(crate) fn persist_index(&mut self, analyzed: AnalyzedIndex, task_id: i64) -> Result<()> {
        self.persist_batch(vec![(analyzed, task_id)]).remove(0)
    }

    pub(crate) fn persist_batch(&mut self, batch: Vec<(AnalyzedIndex, i64)>) -> Vec<Result<()>> {
        let profiling = tracing::enabled!(target: "dupesift_profile", tracing::Level::INFO);
        let batch_len = batch.len();
        let (results, thumbs) = self.persist_batch_locked(batch);
        let thumb_started = profiling.then(std::time::Instant::now);
        let thumb_count = thumbs.len();
        if let Some(provider) = &self.index_thumbnails {
            store_index_thumbnails(provider, thumbs);
        }
        if let Some(started) = thumb_started {
            tracing::info!(
                target: "dupesift_profile",
                batch_len,
                thumb_count,
                thumb_store_ms = started.elapsed().as_secs_f64() * 1000.0,
                "persist thumbnail store profile",
            );
        }
        results
    }

    /// commit 잠금 안에서 결과를 반영하고, 잠금 밖에서 저장할 썸네일을 돌려준다.
    /// 썸네일 인코딩·파일 쓰기는 DB와 무관하므로 잠금을 기다리는 읽기 준비·부분 분석을 막지 않게 한다.
    #[allow(clippy::too_many_lines)] // dupesift_profile 단계 계측이 붙어 길어짐
    pub(super) fn persist_batch_locked(
        &mut self,
        batch: Vec<(AnalyzedIndex, i64)>,
    ) -> (Vec<Result<()>>, Vec<PendingThumb>) {
        let profiling = tracing::enabled!(target: "dupesift_profile", tracing::Level::INFO);
        let batch_len = batch.len();
        let total_started = profiling.then(std::time::Instant::now);
        let single_flight = Arc::clone(&self.single_flight);
        let lock_started = profiling.then(std::time::Instant::now);
        let _commit = single_flight
            .commit
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let commit_lock_wait_ms = lock_started.map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0);
        let validate_started = profiling.then(std::time::Instant::now);
        let valid: Vec<_> = batch
            .iter()
            .map(|(analyzed, _)| {
                let registration = self
                    .cancel_source
                    .as_deref()
                    .map(|ctrl| ctrl.register_decode(&analyzed.path));
                ensure_file_unchanged(
                    &analyzed.path.to_native_path(),
                    &analyzed.meta,
                    crate::throttle::decode_cancel(
                        self.cancel_source.as_deref(),
                        registration.as_ref(),
                    ),
                )
            })
            .collect();
        let validate_ms = validate_started.map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0);
        let now = (self.now)();
        if let Some(model_id) = batch
            .iter()
            .find_map(|(analyzed, _)| match &analyzed.learned {
                Some(LearnedIndexOutcome::Done { model_id, .. }) => Some(model_id.clone()),
                _ => None,
            })
        {
            let pool = Arc::clone(&self.learned_pool);
            pool.ensure_other_models_cleaned(&mut self.db, &model_id, now);
        }
        let tx_started = profiling.then(std::time::Instant::now);
        let stored = self.db.transaction(|conn| {
            batch
                .iter()
                .zip(valid)
                .map(|((analyzed, task_id), valid)| {
                    if let Err(error) = valid {
                        return Ok(Err(error));
                    }
                    dupesift_db::with_savepoint(conn, "index_file", |conn| {
                        Self::persist_record(conn, analyzed, *task_id, now)
                    })
                })
                .collect::<Result<Vec<_>>>()
        });
        let tx_ms = tx_started.map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0);
        let finish_started = profiling.then(std::time::Instant::now);
        let out = match stored {
            Ok(results) => {
                let mut thumbs = Vec::new();
                let results = batch
                    .into_iter()
                    .zip(results)
                    .map(|((mut analyzed, _), result)| {
                        if result.is_ok()
                            && let Some(frame) = analyzed.captured_thumb.take()
                        {
                            let key = crate::thumbnails::thumbnail_key(
                                analyzed.path.as_str(),
                                i64::try_from(analyzed.meta.len()).unwrap_or(i64::MAX),
                                mtime_nanos(&analyzed.meta),
                                analyzed.content_hash.as_ref(),
                                analyzed.quick_hash.as_ref(),
                            );
                            thumbs.push((analyzed.path.clone(), key, frame));
                        }
                        result.and_then(|file_id| self.finish_persist(analyzed, file_id))
                    })
                    .collect();
                (results, thumbs)
            }
            Err(error) => (
                batch
                    .into_iter()
                    .map(|_| Err(Error::Database(error.to_string())))
                    .collect(),
                Vec::new(),
            ),
        };
        if let Some(started) = total_started {
            let finish_ms = finish_started.map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0);
            tracing::info!(
                target: "dupesift_profile",
                batch_len,
                commit_lock_wait_ms,
                validate_ms,
                tx_ms,
                finish_ms,
                total_ms = started.elapsed().as_secs_f64() * 1000.0,
                "persist batch profile",
            );
        }
        out
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn persist_record(
        conn: &rusqlite::Connection,
        analyzed: &AnalyzedIndex,
        task_id: i64,
        now: i64,
    ) -> Result<FileId> {
        if AnalysisStateRepo::new(conn).generation()? != analyzed.requirements.generation {
            return Err(Error::Cancelled);
        }
        if let Some(id) = analyzed.backfill {
            let files = FilesRepo::new(conn);
            let Some(file) = files.find_by_path(&analyzed.path)? else {
                return Err(Error::Cancelled);
            };
            if file.id != id
                || file.deleted_at.is_some()
                || file.mtime_ns != mtime_nanos(&analyzed.meta)
                || file.size_bytes != i64::try_from(analyzed.meta.len()).unwrap_or(i64::MAX)
                || file.quick_hash != analyzed.quick_hash
                || file.quick_hash_version != Some(dupesift_fingerprint::QUICK_HASH_VERSION)
                || file.content_hash != analyzed.content_hash
                || !TaskQueueRepo::new(conn).exists(task_id)?
                || !AnalysisStateRepo::new(conn).has_current_evidence(id)?
            {
                return Err(Error::Cancelled);
            }
            let signals = FingerprintSignalsRepo::new(conn);
            if let Some(audio) = &analyzed.audio_fingerprint {
                let Some(mut current) = signals.get(id)? else {
                    return Err(Error::Cancelled);
                };
                if current.audio_fingerprint.is_none() {
                    current.audio_fingerprint = Some(audio.clone());
                    signals.upsert(&current)?;
                }
            }
            files.touch_last_seen(id, &analyzed.path, now)?;
            Self::store_learned(conn, id, analyzed, now)?;
            return Ok(id);
        }
        let Some(VisualAnalysis {
            metadata,
            artifacts,
            ..
        }) = &analyzed.visual
        else {
            return Self::persist_hash_only(conn, analyzed, task_id, now);
        };
        let AnalyzedIndex {
            path,
            meta,
            content_hash,
            quick_hash,
            audio_fingerprint,
            ..
        } = analyzed;
        let FingerprintArtifacts {
            partial_blob,
            tier1_blob,
            tier2_blob,
            edge_hash,
            center_crop_phash,
            laplacian_variance,
            dct_energy,
            bpp,
        } = artifacts;
        let mut new_file = NewFile {
            path: path.clone(),
            size_bytes: i64::try_from(meta.len()).unwrap_or(i64::MAX),
            mtime_ns: mtime_nanos(meta),
            inode: None,
            content_hash: *content_hash,
            codec: Some(metadata.codec.clone()),
            container: Some(metadata.container.short_name().to_owned()),
            duration: metadata.duration,
            fps_x1000: metadata.fps_x1000.and_then(|f| i32::try_from(f).ok()),
            bitrate_bps: metadata.bitrate_bps.and_then(|b| i64::try_from(b).ok()),
            resolution: Some(metadata.resolution),
            first_seen_at: now,
            last_seen_at: now,
            laplacian_variance: *laplacian_variance,
            dct_energy: *dct_energy,
            bpp: *bpp,
            encoder_tags: metadata.encoder_tags.clone(),
            quick_hash: *quick_hash,
            quick_hash_version: quick_hash.map(|_| dupesift_fingerprint::QUICK_HASH_VERSION),
        };
        let created_at = now;
        if !TaskQueueRepo::new(conn).exists(task_id)? {
            return Err(dupesift_core::Error::Cancelled);
        }
        let files = FilesRepo::new(conn);
        let file_id = match files.find_by_path(path)? {
            Some(existing) => {
                Self::invalidate_changed_file(conn, &existing, &new_file, created_at)?;
                new_file.first_seen_at = existing.first_seen_at;
                files.update_metadata(existing.id, &new_file)?;
                existing.id
            }
            None => files.insert(&new_file)?,
        };
        FingerprintsRepo::new(conn).upsert(&Fingerprint {
            file_id,
            tier1_global: tier1_blob.clone(),
            tier2_temporal: Some(tier2_blob.clone()),
            format_version: u32::from(FORMAT_VERSION),
            created_at,
        })?;
        if let Some(blob) = partial_blob {
            FingerprintsRepo::new(conn).set_partial(file_id, blob)?;
        }
        FingerprintSignalsRepo::new(conn).upsert(&FingerprintSignals {
            file_id,
            edge_hash: *edge_hash,
            center_crop_phash: *center_crop_phash,
            audio_fingerprint: audio_fingerprint.clone(),
        })?;
        Self::store_learned(conn, file_id, analyzed, created_at)?;
        RegroupQueueRepo::new(conn).mark(file_id, created_at)?;
        ReviewDecisionsRepo::new(conn).restore_staging_for_path(path, created_at)?;
        Ok(file_id)
    }

    fn store_learned(
        conn: &rusqlite::Connection,
        file_id: FileId,
        analyzed: &AnalyzedIndex,
        created_at: i64,
    ) -> Result<()> {
        let source = SourceVersion {
            size_bytes: i64::try_from(analyzed.meta.len()).unwrap_or(i64::MAX),
            mtime_ns: mtime_nanos(&analyzed.meta),
        };
        let hash_bytes = analyzed
            .content_hash
            .as_ref()
            .map(|h| h.as_bytes().to_vec());
        match &analyzed.learned {
            Some(LearnedIndexOutcome::Done {
                model_id,
                sample_count,
                dims,
                scale,
                blob,
                reused,
                phashes,
            }) => {
                LearnedEmbeddingsRepo::new(conn).store_done(
                    &LearnedEmbedding {
                        file_id,
                        model_id: model_id.clone(),
                        content_hash: hash_bytes,
                        sample_count: *sample_count,
                        dims: *dims,
                        scale: *scale,
                        blob: blob.clone(),
                        reused: *reused,
                        phashes: Some(phashes.clone()),
                    },
                    source,
                    created_at,
                )?;
            }
            Some(LearnedIndexOutcome::Failed { model_id, error }) => {
                LearnedEmbeddingsRepo::new(conn).store_failed(
                    file_id,
                    model_id,
                    hash_bytes.as_deref(),
                    source,
                    error,
                    created_at,
                )?;
            }
            Some(LearnedIndexOutcome::Retry) | None => {}
        }
        Ok(())
    }

    pub(super) fn persist_hash_only(
        conn: &rusqlite::Connection,
        analyzed: &AnalyzedIndex,
        task_id: i64,
        now: i64,
    ) -> Result<FileId> {
        if !TaskQueueRepo::new(conn).exists(task_id)? {
            return Err(Error::Cancelled);
        }
        let files = FilesRepo::new(conn);
        let existing = files.find_by_path(&analyzed.path)?;
        let size_bytes = i64::try_from(analyzed.meta.len()).unwrap_or(i64::MAX);
        let mtime_ns = mtime_nanos(&analyzed.meta);
        let mut file = NewFile {
            path: analyzed.path.clone(),
            size_bytes,
            mtime_ns,
            content_hash: analyzed.content_hash,
            quick_hash: analyzed.quick_hash,
            quick_hash_version: analyzed
                .quick_hash
                .map(|_| dupesift_fingerprint::QUICK_HASH_VERSION),
            first_seen_at: existing.as_ref().map_or(now, |old| old.first_seen_at),
            last_seen_at: now,
            ..NewFile::default()
        };
        let id = if let Some(old) = existing {
            let changed = Self::invalidate_changed_file(conn, &old, &file, now)?;
            if !changed {
                file.codec = old.codec;
                file.container = old.container;
                file.duration = old.duration;
                file.fps_x1000 = old.fps_x1000;
                file.bitrate_bps = old.bitrate_bps;
                file.resolution = old.resolution;
                file.laplacian_variance = old.laplacian_variance;
                file.dct_energy = old.dct_energy;
                file.bpp = old.bpp;
                file.encoder_tags = old.encoder_tags;
            }
            if changed {
                files.update_metadata(old.id, &file)?;
            } else {
                files.refresh_hashes(old.id, &file, now)?;
            }
            old.id
        } else {
            files.insert(&file)?
        };
        AnalysisStateRepo::new(conn).mark_hash_checked(id, size_bytes, mtime_ns)?;
        RegroupQueueRepo::new(conn).mark(id, now)?;
        ReviewDecisionsRepo::new(conn).restore_staging_for_path(&analyzed.path, now)?;
        Ok(id)
    }

    pub(super) fn finish_persist(
        &mut self,
        analyzed: AnalyzedIndex,
        file_id: FileId,
    ) -> Result<()> {
        let AnalyzedIndex {
            path,
            visual,
            audio_fingerprint,
            learned,
            _flight,
            ..
        } = analyzed;
        if matches!(learned, Some(LearnedIndexOutcome::Retry))
            && let Some(control) = &self.cancel_source
        {
            control.schedule_learned_retry((self.now)());
        }
        if (matches!(learned, Some(LearnedIndexOutcome::Done { .. }))
            || audio_fingerprint.is_some())
            && let Some(ctrl) = &self.cancel_source
        {
            ctrl.set_precise_pass_due(true);
        }
        let Some(VisualAnalysis { metadata, .. }) = visual else {
            return Ok(());
        };
        let duration_ms = metadata.duration.unwrap_or(VideoDuration::ZERO).as_millis();
        let full = full_grid_len(duration_ms);
        if full > self.fallback_budget {
            enqueue_changes(
                &mut self.db,
                &[ChangeTask {
                    path: path.clone(),
                    change: ChangeKind::Densify,
                    size_bytes: 0,
                }],
                &self.task_kind,
                DENSIFY_PRIORITY,
                (self.now)(),
            )?;
            tracing::debug!(
                path = %redact_path(path.as_str()),
                full_grid = full,
                capped = self.fallback_budget,
                "FFmpeg first pass capped; densify revisit queued",
            );
        }

        self.enqueue_partial_if_missing(&path, file_id)?;
        Ok(())
    }
}
