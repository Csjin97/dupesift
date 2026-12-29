use super::{
    AUTOSTART_NAME, ActionResult, ChangeKind, ChangeTask, DaemonRequestHandler, DaemonSettings,
    FilesRepo, Instant, NormalizedPath, ParamMap, Reply, ResetRepo, Response, ScanStateRepo,
    SystemMetadataRepo, TaskQueueRepo, TaskState, force_rescan_teardown_into, internal,
    path_is_excluded, reconcile_deleted_under_root, unix_now,
};

impl DaemonRequestHandler {
    pub(super) fn start_all(&self) -> Reply {
        let Some(controller) = self.run_controller.as_ref() else {
            return Reply::single(Response::Action(ActionResult {
                accepted: false,
                detail: "run controller is not wired up".to_owned(),
                code: Some("CONTROLLER_NOT_WIRED".to_owned()),
                params: ParamMap::new(),
            }));
        };
        if controller.state() == dupesift_ipc::protocol::RunState::Stopping {
            return Reply::single(Response::Action(ActionResult {
                accepted: false,
                detail: "진행 중인 작업을 정리하고 있습니다. 정지 완료 후 시작해 주세요."
                    .to_owned(),
                code: Some("DRAINING_BEFORE_START".to_owned()),
                params: ParamMap::new(),
            }));
        }

        let restart_scan = !controller.is_running();
        if !controller.start_all() {
            return Reply::single(Response::Action(ActionResult {
                accepted: false,
                detail: "정지 완료 후 시작해 주세요.".to_owned(),
                code: Some("WAIT_STOP_BEFORE_START".to_owned()),
                params: ParamMap::new(),
            }));
        }
        if restart_scan && let Some(executor) = &self.scan_executor {
            let settings = self.with_read_db(|db| Ok(crate::settings::load(db)));
            if let Ok(settings) = settings {
                executor.submit(
                    settings
                        .scan_folders
                        .iter()
                        .map(|root| crate::scan_root_path(root))
                        .collect(),
                    settings.exclude_rules,
                );
                executor.resume();
            }
        }
        Reply::single(Response::Action(ActionResult {
            accepted: true,
            detail: "all work started".to_owned(),
            code: Some("ALL_WORK_STARTED".to_owned()),
            params: ParamMap::new(),
        }))
    }

    pub(super) fn pause_all(&self) -> Reply {
        let Some(controller) = self.run_controller.as_ref() else {
            return Reply::single(Response::Action(ActionResult {
                accepted: false,
                detail: "run controller is not wired up".to_owned(),
                code: Some("CONTROLLER_NOT_WIRED".to_owned()),
                params: ParamMap::new(),
            }));
        };
        if !controller.pause_all() {
            return Reply::single(Response::Action(ActionResult {
                accepted: false,
                detail: "실행 중인 작업만 일시정지할 수 있습니다.".to_owned(),
                code: Some("CANNOT_PAUSE_NOT_RUNNING".to_owned()),
                params: ParamMap::new(),
            }));
        }
        if let Some(executor) = &self.scan_executor {
            executor.stop();
        }
        Reply::single(Response::Action(ActionResult {
            accepted: true,
            detail: "all work paused".to_owned(),
            code: Some("ALL_WORK_PAUSED".to_owned()),
            params: ParamMap::new(),
        }))
    }

    pub(super) fn stop_all(&self) -> Reply {
        let Some(controller) = self.run_controller.as_ref() else {
            return Reply::single(Response::Action(ActionResult {
                accepted: false,
                detail: "run controller is not wired up".to_owned(),
                code: Some("CONTROLLER_NOT_WIRED".to_owned()),
                params: ParamMap::new(),
            }));
        };
        controller.stop_all();
        if let Some(executor) = self.scan_executor.as_ref() {
            executor.stop();
        }
        if let Some(thumbnails) = self.thumbnails.as_ref() {
            thumbnails.cancel_inflight();
        }

        Reply::single(Response::Action(ActionResult {
            accepted: true,
            detail: "stop requested; draining in-flight work and retaining pending work".to_owned(),
            code: Some("ALL_WORK_STOPPED".to_owned()),
            params: ParamMap::new(),
        }))
    }

