use super::{
    AnalysisStateRepo, Arc, Blake3Hash, Cancel, Error, FilesRepo, IndexingWorker, NewFile,
    NormalizedPath, PeerHashUpdate, PoisonError, PreparedIndex, RegroupQueueRepo, Result,
    ReviewDecisionsRepo, elapsed_ms, ensure_file_unchanged, hash_file_cancellable_observed,
    is_file_locked, mtime_nanos, peer_read_error, redact_path,
};
use dupesift_fingerprint::quick_and_full_hash_file;

fn measure_hash_read<T>(
    cancel: Cancel<'_>,
    throttle: Option<&crate::throttle::ThrottleControl>,
    read: impl FnOnce(&mut dyn FnMut(usize)) -> Result<T>,
) -> Result<(T, u64)> {
    let mut bytes_read = 0_u64;
    let value = read(&mut |bytes| {
        bytes_read = bytes_read.saturating_add(bytes as u64);
        if let Some(control) = throttle {
            control.throttle_io(bytes, || cancel.fired());
        }
    })?;
    Ok((value, bytes_read))
}

impl IndexingWorker {
    #[allow(clippy::too_many_lines)]
    pub(crate) fn prepare_index(
        &mut self,
        path: &NormalizedPath,
        force: bool,
    ) -> Result<Option<PreparedIndex>> {
        if AnalysisStateRepo::new(self.db.conn()).generation()?
            != self.analysis_requirements.generation
        {
            return Err(Error::Cancelled);
        }
        let native = path.to_native_path();
        let fs_path = native.as_path();
        if is_file_locked(fs_path) {
            return Err(Error::Busy(dupesift_core::BusyKind::FileLocked(
                redact_path(path.as_str()),
            )));
        }
        let meta = std::fs::metadata(fs_path).map_err(Error::Io)?;
        let size_bytes = i64::try_from(meta.len()).unwrap_or(i64::MAX);
        let mtime_ns = mtime_nanos(&meta);

        let review_needs_hash =
            ReviewDecisionsRepo::new(self.db.conn()).pending_staging_needs_hash(path)?;

        let flight = Arc::clone(&self.single_flight);
        let cancel_src = self.cancel_source.clone();
        let registration = cancel_src.as_deref().map(|ctrl| ctrl.register_decode(path));
        let cancel = crate::throttle::decode_cancel(cancel_src.as_deref(), registration.as_ref());

        let (storage_key, volume_gate_arc) = self.volume_read_gates.gate_for(fs_path);
        let volume_read = volume_gate_arc
            .try_acquire_owned()
            .ok_or_else(|| self.volume_read_gates.volume_busy(&storage_key))?;

        // Every file needs a change witness, even before a same-size peer arrives.
        let first_of_size = flight.note_size(size_bytes);
        let files = FilesRepo::new(self.db.conn());
        let has_size_peer = !first_of_size
            || flight.is_in_flight(size_bytes)
            || files.has_active_size_peer(size_bytes, path)?;
        let needs_twin_hash = !force
            && files.has_deleted_hashed_twin_candidate(
                size_bytes,
                path,
                u32::from(dupesift_fingerprint::format::FORMAT_VERSION),
            )?;
        let (content_hash, quick_hash, hash_ms) = {
            let hash_gate = self.volume_read_gates.hash_gate_for(&storage_key);
            let Some(_hash_guard) = hash_gate.try_acquire() else {
                self.volume_read_gates.record_denial(&storage_key, 0);
                return Err(Error::Busy(dupesift_core::BusyKind::SequentialReadGate));
            };
            let seq_gate_arc = Arc::clone(&self.seq_read_gate);
            let Some(seq_guard) = seq_gate_arc.try_acquire() else {
                let (in_use, capacity) = seq_gate_arc.snapshot();
                tracing::debug!(
                    stage = "seq_read_gate",
                    gate_in_use = in_use,
                    gate_capacity = capacity,
                    "sequential-read gate at capacity; requeueing with backoff",
                );
                return Err(Error::Busy(dupesift_core::BusyKind::SequentialReadGate));
            };
            let hash_start = std::time::Instant::now();
            let hash_result = measure_hash_read(cancel, cancel_src.as_deref(), |on_chunk| {
                let cancelled = || cancel.fired();
                if !has_size_peer && !review_needs_hash && !needs_twin_hash {
                    let quick = dupesift_fingerprint::quick_hash_file(
                        fs_path,
                        meta.len(),
                        cancelled,
                        on_chunk,
                    )?;
                    return Ok((None, Some(quick)));
                }
                let (mut full, quick) =
                    quick_and_full_hash_file(fs_path, meta.len(), cancelled, &mut *on_chunk)?;
                if (review_needs_hash || needs_twin_hash) && full.is_none() {
                    full = Some(hash_file_cancellable_observed(
                        fs_path, cancelled, on_chunk,
                    )?);
                }
                Ok((full, Some(quick)))
            });
            let hash_ms = elapsed_ms(hash_start);
            let (full, quick) = match hash_result {
                Ok((result, bytes)) => {
                    self.volume_read_gates
                        .record_read(&storage_key, bytes, hash_ms);
                    result
                }
                Err(error) => {
                    if !matches!(error, Error::Cancelled) {
                        self.volume_read_gates
                            .record_read_error(&storage_key, hash_ms);
                    }
                    return Err(error);
                }
            };
            drop(seq_guard);
            (full, quick, hash_ms)
        };

        ensure_file_unchanged(fs_path, &meta, cancel)?;
        // 저장 배치·배타 매칭이 commit 잠금을 잡고 있으면 잠시 기다린다. 기다리지 않고 건너뛰면
        // 변경 없는 파일을 전체 재해시·재디코드하게 되어 대기보다 훨씬 비싸다. 잠금 보유자는
        // 읽기 준비를 기다리지 않으므로 교착이 없다.
        let mut backfill = None;
        let commit = (!force).then(|| flight.commit.lock().unwrap_or_else(PoisonError::into_inner));
        if let Some(_commit) = commit
            && let Some(existing) = FilesRepo::new(self.db.conn()).find_by_path(path)?
        {
            let meta_match = existing.size_bytes == size_bytes && existing.mtime_ns == mtime_ns;
            let has_fingerprint =
                AnalysisStateRepo::new(self.db.conn()).has_current_evidence(existing.id)?;
            let learned_missing = has_fingerprint
                && self
                    .cancel_source
                    .as_ref()
                    .is_some_and(|ctrl| ctrl.precise_scan_enabled() && !ctrl.is_precise_paused())
                && self.analysis_requirements.visual()
                && existing.duration.is_some_and(|d| d.as_millis() > 0)
                && !self.learned_pool.is_unavailable()
                && {
                    let model_id = self.cancel_source.as_ref().map_or_else(
                        || crate::precise::model::MODEL_ID.to_owned(),
                        |ctrl| ctrl.precise_model_id(),
                    );
                    let repo = super::LearnedEmbeddingsRepo::new(self.db.conn());
                    !repo.has_any_row(existing.id, &model_id)?
                };

            // 지워진 동안 같은 크기 파일이 해시 없이 들어왔을 수 있다. 그때는 빠른 복원 대신
            // 일반 경로로 보내 peer 해시를 확정한다(같은 내용이면 쌍둥이 재사용으로 디코드하지 않는다).
            let restore_needs_peer_check = existing.deleted_at.is_some()
                && FilesRepo::new(self.db.conn()).has_active_size_peer(size_bytes, path)?;
            let unchanged = !force
                && meta_match
                && existing.quick_hash_version == Some(dupesift_fingerprint::QUICK_HASH_VERSION)
                && existing.quick_hash == quick_hash
                && has_fingerprint
                && !restore_needs_peer_check
                && (!review_needs_hash || existing.content_hash.is_some());
            if unchanged
                && learned_missing
                && existing.deleted_at.is_none()
                && quick_hash.is_some()
                && content_hash.is_none_or(|hash| existing.content_hash == Some(hash))
            {
                backfill = Some(existing.id);
            }
            if unchanged && !learned_missing {
                let now = (self.now)();
                if existing.deleted_at.is_some() {
                    let new_file = NewFile {
                        // The name as seen now (a case-only rename keeps the comparison key).
                        path: path.clone(),
                        size_bytes: existing.size_bytes,
                        mtime_ns: existing.mtime_ns,
                        inode: existing.inode,
                        content_hash: existing.content_hash,
                        codec: existing.codec.clone(),
                        container: existing.container.clone(),
                        duration: existing.duration,
                        fps_x1000: existing.fps_x1000,
                        bitrate_bps: existing.bitrate_bps,
                        resolution: existing.resolution,
                        first_seen_at: existing.first_seen_at,
                        last_seen_at: now,
                        laplacian_variance: existing.laplacian_variance,
                        dct_energy: existing.dct_energy,
                        bpp: existing.bpp,
                        encoder_tags: existing.encoder_tags.clone(),
                        quick_hash: existing.quick_hash,
                        quick_hash_version: existing.quick_hash_version,
                    };
                    self.db.transaction(|conn| {
                        FilesRepo::new(conn).update_metadata(existing.id, &new_file)?;
                        RegroupQueueRepo::new(conn).mark(existing.id, now)?;
                        ReviewDecisionsRepo::new(conn).restore_staging_for_path(path, now)?;
                        Ok(())
                    })?;
                } else {
                    self.db.transaction(|conn| {
                        FilesRepo::new(conn).touch_last_seen(existing.id, path, now)?;
                        ReviewDecisionsRepo::new(conn).restore_staging_for_path(path, now)?;
                        Ok(())
                    })?;
                }
                return Ok(None);
            }
        }
        // A serial HDD lane keeps the device permit through decode (-0.7%, measured 2026-11-19). With
        // concurrent HDD decode slots the permit covers hashing only. Decoders read directly
        // because CPU-bound decoding consumes far less than the disk bandwidth.
        let volume_read = if self.volume_read_gates.class_for(&storage_key)
            == crate::storage::StorageClass::Hdd
            && self
                .volume_read_gates
                .hdd_decode_slots
                .load(std::sync::atomic::Ordering::Relaxed)
                < 2
        {
            Some(volume_read)
        } else {
            drop(volume_read);
            None
        };
        Ok(Some(PreparedIndex {
            backfill,
            path: path.clone(),
            content_hash,
            quick_hash,
            meta,
            force,
            hash_ms,
            storage_key,
            volume_read,
        }))
    }

