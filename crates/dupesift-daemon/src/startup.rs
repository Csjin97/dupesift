use crate::unix_now;
use dupesift_core::Result;
use dupesift_db::Database;
use dupesift_ipc::DaemonSettings;

pub fn prepare_database(db: &mut Database) -> Result<DaemonSettings> {
    if crate::fingerprint_profile::requires_rebuild(db.conn())?
        || crate::path_profile::requires_rebuild(db.conn())?
    {
        return Err(dupesift_core::Error::Unsupported(
            "Library path or fingerprint profile requires an approved rebuild via dupesift-server"
                .into(),
        ));
    }
    dupesift_db::repo::SystemMetadataRepo::new(db.conn()).set(
        crate::fingerprint_profile::PROFILE_KEY,
        &crate::update_sidecar::TargetContract::current_fingerprint_format().to_string(),
    )?;
    dupesift_db::repo::SystemMetadataRepo::new(db.conn()).set(
        crate::path_profile::PROFILE_KEY,
        &crate::path_profile::FORMAT_VERSION.to_string(),
    )?;
    if let Some(path) = db.path()
        && let Err(error) =
            crate::backup::cleanup_incomplete_snapshots(&crate::backup::dir_for(path))
    {
        tracing::warn!(%error, "failed to clean up incomplete backup");
    }
    if let Err(error) = crate::bridge::reconcile_pending_deletes(db, unix_now()) {
        tracing::warn!(%error, "pending-delete reconciliation failed");
    }
    match dupesift_db::repo::LearnedEmbeddingsRepo::new(db.conn()).clear_hardware_decode_failures()
    {
        Ok(0) => {}
        Ok(files) => tracing::info!(
            files,
            "files whose hardware decode broke partway are queued to be analysed again"
        ),
        Err(error) => tracing::warn!(%error, "could not requeue hardware decode failures"),
    }
    compact_if_fragmented(db);
    let mut settings = crate::settings::load(db);
    db.transaction(|conn| {
        dupesift_db::repo::ProgressRepo::new(conn).set_roots(&settings.scan_folders)
    })?;
    if crate::settings::ensure_system_excludes(&mut settings.exclude_rules) {
        crate::settings::save(db, &settings)?;
    }
    Ok(settings)
}

/// 마이그레이션이나 부분 클립 끄기로 행을 대량으로 지우면 `SQLite`는 파일을 줄이지 않는다. 빈 페이지가
/// 8MB 이상이고 20% 이상이면 시작할 때 한 번 줄인다. 바로 위 스냅샷(`VACUUM INTO`)과 비슷한 비용이고,
/// 실패해도(디스크 부족·잠금) 다음 시작에서 다시 본다.
fn compact_if_fragmented(db: &Database) {
    const MIN_FREE_BYTES: u64 = 8 * 1024 * 1024;
    const MIN_FREE_RATIO: f64 = 0.2;
    let started = std::time::Instant::now();
    match db.compact_if_fragmented(MIN_FREE_BYTES, MIN_FREE_RATIO) {
        Ok(Some((before, after))) => tracing::info!(
            before_bytes = before,
            after_bytes = after,
            elapsed_ms = started.elapsed().as_millis(),
            "compacted database file",
        ),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "could not compact database; retrying next start"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn startup_populates_roots_from_settings_saved_before_v041() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        let root = dupesift_core::types::NormalizedPath::new("/lib/startup");
        let mut settings = dupesift_ipc::DaemonSettings {
            scan_folders: vec![root.as_str().into()],
            ..Default::default()
        };
        let _ = crate::settings::ensure_system_excludes(&mut settings.exclude_rules);
        let bytes = settings.to_blob().unwrap();
        // Simulate a persisted v040 blob: migration cannot decode daemon settings.
        dupesift_db::repo::DaemonSettingsRepo::new(db.conn())
            .save(&bytes)
            .unwrap();
        let path = dupesift_core::types::NormalizedPath::new(format!("{}/a.mp4", root.as_str()))
            .compare_key();
        db.conn().execute("INSERT INTO task_queue(kind,state,priority,enqueued_at,path) VALUES('scan','PENDING',0,0,?1)", [&path]).unwrap();
        dupesift_db::repo::SystemMetadataRepo::new(db.conn())
            .set(
                crate::path_profile::PROFILE_KEY,
                &crate::path_profile::FORMAT_VERSION.to_string(),
            )
            .unwrap();
        super::prepare_database(&mut db).unwrap();
        let roots = dupesift_db::repo::ProgressRepo::new(db.conn())
            .roots(&settings.scan_folders, &[])
            .unwrap();
        assert_eq!(roots[0].pending, 1);
    }
}