    pub(super) fn reset_all(&self) -> Reply {
        self.reset_all_with_timeout(std::time::Duration::from_secs(10))
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn reset_all_with_timeout(&self, timeout: std::time::Duration) -> Reply {
        struct ResetRollbackGuard<'a> {
            throttle_control: &'a crate::throttle::ThrottleControl,
            run_controller: Option<&'a crate::run_controller::RunController>,
            scan_executor: Option<&'a crate::ScanExecutor>,
            prev_enabled: bool,
            prev_state: Option<dupesift_ipc::protocol::RunState>,
            stop_generation: u64,
            armed: bool,
        }

        impl Drop for ResetRollbackGuard<'_> {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                if let Some(controller) = self.run_controller {
                    if let Some(prev_state) = self.prev_state {
                        controller.restore_after_aborted_stop(
                            prev_state,
                            self.prev_enabled,
                            self.stop_generation,
                        );
                    }
                } else {
                    self.throttle_control
                        .set_indexing_enabled(self.prev_enabled);
                }
                if self.prev_enabled
                    && let Some(executor) = self.scan_executor
                {
                    executor.resume();
                }
            }
        }

        let mut rollback = ResetRollbackGuard {
            throttle_control: self.throttle_control.as_ref(),
            run_controller: self.run_controller.as_deref(),
            scan_executor: self.scan_executor.as_ref(),
            prev_enabled: false,
            prev_state: None,
            stop_generation: 0,
            armed: false,
        };

        let Some(reset) = self.throttle_control.work_barrier.begin_reset() else {
            return Reply::single(Response::Action(ActionResult {
                accepted: false,
                detail: "이미 초기화가 진행 중입니다.".to_owned(),
                code: Some("RESET_ALREADY_IN_PROGRESS".to_owned()),
                params: ParamMap::new(),
            }));
        };
        let scan_reset = match self.scan_executor.as_ref() {
            Some(executor) => match executor.work_barrier.begin_reset() {
                Some(lease) => Some(lease),
                None => {
                    return Reply::single(Response::Action(ActionResult {
                        accepted: false,
                        detail: "폴더 탐색 초기화가 이미 진행 중입니다.".to_owned(),
                        code: Some("SCAN_RESET_ALREADY_IN_PROGRESS".to_owned()),
                        params: ParamMap::new(),
                    }));
                }
            },
            None => None,
        };
        rollback.prev_enabled = self.throttle_control.indexing_enabled();
        rollback.prev_state = self
            .run_controller
            .as_ref()
            .map(|controller| controller.state());
        rollback.armed = true;
        if let Some(controller) = self.run_controller.as_ref() {
            controller.stop_all();
            rollback.stop_generation = controller.snapshot().1;
        }
        self.throttle_control.set_indexing_enabled(false);
        if let Some(executor) = self.scan_executor.as_ref() {
            executor.stop();
        }
        if let Some(thumbnails) = self.thumbnails.as_ref() {
            thumbnails.cancel_inflight();
        }
        let started = Instant::now();
        if !reset.wait_drained(timeout)
            || scan_reset
                .as_ref()
                .is_some_and(|scan| !scan.wait_drained(timeout.saturating_sub(started.elapsed())))
        {
            return Reply::single(Response::Action(ActionResult {
                accepted: false,
                detail: "작업 중단을 기다리는 시간이 초과되어 초기화하지 않았습니다. 잠시 후 다시 시도해 주세요.".to_owned(),
                code: Some("RESET_DRAIN_TIMEOUT".to_owned()),
                params: ParamMap::new(),
            }));
        }

        let result = self.with_db_mut(|db| {

            let mut cleared = match crate::settings::try_load(db) {
                Ok(settings) => settings,
                Err(crate::settings::LoadError::Corrupt) => crate::settings::load(db),
                Err(err @ crate::settings::LoadError::Read(_)) => {
                    return Err(dupesift_core::Error::Database(err.to_string()));
                }
            };
            let roots: Vec<_> = cleared
                .scan_folders
                .iter()
                .cloned()
                .map(NormalizedPath::from_storage)
                .collect();
            cleared.scan_folders.clear();
            let encoded = cleared
                .to_blob()
                .map_err(|err| dupesift_core::Error::Database(err.to_string()))?;
            db.transaction(|conn| {
                ResetRepo::new(conn).wipe_index_data()?;
                SystemMetadataRepo::new(conn).bump_groups_revision()?;
                dupesift_db::repo::DaemonSettingsRepo::new(conn)
                    .save_with_roots(&encoded, &cleared.scan_folders)
            })?;
            self.throttle_control.mark_roots_removed(&roots);

            self.throttle_control.queue_settings(cleared);
            Ok(())
        });

        if let Err(err) = &result {
            tracing::warn!(error = %err, "reset-all: failed to wipe index data");
            return internal(err);
        }

        rollback.armed = false;
        reset.invalidate_caches();
        if let Some(executor) = &self.scan_executor {
            executor.clear();
        }
        if let Some(controller) = self.run_controller.as_ref() {
            controller.finish_stop();
        }

        let mut detail = "인덱스와 등록된 경로를 모두 초기화했습니다.".to_owned();
        if let Some(thumbnails) = self.thumbnails.as_ref()
            && let Err(err) = thumbnails.clear_cache()
        {
            tracing::warn!(error = %err, "reset-all: failed to clear thumbnail cache");
            detail.push_str(" 썸네일 캐시는 지우지 못했습니다.");
        }

        Reply::single(Response::Action(ActionResult {
            accepted: true,
            detail,
            code: Some("RESET_COMPLETED".to_owned()),
            params: ParamMap::new(),
        }))
    }

    pub(super) fn enqueue_rescan(&self, path: &str) -> Reply {
        self.enqueue_rescan_mode(path, false)
    }

    pub(super) fn enqueue_force_rescan(&self, path: &str) -> Reply {
        self.enqueue_rescan_mode(path, true)
    }

    pub(super) fn enqueue_rescan_mode(&self, path: &str, force: bool) -> Reply {
        let native = NormalizedPath::from_storage(path.to_owned()).to_native_path();
        let metadata = match std::fs::metadata(&native) {
            Ok(metadata) => metadata,
            Err(error) => return internal(&dupesift_core::Error::Io(error)),
        };
        let result = self.with_db_mut(|db| {
            if metadata.is_dir() {
                let settings = crate::settings::load(db);
                let rules = settings.exclude_rules;

                let native = registered_root_spelling(&settings.scan_folders, &native)
                    .unwrap_or_else(|| native.clone());
                if let Some(executor) = &self.scan_executor {
                    if !executor.is_available() {
                        return Err(dupesift_core::Error::Busy(
                            dupesift_core::BusyKind::ScanExecutorUnavailable,
                        ));
                    }
                    match executor.rescan(native.clone(), rules, force) {
                        crate::SubmitResult::Accepted(()) => {
                            self.start_for_scan_request();
                            return Ok(0);
                        }
                        crate::SubmitResult::Stopping => {
                            return Err(dupesift_core::Error::Cancelled);
                        }
                        crate::SubmitResult::Failed(err) => {
                            return Err(dupesift_core::Error::Database(err));
                        }
                    }
                }
                dupesift_db::repo::ScanCheckpointRepo::new(db.conn())
                    .restart(NormalizedPath::new(&native).as_str())?;
                let count = crate::watcher::enqueue_scan_until(
                    db,
                    std::slice::from_ref(&native),
                    &self.task_kind,
                    unix_now(),
                    &rules,
                    &|| false,
                    &std::sync::atomic::AtomicU64::new(0),
                    force,
                    &|| self.throttle_control.coordinator_wake.notify(),
                )?;
                let removes = reconcile_deleted_under_root(
                    db,
                    &NormalizedPath::new(&native),
                    &std::collections::HashSet::new(),
                )?;
                return Ok(count
                    + crate::watcher::enqueue_changes(
                        db,
                        &removes,
                        &self.task_kind,
                        0,
                        unix_now(),
                    )?);
            }
            let changes = [ChangeTask {
                path: NormalizedPath::new(&native),
                change: if force {
                    ChangeKind::ForceUpsert
                } else {
                    ChangeKind::Upsert
                },
                size_bytes: i64::try_from(metadata.len()).unwrap_or(i64::MAX),
            }];
            db.transaction(|conn| {
                if force {
                    force_rescan_teardown_into(conn, &changes, unix_now())?;
                }
                crate::watcher::enqueue_changes_into(
                    &TaskQueueRepo::new(conn),
                    &changes,
                    &self.task_kind,
                    0,
                    unix_now(),
                )
            })
        });
        match result {
            Ok(count) => {
                let mut params = ParamMap::new();
                params.insert("count".to_owned(), count.to_string());
                Reply::single(Response::Action(ActionResult {
                    accepted: true,
                    detail: format!("rescan accepted; {count} tasks enqueued synchronously"),
                    code: Some("RESCAN_ACCEPTED".to_owned()),
                    params,
                }))
            }
            Err(error) => internal(&error),
        }
    }

    fn log_filter_status(&self) -> dupesift_ipc::LogFilterStatus {
        self.log_control.as_deref().map_or_else(
            crate::logctl::current_status,
            crate::logctl::LogControl::status,
        )
    }

    fn apply_log_level_runtime(
        &self,
        saved_level: Option<dupesift_ipc::LogLevel>,
    ) -> std::result::Result<(), String> {
        match self.log_control.as_deref() {
            Some(control) => control.apply_saved_level(saved_level),
            None => crate::logctl::apply_saved_level(saved_level),
        }
    }

    fn persist_and_apply_log_level(
        &self,
        previous: &DaemonSettings,
        next: &DaemonSettings,
    ) -> std::result::Result<(), String> {
        self.with_db(|db| crate::settings::save(db, next))
            .map_err(|err| err.to_string())?;
        #[cfg(test)]
        {
            let hook = self.settings_after_save.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook();
            }
        }
        let needs_reload = self.log_control.as_deref().map_or_else(
            || crate::logctl::needs_reload(next.log_level),
            |control| control.needs_reload(next.log_level),
        );
        if (needs_reload || next.log_level != previous.log_level)
            && let Err(reload_err) = self.apply_log_level_runtime(next.log_level)
        {
            return match self.with_db(|db| crate::settings::save(db, previous)) {
                Ok(()) => {
                    tracing::warn!(
                        stage = "logctl",
                        error = %reload_err,
                        "runtime log level reload failed; reverted saved settings"
                    );
                    Err(reload_err)
                }
                Err(rollback_err) => {
                    tracing::error!(
                        stage = "logctl",
                        reload_error = %reload_err,
                        rollback_error = %rollback_err,
                        "runtime log level reload failed and reverting saved settings also failed"
                    );
                    Err(format!(
                        "{reload_err} (failed to revert persisted settings: {rollback_err})"
                    ))
                }
            };
        }
        Ok(())
    }

    pub(super) fn get_settings(&self) -> Reply {

        let settings = match self.with_read_db(|db| {
            crate::settings::try_load(db)
                .map_err(|err| dupesift_core::Error::Database(err.to_string()))
        }) {
            Ok(settings) => settings,
            Err(err) => {
                tracing::warn!(error = %err, "get_settings: saved settings unavailable");
                return internal(&err);
            }
        };
        Reply::single(Response::Settings {
            settings,
            log_filter: self.log_filter_status(),
        })
    }

    pub(super) fn set_settings(&self, settings: &[dupesift_ipc::protocol::SettingChange]) -> Reply {
        let _write = self.settings_write.blocking_lock();
        self.set_settings_locked(settings)
    }

    pub async fn set_settings_serialized(
        self: &std::sync::Arc<Self>,
        settings: Vec<dupesift_ipc::protocol::SettingChange>,
    ) -> Reply {
        let Some(work) = self.throttle_control.work_barrier.enter() else {
            return super::reset_in_progress_reply();
        };
        let write = std::sync::Arc::clone(&self.settings_write)
            .lock_owned()
            .await;
        let handler = std::sync::Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let _work = work;
            let _write = write;
            let reply = handler.set_settings_locked(&settings);
            handler.invalidate_progress_cache();
            handler.publish_after_action();
            reply
        })
        .await
        .unwrap_or_else(|error| internal(&dupesift_core::Error::Database(error.to_string())))
    }

    fn set_settings_locked(&self, settings: &[dupesift_ipc::protocol::SettingChange]) -> Reply {
        let previous = match self.with_db(|db| {
            crate::settings::try_load(db)
                .map_err(|err| dupesift_core::Error::Database(err.to_string()))
        }) {
            Ok(previous) => previous,
            Err(err) => {
                tracing::warn!(error = %err, "set_settings refused: saved settings unavailable");
                return internal(&err);
            }
        };
        let settings = &crate::settings::apply_changes(&previous, settings);
        match self.persist_and_apply_log_level(&previous, settings) {
            Ok(()) => {
                let generation = self.throttle_control.queue_settings(settings.clone());
                self.hide_removed_folders(&previous, settings);
                self.scan_new_folders(&previous, settings);
                self.apply_autostart(settings);
                tracing::info!(
                    generation,
                    "settings saved; runtime apply queued at task boundary"
                );
                let mut echo = settings.clone();
                echo.cpu_cores = crate::settings::live_cores();
                Reply::single(Response::Settings {
                    settings: echo,
                    log_filter: self.log_filter_status(),
                })
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to persist or apply settings");
                Reply::single(Response::Error(dupesift_ipc::IpcError::new(
                    dupesift_ipc::IpcErrorKind::Internal,
                    "settings.apply_failed",
                    err,
                )))
            }
        }
    }

    pub(super) fn apply_autostart(&self, settings: &DaemonSettings) {
        let Some(command) = &self.autostart_command else {
            return;
        };
        let autostart = crate::Autostart::system();
        match autostart.sync(settings.run_on_boot, AUTOSTART_NAME, command) {
            Ok(()) => tracing::info!(
                run_on_boot = settings.run_on_boot,
                "synced OS autostart registration"
            ),
            Err(err) => {
                tracing::warn!(error = %err, "could not sync OS autostart registration");
            }
        }
    }

    pub(super) fn start_for_scan_request(&self) {

        let _command = match self.run_controller.as_ref() {
            Some(controller) => {
                let Some(guard) = controller.command_guard() else {
                    tracing::info!("scan request left the run state to an in-progress run command");
                    return;
                };
                Some(guard)
            }
            None => None,
        };
        if let Some(controller) = self.run_controller.as_ref() {
            let previous = controller.state();
            if !controller.start_all() {
                tracing::info!("scan ignored while stopping");
                return;
            }
            if previous != dupesift_ipc::protocol::RunState::Running {

                tracing::info!(?previous, "scan request resumed run");
            }
        }
        if let Some(executor) = &self.scan_executor {
            executor.resume();
        }
    }

    pub(super) fn remove_newly_excluded(&self, new: &DaemonSettings) {
        let kind = self.task_kind.clone();
        let result = self.with_db_mut(|db| {
            let files = FilesRepo::new(db.conn());
            let mut removes = Vec::new();
            for root in &new.scan_folders {
                for path in files
                    .list_active_paths_under_root(&NormalizedPath::from_storage(root.clone()))?
                {
                    if path_is_excluded(path.as_str(), &new.scan_folders, &new.exclude_rules) {
                        removes.push(ChangeTask {
                            path,
                            change: ChangeKind::Remove,
                            size_bytes: 0,
                        });
                    }
                }
            }
            crate::watcher::enqueue_changes(db, &removes, &kind, 0, unix_now())
        });
        match result {
            Ok(0) => {}
            Ok(count) => {
                tracing::info!(count, "removing indexed files under newly excluded folders");
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to remove files under newly excluded folders");
            }
        }
    }

    pub(super) fn scan_new_folders(&self, old: &DaemonSettings, new: &DaemonSettings) {
        if let Some(executor) = &self.scan_executor {
            let removed = old
                .scan_folders
                .iter()
                .filter(|path| !new.scan_folders.contains(path))
                .map(|path| crate::scan_root_path(path))
                .collect::<Vec<_>>();
            executor.remove(&removed);
            if old.exclude_rules != new.exclude_rules {
                executor.update_rules(&new.exclude_rules);
            }
        }
        if old.exclude_rules != new.exclude_rules {
            self.remove_newly_excluded(new);
        }
        let added: Vec<std::path::PathBuf> = new
            .scan_folders
            .iter()
            .filter(|folder| !old.scan_folders.contains(*folder))
            .map(|folder| crate::scan_root_path(folder))
            .collect();
        if added.is_empty() {
            return;
        }
        for folder in &added {
            self.throttle_control
                .clear_removed_root_overlap(&NormalizedPath::new(folder));
        }
        if let Some(executor) = &self.scan_executor {
            if !executor.is_available() {

                tracing::warn!(
                    folders = added.len(),
                    "scan executor waiting for DB; added folders queued"
                );
            }

            executor.submit(added.clone(), new.exclude_rules.clone());
            self.start_for_scan_request();
            tracing::info!(
                folders = added.len(),
                "submitted scan of newly added folders (background)"
            );
            return;
        }
        let kind = self.task_kind.clone();
        let result = self.with_db_mut(|db| {
            crate::watcher::enqueue_initial_scan(db, &added, &kind, unix_now(), &new.exclude_rules)
        });
        match result {
            Ok(count) => {
                tracing::info!(
                    count,
                    folders = added.len(),
                    "enqueued scan of newly added folders"
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to enqueue scan of newly added folders");
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn hide_removed_folders(&self, old: &DaemonSettings, new: &DaemonSettings) {
        let removed: Vec<NormalizedPath> = old
            .scan_folders
            .iter()
            .filter(|folder| !new.scan_folders.contains(*folder))
            .map(|folder| NormalizedPath::from_storage(folder.clone()))
            .collect();
        if removed.is_empty() {
            return;
        }
        let scope = crate::throttle::RemovedFolders {
            roots: removed,
            kept: new
                .scan_folders
                .iter()
                .map(|folder| NormalizedPath::from_storage(folder.clone()))
                .collect(),
        };
        let kind = self.task_kind.clone();
        let now = unix_now();
        let result = self.with_db_mut(|db| {
            db.transaction(|conn| {
                let files = FilesRepo::new(conn);
                let queue = TaskQueueRepo::new(conn);

                let mut changes = Vec::new();
                for root in &scope.roots {
                    for path in files.list_active_paths_under_root(root)? {
                        if !scope.contains(&path) {
                            continue;
                        }
                        changes.push(ChangeTask {
                            path,
                            change: ChangeKind::Remove,
                            size_bytes: 0,
                        });
                    }
                }

                let mut seen_task_ids = std::collections::BTreeSet::new();
                let mut failed_to_delete = Vec::new();
                let mut pending_to_cancel = Vec::new();
                let mut running_to_cancel = Vec::new();
                for root in &scope.roots {
                    for (id, state, payload) in queue.list_unfinished_under_root(root)? {
                        if !seen_task_ids.insert(id) {
                            continue;
                        }
                        let Some(change) = payload
                            .as_deref()
                            .and_then(|bytes| ChangeTask::from_payload(bytes).ok())
                        else {
                            continue;
                        };
                        if !scope.contains(&change.path) {
                            continue;
                        }
                        match state {
                            TaskState::Failed => failed_to_delete.push(id),
                            TaskState::Pending if change.change != ChangeKind::Remove => {
                                pending_to_cancel.push(id);
                            }
                            TaskState::Running if change.change != ChangeKind::Remove => {
                                running_to_cancel.push(id);
                            }
                            TaskState::Pending | TaskState::Running | TaskState::Done => {}
                        }
                    }
                }

                let scan_state = ScanStateRepo::new(conn);
                let checkpoints = dupesift_db::repo::ScanCheckpointRepo::new(conn);
                for root in &scope.roots {
                    scan_state.delete(root)?;
                    checkpoints.restart(root.as_str())?;
                }

                let enqueued =
                    crate::watcher::enqueue_changes_into(&queue, &changes, &kind, 0, now)?;
                let cleared_failures = queue.delete_batch(&failed_to_delete)?;
                let cancelled_pending = queue.delete_if_pending_batch(&pending_to_cancel)?;
                let cancelled_running = queue.delete_batch(&running_to_cancel)?;
                Ok((
                    enqueued,
                    cleared_failures,
                    cancelled_pending,
                    cancelled_running,
                ))
            })
        });
        match result {
            Ok((enqueued, cleared, cancelled_pending, cancelled_running)) => {
                let folders = scope.roots.len();
                self.throttle_control.mark_folders_removed(scope);
                tracing::info!(
                    enqueued,
                    cleared_failures = cleared,
                    cancelled_pending,
                    cancelled_running,
                    folders,
                    "hid removed folders and cancelled pending/active tasks"
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to hide removed folders");
            }
        }
    }
}

fn registered_root_spelling(
    roots: &[String],
    path: &std::path::Path,
) -> Option<std::path::PathBuf> {
    let key = NormalizedPath::new(path).compare_key();

    roots
        .iter()
        .map(|root| NormalizedPath::from_storage(root.clone()))
        .find(|root| root.compare_key() == key)
        .map(|root| root.to_native_path())
}

#[cfg(test)]
mod root_spelling_tests {
    use super::registered_root_spelling;
    use dupesift_core::NormalizedPath;

    #[test]
    fn rescan_path_resolves_to_registered_root_spelling() {
        let roots = vec!["/Synthetic/Library".to_owned()];
        let registered = NormalizedPath::new("/Synthetic/Library").to_native_path();
        assert_eq!(
            registered_root_spelling(&roots, &registered),
            Some(registered.clone())
        );
        let respelled = NormalizedPath::new("/synthetic/library").to_native_path();
        let expected = cfg!(windows).then(|| registered.clone());
        assert_eq!(registered_root_spelling(&roots, &respelled), expected);
        let other = NormalizedPath::new("/Synthetic/Other").to_native_path();
        assert_eq!(registered_root_spelling(&roots, &other), None);
    }
}