    pub(super) fn hash_read<T>(
        &self,
        path: &std::path::Path,
        cancel: Cancel<'_>,
        held_volume: Option<&crate::storage::StorageKey>,
        read: impl FnOnce(&mut dyn FnMut(usize)) -> Result<T>,
    ) -> Result<T> {
        let (key, volume) = self.volume_read_gates.gate_for(path);
        if cancel.fired() {
            return Err(Error::Cancelled);
        }
        // A queued file can own the peer volume while waiting for our flight or decode worker.
        // Yield the task on contention so its source permit and flight are released together.
        let _volume = if held_volume == Some(&key) {
            None
        } else {
            Some(
                volume
                    .try_acquire()
                    .ok_or_else(|| self.volume_read_gates.volume_busy(&key))?,
            )
        };
        let hash_gate = self.volume_read_gates.hash_gate_for(&key);
        // SingleFlight를 얻은 뒤에만 진입한다. 대기 시간은 실제 읽기 지연에 포함하지 않는다.
        let _hash = hash_gate
            .acquire_cancellable(|| cancel.fired())
            .ok_or(Error::Cancelled)?;
        let _seq = self
            .seq_read_gate
            .acquire_cancellable(|| cancel.fired())
            .ok_or(Error::Cancelled)?;
        let started = std::time::Instant::now();
        match measure_hash_read(cancel, self.cancel_source.as_deref(), read) {
            Ok((value, bytes)) => {
                self.volume_read_gates
                    .record_read(&key, bytes, elapsed_ms(started));
                Ok(value)
            }
            Err(error) => {
                if !matches!(error, Error::Cancelled) {
                    self.volume_read_gates
                        .record_read_error(&key, elapsed_ms(started));
                }
                Err(error)
            }
        }
    }

    /// 같은 크기 peer와 빠른 해시를 비교하고, 같으면 양쪽 전체 해시를 확정한다.
    /// 반환값은 peer 행에 쓸 해시이며 저장 transaction에서 조건부로 반영한다.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(super) fn resolve_size_peers(
        &self,
        path: &NormalizedPath,
        fs_path: &std::path::Path,
        meta: &std::fs::Metadata,
        content_hash: &mut Option<Blake3Hash>,
        quick_hash: &mut Option<Blake3Hash>,
        cancel: Cancel<'_>,
        held_volume: Option<&crate::storage::StorageKey>,
    ) -> Result<Vec<(NormalizedPath, PeerHashUpdate)>> {
        let size_bytes = i64::try_from(meta.len()).unwrap_or(i64::MAX);
        if !FilesRepo::new(self.db.conn()).has_active_size_peer(size_bytes, path)? {
            return Ok(Vec::new());
        }
        let cancelled = || cancel.fired();
        let full_hash = |target: &std::path::Path, held: Option<&crate::storage::StorageKey>| {
            self.hash_read(target, cancel, held, |on_chunk| {
                hash_file_cancellable_observed(target, cancelled, on_chunk)
            })
        };
        let quick_hash_for =
            |target: &std::path::Path, held: Option<&crate::storage::StorageKey>| {
                self.hash_read(target, cancel, held, |on_chunk| {
                    quick_and_full_hash_file(target, meta.len(), cancelled, on_chunk)
                })
            };
        let mine = if let Some(quick) = *quick_hash {
            quick
        } else {
            let (full, quick) = quick_hash_for(fs_path, held_volume)?;
            *quick_hash = Some(quick);
            *content_hash = content_hash.or(full);
            quick
        };
        let peers = FilesRepo::new(self.db.conn()).list_size_peers_to_compare(
            size_bytes,
            path,
            &mine,
            dupesift_fingerprint::QUICK_HASH_VERSION,
        )?;
        let mut updates = Vec::new();
        for peer in peers {
            let peer_fs = peer.path.to_native_path();
            // DB 행과 디스크가 다른 peer(watcher가 아직 반영하지 않은 변경)의 바이트로 해시를 만들면
            // 옛 내용의 지문을 가진 행에 새 내용의 해시가 붙는다. 그 peer는 자기 재인덱싱이 짝을 맞춘다.
            let on_disk_matches_row = || {
                std::fs::metadata(&peer_fs).is_ok_and(|disk| {
                    i64::try_from(disk.len()).ok() == Some(peer.size_bytes)
                        && mtime_nanos(&disk) == peer.mtime_ns
                })
            };
            if !on_disk_matches_row() {
                tracing::debug!(
                    path = %redact_path(peer.path.as_str()),
                    "size peer changed on disk; its own reindex resolves the pair",
                );
                continue;
            }
            let current_quick = peer.quick_hash.filter(|_| {
                peer.quick_hash_version == Some(dupesift_fingerprint::QUICK_HASH_VERSION)
            });
            // A peer read cannot certify the old visual evidence of a legacy row.
            // Its own reindex will compare the pair after rebuilding that evidence.
            if current_quick.is_none()
                && AnalysisStateRepo::new(self.db.conn()).has_current_evidence(peer.id)?
            {
                continue;
            }
            // Take the peer volume once for every peer read, before any full read of this file: a
            // busy peer volume must yield before the work it would throw away. A peer read after
            // the source's full hash re-hashed the whole source on every retry.
            let needs_peer_read = match current_quick {
                None => true,
                Some(quick) => quick == mine && peer.content_hash.is_none(),
            };
            let peer_gate = needs_peer_read.then(|| self.volume_read_gates.gate_for(&peer_fs));
            let peer_permit = if let Some((peer_key, peer_volume)) = &peer_gate
                && held_volume != Some(peer_key)
            {
                Some(
                    peer_volume
                        .try_acquire_owned()
                        .ok_or_else(|| self.volume_read_gates.volume_busy(peer_key))
                        .map_err(|e| peer_read_error(&peer.path, e))?,
                )
            } else {
                None
            };
            let peer_held = peer_gate.as_ref().map(|(key, _)| key);
            // 읽는 중 바뀐 peer는 조건부 UPDATE가 걸러 낸다. 읽기에 실패하면 비교를 재시도한다.
            let (peer_small_full, peer_quick) = match current_quick {
                Some(quick) => (None, quick),
                None => quick_hash_for(&peer_fs, peer_held)
                    .map_err(|e| peer_read_error(&peer.path, e))?,
            };
            let mut peer_full = peer.content_hash.or(peer_small_full);
            if peer_quick == mine && peer_full.is_none() {
                peer_full = Some(
                    full_hash(&peer_fs, peer_held).map_err(|e| peer_read_error(&peer.path, e))?,
                );
            }
            drop(peer_permit);
            if peer_quick == mine && content_hash.is_none() {
                *content_hash = Some(full_hash(fs_path, held_volume)?);
            }
            if !on_disk_matches_row() {
                continue;
            }
            if current_quick.is_none() || peer_full != peer.content_hash {
                updates.push((
                    peer.path,
                    PeerHashUpdate {
                        id: peer.id,
                        size_bytes: peer.size_bytes,
                        mtime_ns: peer.mtime_ns,
                        quick_hash: peer_quick,
                        quick_hash_version: dupesift_fingerprint::QUICK_HASH_VERSION,
                        content_hash: peer_full,
                    },
                ));
            }
        }
        ensure_file_unchanged(fs_path, meta, cancel)?;
        Ok(updates)
    }
}
